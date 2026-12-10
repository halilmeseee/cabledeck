// "Custom..." resolution dialog: width, height and refresh rate of the virtual monitor.
// cabledeck-host adds the mode to the VDD's mode list (vdd_settings.xml + RELOAD_DRIVER) when the
// driver does not offer it yet, then applies it with ChangeDisplaySettingsExW.

using System;
using System.Drawing;
using System.Windows.Forms;

namespace CableDeck
{
    class CustomResolutionDialog : Form
    {
        readonly NumericUpDown width = Num(Config.MinWidth, Config.MaxWidth);
        readonly NumericUpDown height = Num(Config.MinHeight, Config.MaxHeight);
        readonly NumericUpDown fps = Num(Config.MinFps, Config.MaxFps);

        public int ResultWidth { get { return (int)width.Value & ~1; } }
        public int ResultHeight { get { return (int)height.Value & ~1; } }
        public int ResultFps { get { return (int)fps.Value; } }

        static NumericUpDown Num(int min, int max)
        {
            return new NumericUpDown
            {
                Minimum = min,
                Maximum = max,
                Width = 110,
                BackColor = Theme.Input,
                ForeColor = Theme.Text,
                BorderStyle = BorderStyle.FixedSingle,
                TextAlign = HorizontalAlignment.Right,
                Margin = new Padding(0, 4, 0, 4),
            };
        }

        static Button NewButton(string text, bool primary)
        {
            var b = new Button
            {
                Text = text,
                FlatStyle = FlatStyle.Flat,
                BackColor = primary ? Theme.Accent : Theme.Card,
                ForeColor = Theme.Text,
                AutoSize = true,
                Padding = new Padding(10, 2, 10, 2),
                Margin = new Padding(8, 0, 0, 0),
            };
            b.FlatAppearance.BorderColor = primary ? Theme.Accent : Theme.Border;
            return b;
        }

        public CustomResolutionDialog(int w, int h, int hz)
        {
            Text = S.Get("res.customTitle");
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = MinimizeBox = false;
            ShowInTaskbar = false;
            StartPosition = FormStartPosition.CenterParent;
            AutoScaleMode = AutoScaleMode.Dpi;
            AutoSize = true;
            AutoSizeMode = AutoSizeMode.GrowAndShrink;
            BackColor = Theme.Back;
            ForeColor = Theme.Text;
            Font = Theme.Font(9.75f, FontStyle.Regular);
            Padding = new Padding(16);
            try { Icon = Theme.AppIcon(new Size(32, 32)); } catch { }

            width.Value = Math.Max(Config.MinWidth, Math.Min(Config.MaxWidth, w));
            height.Value = Math.Max(Config.MinHeight, Math.Min(Config.MaxHeight, h));
            fps.Value = Math.Max(Config.MinFps, Math.Min(Config.MaxFps, hz));

            var grid = new TableLayoutPanel { AutoSize = true, ColumnCount = 2, Dock = DockStyle.Fill };
            Action<string, Control> row = (key, c) =>
            {
                grid.Controls.Add(new Label { Text = S.Get(key), AutoSize = true, ForeColor = Theme.Text, Anchor = AnchorStyles.Left, Margin = new Padding(0, 8, 16, 4) });
                grid.Controls.Add(c);
            };
            row("res.width", width);
            row("res.height", height);
            row("res.fps", fps);
            var hint = new Label
            {
                Text = S.Get("res.customHint"),
                AutoSize = true,
                MaximumSize = new Size(320, 0),
                ForeColor = Theme.Muted,
                Margin = new Padding(0, 10, 0, 10),
            };
            grid.Controls.Add(hint);
            grid.SetColumnSpan(hint, 2);

            var ok = NewButton(S.Get("res.ok"), true);
            var cancel = NewButton(S.Get("res.cancel"), false);
            ok.DialogResult = DialogResult.OK;
            cancel.DialogResult = DialogResult.Cancel;
            AcceptButton = ok;
            CancelButton = cancel;
            var buttons = new FlowLayoutPanel { AutoSize = true, FlowDirection = FlowDirection.RightToLeft, Dock = DockStyle.Fill, Margin = Padding.Empty };
            buttons.Controls.Add(ok);
            buttons.Controls.Add(cancel);
            grid.Controls.Add(buttons);
            grid.SetColumnSpan(buttons, 2);
            Controls.Add(grid);
        }
    }
}
