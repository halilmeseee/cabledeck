//! Which screen is streamed (Linux): a KWin virtual output, a screen shared through the desktop
//! portal, or a mirrored screen; kept across short disconnects.

use std::time::{Duration, Instant};

use anyhow::{bail, Result};

use super::{kwin, outputs, portal};
use crate::session::Mode;
use crate::{DisplayChoice, Options};

/// After the user dismissed the portal's dialog, a reconnecting tablet must not bring it right back.
const DIALOG_BACKOFF: Duration = Duration::from_secs(60);

/// The screen to capture and to inject input into.
#[derive(Clone)]
pub struct Target {
    /// PipeWire node of the screen cast.
    pub node: u32,
    /// The portal's PipeWire connection; `None`: the session's default one.
    pub remote: Option<portal::Remote>,
    /// Compositor name of the output (unknown through the portal).
    pub output: Option<String>,
    /// Size to ask for (a shared screen keeps its own).
    pub size: (u32, u32),
}

pub fn target_name(t: &Target) -> String {
    t.output.clone().unwrap_or_else(|| "portal".into())
}

pub fn check_scale(percent: u32) -> Result<()> {
    if !(100..=300).contains(&percent) {
        bail!("--scale 100..300 arasında olmalı, verilen: {percent}");
    }
    Ok(())
}

enum Source {
    Kwin(kwin::Cast),
    Portal(portal::Cast),
}

struct Attached {
    source: Source,
    mode: (u32, u32, u32),
}

/// The screen cast kept across sessions. A short USB drop ends the session, but removing the virtual
/// output would move every window on it; so it stays for a grace period and the next session with the
/// same mode reuses it.
#[derive(Default)]
pub struct MonitorSlot {
    attached: Option<Attached>,
    idle_since: Option<Instant>,
    dialog_failed: Option<Instant>,
}

impl MonitorSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// A session ended; the grace period starts now.
    pub fn session_ended(&mut self) {
        if self.attached.is_some() && self.idle_since.is_none() {
            self.idle_since = Some(Instant::now());
        }
    }

    /// Time left before an idle screen cast is ended (None: nothing to expire).
    pub fn time_left(&self, grace: Duration) -> Option<Duration> {
        self.idle_since.filter(|_| self.attached.is_some()).map(|t| grace.saturating_sub(t.elapsed()))
    }

    /// Ends the screen cast once it has been idle for `grace`.
    pub fn expire(&mut self, grace: Duration) {
        if self.time_left(grace) == Some(Duration::ZERO) {
            // Plasma 6.8 bug: when an output disappears behind the lock screen, plasmashell may start
            // to redraw without a pause (a full CPU core until it is restarted).
            if screen_locked() {
                log::debug!("oturum kilitli; ekran yayını kilit açılınca kapatılacak");
                self.idle_since = Some(Instant::now());
                return;
            }
            log::info!("{grace:?} içinde yeniden bağlanılmadı; ekran yayını kapatılıyor");
            self.attached = None;
            self.idle_since = None;
        }
    }
}

fn screen_locked() -> bool {
    const NAME: &str = "org.freedesktop.ScreenSaver";
    zbus::blocking::Connection::session()
        .and_then(|c| c.call_method(Some(NAME), "/ScreenSaver", Some(NAME), "GetActive", &()))
        .and_then(|m| m.body().deserialize::<bool>())
        .unwrap_or(false)
}

