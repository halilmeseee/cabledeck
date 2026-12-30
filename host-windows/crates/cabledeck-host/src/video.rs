//! Video thread: capture → encoder (`ffenc::Backend`) → VIDEO packets.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError};
use std::sync::Arc;

use anyhow::{Context, Result};
use cabledeck_protocol::{annexb, flags, packet_type};

use crate::capture::Capturer;
use crate::clock;
use crate::ffenc::{Backend, EncoderChoice, VideoEncoder};
use crate::monitor::Target;
use crate::pacer::FramePacer;
use crate::session::{Mode, OutPacket, Shared};

/// Encoder reopens in a row before the session gives up.
const MAX_ENCODER_RESETS: u32 = 3;
/// Latest-frame-wins: with this many VIDEO packets not yet on the wire, no new frame is taken.
/// The capture keeps only the newest image meanwhile, and the encoder never sees the skipped ones,
/// so the reference chain stays intact and no IDR (a large burst on a slow link) is needed.
const MAX_VIDEO_BACKLOG: usize = 3;
/// How often a backed-up link is looked at again.
const BACKLOG_POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// Longest wait for a new image. Capture wakes us as soon as one is there, so this only bounds how
/// late a static screen notices a keyframe request or the end of the session.
const IDLE_WAIT_MS: u32 = 33;
/// The same wait while a keyframe is due: then the last image is encoded again.
const KEYFRAME_WAIT_MS: u32 = 4;

pub struct VideoReady {
    pub width: u32,
    pub height: u32,
    pub backend: Backend,
}

#[cfg(windows)]
fn open_encoder(backend: Backend, cap: &Capturer, mode: &Mode) -> Result<VideoEncoder> {
    let open = |device| VideoEncoder::open(backend, device, cap.width, cap.height, mode.fps, mode.bitrate_kbps);
    let enc = match backend {
        // Zero-copy only: if the Intel driver refuses, NVENC comes next (gpu_select::probe_order).
        Backend::Qsv => {
            let r = open(Some(cap.device()));
            crate::telemetry::with(|t| t.qsv_error = r.as_ref().err().map(|e| format!("{e:#}")));
            if r.is_err() {
                log::warn!(
                    "Intel QSV açılamadı. Intel ekran sürücüsü güncel mi kontrol edin (oneVPL / Media SDK \
                     çalışma zamanı sürücüyle gelir; MFX -9 = çalışma zamanı bulunamadı)."
                );
            }
            r
        }
        // For machines without another encoder: a QSV session of its own, fed from system memory.
        Backend::QsvH264 => open(Some(cap.device())).or_else(|e| {
            log::warn!("h264_qsv kopyasız yol açılamadı ({e:#}); ayrı QSV oturumu deneniyor");
            open(None)
        }),
        // Captured on the NVIDIA GPU itself: NVENC takes the texture, no round trip through the CPU.
        Backend::Nvenc | Backend::NvencH264 if cap.vendor == crate::gpu::VENDOR_NVIDIA => open(Some(cap.device())).or_else(|e| {
            log::warn!("NVENC kopyasız yol açılamadı ({e:#}); kareler sistem belleğinden yüklenecek");
            open(None)
        }),
        _ => open(None),
    }?;
    let zero_copy = enc.uses_hw_frames();
    log::info!("Kare yolu ({}): {}", backend.ffmpeg_name(), if zero_copy { "sıfır-kopya" } else { "sistem belleği" });
    crate::telemetry::with(|t| t.zero_copy = Some(zero_copy));
    Ok(enc)
}

#[cfg(target_os = "linux")]
fn open_encoder(backend: Backend, cap: &Capturer, mode: &Mode) -> Result<VideoEncoder> {
    let node = crate::gpu::vaapi_render_node();
    let mut enc = VideoEncoder::open(backend, node.as_deref(), cap.format, cap.width, cap.height, mode.fps, mode.bitrate_kbps)?;
    if backend.is_vaapi() {
        match enc.surfaces().and_then(|s| cap.draw_into(Some(&s))) {
            Ok(()) => {
                log::info!("Görüntü doğrudan kodlayıcının yüzeyine çiziliyor (kopyasız)");
                return Ok(enc);
            }
            Err(e) => log::warn!("Kopyasız yol açılamadı ({e:#}); görüntü sistem belleğinden yükleniyor"),
        }
    }
    cap.draw_into(None)?;
    Ok(enc)
}

/// Moves the newest image into the encoder's input frame. Failing here ends the session.
#[cfg(windows)]
pub(crate) fn load_frame(enc: &mut VideoEncoder, cap: &mut Capturer) -> Result<()> {
    if !enc.uses_hw_frames() {
        cap.read_nv12(enc.begin_sw_frame()?)
    } else {
        let (tex, sub) = enc.begin_hw_frame()?;
        cap.copy_nv12_to(&tex, sub);
        Ok(())
    }
}

