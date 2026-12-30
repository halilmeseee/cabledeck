//! INPUT (`0x04`) packets → Windows synthetic pointer devices (PT_PEN, PT_TOUCH).
//!
//! The tablet sends normalized pen samples and touch frames (`cabledeck_protocol::input`). They are
//! mapped onto the streamed monitor's desktop rectangle and injected with
//! `InjectSyntheticPointerInput` (Windows 10 1809+). Pen pressure (0..1024) and tilt reach apps
//! through the regular pointer / Windows Ink stack, so drawing apps see a pressure digitizer.
//!
//! `ptPixelLocation` is relative to the top-left corner of the *virtual screen*
//! (`SM_XVIRTUALSCREEN`, `SM_YVIRTUALSCREEN`), not a screen coordinate: with a monitor left of or
//! above the primary the virtual screen starts at negative coordinates, and a screen coordinate
//! would be negative and get clamped onto the wrong place. [`to_injection_space`] shifts every
//! point; `CABLEDECK_POINTER_SPACE=screen` turns the shift off (diagnosis only).
//!
//! No administrator rights are needed. UIPI still blocks injection into elevated windows; such
//! failures are logged (rate limited) and the stream keeps running.

use std::time::{Duration, Instant};

use cabledeck_protocol::input::{
    InputEvent, PenSample, TouchContact, MAX_CONTACTS, PEN_BARREL, PEN_CONTACT, PEN_ERASER, PEN_IN_RANGE, TOUCH_CANCELED,
    TOUCH_CONTACT,
};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT,
    POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::Pointer::{
    InjectSyntheticPointerInput, POINTER_FLAGS, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN, POINTER_FLAG_FIRSTBUTTON,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_PRIMARY, POINTER_FLAG_SECONDBUTTON, POINTER_FLAG_UP,
    POINTER_FLAG_UPDATE, POINTER_INFO, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN,
    PT_TOUCH, TOUCH_MASK_CONTACTAREA, TOUCH_MASK_PRESSURE,
};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::{display, telemetry, Options};

/// Windows pen pressure range.
const PEN_PRESSURE_MAX: u32 = 1024;
/// Re-read the monitor rectangle at most this often (mode / layout changes).
const RECT_REFRESH: Duration = Duration::from_secs(1);
/// Half-size of the reported finger contact area, in pixels.
const CONTACT_HALF: i32 = 4;
/// Input activity summary in the log at most this often (what arrived, where it went).
const STATS_EVERY: Duration = Duration::from_secs(5);

/// Counters for the periodic input summary.
#[derive(Default)]
struct Stats {
    pen: u32,
    touch: u32,
    injected: u32,
    dropped_no_rect: u32,
    last_raw: (u16, u16),
    last_px: (i32, i32),
    since: Option<Instant>,
}

const fn f(flags: &[POINTER_FLAGS]) -> u32 {
    let mut v = 0;
    let mut i = 0;
    while i < flags.len() {
        v |= flags[i].0;
        i += 1;
    }
    v
}
const PEN_HOVER: u32 = f(&[POINTER_FLAG_INRANGE, POINTER_FLAG_UPDATE, POINTER_FLAG_PRIMARY]);
const PEN_DOWN: u32 =
    f(&[POINTER_FLAG_INRANGE, POINTER_FLAG_INCONTACT, POINTER_FLAG_DOWN, POINTER_FLAG_FIRSTBUTTON, POINTER_FLAG_PRIMARY]);
const PEN_DRAG: u32 =
    f(&[POINTER_FLAG_INRANGE, POINTER_FLAG_INCONTACT, POINTER_FLAG_UPDATE, POINTER_FLAG_FIRSTBUTTON, POINTER_FLAG_PRIMARY]);
const PEN_UP_IN_RANGE: u32 = f(&[POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_PRIMARY]);
/// Out of range: an update without INRANGE.
const PEN_LEAVE: u32 = POINTER_FLAG_UPDATE.0;
const TOUCH_DOWN: u32 = f(&[POINTER_FLAG_INRANGE, POINTER_FLAG_INCONTACT, POINTER_FLAG_DOWN]);
const TOUCH_MOVE: u32 = f(&[POINTER_FLAG_INRANGE, POINTER_FLAG_INCONTACT, POINTER_FLAG_UPDATE]);
const TOUCH_UP: u32 = POINTER_FLAG_UP.0;

