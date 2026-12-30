//! INPUT packets → uinput devices: a touchscreen, a pen tablet, an absolute pointer and a keyboard.
//!
//! The devices exist while a session runs. On KWin the touchscreen and the pen are assigned to the
//! streamed output over D-Bus; other compositors map them with their own settings. The pointer
//! spans the whole desktop, so its positions are placed inside the streamed output here.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use cabledeck_protocol::input::{
    InputEvent, MouseSample, PenSample, TouchContact, MAX_CONTACTS, MOUSE_BACK, MOUSE_FORWARD, MOUSE_LEFT, MOUSE_MIDDLE, MOUSE_RIGHT,
    PEN_BARREL, PEN_CONTACT, PEN_ERASER, PEN_IN_RANGE, TOUCH_CANCELED, TOUCH_CONTACT,
};

use super::monitor::Target;
use super::{kwin, outputs};
use crate::{telemetry, Options};

/// The devices are created when the session starts: the compositor needs a moment to pick them up.
pub const EAGER: bool = true;

pub const UINPUT: &str = "/dev/uinput";
/// The access rule `cabledeck-host setup` prints when it is needed.
pub const UDEV_RULE: &str = r#"KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess""#;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;
const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_RUBBER: u16 = 0x141;
const BTN_TOUCH: u16 = 0x14a;
const BTN_STYLUS: u16 = 0x14b;

const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const REL_WHEEL_HI_RES: u16 = 11;
const REL_HWHEEL_HI_RES: u16 = 12;

const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_PRESSURE: u16 = 0x18;
const ABS_TILT_X: u16 = 0x1a;
const ABS_TILT_Y: u16 = 0x1b;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;

const PROP_POINTER: u16 = 0;
const PROP_DIRECT: u16 = 1;

/// KEY_* codes the keyboard can send (everything below the button ranges).
const KEY_CODES: std::ops::RangeInclusive<u16> = 1..=248;
/// Never injected: the tablet's own power keys must not suspend the computer.
const BLOCKED_KEYS: [u16; 3] = [116, 142, 205]; // POWER, SLEEP, SUSPEND

const AXIS_MAX: i32 = 65535;
const PRESSURE_MAX: i32 = 65535;
/// libinput takes the tip as down from 5 % of the pressure range; the tablet reports contact itself,
/// so the lightest touch starts just above that.
const PRESSURE_FLOOR: i32 = PRESSURE_MAX * 55 / 1000;
/// Nominal width of the tablet (libinput insists on a size); the height follows from the aspect.
const WIDTH_MM: i32 = 260;

const RECT_REFRESH: Duration = Duration::from_secs(1);

const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503;
const UI_ABS_SETUP: libc::c_ulong = 0x401c_5504;
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_RELBIT: libc::c_ulong = 0x4004_5566;
const UI_SET_PROPBIT: libc::c_ulong = 0x4004_556e;
const SYSNAME_LEN: usize = 64;
const UI_GET_SYSNAME: libc::c_ulong = 0x8000_552c | (SYSNAME_LEN as libc::c_ulong) << 16;

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// (axis, minimum, maximum, resolution)
type Axis = (u16, i32, i32, i32);

struct Spec<'a> {
    name: &'a str,
    product: u16,
    property: Option<u16>,
    keys: &'a [u16],
    relative: &'a [u16],
    axes: &'a [Axis],
}

/// One uinput device; the kernel releases its keys and removes it when dropped.
pub struct Device {
    file: File,
    events: Vec<libc::input_event>,
}

