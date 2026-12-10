//! Android Open Accessory v2 (AOA2) over USB: plug in the cable and it runs. No USB debugging,
//! no tethering, no setting on the device.
//!
//! 1. A phone / tablet in its normal mode (MTP, PTP, charging only) is switched to accessory
//!    mode with three vendor control requests:
//!    - `0xC0 / 51` (ACCESSORY_GET_PROTOCOL): AOA version, `>= 1`;
//!    - `0x40 / 52` (ACCESSORY_SEND_STRING) × 6: manufacturer, model, description, version,
//!      URI, serial ([`ACCESSORY_STRINGS`]; the app's `accessory_filter.xml` matches the first two);
//!    - `0x40 / 53` (ACCESSORY_START).
//!
//!    Windows' MTP driver owns the phone at that point, and no Windows API sends a vendor request
//!    to a device another driver owns, so this step goes through the UsbDk backend of libusb
//!    (signed filter driver, installed by CableDeck-Setup.exe): it detaches the phone for the
//!    three requests. Without UsbDk it still works when one interface already has WinUSB
//!    (e.g. ADB with USB debugging on).
//! 2. The device re-enumerates as `18D1:2D00` (accessory) or `18D1:2D01` (accessory + ADB).
//!    `cabledeck-aoa.inf` binds WinUSB to the accessory interface (2D00, or 2D01 MI_00) and
//!    registers [`GUID_DEVINTERFACE_CABLEDECK_AOA`] for it. The pipe is opened through that
//!    interface only, with WinUSB directly: libusb's WinUSB backend opens *every* WinUSB interface
//!    of a composite device, ADB's included, so it failed with "Access denied" while an adb server
//!    held the ADB interface, and locked adb out when it won the race.
//! 3. The session (docs/PROTOCOL.md packets: HELLO, video, audio, 0x04 pen / touch input) runs
//!    on that pipe exactly as it did over TCP ([`UsbLink`] implements [`Link`]).
//!
//! An accessory never goes through UsbDk: redirecting a composite accessory whose ADB interface is
//! open left the host blocked in the UsbDk driver (a process that cannot even be killed).
//!
//! With ADB in the composition, Android re-enumerates a new accessory two or three times within
//! the first second (adbd re-binds its FunctionFS). An accessory is opened only after it has been
//! on the bus without a break for [`SETTLE`], so the session never starts on an instance that is
//! about to vanish.
//!
//! An accessory that is already up when we find it (host restarted, a previous session ended) is
//! opened as it is: Android ignores ACCESSORY_START in accessory mode, so it is not re-enumerated
//! and the app gets no new `USB_ACCESSORY_ATTACHED`. The session asks the app for a new HELLO
//! instead (`hello_request`, see session.rs); the app reopens the accessory on its own as well.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use rusb::{Context, Device, UsbContext, UsbOption};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_SUCCESS,
};
use windows::Win32::Devices::Usb::{
    UsbdPipeTypeBulk, WinUsb_Free, WinUsb_GetOverlappedResult, WinUsb_Initialize,
    WinUsb_QueryInterfaceSettings, WinUsb_QueryPipe, WinUsb_ReadPipe, WinUsb_WritePipe, USB_INTERFACE_DESCRIPTOR,
    WINUSB_INTERFACE_HANDLE, WINUSB_PIPE_INFORMATION,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
    ERROR_GEN_FAILURE, ERROR_IO_PENDING, ERROR_NO_SUCH_DEVICE, ERROR_OPERATION_ABORTED, ERROR_SEM_TIMEOUT, GENERIC_READ,
    GENERIC_WRITE, HANDLE, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIoEx, OVERLAPPED};

use crate::transport::Link;

pub const GOOGLE_VID: u16 = 0x18D1;
/// Accessory, accessory + ADB. (2D02..2D05 are the AOA2 audio variants, never requested here.)
pub const ACCESSORY_PIDS: [u16; 2] = [0x2D00, 0x2D01];

