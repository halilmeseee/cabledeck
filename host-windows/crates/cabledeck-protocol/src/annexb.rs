//! Minimal HEVC / H.264 Annex-B helpers used to enforce PROTOCOL.md §3.1
//! ("every keyframe carries VPS + SPS + PPS in-band"; H.264: SPS + PPS).

pub const HEVC_NAL_IDR_W_RADL: u8 = 19;
pub const HEVC_NAL_IDR_N_LP: u8 = 20;
pub const HEVC_NAL_VPS: u8 = 32;
pub const HEVC_NAL_SPS: u8 = 33;
pub const HEVC_NAL_PPS: u8 = 34;

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Position of the next `00 00 01` at or after `from`. Skips up to three bytes per step: when the
/// third byte of the window is > 1, no start code can begin at any of the three positions.
fn next_start_code(data: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 3 <= data.len() {
        match data[i + 2] {
            0 => i += 1,
            1 if data[i] == 0 && data[i + 1] == 0 => return Some(i),
            _ => i += 3,
        }
    }
    None
}

/// Lazy iterator over the NAL units of an Annex-B stream (without start codes). Callers that stop
/// at the first slice only read the few header bytes in front of it, not the whole frame.
pub struct NalUnits<'a> {
    data: &'a [u8],
    /// First byte after the start code of the next unit.
    next: Option<usize>,
}

impl<'a> Iterator for NalUnits<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let s = self.next?;
        let code = next_start_code(self.data, s);
        self.next = code.map(|c| c + 3);
        let mut end = code.unwrap_or(self.data.len());
        // Trailing zero bytes belong to the next 4-byte start code / trailing_zero_8bits.
        while end > s && self.data[end - 1] == 0 {
            end -= 1;
        }
        Some(&self.data[s..end])
    }
}

/// Splits an Annex-B byte stream into NAL units (without start codes).
pub fn nal_units(data: &[u8]) -> NalUnits<'_> {
    NalUnits { data, next: next_start_code(data, 0).map(|c| c + 3) }
}

/// Type of the first slice: all slices of a picture share IDR / non-IDR, so it settles the
/// question without scanning (or finding the end of) the slice data.
fn first_slice_type(data: &[u8], nal_type: fn(&[u8]) -> Option<u8>, is_slice: fn(u8) -> bool) -> Option<u8> {
    let mut at = next_start_code(data, 0)? + 3;
    loop {
        match nal_type(&data[at..]) {
            Some(t) if is_slice(t) => return Some(t),
            _ => at = next_start_code(data, at)? + 3,
        }
    }
}

fn is_hevc_slice(t: u8) -> bool {
    t < 32
}

fn is_h264_slice(t: u8) -> bool {
    (1..=5).contains(&t)
}

/// Copies the NAL units `keep` selects from in front of the first slice, each with a 4-byte start code.
fn leading_units(data: &[u8], nal_type: fn(&[u8]) -> Option<u8>, is_slice: fn(u8) -> bool, mut keep: impl FnMut(u8) -> bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = next_start_code(data, 0).map(|c| c + 3);
    while let Some(s) = at {
        let Some(t) = nal_type(&data[s..]) else { break };
        if is_slice(t) {
            break;
        }
        let unit = NalUnits { data, next: Some(s) }.next().unwrap_or_default();
        at = next_start_code(data, s).map(|c| c + 3);
        if keep(t) {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(unit);
        }
    }
    out
}

pub fn hevc_nal_type(nal: &[u8]) -> Option<u8> {
    nal.first().map(|b| (b >> 1) & 0x3F)
}

pub fn hevc_contains_idr(data: &[u8]) -> bool {
    matches!(first_slice_type(data, hevc_nal_type, is_hevc_slice), Some(HEVC_NAL_IDR_W_RADL | HEVC_NAL_IDR_N_LP))
}

/// Returns VPS+SPS+PPS (each with a 4-byte start code) if all three are present.
pub fn hevc_parameter_sets(data: &[u8]) -> Option<Vec<u8>> {
    let (mut vps, mut sps, mut pps) = (false, false, false);
    let out = leading_units(data, hevc_nal_type, is_hevc_slice, |t| match t {
        HEVC_NAL_VPS => { vps = true; true }
        HEVC_NAL_SPS => { sps = true; true }
        HEVC_NAL_PPS => { pps = true; true }
        _ => false,
    });
    (vps && sps && pps).then_some(out)
}

pub const H264_NAL_IDR: u8 = 5;
pub const H264_NAL_SPS: u8 = 7;
pub const H264_NAL_PPS: u8 = 8;

pub fn h264_nal_type(nal: &[u8]) -> Option<u8> {
    nal.first().map(|b| b & 0x1F)
}

