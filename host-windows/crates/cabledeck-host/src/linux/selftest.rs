//! `cabledeck-host selftest`: encoders, screen capture, audio and uinput, without a tablet.

use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Result};
use cabledeck_protocol::annexb;

use super::monitor::{self, MonitorSlot};
use super::{audio, gpu, gpu_select, input};
use crate::capture::Capturer;
use crate::ffenc::{Backend, OpusEncoder, PixelFormat, VideoEncoder};
use crate::session::Mode;
use crate::{video, Options};

const MODE: Mode = Mode { width: 2800, height: 1752, fps: 120, bitrate_kbps: 47_000 };

pub fn run(opts: &Options) -> Result<()> {
    let mut failed = 0;
    let mut check = |name: &str, required: bool, result: Result<String>| match result {
        Ok(t) => println!("[TAMAM] {name}: {t}"),
        Err(e) if required => {
            failed += 1;
            println!("[HATA]  {name}: {e:#}");
        }
        Err(e) => println!("[YOK]   {name}: {e:#}"),
    };
    let mut mode = MODE;
    if let Some((w, h)) = opts.resolution {
        (mode.width, mode.height) = (w, h);
    }
    mode.fps = opts.fps.unwrap_or(mode.fps);

    let mut working = 0;
    for b in Backend::PROBE_ORDER {
        let r = encoder(b, &mode);
        working += r.is_ok() as u32;
        check(b.ffmpeg_name(), false, r);
    }
    check("Video kodlayıcı", true, if working > 0 { Ok(format!("{working} tanesi çalışıyor")) } else { Err(anyhow::anyhow!("hiçbiri çalışmıyor")) });
    check("Ekran", true, capture(opts, &mode));
    check("Ses", true, sound(opts));
    check("uinput", true, input::probe().map(|()| "dokunmatik, kalem, fare, klavye".into()));
    if failed > 0 {
        bail!("{failed} test başarısız");
    }
    Ok(())
}

/// Encodes moving synthetic images and measures the time per frame.
fn encoder(b: Backend, mode: &Mode) -> Result<String> {
    ensure!(b.available(), "bu FFmpeg derlemesinde yok");
    let node = gpu::vaapi_render_node();
    let mut enc = VideoEncoder::open(b, node.as_deref(), PixelFormat::Bgr0, mode.width, mode.height, mode.fps, mode.bitrate_kbps)?;
    let stride = mode.width as usize * 4;
    let mut image = vec![0u8; stride * mode.height as usize];
    for (y, row) in image.chunks_exact_mut(stride).enumerate() {
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&[(x / 8) as u8, (y / 8) as u8, ((x ^ y) / 4) as u8, 0]);
        }
    }
    let mut packet = Vec::new();
    let (mut times, mut packets, mut keys) = (Vec::new(), 0, 0);
    const FRAMES: u64 = 120;
    for i in 0..FRAMES {
        image[i as usize * stride..][..stride * 40].fill(i as u8 * 2);
        let t = Instant::now();
        enc.submit_image(&image, stride, i * 1_000_000 / mode.fps as u64, i == 60)?;
        while let Some((_, key)) = enc.receive_into(&mut packet)? {
            packets += 1;
            if key || annexb::contains_idr(b.codec(), &packet) {
                keys += 1;
                ensure!(annexb::parameter_sets(b.codec(), &packet).is_some() || keys > 1, "ilk IDR'da SPS/PPS yok");
            }
        }
        times.push(t.elapsed());
    }
    ensure!(packets == FRAMES, "{FRAMES} kareden {packets} paket (kodlayıcı kare tutuyor)");
    ensure!(keys == 2, "istenen IDR gelmedi ({keys} IDR)");
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    Ok(format!(
        "{}x{}, kare başına ortanca {:.1} ms, %99 {:.1} ms — {}",
        mode.width,
        mode.height,
        ms(times[times.len() / 2]),
        ms(times[times.len() * 99 / 100]),
        gpu_select::encoder_gpu(b).name
    ))
}

fn capture(opts: &Options, mode: &Mode) -> Result<String> {
    let mut slot = MonitorSlot::new();
    let target = monitor::prepare(&mut slot, opts, mode)?;
    let mut cap = Capturer::new(&target, mode.fps)?;
    let mut enc = video::open_first(&video::candidates(opts.encoder, crate::gpu_select::probe_order(cap.vendor)), &cap, mode, &["hevc", "h264"])?;
    let (start, mut frames, mut late) = (Instant::now(), 0u32, Duration::ZERO);
    while start.elapsed() < Duration::from_secs(2) {
        if let Some(ts) = cap.acquire(50)? {
            late += Duration::from_micros(crate::clock::now_us().saturating_sub(ts));
            video::load_frame(&mut enc, &mut cap)?;
            video::submit_frame(&mut enc, &mut cap, ts, frames == 0)?;
            let mut buf = Vec::new();
            while enc.receive_into(&mut buf)?.is_some() {}
            frames += 1;
        }
    }
    ensure!(frames > 0, "görüntü gelmedi");
    let (received, superseded) = cap.counters();
    Ok(format!(
        "{} {}x{}: 2 sn'de {frames} kare ({received} geldi, {superseded} yenisiyle değiştirildi), yakalama yaşı ort. {:.1} ms",
        monitor::target_name(&target),
        cap.width,
        cap.height,
        late.as_secs_f64() * 1000.0 / frames as f64
    ))
}

fn sound(opts: &Options) -> Result<String> {
    OpusEncoder::open(audio::SAMPLE_RATE, audio::CHANNELS, 128_000, audio::FRAME_MS)?;
    // The default output stays as it is: only the stream itself is tried.
    let mut input = audio::Input::open(!opts.monitor_audio)?;
    input.read(100)?;
    Ok(format!("PipeWire + Opus (varsayılan çıkış: {})", audio::default_sink()?))
}