/// One pen frame for Windows: pointer flags, pen flags, normalized sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenFrame {
    pub pointer_flags: u32,
    pub pen_flags: u32,
    pub sample: PenSample,
}

/// Turns pen samples (state bits) into the DOWN / UPDATE / UP pointer-flag sequence.
#[derive(Debug, Default)]
pub struct PenTracker {
    in_range: bool,
    contact: bool,
}

impl PenTracker {
    /// Returns up to two frames (lift and leave range in one sample → UP, then LEAVE).
    pub fn feed(&mut self, s: PenSample) -> ([Option<PenFrame>; 2], usize) {
        let contact = s.state & PEN_CONTACT != 0;
        let in_range = contact || s.state & PEN_IN_RANGE != 0;
        let eraser = s.state & PEN_ERASER != 0;
        let barrel = s.state & PEN_BARREL != 0;
        let mut pen_flags = 0;
        if eraser {
            pen_flags |= PEN_FLAG_INVERTED | if contact { PEN_FLAG_ERASER } else { 0 };
        }
        if barrel {
            pen_flags |= PEN_FLAG_BARREL;
        }
        let extra = if barrel { POINTER_FLAG_SECONDBUTTON.0 } else { 0 };
        let mut out = [None, None];
        let mut n = 0;
        let mut push = |pointer_flags: u32| {
            out[n] = Some(PenFrame { pointer_flags, pen_flags, sample: s });
            n += 1;
        };
        match (self.contact, contact) {
            (false, true) => push(PEN_DOWN | extra),
            (true, true) => push(PEN_DRAG | extra),
            (true, false) => {
                push(PEN_UP_IN_RANGE);
                if !in_range {
                    push(PEN_LEAVE);
                }
            }
            (false, false) if in_range => push(PEN_HOVER | extra),
            (false, false) if self.in_range => push(PEN_LEAVE),
            (false, false) => {}
        }
        self.contact = contact;
        self.in_range = in_range;
        (out, n)
    }

    /// Frames that end whatever is in progress (session end).
    pub fn release(&mut self) -> Option<PenSample> {
        (self.in_range || self.contact).then(|| PenSample { state: 0, ..Default::default() })
    }
}

/// One touch contact for Windows: slot (synthetic pointer id), pointer flags, normalized contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TouchFrame {
    pub slot: u32,
    pub pointer_flags: u32,
    pub contact: TouchContact,
}

/// Maps client contact ids to synthetic slots and derives DOWN / UPDATE / UP per contact.
#[derive(Debug, Default)]
pub struct TouchTracker {
    /// Client id per slot.
    slots: [Option<u8>; MAX_CONTACTS],
    /// Last known contact per slot (for UP of contacts the client forgot to report).
    last: [TouchContact; MAX_CONTACTS],
    primary: Option<usize>,
}

impl TouchTracker {
    /// Fills `out` and returns how many frames to inject (0 = nothing to do).
    pub fn feed(&mut self, contacts: &[TouchContact], out: &mut [TouchFrame; MAX_CONTACTS]) -> usize {
        let mut n = 0;
        let mut seen = [false; MAX_CONTACTS];
        for c in contacts {
            let existing = self.slots.iter().position(|s| *s == Some(c.id));
            if c.state & TOUCH_CONTACT != 0 && c.state & TOUCH_CANCELED == 0 {
                let (slot, flags) = match existing {
                    Some(slot) => (slot, TOUCH_MOVE),
                    None => match self.slots.iter().position(Option::is_none) {
                        Some(slot) => {
                            self.slots[slot] = Some(c.id);
                            if self.primary.is_none() {
                                self.primary = Some(slot);
                            }
                            (slot, TOUCH_DOWN)
                        }
                        None => continue, // more fingers than slots
                    },
                };
                seen[slot] = true;
                self.last[slot] = *c;
                out[n] = TouchFrame { slot: slot as u32, pointer_flags: flags | self.primary_flag(slot), contact: *c };
                n += 1;
            } else if let Some(slot) = existing {
                let cancel = if c.state & TOUCH_CANCELED != 0 { POINTER_FLAG_CANCELED.0 } else { 0 };
                seen[slot] = true;
                out[n] = TouchFrame { slot: slot as u32, pointer_flags: TOUCH_UP | cancel | self.primary_flag(slot), contact: *c };
                n += 1;
                self.free(slot);
            }
        }
        // Contacts the client stopped reporting are lifted.
        for slot in 0..MAX_CONTACTS {
            if self.slots[slot].is_some() && !seen[slot] && n < MAX_CONTACTS {
                out[n] = TouchFrame { slot: slot as u32, pointer_flags: TOUCH_UP | self.primary_flag(slot), contact: self.last[slot] };
                n += 1;
                self.free(slot);
            }
        }
        n
    }

