//! The adb transport: a stream through the local adb server to the app's abstract socket, what
//! `adb forward tcp:27183 localabstract:cabledeck` sets up, without the extra TCP port.
//!
//! The server pushes device changes (`host:track-devices`), so nothing is polled while no device is
//! connected.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use cabledeck_protocol::ADB_SOCKET;

use crate::telemetry;
use crate::transport::{Link, Poll};

const SERVER_PORT: u16 = 5037;
/// `<package>/<activity>` started with `am start` when the app is not running. A debug build comes
/// first: whoever installed one next to the release wants to use it.
const APP: [&str; 2] = ["com.halil.cabledeck.dev/com.halil.cabledeck.MainActivity", "com.halil.cabledeck/.MainActivity"];
/// Kernel send buffer: ~15 ms at 40 Mbit/s. A larger one would only queue stale frames where the
/// writer's latest-frame-wins rule cannot reach them.
const SEND_BUFFER: libc::c_int = 128 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a connected device whose app is not listening is asked again.
const APP_RETRY: Duration = Duration::from_secs(1);
const APP_RETRY_SLOW: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    /// `device` (usable), `unauthorized`, `offline`, ...
    pub state: String,
}

/// A serial number for logs and reports: only its last characters.
pub fn masked(serial: &str) -> String {
    let n = serial.chars().count();
    if n <= 4 { "…".into() } else { format!("…{}", serial.chars().skip(n - 3).collect::<String>()) }
}

fn server_addr() -> SocketAddr {
    let port = std::env::var("ANDROID_ADB_SERVER_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(SERVER_PORT);
    (Ipv4Addr::LOCALHOST, port).into()
}

fn connect() -> io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&server_addr(), Duration::from_millis(500))?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(s)
}

/// An adb server is running, or can be started.
pub fn usable() -> bool {
    connect().is_ok() || Command::new("adb").arg("version").output().is_ok_and(|o| o.status.success())
}

/// `<4 hex digits length><text>`, how the server frames both directions.
fn frame(text: &str) -> Vec<u8> {
    format!("{:04x}{text}", text.len()).into_bytes()
}

fn read_text(s: &mut impl Read) -> Result<String> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let n = usize::from_str_radix(std::str::from_utf8(&len)?, 16).context("adb: bozuk uzunluk")?;
    let mut body = vec![0u8; n];
    s.read_exact(&mut body)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Sends one service request and checks the server's OKAY / FAIL.
fn request(s: &mut (impl Read + Write), service: &str) -> Result<()> {
    s.write_all(&frame(service))?;
    let mut status = [0u8; 4];
    s.read_exact(&mut status)?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => bail!("{}", read_text(s)?),
        other => bail!("adb: beklenmeyen yanıt {:?}", String::from_utf8_lossy(other)),
    }
}

fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(serial, state)| Device { serial: serial.into(), state: state.trim().into() })
        .collect()
}

/// The devices the server knows right now (does not start a server).
pub fn devices() -> Result<Vec<Device>> {
    let mut s = connect().context("adb sunucusu çalışmıyor")?;
    request(&mut s, "host:devices")?;
    Ok(parse_devices(&read_text(&mut s)?))
}

/// A device with an adb interface (class ff, subclass 42, protocol 01) is on the USB bus.
pub fn on_usb() -> bool {
    let is = |dir: &std::path::Path, file: &str, want: &str| std::fs::read_to_string(dir.join(file)).is_ok_and(|v| v.trim() == want);
    std::fs::read_dir("/sys/bus/usb/devices").into_iter().flatten().flatten().any(|e| {
        let d = e.path();
        is(&d, "bInterfaceClass", "ff") && is(&d, "bInterfaceSubClass", "42") && is(&d, "bInterfaceProtocol", "01")
    })
}

/// A stream to `service` on the device.
fn open(serial: &str, service: &str) -> Result<TcpStream> {
    let mut s = connect().context("adb sunucusu")?;
    request(&mut s, &format!("host:transport:{serial}"))?;
    request(&mut s, service)?;
    Ok(s)
}

fn shell(serial: &str, command: &str) -> Result<String> {
    let mut out = String::new();
    open(serial, &format!("shell:{command}"))?.take(64 * 1024).read_to_string(&mut out)?;
    Ok(out)
}

/// What the tracking thread last heard; `None` before the first answer.
#[derive(Default)]
struct Tracked {
    devices: Mutex<(u64, Option<Vec<Device>>)>,
    changed: Condvar,
}

impl Tracked {
    fn set(&self, devices: Vec<Device>) {
        let mut d = self.devices.lock().unwrap_or_else(|e| e.into_inner());
        *d = (d.0 + 1, Some(devices));
        self.changed.notify_all();
    }
}

