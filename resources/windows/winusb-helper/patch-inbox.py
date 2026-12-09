"""Small, reproducible inbox-only patch to pinned libwdi 1.5.1.
The original source and this patch are included with FFF's helper source.
"""
from pathlib import Path
import sys
root = Path(sys.argv[1])
p = root / 'embedder_files.h'
s = p.read_text()
a, b = s.index('// WinUSB'), s.index('// libusb0')
s = s[:a] + '// WinUSB uses the operating system driver.\n' + s[b:]
p.write_text(s)
p = root / 'winusb.inf.in'
s = p.read_text()
s = s[:s.index('[USB_Install.NTx86.CoInstallers]')]
p.write_text(s)
(root / 'winusb.cat.in').write_text('# Inbox WinUSB: only the generated INF is catalogued.\n')
p = root / 'libwdi.c'
s = p.read_text()
needle = '\t// No need to extract the version again if available'
assert s.count(needle) == 1
s = s.replace(needle, '''\t// FFF inbox INF package version, independent of the OS WinUSB.sys version.
\tif (driver_type == WDI_WINUSB) {
\t\tULONGLONG date = unixtime_to_msfiletime((time_t)1704067200);
\t\tmemset(driver_info, 0, sizeof(*driver_info));
\t\tdriver_info->dwSignature = 0xfeef04bd;
\t\tdriver_info->dwFileVersionMS = 0x00010000;
\t\tdriver_info->dwFileDateLS = (DWORD)date;
\t\tdriver_info->dwFileDateMS = (DWORD)(date >> 32);
\t\treturn WDI_SUCCESS;
\t}

''' + needle)
p.write_text(s)

for name in ('embedder.h', 'libwdi_i.h'):
    p = root / name
    s = p.read_text()
    p.write_text(s.replace('#if !defined(OPT_M32) && !defined(OPT_M64)',
                           '#if !defined(OPT_M32) && !defined(OPT_M64) && !defined(OPT_ARM)'))

p = root / 'embedder.h'
s = p.read_text()
s = s[:s.index('#if defined(_MSC_VER) && !defined(DDKBUILD)')]
s += '#ifndef INSTALLER_PATH_64\n#define INSTALLER_PATH_64 "."\n#endif\n'
s += '#ifndef INSTALLER_PATH_ARM\n#define INSTALLER_PATH_ARM "."\n#endif\n'
p.write_text(s)
