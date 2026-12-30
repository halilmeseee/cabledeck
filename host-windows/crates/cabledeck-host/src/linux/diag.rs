//! `cabledeck-host diag [--json]`: the running host's live counters (a Unix socket) plus a check of
//! what the host needs on this system, ending with the likely cause of a problem.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

use super::{adb, audio, gpu, input, kwin, outputs, portal};
use crate::ffenc::Backend;
use crate::telemetry;

const USAGE: &str = "KULLANIM: cabledeck-host diag [--json]";

fn socket_path() -> PathBuf {
    super::runtime_dir().join("cabledeck-diag.sock")
}

/// Hands every client of the socket one snapshot, for the life of the process. `false`: another host
/// is running (two would fight over the tablet and the default audio output).
pub fn serve() -> bool {
    let path = socket_path();
    if UnixStream::connect(&path).is_ok() {
        return false;
    }
    let _ = std::fs::remove_file(&path); // left by a killed run
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log::warn!("teşhis kanalı {} açılamadı: {e}", path.display());
            return true;
        }
    };
    let spawned = std::thread::Builder::new().name("diag-socket".into()).spawn(move || {
        for client in listener.incoming().flatten() {
            let mut client = client;
            let _ = client.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = client.write_all(telemetry::snapshot().to_string().as_bytes());
        }
    });
    if let Err(e) = spawned {
        log::warn!("teşhis kanalı başlatılamadı: {e}");
    }
    true
}

fn live() -> Option<Value> {
    let mut s = UnixStream::connect(socket_path()).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut text = String::new();
    s.read_to_string(&mut text).ok()?;
    serde_json::from_str(&text).ok()
}

/// What this process can see for itself.
fn system() -> Value {
    let env = |k| std::env::var(k).unwrap_or_default();
    let monitors = outputs::monitors();
    let devices = adb::devices();
    json!({
        "wayland": std::env::var_os("WAYLAND_DISPLAY").is_some(),
        "desktop": env("XDG_CURRENT_DESKTOP"),
        "kwin": kwin::is_kwin(),
        "kwin_authorized": kwin::is_kwin().then(kwin::authorized),
        "portal_types": portal::available_types().ok(),
        "monitors": outputs::monitors_json(&monitors),
        "gpus": gpu::enumerate_adapters().unwrap_or_default().iter().map(|g| g.name.clone()).collect::<Vec<_>>(),
        "encoders": Backend::PROBE_ORDER.iter().filter(|b| b.available()).map(|b| b.ffmpeg_name()).collect::<Vec<_>>(),
        "adb_error": devices.as_ref().err().map(|e| format!("{e:#}")),
        "adb": devices.unwrap_or_default().iter().map(|d| json!({"serial": adb::masked(&d.serial), "state": d.state})).collect::<Vec<_>>(),
        "usb_adb": adb::on_usb(),
        "default_sink": audio::default_sink().ok(),
        "uinput": input::probe().err().map(|e| format!("{e:#}")),
    })
}

