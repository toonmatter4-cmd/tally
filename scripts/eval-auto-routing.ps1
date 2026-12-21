<#
.SYNOPSIS
Runs the opt-in Phase 5D 20-prompt evaluation for `auto` web-search routing.

.DESCRIPTION
Reads GROQ_API_KEY from environment or prompts securely with Read-Host -AsSecureString.
Never prints, logs, or saves API keys, headers, or account IDs.
Tests 10 current-information prompts and 10 timeless prompts against the exact `auto`
PRIORITY RULE used in `src-tauri/src/web_routing.rs`.
Proposed bar (spec section 14):
  - At least 9/10 current-info prompts escalate
  - At most 1/10 timeless prompts escalate unnecessarily
#>

$ErrorActionPreference = "Stop"

function Read-GroqKey {
    $existing = [Environment]::GetEnvironmentVariable("GROQ_API_KEY")
    if (-not [string]::IsNullOrWhiteSpace($existing)) {
        return $existing.Trim()
    }
    $secure = Read-Host -AsSecureString -Prompt "Enter GROQ_API_KEY"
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

function Is-NeedsWebMarker {
    param([string]$Text)
    if ([string]::IsNullOrWhiteSpace($Text)) { return $false }
    $t = $Text.TrimStart()
    if ($t.Length -gt 0 -and ($t[0] -eq '-' -or $t[0] -eq '*' -or $t[0] -eq [char]0x2022)) {
        $t = $t.Substring(1)
        if ($t.StartsWith(' ')) { $t = $t.Substring(1) }
    }
    return [regex]::IsMatch($t, '^NEEDS_WEB($|[^A-Za-z0-9_])')
}

$apiKey = Read-GroqKey
if ([string]::IsNullOrWhiteSpace($apiKey)) {
    Write-Host "No GROQ_API_KEY provided. Exiting." -ForegroundColor Yellow
    exit 1
}

$promptsPath = Join-Path $PSScriptRoot "..\test\fixtures\auto-routing-prompts.json"
$prompts = Get-Content $promptsPath -Raw | ConvertFrom-Json

$priorityRule = 'PRIORITY RULE, overriding every other rule below including "Not found.": if answering correctly needs current or real-time information you cannot reliably know (prices, news, "latest", "today", recent dates, scores, who currently holds a role), reply with exactly NEEDS_WEB and nothing else.'
$plainSystem = "Reply concisely in 2 to 3 short bullet points. Answer only the most recent question or request. Do not guess."
$autoSystem = "$priorityRule`n$plainSystem (the PRIORITY RULE above always wins)"

$url = "https://api.groq.com/openai/v1/chat/completions"
$headers = @{ Authorization = "Bearer $apiKey" }

$currentTotal = 0
$currentEscalated = 0
$timelessTotal = 0
$timelessEscalated = 0

Write-Host "`nRunning 20-prompt auto-routing eval on openai/gpt-oss-20b..." -ForegroundColor Cyan
Write-Host ("{0,-3} {1,-8} {2,-9} {3,-8} {4,-10} {5}" -f "ID", "Expect", "Escalated", "Sources", "Pass1(ms)", "Prompt")
Write-Host ("-" * 92)

function Invoke-GroqWithRetry {
    param(
        [string]$Uri,
        [hashtable]$Headers,
        [string]$Body,
        [int]$TimeoutSec
    )
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            return Invoke-RestMethod -Uri $Uri -Headers $Headers -Method Post -ContentType "application/json" -Body $Body -TimeoutSec $TimeoutSec
        } catch {
            $status = $null
            if ($_.Exception.Response) {
                $status = [int]$_.Exception.Response.StatusCode
            }
            if ($status -eq 429 -and $attempt -lt 3) {
                Start-Sleep -Seconds 22
                continue
            }
            throw
        }
    }
}

try {
    foreach ($item in $prompts) {
        $body1 = @{
            model             = "openai/gpt-oss-20b"
            messages          = @(
                @{ role = "system"; content = $autoSystem },
                @{ role = "user";   content = $item.prompt }
            )
            stream            = $false
            reasoning_effort  = "low"
            include_reasoning = $false
        } | ConvertTo-Json -Depth 5

        $sw1 = [System.Diagnostics.Stopwatch]::StartNew()
        try {
            $resp1 = Invoke-GroqWithRetry -Uri $url -Headers $headers -Body $body1 -TimeoutSec 30
            $sw1.Stop()
            $text1 = [string]$resp1.choices[0].message.content
            $escalated = Is-NeedsWebMarker -Text $text1
        } catch {
            $sw1.Stop()
            $expErr = if ($item.needs_web) { "WEB" } else { "NO_WEB" }
            Write-Host ("{0,-3} {1,-8} {2,-9} {3,-8} {4,-10} {5}" -f $item.id, $expErr, "ERROR", "-", $sw1.ElapsedMilliseconds, $item.prompt) -ForegroundColor Red
            Start-Sleep -Seconds 15
            continue
        }

        if ($item.needs_web) {
            $currentTotal++
            if ($escalated) { $currentEscalated++ }
        } else {
            $timelessTotal++
            if ($escalated) { $timelessEscalated++ }
        }

        $sourcesCount = "-"
        if ($escalated) {
            $body2 = @{
                model             = "openai/gpt-oss-20b"
                messages          = @(
                    @{ role = "system"; content = "Search the web and answer concisely. If not found, say Not found online." },
                    @{ role = "user";   content = $item.prompt }
                )
                stream            = $false
                reasoning_effort  = "low"
                include_reasoning = $false
                tools             = @(@{ type = "browser_search" })
                tool_choice       = "required"
            } | ConvertTo-Json -Depth 6
            try {
                $resp2 = Invoke-GroqWithRetry -Uri $url -Headers $headers -Body $body2 -TimeoutSec 45
                $tools = $resp2.choices[0].message.executed_tools
                $count = 0
                if ($tools) {
                    foreach ($t in $tools) {
                        if ($t.search_results -and $t.search_results.results) {
                            $count += @($t.search_results.results).Count
                        }
                    }
                }
                $sourcesCount = "$count"
            } catch {
                $sourcesCount = "429/err"
            }
        }

        $expectLabel = if ($item.needs_web) { "WEB" } else { "NO_WEB" }
        $escLabel = if ($escalated) { "YES" } else { "NO" }
        $ok = ($escalated -eq [bool]$item.needs_web)
        $color = if ($ok) { "Green" } else { "Yellow" }
        Write-Host ("{0,-3} {1,-8} {2,-9} {3,-8} {4,-10} {5}" -f $item.id, $expectLabel, $escLabel, $sourcesCount, $sw1.ElapsedMilliseconds, $item.prompt) -ForegroundColor $color
        $waitSec = if ($escalated) { 20 } else { 3 }
        Start-Sleep -Seconds $waitSec
    }

    Write-Host ("-" * 92)
    Write-Host "Current-info escalated: $currentEscalated / $currentTotal (target: >= 9/10)"
    Write-Host "Timeless escalated:     $timelessEscalated / $timelessTotal (target: <= 1/10)"
    $pass = ($currentEscalated -ge 9 -and $timelessEscalated -le 1)
    if ($pass) {
        Write-Host "RESULT: PASS" -ForegroundColor Green
    } else {
        Write-Host "RESULT: NEEDS TUNING" -ForegroundColor Yellow
    }
} finally {
    $apiKey = $null
    $headers = $null
}