/// DeviceInterfaceGUIDs of `installer/drivers/cabledeck-aoa.inf`.
pub const GUID_DEVINTERFACE_CABLEDECK_AOA: GUID = GUID::from_u128(0x5C4E6B0A_3D7F_4A2E_9B61_0C0A1D2E3F40);

/// ACCESSORY_SEND_STRING indices 0..5.
pub const ACCESSORY_STRINGS: [&str; 6] = [
    "CableDeck",
    "CableDeck",
    "CableDeck USB Display & Input",
    env!("CARGO_PKG_VERSION"),
    "https://github.com/halilmeseee/cabledeck",
    "0000000012345678",
];

const REQ_GET_PROTOCOL: u8 = 51;
const REQ_SEND_STRING: u8 = 52;
const REQ_START: u8 = 53;
const CONTROL_TIMEOUT: Duration = Duration::from_millis(1000);
/// After ACCESSORY_START the device drops off the bus and comes back as 18D1:2D0x; Windows
/// then binds WinUSB. The accessory found within this window is "ours".
const SWITCH_WINDOW: Duration = Duration::from_secs(20);
/// A device that did not answer ACCESSORY_GET_PROTOCOL is left alone this long.
const PROBE_BACKOFF: Duration = Duration::from_secs(30);
/// An accessory is opened once it has been present without a break this long (see module doc).
const SETTLE: Duration = Duration::from_millis(1200);
/// Longest wait for a settled accessory within one poll.
const SETTLE_MAX: Duration = Duration::from_secs(4);
/// Presence sampling while settling / waiting for a restarted accessory to leave.
const PRESENCE_STEP: Duration = Duration::from_millis(40);
/// An accessory without the cabledeck-aoa.inf binding this long is reported (driver missing).
const UNBOUND_WARN_AFTER: Duration = Duration::from_secs(5);

/// USB vendor IDs of Android phone / tablet makers. Only these are probed with
/// ACCESSORY_GET_PROTOCOL (opening a device through UsbDk detaches it from Windows for a moment,
/// which must not happen to a keyboard or a network adapter). Devices that expose an MTP / PTP
/// / ADB interface are probed whatever their vendor.
const ANDROID_VIDS: &[u16] = &[
    0x18D1, // Google (Pixel, Nexus, many AOSP devices)
    0x04E8, // Samsung
    0x2717, // Xiaomi / Redmi / POCO
    0x12D1, // Huawei
    0x339B, // Honor
    0x2A70, // OnePlus
    0x22D9, // OPPO / realme
    0x2D95, // vivo / iQOO
    0x22B8, // Motorola
    0x17EF, // Lenovo
    0x1004, // LG
    0x0FCE, // Sony
    0x19D2, // ZTE / nubia
    0x0B05, // ASUS
    0x2E04, // HMD / Nokia
    0x2B4C, // Nothing
    0x2AE5, // Fairphone
    0x2A45, // Meizu
    0x1BBB, // TCL / Alcatel
    0x0BB4, // HTC
    0x04DD, // Sharp
    0x0482, // Kyocera
    0x1EBF, // Coolpad
    0x29A9, // Smartisan
    0x2970, // Wiko
    0x0E8D, // MediaTek reference devices (Tecno / Infinix / itel, many tablets)
    0x1782, // Unisoc / Spreadtrum devices
    0x2207, // Rockchip tablets
    0x1F3A, // Allwinner tablets
    0x05C6, // Qualcomm reference devices
];

/// Device classes never probed: a device made only of these is not an Android device.
const NEVER_ANDROID_CLASSES: &[u8] = &[0x01, 0x03, 0x07, 0x08, 0x09, 0x0B, 0x0E, 0x10, 0x11, 0xDC];

fn is_accessory(vid: u16, pid: u16) -> bool {
    vid == GOOGLE_VID && ACCESSORY_PIDS.contains(&pid)
}