/// Picks (or reuses) the screen to stream.
///
/// `auto`: KWin virtual output → virtual screen through the portal → a mirrored screen (if
/// `mirror_fallback`).
pub fn prepare(slot: &mut MonitorSlot, opts: &Options, mode: &Mode) -> Result<Target> {
    slot.idle_since = None;
    let key = (mode.width, mode.height, mode.fps);
    // A virtual output the user turned off (or KWin closed) is no longer in the monitor list.
    let alive = |s: &Source| match s {
        Source::Kwin(c) => outputs::monitors().iter().any(|m| m.name == c.output),
        Source::Portal(_) => true,
    };
    if slot.attached.as_ref().is_some_and(|a| a.mode == key && alive(&a.source)) {
        log::info!("Ekran yayını korunuyor ({}x{}@{})", key.0, key.1, key.2);
    } else {
        slot.attached = None;
        slot.attached = Some(Attached { source: open(slot, opts, mode)?, mode: key });
    }
    let source = &slot.attached.as_ref().expect("just attached").source;
    Ok(match source {
        Source::Kwin(c) => Target { node: c.node, remote: None, output: Some(c.output.clone()), size: (key.0, key.1) },
        Source::Portal(c) => match c.remote.open() {
            Ok(_) => Target { node: c.node, remote: Some(c.remote.clone()), output: None, size: (key.0, key.1) },
            Err(e) => {
                slot.attached = None; // the desktop ended the portal session: ask again next time
                return Err(e);
            }
        },
    })
}

fn open(slot: &mut MonitorSlot, opts: &Options, mode: &Mode) -> Result<Source> {
    let choice = opts.display;
    let mut reasons = Vec::new();
    if matches!(choice, DisplayChoice::Auto | DisplayChoice::Kwin) && (kwin::is_kwin() || choice == DisplayChoice::Kwin) {
        match kwin::create_virtual(mode, opts.scale) {
            Ok(c) => {
                log::info!("Sanal ekran: {} (KWin)", c.output);
                return Ok(Source::Kwin(c));
            }
            Err(e) if choice == DisplayChoice::Kwin => return Err(e),
            Err(e) => {
                log::warn!("KWin sanal ekranı açılamadı: {e:#}");
                reasons.push(format!("KWin: {e:#}"));
            }
        }
    }
    if choice == DisplayChoice::Mirror && kwin::is_kwin() {
        match kwin::share_output(None) {
            Ok(c) => {
                log::info!("Ayna: {} (KWin)", c.output);
                return Ok(Source::Kwin(c));
            }
            Err(e) => log::warn!("KWin aynası açılamadı: {e:#}; portal deneniyor"),
        }
    }
    if slot.dialog_failed.is_some_and(|t| t.elapsed() < DIALOG_BACKOFF) {
        bail!("ekran paylaşımı izni verilmedi; {} sn sonra yeniden sorulur", DIALOG_BACKOFF.as_secs());
    }
    let cast = portal::available_types().and_then(|available| {
        let types = portal_types(choice, available, opts.mirror_fallback);
        if types == 0 {
            bail!("masaüstü portalı sanal ekran sunmuyor (sunulan türler: {available})");
        }
        portal::open(types)
    });
    match cast {
        Ok(c) => {
            log::info!("Ekran yayını: masaüstü portalı");
            slot.dialog_failed = None;
            Ok(Source::Portal(c))
        }
        Err(e) => {
            slot.dialog_failed = Some(Instant::now());
            reasons.push(format!("portal: {e:#}"));
            bail!("yakalanacak ekran yok ({})", reasons.join("; "))
        }
    }
}

/// Source types to ask the portal for; 0 when it offers none that fits.
fn portal_types(choice: DisplayChoice, available: u32, mirror_fallback: bool) -> u32 {
    match choice {
        DisplayChoice::Portal => available & (portal::MONITOR | portal::WINDOW | portal::VIRTUAL),
        DisplayChoice::Mirror => available & portal::MONITOR,
        _ if available & portal::VIRTUAL != 0 => portal::VIRTUAL,
        _ if mirror_fallback => available & portal::MONITOR,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_source_types() {
        assert_eq!(portal_types(DisplayChoice::Auto, 7, true), portal::VIRTUAL);
        assert_eq!(portal_types(DisplayChoice::Auto, 3, true), portal::MONITOR, "no virtual sources: mirror");
        assert_eq!(portal_types(DisplayChoice::Auto, 3, false), 0, "--no-mirror-fallback");
        assert_eq!(portal_types(DisplayChoice::Mirror, 7, true), portal::MONITOR);
        assert_eq!(portal_types(DisplayChoice::Portal, 7, true), 7);
    }

    #[test]
    fn scale_range() {
        assert!(check_scale(125).is_ok());
        assert!(check_scale(50).is_err());
        assert!(check_scale(400).is_err());
    }
}
