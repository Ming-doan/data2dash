# data2dash: controls the Data2Dash runner of this machine.
#
# It changes only what it made: containers and volumes with the label data2dash.runner, and
# folders with the file .data2dash-runner. Each names the installation. The installer uses the
# same functions.
$ErrorActionPreference = 'Stop'

$ConfigDir = if ($env:D2D_CONFIG_DIR) { $env:D2D_CONFIG_DIR } else { Join-Path $env:APPDATA 'data2dash' }
$ConfigFile = Join-Path $ConfigDir 'runner.env'
$Marker = '.data2dash-runner'
$DataPath = '/var/lib/data2dash'
$Program = '/usr/local/bin/data2dash-runner'
# The value is the ID of the installation that made the container or the volume.
$Label = 'data2dash.runner'
$SettingNames = 'ID', 'NAME', 'SERVER_URL', 'IMAGE', 'CPUS', 'MEMORY_GB', 'DATA_KIND', 'DATA_SOURCE',
    'NETWORK', 'HTTPS_PROXY', 'NO_PROXY', 'CA_FILE'
$Runner = @{}
# The installer sets this, to find the containers of its run again.
$RunId = ''
$NewData = @{}

# --- Docker

# What a program writes to its error stream must not stop the script, so these set the preference.
function Invoke-Docker([string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    & docker @Arguments
}

function Send-ToDocker([string]$Text, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $Text | & docker @Arguments
}

function Get-DockerText([string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    ((& docker @Arguments 2>$null) -join "`n").Trim()
}

function Assert-Docker([string]$Problem) {
    if ($LASTEXITCODE -ne 0) { throw $Problem }
}

# Ctrl+C is only a key while this runs, so it stops neither the script nor docker.
function Invoke-WithoutCtrlC([scriptblock]$Action) {
    # There is no such setting without a console.
    try { $ctrlC = [Console]::TreatControlCAsInput } catch { $ctrlC = $null }
    if ($null -ne $ctrlC) { [Console]::TreatControlCAsInput = $true }
    try { & $Action } finally {
        if ($null -ne $ctrlC) { [Console]::TreatControlCAsInput = $ctrlC }
    }
}

# --- Settings

function Read-Values([string[]]$Lines) {
    $values = @{}
    foreach ($line in $Lines) {
        $name, $value = $line -split '=', 2
        $values[$name] = $value
    }
    $values
}

function Read-Settings {
    if (-not (Test-Path -LiteralPath $ConfigFile)) { throw "There is no runner here. $ConfigFile is missing." }
    $values = Read-Values ([IO.File]::ReadAllLines($ConfigFile))
    foreach ($name in $SettingNames) { $Runner[$name] = $values[$name] }
    if (-not ($Runner.ID -and $Runner.NAME -and $Runner.DATA_SOURCE)) { throw "$ConfigFile is damaged." }
}

function Save-Settings {
    [void](New-Item -ItemType Directory -Path $ConfigDir -Force)
    [IO.File]::WriteAllLines("$ConfigFile.new", [string[]]($SettingNames | ForEach-Object { "$_=$($Runner[$_])" }))
    Move-Item -LiteralPath "$ConfigFile.new" -Destination $ConfigFile -Force
}

# --- Containers

function Test-Container([string]$Name) {
    [void](Get-DockerText 'container', 'inspect', $Name)
    $LASTEXITCODE -eq 0
}

function Get-State([string]$Name) {
    $state = Get-DockerText 'container', 'inspect', '--format', '{{.State.Status}}', $Name
    if ($state) { $state } else { 'missing' }
}

# Windows PowerShell loses the quotes in an argument, so the labels come as JSON.
function Test-Ours([string]$Name) {
    $labels = Get-DockerText 'container', 'inspect', '--format', '{{json .Config.Labels}}', $Name
    [bool]$labels -and ($labels | ConvertFrom-Json).$Label -eq $Runner.ID
}

function Assert-Ours([string]$Name) {
    if ((Test-Container $Name) -and -not (Test-Ours $Name)) {
        throw "The container $Name was not made by this installation, so it is not touched."
    }
}

function Get-Mount { "type=$($Runner.DATA_KIND),src=$($Runner.DATA_SOURCE),dst=$DataPath" }

# The options of `docker run` that every container of the runner needs.
function Get-RunOptions {
    '--cpus', $Runner.CPUS, '--memory', "$($Runner.MEMORY_GB)g", '--mount', (Get-Mount)
    '--env', "D2D_SERVER_URL=$($Runner.SERVER_URL)"
    if ($RunId) { '--label', "data2dash.run=$RunId" }
    if ($Runner.NETWORK) { '--network', $Runner.NETWORK }
    if ($Runner.HTTPS_PROXY) { '--env', "HTTPS_PROXY=$($Runner.HTTPS_PROXY)" }
    if ($Runner.NO_PROXY) { '--env', "NO_PROXY=$($Runner.NO_PROXY)" }
    if ($Runner.CA_FILE) {
        '--mount', "type=bind,src=$($Runner.CA_FILE),dst=/etc/data2dash-ca.pem,readonly"
        '--env', 'SSL_CERT_FILE=/etc/data2dash-ca.pem'
    }
}

function Start-NewContainer {
    $options = @('run', '--detach', '--name', $Runner.NAME, '--restart', 'unless-stopped') +
        @('--label', "$Label=$($Runner.ID)") +
        @(Get-RunOptions) + $Runner.IMAGE
    [void](Invoke-Docker $options)
    Assert-Docker 'The container did not start.'
}

# The start of a docker command that runs the runner program, in its container when that runs.
function Get-ToolCommand([string[]]$Terminal) {
    Assert-Ours $Runner.NAME
    if ((Get-State $Runner.NAME) -eq 'running') {
        @('exec') + $Terminal + $Runner.NAME + $Program
    } else {
        @('run', '--rm') + $Terminal + @(Get-RunOptions) + $Runner.IMAGE
    }
}

function Wait-Online {
    for ($try = 0; $try -lt 30; $try++) {
        $health = Get-DockerText 'exec', $Runner.NAME, $Program, 'health'
        if ($health -match '"state":"online"') { return }
        if ((Get-State $Runner.NAME) -ne 'running') { break }
        Start-Sleep -Seconds 1
    }
    Write-Host 'The last messages of the runner:'
    Invoke-Docker 'logs', '--tail', '20', $Runner.NAME | Out-Host
    throw "The runner is not online at $($Runner.SERVER_URL)."
}

# Starts the runner with the current settings in the place of container $Old. The old container
# is only set aside. It comes back when the new one does not get online.
function Switch-Container([string]$Old) {
    $before = Get-State $Old
    if ($before -eq 'missing') {
        Start-NewContainer
        Wait-Online
        $NewData.Clear()
        return
    }
    Assert-Ours $Old
    Assert-Ours "$Old-previous"
    $online = $false
    try {
        [void](Invoke-Docker 'stop', $Old)
        Assert-Docker "The container $Old did not stop."
        Invoke-Docker 'rename', $Old, "$Old-previous"
        Assert-Docker "The container $Old could not be set aside."
        Start-NewContainer
        Wait-Online
        $online = $true
        # From here on, the runner lives in the new place.
        $NewData.Clear()
    } finally {
        # Ctrl+C comes here too.
        if (-not $online) { Invoke-WithoutCtrlC { Restore-Container $Old $before } }
    }
    Invoke-WithoutCtrlC { [void](Invoke-Docker 'rm', '--force', '--volumes', "$Old-previous") }
}

function Restore-Container([string]$Old, [string]$Before) {
    if (Test-Ours "$Old-previous") {
        $ours = (Get-DockerText 'ps', '--all', '--filter', "label=$Label=$($Runner.ID)", '--format', '{{.Names}}') -split "`n"
        foreach ($container in $ours) {
            if ($container -ne "$Old-previous") { [void](Invoke-Docker 'rm', '--force', '--volumes', $container) }
        }
        Invoke-Docker 'rename', "$Old-previous", $Old
    }
    if ($Before -eq 'running') { [void](Invoke-Docker 'start', $Old) }
    if ($LASTEXITCODE -eq 0) { Write-Host 'The runner from before is back.' }
}

# A change that was killed, for example by a restart of the machine, leaves the old container
# aside.
function Complete-InterruptedChange {
    if (Test-Ours "$($Runner.NAME)-previous") {
        Write-Host 'The last change was interrupted.'
        Restore-Container $Runner.NAME 'missing'
    }
}

# --- Data

function Test-Volume {
    [void](Get-DockerText 'volume', 'inspect', $Runner.DATA_SOURCE)
    $LASTEXITCODE -eq 0
}

# Whether this installation made the volume or the folder.
function Test-OurData {
    if ($Runner.DATA_KIND -eq 'volume') {
        $labels = Get-DockerText 'volume', 'inspect', '--format', '{{json .Labels}}', $Runner.DATA_SOURCE
        return [bool]$labels -and ($labels | ConvertFrom-Json).$Label -eq $Runner.ID
    }
    $file = Join-Path $Runner.DATA_SOURCE $Marker
    (Test-Path -LiteralPath $file -PathType Leaf) -and
        [IO.File]::ReadAllLines($file) -contains "installation=$($Runner.ID)"
}

# Refuses a volume or a folder that could hold something else, before anything is changed.
function Assert-FreeData {
    if (Test-OurData) { return }
    $source = $Runner.DATA_SOURCE
    if ($Runner.DATA_KIND -eq 'volume') {
        if (Test-Volume) {
            throw "The Docker volume $source exists and was not made by this installation. Choose another name. Nothing was changed."
        }
    } elseif (Test-Path -LiteralPath $source) {
        if (-not (Test-Path -LiteralPath $source -PathType Container)) { throw "$source is not a folder." }
        if (@(Get-ChildItem -LiteralPath $source -Force).Count -gt 0) {
            throw "The folder $source is not empty and does not belong to this installation. Choose a new or empty folder. Nothing was changed."
        }
    }
}

# Makes the place for the data, and keeps in $NewData that this run made it.
function Initialize-Data {
    if (Test-OurData) { return }
    $source = $Runner.DATA_SOURCE
    if ($Runner.DATA_KIND -eq 'volume') {
        $NewData.Origin = 'created'
        [void](Invoke-Docker 'volume', 'create', '--label', "$Label=$($Runner.ID)", $source)
        Assert-Docker 'The volume could not be created.'
        return
    }
    $origin = 'before='
    $parents = @()
    if (-not (Test-Path -LiteralPath $source)) {
        $origin = 'created'
        $parent = Split-Path -Parent $source
        while ($parent -and -not (Test-Path -LiteralPath $parent)) {
            $parents += $parent
            $parent = Split-Path -Parent $parent
        }
        [void](New-Item -ItemType Directory -Path $source -Force)
    }
    [IO.File]::WriteAllText((Join-Path $source $Marker),
        "This folder belongs to a Data2Dash runner. Do not delete this file.`ninstallation=$($Runner.ID)`n$origin`n")
    $NewData.Parents = $parents
    $NewData.Origin = $origin
}

# Gives a place back when this run made it. Everything in it is from this run, also the pairing.
function Undo-NewData {
    $origin = $NewData.Origin
    $parents = $NewData.Parents
    $NewData.Clear()
    if (-not $origin) { return }
    # Ctrl+C must not stop this half way.
    Invoke-WithoutCtrlC {
        $source = $Runner.DATA_SOURCE
        Write-Host "Removing what this run made in $source..."
        $containers = (Get-DockerText 'ps', '--all', '--quiet', '--filter', "label=data2dash.run=$RunId") -split "`n"
        foreach ($container in ($containers | Where-Object { $_ })) {
            [void](Invoke-Docker 'rm', '--force', '--volumes', $container)
            if ($LASTEXITCODE -ne 0) { Write-Host "A container is left. Remove it with: docker rm --force $container" }
        }
        [void](Invoke-Docker (@('run', '--rm') + @(Get-RunOptions) + $Runner.IMAGE + 'revoke'))
        if ($LASTEXITCODE -ne 0) {
            Write-Host "The new runner could not be revoked at $($Runner.SERVER_URL). If the app lists it, revoke it there."
        }
        try {
            Remove-Data
            foreach ($parent in $parents) {
                if (@(Get-ChildItem -LiteralPath $parent -Force).Count -gt 0) { break }
                Remove-Item -LiteralPath $parent
            }
            Write-Host "What this run made in $source is removed."
        } catch {
            Write-Host $_
            Write-Host "The clean-up failed. $source ($($Runner.DATA_KIND)) is left and can hold keys. Remove them with:"
            $quoted = "'$($source -replace "'", "''")'"
            if ($Runner.DATA_KIND -eq 'volume') { Write-Host "  docker volume rm $source" }
            elseif ($origin -eq 'created') { Write-Host "  Remove-Item -Recurse -Force -LiteralPath $quoted" }
            else { Write-Host "  Get-ChildItem -Force -LiteralPath $quoted | Remove-Item -Recurse -Force" }
        }
    }
}

function Assert-OurData {
    if (Test-OurData) { return }
    if ($Runner.DATA_KIND -eq 'volume') {
        if (Test-Volume) {
            throw "The volume $($Runner.DATA_SOURCE) was not made by this installation. Nothing was changed."
        }
    } elseif (Test-Path -LiteralPath $Runner.DATA_SOURCE) {
        throw "The folder $($Runner.DATA_SOURCE) has no file $Marker of this installation. Nothing was changed."
    }
}

function Remove-Data {
    $source = $Runner.DATA_SOURCE
    if ($Runner.DATA_KIND -eq 'volume') {
        if (Test-Volume) {
            [void](Invoke-Docker 'volume', 'rm', $source)
            Assert-Docker "The volume $source could not be deleted."
        }
        return
    }
    if (-not (Test-Path -LiteralPath $source)) { return }
    $created = [IO.File]::ReadAllLines((Join-Path $source $Marker)) -contains 'created'
    # Only the names that the runner writes, and as root in a container, which may delete them.
    $script = "set -eu; cd $DataPath; [ -f $Marker ]; " +
        'rm -rf secrets state projects agent identity.json runner.json ' +
        ".identity.json.*-*-*-*-* .runner.json.*-*-*-*-* $Marker"
    Invoke-Docker 'run', '--rm', '--user', '0:0', '--network', 'none', '--entrypoint', '/bin/sh', '--mount', (Get-Mount), $Runner.IMAGE, '-c', $script
    Assert-Docker "The data in $source could not be deleted."
    if (@(Get-ChildItem -LiteralPath $source -Force).Count -gt 0) {
        Write-Host "Other files in $source were kept."
    } elseif ($created) {
        Remove-Item -LiteralPath $source
    }
}

# An image that is named by its digest never changes, so it is loaded only once.
function Get-Image([string]$Image) {
    if ($env:D2D_SKIP_PULL -eq '1') { return }
    if ($Image -like '*@sha256:*') {
        [void](Get-DockerText 'image', 'inspect', $Image)
        if ($LASTEXITCODE -eq 0) { return }
    }
    Write-Host "Loading $Image"
    Invoke-Docker 'pull', $Image | Out-Host
    Assert-Docker 'The image cannot be loaded. Nothing was changed.'
}

# --- Commands

function Show-Status {
    $state = Get-State $Runner.NAME
    Write-Host "Runner:     $($Runner.NAME) ($state)"
    Write-Host "Server:     $($Runner.SERVER_URL)"
    Write-Host "Data:       $($Runner.DATA_SOURCE) ($($Runner.DATA_KIND))"
    Write-Host "Image:      $($Runner.IMAGE)"
    if ($state -ne 'running') { return }
    Assert-Ours $Runner.NAME
    [void](Get-DockerText 'exec', $Runner.NAME, $Program, 'health')
    Write-Host "Connection: $(if ($LASTEXITCODE -eq 0) { 'online' } else { 'offline' })"
    Invoke-Docker 'exec', $Runner.NAME, $Program, 'config', '--non-interactive' | Out-Host
}

function Start-Runner {
    Complete-InterruptedChange
    Assert-Ours $Runner.NAME
    if (Test-Container $Runner.NAME) {
        [void](Invoke-Docker 'start', $Runner.NAME)
        Assert-Docker 'The container did not start.'
    } else {
        Start-NewContainer
    }
    Wait-Online
    Write-Host "The runner $($Runner.NAME) is online."
}

function Stop-Runner([string[]]$Options) {
    $prune = $false
    $yes = $false
    foreach ($option in $Options) {
        switch ($option) {
            '--prune' { $prune = $true }
            { $_ -in '--yes', '-y' } { $yes = $true }
            default { throw "stop does not know $option." }
        }
    }
    $name = $Runner.NAME
    $place = "$($Runner.DATA_SOURCE) ($($Runner.DATA_KIND))"
    Complete-InterruptedChange
    Assert-Ours $name
    if (-not $prune) {
        if (Test-Container $name) {
            [void](Invoke-Docker 'stop', $name)
            Assert-Docker 'The container did not stop.'
        }
        Write-Host "The runner $name is stopped. Its data stays in $place."
        return
    }

    Assert-OurData
    Write-Host 'This deletes for ever:'
    Write-Host "  - the container $name"
    Write-Host "  - the data of the runner in ${place}: keys, passwords, sign-ins, projects"
    Write-Host "  - the pairing with $($Runner.SERVER_URL)"
    if (-not $yes -and (Read-Host "Type the name of the runner ($name) to go on") -ne $name) {
        throw 'The name is not the same. Nothing was deleted.'
    }

    Invoke-Docker (@(Get-ToolCommand) + 'revoke')
    $revoked = $LASTEXITCODE -eq 0
    if (Test-Container $name) {
        [void](Invoke-Docker 'rm', '--force', '--volumes', $name)
        Assert-Docker 'The container could not be deleted.'
    }
    Remove-Data
    Remove-Item -LiteralPath $ConfigFile
    Write-Host "The runner $name and its data are deleted."
    if (-not $revoked) {
        Write-Warning "The runner could not be revoked at $($Runner.SERVER_URL). Revoke it there, in the app."
    }
}

function Update-Runner([string[]]$Options) {
    $image = $env:D2D_RUNNER_IMAGE
    if ($Options.Count -eq 2 -and $Options[0] -eq '--image') {
        $image = $Options[1]
    } elseif ($Options.Count -gt 0) {
        throw 'update knows only --image and a name.'
    }
    if (-not $image) {
        $request = @{ Uri = "$($Runner.SERVER_URL)/install.ps1"; UseBasicParsing = $true }
        if ($Runner.HTTPS_PROXY) { $request.Proxy = $Runner.HTTPS_PROXY }
        $script = (Invoke-WebRequest @request).Content
        if ($script -match "(?m)^\s*\`$Image = .* else \{ '(.+)' \}") { $image = $Matches[1] }
        if (-not $image) { throw "$($Runner.SERVER_URL) names no runner image. Nothing was changed." }
    }
    Complete-InterruptedChange
    if ($image -eq $Runner.IMAGE -and (Get-State $Runner.NAME) -eq 'running') {
        Write-Host "The runner $($Runner.NAME) has the newest version."
        Update-Agent
        return
    }
    Get-Image $image
    $Runner.IMAGE = $image
    Switch-Container $Runner.NAME
    Save-Settings
    Write-Host "The runner $($Runner.NAME) is updated and online."
    Update-Agent
}

# The AI program is in the data folder, so a new image does not bring a new one.
function Update-Agent {
    Invoke-Docker 'exec', $Runner.NAME, $Program, 'update-agent'
    if ($LASTEXITCODE -ne 0) {
        Write-Host 'The AI program was not updated. Run data2dash update again later.'
    }
}

function Read-FirstLine([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "$Path cannot be read." }
    $line = Get-Content -LiteralPath $Path -TotalCount 1
    if (-not $line) { throw "$Path is empty." }
    $line
}

# `login` or `config`. The runner cannot read a file of this machine, so it gets the key itself.
function Invoke-SignIn([string[]]$Arguments) {
    $key = ''
    $rest = @()
    for ($i = 0; $i -lt $Arguments.Count; $i++) {
        $argument = $Arguments[$i]
        if ($argument -eq '--') {
            # The rest belongs to the login command of the vendor.
            $rest += $Arguments[$i..($Arguments.Count - 1)]
            break
        } elseif ($argument -eq '--api-key-file') {
            $i++
            if ($i -ge $Arguments.Count) { throw '--api-key-file needs a file.' }
            $key = Read-FirstLine $Arguments[$i]
        } elseif ($argument.StartsWith('--api-key-file=')) {
            $key = Read-FirstLine $argument.Substring('--api-key-file='.Length)
        } else {
            $rest += $argument
        }
    }
    if ($key) {
        Send-ToDocker $key (@(Get-ToolCommand '--interactive') + $rest + '--non-interactive' + '--api-key-stdin')
    } elseif ([Console]::IsInputRedirected) {
        # A script passes on its own standard input like this, for example for --api-key-stdin.
        Send-ToDocker ([Console]::In.ReadToEnd()) (@(Get-ToolCommand '--interactive') + $rest)
    } else {
        # Not captured, because a program without a terminal shows no prompts.
        Invoke-Docker (@(Get-ToolCommand '--interactive', '--tty') + $rest)
    }
    Assert-Docker 'The sign-in was not changed.'
}

function Show-Usage {
    Write-Host @"
Usage: data2dash <command>

  status                  Shows the runner, its connection and its sign-in
  start                   Starts the runner
  stop                    Stops the runner. All data stays
  stop --prune [--yes]    Deletes the runner, its data and its pairing
  update [--image NAME]   Changes to the version that the server offers
  logs [options]          Shows the log. The options are the ones of docker logs
  login [options]         Signs in again, or in another way
  login -- [options]      The same, with options for the login command of the vendor
  config [options]        Shows or changes the AI program, address and model
  uninstall [--yes]       Like stop --prune, and removes this command

Options of login and config: --agent, --auth, --provider-url, --model, --api-key-file FILE,
--api-key-stdin, --non-interactive
"@
}

function Invoke-Data2Dash([string[]]$Arguments) {
    $command = if ($Arguments.Count -gt 0) { $Arguments[0] } else { 'help' }
    $rest = @($Arguments | Select-Object -Skip 1)
    if ($command -in 'help', '-h', '--help') {
        Show-Usage
        return
    }
    if ($command -notin 'status', 'start', 'stop', 'update', 'logs', 'login', 'config', 'uninstall') {
        throw "There is no command $command. See: data2dash help"
    }
    [void](Get-DockerText 'info')
    Assert-Docker 'Docker does not answer. Start it first.'
    if ($command -ne 'uninstall' -or (Test-Path -LiteralPath $ConfigFile)) { Read-Settings }
    switch ($command) {
        'status' { Show-Status }
        'start' { Start-Runner }
        'stop' { Stop-Runner $rest }
        'update' { Update-Runner $rest }
        'logs' {
            Assert-Ours $Runner.NAME
            Invoke-Docker (@('logs') + $rest + $Runner.NAME)
        }
        'uninstall' {
            if ($Runner.ID) { Stop-Runner (@('--prune') + $rest) }
            Remove-Item -LiteralPath (Join-Path $PSScriptRoot 'data2dash.cmd'), $PSCommandPath
            Write-Host 'The command data2dash is removed.'
        }
        default { Invoke-SignIn (@($command) + $rest) }
    }
}

if (-not $OnlyFunctions) {
    try {
        Invoke-Data2Dash $args
    } catch {
        [Console]::Error.WriteLine("Error: $($_.Exception.Message)")
        exit 1
    }
}