/// MTP / PTP (still image class), ADB (FF/42/01): Android's own interfaces.
fn has_android_interface<T: UsbContext>(dev: &Device<T>) -> bool {
    let Ok(cfg) = dev.active_config_descriptor().or_else(|_| dev.config_descriptor(0)) else { return false };
    cfg.interfaces().flat_map(|i| i.descriptors()).any(|d| {
        let (c, s, p) = (d.class_code(), d.sub_class_code(), d.protocol_code());
        (c == 0x06 && s == 0x01 && p == 0x01) || (c == 0xFF && s == 0x42 && p == 0x01)
    })
}

/// Only HID, audio, mass storage, hub, video... interfaces: certainly not a phone.
fn only_foreign_interfaces<T: UsbContext>(dev: &Device<T>) -> bool {
    let Ok(cfg) = dev.active_config_descriptor().or_else(|_| dev.config_descriptor(0)) else { return false };
    let classes: Vec<u8> = cfg.interfaces().flat_map(|i| i.descriptors()).map(|d| d.class_code()).collect();
    !classes.is_empty() && classes.iter().all(|c| NEVER_ANDROID_CLASSES.contains(c))
}

/// A device worth asking ACCESSORY_GET_PROTOCOL.
fn is_candidate<T: UsbContext>(dev: &Device<T>) -> bool {
    let Ok(d) = dev.device_descriptor() else { return false };
    if is_accessory(d.vendor_id(), d.product_id()) || NEVER_ANDROID_CLASSES.contains(&d.class_code()) {
        return false;
    }
    if has_android_interface(dev) {
        return true;
    }
    ANDROID_VIDS.contains(&d.vendor_id()) && !only_foreign_interfaces(dev)
}

type Key = (u8, u8, u16, u16); // bus, address, vid, pid

fn key<T: UsbContext>(dev: &Device<T>) -> Option<Key> {
    let d = dev.device_descriptor().ok()?;
    Some((dev.bus_number(), dev.address(), d.vendor_id(), d.product_id()))
}

/// Splits a REG_MULTI_SZ-style list and keeps the accessory interfaces (NUL-terminated paths).
fn accessory_paths_in(list: &[u16]) -> Vec<Vec<u16>> {
    list.split(|&c| c == 0)
        .filter(|p| !p.is_empty())
        .filter(|p| {
            let s = String::from_utf16_lossy(p).to_ascii_lowercase();
            ACCESSORY_PIDS.iter().any(|pid| s.contains(&format!("vid_{GOOGLE_VID:04x}&pid_{pid:04x}")))
        })
        .map(|p| p.iter().copied().chain(std::iter::once(0)).collect())
        .collect()
}

/// Present accessory interfaces bound by cabledeck-aoa.inf.
fn accessory_paths() -> Vec<Vec<u16>> {
    unsafe {
        let mut len = 0u32;
        let cr = CM_Get_Device_Interface_List_SizeW(
            &mut len,
            &GUID_DEVINTERFACE_CABLEDECK_AOA,
            PCWSTR::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        );
        if cr != CR_SUCCESS || len <= 1 {
            return Vec::new();
        }
        let mut buf = vec![0u16; len as usize];
        let cr = CM_Get_Device_Interface_ListW(
            &GUID_DEVINTERFACE_CABLEDECK_AOA,
            PCWSTR::null(),
            &mut buf,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        );
        if cr != CR_SUCCESS {
            return Vec::new();
        }
        accessory_paths_in(&buf)
    }
}

/// `2D00` / `2D01` from an accessory interface path.
pub(crate) fn pid_of(path: &str) -> Option<u16> {
    let lower = path.to_ascii_lowercase();
    let at = lower.find("&pid_")? + 5;
    u16::from_str_radix(lower.get(at..at + 4)?, 16).ok()
}

/// Accessory interfaces bound by cabledeck-aoa.inf, as strings (diag).
pub(crate) fn accessory_path_strings() -> Vec<String> {
    accessory_paths().iter().map(|p| path_str(p)).collect()
}

fn path_str(p: &[u16]) -> String {
    String::from_utf16_lossy(p.strip_suffix(&[0]).unwrap_or(p))
}

