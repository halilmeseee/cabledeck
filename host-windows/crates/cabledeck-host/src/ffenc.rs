//! Safe wrappers over `csrc/ud_ffmpeg.c`.

use std::ffi::{c_char, c_void, CStr};
use std::ptr::{self, NonNull};

use anyhow::{bail, Result};
#[cfg(windows)]
use windows::core::Interface;
#[cfg(windows)]
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

#[repr(C)]
struct UdPacket {
    data: *const u8,
    size: i32,
    pts: i64,
    keyframe: i32,
}

impl UdPacket {
    fn empty() -> Self {
        Self { data: ptr::null(), size: 0, pts: 0, keyframe: 0 }
    }
}

extern "C" {
    fn ud_ff_init(verbose: i32);
    fn ud_ff_version() -> *const c_char;
    fn ud_ff_strerror(code: i32, buf: *mut c_char, len: i32);
    fn ud_venc_available(backend: i32) -> i32;

    fn ud_venc_open(
        backend: i32,
        device: *mut c_void,
        src_format: i32,
        w: i32,
        h: i32,
        fps: i32,
        kbps: i32,
        out: *mut *mut c_void,
        err: *mut c_char,
        errlen: i32,
    ) -> i32;
    #[cfg(windows)]
    fn ud_venc_hw_begin_frame(e: *mut c_void, texture: *mut *mut c_void, subresource: *mut i32) -> i32;
    #[cfg(target_os = "linux")]
    fn ud_venc_surfaces(e: *mut c_void, out: *mut Surface) -> i32;
    #[cfg(target_os = "linux")]
    fn ud_venc_submit_surface(e: *mut c_void, i: i32, pts_us: i64, force_idr: i32) -> i32;
    #[cfg(target_os = "linux")]
    fn ud_venc_submit_image(e: *mut c_void, data: *const u8, stride: i32, pts_us: i64, force_idr: i32) -> i32;
    #[cfg(windows)]
    fn ud_venc_sw_begin_frame(e: *mut c_void, y: *mut *mut u8, ys: *mut i32, uv: *mut *mut u8, uvs: *mut i32) -> i32;
    #[cfg(windows)]
    fn ud_venc_submit(e: *mut c_void, pts_us: i64, force_idr: i32) -> i32;
    fn ud_venc_receive(e: *mut c_void, pkt: *mut UdPacket) -> i32;
    fn ud_venc_close(e: *mut c_void);

    fn ud_aenc_open(
        sample_rate: i32,
        channels: i32,
        bitrate: i32,
        frame_ms: i32,
        out: *mut *mut c_void,
        frame_size: *mut i32,
        err: *mut c_char,
        errlen: i32,
    ) -> i32;
    fn ud_aenc_submit(e: *mut c_void, samples: *const f32, nb_samples: i32, pts: i64) -> i32;
    fn ud_aenc_receive(e: *mut c_void, pkt: *mut UdPacket) -> i32;
    fn ud_aenc_close(e: *mut c_void);
}

pub fn init(verbose: bool) {
    unsafe { ud_ff_init(verbose as i32) }
}

pub fn version() -> String {
    unsafe { CStr::from_ptr(ud_ff_version()).to_string_lossy().into_owned() }
}

