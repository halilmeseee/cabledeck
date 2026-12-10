// UI text in Turkish (default) and English. S.Get(key) follows S.Language; MainForm re-applies
// every text when the language changes.

using System.Collections.Generic;

namespace CableDeck
{
    static class S
    {
        public static readonly string[] Languages = { "tr", "en" };
        public static readonly string[] LanguageNames = { "Türkçe", "English" };

        static string language = "tr";

        public static string Language
        {
            get { return language; }
            set { language = value == "en" ? "en" : "tr"; }
        }

        static readonly Dictionary<string, string[]> Text = new Dictionary<string, string[]>
        {
            // key                      Türkçe                                              English
            { "tab.home",            new[] { "Ana Ekran",                                     "Home" } },
            { "tab.settings",        new[] { "Ayarlar",                                       "Settings" } },

            { "device.none",         new[] { "Cihaz bağlı değil",                             "No device connected" } },
            { "device.android",      new[] { "Android Cihaz",                                 "Android Device" } },
            { "state.connected",     new[] { "Bağlı",                                         "Connected" } },
            { "state.connecting",    new[] { "Bağlanıyor…",                                   "Connecting…" } },
            { "state.offline",       new[] { "Bağlı değil",                                   "Not connected" } },

            { "share.start",         new[] { "Paylaşımı Başlat",                              "Start Sharing" } },
            { "share.stop",          new[] { "Paylaşımı Durdur",                              "Stop Sharing" } },

            { "line.ready",          new[] { "USB kablosu bağlı (AOA2) • Yayına hazır",        "USB cable connected (AOA2) • Ready to stream" } },
            { "line.noLink",         new[] { "Cihaz bekleniyor • USB kablosunu takın",          "Waiting for the device • Plug in the USB cable" } },
            { "line.starting",       new[] { "Sanal ekran hazırlanıyor…",                      "Preparing the virtual display…" } },
            { "line.waiting",        new[] { "Cihaz bekleniyor • USB kablosunu takın",          "Waiting for the device • Plug in the USB cable" } },
            { "line.link",           new[] { "USB kablosu bağlı (AOA2) • CableDeck uygulaması bekleniyor", "USB cable connected (AOA2) • Waiting for the CableDeck app" } },
            { "line.live",           new[] { "USB kablosu bağlı (AOA2) • Yayında",              "USB cable connected (AOA2) • Streaming" } },
            { "line.reconnecting",   new[] { "Bağlantı koptu • Yeniden bağlanılıyor…",          "Connection lost • Reconnecting…" } },
            { "line.applying",       new[] { "Ayarlar uygulanıyor…",                           "Applying settings…" } },
            { "line.stopping",       new[] { "Durduruluyor…",                                  "Stopping…" } },
            { "line.noVdd",          new[] { "Sanal ekran sürücüsü yok • Ana ekran yansıtılacak", "No virtual display driver • The main screen will be mirrored" } },
            { "err.start",           new[] { "Başlatılamadı: {0}",                             "Could not start: {0}" } },
            { "err.host",            new[] { "Yayın motoru kapandı (kod {0}){1}",               "Streaming engine exited (code {0}){1}" } },
            { "err.generic",         new[] { "Hata: {0}",                                      "Error: {0}" } },
            { "err.vdd",             new[] { "Sanal ekran kapatılamadı: {0}",                  "Could not turn the virtual display off: {0}" } },
            { "err.details",         new[] { "Ayrıntılar: {0}",                                "Details: {0}" } },

            { "card.stream",         new[] { "Yayın Özellikleri",                              "Stream" } },
            { "res.title",           new[] { "Çözünürlük",                                     "Resolution" } },
            { "res.desc",            new[] { "Sanal ekran çözünürlüğü",                        "Virtual display resolution" } },
            { "res.custom",          new[] { "Özel…",                                          "Custom…" } },
            { "res.customItem",      new[] { "{0} × {1} @ {2} Hz (özel)",                      "{0} × {1} @ {2} Hz (custom)" } },
            { "res.customTitle",     new[] { "Özel çözünürlük",                                "Custom resolution" } },
            { "res.width",           new[] { "Genişlik",                                       "Width" } },
            { "res.height",          new[] { "Yükseklik",                                      "Height" } },
            { "res.fps",             new[] { "Yenileme (Hz)",                                  "Refresh (Hz)" } },
            { "res.customHint",      new[] { "Sanal ekran sürücüsünde bu mod yoksa CableDeck ekler. Yenileme hızı tabletin desteklediği en yüksek değerle sınırlanır.",
                                             "CableDeck adds the mode to the virtual display driver if it is missing. The refresh rate is capped at the tablet's highest rate." } },
            { "res.ok",              new[] { "Uygula",                                         "Apply" } },
            { "res.cancel",          new[] { "İptal",                                          "Cancel" } },
            { "audio.title",         new[] { "Ses Aktarımı",                                   "Audio Forwarding" } },
            { "audio.desc",          new[] { "PC sesini cihaza yönlendir (kapanınca laptopa döner)", "Route PC audio to the device (returns to the laptop when off)" } },
            { "pen.title",           new[] { "S-Pen",                                          "S-Pen" } },
            { "pen.desc",            new[] { "Kalem basıncı ve eğim girdilerini etkinleştir",   "Enable pen pressure and tilt input" } },
            { "touch.title",         new[] { "Dokunmatik",                                     "Touch" } },
            { "touch.desc",          new[] { "Çoklu dokunma jestlerini etkinleştir",            "Enable multi-touch gestures" } },

            { "tray.show",           new[] { "CableDeck'i Aç",                              "Open CableDeck" } },
            { "tray.hidden",         new[] { "CableDeck arka planda çalışıyor. Açmak için simgeye tıklayın; kapatmak için sağ tık > Çıkış.",
                                             "CableDeck keeps running in the background. Click the icon to open it; right-click > Exit to quit." } },
            { "tray.exit",           new[] { "Çıkış",                                          "Exit" } },

            { "card.app",            new[] { "Uygulama & Kaynaklar",                           "App & Resources" } },
            { "lang.title",          new[] { "Dil",                                            "Language" } },
            { "lang.desc",           new[] { "Arayüz dili",                                    "Interface language" } },
            { "link.github",         new[] { "GitHub Deposu",                                  "GitHub Repository" } },
            { "link.issue",          new[] { "Sorun Bildir",                                   "Report an Issue" } },
            { "report.done",         new[] { "Teşhis logları panonuza kopyalandı ve GitHub Sorun Bildir sayfası açıldı. Açılan sayfada Ctrl+V yaparak raporu yapıştırıp gönderebilirsiniz.",
                                             "The diagnostic logs were copied to your clipboard and the GitHub issue page was opened. Press Ctrl+V on that page to paste the report, then submit it." } },
            { "report.noClipboard",  new[] { "GitHub Sorun Bildir sayfası açıldı ancak pano kullanılamadı; raporu masaüstündeki dosyadan kopyalayıp yapıştırın.",
                                             "The GitHub issue page was opened but the clipboard was unavailable; copy the report from the file on your desktop." } },
            { "report.saved",        new[] { "Yedek: {0}",                                     "Backup: {0}" } },
            { "report.failed",       new[] { "Teşhis raporu oluşturulamadı: {0}",               "Could not create the diagnostic report: {0}" } },

            { "card.about",          new[] { "Hakkında",                                       "About" } },
            { "about.line",          new[] { "CableDeck v{0} • Geliştirici: Halil Meşe",        "CableDeck v{0} • Developer: Halil Meşe" } },
        };

        public static string Get(string key)
        {
            string[] v;
            if (!Text.TryGetValue(key, out v)) return key;
            return language == "en" ? v[1] : v[0];
        }

        public static string Format(string key, params object[] args)
        {
            return string.Format(Get(key), args);
        }
    }
}
