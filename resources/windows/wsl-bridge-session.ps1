$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$payload = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($request)) |
    ConvertFrom-Json
$name = 'fff-wsl-bridge-' + [Guid]::NewGuid().ToString('N')
$account = New-Object Security.Principal.NTAccount($payload.user)
$sid = $account.Translate([Security.Principal.SecurityIdentifier])
$payload | Add-Member -NotePropertyName pipe -NotePropertyValue $name
$payload | Add-Member -NotePropertyName sid -NotePropertyValue $sid.Value
$childRequest = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes(
    ($payload | ConvertTo-Json -Compress)))

$worker = @'
$ErrorActionPreference = 'Stop'
$payload = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($request)) |
    ConvertFrom-Json
if ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value -ne $payload.sid) {
    exit 1
}

function Quote-Argument([string]$argument) {
    if ($argument -ne '' -and $argument -notmatch '[\s"]') { return $argument }
    $escaped = [regex]::Replace($argument, '(\\*)"', '$1$1\"')
    $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
    return '"' + $escaped + '"'
}

$pipe = New-Object IO.Pipes.NamedPipeClientStream('.', $payload.pipe, 'Out')
try {
    $pipe.Connect(3000)
    $writer = New-Object IO.StreamWriter($pipe, [Text.Encoding]::UTF8)
    try {
        $command = New-Object Diagnostics.Process
        $command.StartInfo.FileName = $payload.exe
        $command.StartInfo.Arguments = ($payload.args | ForEach-Object { Quote-Argument $_ }) -join ' '
        $command.StartInfo.WorkingDirectory = [IO.Path]::GetDirectoryName($payload.exe)
        $command.StartInfo.UseShellExecute = $false
        $command.StartInfo.CreateNoWindow = $true
        $command.StartInfo.RedirectStandardOutput = $true
        $command.StartInfo.RedirectStandardError = $true
        $encoding = [Text.Encoding]::UTF8
        if ($payload.wsl) {
            $command.StartInfo.EnvironmentVariables.Remove('WSL_UTF8')
            $encoding = [Text.Encoding]::Unicode
        }
        $command.StartInfo.StandardOutputEncoding = $encoding
        $command.StartInfo.StandardErrorEncoding = $encoding
        try {
            $command.Start() | Out-Null
            $stdout = $command.StandardOutput.ReadToEndAsync()
            $stderr = $command.StandardError.ReadToEndAsync()
            if (-not $command.WaitForExit(14000)) {
                $command.Kill()
                throw 'Command timed out in the selected Windows session.'
            }
            if (-not [Threading.Tasks.Task]::WaitAll(@($stdout, $stderr), 1000)) {
                throw 'Could not read the command output from the selected Windows session.'
            }
            $reply = @{ status = $command.ExitCode; stdout = $stdout.Result; stderr = $stderr.Result }
        } finally {
            $command.Dispose()
        }
    } catch {
        $reply = @{ status = 1; stdout = ''; stderr = $_.Exception.Message }
    } finally {
        try { $writer.WriteLine(($reply | ConvertTo-Json -Compress)) }
        finally { $writer.Dispose() }
    }
} finally {
    $pipe.Dispose()
}
'@

$script = ('$request = ''{0}''' -f $childRequest) + [Environment]::NewLine + $worker
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
$security = New-Object IO.Pipes.PipeSecurity
$security.AddAccessRule((New-Object IO.Pipes.PipeAccessRule(
    [Security.Principal.WindowsIdentity]::GetCurrent().User, 'FullControl', 'Allow')))
$security.AddAccessRule((New-Object IO.Pipes.PipeAccessRule($sid, 'ReadWrite', 'Allow')))
$pipe = New-Object IO.Pipes.NamedPipeServerStream(
    $name, 'In', 1, 'Byte', 'Asynchronous', 4096, 4096, $security)
$registered = $null
$reader = $null
try {
    $scheduler = New-Object -ComObject 'Schedule.Service'
    $scheduler.Connect()
    $folder = $scheduler.GetFolder('\')
    $task = $scheduler.NewTask(0)
    $task.Principal.UserId = $sid.Value
    $task.Principal.LogonType = 3 # TASK_LOGON_INTERACTIVE_TOKEN
    $task.Principal.RunLevel = 0 # TASK_RUNLEVEL_LUA
    $task.Settings.Hidden = $true
    $task.Settings.DisallowStartIfOnBatteries = $false
    $task.Settings.StopIfGoingOnBatteries = $false
    $task.Settings.StartWhenAvailable = $false
    $task.Settings.ExecutionTimeLimit = 'PT25S'
    $task.Settings.DeleteExpiredTaskAfter = 'PT0S'
    # A past trigger provides expiry if the supervisor exits unexpectedly.
    # StartWhenAvailable is disabled, so the task starts only through RunEx.
    $trigger = $task.Triggers.Create(1)
    $trigger.StartBoundary = (Get-Date).AddDays(-1).ToString('s')
    $trigger.EndBoundary = (Get-Date).AddMinutes(2).ToString('s')
    $action = $task.Actions.Create(0)
    # Task Scheduler can allocate a console before PowerShell reads its
    # window style. Start it inside a headless Windows console instead.
    $action.Path = Join-Path ([Environment]::SystemDirectory) 'conhost.exe'
    $action.WorkingDirectory = [Environment]::SystemDirectory
    $powershell = Join-Path $PSHOME 'powershell.exe'
    $action.Arguments = '--headless "{0}" -NoProfile -NonInteractive -EncodedCommand {1}' -f $powershell, $encoded
    $registered = $folder.RegisterTaskDefinition($name, $task, 2, $sid.Value, $null, 3)
    $connection = $pipe.WaitForConnectionAsync()
    $registered.RunEx($null, 4, $payload.session, $null) | Out-Null # TASK_RUN_USE_SESSION_ID
    if (-not $connection.Wait(8000)) {
        throw 'Could not start the command in the selected Windows session.'
    }
    $reader = New-Object IO.StreamReader($pipe, [Text.Encoding]::UTF8)
    $response = $reader.ReadLineAsync()
    if (-not $response.Wait(17000) -or [string]::IsNullOrEmpty($response.Result)) {
        throw 'The selected Windows session did not return a result.'
    }
    $reply = $response.Result | ConvertFrom-Json
    [Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
    [Console]::Write($reply.stdout)
    [Console]::Error.Write($reply.stderr)
    exit $reply.status
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    if ($registered) {
        try { $registered.Stop(0) } catch {}
        $folder.DeleteTask($name, 0)
    }
    if ($reader) { $reader.Dispose() }
    $pipe.Dispose()
}