fn av_err(code: i32) -> String {
    let mut buf = [0 as c_char; 128];
    unsafe {
        ud_ff_strerror(code, buf.as_mut_ptr(), buf.len() as i32);
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

fn check(code: i32, what: &str) -> Result<i32> {
    if code < 0 {
        bail!("{what}: {} ({code})", av_err(code));
    }
    Ok(code)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Intel Quick Sync, `hevc_qsv` (zero-copy from the capture device)
    #[cfg(windows)]
    Qsv,
    /// NVIDIA NVENC, `hevc_nvenc`
    Nvenc,
    /// AMD AMF, `hevc_amf`
    #[cfg(windows)]
    Amf,
    /// AMD AMF, `h264_amf`
    #[cfg(windows)]
    AmfH264,
    /// NVIDIA NVENC, `h264_nvenc`
    NvencH264,
    /// Intel Quick Sync, `h264_qsv`
    #[cfg(windows)]
    QsvH264,
    /// Intel / AMD through VA-API, `hevc_vaapi`
    #[cfg(target_os = "linux")]
    Vaapi,
    /// Intel / AMD through VA-API, `h264_vaapi`
    #[cfg(target_os = "linux")]
    VaapiH264,
    /// Software H.264, `libx264` (last resort; the client must accept h264)
    X264,
}

impl Backend {
    /// Automatic probe order: fastest hardware HEVC first, software last.
    #[cfg(windows)]
    pub const PROBE_ORDER: [Backend; 7] =
        [Backend::Qsv, Backend::QsvH264, Backend::Nvenc, Backend::NvencH264, Backend::Amf, Backend::AmfH264, Backend::X264];
    /// Automatic probe order: the integrated GPU (it already draws the desktop, so no image has to be
    /// copied, and an NVIDIA GPU can stay asleep), NVENC, software.
    #[cfg(target_os = "linux")]
    pub const PROBE_ORDER: [Backend; 5] =
        [Backend::Vaapi, Backend::VaapiH264, Backend::NvencH264, Backend::Nvenc, Backend::X264];

    /// Values of `--encoder`, besides `auto`.
    #[cfg(windows)]
    pub const NAMES: &str = "qsv|qsv-h264|nvenc|nvenc-h264|amf|amf-h264|x264";
    #[cfg(target_os = "linux")]
    pub const NAMES: &str = "vaapi|vaapi-h264|nvenc|nvenc-hevc|x264";

    /// `UD_BACKEND_*` in ud_ffmpeg.c.
    fn raw(self) -> i32 {
        match self {
            #[cfg(windows)]
            Backend::Qsv => 0,
            Backend::Nvenc => 1,
            #[cfg(windows)]
            Backend::Amf => 2,
            Backend::X264 => 3,
            Backend::NvencH264 => 4,
            #[cfg(windows)]
            Backend::QsvH264 => 7,
            #[cfg(windows)]
            Backend::AmfH264 => 8,
            #[cfg(target_os = "linux")]
            Backend::VaapiH264 => 5,
            #[cfg(target_os = "linux")]
            Backend::Vaapi => 6,
        }
    }

    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            #[cfg(windows)]
            Backend::Qsv => "hevc_qsv",
            Backend::Nvenc => "hevc_nvenc",
            #[cfg(windows)]
            Backend::Amf => "hevc_amf",
            Backend::X264 => "libx264",
            Backend::NvencH264 => "h264_nvenc",
            #[cfg(windows)]
            Backend::QsvH264 => "h264_qsv",
            #[cfg(windows)]
            Backend::AmfH264 => "h264_amf",
            #[cfg(target_os = "linux")]
            Backend::VaapiH264 => "h264_vaapi",
            #[cfg(target_os = "linux")]
            Backend::Vaapi => "hevc_vaapi",
        }
    }

    /// Codec name used in PROTOCOL `config.video.codec`.
    pub fn codec(self) -> &'static str {
        if self.ffmpeg_name().starts_with("hevc") { "hevc" } else { "h264" }
    }

    /// Parses [`Self::NAMES`] (also the FFmpeg encoder names).
    #[cfg(windows)]
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "qsv" | "hevc_qsv" => Some(Backend::Qsv),
            "nvenc" | "hevc_nvenc" => Some(Backend::Nvenc),
            "amf" | "hevc_amf" => Some(Backend::Amf),
            "amf-h264" | "h264_amf" => Some(Backend::AmfH264),
            "qsv-h264" | "h264_qsv" => Some(Backend::QsvH264),
            "nvenc-h264" | "h264_nvenc" => Some(Backend::NvencH264),
            "x264" | "libx264" | "h264" => Some(Backend::X264),
            _ => None,
        }
    }

    /// Parses [`Self::NAMES`] (also the FFmpeg encoder names).
    #[cfg(target_os = "linux")]
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nvenc" | "h264_nvenc" => Some(Backend::NvencH264),
            "nvenc-hevc" | "hevc_nvenc" => Some(Backend::Nvenc),
            "vaapi" | "hevc_vaapi" => Some(Backend::Vaapi),
            "vaapi-h264" | "h264_vaapi" => Some(Backend::VaapiH264),
            "x264" | "libx264" => Some(Backend::X264),
            _ => None,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn is_vaapi(self) -> bool {
        matches!(self, Backend::Vaapi | Backend::VaapiH264)
    }

    pub fn available(self) -> bool {
        unsafe { ud_venc_available(self.raw()) != 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderChoice {
    /// Probe `gpu_select::probe_order` of the capture adapter and keep the first that opens.
    Auto,
    /// Only this backend (`--encoder` or `CABLEDECK_ENCODER`).
    Fixed(Backend),
}

/// Env var that selects the encoder by hand: `auto` or one of [`Backend::NAMES`].
pub const ENCODER_ENV: &str = "CABLEDECK_ENCODER";

impl EncoderChoice {
    pub fn parse(s: &str) -> Option<Self> {
        if s.trim().eq_ignore_ascii_case("auto") {
            return Some(EncoderChoice::Auto);
        }
        Backend::parse(s).map(EncoderChoice::Fixed)
    }

    /// `CABLEDECK_ENCODER` if set and valid, else `Auto`.
    pub fn from_env() -> Self {
        match std::env::var(ENCODER_ENV) {
            Ok(v) if !v.trim().is_empty() => Self::parse(&v).unwrap_or_else(|| {
                log::warn!("{ENCODER_ENV}={v:?} tanınmadı (auto|{}); auto kullanılıyor", Backend::NAMES);
                EncoderChoice::Auto
            }),
            _ => EncoderChoice::Auto,
        }
    }
}

#[cfg(windows)]
pub struct EncodedPacket {
    pub data: Vec<u8>,
    pub keyframe: bool,
}

#[cfg(windows)]
pub struct Nv12Planes<'a> {
    pub y: &'a mut [u8],
    pub y_stride: usize,
    pub uv: &'a mut [u8],
    pub uv_stride: usize,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Plane {
    fd: i32,
    offset: i32,
    stride: i32,
    fourcc: u32,
    modifier: u64,
}

/// An input surface of the encoder that the capture can draw into (`UdSurface` in ud_surface.h).
#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Surface {
    y: Plane,
    uv: Plane,
}

/// `UD_SURFACES`
#[cfg(target_os = "linux")]
pub type Surfaces = [Surface; 3];

/// Layout of the images the capture delivers (`UD_FMT_*` in ud_ffmpeg.c).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// Chroma rows right after the luma rows, same stride.
    Nv12 = 0,
    Bgr0 = 1,
    Rgb0 = 2,
}

