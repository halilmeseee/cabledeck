// Main window: top bar ("CableDeck" + Home / Settings tabs) over two pages.
//   Home:     one status card (device mark, tablet name, connection state, "120 Hz" and GPU
//             pills), the full-width start / stop button and a one-line status text.
//   Settings: three cards: stream options, app & resources, about.
// Layout is TableLayoutPanels designed at 96 DPI and scaled by AutoScaleMode.Dpi. The UI changes
// only on events (host status lines, network / USB changes, user input): no polling timer.

using System;
using System.Collections.Generic;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Net.NetworkInformation;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;
using CableDeck.Common;

namespace CableDeck
{
    enum ShareState { Idle, Starting, Running, Stopping }

    class MainForm : Form
    {
        const string RepoUrl = "https://github.com/halilmeseee/cabledeck";
        const string IssuesUrl = "https://github.com/halilmeseee/cabledeck/issues";
        const int WM_DEVICECHANGE = 0x0219;

        readonly Config config = Config.Load();
        readonly HostProcess host = new HostProcess();
        // Text setters re-run when the language changes.
        readonly List<Action> texts = new List<Action>();

        readonly TabButton homeTab = new TabButton(), settingsTab = new TabButton();
        readonly Panel homePage, settingsPage;

        // Home
        readonly DeviceGlyph glyph = new DeviceGlyph();
        readonly Label deviceName;
        readonly StatusLine stateLine = new StatusLine();
        readonly Pill hzPill = new Pill(), gpuPill = new Pill();
        readonly PrimaryButton share = new PrimaryButton();
        readonly Label statusText;

        // Settings
        readonly ThemedCombo resolution = new ThemedCombo(), language = new ThemedCombo();
        readonly ToggleSwitch audio = new ToggleSwitch(), pen = new ToggleSwitch(), touch = new ToggleSwitch();
        readonly Label aboutLine;
        // System tray: the app icon while CableDeck runs; the tooltip carries the status line.
        readonly NotifyIcon tray;

        // Debounces setting changes while sharing (one-shot, runs only after a change); also the
        // USB arrival debounce for the idle link probe.
        readonly System.Windows.Forms.Timer restartTimer = new System.Windows.Forms.Timer { Interval = 700 };
        readonly System.Windows.Forms.Timer probeTimer = new System.Windows.Forms.Timer { Interval = 600 };

