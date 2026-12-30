//! xdg-desktop-portal ScreenCast: works on every Wayland desktop. The desktop shows its own dialog
//! the first time; the permission is remembered with a restore token.

use std::collections::HashMap;
use std::fs;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const BUS: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
/// The user has to find and answer the dialog.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(90);

pub const MONITOR: u32 = 1;
pub const WINDOW: u32 = 2;
pub const VIRTUAL: u32 = 4;
const CURSOR_EMBEDDED: u32 = 2;
const PERSIST_UNTIL_REVOKED: u32 = 2;

/// Opens PipeWire connections that may read a cast (each consumer needs its own).
#[derive(Clone)]
pub struct Remote {
    conn: Connection,
    session: OwnedObjectPath,
}

/// A screen cast the user allowed. Dropping it closes the portal session.
pub struct Cast {
    pub remote: Remote,
    pub node: u32,
}

impl Drop for Cast {
    fn drop(&mut self) {
        let _ = self.remote.conn.call_method(Some(BUS), &self.remote.session, Some("org.freedesktop.portal.Session"), "Close", &());
    }
}

type Options<'a> = HashMap<&'a str, Value<'a>>;
type Results = HashMap<String, OwnedValue>;

fn token() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!("cabledeck{}_{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

fn token_file(types: u32) -> Option<PathBuf> {
    super::xdg_path("XDG_STATE_HOME", ".local/state", &format!("cabledeck/portal-{types}"))
}

/// Source types the desktop's portal can share; an error when there is no ScreenCast portal.
pub fn available_types() -> Result<u32> {
    let conn = Connection::session().context("D-Bus oturumu")?;
    let p = Proxy::new(&conn, BUS, PATH, SCREENCAST)?;
    p.get_property("AvailableSourceTypes").context("xdg-desktop-portal ScreenCast yok")
}

/// Calls a portal method that answers through a Request object, and waits for that answer.
/// `call` gets the options with the request's handle token already in them.
fn request(conn: &Connection, mut options: Options, call: impl FnOnce(&Options) -> Result<()>) -> Result<Results> {
    let token = token();
    let sender = conn.unique_name().context("D-Bus adı")?.trim_start_matches(':').replace('.', "_");
    let path = ObjectPath::try_from(format!("{PATH}/request/{sender}/{token}"))?;
    // Listen first: the answer may arrive before the call returns.
    let proxy = Proxy::new(conn, BUS, path, "org.freedesktop.portal.Request")?;
    let mut signals = proxy.receive_signal("Response")?;
    options.insert("handle_token", token.into());
    call(&options)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let Some(m) = signals.next() {
            let _ = tx.send(m.body().deserialize::<(u32, Results)>());
        }
    });
    match rx.recv_timeout(DIALOG_TIMEOUT) {
        Ok(Ok((0, results))) => Ok(results),
        Ok(Ok((1, _))) => bail!("ekran paylaşımı penceresi iptal edildi"),
        Ok(Ok((code, _))) => bail!("masaüstü portalı ekran paylaşımını reddetti (kod {code})"),
        Ok(Err(e)) => Err(e).context("portal yanıtı"),
        Err(_) => bail!("ekran paylaşımı penceresi {} sn içinde yanıtlanmadı", DIALOG_TIMEOUT.as_secs()),
    }
}

/// Opens a cast of one source of `types` (a mask), asking the user unless a remembered permission
/// still holds.
pub fn open(types: u32) -> Result<Cast> {
    let conn = Connection::session().context("D-Bus oturumu")?;
    let p = Proxy::new(&conn, BUS, PATH, SCREENCAST)?;
    let created = request(&conn, HashMap::from([("session_handle_token", token().into())]), |o| {
        Ok(p.call_method("CreateSession", &(o,)).map(drop)?)
    })?;
    let handle: String = created.get("session_handle").context("portal oturumu yok")?.try_clone()?.try_into()?;
    let session = OwnedObjectPath::try_from(handle)?;

    let file = token_file(types);
    let mut options: Options = HashMap::from([
        ("types", types.into()),
        ("multiple", false.into()),
        ("cursor_mode", CURSOR_EMBEDDED.into()),
        ("persist_mode", PERSIST_UNTIL_REVOKED.into()),
    ]);
    if let Some(t) = file.as_ref().and_then(|f| fs::read_to_string(f).ok()) {
        options.insert("restore_token", t.trim().to_owned().into());
    } else {
        log::info!("Masaüstünün ekran paylaşımı penceresinde bir ekran seçin (izin hatırlanır)");
    }
    request(&conn, options, |o| Ok(p.call_method("SelectSources", &(&session, o)).map(drop)?))?;
    let started = request(&conn, HashMap::new(), |o| Ok(p.call_method("Start", &(&session, "", o)).map(drop)?))?;

    if let (Some(f), Some(t)) = (file, started.get("restore_token").and_then(|t| <&str>::try_from(t).ok())) {
        let _ = f.parent().map(fs::create_dir_all);
        if let Err(e) = fs::write(&f, t) {
            log::debug!("portal izni kaydedilemedi: {e}");
        }
    }
    let streams: Vec<(u32, Results)> = started.get("streams").context("portal ekran vermedi")?.try_clone()?.try_into()?;
    let node = streams.first().context("portal ekran vermedi")?.0;
    Ok(Cast { remote: Remote { conn, session }, node })
}

impl Remote {
    pub fn open(&self) -> Result<OwnedFd> {
        let options: Options = HashMap::new();
        let reply = self
            .conn
            .call_method(Some(BUS), PATH, Some(SCREENCAST), "OpenPipeWireRemote", &(&self.session, options))
            .context("OpenPipeWireRemote")?;
        let fd: zbus::zvariant::OwnedFd = reply.body().deserialize()?;
        Ok(fd.into())
    }
}
