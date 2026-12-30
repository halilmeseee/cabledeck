//! CableDeck wire protocol, version 1.
//!
//! This crate is the executable form of `docs/PROTOCOL.md`. Every constant and
//! byte offset here must match that document exactly.

use std::io::{self, IoSlice, Read, Write};

use serde::{Deserialize, Serialize};

pub mod annexb;
pub mod input;

/// Abstract Unix socket the Android app listens on for the adb tunnel (`localabstract:cabledeck`).
pub const ADB_SOCKET: &str = "cabledeck";
/// Default TCP port of `--connect` (e.g. the local end of an `adb forward`).
pub const PORT: u16 = 27183;
pub const PROTOCOL_VERSION: u32 = 1;
/// "UD"
pub const MAGIC: [u8; 2] = [0x55, 0x44];
pub const HEADER_LEN: usize = 16;
pub const MAX_PAYLOAD_LEN: u32 = 16 * 1024 * 1024;
pub const MAX_CONTROL_PAYLOAD_LEN: u32 = 64 * 1024;

/// Values of the `packet_type` header byte (§2.2).
pub mod packet_type {
    pub const VIDEO: u8 = 0x01;
    pub const AUDIO: u8 = 0x02;
    pub const CONTROL: u8 = 0x03;
    /// S-Pen and touch, client → host (§6, [`input`]).
    pub const INPUT: u8 = 0x04;
}

/// Bits of the `flags` header byte (§2.3).
pub mod flags {
    pub const KEYFRAME: u8 = 0x01;
}

/// The fixed 16-byte, big-endian packet header (§2.1).
///
/// ```text
/// 0..2   magic        0x55 0x44
/// 2      packet_type  u8
/// 3      flags        u8
/// 4..12  timestamp_us u64 BE
/// 12..16 payload_len  u32 BE
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub packet_type: u8,
    pub flags: u8,
    pub timestamp_us: u64,
    pub payload_len: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("bad magic {0:02X?} (expected 55 44); stream out of sync")]
    BadMagic([u8; 2]),
    #[error("payload too large: type 0x{packet_type:02X}, {len} bytes")]
    PayloadTooLarge { packet_type: u8, len: u32 },
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("invalid CONTROL JSON: {0}")]
    Json(#[from] serde_json::Error),
}

impl Header {
    pub fn new(packet_type: u8, flags: u8, timestamp_us: u64, payload_len: u32) -> Self {
        Self { packet_type, flags, timestamp_us, payload_len }
    }

    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0..2].copy_from_slice(&MAGIC);
        b[2] = self.packet_type;
        b[3] = self.flags;
        b[4..12].copy_from_slice(&self.timestamp_us.to_be_bytes());
        b[12..16].copy_from_slice(&self.payload_len.to_be_bytes());
        b
    }

    /// Parses a header and enforces the magic and payload size rules (§2.5, §2.6).
    pub fn decode(b: &[u8; HEADER_LEN]) -> Result<Self, ProtocolError> {
        if b[0..2] != MAGIC {
            return Err(ProtocolError::BadMagic([b[0], b[1]]));
        }
        let h = Header {
            packet_type: b[2],
            flags: b[3],
            timestamp_us: u64::from_be_bytes(b[4..12].try_into().unwrap()),
            payload_len: u32::from_be_bytes(b[12..16].try_into().unwrap()),
        };
        let limit = if h.packet_type == packet_type::CONTROL {
            MAX_CONTROL_PAYLOAD_LEN
        } else {
            MAX_PAYLOAD_LEN
        };
        if h.payload_len > limit {
            return Err(ProtocolError::PayloadTooLarge { packet_type: h.packet_type, len: h.payload_len });
        }
        Ok(h)
    }

    pub fn is_keyframe(&self) -> bool {
        self.flags & flags::KEYFRAME != 0
    }
}

/// A complete packet as read from the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub header: Header,
    pub payload: Vec<u8>,
}

