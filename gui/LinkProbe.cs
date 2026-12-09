// LinkProbe: is an Android phone / tablet on the USB cable? For the idle home screen ("USB kablosu
// bağlı (AOA2) • Yayına hazır"), without starting the host. Reads the present USB devices through
// SetupAPI (hardware + compatible IDs); same rules as host-windows\...\src\aoa.rs:
//   - already in accessory mode (USB\VID_18D1&PID_2D00 / 2D01);
//   - an Android interface: MTP (MS_COMP_MTP), PTP (Class_06&SubClass_01&Prot_01), ADB (Class_ff&SubClass_42);
//   - a maker of Android devices (USB vendor ID) whose device is not just HID / hub / storage / audio / video.

using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

namespace CableDeck
{
    static class LinkProbe
    {
        static readonly HashSet<int> AndroidVids = new HashSet<int>
        {
            0x18D1, 0x04E8, 0x2717, 0x12D1, 0x339B, 0x2A70, 0x22D9, 0x2D95, 0x22B8, 0x17EF, 0x1004, 0x0FCE,
            0x19D2, 0x0B05, 0x2E04, 0x2B4C, 0x2AE5, 0x2A45, 0x1BBB, 0x0BB4, 0x04DD, 0x0482, 0x1EBF, 0x29A9,
            0x2970, 0x0E8D, 0x1782, 0x2207, 0x1F3A, 0x05C6,
        };

        static readonly string[] AndroidInterfaces = { "MS_COMP_MTP", "CLASS_06&SUBCLASS_01&PROT_01", "CLASS_FF&SUBCLASS_42&PROT_01" };
        static readonly string[] ForeignClasses = { "CLASS_01", "CLASS_03", "CLASS_07", "CLASS_08", "CLASS_09", "CLASS_0E", "CLASS_10", "CLASS_E0" };

        const int DIGCF_PRESENT = 0x2, DIGCF_ALLCLASSES = 0x4;
        const int SPDRP_HARDWAREID = 0x1, SPDRP_COMPATIBLEIDS = 0x2;

        [StructLayout(LayoutKind.Sequential)]
        struct SP_DEVINFO_DATA
        {
            public int cbSize;
            public Guid ClassGuid;
            public int DevInst;
            public IntPtr Reserved;
        }

        [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern IntPtr SetupDiGetClassDevsW(IntPtr classGuid, string enumerator, IntPtr parent, int flags);
        [DllImport("setupapi.dll", SetLastError = true)]
        static extern bool SetupDiEnumDeviceInfo(IntPtr set, int index, ref SP_DEVINFO_DATA data);
        [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool SetupDiGetDeviceRegistryPropertyW(IntPtr set, ref SP_DEVINFO_DATA data, int property,
            out int regType, byte[] buffer, int size, out int required);
        [DllImport("setupapi.dll")]
        static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);

        // True when an Android device is connected (in its normal or in accessory mode).
        public static bool DeviceConnected()
        {
            var set = SetupDiGetClassDevsW(IntPtr.Zero, "USB", IntPtr.Zero, DIGCF_PRESENT | DIGCF_ALLCLASSES);
            if (set == IntPtr.Zero || set == new IntPtr(-1)) return false;
            try
            {
                // Per vendor:product: whether every node seen (parent + MI_xx children) is foreign.
                var foreignOnly = new Dictionary<string, bool>();
                var info = new SP_DEVINFO_DATA { cbSize = Marshal.SizeOf(typeof(SP_DEVINFO_DATA)) };
                for (int i = 0; SetupDiEnumDeviceInfo(set, i, ref info); i++)
                {
                    var hw = Property(set, ref info, SPDRP_HARDWAREID);
                    var compat = Property(set, ref info, SPDRP_COMPATIBLEIDS);
                    int vid, pid;
                    if (!ParseIds(hw, out vid, out pid)) continue;
                    if (vid == 0x18D1 && (pid == 0x2D00 || pid == 0x2D01)) return true;
                    foreach (var a in AndroidInterfaces)
                        if (compat.IndexOf(a, StringComparison.OrdinalIgnoreCase) >= 0) return true;
                    if (!AndroidVids.Contains(vid)) continue;
                    var key = vid.ToString("X4") + ":" + pid.ToString("X4");
                    bool foreign = IsForeign(compat), prev;
                    foreignOnly[key] = foreignOnly.TryGetValue(key, out prev) ? prev && foreign : foreign;
                }
                foreach (var f in foreignOnly.Values)
                    if (!f) return true;
                return false;
            }
            finally { SetupDiDestroyDeviceInfoList(set); }
        }

        // HID, hub, storage... A composite parent (Class_00 / COMPOSITE) or a vendor interface is not.
        static bool IsForeign(string compat)
        {
            var upper = compat.ToUpperInvariant();
            if (upper.Length == 0 || upper.Contains("COMPOSITE") || upper.Contains("CLASS_FF") || upper.Contains("CLASS_00")) return false;
            foreach (var c in ForeignClasses)
                if (upper.Contains(c + "&") || upper.Contains(c + ";") || upper.EndsWith(c, StringComparison.Ordinal)) return true;
            return false;
        }

        static bool ParseIds(string hw, out int vid, out int pid)
        {
            vid = pid = 0;
            var u = hw.ToUpperInvariant();
            int v = u.IndexOf("VID_", StringComparison.Ordinal), p = u.IndexOf("PID_", StringComparison.Ordinal);
            if (v < 0 || p < 0 || v + 8 > u.Length || p + 8 > u.Length) return false;
            return int.TryParse(u.Substring(v + 4, 4), System.Globalization.NumberStyles.HexNumber, null, out vid)
                && int.TryParse(u.Substring(p + 4, 4), System.Globalization.NumberStyles.HexNumber, null, out pid);
        }

        // REG_MULTI_SZ as one string, entries separated by ';'.
        static string Property(IntPtr set, ref SP_DEVINFO_DATA info, int property)
        {
            int type, required;
            var buffer = new byte[2048];
            if (!SetupDiGetDeviceRegistryPropertyW(set, ref info, property, out type, buffer, buffer.Length, out required))
                return "";
            var s = Encoding.Unicode.GetString(buffer, 0, Math.Max(0, Math.Min(required, buffer.Length)));
            return s.TrimEnd('\0').Replace('\0', ';');
        }
    }
}
