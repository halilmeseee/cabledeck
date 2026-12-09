//! Machine-readable status for the desktop GUI (`CableDeck.exe`, `--gui`).
//!
//! One line per event on stdout: `@cd {json}`. Logs stay on stderr, so the GUI can keep them
//! in a file. Without `--gui` nothing is printed. Events (field `ev`):
//!
//! | ev        | fields                                                                     |
//! |-----------|----------------------------------------------------------------------------|
//! | `state`   | `state`: `starting` \| `waiting` (no link) \| `link` (connecting), `link`: `usb` (while linked) |
//! | `session` | `tablet`, `width`, `height`, `fps`, `encoder`, `gpu`, `gpu_kind`, `gpu_vendor`, `bitrate_kbps`, `audio`, `link` |
//! | `encoder` | `encoder`, `gpu`, `gpu_kind` (`iGPU` \| `dGPU` \| `CPU`), `gpu_vendor` (`intel` \| `nvidia` \| `amd` \| `cpu`) |
//! | `fps`     | `fps`, `mbps` (once per second while streaming)                            |
//! | `audio`   | `device` (captured endpoint)                                               |
//! | `volume`  | `muted` (Windows volume at 0 / mute: the tablet is silent)                 |
//! | `ended`   | `reason`                                                                   |
//! | `error`   | `message`                                                                  |

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

pub use serde_json::json;

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enable() {
    ENABLED.store(true, Ordering::Release);
}

pub fn emit(event: serde_json::Value) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "@cd {event}");
    let _ = out.flush();
}

/// GUI mode: the GUI owns our stdin. A `stop` line, or the pipe closing because the GUI exited
/// or crashed, ends the host at once: `on_exit` runs (default audio output restored, legacy
/// monitors removed), the socket closes and the tablet sees the session end.
pub fn exit_when_stdin_closes(on_exit: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name("gui-stdin".into())
        .spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                match std::io::stdin().read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.trim().eq_ignore_ascii_case("stop") => break,
                    Ok(_) => {}
                }
            }
            log::info!("GUI paylaşımı durdurdu; çıkılıyor");
            on_exit();
            std::process::exit(0);
        })
        .expect("gui-stdin thread");
}
