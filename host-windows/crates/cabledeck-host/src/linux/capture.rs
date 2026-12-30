//! Screen capture: a PipeWire screen-cast node (`csrc/ud_pipewire.c`), as DMA-BUFs converted to NV12
//! on the GPU (`csrc/ud_gl.c`), if possible right in the encoder's surfaces, or in shared memory where that does not work. The encoder reads the
//! newest image in place; images that were not taken in time are skipped.

use std::ffi::{c_char, c_void, CStr};
use std::os::fd::IntoRawFd;
use std::ptr::{self, NonNull};

use anyhow::{bail, Context, Result};

use super::monitor::Target;
use crate::ffenc::{PixelFormat, Surface, Surfaces};

const OPEN_TIMEOUT_MS: i32 = 5000;
/// A compositor that offers no DMA-BUF does not answer at all.
const DMABUF_TIMEOUT_MS: i32 = 2000;
/// `shm`: never use DMA-BUFs (diagnosis).
const CAPTURE_ENV: &str = "CABLEDECK_CAPTURE";

#[repr(C)]
struct UdPwImage {
    data: *const u8,
    stride: i32,
    pts_us: i64,
}

extern "C" {
    fn ud_pwv_open(node: u32, fd: i32, width: i32, height: i32, fps: i32, dmabuf: i32, timeout_ms: i32, out: *mut *mut c_void, err: *mut c_char, errlen: i32) -> i32;
    fn ud_pwv_info(v: *mut c_void, w: *mut i32, h: *mut i32, format: *mut i32, received: *mut u64, superseded: *mut u64);
    fn ud_pwv_acquire(v: *mut c_void, timeout_ms: i32, pts_us: *mut i64, err: *mut c_char, errlen: i32) -> i32;
    fn ud_pwv_set_surfaces(v: *mut c_void, surfaces: *const Surface, err: *mut c_char, errlen: i32) -> i32;
    fn ud_pwv_surface(v: *mut c_void) -> i32;
    fn ud_pwv_lock(v: *mut c_void, img: *mut UdPwImage) -> i32;
    fn ud_pwv_unlock(v: *mut c_void);
    fn ud_pwv_close(v: *mut c_void);
}

pub(super) fn c_message(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned()
}

pub struct Capturer {
    raw: NonNull<c_void>,
    /// Encoded size: the image's, rounded down to even.
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    /// The compositor's GPU plays no role in picking the encoder here.
    pub vendor: u32,
    image: (i32, i32),
    has_image: bool,
}

// Used on the video thread only; the PipeWire side has its own lock.
unsafe impl Send for Capturer {}

struct Info {
    size: (i32, i32),
    format: i32,
    received: u64,
    superseded: u64,
}

fn info(raw: NonNull<c_void>) -> Info {
    let mut i = Info { size: (0, 0), format: 0, received: 0, superseded: 0 };
    unsafe { ud_pwv_info(raw.as_ptr(), &mut i.size.0, &mut i.size.1, &mut i.format, &mut i.received, &mut i.superseded) };
    i
}

impl Capturer {
    pub fn new(target: &Target, fps: u32) -> Result<Self> {
        if std::env::var(CAPTURE_ENV).as_deref() != Ok("shm") {
            match Self::open(target, fps, true) {
                Ok(c) => return Ok(c),
                Err(e) => log::warn!("DMA-BUF ile yakalama olmadı ({e:#}); paylaşılan bellek kullanılıyor"),
            }
        }
        Self::open(target, fps, false)
    }