impl Device {
    fn create(spec: &Spec) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(UINPUT)
            .with_context(|| format!("{UINPUT} açılamadı (izin için: cabledeck-host setup)"))?;
        let fd = file.as_raw_fd();
        let set = |request, value: u16| unsafe { check(libc::ioctl(fd, request, value as libc::c_int)) };
        if let Some(p) = spec.property {
            set(UI_SET_PROPBIT, p)?;
        }
        for (kind, codes, request) in [(EV_KEY, spec.keys, UI_SET_KEYBIT), (EV_REL, spec.relative, UI_SET_RELBIT)] {
            if !codes.is_empty() {
                set(UI_SET_EVBIT, kind)?;
                codes.iter().try_for_each(|&c| set(request, c))?;
            }
        }
        if !spec.axes.is_empty() {
            set(UI_SET_EVBIT, EV_ABS)?; // UI_ABS_SETUP alone leaves the axes inactive
        }
        for &(code, minimum, maximum, resolution) in spec.axes {
            let mut a: libc::uinput_abs_setup = unsafe { std::mem::zeroed() };
            a.code = code;
            a.absinfo = libc::input_absinfo { value: 0, minimum, maximum, fuzz: 0, flat: 0, resolution };
            unsafe { check(libc::ioctl(fd, UI_ABS_SETUP, &a)) }.with_context(|| format!("eksen {code}"))?;
        }
        let mut setup: libc::uinput_setup = unsafe { std::mem::zeroed() };
        setup.id = libc::input_id { bustype: 0x06, vendor: 0x1209, product: spec.product, version: 1 }; // BUS_VIRTUAL
        for (d, s) in setup.name.iter_mut().zip(spec.name.bytes().take(79)) {
            *d = s as libc::c_char;
        }
        unsafe {
            check(libc::ioctl(fd, UI_DEV_SETUP, &setup))?;
            check(libc::ioctl(fd, UI_DEV_CREATE)).context("uinput aygıtı oluşturulamadı")?;
        }
        Ok(Self { file, events: Vec::with_capacity(64) })
    }

    /// Kernel name of the event node, e.g. `event25`.
    fn event_node(&self) -> Option<String> {
        let mut name = [0u8; SYSNAME_LEN];
        unsafe { check(libc::ioctl(self.file.as_raw_fd(), UI_GET_SYSNAME, name.as_mut_ptr())) }.ok()?;
        let name = std::str::from_utf8(name.split(|&b| b == 0).next()?).ok()?;
        fs::read_dir(format!("/sys/devices/virtual/input/{name}"))
            .ok()?
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .find(|n| n.starts_with("event"))
    }

    fn put(&mut self, kind: u16, code: u16, value: i32) {
        self.events.push(libc::input_event { time: libc::timeval { tv_sec: 0, tv_usec: 0 }, type_: kind, code, value });
    }

    /// Sends the queued events as one frame, in one write.
    fn sync(&mut self) -> io::Result<()> {
        self.put(EV_SYN, 0, 0);
        let bytes = unsafe { std::slice::from_raw_parts(self.events.as_ptr().cast::<u8>(), size_of_val(self.events.as_slice())) };
        let result = self.file.write_all(bytes);
        self.events.clear();
        result
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY) };
    }
}

/// Axis units per mm, horizontally and vertically, for a screen of `size` pixels.
fn resolution(size: (u32, u32)) -> (i32, i32) {
    let height_mm = (WIDTH_MM as i64 * size.1 as i64 / size.0.max(1) as i64).max(1) as i32;
    (AXIS_MAX / WIDTH_MM, AXIS_MAX / height_mm)
}

fn touchscreen(size: (u32, u32)) -> Result<Device> {
    let (rx, ry) = resolution(size);
    Device::create(&Spec {
        name: "CableDeck Touch",
        product: 1,
        property: Some(PROP_DIRECT),
        keys: &[BTN_TOUCH],
        relative: &[],
        axes: &[
            (ABS_X, 0, AXIS_MAX, rx),
            (ABS_Y, 0, AXIS_MAX, ry),
            (ABS_MT_SLOT, 0, MAX_CONTACTS as i32 - 1, 0),
            (ABS_MT_TRACKING_ID, 0, 65535, 0),
            (ABS_MT_POSITION_X, 0, AXIS_MAX, rx),
            (ABS_MT_POSITION_Y, 0, AXIS_MAX, ry),
        ],
    })
}

fn pen(size: (u32, u32)) -> Result<Device> {
    let (rx, ry) = resolution(size);
    Device::create(&Spec {
        name: "CableDeck Pen",
        product: 2,
        property: Some(PROP_DIRECT),
        keys: &[BTN_TOOL_PEN, BTN_TOOL_RUBBER, BTN_TOUCH, BTN_STYLUS],
        relative: &[],
        axes: &[
            (ABS_X, 0, AXIS_MAX, rx),
            (ABS_Y, 0, AXIS_MAX, ry),
            (ABS_PRESSURE, 0, PRESSURE_MAX, 0),
            (ABS_TILT_X, -90, 90, 57), // units per radian
            (ABS_TILT_Y, -90, 90, 57),
        ],
    })
}

