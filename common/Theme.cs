// Theme: CableDeck's single dark slate palette (#0F172A), fonts, rounded paths and small UI
// helpers. Layout is designed at 96 DPI and scaled by AutoScaleMode.Dpi.

using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace CableDeck
{
    static class Theme
    {
        public static readonly Color Back = Color.FromArgb(0x0F, 0x17, 0x2A);       // slate 900
        public static readonly Color Card = Color.FromArgb(0x1E, 0x29, 0x3B);       // slate 800
        public static readonly Color Border = Color.FromArgb(0x33, 0x41, 0x55);     // slate 700
        public static readonly Color Input = Color.FromArgb(0x0F, 0x17, 0x2A);
        public static readonly Color Hover = Color.FromArgb(0x33, 0x41, 0x55);
        public static readonly Color Text = Color.FromArgb(0xF1, 0xF5, 0xF9);       // slate 100
        public static readonly Color Muted = Color.FromArgb(0x94, 0xA3, 0xB8);      // slate 400
        public static readonly Color Faint = Color.FromArgb(0x64, 0x74, 0x8B);      // slate 500
        public static readonly Color Accent = Color.FromArgb(0x25, 0x63, 0xEB);     // blue 600
        public static readonly Color AccentHover = Color.FromArgb(0x1D, 0x4E, 0xD8); // blue 700
        public static readonly Color AccentDisabled = Color.FromArgb(0x1E, 0x3A, 0x8A);
        public static readonly Color Ok = Color.FromArgb(0x22, 0xC5, 0x5E);         // green 500
        public static readonly Color Busy = Color.FromArgb(0xF5, 0x9E, 0x0B);       // amber 500
        public static readonly Color Error = Color.FromArgb(0xF8, 0x71, 0x71);      // red 400
        public static readonly Color Off = Color.FromArgb(0x47, 0x55, 0x69);        // slate 600

        // GPU pill colours: background (translucent) and text, by vendor.
        public static readonly Color Intel = Color.FromArgb(0x3B, 0x82, 0xF6);
        public static readonly Color Nvidia = Color.FromArgb(0x76, 0xB9, 0x00);
        public static readonly Color Amd = Color.FromArgb(0xEF, 0x44, 0x44);

        public const string FontName = "Segoe UI";

        public static Font Font(float size, FontStyle style)
        {
            return new Font(FontName, size, style);
        }

        public static Font Semibold(float size)
        {
            return new Font("Segoe UI Semibold", size, FontStyle.Regular);
        }

        public static void Dpi(ContainerControl c)
        {
            c.AutoScaleDimensions = new SizeF(96f, 96f);
            c.AutoScaleMode = AutoScaleMode.Dpi;
        }

        public static GraphicsPath Rounded(RectangleF r, float radius)
        {
            var p = new GraphicsPath();
            float d = Math.Min(radius * 2, Math.Min(r.Width, r.Height));
            if (d <= 0.5f)
            {
                p.AddRectangle(r);
                return p;
            }
            p.AddArc(r.X, r.Y, d, d, 180, 90);
            p.AddArc(r.Right - d, r.Y, d, d, 270, 90);
            p.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90);
            p.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
            p.CloseFigure();
            return p;
        }

        // Device pixels for a length designed at 96 DPI (corner radii 8-12, strokes).
        public static float Px(Graphics g, float design)
        {
            return design * g.DpiX / 96f;
        }

        // GDI+ throws for zero-size paths and brushes: skip painting while a control is (nearly)
        // empty or its window is minimized.
        public static bool CanPaint(Control c)
        {
            if (c.ClientSize.Width <= 2 || c.ClientSize.Height <= 2) return false;
            var f = c.FindForm();
            return f == null || f.WindowState != FormWindowState.Minimized;
        }

        // The colour behind a control: the first opaque ancestor background.
        public static Color OpaqueBack(Control c)
        {
            for (var x = c.Parent; x != null; x = x.Parent)
                if (x.BackColor.A == 255) return x.BackColor;
            return Back;
        }

        public static Label Label(string text, Font font, Color color)
        {
            return new Label
            {
                Text = text,
                AutoSize = true,
                Font = font,
                ForeColor = color,
                BackColor = Color.Transparent,
                Margin = Padding.Empty,
                UseMnemonic = false,
            };
        }

        [DllImport("dwmapi.dll")]
        static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int value, int size);

        // Dark title bar: DWMWA_USE_IMMERSIVE_DARK_MODE (20; 19 on Windows 10 before 20H1).
        public static void DarkTitleBar(IntPtr hwnd)
        {
            int on = 1;
            try
            {
                if (DwmSetWindowAttribute(hwnd, 20, ref on, 4) != 0) DwmSetWindowAttribute(hwnd, 19, ref on, 4);
                // Windows 11: caption colour = window colour (DWMWA_CAPTION_COLOR = 35, COLORREF 0x00BBGGRR).
                int caption = Back.R | (Back.G << 8) | (Back.B << 16);
                DwmSetWindowAttribute(hwnd, 35, ref caption, 4);
            }
            catch { }
        }

        // Brand artwork embedded by the build (/resource): assets\brand\cabledeck-wordmark.png and
        // assets\icon\cabledeck.ico. Null when a build left them out.
        public const string WordmarkResource = "cabledeck-wordmark.png";
        public const string IconResource = "cabledeck.ico";

        static Image wordmark;

        public static Image Wordmark()
        {
            if (wordmark != null) return wordmark;
            var s = typeof(Theme).Assembly.GetManifestResourceStream(WordmarkResource);
            if (s == null) return null;
            // Image.FromStream needs the stream for the image's lifetime: kept open (app lifetime).
            wordmark = Image.FromStream(s);
            return wordmark;
        }

        // The app icon at the size closest to `size` (title bar 16/20/24, tray, Alt+Tab 32...).
        public static Icon AppIcon(Size size)
        {
            using (var s = typeof(Theme).Assembly.GetManifestResourceStream(IconResource))
            {
                if (s != null) return new Icon(s, size);
            }
            try { return Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { return null; }
        }

        // Opens a URL as the signed-in user (through Explorer), not elevated like this app.
        public static void Open(string target)
        {
            try
            {
                System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(
                    System.IO.Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "explorer.exe"),
                    "\"" + target + "\""));
            }
            catch { }
        }
    }
}
