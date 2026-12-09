param(
  [Parameter(Mandatory = $true)][string]$Msi,
  [ValidateSet('x64', 'Arm64')][string]$ExpectedPlatform
)

$ErrorActionPreference = 'Stop'
$package = (Resolve-Path -LiteralPath $Msi).Path
if ($ExpectedPlatform) {
  $installer = New-Object -ComObject WindowsInstaller.Installer
  $summary = $installer.SummaryInformation($package, 0)
  # Summary property 7 is the MSI template, with the platform before the semicolon.
  $template = $summary.Property(7)
  if (($template -split ';', 2)[0] -ne $ExpectedPlatform) {
    throw "Expected an MSI for $ExpectedPlatform, found template '$template'."
  }
  $summary = $null
  $installer = $null
}
$installDir = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Apium Fast Firmware Flasher'
$exe = Join-Path $installDir 'fff.exe'
$desktop = [Environment]::GetFolderPath('CommonDesktopDirectory')
$shortcut = Join-Path $desktop 'Apium Fast Firmware Flasher.lnk'
$originalPath = $env:Path

function Invoke-Installer($Action, $Options) {
  $log = Join-Path $env:RUNNER_TEMP ("fff-msi-" + [Guid]::NewGuid() + ".log")
  $arguments = "$Action `"$package`" /qn /norestart /l*v `"$log`" $Options"
  $result = Start-Process msiexec.exe -ArgumentList $arguments -Wait -PassThru
  if ($result.ExitCode -ne 0) {
    Get-Content -LiteralPath $log
    throw "msiexec $Action returned $($result.ExitCode)."
  }
}

function Get-InstalledPathEntries {
  ([Environment]::GetEnvironmentVariable('Path', 'Machine') -split ';') |
    Where-Object { $_.TrimEnd('\') -eq $installDir }
}

foreach ($withShortcut in @($false, $true)) {
  $options = if ($withShortcut) { 'ADDLOCAL=Cli,DesktopShortcut' } else { '' }
  Invoke-Installer '/i' $options
  try {
    if (@(Get-InstalledPathEntries).Count -ne 1) {
      throw "Expected one machine PATH entry for $installDir."
    }

    # A running shell does not inherit changes made to the machine PATH by MSI.
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
      [Environment]::GetEnvironmentVariable('Path', 'User')
    if ((Get-Command fff.exe -CommandType Application).Source -ne $exe) {
      throw 'PATH did not resolve the installed fff.exe.'
    }
    if ((& fff.exe --version) -notmatch '^fff \d+\.\d+\.\d+$' -or $LASTEXITCODE -ne 0) {
      throw 'The installed fff.exe could not report its version.'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $installDir 'licenses/libwdi.txt') -PathType Leaf)) {
      throw 'The installed package is missing the WinUSB license.'
    }
    if ([IO.File]::ReadAllText((Join-Path $installDir 'fff-installation-msi')) -cne "msi-v1`n") {
      throw 'The installed package is missing its FFF update marker.'
    }

    if ((Test-Path -LiteralPath $shortcut -PathType Leaf) -ne $withShortcut) {
      throw 'The desktop shortcut did not match the selected features.'
    }
    if ($withShortcut) {
      $shell = New-Object -ComObject WScript.Shell
      $link = $shell.CreateShortcut($shortcut)
      if ($link.TargetPath -ne $exe -or $link.Arguments) {
        throw 'The desktop shortcut must open fff.exe without arguments.'
      }
    }
  } finally {
    $env:Path = $originalPath
    Invoke-Installer '/x'
  }
  if ((Get-InstalledPathEntries) -or (Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $shortcut)) {
    throw 'Uninstall left the FFF executable, PATH entry, or shortcut behind.'
  }
}