        ShareState state = ShareState.Idle;
        bool closeWhenStopped;
        // Set by tray > Exit (and logoff / shutdown): the window really closes instead of hiding.
        bool exitRequested;
        bool hiddenTipShown;
        // A second CableDeck.exe posts this to bring the (possibly hidden) window back.
        public static readonly int ShowMessage = RegisterWindowMessage("CableDeck.ShowControlPanel");
        [System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
        static extern int RegisterWindowMessage(string name);
        bool loading = true;
        // From the host (`@cd` events).
        string hostState;             // starting | waiting | link
        bool live;                    // a session is streaming
        string tablet, gpu, gpuKind, gpuVendor;
        int fps;
        // An Android device is on the USB cable (LinkProbe), for the idle status line.
        bool deviceUp;
        // A one-off message instead of the state text (errors, reconnecting); cleared on the next change.
        string message;
        bool messageIsError;

        public MainForm()
        {
            S.Language = config.Language;
            SuspendLayout(); // AutoScale (Dpi) runs at ResumeLayout, over the whole design
            Text = "CableDeck";
            FormBorderStyle = FormBorderStyle.FixedSingle;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            BackColor = Theme.Back;
            ForeColor = Theme.Text;
            Theme.Dpi(this);
            Font = Theme.Font(9.75f, FontStyle.Regular);
            ClientSize = new Size(500, 640);
            try { Icon = Theme.AppIcon(new Size(32, 32)); } catch { }
            tray = new NotifyIcon { Text = "CableDeck", Visible = true };
            try { tray.Icon = Theme.AppIcon(SystemInformation.SmallIconSize); } catch { }
            var trayMenu = new ContextMenuStrip();
            var trayShow = trayMenu.Items.Add("");
            var trayExit = trayMenu.Items.Add("");
            trayShow.Click += (s, e) => ShowFromTray();
            trayExit.Click += (s, e) => ExitApp();
            texts.Add(() => { trayShow.Text = S.Get("tray.show"); trayExit.Text = S.Get("tray.exit"); });
            tray.ContextMenuStrip = trayMenu;
            tray.MouseClick += (s, e) => { if (e.Button == MouseButtons.Left) ShowFromTray(); };

            deviceName = Theme.Label("", Theme.Semibold(15f), Theme.Text);
            statusText = Theme.Label("", Theme.Font(9.25f, FontStyle.Regular), Theme.Muted);
            aboutLine = Theme.Label("", Theme.Font(9.75f, FontStyle.Regular), Theme.Text);
            foreach (var c in new[] { resolution, language }) c.Font = Theme.Font(9.75f, FontStyle.Regular);

            var root = new TableLayoutPanel { Dock = DockStyle.Fill, ColumnCount = 1, RowCount = 3, Margin = Padding.Empty, Padding = Padding.Empty };
            root.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            root.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            root.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            root.RowStyles.Add(new RowStyle(SizeType.Percent, 100));
            root.Controls.Add(BuildTopBar(), 0, 0);
            root.Controls.Add(new Panel { Dock = DockStyle.Fill, Height = 1, Margin = Padding.Empty, BackColor = Theme.Card }, 0, 1);

            var content = new Panel { Dock = DockStyle.Fill, Margin = Padding.Empty, BackColor = Theme.Back };
            homePage = BuildHome();
            settingsPage = BuildSettings();
            content.Controls.Add(homePage);
            content.Controls.Add(settingsPage);
            root.Controls.Add(content, 0, 2);
            Controls.Add(root);

            homeTab.Click += (s, e) => ShowPage(true);
            settingsTab.Click += (s, e) => ShowPage(false);
            share.Click += (s, e) => ToggleSharing();
            resolution.SelectedIndexChanged += (s, e) => ResolutionPicked();
            audio.CheckedChanged += (s, e) => SettingsChanged(true);
            pen.CheckedChanged += (s, e) => SettingsChanged(true);
            touch.CheckedChanged += (s, e) => SettingsChanged(true);
            language.SelectedIndexChanged += (s, e) =>
            {
                if (loading) return;
                config.Language = S.Languages[Math.Max(0, language.SelectedIndex)];
                config.Save();
                S.Language = config.Language;
                ApplyTexts();
            };
            restartTimer.Tick += (s, e) => { restartTimer.Stop(); RestartHost(); };
            probeTimer.Tick += (s, e) => { probeTimer.Stop(); Probe(); };

            host.Status += ev => UI(() => OnHostStatus(ev));
            host.Exited += (code, last) => UI(() => OnHostExited(code, last));
            SessionEndingEventHandler sessionEnding = (s, e) => StopBlocking();
            SystemEvents.SessionEnding += sessionEnding;
            NetworkAddressChangedEventHandler netChanged = (s, e) => UI(() => { probeTimer.Stop(); probeTimer.Start(); });
            NetworkChange.NetworkAddressChanged += netChanged;
            Disposed += (s, e) =>
            {
                SystemEvents.SessionEnding -= sessionEnding;
                NetworkChange.NetworkAddressChanged -= netChanged;
                restartTimer.Dispose();
                probeTimer.Dispose();
                tray.Visible = false;
                tray.Dispose();
                trayMenu.Dispose();
            };

            ShowPage(true);
            ApplyTexts();
            loading = false;
            ResumeLayout(false);
            PerformLayout();
        }

        // ---- Layout ---------------------------------------------------------------------------

        Control BuildTopBar()
        {
            var bar = new TableLayoutPanel
            {
                Dock = DockStyle.Fill,
                AutoSize = true,
                AutoSizeMode = AutoSizeMode.GrowAndShrink,
                ColumnCount = 4,
                RowCount = 1,
                Padding = new Padding(18, 12, 18, 12),
                Margin = Padding.Empty,
                BackColor = Theme.Back,
            };
            bar.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            bar.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            bar.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            bar.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            var title = new Wordmark { Font = Theme.Font(12f, FontStyle.Regular), Anchor = AnchorStyles.Left, Margin = new Padding(0, 0, 16, 0) };
            foreach (var t in new[] { homeTab, settingsTab })
            {
                t.Font = Theme.Font(9.75f, FontStyle.Regular);
                t.Anchor = AnchorStyles.Left;
                t.Margin = new Padding(0, 0, 4, 0);
            }
            Bind(homeTab, "tab.home");
            Bind(settingsTab, "tab.settings");
            bar.Controls.Add(title, 0, 0);
            bar.Controls.Add(homeTab, 1, 0);
            bar.Controls.Add(settingsTab, 2, 0);
            return bar;
        }

        Panel BuildHome()
        {
            var page = new TableLayoutPanel
            {
                Dock = DockStyle.Fill,
                ColumnCount = 1,
                RowCount = 3,
                Padding = new Padding(20, 20, 20, 14),
                Margin = Padding.Empty,
                BackColor = Theme.Back,
            };
            page.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            page.RowStyles.Add(new RowStyle(SizeType.Percent, 100));
            page.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            page.RowStyles.Add(new RowStyle(SizeType.AutoSize));

            // Status card: content centred vertically between two flexible rows.
            var card = new Card { AutoSize = false, Dock = DockStyle.Fill, ColumnCount = 1, RowCount = 6, Margin = new Padding(0, 0, 0, 16) };
            card.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            card.RowStyles.Add(new RowStyle(SizeType.Percent, 50));
            for (int i = 0; i < 4; i++) card.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            card.RowStyles.Add(new RowStyle(SizeType.Percent, 50));

            glyph.Font = Theme.Font(13f, FontStyle.Regular);
            glyph.Anchor = AnchorStyles.None;
            glyph.Margin = new Padding(0, 0, 0, 18);
            deviceName.Anchor = AnchorStyles.None;
            deviceName.Margin = new Padding(0, 0, 0, 6);
            stateLine.Font = Theme.Font(10f, FontStyle.Regular);
            stateLine.Anchor = AnchorStyles.None;
            stateLine.Margin = new Padding(0, 0, 0, 14);

            var pills = new FlowLayoutPanel
            {
                AutoSize = true,
                AutoSizeMode = AutoSizeMode.GrowAndShrink,
                WrapContents = false,
                Anchor = AnchorStyles.None,
                Margin = Padding.Empty,
                BackColor = Color.Transparent,
            };
            foreach (var p in new[] { hzPill, gpuPill })
            {
                p.Font = Theme.Semibold(9f);
                p.Margin = new Padding(4, 0, 4, 0);
                p.Shown = false;
            }
            hzPill.Text = Config.RefreshHz + " Hz";
            hzPill.Tint = Theme.Muted;
            gpuPill.Text = "GPU";
            pills.Controls.Add(hzPill);
            pills.Controls.Add(gpuPill);

            card.Controls.Add(glyph, 0, 1);
            card.Controls.Add(deviceName, 0, 2);
            card.Controls.Add(stateLine, 0, 3);
            card.Controls.Add(pills, 0, 4);

            share.Font = Theme.Semibold(11f);
            share.Height = 46;
            share.Anchor = AnchorStyles.Left | AnchorStyles.Right;
            share.Margin = new Padding(0, 0, 0, 10);

            statusText.Anchor = AnchorStyles.Left | AnchorStyles.Right;
            statusText.TextAlign = ContentAlignment.MiddleCenter;
            statusText.AutoEllipsis = true;

            page.Controls.Add(card, 0, 0);
            page.Controls.Add(share, 0, 1);
            page.Controls.Add(statusText, 0, 2);
            return page;
        }

        Panel BuildSettings()
        {
            var page = new Panel { Dock = DockStyle.Fill, AutoScroll = true, Margin = Padding.Empty, Padding = new Padding(20, 16, 20, 4), BackColor = Theme.Back };
            var stack = new TableLayoutPanel
            {
                Dock = DockStyle.Top,
                AutoSize = true,
                AutoSizeMode = AutoSizeMode.GrowAndShrink,
                ColumnCount = 1,
                Margin = Padding.Empty,
                BackColor = Theme.Back,
            };
            stack.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));

