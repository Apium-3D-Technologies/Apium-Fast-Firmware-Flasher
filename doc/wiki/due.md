# Arduino Due

## Flash the SAM3X8E

```text
fff info --mc Due
fff flash due firmware.bin
fff flash due firmware.elf --port COM34
```

`fff info --mc Due` reads USB descriptors without opening a serial port. `due` and
`arduino-due` select the connected profile for the current command. If more
than one connection matches, select one in the menu or pass `--port` or
`--device`. FFF never pairs two USB connections based on proximity or saves
a preferred port. A ROM USB ID alone is only a candidate. FFF checks the
SAM3X8E chip ID before programming. A SAM-BA upload erases both flash banks.

| Connection | What to expect |
| --- | --- |
| Native USB, application running | The firmware must support entering ROM. A 1200-baud request can erase the sketch. FFF follows the same USB location through a change of port number. |
| Native USB, SAM-BA ROM | Ready for a first upload. Use `fff info due --port COM39 --no-reset` to read the chip first. |
| Programming USB | The ATmega16U2 remains connected while the SAM3X restarts. A 1200-baud request can erase the SAM3X before readback. The bridge staying online does not prove that the new sketch started. |

### No Native USB port visible

Use the Native connector with a data cable. For a blank board, wait for the
ROM port. If no ROM appears, start the following command and wait for its
prompt. In the TUI use **Flash → B → Arduino Due (Native USB Port)**.
Select the connection in **MCU Info** for passive USB details. Press **R** for an active MCU read, which may reset the board.

```text
fff flash arduino-due-native firmware.bin --wait-for-bootloader 60
```

**ERASE deletes the installed application.** Only if that is acceptable,
hold ERASE briefly with power on, release it and press RESET. FFF waits for
a newly arrived SAM-BA endpoint. If several appear, select the intended
one explicitly. An unresponsive sketch with no usable USB interface cannot
be switched to ROM over that cable by host software alone.

## Service the Programming Port (experimental)

