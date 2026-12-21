<#
.SYNOPSIS
Checks tally's configured/default model IDs against the live Groq (and optional Gemini) models lists.

.DESCRIPTION
Reads GROQ_API_KEY (and optional GEMINI_API_KEY) from environment variables.
If a key env var is missing, prompts securely with Read-Host -AsSecureString so keys are never
typed into command history, echoed, saved to disk, or printed.
#>

$ErrorActionPreference = "Stop"

function Read-SecretFromEnvOrPrompt {
    param(
        [string]$EnvName,
        [string]$Label,
        [bool]$Optional = $false
    )
    $existing = [Environment]::GetEnvironmentVariable($EnvName)
    if (-not [string]::IsNullOrWhiteSpace($existing)) {
        return $existing.Trim()
    }
    $hint = if ($Optional) { " (press Enter to skip)" } else { "" }
    $secure = Read-Host -AsSecureString -Prompt "Enter $Label$hint"
    if ($null -eq $secure -or $secure.Length -eq 0) {
        return ""
    }
    $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
    try {
        return ([Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr)).Trim()
    } finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr)
    }
}

$defaultGroq = @("openai/gpt-oss-20b", "whisper-large-v3-turbo")
$previewCandidate = "qwen/qwen3.8-27b"
$exitCode = 0

$groqKey = Read-SecretFromEnvOrPrompt -EnvName "GROQ_API_KEY" -Label "GROQ_API_KEY"
if ([string]::IsNullOrWhiteSpace($groqKey)) {
    Write-Host "No GROQ_API_KEY provided. Exiting." -ForegroundColor Yellow
    exit 1
}

try {
    $headers = @{ Authorization = "Bearer $groqKey" }
    $resp = Invoke-RestMethod -Uri "https://api.groq.com/openai/v1/models" -Headers $headers -Method Get -TimeoutSec 15
    $liveGroq = @($resp.data | ForEach-Object { $_.id })
    Write-Host "Groq live models count: $($liveGroq.Count)"
    foreach ($id in $defaultGroq) {
        if ($liveGroq -contains $id) {
            Write-Host "  [OK]      $id" -ForegroundColor Green
        } else {
            Write-Host "  [MISSING] Model $id is no longer available." -ForegroundColor Red
            $exitCode = 1
        }
    }
    if ($liveGroq -contains $previewCandidate) {
        Write-Host "  [PREVIEW] $previewCandidate is PRESENT in live /models (needs probe + approval before default)" -ForegroundColor Yellow
    } else {
        Write-Host "  [ABSENT]  $previewCandidate is NOT in live /models" -ForegroundColor Yellow
    }
} catch {
    Write-Host "Groq check failed (status/network error; key was not printed)." -ForegroundColor Red
    $exitCode = 1
} finally {
    $groqKey = $null
    $headers = $null
}

$geminiKey = Read-SecretFromEnvOrPrompt -EnvName "GEMINI_API_KEY" -Label "GEMINI_API_KEY" -Optional $true
if (-not [string]::IsNullOrWhiteSpace($geminiKey)) {
    try {
        $gHeaders = @{ "x-goog-api-key" = $geminiKey }
        $gResp = Invoke-RestMethod -Uri "https://generativelanguage.googleapis.com/v1beta/models" -Headers $gHeaders -Method Get -TimeoutSec 15
        $liveGem = @($gResp.models | ForEach-Object { $_.name -replace '^models/', '' } | Sort-Object)
        Write-Host "Gemini live models count: $($liveGem.Count)"
        $flash = @($liveGem | Where-Object { $_ -like "gemini-*flash*" })
        Write-Host "Gemini flash candidates (not hardcoded until approved):"
        foreach ($id in $flash) {
            Write-Host "  [CANDIDATE] $id" -ForegroundColor Cyan
        }
    } catch {
        Write-Host "Gemini check failed (status/network error; key was not printed)." -ForegroundColor Red
        $exitCode = 1
    } finally {
        $geminiKey = $null
        $gHeaders = $null
    }
} else {
    Write-Host "Gemini check skipped (no GEMINI_API_KEY provided)."
}

exit $exitCode
