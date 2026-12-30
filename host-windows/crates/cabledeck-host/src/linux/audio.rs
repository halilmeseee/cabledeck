//! Audio thread: PipeWire → Opus 48 kHz stereo → AUDIO packets.
//!
//! While audio is shared the host provides a virtual speaker, "CableDeck", and makes it the default
//! output, so sound moves from the computer to the tablet (like audio_route.rs on Windows). With
//! `--monitor-audio`, or when that fails, it captures what the current speaker plays instead.

use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;
use std::process::Command;
use std::ptr::{self, NonNull};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use cabledeck_protocol::{packet_type, AudioConfig};

use super::capture::c_message;
use crate::ffenc::OpusEncoder;
use crate::session::{OutPacket, Shared};
use crate::Options;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
pub const FRAME_MS: u32 = 10;
const BITRATE: u32 = 128_000;
/// `UD_PENDING_MAX` in ud_pipewire.c.
const READ_MAX: usize = SAMPLE_RATE as usize / 5 * CHANNELS as usize;
/// Longest wait for sound; only bounds how late the end of the session is noticed.
const WAIT_MS: i32 = 200;
/// Packet times follow the sample count; only a real gap (silence) re-anchors them, because the client
/// takes every jump for A/V skew and drops audio.
const REANCHOR_GAP_US: u64 = 40_000;
const REANCHOR_JITTER_US: u64 = 15_000;

const SINK: &CStr = c"cabledeck";
const SINK_DESCRIPTION: &CStr = c"CableDeck";

extern "C" {
    fn ud_pwa_open(sink: *const c_char, description: *const c_char, out: *mut *mut c_void, err: *mut c_char, errlen: i32) -> i32;
    fn ud_pwa_read(a: *mut c_void, dst: *mut f32, timeout_ms: i32, start_us: *mut i64, overruns: *mut u64, err: *mut c_char, errlen: i32) -> i32;
    fn ud_pwa_close(a: *mut c_void);
}

pub fn config() -> AudioConfig {
    AudioConfig { codec: "opus".into(), sample_rate: SAMPLE_RATE, channels: CHANNELS, frame_ms: FRAME_MS }
}

/// A PipeWire audio input: our virtual speaker, or the monitor of the default one.
pub struct Input {
    raw: NonNull<c_void>,
    buf: Vec<f32>,
    pub overruns: u64,
}

unsafe impl Send for Input {}

impl Input {
    pub fn open(virtual_speaker: bool) -> Result<Self> {
        let (mut out, mut err) = (ptr::null_mut(), [0 as c_char; 256]);
        let sink = if virtual_speaker { SINK.as_ptr() } else { ptr::null() };
        if unsafe { ud_pwa_open(sink, SINK_DESCRIPTION.as_ptr(), &mut out, err.as_mut_ptr(), err.len() as i32) } < 0 {
            bail!("{}", c_message(&err));
        }
        Ok(Self { raw: NonNull::new(out).expect("non-null audio"), buf: vec![0.0; READ_MAX], overruns: 0 })
    }

    /// Interleaved stereo samples and the capture time of the first one; empty when silent.
    pub fn read(&mut self, timeout_ms: i32) -> Result<(&[f32], u64)> {
        let (mut start, mut err) = (0i64, [0 as c_char; 256]);
        let n = unsafe {
            ud_pwa_read(self.raw.as_ptr(), self.buf.as_mut_ptr(), timeout_ms, &mut start, &mut self.overruns, err.as_mut_ptr(), err.len() as i32)
        };
        if n < 0 {
            bail!("{}", c_message(&err));
        }
        Ok((&self.buf[..n as usize], start.max(0) as u64))
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe { ud_pwa_close(self.raw.as_ptr()) }
    }
}