/// What the last [`Aoa::poll`] saw.
pub enum Poll {
    /// The accessory pipe is open: run a session on it.
    Ready(Box<dyn Link>),
    /// An Android device is connected (switching to accessory mode, or waiting for its driver).
    Connected,
    /// No Android device.
    Nothing,
}

pub struct Aoa {
    /// Default libusb backend (WinUSB): the switch request when a phone interface has WinUSB.
    winusb: Option<Context>,
    /// UsbDk backend: the switch request to a phone that Windows' MTP driver owns.
    usbdk: Option<Context>,
    probed: HashMap<Key, Instant>,
    /// Set by our ACCESSORY_START: the accessory that shows up until then is fresh.
    switched_at: Option<Instant>,
    warned_open: bool,
    /// Since when libusb sees an accessory that cabledeck-aoa.inf does not list (driver missing).
    unbound_since: Option<Instant>,
    warned_driver: bool,
}

impl Aoa {
    pub fn new() -> Self {
        let winusb = Context::new().map_err(|e| log::warn!("libusb (WinUSB) başlatılamadı: {e}")).ok();
        let usbdk = match Context::with_options(&[UsbOption::use_usbdk()]) {
            Ok(c) => {
                log::info!("UsbDk bulundu: telefonlar USB hata ayıklama olmadan aksesuar moduna alınabilir");
                Some(c)
            }
            Err(e) => {
                log::warn!("UsbDk yok ({e}); aksesuar moduna geçiş yalnızca WinUSB arayüzü olan cihazlarda çalışır. CableDeck-Setup.exe ile kurun.");
                None
            }
        };
        let has_usbdk = usbdk.is_some();
        crate::telemetry::with(|t| t.usbdk = Some(has_usbdk));
        Self { winusb, usbdk, probed: HashMap::new(), switched_at: None, warned_open: false, unbound_since: None, warned_driver: false }
    }

    fn fresh(&self) -> bool {
        self.switched_at.is_some_and(|t| t.elapsed() < SWITCH_WINDOW)
    }

    pub fn poll(&mut self) -> Poll {
        // 1) An accessory is up (through cabledeck-aoa.inf).
        if !accessory_paths().is_empty() {
            let Some(path) = wait_settled() else { return Poll::Connected };
            return match UsbLink::open(&path) {
                Ok(link) => {
                    log::info!("AOA2 aksesuarı açıldı: {}", path_str(&path));
                    let p = path_str(&path);
                    crate::telemetry::with(|t| {
                        t.usb_pid = pid_of(&p);
                        t.usb_path = Some(p);
                        t.driver = Some("winusb");
                        t.link = Some("aoa");
                    });
                    self.switched_at = None;
                    self.warned_open = false;
                    Poll::Ready(Box::new(link))
                }
                Err(e) => {
                    crate::telemetry::with(|t| {
                        t.driver = Some("opening");
                        t.usb_pid = pid_of(&path_str(&path));
                    });
                    // Usually Windows is still starting WinUSB on the new device.
                    if !self.warned_open {
                        log::info!("aksesuar henüz açılamadı: {e:#}");
                        self.warned_open = true;
                    }
                    Poll::Connected
                }
            };
        }
        // While switching the device is off the bus for a moment.
        let idle = if self.fresh() { Poll::Connected } else { Poll::Nothing };

        // 2) A phone / tablet in its normal mode: switch it. (Also while switching: a device that
        // came back in its normal mode is switched again; one that is still on its way off the
        // bus was just probed and is skipped.) An accessory seen by libusb but not listed above
        // has no cabledeck-aoa.inf binding.
        let ctx = match self.usbdk.as_ref().or(self.winusb.as_ref()) {
            Some(c) => c.clone(),
            None => return idle,
        };
        let Ok(list) = ctx.devices() else { return idle };
        let unbound = list
            .iter()
            .any(|d| d.device_descriptor().is_ok_and(|x| is_accessory(x.vendor_id(), x.product_id())));
        if !unbound {
            self.unbound_since = None;
        }
        if unbound {
            crate::telemetry::with(|t| t.driver = Some("unbound"));
            // Right after enumeration Windows has not bound WinUSB yet: only a lasting state is a
            // missing driver.
            let since = *self.unbound_since.get_or_insert_with(Instant::now);
            if !self.warned_driver && since.elapsed() >= UNBOUND_WARN_AFTER {
                log::warn!("Aksesuar bulundu ama cabledeck-aoa.inf (WinUSB) ona bağlı değil; CableDeck-Setup.exe ile sürücüyü kurun");
                self.warned_driver = true;
            }
            return Poll::Connected;
        }
        let candidates: Vec<Device<Context>> = list.iter().filter(is_candidate).collect();
        let present: Vec<Key> = candidates.iter().filter_map(key).collect();
        self.probed.retain(|k, t| present.contains(k) && t.elapsed() < PROBE_BACKOFF);
        if candidates.is_empty() {
            return idle;
        }
        for dev in &candidates {
            let Some(k) = key(dev) else { continue };
            if self.probed.contains_key(&k) {
                continue;
            }
            self.probed.insert(k, Instant::now());
            match switch_device(dev) {
                Ok(version) => {
                    log::info!("{:04X}:{:04X} AOA {version} aksesuar moduna alındı", k.2, k.3);
                    self.switched_at = Some(Instant::now());
                    return Poll::Connected;
                }
                Err(e) => log::info!("{:04X}:{:04X} aksesuar moduna alınamadı: {e:#}", k.2, k.3),
            }
        }
        Poll::Connected
    }
}

