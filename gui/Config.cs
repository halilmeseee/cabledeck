// Settings of the control panel: %LOCALAPPDATA%\CableDeck\config.json.

using System;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;

namespace CableDeck
{
    public class Config
    {
        public string Resolution = "2800x1752";
        public bool Audio = true;
        public bool Pen = true;
        public bool Touch = true;
        public string Language = "tr";
        // Name of the last tablet that connected (shown greyed out while none is).
        public string LastTablet = "";

        // The virtual display always runs at 120 Hz (capped by the tablet's own refresh rate).
        public const int RefreshHz = 120;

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
            // Unknown values (older / hand-edited file): back to the defaults.
            if (Array.IndexOf(Resolutions, c.Resolution) < 0) c.Resolution = Resolutions[0];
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

        // "2800x1752" -> "2800 × 1752"
        public static string ResolutionLabel(string resolution)
        {
            return resolution.Replace("x", " × ");
        }

        public string HostArguments()
        {
            var sb = new StringBuilder("--gui");
            sb.Append(" --resolution ").Append(Resolution);
            sb.Append(" --fps ").Append(RefreshHz);
            if (!Audio) sb.Append(" --no-audio");
            if (!Pen) sb.Append(" --no-pen");
            if (!Touch) sb.Append(" --no-touch");
            return sb.ToString();
        }
    }
}
