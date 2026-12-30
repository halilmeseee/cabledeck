//! Linux side of the host: Wayland screen capture over PipeWire (KWin or the desktop portal), a
//! PipeWire virtual speaker, uinput injection and the adb tunnel. `main.rs` puts the modules in the
//! places of their Windows counterparts.

pub mod adb;
pub mod aoa;
pub mod audio;
pub mod capture;
pub mod diag;
pub mod gpu;
pub mod gpu_select;
pub mod input;
pub mod kwin;
pub mod monitor;
pub mod outputs;
pub mod portal;
pub mod selftest;
pub mod setup;

use std::path::PathBuf;
use std::time::Duration;

use crate::transport::Poll;
use crate::{Options, TransportChoice};

/// Files of the running host (sockets, crash recovery); gone after a reboot.
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// `name` in `$<var>`, or in `~/<fallback>` when the variable is not set.
pub fn xdg_path(var: &str, fallback: &str, name: &str) -> Option<PathBuf> {
    let base = match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var_os("HOME")?).join(fallback),
    };
    Some(base.join(name))
}

/// Finds the device and opens its pipe, over the transport chosen with `--transport`.
pub enum Finder {
    Adb(adb::Adb),
    Aoa(aoa::Aoa),
}

impl Finder {
    pub fn new(opts: &Options) -> Self {
        let use_aoa = match opts.transport {
            TransportChoice::Aoa => true,
            TransportChoice::Adb => false,
            TransportChoice::Auto => opts.connect.is_none() && !adb::usable(),
        };
        if use_aoa {
            if opts.transport == TransportChoice::Auto {
                log::warn!("adb bulunamadı; AOA2 ile deneniyor (önerilen yol: 'adb' paketini kurun)");
            }
            Finder::Aoa(aoa::Aoa::new())
        } else {
            Finder::Adb(adb::Adb::new(opts.serial.clone(), opts.launch_app))
        }
    }

    pub fn poll(&mut self) -> Poll {
        match self {
            Finder::Adb(a) => a.poll(),
            Finder::Aoa(a) => a.poll(),
        }
    }

    /// Waits up to `tick`, or until a device comes or goes.
    pub fn wait(&mut self, tick: Duration, present: bool) {
        match self {
            Finder::Adb(a) => a.wait(tick, present),
            Finder::Aoa(_) => std::thread::sleep(tick.min(Duration::from_millis(500))),
        }
    }
}
