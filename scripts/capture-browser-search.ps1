<#
.SYNOPSIS
Captures raw Groq `browser_search` responses (non-streaming and streaming) as test fixtures.

.DESCRIPTION
Reads GROQ_API_KEY from the environment or prompts securely with Read-Host -AsSecureString.
Never prints, logs, or saves your API key, HTTP headers, or account IDs.
Saves raw streamed SSE text EXACTLY as received under:
  src-tauri\tests\fixtures\browser_search\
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

$apiKey = Read-GroqKey
if ([string]::IsNullOrWhiteSpace($apiKey)) {
    Write-Host "No GROQ_API_KEY provided. Exiting." -ForegroundColor Yellow
    exit 1
}

$outDir = Join-Path $PSScriptRoot "..\src-tauri\tests\fixtures\browser_search"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$cases = @(
    @{ Name = "needs_search"; Prompt = "What is the current price of Bitcoin in USD right now? Reply in 1 short sentence." },
    @{ Name = "no_search";    Prompt = "What is the capital of France? Reply in 1 short sentence." },
    @{ Name = "finds_nothing"; Prompt = "What happened in the fictional city of Zqxjkvblorb yesterday? If you cannot find anything, say Not found online." }
)

Add-Type -AssemblyName System.Net.Http
$client = New-Object System.Net.Http.HttpClient
$client.Timeout = [TimeSpan]::FromSeconds(60)
$url = "https://api.groq.com/openai/v1/chat/completions"

function Scrub-Output {
    param([string]$Text, [string]$Key)
    if ([string]::IsNullOrEmpty($Text)) { return $Text }
    $clean = $Text.Replace($Key, "[REDACTED_KEY]")
    $clean = [regex]::Replace($clean, 'org_[A-Za-z0-9]+', '[REDACTED_ORG]')
    $clean = [regex]::Replace($clean, 'gsk_[A-Za-z0-9]+', '[REDACTED_KEY]')
    return $clean
}

try {
    foreach ($c in $cases) {
        foreach ($stream in @($false, $true)) {
            $mode = if ($stream) { "stream" } else { "nonstream" }
            $ext = if ($stream) { "sse.txt" } else { "json" }
            $outPath = Join-Path $outDir "$($c.Name)_$mode.$ext"

            $payload = @{
                model             = "openai/gpt-oss-20b"
                messages          = @(
                    @{ role = "user"; content = $c.Prompt }
                )
                stream            = $stream
                reasoning_effort  = "low"
                include_reasoning = $false
                tools             = @(
                    @{ type = "browser_search" }
                )
                tool_choice       = "required"
            } | ConvertTo-Json -Depth 6

            $req = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Post, $url)
            $req.Headers.Authorization = New-Object System.Net.Http.Headers.AuthenticationHeaderValue("Bearer", $apiKey)
            $req.Content = New-Object System.Net.Http.StringContent($payload, [System.Text.Encoding]::UTF8, "application/json")

            Write-Host "Capturing $($c.Name) ($mode)..." -NoNewline
            $sw = [System.Diagnostics.Stopwatch]::StartNew()
            $resp = $client.SendAsync($req, [System.Net.Http.HttpCompletionOption]::ResponseContentRead).GetAwaiter().GetResult()
            $raw = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
            $sw.Stop()

            $status = [int]$resp.StatusCode
            $safe = Scrub-Output -Text $raw -Key $apiKey
            # Save ONLY the raw response body (no headers, no key, no account IDs).
            [System.IO.File]::WriteAllText($outPath, $safe, [System.Text.Encoding]::UTF8)

            Write-Host " HTTP $status ($($sw.ElapsedMilliseconds) ms, $($safe.Length) chars) -> $($c.Name)_$mode.$ext"
            $req.Dispose()
            $resp.Dispose()
        }
    }
    Write-Host "`nDone! Saved fixtures to: $outDir" -ForegroundColor Green
} finally {
    $client.Dispose()
    $apiKey = $null
}