fn pactl(args: &[&str]) -> Result<String> {
    let out = Command::new("pactl").args(args).output().context("pactl (libpulse) çalıştırılamadı")?;
    if !out.status.success() {
        bail!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn default_sink() -> Result<String> {
    pactl(&["get-default-sink"])
}

/// Remembers the speaker to go back to, also after a crash.
fn restore_file() -> PathBuf {
    super::runtime_dir().join("cabledeck-default-sink")
}

/// Makes the virtual speaker the default output until dropped.
struct Route;

impl Route {
    fn take() -> Result<Self> {
        let sink = SINK.to_str().expect("ascii");
        let previous = default_sink()?;
        if previous != sink {
            std::fs::write(restore_file(), &previous).context("önceki ses çıkışı kaydedilemedi")?;
        }
        // The new sink takes a moment to reach the PulseAudio side.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match pactl(&["set-default-sink", sink]) {
                Ok(_) => break,
                Err(e) if Instant::now() >= deadline => {
                    let _ = std::fs::remove_file(restore_file());
                    return Err(e);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        log::info!("Ses: varsayılan çıkış \"CableDeck\" oldu (önceki: {previous})");
        Ok(Self)
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        restore_pending();
    }
}

/// Puts the previous default output back, if this or a killed run left ours selected. A speaker the
/// user picked in the meantime stays.
pub fn restore_pending() {
    let Ok(previous) = std::fs::read_to_string(restore_file()) else { return };
    let ours = SINK.to_str().expect("ascii");
    // With our sink gone, PipeWire already moved the default elsewhere but still prefers ours.
    let result = match default_sink() {
        Ok(now) if now != ours && now != previous && !now.is_empty() && now != "@DEFAULT_SINK@" && sink_exists(ours) => Ok(String::new()),
        _ => pactl(&["set-default-sink", previous.trim()]),
    };
    match result {
        Ok(_) => log::info!("Ses: varsayılan çıkış geri alındı"),
        Err(e) => log::warn!("Ses: varsayılan çıkış geri alınamadı: {e:#}"),
    }
    let _ = std::fs::remove_file(restore_file());
}

fn sink_exists(name: &str) -> bool {
    pactl(&["list", "short", "sinks"]).is_ok_and(|t| t.lines().any(|l| l.split('\t').nth(1) == Some(name)))
}

fn open(opts: &Options) -> Result<(Input, Option<Route>)> {
    if !opts.monitor_audio {
        match Input::open(true).and_then(|i| Ok((i, Route::take()?))) {
            Ok((input, route)) => return Ok((input, Some(route))),
            Err(e) => log::warn!("Ses: sanal hoparlör kurulamadı ({e:#}); var olan çıkış dinleniyor"),
        }
    }
    let input = Input::open(false)?;
    log::info!("Ses: varsayılan çıkışta çalan ses yakalanıyor (hoparlör de çalar)");
    Ok((input, None))
}

pub fn run(opts: Options, shared: Arc<Shared>, tx: SyncSender<OutPacket>, ready: Sender<Option<AudioConfig>>, start: Receiver<()>) {
    let setup = || -> Result<(Input, Option<Route>, OpusEncoder)> {
        let enc = OpusEncoder::open(SAMPLE_RATE, CHANNELS, BITRATE, FRAME_MS)?;
        let (input, route) = open(&opts)?;
        Ok((input, route, enc))
    };
    // Drop order (reverse of declaration): the previous speaker comes back before ours disappears.
    let (mut input, route, mut enc) = match setup() {
        Ok(v) => v,
        Err(e) => {
            log::warn!("ses devre dışı: {e:#}");
            let _ = ready.send(None);
            return;
        }
    };
    let device = if route.is_some() { "CableDeck".to_owned() } else { default_sink().unwrap_or_default() };
    crate::status::emit(crate::status::json!({"ev": "audio", "device": device}));
    crate::telemetry::with(|t| t.audio_device = Some(device));
    let _ = ready.send(Some(config()));
    if start.recv().is_ok() {
        if let Err(e) = stream(&mut input, &mut enc, &shared, &tx) {
            log::warn!("ses durdu: {e:#}");
            crate::telemetry::with(|t| t.audio_error = Some(format!("{e:#}")));
        }
    }
    drop(route);
}

/// Splits captured audio into encoder frames and gives each its capture time.
struct Framer {
    pending: Vec<f32>,
    start_us: u64,
    started: bool,
}

impl Framer {
    fn push(&mut self, samples: &[f32], ts: u64) {
        let queued_us = (self.pending.len() / CHANNELS as usize) as u64 * 1_000_000 / SAMPLE_RATE as u64;
        let expected = self.start_us + queued_us;
        let gap = self.pending.is_empty() && ts > expected + REANCHOR_JITTER_US;
        if !self.started || gap || ts.abs_diff(expected) > REANCHOR_GAP_US {
            self.start_us = ts.saturating_sub(queued_us);
            self.started = true;
        }
        self.pending.extend_from_slice(samples);
    }
}

fn stream(input: &mut Input, enc: &mut OpusEncoder, shared: &Shared, tx: &SyncSender<OutPacket>) -> Result<()> {
    let frame = enc.frame_size();
    let chunk = frame * CHANNELS as usize;
    let frame_us = frame as u64 * 1_000_000 / SAMPLE_RATE as u64;
    let mut framer = Framer { pending: Vec::with_capacity(READ_MAX + chunk), start_us: 0, started: false };
    let mut times: VecDeque<u64> = VecDeque::new();
    let mut samples_in = 0i64;
    let mut warm = false;

    while !shared.stop.load(Ordering::Relaxed) {
        // What was played before the tablet was ready is not worth sending late.
        let (samples, ts) = input.read(if warm { WAIT_MS } else { 0 })?;
        if !std::mem::replace(&mut warm, true) || samples.is_empty() {
            continue;
        }
        framer.push(samples, ts);
        let mut used = 0;
        while framer.pending.len() - used >= chunk {
            enc.submit(&framer.pending[used..used + chunk], samples_in)?;
            used += chunk;
            samples_in += frame as i64;
            times.push_back(framer.start_us);
            framer.start_us += frame_us;
            loop {
                let mut opus = shared.pool.get();
                if !enc.receive_into(&mut opus)? {
                    shared.pool.put(opus);
                    break;
                }
                let bytes = opus.len() as u64;
                let timestamp_us = times.pop_front().unwrap_or(framer.start_us);
                match tx.try_send(OutPacket { packet_type: packet_type::AUDIO, flags: 0, timestamp_us, payload: opus }) {
                    Ok(()) => crate::telemetry::with(|t| {
                        t.audio_packets += 1;
                        t.audio_bytes += bytes;
                        t.last_audio = Some(Instant::now());
                    }),
                    Err(TrySendError::Full(p)) => {
                        crate::telemetry::with(|t| t.audio_drops += 1);
                        shared.pool.put(p.payload)
                    }
                    Err(TrySendError::Disconnected(_)) => return Ok(()),
                }
            }
        }
        framer.pending.drain(..used);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framer() -> Framer {
        Framer { pending: Vec::new(), start_us: 0, started: false }
    }

    #[test]
    fn jitter_does_not_move_timestamps() {
        let mut f = framer();
        f.push(&[0.0; 960], 1_000_000);
        f.push(&[0.0; 960], 1_013_000); // 3 ms late
        assert_eq!(f.start_us, 1_000_000);
        assert_eq!(f.pending.len(), 1920);
    }

    #[test]
    fn silence_re_anchors() {
        let mut f = framer();
        f.push(&[0.0; 960], 1_000_000);
        f.pending.clear();
        f.start_us = 1_010_000;
        f.push(&[0.0; 960], 1_200_000);
        assert_eq!(f.start_us, 1_200_000);
    }

    #[test]
    fn a_gap_keeps_queued_samples_in_place() {
        let mut f = framer();
        f.push(&[0.0; 480], 1_000_000); // 5 ms queued
        f.push(&[0.0; 960], 2_000_000);
        assert_eq!(f.start_us, 1_995_000);
    }
}