    fn primary_flag(&self, slot: usize) -> u32 {
        if self.primary == Some(slot) { POINTER_FLAG_PRIMARY.0 } else { 0 }
    }

    fn free(&mut self, slot: usize) {
        self.slots[slot] = None;
        if self.primary == Some(slot) {
            self.primary = None;
        }
    }
}

/// Virtual screen in physical pixels (the host is per-monitor DPI aware): (left, top, width, height).
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// Origin subtracted from screen coordinates before injection: the virtual screen's top-left,
/// or (0, 0) with `CABLEDECK_POINTER_SPACE=screen`.
fn injection_origin() -> (i32, i32) {
    if std::env::var("CABLEDECK_POINTER_SPACE").is_ok_and(|v| v.eq_ignore_ascii_case("screen")) {
        return (0, 0);
    }
    let (x, y, _, _) = virtual_screen();
    (x, y)
}

/// Screen coordinate → `ptPixelLocation` (relative to the virtual screen's top-left).
pub fn to_injection_space(pt: POINT, origin: (i32, i32)) -> POINT {
    POINT { x: pt.x - origin.0, y: pt.y - origin.1 }
}

/// Maps 0..65535 onto `origin .. origin + size - 1`.
pub fn to_pixel(v: u16, origin: i32, size: u32) -> i32 {
    origin + ((v as u64 * size.saturating_sub(1) as u64 + 32767) / 65535) as i32
}

struct Device(HSYNTHETICPOINTERDEVICE);
impl Drop for Device {
    fn drop(&mut self) {
        unsafe { DestroySyntheticPointerDevice(self.0) }
    }
}

/// The devices are created on the first INPUT packet, not when the session starts.
pub const EAGER: bool = false;

/// INPUT kinds beyond pen and touch, for `config.input`: none on Windows.
pub fn extra_kinds(_opts: &Options) -> Vec<String> {
    Vec::new()
}

/// Lazily created synthetic devices for one streaming session.
pub struct Injector {
    gdi: String,
    rect: Option<(i32, i32, u32, u32)>,
    /// Virtual-screen origin, refreshed with `rect`.
    origin: (i32, i32),
    rect_at: Option<Instant>,
    pen: Option<Device>,
    touch: Option<Device>,
    pen_disabled: bool,
    touch_disabled: bool,
    pen_tracker: PenTracker,
    touch_tracker: TouchTracker,
    touch_frames: [TouchFrame; MAX_CONTACTS],
    infos: [POINTER_TYPE_INFO; MAX_CONTACTS],
    failures: u32,
    last_failure_log: Option<Instant>,
    stats: Stats,
    /// Frames InjectSyntheticPointerInput rejected went out as an absolute mouse (SendInput).
    mouse_fallback: bool,
    mouse_down: bool,
}

impl Injector {
    /// `opts.pen` / `opts.touch` false: that input kind is ignored (GUI toggles, `--no-pen`, `--no-touch`).
    pub fn new(gdi: String, opts: &Options) -> Self {
        Self {
            gdi,
            rect: None,
            origin: (0, 0),
            rect_at: None,
            pen: None,
            touch: None,
            pen_disabled: !opts.pen,
            touch_disabled: !opts.touch,
            pen_tracker: PenTracker::default(),
            touch_tracker: TouchTracker::default(),
            touch_frames: [TouchFrame::default(); MAX_CONTACTS],
            infos: [POINTER_TYPE_INFO::default(); MAX_CONTACTS],
            failures: 0,
            last_failure_log: None,
            stats: Stats::default(),
            mouse_fallback: false,
            mouse_down: false,
        }
    }

