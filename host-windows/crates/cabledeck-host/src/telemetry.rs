//! Live telemetry for `cabledeck-host diag` (diag.rs).
//!
//! The streaming threads write what they see into one process-wide record (cheap: a mutex and a
//! few fields per event). Linux serves the same snapshot on a Unix socket (`linux/diag.rs`); on
//! Windows a named pipe server (`\\.\pipe\cabledeck-diag`, local clients only)
//! hands every client one JSON snapshot of it and closes; monitor geometry is read live at
//! snapshot time, so it is always the current layout.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde_json::{json, Value};

#[cfg(target_os = "linux")]
pub use crate::linux::diag::serve;
#[cfg(target_os = "linux")]
use crate::linux::outputs::{is_virtual_display, monitors, monitors_json, virtual_screen};

#[cfg(windows)]
use crate::display::is_virtual_display;

#[cfg(windows)]
pub const PIPE_NAME: &str = r"\\.\pipe\cabledeck-diag";

/// One error with the moment it happened.
#[derive(Default, Clone)]
pub struct Stamped {
    pub text: String,
    pub at: Option<Instant>,
}

impl Stamped {
    fn set(&mut self, text: String) {
        self.text = text;
        self.at = Some(Instant::now());
    }
}

#[derive(Default)]
pub struct Telemetry {
    pub state: &'static str,
    // USB / AOA2
    pub link: Option<&'static str>,
    pub usb_pid: Option<u16>,
    pub usb_path: Option<String>,
    pub usbdk: Option<bool>,
    /// `winusb` (cabledeck-aoa.inf bound and open), `unbound` (accessory without our driver),
    /// `opening` (WinUSB not ready yet).
    pub driver: Option<&'static str>,
    /// Why the connected tablet cannot be reached over adb (Linux).
    pub adb: Option<String>,
    pub usb_write_err: Stamped,
    pub usb_read_err: Stamped,
    pub usb_write_timeouts: u64,
    pub pings: u64,
    pub last_ping: Option<Instant>,
    /// |Δarrival − Δclient clock| between the last two pings: one-way delay variation.
    pub ping_jitter_us: Option<u64>,
    prev_ping: Option<(Instant, u64)>,
    // Session / video
    pub session_since: Option<Instant>,
    pub tablet: String,
    pub width: u32,
    pub height: u32,
    pub fps_target: u32,
    /// Mode the session asked for (`--resolution` / tablet size, refresh); width/height above are
    /// what the capture really delivers.
    pub requested: Option<(u32, u32, u32)>,
    pub bitrate_kbps: u32,
    pub encoder: Option<&'static str>,
    pub gpu: String,
    /// Adapter the screen is captured on (Windows).
    pub capture_gpu: Option<String>,
    /// Why QSV could not use the capture device (Windows).
    pub qsv_error: Option<String>,
    /// Frames go to the encoder as textures of the capture GPU (Windows).
    pub zero_copy: Option<bool>,
    pub gdi: Option<String>,
    pub fps_now: f64,
    pub mbps_now: f64,
    pub fps_avg5: Option<f64>,
    pub mbps_avg5: Option<f64>,
    /// Average time per frame on this computer, same 5 s window.
    pub capture_ms: Option<f64>,
    pub encode_ms: Option<f64>,
    /// Capture → decoded on the tablet, as the tablet measured it (newer clients).
    pub latency_ms: Option<f64>,
    pub frames: u64,
    pub last_frame: Option<Instant>,
    // Audio
    pub audio_enabled: bool,
    pub audio_device: Option<String>,
    pub audio_packets: u64,
    pub audio_bytes: u64,
    pub audio_drops: u64,
    pub last_audio: Option<Instant>,
    pub audio_error: Option<String>,
    // Input
    pub pen_packets: u64,
    pub touch_packets: u64,
    pub injected: u64,
    pub inject_failures: u64,
    pub sendinput_frames: u64,
    pub last_raw: Option<(u16, u16)>,
    pub last_px: Option<(i32, i32)>,
    /// Mouse and key events (Linux hosts).
    pub mouse_packets: u64,
    pub key_packets: u64,
    /// Why input cannot be injected at all (Linux: no access to /dev/uinput).
    pub input_error: Option<String>,
    /// ptPixelLocation as passed to InjectSyntheticPointerInput (virtual-screen relative).
    pub last_inject_pt: Option<(i32, i32)>,
    pub virtual_origin: (i32, i32),
    pub last_pressure: u32,
    pub last_input: Option<Instant>,
    pub pen_disabled: bool,
    pub touch_disabled: bool,
}

fn cell() -> &'static Mutex<Telemetry> {
    static T: OnceLock<Mutex<Telemetry>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(Telemetry { state: "starting", ..Default::default() }))
}

