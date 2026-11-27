---

![Apium Flashing Kit logo](doc/resource/apium_logo.png)

---

## AFK - Apium Flashing Kit

AFK is an offline command-line and terminal utility for flashing, identifying,
erasing, and monitoring microcontrollers on Windows, macOS, and Linux. The
standalone build includes its programming helpers. Some USB connections need
an operating-system driver or permission change.

### Quick start

1. Connect the board and run `afk`.
2. Select **Flash**, the device, and a local firmware image.
3. Check the target, connection, and flash scope in the preview, then start.

Use **Check MCU** to inspect a selected connection and **Erase** to remove an
application with readback verification. Inspect the available transports in the
[board list](doc/supported_devices.md) and see what has been tested on hardware
in the [validation matrix](resources/package/hardware-validation.md).

```sh
afk detect
afk flash image.uf2 --board pico --dry-run
afk erase --board pico --dry-run
```


### Build
To build from source follow the guide for your operating system:
- [How to build Windows](doc/How%20to%20Build%20-%20Windows.md)
- [How to build macOS](doc/How%20to%20Build%20-%20macOS.md)
- [How to build Linux](doc/How%20to%20Build%20-%20Linux.md)


---


> [!TIP]
> For easy setup and workflow use [Task](https://taskfile.dev/docs/installation).
> 
> ```sh
> task setup
> task build
> ```

---


> [!INFO]
> To reduce local build storage:
> ```sh
> task setup -- --nodebug
> ```


### License
`Apium Flashing Kit` is licensed under the [GNU General Public License, version 3 (GPL-3.0-only)](LICENSE). See the [third-party notices](resources/package/NOTICE.md).