/// The first accessory interface once it has been present without a break for SETTLE.
fn wait_settled() -> Option<Vec<u16>> {
    let start = Instant::now();
    let mut since: Option<(Vec<u16>, Instant)> = None;
    while start.elapsed() < SETTLE_MAX {
        match accessory_paths().into_iter().next() {
            Some(p) => match &since {
                Some((q, t)) if *q == p => {
                    if t.elapsed() >= SETTLE {
                        return Some(p);
                    }
                }
                _ => since = Some((p, Instant::now())),
            },
            None => since = None,
        }
        std::thread::sleep(PRESENCE_STEP);
    }
    None
}

/// ACCESSORY_GET_PROTOCOL → SEND_STRING × 6 → START. Returns the AOA version.
fn switch_device(dev: &Device<Context>) -> Result<u16> {
    let h = dev.open().context("açılamadı")?;
    let mut v = [0u8; 2];
    let n = h.read_control(0xC0, REQ_GET_PROTOCOL, 0, 0, &mut v, CONTROL_TIMEOUT).context("ACCESSORY_GET_PROTOCOL")?;
    let version = u16::from_le_bytes(v);
    if n < 2 || version < 1 {
        bail!("AOA desteklenmiyor (sürüm {version})");
    }
    for (i, s) in ACCESSORY_STRINGS.iter().enumerate() {
        let mut z = s.as_bytes().to_vec();
        z.push(0);
        h.write_control(0x40, REQ_SEND_STRING, 0, i as u16, &z, CONTROL_TIMEOUT)
            .with_context(|| format!("ACCESSORY_SEND_STRING {i}"))?;
    }
    // The device may drop off the bus before the status stage completes.
    if let Err(e) = h.write_control(0x40, REQ_START, 0, 0, &[], CONTROL_TIMEOUT) {
        if !matches!(e, rusb::Error::NoDevice | rusb::Error::Io | rusb::Error::Pipe) {
            return Err(anyhow::Error::from(e).context("ACCESSORY_START"));
        }
    }
    Ok(version)
}

// ------------------------------------------------------------------------------------------
// The accessory pipe (WinUSB on the accessory interface only)
// ------------------------------------------------------------------------------------------

