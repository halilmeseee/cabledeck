//! AOA2 on Linux (`--transport aoa`, or automatically without adb): the same accessory pipe the
//! Windows host uses, through libusb / usbfs. Needs no USB debugging on the tablet, but write access
//! to its `/dev/bus/usb` node (android-udev).

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use rusb::{Context, Device, DeviceHandle, Direction, TransferType, UsbContext};

use crate::aoa_switch::{is_accessory, is_candidate, key, switch_device, Key, PROBE_BACKOFF};
use crate::telemetry;
use crate::transport::{Link, Poll};

const READ_CHUNK: usize = 16 * 1024;
/// One transfer blocks at most this long, so `shutdown` is noticed.
const TRANSFER_SLICE: Duration = Duration::from_millis(250);
/// A write that moves nothing for this long means the app stopped reading.
const WRITE_STALL: Duration = Duration::from_secs(5);

pub struct Aoa {
    context: Option<Context>,
    /// Devices that did not switch, left alone until then.
    backoff: HashMap<Key, Instant>,
}

impl Aoa {
    pub fn new() -> Self {
        let context = Context::new().map_err(|e| log::error!("libusb: {e}")).ok();
        Self { context, backoff: HashMap::new() }
    }

    pub fn poll(&mut self) -> Poll {
        let Some(devices) = self.context.as_ref().and_then(|c| c.devices().ok()) else { return Poll::Nothing };
        let mut present = false;
        self.backoff.retain(|_, until| *until > Instant::now());
        for dev in devices.iter() {
            let Some(k) = key(&dev) else { continue };
            let accessory = is_accessory(k.2, k.3);
            if !accessory && !is_candidate(&dev) {
                continue;
            }
            present = true;
            if self.backoff.contains_key(&k) {
                continue;
            }
            let result = if accessory { UsbLink::open(&dev).map(Some) } else { switch_device(&dev).map(|_| None) };
            match result {
                Ok(Some(link)) => {
                    telemetry::with(|t| t.usb_pid = Some(k.3));
                    return Poll::Ready(Box::new(link));
                }
                Ok(None) => log::info!("USB cihazı {:04x}:{:04x} aksesuar moduna geçiriliyor (AOA2)", k.2, k.3),
                Err(e) => {
                    let hint = match e.downcast_ref::<rusb::Error>() {
                        Some(rusb::Error::Access) => " — USB erişim izni yok (android-udev kurun)",
                        Some(rusb::Error::Busy) => " — başka bir program kullanıyor",
                        _ => "",
                    };
                    log::warn!("USB cihazı {:04x}:{:04x}: {e:#}{hint}", k.2, k.3);
                    self.backoff.insert(k, Instant::now() + if accessory { Duration::from_secs(2) } else { PROBE_BACKOFF });
                }
            }
        }
        if present { Poll::Connected } else { Poll::Nothing }
    }
}

struct Pipe {
    handle: DeviceHandle<Context>,
    ep_in: u8,
    ep_out: u8,
    max_packet: usize,
    closed: AtomicBool,
}

pub struct UsbLink {
    pipe: Arc<Pipe>,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    timeout: Option<Duration>,
}

fn io_error(e: rusb::Error) -> io::Error {
    match e {
        rusb::Error::NoDevice | rusb::Error::Io => io::Error::new(io::ErrorKind::UnexpectedEof, format!("USB cihazı çıkarıldı ({e})")),
        _ => io::Error::new(io::ErrorKind::ConnectionReset, format!("USB bulk hatası: {e}")),
    }
}

