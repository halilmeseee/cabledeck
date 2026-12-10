// Settings of the control panel: %LOCALAPPDATA%\CableDeck\config.json.

using System;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;

namespace CableDeck
{
    public class Config
    {
        // "WxH": one of Resolutions or a custom size (CustomResolutionDialog).
        public string Resolution = "2800x1752";
        // Refresh rate of the virtual display (capped by the tablet's own rate in the host).
        public int Fps = RefreshHz;
        public bool Audio = true;
        public bool Pen = true;
        public bool Touch = true;
        public string Language = "tr";
        // Name of the last tablet that connected (shown greyed out while none is).
        public string LastTablet = "";

        // Presets run at 120 Hz (capped by the tablet's own refresh rate).
        public const int RefreshHz = 120;
        // Limits shared with cabledeck-host (--resolution 640x480..7680x4320, --fps 24..240).
        public const int MinWidth = 640, MaxWidth = 7680, MinHeight = 480, MaxHeight = 4320, MinFps = 24, MaxFps = 240;

        public static readonly string Dir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "CableDeck");
        static readonly string FilePath = Path.Combine(Dir, "config.json");

        public static readonly string[] Resolutions = { "2800x1752", "2560x1600", "1920x1200" };

        public static Config Load()
        {
            Config c = null;
            try
            {
                if (File.Exists(FilePath))
                    c = new JavaScriptSerializer().Deserialize<Config>(File.ReadAllText(FilePath, Encoding.UTF8));
            }
            catch { }
            if (c == null) c = new Config();
            // Invalid values (older / hand-edited file): back to the defaults. A valid custom size
            // is kept: resetting it to the first preset made a custom choice snap back to the
            // tablet's native 2800x1752.
            int w, h;
            if (!TryParseResolution(c.Resolution, out w, out h)) c.Resolution = Resolutions[0];
            else c.Resolution = w + "x" + h;
            if (c.Fps < MinFps || c.Fps > MaxFps) c.Fps = RefreshHz;
            if (Array.IndexOf(S.Languages, c.Language) < 0) c.Language = "tr";
            if (c.LastTablet == null) c.LastTablet = "";
            return c;
        }

        public void Save()
        {
            try
            {
                Directory.CreateDirectory(Dir);
                File.WriteAllText(FilePath, new JavaScriptSerializer().Serialize(this), new UTF8Encoding(false));
            }
            catch { }
        }

        // "WxH" within the host's limits; odd sizes are rounded down to even (encoders need it).
        public static bool TryParseResolution(string s, out int w, out int h)
        {
            w = h = 0;
            if (string.IsNullOrEmpty(s)) return false;
            var parts = s.Trim().ToLowerInvariant().Split('x');
            if (parts.Length != 2 || !int.TryParse(parts[0].Trim(), out w) || !int.TryParse(parts[1].Trim(), out h)) return false;
            if (w < MinWidth || w > MaxWidth || h < MinHeight || h > MaxHeight) return false;
            w &= ~1;
            h &= ~1;
            return true;
        }

        // A size that is not a preset, or a preset at another refresh rate. Not stored.
        [ScriptIgnore]
        public bool IsCustom
        {
            get { return Array.IndexOf(Resolutions, Resolution) < 0 || Fps != RefreshHz; }
        }

        // "2800x1752" -> "2800 × 1752"
        public static string ResolutionLabel(string resolution)
        {
            return resolution.Replace("x", " × ");
        }

        public string HostArguments()
        {
            var sb = new StringBuilder("--gui");
            sb.Append(" --resolution ").Append(Resolution);
            sb.Append(" --fps ").Append(Fps);
            if (!Audio) sb.Append(" --no-audio");
            if (!Pen) sb.Append(" --no-pen");
            if (!Touch) sb.Append(" --no-touch");
            return sb.ToString();
        }
    }
}