#[cfg(target_os = "linux")]
impl PixelFormat {
    pub fn row_bytes(self, width: u32) -> usize {
        width as usize * if self == PixelFormat::Nv12 { 1 } else { 4 }
    }

    pub fn rows(self, height: u32) -> usize {
        height as usize * if self == PixelFormat::Nv12 { 3 } else { 2 } / 2
    }
}

pub struct VideoEncoder {
    raw: NonNull<c_void>,
    backend: Backend,
    height: u32,
    /// Input frames are D3D11 textures (`begin_hw_frame`) rather than system memory.
    #[cfg(windows)]
    hw_frames: bool,
    #[cfg(target_os = "linux")]
    width: u32,
    #[cfg(target_os = "linux")]
    format: PixelFormat,
}

// The encoder is created and used on the video thread only; moving it is fine.
unsafe impl Send for VideoEncoder {}

impl VideoEncoder {
    /// `device`: the capture device; QSV and (NVIDIA) NVENC then take its textures.
    /// `None`: system-memory input (QSV opens its own session).
    #[cfg(windows)]
    pub fn open(backend: Backend, device: Option<&ID3D11Device>, width: u32, height: u32, fps: u32, kbps: u32) -> Result<Self> {
        let dev = device.map_or(ptr::null_mut(), |d| d.as_raw());
        let raw = Self::open_raw(backend, dev, 0, width, height, fps, kbps)?;
        let hw_frames = device.is_some() && !matches!(backend, Backend::Amf | Backend::AmfH264 | Backend::X264);
        Ok(Self { raw, backend, height, hw_frames })
    }

    #[cfg(windows)]
    pub fn uses_hw_frames(&self) -> bool {
        self.hw_frames
    }

    /// `render_node` (`/dev/dri/renderD*`) is used by VA-API only.
    #[cfg(target_os = "linux")]
    pub fn open(backend: Backend, render_node: Option<&CStr>, format: PixelFormat, width: u32, height: u32, fps: u32, kbps: u32) -> Result<Self> {
        let dev = render_node.map_or(ptr::null_mut(), |n| n.as_ptr() as *mut c_void);
        let raw = Self::open_raw(backend, dev, format as i32, width, height, fps, kbps)?;
        Ok(Self { raw, backend, height, width, format })
    }

