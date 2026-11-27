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

`task build`, `task dev`, and `task build-firmware` first run `cargo update --workspace --offline` to
refresh `Cargo.lock` after changes to the package version or workspace metadata,
then start the locked build. If the offline update fails, the task stops.
`task build-firmware` also refreshes `test-firmware/Cargo.lock` using the
firmware workspace's manifest before starting the build helper.

For development, run `task dev` (or `task dev -- --help`). It builds and runs
the development executable and refreshes the `afk` command in a user bin directory
already on your `PATH` (`~/.local/bin` or Cargo's `bin` directory). You can then
run `afk`, `afk --help`, or `afk detect` from any directory. On macOS/Linux this
is a symlink to the build; on Windows it is a copy of the executable. The
command remains available after the session, and each `task dev` refreshes it.
Existing regular files are preserved on macOS/Linux. If neither user bin
directory is on `PATH`, the task prints the command to add it for the current
shell session. Shell startup files are never modified.

To reduce local build storage:

```sh
task setup -- --nodebug
task dev
```

This saves the choice for this checkout in the ignored `.cargo/afk-local.toml`.
Subsequent `task dev` calls use `target/nodebug`, without debug symbols or
incremental caches. The code remains unoptimized for quick development builds.
Run `task setup -- --debug` to restore normal development builds in `target/debug`;
`task setup` without either flag preserves the saved choice. The build helper
itself always uses the smaller `nodebug` profile. `task build` and `task bundle`
continue to build optimized release binaries.

Existing caches are kept. After running `task dev` with `--nodebug` enabled,
`cargo clean --profile dev` removes the old development cache; the `afk` command
already points to the new executable. Direct `cargo build` and `cargo test`
still use Cargo's default debug profile unless you pass `--profile nodebug`
or `--release`.

Every `afk` launch refreshes its manpages in a separate background process,
including short calls such as `afk --help`. On macOS/Linux they are written to
`$XDG_DATA_HOME/man/man1` (default `~/.local/share/man/man1`) for `man afk`,
`man afk-flash`, etc.;
on Windows they are stored in `%LOCALAPPDATA%\afk\man\man1`.
Unchanged pages are kept, updates are atomic, and concurrent launches share a
lock in the background process. Documentation errors do not interrupt the CLI or TUI.


### Pico USB flashing

AFK includes direct USB Picoboot support for ELF, BIN and UF2, including
readback verification and compatible-firmware BOOTSEL entry. See the
[Pico guide](doc/pico.md) for CLI commands and test-firmware builds.

### License
`Apium Flashing Kit` is licensed under the [GNU General Public License, version 3 (GPL-3.0-only)](LICENSE). See the [third-party notices](resources/package/NOTICE.md).
