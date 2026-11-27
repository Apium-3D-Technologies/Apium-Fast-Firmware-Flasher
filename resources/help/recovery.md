# Connection and recovery

AFK identifies the connection, controller, and board separately. A USB-UART
bridge name or unplug/replug round does not prove a board model.

Detection reports the operating system, inferred controller candidates, USB
connection type (including Due Native versus Programming), bootloader entry
method, and available operations. A unique supported USB profile selects the
transport automatically. Shared bootloader IDs and generic USB-UART adapters
still require a board selection; AFK does not guess flash layout from an adapter.

On Linux, Flash, Monitor and Bootloader inspect visible process file descriptors
for the selected serial port. If only Klipper owns a recognized target with one
serial endpoint, AFK reports the owner. With explicit TUI approval or
`--allow-klipper-takeover`, AFK deauthorizes and reauthorizes that USB device, rediscovers
the same USB location and identity, then opens the new endpoint. Klipper is not
killed or stopped, but the printer loses its MCU connection and may enter a
shutdown state. Use this only while the printer is idle. Klipper may need a
RESTART after flashing compatible firmware. Other applications are not forcibly
disconnected. Process visibility and write access to the selected Linux USB
`authorized` attribute are required; AFK never invokes sudo automatically.
This takeover path requires hardware validation and is not implemented on
macOS or Windows. If Klipper reopens the port first, the operation fails rather
than bypassing its exclusive lock.

`afk bootloader --device ID` enters an automatically supported bootloader without
a firmware image. For the Due add `--yes`, because bootloader entry may erase
firmware. The Bootloader menu uses the same detection and shows a review first.
Manual BOOT/RESET remains necessary when application firmware does not expose
a supported USB entry mechanism. Rename Device stores an AFK alias; it does not
rewrite USB descriptors or require taking over the serial port.

- Run `afk doctor` for passive discovery. `--active --device ID` opens only the
  selected serial endpoint; operating-system line defaults may reset it.
- Run `afk detect --active --device ID` to identify a selected ROM USB target.
  For serial or debug probing, add `--allow-reset` and choose `--board PROFILE`
  or `--protocol PROTOCOL` when the connection is ambiguous.
- Due: use the Programming port when application firmware disables Native USB.
- Leonardo/Micro/Pro Micro: AFK requests Caterina at 1200 baud. If USB is absent,
  double-tap RESET and select the bootloader. Missing Caterina requires ISP.
- STM32: use BOOT0 plus RESET for a documented ROM transport, or use SWD/JTAG.
  Clear BOOT0 before normal startup. Read protection is never unlocked automatically.
- RP: use BOOTSEL if firmware does not provide a supported reset interface.
- Generic AVR profiles allow external programmers and full-chip erase; they
  deliberately include bootloader space. Board profiles protect that space.

`afk flash image.bin --board stm32f103c8 --protocol swd --probe SELECTOR`

`afk flash image.hex --board atmega328p --protocol avr-programmer --programmer usbasp --port usb --erase chip --yes`

Use a unique programmer serial selector when several USB adapters are attached.
Connect target voltage, ground, data, and reset according to the adapter manual.

`--dry-run --board PROFILE` validates only the local image and memory plan.
It never opens or resets a target. Hardware checks remain pending.
`--report FILE` saves a new JSON report without overwriting an existing file.

A verified image may still fail to boot. A reappeared USB interface does not
prove application behavior. After an interrupted write, identify the target
again and explicitly retry; AFK never blindly repeats destructive operations.

## Erase

The **Erase** menu removes flash without requiring a firmware image. Every
recognized controller remains in the device list; unavailable operations are
gray and cannot be activated. The connection details explain the limitation.

Choose **Keep bootloader** (the default) or **Full flash**, review the address
range and impact, then press **E** to confirm. Keep bootloader is available only
for profiles with explicitly reviewed application bounds. Full flash also
removes flash-resident bootloaders, partition tables and stored settings.
Factory ROM bootloaders cannot be erased. On the Due, both choices erase the
512 KiB application flash and retain SAM-BA in ROM. Erase reports whether AFK
left the ROM transport open, requested a ROM restart, or released the target.
Isolate load power or disconnect motors and heaters before the operation.

```
afk erase --board arduino-due-programming --dry-run --json
afk erase --board arduino-due-programming --port /dev/cu.usbmodem1101 --yes
afk erase --board btt-octopus-v1.1-f446 --device ID --yes
afk erase --board stm32f411ce --protocol swd --probe SELECTOR --mode full --yes
afk erase --board esp32 --port COM4 --mode full --yes --report erase.json
afk erase --board pico --yes
afk erase --board arduino-uno-r3 --port COM4 --allow-inactive-firmware --yes
afk erase --board atmega328p --protocol avr-programmer --programmer usbasp --port usb --mode full --yes
```

Every real erase needs `--yes`. `--dry-run` requires a board profile and neither
opens nor resets hardware. Its ranges are provisional: ESP full erase uses the
actual capacity detected on connection. `--json` reports ranges, mode,
bootloader impact and blank readback verification. Reports are never overwritten.
Interrupting erase can leave only part of the selected range erased.

SAM-BA, supported STM32 ROM/debug transports, ESP, Picoboot and supported AVR
programmers use native erase commands. For supported AVR serial bootloaders,
AFK clears and reads back the application area as pages while preserving the
bootloader range. A full-chip AVR erase uses a programmer. Use direct Picoboot
for verified Pico erase. A UF2 drive copy provides no erase verification.

For the Uno R3 reference profile, the separately confirmed **Deactivation
firmware** strategy installs a small idle image and verifies the whole
application range. The image remains installed. Electrical pin behavior has
not been measured, including during bootloader entry and power transitions.
Keep loads isolated for both blank erase and deactivation.
ESP application-only erase stays disabled until a reliable bootloader layout is
configured. Secure Boot/encryption, protection unlocks and fuse/option-byte
changes are not bypassed. AVR chip erase may erase EEPROM according to EESAVE
and may clear chip lock bits; AFK does not change fuse settings.

The Due's Native USB port depends on the running firmware or its ROM monitor.
AFK requires no custom firmware protocol. If no USB device appears, AFK cannot
send commands over Native USB: use Programming USB, or manually hold ERASE,
release it and press RESET to enter SAM-BA (this removes the current firmware).
Standard 1200-baud Native entry is an erase/bootloader request, never a safe
application reset. Native Reset is available through SAM-BA; application-mode
Native reset requires the physical RESET button or Programming USB.

## TUI navigation

- Esc discards the current dialog and returns home; the last home selection is retained.
- Flash, erase, bootloader entry and reset lock navigation while running. Esc has no effect.
- Q opens a quit warning during an operation. Y requests cancellation and exit after the
  current transfer finishes; N or Enter continues. An interrupted image may be incomplete.
- Text fields and the serial monitor use Ctrl+Q to quit, leaving Q available as input.
- Instructions appear below panels. Panels contain device information and operation status.
