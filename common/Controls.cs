// Owner-drawn controls in CableDeck's slate theme. They size from their font, so they scale with
// the DPI (AutoScaleMode.Dpi scales fonts; sizes follow). Corner radii are 8-12 px at 96 DPI.

using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.Windows.Forms;

namespace CableDeck
{
    // Base: double-buffered, transparent, keyboard-clickable (Space / Enter).
    abstract class PaintedControl : Control
    {
        protected bool Hover;

        protected PaintedControl()
        {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer |
                ControlStyles.ResizeRedraw | ControlStyles.UserPaint | ControlStyles.SupportsTransparentBackColor, true);
            BackColor = Color.Transparent;
            Cursor = Cursors.Hand;
            TabStop = true;
            AutoSize = true;
        }

        protected override void OnMouseEnter(EventArgs e) { base.OnMouseEnter(e); Hover = true; Invalidate(); }
        protected override void OnMouseLeave(EventArgs e) { base.OnMouseLeave(e); Hover = false; Invalidate(); }
        protected override void OnEnabledChanged(EventArgs e) { base.OnEnabledChanged(e); Invalidate(); }
        protected override void OnGotFocus(EventArgs e) { base.OnGotFocus(e); Invalidate(); }
        protected override void OnLostFocus(EventArgs e) { base.OnLostFocus(e); Invalidate(); }

        protected override void OnTextChanged(EventArgs e)
        {
            base.OnTextChanged(e);
            if (AutoSize && Parent != null) Parent.PerformLayout(this, "Text");
            Invalidate();
        }

        protected override void OnKeyDown(KeyEventArgs e)
        {
            base.OnKeyDown(e);
            if (e.KeyCode == Keys.Space || e.KeyCode == Keys.Enter) OnClick(EventArgs.Empty);
        }

        // One "em" of the control's font in pixels: the unit for DPI-proportional geometry.
        protected float Em { get { return Font.Height; } }

        protected static Graphics Smooth(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            g.TextRenderingHint = TextRenderingHint.ClearTypeGridFit;
            return g;
        }

        protected void DrawText(Graphics g, string text, Color color, Rectangle r, TextFormatFlags align)
        {
            TextRenderer.DrawText(g, text, Font, r, color,
                align | TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPadding | TextFormatFlags.NoPrefix);
        }

