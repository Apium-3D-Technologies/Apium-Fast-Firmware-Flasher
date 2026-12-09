param([string]$LocalBinary)

# Keep installer variables local when invoked through the README pipeline.
& {
  $ErrorActionPreference = 'Stop'

  if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'This installer requires Windows.'
  }

  function Get-ReleaseBinary {
    param([string]$WorkDir)

    # Under WOW64, Windows can report the native CPU in PROCESSOR_ARCHITEW6432.
    $architecture = $env:PROCESSOR_ARCHITEW6432
    if (-not $architecture) {
      $architecture = $env:PROCESSOR_ARCHITECTURE
    }
    $arch = switch ($architecture) {
      'AMD64' { 'amd64' }
      'ARM64' { 'arm64' }
      default { throw "Unsupported Windows architecture: $architecture. FFF publishes x64 and ARM64 builds." }
    }

    $curl = Join-Path ([Environment]::SystemDirectory) 'curl.exe'
    if (-not [IO.File]::Exists($curl)) {
      throw 'curl.exe is required to download FFF.'
    }

    # Ignore local curl settings and allow only HTTPS, including asset redirects.
    function Invoke-GitHubCurl {
      & $curl -q --fail --silent --show-error --proto '=https' --proto-redir '=https' --connect-timeout 15 --max-time 600 --retry 2 --retry-max-time 600 --max-redirs 8 @args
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
    if ($tag -cnotmatch '\Av(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\z') {
      throw 'GitHub did not return an expected release tag.'
    }
    $assetUrl = "$releaseUrl/download/$tag"
    $manifest = Join-Path $workDir 'checksum.json'
    $status = Invoke-GitHubCurl --no-fail --location --max-filesize 262144 --output "$manifest" --write-out '%{http_code}' "$assetUrl/checksum.json"
    switch ($status) {
      '200' { $asset = "fff_${tag}_windows_$arch.exe" }
      '404' {
        $asset = "fff_windows_$arch.exe"
        Invoke-GitHubCurl --location --max-filesize 262144 --output "$manifest" "$assetUrl/checksums.json"
      }
      default { throw "Could not download the release checksums (HTTP $status)." }
    }
    if ((Get-Item -LiteralPath $manifest).Length -gt 262144) { throw 'The release manifest is too large.' }
    $checksums = Get-Content -Raw -LiteralPath $manifest | ConvertFrom-Json
    $size = $null
    $limit = 536870912
    if ($null -ne $checksums.PSObject.Properties['schema_version']) {
      if ($checksums.schema_version -ne 1 -or $checksums.version -cne $tag.Substring(1)) {
        throw 'Unsupported release manifest schema or wrong release version.'
      }
      $entries = @($checksums.artifacts | Where-Object {
        $_.os -ceq 'windows' -and $_.arch -ceq $arch -and $_.type -ceq 'binary'
      })
      if ($entries.Count -ne 1) { throw "Expected one Windows $arch binary in the release manifest." }
      $entry = $entries[0]
      $url = $entry.url
      $prefix = "$assetUrl/"
      $size = $entry.size_bytes
      $expected = $entry.sha256
      if ($url -isnot [string] -or -not $url.StartsWith($prefix, [StringComparison]::Ordinal) -or
          $url.Substring($prefix.Length) -cnotmatch '\A[A-Za-z0-9][A-Za-z0-9._-]*\z' -or
          $expected -cnotmatch '\A[0-9a-f]{64}\z' -or
          ($size -isnot [int] -and $size -isnot [long]) -or $size -lt 1 -or $size -gt $limit) {
        throw 'Invalid Windows release asset.'
      }
      $limit = $size
    } else {
      $url = "$assetUrl/$asset"
      $entry = $checksums.PSObject.Properties[$asset]
      if ($null -eq $entry -or $entry.Value -cnotmatch '\A[0-9a-fA-F]{64}\z') {
        throw "Missing or invalid SHA-256 entry for $asset."
      }
      $expected = $entry.Value
    }

    $binary = Join-Path $workDir 'payload.exe'
    Invoke-GitHubCurl --location --max-filesize $limit --output "$binary" "$url"
    $actualSize = (Get-Item -LiteralPath $binary).Length
    if ($actualSize -gt $limit -or ($null -ne $size -and $actualSize -ne $size)) {
      throw 'Release download size mismatch.'
    }
    $actual = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
    if ($actual -ine $expected) { throw 'Release download SHA-256 mismatch.' }
    return @{ Binary = $binary; Version = " $tag" }
  }

  $binDir = Join-Path $env:LOCALAPPDATA 'FFF'
  $destination = Join-Path $binDir 'fff.exe'
  $workDir = Join-Path $binDir ('.install-' + [Guid]::NewGuid().ToString('N'))
  $version = ''
  $lock = $null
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
    $lock = [IO.File]::Open((Join-Path $binDir '.fff-update.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    if ([IO.File]::Exists($destination)) {
      [IO.File]::Replace($binary, $destination, [NullString]::Value)
    } else {
      [IO.File]::Move($binary, $destination)
    }
    $marker = Join-Path $binDir '.fff-installation'
    if ($LocalBinary) {
      [IO.File]::Delete($marker)
    } else {
      [IO.File]::WriteAllText($marker, "quick-install-v1`n")
    }
  } finally {
    if ($null -ne $lock) { $lock.Dispose() }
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