/// One bulk IN transfer at most this long; keeps `shutdown` and read timeouts responsive.
const TRANSFER_SLICE_MS: u32 = 200;
/// A bulk OUT transfer that does not finish in this long fails (the app stopped reading).
/// OUT transfers are never cut into timed slices: a cancelled OUT transfer may report fewer
/// bytes than really went out, and a resent byte breaks the packet framing for good.
const WRITE_STALL_MS: u32 = 5000;
/// Bulk IN buffer: a multiple of every max packet size (no overflow), = f_accessory's 16 KiB.
const READ_CHUNK: usize = 16 * 1024;
/// Largest single bulk OUT transfer.
const WRITE_CHUNK: usize = 256 * 1024;

struct WinUsbPipe {
    file: HANDLE,
    iface: WINUSB_INTERFACE_HANDLE,
    ep_in: u8,
    ep_out: u8,
    max_packet: usize,
    closed: AtomicBool,
}

// WinUSB allows concurrent transfers on different pipes of one interface handle.
unsafe impl Send for WinUsbPipe {}
unsafe impl Sync for WinUsbPipe {}

impl Drop for WinUsbPipe {
    fn drop(&mut self) {
        unsafe {
            if !self.iface.0.is_null() {
                let _ = WinUsb_Free(self.iface);
            }
            let _ = CloseHandle(self.file);
        }
    }
}

enum Xfer {
    Done(usize),
    /// Timed out; some bytes may have moved.
    Timeout(usize),
}

fn is_code(e: &windows::core::Error, code: windows::Win32::Foundation::WIN32_ERROR) -> bool {
    e.code() == code.to_hresult()
}

fn usb_io_error(e: windows::core::Error) -> io::Error {
    let gone = [ERROR_GEN_FAILURE, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND, ERROR_BAD_COMMAND, ERROR_NO_SUCH_DEVICE];
    if gone.iter().any(|&c| is_code(&e, c)) {
        io::Error::new(io::ErrorKind::UnexpectedEof, format!("USB cihazı çıkarıldı ({})", e.message()))
    } else {
        io::Error::new(io::ErrorKind::ConnectionReset, format!("USB bulk hatası: {}", e.message()))
    }
}

/// Manual-reset event, closed on drop.
struct Event(HANDLE);