The Programming Port uses a separate ATmega16U2. A normal `fff flash due`
or `fff bootloader due` targets the SAM3X. Stock bridges have no known
software command to enter DFU. For the documented hardware route see
[Arduino's 16U2 ISP guide](https://docs.arduino.cc/tutorials/due/upgrading-16u2-due).
For the implementation see the [stock bridge source](https://github.com/arduino/ArduinoCore-sam/tree/790ff2c852bf159787a9966bddee4d9f55352d15/firmwares/atmega16u2).

The following maintenance workflows are experimental. The RAM-only check
has run on a Due. Physical ISP transfers and bridge DFU updates still need
bench validation. Keep an external AVR programmer available for recovery.
A failed write may require it. Never interrupt power during a write.

### Install bundled firmware

Open **Flash Bootloader** and press **Enter** on either Due port. This
first step only displays instructions for the selected connection.

- **Stock Programming Port** — Move the board end of the cable to Native USB
  on the same Due. Keep the computer end connected and press **Enter** to
  check that USB socket. The stock serial bridge cannot start its own DFU.
- **Native USB** — With the recognized FFF Blink 1.02 firmware, press
  **Enter** again to stop the sketch and start SAM-BA without erasing flash.
  For other applications, follow the manual recovery instructions above.
  Using ERASE deletes the sketch.
- **Native SAM-BA** — Check the target board and [ISP wiring](#wired-isp-via-the-sam3x)
  before pressing **Enter** on the final review to install both images. To resume a preserved
  sketch without installing, use **Reset Controller** on the ROM port.
- **16U2 DFU or running FFF Bridge** — Review the board and press **Enter**
  to install the application only.

If you change USB sockets or the physical port cannot be identified, press
**Esc** and select the new connection manually. FFF checks the installed application
against the selected model before writing. Unknown images, blank chips,
read protection and mismatched boards stop installation.

FFF includes a 4 KiB USB loader and separate 12 KiB bridge applications
for Due, Uno R3 and Mega 2560 R3 with ATmega16U2. A DFU update preserves
the existing boot section. Only a wired ISP installation replaces the
bootloader. This menu programs the interface chip. For normal sketch
uploads use Flash Firmware. For ROM entry use `fff bootloader`.

```text
fff info --mc Due
fff info --mc Due --flash-bootloader --device <DFU-ID>
fff info --mc Due --check resources/bridge/due.bin --bootloader resources/bridge/loader.bin
```

`--micro-controller` is also accepted. Use `fff info --help` for all options.
The firmware runs offline from the executable. Developers can rebuild with
`python scripts/build_due_tools.py bridge` using AVR GCC 7.3.0 and the
checksum-pinned LUFA archive. See `fff info --mc Due --bridge-license`.
USB ID `1209:0001` is for private testing only. The revision distinguishes
the three bridge models independently of the USB product name.

### Wired ISP via the SAM3X

Enter the Native SAM-BA ROM first. Use the actual ROM port from `fff info --mc Due`.
The optional test runs entirely in SRAM without driving pins. Rebuild the
embedded helper with LLVM using `python scripts/build_due_tools.py isp`.

```text
fff info --mc Due --isp-test --port COM39
```

Only use `--wired` after fitting an external level translator between
the 3.3 V SAM3X and the 5 V 16U2. Disconnect other SPI devices. Check the
[Due schematic](https://docs.arduino.cc/resources/schematics/A000056-schematics.pdf)
and the pinout of your revision. Do not feed 5 V into SAM3X pins or tie
the supply rails together. Use a common ground.

| SAM3X | Direction through level translator | 16U2 ICSP |
| --- | --- | --- |
| SPI header MOSI (PA26) | 3.3 V to 5 V | MOSI |
| SPI header SCK (PA27) | 3.3 V to 5 V | SCK |
| SPI header MISO (PA25) | 5 V to 3.3 V | MISO |
| D10 (PC29) | 3.3 V to 5 V | RESET |

```text
fff info --mc Due --backup --wired --port COM39
fff info --mc Due --flash-bootloader --wired --port COM39
fff reset due --port COM39
```

ISP reads all 16 KiB twice. It requires the ATmega16U2 signature,
a recognized Due application for writes, unlocked flash, a 4 KiB boot
section and application reset. If EESAVE is disabled, EEPROM must be
empty. FFF leaves fuses alone. An ISP update erases the entire AVR and
rewrites the boot section, preserving it unless explicitly replaced. The bundled installation replaces it.
The backup is flash only. Check the printed backup path before unplugging.
Resetting the SAM3X resumes a valid application if one is present.

### Later updates through USB

Only the provisioned FFF bridge accepts the software DFU request.
The serial control sequence uses 7O2 at 57600, 38400 and 19200 baud
within 1.5 seconds. Normal UART payloads do not trigger it. FFF waits
for the FFF loader or `03eb:2fef` at the same USB location. An already active DFU device
can be selected directly. On Windows DFU may require WinUSB.

```text
fff info --mc Due --dfu --port COM43
fff info --mc Due --backup --device <DFU-ID>
fff info --mc Due --update resources/bridge/due.bin --device <DFU-ID>
```

DFU backups cover only the 12 KiB application. `fff info --mc Due --restore` accepts
the same images as `update`. Each write saves and checks a backup first
and verifies the result by readback. Use `fff info --mc Due --rename "Lab Due" --device <DFU-ID>`
for a supported stock application in DFU, or supply `--wired --port COM39`
instead. Restoring stock firmware removes the FFF software entry.
Unknown, locked or unreadable bridge applications cannot be updated through
this workflow. Recover those with a separate programmer.

### Name the installed FFF Bridge

```text
fff rename COM43 "Lab Due"
fff rename COM43 --manufacturer Apium --product "Lab Due" --serial LAB-42
```

The Rename USB Device editor uses the same path. FFF waits for a bridge
handshake before sending configuration data. Two EEPROM slots hold three
UTF-16 descriptors, each with a maximum of 30 code units. Use letters A–Z,
digits, hyphens or underscores for serial numbers. The bridge verifies a
checksum and reconnects. A serial change may cause Windows to assign a
different COM number. The USB product and the Windows driver label may differ.
