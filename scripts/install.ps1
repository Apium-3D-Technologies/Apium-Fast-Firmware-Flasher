param([string]$LocalBinary)

# Keep installer variables local when invoked through the README pipeline.
& {
  $ErrorActionPreference = 'Stop'

  if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'This installer requires Windows.'
  }

  function Get-ReleaseBinary {
    param([string]$WorkDir)

    # In 32-bit PowerShell, Windows reports the native CPU in PROCESSOR_ARCHITEW6432.
    $architecture = $env:PROCESSOR_ARCHITEW6432
    if (-not $architecture) {
      $architecture = $env:PROCESSOR_ARCHITECTURE
    }
    if ($architecture -ne 'AMD64') {
      throw "Unsupported Windows architecture: $architecture. FFF publishes an x64 build."
    }

    if (-not (Get-Command curl.exe -CommandType Application -ErrorAction SilentlyContinue)) {
      throw 'curl.exe is required to download FFF.'
    }

    # Ignore local curl settings and allow only HTTPS, including asset redirects.
    function Invoke-GitHubCurl {
      & curl.exe -q --fail --silent --show-error --proto '=https' --proto-redir '=https' --connect-timeout 15 --retry 2 @args
      if ($LASTEXITCODE -ne 0) { throw "GitHub request failed (curl exit code $LASTEXITCODE)." }
    }

    # Read GitHub's latest-release redirect once. Pin both downloads to its tag
    # so publishing another release mid-install cannot mix their versions.
    $releaseUrl = 'https://github.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher/releases'
    $tagPrefix = "$releaseUrl/tag/"
    $releasePage = Invoke-GitHubCurl --head --output NUL --write-out '%{redirect_url}' "$releaseUrl/latest"
    if (-not $releasePage -or -not $releasePage.StartsWith($tagPrefix, [StringComparison]::Ordinal)) {
      throw 'GitHub did not return an expected release URL.'
    }
    $tag = $releasePage.Substring($tagPrefix.Length)
    if ($tag -cnotmatch '\Av[0-9][0-9A-Za-z.+-]*\z') { throw 'GitHub did not return an expected release tag.' }
    $assetUrl = "$releaseUrl/download/$tag"
    $manifest = Join-Path $workDir 'checksum.json'
    $status = Invoke-GitHubCurl --no-fail --location --output "$manifest" --write-out '%{http_code}' "$assetUrl/checksum.json"
    switch ($status) {
      '200' { $asset = "fff_${tag}_windows_amd64.exe" }
      '404' {
        $asset = 'fff_windows_amd64.exe'
        Invoke-GitHubCurl --location --output "$manifest" "$assetUrl/checksums.json"
      }
      default { throw "Could not download the release checksums (HTTP $status)." }
    }
    $checksums = Get-Content -Raw -LiteralPath $manifest | ConvertFrom-Json
    $entry = $checksums.PSObject.Properties[$asset]
    if ($null -eq $entry -or $entry.Value -cnotmatch '\A[0-9a-fA-F]{64}\z') {
      throw "Missing or invalid SHA-256 entry for $asset."
    }

    $binary = Join-Path $workDir $asset
    Invoke-GitHubCurl --location --output "$binary" "$assetUrl/$asset"
    $actual = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
    if ($actual -ine $entry.Value) { throw "SHA-256 mismatch for $asset." }
    return @{ Binary = $binary; Version = " $tag" }
  }

  $binDir = Join-Path $env:LOCALAPPDATA 'FFF'
  $destination = Join-Path $binDir 'fff.exe'
  $workDir = Join-Path $binDir ('.install-' + [Guid]::NewGuid().ToString('N'))
  $version = ''
  [IO.Directory]::CreateDirectory($workDir) | Out-Null
  try {
    if ($LocalBinary) {
      $binary = Join-Path $workDir 'fff.exe'
      [IO.File]::Copy($LocalBinary, $binary)
    } else {
      $release = Get-ReleaseBinary $workDir
      $binary = $release.Binary
      $version = $release.Version
    }

    # Keep staging and destination on the same filesystem for atomic replacement.
    if ([IO.File]::Exists($destination)) {
      [IO.File]::Replace($binary, $destination, [NullString]::Value)
    } else {
      [IO.File]::Move($binary, $destination)
    }
  } finally {
    Remove-Item -LiteralPath $workDir -Recurse -Force
  }

  # Keep existing PATH entries and their registry type, including references
  # such as %USERPROFILE% in an expandable user PATH.
  $pathChanged = $false
  $environmentKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
  try {
    $userPath = $environmentKey.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
    $pathKind = 'String'
    if ($null -ne $userPath) {
      $pathKind = $environmentKey.GetValueKind('Path')
    }
    $resolvedUserPath = $environmentKey.GetValue('Path', '')
    if ($binDir -notin ($resolvedUserPath -split ';')) {
      $userPath = (@($userPath, $binDir) | Where-Object { $_ }) -join ';'
      $environmentKey.SetValue('Path', $userPath, $pathKind)
      $pathChanged = $true
    }
  } finally {
    $environmentKey.Dispose()
  }

  # Update this PowerShell session and tell Explorer to reload the user environment.
  if ($binDir -notin ($env:Path -split ';')) {
    $env:Path = (@($binDir, $env:Path) | Where-Object { $_ }) -join ';'
  }
  if ($pathChanged) {
    if (-not ('Fff.EnvironmentNotification' -as [type])) {
      Add-Type -Namespace Fff -Name EnvironmentNotification -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr wParam,
    string lParam, uint flags, uint timeout, out UIntPtr result);
'@
    }
    # HWND_BROADCAST, WM_SETTINGCHANGE, and SMTO_ABORTIFHUNG.
    $result = [UIntPtr]::Zero
    [Fff.EnvironmentNotification]::SendMessageTimeout(
      [IntPtr]0xffff, 0x001a, [UIntPtr]::Zero, 'Environment', 0x0002, 1000, [ref]$result
    ) | Out-Null
  }

  Write-Output "Installed FFF$version to $destination. Open a new terminal to load any PATH changes."
}
