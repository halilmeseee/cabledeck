//! cabledeck-host: CableDeck's Windows and Linux host.
//!
//! Windows: finds the Android device on USB and switches it to accessory mode (AOA2, `aoa.rs`: no
//! setting on the device, no tethering, no adb). Linux: reaches the app through adb (`linux/adb.rs`),
//! AOA2 is optional. For each connection it prepares a monitor in the requested mode (Windows:
//! signed VirtualDrivers VDD, legacy UD IDD, a secondary screen or the mirrored primary; Linux: a
//! KWin virtual output, or a screen shared through the desktop portal) and streams HEVC/H.264 video
//! + Opus audio (docs/PROTOCOL.md).

#[cfg(windows)]
mod aoa;
mod aoa_switch;
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod audio_route;
#[cfg(windows)]
mod capture;
mod clock;
#[cfg(windows)]
mod cursor;
#[cfg(windows)]
mod diag;
#[cfg(windows)]
mod display;
#[cfg(windows)]
mod driver_ctl;
mod ffenc;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod gpu_select;
#[cfg(windows)]
mod input;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod monitor;
mod pacer;
#[cfg(windows)]
mod selftest;
mod session;
mod status;
mod telemetry;
mod transport;
#[cfg(windows)]
mod vdd;
mod video;

// The Linux modules take the same places as their Windows counterparts.
#[cfg(target_os = "linux")]
use linux::{audio, capture, diag, gpu, gpu_select, input, monitor, selftest};

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::ffenc::{Backend, EncoderChoice};
use crate::monitor::MonitorSlot;
use crate::session::SessionEnd;
use crate::transport::Poll;

/// How long the virtual monitor survives without a session (USB hiccup, app restart).
const MONITOR_GRACE: Duration = Duration::from_secs(15);
/// Idle loop period while no device is connected: one USB device-list read per tick.
#[cfg(windows)]
const IDLE_TICK: Duration = Duration::from_millis(500);

/// Idle loop period: only bounds the wait, plugging a device in wakes the loop.
#[cfg(target_os = "linux")]
const IDLE_TICK: Duration = Duration::from_secs(15);

/// Which monitor is streamed (`--display`).
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayChoice {
    /// VDD → legacy UD IDD → secondary monitor → mirror (if allowed)
    Auto,
    /// VirtualDrivers Virtual Display Driver (signed; works with Secure Boot)
    Vdd,
    /// Our own `driver-idd` over IOCTL (legacy, fixed EDID serial, needs test signing)
    Idd,
    /// Any active non-primary monitor
    Secondary,
    /// The primary screen (mirror)
    Mirror,
}

/// Which monitor is streamed (`--display`).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayChoice {
    /// KWin virtual output → portal virtual screen → mirror (if allowed)
    Auto,
    /// KWin virtual output only
    Kwin,
    /// Whatever the user picks in the desktop portal's dialog
    Portal,
    /// An existing screen (mirror)
    Mirror,
}

impl DisplayChoice {
    #[cfg(windows)]
    const NAMES: &str = "auto|vdd|idd|secondary|mirror";
    #[cfg(target_os = "linux")]
    const NAMES: &str = "auto|kwin|portal|mirror";

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "auto" => DisplayChoice::Auto,
            "mirror" => DisplayChoice::Mirror,
            #[cfg(windows)]
            "vdd" => DisplayChoice::Vdd,
            #[cfg(windows)]
            "idd" => DisplayChoice::Idd,
            #[cfg(windows)]
            "secondary" => DisplayChoice::Secondary,
            #[cfg(target_os = "linux")]
            "kwin" => DisplayChoice::Kwin,
            #[cfg(target_os = "linux")]
            "portal" => DisplayChoice::Portal,
            _ => return None,
        })
    }
}

