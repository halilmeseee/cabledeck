//! The platform-independent half of AOA2: which USB devices are Android phones / tablets, and the
//! three vendor requests that switch one to accessory mode (see `aoa.rs` for the whole flow).

use std::time::Duration;

use anyhow::{bail, Context as _, Result};
use rusb::{Context, Device, UsbContext};

pub const GOOGLE_VID: u16 = 0x18D1;
/// Accessory, accessory + ADB. (2D02..2D05 are the AOA2 audio variants, never requested here.)
pub const ACCESSORY_PIDS: [u16; 2] = [0x2D00, 0x2D01];

/// ACCESSORY_SEND_STRING indices 0..5.
pub const ACCESSORY_STRINGS: [&str; 6] = [
    "CableDeck",
    "CableDeck",
    "CableDeck USB Display & Input",
    // Matched by the app's accessory_filter.xml: not the product version, do not bump with releases.
    "1.1.0",
    "https://github.com/halilmeseee/cabledeck",
    "0000000012345678",
];

const REQ_GET_PROTOCOL: u8 = 51;
const REQ_SEND_STRING: u8 = 52;
const REQ_START: u8 = 53;
const CONTROL_TIMEOUT: Duration = Duration::from_millis(1000);
/// A device that did not answer ACCESSORY_GET_PROTOCOL is left alone this long.
pub const PROBE_BACKOFF: Duration = Duration::from_secs(30);

/// USB vendor IDs of Android phone / tablet makers. Only these are probed with
/// ACCESSORY_GET_PROTOCOL (opening a device through UsbDk detaches it from Windows for a moment,
/// which must not happen to a keyboard or a network adapter). Devices that expose an MTP / PTP
/// / ADB interface are probed whatever their vendor.
const ANDROID_VIDS: &[u16] = &[
    0x18D1, // Google (Pixel, Nexus, many AOSP devices)
    0x04E8, // Samsung
    0x2717, // Xiaomi / Redmi / POCO
    0x12D1, // Huawei
    0x339B, // Honor
    0x2A70, // OnePlus
    0x22D9, // OPPO / realme
    0x2D95, // vivo / iQOO
    0x22B8, // Motorola
    0x17EF, // Lenovo
    0x1004, // LG
    0x0FCE, // Sony
    0x19D2, // ZTE / nubia
    0x0B05, // ASUS
    0x2E04, // HMD / Nokia
    0x2B4C, // Nothing
    0x2AE5, // Fairphone
    0x2A45, // Meizu
    0x1BBB, // TCL / Alcatel
    0x0BB4, // HTC
    0x04DD, // Sharp
    0x0482, // Kyocera
    0x1EBF, // Coolpad
    0x29A9, // Smartisan
    0x2970, // Wiko
    0x0E8D, // MediaTek reference devices (Tecno / Infinix / itel, many tablets)
    0x1782, // Unisoc / Spreadtrum devices
    0x2207, // Rockchip tablets
    0x1F3A, // Allwinner tablets
    0x05C6, // Qualcomm reference devices
];

/// Device classes never probed: a device made only of these is not an Android device.
const NEVER_ANDROID_CLASSES: &[u8] = &[0x01, 0x03, 0x07, 0x08, 0x09, 0x0B, 0x0E, 0x10, 0x11, 0xDC];

pub fn is_accessory(vid: u16, pid: u16) -> bool {
    vid == GOOGLE_VID && ACCESSORY_PIDS.contains(&pid)
}

/// MTP / PTP (still image class), ADB (FF/42/01): Android's own interfaces.
fn has_android_interface<T: UsbContext>(dev: &Device<T>) -> bool {
    let Ok(cfg) = dev.active_config_descriptor().or_else(|_| dev.config_descriptor(0)) else { return false };
    cfg.interfaces().flat_map(|i| i.descriptors()).any(|d| {
        let (c, s, p) = (d.class_code(), d.sub_class_code(), d.protocol_code());
        (c == 0x06 && s == 0x01 && p == 0x01) || (c == 0xFF && s == 0x42 && p == 0x01)
    })
}

/// Only HID, audio, mass storage, hub, video... interfaces: certainly not a phone.
fn only_foreign_interfaces<T: UsbContext>(dev: &Device<T>) -> bool {
    let Ok(cfg) = dev.active_config_descriptor().or_else(|_| dev.config_descriptor(0)) else { return false };
    let classes: Vec<u8> = cfg.interfaces().flat_map(|i| i.descriptors()).map(|d| d.class_code()).collect();
    !classes.is_empty() && classes.iter().all(|c| NEVER_ANDROID_CLASSES.contains(c))
}

/// A device worth asking ACCESSORY_GET_PROTOCOL.
pub fn is_candidate<T: UsbContext>(dev: &Device<T>) -> bool {
    let Ok(d) = dev.device_descriptor() else { return false };
    if is_accessory(d.vendor_id(), d.product_id()) || NEVER_ANDROID_CLASSES.contains(&d.class_code()) {
        return false;
    }
    if has_android_interface(dev) {
        return true;
    }
    ANDROID_VIDS.contains(&d.vendor_id()) && !only_foreign_interfaces(dev)
}

pub type Key = (u8, u8, u16, u16); // bus, address, vid, pid

pub fn key<T: UsbContext>(dev: &Device<T>) -> Option<Key> {
    let d = dev.device_descriptor().ok()?;
    Some((dev.bus_number(), dev.address(), d.vendor_id(), d.product_id()))
}

/// ACCESSORY_GET_PROTOCOL → SEND_STRING × 6 → START. Returns the AOA version.
pub fn switch_device(dev: &Device<Context>) -> Result<u16> {
    let h = dev.open().context("açılamadı")?;
    let mut v = [0u8; 2];
    let n = h.read_control(0xC0, REQ_GET_PROTOCOL, 0, 0, &mut v, CONTROL_TIMEOUT).context("ACCESSORY_GET_PROTOCOL")?;
    let version = u16::from_le_bytes(v);
    if n < 2 || version < 1 {
        bail!("AOA desteklenmiyor (sürüm {version})");
    }
    for (i, s) in ACCESSORY_STRINGS.iter().enumerate() {
        let mut z = s.as_bytes().to_vec();
        z.push(0);
        h.write_control(0x40, REQ_SEND_STRING, 0, i as u16, &z, CONTROL_TIMEOUT)
            .with_context(|| format!("ACCESSORY_SEND_STRING {i}"))?;
    }
    // The device may drop off the bus before the status stage completes.
    if let Err(e) = h.write_control(0x40, REQ_START, 0, 0, &[], CONTROL_TIMEOUT) {
        if !matches!(e, rusb::Error::NoDevice | rusb::Error::Io | rusb::Error::Pipe) {
            return Err(anyhow::Error::from(e).context("ACCESSORY_START"));
        }
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessory_ids_and_strings() {
        assert!(is_accessory(0x18D1, 0x2D00));
        assert!(is_accessory(0x18D1, 0x2D01));
        assert!(!is_accessory(0x18D1, 0x4EE1)); // Pixel MTP
        assert!(!is_accessory(0x04E8, 0x2D00));
        assert_eq!(ACCESSORY_STRINGS[0], "CableDeck");
        assert_eq!(ACCESSORY_STRINGS[1], "CableDeck");
        assert_eq!(ACCESSORY_STRINGS[3], "1.1.0");
        assert_eq!(ACCESSORY_STRINGS[4], "https://github.com/halilmeseee/cabledeck");
        assert!(ACCESSORY_STRINGS.iter().all(|s| !s.contains('\0')));
    }
}
