# Third-party notices

FFF is licensed under GPL-3.0-only. Third-party components retain their own licenses.

## Bundled components

| Component | License | Files in the release package |
| --- | --- | --- |
| [AVRDUDE 8.3](https://github.com/avrdudes/avrdude/releases/tag/v8.3) and contributors | GPL-2.0-or-later | `licenses/avrdude.txt`, `avrdude-8.3-source.tar.gz`, `AVRDUDE-SHA256.txt` |
| [Espressif ESP8266 RAM flasher stub v2.0.0](https://github.com/espressif/esp-flasher-stub/releases/expanded_assets/v2.0.0) · © 2025 Espressif Systems (Shanghai) CO LTD | MIT | `licenses/esp-flasher-stub.txt` |
| Rust dependencies and their contributors | See index | `licenses/rust-dependencies.txt` and `licenses/rust/` |

## Native AVRDUDE dependencies

| Source | Version | License |
| --- | --- | --- |
| [libusb](https://github.com/libusb/libusb) | 1.0.29 | LGPL-2.1-or-later |
| [HIDAPI](https://github.com/libusb/hidapi) | 0.15.0 | BSD-3-Clause option |
| [libftdi](https://www.intra2net.com/en/developer/libftdi/) by Intra2net and contributors | 1.5 | C library LGPL-2.1-only, with additional MIT terms in `ftdi_stream.c`. The source archive also includes the C++ wrapper under GPL-2.0 with its upstream exception. |

- macOS arm64 and Linux use native builds. Windows x64, Windows ARM64, and macOS x64 use pinned upstream AVRDUDE binaries.
- The release directory `sources/native-dependencies/` includes source archives with upstream licenses, checksums in `helpers.toml`, and build instructions in `REBUILD.md`.

## Direct Rust dependencies

| License | Crates |
| --- | --- |
| MIT | `crossterm`, `hidapi` (Rust crate), `ratatui`, `zip` |
| MPL-2.0 | `serialport`, `stm32-uart-loader` |
| MIT OR Apache-2.0 | `anyhow`, `base64`, `clap`, `clap_mangen`, `ctrlc`, `dfu-core`, `dfu-nusb`, `espflash`, `flate2`, `futures-core`, `libc`, `md-5`, `nusb`, `object`, `picoboot`, `picoboot-nusb`, `pollster`, `probe-rs`, `serde`, `serde_json`, `sha2`, `tar`, `tempfile`, `thiserror`, `toml`, `windows-sys` |

The release index records versions and licenses for direct and transitive crates.
The source checkout pins them in `Cargo.lock`.

## Windows installer artwork

The MSI banner and dialog use Apium artwork from the [Apium 3D Viewer installer](https://github.com/Apium-3D-Technologies/Apium-3D-Viewer/tree/5e5e66acf7b26c098ee91c792b34707257f113bb/packaging/windows).
The MSI and desktop shortcut use the FFF application icon.

## Test firmware and implementation references

- MIT firmware crates include `usb-device` and `usbd-serial`. Dual MIT/Apache-2.0 crates include Embassy, `cortex-m`, `cortex-m-rt`, `embedded-hal`, `esp-hal`, `esp-bootloader-esp-idf`, and `smart-leds`. Exact versions are in `test-firmware/Cargo.lock`.
- Kevin O'Connor and Klipper contributors provided GPL-3.0 SAM3X references. [USB FIFO](https://github.com/Klipper3d/klipper/blob/master/src/atsam/sam3_usb.c) · [Chip ID](https://github.com/Klipper3d/klipper/blob/master/src/atsam/chipid.c)
- Board and protocol references include the [Arduino cores](https://github.com/arduino), [Raspberry Pi SDK](https://github.com/raspberrypi/pico-sdk), [UF2 specification](https://github.com/microsoft/uf2), [BOSSA](https://github.com/shumatech/BOSSA), [STMicroelectronics](https://www.st.com/), and [Microchip](https://www.microchip.com/).

## Embedded Windows WinUSB installer

Official Windows builds include libwdi 1.5.1, commit
`9b23b82a2dd1cbffc16d46c212f92c6bf8c0c602`, under LGPL-3.0-or-later.
The Windows bundle includes its license and corresponding source in
`licenses/libwdi.txt` and `sources/winusb-helper/`. The FFF helper and its
inbox-only build patch are available there for rebuilding or relinking against
a modified libwdi. No proprietary kernel driver is distributed by this helper;
it configures Microsoft's inbox WinUSB driver.