        protected void FocusRing(Graphics g, RectangleF r, float radius)
        {
            if (!Focused || !ShowFocusCues) return;
            using (var path = Theme.Rounded(RectangleF.Inflate(r, -1.5f, -1.5f), Math.Max(1, radius - 1.5f)))
            using (var pen = new Pen(Color.FromArgb(200, Theme.Text), 1.2f) { DashStyle = DashStyle.Dot })
                g.DrawPath(pen, path);
        }
    }

    class ToggleSwitch : PaintedControl
    {
        bool on;
        public event EventHandler CheckedChanged;

        public bool Checked
        {
            get { return on; }
            set
            {
                if (on == value) return;
                on = value;
                Invalidate();
                if (CheckedChanged != null) CheckedChanged(this, EventArgs.Empty);
            }
        }

        public override Size GetPreferredSize(Size proposed)
        {
            int h = (int)Math.Round(Em * 1.3f);
            return new Size((int)Math.Round(h * 1.85f), h);
        }

        protected override void OnClick(EventArgs e) { base.OnClick(e); if (Enabled) Checked = !Checked; }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!Theme.CanPaint(this)) return;
            var g = Smooth(e);
            var r = new RectangleF(1, 1, Width - 2.5f, Height - 2.5f);
            var track = !Enabled ? Theme.Off : on ? (Hover ? Theme.AccentHover : Theme.Accent) : (Hover ? Theme.Faint : Theme.Off);
            using (var path = Theme.Rounded(r, r.Height / 2))
            using (var b = new SolidBrush(track))
                g.FillPath(b, path);
            FocusRing(g, r, r.Height / 2);
            float inset = r.Height * 0.15f;
            float d = r.Height - inset * 2;
            float x = on ? r.Right - d - inset : r.X + inset;
            using (var b = new SolidBrush(Enabled ? Color.White : Theme.Muted))
                g.FillEllipse(b, x, r.Y + inset, d, d);
        }
    }

    // Full-width primary action (blue #2563EB, 10 px corners).
    class PrimaryButton : PaintedControl
    {
        public PrimaryButton() { AutoSize = false; }

        public override Size GetPreferredSize(Size proposed)
        {
            return new Size(Math.Max(proposed.Width, 10), (int)Math.Round(Em * 2.5f));
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!Theme.CanPaint(this)) return;
            var g = Smooth(e);
            float radius = Theme.Px(g, 10);
            var r = new RectangleF(0.5f, 0.5f, Width - 1.5f, Height - 1.5f);
            var fill = !Enabled ? Theme.AccentDisabled : Hover ? Theme.AccentHover : Theme.Accent;
            using (var path = Theme.Rounded(r, radius))
            using (var b = new SolidBrush(fill))
                g.FillPath(b, path);
            FocusRing(g, r, radius);
            DrawText(g, Text, Enabled ? Color.White : Theme.Muted, ClientRectangle, TextFormatFlags.HorizontalCenter);
        }
    }

    // Secondary action: slate fill, 8 px corners.
    class SecondaryButton : PaintedControl
    {
        public SecondaryButton() { AutoSize = false; }

        public override Size GetPreferredSize(Size proposed)
        {
            var t = TextRenderer.MeasureText(Text ?? "", Font);
            return new Size(t.Width + (int)(Em * 2), (int)Math.Round(Em * 2.1f));
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!Theme.CanPaint(this)) return;
            var g = Smooth(e);
            float radius = Theme.Px(g, 8);
            var r = new RectangleF(0.5f, 0.5f, Width - 1.5f, Height - 1.5f);
            using (var path = Theme.Rounded(r, radius))
            {
                using (var b = new SolidBrush(Hover ? Theme.Hover : Theme.Back)) g.FillPath(b, path);
                using (var pen = new Pen(Theme.Border)) g.DrawPath(pen, path);
            }
            FocusRing(g, r, radius);
            DrawText(g, Text, Theme.Text, ClientRectangle, TextFormatFlags.HorizontalCenter);
        }
    }

    // Top bar tab: the selected one sits on a slate pill (8 px corners).
    class TabButton : PaintedControl
    {
        bool selected;

        public bool Selected { get { return selected; } set { selected = value; Invalidate(); } }

        public override Size GetPreferredSize(Size proposed)
        {
            var t = TextRenderer.MeasureText(Text ?? "", Font);
            return new Size(t.Width + (int)(Em * 1.3f), (int)Math.Round(Em * 1.9f));
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!Theme.CanPaint(this)) return;
            var g = Smooth(e);
            float radius = Theme.Px(g, 8);
            var r = new RectangleF(0.5f, 0.5f, Width - 1.5f, Height - 1.5f);
            if (selected || Hover)
                using (var path = Theme.Rounded(r, radius))
                using (var b = new SolidBrush(selected ? Theme.Card : Color.FromArgb(120, Theme.Card)))
                    g.FillPath(b, path);
            FocusRing(g, r, radius);
            DrawText(g, Text, selected || Hover ? Theme.Text : Theme.Muted, ClientRectangle, TextFormatFlags.HorizontalCenter);
        }
    }

    // Small rounded label ("120 Hz", "Intel UHD Graphics • iGPU"). Hidden pills keep their row height.
    class Pill : PaintedControl
    {
        Color tint = Theme.Muted;
        bool shown = true;

        public Pill()
        {
            Cursor = Cursors.Default;
            TabStop = false;
        }

        public Color Tint { get { return tint; } set { tint = value; Invalidate(); } }
        public bool Shown { get { return shown; } set { shown = value; Invalidate(); } }

        public override Size GetPreferredSize(Size proposed)
        {
            var t = TextRenderer.MeasureText(string.IsNullOrEmpty(Text) ? "M" : Text, Font);
            return new Size(t.Width + (int)(Em * 1.1f), (int)Math.Round(Em * 1.65f));
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!shown || !Theme.CanPaint(this)) return;
            var g = Smooth(e);
            var r = new RectangleF(0.5f, 0.5f, Width - 1.5f, Height - 1.5f);
            using (var path = Theme.Rounded(r, r.Height / 2))
            {
                using (var b = new SolidBrush(Color.FromArgb(46, tint))) g.FillPath(b, path);
                using (var pen = new Pen(Color.FromArgb(110, tint))) g.DrawPath(pen, path);
            }
            var text = Color.FromArgb(
                Math.Min(255, tint.R + (255 - tint.R) * 2 / 5),
                Math.Min(255, tint.G + (255 - tint.G) * 2 / 5),
                Math.Min(255, tint.B + (255 - tint.B) * 2 / 5));
            DrawText(g, Text, text, ClientRectangle, TextFormatFlags.HorizontalCenter);
        }
    }

    // "● Bağlı": a coloured dot and the text, centred.
    class StatusLine : PaintedControl
    {
        Color dot = Theme.Off;

        public StatusLine()
        {
            Cursor = Cursors.Default;
            TabStop = false;
        }

        public Color Dot { get { return dot; } set { dot = value; Invalidate(); } }

        public override Size GetPreferredSize(Size proposed)
        {
            var t = TextRenderer.MeasureText(string.IsNullOrEmpty(Text) ? "M" : Text, Font);
            return new Size(t.Width + (int)(Em * 0.9f), (int)Math.Round(Em * 1.3f));
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!Theme.CanPaint(this)) return;
            var g = Smooth(e);
            float d = Em * 0.45f;
            using (var b = new SolidBrush(dot))
                g.FillEllipse(b, 1, (Height - d) / 2, d, d);
            var r = new Rectangle((int)(d + Em * 0.4f), 0, Width - (int)(d + Em * 0.4f), Height);
            DrawText(g, Text, Theme.Text, r, TextFormatFlags.Left);
        }
    }

    // The status card's mark: monitor outline + tablet outline + the cable line between them.
    // The line is blue while connected, grey otherwise.
    class DeviceGlyph : Control
    {
        bool linked;

        public DeviceGlyph()
        {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer |
                ControlStyles.ResizeRedraw | ControlStyles.UserPaint | ControlStyles.SupportsTransparentBackColor, true);
            BackColor = Color.Transparent;
            AutoSize = true;
        }

        public bool Linked { get { return linked; } set { linked = value; Invalidate(); } }

        public override Size GetPreferredSize(Size proposed)
        {
            float em = Font.Height;
            return new Size((int)Math.Round(em * 5.2f), (int)Math.Round(em * 3.2f));
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!Theme.CanPaint(this)) return;
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            // 100 x 62 design grid, scaled to fit.
            float u = Math.Min(Width / 100f, Height / 62f);
            float ox = (Width - 100 * u) / 2, oy = (Height - 62 * u) / 2;
            float stroke = Math.Max(1.5f, 4.2f * u);
            var monitor = new RectangleF(ox + 4 * u, oy + 6 * u, 50 * u, 34 * u);
            var tablet = new RectangleF(ox + 76 * u, oy + 8 * u, 20 * u, 30 * u);
            float cx = monitor.X + monitor.Width / 2, foot = monitor.Bottom + 12 * u, cy = monitor.Y + monitor.Height / 2;
            using (var pen = new Pen(Theme.Text, stroke) { LineJoin = LineJoin.Round, StartCap = LineCap.Round, EndCap = LineCap.Round })
            {
                using (var m = Theme.Rounded(monitor, 4 * u)) g.DrawPath(pen, m);
                using (var t = Theme.Rounded(tablet, 3.5f * u)) g.DrawPath(pen, t);
                g.DrawLine(pen, cx, monitor.Bottom, cx, foot);
                g.DrawLine(pen, cx - 11 * u, foot, cx + 11 * u, foot);
            }
            using (var pen = new Pen(linked ? Theme.Accent : Theme.Off, stroke) { StartCap = LineCap.Round, EndCap = LineCap.Round })
            {
                if (!linked) pen.DashPattern = new[] { 1.2f, 1.6f };
                g.DrawLine(pen, monitor.Right + stroke * 1.2f, cy, tablet.X - stroke * 1.2f, cy);
            }
        }
    }

    // Flat drop-down list in the slate theme.
    class ThemedCombo : ComboBox
    {
        public ThemedCombo()
        {
            DropDownStyle = ComboBoxStyle.DropDownList;
            DrawMode = DrawMode.OwnerDrawFixed;
            FlatStyle = FlatStyle.Flat;
            BackColor = Theme.Input;
            ForeColor = Theme.Border; // the flat border is drawn in ForeColor; items paint their own text
            Margin = Padding.Empty;
            IntegralHeight = false;
            Cursor = Cursors.Hand;
        }

        // The flat ComboBox paints its frame and drop-down button in system colours (white on this
        // theme): paint over them after the control has painted itself.
        protected override void WndProc(ref Message m)
        {
            base.WndProc(ref m);
            if (m.Msg != 0x000F /* WM_PAINT */ || Width <= 4 || Height <= 4) return;
            using (var g = Graphics.FromHwnd(Handle))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                int button = SystemInformation.VerticalScrollBarWidth + 2;
                var arrow = new Rectangle(Width - button - 1, 1, button, Height - 2);
                using (var b = new SolidBrush(Theme.Input)) g.FillRectangle(b, arrow);
                float cx = arrow.X + arrow.Width / 2f, cy = Height / 2f, s = Font.Height * 0.2f;
                using (var pen = new Pen(Theme.Muted, Math.Max(1.2f, Font.Height / 11f)) { StartCap = LineCap.Round, EndCap = LineCap.Round, LineJoin = LineJoin.Round })
                    g.DrawLines(pen, new[] { new PointF(cx - s, cy - s / 2), new PointF(cx, cy + s / 2), new PointF(cx + s, cy - s / 2) });
                g.SmoothingMode = SmoothingMode.None;
                using (var pen = new Pen(Focused || DroppedDown ? Theme.Accent : Theme.Border))
                    g.DrawRectangle(pen, 0, 0, Width - 1, Height - 1);
            }
        }

        protected override void OnGotFocus(EventArgs e) { base.OnGotFocus(e); Invalidate(); }
        protected override void OnLostFocus(EventArgs e) { base.OnLostFocus(e); Invalidate(); }

        void FitItemHeight() { ItemHeight = (int)Math.Round(Font.Height * 1.55f); }
        // ComboBox measures itself from the font, not ItemHeight: report the real height to layouts.
        public override Size GetPreferredSize(Size proposed)
        {
            var s = base.GetPreferredSize(proposed);
            return new Size(s.Width, Math.Max(s.Height, ItemHeight + 6));
        }
        protected override void OnFontChanged(EventArgs e) { base.OnFontChanged(e); FitItemHeight(); }
        protected override void OnHandleCreated(EventArgs e) { base.OnHandleCreated(e); FitItemHeight(); }

        protected override void OnDrawItem(DrawItemEventArgs e)
        {
            if (e.Index < 0 || e.Bounds.Width <= 2 || e.Bounds.Height <= 2) return;
            bool edit = (e.State & DrawItemState.ComboBoxEdit) != 0;
            bool selected = (e.State & DrawItemState.Selected) != 0 && !edit;
            using (var b = new SolidBrush(selected ? Theme.Accent : edit ? Theme.Input : Theme.Card))
                e.Graphics.FillRectangle(b, e.Bounds);
            int pad = Font.Height / 3;
            TextRenderer.DrawText(e.Graphics, GetItemText(Items[e.Index]), Font,
                new Rectangle(e.Bounds.X + pad, e.Bounds.Y, e.Bounds.Width - pad, e.Bounds.Height),
                Enabled ? Theme.Text : Theme.Muted, TextFormatFlags.VerticalCenter | TextFormatFlags.Left | TextFormatFlags.EndEllipsis);
        }
    }

    // The "CableDeck" wordmark (transparent PNG) drawn straight onto the slate background: no
    // frame, no extra icon. Its height follows the font, so it scales with the DPI; bold text if
    // the artwork is missing.
    class Wordmark : Control
    {
        public Wordmark()
        {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer |
                ControlStyles.ResizeRedraw | ControlStyles.UserPaint | ControlStyles.SupportsTransparentBackColor, true);
            BackColor = Color.Transparent;
            TabStop = false;
            Text = "CableDeck";
            AccessibleName = "CableDeck";
            AccessibleRole = AccessibleRole.StaticText;
            AutoSize = true;
        }

        public override Size GetPreferredSize(Size proposed)
        {
            var img = Theme.Wordmark();
            if (img == null) return TextRenderer.MeasureText(Text, Font);
            int h = (int)Math.Round(Font.Height * 1.2f);
            return new Size((int)Math.Round(h * (double)img.Width / img.Height), h);
        }

        protected override void OnFontChanged(EventArgs e)
        {
            base.OnFontChanged(e);
            if (AutoSize) Size = GetPreferredSize(Size.Empty);
        }

        protected override void OnPaintBackground(PaintEventArgs e)
        {
            e.Graphics.Clear(Theme.OpaqueBack(this));
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            if (!Theme.CanPaint(this)) return;
            var img = Theme.Wordmark();
            var g = e.Graphics;
            if (img == null)
            {
                using (var bold = new Font(Font, FontStyle.Bold))
                    TextRenderer.DrawText(g, Text, bold, ClientRectangle, Theme.Text,
                        TextFormatFlags.VerticalCenter | TextFormatFlags.Left | TextFormatFlags.NoPadding);
                return;
            }
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            g.CompositingQuality = CompositingQuality.HighQuality;
            using (var ia = new System.Drawing.Imaging.ImageAttributes())
            {
                ia.SetWrapMode(WrapMode.TileFlipXY); // no seam at the scaled edges
                g.DrawImage(img, ClientRectangle, 0, 0, img.Width, img.Height, GraphicsUnit.Pixel, ia);
            }
        }
    }

    // Rounded card (12 px corners); a TableLayoutPanel so its content lays itself out.
    class Card : TableLayoutPanel
    {
        public Card()
        {
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer |
                ControlStyles.ResizeRedraw | ControlStyles.UserPaint, true);
            Dock = DockStyle.Fill;
            AutoSize = true;
            AutoSizeMode = AutoSizeMode.GrowAndShrink;
            Padding = new Padding(16, 12, 16, 10);
            Margin = new Padding(0, 0, 0, 12);
            BackColor = Theme.Card;
        }

        protected override void OnPaintBackground(PaintEventArgs e)
        {
            var g = e.Graphics;
            g.Clear(Theme.OpaqueBack(this));
            if (!Theme.CanPaint(this)) return;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            var r = new RectangleF(0.5f, 0.5f, Width - 1.5f, Height - 1.5f);
            using (var path = Theme.Rounded(r, Theme.Px(g, 12)))
            {
                using (var b = new SolidBrush(Theme.Card)) g.FillPath(b, path);
                using (var pen = new Pen(Theme.Border)) g.DrawPath(pen, path);
            }
        }
    }
}
