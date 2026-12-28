# Data2Dash runner installer for Windows PowerShell.
$ErrorActionPreference = 'Stop'

$ServerUrl = if ($env:D2D_SERVER_URL) { $env:D2D_SERVER_URL } else { '__D2D_SERVER_URL__' }
$RunnerImage = if ($env:D2D_RUNNER_IMAGE) { $env:D2D_RUNNER_IMAGE } else { '__D2D_RUNNER_IMAGE__' }

function Show-Usage {
    @'
Data2Dash runner installer

Usage:
  irm <server>/install.ps1 | iex
  & ([scriptblock]::Create((irm <server>/install.ps1))) [options]

Options:
  --non-interactive           Run without interactive prompts
  --pairing-code CODE         Pairing code from the Data2Dash app
  --pairing-code-file PATH    Read pairing code from file
  --agent claude|codex        AI program to install and use
  --auth METHOD               Sign-in method
  --api-key-file PATH         Read API key from file (non-interactive)
  --api-key-stdin             Read API key from standard input (non-interactive)
  --provider-url URL          Provider address
  --model NAME                Model or Azure deployment name
  --cpus N                    CPU core limit for the runner container
  --memory GB                 Memory limit in GB (minimum 4)
  --volume NAME               Named Docker volume for runner data
  --data-dir PATH             Host directory for runner data
  --name NAME                 Runner container name (default: data2dash-runner)
  --server-url URL            Override Data2Dash platform server URL
  -h, --help                  Show this help
'@ | Write-Host
}

$nonInteractive = $false
$apiKeyFile = ''
$apiKeyStdin = $false
$pairingCodeFile = ''
$forwardedArgs = [System.Collections.Generic.List[string]]::new()

for ($i = 0; $i -lt $args.Count; $i++) {
    $arg = [string]$args[$i]
    if ($arg -eq '-h' -or $arg -eq '--help') {
        Show-Usage
        return
    }
    if ($arg -eq '--api-key' -or $arg.StartsWith('--api-key=')) {
        throw 'Never pass an API key on the command line. Use interactive hidden input, --api-key-file, or --api-key-stdin.'
    }
    if ($arg -eq '--api-key-file') {
        if ($i + 1 -ge $args.Count) { throw '--api-key-file requires a file path.' }
        $i++
        $apiKeyFile = [string]$args[$i]
        $forwardedArgs.Add('--api-key-stdin')
        continue
    }
    if ($arg.StartsWith('--api-key-file=')) {
        $apiKeyFile = $arg.Substring('--api-key-file='.Length)
        $forwardedArgs.Add('--api-key-stdin')
        continue
    }
    if ($arg -eq '--api-key-stdin') {
        $apiKeyStdin = $true
        $forwardedArgs.Add($arg)
        continue
    }
    if ($arg -eq '--pairing-code-file') {
        if ($i + 1 -ge $args.Count) { throw '--pairing-code-file requires a file path.' }
        $i++
        $pairingCodeFile = [string]$args[$i]
        continue
    }
    if ($arg.StartsWith('--pairing-code-file=')) {
        $pairingCodeFile = $arg.Substring('--pairing-code-file='.Length)
        continue
    }
    if ($arg -eq '--server-url') {
        if ($i + 1 -ge $args.Count) { throw '--server-url requires a URL.' }
        $i++
        $ServerUrl = [string]$args[$i]
        continue
    }
    if ($arg.StartsWith('--server-url=')) {
        $ServerUrl = $arg.Substring('--server-url='.Length)
        continue
    }
    if ($arg -eq '--non-interactive') {
        $nonInteractive = $true
        $forwardedArgs.Add($arg)
        continue
    }
    $forwardedArgs.Add($arg)
}

if ($apiKeyFile -and -not (Test-Path -LiteralPath $apiKeyFile)) {
    throw "Cannot read API key file: $apiKeyFile"
}
if ($pairingCodeFile -and -not (Test-Path -LiteralPath $pairingCodeFile)) {
    throw "Cannot read pairing code file: $pairingCodeFile"
}

