//! `cabledeck-host diag [--json]`: one readable report instead of hunting through logs.
//!
//! Source, in order: the running host's named pipe (`telemetry.rs`, live counters), else the
//! last run in `%LOCALAPPDATA%\CableDeck\cabledeck-host.log`. Monitor geometry, the VDD and the
//! accessory interface are always read live by this process. The report ends with
//! `[SORUN TESPİTİ]`: rules that name the likely root cause (pointer offset on a monitor with
//! negative coordinates, VDD not on the desktop, 0 FPS, USB stall, missing driver, ...).

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

use crate::telemetry;

const USAGE: &str = "KULLANIM: cabledeck-host diag [--json]";

pub fn main(args: Vec<String>) -> i32 {
    let mut as_json = false;
    for a in &args {
        match a.as_str() {
            "--json" => as_json = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other => {
                eprintln!("bilinmeyen argüman: {other}\n{USAGE}");
                return 2;
            }
        }
    }
    unsafe {
        // Physical pixels, like the host (rcMonitor values must match its own).
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    let mut report = match read_pipe() {
        Ok(v) => v,
        Err(pipe_err) => {
            let mut v = from_log(&log_path());
            v["pipe_error"] = json!(pipe_err);
            v
        }
    };
    add_local(&mut report);
    let findings = analyze(&report);
    report["findings"] = Value::Array(findings.iter().map(|(l, t)| json!({"level": l, "text": t})).collect());
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    } else {
        print!("{}", render(&report, &findings));
    }
    if findings.iter().any(|(l, _)| *l == "SORUN") { 1 } else { 0 }
}

fn log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("CableDeck").join("cabledeck-host.log")
}

fn read_pipe() -> Result<Value, String> {
    let mut last = String::new();
    for _ in 0..20 {
        match std::fs::File::open(telemetry::PIPE_NAME) {
            Ok(mut f) => {
                let mut body = Vec::new();
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    match f.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => body.extend_from_slice(&chunk[..n]),
                        // The server closed its end: ERROR_BROKEN_PIPE / ERROR_PIPE_NOT_CONNECTED = EOF.
                        Err(e) if matches!(e.raw_os_error(), Some(109) | Some(233)) => break,
                        Err(e) => return Err(format!("teşhis kanalı okunamadı: {e}")),
                    }
                }
                return serde_json::from_slice(&body).map_err(|e| format!("teşhis kanalı yanıtı bozuk ({} bayt): {e}", body.len()));
            }
            // ERROR_PIPE_BUSY: another client is being served.
            Err(e) if e.raw_os_error() == Some(231) => {
                last = e.to_string();
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err("çalışan cabledeck-host yok (ya da teşhis kanalı olmayan eski sürüm)".into());
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err("teşhis kanalına erişim reddedildi (host farklı kullanıcıyla mı çalışıyor?)".into());
            }
            Err(e) => return Err(format!("teşhis kanalı: {e}")),
        }
    }
    Err(format!("teşhis kanalı meşgul: {last}"))
}

/// Live facts this process can read itself, whatever the source.
fn add_local(report: &mut Value) {
    let monitors = telemetry::monitors();
    let vdd = crate::display::find_vdd_display().ok().flatten().map(|v| v.gdi_name);
    let accessories = crate::aoa::accessory_path_strings();
    report["local"] = json!({
        "monitors": telemetry::monitors_json(&monitors),
        "virtual_screen": telemetry::virtual_screen(),
        "vdd_on_desktop": vdd,
        "accessory_interfaces": accessories,
        "accessory_pid": accessories.first().and_then(|p| crate::aoa::pid_of(p)).map(|p| format!("{p:04X}")),
    });
    // Log source: the monitor the log names, with today's geometry.
    if report["source"] == "log" {
        if let Some(gdi) = report["display"]["selected"]["gdi"].as_str().map(str::to_owned) {
            let m = monitors.iter().find(|m| m.name.eq_ignore_ascii_case(&gdi));
            report["display"]["selected"]["on_desktop"] = json!(m.is_some());
            report["display"]["selected"]["rc_monitor_now"] = json!(m.map(|m| [m.rect.0, m.rect.1, m.rect.2, m.rect.3]));
        }
        report["display"]["monitors"] = telemetry::monitors_json(&monitors);
        report["display"]["virtual_screen"] = telemetry::virtual_screen();
    }
}

// ------------------------------------------------------------------------------------------
// Log fallback

/// Text between `open` and the matching `close` after `key` in `line`.
fn between<'a>(line: &'a str, key: &str, close: &str) -> Option<&'a str> {
    let at = line.find(key)? + key.len();
    let rest = &line[at..];
    Some(&rest[..rest.find(close)?])
}

fn nums(s: &str) -> Vec<i64> {
    s.split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|t| !t.is_empty() && *t != "-")
        .filter_map(|t| t.parse().ok())
        .collect()
}

/// Timestamp prefix `[2026-12-09T23:32:41.087Z ...`.
fn stamp(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.split_whitespace().next()
}