/// How the device is reached (`--transport`).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportChoice {
    /// adb; AOA2 only when there is no adb on this computer
    Auto,
    Adb,
    Aoa,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub encoder: EncoderChoice,
    pub display: DisplayChoice,
    /// Mirror an existing screen when no virtual/secondary monitor is found.
    pub mirror_fallback: bool,
    pub max_bitrate_kbps: u32,
    /// `--fps`: upper bound for the refresh rate (virtual monitor mode and frame pacer).
    pub fps: Option<u32>,
    pub audio: bool,
    /// `--connect <ip[:port]>`: TCP to a fixed address instead of USB
    /// (development, tests, a manual `adb forward`).
    pub connect: Option<SocketAddr>,
    pub verbose: bool,
    pub self_test: bool,
    /// `--restore-audio`: put back the default output a killed run left switched, then exit.
    pub restore_audio: bool,
    /// `--vdd-preset`: modes to add to vdd_settings.xml; the host exits afterwards (installer).
    #[cfg(windows)]
    pub vdd_preset: Vec<(u32, u32, u32)>,
    /// `--resolution WxH`: virtual monitor size instead of the tablet's native one.
    pub resolution: Option<(u32, u32)>,
    /// `--scale <percent>`: display scale of the virtual monitor.
    pub scale: Option<u32>,
    /// Inject S-Pen / touch input (`--no-pen`, `--no-touch` turn them off).
    pub pen: bool,
    pub touch: bool,
    /// `--gui`: run under CableDeck.exe (status lines on stdout, exit when stdin closes).
    pub gui: bool,
    #[cfg(target_os = "linux")]
    pub transport: TransportChoice,
    /// `--serial`: the adb device to use when several are connected.
    #[cfg(target_os = "linux")]
    pub serial: Option<String>,
    /// Start the app on the device when it is plugged in (`--no-launch` turns it off).
    #[cfg(target_os = "linux")]
    pub launch_app: bool,
    /// Inject the tablet's mouse and keyboard (`--no-keyboard` turns it off).
    #[cfg(target_os = "linux")]
    pub keyboard: bool,
    /// `--monitor-audio`: capture the current output instead of becoming the default speaker.
    #[cfg(target_os = "linux")]
    pub monitor_audio: bool,
}

impl Options {
    pub fn new(encoder: EncoderChoice) -> Self {
        Self {
            encoder,
            display: DisplayChoice::Auto,
            mirror_fallback: true,
            max_bitrate_kbps: 80_000,
            fps: None,
            audio: true,
            connect: None,
            verbose: false,
            self_test: false,
            restore_audio: false,
            #[cfg(windows)]
            vdd_preset: Vec::new(),
            resolution: None,
            scale: None,
            pen: true,
            touch: true,
            gui: false,
            #[cfg(target_os = "linux")]
            transport: TransportChoice::Auto,
            #[cfg(target_os = "linux")]
            serial: None,
            #[cfg(target_os = "linux")]
            launch_app: true,
            #[cfg(target_os = "linux")]
            keyboard: true,
            #[cfg(target_os = "linux")]
            monitor_audio: false,
        }
    }
}

#[cfg(windows)]
const USAGE: &str = "\
cabledeck-host: CableDeck Windows host

KULLANIM: cabledeck-host [seçenekler]