    fn open_raw(backend: Backend, device: *mut c_void, format: i32, width: u32, height: u32, fps: u32, kbps: u32) -> Result<NonNull<c_void>> {
        let mut out = ptr::null_mut();
        let mut err = [0 as c_char; 512];
        let rc = unsafe {
            ud_venc_open(
                backend.raw(),
                device,
                format,
                width as i32,
                height as i32,
                fps as i32,
                kbps as i32,
                &mut out,
                err.as_mut_ptr(),
                err.len() as i32,
            )
        };
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
            bail!("{} açılamadı: {msg}", backend.ffmpeg_name());
        }
        Ok(NonNull::new(out).expect("non-null encoder"))
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    #[cfg(windows)]
    /// QSV / NVENC zero-copy: the D3D11 texture (+ array slice) that backs the next input frame.
    pub fn begin_hw_frame(&mut self) -> Result<(ID3D11Texture2D, u32)> {
        let mut tex = ptr::null_mut();
        let mut sub = 0i32;
        check(unsafe { ud_venc_hw_begin_frame(self.raw.as_ptr(), &mut tex, &mut sub) }, "D3D11 frame alloc")?;
        let texture = unsafe { ID3D11Texture2D::from_raw_borrowed(&tex) }
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("encoder frame has no D3D11 texture"))?;
        Ok((texture, sub as u32))
    }

    #[cfg(windows)]
    /// NVENC / AMF / x264: writable system-memory NV12 planes for the next input frame.
    pub fn begin_sw_frame(&mut self) -> Result<Nv12Planes<'_>> {
        let (mut y, mut ys, mut uv, mut uvs) = (ptr::null_mut(), 0i32, ptr::null_mut(), 0i32);
        check(unsafe { ud_venc_sw_begin_frame(self.raw.as_ptr(), &mut y, &mut ys, &mut uv, &mut uvs) }, "NV12 frame")?;
        let h = self.height as usize;
        unsafe {
            Ok(Nv12Planes {
                y: std::slice::from_raw_parts_mut(y, ys as usize * h),
                y_stride: ys as usize,
                uv: std::slice::from_raw_parts_mut(uv, uvs as usize * h.div_ceil(2)),
                uv_stride: uvs as usize,
            })
        }
    }

    /// Surfaces to draw into for [`Self::submit_surface`], valid while this encoder lives. VA-API only.
    #[cfg(target_os = "linux")]
    pub fn surfaces(&mut self) -> Result<Surfaces> {
        let mut out = Surfaces::default();
        check(unsafe { ud_venc_surfaces(self.raw.as_ptr(), out.as_mut_ptr()) }, "VA-API yüzeyleri")?;
        Ok(out)
    }

    #[cfg(target_os = "linux")]
    pub fn submit_surface(&mut self, index: usize, pts_us: u64, force_idr: bool) -> Result<()> {
        let code = unsafe { ud_venc_submit_surface(self.raw.as_ptr(), index as i32, pts_us as i64, force_idr as i32) };
        check(code, "avcodec_send_frame").map(drop)
    }

    /// Encodes one image in place (no copy on our side; see `ud_venc_submit_image`).
    #[cfg(target_os = "linux")]
    pub fn submit_image(&mut self, data: &[u8], stride: usize, pts_us: u64, force_idr: bool) -> Result<()> {
        anyhow::ensure!(
            stride >= self.format.row_bytes(self.width) && data.len() >= stride * self.format.rows(self.height),
            "görüntü {}x{} için küçük (satır {stride}, {} bayt)",
            self.width,
            self.height,
            data.len()
        );
        check(
            unsafe { ud_venc_submit_image(self.raw.as_ptr(), data.as_ptr(), stride as i32, pts_us as i64, force_idr as i32) },
            "avcodec_send_frame",
        )?;
        Ok(())
    }

    #[cfg(windows)]
    pub fn submit(&mut self, pts_us: u64, force_idr: bool) -> Result<()> {
        check(unsafe { ud_venc_submit(self.raw.as_ptr(), pts_us as i64, force_idr as i32) }, "avcodec_send_frame")?;
        Ok(())
    }

    #[cfg(windows)]
    pub fn receive(&mut self) -> Result<Option<EncodedPacket>> {
        let mut data = Vec::new();
        Ok(self.receive_into(&mut data)?.map(|(_, keyframe)| EncodedPacket { data, keyframe }))
    }

    /// Like [`Self::receive`], but copies the packet into `buf` (cleared first; a pooled buffer
    /// keeps its capacity). Returns (pts, keyframe).
    pub fn receive_into(&mut self, buf: &mut Vec<u8>) -> Result<Option<(i64, bool)>> {
        let mut p = UdPacket::empty();
        let rc = check(unsafe { ud_venc_receive(self.raw.as_ptr(), &mut p) }, "avcodec_receive_packet")?;
        if rc == 1 {
            return Ok(None);
        }
        buf.clear();
        buf.extend_from_slice(unsafe { std::slice::from_raw_parts(p.data, p.size as usize) });
        Ok(Some((p.pts, p.keyframe != 0)))
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        unsafe { ud_venc_close(self.raw.as_ptr()) }
    }
}

