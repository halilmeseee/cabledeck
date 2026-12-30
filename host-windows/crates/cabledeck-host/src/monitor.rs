//! Which monitor is streamed (Windows): VDD, legacy UD IDD, a secondary screen or the mirror, and
//! the virtual monitor kept across short disconnects.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::driver_ctl::{Driver, VirtualMonitor};
use crate::session::Mode;
use crate::{display, gpu_select, vdd, DisplayChoice, Options};

/// The monitor to capture and to inject input into: its GDI source name (`\\.\DISPLAY3`).
pub type Target = String;

pub fn target_name(t: &Target) -> String {
    t.clone()
}

/// `--scale`: Windows only knows fixed steps.
pub fn check_scale(percent: u32) -> Result<()> {
    if !display::DPI_SCALES.contains(&percent) {
        bail!("--scale {:?} değerlerinden biri olmalı, verilen: {percent}", display::DPI_SCALES);
    }
    Ok(())
}

/// Opens the legacy UD IDD (test-signed, fixed EDID serial): optional in auto mode, required with
/// `--display idd`.
pub fn open_driver(choice: DisplayChoice) -> Result<Option<Arc<Driver>>> {
    let driver = match choice {
        DisplayChoice::Auto | DisplayChoice::Idd => match Driver::open() {
            Ok(d) => {
                log::info!("UD IDD sürücüsü (legacy) bulundu");
                Some(Arc::new(d))
            }
            Err(e) if choice == DisplayChoice::Idd => {
                return Err(e.context("driver-idd/README.md'deki adımlarla sürücüyü kurun"));
            }
            Err(e) => {
                log::debug!("UD IDD yok ({e:#}); VDD / ikincil ekran / ayna kullanılacak");
                None
            }
        },
        _ => None,
    };
    if let Some(driver) = &driver {
        let _ = driver.remove_all(); // leftovers from a crashed run
    }
    Ok(driver)
}

/// [`pick`], then the Windows display scale of our own virtual monitor.
pub fn prepare(slot: &mut MonitorSlot, opts: &Options, mode: &Mode) -> Result<Target> {
    let gdi = pick(slot, opts, mode)?;
    // Scale only our own virtual monitor: never a real secondary screen or the mirrored primary.
    if let Some(pct) = opts.scale {
        if display::is_virtual_display(&gdi) {
            match display::set_dpi_scale(&gdi, pct) {
                Ok(()) => log::info!("Ekran ölçeği: {gdi} = %{pct}"),
                Err(e) => log::warn!("ekran ölçeği %{pct} uygulanamadı: {e:#}"),
            }
        } else {
            log::info!("Ekran ölçeği %{pct} atlandı: {gdi} sanal ekran değil");
        }
    }
    Ok(gdi)
}

/// Virtual monitor kept across sessions. A short USB drop ends the session, but detaching
/// the monitor would make Windows tear down and rebuild the display layout (windows move, the
/// laptop screen flickers). So the monitor stays attached for a grace
/// period and the next session with the same mode reuses it.
pub struct MonitorSlot {
    attached: Option<AttachedMonitor>,
    idle_since: Option<Instant>,
    /// Legacy UD IDD, when installed and wanted.
    driver: Option<Arc<Driver>>,
}

struct AttachedMonitor {
    _monitor: VirtualMonitor, // dropping it detaches the display
    width: u32,
    height: u32,
    fps: u32,
}

impl MonitorSlot {
    pub fn new(driver: Option<Arc<Driver>>) -> Self {
        Self { attached: None, idle_since: None, driver }
    }

    /// A session ended; the grace period starts now.
    pub fn session_ended(&mut self) {
        if self.attached.is_some() && self.idle_since.is_none() {
            self.idle_since = Some(Instant::now());
        }
    }

    /// Time left before an idle monitor is detached (None: nothing to expire).
    pub fn time_left(&self, grace: Duration) -> Option<Duration> {
        self.idle_since.filter(|_| self.attached.is_some()).map(|t| grace.saturating_sub(t.elapsed()))
    }

    /// Detaches the monitor once it has been idle for `grace`.
    pub fn expire(&mut self, grace: Duration) {
        if self.time_left(grace) == Some(Duration::ZERO) {
            log::info!("{grace:?} içinde yeniden bağlanılmadı; sanal ekran kaldırılıyor");
            self.attached = None;
            self.idle_since = None;
        }
    }
}