fn pointer(_: (u32, u32)) -> Result<Device> {
    Device::create(&Spec {
        name: "CableDeck Pointer",
        product: 3,
        property: Some(PROP_POINTER),
        keys: &MOUSE_BUTTONS.map(|(_, b)| b),
        relative: &[REL_WHEEL, REL_HWHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES],
        axes: &[(ABS_X, 0, AXIS_MAX, 0), (ABS_Y, 0, AXIS_MAX, 0)],
    })
}

fn keyboard(_: (u32, u32)) -> Result<Device> {
    let keys: Vec<u16> = KEY_CODES.filter(|k| !BLOCKED_KEYS.contains(k)).collect();
    Device::create(&Spec { name: "CableDeck Keyboard", product: 4, property: None, keys: &keys, relative: &[], axes: &[] })
}

/// `selftest`: every kind of device can be created.
pub fn probe() -> Result<()> {
    let size = (1920, 1080);
    drop((touchscreen(size)?, pen(size)?, pointer(size)?, keyboard(size)?));
    Ok(())
}

const MOUSE_BUTTONS: [(u8, u16); 5] = [
    (MOUSE_LEFT, BTN_LEFT),
    (MOUSE_RIGHT, BTN_RIGHT),
    (MOUSE_MIDDLE, BTN_MIDDLE),
    (MOUSE_BACK, BTN_SIDE),
    (MOUSE_FORWARD, BTN_EXTRA),
];

/// Which client finger is in which kernel slot.
#[derive(Default)]
struct Touch {
    slots: [Option<u8>; MAX_CONTACTS],
    next_id: i32,
}

/// What happens to a slot in one frame.
#[derive(Debug, PartialEq, Eq)]
enum SlotChange {
    Down(i32),
    Move,
    Up,
}

impl Touch {
    /// Calls `f(slot, change, contact)` for every contact; fingers the client no longer reports go up.
    fn feed(&mut self, contacts: &[TouchContact], mut f: impl FnMut(usize, SlotChange, TouchContact)) {
        let down = |c: &TouchContact| c.state & TOUCH_CONTACT != 0 && c.state & TOUCH_CANCELED == 0;
        for slot in 0..MAX_CONTACTS {
            let Some(id) = self.slots[slot] else { continue };
            if !contacts.iter().any(|c| c.id == id && down(c)) {
                self.slots[slot] = None;
                f(slot, SlotChange::Up, TouchContact::default());
            }
        }
        for c in contacts.iter().filter(|c| down(c)) {
            if let Some(slot) = self.slots.iter().position(|s| *s == Some(c.id)) {
                f(slot, SlotChange::Move, *c);
            } else if let Some(slot) = self.slots.iter().position(Option::is_none) {
                self.slots[slot] = Some(c.id);
                self.next_id = (self.next_id + 1) & 0xFFFF;
                f(slot, SlotChange::Down(self.next_id), *c);
            }
        }
    }

    fn count(&self) -> usize {
        self.slots.iter().flatten().count()
    }
}

/// Position on the whole desktop (0..=AXIS_MAX) of a position inside `output`.
fn to_desktop(v: u16, (start, end): (i32, i32), (desktop_start, desktop_end): (i32, i32)) -> i32 {
    let px = start as f64 + v as f64 / AXIS_MAX as f64 * (end - start - 1) as f64;
    let span = (desktop_end - desktop_start).max(1) as f64;
    ((px + 0.5 - desktop_start as f64) / span * AXIS_MAX as f64).round() as i32
}

type Rect = (i32, i32, i32, i32);

pub struct Injector {
    target: Target,
    touch: Option<Device>,
    pen: Option<Device>,
    mouse: Option<Device>,
    keyboard: Option<Device>,
    fingers: Touch,
    pen_tool: Option<u16>,
    buttons: u8,
    /// Wheel movement below one notch, for clients of the coarse wheel events (vertical, horizontal).
    wheel: [i32; 2],
    /// (streamed output, whole desktop), and when it was read.
    area: Option<(Rect, Rect)>,
    area_read: Option<Instant>,
}