fn track(tracked: &Tracked) -> Result<()> {
    let mut s = connect()?;
    request(&mut s, "host:track-devices")?;
    s.set_read_timeout(None)?; // silent until something changes
    loop {
        tracked.set(parse_devices(&read_text(&mut s)?));
    }
}

fn tracker_loop(tracked: &Tracked) {
    let mut warned = false;
    let mut pause = Duration::from_secs(1);
    loop {
        let started = Instant::now();
        let e = track(tracked).expect_err("endless");
        log::debug!("adb izleme: {e:#}");
        tracked.set(Vec::new());
        // No server (or it was restarted): start one.
        match Command::new("adb").arg("start-server").output() {
            Ok(o) if o.status.success() => {}
            Ok(o) if !warned => {
                warned = true;
                log::error!("adb sunucusu başlatılamadı: {}", String::from_utf8_lossy(&o.stderr).trim());
            }
            Err(e) if !warned => {
                warned = true;
                log::error!("adb çalıştırılamadı ({e}); 'adb' paketini kurun (Arch/CachyOS: android-tools)");
            }
            _ => {}
        }
        pause = if started.elapsed() > Duration::from_secs(10) { Duration::from_secs(1) } else { (pause * 2).min(Duration::from_secs(15)) };
        std::thread::sleep(pause);
    }
}

pub struct Adb {
    tracked: Arc<Tracked>,
    serial: Option<String>,
    launch: bool,
    /// Generation of the device list seen by the last `poll`.
    seen: u64,
    /// The connected device, since when, and whether the app was started on it.
    current: Option<(String, Instant)>,
    notice: String,
}

impl Adb {
    pub fn new(serial: Option<String>, launch: bool) -> Self {
        let tracked = Arc::new(Tracked::default());
        let t = tracked.clone();
        let spawned = std::thread::Builder::new().name("adb-track".into()).spawn(move || tracker_loop(&t));
        if let Err(e) = spawned {
            log::error!("adb izleme başlatılamadı: {e}");
        }
        // The first list usually arrives within a few ms.
        let d = tracked.devices.lock().unwrap_or_else(|e| e.into_inner());
        drop(tracked.changed.wait_timeout_while(d, Duration::from_secs(1), |d| d.1.is_none()));
        Self { tracked, serial, launch, seen: 0, current: None, notice: String::new() }
    }

    /// Logs a situation the user has to resolve, once.
    fn notice(&mut self, text: String) {
        if self.notice != text {
            if !text.is_empty() {
                log::warn!("{text}");
            }
            telemetry::with(|t| t.adb = (!text.is_empty()).then(|| text.clone()));
            self.notice = text;
        }
    }

    pub fn poll(&mut self) -> Poll {
        let (generation, devices) = self.tracked.devices.lock().unwrap_or_else(|e| e.into_inner()).clone();
        self.seen = generation;
        let devices = devices.unwrap_or_default();
        let serial = match pick(&devices, self.serial.as_deref()) {
            Pick::Use(s) => s,
            Pick::Blocked(text) => {
                self.current = None;
                self.notice(text);
                return Poll::Connected;
            }
            Pick::None => {
                self.current = None;
                self.notice(String::new());
                return Poll::Nothing;
            }
        };
        if self.current.as_ref().is_none_or(|c| c.0 != serial) {
            log::info!("adb: cihaz {} bağlı", masked(&serial));
            self.current = Some((serial.clone(), Instant::now()));
            if let Some(link) = self.try_open(&serial) {
                return Poll::Ready(link);
            }
            if self.launch {
                launch_app(&serial);
            }
            return Poll::Connected;
        }
        self.try_open(&serial).map_or(Poll::Connected, Poll::Ready)
    }

    fn try_open(&mut self, serial: &str) -> Option<Box<dyn Link>> {
        match open(serial, &format!("localabstract:{ADB_SOCKET}")).and_then(|s| Ok(AdbLink::new(s)?)) {
            Ok(link) => {
                self.notice(String::new());
                Some(Box::new(link))
            }
            Err(e) => {
                log::debug!("adb tüneli: {e:#}");
                self.notice("Tablet bağlı, ama CableDeck uygulaması dinlemiyor (uygulamayı açın)".into());
                None
            }
        }
    }

