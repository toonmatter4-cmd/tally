<#
.SYNOPSIS
  Checks whether this Windows PC is ready to build and run tally (Phase 0).

.DESCRIPTION
  This script is READ-ONLY. It installs nothing, changes no settings and sends nothing anywhere
  except two small web requests to check that package sites are reachable.
  It prints a table and saves the same text to check-env-report.txt in the project folder.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\check-env.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Continue'

if ([Environment]::OSVersion.Platform -ne 'Win32NT') {
    Write-Host 'This script only works on Windows. Nothing was checked.'
    exit 3
}

$script:Results = New-Object System.Collections.ArrayList

function Add-Result {
    param(
        [string]$Name,
        [string]$Status,   # OK, MISSING, WARN, INFO
        [string]$Detail,
        [string]$Hint = ''
    )
    [void]$script:Results.Add([pscustomobject]@{
        Name   = $Name
        Status = $Status
        Detail = $Detail
        Hint   = $Hint
    })
}

function Get-ToolOutput {
    # Runs a command and returns its first output line, or $null if it is not installed or fails.
    param([string]$Command, [string[]]$Arguments)
    $found = Get-Command $Command -ErrorAction SilentlyContinue
    if (-not $found) { return $null }
    try {
        $lines = & $Command @Arguments 2>$null
        if ($null -eq $lines) { return '' }
        return (@($lines) | Select-Object -First 1).ToString().Trim()
    } catch {
        return $null
    }
}

function ConvertTo-VersionOrNull {
    param([string]$Text)
    if ([string]::IsNullOrWhiteSpace($Text)) { return $null }
    $m = [regex]::Match($Text, '(\d+)\.(\d+)(\.(\d+))?')
    if (-not $m.Success) { return $null }
    $patch = 0
    if ($m.Groups[4].Success) { $patch = [int]$m.Groups[4].Value }
    return New-Object System.Version ([int]$m.Groups[1].Value), ([int]$m.Groups[2].Value), $patch
}

# ---- 1. Windows ---------------------------------------------------------------------------
try {
    $os = Get-CimInstance Win32_OperatingSystem
    $build = [int]$os.BuildNumber
    if ($build -ge 22000) {
        Add-Result 'Windows' 'OK' ('{0} (build {1})' -f $os.Caption, $build)
    } else {
        Add-Result 'Windows' 'WARN' ('{0} (build {1}); tally targets Windows 11 (build 22000 or newer)' -f $os.Caption, $build)
    }
} catch {
    Add-Result 'Windows' 'WARN' 'Could not read the Windows version.'
}

if ($env:PROCESSOR_ARCHITECTURE -eq 'AMD64') {
    Add-Result 'CPU type' 'OK' 'x64 (AMD64)'
} else {
    Add-Result 'CPU type' 'WARN' ('{0}; tally v1 supports x64 only' -f $env:PROCESSOR_ARCHITECTURE)
}

Add-Result 'PowerShell' 'INFO' ('version {0}' -f $PSVersionTable.PSVersion.ToString())

# ---- 2. Disk space -----------------------------------------------------------------------
try {
    $driveLetter = (Get-Location).Path.Substring(0, 1)
    $disk = Get-PSDrive -Name $driveLetter -ErrorAction Stop
    $freeGb = [math]::Round($disk.Free / 1GB, 1)
    if ($freeGb -ge 15) {
        Add-Result 'Free disk space' 'OK' ('{0} GB free on drive {1}:' -f $freeGb, $driveLetter)
    } else {
        Add-Result 'Free disk space' 'WARN' ('{0} GB free on drive {1}:; Rust plus Visual Studio Build Tools need about 15 GB' -f $freeGb, $driveLetter)
    }
} catch {
    Add-Result 'Free disk space' 'WARN' 'Could not read free disk space.'
}

# ---- 3. Project folder location --------------------------------------------------------
$here = (Get-Location).Path
$locationProblems = @()
if ($here -match 'OneDrive') { $locationProblems += 'inside OneDrive (sync can break builds)' }
if ($here -match '\s') { $locationProblems += 'path contains spaces' }
if ($here.Length -gt 60) { $locationProblems += 'path is long' }
if ($locationProblems.Count -eq 0) {
    Add-Result 'Project folder' 'OK' $here
} else {
    Add-Result 'Project folder' 'WARN' ('{0}: {1}' -f $here, ($locationProblems -join '; ')) 'A short path such as C:\dev\tally avoids problems.'
}