impl UsbLink {
    fn open(dev: &Device<Context>) -> Result<Self> {
        let config = dev.active_config_descriptor().context("USB yapılandırması")?;
        // Interface 0 is the accessory; 1 is adb in accessory + adb mode.
        let interface = config.interfaces().next().and_then(|i| i.descriptors().next()).context("aksesuar arayüzü yok")?;
        let find = |dir| {
            interface.endpoint_descriptors().find(|e| e.transfer_type() == TransferType::Bulk && e.direction() == dir)
        };
        let (Some(input), Some(output)) = (find(Direction::In), find(Direction::Out)) else {
            bail!("aksesuar arayüzünde bulk uç noktaları yok");
        };
        let handle = dev.open().context("açılamadı")?;
        handle.claim_interface(interface.interface_number()).context("arayüz alınamadı")?;
        Ok(Self::on(Arc::new(Pipe {
            handle,
            ep_in: input.address(),
            ep_out: output.address(),
            max_packet: output.max_packet_size().max(64) as usize,
            closed: AtomicBool::new(false),
        })))
    }

    fn on(pipe: Arc<Pipe>) -> Self {
        Self { pipe, buf: Vec::new(), pos: 0, len: 0, timeout: None }
    }

    fn check_open(&self) -> io::Result<()> {
        if self.pipe.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "bağlantı kapatıldı"));
        }
        Ok(())
    }

    /// Writes all of `data`, or fails.
    fn write_transfer(&self, mut data: &[u8]) -> io::Result<()> {
        let mut moved = Instant::now();
        while !data.is_empty() {
            self.check_open()?;
            match self.pipe.handle.write_bulk(self.pipe.ep_out, data, TRANSFER_SLICE) {
                Ok(n) => {
                    data = &data[n..];
                    moved = Instant::now();
                }
                Err(rusb::Error::Timeout | rusb::Error::Interrupted) if moved.elapsed() < WRITE_STALL => {
                    telemetry::with(|t| t.usb_write_timeouts += 1)
                }
                Err(e) => {
                    let e = io_error(e);
                    telemetry::usb_write_error(format!("bulk OUT: {e}"));
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}

impl Read for UsbLink {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.len {
            self.buf.resize(READ_CHUNK, 0);
            let start = Instant::now();
            loop {
                self.check_open()?;
                let slice = self.timeout.map_or(TRANSFER_SLICE, |t| t.min(TRANSFER_SLICE)).max(Duration::from_millis(1));
                match self.pipe.handle.read_bulk(self.pipe.ep_in, &mut self.buf, slice) {
                    Ok(0) | Err(rusb::Error::Timeout | rusb::Error::Interrupted) => {}
                    Ok(n) => {
                        (self.pos, self.len) = (0, n);
                        break;
                    }
                    Err(e) => {
                        let e = io_error(e);
                        if !self.pipe.closed.load(Ordering::Acquire) {
                            telemetry::usb_read_error(format!("bulk IN: {e}"));
                        }
                        return Err(e);
                    }
                }
                if self.timeout.is_some_and(|t| start.elapsed() >= t) {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "USB okuma zaman aşımı"));
                }
            }
        }
        let n = out.len().min(self.len - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Write for UsbLink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // Android's accessory driver waits for a short packet to end a transfer: never send one that
        // is an exact multiple of the packet size.
        let (head, tail) = split_transfer(data, self.pipe.max_packet);
        self.write_transfer(head)?;
        self.write_transfer(tail)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn split_transfer(data: &[u8], max_packet: usize) -> (&[u8], &[u8]) {
    if !data.is_empty() && data.len().is_multiple_of(max_packet) { data.split_at(data.len() - 1) } else { (data, &[]) }
}

impl Link for UsbLink {
    fn try_clone_link(&self) -> io::Result<Box<dyn Link>> {
        Ok(Box::new(Self::on(self.pipe.clone())))
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.timeout = timeout;
        Ok(())
    }

    fn shutdown(&self) {
        self.pipe.closed.store(true, Ordering::Release);
    }

    fn kind(&self) -> &'static str {
        "aoa"
    }
}

#[cfg(test)]
mod tests {
    use super::split_transfer;

    #[test]
    fn transfers_end_with_a_short_packet() {
        let d = [0u8; 1024];
        assert_eq!(split_transfer(&d, 512), (&d[..1023], &d[..1]));
        assert_eq!(split_transfer(&d[..700], 512).1.len(), 0);
        assert_eq!(split_transfer(&[], 512).0.len(), 0);
    }
}