            // 1) Stream
            var stream = NewCard("card.stream");
            FillResolutions();
            texts.Add(FillResolutions);
            resolution.Width = 210;
            AddRow(stream, "res.title", "res.desc", resolution);
            audio.Checked = config.Audio;
            AddRow(stream, "audio.title", "audio.desc", audio);
            pen.Checked = config.Pen;
            AddRow(stream, "pen.title", "pen.desc", pen);
            touch.Checked = config.Touch;
            AddRow(stream, "touch.title", "touch.desc", touch);

            // 2) App & resources
            var app = NewCard("card.app");
            language.Items.AddRange(S.LanguageNames);
            language.SelectedIndex = Math.Max(0, Array.IndexOf(S.Languages, config.Language));
            language.Width = 150;
            AddRow(app, "lang.title", "lang.desc", language);
            var links = new TableLayoutPanel
            {
                Dock = DockStyle.Fill,
                AutoSize = true,
                AutoSizeMode = AutoSizeMode.GrowAndShrink,
                ColumnCount = 2,
                RowCount = 1,
                Margin = new Padding(0, 10, 0, 0),
                BackColor = Color.Transparent,
            };
            links.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
            links.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 50));
            var github = new SecondaryButton { Height = 36, Anchor = AnchorStyles.Left | AnchorStyles.Right, Margin = new Padding(0, 0, 5, 0) };
            var issue = new SecondaryButton { Height = 36, Anchor = AnchorStyles.Left | AnchorStyles.Right, Margin = new Padding(5, 0, 0, 0) };
            Bind(github, "link.github");
            Bind(issue, "link.issue");
            github.Click += (s, e) => Theme.Open(RepoUrl);
            issue.Click += (s, e) => ReportIssue(issue);
            links.Controls.Add(github, 0, 0);
            links.Controls.Add(issue, 1, 0);
            int row = app.RowCount;
            app.RowCount = row + 1;
            app.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            app.Controls.Add(links, 0, row);
            app.SetColumnSpan(links, 2);

            // 3) About
            var about = NewCard("card.about");
            row = about.RowCount;
            about.RowCount = row + 1;
            about.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            aboutLine.Margin = new Padding(0, 2, 0, 0);
            texts.Add(() => aboutLine.Text = S.Format("about.line", BuildInfo.Version));
            about.Controls.Add(aboutLine, 0, row);
            about.SetColumnSpan(aboutLine, 2);

            stack.Controls.Add(stream);
            stack.Controls.Add(app);
            stack.Controls.Add(about);
            for (int i = 0; i < 3; i++) stack.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            page.Controls.Add(stack);
            return page;
        }

        // "Sorun Bildir": diag + log tail -> masked report -> clipboard + desktop file, then the
        // GitHub new-issue page with a short summary (the full report is pasted with Ctrl+V).
        bool reporting;
        void ReportIssue(Control button)
        {
            if (reporting) return;
            reporting = true;
            button.Enabled = false;
            string report = null, url = null;
            Background(() =>
            {
                var diag = IssueReport.RunDiag(HostProcess.ExePath(), 15000);
                var log = IssueReport.Tail(HostProcess.LogPath, IssueReport.LogLines);
                var os = WindowsVersion();
                var profile = Path.GetFileName(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile) ?? "");
                var serials = UsbSerials();
                Func<string, string> mask = t => IssueReport.Mask(t, Environment.UserName, Environment.MachineName, new[] { profile }, serials);
                report = mask(IssueReport.Build(BuildInfo.Version, os, diag, log, HostProcess.LogPath));
                var summary = IssueReport.Summary(mask(diag));
                url = IssueReport.IssueUrl(mask(IssueReport.Title(BuildInfo.Version, summary)), BuildInfo.Version, mask(os), summary);
            }, error =>
            {
                reporting = false;
                button.Enabled = true;
                if (error != null)
                {
                    MessageBox.Show(this, S.Format("report.failed", error.Message), "CableDeck", MessageBoxButtons.OK, MessageBoxIcon.Error);
                    return;
                }
                bool copied = false;
                for (int i = 0; i < 5 && !copied; i++)
                {
                    // The clipboard can be briefly held by another program.
                    try { Clipboard.SetText(report); copied = true; }
                    catch (System.Runtime.InteropServices.ExternalException) { System.Threading.Thread.Sleep(100); }
                }
                string saved = null;
                try
                {
                    saved = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), "CableDeck-Rapor.txt");
                    File.WriteAllText(saved, report, new UTF8Encoding(true));
                }
                catch { saved = null; }
                Theme.Open(url);
                var text = copied ? S.Get("report.done") : S.Get("report.noClipboard");
                if (saved != null) text += "\n\n" + S.Format("report.saved", saved);
                MessageBox.Show(this, text, S.Get("link.issue"), MessageBoxButtons.OK, MessageBoxIcon.Information);
            });
        }

        static string WindowsVersion()
        {
            try
            {
                using (var k = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows NT\CurrentVersion"))
                {
                    if (k == null) return Environment.OSVersion.VersionString;
                    var build = Convert.ToString(k.GetValue("CurrentBuild"));
                    var name = Convert.ToString(k.GetValue("ProductName"));
                    int b;
                    // Windows 11 still reports "Windows 10" in ProductName.
                    if (int.TryParse(build, out b) && b >= 22000) name = name.Replace("Windows 10", "Windows 11");
                    return (name + " " + k.GetValue("DisplayVersion") + " (build " + build + "." + k.GetValue("UBR") + ")").Trim();
                }
            }
            catch { return Environment.OSVersion.VersionString; }
        }

        // Serial numbers of USB devices Windows has seen (Enum\USB\VID_x&PID_y\<serial>).
        static List<string> UsbSerials()
        {
            var ids = new List<string>();
            try
            {
                using (var usb = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Enum\USB"))
                    if (usb != null)
                        foreach (var dev in usb.GetSubKeyNames())
                            using (var k = usb.OpenSubKey(dev))
                                if (k != null)
                                    foreach (var inst in k.GetSubKeyNames()) ids.Add(@"USB\" + dev + @"\" + inst);
            }
            catch { }
            return IssueReport.SerialsFromInstanceIds(ids);
        }

        Card NewCard(string titleKey)
        {
            var card = new Card { ColumnCount = 2, RowCount = 1 };
            card.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            card.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            card.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            var title = Theme.Label("", Theme.Semibold(10.5f), Theme.Text);
            title.Margin = new Padding(0, 0, 0, 6);
            Bind(title, titleKey);
            card.Controls.Add(title, 0, 0);
            card.SetColumnSpan(title, 2);
            return card;
        }

        // A setting row: title over a muted description on the left, the control on the right.
        void AddRow(Card card, string titleKey, string descKey, Control control)
        {
            int row = card.RowCount;
            card.RowCount = row + 1;
            card.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            var text = new TableLayoutPanel
            {
                Dock = DockStyle.Fill,
                AutoSize = true,
                AutoSizeMode = AutoSizeMode.GrowAndShrink,
                ColumnCount = 1,
                RowCount = 2,
                Margin = new Padding(0, 5, 12, 5),
                BackColor = Color.Transparent,
            };
            text.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            var title = Theme.Label("", Theme.Font(9.75f, FontStyle.Regular), Theme.Text);
            var desc = Theme.Label("", Theme.Font(8.5f, FontStyle.Regular), Theme.Muted);
            desc.Anchor = AnchorStyles.Left | AnchorStyles.Right; // wraps instead of running under the control
            desc.Margin = new Padding(0, 1, 0, 0);
            Bind(title, titleKey);
            Bind(desc, descKey);
            text.Controls.Add(title, 0, 0);
            text.Controls.Add(desc, 0, 1);
            control.Anchor = AnchorStyles.Right;
            control.Margin = new Padding(0, 5, 0, 5);
            var toggle = control as ToggleSwitch;
            if (toggle != null)
            {
                title.Cursor = Cursors.Hand;
                title.Click += (s, e) => toggle.Checked = !toggle.Checked;
                texts.Add(() => toggle.AccessibleName = S.Get(titleKey));
            }
            card.Controls.Add(text, 0, row);
            card.Controls.Add(control, 1, row);
        }

        void Bind(Control c, string key)
        {
            texts.Add(() => c.Text = S.Get(key));
        }

        void ApplyTexts()
        {
            foreach (var t in texts) t();
            RefreshHome();
        }

        void ShowPage(bool home)
        {
            homeTab.Selected = home;
            settingsTab.Selected = !home;
            homePage.Visible = home;
            settingsPage.Visible = !home;
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            Theme.DarkTitleBar(Handle);
        }

        // ---- Status -------------------------------------------------------------------------------

        void RefreshHome()
        {
            // Name from the device's HELLO (manufacturer + model); empty: "Android Cihaz".
            var name = live ? (string.IsNullOrEmpty(tablet) ? S.Get("device.android") : tablet)
                : !string.IsNullOrEmpty(config.LastTablet) ? config.LastTablet : S.Get("device.none");
            deviceName.Text = name;
            deviceName.ForeColor = live ? Theme.Text : Theme.Muted;
            glyph.Linked = live;

            if (live) { stateLine.Dot = Theme.Ok; stateLine.Text = S.Get("state.connected"); }
            else if (state == ShareState.Running || state == ShareState.Starting) { stateLine.Dot = Theme.Busy; stateLine.Text = S.Get("state.connecting"); }
            else { stateLine.Dot = Theme.Off; stateLine.Text = S.Get("state.offline"); }

            hzPill.Shown = live;
            gpuPill.Shown = live && !string.IsNullOrEmpty(gpu);
            if (live)
            {
                hzPill.Text = (fps > 0 ? fps : Config.RefreshHz) + " Hz";
                gpuPill.Text = gpu + " • " + gpuKind;
                gpuPill.Tint = gpuVendor == "intel" ? Theme.Intel : gpuVendor == "nvidia" ? Theme.Nvidia
                    : gpuVendor == "amd" ? Theme.Amd : Theme.Muted;
            }

            share.Text = S.Get(state == ShareState.Running || state == ShareState.Stopping ? "share.stop" : "share.start");
            share.Enabled = state == ShareState.Idle || state == ShareState.Running;

            statusText.ForeColor = message != null && messageIsError ? Theme.Error : Theme.Muted;
            statusText.Text = message ?? StateText();
            var tip = "CableDeck • " + (live ? name : statusText.Text);
            tray.Text = tip.Length > 63 ? tip.Substring(0, 62) + "…" : tip;
        }

        void ShowFromTray()
        {
            if (!Visible) Show();
            if (WindowState == FormWindowState.Minimized) WindowState = FormWindowState.Normal;
            BringToFront();
            Activate();
        }

        // Tray > Exit: stop sharing (the host puts the default speaker back on its way out), turn
        // the virtual monitor off, then close for real.
        void ExitApp()
        {
            exitRequested = true;
            Close();
        }

        string StateText()
        {
            switch (state)
            {
                case ShareState.Starting: return S.Get("line.starting");
                case ShareState.Stopping: return S.Get("line.stopping");
                case ShareState.Running:
                    if (live) return S.Get("line.live");
                    if (hostState == "link") return S.Get("line.link");
                    if (hostState == "waiting") return S.Get("line.waiting");
                    return S.Get("line.starting");
                default:
                    return S.Get(deviceUp ? "line.ready" : "line.noLink");
            }
        }

        void Say(string text, bool error)
        {
            message = text;
            messageIsError = error;
            RefreshHome();
        }

        void ClearSession()
        {
            live = false;
            hostState = null;
            tablet = gpu = gpuKind = gpuVendor = null;
            fps = 0;
        }

        // Idle device probe (an Android device on the USB cable), off the UI thread.
        void Probe()
        {
            Background(() =>
            {
                var up = LinkProbe.DeviceConnected();
                UI(() => { deviceUp = up; if (state == ShareState.Idle) RefreshHome(); });
            }, null);
        }

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == ShowMessage && ShowMessage != 0)
            {
                ShowFromTray();
                return;
            }
            base.WndProc(ref m);
            if (m.Msg == WM_DEVICECHANGE && !loading)
            {
                probeTimer.Stop();
                probeTimer.Start();
            }
        }

        // ---- Sharing ------------------------------------------------------------------------------

        protected override void OnShown(EventArgs e)
        {
            base.OnShown(e);
            Probe();
            // A crash of a previous run may have left the virtual monitor on or the default
            // audio output on the virtual line: put both back.
            if (System.Diagnostics.Process.GetProcessesByName("cabledeck-host").Length == 0)
                Background(() => { VddController.DisableIfEnabled(); HostProcess.RestoreAudio(); }, null);
        }

        void UI(Action a)
        {
            if (IsDisposed || !IsHandleCreated) return;
            try { BeginInvoke(a); } catch (InvalidOperationException) { }
        }

        // Runs work off the UI thread; then (on the UI thread) done(error or null).
        void Background(Action work, Action<Exception> done)
        {
            var t = new Thread(() =>
            {
                Exception error = null;
                try { work(); } catch (Exception ex) { error = ex; }
                if (done != null) UI(() => done(error));
            }) { IsBackground = true };
            t.Start();
        }

        // Items: the presets, the current custom size (if any), "Custom...". Selection follows config.
        bool fillingResolutions;
        void FillResolutions()
        {
            fillingResolutions = true;
            try
            {
                resolution.Items.Clear();
                foreach (var r in Config.Resolutions) resolution.Items.Add(Config.ResolutionLabel(r));
                int w, h;
                Config.TryParseResolution(config.Resolution, out w, out h);
                if (config.IsCustom) resolution.Items.Add(S.Format("res.customItem", w, h, config.Fps));
                resolution.Items.Add(S.Get("res.custom"));
                resolution.SelectedIndex = config.IsCustom ? Config.Resolutions.Length
                    : Math.Max(0, Array.IndexOf(Config.Resolutions, config.Resolution));
            }
            finally { fillingResolutions = false; }
        }

        void ResolutionPicked()
        {
            if (fillingResolutions || loading) return;
            if (resolution.SelectedIndex != resolution.Items.Count - 1)
            {
                SettingsChanged(true);
                return;
            }
            // "Custom...": ask, keep the previous choice on cancel.
            int w, h;
            Config.TryParseResolution(config.Resolution, out w, out h);
            bool changed = false;
            using (var dlg = new CustomResolutionDialog(w, h, config.Fps))
            {
                if (dlg.ShowDialog(this) == DialogResult.OK)
                {
                    var res = dlg.ResultWidth + "x" + dlg.ResultHeight;
                    changed = res != config.Resolution || dlg.ResultFps != config.Fps;
                    config.Resolution = res;
                    config.Fps = dlg.ResultFps;
                }
            }
            FillResolutions();
            if (changed) SettingsChanged(true);
        }

        void ReadSettings()
        {
            // Presets carry 120 Hz; the custom entry keeps config.Resolution / config.Fps as set.
            int i = resolution.SelectedIndex;
            if (i >= 0 && i < Config.Resolutions.Length)
            {
                config.Resolution = Config.Resolutions[i];
                config.Fps = Config.RefreshHz;
            }
            config.Audio = audio.Checked;
            config.Pen = pen.Checked;
            config.Touch = touch.Checked;
        }

        void SettingsChanged(bool restart)
        {
            if (loading) return;
            ReadSettings();
            config.Save();
            // While sharing, apply by restarting the host (the virtual monitor stays on).
            if (restart && state == ShareState.Running)
            {
                restartTimer.Stop();
                restartTimer.Start();
            }
        }

        void SetState(ShareState s)
        {
            state = s;
            RefreshHome();
            // Window closed while starting / stopping: finish the shutdown once that settles.
            if (closeWhenStopped)
            {
                if (s == ShareState.Idle) UI(Close);
                else if (s == ShareState.Running) UI(() => StopSharing(null));
            }
        }

        void ToggleSharing()
        {
            if (state == ShareState.Idle) StartSharing();
            else if (state == ShareState.Running) StopSharing(null);
        }

        // The VDD monitor is switched on while sharing; whether Windows extends or duplicates onto
        // it is the user's choice (Win+P). Returns a warning to show, or null.
        string PrepareDisplay()
        {
            switch (VddController.State())
            {
                case VddState.Disabled: VddController.SetEnabled(true); return null;
                case VddState.Missing: return S.Get("line.noVdd");
                default: return null;
            }
        }

        void StartSharing()
        {
            ReadSettings();
            config.Save();
            message = null;
            ClearSession();
            SetState(ShareState.Starting);
            string warning = null;
            Background(() =>
            {
                warning = PrepareDisplay();
                host.Start(config.HostArguments());
            }, error =>
            {
                if (error != null)
                {
                    message = S.Format("err.start", error.Message);
                    messageIsError = true;
                    SetState(ShareState.Idle);
                    Background(() => { host.Stop(); VddController.DisableIfEnabled(); }, null);
                    return;
                }
                message = warning;
                messageIsError = false;
                SetState(ShareState.Running);
            });
        }

        // then: runs on the UI thread once the host is down and the virtual monitor is off.
        void StopSharing(Action then)
        {
            restartTimer.Stop();
            message = null;
            SetState(ShareState.Stopping);
            Background(() =>
            {
                host.Stop(); // the host restores the default audio output on its way out
                VddController.DisableIfEnabled();
            }, error =>
            {
                ClearSession();
                if (error != null) { message = S.Format("err.vdd", error.Message); messageIsError = true; }
                SetState(ShareState.Idle);
                Probe();
                if (then != null) then();
            });
        }

        // Logoff / shutdown / crash: no time for the UI, do it synchronously.
        void StopBlocking()
        {
            try { host.Stop(); } catch { }
            try { VddController.DisableIfEnabled(); } catch { }
        }

        void RestartHost()
        {
            if (state != ShareState.Running) return;
            message = null;
            ClearSession();
            SetState(ShareState.Starting);
            string warning = null;
            Background(() =>
            {
                host.Stop();
                warning = PrepareDisplay();
                host.Start(config.HostArguments());
            }, error =>
            {
                if (error != null)
                {
                    var text = S.Format("err.start", error.Message);
                    StopSharing(() => Say(text, true));
                    return;
                }
                message = warning;
                messageIsError = false;
                SetState(ShareState.Running);
            });
        }

        static string Str(Dictionary<string, object> ev, string key)
        {
            object v;
            return ev.TryGetValue(key, out v) && v != null ? Convert.ToString(v, CultureInfo.InvariantCulture) : null;
        }

        static int Int(Dictionary<string, object> ev, string key)
        {
            object v;
            if (!ev.TryGetValue(key, out v) || v == null) return 0;
            try { return Convert.ToInt32(v, CultureInfo.InvariantCulture); } catch { return 0; }
        }

        void OnHostStatus(Dictionary<string, object> ev)
        {
            if (state != ShareState.Running) return;
            switch (Str(ev, "ev"))
            {
                case "state":
                    var s = Str(ev, "state");
                    if (s == hostState && !live) return;
                    live = false;
                    hostState = s;
                    // A pending "reconnecting" / error stays until the link state really changes.
                    if (s != "link") message = null;
                    RefreshHome();
                    break;
                case "session":
                    live = true;
                    message = null;
                    tablet = (Str(ev, "tablet") ?? "").Trim();
                    fps = Int(ev, "fps");
                    gpu = Str(ev, "gpu");
                    gpuKind = Str(ev, "gpu_kind");
                    gpuVendor = Str(ev, "gpu_vendor");
                    if (tablet.Length > 0 && config.LastTablet != tablet) { config.LastTablet = tablet; config.Save(); }
                    RefreshHome();
                    break;
                case "encoder":
                    gpu = Str(ev, "gpu");
                    gpuKind = Str(ev, "gpu_kind");
                    gpuVendor = Str(ev, "gpu_vendor");
                    RefreshHome();
                    break;
                case "ended":
                    live = false;
                    Say(S.Get("line.reconnecting"), false);
                    break;
                case "error":
                    live = false;
                    Say(S.Format("err.generic", Str(ev, "message")), true);
                    break;
            }
        }

        void OnHostExited(int code, string lastLine)
        {
            if (state != ShareState.Running) return;
            var text = S.Format("err.host", code, lastLine != null ? ": " + TrimLog(lastLine) : "");
            StopSharing(() => Say(text, true));
        }

        static string TrimLog(string logLine)
        {
            // "[time LEVEL module] message" -> message
            int i = logLine.IndexOf("] ", StringComparison.Ordinal);
            return i >= 0 ? logLine.Substring(i + 2) : logLine;
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            // The X button only hides the window: sharing and the host keep running, the tray
            // icon brings it back. Exit (tray menu), logoff and shutdown really close.
            if (!exitRequested && e.CloseReason == CloseReason.UserClosing)
            {
                e.Cancel = true;
                Hide();
                if (!hiddenTipShown)
                {
                    hiddenTipShown = true;
                    try { tray.ShowBalloonTip(4000, "CableDeck", S.Get("tray.hidden"), ToolTipIcon.Info); } catch { }
                }
                return;
            }
            if (state != ShareState.Idle && e.CloseReason != CloseReason.WindowsShutDown)
            {
                e.Cancel = true;
                if (closeWhenStopped) return;
                closeWhenStopped = true; // SetState closes the window once sharing is off
                if (state == ShareState.Running) StopSharing(null);
                return;
            }
            if (e.CloseReason == CloseReason.WindowsShutDown) StopBlocking();
            // Belt and braces: a host that died mid-session may have left the default output on
            // the virtual line (no-op when nothing is pending).
            else try { HostProcess.RestoreAudio(); } catch { }
            base.OnFormClosing(e);
        }
    }
}
