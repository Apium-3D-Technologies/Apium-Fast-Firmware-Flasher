# Host setup and release validation

The app and its AVRDUDE helper are built for Windows x64, macOS Intel and
Apple Silicon, and Linux amd64, ARM64 and ARMv7. Installers put `fff` on
the user's PATH. Raspberry Pi OS Lite is a Linux host configuration.

`fff setup --check --offline` inspects the host. The first launch in a
terminal offers the same setup as `fff setup`. Admin approval is requested
for driver or permission changes. Device commands continue to run offline
with the user's normal permissions after setup.

## Windows release inputs

The default catalog offers the exact Silicon Labs CP210x and WCH CH340 CABs
from the Microsoft Update Catalog. The application pins their SHA-256
hashes and checks the Windows catalog signatures before requesting UAC.
For an offline setup, supply the matching CAB with
`fff setup --offline --package cp210x=PATH --yes` or `--package ch340=PATH`.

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

The [FFF WinUSB INF](../windows/fff-winusb.inf) targets only RP2040
Picoboot interface 1 and STM32 ROM DFU. Submit the exact INF for a
Windows-trusted catalog signature. Provide its matching
`fff-winusb.cat` as `FFF_WINUSB_CATALOG_BASE64` for the release or place
it in `FFF_WINDOWS_DRIVER_DIR` for a local Windows build. A deployment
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
`FFF_MACOS_NOTARY_ISSUER`. The test tag `v0.0.0` exercises the native
smoke tests with the build signature.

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