/// Updates the record (never panics: a poisoned lock is reused).
pub fn with(f: impl FnOnce(&mut Telemetry)) {
    let mut t = cell().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut t);
}

pub fn usb_write_error(text: String) {
    with(|t| {
        t.usb_write_err.set(text);
    })
}

pub fn usb_read_error(text: String) {
    with(|t| t.usb_read_err.set(text))
}

pub fn ping(client_time_us: u64, latency_us: Option<u64>) {
    with(|t| {
        t.latency_ms = latency_us.map(|us| (us as f64 / 100.0).round() / 10.0);
        let now = Instant::now();
        if let Some((at, client)) = t.prev_ping {
            let arrival = now.duration_since(at).as_micros() as i64;
            let sent = client_time_us as i64 - client as i64;
            t.ping_jitter_us = Some((arrival - sent).unsigned_abs());
        }
        t.prev_ping = Some((now, client_time_us));
        t.last_ping = Some(now);
        t.pings += 1;
    })
}

pub fn session_started() {
    with(|t| {
        t.session_since = Some(Instant::now());
        t.state = "streaming";
        t.frames = 0;
        t.fps_now = 0.0;
        t.mbps_now = 0.0;
        t.fps_avg5 = None;
        t.mbps_avg5 = None;
        t.capture_ms = None;
        t.encode_ms = None;
        t.latency_ms = None;
        t.last_frame = None;
        t.audio_packets = 0;
        t.audio_bytes = 0;
        t.audio_drops = 0;
        t.last_audio = None;
        t.audio_error = None;
        t.pen_packets = 0;
        t.touch_packets = 0;
        t.mouse_packets = 0;
        t.key_packets = 0;
        t.injected = 0;
        t.inject_failures = 0;
        t.sendinput_frames = 0;
        t.pings = 0;
        t.prev_ping = None;
        t.last_ping = None;
        t.ping_jitter_us = None;
        t.usb_write_timeouts = 0;
    })
}

pub fn session_ended() {
    with(|t| t.session_since = None)
}

fn age_ms(at: Option<Instant>) -> Value {
    at.map_or(Value::Null, |t| json!(t.elapsed().as_millis() as u64))
}

fn stamped(s: &Stamped) -> Value {
    if s.at.is_none() {
        return Value::Null;
    }
    json!({"text": s.text, "age_ms": age_ms(s.at)})
}

/// The whole record plus live monitor geometry, as sent over the pipe.
pub fn snapshot() -> Value {
    let t = cell().lock().unwrap_or_else(|e| e.into_inner());
    let monitors = monitors();
    let selected = t.gdi.as_ref().map(|g| {
        let m = monitors.iter().find(|m| m.name.eq_ignore_ascii_case(g));
        json!({
            "gdi": g,
            "on_desktop": m.is_some(),
            "virtual": is_virtual_display(g),
            "rc_monitor": m.map(|m| json!([m.rect.0, m.rect.1, m.rect.2, m.rect.3])),
        })
    });
    json!({
        "source": "live",
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
        "state": t.state,
        "usb": {
            "link": t.link,
            "pid": t.usb_pid.map(|p| format!("{p:04X}")),
            "path": t.usb_path,
            "usbdk": t.usbdk,
            "driver": t.driver,
            "adb": t.adb,
            "last_write_error": stamped(&t.usb_write_err),
            "last_read_error": stamped(&t.usb_read_err),
            "write_timeouts": t.usb_write_timeouts,
            "pings": t.pings,
            "last_ping_age_ms": age_ms(t.last_ping),
            "ping_jitter_us": t.ping_jitter_us,
        },
        "session": {
            "active": t.session_since.is_some(),
            "uptime_ms": age_ms(t.session_since),
            "tablet": t.tablet,
        },
        "video": {
            "encoder": t.encoder,
            "gpu": t.gpu,
            "capture_gpu": t.capture_gpu,
            "qsv_error": t.qsv_error,
            "zero_copy": t.zero_copy,
            "width": t.width,
            "height": t.height,
            "fps_target": t.fps_target,
            "requested": t.requested.map(|m| json!([m.0, m.1, m.2])),
            "bitrate_kbps": t.bitrate_kbps,
            "fps_now": t.fps_now,
            "mbps_now": t.mbps_now,
            "fps_avg5": t.fps_avg5,
            "mbps_avg5": t.mbps_avg5,
            "capture_ms": t.capture_ms,
            "encode_ms": t.encode_ms,
            "latency_ms": t.latency_ms,
            "frames": t.frames,
            "last_frame_age_ms": age_ms(t.last_frame),
        },
        "display": {
            "selected": selected,
            "virtual_screen": virtual_screen(),
            "monitors": monitors_json(&monitors),
        },
        "audio": {
            "enabled": t.audio_enabled,
            "device": t.audio_device,
            "packets": t.audio_packets,
            "bytes": t.audio_bytes,
            "drops": t.audio_drops,
            "last_packet_age_ms": age_ms(t.last_audio),
            "error": t.audio_error,
        },
        "input": {
            "pen_packets": t.pen_packets,
            "touch_packets": t.touch_packets,
            "error": t.input_error,
            "mouse_packets": t.mouse_packets,
            "key_packets": t.key_packets,
            "injected": t.injected,
            "failures": t.inject_failures,
            "sendinput_frames": t.sendinput_frames,
            "mode": if cfg!(target_os = "linux") { "uinput" } else if t.sendinput_frames > 0 { "sentetik pointer + SendInput yedeği" } else { "sentetik pointer" },
            "pen_disabled": t.pen_disabled,
            "touch_disabled": t.touch_disabled,
            "last_raw": t.last_raw.map(|r| json!([r.0, r.1])),
            "last_px": t.last_px.map(|p| json!([p.0, p.1])),
            "last_inject_pt": t.last_inject_pt.map(|p| json!([p.0, p.1])),
            "virtual_origin": [t.virtual_origin.0, t.virtual_origin.1],
            "last_pressure": t.last_pressure,
            "last_input_age_ms": age_ms(t.last_input),
        },
    })
}

