# Klipper over CAN and Katapult

Open **Flash Firmware** in the TUI and press **C** for **Klipper CAN**. Select the target and your Klipper firmware. The review shows the board profile, the application start, missing build information and any Klipper services that need to stop.

The initial profiles are BTT EBB36/42 v1.2 with STM32G0B1CB and an 8 KiB Katapult offset, and the non-Pro BTT Octopus v1.1 with STM32F446 and a 32 KiB offset. Katapult uses CAN on the EBB and USB on the Octopus. The Octopus runs Klipper in USB-CAN bridge mode and must be connected by its own USB cable to the machine doing the flash.

The board and adapter combinations still need end-to-end hardware validation.

## Linux printer host

Use the existing SocketCAN interface and Klipper configuration. An MCU shown as **configured** is known to Klipper and may be absent from an active CAN search. The configured name, bus and CAN UUID are still useful for selecting it.

```sh
fff list --can
fff flash klipper.bin --can
fff flash klipper.bin --can-interface can0 --can-uuid 112233aabbcc \
  --board btt-ebb36-42-v1.2-katapult --allow-klipper-stop
```

In the interactive CLI and TUI, FFF asks before stopping a matching Klipper service. Automated calls require `--allow-klipper-stop`. FFF checks the printer for activity before stopping it. If the printer status or service ownership is unavailable, stop Klipper manually and retry. Keep the printer idle and avoid starting a new job during maintenance.

## Desktop through the printer host

Install the same FFF version on the Linux printer host and make `fff` available over SSH. Set up key-based login and verify the host key beforehand. The SSH account needs access to the CAN or USB connection and to Klipper's local API socket. To use the guided stop and restore on the host, the account also needs permission to start and stop the specific Klipper service. Enable systemd user lingering on the host for the SSH account so its flash job can continue after a client disconnect.

```sh
fff list --can --host printer
fff flash klipper.bin --can --host printer
fff can-status --host printer can-JOBID
```

In the TUI, use **H** on the CAN devices screen to select an SSH host. After a lost connection, use the job ID shown by FFF to recover its status. A new flash command would create a new job.

## Direct USB-CAN on Windows and macOS

Use a single-channel gs_usb/candleLight adapter and stop Klipper on the printer host first. For a separate adapter, use the bus's actual bitrate. A Klipper bridge uses the bitrate compiled into its firmware. On Windows, the USB-CAN device must have WinUSB bound. An original candleLight adapter can expose a compatible driver descriptor. If Windows has not bound the directly attached Klipper bridge, bind WinUSB to its exact `1d50:606f` device and leave the Katapult CDC port on its serial driver.

```sh
fff list --can --maintenance --can-bitrate 1000000
fff flash klipper.bin --can --maintenance --can-bitrate 1000000
```

When FFF can read the bitrate from the Klipper image, it uses that setting for the direct adapter. If several buses are present, choose one with **A** in the TUI or `--can-interface` in the CLI. You can save a named target with `fff alias set toolhead --device can:can0:112233aabbcc`. Add `--host printer` to bind the alias to a remote host.

## Installing and recovering Katapult

Choose **I** on the CAN devices screen and confirm the exact board revision. Select your Klipper image and Katapult's bootloader image from the corresponding builds. FFF looks next to the Katapult image and in its enclosing build directory for `.config`. If it cannot find build settings, manually check the clock, transport, pins, bitrate and offset before confirming the replacement. Use `--katapult-config` or **G** in the TUI to choose a different build configuration.

```sh
fff flash klipper.bin --board btt-ebb36-42-v1.2-katapult \
  --install-katapult katapult.bin --katapult-config .config
```

Disconnect heaters and motors before entering ROM DFU. FFF saves the original boot region with a SHA-256 manifest and verifies the Katapult write. Clear BOOT0 after DFU and use the reset sequence configured in your Katapult build if the board starts the previous application. FFF checks the same MCU's identity and its application offset before it continues with Klipper. For unattended installation, use `--yes` and, for an unconfirmed build, `--allow-unconfirmed-build`.

If FFF verifies Klipper but cannot see the Octopus bridge after it resets, check whether the Linux host brings the CAN interface back up on USB hotplug. If a CAN device never responds, check power, bitrate, CAN-H and CAN-L, and both termination points. A failed transfer can be retried after placing the same device back in Katapult. The update report records whether Klipper services were restored or left stopped for recovery.

To restore a saved boot region, keep the backup BIN and its same-named JSON manifest together. Run `fff can-restore path/to/backup.bin` on the machine with the board attached in ROM DFU, with Klipper stopped. FFF checks the file hash and matches the original MCU's UUID before restoring it.

See the [Klipper CAN documentation](https://www.klipper3d.org/CANBUS.html), [CAN troubleshooting guide](https://www.klipper3d.org/CANBUS_Troubleshooting.html) and [Katapult build documentation](https://github.com/Arksine/katapult).