/// Same JSON shape as [`telemetry::snapshot`], from the last run in the log.
pub fn from_log(path: &std::path::Path) -> Value {
    let text = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => return json!({"source": "none", "log_error": format!("{}: {e}", path.display())}),
    };
    let lines: Vec<&str> = text.lines().collect();
    // Last run: from the last startup line.
    let start = lines.iter().rposition(|l| l.contains("cabledeck_host] cabledeck-host ")).unwrap_or(0);
    parse_run(&lines[start..], path)
}

fn parse_run(lines: &[&str], path: &std::path::Path) -> Value {
    let mut v = json!({
        "source": "log",
        "log": path.display().to_string(),
        "state": "son log oturumu",
        "usb": {}, "session": {"active": false}, "video": {}, "display": {}, "audio": {}, "input": {},
    });
    let mut streaming = false;
    for l in lines {
        let ts = stamp(l).unwrap_or("");
        if let Some((_, p)) = l.split_once("AOA2 aksesuarı açıldı: ") {
            v["usb"]["path"] = json!(p.trim());
            v["usb"]["pid"] = json!(crate::aoa::pid_of(p).map(|p| format!("{p:04X}")));
            v["usb"]["driver"] = json!("winusb");
            v["usb"]["link"] = json!("aoa");
        }
        if l.contains("cabledeck-aoa.inf (WinUSB) ona bağlı değil") {
            v["usb"]["driver"] = json!("unbound");
        }
        if l.contains("UsbDk bulundu") {
            v["usb"]["usbdk"] = json!(true);
        } else if l.contains("UsbDk yok") {
            v["usb"]["usbdk"] = json!(false);
        }
        for key in ["gönderim hatası: ", "Bağlantı koptu: "] {
            if let Some((_, e)) = l.split_once(key) {
                v["usb"]["last_write_error"] = json!({"text": e.trim(), "at": ts});
            }
        }
        if let Some((_, e)) = l.split_once("Kodlayıcı seçildi: ") {
            v["video"]["encoder"] = json!(e.split_whitespace().next());
        }
        if let Some((_, e)) = l.split_once("Kodlayıcı değişti: ") {
            v["video"]["encoder"] = json!(e.rsplit(' ').next());
        }
        if l.contains("Akış başladı:") {
            streaming = true;
            v["session"]["since"] = json!(ts);
            if let Some(m) = between(l, "Akış başladı: ", " kbps") {
                let n = nums(m);
                if n.len() >= 4 {
                    v["video"]["width"] = json!(n[0]);
                    v["video"]["height"] = json!(n[1]);
                    v["video"]["fps_target"] = json!(n[2]);
                    v["video"]["bitrate_kbps"] = json!(n[3]);
                }
            }
            v["audio"]["enabled"] = json!(l.contains("ses: opus"));
        }
        if l.contains("Bağlantı kapandı") || l.contains("Bağlantı koptu") || l.contains("çıkılıyor") || l.starts_with("# cabledeck-host exited") {
            streaming = false;
        }
        if let Some(rest) = l.split_once("::video] Video: ").map(|x| x.1).filter(|r| r.contains(" fps, ")) {
            let fps: Option<f64> = rest.split(" fps").next().and_then(|s| s.trim().parse().ok());
            let mbps: Option<f64> = between(rest, "fps, ", " Mbit/s").and_then(|s| s.trim().parse().ok());
            v["video"]["fps_avg5"] = json!(fps);
            v["video"]["mbps_avg5"] = json!(mbps);
            v["video"]["at"] = json!(ts);
        }
        if let Some(g) = between(l, "Yakalama: ", " ") {
            v["display"]["selected"] = json!({"gdi": g});
        }
        if l.contains("Yakalama: ") {
            v["video"]["qsv_error"] = Value::Null;
        }
        if let Some((_, g)) = l.split_once("Kodlayıcı donanımı: ") {
            v["video"]["gpu"] = json!(g.trim());
        }
        if let Some((_, p)) = l.split_once("Kare yolu (") {
            v["video"]["zero_copy"] = json!(p.ends_with("sıfır-kopya"));
        }
        if let Some((_, a)) = l.split_once("— adaptör: ") {
            v["video"]["capture_gpu"] = json!(a.trim());
        }
        if l.contains("_qsv kopyasız yol açılamadı") || l.contains("_qsv donanım testi başarısız") {
            v["video"]["qsv_error"] = json!(l.split_once("] ").map_or(*l, |x| x.1));
        }
        if let Some((_, rest)) = l.split_once("Ses: WASAPI loopback (") {
            v["audio"]["device"] = json!(rest.rsplit_once("), ").map_or(rest, |x| x.0));
        }
        for key in ["ses devre dışı: ", "ses durdu: "] {
            if let Some((_, e)) = l.split_once(key) {
                v["audio"]["error"] = json!(e.trim());
            }
        }
        if let Some((_, rest)) = l.split_once("::input] Girdi: ").filter(|x| x.1.contains(" kalem, ")) {
            let n = nums(rest.split(';').next().unwrap_or(""));
            if n.len() >= 2 {
                v["input"]["pen_packets"] = json!(n[0]);
                v["input"]["touch_packets"] = json!(n[1]);
            }
            if let Some(m) = between(rest, "enjekte (", ")") {
                v["input"]["mode"] = json!(m);
            }
            if let Some(f) = between(rest, "), ", " hata") {
                v["input"]["failures"] = json!(f.trim().parse::<i64>().ok());
            }
            if let Some(r) = between(rest, "son ham (", ")") {
                v["input"]["last_raw"] = json!(nums(r));
            }
            if let Some(p) = between(rest, "piksel (", ")") {
                v["input"]["last_px"] = json!(nums(p));
            }
            if let Some(a) = between(rest, "alan Some((", "))") {
                let n = nums(a);
                if n.len() == 4 {
                    v["display"]["selected"]["rc_monitor"] = json!([n[0], n[1], n[0] + n[2], n[1] + n[3]]);
                }
            }
            // Versions with the virtual-screen fix log the origin; older ones do not.
            v["input"]["virtual_origin"] = match between(rest, "sanal ekran başlangıcı (", ")") {
                Some(o) => json!(nums(o)),
                None => Value::Null,
            };
            v["input"]["at"] = json!(ts);
        }
    }
    v["session"]["active"] = json!(streaming);
    v
}