/// INPUT kinds this host takes beyond pen and touch, for `config.input`.
pub fn extra_kinds(opts: &Options) -> Vec<String> {
    if opts.keyboard { vec!["mouse".into(), "keyboard".into()] } else { Vec::new() }
}

impl Injector {
    pub fn new(target: Target, opts: &Options) -> Self {
        let mut failed = None;
        let mut make = |wanted: bool, f: fn((u32, u32)) -> Result<Device>| {
            if !wanted || failed.is_some() {
                return None;
            }
            f(target.size).map_err(|e| failed = Some(format!("{e:#}"))).ok()
        };
        let (touch, pen) = (make(opts.touch, touchscreen), make(opts.pen, pen));
        let (mouse, keyboard) = (make(opts.keyboard, pointer), make(opts.keyboard, keyboard));
        telemetry::with(|t| {
            t.pen_disabled = !opts.pen;
            t.touch_disabled = !opts.touch;
            t.input_error = failed.clone();
        });
        match failed {
            Some(e) => log::error!("Dokunmatik / kalem / klavye iletilemiyor: {e}"),
            None => log::info!("Giriş: uinput aygıtları hazır"),
        }
        if let (Some(output), true) = (&target.output, kwin::is_kwin()) {
            let nodes: Vec<String> = [&touch, &pen].into_iter().flatten().filter_map(Device::event_node).collect();
            let output = output.clone();
            std::thread::spawn(move || {
                for n in nodes {
                    if let Err(e) = assign_output(&n, &output) {
                        log::warn!("Dokunmatik/kalem {output} ekranına atanamadı: {e:#}");
                    }
                }
            });
        }
        Self {
            target,
            touch,
            pen,
            mouse,
            keyboard,
            fingers: Touch::default(),
            pen_tool: None,
            buttons: 0,
            wheel: [0; 2],
            area: None,
            area_read: None,
        }
    }

    pub fn handle(&mut self, payload: &[u8]) {
        let Some(event) = InputEvent::decode(payload) else {
            log::debug!("bilinmeyen/bozuk INPUT paketi ({} bayt)", payload.len());
            return;
        };
        let raw = match &event {
            InputEvent::Pen(p) => Some((p.x, p.y)),
            InputEvent::Touch { count, contacts } => contacts[..*count].first().map(|c| (c.x, c.y)),
            InputEvent::Mouse(m) => Some((m.x, m.y)),
            InputEvent::Key { .. } => None,
        };
        telemetry::with(|t| {
            match &event {
                InputEvent::Pen(p) => {
                    t.pen_packets += 1;
                    t.last_pressure = p.pressure as u32;
                }
                InputEvent::Touch { .. } => t.touch_packets += 1,
                InputEvent::Mouse(_) => t.mouse_packets += 1,
                InputEvent::Key { .. } => t.key_packets += 1,
            }
            t.last_raw = raw.or(t.last_raw);
            t.last_input = Some(Instant::now());
        });
        let result = match event {
            InputEvent::Pen(s) => self.pen(s),
            InputEvent::Touch { count, contacts } => self.touch(&contacts[..count]),
            InputEvent::Mouse(m) => self.mouse(m),
            InputEvent::Key { code, pressed } => self.key(code, pressed),
        };
        telemetry::with(|t| match &result {
            Ok(true) => t.injected += 1,
            Ok(false) => {}
            Err(_) => t.inject_failures += 1,
        });
        if let Err(e) = result {
            log::debug!("uinput: {e}");
        }
    }

    fn touch(&mut self, contacts: &[TouchContact]) -> io::Result<bool> {
        let Some(d) = &mut self.touch else { return Ok(false) };
        let before = self.fingers.count();
        self.fingers.feed(contacts, |slot, change, c| {
            d.put(EV_ABS, ABS_MT_SLOT, slot as i32);
            match change {
                SlotChange::Up => return d.put(EV_ABS, ABS_MT_TRACKING_ID, -1),
                SlotChange::Down(id) => d.put(EV_ABS, ABS_MT_TRACKING_ID, id),
                SlotChange::Move => {}
            }
            d.put(EV_ABS, ABS_MT_POSITION_X, c.x as i32);
            d.put(EV_ABS, ABS_MT_POSITION_Y, c.y as i32);
        });
        if d.events.is_empty() {
            return Ok(false);
        }
        let now = self.fingers.count();
        if (before == 0) != (now == 0) {
            d.put(EV_KEY, BTN_TOUCH, (now > 0) as i32);
        }
        d.sync()?;
        Ok(true)
    }

