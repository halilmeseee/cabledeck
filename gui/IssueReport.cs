// "Sorun Bildir": collects `cabledeck-host diag` + the last lines of the host log into one report,
// masks personal data (user name / profile paths, computer name, device serial numbers), and
// builds the GitHub "new issue" URL with a short summary. The full report goes to the clipboard
// (URLs have a length limit), with a copy on the desktop.
//
// Self-contained on purpose (no other CableDeck types) so it can be compiled and checked alone.

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;

namespace CableDeck
{
    public static class IssueReport
    {
        public const string NewIssueUrl = "https://github.com/halilmeseee/cabledeck/issues/new";
        public const int LogLines = 60;
        // Browsers and GitHub accept far more, but explorer.exe / ShellExecute command lines and
        // some proxies cut long URLs: stay well below 2 KB.
        public const int MaxUrlLength = 1900;

        // ---- Collection -----------------------------------------------------------------------

        // `cabledeck-host.exe diag` output (UTF-8). Never throws: a failure becomes the text.
        public static string RunDiag(string hostExe, int timeoutMs)
        {
            try
            {
                var psi = new ProcessStartInfo(hostExe, "diag")
                {
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    StandardOutputEncoding = Encoding.UTF8,
                    StandardErrorEncoding = Encoding.UTF8,
                };
                using (var p = Process.Start(psi))
                {
                    var err = p.StandardError.ReadToEndAsync();
                    var output = p.StandardOutput.ReadToEndAsync();
                    if (!p.WaitForExit(timeoutMs))
                    {
                        try { p.Kill(); } catch { }
                        return "(cabledeck-host diag " + timeoutMs / 1000 + " sn içinde bitmedi)";
                    }
                    var text = output.Result;
                    if (err.Result.Trim().Length > 0) text += Environment.NewLine + err.Result;
                    return text.TrimEnd();
                }
            }
            catch (Exception ex)
            {
                return "(cabledeck-host diag çalıştırılamadı: " + ex.Message + ")";
            }
        }