impl Event {
    fn new() -> io::Result<Self> {
        unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map(Self).map_err(io::Error::other)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl WinUsbPipe {
    fn open(path: &[u16]) -> Result<Self> {
        unsafe {
            let file = CreateFileW(
                PCWSTR(path.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                None,
            )
            .map_err(|e| {
                if is_code(&e, ERROR_ACCESS_DENIED) {
                    anyhow::anyhow!("aksesuar arayüzü başka bir işlemde açık (eski bir cabledeck-host?)")
                } else {
                    anyhow::Error::from(e).context("aksesuar açılamadı (cabledeck-aoa.inf / WinUSB kurulu mu?)")
                }
            })?;
            let mut pipe = Self {
                file,
                iface: WINUSB_INTERFACE_HANDLE(std::ptr::null_mut()),
                ep_in: 0,
                ep_out: 0,
                max_packet: 64,
                closed: AtomicBool::new(false),
            };
            WinUsb_Initialize(file, &mut pipe.iface).context("WinUsb_Initialize")?;
            let mut desc: USB_INTERFACE_DESCRIPTOR = std::mem::zeroed();
            WinUsb_QueryInterfaceSettings(pipe.iface, 0, &mut desc).context("WinUsb_QueryInterfaceSettings")?;
            for i in 0..desc.bNumEndpoints {
                let mut info: WINUSB_PIPE_INFORMATION = std::mem::zeroed();
                WinUsb_QueryPipe(pipe.iface, 0, i, &mut info).context("WinUsb_QueryPipe")?;
                if info.PipeType != UsbdPipeTypeBulk {
                    continue;
                }
                if info.PipeId & 0x80 != 0 {
                    if pipe.ep_in == 0 {
                        pipe.ep_in = info.PipeId;
                    }
                } else if pipe.ep_out == 0 {
                    pipe.ep_out = info.PipeId;
                    pipe.max_packet = (info.MaximumPacketSize as usize).max(64);
                }
            }
            if pipe.ep_in == 0 || pipe.ep_out == 0 {
                bail!("aksesuar arayüzünde bulk uç noktaları yok");
            }
            log::debug!(
                "AOA2 arayüz {}: IN 0x{:02X}, OUT 0x{:02X}, paket {}",
                desc.bInterfaceNumber,
                pipe.ep_in,
                pipe.ep_out,
                pipe.max_packet
            );
            Ok(pipe)
        }
    }

    /// One bulk transfer, overlapped so it can be cut off at `timeout_ms` without losing the
    /// count of bytes that did move (the packet stream must never lose its framing).
    fn bulk(&self, ep: u8, buf: *mut u8, len: usize, timeout_ms: u32) -> io::Result<Xfer> {
        let event = Event::new()?;
        let mut ov = OVERLAPPED { hEvent: event.0, ..Default::default() };
        let mut n = 0u32;
        let started = unsafe {
            let slice = std::slice::from_raw_parts_mut(buf, len);
            if ep & 0x80 != 0 {
                WinUsb_ReadPipe(self.iface, ep, Some(slice), Some(&mut n), Some(&ov))
            } else {
                WinUsb_WritePipe(self.iface, ep, slice, Some(&mut n), Some(&ov))
            }
        };
        if let Err(e) = started {
            if !is_code(&e, ERROR_IO_PENDING) {
                return Err(usb_io_error(e));
            }
        }
        // `ov` lives on this stack frame: the transfer always completes before returning.
        let mut timed_out = false;
        if unsafe { WaitForSingleObject(event.0, timeout_ms) } == WAIT_TIMEOUT {
            timed_out = true;
            unsafe {
                let _ = CancelIoEx(self.file, Some(&mut ov));
            }
        }
        match unsafe { WinUsb_GetOverlappedResult(self.iface, &ov, &mut n, true) } {
            Ok(()) => Ok(Xfer::Done(n as usize)),
            Err(e) if timed_out || is_code(&e, ERROR_OPERATION_ABORTED) || is_code(&e, ERROR_SEM_TIMEOUT) => {
                Ok(Xfer::Timeout(n as usize))
            }
            Err(e) => Err(usb_io_error(e)),
        }
    }

    fn closed_err(&self) -> io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            Err(io::Error::new(io::ErrorKind::ConnectionAborted, "bağlantı kapatıldı"))
        } else {
            Ok(())
        }
    }
}

pub struct UsbLink {
    pipe: Arc<WinUsbPipe>,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    /// Read timeout in ms; 0 = none.
    timeout_ms: AtomicU64,
}

impl UsbLink {
    fn open(path: &[u16]) -> Result<Self> {
        Ok(Self::from_pipe(Arc::new(WinUsbPipe::open(path)?)))
    }