Bağlantı: USB (AOA2). Takılı Android cihaz aksesuar moduna alınır (18D1:2D00 / 2D01) ve
WinUSB bulk uçlarından doğrudan akış yapılır.

  --encoder auto|qsv|qsv-h264|nvenc|nvenc-h264|amf|amf-h264|x264
                             Kodlayıcı (varsayılan: auto, ya da CABLEDECK_ENCODER ortam değişkeni)
                             auto: yakalayan GPU'nun kodlayıcısı, son çare libx264
                             donanım testi; çalışan ilki seçilir
  --display auto|vdd|idd|secondary|mirror
                             Yakalanacak ekran (varsayılan: auto = VDD → UD IDD (legacy)
                             → ikincil ekran → birincil ekran aynası)
  --mirror                   --display mirror kısaltması
  --no-mirror-fallback       Sanal/ikincil ekran yoksa birincil ekranı yansıtma, hata ver
  --max-bitrate <kbps>       Üst bit hızı (varsayılan: 80000)
  --fps <n>                  Kare hızı üst sınırı (varsayılan: tabletin yenileme hızı, ör. 120)
  --resolution <GxY>         Sanal ekran çözünürlüğü (varsayılan: tabletin kendi çözünürlüğü)
  --scale <yüzde>            Sanal ekranın Windows ölçeği: 100|125|150|175|200|...
  --no-audio                 Ses gönderme (varsayılan çıkış değiştirilmez)
  --no-pen                   S-Pen girdisini Windows'a iletme
  --no-touch                 Dokunmatik girdiyi Windows'a iletme
  --connect <ip[:port]>      USB (AOA2) yerine TCP ile sabit adrese bağlan (geliştirme / test)
  --gui                      CableDeck.exe altında çalış: stdout'a durum satırları (@cd {json}),
                             stdin kapanınca çık
  --version                  Sürümü yaz ve çık
  --restore-audio            Yarım kalan ses yönlendirmesini geri al ve çık
  -v, --verbose              Ayrıntılı log
  --self-test                Sürücü/tablet olmadan yakalama, kodlama ve ses hattını dene
  --vdd-preset <GxY@Hz,...>  Modları vdd_settings.xml'e ekle ve çık (kurucu kullanır)

ALT KOMUT:
  diag [--json]              Çalışan host'tan (\\\\.\\pipe\\cabledeck-diag) canlı teşhis özeti ve
                             otomatik sorun tespiti; host kapalıysa
                             %LOCALAPPDATA%\\CableDeck\\cabledeck-host.log okunur.
                             --json: makine okunur JSON
";

#[cfg(target_os = "linux")]
const USAGE: &str = "\
cabledeck-host: CableDeck Linux host

KULLANIM: cabledeck-host [seçenekler] | diag | selftest | setup

Bağlantı: USB kablosu + adb (USB hata ayıklama). Host, adb sunucusu üzerinden tabletteki CableDeck
uygulamasının soketine (localabstract:cabledeck) bağlanır; elle 'adb forward' gerekmez.

  --transport auto|adb|aoa   auto: adb; bu bilgisayarda adb yoksa AOA2 (varsayılan: auto)
  --serial <seri>            Birden çok cihaz varken kullanılacak adb seri numarası
  --no-launch                Cihaz takılınca CableDeck uygulamasını kendiliğinden açma
  --connect <ip[:port]>      TCP ile sabit adrese bağlan (geliştirme / elle 'adb forward')
  --encoder auto|vaapi|vaapi-h264|nvenc|nvenc-hevc|x264
                             Kodlayıcı (varsayılan: auto, ya da CABLEDECK_ENCODER ortam değişkeni)
                             auto: hevc_vaapi → h264_vaapi → h264_nvenc → hevc_nvenc → libx264;
                             çalışan ilki
  --display auto|kwin|portal|mirror
                             Yakalanacak ekran (varsayılan: auto = KWin sanal ekranı → portal
                             sanal ekranı → ayna)
  --mirror                   --display mirror kısaltması
  --no-mirror-fallback       Sanal ekran açılamazsa var olan ekranı yansıtma, hata ver
  --max-bitrate <kbps>       Üst bit hızı (varsayılan: 80000)
  --fps <n>                  Kare hızı üst sınırı (varsayılan: tabletin yenileme hızı, ör. 120)
  --resolution <GxY>         Sanal ekran çözünürlüğü (varsayılan: tabletin kendi çözünürlüğü)
  --scale <yüzde>            Sanal ekranın ölçeği: 100..300
  --no-audio                 Ses gönderme (varsayılan çıkış değiştirilmez)
  --monitor-audio            Varsayılan çıkışı değiştirme; hoparlörde çalanı tablete de gönder
  --no-pen / --no-touch / --no-keyboard
                             Kalem / dokunmatik / tabletin fare ve klavyesini iletme
  --restore-audio            Yarım kalan ses yönlendirmesini geri al ve çık
  --gui                      gui-linux/cabledeck altında çalış: stdout'a durum satırları (@cd {json}),
                             stdin kapanınca çık
  --version                  Sürümü yaz ve çık
  -v, --verbose              Ayrıntılı log