    pub fn wait(&mut self, tick: Duration, present: bool) {
        // A listening app does not announce itself, so a connected device is asked again.
        let retry = match &self.current {
            Some((_, since)) if since.elapsed() < Duration::from_secs(30) => APP_RETRY,
            Some(_) => APP_RETRY_SLOW,
            None => tick,
        };
        let limit = if present { tick.min(retry) } else { tick };
        let d = self.tracked.devices.lock().unwrap_or_else(|e| e.into_inner());
        drop(self.tracked.changed.wait_timeout_while(d, limit, |d| d.0 == self.seen));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Pick {
    Use(String),
    /// A device is there, but the user has to do something first.
    Blocked(String),
    None,
}

fn pick(devices: &[Device], wanted: Option<&str>) -> Pick {
    let list: Vec<&Device> = devices.iter().filter(|d| wanted.is_none_or(|w| w == d.serial)).collect();
    let ready: Vec<&&Device> = list.iter().filter(|d| d.state == "device").collect();
    match (ready.as_slice(), list.first()) {
        ([one], _) => Pick::Use(one.serial.clone()),
        ([_, _, ..], _) => Pick::Blocked("birden çok adb cihazı bağlı; --serial ile birini seçin ('adb devices')".into()),
        ([], Some(d)) if d.state == "unauthorized" => {
            Pick::Blocked("tablet USB hata ayıklama izni bekliyor; tabletteki pencerede izin verin".into())
        }
        ([], Some(d)) if d.state.starts_with("no permissions") => {
            Pick::Blocked("USB cihazına erişim izni yok; android-udev kurallarını kurun ve kabloyu yeniden takın".into())
        }
        ([], Some(d)) => Pick::Blocked(format!("tablet adb'de hazır değil ({})", d.state)),
        ([], None) => Pick::None,
    }
}

/// Brings the app to the front; the first of [`APP`] that is installed.
fn launch_app(serial: &str) {
    for component in APP {
        match shell(serial, &format!("am start -n {component} 2>&1")) {
            Ok(out) if !out.contains("Error") => {
                log::info!("Tablette CableDeck uygulaması açıldı");
                return;
            }
            Ok(out) => log::debug!("am start {component}: {}", out.trim()),
            Err(e) => {
                log::debug!("am start: {e:#}");
                return;
            }
        }
    }
    log::warn!("Tablette CableDeck uygulaması bulunamadı; APK'yı kurun");
}

/// The tunnel. A plain socket to the adb server, with its own name.
struct AdbLink(TcpStream);

impl AdbLink {
    fn new(s: TcpStream) -> io::Result<Self> {
        s.set_write_timeout(None)?;
        let size = SEND_BUFFER;
        unsafe {
            let p = (&size as *const libc::c_int).cast();
            libc::setsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, p, size_of_val(&size) as u32);
        }
        Ok(Self(s))
    }
}

impl Read for AdbLink {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for AdbLink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn write_vectored(&mut self, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
        self.0.write_vectored(bufs)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Link for AdbLink {
    fn try_clone_link(&self) -> io::Result<Box<dyn Link>> {
        Ok(Box::new(Self(self.0.try_clone()?)))
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    fn shutdown(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }

    fn kind(&self) -> &'static str {
        "adb"
    }

    fn gathers_writes(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(io::Cursor<Vec<u8>>, Vec<u8>);
    impl Read for Fake {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.0.read(b)
        }
    }
    impl Write for Fake {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.1.write(b)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn requests_are_framed_and_failures_carry_the_reason() {
        let mut f = Fake(io::Cursor::new(b"OKAY".to_vec()), Vec::new());
        request(&mut f, "host:devices").unwrap();
        assert_eq!(f.1, b"000chost:devices");
        let mut f = Fake(io::Cursor::new(b"FAIL0006closed".to_vec()), Vec::new());
        assert_eq!(request(&mut f, "localabstract:cabledeck").unwrap_err().to_string(), "closed");
        let mut f = Fake(io::Cursor::new(b"HTTP".to_vec()), Vec::new());
        assert!(request(&mut f, "x").is_err(), "not an adb server");
    }

    #[test]
    fn device_selection() {
        let list = parse_devices("AAAA1111\tdevice\nBBBB2222\tunauthorized\n");
        assert_eq!(list.len(), 2);
        assert_eq!(pick(&list, None), Pick::Use("AAAA1111".into()));
        assert!(matches!(pick(&list, Some("BBBB2222")), Pick::Blocked(_)));
        assert_eq!(pick(&list, Some("CCCC")), Pick::None);
        assert_eq!(pick(&[], None), Pick::None);
        let two = parse_devices("A\tdevice\nB\tdevice\n");
        assert!(matches!(pick(&two, None), Pick::Blocked(_)), "never guess between two tablets");
        assert_eq!(pick(&two, Some("B")), Pick::Use("B".into()));
    }

    #[test]
    fn serials_are_masked() {
        assert_eq!(masked("AAAA1111XYZ"), "…XYZ");
        assert_eq!(masked("ab"), "…");
    }
}