/// Encodes the loaded frame. Failing here reopens the encoder.
#[cfg(windows)]
pub(crate) fn submit_frame(enc: &mut VideoEncoder, _cap: &mut Capturer, ts: u64, force: bool) -> Result<()> {
    enc.submit(ts, force)
}

/// The encoder reads the captured image in place: nothing to move.
#[cfg(target_os = "linux")]
pub(crate) fn load_frame(_enc: &mut VideoEncoder, _cap: &mut Capturer) -> Result<()> {
    Ok(())
}

/// Encodes the newest image. Failing here reopens the encoder.
#[cfg(target_os = "linux")]
pub(crate) fn submit_frame(enc: &mut VideoEncoder, cap: &mut Capturer, ts: u64, force: bool) -> Result<()> {
    match cap.surface() {
        Some(i) => enc.submit_surface(i, ts, force),
        None => cap.with_image(|data, stride| enc.submit_image(data, stride, ts, force)),
    }
}

/// Backends to try, in order. A fixed choice (`--encoder` / `CABLEDECK_ENCODER`) is tried alone;
/// `auto` follows the adapter the monitor is captured on (`gpu_select::probe_order`).
pub(crate) fn candidates(choice: EncoderChoice, auto: Vec<Backend>) -> Vec<Backend> {
    match choice {
        EncoderChoice::Fixed(b) => vec![b],
        EncoderChoice::Auto => auto,
    }
}

/// Opens the first backend in `order` that works on this machine: a real `avcodec_open2` on the
/// capture size is the hardware test (a missing GPU/driver/runtime DLL fails here).
/// Backends whose codec the client did not advertise (`codecs`, e.g. `h264` for libx264) are skipped.
pub(crate) fn open_first(order: &[Backend], cap: &Capturer, mode: &Mode, codecs: &[&str]) -> Result<VideoEncoder> {
    let mut tried = Vec::new();
    for &b in order {
        if !codecs.contains(&b.codec()) {
            log::debug!("{}: istemci {} desteklemiyor, atlandı", b.ffmpeg_name(), b.codec());
            continue;
        }
        if !b.available() {
            log::debug!("{}: bu FFmpeg derlemesinde yok", b.ffmpeg_name());
            tried.push(format!("{} (derlemede yok)", b.ffmpeg_name()));
            continue;
        }
        match open_encoder(b, cap, mode) {
            Ok(e) => {
                if tried.is_empty() {
                    log::info!("Kodlayıcı seçildi: {}", b.ffmpeg_name());
                } else {
                    log::info!("Kodlayıcı seçildi: {} (başarısız: {})", b.ffmpeg_name(), tried.join(", "));
                }
                return Ok(e);
            }
            Err(e) => {
                log::warn!("{} donanım testi başarısız: {e:#}", b.ffmpeg_name());
                tried.push(b.ffmpeg_name().to_string());
            }
        }
    }
    anyhow::bail!("çalışan video kodlayıcı yok (denenen: {})", if tried.is_empty() { "-".into() } else { tried.join(", ") })
}