# ---- 4. Tools -----------------------------------------------------------------------------
$git = Get-ToolOutput 'git' @('--version')
if ($null -ne $git) { Add-Result 'Git' 'OK' $git } else { Add-Result 'Git' 'MISSING' 'not found' 'Needed to keep the project in GitHub.' }

$nodeText = Get-ToolOutput 'node' @('--version')
if ($null -eq $nodeText) {
    Add-Result 'Node.js' 'MISSING' 'not found' 'Version 22 or newer is needed.'
} else {
    $nodeVersion = ConvertTo-VersionOrNull $nodeText
    if ($null -ne $nodeVersion -and $nodeVersion.Major -ge 22) {
        Add-Result 'Node.js' 'OK' $nodeText
    } else {
        Add-Result 'Node.js' 'MISSING' ('{0} is too old' -f $nodeText) 'Version 22 or newer is needed.'
    }
}

$npmText = Get-ToolOutput 'npm' @('--version')
if ($null -ne $npmText) { Add-Result 'npm' 'OK' $npmText } else { Add-Result 'npm' 'MISSING' 'not found' 'Comes with Node.js.' }

$rustText = Get-ToolOutput 'rustc' @('--version')
$minRust = New-Object System.Version 1, 92, 0
if ($null -eq $rustText) {
    Add-Result 'Rust compiler (rustc)' 'MISSING' 'not found' ('Version {0} or newer is needed (Tauri 2.13 requires it).' -f $minRust.ToString())
} else {
    $rustVersion = ConvertTo-VersionOrNull $rustText
    if ($null -ne $rustVersion -and $rustVersion -ge $minRust) {
        Add-Result 'Rust compiler (rustc)' 'OK' $rustText
    } else {
        Add-Result 'Rust compiler (rustc)' 'MISSING' ('{0} is too old' -f $rustText) 'Update it with: rustup update stable'
    }
}

$cargoText = Get-ToolOutput 'cargo' @('--version')
if ($null -ne $cargoText) { Add-Result 'Cargo' 'OK' $cargoText } else { Add-Result 'Cargo' 'MISSING' 'not found' 'Comes with Rust.' }

$rustupText = Get-ToolOutput 'rustup' @('--version')
if ($null -ne $rustupText) { Add-Result 'rustup' 'OK' $rustupText } else { Add-Result 'rustup' 'INFO' 'not found' 'Needed only to install or update Rust.' }

if ($null -ne $rustText) {
    $hostLine = $null
    try { $hostLine = (& rustc -vV 2>$null) | Where-Object { $_ -like 'host:*' } | Select-Object -First 1 } catch { }
    if ($hostLine -and $hostLine -like '*x86_64-pc-windows-msvc*') {
        Add-Result 'Rust target' 'OK' 'x86_64-pc-windows-msvc'
    } elseif ($hostLine) {
        Add-Result 'Rust target' 'WARN' ([string]$hostLine) 'tally needs the x86_64-pc-windows-msvc toolchain.'
    }
}