ALT KOMUTLAR:
  diag [--json]              Çalışan host'tan canlı teşhis özeti, sistem denetimi, sorun tespiti
  selftest                   Tablet olmadan kodlayıcı, yakalama, ses ve uinput testi (--self-test)
  setup [--remove]           KWin'in sanal ekran iznini bu program için kaydet (veya kaldır)
";

fn parse_args() -> Result<Options> {
    let mut o = Options::new(EncoderChoice::from_env());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--encoder" => {
                let v = args.next();
                o.encoder = match v.as_deref().and_then(EncoderChoice::parse) {
                    Some(c) => c,
                    None => bail!("--encoder auto|{} bekleniyor, verilen: {v:?}", Backend::NAMES),
                }
            }
            "--display" => {
                let v = args.next();
                o.display = match v.as_deref().and_then(DisplayChoice::parse) {
                    Some(d) => d,
                    None => bail!("--display {} bekleniyor, verilen: {v:?}", DisplayChoice::NAMES),
                }
            }
            "--mirror" => o.display = DisplayChoice::Mirror,
            "--no-mirror-fallback" => o.mirror_fallback = false,
            "--max-bitrate" => o.max_bitrate_kbps = args.next().context("--max-bitrate <kbps>")?.parse()?,
            "--fps" => {
                let f: u32 = args.next().context("--fps <n>")?.parse()?;
                if !(24..=240).contains(&f) {
                    bail!("--fps 24..240 aralığında olmalı, verilen: {f}");
                }
                o.fps = Some(f);
            }
            "--resolution" => {
                let v = args.next().context("--resolution <GxY>")?;
                o.resolution = Some(parse_resolution(&v)?);
            }
            "--scale" => {
                let s: u32 = args.next().context("--scale <yüzde>")?.trim_end_matches('%').parse()?;
                monitor::check_scale(s)?;
                o.scale = Some(s);
            }
            "--no-audio" => o.audio = false,
            "--no-pen" => o.pen = false,
            "--no-touch" => o.touch = false,
            "--gui" => o.gui = true,
            "--version" => {
                println!("cabledeck-host {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--connect" => o.connect = Some(parse_addr(&args.next().context("--connect <ip[:port]>")?)?),
            "--restore-audio" => o.restore_audio = true,
            "-v" | "--verbose" => o.verbose = true,
            "--self-test" | "selftest" => o.self_test = true,
            #[cfg(windows)]
            "--vdd-preset" => {
                let v = args.next().context("--vdd-preset <GxY@Hz,...>")?;
                o.vdd_preset = vdd::parse_modes(&v)?;
            }
            #[cfg(target_os = "linux")]
            "--transport" => {
                o.transport = match args.next().as_deref() {
                    Some("auto") => TransportChoice::Auto,
                    Some("adb") => TransportChoice::Adb,
                    Some("aoa") => TransportChoice::Aoa,
                    other => bail!("--transport auto|adb|aoa bekleniyor, verilen: {other:?}"),
                }
            }
            #[cfg(target_os = "linux")]
            "--serial" => o.serial = Some(args.next().context("--serial <seri>")?),
            #[cfg(target_os = "linux")]
            "--no-launch" => o.launch_app = false,
            #[cfg(target_os = "linux")]
            "--no-keyboard" => o.keyboard = false,
            #[cfg(target_os = "linux")]
            "--monitor-audio" => o.monitor_audio = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("bilinmeyen argüman: {other}\n\n{USAGE}"),
        }
    }
    Ok(o)
}

