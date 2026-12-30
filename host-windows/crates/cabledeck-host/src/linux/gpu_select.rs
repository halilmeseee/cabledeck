//! The hardware behind an encoder, for logs and status events.

use super::gpu::{enumerate_adapters, AdapterInfo, VENDOR_AMD, VENDOR_INTEL, VENDOR_NVIDIA};
use crate::ffenc::Backend;

pub struct EncoderGpu {
    pub name: String,
    pub kind: &'static str,
    pub vendor: &'static str,
}

fn describe(backend: Backend, gpus: &[AdapterInfo]) -> EncoderGpu {
    let gpu = match backend {
        Backend::X264 => return EncoderGpu { name: "CPU (x264)".into(), kind: "CPU", vendor: "cpu" },
        Backend::NvencH264 | Backend::Nvenc => gpus.iter().find(|g| g.vendor_id == VENDOR_NVIDIA),
        Backend::Vaapi | Backend::VaapiH264 => gpus.iter().find(|g| g.vendor_id != VENDOR_NVIDIA),
    };
    let vendor = match gpu.map(|g| g.vendor_id) {
        Some(VENDOR_NVIDIA) => "nvidia",
        Some(VENDOR_AMD) => "amd",
        Some(VENDOR_INTEL) => "intel",
        _ => "",
    };
    EncoderGpu {
        name: gpu.map_or_else(|| backend.ffmpeg_name().to_owned(), |g| g.name.clone()),
        kind: if vendor == "nvidia" { "dGPU" } else { "GPU" },
        vendor,
    }
}

/// Same interface as Windows. Frames are not tied to the capture adapter here: the first that works.
pub fn probe_order(_capture_vendor: u32) -> Vec<Backend> {
    Backend::PROBE_ORDER.to_vec()
}

pub fn encoder_gpu(backend: Backend) -> EncoderGpu {
    describe(backend, &enumerate_adapters().unwrap_or_default())
}

/// Status event for the encoder in use (`ev: encoder`, also sent when it changes mid-session).
pub fn emit_encoder(backend: Backend) {
    let g = encoder_gpu(backend);
    crate::status::emit(crate::status::json!({
        "ev": "encoder", "encoder": backend.ffmpeg_name(), "gpu": g.name, "gpu_kind": g.kind, "gpu_vendor": g.vendor,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_hardware() {
        let g = |name: &str, vendor_id| AdapterInfo { name: name.into(), vendor_id, node: String::new() };
        let gpus = [g("Intel UHD", VENDOR_INTEL), g("RTX 4060", VENDOR_NVIDIA)];
        assert_eq!(describe(Backend::NvencH264, &gpus).name, "RTX 4060");
        assert_eq!(describe(Backend::VaapiH264, &gpus).vendor, "intel");
        assert_eq!(describe(Backend::X264, &gpus).kind, "CPU");
        assert_eq!(describe(Backend::Nvenc, &[]).name, "hevc_nvenc");
    }
}
