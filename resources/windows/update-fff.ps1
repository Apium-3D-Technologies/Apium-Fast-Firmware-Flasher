$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$payload = $env:FFF_UPDATE_PAYLOAD
$destination = $env:FFF_UPDATE_TARGET
$lock = $null

try {
  $parent = Get-Process -Id ([int]$env:FFF_UPDATE_PARENT) -ErrorAction SilentlyContinue
  if ($null -ne $parent -and -not $parent.WaitForExit(30000)) {
    throw 'Timed out waiting for FFF to exit.'
  }

  $lock = [IO.File]::Open($env:FFF_UPDATE_LOCK, 'OpenOrCreate', 'ReadWrite', 'None')
  if ((Get-FileHash -LiteralPath $payload -Algorithm SHA256).Hash -ine $env:FFF_UPDATE_SHA256) {
    throw 'The verified update payload changed before installation.'
  }
  if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ine $env:FFF_UPDATE_OLD_SHA256) {
    throw 'The FFF installation has changed. Check its version before trying again.'
  }

  if ($env:FFF_UPDATE_TYPE -eq 'msi') {
    $folder = [IO.Path]::GetDirectoryName($destination)
    $msiLog = [IO.Path]::Combine([IO.Path]::GetDirectoryName($payload), 'msi.log')
    $arguments = "/i `"$payload`" /passive /norestart /l*v `"$msiLog`" INSTALLFOLDER=`"$folder`""
    $result = Start-Process -FilePath $env:FFF_UPDATE_MSIEXEC -ArgumentList $arguments -Wait -PassThru
    if ($result.ExitCode -eq 3010) {
      Write-Output 'FFF was updated. Windows needs a restart to finish.'
      exit 0
    }
    if ($result.ExitCode -ne 0) {
      throw "Windows Installer returned $($result.ExitCode). See $msiLog."
    }
  } else {
    $backup = "$destination.old"
    # Other FFF processes, including its short-lived manpage worker, may still
    # hold the executable open just after the caller has exited.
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
  Write-Output 'FFF was updated successfully.'
} catch {
  Write-Output "FFF update failed. $($_.Exception.Message)"
  exit 1
} finally {
  if ($null -ne $lock) { $lock.Dispose() }
  [IO.File]::Delete($payload)
}