    fn pen(&mut self, s: PenSample) -> io::Result<bool> {
        let Some(d) = &mut self.pen else { return Ok(false) };
        let contact = s.state & PEN_CONTACT != 0;
        let near = contact || s.state & PEN_IN_RANGE != 0;
        let tool = near.then_some(if s.state & PEN_ERASER != 0 { BTN_TOOL_RUBBER } else { BTN_TOOL_PEN });
        if let Some(old) = self.pen_tool.filter(|&t| Some(t) != tool) {
            for code in [BTN_TOUCH, BTN_STYLUS, old] {
                d.put(EV_KEY, code, 0);
            }
            d.put(EV_ABS, ABS_PRESSURE, 0);
            d.sync()?;
        }
        self.pen_tool = tool;
        let Some(tool) = tool else { return Ok(true) };
        d.put(EV_ABS, ABS_X, s.x as i32);
        d.put(EV_ABS, ABS_Y, s.y as i32);
        d.put(EV_ABS, ABS_TILT_X, (s.tilt_x as i32 / 100).clamp(-90, 90));
        d.put(EV_ABS, ABS_TILT_Y, (s.tilt_y as i32 / 100).clamp(-90, 90));
        d.put(EV_ABS, ABS_PRESSURE, pen_pressure(contact, s.pressure));
        d.put(EV_KEY, tool, 1);
        d.put(EV_KEY, BTN_TOUCH, contact as i32);
        d.put(EV_KEY, BTN_STYLUS, (s.state & PEN_BARREL != 0) as i32);
        d.sync()?;
        Ok(true)
    }

    fn mouse(&mut self, m: MouseSample) -> io::Result<bool> {
        self.refresh_area();
        let Some(d) = &mut self.mouse else { return Ok(false) };
        let (x, y) = match self.area {
            Some((o, all)) => (to_desktop(m.x, (o.0, o.2), (all.0, all.2)), to_desktop(m.y, (o.1, o.3), (all.1, all.3))),
            None => (m.x as i32, m.y as i32),
        };
        d.put(EV_ABS, ABS_X, x);
        d.put(EV_ABS, ABS_Y, y);
        for (bit, code) in MOUSE_BUTTONS {
            if (m.buttons ^ self.buttons) & bit != 0 {
                d.put(EV_KEY, code, (m.buttons & bit != 0) as i32);
            }
        }
        self.buttons = m.buttons;
        for (i, (delta, fine, coarse)) in
            [(m.wheel_v, REL_WHEEL_HI_RES, REL_WHEEL), (m.wheel_h, REL_HWHEEL_HI_RES, REL_HWHEEL)].into_iter().enumerate()
        {
            if delta == 0 {
                continue;
            }
            d.put(EV_REL, fine, delta as i32);
            let sum = self.wheel[i] + delta as i32;
            self.wheel[i] = sum % 120;
            if sum / 120 != 0 {
                d.put(EV_REL, coarse, sum / 120);
            }
        }
        d.sync()?;
        Ok(true)
    }

    fn key(&mut self, code: u16, pressed: bool) -> io::Result<bool> {
        let Some(d) = &mut self.keyboard else { return Ok(false) };
        if !KEY_CODES.contains(&code) || BLOCKED_KEYS.contains(&code) {
            return Ok(false);
        }
        d.put(EV_KEY, code, pressed as i32);
        d.sync()?;
        Ok(true)
    }

    /// The monitor layout changes while running (other screens, scaling).
    fn refresh_area(&mut self) {
        if self.area_read.is_some_and(|t| t.elapsed() < RECT_REFRESH) {
            return;
        }
        self.area_read = Some(Instant::now());
        let Some(name) = &self.target.output else { return };
        let list = outputs::monitors();
        self.area = list.iter().find(|m| m.name == *name).map(|m| m.rect).zip(outputs::bounds(&list));
    }
}