pub fn h264_contains_idr(data: &[u8]) -> bool {
    first_slice_type(data, h264_nal_type, is_h264_slice) == Some(H264_NAL_IDR)
}

/// Returns SPS+PPS (each with a 4-byte start code) if both are present.
pub fn h264_parameter_sets(data: &[u8]) -> Option<Vec<u8>> {
    let (mut sps, mut pps) = (false, false);
    let out = leading_units(data, h264_nal_type, is_h264_slice, |t| match t {
        H264_NAL_SPS => { sps = true; true }
        H264_NAL_PPS => { pps = true; true }
        _ => false,
    });
    (sps && pps).then_some(out)
}

/// `codec` is the PROTOCOL codec name: `"h264"`, anything else is treated as HEVC.
pub fn contains_idr(codec: &str, data: &[u8]) -> bool {
    if codec.eq_ignore_ascii_case("h264") { h264_contains_idr(data) } else { hevc_contains_idr(data) }
}

/// See [`contains_idr`] for `codec`.
pub fn parameter_sets(codec: &str, data: &[u8]) -> Option<Vec<u8>> {
    if codec.eq_ignore_ascii_case("h264") { h264_parameter_sets(data) } else { hevc_parameter_sets(data) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nal(t: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![t << 1, 0x01];
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let mut s = vec![0, 0, 0, 1];
        s.extend(nal(HEVC_NAL_VPS, &[0xAA]));
        s.extend([0, 0, 1]);
        s.extend(nal(HEVC_NAL_SPS, &[0xBB]));
        s.extend([0, 0, 0, 1]);
        s.extend(nal(HEVC_NAL_PPS, &[0xCC]));
        s.extend([0, 0, 0, 1]);
        s.extend(nal(HEVC_NAL_IDR_W_RADL, &[0x80, 0x11]));

        let units: Vec<&[u8]> = nal_units(&s).collect();
        assert_eq!(units.len(), 4);
        assert_eq!(units[1], &nal(HEVC_NAL_SPS, &[0xBB])[..]);
        assert!(hevc_contains_idr(&s));
        let ps = hevc_parameter_sets(&s).unwrap();
        assert_eq!(nal_units(&ps).count(), 3);
    }

    #[test]
    fn p_frame_has_no_parameter_sets() {
        let mut s = vec![0, 0, 0, 1];
        s.extend(nal(1, &[0x80]));
        assert!(!hevc_contains_idr(&s));
        assert!(hevc_parameter_sets(&s).is_none());
    }

    #[test]
    fn h264_idr_and_parameter_sets() {
        let mut s = vec![0, 0, 0, 1, 0x67, 0x42]; // SPS
        s.extend([0, 0, 0, 1, 0x68, 0xCE]); // PPS
        s.extend([0, 0, 0, 1, 0x65, 0x88]); // IDR slice
        assert!(h264_contains_idr(&s));
        assert!(contains_idr("h264", &s));
        let ps = parameter_sets("H264", &s).unwrap();
        assert_eq!(nal_units(&ps).count(), 2);

        let p = vec![0, 0, 0, 1, 0x41, 0x9A]; // non-IDR slice
        assert!(!h264_contains_idr(&p));
        assert!(h264_parameter_sets(&p).is_none());
    }

    #[test]
    fn start_code_search_finds_every_alignment() {
        for pad in 0..8 {
            for fill in [0x00u8, 0x01, 0x02, 0xFF] {
                let mut s = vec![fill; pad];
                s.extend([0, 0, 1, 0x65, 0x88]);
                let units: Vec<&[u8]> = nal_units(&s).collect();
                assert_eq!(units, vec![&[0x65u8, 0x88][..]], "pad {pad} fill {fill:#x}");
                assert!(h264_contains_idr(&s), "pad {pad} fill {fill:#x}");
            }
        }
        assert_eq!(nal_units(&[0, 0]).count(), 0);
        assert!(!h264_contains_idr(&[0, 0, 1]), "start code at the very end");
        assert!(!hevc_contains_idr(&[]));
    }

    #[test]
    fn idr_is_found_behind_aud_sei_and_parameter_sets() {
        let mut s = Vec::new();
        for n in [&[0x09u8, 0x10][..], &[0x67, 0x42], &[0x68, 0xCE], &[0x06, 0x01], &[0x65, 0x88], &[0x65, 0x99]] {
            s.extend([0, 0, 0, 1]);
            s.extend(n);
        }
        assert!(h264_contains_idr(&s));
        assert_eq!(nal_units(&h264_parameter_sets(&s).unwrap()).count(), 2, "only SPS and PPS are kept");
    }
}