    /// Absolute mouse move (+ left button on contact changes) over the whole virtual desktop.
    fn mouse(&mut self, pt: POINT, contact: bool) {
        let (vx, vy, vw, vh) = virtual_screen();
        let (vw, vh) = (vw.max(2), vh.max(2));
        let nx = ((pt.x - vx) as i64 * 65535 / (vw - 1) as i64) as i32;
        let ny = ((pt.y - vy) as i64 * 65535 / (vh - 1) as i64) as i32;
        let mut flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        if contact && !self.mouse_down {
            flags |= MOUSEEVENTF_LEFTDOWN;
            self.mouse_down = true;
        } else if !contact && self.mouse_down {
            flags |= MOUSEEVENTF_LEFTUP;
            self.mouse_down = false;
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: nx, dy: ny, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        };
        self.mouse_fallback = true;
        self.stats.last_px = (pt.x, pt.y);
        let ok = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) } == 1;
        if !ok {
            self.failures += 1;
        }
        telemetry::with(|t| {
            t.sendinput_frames += 1;
            t.last_px = Some((pt.x, pt.y));
            if !ok {
                t.inject_failures += 1;
            }
        });
    }

    fn log_stats(&mut self) {
        let since = *self.stats.since.get_or_insert_with(Instant::now);
        if since.elapsed() < STATS_EVERY {
            return;
        }
        let st = &self.stats;
        log::info!(
            "Girdi: {} kalem, {} dokunmatik paketi; {} enjekte ({}), {} hata, {} ekran alanı yok; son ham ({}, {}) → piksel ({}, {}), alan {:?} ({}), sanal ekran başlangıcı {:?}",
            st.pen,
            st.touch,
            st.injected,
            if self.mouse_fallback { "sentetik pointer, reddedilenler SendInput ile" } else { "sentetik pointer" },
            self.failures,
            st.dropped_no_rect,
            st.last_raw.0,
            st.last_raw.1,
            st.last_px.0,
            st.last_px.1,
            self.rect,
            self.gdi,
            self.origin
        );
        self.stats = Stats { since: Some(Instant::now()), ..Stats::default() };
        self.mouse_fallback = false;
    }

    /// Handles one INPUT payload. Malformed payloads are ignored.
    pub fn handle(&mut self, payload: &[u8]) {
        match InputEvent::decode(payload) {
            Some(InputEvent::Pen(s)) => {
                self.stats.pen += 1;
                self.stats.last_raw = (s.x, s.y);
                telemetry::with(|t| {
                    t.pen_packets += 1;
                    t.last_raw = Some((s.x, s.y));
                    t.last_input = Some(Instant::now());
                });
                self.pen_sample(s);
            }
            Some(InputEvent::Touch { count, contacts }) => {
                self.stats.touch += 1;
                let first = contacts[..count].first().map(|c| (c.x, c.y));
                if let Some(raw) = first {
                    self.stats.last_raw = raw;
                }
                telemetry::with(|t| {
                    t.touch_packets += 1;
                    t.last_raw = first.or(t.last_raw);
                    t.last_input = Some(Instant::now());
                });
                self.touch_frame(&contacts[..count]);
            }
            Some(InputEvent::Mouse(_) | InputEvent::Key { .. }) => {} // never advertised (extra_kinds)
            None => log::debug!("bilinmeyen/bozuk INPUT paketi ({} bayt) yok sayıldı", payload.len()),
        }
        self.log_stats();
    }

    fn rect(&mut self) -> Option<(i32, i32, u32, u32)> {
        if self.rect_at.is_none_or(|t| t.elapsed() >= RECT_REFRESH) {
            self.rect = display::desktop_rect(&self.gdi);
            self.origin = injection_origin();
            self.rect_at = Some(Instant::now());
            let (origin, pen_off, touch_off) = (self.origin, self.pen_disabled, self.touch_disabled);
            telemetry::with(|t| {
                t.virtual_origin = origin;
                t.pen_disabled = pen_off;
                t.touch_disabled = touch_off;
            });
        }
        self.rect
    }

    fn device(slot: &mut Option<Device>, disabled: &mut bool, kind: &str, create: impl FnOnce() -> windows::core::Result<HSYNTHETICPOINTERDEVICE>) -> Option<HSYNTHETICPOINTERDEVICE> {
        if slot.is_none() && !*disabled {
            match create() {
                Ok(h) => {
                    log::info!("Girdi: sanal {kind} aygıtı oluşturuldu");
                    *slot = Some(Device(h));
                }
                Err(e) => {
                    log::warn!("Girdi: sanal {kind} aygıtı oluşturulamadı ({e}); {kind} girdisi devre dışı (Windows 10 1809+ gerekir)");
                    *disabled = true;
                }
            }
        }
        slot.as_ref().map(|d| d.0)
    }

    fn pen_sample(&mut self, s: PenSample) {
        let Some(dev) = Self::device(&mut self.pen, &mut self.pen_disabled, "kalem", || unsafe {
            CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT)
        }) else {
            return;
        };
        let Some(rect) = self.rect() else {
            self.stats.dropped_no_rect += 1;
            return;
        };
        let (frames, n) = self.pen_tracker.feed(s);
        for frame in frames.iter().take(n).flatten() {
            let pt = POINT { x: to_pixel(frame.sample.x, rect.0, rect.2), y: to_pixel(frame.sample.y, rect.1, rect.3) };
            log::debug!(
                "Girdi kalem: ham ({}, {}) → ekran ({}, {}) → ptPixelLocation {:?}",
                frame.sample.x,
                frame.sample.y,
                pt.x,
                pt.y,
                to_injection_space(pt, self.origin)
            );
            self.infos[0] = pen_info(frame, rect, self.origin);
            let pressure = unsafe { self.infos[0].Anonymous.penInfo.pressure };
            telemetry::with(|t| t.last_pressure = pressure);
            if !self.inject(dev, 1) {
                // Only an API failure falls back: Windows hides / does not move the system cursor
                // for synthetic pen input, so the cursor says nothing about where it landed.
                self.mouse(pt, frame.pointer_flags & POINTER_FLAG_INCONTACT.0 != 0);
            }
        }
    }

    fn touch_frame(&mut self, contacts: &[TouchContact]) {
        let Some(dev) = Self::device(&mut self.touch, &mut self.touch_disabled, "dokunmatik", || unsafe {
            CreateSyntheticPointerDevice(PT_TOUCH, MAX_CONTACTS as u32, POINTER_FEEDBACK_DEFAULT)
        }) else {
            return;
        };
        let Some(rect) = self.rect() else {
            self.stats.dropped_no_rect += 1;
            return;
        };
        let n = self.touch_tracker.feed(contacts, &mut self.touch_frames);
        if n == 0 {
            return;
        }
        let c = self.touch_frames[0].contact;
        let pt = POINT { x: to_pixel(c.x, rect.0, rect.2), y: to_pixel(c.y, rect.1, rect.3) };
        log::debug!(
            "Girdi dokunmatik: ham ({}, {}) → ekran ({}, {}) → ptPixelLocation {:?}, {n} temas",
            c.x,
            c.y,
            pt.x,
            pt.y,
            to_injection_space(pt, self.origin)
        );
        for i in 0..n {
            self.infos[i] = touch_info(&self.touch_frames[i], rect, self.origin);
        }
        if !self.inject(dev, n) {
            // API failure only: the first contact drives the mouse (extra fingers have no mouse
            // equivalent).
            let contact = self.touch_frames[0].pointer_flags & POINTER_FLAG_INCONTACT.0 != 0;
            self.mouse(pt, contact);
        }
    }

    fn inject(&mut self, dev: HSYNTHETICPOINTERDEVICE, n: usize) -> bool {
        let pt = unsafe {
            match self.infos[0].r#type {
                PT_PEN => self.infos[0].Anonymous.penInfo.pointerInfo.ptPixelLocation,
                _ => self.infos[0].Anonymous.touchInfo.pointerInfo.ptPixelLocation,
            }
        };
        // Back to screen coordinates for the log / diag (pt is virtual-screen relative).
        let screen = (pt.x + self.origin.0, pt.y + self.origin.1);
        self.stats.last_px = screen;
        self.stats.injected += 1;
        let result = unsafe { InjectSyntheticPointerInput(dev, &self.infos[..n]) };
        let failed = result.is_err();
        telemetry::with(|t| {
            t.injected += 1;
            t.last_px = Some(screen);
            t.last_inject_pt = Some((pt.x, pt.y));
            if failed {
                t.inject_failures += 1;
            }
        });
        if let Err(e) = result {
            self.failures += 1;
            if self.last_failure_log.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
                log::warn!(
                    "Girdi enjekte edilemedi ({e}); {} hata. Yönetici olarak çalışan pencerelere girdi gitmez (UIPI)",
                    self.failures
                );
                self.last_failure_log = Some(Instant::now());
            }
            return false;
        }
        true
    }
}

