# Installs a Data2Dash runner on Windows. Run it again to repair or change the runner.
& {
    $ErrorActionPreference = 'Stop'

    $ServerUrl = if ($env:D2D_SERVER_URL) { $env:D2D_SERVER_URL } else { '__D2D_SERVER_URL__' }
    $Image = if ($env:D2D_RUNNER_IMAGE) { $env:D2D_RUNNER_IMAGE } else { '__D2D_RUNNER_IMAGE__' }
    $DockerGuide = 'https://docs.docker.com/desktop/setup/install/windows-install/'

    # The command `data2dash`. Its functions are used here too.
    $CommandText = @'
__D2D_COMMAND__
'@
    $OnlyFunctions = $true
    . ([scriptblock]::Create($CommandText))

    function Show-InstallerUsage {
        Write-Host @"
Installs a Data2Dash runner on this machine, or repairs it.

  irm $ServerUrl/install.ps1 | iex
  & ([scriptblock]::Create((irm $ServerUrl/install.ps1))) [options]

Options:
  --pairing-code CODE        The code that the app shows for a new runner
  --pairing-code-file FILE   Reads the code from a file
  --agent claude|codex       The AI program
  --auth METHOD              The sign-in
                             For claude: api-key, claude-plan, anthropic-console
                             For codex: api-key, azure-openai, custom-provider, chatgpt-device
  --api-key-file FILE        Reads the API key from a file
  --api-key-stdin            Reads the API key from standard input
  --provider-url URL         Address, for custom-provider and azure-openai
  --model NAME               Model or Azure deployment, for custom-provider and azure-openai
  --cpus N                   CPU cores for the runner
  --memory GB                Memory for the runner, at least 4
  --volume NAME              Docker volume for the data
  --data-dir FOLDER          Folder for the data. It must be new or empty
  --name NAME                Name of the container
  --server-url URL           Address of the Data2Dash server
  --non-interactive          Asks nothing
"@
    }

    # The caller must not capture the output, because then the prompts are not shown.
    function Invoke-InTerminal([string]$Problem, [string[]]$Arguments) {
        Invoke-Docker (@('run', '--interactive', '--tty') + $Arguments)
        Assert-Docker $Problem
    }

    function Get-QuestionOptions {
        '--name', $questions, $Image, 'wizard', '--plan', '/run/data2dash/plan.env'
        '--server-url', $ServerUrl, '--host-cpus', "$cpus", '--host-mem-mb', "$memory"
        if ($code) { '--pairing-code-ready' }
        if ($key) { '--api-key-ready' }
        $found = @('claude', 'codex' | Where-Object { Get-Command $_ -ErrorAction SilentlyContinue })
        if ($found.Count -eq 2) { '--suggest-agent', 'both' }
        elseif ($found.Count -eq 1) { '--suggest-agent', $found[0] }
        if ($repair) {
            '--existing-name', $Runner.NAME, '--existing-cpus', $Runner.CPUS
            '--existing-memory', $Runner.MEMORY_GB
            '--existing-data-kind', $Runner.DATA_KIND, '--existing-data-source', $Runner.DATA_SOURCE
            $json = Get-DockerText (@('run', '--rm') + @(Get-RunOptions) + @($Image, 'config', '--json'))
            if ($LASTEXITCODE -eq 0 -and $json -and $json -ne 'null') {
                $current = $json | ConvertFrom-Json
                '--existing-agent', $current.agent, '--existing-auth', $current.auth_method
            }
        }
    }

    # The answers are in a file of the container, because its terminal shows the prompts.
    function Read-Plan {
        $folder = Join-Path ([IO.Path]::GetTempPath()) $questions
        [void](New-Item -ItemType Directory -Path $folder)
        try {
            [void](Invoke-Docker 'cp', "${questions}:/run/data2dash/plan.env", $folder)
            Assert-Docker 'The setup gave no answers.'
            Read-Values ([IO.File]::ReadAllLines((Join-Path $folder 'plan.env')))
        } finally {
            Remove-Item -LiteralPath $folder -Recurse
        }
    }

    # Docker needs the whole path.
    function Resolve-Folder([string]$Path) {
        $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    }

    function Connect-Runner([string]$Code) {
        $pair = @(Get-RunOptions) + @($Runner.IMAGE, 'pair')
        if ($Code) {
            Send-ToDocker $Code (@('run', '--rm', '--interactive') + $pair + '--pairing-code-stdin' + '--non-interactive')
        } else {
            Invoke-Docker (@('run', '--rm') + $pair + '--non-interactive')
        }
        # 3 means that the runner needs another code.
        if ($LASTEXITCODE -eq 3 -and $interactive) {
            Invoke-InTerminal 'The runner is not paired.' (@('--rm') + $pair)
        }
        if ($LASTEXITCODE -eq 3) {
            throw 'The runner is not paired. Create a code in the app and pass it with --pairing-code.'
        }
        Assert-Docker 'The runner is not paired.'
    }

    function Invoke-SetupSignIn([hashtable]$Plan, [string]$Key) {
        $setup = @(Get-RunOptions) + @($Runner.IMAGE, 'setup', '--agent', $Plan.AGENT, '--auth', $Plan.AUTH_METHOD)
        if ($Plan.PROVIDER_URL) { $setup += '--provider-url', $Plan.PROVIDER_URL }
        if ($Plan.MODEL) { $setup += '--model', $Plan.MODEL }
        $problem = if ($repair) { 'The runner from before was not changed.' }
        else { 'The runner is not signed in. Run the installer again to go on.' }
        if ($Key) {
            Send-ToDocker $Key (@('run', '--rm', '--interactive') + $setup + '--non-interactive' + '--api-key-stdin')
            if ($LASTEXITCODE -eq 0) { return }
        }
        if ($interactive) {
            Invoke-InTerminal $problem (@('--rm') + $setup)
        } elseif (-not $Key) {
            Invoke-Docker (@('run', '--rm') + $setup + '--non-interactive')
        }
        Assert-Docker $problem
    }

    function Install-Command {
        [void](New-Item -ItemType Directory -Path $binDir -Force)
        [IO.File]::WriteAllText((Join-Path $binDir 'data2dash.ps1'), $CommandText)
        [IO.File]::WriteAllText((Join-Path $binDir 'data2dash.cmd'),
            "@powershell -NoProfile -ExecutionPolicy Bypass -File `"%~dp0data2dash.ps1`" %*`r`n")
        if ($env:OS -ne 'Windows_NT') { return }
        $path = [Environment]::GetEnvironmentVariable('Path', 'User')
        if (($path -split ';') -notcontains $binDir) {
            [Environment]::SetEnvironmentVariable('Path', "$path;$binDir".TrimStart(';'), 'User')
            Write-Host "$binDir is in your PATH now. Open a new terminal to use it."
        }
    }

    # --- Options

    $interactive = $true
    $code = ''
    $key = ''
    $options = @()
    for ($i = 0; $i -lt $args.Count; $i++) {
        $name, $value = "$($args[$i])" -split '=', 2
        if ($name -in '--pairing-code', '--pairing-code-file', '--api-key-file', '--server-url' -and $null -eq $value) {
            $i++
            if ($i -ge $args.Count) { throw "$name needs a value." }
            $value = "$($args[$i])"
        }
        switch ($name) {
            { $_ -in '-h', '--help' } {
                Show-InstallerUsage
                return
            }
            '--non-interactive' { $interactive = $false }
            '--api-key-stdin' {
                $key = [Console]::In.ReadLine()
                if (-not $key) { throw 'Standard input has no API key.' }
            }
            '--api-key' { throw 'A key on the command line can be seen by others. Use --api-key-file.' }
            '--pairing-code' { $code = $value }
            '--pairing-code-file' { $code = Read-FirstLine $value }
            '--api-key-file' { $key = Read-FirstLine $value }
            '--server-url' { $ServerUrl = $value }
            default { $options += "$($args[$i])" }
        }
    }

    # --- Checks, before anything is changed

    if (-not $Image) { throw "$ServerUrl offers no runner image. Its operator has to set D2D_RUNNER_IMAGE." }
    if ($interactive -and [Console]::IsInputRedirected) {
        throw 'There is no terminal for the questions. Use --non-interactive and options.'
    }
    if (-not (Get-Command docker -ErrorAction SilentlyContinue)) {
        throw "Docker is not installed. Install it, then run this again: $DockerGuide"
    }
    $size = Get-DockerText 'info', '--format', '{{.NCPU}} {{.MemTotal}}'
    Assert-Docker "Docker does not answer. Start Docker Desktop, then run this again: $DockerGuide"
    $cpus, $memory = $size -split ' '
    $memory = [math]::Floor([long]$memory / 1MB)
    # A machine that is sold with 4 GB reports a little less.
    if ($memory -lt 3800) { throw "The runner needs 4 GB of memory. Docker has $memory MB here." }
    $binDir = if ($env:D2D_BIN_DIR) { $env:D2D_BIN_DIR } else { Join-Path $env:LOCALAPPDATA 'data2dash\bin' }

    $repair = Test-Path -LiteralPath $ConfigFile
    if ($repair) {
        Read-Settings
        Complete-InterruptedChange
        Assert-Ours $Runner.NAME
        Assert-OurData
    }
    Get-Image $Image
    $oldName = $Runner.NAME
    $oldPlace = $Runner.DATA_SOURCE
    if (-not $repair) { $Runner.ID = [guid]::NewGuid().ToString('N').Substring(0, 16) }

    # --- Steps 1 to 5: the questions

    $RunId = [guid]::NewGuid().ToString('N')
    $questions = "data2dash-setup-$RunId"
    try {
        if ($interactive) {
            Invoke-InTerminal 'The setup was stopped.' (@(Get-QuestionOptions) + $options)
        } else {
            Invoke-Docker (@('run') + @(Get-QuestionOptions) + '--non-interactive' + $options)
            Assert-Docker 'The setup was stopped.'
        }
        $plan = Read-Plan
    } finally {
        if (Test-Container $questions) { [void](Invoke-Docker 'rm', '--force', '--volumes', $questions) }
    }
    if (-not $code) { $code = $plan.PAIRING_CODE }

    $Runner.NAME = $plan.CONTAINER_NAME
    $Runner.SERVER_URL = $ServerUrl
    $Runner.IMAGE = $Image
    $Runner.CPUS = $plan.CPUS
    $Runner.MEMORY_GB = $plan.MEMORY_GB
    $Runner.DATA_KIND = $plan.DATA_KIND
    $Runner.DATA_SOURCE = if ($plan.DATA_KIND -eq 'bind') { Resolve-Folder $plan.DATA_SOURCE } else { $plan.DATA_SOURCE }
    if ($env:D2D_DOCKER_NETWORK) { $Runner.NETWORK = $env:D2D_DOCKER_NETWORK }
    if ($env:HTTPS_PROXY) { $Runner.HTTPS_PROXY = $env:HTTPS_PROXY }
    if ($env:NO_PROXY) { $Runner.NO_PROXY = $env:NO_PROXY }
    if ($env:SSL_CERT_FILE) { $Runner.CA_FILE = $env:SSL_CERT_FILE }
    Assert-Ours $Runner.NAME
    Assert-Ours "$($Runner.NAME)-previous"
    Assert-FreeData

    # --- Step 6: the changes

    try {
        Initialize-Data
        if (-not $repair) {
            # From here on, the installer can go on where it stopped, and `stop --prune` works.
            Save-Settings
            $NewData.Clear()
            Install-Command
        }
        Write-Host ''
        Write-Host 'Step 6 of 6: Pairing and sign-in'
        Connect-Runner $code
        Invoke-SetupSignIn $plan $key
        Write-Host 'Starting the runner...'
        Switch-Container $(if ($oldName) { $oldName } else { $Runner.NAME })
        Invoke-WithoutCtrlC {
            Save-Settings
            Install-Command
        }
    } finally {
        Undo-NewData
    }

    Write-Host ''
    Write-Host "The runner $($Runner.NAME) is online. Look at it with: data2dash status"
    if ($oldPlace -and $oldPlace -ne $Runner.DATA_SOURCE) {
        Write-Host "The data from before stays in $oldPlace."
    }
} @args
