//! The byte pipe a session runs over (docs/PROTOCOL.md packets, unchanged on every link):
//!
//! - USB bulk (AOA2): the device in Android Open Accessory mode, see `aoa.rs`. The product path.
//! - TCP: `--connect <ip[:port]>` only (development / the fake-device test harness).
//!
//! A session reads on one thread and writes on another, so a link can be cloned; `shutdown`
//! from any thread unblocks both within one transfer timeout.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::Duration;

pub trait Link: Read + Write + Send + Sync {
    /// A second handle on the same pipe (the writer thread's).
    fn try_clone_link(&self) -> io::Result<Box<dyn Link>>;
    /// Upper bound for one blocking `read`; `None` blocks until data or shutdown.
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()>;
    /// Ends the pipe for every handle: pending and later reads / writes fail.
    fn shutdown(&self);
    /// `aoa` or `tcp`, for logs and the GUI.
    fn kind(&self) -> &'static str;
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
}

/// `--connect`: TCP with `TCP_NODELAY`.
pub fn connect_tcp(addr: SocketAddr) -> io::Result<Box<dyn Link>> {
    let s = TcpStream::connect_timeout(&addr, Duration::from_millis(600))?;
    s.set_nodelay(true)?;
    Ok(Box::new(s))
}
