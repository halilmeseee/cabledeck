//! GPUs of this machine (sysfs only: no device is opened, so a sleeping GPU stays asleep) and the
//! encoder choice.

use std::ffi::CString;
use std::fs;

use anyhow::Result;

use crate::ffenc::{Backend, EncoderChoice};

pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_INTEL: u32 = 0x8086;
pub const VENDOR_NVIDIA: u32 = 0x10DE;

#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub name: String,
    pub vendor_id: u32,
    /// `/dev/dri/renderD*`
    pub node: String,
}

fn hex(path: String) -> Option<u32> {
    u32::from_str_radix(fs::read_to_string(path).ok()?.trim().trim_start_matches("0x"), 16).ok()
}

pub fn enumerate_adapters() -> Result<Vec<AdapterInfo>> {
    let mut nodes: Vec<String> = fs::read_dir("/sys/class/drm")
        .map(|d| d.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.starts_with("renderD")).collect())
        .unwrap_or_default();
    nodes.sort();
    Ok(nodes
        .into_iter()
        .filter_map(|n| {
            let dir = format!("/sys/class/drm/{n}/device");
            let (vendor_id, device) = (hex(format!("{dir}/vendor"))?, hex(format!("{dir}/device"))?);
            let pci = fs::canonicalize(&dir).ok().and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()));
            let name = pci
                .and_then(|p| nvidia_name(&p))
                .or_else(|| fs::read_to_string("/usr/share/hwdata/pci.ids").ok().and_then(|t| pci_name(&t, vendor_id, device)))
                .unwrap_or_else(|| format!("GPU {vendor_id:04x}:{device:04x}"));
            Some(AdapterInfo { name, vendor_id, node: format!("/dev/dri/{n}") })
        })
        .collect())
}

fn nvidia_name(pci: &str) -> Option<String> {
    let text = fs::read_to_string(format!("/proc/driver/nvidia/gpus/{pci}/information")).ok()?;
    text.lines().find_map(|l| l.strip_prefix("Model:")).map(|m| m.trim().to_owned())
}

/// `<vendor> <device>` from the PCI ID database.
fn pci_name(ids: &str, vendor: u32, device: u32) -> Option<String> {
    let mut lines = ids.lines();
    let maker = lines.find_map(|l| l.strip_prefix(&format!("{vendor:04x}  ")))?;
    let device = lines
        .take_while(|l| l.starts_with('\t') || l.starts_with('#') || l.is_empty())
        .find_map(|l| l.strip_prefix(&format!("\t{device:04x}  ")))?;
    // "Advanced Micro Devices, Inc. [AMD/ATI]"
    let maker = if vendor == VENDOR_AMD { "AMD" } else { maker.split_whitespace().next()? };
    // "Raptor Lake-S UHD Graphics" / "Navi 31 [Radeon RX 7900 XT]": the bracket is the product name.
    let product = device.split_once('[').and_then(|(_, r)| r.split_once(']')).map_or(device, |(n, _)| n);
    Some(format!("{maker} {product}"))
}

/// Render node for VA-API: the first GPU whose driver encodes through it (NVIDIA's does not).
pub fn vaapi_render_node() -> Option<CString> {
    let gpu = enumerate_adapters().ok()?.into_iter().find(|a| a.vendor_id != VENDOR_NVIDIA)?;
    CString::new(gpu.node).ok()
}

/// Same interface as the Windows policy, without its runtime switching: the first that works.
pub struct EncoderPolicy {
    choice: EncoderChoice,
}

impl EncoderPolicy {
    pub fn new(choice: EncoderChoice, _capture_vendor: u32) -> Self {
        Self { choice }
    }

    pub fn choice(&self) -> EncoderChoice {
        self.choice
    }

    pub fn is_auto(&self) -> bool {
        false
    }

    pub fn disable_switching(&mut self) {}

    pub fn due(&self) -> bool {
        false
    }

    pub fn decide(&mut self) -> Backend {
        match self.choice {
            EncoderChoice::Fixed(b) => b,
            EncoderChoice::Auto => Backend::PROBE_ORDER[0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_the_pci_database() {
        let ids = "# comment\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t744c  Navi 31 [Radeon RX 7900 XT]\n\t\t1002 0e3b  Sub\n8086  Intel Corporation\n\ta788  Raptor Lake-S UHD Graphics\n";
        assert_eq!(pci_name(ids, 0x8086, 0xa788).as_deref(), Some("Intel Raptor Lake-S UHD Graphics"));
        assert_eq!(pci_name(ids, 0x1002, 0x744c).as_deref(), Some("AMD Radeon RX 7900 XT"));
        assert_eq!(pci_name(ids, 0x1002, 0xa788), None, "ids are per vendor");
    }
}