# Preflight checks before creating or modifying anything on the host.
if (-not (Get-Command docker -ErrorAction SilentlyContinue)) {
    Write-Error (@(
        'Docker is not installed.'
        'Install Docker Desktop for Windows first, then run this installer again:'
        '  https://docs.docker.com/desktop/setup/install/windows-install/'
    ) -join "`n")
    exit 1
}

try {
    $dockerInfo = & docker info --format '{{.MemTotal}} {{.NCPU}}' 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $dockerInfo) { throw 'docker info failed' }
} catch {
    Write-Error (@(
        'Docker is installed, but the Docker daemon is not running or not reachable.'
        'Start Docker Desktop and try again: https://docs.docker.com/desktop/setup/install/windows-install/'
    ) -join "`n")
    exit 1
}

$parts = ($dockerInfo | Out-String).Trim().Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries)
[long]$memBytes = 0
[int]$hostCpus = 2
if ($parts.Length -lt 1 -or -not [long]::TryParse($parts[0], [ref]$memBytes)) {
    Write-Error 'Could not determine memory available to Docker.'
    exit 1
}
if ($parts.Length -ge 2) { [void][int]::TryParse($parts[1], [ref]$hostCpus) }
if ($hostCpus -lt 1) { $hostCpus = 1 }

$memMb = [math]::Floor($memBytes / 1048576)
if ($memMb -lt 3800) {
    $memGb = [math]::Round($memBytes / 1073741824, 1)
    Write-Error "Data2Dash runner requires at least 4 GB of memory (detected $memGb GiB). Increase Docker Desktop memory and try again: https://docs.docker.com/desktop/setup/install/windows-install/"
    exit 1
}

# Detect claude/codex on host only as a suggested default.
$hasClaude = [bool](Get-Command claude -ErrorAction SilentlyContinue)
$hasCodex = [bool](Get-Command codex -ErrorAction SilentlyContinue)
$suggestAgent = ''
if ($hasClaude -and $hasCodex) { $suggestAgent = 'both' }
elseif ($hasClaude) { $suggestAgent = 'claude' }
elseif ($hasCodex) { $suggestAgent = 'codex' }

$configDir = if ($env:D2D_CONFIG_DIR) { $env:D2D_CONFIG_DIR } else { Join-Path $env:APPDATA 'data2dash' }
$configFile = Join-Path $configDir 'runner.json'
$existing = $null
if (Test-Path -LiteralPath $configFile) {
    $existing = Get-Content -LiteralPath $configFile -Raw | ConvertFrom-Json
}

