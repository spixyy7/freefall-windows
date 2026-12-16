# Let Claude Code work in one Windows app, through Freefall:
#
#   freefall-claude calc
#   freefall-claude calc "what is 18% of 2450?"
#
# Starts the brain and the Windows client for that app only (Private mode, in
# the background: your mouse stays yours), opens Claude Code with the Freefall
# tools for this session, and stops both when Claude Code ends. Claude sees
# that app's windows and nothing else of the screen. Esc twice stops Freefall.
param(
    [Parameter(Mandatory = $true, Position = 0)][string]$App,
    [Parameter(Position = 1, ValueFromRemainingArguments = $true)][string[]]$Rest
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$python = Join-Path $root '.venv\Scripts\python.exe'
$client = Join-Path $root 'clients\target\release\freefall-windows.exe'
$port = 8777  # not 8765: a Freefall you started yourself keeps its own brain
$work = Join-Path $env:USERPROFILE '.freefall\claude'
New-Item -ItemType Directory -Force $work | Out-Null

foreach ($need in $python, $client) {
    if (-not (Test-Path $need)) { Write-Host "Missing: $need. Build Freefall first."; exit 1 }
}
if (Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue) {
    Write-Host "Freefall for Claude is already running (port $port). Close that Claude session first."; exit 1
}

# What people type, where the program behind the window has another name.
$known = @{ calc = 'CalculatorApp'; calculator = 'CalculatorApp' }
$name = [IO.Path]::GetFileNameWithoutExtension($App)
if ($known.ContainsKey($name)) { $App = 'calc.exe'; $name = $known[$name] }
function Test-App { [bool](Get-Process -Name $name -ErrorAction SilentlyContinue) }
if (-not (Test-App)) {
    Write-Host "Opening $App ..."
    try { Start-Process $App } catch { Write-Host "Could not open '$App'. Open it yourself, then use its .exe name."; exit 1 }
    foreach ($i in 1..40) { if (Test-App) { break }; Start-Sleep -Milliseconds 250 }
    if (-not (Test-App)) { Write-Host "'$name' did not start. Use the app's .exe name."; exit 1 }
}

function Start-Part($exe, $arguments, $log) {
    Start-Process $exe -ArgumentList $arguments -WindowStyle Hidden -PassThru -WorkingDirectory $work `
        -RedirectStandardOutput "$work\$log.log" -RedirectStandardError "$work\$log.err.log"
}
function Wait-For($part, [scriptblock]$ready, $log, [switch]$Quiet) {
    foreach ($i in 1..80) {
        if (& $ready) { return $true }
        if ($part.HasExited) { break }
        Start-Sleep -Milliseconds 250
    }
    if ($Quiet) { return $false }
    Write-Host "Freefall did not start ($log):"
    Get-Content "$work\$log.err.log" -Tail 5
    return $false
}

$code = 1
$parts = @()
try {
    # fake:demo: this brain never calls a model. Claude Code does the thinking.
    $brain = Start-Part $python "-B -m freefall.cli serve --port $port --provider fake:demo --decider local" 'brain'
    $parts += $brain
    $up = { Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue }
    if (-not (Wait-For $brain $up 'brain')) { exit 1 }
    # An app that just started may not have its window yet: try for a few seconds.
    $shared = { Select-String -Quiet -Path "$work\client.log" -Pattern '^session ' }
    foreach ($try in 1..6) {
        $hands = Start-Part $client "--brain ws://127.0.0.1:$port/v1/session --private `"$name`" --mode background --stay" 'client'
        $parts = @($brain, $hands)
        if (Wait-For $hands $shared 'client' -Quiet:($try -lt 6)) { break }
        if ($try -eq 6) { exit 1 }
        Start-Sleep -Seconds 1
    }

    $utf8 = New-Object Text.UTF8Encoding $false
    $server = @{ command = $python; args = @('-B', '-m', 'freefall.cli', 'mcp'); env = @{ FREEFALL_PORT = "$port"; FREEFALL_MCP_APP_ONLY = '1' } }
    $config = @{ mcpServers = @{ freefall = $server } } | ConvertTo-Json -Depth 6
    [IO.File]::WriteAllText("$work\mcp.json", $config, $utf8)
    $guide = [IO.File]::ReadAllText("$PSScriptRoot\freefall-claude.md").Replace('{APP}', $name)
    [IO.File]::WriteAllText("$work\guide.md", $guide, $utf8)

    Write-Host "Claude can now see and use $name (only that app). Press Esc twice to cut it off."
    $tools = @(
        '--mcp-config', "$work\mcp.json", '--append-system-prompt-file', "$work\guide.md",
        '--allowedTools', 'mcp__freefall__freefall_observe,mcp__freefall__freefall_stop',
        '--disallowedTools', 'mcp__freefall__freefall_run_task,mcp__freefall__freefall_decide,mcp__freefall__freefall_point'
    )
    # The request goes first: the tool lists above would take it as one more name.
    # Windows PowerShell does not escape quotes inside an argument by itself.
    $ask = @()
    if ($Rest) { $ask = @((($Rest -join ' ') -replace '(\\*)"', '$1$1\"')) }
    Push-Location $work
    try { & claude @ask @tools; $code = $LASTEXITCODE } finally { Pop-Location }
}
finally {
    [array]::Reverse($parts)  # the client first, then the brain it talks to
    foreach ($p in $parts) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item "$env:USERPROFILE\.freefall\control-$port.json" -ErrorAction SilentlyContinue
}
exit $code
