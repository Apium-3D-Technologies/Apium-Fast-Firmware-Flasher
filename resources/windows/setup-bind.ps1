# Bind the highest-ranked staged driver to one device that still has no driver.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class FffDeviceDriver {
    [StructLayout(LayoutKind.Sequential)]
    private struct DeviceInfo {
        public UInt32 Size;
        public Guid ClassGuid;
        public UInt32 Instance;
        public IntPtr Reserved;
    }

    [DllImport("setupapi.dll", SetLastError = true)]
    private static extern IntPtr SetupDiCreateDeviceInfoList(IntPtr classGuid, IntPtr parent);

    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiOpenDeviceInfo(IntPtr set, string instanceId,
        IntPtr parent, UInt32 flags, ref DeviceInfo device);

    [DllImport("setupapi.dll")]
    private static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);

    [DllImport("cfgmgr32.dll")]
    private static extern UInt32 CM_Get_DevNode_Status(out UInt32 status, out UInt32 problem,
        UInt32 instance, UInt32 flags);

    [DllImport("newdev.dll", SetLastError = true)]
    private static extern bool DiInstallDevice(IntPtr parent, IntPtr set, ref DeviceInfo device,
        IntPtr driver, UInt32 flags, out bool restart);

    public static bool InstallIfMissing(string instanceId) {
        IntPtr set = SetupDiCreateDeviceInfoList(IntPtr.Zero, IntPtr.Zero);
        if (set == new IntPtr(-1)) throw new Win32Exception();
        try {
            DeviceInfo device = new DeviceInfo();
            device.Size = (UInt32)Marshal.SizeOf(typeof(DeviceInfo));
            if (!SetupDiOpenDeviceInfo(set, instanceId, IntPtr.Zero, 0, ref device)) {
                int error = Marshal.GetLastWin32Error();
                if (error == 433 || error == unchecked((int)0xe000020b)) return false;
                throw new Win32Exception(error);
            }
            UInt32 status, problem;
            if (CM_Get_DevNode_Status(out status, out problem, device.Instance, 0) != 0
                || (status & 0x400) == 0 || problem != 28) return false;
            bool restart;
            if (!DiInstallDevice(IntPtr.Zero, set, ref device, IntPtr.Zero, 0, out restart))
                throw new Win32Exception();
            return restart;
        } finally {
            SetupDiDestroyDeviceInfoList(set);
        }
    }
}
'@