/// Attaches (or reuses) the virtual monitor for `mode` and returns its GDI source name; `None`
/// when Windows keeps it off the desktop (Win+P "PC screen only").
fn prepare_monitor(slot: &mut MonitorSlot, driver: &Arc<Driver>, mode: &Mode) -> Result<Option<String>> {
    slot.idle_since = None;
    if let Some(m) = &slot.attached {
        if (m.width, m.height, m.fps) == (mode.width, mode.height, mode.fps) {
            if let Some(v) = display::find_virtual_display()? {
                log::info!("Sanal ekran korunuyor ({}x{}@{}, {}); yeniden takılmadı", m.width, m.height, m.fps, v.gdi_name);
                return Ok(Some(v.gdi_name));
            }
            return Ok(display::wait_for_virtual_display(Duration::from_secs(8))?.map(|v| v.gdi_name));
        }
        log::info!("Mod değişti ({}x{}@{} → {}x{}@{}); sanal ekran yeniden takılıyor", m.width, m.height, m.fps, mode.width, mode.height, mode.fps);
        slot.attached = None;
    }
    // Render on the GPU gpu_select picks (laptop: the iGPU, so the dGPU sleeps).
    let render = gpu_select::render_adapter()?.context("donanım GPU bulunamadı")?.info;
    let monitor = VirtualMonitor::attach(driver, mode.width, mode.height, mode.fps, render.luid)?;
    slot.attached = Some(AttachedMonitor { _monitor: monitor, width: mode.width, height: mode.height, fps: mode.fps });
    let Some(v) = display::wait_for_virtual_display(Duration::from_secs(8))? else {
        return Ok(None);
    };
    display::apply_mode(&v, mode.width, mode.height, mode.fps);
    Ok(Some(v.gdi_name))
}

/// Picks and prepares the monitor to stream and returns its GDI source name.
///
/// `auto`: signed VirtualDrivers VDD → legacy UD IDD (`driver-idd`, needs test signing) →
/// an active secondary monitor → the primary screen mirrored (if `mirror_fallback`).
fn pick(slot: &mut MonitorSlot, opts: &Options, mode: &Mode) -> Result<Target> {
    let driver = slot.driver.clone();
    let choice = opts.display;
    if matches!(choice, DisplayChoice::Auto | DisplayChoice::Vdd) {
        if let Some(gdi) = vdd::prepare(mode)? {
            return Ok(gdi);
        }
        if choice == DisplayChoice::Vdd {
            log::warn!("Virtual Display Driver ekranı bulunamadı ({})", vdd::settings_path().display());
        }
    }
    if matches!(choice, DisplayChoice::Auto | DisplayChoice::Idd) {
        match driver {
            Some(d) => {
                if let Some(gdi) = prepare_monitor(slot, &d, mode)? {
                    return Ok(gdi);
                }
            }
            None if choice == DisplayChoice::Idd => log::warn!("UD IDD sürücüsü (legacy) yüklü değil"),
            None => {}
        }
    }
    if matches!(choice, DisplayChoice::Auto | DisplayChoice::Secondary) {
        if let Some(v) = display::find_secondary_display()? {
            log::info!("Sanal ekran yok; etkin ikincil ekran {} yakalanıyor", v.gdi_name);
            return Ok(v.gdi_name);
        }
    }
    // The mirror fallback applies to `auto` only: an explicit --display vdd|idd|secondary fails instead.
    if choice == DisplayChoice::Mirror || (choice == DisplayChoice::Auto && opts.mirror_fallback) {
        let primary = display::primary_gdi_name().context("birincil ekran bulunamadı")?;
        if choice != DisplayChoice::Mirror {
            log::warn!("Sanal/ikincil ekran bulunamadı; birincil ekran {primary} ayna modunda yakalanıyor");
        }
        return Ok(primary);
    }
    bail!(
        "yakalanacak ekran yok: Virtual Display Driver'ı kurun (https://github.com/VirtualDrivers/Virtual-Display-Driver) \
         veya --mirror ile birincil ekranı yansıtın"
    )
}