// ------------------------------------------------------------------------------------------
// Analysis

fn rect4(v: &Value) -> Option<[i64; 4]> {
    let a = v.as_array()?;
    (a.len() == 4).then(|| [a[0].as_i64().unwrap_or(0), a[1].as_i64().unwrap_or(0), a[2].as_i64().unwrap_or(0), a[3].as_i64().unwrap_or(0)])
}

fn pair(v: &Value) -> Option<(i64, i64)> {
    let a = v.as_array()?;
    Some((a.first()?.as_i64()?, a.get(1)?.as_i64()?))
}

/// (level, text): `SORUN` (root cause), `UYARI`, `BİLGİ`, `OK`.
pub fn analyze(r: &Value) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let live = r["source"] == "live";
    let active = r["session"]["active"].as_bool().unwrap_or(false);
    let uptime = r["session"]["uptime_ms"].as_u64().unwrap_or(u64::MAX);

    if !live {
        let why = r["pipe_error"].as_str().unwrap_or("host kapalı");
        out.push(("BİLGİ", format!("Canlı veri yok ({why}); değerler son log oturumundan.")));
    }

    // USB / driver
    match r["usb"]["driver"].as_str() {
        Some("unbound") => out.push((
            "SORUN",
            "Aksesuar modunda cihaz var ama WinUSB (cabledeck-aoa.inf) bağlı değil → CableDeck-Setup.exe ile USB sürücüsünü kurun.".into(),
        )),
        Some("opening") if live => out.push(("UYARI", "Aksesuar görünüyor ama WinUSB henüz açılamadı (Windows sürücüyü yüklüyor olabilir).".into())),
        _ => {}
    }
    if r["usb"]["usbdk"] == json!(false) {
        out.push(("UYARI", "UsbDk yok: MTP modundaki telefonlar aksesuar moduna alınamaz → CableDeck-Setup.exe.".into()));
    }
    if live && r["usb"]["write_timeouts"].as_u64().unwrap_or(0) > 0 {
        out.push((
            "SORUN",
            format!(
                "USB stall: bulk OUT {} kez zaman aşımına uğradı (tablet veriyi okumuyor; uygulama arka planda/donmuş ya da kablo/port sorunu). Son hata: {}",
                r["usb"]["write_timeouts"],
                r["usb"]["last_write_error"]["text"].as_str().unwrap_or("?")
            ),
        ));
    } else if let Some(e) = r["usb"]["last_write_error"]["text"].as_str() {
        let recent = r["usb"]["last_write_error"]["age_ms"].as_u64().is_none_or(|a| a < 60_000);
        if recent {
            out.push(("UYARI", format!("Son USB yazma hatası: {e}")));
        }
    }
    if let Some(e) = r["usb"]["last_read_error"]["text"].as_str() {
        out.push(("UYARI", format!("Son USB okuma hatası: {e}")));
    }
    if live && active && uptime > 5_000 {
        match r["usb"]["last_ping_age_ms"].as_u64() {
            Some(a) if a > 3_000 => out.push((
                "SORUN",
                format!("Tabletten {:.1} sn'dir ping gelmiyor: USB okuma tıkalı ya da CableDeck uygulaması donmuş.", a as f64 / 1000.0),
            )),
            None => out.push(("UYARI", "Oturum açık ama tabletten hiç ping gelmedi.".into())),
            _ => {}
        }
    }

    // Display
    let sel = &r["display"]["selected"];
    let gdi = sel["gdi"].as_str();
    if let Some(g) = gdi {
        if sel["on_desktop"] == json!(false) && !live && !active {
            out.push(("BİLGİ", format!("{g} şu an masaüstünde değil (paylaşım kapalıyken CableDeck sanal ekranı kapatır; normal).")));
        } else if sel["on_desktop"] == json!(false) {
            let what = if sel["virtual"] == json!(true) || r["source"] == "log" { "Sanal ekran (VDD)" } else { "Seçili ekran" };
            out.push((
                if active { "SORUN" } else { "UYARI" },
                format!("{what} {g} masaüstünde değil: Windows bu monitörü kapatmış/ayırmış; yakalama ve girdi hedefi yok. Ayarlar > Ekran'da 'Bu ekranları genişlet' seçin veya CableDeck'i yeniden başlatın."),
            ));
        }
    } else if active {
        out.push(("SORUN", "Oturum açık ama yakalanan ekran bilinmiyor.".into()));
    }
    if active && r["local"]["vdd_on_desktop"].is_null() && sel["virtual"] == json!(true) {
        out.push(("SORUN", "VDD masaüstünde değil (QueryDisplayConfig etkin yollarında VDD monitörü yok).".into()));
    }

    // Video
    if let Some(req) = r["video"]["requested"].as_array().filter(|a| a.len() == 3) {
        let (rw, rh) = (req[0].as_u64(), req[1].as_u64());
        let (cw, ch) = (r["video"]["width"].as_u64(), r["video"]["height"].as_u64());
        if active && cw.is_some() && (rw, rh) != (cw, ch) {
            out.push((
                "SORUN",
                format!(
                    "Seçilen çözünürlük {}x{} uygulanamadı; ekran {}x{} yakalanıyor (VDD mod listesi/ChangeDisplaySettingsExW, Çoğalt modu?).",
                    req[0], req[1], cw.unwrap_or(0), ch.unwrap_or(0)
                ),
            ));
        }
    }
    if active {
        let fps5 = r["video"]["fps_avg5"].as_f64();
        let fps_now = r["video"]["fps_now"].as_f64();
        let frame_age = r["video"]["last_frame_age_ms"].as_u64();
        let zero = match (live, fps5, frame_age) {
            (true, _, Some(a)) => uptime > 6_000 && a > 5_000,
            (true, _, None) => uptime > 6_000,
            (false, Some(f), _) => f < 0.5,
            _ => false,
        };
        if zero {
            let cause = if sel["on_desktop"] == json!(false) {
                "yakalanan ekran masaüstünde değil"
            } else {
                "Desktop Duplication kare vermiyor (ekran değişmiyor olabilir; kilit ekranı/UAC/tam ekran uygulama da durdurur) ya da kodlayıcı takıldı"
            };
            out.push(("SORUN", format!("0 FPS: {cause}.")));
        } else if fps5.or(fps_now).is_some_and(|f| f < 5.0) {
            out.push((
                "BİLGİ",
                "Düşük FPS: Desktop Duplication yalnız ekran içeriği değişince kare üretir; statik masaüstünde normaldir.".into(),
            ));
        }
    }

    if r["video"]["capture_gpu"].as_str().is_some_and(|g| g.contains("Intel"))
        && r["video"]["encoder"].as_str().is_some_and(|e| e.ends_with("_nvenc"))
    {
        out.push(("UYARI", "Çapraz GPU kopyalama aktif: yüksek kodlama gecikmesi beklenir (Intel yakalıyor, NVIDIA kodluyor).".into()));
    }
    if let Some(e) = r["video"]["qsv_error"].as_str() {
        out.push((
            "UYARI",
            format!("Intel QSV açılamadı: {e}. Intel ekran sürücüsünü güncelleyin (oneVPL / Media SDK çalışma zamanı sürücüyle gelir; günlükteki 'MFX session: -9' = çalışma zamanı bulunamadı)."),
        ));
    }

    // Input: monitors left of / above the primary.
    let rc = rect4(&sel["rc_monitor"]).or_else(|| rect4(&sel["rc_monitor_now"]));
    if let Some([l, t, rgt, b]) = rc {
        let negative = l < 0 || t < 0;
        let origin = pair(&r["input"]["virtual_origin"]);
        let vs = rect4(&r["display"]["virtual_screen"]).or_else(|| rect4(&r["local"]["virtual_screen"]));
        let px = pair(&r["input"]["last_px"]);
        let inj = pair(&r["input"]["last_inject_pt"]);
        // The offset is only known once pen / touch input has been injected.
        let input_seen = px.is_some();
        if negative && !input_seen {
            out.push((
                "BİLGİ",
                format!(
                    "{} birincil ekranın {} (rcMonitor {l}, {t}, {rgt}, {b}); henüz kalem/dokunmatik girdisi yok, ofset doğrulaması ilk girdide yapılır.",
                    gdi.unwrap_or("?"),
                    match (l < 0, t < 0) {
                        (true, true) => "solunda ve üstünde",
                        (true, false) => "solunda",
                        _ => "üstünde",
                    }
                ),
            ));
        }
        if negative && input_seen {
            let where_ = match (l < 0, t < 0) {
                (true, true) => "solunda ve üstünde",
                (true, false) => "solunda",
                _ => "üstünde",
            };
            match origin {
                None => out.push((
                    "SORUN",
                    format!(
                        "Pointer sapması: {} birincil ekranın {where_} (rcMonitor {l}, {t}, {rgt}, {b}) ve bu sürüm ptPixelLocation'ı ekran koordinatıyla gönderiyor; negatif değerler kırpılıp S-Pen/dokunmatik yanlış yere düşer. CableDeck'i güncelleyin.",
                        gdi.unwrap_or("?")
                    ),
                )),
                Some((0, 0)) if vs.is_some_and(|v| v[0] < 0 || v[1] < 0) => out.push((
                    "SORUN",
                    "Pointer sapması: monitör negatif koordinatta ama sanal ekran ofseti uygulanmıyor (CABLEDECK_POINTER_SPACE=screen?).".into(),
                )),
                Some((ox, oy)) => out.push((
                    "OK",
                    format!("{} birincil ekranın {where_}; ptPixelLocation sanal ekran başlangıcına ({ox}, {oy}) göre kaydırılıyor (negatif koordinat düzeltmesi etkin).", gdi.unwrap_or("?")),
                )),
            }
        }
        if let Some((x, y)) = px {
            if x < l || x >= rgt || y < t || y >= b {
                out.push((
                    "SORUN",
                    format!("Pointer sapması: son hedef piksel ({x}, {y}) seçili monitörün dışında (rcMonitor {l}, {t}, {rgt}, {b}); monitör düzeni oturum sırasında değişmiş olabilir."),
                ));
            }
        }
        if let Some((x, y)) = inj {
            if x < 0 || y < 0 {
                out.push(("SORUN", format!("ptPixelLocation negatif ({x}, {y}): Windows bunu kırpar; kalem/dokunmatik yanlış monitöre gider.")));
            }
        }
    }
    let failures = r["input"]["failures"].as_u64().unwrap_or(0);
    if failures > 0 {
        out.push((
            "UYARI",
            format!("{failures} girdi API hatası: yönetici olarak çalışan pencerelere girdi gitmez (UIPI) ya da sanal aygıt reddedildi; reddedilen kareler SendInput ile fare olarak gönderilir."),
        ));
    }
    if r["input"]["pen_disabled"] == json!(true) || r["input"]["touch_disabled"] == json!(true) {
        out.push(("UYARI", "Sanal kalem/dokunmatik aygıtı oluşturulamadı ya da kapalı (Windows 10 1809+ gerekir, --no-pen/--no-touch?).".into()));
    }

    // Audio
    if active && r["audio"]["enabled"] == json!(true) {
        if let Some(e) = r["audio"]["error"].as_str() {
            out.push(("SORUN", format!("Ses yakalama durdu: {e}")));
        } else if live && uptime > 8_000 && r["audio"]["packets"].as_u64() == Some(0) {
            out.push((
                "UYARI",
                "Hiç Opus paketi gönderilmedi: WASAPI loopback sessiz (bilgisayarda ses çalmıyor) ya da yakalama başlamadı.".into(),
            ));
        }
        if r["audio"]["drops"].as_u64().unwrap_or(0) > 0 {
            out.push(("BİLGİ", format!("{} ses paketi kuyruk dolu olduğu için atıldı (USB bant genişliği / video birikmesi).", r["audio"]["drops"])));
        }
    }

    if !out.iter().any(|(l, _)| *l == "SORUN") {
        out.push(("OK", "Kök neden gerektiren sorun bulunmadı.".into()));
    }
    out
}

