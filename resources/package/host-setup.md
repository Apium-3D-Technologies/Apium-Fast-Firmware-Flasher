# Host setup and release validation

The app and its AVRDUDE helper are built for Windows x64 and ARM64, macOS Intel and
Apple Silicon, and Linux amd64, ARM64 and ARMv7. The Windows MSI puts
`fff` on the system PATH. The install scripts update the user's PATH.
Raspberry Pi OS Lite is a Linux host configuration.

`fff setup --check` inspects the host. The first launch in a
terminal offers local setup. Driver and permission changes can require
administrator approval. Only `fff update` and `fff setup --allow-download`
can download files. Device commands use local packages even with `--nqa`.

FFF generates its manual pages on the first launch, whether opened without
arguments or started with a command. On Linux, startup ensures the user manual
directory is registered in `~/.manpath` for `man-db` so `man fff` can find it
from the same shell.
On macOS, `man` finds the default manual directory when `~/.local/bin` is
on `PATH`. If the directory is outside the shell's search path, open the
page with `man -M "$HOME/.local/share/man" fff`, or use `$XDG_DATA_HOME/man`
when `XDG_DATA_HOME` is set to an absolute path.

## Publishing a GitHub release

Run `task release` from a clean Git branch with Python 3.11 or newer.
It builds `fff` and runs the tests with the checked-in lockfile, then prompts
for a newer version. It updates `Cargo.toml` and `Cargo.lock` together,
creates the version commit and annotated `vX.Y.Z` tag, and pushes the current
branch and tag to the configured `origin` push destinations.

After the builds and smoke tests pass, GitHub Actions publishes `fff - vX.Y.Z`
with binaries and archives named `fff_vX.Y.Z_<os>_<arch>.<ext>`.

Before pushing the first release tag, enable **Release immutability**
under **Settings → General → Releases** in the GitHub repository. GitHub
signs the release attestation when it publishes the release and locks its
tag and assets. The workflow verifies the attestation after publishing.
[Enable release immutability](https://docs.github.com/en/code-security/how-tos/secure-your-supply-chain/establish-provenance-and-integrity/prevent-release-changes)

`cargo xtask prepare-release` writes `checksum.json` from the final binaries
and archives. The v1 manifest has `schema_version`, `version` (SemVer without
the `v` prefix), and an `artifacts` array. Each entry has `os`, `arch`, `type`,
`url`, `sha256` (64 lowercase hex characters), and `size_bytes` (the exact
download size). The `os`, `arch`, and `type` combination is unique. The
current types are `binary`, `msi`, `macos-app-zip`, and `tar-gz`. URLs are
HTTPS download links scoped to the published release tag. The manifest is
the source of download URLs for the updater and the Quick Install scripts.
A `macos-app-zip` download contains one top-level signed `.app` bundle with
`Contents/MacOS/fff`. Its download filename can change independently.

From the repository checkout, verify the release or a downloaded asset using
the GitHub CLI.

```sh
gh release verify v1.0.0
gh release verify-asset v1.0.0 fff_v1.0.0_windows_amd64.msi
```

## Windows release inputs

The default catalog offers the exact Silicon Labs CP210x and WCH CH340 CABs
from the Microsoft Update Catalog. The application pins their SHA-256
hashes and checks the Windows catalog signatures before requesting UAC.
For an offline setup, supply the matching CAB with
`fff setup --package cp210x=PATH --yes` or `--package ch340=PATH`.

When the publisher has redistribution rights for an exact CAB, set
`FFF_REDISTRIBUTE_CP210X` or `FFF_REDISTRIBUTE_CH340` to `true` in the
release configuration. The build downloads and embeds that CAB. A local
build can use `FFF_WINDOWS_DRIVER_DIR` with `cp210x.cab` or `ch340.cab`.
Record the redistribution terms alongside the release approval.

Existing WinUSB installations and the BOOTSEL mass-storage interface work
with an unsigned FFF release. A matching RP2040 UF2 can use the mounted
drive. Direct Picoboot operations require access to interface 1. Setup
reports the interface-specific binding instructions if a signed package
is unavailable. Run `fff setup --prepare-all` to stage available packages
before attaching a device.

The Windows releases include a native [offline WinUSB helper](../windows/winusb-helper/README.md).
The optional [x64 FFF WinUSB INF](../windows/fff-winusb.inf) targets only RP2040
Picoboot interface 1 and STM32 ROM DFU. To ship that fallback, submit the
exact INF for a Windows-trusted catalog signature and provide its matching
`fff-winusb.cat` as `FFF_WINUSB_CATALOG_BASE64` for the release or place it
in `FFF_WINDOWS_DRIVER_DIR` for a local x64 build. A deployment
can also supply the exact INF with `--package winusb=PATH_TO_INF` and
place the matching catalog beside it. Validate the package on a fresh
Windows host with both BOOTSEL interfaces present before advertising
automatic Picoboot setup. Existing WinUSB bindings can be used directly.

## macOS release inputs

By default the release uses an ad-hoc signature verified during packaging.
To enable Developer ID signing, notarization and stapling for a release,
configure the signing identity and credentials below.
Set the repository secrets `FFF_MACOS_CERTIFICATE_P12` and
`FFF_MACOS_CERTIFICATE_PASSWORD` for the Developer ID Application
certificate, and `FFF_MACOS_NOTARY_KEY` for the notarization API key.
Supply the certificate and key as base64. Set the repository variables
`FFF_MACOS_SIGNING_IDENTITY`, `FFF_MACOS_NOTARY_KEY_ID` and
`FFF_MACOS_NOTARY_ISSUER`.

The release installer keeps the signed app intact and links its CLI into
`~/.local/bin`. macOS accessory approval and any vendor driver approval
are managed by macOS. If a USB-UART bridge has no serial endpoint, use
the manufacturer's supported installation path. [Silicon Labs CP210x](https://www.silabs.com/software-and-tools/usb-to-uart-bridge-vcp-drivers)

## Linux and Raspberry Pi

On Linux, `fff setup` installs device-specific udev rules and configures
the selected user's groups. Use `--user ACCOUNT` when provisioning a
regular login directly as root. Reconnect USB devices and open a fresh
login session after group changes.

Test a downloaded release on a headless ARM64 and ARMv7 Raspberry Pi
running Raspberry Pi OS Lite. Connect over SSH and check serial, direct
USB and one supported debug probe as the regular login. Record the
operating system architecture as well as the board and USB transport in
the [hardware validation record](hardware-validation.md).
