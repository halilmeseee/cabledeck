// CableDeck installer / uninstaller (WinForms, .NET Framework 4.x, C# 5).
//
// Built by scripts/package-release.ps1 with the .NET Framework csc.exe that ships with Windows,
// twice from installer\*.cs (+ common\*.cs: Theme, Controls, VddController, ProcessRunner):
//   CableDeck-Uninstall.exe  no payload; copied into the install folder, runs "/uninstall".
//   CableDeck-Setup.exe      same code + embedded "payload.zip" (app\, vdd\, aoa\, usbdk\).
//
// Setup, all without driver UI or console windows:
//   0. GPL: the bundled FFmpeg DLLs come with FFmpeg-LICENSE.txt and FFmpeg-SOURCE.txt (exact
//      version BuildInfo.FfmpegVersion, source BuildInfo.FfmpegSourceUrl, build scripts
//      BuildInfo.FfmpegBuildUrl); the window links the source, the uninstall entry names it.
//   1. Copies CableDeck.exe (control panel) + cabledeck-host + FFmpeg DLLs (+ the Android APK,
//      for sideloading) to the chosen folder.
//   2. Desktop + Start menu shortcuts to CableDeck.exe, a "CableDeck Teşhis" shortcut
//      (cabledeck-host.exe diag), the install folder on the system PATH (so `cabledeck-host diag`
//      works from any console), "Apps & features" uninstall entry.
//   3. "Sanal Ekran Sürücüsü (MttVDD)": VDD settings folder (VDDPATH or C:\VirtualDisplayDriver,
//      BUILTIN\Users Modify, high-resolution presets) and the signed Virtual Display Driver:
//      pnputil /add-driver + Root\MttVDD device node through SetupAPI (what devcon does), left
//      disabled: CableDeck.exe enables it while sharing.
//   4. "Sanal Ses & Giriş Bileşenleri": VB-Audio Virtual Cable (official download, Authenticode
//      check, silent setup) as the line cabledeck-host routes the default output to (Core Audio).
//      S-Pen / touch need no driver: Windows' synthetic pointer injection (10 1809+) is checked.
//   5. USB connection (AOA2, always): UsbDk + cabledeck-aoa.inf (WinUSB), see UsbDriver.cs.
//
// Command line: /S (silent) /D=<dir> /NOVDD /NOAUDIO /NODESKTOP
//               /uninstall [/S] [/REMOVEDRIVER]
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography.X509Certificates;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;
using CableDeck.Common;
using CableDeck;

namespace CableDeckSetup
{
    static class Product
    {
        public const string Name = "CableDeck";
        public const string Publisher = "Halil Meşe";
        public const string UninstallKey = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\CableDeck";
        public const string HostExe = "cabledeck-host.exe";
        // Desktop control panel (gui\*.cs): what the shortcuts start.
        public const string GuiExe = "CableDeck.exe";
        public const string UninstallExe = "CableDeck-Uninstall.exe";
        public const string VddHardwareId = VddController.HardwareId;
        public const string VddSettingsKey = @"SOFTWARE\MikeTheTech\VirtualDisplayDriver";
        public const string VddDefaultDir = @"C:\VirtualDisplayDriver";
        public const string VddPresets = "1920x1080@60,1920x1200@120,2560x1600@120,2800x1752@120";
        public const string VBCableUrl = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip";
        public const string ShortcutName = "CableDeck.lnk";
        public const string Description = "CableDeck: USB ikinci ekran";
    }

    class Options
    {
        public bool Silent, Uninstall, RemoveDriver;
        public bool Vdd = true, Audio = true, Desktop = true;
        public string Dir;

        public static Options Parse(string[] args)
        {
            var o = new Options();
            foreach (var a in args)
            {
                var u = a.ToUpperInvariant();
                if (u == "/S" || u == "/SILENT") o.Silent = true;
                else if (u == "/UNINSTALL") o.Uninstall = true;
                else if (u == "/REMOVEDRIVER") o.RemoveDriver = true;
                else if (u == "/NOVDD") o.Vdd = false;
                else if (u == "/NOAUDIO") o.Audio = false;
                else if (u == "/NODESKTOP") o.Desktop = false;
                else if (u.StartsWith("/D=")) o.Dir = a.Substring(3).Trim('"');
            }
            return o;
        }
    }

    static class Program
    {
        public static readonly string LogPath = Path.Combine(Path.GetTempPath(), "CableDeck-Setup.log");

        [STAThread]
        static int Main(string[] args)
        {
            var opts = Options.Parse(args);
            var payload = Payload.Open() != null;
            if (!payload) opts.Uninstall = true;   // the payload-less build is the uninstaller
            if (!IsAdmin())
            {
                Fail(opts, "Yönetici izni gerekiyor.");
                return 740; // ERROR_ELEVATION_REQUIRED
            }
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);

            if (opts.Uninstall)
            {
                if (!opts.Silent)
                {
                    var r = MessageBox.Show(Product.Name + " bu bilgisayardan kaldırılsın mı?", Product.Name,
                        MessageBoxButtons.YesNo, MessageBoxIcon.Question);
                    if (r != DialogResult.Yes) return 1602; // ERROR_INSTALL_USEREXIT
                    opts.RemoveDriver = MessageBox.Show(
                        "Sanal Ekran Sürücüsü (MttVDD) de kaldırılsın mı?\n\n" +
                        "Başka uygulamalar kullanıyorsa Hayır'ı seçin.", Product.Name,
                        MessageBoxButtons.YesNo, MessageBoxIcon.Question) == DialogResult.Yes;
                }
                var log = new Log(null);
                try { return Uninstaller.Run(opts, log); }
                catch (Exception e) { log.Write("ERROR: " + e.Message); Fail(opts, e.Message); return 1603; }
            }