pub struct OpusEncoder {
    raw: NonNull<c_void>,
    frame_size: usize,
    channels: usize,
}

unsafe impl Send for OpusEncoder {}

impl OpusEncoder {
    pub fn open(sample_rate: u32, channels: u32, bitrate: u32, frame_ms: u32) -> Result<Self> {
        let mut out = ptr::null_mut();
        let mut frame_size = 0i32;
        let mut err = [0 as c_char; 512];
        let rc = unsafe {
            ud_aenc_open(
                sample_rate as i32,
                channels as i32,
                bitrate as i32,
                frame_ms as i32,
                &mut out,
                &mut frame_size,
                err.as_mut_ptr(),
                err.len() as i32,
            )
        };
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
            bail!("libopus açılamadı: {msg}");
        }
        Ok(Self { raw: NonNull::new(out).unwrap(), frame_size: frame_size as usize, channels: channels as usize })
    }

    /// Samples per channel per Opus packet (480 for 10 ms at 48 kHz).
    pub fn frame_size(&self) -> usize {
        self.frame_size
    }

    pub fn submit(&mut self, interleaved: &[f32], pts: i64) -> Result<()> {
        assert_eq!(interleaved.len(), self.frame_size * self.channels);
        check(
            unsafe { ud_aenc_submit(self.raw.as_ptr(), interleaved.as_ptr(), self.frame_size as i32, pts) },
            "opus send_frame",
        )?;
        Ok(())
    }

    /// Copies the next Opus packet into `buf` (cleared first). `false` when none is ready.
    pub fn receive_into(&mut self, buf: &mut Vec<u8>) -> Result<bool> {
        let mut p = UdPacket::empty();
        let rc = check(unsafe { ud_aenc_receive(self.raw.as_ptr(), &mut p) }, "opus receive_packet")?;
        if rc == 1 {
            return Ok(false);
        }
        buf.clear();
        buf.extend_from_slice(unsafe { std::slice::from_raw_parts(p.data, p.size as usize) });
        Ok(true)
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        unsafe { ud_aenc_close(self.raw.as_ptr()) }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    fn nvidia_device() -> Option<ID3D11Device> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let adapter = (0..).map_while(|i| factory.EnumAdapters1(i).ok()).find(|a| {
                a.GetDesc1().is_ok_and(|d| d.VendorId == crate::gpu::VENDOR_NVIDIA)
            })?;
            let mut device = None;
            D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None).ok()?;
            device
        }
    }

    /// The fallback when QSV cannot use the capture device: its own session, system-memory input.
    /// Passes without doing anything on a machine without an Intel GPU.
    #[test]
    fn qsv_encodes_system_memory_frames() {
        let adapters = crate::gpu::enumerate_adapters().unwrap_or_default();
        if !adapters.iter().any(|a| a.vendor_id == crate::gpu::VENDOR_INTEL) {
            return;
        }
        for backend in [Backend::Qsv, Backend::QsvH264] {
            let mut enc = VideoEncoder::open(backend, None, 1920, 1200, 120, 40_000).unwrap();
            assert!(!enc.uses_hw_frames());
            let mut packets = 0;
            for i in 0..30u64 {
                let p = enc.begin_sw_frame().unwrap();
                p.y.fill(16);
                p.uv.fill(128);
                enc.submit(i * 8_333, false).unwrap();
                while enc.receive().unwrap().is_some() {
                    packets += 1;
                }
            }
            assert_eq!(packets, 30, "{}", backend.ffmpeg_name());
        }
    }

    /// Zero-copy NVENC input: passes without doing anything on a machine without an NVIDIA GPU.
    #[test]
    fn nvenc_encodes_d3d11_textures() {
        let Some(device) = nvidia_device() else { return };
        let mut enc = VideoEncoder::open(Backend::Nvenc, Some(&device), 1280, 720, 60, 8_000).unwrap();
        assert!(enc.uses_hw_frames());
        let (mut packets, mut first_key) = (0, false);
        for i in 0..30u64 {
            enc.begin_hw_frame().unwrap();
            enc.submit(i * 16_667, false).unwrap();
            while let Some(p) = enc.receive().unwrap() {
                first_key |= packets == 0 && p.keyframe;
                packets += 1;
            }
        }
        assert_eq!(packets, 30, "one packet per frame, no encoder-side queue");
        assert!(first_key);
    }
}