impl Drop for Injector {
    /// Lifts the pen and every finger so nothing stays "pressed" after a disconnect.
    fn drop(&mut self) {
        if self.pen.is_some() {
            if let Some(s) = self.pen_tracker.release() {
                self.pen_sample(s);
            }
        }
        if self.touch.is_some() {
            self.touch_frame(&[]);
        }
        if self.mouse_down {
            self.mouse(POINT { x: self.stats.last_px.0, y: self.stats.last_px.1 }, false);
        }
    }
}

/// `--self-test`: creates and removes both synthetic devices and checks the monitor mapping.
/// Injects nothing, so the user's pointer is not moved and nothing is clicked.
pub fn self_test(gdi: &str) -> anyhow::Result<String> {
    let rect = display::desktop_rect(gdi).ok_or_else(|| anyhow::anyhow!("{gdi} masaüstü dikdörtgeni okunamadı"))?;
    let pen = unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) }.map(Device);
    let touch = unsafe { CreateSyntheticPointerDevice(PT_TOUCH, MAX_CONTACTS as u32, POINTER_FEEDBACK_DEFAULT) }.map(Device);
    let state = |r: &windows::core::Result<Device>| match r {
        Ok(_) => "ok".to_string(),
        Err(e) => format!("HATA ({e})"),
    };
    let report = format!(
        "{gdi} = ({}, {}) {}x{}; PT_PEN: {}, PT_TOUCH({MAX_CONTACTS}): {}",
        rect.0,
        rect.1,
        rect.2,
        rect.3,
        state(&pen),
        state(&touch)
    );
    if pen.is_err() || touch.is_err() {
        anyhow::bail!(report);
    }
    Ok(report)
}