    fn from_pipe(pipe: Arc<WinUsbPipe>) -> Self {
        Self { pipe, buf: Vec::new(), pos: 0, len: 0, timeout_ms: AtomicU64::new(0) }
    }
}

impl Read for UsbLink {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos == self.len {
            if self.buf.len() != READ_CHUNK {
                self.buf = vec![0; READ_CHUNK];
            }
            let limit = self.timeout_ms.load(Ordering::Relaxed);
            let start = Instant::now();
            loop {
                self.pipe.closed_err()?;
                let n = match self.pipe.bulk(self.pipe.ep_in, self.buf.as_mut_ptr(), READ_CHUNK, TRANSFER_SLICE_MS).inspect_err(|e| {
                    if !self.pipe.closed.load(Ordering::Acquire) {
                        crate::telemetry::usb_read_error(format!("bulk IN: {e}"));
                    }
                })? {
                    Xfer::Done(n) | Xfer::Timeout(n) => n,
                };
                if n > 0 {
                    self.pos = 0;
                    self.len = n;
                    break;
                }
                if limit > 0 && start.elapsed() >= Duration::from_millis(limit) {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "USB okuma zaman aşımı"));
                }
            }
        }
        let n = out.len().min(self.len - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Write for UsbLink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let mut want = data.len().min(WRITE_CHUNK);
        // Every transfer must end in a short packet: f_accessory completes the app's read() on
        // one, and a zero-length packet instead would make that read() return 0, which Java
        // reads as end of stream (the app would drop the session). So a transfer that would end
        // on a packet boundary leaves its last byte to the next write.
        if want.is_multiple_of(self.pipe.max_packet) && want > 1 {
            want -= 1;
        }
        self.pipe.closed_err()?;
        // WinUSB only reads from the buffer of an OUT transfer.
        match self.pipe.bulk(self.pipe.ep_out, data.as_ptr() as *mut u8, want, WRITE_STALL_MS) {
            Ok(Xfer::Done(n)) => Ok(n),
            Ok(Xfer::Timeout(_)) => {
                crate::telemetry::with(|t| t.usb_write_timeouts += 1);
                crate::telemetry::usb_write_error(format!("bulk OUT: {WRITE_STALL_MS} ms zaman aşımı (cihaz okumuyor / stall)"));
                Err(io::Error::new(io::ErrorKind::TimedOut, "cihaz USB verisini okumuyor"))
            }
            Err(e) => {
                crate::telemetry::usb_write_error(format!("bulk OUT: {e}"));
                Err(e)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Link for UsbLink {
    fn try_clone_link(&self) -> io::Result<Box<dyn Link>> {
        Ok(Box::new(UsbLink::from_pipe(self.pipe.clone())))
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.timeout_ms.store(timeout.map_or(0, |t| (t.as_millis() as u64).max(1)), Ordering::Relaxed);
        Ok(())
    }

    fn shutdown(&self) {
        self.pipe.closed.store(true, Ordering::Release);
    }

    fn kind(&self) -> &'static str {
        "aoa"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_from_interface_path() {
        assert_eq!(pid_of(r"\\?\USB#VID_18D1&PID_2D01&MI_00#7&1a2b"), Some(0x2D01));
        assert_eq!(pid_of(r"\\?\usb#vid_18d1&pid_2d00#0123"), Some(0x2D00));
        assert_eq!(pid_of("nothing"), None);
    }

    #[test]
    fn accessory_ids_and_strings() {
        assert!(is_accessory(0x18D1, 0x2D00));
        assert!(is_accessory(0x18D1, 0x2D01));
        assert!(!is_accessory(0x18D1, 0x4EE1)); // Pixel MTP
        assert!(!is_accessory(0x04E8, 0x2D00));
        assert_eq!(ACCESSORY_STRINGS[0], "CableDeck");
        assert_eq!(ACCESSORY_STRINGS[1], "CableDeck");
        assert_eq!(ACCESSORY_STRINGS[3], "1.1.0");
        assert_eq!(ACCESSORY_STRINGS[4], "https://github.com/halilmeseee/cabledeck");
        assert!(ACCESSORY_STRINGS.iter().all(|s| !s.contains('\0')));
    }

    #[test]
    fn interface_list_keeps_accessories_only() {
        let entries = [
            r"\\?\USB#VID_18D1&PID_2D01&MI_00#7&1a2b3c&0&0000#{5c4e6b0a-3d7f-4a2e-9b61-0c0a1d2e3f40}",
            r"\\?\USB#VID_04E8&PID_6860&MI_03#6&2c4d6e8f&0&0003#{5c4e6b0a-3d7f-4a2e-9b61-0c0a1d2e3f40}",
            r"\\?\USB#VID_18D1&PID_2D00#0123456789AB#{5c4e6b0a-3d7f-4a2e-9b61-0c0a1d2e3f40}",
        ];
        let mut list: Vec<u16> = Vec::new();
        for e in entries {
            list.extend(e.encode_utf16());
            list.push(0);
        }
        list.push(0);
        let paths = accessory_paths_in(&list);
        assert_eq!(paths.len(), 2);
        assert_eq!(path_str(&paths[0]), entries[0]);
        assert_eq!(path_str(&paths[1]), entries[2]);
        assert!(paths.iter().all(|p| p.last() == Some(&0)));
        assert!(accessory_paths_in(&[0, 0]).is_empty());
    }
}