fn header_for(packet_type: u8, flags: u8, timestamp_us: u64, payload: &[u8]) -> io::Result<[u8; HEADER_LEN]> {
    let limit = if packet_type == packet_type::CONTROL { MAX_CONTROL_PAYLOAD_LEN } else { MAX_PAYLOAD_LEN };
    let len = u32::try_from(payload.len())
        .ok()
        .filter(|&l| l <= limit)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "payload exceeds protocol limit"))?;
    Ok(Header::new(packet_type, flags, timestamp_us, len).encode())
}

/// Writes header + payload. The caller decides when to flush.
pub fn write_packet<W: Write>(
    w: &mut W,
    packet_type: u8,
    flags: u8,
    timestamp_us: u64,
    payload: &[u8],
) -> io::Result<()> {
    w.write_all(&header_for(packet_type, flags, timestamp_us, payload)?)?;
    w.write_all(payload)
}

/// Like [`write_packet`], but hands header and payload to the kernel in one gathered write
/// (`writev`): one syscall, one segment and no copy of the payload into a user-space buffer.
/// Use it on sockets, not behind a `BufWriter`.
pub fn write_packet_vectored<W: Write>(
    w: &mut W,
    packet_type: u8,
    flags: u8,
    timestamp_us: u64,
    payload: &[u8],
) -> io::Result<()> {
    let header = header_for(packet_type, flags, timestamp_us, payload)?;
    let mut slices = [IoSlice::new(&header), IoSlice::new(payload)];
    let mut left = &mut slices[..];
    IoSlice::advance_slices(&mut left, 0); // drops an empty payload
    while !left.is_empty() {
        match w.write_vectored(left) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => IoSlice::advance_slices(&mut left, n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Reads exactly one packet. Unknown packet types are returned as-is so the
/// caller can skip them (§2.2): their payload has already been consumed.
pub fn read_packet<R: Read>(r: &mut R) -> Result<Packet, ProtocolError> {
    let mut hb = [0u8; HEADER_LEN];
    r.read_exact(&mut hb)?;
    let header = Header::decode(&hb)?;
    let mut payload = vec![0u8; header.payload_len as usize];
    r.read_exact(&mut payload)?;
    Ok(Packet { header, payload })
}

/// Like [`read_packet`], but reads the payload into `payload` (overwritten, capacity reused), so
/// a long-lived reader neither allocates nor zeroes memory per packet.
pub fn read_packet_into<R: Read>(r: &mut R, payload: &mut Vec<u8>) -> Result<Header, ProtocolError> {
    let mut hb = [0u8; HEADER_LEN];
    r.read_exact(&mut hb)?;
    let header = Header::decode(&hb)?;
    payload.resize(header.payload_len as usize, 0);
    r.read_exact(payload)?;
    Ok(header)
}

// ---------------------------------------------------------------------------
// CONTROL (0x03) messages — UTF-8 JSON, §5
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMessage {
    Hello(Hello),
    Config(Config),
    Ping(Ping),
    Pong(Pong),
    RequestKeyframe,
    /// Host → client: start over with a fresh `hello` (the accessory still carries the client's
    /// previous session, e.g. after the host restarted; §4).
    HelloRequest,
    Error(ErrorMessage),
    /// Any `type` this version does not know. Receivers ignore it (§5).
    #[serde(other)]
    Unknown,
}

impl ControlMessage {
    pub fn to_payload(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("control messages always serialize")
    }

    pub fn from_payload(payload: &[u8]) -> Result<Self, ProtocolError> {
        Ok(serde_json::from_slice(payload)?)
    }
}

/// §5.1, client → host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceInfo>,
    pub display: DisplayInfo,
    pub video: VideoCaps,
    pub audio: AudioCaps,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceInfo {
    pub manufacturer: String,
    pub model: String,
    pub android_sdk: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// Physical pixels in landscape orientation (`width >= height`).
    pub width: u32,
    pub height: u32,
    /// Supported refresh rates in Hz, most preferred first.
    pub refresh_rates: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density_dpi: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoCaps {
    pub codecs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bitrate_kbps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioCaps {
    pub codecs: Vec<String>,
}

/// §5.2, host → client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    pub video: VideoConfig,
    /// `null` when no audio is sent.
    pub audio: Option<AudioConfig>,
    /// INPUT kinds beyond pen and touch that this host injects (`"mouse"`, `"key"`, §6.4). Absent on
    /// hosts that take pen and touch only: the client then keeps its mouse and keyboard to itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoConfig {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioConfig {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub frame_ms: u32,
}

/// §5.3
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ping {
    pub seq: u64,
    pub client_time_us: u64,
    /// Capture → decoded image, average of the client's last measuring window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_us: Option<u64>,
}

/// §5.3
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pong {
    pub seq: u64,
    pub client_time_us: u64,
    pub host_time_us: u64,
}

/// §5.5
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorMessage {
    pub code: String,
    #[serde(default)]
    pub message: String,
}

pub mod error_code {
    pub const UNSUPPORTED_VERSION: &str = "unsupported_version";
    pub const UNSUPPORTED_CODEC: &str = "unsupported_codec";
    pub const DISPLAY_FAILED: &str = "display_failed";
    pub const INTERNAL: &str = "internal";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_matches_protocol_doc_examples() {
        // PROTOCOL.md §2.7, first example.
        let h = Header::new(packet_type::VIDEO, flags::KEYFRAME, 1_000_000, 123_456);
        assert_eq!(
            h.encode(),
            [0x55, 0x44, 0x01, 0x01, 0, 0, 0, 0, 0x00, 0x0F, 0x42, 0x40, 0x00, 0x01, 0xE2, 0x40]
        );
        // Second example.
        let h = Header::new(packet_type::AUDIO, 0, 1_010_000, 160);
        assert_eq!(
            h.encode(),
            [0x55, 0x44, 0x02, 0x00, 0, 0, 0, 0, 0x00, 0x0F, 0x69, 0x50, 0x00, 0x00, 0x00, 0xA0]
        );
    }

    #[test]
    fn header_roundtrip() {
        let h = Header::new(packet_type::CONTROL, 0, u64::MAX - 7, 42);
        assert_eq!(Header::decode(&h.encode()).unwrap(), h);
    }

    #[test]
    fn rejects_bad_magic_and_oversize() {
        let mut b = Header::new(packet_type::VIDEO, 0, 0, 0).encode();
        b[0] = 0x00;
        assert!(matches!(Header::decode(&b), Err(ProtocolError::BadMagic(_))));

        let b = Header::new(packet_type::VIDEO, 0, 0, MAX_PAYLOAD_LEN + 1).encode();
        assert!(matches!(Header::decode(&b), Err(ProtocolError::PayloadTooLarge { .. })));

        let b = Header::new(packet_type::CONTROL, 0, 0, MAX_CONTROL_PAYLOAD_LEN + 1).encode();
        assert!(matches!(Header::decode(&b), Err(ProtocolError::PayloadTooLarge { .. })));
    }

    #[test]
    fn packet_stream_roundtrip_with_unknown_type() {
        let mut buf = Vec::new();
        write_packet(&mut buf, 0x7F, 0, 1, b"skip me").unwrap();
        write_packet(&mut buf, packet_type::AUDIO, 0, 2, b"opus").unwrap();
        let mut r = &buf[..];
        let p1 = read_packet(&mut r).unwrap();
        assert_eq!(p1.header.packet_type, 0x7F);
        let p2 = read_packet(&mut r).unwrap();
        assert_eq!(p2.payload, b"opus");
        assert!(r.is_empty());
    }

    /// Accepts at most `max` bytes per call, across slice boundaries like a real socket.
    struct Trickle {
        out: Vec<u8>,
        max: usize,
        calls: usize,
    }

    impl Write for Trickle {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.write_vectored(&[IoSlice::new(b)])
        }
        fn write_vectored(&mut self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
            self.calls += 1;
            let mut n = 0;
            for b in bufs {
                let take = b.len().min(self.max - n);
                self.out.extend_from_slice(&b[..take]);
                n += take;
            }
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn vectored_write_equals_plain_write_even_when_partial() {
        let payload: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        for body in [&payload[..], &[]] {
            let mut plain = Vec::new();
            write_packet(&mut plain, packet_type::VIDEO, flags::KEYFRAME, 7, body).unwrap();
            for max in [1, 5, HEADER_LEN, 17, 4096] {
                let mut t = Trickle { out: Vec::new(), max, calls: 0 };
                write_packet_vectored(&mut t, packet_type::VIDEO, flags::KEYFRAME, 7, body).unwrap();
                assert_eq!(t.out, plain, "max {max}");
                if max == 4096 {
                    assert_eq!(t.calls, 1, "header and payload leave in one call");
                }
            }
        }
        let mut t = Trickle { out: Vec::new(), max: 9, calls: 0 };
        let big = vec![0u8; MAX_CONTROL_PAYLOAD_LEN as usize + 1];
        assert!(write_packet_vectored(&mut t, packet_type::CONTROL, 0, 0, &big).is_err());
        assert!(t.out.is_empty(), "nothing is written for an oversized payload");
    }

    #[test]
    fn read_into_reuses_the_buffer_for_shorter_and_longer_payloads() {
        let mut wire = Vec::new();
        for body in [&b"a longer payload"[..], b"short", b"", b"longer again than before"] {
            write_packet(&mut wire, packet_type::INPUT, 0, 0, body).unwrap();
        }
        let (mut r, mut buf) = (&wire[..], Vec::new());
        for body in [&b"a longer payload"[..], b"short", b"", b"longer again than before"] {
            read_packet_into(&mut r, &mut buf).unwrap();
            assert_eq!(buf, body);
        }
    }

    #[test]
    fn parses_hello_from_doc() {
        let json = r#"{
          "type": "hello", "version": 1,
          "device": { "manufacturer": "samsung", "model": "SM-X910", "android_sdk": 34 },
          "display": { "width": 2560, "height": 1600, "refresh_rates": [120, 60], "density_dpi": 274 },
          "video": { "codecs": ["hevc"], "max_bitrate_kbps": 80000 },
          "audio": { "codecs": ["opus"] },
          "some_future_field": true
        }"#;
        let ControlMessage::Hello(h) = ControlMessage::from_payload(json.as_bytes()).unwrap() else {
            panic!("not hello")
        };
        assert_eq!(h.display.width, 2560);
        assert_eq!(h.display.refresh_rates, vec![120, 60]);
        assert_eq!(h.video.max_bitrate_kbps, Some(80000));
    }

    #[test]
    fn control_message_shapes() {
        let cfg = ControlMessage::Config(Config {
            version: 1,
            video: VideoConfig { codec: "hevc".into(), width: 2560, height: 1600, fps: 120, bitrate_kbps: 40000 },
            audio: None,
            input: Vec::new(),
        });
        let v: serde_json::Value = serde_json::from_slice(&cfg.to_payload()).unwrap();
        assert_eq!(v["type"], "config");
        assert!(v["audio"].is_null());
        assert!(v.get("input").is_none(), "hosts without mouse / keyboard send the v1.1.0 config unchanged");

        let rk = ControlMessage::from_payload(br#"{"type":"request_keyframe"}"#).unwrap();
        assert_eq!(rk, ControlMessage::RequestKeyframe);
        let unknown = ControlMessage::from_payload(br#"{"type":"from_the_future","x":1}"#).unwrap();
        assert_eq!(unknown, ControlMessage::Unknown);

        let pong = ControlMessage::Pong(Pong { seq: 42, client_time_us: 1, host_time_us: 2 });
        let v: serde_json::Value = serde_json::from_slice(&pong.to_payload()).unwrap();
        assert_eq!(v["type"], "pong");
        assert_eq!(v["seq"], 42);
    }
}