fn pen_pressure(contact: bool, pressure: u16) -> i32 {
    if !contact {
        return 0;
    }
    let range = (PRESSURE_MAX - PRESSURE_FLOOR) as i64;
    PRESSURE_FLOOR + (pressure as i64 * range / PRESSURE_MAX as i64) as i32
}

/// Tells KWin that an input device belongs to `output`.
fn assign_output(node: &str, output: &str) -> Result<()> {
    let conn = zbus::blocking::Connection::session()?;
    let path = format!("/org/kde/KWin/InputDevice/{node}");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        // udev and KWin take some ms to announce a new device.
        let done = zbus::blocking::Proxy::new(&conn, "org.kde.KWin", path.as_str(), "org.kde.KWin.InputDevice")
            .and_then(|p| p.set_property("outputName", output).map_err(Into::into));
        match done {
            Ok(()) => return Ok(()),
            Err(e) if Instant::now() >= deadline => return Err(e).context(path),
            Err(_) => std::thread::sleep(Duration::from_millis(30)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finger(id: u8, state: u8) -> TouchContact {
        TouchContact { id, state, ..Default::default() }
    }

    fn feed(t: &mut Touch, c: &[TouchContact]) -> Vec<(usize, SlotChange)> {
        let mut v = Vec::new();
        t.feed(c, |slot, change, _| v.push((slot, change)));
        v
    }

    #[test]
    fn fingers_keep_their_slot() {
        let mut t = Touch::default();
        assert_eq!(feed(&mut t, &[finger(7, TOUCH_CONTACT)]), [(0, SlotChange::Down(1))]);
        assert_eq!(feed(&mut t, &[finger(7, TOUCH_CONTACT), finger(9, TOUCH_CONTACT)]), [(0, SlotChange::Move), (1, SlotChange::Down(2))]);
        assert_eq!(feed(&mut t, &[finger(7, 0), finger(9, TOUCH_CONTACT)]), [(0, SlotChange::Up), (1, SlotChange::Move)]);
        assert_eq!(feed(&mut t, &[finger(9, TOUCH_CONTACT | TOUCH_CANCELED)]), [(1, SlotChange::Up)]);
        assert_eq!(t.count(), 0);
    }

    #[test]
    fn forgotten_fingers_are_lifted() {
        let mut t = Touch::default();
        feed(&mut t, &[finger(1, TOUCH_CONTACT), finger(2, TOUCH_CONTACT)]);
        assert_eq!(feed(&mut t, &[]), [(0, SlotChange::Up), (1, SlotChange::Up)]);
        // A finger id that is reused in the same frame takes the freed slot.
        feed(&mut t, &[finger(1, TOUCH_CONTACT)]);
        assert_eq!(feed(&mut t, &[finger(3, TOUCH_CONTACT)]), [(0, SlotChange::Up), (0, SlotChange::Down(4))]);
    }

    #[test]
    fn pointer_lands_inside_the_streamed_output() {
        // Tablet right of a 1920 px wide screen.
        let (out, all) = ((1920, 4720), (0, 4720));
        let px = |v| to_desktop(v, out, all) as f64 / AXIS_MAX as f64 * 4720.0;
        assert!((px(0) - 1920.5).abs() < 0.1);
        assert!((px(65535) - 4719.5).abs() < 0.1, "last column, not one past it");
        // Desktop that starts at negative coordinates.
        let v = to_desktop(32768, (-1000, 0), (-1000, 1000)) as f64 / AXIS_MAX as f64 * 2000.0 - 1000.0;
        assert!((v + 499.5).abs() < 0.6, "{v}");
    }

    #[test]
    fn device_size_follows_the_screen() {
        let (rx, ry) = resolution((2800, 1752));
        assert_eq!((AXIS_MAX / rx, AXIS_MAX / ry), (260, 162));
    }

    #[test]
    fn light_pen_contact_is_above_libinputs_threshold() {
        assert_eq!(pen_pressure(false, 30000), 0);
        assert!(pen_pressure(true, 0) > PRESSURE_MAX * 5 / 100);
        assert_eq!(pen_pressure(true, 65535), PRESSURE_MAX);
    }
}
