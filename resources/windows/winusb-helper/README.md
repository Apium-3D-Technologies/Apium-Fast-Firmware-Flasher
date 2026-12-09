# FFF inbox WinUSB helper

The Windows FFF binary embeds this helper, built from libwdi 1.5.1 commit
`9b23b82a2dd1cbffc16d46c212f92c6bf8c0c602` (LGPL-3.0-or-later).
Helper source is GPL-3.0-only. See the accompanying libwdi license and source
archive in the Windows release bundle under `licenses` and `sources`.
Upstream: https://github.com/pbatard/libwdi/tree/9b23b82a2dd1cbffc16d46c212f92c6bf8c0c602

Build with native MSVC x64 or ARM64, CMake 3.24+, Git and Python 3.
Use `-A ARM64` on Windows ARM64:

```powershell
cmake -S resources/windows/winusb-helper -B target/winusb-helper -A x64
cmake --build target/winusb-helper --config Release
$env:FFF_WINDOWS_DRIVER_DIR = (Resolve-Path target/winusb-helper/Release).Path
```

For an offline rebuild, unpack `libwdi-source.zip` and add
`-DFETCHCONTENT_SOURCE_DIR_LIBWDI=C:/path/to/unpacked/source` to the configure
command. The checked-in `patch-inbox.py` generates the modified build sources.
No signing infrastructure or legacy WDK coinstallers are required. The helper
uses the Microsoft WinUSB driver already present on Windows 8 and newer.
libwdi creates a local certificate and signed INF/CAT package, as in Zadig.

The helper refuses unprivileged execution, arbitrary VID/PIDs, composite parents,
non-bootloader interfaces and any instance that no longer has Code 28. It stages
the package and calls `DiInstallDevice` for the exact selected device instance.
It deliberately avoids libwdi's `UpdateDriverForPlugAndPlayDevices` installation
path, which can affect multiple identical devices. Driver staging makes the
package available to future matching devices as normal Windows Plug and Play
behavior. FFF subsequently enumerates the selected attachment and opens its
actual transport; installer exit zero alone is not device verification.

Allowed interfaces: RP2040 `2e8a:0003` MI_01, RP2350 `2e8a:000f` MI_01,
and STM32 ROM DFU `0483:df11` (standalone or MI_00). No serial or mass-storage
interface is replaced. FFF keeps a signed-catalog fallback for custom builds
that do not embed this helper.