fn pointer_info(kind: windows::Win32::UI::WindowsAndMessaging::POINTER_INPUT_TYPE, id: u32, flags: u32, pt: POINT) -> POINTER_INFO {
    POINTER_INFO { pointerType: kind, pointerId: id, pointerFlags: POINTER_FLAGS(flags), ptPixelLocation: pt, ..Default::default() }
}

fn pen_info(frame: &PenFrame, (left, top, w, h): (i32, i32, u32, u32), origin: (i32, i32)) -> POINTER_TYPE_INFO {
    let s = frame.sample;
    let pt = to_injection_space(POINT { x: to_pixel(s.x, left, w), y: to_pixel(s.y, top, h) }, origin);
    let in_contact = frame.pointer_flags & POINTER_FLAG_INCONTACT.0 != 0;
    let pressure = if in_contact { (s.pressure as u32 * PEN_PRESSURE_MAX).div_ceil(65535).max(1) } else { 0 };
    POINTER_TYPE_INFO {
        r#type: PT_PEN,
        Anonymous: POINTER_TYPE_INFO_0 {
            penInfo: POINTER_PEN_INFO {
                pointerInfo: pointer_info(PT_PEN, 0, frame.pointer_flags, pt),
                penFlags: frame.pen_flags,
                penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
                pressure,
                rotation: 0,
                tiltX: (s.tilt_x as i32 / 100).clamp(-90, 90),
                tiltY: (s.tilt_y as i32 / 100).clamp(-90, 90),
            },
        },
    }
}