# ---- 5. Visual Studio Build Tools (C++) and Windows SDK -----------------------------------
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vsPath = $null
if (Test-Path $vswhere) {
    try {
        $vsPath = (& $vswhere -products '*' -requires 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64' -latest -property installationPath 2>$null | Select-Object -First 1)
    } catch { }
}
if ($vsPath) {
    Add-Result 'Visual Studio C++ build tools' 'OK' ([string]$vsPath)
} else {
    Add-Result 'Visual Studio C++ build tools' 'MISSING' 'not found' 'A large download (several GB). Do not install until you have been asked to.'
}

$sdkRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\Include'
$sdkVersions = @()
if (Test-Path $sdkRoot) { $sdkVersions = @(Get-ChildItem $sdkRoot -Directory -ErrorAction SilentlyContinue | ForEach-Object { $_.Name }) }
if ($sdkVersions.Count -gt 0) {
    Add-Result 'Windows SDK' 'OK' ($sdkVersions -join ', ')
} else {
    Add-Result 'Windows SDK' 'MISSING' 'not found' 'Installed together with the Visual Studio C++ build tools.'
}

# ---- 6. WebView2 (the web engine Tauri uses) ----------------------------------------------
$webView2 = $null
$webView2Keys = @(
    'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
    'HKCU:\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
)
foreach ($key in $webView2Keys) {
    if (-not $webView2 -and (Test-Path $key)) {
        $pv = (Get-ItemProperty -Path $key -ErrorAction SilentlyContinue).pv
        if ($pv) { $webView2 = [string]$pv }
    }
}
if ($webView2) { Add-Result 'WebView2 runtime' 'OK' $webView2 } else { Add-Result 'WebView2 runtime' 'MISSING' 'not found' 'Normally included with Windows 11.' }

# ---- 7. Audio and displays (information for the later tests) -----------------------------
try {
    $sound = @(Get-CimInstance Win32_SoundDevice -ErrorAction Stop)
    if ($sound.Count -gt 0) {
        $names = ($sound | ForEach-Object { '{0} [{1}]' -f $_.Name, $_.Status }) -join '; '
        Add-Result 'Audio devices' 'INFO' $names
    } else {
        Add-Result 'Audio devices' 'WARN' 'none found' 'The audio spike needs an output device (speakers or headphones).'
    }
} catch {
    Add-Result 'Audio devices' 'WARN' 'Could not list audio devices.'
}

try {
    Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
    $screens = [System.Windows.Forms.Screen]::AllScreens
    $desc = ($screens | ForEach-Object { '{0}x{1}{2}' -f $_.Bounds.Width, $_.Bounds.Height, $(if ($_.Primary) { ' (primary)' } else { '' }) }) -join '; '
    Add-Result 'Displays' 'INFO' ('{0} display(s): {1}. These sizes may look smaller than your real resolution if Windows scaling is above 100 percent.' -f $screens.Count, $desc)
} catch {
    Add-Result 'Displays' 'INFO' 'Could not read display sizes.'
}

# ---- 8. Package sites reachable -----------------------------------------------------------
foreach ($site in @(@('crates.io index', 'https://index.crates.io/config.json'), @('npm registry', 'https://registry.npmjs.org/'))) {
    try {
        $null = Invoke-WebRequest -Uri $site[1] -Method Head -UseBasicParsing -TimeoutSec 8 -ErrorAction Stop
        Add-Result ('Can reach ' + $site[0]) 'OK' $site[1]
    } catch {
        Add-Result ('Can reach ' + $site[0]) 'WARN' 'could not connect' 'Check your internet connection or any company proxy or firewall.'
    }
}

# ---- Report ----------------------------------------------------------------------------------
$lines = New-Object System.Collections.ArrayList
[void]$lines.Add('tally environment check')
[void]$lines.Add(('Date: {0}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm')))
[void]$lines.Add('')
foreach ($r in $script:Results) {
    [void]$lines.Add(('[{0,-7}] {1}: {2}' -f $r.Status, $r.Name, $r.Detail))
    if ($r.Hint -and $r.Status -ne 'OK' -and $r.Status -ne 'INFO') { [void]$lines.Add(('          -> {0}' -f $r.Hint)) }
}
$missing = @($script:Results | Where-Object { $_.Status -eq 'MISSING' })
$warn = @($script:Results | Where-Object { $_.Status -eq 'WARN' })
[void]$lines.Add('')
[void]$lines.Add(('Summary: {0} missing, {1} warnings' -f $missing.Count, $warn.Count))
if ($missing.Count -gt 0) {
    [void]$lines.Add('Missing: ' + (($missing | ForEach-Object { $_.Name }) -join ', '))
    [void]$lines.Add('Nothing was installed. Send this report back before installing anything.')
} else {
    [void]$lines.Add('Everything needed for Phase 0 was found.')
}

foreach ($line in $lines) {
    if ($line -like '`[OK*') { Write-Host $line -ForegroundColor Green }
    elseif ($line -like '`[MISSING*') { Write-Host $line -ForegroundColor Red }
    elseif ($line -like '`[WARN*') { Write-Host $line -ForegroundColor Yellow }
    else { Write-Host $line }
}

try {
    $reportPath = Join-Path (Split-Path -Parent $PSScriptRoot) 'check-env-report.txt'
    Set-Content -Path $reportPath -Value $lines -Encoding UTF8
    Write-Host ''
    Write-Host ('Report saved to: {0}' -f $reportPath)
} catch {
    Write-Host 'Could not save the report file; copy the text above instead.'
}

if ($missing.Count -gt 0) { exit 2 } else { exit 0 }
