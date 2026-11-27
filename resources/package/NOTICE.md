# Third-party notices

## Included tool
- **AVRDUDE 8.3**, the AVRDUDE developers and contributors. Embedded AVR programmer,
  GPL-2.0-or-later. Bundles include its license, checksums, and corresponding source archive.
  [Project](https://github.com/avrdudes/avrdude)
- **Espressif ESP8266 RAM flasher stub v2.0.0**, distributed under the MIT
  option. The embedded JSON is verified against the upstream SHA-256 digest.
  [Release assets and checksums](https://github.com/espressif/esp-flasher-stub/releases/expanded_assets/v2.0.0)

## Rust dependencies
Licenses below follow the pinned Cargo package metadata. “MIT / Apache-2.0”
indicates the upstream dual-license choice.

| Projects | Credit and purpose | License |
| --- | --- | --- |
| [anyhow](https://github.com/dtolnay/anyhow), [thiserror](https://github.com/dtolnay/thiserror) | David Tolnay and contributors, error handling | MIT / Apache-2.0 |
| [clap, clap_mangen](https://github.com/clap-rs/clap) | clap contributors, CLI and man pages | MIT / Apache-2.0 |
| [Ratatui](https://github.com/ratatui/ratatui), [Crossterm](https://github.com/crossterm-rs/crossterm) | Florian Dehau, Ratatui developers, T. Post, and contributors, terminal interface | MIT |
| [ctrlc](https://github.com/Detegr/rust-ctrlc), [futures-core](https://github.com/rust-lang/futures-rs), [pollster](https://github.com/zesterer/pollster) | Project contributors and Joshua Barretto, interrupts and async support | MIT / Apache-2.0 |
| [dfu-core](https://github.com/dfu-rs/dfu-core), [dfu-nusb](https://github.com/dfu-rs/dfu-nusb) | Cecile Tonglet, Sjoerd Simons, and contributors, USB DFU | MIT / Apache-2.0 |
| [picoboot, picoboot-nusb](https://github.com/piersfinlayson/picoboot) | Piers Finlayson and contributors, Pico ROM USB flashing | MIT / Apache-2.0 |
| [nusb](https://github.com/kevinmehall/nusb) | Kevin Mehall and contributors, USB discovery and transfers | MIT / Apache-2.0 |
| [serialport](https://github.com/serialport/serialport-rs) | Bryant Mairs, Jesse Braham, and contributors, serial access | MPL-2.0 |
| [stm32-uart-loader](https://github.com/ryankurte/rust-stm32-uart-loader) | Ryan Kurte and contributors, STM32 ROM UART | MPL-2.0 |
| [espflash](https://github.com/esp-rs/espflash) | esp-rs contributors, ESP flashing and bootloader images | MIT / Apache-2.0 |
| [object](https://github.com/gimli-rs/object) | Project contributors, ELF and executable inspection | MIT / Apache-2.0 |
| [Serde](https://github.com/serde-rs/serde), [serde_json](https://github.com/serde-rs/json), [TOML](https://github.com/toml-rs/toml) | Erick Tryzelaar, David Tolnay, and project contributors, configuration and serialization | MIT / Apache-2.0 |
| [sha2](https://github.com/RustCrypto/hashes) | RustCrypto developers, checksums | MIT / Apache-2.0 |
| [md-5](https://github.com/RustCrypto/hashes), [base64](https://github.com/marshallpierce/rust-base64) | RustCrypto and rust-base64 contributors, ESP8266 readback checksum and stub decoding | MIT / Apache-2.0 |
| [flate2](https://github.com/rust-lang/flate2-rs), [tar](https://github.com/composefs/tar-rs), [tempfile](https://github.com/Stebalien/tempfile) | Alex Crichton, Josh Triplett, Steven Allen, and contributors, archives and temporary files | MIT / Apache-2.0 |
| [zip](https://github.com/zip-rs/zip) | ZIP crate authors and contributors, release archives | MIT |
| [libc](https://github.com/rust-lang/libc), [windows-sys](https://github.com/microsoft/windows-rs) | Rust project, Microsoft, and contributors, platform bindings | MIT / Apache-2.0 |

## Test firmware
- **Rust Embedded Community contributors**, `usb-device` and `usbd-serial`, MIT.
  [USB stack](https://github.com/rust-embedded-community/usb-device) · [CDC-ACM](https://github.com/rust-embedded-community/usbd-serial)
- **Kevin O'Connor and Klipper contributors**, SAM3X USB FIFO, unique-ID, and
  bootloader sequences used as implementation references, GPL-3.0.
  [SAM3X USB](https://github.com/Klipper3d/klipper/blob/master/src/atsam/sam3_usb.c) · [Chip ID](https://github.com/Klipper3d/klipper/blob/master/src/atsam/chipid.c)
- **Embassy contributors**, `embassy-rp`, `embassy-stm32`, `embassy-time`, and
  `embassy-futures` and `embassy-usb`, MIT / Apache-2.0. [Project](https://github.com/embassy-rs/embassy)
- **Rust Embedded contributors**, `cortex-m`, `cortex-m-rt`, and `embedded-hal`,
  MIT / Apache-2.0. [Cortex-M](https://github.com/rust-embedded/cortex-m) · [Embedded HAL](https://github.com/rust-embedded/embedded-hal)
- **esp-rs contributors**, `esp-hal` and `esp-bootloader-esp-idf`, MIT / Apache-2.0.
  [Project](https://github.com/esp-rs/esp-hal)
- **David Sawatzke, Paul Sajna, and contributors**, `smart-leds`, MIT / Apache-2.0.
  [Project](https://github.com/smart-leds-rs/smart-leds)

## Build tools and technical references
- [Rust, Cargo, and rustup](https://github.com/rust-lang), [Task](https://github.com/go-task/task),
  [CMake](https://github.com/Kitware/CMake), [Flex](https://github.com/westes/flex),
  [Bison](https://www.gnu.org/software/bison/), and [WinFlexBison](https://github.com/lexxmark/winflexbison).
- [Zig](https://github.com/ziglang/zig), [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild),
  [LLVM and LLD](https://github.com/llvm/llvm-project), [cargo-xwin](https://github.com/rust-cross/cargo-xwin),
  [xwin](https://github.com/Jake-Shadle/xwin), and [QEMU](https://www.qemu.org/).
- [GNU AVR toolchain](https://gcc.gnu.org/wiki/avr-gcc), [avr-libc](https://github.com/avrdudes/avr-libc),
  [espup](https://github.com/esp-rs/espup), [Espressif Rust toolchain](https://github.com/esp-rs/rust),
  and [Microsoft Windows SDK](https://developer.microsoft.com/windows/downloads/windows-sdk/).
- [GitHub Actions](https://github.com/actions) and [setup-task](https://github.com/go-task/setup-task).
- [curl](https://github.com/curl/curl), [Git](https://github.com/git/git),
  [GitHub CLI](https://github.com/cli/cli), and [Homebrew](https://github.com/Homebrew/brew).
- [Arduino cores](https://github.com/arduino), [Klipper](https://github.com/Klipper3d/klipper),
  [BOSSA](https://github.com/shumatech/BOSSA), [BIGTREETECH](https://github.com/bigtreetech),
  [Mellow](https://docs.3dmellow.com/), [Raspberry Pi SDK](https://github.com/raspberrypi/pico-sdk),
  [UF2 specification](https://github.com/microsoft/uf2), [STMicroelectronics](https://www.st.com/),
  and [Microchip](https://www.microchip.com/) supply board definitions, protocol references, and datasheets.

The [application lockfile](../Cargo.lock) and [firmware lockfile](../test-firmware/Cargo.lock) record all resolved packages, including
transitive dependencies. Release archives include a versioned Rust dependency
index and upstream license and notice files under `licenses/`.

## Debug probes and native programmer libraries
- **probe-rs contributors**, `probe-rs` and `probe-rs-target`, MIT / Apache-2.0.
  [Project](https://github.com/probe-rs/probe-rs)
- **libusb contributors**, USB access, LGPL-2.1-or-later.
  [Project](https://github.com/libusb/libusb)
- **HIDAPI and hidapi-rs contributors**, HID access, BSD-3-Clause license option
  for native HIDAPI; hidapi-rs uses MIT.
  [Rust bindings](https://github.com/ruabmbua/hidapi-rs)
  [Project](https://github.com/libusb/hidapi)
- **Intra2net and libftdi contributors**, FTDI access, LGPL-2.1 license.
  [Project](https://www.intra2net.com/en/developer/libftdi/)

Source-built macOS ARM and Linux helpers use the source archives pinned in
`resources/helpers.toml`. Packages include these source archives and the build
recipe under `sources/native-dependencies/`. Other helper builds use the pinned
upstream AVRDUDE packages; their platform limitations are described in the
[upstream release notes](https://github.com/avrdudes/avrdude/releases/tag/v8.3).