            if (opts.Dir == null) opts.Dir = Installer.DefaultDir();
            if (opts.Silent)
            {
                var log = new Log(null);
                try { return Installer.Run(opts, log, null); }
                catch (Exception e) { log.Write("ERROR: " + e.ToString()); return 1603; }
            }
            var form = new SetupForm(opts);
            Application.Run(form);
            return form.ExitCode;
        }

        static bool IsAdmin()
        {
            return new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator);
        }

        static void Fail(Options o, string message)
        {
            try { File.AppendAllText(LogPath, "ERROR: " + message + Environment.NewLine); } catch { }
            if (!o.Silent) MessageBox.Show(message, Product.Name, MessageBoxButtons.OK, MessageBoxIcon.Error);
        }
    }

    class Log
    {
        readonly Action<string> sink;
        public Log(Action<string> sink) { this.sink = sink; }

        public void Write(string line)
        {
            try { File.AppendAllText(Program.LogPath, DateTime.Now.ToString("HH:mm:ss ") + line + Environment.NewLine); }
            catch { }
            if (sink != null) sink(line);
        }
    }

    // ------------------------------------------------------------------------------------------
    // Embedded payload
    // ------------------------------------------------------------------------------------------
    static class Payload
    {
        public static Stream Open()
        {
            return Assembly.GetExecutingAssembly().GetManifestResourceStream("payload.zip");
        }

        // Extracts entries under prefix ("app/", "vdd/") into dir; returns the files written.
        public static List<string> Extract(string prefix, string dir)
        {
            var written = new List<string>();
            using (var s = Open())
            using (var zip = new ZipArchive(s, ZipArchiveMode.Read))
            {
                foreach (var e in zip.Entries)
                {
                    if (!e.FullName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase) || e.Name.Length == 0) continue;
                    var rel = e.FullName.Substring(prefix.Length).Replace('/', '\\');
                    var dest = Path.GetFullPath(Path.Combine(dir, rel));
                    if (!dest.StartsWith(Path.GetFullPath(dir), StringComparison.OrdinalIgnoreCase))
                        throw new InvalidDataException("Bad payload path: " + e.FullName);
                    Directory.CreateDirectory(Path.GetDirectoryName(dest));
                    e.ExtractToFile(dest, true);
                    written.Add(dest);
                }
            }
            return written;
        }
    }

    // ------------------------------------------------------------------------------------------
    // Helpers: processes, downloads, signatures, shortcuts
    // ------------------------------------------------------------------------------------------
    static class Util
    {
        // ProcessRunner + the output lines in the setup log.
        public static int Run(string exe, string args, Log log, out string output, int timeoutMs = 300000)
        {
            int rc = ProcessRunner.Run(exe, args, timeoutMs, out output);
            if (log != null && output.Length > 0)
                foreach (var line in output.Split('\n')) log.Write("    " + line.TrimEnd());
            return rc;
        }

        public static string System32(string exe)
        {
            return ProcessRunner.System32(exe);
        }

        public static void Download(string url, string file, Log log)
        {
            log.Write("Downloading " + url);
            ServicePointManager.SecurityProtocol |= (SecurityProtocolType)3072; // TLS 1.2
            using (var wc = new WebClient())
            {
                wc.Headers.Add("User-Agent", "CableDeck-Setup");
                wc.DownloadFile(url, file);
            }
        }

        // Valid Authenticode signature (WinVerifyTrust) by a signer whose subject matches.
        public static void RequireSignature(string file, string subjectPattern)
        {
            if (!WinTrust.Verify(file)) throw new Exception("Invalid signature: " + file);
            var subject = X509Certificate.CreateFromSignedFile(file).Subject;
            if (!System.Text.RegularExpressions.Regex.IsMatch(subject, subjectPattern,
                    System.Text.RegularExpressions.RegexOptions.IgnoreCase))
                throw new Exception("Unexpected signer '" + subject + "' for " + file);
        }

        public static void Shortcut(string lnk, string target, string args, string workDir, string description)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(lnk));
            var shellType = Type.GetTypeFromProgID("WScript.Shell");
            var shell = Activator.CreateInstance(shellType);
            try
            {
                var sc = shellType.InvokeMember("CreateShortcut", BindingFlags.InvokeMethod, null, shell, new object[] { lnk });
                var t = sc.GetType();
                t.InvokeMember("TargetPath", BindingFlags.SetProperty, null, sc, new object[] { target });
                t.InvokeMember("Arguments", BindingFlags.SetProperty, null, sc, new object[] { args });
                t.InvokeMember("WorkingDirectory", BindingFlags.SetProperty, null, sc, new object[] { workDir });
                t.InvokeMember("Description", BindingFlags.SetProperty, null, sc, new object[] { description });
                t.InvokeMember("Save", BindingFlags.InvokeMethod, null, sc, null);
                Marshal.FinalReleaseComObject(sc);
            }
            finally { Marshal.FinalReleaseComObject(shell); }
        }

        const string EnvKey = @"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, uint msg, UIntPtr wParam, string lParam, uint flags, uint timeout, out UIntPtr result);

        // Adds (add = true) or removes `dir` on the machine PATH, keeping the other entries and
        // their unexpanded %VARIABLES% as they are, then tells running programs (Explorer) so
        // new consoles see it.
        public static void SetOnPath(string dir, bool add, Log log)
        {
            dir = dir.TrimEnd('\\');
            using (var k = Registry.LocalMachine.OpenSubKey(EnvKey, true))
            {
                if (k == null) return;
                var cur = k.GetValue("Path", "", RegistryValueOptions.DoNotExpandEnvironmentNames) as string ?? "";
                var parts = new List<string>();
                bool had = false;
                foreach (var p in cur.Split(';'))
                {
                    if (p.Length == 0) continue;
                    if (string.Equals(p.TrimEnd('\\'), dir, StringComparison.OrdinalIgnoreCase)) { had = true; continue; }
                    parts.Add(p);
                }
                if (add) parts.Add(dir);
                if (add == had) return; // already as wanted
                k.SetValue("Path", string.Join(";", parts.ToArray()), RegistryValueKind.ExpandString);
                log.Write((add ? "Added to" : "Removed from") + " PATH: " + dir);
            }
            UIntPtr res;
            SendMessageTimeoutW((IntPtr)0xFFFF, 0x001A /* WM_SETTINGCHANGE */, UIntPtr.Zero, "Environment", 0x0002 /* SMTO_ABORTIFHUNG */, 3000, out res);
        }

        public static string StartMenuDir()
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonPrograms), Product.Name);
        }

        public static string DesktopLink()
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.CommonDesktopDirectory), Product.ShortcutName);
        }

        // Stops the control panel and cabledeck-host (files get replaced / removed), then switches the
        // virtual monitor off, as the control panel itself would have when stopping.
        public static void StopHost(Log log)
        {
            foreach (var exe in new[] { Product.GuiExe, Product.HostExe })
                foreach (var p in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(exe)))
                {
                    log.Write("Stopping running " + exe + " (pid " + p.Id + ")");
                    try { p.Kill(); p.WaitForExit(5000); } catch { }
                }
            DisableVdd(log);
        }

        // The virtual monitor is only on while CableDeck shares; otherwise it is a ghost screen.
        public static void DisableVdd(Log log)
        {
            try
            {
                if (VddController.DisableIfEnabled())
                {
                    log.Write("    Virtual display switched off (CableDeck turns it on while sharing).");
                }
            }
            catch (Exception e) { log.Write("    WARNING: " + e.Message); }
        }
    }

    static class WinTrust
    {
        static readonly Guid GenericVerifyV2 = new Guid("00AAC56B-CD44-11d0-8CC2-00C04FC295EE");

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct FileInfo
        {
            public uint cbStruct;
            public string pcwszFilePath;
            public IntPtr hFile;
            public IntPtr pgKnownSubject;
        }

        [StructLayout(LayoutKind.Sequential)]
        struct Data
        {
            public uint cbStruct;
            public IntPtr pPolicyCallbackData, pSIPClientData;
            public uint dwUIChoice, fdwRevocationChecks, dwUnionChoice;
            public IntPtr pFile;
            public uint dwStateAction;
            public IntPtr hWVTStateData, pwszURLReference;
            public uint dwProvFlags, dwUIContext;
            public IntPtr pSignatureSettings;
        }

        [DllImport("wintrust.dll", CharSet = CharSet.Unicode)]
        static extern int WinVerifyTrust(IntPtr hwnd, [MarshalAs(UnmanagedType.LPStruct)] Guid action, ref Data data);

        public static bool Verify(string path)
        {
            var fi = new FileInfo { cbStruct = (uint)Marshal.SizeOf(typeof(FileInfo)), pcwszFilePath = path };
            var pFile = Marshal.AllocHGlobal(Marshal.SizeOf(fi));
            try
            {
                Marshal.StructureToPtr(fi, pFile, false);
                var d = new Data
                {
                    cbStruct = (uint)Marshal.SizeOf(typeof(Data)),
                    dwUIChoice = 2,          // WTD_UI_NONE
                    fdwRevocationChecks = 0, // WTD_REVOKE_NONE
                    dwUnionChoice = 1,       // WTD_CHOICE_FILE
                    pFile = pFile,
                    dwStateAction = 0,
                };
                return WinVerifyTrust(IntPtr.Zero, GenericVerifyV2, ref d) == 0;
            }
            finally
            {
                Marshal.DestroyStructure(pFile, typeof(FileInfo));
                Marshal.FreeHGlobal(pFile);
            }
        }
    }

    // ------------------------------------------------------------------------------------------
    // Install
    // ------------------------------------------------------------------------------------------
    static class Installer
    {
        public static string DefaultDir()
        {
            using (var k = Registry.LocalMachine.OpenSubKey(Product.UninstallKey))
            {
                var loc = k == null ? null : k.GetValue("InstallLocation") as string;
                if (!string.IsNullOrEmpty(loc)) return loc;
            }
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "CableDeck");
        }

        public static string VddSettingsDir()
        {
            using (var k = Registry.LocalMachine.OpenSubKey(Product.VddSettingsKey))
            {
                var p = k == null ? null : k.GetValue("VDDPATH") as string;
                return string.IsNullOrEmpty(p) ? Product.VddDefaultDir : p;
            }
        }

        public static bool VirtualCablePresent()
        {
            const string render = @"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";
            const string nameKey = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
            const string ifKey = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";
            using (var root = Registry.LocalMachine.OpenSubKey(render))
            {
                if (root == null) return false;
                foreach (var id in root.GetSubKeyNames())
                {
                    using (var props = root.OpenSubKey(id + @"\Properties"))
                    {
                        if (props == null) continue;
                        var text = (props.GetValue(nameKey) as string) + " " + (props.GetValue(ifKey) as string);
                        if (System.Text.RegularExpressions.Regex.IsMatch(text, "CABLE Input|VB-Audio|CableDeck Tablet|USB Display Tablet",
                            System.Text.RegularExpressions.RegexOptions.IgnoreCase)) return true;
                    }
                }
            }
            return false;
        }

        // The steps shown in the setup window (progress callback: step, steps, title).
        public static readonly string[] Steps = { "Dosyalar kopyalanıyor", "Kısayollar oluşturuluyor", "Sanal ekran sürücüsü kuruluyor", "Ses ve giriş bileşenleri kuruluyor", "USB bağlantı sürücüleri kuruluyor (AOA2)" };

        // Returns the process exit code: 0, or 3010 when Windows wants a reboot.
        public static int Run(Options o, Log log, Action<int, int, string> progress)
        {
            bool reboot = false;
            int step = 0;
            Action begin = () => { if (progress != null) progress(step, Steps.Length, Steps[step]); };
            Action next = () => { step++; if (progress != null) progress(step, Steps.Length, step < Steps.Length ? Steps[step] : "Tamamlandı"); };
            var dir = Path.GetFullPath(o.Dir);
            log.Write(Product.Name + " setup -> " + dir);

            // 1. Files
            begin();
            log.Write("[1/5] Copying files");
            Util.StopHost(log);
            Directory.CreateDirectory(dir);
            Payload.Extract("app/", dir);
            // The uninstaller is the payload-less build of this program, shipped inside app/.
            var uninst = Path.Combine(dir, Product.UninstallExe);
            if (!File.Exists(uninst)) throw new InvalidDataException(Product.UninstallExe + " missing from the package");
            var gui = Path.Combine(dir, Product.GuiExe);
            if (!File.Exists(gui)) throw new InvalidDataException(Product.GuiExe + " missing from the package");
            next();

            // 2. Shortcuts (Start menu + desktop) + uninstall entry
            log.Write("[2/5] Shortcuts and uninstall entry");
            Util.Shortcut(Path.Combine(Util.StartMenuDir(), Product.ShortcutName), gui, "", dir, Product.Description);
            Util.Shortcut(Path.Combine(Util.StartMenuDir(), "CableDeck'i Kaldır.lnk"), uninst, "/uninstall", dir, "CableDeck'i kaldır");
            // Diagnostics: live report of the running host in a console that stays open.
            var hostExe = Path.Combine(dir, "cabledeck-host.exe");
            Util.Shortcut(Path.Combine(Util.StartMenuDir(), "CableDeck Teşhis.lnk"), Util.System32("cmd.exe"),
                "/k \"\"" + hostExe + "\" diag\"", dir, "CableDeck canlı teşhis (cabledeck-host diag)");
            try { Util.SetOnPath(dir, true, log); } catch (Exception ex) { log.Write("PATH not updated: " + ex.Message); }
            if (o.Desktop) Util.Shortcut(Util.DesktopLink(), gui, "", dir, Product.Description);
            WriteUninstallEntry(dir, uninst, gui);
            next();

            // 3. Virtual display: settings folder + signed VDD driver (pnputil / inf)
            if (o.Vdd)
            {
                log.Write("[3/5] Virtual display settings + Virtual Display Driver");
                PrepareVddSettings(dir, log);
                reboot |= InstallVdd(log);
            }
            else log.Write("[3/5] Virtual display: skipped");
            next();

            // 4. Audio line (Core Audio routing target) + input check
            if (o.Audio)
            {
                log.Write("[4/5] Virtual audio line (VB-Audio Virtual Cable) and input");
                if (VirtualCablePresent()) log.Write("    Virtual audio line already installed.");
                else
                {
                    try { InstallVBCable(log); }
                    catch (Exception e) { log.Write("    WARNING: VB-Cable not installed: " + e.Message); }
                }
                log.Write(PointerInjectionAvailable()
                    ? "    S-Pen / touch: Windows synthetic pointer injection available (no driver needed)."
                    : "    WARNING: synthetic pointer injection needs Windows 10 1809 or later.");
            }
            else log.Write("[4/5] Audio and input: skipped");
            next();

            // 5. USB link (AOA2): UsbDk for the accessory-mode switch, WinUSB for the accessory.
            log.Write("[5/5] USB connection drivers (AOA2)");
            reboot |= UsbDriver.InstallUsbDk(dir, log);
            reboot |= UsbDriver.InstallAoaWinUsb(dir, log);
            next();

            log.Write(reboot ? "Done. Restart Windows to finish the driver install." : "Done.");
            return reboot ? 3010 : 0;
        }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
        static extern IntPtr GetModuleHandleW(string name);
        [DllImport("kernel32.dll", CharSet = CharSet.Ansi)]
        static extern IntPtr GetProcAddress(IntPtr module, string name);

        // CreateSyntheticPointerDevice (user32, Windows 10 1809+): what cabledeck-host injects
        // S-Pen and touch input with.
        static bool PointerInjectionAvailable()
        {
            var user32 = GetModuleHandleW("user32.dll");
            return user32 != IntPtr.Zero && GetProcAddress(user32, "CreateSyntheticPointerDevice") != IntPtr.Zero;
        }

        static void WriteUninstallEntry(string dir, string uninst, string icon)
        {
            using (var k = Registry.LocalMachine.CreateSubKey(Product.UninstallKey))
            {
                long kb = new DirectoryInfo(dir).EnumerateFiles("*", SearchOption.AllDirectories).Sum(f => f.Length) / 1024;
                k.SetValue("DisplayName", Product.Name);
                k.SetValue("DisplayVersion", BuildInfo.Version);
                k.SetValue("Publisher", Product.Publisher);
                k.SetValue("InstallLocation", dir);
                k.SetValue("DisplayIcon", icon);
                k.SetValue("UninstallString", "\"" + uninst + "\" /uninstall");
                k.SetValue("QuietUninstallString", "\"" + uninst + "\" /uninstall /S");
                k.SetValue("URLInfoAbout", BuildInfo.Url);
                k.SetValue("Comments", "Includes FFmpeg " + BuildInfo.FfmpegVersion + " (GPLv3+). Source: " +
                    BuildInfo.FfmpegSourceUrl + " Build scripts: " + BuildInfo.FfmpegBuildUrl);
                k.SetValue("NoModify", 1, RegistryValueKind.DWord);
                k.SetValue("NoRepair", 1, RegistryValueKind.DWord);
                k.SetValue("EstimatedSize", (int)Math.Min(kb, int.MaxValue), RegistryValueKind.DWord);
            }
        }

        static void PrepareVddSettings(string dir, Log log)
        {
            var settingsDir = VddSettingsDir();
            Directory.CreateDirectory(settingsDir);
            // BUILTIN\Users: Modify, inherited, so cabledeck-host (no admin) can add the tablet's mode.
            var users = new SecurityIdentifier(WellKnownSidType.BuiltinUsersSid, null);
            var acl = Directory.GetAccessControl(settingsDir);
            acl.AddAccessRule(new FileSystemAccessRule(users, FileSystemRights.Modify,
                InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit, PropagationFlags.None, AccessControlType.Allow));
            Directory.SetAccessControl(settingsDir, acl);
            log.Write("    Users can modify " + settingsDir);

            var settings = Path.Combine(settingsDir, "vdd_settings.xml");
            if (!File.Exists(settings))
            {
                var tmp = Path.Combine(Path.GetTempPath(), "CableDeck-vdd-" + Guid.NewGuid().ToString("N"));
                try
                {
                    Payload.Extract("vdd/", tmp);
                    File.Copy(Path.Combine(tmp, "vdd_settings.xml"), settings);
                    log.Write("    Wrote " + settings + " (" + Product.VddPresets + ")");
                }
                finally { try { Directory.Delete(tmp, true); } catch { } }
            }
            else
            {
                // Files from an earlier VDD install may predate the inherited rule.
                var fileAcl = File.GetAccessControl(settings);
                fileAcl.AddAccessRule(new FileSystemAccessRule(users, FileSystemRights.Modify, AccessControlType.Allow));
                File.SetAccessControl(settings, fileAcl);
            }
            string output;
            int rc = Util.Run(Path.Combine(dir, Product.HostExe), "--vdd-preset " + Product.VddPresets, log, out output, 60000);
            if (rc != 0) log.Write("    WARNING: cabledeck-host --vdd-preset exit code " + rc);
        }

        static bool InstallVdd(Log log)
        {
            var tmp = Path.Combine(Path.GetTempPath(), "CableDeck-vdd-" + Guid.NewGuid().ToString("N"));
            try
            {
                Payload.Extract("vdd/", tmp);
                var inf = Directory.GetFiles(tmp, "*.inf").First();
                string output;
                // 0 ok, 259 staged but no device to update yet, 3010 reboot needed.
                int rc = Util.Run(Util.System32("pnputil.exe"), "/add-driver \"" + inf + "\" /install", log, out output);
                if (rc != 0 && rc != 259 && rc != 3010) throw new Exception("pnputil /add-driver failed (" + rc + ")");
                bool reboot = rc == 3010;
                if (VddController.Exists())
                {
                    log.Write("    Virtual display device present.");
                }
                else
                {
                    log.Write("    Creating the " + Product.VddHardwareId + " device");
                    reboot |= VddController.CreateAndInstall(inf);
                }
                // Leave it disabled: the desktop layout stays as it is until sharing starts.
                Util.DisableVdd(log);
                return reboot;
            }
            finally { try { Directory.Delete(tmp, true); } catch { } }
        }

        static void InstallVBCable(Log log)
        {
            var tmp = Path.Combine(Path.GetTempPath(), "CableDeck-vbcable-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tmp);
            try
            {
                var zip = Path.Combine(tmp, "vbcable.zip");
                Util.Download(Product.VBCableUrl, zip, log);
                ZipFile.ExtractToDirectory(zip, Path.Combine(tmp, "x"));
                var setup = Directory.GetFiles(Path.Combine(tmp, "x"), "VBCABLE_Setup_x64.exe", SearchOption.AllDirectories).FirstOrDefault();
                if (setup == null) throw new Exception("VBCABLE_Setup_x64.exe not in the download");
                Util.RequireSignature(setup, "Burel|VB-Audio");
                string output;
                int rc = Util.Run(setup, "-i -h", log, out output);
                log.Write(rc == 0 ? "    Installed. Choose \"CABLE Input\" in the sound menu to play on the tablet."
                                  : "    VB-Cable setup exit code " + rc);
            }
            finally { try { Directory.Delete(tmp, true); } catch { } }
        }

    }

    // ------------------------------------------------------------------------------------------
    // Uninstall
    // ------------------------------------------------------------------------------------------
    static class Uninstaller
    {
        public static int Run(Options o, Log log)
        {
            string dir = null;
            using (var k = Registry.LocalMachine.OpenSubKey(Product.UninstallKey))
                if (k != null) dir = k.GetValue("InstallLocation") as string;
            if (string.IsNullOrEmpty(dir)) dir = Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location);
            log.Write("Uninstalling " + Product.Name + " from " + dir);

            Util.StopHost(log);
            // What setup added for the USB link; read before the uninstall key goes.
            bool usbDkOurs = UsbDriver.GetState("UsbDkInstalledByCableDeck");
            bool helperOurs = UsbDriver.GetState("UsbDkHelperCopiedByCableDeck");
            try { Directory.Delete(Util.StartMenuDir(), true); } catch { }
            try { File.Delete(Util.DesktopLink()); } catch { }
            try { Util.SetOnPath(dir, false, log); } catch { }
            Registry.LocalMachine.DeleteSubKeyTree(Product.UninstallKey, false);

            if (o.RemoveDriver)
            {
                int n = VddController.Remove();
                log.Write("Removed " + n + " virtual display device(s)");
                var infDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "INF");
                foreach (var inf in Directory.GetFiles(infDir, "oem*.inf"))
                {
                    string text;
                    try { text = File.ReadAllText(inf); } catch { continue; }
                    if (text.IndexOf(Product.VddHardwareId, StringComparison.OrdinalIgnoreCase) < 0) continue;
                    string output;
                    Util.Run(Util.System32("pnputil.exe"), "/delete-driver " + Path.GetFileName(inf) + " /uninstall /force", log, out output);
                }
            }

            // USB link: the WinUSB accessory package and its per-PC certificate always go (they
            // exist for CableDeck only); UsbDk only when this setup installed it.
            UsbDriver.RemoveAoaPackages(log);
            UsbDriver.RemoveCertificates(log);
            UsbDriver.RemoveUsbDk(dir, usbDkOurs, helperOurs, log);

            // Anything else still running from the install folder keeps its files locked and
            // would leave the folder behind.
            StopProcessesIn(dir, log);

            // Everything but the running uninstaller now; a hidden cmd removes the rest after exit.
            var self = Assembly.GetExecutingAssembly().Location;
            bool selfInside = false;
            if (Directory.Exists(dir))
            {
                foreach (var f in Directory.GetFiles(dir, "*", SearchOption.AllDirectories))
                    if (!string.Equals(f, self, StringComparison.OrdinalIgnoreCase)) { try { File.Delete(f); } catch { } }
                foreach (var d in Directory.GetDirectories(dir)) { try { Directory.Delete(d, true); } catch { } }
                selfInside = self.StartsWith(dir.TrimEnd('\\') + "\\", StringComparison.OrdinalIgnoreCase);
                if (!selfInside) { try { Directory.Delete(dir, true); } catch { } }
            }
            log.Write("Done. The VDD settings folder (" + Installer.VddSettingsDir() + ") and VB-Cable were kept.");
            if (!o.Silent) MessageBox.Show(Product.Name + " kaldırıldı.", Product.Name, MessageBoxButtons.OK, MessageBoxIcon.Information);
            // Last thing before exit (not before the message box, which keeps this exe locked):
            // ~1 s for this process to end, then remove the folder including this exe. One retry
            // covers a slow exit. Working directory outside the folder, or cmd itself locks it.
            if (selfInside && Directory.Exists(dir))
            {
                var q = "\"" + dir.TrimEnd('\\') + "\"";
                Process.Start(new ProcessStartInfo(Util.System32("cmd.exe"),
                    "/c ping 127.0.0.1 -n 2 > nul & rd /s /q " + q +
                    " & if exist " + q + " (ping 127.0.0.1 -n 3 > nul & rd /s /q " + q + ")")
                {
                    CreateNoWindow = true,
                    UseShellExecute = false,
                    WorkingDirectory = Path.GetTempPath(),
                });
            }
            return 0;
        }

        static void StopProcessesIn(string dir, Log log)
        {
            if (string.IsNullOrEmpty(dir)) return;
            var prefix = dir.TrimEnd('\\') + "\\";
            int me = Process.GetCurrentProcess().Id;
            foreach (var p in Process.GetProcesses())
            {
                string path;
                try { path = p.MainModule.FileName; } catch { continue; } // system / protected
                if (p.Id == me || !path.StartsWith(prefix, StringComparison.OrdinalIgnoreCase)) continue;
                log.Write("Stopping " + Path.GetFileName(path) + " (pid " + p.Id + ")");
                try { p.Kill(); p.WaitForExit(5000); } catch { }
            }
        }
    }


    // ------------------------------------------------------------------------------------------
    // Setup window: CableDeck's slate theme (#0F172A, 8-12 px corners), shared with the app
    // through common\Theme.cs and common\Controls.cs. Designed at 96 DPI, scaled by AutoScaleMode.Dpi.
    // ------------------------------------------------------------------------------------------
    class SetupForm : Form
    {
        readonly Options opts;
        readonly TextBox dirBox = new TextBox();
        readonly Panel dirFrame;
        readonly SecondaryButton browse = new SecondaryButton(), cancel = new SecondaryButton();
        readonly PrimaryButton install = new PrimaryButton();
        readonly ToggleSwitch vdd = new ToggleSwitch(), audio = new ToggleSwitch();
        readonly ProgressLine progress = new ProgressLine();
        readonly Label status;
        bool running, finished;
        string launchPath;
        public int ExitCode = 1602;

        public SetupForm(Options o)
        {
            opts = o;
            SuspendLayout();
            Text = Product.Name + " Kurulumu";
            FormBorderStyle = FormBorderStyle.FixedSingle;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            BackColor = Theme.Back;
            ForeColor = Theme.Text;
            Theme.Dpi(this);
            Font = Theme.Font(9.75f, FontStyle.Regular);
            ClientSize = new Size(560, 520);
            try { Icon = Theme.AppIcon(new Size(32, 32)); } catch { }

            var root = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 1, RowCount = 8, Padding = new Padding(28, 24, 28, 20), Margin = Padding.Empty, BackColor = Theme.Back };
            root.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            for (int i = 0; i < 6; i++) root.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            root.RowStyles.Add(new RowStyle(SizeType.Percent, 100));
            root.RowStyles.Add(new RowStyle(SizeType.AutoSize));

            // Header: wordmark (no extra icon) + version line.
            var mark = new Wordmark { Font = Theme.Font(16f, FontStyle.Regular), Anchor = AnchorStyles.Left, Margin = new Padding(0, 0, 0, 6) };
            var sub = Theme.Label("Sürüm " + BuildInfo.Version + " • USB İkinci Ekran & Giriş Sürücüsü", Theme.Font(9.75f, FontStyle.Regular), Theme.Muted);
            sub.Margin = new Padding(1, 0, 0, 22);

            // Install location.
            var dirTitle = Theme.Label("Kurulum Konumu", Theme.Semibold(10f), Theme.Text);
            dirTitle.Margin = new Padding(0, 0, 0, 8);
            var dirRow = new TableLayoutPanel { Dock = DockStyle.Fill, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, ColumnCount = 2, RowCount = 1, Margin = new Padding(0, 0, 0, 18), BackColor = Color.Transparent };
            dirRow.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            dirRow.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            dirBox.Text = o.Dir;
            dirBox.BorderStyle = BorderStyle.None;
            dirBox.BackColor = Theme.Input;
            dirBox.ForeColor = Theme.Text;
            dirBox.Font = Theme.Font(9.75f, FontStyle.Regular);
            dirFrame = new RoundedFrame(dirBox) { Height = 36, Dock = DockStyle.Fill, Margin = new Padding(0, 0, 10, 0) };
            browse.Text = "Gözat...";
            browse.Font = Theme.Font(9.75f, FontStyle.Regular);
            browse.Size = new Size(100, 36);
            browse.Margin = Padding.Empty;
            browse.Click += (s, e) =>
            {
                using (var dlg = new FolderBrowserDialog { Description = "Kurulum konumu", SelectedPath = dirBox.Text })
                    if (dlg.ShowDialog(this) == DialogResult.OK) dirBox.Text = dlg.SelectedPath;
            };
            dirRow.Controls.Add(dirFrame, 0, 0);
            dirRow.Controls.Add(browse, 1, 0);

            // Components: exactly two.
            var card = new Card { ColumnCount = 2, RowCount = 1, Margin = new Padding(0, 0, 0, 14) };
            card.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            card.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            card.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            var cardTitle = Theme.Label("Yüklenecek Bileşenler", Theme.Semibold(10.5f), Theme.Text);
            cardTitle.Margin = new Padding(0, 0, 0, 6);
            card.Controls.Add(cardTitle, 0, 0);
            card.SetColumnSpan(cardTitle, 2);
            vdd.Checked = o.Vdd;
            audio.Checked = o.Audio;
            AddComponent(card, "Sanal Ekran Sürücüsü (MttVDD)", "Sanal monitör ve donanım hızlandırma", vdd);
            AddComponent(card, "Sanal Ses & Giriş Bileşenleri", "Core Audio yönlendirme ve S-Pen / Dokunmatik desteği", audio);

            // Progress (shown once setup runs).
            progress.Dock = DockStyle.Top;
            progress.Height = 6;
            progress.Margin = new Padding(0, 4, 0, 8);
            progress.Visible = false;
            status = Theme.Label("", Theme.Font(9.25f, FontStyle.Regular), Theme.Muted);
            status.AutoSize = false;
            status.Dock = DockStyle.Fill;      // the stretch row between the card and the footer
            status.AutoEllipsis = true;
            status.TextAlign = ContentAlignment.TopLeft;

            // Footer: FFmpeg GPL notice (left), İptal + Kurulumu Başlat (bottom right).
            var footer = new TableLayoutPanel { Dock = DockStyle.Fill, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, ColumnCount = 3, RowCount = 1, Margin = Padding.Empty, BackColor = Color.Transparent };
            footer.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            footer.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            footer.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            var gpl = new LinkLabel
            {
                Text = "FFmpeg " + BuildInfo.FfmpegVersion + " (GPLv3+) içerir: kaynak kod",
                AutoSize = false,
                Dock = DockStyle.Fill,
                MinimumSize = new Size(0, 36),
                Font = Theme.Font(7.5f, FontStyle.Regular),
                ForeColor = Theme.Faint,
                LinkColor = Theme.Muted,
                ActiveLinkColor = Theme.Text,
                BackColor = Color.Transparent,
                TextAlign = ContentAlignment.MiddleLeft,
                Margin = Padding.Empty,
            };
            gpl.LinkArea = new LinkArea(gpl.Text.IndexOf("kaynak kod", StringComparison.Ordinal), "kaynak kod".Length);
            gpl.LinkClicked += (s, e) => Theme.Open(BuildInfo.FfmpegSourceUrl);
            cancel.Text = "İptal";
            cancel.Font = Theme.Font(9.75f, FontStyle.Regular);
            cancel.Size = new Size(96, 40);
            cancel.Margin = new Padding(0, 0, 10, 0);
            cancel.Click += (s, e) => Close();
            install.Text = "Kurulumu Başlat";
            install.Font = Theme.Semibold(10f);
            install.Size = new Size(160, 40);
            install.Margin = Padding.Empty;
            install.Click += (s, e) => OnInstall();
            footer.Controls.Add(gpl, 0, 0);
            footer.Controls.Add(cancel, 1, 0);
            footer.Controls.Add(install, 2, 0);

            root.Controls.Add(mark, 0, 0);
            root.Controls.Add(sub, 0, 1);
            root.Controls.Add(dirTitle, 0, 2);
            root.Controls.Add(dirRow, 0, 3);
            root.Controls.Add(card, 0, 4);
            root.Controls.Add(progress, 0, 5);
            root.Controls.Add(status, 0, 6);
            root.Controls.Add(footer, 0, 7);
            Controls.Add(root);
            // Focus the primary action, not the path box (which would open fully selected).
            ActiveControl = install;
            FormClosing += (s, e) => { if (running) e.Cancel = true; };
            ResumeLayout(false);
            PerformLayout();
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            Theme.DarkTitleBar(Handle);
        }

        // Title over a muted description on the left, the toggle on the right.
        static void AddComponent(Card card, string title, string desc, ToggleSwitch toggle)
        {
            int row = card.RowCount;
            card.RowCount = row + 1;
            card.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            var text = new TableLayoutPanel { Dock = DockStyle.Fill, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, ColumnCount = 1, RowCount = 2, Margin = new Padding(0, 6, 12, 6), BackColor = Color.Transparent };
            text.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            var t = Theme.Label(title, Theme.Font(9.75f, FontStyle.Regular), Theme.Text);
            var d = Theme.Label(desc, Theme.Font(8.5f, FontStyle.Regular), Theme.Muted);
            d.Margin = new Padding(0, 1, 0, 0);
            t.Cursor = Cursors.Hand;
            t.Click += (s, e) => { if (toggle.Enabled) toggle.Checked = !toggle.Checked; };
            text.Controls.Add(t, 0, 0);
            text.Controls.Add(d, 0, 1);
            toggle.Font = Theme.Font(9.75f, FontStyle.Regular);
            toggle.AccessibleName = title;
            toggle.Anchor = AnchorStyles.Right;
            toggle.Margin = new Padding(0, 6, 0, 6);
            card.Controls.Add(text, 0, row);
            card.Controls.Add(toggle, 1, row);
        }

        void SetStatus(string text, Color color)
        {
            if (InvokeRequired) { BeginInvoke(new Action(() => SetStatus(text, color))); return; }
            status.ForeColor = color;
            status.Text = text;
        }

        void OnInstall()
        {
            if (finished)
            {
                if (launchPath != null) Launch();
                Close();
                return;
            }
            opts.Dir = dirBox.Text.Trim();
            if (opts.Dir.Length == 0 || !Path.IsPathRooted(opts.Dir))
            {
                SetStatus("Tam bir klasör yolu seçin (ör. C:\\Program Files\\CableDeck).", Theme.Error);
                return;
            }
            opts.Vdd = vdd.Checked;
            opts.Audio = audio.Checked;
            opts.Desktop = true;
            foreach (var c in new Control[] { dirBox, browse, vdd, audio, install, cancel }) c.Enabled = false;
            running = true;
            UseWaitCursor = true;
            progress.Visible = true;
            progress.Value = 0;
            var log = new Log(null);
            var t = new Thread(() =>
            {
                string error = null;
                int code;
                try
                {
                    code = Installer.Run(opts, log, (i, n, title) => BeginInvoke(new Action(() =>
                    {
                        progress.Value = (float)i / n;
                        SetStatus(title + "…", Theme.Muted);
                    })));
                }
                catch (Exception e) { error = e.Message; log.Write("ERROR: " + e); code = 1603; }
                BeginInvoke(new Action(() => Finish(code, error)));
            });
            t.IsBackground = true;
            t.Start();
        }

        void Finish(int code, string error)
        {
            running = false;
            finished = true;
            UseWaitCursor = false;
            ExitCode = code;
            cancel.Visible = false;
            install.Enabled = true;
            if (error != null)
            {
                progress.Failed = true;
                SetStatus("Kurulum başarısız: " + error + "  •  Kayıt: " + Program.LogPath, Theme.Error);
                install.Text = "Kapat";
                return;
            }
            progress.Value = 1f;
            if (code == 3010)
            {
                SetStatus("Kurulum tamamlandı • Sürücüyü etkinleştirmek için Windows'u yeniden başlatın.", Theme.Busy);
                install.Text = "Kapat";
                return;
            }
            SetStatus("Kurulum tamamlandı • Masaüstü ve Başlat menüsü kısayolları oluşturuldu.", Theme.Ok);
            launchPath = Path.Combine(Util.StartMenuDir(), Product.ShortcutName);
            install.Text = "CableDeck'i Aç";
        }

        // Through Explorer (the shortcut), so CableDeck.exe asks for elevation itself (UAC) and
        // does not inherit this installer's token.
        void Launch()
        {
            try
            {
                Process.Start(new ProcessStartInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe"),
                    "\"" + launchPath + "\""));
            }
            catch { }
        }
    }

    // A borderless TextBox inside a rounded (8 px) slate frame.
    class RoundedFrame : Panel
    {
        readonly TextBox box;

        public RoundedFrame(TextBox box)
        {
            this.box = box;
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw | ControlStyles.UserPaint, true);
            BackColor = Theme.Input;
            Controls.Add(box);
            box.GotFocus += (s, e) => Invalidate();
            box.LostFocus += (s, e) => Invalidate();
            box.EnabledChanged += (s, e) => Invalidate();
        }

        protected override void OnLayout(LayoutEventArgs e)
        {
            base.OnLayout(e);
            int pad = (int)Math.Round(box.Font.Height * 0.6f);
            box.SetBounds(pad, (Height - box.PreferredHeight) / 2 + 1, Math.Max(10, Width - pad * 2), box.PreferredHeight);
        }

        protected override void OnPaintBackground(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.Clear(Theme.OpaqueBack(this));
            if (!Theme.CanPaint(this)) return;
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
            var r = new RectangleF(0.5f, 0.5f, Width - 1.5f, Height - 1.5f);
            using (var path = Theme.Rounded(r, Theme.Px(g, 8)))
            {
                using (var b = new SolidBrush(Theme.Input)) g.FillPath(b, path);
                using (var pen = new Pen(box.Focused ? Theme.Accent : Theme.Border)) g.DrawPath(pen, path);
            }
        }
    }

    // Thin rounded progress bar: slate track, blue fill (red after a failure).
    class ProgressLine : Control
    {
        float value;
        bool failed;

        public ProgressLine()
        {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw | ControlStyles.UserPaint, true);
            TabStop = false;
        }

        public float Value { get { return value; } set { this.value = Math.Max(0f, Math.Min(1f, value)); Invalidate(); } }
        public bool Failed { get { return failed; } set { failed = value; Invalidate(); } }

        protected override void OnPaint(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.Clear(Theme.OpaqueBack(this));
            if (!Theme.CanPaint(this)) return;
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
            var r = new RectangleF(0, 0, Width - 1, Height - 1);
            using (var track = Theme.Rounded(r, r.Height / 2))
            using (var b = new SolidBrush(Theme.Card))
                g.FillPath(b, track);
            float w = r.Width * value;
            if (w < r.Height) return;
            using (var fill = Theme.Rounded(new RectangleF(0, 0, w, r.Height), r.Height / 2))
            using (var b = new SolidBrush(failed ? Theme.Error : Theme.Accent))
                g.FillPath(b, fill);
        }
    }
}
