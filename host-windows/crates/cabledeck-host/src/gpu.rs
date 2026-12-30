//! GPU discovery. Only DXGI adapter enumeration (descriptions / LUIDs): no D3D11/CUDA device is
//! created, so a sleeping dGPU is not woken up.

use anyhow::{Context, Result};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};

pub const VENDOR_INTEL: u32 = 0x8086;
pub const VENDOR_NVIDIA: u32 = 0x10DE;

#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub name: String,
    pub vendor_id: u32,
    pub luid: LUID,
}

pub fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

/// Lists hardware adapters without creating any device on them.
pub fn enumerate_adapters() -> Result<Vec<AdapterInfo>> {
    let mut out = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().context("CreateDXGIFactory1")?;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let desc = adapter.GetDesc1()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            out.push(AdapterInfo {
                name: wide_to_string(&desc.Description),
                vendor_id: desc.VendorId,
                luid: desc.AdapterLuid,
            });
        }
    }
    Ok(out)
}