if ($env:D2D_SKIP_PULL -ne '1') {
    Write-Host "Pulling runner image $RunnerImage..."
    & docker pull $RunnerImage | Out-Null
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$planArgs = [System.Collections.Generic.List[string]]::new()
$planArgs.AddRange([string[]]@('wizard', '--plan', '-', '--server-url', $ServerUrl, '--host-cpus', "$hostCpus", '--host-mem-mb', "$memMb"))
if ($suggestAgent) { $planArgs.AddRange([string[]]@('--suggest-agent', $suggestAgent)) }
if ($existing) {
    if ($existing.container_name) { $planArgs.AddRange([string[]]@('--existing-name', $existing.container_name)) }
    if ($existing.cpus) { $planArgs.AddRange([string[]]@('--existing-cpus', "$($existing.cpus)")) }
    if ($existing.memory_gb) { $planArgs.AddRange([string[]]@('--existing-memory', "$($existing.memory_gb)")) }
    if ($existing.data_kind) { $planArgs.AddRange([string[]]@('--existing-data-kind', $existing.data_kind)) }
    if ($existing.data_source) { $planArgs.AddRange([string[]]@('--existing-data-source', $existing.data_source)) }
    if ($existing.agent) { $planArgs.AddRange([string[]]@('--existing-agent', $existing.agent)) }
    if ($existing.auth_method) { $planArgs.AddRange([string[]]@('--existing-auth', $existing.auth_method)) }
}
if ($pairingCodeFile) {
    $planArgs.Add('--pairing-code-stdin')
}
foreach ($a in $forwardedArgs) { $planArgs.Add($a) }

$dockerPlanArgs = [System.Collections.Generic.List[string]]::new()
$dockerPlanArgs.AddRange([string[]]@('run', '--rm'))
if ($nonInteractive -and $pairingCodeFile) { $dockerPlanArgs.Add('-i') }
elseif (-not $nonInteractive) { $dockerPlanArgs.Add('-it') }
$dockerPlanArgs.Add($RunnerImage)
foreach ($a in $planArgs) { $dockerPlanArgs.Add($a) }

if ($pairingCodeFile) {
    $planRaw = Get-Content -LiteralPath $pairingCodeFile -Raw | & docker @dockerPlanArgs
} else {
    $planRaw = & docker @dockerPlanArgs
}
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$plan = ($planRaw | Out-String) | ConvertFrom-Json
if (-not $plan) { throw 'Setup wizard did not produce a plan.' }

& docker container inspect $plan.container_name *> $null
if ($LASTEXITCODE -eq 0) {
    Write-Host "Stopping existing container $($plan.container_name) (keeping existing data)..."
    & docker rm -f $plan.container_name | Out-Null
}

if ($plan.data_kind -eq 'volume') {
    & docker volume create $plan.data_source | Out-Null
    $mountArg = "type=volume,src=$($plan.data_source),dst=/var/lib/data2dash"
} else {
    New-Item -ItemType Directory -Path $plan.data_source -Force | Out-Null
    $resolvedDataDir = (Resolve-Path -LiteralPath $plan.data_source).Path
    $plan.data_source = $resolvedDataDir
    $mountArg = "type=bind,src=$resolvedDataDir,dst=/var/lib/data2dash"
}

$commonFlags = [System.Collections.Generic.List[string]]::new()
$commonFlags.AddRange([string[]]@('--cpus', "$($plan.cpus)", '--memory', "$($plan.memory_gb)g", '--mount', $mountArg, '-e', "D2D_SERVER_URL=$ServerUrl"))
foreach ($pvar in @('HTTPS_PROXY', 'https_proxy', 'NO_PROXY', 'no_proxy')) {
    $pval = [Environment]::GetEnvironmentVariable($pvar)
    if ($pval) { $commonFlags.AddRange([string[]]@('-e', "$pvar=$pval")) }
}

if ($plan.pairing_code) {
    $pairArgs = [System.Collections.Generic.List[string]]::new()
    $pairArgs.AddRange([string[]]@('run', '--rm', '-i'))
    foreach ($f in $commonFlags) { $pairArgs.Add($f) }
    $pairArgs.AddRange([string[]]@($RunnerImage, 'pair', '--pairing-code-stdin', '--non-interactive'))
    "$($plan.pairing_code)`n" | & docker @pairArgs
    if ($LASTEXITCODE -ne 0) {
        if ($nonInteractive) { exit $LASTEXITCODE }
        $retryArgs = [System.Collections.Generic.List[string]]::new()
        $retryArgs.AddRange([string[]]@('run', '--rm', '-it'))
        foreach ($f in $commonFlags) { $retryArgs.Add($f) }
        $retryArgs.AddRange([string[]]@($RunnerImage, 'pair'))
        & docker @retryArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
}

$setupArgs = [System.Collections.Generic.List[string]]::new()
$setupArgs.AddRange([string[]]@('run', '--rm'))
if ($nonInteractive -and ($apiKeyFile -or $apiKeyStdin)) { $setupArgs.Add('-i') }
elseif (-not $nonInteractive) { $setupArgs.Add('-it') }
foreach ($f in $commonFlags) { $setupArgs.Add($f) }
$setupArgs.AddRange([string[]]@($RunnerImage, 'setup', '--agent', $plan.agent, '--auth', $plan.auth_method))
if ($plan.provider_url) { $setupArgs.AddRange([string[]]@('--provider-url', $plan.provider_url)) }
if ($plan.model) { $setupArgs.AddRange([string[]]@('--model', $plan.model)) }
if ($nonInteractive) { $setupArgs.Add('--non-interactive') }
if ($apiKeyFile -or $apiKeyStdin) { $setupArgs.Add('--api-key-stdin') }

if ($apiKeyFile) {
    Get-Content -LiteralPath $apiKeyFile -Raw | & docker @setupArgs
} else {
    & docker @setupArgs
}
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Starting runner container $($plan.container_name)..."
$runArgs = [System.Collections.Generic.List[string]]::new()
$runArgs.AddRange([string[]]@('run', '-d', '--name', $plan.container_name, '--restart', 'unless-stopped'))
foreach ($f in $commonFlags) { $runArgs.Add($f) }
$runArgs.Add($RunnerImage)
& docker @runArgs | Out-Null
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$connected = $false
for ($attempt = 0; $attempt -lt 30; $attempt++) {
    $st = (& docker inspect --format '{{.State.Status}}' $plan.container_name 2>$null | Out-String).Trim()
    if ($st -ne 'running') {
        Write-Error "Runner container stopped unexpectedly (status: $st)."
        & docker logs --tail 30 $plan.container_name
        exit 1
    }
    $hout = & docker exec $plan.container_name /usr/local/bin/data2dash-runner health 2>$null
    if ($LASTEXITCODE -eq 0 -and ($hout | Out-String) -match '"state":"online"') {
        $connected = $true
        break
    }
    Start-Sleep -Seconds 1
}
if (-not $connected) {
    Write-Error 'Runner did not become online within 30 seconds.'
    & docker logs --tail 30 $plan.container_name
    exit 1
}

New-Item -ItemType Directory -Path $configDir -Force | Out-Null
$cfgObj = [ordered]@{
    server_url = $ServerUrl
    runner_image = $RunnerImage
    container_name = $plan.container_name
    runner_name = $plan.runner_name
    cpus = $plan.cpus
    memory_gb = $plan.memory_gb
    data_kind = $plan.data_kind
    data_source = $plan.data_source
    agent = $plan.agent
    auth_method = $plan.auth_method
}
$cfgObj | ConvertTo-Json | Set-Content -LiteralPath $configFile -Encoding UTF8

$binDir = if ($env:D2D_BIN_DIR) { $env:D2D_BIN_DIR } else { Join-Path $env:LOCALAPPDATA 'data2dash\bin' }
New-Item -ItemType Directory -Path $binDir -Force | Out-Null

$cliPs1 = @'
$ErrorActionPreference = 'Stop'

$ConfigDir = if ($env:D2D_CONFIG_DIR) { $env:D2D_CONFIG_DIR } else { Join-Path $env:APPDATA 'data2dash' }
$ConfigFile = Join-Path $ConfigDir 'runner.json'

function Read-Config {
    if (-not (Test-Path -LiteralPath $ConfigFile)) {
        throw "Data2Dash runner is not configured ($ConfigFile not found)."
    }
    Get-Content -LiteralPath $ConfigFile -Raw | ConvertFrom-Json
}

function Get-MountSpec($cfg) {
    if ($cfg.data_kind -eq 'volume') { return "type=volume,src=$($cfg.data_source),dst=/var/lib/data2dash" }
    return "type=bind,src=$($cfg.data_source),dst=/var/lib/data2dash"
}

function Wait-Online($cname) {
    for ($i = 0; $i -lt 30; $i++) {
        $st = (& docker inspect --format '{{.State.Status}}' $cname 2>$null | Out-String).Trim()
        if ($st -ne 'running') { throw "Runner container is not running (status: $st)." }
        $hout = & docker exec $cname /usr/local/bin/data2dash-runner health 2>$null
        if ($LASTEXITCODE -eq 0 -and ($hout | Out-String) -match '"state":"online"') {
            return ($hout | Out-String).Trim()
        }
        Start-Sleep -Seconds 1
    }
    throw 'Runner did not become online within 30 seconds.'
}

function Invoke-InRunner($cfg, [string[]]$runnerArgs) {
    $st = (& docker inspect --format '{{.State.Status}}' $cfg.container_name 2>$null | Out-String).Trim()
    if ($st -eq 'running') {
        & docker exec -it $cfg.container_name /usr/local/bin/data2dash-runner @runnerArgs
        exit $LASTEXITCODE
    }
    $mspec = Get-MountSpec $cfg
    & docker run --rm -it --mount $mspec -e "D2D_SERVER_URL=$($cfg.server_url)" $cfg.runner_image @runnerArgs
    exit $LASTEXITCODE
}

function Start-Container($cfg) {
    $mspec = Get-MountSpec $cfg
    $runArgs = @('run', '-d', '--name', $cfg.container_name, '--restart', 'unless-stopped', '--cpus', "$($cfg.cpus)", '--memory', "$($cfg.memory_gb)g", '--mount', $mspec, '-e', "D2D_SERVER_URL=$($cfg.server_url)", $cfg.runner_image)
    & docker @runArgs | Out-Null
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

if ($args.Count -eq 0) {
    Write-Host 'Usage: data2dash <status|start|stop|update|logs|login|config|uninstall>'
    exit 1
}

$cmd = $args[0]
$rest = if ($args.Count -gt 1) { [string[]]$args[1..($args.Count - 1)] } else { [string[]]@() }

switch ($cmd) {
    'status' {
        $cfg = Read-Config
        $st = (& docker inspect --format '{{.State.Status}}' $cfg.container_name 2>$null | Out-String).Trim()
        if (-not $st) { $st = 'not_created' }
        Write-Host "Container: $($cfg.container_name) ($st)"
        Write-Host "Server:    $($cfg.server_url)"
        Write-Host "Agent:     $($cfg.agent)"
        Write-Host "Data:      $($cfg.data_source) ($($cfg.data_kind))"
        if ($st -eq 'running') {
            $hout = & docker exec $cfg.container_name /usr/local/bin/data2dash-runner health 2>$null
            if ($LASTEXITCODE -eq 0) { Write-Host "Health:    $(($hout | Out-String).Trim())" }
            else { Write-Host 'Health:    offline or connecting' }
        }
    }
    'start' {
        $cfg = Read-Config
        & docker container inspect $cfg.container_name *> $null
        if ($LASTEXITCODE -eq 0) {
            $st = (& docker inspect --format '{{.State.Status}}' $cfg.container_name | Out-String).Trim()
            if ($st -ne 'running') { & docker start $cfg.container_name | Out-Null }
        } else {
            Start-Container $cfg
        }
        [void](Wait-Online $cfg.container_name)
        Write-Host "Runner $($cfg.container_name) is online."
    }
    'stop' {
        $prune = $rest -contains '--prune'
        $yes = ($rest -contains '--yes') -or ($rest -contains '-y')
        $cfg = Read-Config
        if (-not $prune) {
            & docker container inspect $cfg.container_name *> $null
            if ($LASTEXITCODE -eq 0) { & docker stop $cfg.container_name | Out-Null }
            Write-Host "Runner $($cfg.container_name) stopped. Data in $($cfg.data_source) ($($cfg.data_kind)) was kept."
            exit 0
        }
        $rname = if ($cfg.runner_name) { $cfg.runner_name } else { $cfg.container_name }
        Write-Host 'This will permanently delete:'
        Write-Host "  - Container: $($cfg.container_name)"
        Write-Host "  - Data ($($cfg.data_kind)): $($cfg.data_source)"
        Write-Host "  - Platform runner registration on $($cfg.server_url) (revoked)"
        Write-Host "  - Local config: $ConfigFile"
        if (-not $yes) {
            $typed = Read-Host "Type the runner name ($rname) to confirm"
            if ($typed -ne $rname) {
                Write-Error 'Aborted. Nothing was deleted.'
                exit 1
            }
        }
        try {
            $st = (& docker inspect --format '{{.State.Status}}' $cfg.container_name 2>$null | Out-String).Trim()
            if ($st -eq 'running') { & docker exec $cfg.container_name /usr/local/bin/data2dash-runner revoke }
            else { & docker run --rm --mount (Get-MountSpec $cfg) -e "D2D_SERVER_URL=$($cfg.server_url)" $cfg.runner_image revoke }
        } catch {
            Write-Warning 'Could not reach platform server to revoke runner; continuing local removal.'
        }
        & docker container inspect $cfg.container_name *> $null
        if ($LASTEXITCODE -eq 0) { & docker rm -f -v $cfg.container_name | Out-Null }
        if ($cfg.data_kind -eq 'volume') {
            & docker volume rm -f $cfg.data_source 2>$null | Out-Null
        } elseif (Test-Path -LiteralPath $cfg.data_source) {
            foreach ($sub in @('secrets', 'state', 'projects', 'agent', 'identity.json', 'runner.json')) {
                $p = Join-Path $cfg.data_source $sub
                if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Recurse -Force }
            }
        }
        Remove-Item -LiteralPath $ConfigFile -Force -ErrorAction SilentlyContinue
        Write-Host "Runner $($cfg.container_name) and its data were deleted."
    }
    'update' {
        $cfg = Read-Config
        $newImage = $env:D2D_RUNNER_IMAGE
        for ($j = 0; $j -lt $rest.Count; $j++) {
            if ($rest[$j] -eq '--image' -and $j + 1 -lt $rest.Count) { $newImage = $rest[$j + 1] }
        }
        if (-not $newImage) {
            try {
                $psText = (Invoke-WebRequest -UseBasicParsing -Uri "$($cfg.server_url)/install.ps1").Content
                if ($psText -match "\`$RunnerImage = .*?'([^']+)'") { $newImage = $Matches[1] }
            } catch {}
        }
        if (-not $newImage) { $newImage = $cfg.runner_image }
        if ($env:D2D_SKIP_PULL -ne '1') {
            Write-Host "Pulling $newImage..."
            & docker pull $newImage | Out-Null
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }
        & docker container inspect $cfg.container_name *> $null
        if ($LASTEXITCODE -eq 0) { & docker rm -f $cfg.container_name | Out-Null }
        $cfg.runner_image = $newImage
        $cfg | ConvertTo-Json | Set-Content -LiteralPath $ConfigFile -Encoding UTF8
        Start-Container $cfg
        [void](Wait-Online $cfg.container_name)
        Write-Host "Runner $($cfg.container_name) updated and online."
    }
    'logs' {
        $cfg = Read-Config
        & docker logs @rest $cfg.container_name
        exit $LASTEXITCODE
    }
    'login' {
        $cfg = Read-Config
        Invoke-InRunner $cfg (@('login') + $rest)
    }
    'config' {
        $cfg = Read-Config
        Invoke-InRunner $cfg (@('config') + $rest)
    }
    'uninstall' {
        & $PSCommandPath stop --prune @rest
        Remove-Item -LiteralPath (Join-Path $PSScriptRoot 'data2dash.cmd') -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
        Write-Host 'Data2Dash CLI removed.'
    }
    default {
        Write-Error "Unknown command: $cmd"
        exit 1
    }
}
'@

$ps1Path = Join-Path $binDir 'data2dash.ps1'
$cmdPath = Join-Path $binDir 'data2dash.cmd'
Set-Content -LiteralPath $ps1Path -Value $cliPs1 -Encoding UTF8
Set-Content -LiteralPath $cmdPath -Value "@echo off`r`npowershell -NoProfile -ExecutionPolicy Bypass -File `"%~dp0data2dash.ps1`" %*`r`n" -Encoding ASCII

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not $userPath -or ($userPath -split ';' | Where-Object { $_ -eq $binDir }).Count -eq 0) {
    $newPath = if ($userPath) { "$userPath;$binDir" } else { $binDir }
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
}

Write-Host ''
Write-Host 'Data2Dash runner is installed and online.'
Write-Host "  Container: $($plan.container_name)"
Write-Host "  CLI:       $cmdPath"