type Finding = (&'static str, String);

fn analyze(r: &Value) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    let sys = &r["system"];
    let host = &r["host"];
    let mut problem = |text: &str| out.push(("SORUN", text.to_owned()));

    if sys["wayland"] != true {
        problem("Wayland oturumu yok: ekran yakalama yalnızca Wayland'da test edildi");
    }
    if sys["kwin"] == true && sys["kwin_authorized"] == false {
        problem("KWin sanal ekran izni yok → 'cabledeck-host setup'");
    }
    if sys["kwin"] != true && sys["portal_types"].is_null() {
        problem("xdg-desktop-portal ScreenCast yok → masaüstünüzün portal paketini kurun");
    }
    if let Some(e) = sys["uinput"].as_str() {
        problem(&format!("dokunmatik / kalem / klavye iletilemez: {e}"));
    }
    if sys["default_sink"].is_null() {
        problem("ses sunucusuna ulaşılamadı (pipewire-pulse çalışıyor mu?)");
    }
    let adb = sys["adb"].as_array().map_or(&[][..], |v| v);
    if sys["usb_adb"] == true && adb.is_empty() && sys["adb_error"].is_null() {
        problem("tablet USB'de görünüyor ama adb sunucusu onu listelemiyor → kabloyu çıkarıp takın ya da 'adb kill-server'");
    }
    if host.is_null() {
        if let Some(e) = sys["adb_error"].as_str() {
            out.push(("BİLGİ", format!("{e} (host kendisi başlatır)")));
        } else if adb.is_empty() {
            out.push(("BİLGİ", "adb'de tablet yok: kablo + USB hata ayıklama".into()));
        } else if adb.iter().any(|d| d["state"] == "unauthorized") {
            out.push(("SORUN", "tablette USB hata ayıklama izni verilmemiş".into()));
        }
        out.push(("BİLGİ", "cabledeck-host çalışmıyor; canlı veri yok".into()));
        return out;
    }
    if let Some(e) = host["input"]["error"].as_str() {
        out.push(("SORUN", format!("çalışan host giriş iletemiyor: {e}")));
    }
    if let Some(t) = host["usb"]["adb"].as_str() {
        out.push(("SORUN", t.to_owned()));
    }
    if host["session"]["active"] == true {
        let video = &host["video"];
        let age = video["last_frame_age_ms"].as_u64();
        if video["frames"] == 0 {
            out.push(("SORUN", "oturum açık ama hiç kare gönderilmedi".into()));
        } else if age.is_some_and(|a| a > 1000) {
            out.push(("BİLGİ", "ekran durağan: yeni kare yalnızca görüntü değişince gönderilir".into()));
        }
        if let Some(e) = host["audio"]["error"].as_str() {
            out.push(("SORUN", format!("ses durdu: {e}")));
        }
        if host["input"]["failures"].as_u64().unwrap_or(0) > 0 {
            out.push(("SORUN", "uinput bazı girişleri reddetti".into()));
        }
    }
    out
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

fn render(r: &Value, findings: &[Finding]) -> String {
    let (sys, host) = (&r["system"], &r["host"]);
    let mut o = String::new();
    let mut line = |k: &str, v: String| o.push_str(&format!("  {k:<14}{v}\n"));
    let yes = |b: bool| if b { "var" } else { "YOK" };
    line("Masaüstü", format!("{}{}", text(&sys["desktop"]), if sys["wayland"] == true { " (Wayland)" } else { "" }));
    if sys["kwin"] == true {
        line("KWin izni", yes(sys["kwin_authorized"] == true).into());
    }
    line("Portal", yes(!sys["portal_types"].is_null()).into());
    for m in sys["monitors"].as_array().into_iter().flatten() {
        line("Ekran", format!("{} {}x{} @ {:.0} Hz, konum {}", text(&m["gdi"]), m["pixels"][0], m["pixels"][1], m["hz"].as_f64().unwrap_or(0.0), text(&m["rc_monitor"])));
    }
    line("GPU", text(&sys["gpus"]));
    line("Kodlayıcılar", text(&sys["encoders"]));
    for d in sys["adb"].as_array().into_iter().flatten() {
        line("adb", format!("{} {}", text(&d["serial"]), text(&d["state"])));
    }
    line("Ses çıkışı", text(&sys["default_sink"]));
    line("uinput", yes(sys["uinput"].is_null()).into());
    if !host.is_null() {
        let (v, a, i, u) = (&host["video"], &host["audio"], &host["input"], &host["usb"]);
        line("", String::new());
        line("Host", format!("{} (pid {}), durum: {}", text(&host["version"]), host["pid"], text(&host["state"])));
        if host["session"]["active"] == true {
            line("Bağlantı", format!("{}, tablet {}, {} sn", text(&u["link"]), text(&host["session"]["tablet"]), host["session"]["uptime_ms"].as_u64().unwrap_or(0) / 1000));
            line("Video", format!("{} {}x{} hedef {} fps; şu an {} fps, {} Mbit/s; {} kare", text(&v["encoder"]), v["width"], v["height"], v["fps_target"], v["fps_now"], v["mbps_now"], v["frames"]));
            line("Kodlayan", format!("{}; yakalama {} ms, kodlama {} ms, tablette çözülene kadar toplam {} ms", text(&v["gpu"]), text(&v["capture_ms"]), text(&v["encode_ms"]), text(&v["latency_ms"])));
            line("Yayınlanan", text(&host["display"]["selected"]["gdi"]));
            line("Ses", format!("{}: {} paket, {} atlandı", text(&a["device"]), a["packets"], a["drops"]));
            line("Giriş", format!("dokunma {}, kalem {}, fare {}, tuş {}; iletilen {}, hata {}", i["touch_packets"], i["pen_packets"], i["mouse_packets"], i["key_packets"], i["injected"], i["failures"]));
        }
    }
    o.push_str("\n[SORUN TESPİTİ]\n");
    if findings.is_empty() {
        o.push_str("  Sorun görünmüyor.\n");
    }
    for (level, t) in findings {
        o.push_str(&format!("  {level}: {t}\n"));
    }
    o
}

pub fn main(args: Vec<String>) -> i32 {
    let as_json = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => false,
        ["--json"] => true,
        ["-h" | "--help"] => {
            println!("{USAGE}");
            return 0;
        }
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let mut report = json!({"host": live(), "system": system()});
    let findings = analyze(&report);
    if as_json {
        report["findings"] = Value::Array(findings.iter().map(|(l, t)| json!({"level": l, "text": t})).collect());
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    } else {
        print!("CableDeck teşhis\n{}", render(&report, &findings));
    }
    if findings.iter().any(|(l, _)| *l == "SORUN") { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> Value {
        json!({"host": null, "system": {
            "wayland": true, "desktop": "KDE", "kwin": true, "kwin_authorized": true, "portal_types": 7,
            "monitors": [], "gpus": [], "encoders": [], "adb_error": null, "adb": [{"serial": "…XYZ", "state": "device"}],
            "default_sink": "speakers", "uinput": null}})
    }

    fn problems(r: &Value) -> Vec<String> {
        analyze(r).into_iter().filter(|f| f.0 == "SORUN").map(|f| f.1).collect()
    }

    #[test]
    fn a_healthy_system_has_no_problem() {
        assert_eq!(problems(&healthy()), Vec::<String>::new());
        assert!(render(&healthy(), &[]).contains("Sorun görünmüyor"));
    }

    #[test]
    fn missing_permissions_are_named() {
        let mut r = healthy();
        r["system"]["kwin_authorized"] = json!(false);
        r["system"]["uinput"] = json!("izin yok");
        r["system"]["adb"][0]["state"] = json!("unauthorized");
        assert_eq!(problems(&r).len(), 3);
    }

    #[test]
    fn a_session_without_frames_is_a_problem() {
        let mut r = healthy();
        r["host"] = json!({"session": {"active": true}, "video": {"frames": 0}, "usb": {}, "audio": {}, "input": {}});
        assert_eq!(problems(&r).len(), 1);
    }
}