fn touch_info(frame: &TouchFrame, (left, top, w, h): (i32, i32, u32, u32), origin: (i32, i32)) -> POINTER_TYPE_INFO {
    let c = frame.contact;
    let pt = to_injection_space(POINT { x: to_pixel(c.x, left, w), y: to_pixel(c.y, top, h) }, origin);
    let area = RECT { left: pt.x - CONTACT_HALF, top: pt.y - CONTACT_HALF, right: pt.x + CONTACT_HALF, bottom: pt.y + CONTACT_HALF };
    POINTER_TYPE_INFO {
        r#type: PT_TOUCH,
        Anonymous: POINTER_TYPE_INFO_0 {
            touchInfo: POINTER_TOUCH_INFO {
                pointerInfo: pointer_info(PT_TOUCH, frame.slot, frame.pointer_flags, pt),
                touchFlags: 0,
                touchMask: TOUCH_MASK_CONTACTAREA | TOUCH_MASK_PRESSURE,
                rcContact: area,
                rcContactRaw: area,
                orientation: 0,
                pressure: (c.pressure as u32 * PEN_PRESSURE_MAX).div_ceil(65535).clamp(1, PEN_PRESSURE_MAX),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pen(state: u8) -> PenSample {
        PenSample { state, x: 100, y: 200, pressure: 30000, tilt_x: 1500, tilt_y: -500 }
    }

    fn flags(r: ([Option<PenFrame>; 2], usize)) -> Vec<u32> {
        r.0.iter().take(r.1).flatten().map(|f| f.pointer_flags).collect()
    }

    #[test]
    fn pen_hover_down_drag_up_leave() {
        let mut t = PenTracker::default();
        assert_eq!(flags(t.feed(pen(PEN_IN_RANGE))), vec![PEN_HOVER]);
        assert_eq!(flags(t.feed(pen(PEN_IN_RANGE | PEN_CONTACT))), vec![PEN_DOWN]);
        assert_eq!(flags(t.feed(pen(PEN_IN_RANGE | PEN_CONTACT))), vec![PEN_DRAG]);
        assert_eq!(flags(t.feed(pen(PEN_IN_RANGE))), vec![PEN_UP_IN_RANGE]);
        assert_eq!(flags(t.feed(pen(0))), vec![PEN_LEAVE]);
        assert!(flags(t.feed(pen(0))).is_empty(), "already out of range");
    }

    #[test]
    fn pen_lift_and_leave_in_one_sample_and_buttons() {
        let mut t = PenTracker::default();
        let r = t.feed(pen(PEN_CONTACT | PEN_BARREL | PEN_ERASER));
        let f0 = r.0[0].unwrap();
        assert_eq!(f0.pointer_flags, PEN_DOWN | POINTER_FLAG_SECONDBUTTON.0);
        assert_eq!(f0.pen_flags, PEN_FLAG_INVERTED | PEN_FLAG_ERASER | PEN_FLAG_BARREL);
        assert_eq!(flags(t.feed(pen(0))), vec![PEN_UP_IN_RANGE, PEN_LEAVE]);
        assert_eq!(t.release(), None);
    }

    fn c(id: u8, down: bool) -> TouchContact {
        TouchContact { id, state: if down { TOUCH_CONTACT } else { 0 }, x: 1, y: 2, pressure: 100 }
    }

    #[test]
    fn touch_down_move_up_with_primary_and_slots() {
        let mut t = TouchTracker::default();
        let mut out = [TouchFrame::default(); MAX_CONTACTS];
        let p = POINTER_FLAG_PRIMARY.0;

        assert_eq!(t.feed(&[c(5, true)], &mut out), 1);
        assert_eq!((out[0].slot, out[0].pointer_flags), (0, TOUCH_DOWN | p));

        assert_eq!(t.feed(&[c(5, true), c(9, true)], &mut out), 2);
        assert_eq!((out[0].slot, out[0].pointer_flags), (0, TOUCH_MOVE | p));
        assert_eq!((out[1].slot, out[1].pointer_flags), (1, TOUCH_DOWN));

        // Primary lifts; the second finger keeps its slot and does not become primary.
        assert_eq!(t.feed(&[c(5, false), c(9, true)], &mut out), 2);
        assert_eq!((out[0].slot, out[0].pointer_flags), (0, TOUCH_UP | p));
        assert_eq!((out[1].slot, out[1].pointer_flags), (1, TOUCH_MOVE));

        // A finger the client stops reporting is lifted.
        assert_eq!(t.feed(&[], &mut out), 1);
        assert_eq!((out[0].slot, out[0].pointer_flags), (1, TOUCH_UP));
        assert_eq!(t.feed(&[], &mut out), 0);
    }

    #[test]
    fn touch_cancel_and_overflow() {
        let mut t = TouchTracker::default();
        let mut out = [TouchFrame::default(); MAX_CONTACTS];
        let many: Vec<_> = (0..12).map(|i| c(i, true)).collect();
        assert_eq!(t.feed(&many, &mut out), MAX_CONTACTS, "extra fingers ignored");
        let cancel: Vec<_> = (0..12).map(|i| TouchContact { state: TOUCH_CANCELED, ..c(i, false) }).collect();
        assert_eq!(t.feed(&cancel, &mut out), MAX_CONTACTS);
        assert!(out.iter().all(|f| f.pointer_flags & POINTER_FLAG_CANCELED.0 != 0 && f.pointer_flags & TOUCH_UP != 0));
    }

    #[test]
    fn pixel_mapping_covers_the_monitor() {
        assert_eq!(to_pixel(0, 1920, 2560), 1920);
        assert_eq!(to_pixel(65535, 1920, 2560), 1920 + 2559);
        assert_eq!(to_pixel(32768, -1000, 1001), -500);
    }

    #[test]
    fn pen_info_scales_pressure_and_tilt() {
        let frame = PenFrame { pointer_flags: PEN_DRAG, pen_flags: 0, sample: pen(PEN_CONTACT) };
        let info = pen_info(&frame, (0, 0, 100, 100), (0, 0));
        let p = unsafe { info.Anonymous.penInfo };
        assert_eq!(p.pressure, (30000u32 * 1024).div_ceil(65535));
        assert_eq!((p.tiltX, p.tiltY), (15, -5));
        let hover = PenFrame { pointer_flags: PEN_HOVER, ..frame };
        assert_eq!(unsafe { pen_info(&hover, (0, 0, 100, 100), (0, 0)).Anonymous.penInfo }.pressure, 0);
    }

    /// Monitor left of the primary: rcMonitor (-2800, 0, 0, 1752), virtual screen origin
    /// (-2800, 0). The injected point must be non-negative and land on that monitor.
    #[test]
    fn monitor_left_of_primary_maps_into_virtual_screen_space() {
        let rect = (-2800, 0, 2800, 1752);
        let origin = (-2800, 0);
        let frame = PenFrame { pointer_flags: PEN_DRAG, pen_flags: 0, sample: PenSample { x: 0, y: 0, ..pen(PEN_CONTACT) } };
        let p = unsafe { pen_info(&frame, rect, origin).Anonymous.penInfo }.pointerInfo.ptPixelLocation;
        assert_eq!((p.x, p.y), (0, 0), "left edge of the left monitor = virtual screen x 0");
        let right = PenFrame { sample: PenSample { x: 65535, y: 65535, ..frame.sample }, ..frame };
        let p = unsafe { pen_info(&right, rect, origin).Anonymous.penInfo }.pointerInfo.ptPixelLocation;
        assert_eq!((p.x, p.y), (2799, 1751));
        // Raw (20878, 62879) from the field log: screen (-1908, 1680) -> virtual (892, 1680).
        let t = TouchFrame {
            slot: 0,
            pointer_flags: TOUCH_DOWN,
            contact: TouchContact { id: 1, state: TOUCH_CONTACT, x: 20878, y: 62879, pressure: 1 },
        };
        let info = unsafe { touch_info(&t, rect, origin).Anonymous.touchInfo };
        let p = info.pointerInfo.ptPixelLocation;
        assert_eq!((p.x + origin.0, p.y + origin.1), (-1908, 1680));
        assert!(p.x >= 0 && p.y >= 0);
        assert_eq!(info.rcContact.left, p.x - CONTACT_HALF, "contact area in the same space");
    }

    /// Monitor above the primary: negative top.
    #[test]
    fn monitor_above_primary_maps_into_virtual_screen_space() {
        let rect = (0, -1752, 2800, 1752);
        let frame = PenFrame { pointer_flags: PEN_DRAG, pen_flags: 0, sample: PenSample { x: 32768, y: 0, ..pen(PEN_CONTACT) } };
        let p = unsafe { pen_info(&frame, rect, (0, -1752)).Anonymous.penInfo }.pointerInfo.ptPixelLocation;
        assert_eq!((p.x, p.y), (1400, 0));
    }

    /// Monitor right of / below the primary: origin (0, 0), points unchanged; with a monitor
    /// on the left, primary points shift right by its width.
    #[test]
    fn origin_shift() {
        let p = to_injection_space(POINT { x: 2500, y: 300 }, (0, 0));
        assert_eq!((p.x, p.y), (2500, 300));
        let p = to_injection_space(POINT { x: 10, y: 20 }, (-2800, 0));
        assert_eq!((p.x, p.y), (2810, 20));
    }
}