/// `WxH` (also `WXH`), even sizes within what encoders and the VDD accept.
fn parse_resolution(v: &str) -> Result<(u32, u32)> {
    let (w, h) = v.trim().split_once(['x', 'X']).with_context(|| format!("--resolution GxY bekleniyor, verilen: {v}"))?;
    let (w, h): (u32, u32) = (w.trim().parse()?, h.trim().parse()?);
    if !(640..=7680).contains(&w) || !(480..=4320).contains(&h) {
        bail!("--resolution 640x480..7680x4320 aralığında olmalı, verilen: {v}");
    }
    Ok((w & !1, h & !1))
}

/// `ip` or `ip:port` (default port 27183).
fn parse_addr(v: &str) -> Result<SocketAddr> {
    let v = v.trim();
    if let Ok(a) = v.parse::<SocketAddr>() {
        return Ok(a);
    }
    let ip: std::net::IpAddr = v.parse().with_context(|| format!("--connect ip[:port] bekleniyor, verilen: {v}"))?;
    Ok(SocketAddr::new(ip, cabledeck_protocol::PORT))
}

fn main() {
    // `cabledeck-host diag [--json]`: one-shot report from the running host (Windows: or its log),
    // then exit. Handled before the streaming options are parsed.
    let mut raw = std::env::args().skip(1);
    match raw.next().as_deref() {
        Some("diag") => std::process::exit(diag::main(raw.collect())),
        #[cfg(target_os = "linux")]
        Some("setup") => std::process::exit(linux::setup::main(raw.collect())),
        _ => {}
    }
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(2);
        }
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(if opts.verbose { "debug" } else { "info" }))
        // Its errors reach us as results; ending a screen cast would log one each time.
        .filter_module("wayland_backend", log::LevelFilter::Off)
        .format_timestamp_millis()
        .init();
    if opts.restore_audio {
        restore_audio();
        return;
    }
    if opts.gui {
        status::enable();
        status::emit(status::json!({"ev": "state", "state": "starting"}));
    }
    #[cfg(windows)]
    if !opts.vdd_preset.is_empty() {
        match vdd::add_presets(&opts.vdd_preset) {
            Ok(n) => log::info!("VDD: {n} değişiklik {} dosyasına yazıldı", vdd::settings_path().display()),
            Err(e) => {
                log::error!("{e:#}");
                std::process::exit(1);
            }
        }
        return;
    }
    #[cfg(windows)]
    telemetry::serve();
    #[cfg(target_os = "linux")]
    if !telemetry::serve() {
        log::error!("cabledeck-host zaten çalışıyor (durumu için: cabledeck-host diag)");
        std::process::exit(1);
    }
    if let Err(e) = run(opts) {
        restore_audio();
        log::error!("{e:#}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
use audio_route::restore_pending as restore_audio;
#[cfg(target_os = "linux")]
use audio::restore_pending as restore_audio;

/// Ends the process from any thread, after the caller has cleaned up.
pub fn quit() -> ! {
    #[cfg(windows)]
    std::process::exit(0);
    // Not exit(): the exit hooks of CUDA and PipeWire deadlock with streaming threads that are still
    // running. The kernel closes what is left (sockets, uinput devices, the screen cast).
    #[cfg(target_os = "linux")]
    unsafe {
        libc::_exit(0)
    }
}

/// Emits `state` only when it changes.
struct StateReporter {
    last: Option<&'static str>,
    /// `aoa`, `adb` or `tcp`, reported while linked.
    link: &'static str,
}

impl StateReporter {
    fn report(&mut self, state: &'static str) {
        if self.last == Some(state) {
            return;
        }
        self.last = Some(state);
        log::info!("Durum: {state}");
        telemetry::with(|t| t.state = state);
        let link = (state == "link").then_some(self.link);
        status::emit(status::json!({"ev": "state", "state": state, "link": link}));
    }

    fn reset(&mut self) {
        self.last = None;
    }
}

fn run(opts: Options) -> Result<()> {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    // A run that was killed may have left the virtual line as the default output.
    restore_audio();
    ffenc::init(opts.verbose);
    log::info!("cabledeck-host {} — FFmpeg {}", env!("CARGO_PKG_VERSION"), ffenc::version());
    let compiled: Vec<&str> =
        Backend::PROBE_ORDER.iter().filter(|b| b.available()).map(|b| b.ffmpeg_name()).collect();
    log::info!("FFmpeg kodlayıcıları: {} (seçim: {:?})", compiled.join(", "), opts.encoder);
    if let EncoderChoice::Fixed(b) = opts.encoder {
        if !b.available() {
            log::warn!("FFmpeg derlemesinde {} yok", b.ffmpeg_name());
        }
    }
    for a in gpu::enumerate_adapters()? {
        log::info!("GPU: {} (vendor 0x{:04X})", a.name, a.vendor_id);
    }
    if opts.self_test {
        return selftest::run(&opts);
    }

    #[cfg(windows)]
    let driver = monitor::open_driver(opts.display)?;
    let on_exit = {
        #[cfg(windows)]
        let driver = driver.clone();
        move || {
            restore_audio();
            #[cfg(windows)]
            if let Some(d) = &driver {
                let _ = d.remove_all();
            }
        }
    };
    if opts.gui {
        status::exit_when_stdin_closes(on_exit.clone());
    }
    ctrlc::set_handler(move || {
        log::info!("Kapanıyor");
        on_exit();
        quit();
    })?;

    #[cfg(windows)]
    let mut monitor = MonitorSlot::new(driver);
    #[cfg(target_os = "linux")]
    let mut monitor = MonitorSlot::new();
    #[cfg(windows)]
    let mut usb = aoa::Aoa::new();
    #[cfg(target_os = "linux")]
    let mut usb = linux::Finder::new(&opts);
    let mut state = StateReporter { last: None, link: "aoa" };

    loop {
        monitor.expire(MONITOR_GRACE);

        // The device's pipe (Windows: AOA2 accessory; Linux: adb tunnel or AOA2), or --connect.
        let (connected, present) = match opts.connect {
            Some(addr) => match transport::connect_tcp(addr) {
                Ok(s) => (Some(s), true),
                Err(e) => {
                    log::debug!("--connect {addr}: {e}");
                    (None, false)
                }
            },
            None => match usb.poll() {
                Poll::Ready(link) => (Some(link), true),
                Poll::Connected => (None, true),
                Poll::Nothing => (None, false),
            },
        };

        match connected {
            Some(stream) => {
                state.link = stream.kind();
                state.report("link");
                match session::run(stream, &opts, &mut monitor) {
                    Ok(SessionEnd::NoHello) => log::debug!("bağlantı açıldı ama hello gelmedi; CableDeck uygulaması açık değil"),
                    Ok(SessionEnd::Closed) => {
                        status::emit(status::json!({"ev": "ended", "reason": "closed"}));
                        state.reset();
                    }
                    Err(e) => {
                        log::warn!("oturum: {e:#}");
                        status::emit(status::json!({"ev": "error", "message": format!("{e:#}")}));
                        state.reset();
                    }
                }
                monitor.session_ended();
                std::thread::sleep(Duration::from_millis(300));
            }
            None => {
                state.report(if present { "link" } else { "waiting" });
                // Wake up in time to detach a monitor whose grace period runs out.
                let tick = monitor.time_left(MONITOR_GRACE).map_or(IDLE_TICK, |t| t.min(IDLE_TICK));
                let tick = tick.max(Duration::from_millis(100));
                #[cfg(windows)]
                std::thread::sleep(tick);
                // Wakes on an adb plug / unplug event instead of polling for it.
                #[cfg(target_os = "linux")]
                usb.wait(tick, present);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_resolution;

    #[test]
    fn resolution_parsing() {
        assert_eq!(parse_resolution("1920x1080").unwrap(), (1920, 1080));
        assert_eq!(parse_resolution(" 2801X1753 ").unwrap(), (2800, 1752), "rounded down to even");
        for bad in ["1920", "x1080", "100x100", "1920x1080x1", "abcxdef"] {
            assert!(parse_resolution(bad).is_err(), "{bad}");
        }
    }
}