    fn open(target: &Target, fps: u32, dmabuf: bool) -> Result<Self> {
        let fd = match &target.remote {
            Some(r) => r.open()?.into_raw_fd(),
            None => -1,
        };
        let timeout = if dmabuf { DMABUF_TIMEOUT_MS } else { OPEN_TIMEOUT_MS };
        let (w, h) = (target.size.0 as i32, target.size.1 as i32);
        let (mut out, mut err) = (ptr::null_mut(), [0 as c_char; 256]);
        if unsafe { ud_pwv_open(target.node, fd, w, h, fps as i32, dmabuf as i32, timeout, &mut out, err.as_mut_ptr(), err.len() as i32) } < 0 {
            bail!("ekran yakalama açılamadı: {}", c_message(&err));
        }
        let raw = NonNull::new(out).expect("non-null capture");
        let i = info(raw);
        let format = match i.format {
            0 => PixelFormat::Nv12,
            2 => PixelFormat::Rgb0,
            _ => PixelFormat::Bgr0,
        };
        log::info!("Yakalama: PipeWire düğümü {}, {}x{} {format:?} ({})", target.node, i.size.0, i.size.1, if dmabuf { "DMA-BUF" } else { "paylaşılan bellek" });
        Ok(Self {
            raw,
            width: i.size.0 as u32 & !1,
            height: i.size.1 as u32 & !1,
            format,
            vendor: 0,
            image: i.size,
            has_image: false,
        })
    }

    /// Waits for a newer image; returns its capture time (`clock::now_us` base).
    pub fn acquire(&mut self, timeout_ms: u32) -> Result<Option<u64>> {
        let (mut pts, mut err) = (0i64, [0 as c_char; 256]);
        match unsafe { ud_pwv_acquire(self.raw.as_ptr(), timeout_ms as i32, &mut pts, err.as_mut_ptr(), err.len() as i32) } {
            0 => return Ok(None),
            1 => {}
            _ => bail!("ekran yayını bitti: {}", c_message(&err)),
        }
        let size = info(self.raw).size;
        if size != self.image {
            bail!("ekran boyutu değişti ({}x{} → {}x{}); oturum yeniden kuruluyor", self.image.0, self.image.1, size.0, size.1);
        }
        self.has_image = true;
        Ok(Some(pts as u64))
    }

    pub fn has_image(&self) -> bool {
        self.has_image
    }

    /// PipeWire casts survive mode switches and lock screens; nothing is ever re-created here.
    pub fn take_reset(&mut self) -> bool {
        false
    }

    /// Images received, and how many of them were replaced by a newer one before being taken.
    pub fn counters(&self) -> (u64, u64) {
        let i = info(self.raw);
        (i.received, i.superseded)
    }

    /// From now on images are drawn into the encoder's surfaces; `None`: into system memory. The newest
    /// image comes again from `acquire`. An error leaves them in system memory.
    pub fn draw_into(&self, surfaces: Option<&Surfaces>) -> Result<()> {
        let mut err = [0 as c_char; 256];
        let s = surfaces.map_or(ptr::null(), |s| s.as_ptr());
        if unsafe { ud_pwv_set_surfaces(self.raw.as_ptr(), s, err.as_mut_ptr(), err.len() as i32) } < 0 {
            bail!("{}", c_message(&err));
        }
        Ok(())
    }

    /// The encoder surface that holds the last acquired image, unless it is in system memory.
    pub fn surface(&self) -> Option<usize> {
        usize::try_from(unsafe { ud_pwv_surface(self.raw.as_ptr()) }).ok()
    }

    /// Runs `f` on the last acquired image (pixels, bytes per row).
    pub fn with_image<T>(&mut self, f: impl FnOnce(&[u8], usize) -> Result<T>) -> Result<T> {
        struct Unlock(NonNull<c_void>);
        impl Drop for Unlock {
            fn drop(&mut self) {
                unsafe { ud_pwv_unlock(self.0.as_ptr()) }
            }
        }
        let mut img = UdPwImage { data: ptr::null(), stride: 0, pts_us: 0 };
        if unsafe { ud_pwv_lock(self.raw.as_ptr(), &mut img) } == 0 {
            bail!("yakalanmış görüntü yok");
        }
        let _unlock = Unlock(self.raw);
        let stride = usize::try_from(img.stride).context("ters görüntü desteklenmiyor")?;
        // The C side checked stride × height against the mapped size when the image arrived.
        f(unsafe { std::slice::from_raw_parts(img.data, stride * self.format.rows(self.height)) }, stride)
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        let (received, superseded) = self.counters();
        log::debug!("Yakalama bitti: {received} görüntü geldi, {superseded} yenisiyle değiştirildi");
        unsafe { ud_pwv_close(self.raw.as_ptr()) }
    }
}
