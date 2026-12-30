//! KWin's own screen-cast protocol (`zkde_screencast_unstable_v1`): creates a virtual output in the
//! tablet's resolution, or shares an existing one, without a dialog. KWin offers it only to programs
//! whose .desktop file asks for it (`cabledeck-host setup` writes that file).

use std::os::fd::AsRawFd;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_plasma::screencast::v1::client::zkde_screencast_stream_unstable_v1::{self as stream_v1, ZkdeScreencastStreamUnstableV1};
use wayland_protocols_plasma::screencast::v1::client::zkde_screencast_unstable_v1::{self as screencast_v1, Pointer, ZkdeScreencastUnstableV1};

use super::outputs;
use crate::session::Mode;

pub const INTERFACE: &str = "zkde_screencast_unstable_v1";
/// KWin prefixes it: the output is called `Virtual-CableDeck`.
const OUTPUT_NAME: &str = "CableDeck";

/// A running screen cast. Dropping it ends the cast and removes the virtual output.
pub struct Cast {
    conn: Connection,
    pub node: u32,
    /// Compositor name of the streamed output.
    pub output: String,
}

impl Drop for Cast {
    fn drop(&mut self) {
        // Disconnecting ends the cast; it also ends the thread that reads the connection's events.
        unsafe { libc::shutdown(self.conn.backend().poll_fd().as_raw_fd(), libc::SHUT_RDWR) };
    }
}

#[derive(Default)]
struct State {
    /// Output names, by position in the bind order.
    names: Vec<String>,
    node: Option<u32>,
    failed: Option<String>,
}

struct Client {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    screencast: ZkdeScreencastUnstableV1,
    outputs: Vec<wl_output::WlOutput>,
}

/// The running compositor is KWin.
pub fn is_kwin() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("kde")))
}

/// KWin lets this program use the screen-cast protocol.
pub fn authorized() -> bool {
    Client::connect().is_ok()
}

impl Client {
    fn connect() -> Result<Self> {
        let conn = Connection::connect_to_env().context("Wayland bağlantısı")?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let screencast: ZkdeScreencastUnstableV1 = globals
            .bind(&qh, 1..=4, ())
            .map_err(|_| anyhow!("KWin bu programa ekran yakalama izni vermiyor; bir kez 'cabledeck-host setup' çalıştırın"))?;
        let mut state = State::default();
        let mut list = Vec::new();
        for g in globals.contents().clone_list().iter().filter(|g| g.interface == "wl_output") {
            list.push(globals.registry().bind(g.name, g.version.min(4), &qh, list.len()));
            state.names.push(String::new());
        }
        queue.roundtrip(&mut state)?;
        Ok(Self { conn, queue, state, screencast, outputs: list })
    }

    /// Waits for KWin's answer to a stream request.
    fn finish(mut self, output: String) -> Result<Cast> {
        // KWin answers within the first round trips or not at all.
        for _ in 0..50 {
            self.queue.roundtrip(&mut self.state)?;
            if let Some(e) = self.state.failed.take() {
                bail!("KWin ekran yayınını reddetti: {e}");
            }
            if let Some(node) = self.state.node {
                let (mut queue, mut state) = (self.queue, self.state);
                // Keeps the socket drained; ends when `Cast` shuts it down.
                std::thread::Builder::new()
                    .name("kwin-events".into())
                    .spawn(move || while queue.blocking_dispatch(&mut state).is_ok() {})?;
                return Ok(Cast { conn: self.conn, node, output });
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!("KWin ekran yayını başlamadı")
    }
}

/// Creates the virtual output: `mode` pixels at `scale` percent.
pub fn create_virtual(mode: &Mode, scale: Option<u32>) -> Result<Cast> {
    let client = Client::connect()?;
    if client.screencast.version() < 2 {
        bail!("bu KWin sürümü sanal ekran oluşturamıyor");
    }
    let (w, h) = (mode.width as i32, mode.height as i32);
    let qh = client.queue.handle();
    let pointer = u32::from(Pointer::Embedded);
    if client.screencast.version() >= 4 {
        client.screencast.stream_virtual_output_with_description(OUTPUT_NAME.into(), "CableDeck tablet".into(), w, h, 1.0, pointer, &qh, ());
    } else {
        client.screencast.stream_virtual_output(OUTPUT_NAME.into(), w, h, 1.0, pointer, &qh, ());
    }
    let cast = client.finish(format!("Virtual-{OUTPUT_NAME}"))?;
    if let Err(e) = configure(&cast.output, mode, scale) {
        log::warn!("Sanal ekran {} Hz / ölçek ayarı uygulanamadı: {e:#}", mode.fps);
    }
    Ok(cast)
}

/// Shares an existing output (`None`: the first one).
pub fn share_output(name: Option<&str>) -> Result<Cast> {
    let client = Client::connect()?;
    let i = client
        .state
        .names
        .iter()
        .position(|n| name.map_or(!outputs::is_virtual_display(n), |want| n == want))
        .context("yansıtılacak ekran bulunamadı")?;
    let name = client.state.names[i].clone();
    client.screencast.stream_output(&client.outputs[i], u32::from(Pointer::Embedded), &client.queue.handle(), ());
    client.finish(name)
}

fn kscreen(args: &[String]) -> Result<String> {
    let out = Command::new("kscreen-doctor").args(args).output().context("kscreen-doctor (libkscreen) çalıştırılamadı")?;
    if !out.status.success() {
        bail!("kscreen-doctor {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// KWin creates virtual outputs at 60 Hz: adds the wanted refresh rate and selects it.
fn configure(output: &str, mode: &Mode, scale: Option<u32>) -> Result<()> {
    let size = format!("{}x{}", mode.width, mode.height);
    let deadline = Instant::now() + Duration::from_secs(3);
    let current = |what: &str| {
        outputs::monitors().into_iter().find(|m| m.name == output).with_context(|| format!("{output}: {what}"))
    };
    while current("").is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let now = current("ekran görünmedi")?;
    if let Some(pct) = scale {
        kscreen(&[format!("output.{output}.scale.{}", pct as f64 / 100.0)])?;
    }
    let hz = |mhz: i32| (mhz as f64 / 1000.0).round() as u32;
    if hz(now.mhz) == mode.fps && now.pixels == (mode.width as i32, mode.height as i32) {
        return Ok(());
    }
    // A mode added in an earlier run is remembered by KWin; adding it again is harmless.
    let _ = kscreen(&[format!("output.{output}.addCustomMode.{}.{}.{}.reduced", mode.width, mode.height, mode.fps * 1000)]);
    kscreen(&[format!("output.{output}.mode.{size}@{}", mode.fps)])?;
    while Instant::now() < deadline {
        let m = current("ekran kayboldu")?;
        if hz(m.mhz).abs_diff(mode.fps) <= 1 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!("{output} {size}@{} moduna geçmedi", mode.fps)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZkdeScreencastUnstableV1, ()> for State {
    fn event(_: &mut Self, _: &ZkdeScreencastUnstableV1, _: screencast_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_output::WlOutput, usize> for State {
    fn event(s: &mut Self, _: &wl_output::WlOutput, e: wl_output::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = e {
            s.names[*i] = name;
        }
    }
}

impl Dispatch<ZkdeScreencastStreamUnstableV1, ()> for State {
    fn event(s: &mut Self, _: &ZkdeScreencastStreamUnstableV1, e: stream_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            stream_v1::Event::Created { node } => s.node = Some(node),
            stream_v1::Event::Failed { error } => s.failed = Some(error),
            stream_v1::Event::Closed => log::info!("KWin ekran yayınını kapattı"),
            _ => {}
        }
    }
}