        // Last `count` lines of a file the host may still be writing (shared read).
        public static string Tail(string path, int count)
        {
            try
            {
                string all;
                using (var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
                using (var r = new StreamReader(fs, Encoding.UTF8))
                    all = r.ReadToEnd();
                var lines = all.Replace("\r\n", "\n").TrimEnd('\n').Split('\n');
                int start = Math.Max(0, lines.Length - count);
                return string.Join(Environment.NewLine, lines, start, lines.Length - start);
            }
            catch (Exception ex)
            {
                return "(" + path + " okunamadı: " + ex.Message + ")";
            }
        }

        // ---- Privacy --------------------------------------------------------------------------

        // USB serial after VID/PID: `USB\VID_04E8&PID_6860\ABC123DEF456`, `VID_18D1&PID_2D00#ABC123DEF456#`.
        // Windows-generated instance ids (`6&851016f&0&0000`) contain '&' and are kept.
        static readonly Regex UsbSerial = new Regex(@"(VID_[0-9A-F]{4}&PID_[0-9A-F]{4}(?:&MI_[0-9A-F]{2})?[\\#])([A-Z0-9]{6,})(?=[\\#\s""'),;]|$)",
            RegexOptions.IgnoreCase | RegexOptions.Multiline);
        // Any profile folder, even another user's: C:\Users\<name>\ (also forward slashes / escaped).
        static readonly Regex ProfilePath = new Regex(@"([A-Za-z]:(?:\\\\|\\|/)Users(?:\\\\|\\|/))([^\\/""'\r\n<>|:*?]+)",
            RegexOptions.IgnoreCase);

        // Masks: profile paths -> C:\Users\<USER>, the user / computer names -> <USER> / <HOST>,
        // device serials -> <SERIAL>. `extraUserWords`: more words of the user's name (display name
        // parts, e.g. the owner's name inside a tablet's friendly device name).
        public static string Mask(string text, string userName, string machineName, IEnumerable<string> extraUserWords, IEnumerable<string> serials)
        {
            if (string.IsNullOrEmpty(text)) return text ?? "";
            text = ProfilePath.Replace(text, m => m.Groups[1].Value + "<USER>");
            text = UsbSerial.Replace(text, m => m.Groups[1].Value + "<SERIAL>");
            if (serials != null)
                foreach (var s in serials)
                    if (!string.IsNullOrEmpty(s) && s.Length >= 6) text = ReplaceWord(text, s, "<SERIAL>");
            if (!string.IsNullOrEmpty(machineName) && machineName.Length >= 2) text = ReplaceWord(text, machineName, "<HOST>");
            var words = new List<string>();
            if (!string.IsNullOrEmpty(userName)) words.Add(userName);
            if (extraUserWords != null) words.AddRange(extraUserWords);
            foreach (var w in words)
                if (!string.IsNullOrEmpty(w) && w.Trim().Length >= 3) text = ReplaceWord(text, w.Trim(), "<USER>");
            return text;
        }

        // Whole-word, case-insensitive: a name is masked where it stands alone, not inside a
        // longer word (an account name in a URL, for example).
        static string ReplaceWord(string text, string word, string with)
        {
            return Regex.Replace(text, @"(?<![\p{L}\p{N}_])" + Regex.Escape(word) + @"(?![\p{L}\p{N}_])", with, RegexOptions.IgnoreCase);
        }

        // Serial numbers Windows knows for connected USB devices of the tablet makers we see
        // (Google AOA 18D1, Samsung 04E8, ...): the last segment of a USB instance id without '&'.
        public static List<string> SerialsFromInstanceIds(IEnumerable<string> instanceIds)
        {
            var list = new List<string>();
            foreach (var id in instanceIds)
            {
                var m = Regex.Match(id ?? "", @"^USB\\VID_[0-9A-F]{4}&PID_[0-9A-F]{4}\\([^\\&]{6,})$", RegexOptions.IgnoreCase);
                if (m.Success && !list.Contains(m.Groups[1].Value)) list.Add(m.Groups[1].Value);
            }
            return list;
        }

        // ---- Report ---------------------------------------------------------------------------

        public static string Build(string version, string os, string diag, string logTail, string logPath)
        {
            var sb = new StringBuilder();
            sb.AppendLine("### CableDeck teşhis raporu");
            sb.AppendLine("- Sürüm: CableDeck v" + version);
            sb.AppendLine("- Windows: " + os);
            sb.AppendLine("- Zaman: " + DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss zzz"));
            sb.AppendLine();
            sb.AppendLine("#### cabledeck-host diag");
            sb.AppendLine("```");
            sb.AppendLine(diag);
            sb.AppendLine("```");
            sb.AppendLine();
            sb.AppendLine("#### Son " + LogLines + " log satırı (" + Path.GetFileName(logPath) + ")");
            sb.AppendLine("```");
            sb.AppendLine(logTail);
            sb.AppendLine("```");
            return sb.ToString();
        }

        // Short summary lines from a diag text: state, device mode, video mode, findings.
        public static List<string> Summary(string diag)
        {
            var keep = new List<string>();
            bool findings = false;
            foreach (var raw in (diag ?? "").Replace("\r\n", "\n").Split('\n'))
            {
                var line = raw.Trim();
                if (line.StartsWith("[SORUN TESPİTİ]")) { findings = true; continue; }
                if (findings && line.StartsWith("[")) { keep.Add(line); continue; }
                if (line.StartsWith("Durum:") || line.StartsWith("Cihaz modu") || line.StartsWith("Mod ") || line.StartsWith("Mod:")
                    || line.StartsWith("İstenen mod") || line.StartsWith("Encoder") || line.StartsWith("Seçili monitör"))
                    keep.Add(Regex.Replace(line, @"\s{2,}:", ":"));
            }
            return keep;
        }

        // Issue title: the first root cause, if any.
        public static string Title(string version, List<string> summary)
        {
            string cause = null;
            foreach (var l in summary)
                if (l.StartsWith("[SORUN]")) { cause = l.Substring(7).Trim(); break; }
            var title = "[v" + version + "] " + (cause ?? "Sorun bildirimi");
            return title.Length > 120 ? title.Substring(0, 117) + "..." : title;
        }

        public const string PasteHint = "Teşhis logları panonuza kopyalandı, lütfen aşağıya Ctrl+V ile yapıştırın.";

        // new-issue URL whose length stays within MaxUrlLength: summary lines are dropped from the
        // end (and the last one shortened) until it fits; the paste hint always stays.
        public static string IssueUrl(string title, string version, string os, List<string> summary)
        {
            var head = "**Sorunu kısaca anlatın:**\n\n\n**Sistem özeti** (CableDeck v" + version + ", " + os + ")\n";
            var tail = "\n---\n" + PasteHint + "\n\n";
            var lines = new List<string>(summary);
            while (true)
            {
                var body = head + (lines.Count > 0 ? "```\n" + string.Join("\n", lines.ToArray()) + "\n```\n" : "") + tail;
                var url = NewIssueUrl + "?title=" + Uri.EscapeDataString(title) + "&body=" + Uri.EscapeDataString(body);
                if (url.Length <= MaxUrlLength) return url;
                if (lines.Count == 0)
                    return NewIssueUrl + "?title=" + Uri.EscapeDataString(title) + "&body=" + Uri.EscapeDataString(tail.Trim());
                var last = lines[lines.Count - 1];
                if (last.Length > 80) lines[lines.Count - 1] = last.Substring(0, 77) + "...";
                else lines.RemoveAt(lines.Count - 1);
            }
        }
    }
}