#[allow(clippy::too_many_arguments)] // thread entry: session state handed over once
pub fn run(
    target: Target,
    mode: Mode,
    choice: EncoderChoice,
    codecs: Vec<&'static str>,
    shared: Arc<Shared>,
    tx: SyncSender<OutPacket>,
    ready: Sender<Result<VideoReady>>,
    start: Receiver<()>,
) {
    let setup = || -> Result<(Capturer, VideoEncoder)> {
        let cap = Capturer::new(&target, mode.fps)?;
        let order = candidates(choice, crate::gpu_select::probe_order(cap.vendor));
        log::info!(
            "Kodlayıcı sırası (yakalama GPU'su 0x{:04X}): {}",
            cap.vendor,
            order.iter().map(|b| b.ffmpeg_name()).collect::<Vec<_>>().join(" → ")
        );
        let enc = open_first(&order, &cap, &mode, &codecs)?;
        Ok((cap, enc))
    };
    let (mut cap, mut enc) = match setup() {
        Ok(v) => {
            let _ = ready.send(Ok(VideoReady { width: v.0.width, height: v.0.height, backend: v.1.backend() }));
            v
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    log::info!(
        "Video: {}x{}@{} {} kbps, kodlayıcı {}",
        cap.width,
        cap.height,
        mode.fps,
        mode.bitrate_kbps,
        enc.backend().ffmpeg_name()
    );
    if start.recv().is_err() {
        return; // session aborted before streaming
    }
    if let Err(e) = stream(&mut cap, &mut enc, choice, &mode, &shared, &tx) {
        log::error!("video: {e:#}");
    }
    shared.abort();
}

/// Where a frame's time goes on this computer, summed over the logging interval.
#[derive(Default)]
struct Timing {
    frames: u32,
    /// From the compositor's timestamp until the encoder takes the image.
    capture_us: u64,
    /// From there until the packet is ready to send.
    encode_us: u64,
}

impl Timing {
    /// Averages in ms (capture, encode); starts over.
    fn take(&mut self) -> (f64, f64) {
        let t = std::mem::take(self);
        let ms = |us: u64| us as f64 / 1000.0 / t.frames.max(1) as f64;
        (ms(t.capture_us), ms(t.encode_us))
    }
}

fn stream(
    cap: &mut Capturer,
    enc: &mut VideoEncoder,
    choice: EncoderChoice,
    mode: &Mode,
    shared: &Shared,
    tx: &SyncSender<OutPacket>,
) -> Result<()> {
    let mut last_ts = 0u64;
    let mut param_sets: Option<Vec<u8>> = None;
    // After a dropped packet, P-frames reference missing data: skip until the next IDR.
    let mut wait_for_idr = false;
    // Consecutive encoder failures; each one reopens the encoder.
    let mut encoder_failures = 0u32;
    let mut stats = (std::time::Instant::now(), 0u32, 0usize); // (since, frames, bytes)
    let mut timing = Timing::default();
    let mut gui_stats = (std::time::Instant::now(), 0u32, 0usize); // same, 1 s window for the GUI
    // Encode no faster than the mode's refresh rate (tablet panel); see pacer.rs. A PipeWire cast is
    // already limited to that rate and wakes us per image: waiting for a slot of our own clock would
    // only add latency, so there the pacer just guards against a compositor that ignores the limit.
    let limit = if cfg!(target_os = "linux") { mode.fps + mode.fps / 8 } else { mode.fps };
    let mut pacer = FramePacer::new(limit);
    log::info!("Kare hızı sınırı: {limit} fps (aralık {} µs)", pacer.interval().as_micros());

    while !shared.stop.load(Ordering::Relaxed) {
        if gui_stats.0.elapsed().as_secs() >= 1 {
            let secs = gui_stats.0.elapsed().as_secs_f64();
            let (fps, mbps) = ((gui_stats.1 as f64 / secs).round(), (gui_stats.2 as f64 * 8.0 / secs / 1e5).round() / 10.0);
            crate::telemetry::with(|t| {
                crate::status::emit(crate::status::json!({"ev": "fps", "fps": fps, "mbps": mbps, "latency_ms": t.latency_ms}));
                t.fps_now = fps;
                t.mbps_now = mbps;
                t.encoder = Some(enc.backend().ffmpeg_name());
            });
            gui_stats = (std::time::Instant::now(), 0, 0);
        }
        if stats.0.elapsed().as_secs() >= 5 {
            let secs = stats.0.elapsed().as_secs_f64();
            let (fps, mbps) = (stats.1 as f64 / secs, stats.2 as f64 * 8.0 / secs / 1e6);
            let (capture_ms, encode_ms) = timing.take();
            log::info!("Video: {fps:.0} fps, {mbps:.1} Mbit/s, yakalama {capture_ms:.1} ms, kodlama {encode_ms:.1} ms");
            #[cfg(target_os = "linux")]
            {
                let (received, superseded) = cap.counters();
                log::debug!("Yakalama: toplam {received} görüntü geldi, {superseded} yenisiyle değiştirildi");
            }
            crate::telemetry::with(|t| {
                t.fps_avg5 = Some((fps * 10.0).round() / 10.0);
                t.mbps_avg5 = Some((mbps * 10.0).round() / 10.0);
                t.capture_ms = Some((capture_ms * 10.0).round() / 10.0);
                t.encode_ms = Some((encode_ms * 10.0).round() / 10.0);
            });
            stats = (std::time::Instant::now(), 0, 0);
        }
        pacer.wait();
        // A requested keyframe goes out anyway: the writer drops every queued frame older than it.
        if shared.video_queued.load(Ordering::Acquire) >= MAX_VIDEO_BACKLOG && !shared.force_keyframe.load(Ordering::Acquire) {
            std::thread::sleep(BACKLOG_POLL);
            continue;
        }
        let force = shared.force_keyframe.swap(false, Ordering::AcqRel);
        let acquired = cap.acquire(if force { KEYFRAME_WAIT_MS } else { IDLE_WAIT_MS })?;
        if cap.take_reset() {
            // Duplication was re-created (Win+Shift+S, UAC...): the next frame goes out as an IDR,
            // and the writer drops every queued frame older than it (drop_stale_video).
            shared.force_keyframe.store(true, Ordering::Release);
        }
        let ts = match acquired {
            Some(ts) => ts,
            // Static screen but a keyframe was requested: re-encode the last image.
            None if force && cap.has_image() => clock::now_us(),
            None => {
                if force {
                    shared.force_keyframe.store(true, Ordering::Release);
                }
                continue;
            }
        };
        let ts = ts.max(last_ts + 1);
        last_ts = ts;
        pacer.frame_taken(std::time::Instant::now());

        let taken_us = clock::now_us();
        if acquired.is_some() {
            timing.capture_us += taken_us.saturating_sub(ts);
            timing.frames += 1;
        }
        load_frame(enc, cap)?;
        if let Err(e) = submit_frame(enc, cap, ts, force) {
            // A rejected frame (e.g. QSV dropping an IDR that overflows its HRD buffer) must not
            // end the session: that detaches the virtual monitor and resets the display layout.
            // A fresh encoder starts with an IDR, which is what the client is waiting for anyway.
            encoder_failures += 1;
            if encoder_failures > MAX_ENCODER_RESETS {
                return Err(e).context("encode (kodlayıcı tekrar tekrar başarısız)");
            }
            log::warn!("encode: {e:#}; kodlayıcı yeniden açılıyor ({encoder_failures}/{MAX_ENCODER_RESETS})");
            // Same codec only: the client was already configured for it (config.video.codec).
            // A fixed --encoder never falls over to another backend.
            let (old, codec) = (enc.backend(), enc.backend().codec());
            let order: Vec<Backend> = std::iter::once(old)
                .chain(candidates(choice, crate::gpu_select::probe_order(cap.vendor)).into_iter().filter(|b| *b != old && b.codec() == codec))
                .collect();
            *enc = open_first(&order, cap, mode, &[codec]).context("kodlayıcı yeniden açılamadı")?;
            if enc.backend() != old {
                param_sets = None;
                crate::gpu_select::emit_encoder(enc.backend());
                let gpu = crate::gpu_select::encoder_gpu(enc.backend());
                crate::telemetry::with(|t| t.gpu = format!("{} • {}", gpu.name, gpu.kind));
            }
            wait_for_idr = true;
            shared.force_keyframe.store(true, Ordering::Release);
            continue;
        }
        encoder_failures = 0;

        loop {
            // Pooled buffer: the writer returns it after the socket write (no per-frame malloc).
            let mut data = shared.pool.get();
            let Some((pts, encoder_key)) = enc.receive_into(&mut data)? else {
                shared.pool.put(data);
                break;
            };
            let codec = enc.backend().codec();
            let key = encoder_key || annexb::contains_idr(codec, &data);
            if key {
                // PROTOCOL §3.1: every keyframe carries VPS+SPS+PPS (H.264: SPS+PPS) in-band.
                match annexb::parameter_sets(codec, &data) {
                    Some(ps) => param_sets = Some(ps),
                    None => {
                        if let Some(ps) = &param_sets {
                            let mut v = shared.pool.get();
                            v.extend_from_slice(ps);
                            v.extend_from_slice(&data);
                            shared.pool.put(std::mem::replace(&mut data, v));
                        } else {
                            log::warn!("IDR paketinde parametre kümeleri (VPS/SPS/PPS) yok");
                        }
                    }
                }
                wait_for_idr = false;
            } else if wait_for_idr {
                shared.pool.put(data);
                continue;
            }
            timing.encode_us += clock::now_us().saturating_sub(taken_us);
            stats.1 += 1;
            stats.2 += data.len();
            gui_stats.1 += 1;
            gui_stats.2 += data.len();
            crate::telemetry::with(|t| {
                t.frames += 1;
                t.last_frame = Some(std::time::Instant::now());
            });
            let packet = OutPacket {
                packet_type: packet_type::VIDEO,
                flags: if key { flags::KEYFRAME } else { 0 },
                timestamp_us: pts.max(0) as u64,
                payload: data,
            };
            // Count before sending so the writer's decrement can never underflow.
            shared.video_queued.fetch_add(1, Ordering::AcqRel);
            match tx.try_send(packet) {
                Ok(()) => {}
                Err(TrySendError::Full(p)) => {
                    shared.video_queued.fetch_sub(1, Ordering::AcqRel);
                    shared.pool.put(p.payload);
                    log::debug!("gönderim kuyruğu dolu; kare atlandı, IDR isteniyor");
                    wait_for_idr = true;
                    shared.force_keyframe.store(true, Ordering::Release);
                }
                Err(TrySendError::Disconnected(_)) => return Ok(()),
            }
        }
    }
    Ok(())
}
