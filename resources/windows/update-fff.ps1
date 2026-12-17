$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$payload = $env:FFF_UPDATE_PAYLOAD
$destination = $env:FFF_UPDATE_TARGET
$lock = $null

function Get-FffSha256([string]$path) {
  $hash = [Security.Cryptography.SHA256]::Create()
  $stream = $null
  try {
    $stream = [IO.File]::OpenRead($path)
    return [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '')
  } finally {
    if ($null -ne $stream) { $stream.Dispose() }
    $hash.Dispose()
  }
}

try {
  $lock = [IO.File]::Open($env:FFF_UPDATE_LOCK, 'OpenOrCreate', 'ReadWrite', 'None')
  if ((Get-FffSha256 $payload) -ine $env:FFF_UPDATE_SHA256) {
    throw 'The verified update payload changed before installation.'
  }
  if ((Get-FffSha256 $destination) -ine $env:FFF_UPDATE_OLD_SHA256) {
    throw 'The FFF installation has changed. Check its version before trying again.'
  }

  if ($env:FFF_UPDATE_TYPE -eq 'msi') {
    $folder = [IO.Path]::GetDirectoryName($destination)
    $msiLog = [IO.Path]::Combine([IO.Path]::GetDirectoryName($payload), 'msi.log')
    $arguments = "/i `"$payload`" /passive /norestart MSIRESTARTMANAGERCONTROL=Disable /l*v `"$msiLog`" INSTALLFOLDER=`"$folder`""
    $result = Start-Process -FilePath $env:FFF_UPDATE_MSIEXEC -ArgumentList $arguments -Wait -PassThru
    if ($result.ExitCode -eq 3010) {
      exit 3010
    }
    if ($result.ExitCode -ne 0) {
      throw "Windows Installer returned $($result.ExitCode)."
    }
  } else {
    $backup = "$destination.old"
    # ReplaceFile moves the running executable to the backup. Retry if
    # another process temporarily prevents the rename.
    for ($attempt = 0; ; $attempt++) {
      try {
        [IO.File]::Replace($payload, $destination, $backup)
        break
      } catch [System.IO.IOException] {
        if (-not [IO.File]::Exists($destination) -and [IO.File]::Exists($backup)) {
          [IO.File]::Move($backup, $destination)
          throw
        }
        if ($attempt -ge 19 -or -not [IO.File]::Exists($payload)) { throw }
        Start-Sleep -Milliseconds 250
      }
    }
  }
} catch {
  Write-Output "FFF update failed. $($_.Exception.Message)"
  exit 1
} finally {
  if ($null -ne $lock) { $lock.Dispose() }
}
