param(
  [Parameter(Mandatory = $true)][string]$SourceDir,
  [Parameter(Mandatory = $true)][string]$BuildDir,
  [Parameter(Mandatory = $true)][string]$OutputDir,
  [Parameter(Mandatory = $true)][string]$Target
)

$ErrorActionPreference = 'Stop'
$platform = switch ($Target) {
  'x86_64-pc-windows-msvc' { 'x64' }
  'aarch64-pc-windows-msvc' { 'ARM64' }
  default { throw "Unsupported AVRDUDE build target: $Target" }
}

$flex = (Get-Command win_flex.exe -ErrorAction SilentlyContinue)
if (-not $flex) { $flex = Get-Command flex.exe }
$bison = (Get-Command win_bison.exe -ErrorAction SilentlyContinue)
if (-not $bison) { $bison = Get-Command bison.exe }

$cmakeArgs = @(
  '-S', $SourceDir, '-B', $BuildDir, '-A', $platform,
  '-DCMAKE_POLICY_DEFAULT_CMP0091=NEW', '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded',
  "-DFLEX_EXECUTABLE=$($flex.Source)", "-DBISON_EXECUTABLE=$($bison.Source)",
  '-DFORCE_DISABLE_PYTHON_SUPPORT=ON', '-DCMAKE_DISABLE_FIND_PACKAGE_Git=ON',
  '-DUSE_EXTERNAL_LIBS=OFF', '-DBUILD_DOC=OFF', '-DBUILD_SHARED_LIBS=OFF',
  '-DHAVE_LIBELF=0', '-DHAVE_LIBUSB=0', '-DHAVE_LIBUSB_1_0=0', '-DHAVE_LIBUSB_WIN32=0',
  '-DHAVE_LIBHIDAPI=0', '-DHAVE_LIBFTDI=0', '-DHAVE_LIBFTDI1=0',
  '-DHAVE_LIBREADLINE=0', '-DHAVE_LIBSERIALPORT=0'
)
& cmake @cmakeArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& cmake --build $BuildDir --config Release --target avrdude conf --parallel
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
New-Item $OutputDir -ItemType Directory -Force | Out-Null
Copy-Item (Join-Path $BuildDir 'src/Release/avrdude.exe') $OutputDir
Copy-Item (Join-Path $BuildDir 'src/avrdude.conf') $OutputDir
