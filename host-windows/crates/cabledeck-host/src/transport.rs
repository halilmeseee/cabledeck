//! The byte pipe a session runs over (docs/PROTOCOL.md packets, unchanged on every link):
//!
//! - USB bulk (AOA2): the device in Android Open Accessory mode, see `aoa.rs`. The product path on
//!   Windows, optional on Linux.
//! - adb tunnel (Linux, `linux/adb.rs`): a stream through the adb server to the app's socket.
//! - TCP: `--connect <ip[:port]>` only (development / the fake-device test harness).
//!
//! A session reads on one thread and writes on another, so a link can be cloned; `shutdown`
//! from any thread unblocks both within one transfer timeout.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::Duration;

/// What looking for a device found.
pub enum Poll {
    /// The pipe is open: run a session on it.
    Ready(Box<dyn Link>),
    /// An Android device is connected, but the pipe is not open yet (switching to accessory mode,
    /// waiting for its driver, or the app is not listening).
    Connected,
    /// No Android device.
    Nothing,
}

pub trait Link: Read + Write + Send + Sync {
    /// A second handle on the same pipe (the writer thread's).
    fn try_clone_link(&self) -> io::Result<Box<dyn Link>>;
    /// Upper bound for one blocking `read`; `None` blocks until data or shutdown.
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()>;
    /// Ends the pipe for every handle: pending and later reads / writes fail.
    fn shutdown(&self);
    /// `aoa`, `adb` or `tcp`, for logs and the GUI.
    fn kind(&self) -> &'static str;
    /// `write_vectored` reaches the kernel as one gathered write (sockets).
    fn gathers_writes(&self) -> bool {
        false
    }
}

impl Link for TcpStream {
    fn try_clone_link(&self) -> io::Result<Box<dyn Link>> {
        Ok(Box::new(self.try_clone()?))
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    fn shutdown(&self) {
        let _ = TcpStream::shutdown(self, Shutdown::Both);
    }

    fn kind(&self) -> &'static str {
        "tcp"
    }

    fn gathers_writes(&self) -> bool {
        true
    }
}

/// `--connect`: TCP with `TCP_NODELAY`.
pub fn connect_tcp(addr: SocketAddr) -> io::Result<Box<dyn Link>> {
    let s = TcpStream::connect_timeout(&addr, Duration::from_millis(600))?;
    s.set_nodelay(true)?;
    Ok(Box::new(s))
}