// ------------------------------------------------------------------------------------------
// Text report

fn s(v: &Value) -> String {
    match v {
        Value::Null => "—".into(),
        Value::String(s) => s.clone(),
        Value::Array(a) => format!("({})", a.iter().map(s).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

fn age(v: &Value) -> String {
    v.as_u64().map_or("—".into(), |ms| if ms < 1000 { format!("{ms} ms önce") } else { format!("{:.1} sn önce", ms as f64 / 1000.0) })
}

fn render(r: &Value, findings: &[(&str, String)]) -> String {
    let mut o = String::new();
    let mut line = |k: &str, v: String| o.push_str(&format!("  {k:<26}: {v}\n"));
    let src = match r["source"].as_str() {
        Some("live") => format!("canlı (pid {}, v{}, {})", r["pid"], s(&r["version"]), telemetry::PIPE_NAME),
        Some("log") => format!("log — {}", s(&r["log"])),
        _ => format!("yok — {}", s(&r["log_error"])),
    };
    let mut head = format!("CableDeck teşhis — kaynak: {src}\n  Durum: {}", s(&r["state"]));
    if r["session"]["active"] == json!(true) {
        head.push_str(&format!(", akış açık ({})", s(&r["session"]["tablet"])));
        if let Some(ms) = r["session"]["uptime_ms"].as_u64() {
            head.push_str(&format!(", {} sn", ms / 1000));
        }
    }
    let mut out = head + "\n";

    let u = &r["usb"];
    let loc = &r["local"];
    let pid = u["pid"].as_str().map(str::to_owned).or_else(|| loc["accessory_pid"].as_str().map(str::to_owned));
    line(
        "Cihaz modu",
        pid.map_or("aksesuar yok".into(), |p| {
            format!("18D1:{p} ({})", if p == "2D01" { "aksesuar + ADB" } else if p == "2D00" { "aksesuar" } else { "?" })
        }),
    );
    line(
        "Sürücü",
        format!(
            "{}; UsbDk: {}; WinUSB arayüzü: {}",
            match u["driver"].as_str() {
                Some("winusb") if r["source"] == "log" => "WinUSB (cabledeck-aoa.inf) son oturumda açıldı",
                Some("winusb") => "WinUSB (cabledeck-aoa.inf) bağlı, açık",
                Some("unbound") => "WinUSB BAĞLI DEĞİL",
                Some("opening") => "WinUSB açılıyor",
                _ => "—",
            },
            match u["usbdk"].as_bool() {
                Some(true) => "var",
                Some(false) => "yok",
                None => "—",
            },
            loc["accessory_interfaces"].as_array().map_or(0, |a| a.len())
        ),
    );
    line(
        "Son bulk yazma hatası",
        u["last_write_error"]["text"].as_str().map_or("yok".into(), |t| {
            format!("{t} ({})", u["last_write_error"]["age_ms"].as_u64().map_or(s(&u["last_write_error"]["at"]), |_| age(&u["last_write_error"]["age_ms"])))
        }),
    );
    line(
        "Son bulk okuma hatası",
        u["last_read_error"]["text"].as_str().map_or("yok".into(), |t| format!("{t} ({})", age(&u["last_read_error"]["age_ms"]))),
    );
    if r["source"] == "live" {
        line(
            "Ping (tablet → host)",
            format!(
                "{} adet, son {}, gecikme sapması {}; RTT tablette ölçülür",
                u["pings"],
                age(&u["last_ping_age_ms"]),
                u["ping_jitter_us"].as_u64().map_or("—".into(), |j| format!("{:.1} ms", j as f64 / 1000.0))
            ),
        );
    }
    let usb_block = std::mem::take(&mut o);
    out.push_str("\n[USB / AOA2]\n");
    out.push_str(&usb_block);

    let v = &r["video"];
    let mut line = |k: &str, v: String| o.push_str(&format!("  {k:<26}: {v}\n"));
    line("Encoder", s(&v["encoder"]));
    line("Yakalama adaptörü", s(&v["capture_gpu"]));
    line("Kodlayıcı adaptörü", s(&v["gpu"]));
    line(
        "Kare yolu",
        match v["zero_copy"].as_bool() {
            Some(true) => "sıfır-kopya aktif (yakalama ve kodlama aynı GPU'da)".into(),
            Some(false) => "sıfır-kopya yok: kareler sistem belleğinden geçiyor".into(),
            None => "—".into(),
        },
    );
    line(
        "Mod",
        format!("{}x{} @ {} Hz, hedef {} kbps", s(&v["width"]), s(&v["height"]), s(&v["fps_target"]), s(&v["bitrate_kbps"])),
    );
    if let Some(req) = v["requested"].as_array().filter(|a| a.len() == 3) {
        line("İstenen mod", format!("{}x{} @ {} Hz", req[0], req[1], req[2]));
    }
    if r["source"] == "live" {
        line("FPS (anlık 1 sn)", format!("{} fps, {} Mbit/s", s(&v["fps_now"]), s(&v["mbps_now"])));
    }
    line("FPS (son 5 sn ort.)", format!("{} fps, {} Mbit/s", s(&v["fps_avg5"]), s(&v["mbps_avg5"])));
    if r["source"] == "live" {
        line("Kareler", format!("{} gönderildi, son kare {}", s(&v["frames"]), age(&v["last_frame_age_ms"])));
    }
    let d = &r["display"];
    let sel = &d["selected"];
    line(
        "Seçili monitör",
        format!(
            "{}{}{}",
            s(&sel["gdi"]),
            if sel["virtual"] == json!(true) { " (sanal)" } else { "" },
            match sel["on_desktop"].as_bool() {
                Some(true) => ", masaüstünde",
                Some(false) => ", MASAÜSTÜNDE DEĞİL",
                None => "",
            }
        ),
    );
    line("rcMonitor (l, t, r, b)", s(&sel["rc_monitor"]));
    if !sel["rc_monitor_now"].is_null() {
        line("rcMonitor şimdi", s(&sel["rc_monitor_now"]));
    }
    line("Sanal ekran (l, t, r, b)", s(&d["virtual_screen"]));
    if let Some(ms) = d["monitors"].as_array() {
        for m in ms {
            line(
                "  monitör",
                format!("{} {}{}", s(&m["gdi"]), s(&m["rc_monitor"]), if m["primary"] == json!(true) { " birincil" } else { "" }),
            );
        }
    }
    line("VDD masaüstünde", loc["vdd_on_desktop"].as_str().map_or("hayır".into(), |g| format!("evet ({g})")));
    let block = std::mem::take(&mut o);
    out.push_str("\n[Video & Ekran]\n");
    out.push_str(&block);

    let a = &r["audio"];
    let mut line = |k: &str, v: String| o.push_str(&format!("  {k:<26}: {v}\n"));
    line(
        "WASAPI yakalama",
        match (a["enabled"].as_bool(), a["error"].as_str()) {
            (_, Some(e)) => format!("HATA: {e}"),
            (Some(true), _) => format!("açık — {}", s(&a["device"])),
            (Some(false), _) => "kapalı".into(),
            _ => s(&a["device"]),
        },
    );
    if r["source"] == "live" {
        line(
            "Opus paketleri",
            format!(
                "{} paket, {:.1} KB, {} atıldı, son paket {}",
                s(&a["packets"]),
                a["bytes"].as_f64().unwrap_or(0.0) / 1024.0,
                s(&a["drops"]),
                age(&a["last_packet_age_ms"])
            ),
        );
    }
    let block = std::mem::take(&mut o);
    out.push_str("\n[Ses]\n");
    out.push_str(&block);

    let i = &r["input"];
    let mut line = |k: &str, v: String| o.push_str(&format!("  {k:<26}: {v}\n"));
    line(
        "Paketler",
        format!("{} kalem, {} dokunmatik{}", s(&i["pen_packets"]), s(&i["touch_packets"]), if r["source"] == "log" { " (son 5 sn penceresi)" } else { "" }),
    );
    line("Enjeksiyon modu", s(&i["mode"]));
    if r["source"] == "live" {
        line("Enjekte / SendInput", format!("{} / {}", s(&i["injected"]), s(&i["sendinput_frames"])));
    }
    line("Son ham (u, v)", s(&i["last_raw"]));
    line("Hedef piksel (px, py)", s(&i["last_px"]));
    if r["source"] == "live" {
        line("ptPixelLocation", format!("{} (sanal ekran başlangıcı {})", s(&i["last_inject_pt"]), s(&i["virtual_origin"])));
        line("Son basınç (0..1024)", s(&i["last_pressure"]));
        line("Son girdi", age(&i["last_input_age_ms"]));
    }
    line("API hata sayısı", s(&i["failures"]));
    let block = std::mem::take(&mut o);
    out.push_str("\n[Girdi (S-Pen & Dokunmatik)]\n");
    out.push_str(&block);

    out.push_str("\n[SORUN TESPİTİ]\n");
    for (level, text) in findings {
        out.push_str(&format!("  [{level}] {text}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD_LOG: &str = r"[2026-12-09T23:32:30.000Z INFO  cabledeck_host] cabledeck-host 1.1.0 — FFmpeg 7.1
[2026-12-09T23:32:31.000Z INFO  cabledeck_host::aoa] UsbDk bulundu: telefonlar USB hata ayıklama olmadan aksesuar moduna alınabilir
[2026-12-09T23:32:40.000Z INFO  cabledeck_host::aoa] AOA2 aksesuarı açıldı: \\?\USB#VID_18D1&PID_2D01&MI_00#7&1a2b#{5c4e6b0a}
[2026-12-09T23:32:41.087Z INFO  cabledeck_host::audio] Ses: WASAPI loopback (CABLE Input (VB-Audio Virtual Cable)), 2 kanal → Opus 48 kHz stereo
[2026-12-09T23:32:41.095Z INFO  cabledeck_host::capture] Yakalama: \\.\DISPLAY16 2800x1752 — adaptör: Intel(R) UHD Graphics
[2026-12-09T23:32:41.287Z INFO  cabledeck_host::video] Kodlayıcı seçildi: hevc_qsv
[2026-12-09T23:32:41.287Z INFO  cabledeck_host::session] Akış başladı: 2800x1752@120 47093 kbps (hevc_qsv), ses: opus
[2026-12-09T23:32:46.295Z INFO  cabledeck_host::video] Video: 0 fps, 0.0 Mbit/s
[2026-12-09T23:33:06.637Z INFO  cabledeck_host::input] Girdi: 467 kalem, 24 dokunmatik paketi; 491 enjekte (sentetik pointer), 0 hata, 0 ekran alanı yok; son ham (47881, 38581) → piksel (-755, 1031), alan Some((-2800, 0, 2800, 1752)) (\\.\DISPLAY16)
";

    #[test]
    fn old_log_is_parsed_and_negative_monitor_flagged() {
        let lines: Vec<&str> = OLD_LOG.lines().collect();
        let mut r = parse_run(&lines, std::path::Path::new("x.log"));
        assert_eq!(r["usb"]["pid"], "2D01");
        assert_eq!(r["usb"]["usbdk"], true);
        assert_eq!(r["video"]["encoder"], "hevc_qsv");
        assert_eq!(r["video"]["width"], 2800);
        assert_eq!(r["video"]["fps_avg5"], 0.0);
        assert_eq!(r["display"]["selected"]["gdi"], r"\\.\DISPLAY16");
        assert_eq!(r["display"]["selected"]["rc_monitor"], json!([-2800, 0, 0, 1752]));
        assert_eq!(r["input"]["last_px"], json!([-755, 1031]));
        assert_eq!(r["input"]["last_raw"], json!([47881, 38581]));
        assert_eq!(r["input"]["pen_packets"], 467);
        assert_eq!(r["audio"]["device"], "CABLE Input (VB-Audio Virtual Cable)");
        assert_eq!(r["session"]["active"], true);
        r["display"]["selected"]["on_desktop"] = json!(true);
        let f = analyze(&r);
        assert!(f.iter().any(|(l, t)| *l == "SORUN" && t.contains("Pointer sapması") && t.contains("solunda")), "{f:?}");
        assert!(f.iter().any(|(l, t)| *l == "SORUN" && t.starts_with("0 FPS")), "{f:?}");
    }

    fn live(extra: impl FnOnce(&mut Value)) -> Vec<(&'static str, String)> {
        let mut r = json!({
            "source": "live", "state": "streaming",
            "usb": {"driver": "winusb", "usbdk": true, "write_timeouts": 0, "last_ping_age_ms": 400, "pings": 9},
            "session": {"active": true, "uptime_ms": 20000},
            "video": {"fps_now": 60.0, "fps_avg5": 58.0, "last_frame_age_ms": 10},
            "display": {"selected": {"gdi": "\\\\.\\DISPLAY16", "on_desktop": true, "virtual": true, "rc_monitor": [-2800, 0, 0, 1752]},
                        "virtual_screen": [-2800, 0, 1920, 1752]},
            "audio": {"enabled": true, "packets": 100, "drops": 0},
            "input": {"virtual_origin": [-2800, 0], "last_px": [-755, 1031], "last_inject_pt": [2045, 1031], "failures": 0},
            "local": {"vdd_on_desktop": "\\\\.\\DISPLAY16"},
        });
        extra(&mut r);
        analyze(&r)
    }

    #[test]
    fn zero_copy_and_both_adapters_are_reported() {
        let lines = [
            r"[t INFO  cabledeck_host::capture] Yakalama: \.DISPLAY1 1920x1200 — adaptör: NVIDIA GeForce GTX 1650",
            "[t INFO  cabledeck_host::video] Kare yolu (hevc_nvenc): sıfır-kopya",
            "[t INFO  cabledeck_host::session] Kodlayıcı donanımı: NVIDIA GeForce GTX 1650 • dGPU",
        ];
        let r = parse_run(&lines, std::path::Path::new("x.log"));
        let text = render(&r, &analyze(&r));
        for want in ["Yakalama adaptörü", "Kodlayıcı adaptörü", "NVIDIA GeForce GTX 1650 • dGPU", "sıfır-kopya aktif"] {
            assert!(text.contains(want), "{want}: {text}");
        }
    }

    #[test]
    fn cross_gpu_and_qsv_failure_are_warned() {
        let lines = [
            r"[t INFO  cabledeck_host::capture] Yakalama: \\.\DISPLAY7 1920x1200 — adaptör: Intel(R) UHD Graphics",
            "[t WARN  cabledeck_host::video] hevc_qsv kopyasız yol açılamadı (x); ayrı QSV oturumu deneniyor.",
            "[t INFO  cabledeck_host::video] Kodlayıcı seçildi: hevc_nvenc (başarısız: hevc_qsv, h264_qsv)",
        ];
        let f = analyze(&parse_run(&lines, std::path::Path::new("x.log")));
        assert!(f.iter().any(|(l, t)| *l == "UYARI" && t.starts_with("Çapraz GPU")), "{f:?}");
        assert!(f.iter().any(|(l, t)| *l == "UYARI" && t.starts_with("Intel QSV")), "{f:?}");
        assert!(!live(|r| r["video"]["encoder"] = json!("hevc_nvenc")).iter().any(|(_, t)| t.starts_with("Çapraz GPU")));
    }

    #[test]
    fn healthy_left_monitor_reports_fix_active() {
        let f = live(|_| {});
        assert!(!f.iter().any(|(l, _)| *l == "SORUN"), "{f:?}");
        assert!(f.iter().any(|(l, t)| *l == "OK" && t.contains("(-2800, 0)")), "{f:?}");
    }

    #[test]
    fn requested_resolution_not_applied_is_flagged() {
        let f = live(|r| {
            r["video"]["requested"] = json!([2560, 1600, 120]);
            r["video"]["width"] = json!(2800);
            r["video"]["height"] = json!(1752);
        });
        assert!(f.iter().any(|(l, t)| *l == "SORUN" && t.contains("2560x1600 uygulanamadı")), "{f:?}");
        let f = live(|r| {
            r["video"]["requested"] = json!([2560, 1600, 120]);
            r["video"]["width"] = json!(2560);
            r["video"]["height"] = json!(1600);
        });
        assert!(!f.iter().any(|(l, _)| *l == "SORUN"), "{f:?}");
    }

    #[test]
    fn stall_vdd_and_zero_fps_are_root_causes() {
        let f = live(|r| {
            r["usb"]["write_timeouts"] = json!(3);
            r["usb"]["last_write_error"] = json!({"text": "bulk OUT: 5000 ms zaman aşımı", "age_ms": 100});
            r["video"]["last_frame_age_ms"] = json!(9000);
            r["display"]["selected"]["on_desktop"] = json!(false);
            r["local"]["vdd_on_desktop"] = Value::Null;
        });
        let sorun: Vec<_> = f.iter().filter(|(l, _)| *l == "SORUN").map(|(_, t)| t.as_str()).collect();
        assert!(sorun.iter().any(|t| t.starts_with("USB stall")), "{sorun:?}");
        assert!(sorun.iter().any(|t| t.contains("masaüstünde değil")), "{sorun:?}");
        assert!(sorun.iter().any(|t| t.starts_with("0 FPS: yakalanan ekran masaüstünde değil")), "{sorun:?}");
    }

    #[test]
    fn negative_injection_point_or_missing_offset_is_flagged() {
        let f = live(|r| r["input"]["virtual_origin"] = json!([0, 0]));
        assert!(f.iter().any(|(l, t)| *l == "SORUN" && t.contains("ofseti uygulanmıyor")), "{f:?}");
        let f = live(|r| r["input"]["last_inject_pt"] = json!([-755, 1031]));
        assert!(f.iter().any(|(l, t)| *l == "SORUN" && t.contains("ptPixelLocation negatif")), "{f:?}");
        let f = live(|r| r["input"]["last_px"] = json!([100, 100]));
        assert!(f.iter().any(|(l, t)| *l == "SORUN" && t.contains("monitörün dışında")), "{f:?}");
    }
}
