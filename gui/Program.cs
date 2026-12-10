// CableDeck.exe: desktop control panel (C# 5, WinForms, .NET Framework 4, built with the
// csc.exe that ships with Windows; see scripts\build-windows.ps1).
//
// - "Paylaşımı Başlat": with "Ekranı Genişlet" on, enables the Virtual Display Driver device
//   (Root\MttVDD); then runs cabledeck-host.exe hidden (--gui) with the chosen resolution and
//   toggles, and shows its live status (`@cd {json}` lines on its stdout, see
//   host-windows\crates\cabledeck-host\src\status.rs).
// - "Paylaşımı Durdur", closing the window, logoff/shutdown: the host ends first (stdin closed;
//   it restores the default audio output on its way out), then the VDD device is disabled, so
//   Windows returns to its own screens and no window is stranded on an invisible monitor. The
//   host is in a kill-on-close job object and also exits when its stdin pipe breaks; whatever a
//   crash leaves behind (VDD on, audio on the virtual line) is undone at the next start.
// - Settings live in %LOCALAPPDATA%\CableDeck\config.json; the host's log in cabledeck-host.log there.
//
// Runs elevated (app.manifest): enabling / disabling a device needs administrator rights.
//
// Sources: Program.cs, MainForm.cs, Strings.cs, Config.cs, HostProcess.cs, LinkProbe.cs,
// ..\common\*.cs (Theme, Controls, VddController, ProcessRunner), generated BuildInfo.cs;
// resources: assets\icon\cabledeck.ico, assets\brand\cabledeck-wordmark.png.

using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;
using CableDeck.Common;

namespace CableDeck
{
    static class Program
    {
        static readonly string CrashLog = Path.Combine(Config.Dir, "gui-crash.log");

        // Appends the exception to %LOCALAPPDATA%\CableDeck\gui-crash.log; never throws.
        static void LogCrash(string kind, Exception ex)
        {
            try
            {
                Directory.CreateDirectory(Config.Dir);
                File.AppendAllText(CrashLog, "# " + DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss") + "  " + kind +
                    "  v" + BuildInfo.Version + Environment.NewLine + (ex != null ? ex.ToString() : "(no exception object)") +
                    Environment.NewLine + Environment.NewLine, new System.Text.UTF8Encoding(false));
            }
            catch { }
        }

        [DllImport("user32.dll")]
        static extern bool SetForegroundWindow(IntPtr hwnd);
        [DllImport("user32.dll")]
        static extern bool ShowWindow(IntPtr hwnd, int cmd);
        [DllImport("user32.dll")]
        static extern bool PostMessage(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam);

        [STAThread]
        static void Main()
        {
            bool first;
            using (var single = new Mutex(true, @"Global\CableDeckControlPanel", out first))
            {
                if (!first)
                {
                    // Already open: bring that window to the front. A window hidden to the tray has
                    // no MainWindowHandle, so it is also asked by broadcast message.
                    PostMessage((IntPtr)0xFFFF /* HWND_BROADCAST */, MainForm.ShowMessage, IntPtr.Zero, IntPtr.Zero);
                    foreach (var p in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(Application.ExecutablePath)))
                    {
                        if (p.Id == Process.GetCurrentProcess().Id || p.MainWindowHandle == IntPtr.Zero) continue;
                        ShowWindow(p.MainWindowHandle, 9 /* SW_RESTORE */);
                        SetForegroundWindow(p.MainWindowHandle);
                    }
                    return;
                }
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                // UI exceptions reach ThreadException (logged, shown, the app keeps running) instead
                // of closing the window silently.
                Application.SetUnhandledExceptionMode(UnhandledExceptionMode.CatchException);
                AppDomain.CurrentDomain.UnhandledException += (s, e) =>
                {
                    LogCrash("UnhandledException", e.ExceptionObject as Exception);
                    try { VddController.DisableIfEnabled(); } catch { }
                    HostProcess.RestoreAudio();
                };
                Application.ThreadException += (s, e) =>
                {
                    LogCrash("ThreadException", e.Exception);
                    MessageBox.Show(e.Exception.Message + "\n\n" + S.Format("err.details", CrashLog), "CableDeck",
                        MessageBoxButtons.OK, MessageBoxIcon.Error);
                };
                Application.Run(new MainForm());
                GC.KeepAlive(single);
            }
        }
    }
}
