# Pico USB flashing and bootloader entry

AFK includes `picoboot` 0.4.0 and `picoboot-nusb` 0.1.0 as Rust libraries.
No external picotool executable, libusb installation, or mounted drive is needed
for `--protocol picoboot`. This uses the ROM PICOBOOT interface on RP2040 and
RP2350 and is compiled for every AFK release target: Windows x64, macOS x64/ARM64,
and Linux musl x64/ARM64/ARMv7.

## Flash

Select the exact board (`pico`, `pico-w`, `pico-2`, `pico-2-w`,
`arduino-nano-rp2040-connect`, or `btt-skr-pico-v1.0`).

```sh
afk flash test-firmware/out/firmware_blink_rp2040.elf --board pico --protocol picoboot
afk flash test-firmware/out/firmware_blink_rp2040.bin --board pico --protocol picoboot
afk flash test-firmware/out/firmware_blink_rp2040.uf2 --board pico --protocol picoboot
```

ELF, BIN, UF2 and Intel HEX are accepted. BIN defaults to `0x10000000`;
`--offset` can select another absolute flash address. ELF and UF2 already carry
addresses. AFK validates ELF architecture, UF2 family and profile flash bounds.
The connection is rechecked before access and the ROM USB family must match.
Actual external flash capacity is not independently measured: select the exact
board profile. RP2350 ELF profiles currently target Arm; the existing UF2 loader
also accepts RP2350 RISC-V family images.

Every touched 4 KiB sector is read before the first erase. Image bytes replace
the corresponding bytes; gaps and neighboring data are preserved. Complete
sectors are programmed as 256-byte pages, read back and compared. After successful
verification AFK requests a ROM reboot to start the application. A requested
restart does not prove the application started.

Picoboot is the default for both CLI and TUI. The TUI exposes all supported
formats in its file browser and path input. To use the mounted-drive route:

```sh
afk flash test-firmware/out/firmware_blink_rp2040.uf2 --board pico --protocol uf2 --allow-unverified
```

This route has no independent readback and does not preserve gaps in touched
sectors. In the TUI, the mounted-drive route requires selecting **Allow
unverified UF2** under **Advanced**.

## Erase

```sh
afk erase --board pico --dry-run
afk erase --board pico --yes
afk erase --board pico --mode full --yes
```

AFK erases and reads back the selected range over Picoboot, then leaves the MCU
in BOOTSEL. Application erase covers the profile's declared flash range. Full
erase requires capacity evidence from the device. The RP2040 helper queries the
flash JEDEC ID from RAM, and RP2350 uses the valid provisioned ROM flash size
when available. Keep connected loads isolated during erase.

## Enter BOOTSEL and restart

```sh
afk detect
afk bootloader --device DEVICE_ID --board pico
afk reset --device DEVICE_ID --board pico
```

Compatible running firmware exposes the Pico SDK USB reset interface
(class/subclass/protocol `FF/00/01`). AFK requests BOOTSEL automatically before
flashing, then waits up to 15 seconds (or `--wait-for-bootloader SECONDS`) for
the ROM device at the same physical USB location. No serial port is required.
The bootloader command also works without a mounted BOOTSEL drive.
`afk reset` starts the application from the ROM or resets compatible running firmware.

Firmware without the reset interface needs manual BOOTSEL entry. The Nano
Connect's existing 1200-baud entry remains available. For manual entry with AFK
already waiting, pass `--wait-for-bootloader 30`. Remove BOOT/REC straps as
required by the board. Multiple matching boards require explicit selection.

## Blink firmware

```sh
task build-firmware -- --rp2040 --rp2040-pico-w --rp2040-nano-connect --rp2040-skr-pico --rp2350 --rp2350-pico-2-w
```

All six variants produce and validate BIN, ELF, UF2 and HEX in
`test-firmware/out/`. They blink every 500 ms and expose the SDK-compatible reset
interface. Pico W and Pico 2 W use an external LED on GP15 for this fixture.
Their Microsoft OS 2.0 descriptors request automatic WinUSB binding.
They use the shared private-test PID `1209:0001` with distinct product names;
this PID is for private tests only, as with the Due test firmware.

Windows needs WinUSB on the ROM PICOBOOT interface and on a running firmware's
reset interface. Bind only the intended vendor interface if a board's drivers
do not install automatically; keep mass-storage and CDC drivers on their own
interfaces. Linux needs USB device access, but Picoboot does not need a mounted
drive. macOS uses its built-in USB access. See [permissions](permissions.md).

Host tests cover sparse preservation, verification failure, cancellation,
selection and all firmware formats. Physical USB/driver validation on the host
and board combinations remains pending; see [hardware validation](hardware-validation.md).

References: [picoboot](https://github.com/piersfinlayson/picoboot),
[Pico SDK reset protocol](https://github.com/raspberrypi/pico-sdk/blob/master/src/common/pico_usb_reset_interface_headers/include/pico/usb_reset_interface.h),
[picotool](https://github.com/raspberrypi/picotool).