#[cfg(windows)]
/// One monitor on the desktop: GDI name, `rcMonitor` (left, top, right, bottom), primary.
pub struct Monitor {
    pub name: String,
    pub rect: (i32, i32, i32, i32),
    pub primary: bool,
}

#[cfg(windows)]
/// Every monitor attached to the desktop, in this process's DPI context.
pub fn monitors() -> Vec<Monitor> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};

    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(mon, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            out.push(Monitor {
                name: String::from_utf16_lossy(&info.szDevice[..len]),
                rect: (r.left, r.top, r.right, r.bottom),
                primary: info.monitorInfo.dwFlags & 1 != 0, // MONITORINFOF_PRIMARY
            });
        }
        true.into()
    }
    let mut out: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut Vec<Monitor> as isize));
    }
    out
}

#[cfg(windows)]
pub fn monitors_json(list: &[Monitor]) -> Value {
    Value::Array(
        list.iter()
            .map(|m| json!({"gdi": m.name, "rc_monitor": [m.rect.0, m.rect.1, m.rect.2, m.rect.3], "primary": m.primary}))
            .collect(),
    )
}

#[cfg(windows)]
/// Virtual screen (bounding box of all monitors): [left, top, right, bottom].
pub fn virtual_screen() -> Value {
    let (x, y, w, h) = crate::input::virtual_screen();
    json!([x, y, x + w, y + h])
}

#[cfg(windows)]
/// Serves snapshots on [`PIPE_NAME`] for the life of the process.
pub fn serve() {
    let spawned = std::thread::Builder::new().name("diag-pipe".into()).spawn(|| {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{FlushFileBuffers, WriteFile, PIPE_ACCESS_OUTBOUND};
        use windows::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
            PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        };
        use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
        let name: Vec<u16> = PIPE_NAME.encode_utf16().chain(Some(0)).collect();
        // The GUI runs elevated, so the host does too, and the default DACL would shut out a
        // `diag` from a normal console. Read for interactive users, full for admins / SYSTEM.
        let sddl: Vec<u16> = "D:(A;;GR;;;IU)(A;;GA;;;BA)(A;;GA;;;SY)".encode_utf16().chain(Some(0)).collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let sa = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut sd, None) }
            .ok()
            .map(|()| SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            });
        // `sd` is kept for the life of the process (LocalFree never needed).
        loop {
            let pipe = unsafe {
                CreateNamedPipeW(
                    PCWSTR(name.as_ptr()),
                    PIPE_ACCESS_OUTBOUND,
                    PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    64 * 1024,
                    0,
                    0,
                    sa.as_ref().map(|s| s as *const SECURITY_ATTRIBUTES),
                )
            };
            if pipe == INVALID_HANDLE_VALUE {
                log::warn!("teşhis kanalı {PIPE_NAME} açılamadı: {}", windows::core::Error::from_win32());
                return;
            }
            let connected = match unsafe { ConnectNamedPipe(pipe, None) } {
                Ok(()) => true,
                Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            };
            if connected {
                let body = snapshot().to_string();
                // Flush waits until the client has read everything; closing (not
                // DisconnectNamedPipe, which would discard unread data) then gives it EOF.
                unsafe {
                    let _ = WriteFile(pipe, Some(body.as_bytes()), None, None);
                    let _ = FlushFileBuffers(pipe);
                }
            }
            unsafe {
                let _ = CloseHandle(pipe);
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("teşhis kanalı başlatılamadı: {e}");
    }
}
