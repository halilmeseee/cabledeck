//! Default audio output routing while sound goes to the tablet (Windows Core Audio).
//!
//! Before a session streams audio, the current default render endpoint (e.g. the laptop's
//! Realtek speakers) is remembered and the virtual audio line (VB-Audio "CABLE Input") becomes
//! the default output, so every app plays into the line that is captured for the tablet and the
//! laptop goes quiet. When the session ends (stop, cable pulled, app closed) the remembered
//! endpoint is the default again.
//!
//! Windows has no public API to change the default endpoint; the `IPolicyConfig` COM interface
//! (what the Sound control panel uses, stable since Windows 7) does it.
//!
//! Crash safety: the remembered endpoint IDs are written to
//! `%LOCALAPPDATA%\CableDeck\audio-restore.txt` before the switch and removed after the restore.
//! A leftover file (host killed) is applied by the next `cabledeck-host` start or by
//! `cabledeck-host --restore-audio`, which CableDeck.exe runs when it starts.

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Media::Audio::{
    eCommunications, eConsole, eMultimedia, eRender, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};

use self::ffi::IPolicyConfig;
use crate::audio::{friendly_name, pick_by_hints, ComGuard, VIRTUAL_ENDPOINT_HINTS};

/// CLSID_CPolicyConfigClient
const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[allow(non_snake_case)] // COM method names are the ABI's
mod ffi {
    use core::ffi::c_void;
    use windows::core::{interface, IUnknown, IUnknown_Vtbl, HRESULT, PCWSTR};
    use windows::Win32::Media::Audio::ERole;

    /// IPolicyConfig (Windows 7+). Only `SetDefaultEndpoint` is called; the methods before it
    /// are declared so its vtable slot is right.
    #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut c_void) -> HRESULT;
        fn GetDeviceFormat(&self, device: PCWSTR, default: i32, format: *mut *mut c_void) -> HRESULT;
        fn ResetDeviceFormat(&self, device: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(&self, device: PCWSTR, endpoint: *mut c_void, mix: *mut c_void) -> HRESULT;
        fn GetProcessingPeriod(&self, device: PCWSTR, default: i32, period: *mut i64, min: *mut i64) -> HRESULT;
        fn SetProcessingPeriod(&self, device: PCWSTR, period: *mut i64) -> HRESULT;
        fn GetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
        fn SetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
        fn GetPropertyValue(&self, device: PCWSTR, key: *const c_void, value: *mut c_void) -> HRESULT;
        fn SetPropertyValue(&self, device: PCWSTR, key: *const c_void, value: *mut c_void) -> HRESULT;
        fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
    }

    /// The generated methods are private to this module.
    pub fn set_default_endpoint(policy: &IPolicyConfig, device: PCWSTR, role: ERole) -> HRESULT {
        unsafe { policy.SetDefaultEndpoint(device, role) }
    }
}

/// Serialises routing changes (session thread, exit handlers).
static LOCK: Mutex<()> = Mutex::new(());

fn restore_file() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("CableDeck").join("audio-restore.txt")
}

/// Default endpoints to put back: `console` (also used for multimedia) and `communications`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Saved {
    console: String,
    communications: String,
}

impl Saved {
    fn to_text(&self) -> String {
        format!("console={}\ncommunications={}\n", self.console, self.communications)
    }

    fn parse(text: &str) -> Option<Self> {
        let field = |k: &str| {
            text.lines()
                .find_map(|l| l.trim().strip_prefix(k).and_then(|v| v.strip_prefix('=')))
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let console = field("console")?;
        let communications = field("communications").unwrap_or_else(|| console.clone());
        Some(Self { console, communications })
    }
}

fn device_id(d: &IMMDevice) -> Result<String> {
    unsafe {
        let p = d.GetId()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(s)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Active render endpoints: (id, friendly name).
fn endpoints(enumerator: &IMMDeviceEnumerator) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    unsafe {
        let collection = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..collection.GetCount()? {
            if let Ok(d) = collection.Item(i) {
                out.push((device_id(&d)?, friendly_name(&d).unwrap_or_default()));
            }
        }
    }
    Ok(out)
}

fn default_id(enumerator: &IMMDeviceEnumerator, role: ERole) -> Option<String> {
    unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) }.ok().and_then(|d| device_id(&d).ok())
}

fn set_default(policy: &IPolicyConfig, id: &str, roles: &[ERole]) -> Result<()> {
    let w = wide(id);
    for &role in roles {
        ffi::set_default_endpoint(policy, PCWSTR(w.as_ptr()), role)
            .ok()
            .with_context(|| format!("SetDefaultEndpoint({role:?})"))?;
    }
    Ok(())
}

fn policy() -> Result<IPolicyConfig> {
    unsafe { CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }.context("IPolicyConfig")
}

/// Runs `f` on a fresh MTA thread (callers may sit in any COM apartment, or none).
fn on_com_thread<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    std::thread::Builder::new()
        .name("audio-route".into())
        .spawn(move || {
            let _com = ComGuard::init()?;
            f()
        })?
        .join()
        .map_err(|_| anyhow::anyhow!("audio-route thread panicked"))?
}

/// The default output is the virtual line while this lives; dropping it restores the endpoint
/// that was the default before.
pub struct Route {
    _private: (),
}

impl Drop for Route {
    fn drop(&mut self) {
        restore_pending();
    }
}

/// Makes the virtual audio line the default output. `Ok(None)`: no virtual line installed (the
/// whole mix is captured from the speakers instead) or it already is the default.
pub fn route_to_virtual() -> Result<Option<Route>> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    on_com_thread(|| {
        let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let all = endpoints(&enumerator)?;
        let names: Vec<String> = all.iter().map(|(_, n)| n.clone()).collect();
        let Some(i) = pick_by_hints(&names, VIRTUAL_ENDPOINT_HINTS) else {
            log::info!("Ses: sanal ses hattı yok; varsayılan çıkış değiştirilmedi");
            return Ok(None);
        };
        let (virt_id, virt_name) = all[i].clone();
        let console = default_id(&enumerator, eConsole);
        let communications = default_id(&enumerator, eCommunications);
        if console.as_deref() == Some(virt_id.as_str()) && communications.as_deref() == Some(virt_id.as_str()) {
            log::info!("Ses: varsayılan çıkış zaten {virt_name}");
            return Ok(None);
        }
        let file = restore_file();
        // A leftover file holds the real original (written before an earlier switch the host
        // did not live to undo): keep it, never overwrite it with the virtual line.
        if !file.exists() {
            let Some(console) = console.filter(|c| *c != virt_id) else {
                return Ok(None);
            };
            let communications = communications.filter(|c| *c != virt_id).unwrap_or_else(|| console.clone());
            let saved = Saved { console, communications };
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&file, saved.to_text()).with_context(|| format!("{} yazılamadı", file.display()))?;
        }
        set_default(&policy()?, &virt_id, &[eConsole, eMultimedia, eCommunications])?;
        log::info!("Ses: varsayılan çıkış → {virt_name} (tablete yönlendirildi)");
        Ok(Some(Route { _private: () }))
    })
}

/// Puts the remembered default output back, if a switch is pending. Safe to call at any time
/// and from any thread; does nothing without a restore file.
pub fn restore_pending() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = restore_file();
    let Ok(text) = std::fs::read_to_string(&file) else { return };
    let result = on_com_thread(move || {
        let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let all = endpoints(&enumerator)?;
        let active = |id: &str| all.iter().any(|(i, _)| i == id);
        let name = |id: &str| all.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or_default();
        // The remembered speaker may be gone (USB headset unplugged): any real output then.
        let fallback = all
            .iter()
            .find(|(_, n)| pick_by_hints(std::slice::from_ref(n), VIRTUAL_ENDPOINT_HINTS).is_none())
            .map(|(id, _)| id.clone());
        let saved = Saved::parse(&text);
        let console = saved.as_ref().map(|s| s.console.clone()).filter(|c| active(c)).or_else(|| fallback.clone());
        let Some(console) = console else {
            log::warn!("Ses: geri dönülecek ses çıkışı yok");
            return Ok(());
        };
        let communications =
            saved.map(|s| s.communications).filter(|c| active(c)).unwrap_or_else(|| console.clone());
        let policy = policy()?;
        set_default(&policy, &console, &[eConsole, eMultimedia])?;
        set_default(&policy, &communications, &[eCommunications])?;
        log::info!("Ses: varsayılan çıkış geri alındı → {}", name(&console));
        Ok(())
    });
    match result {
        Ok(()) => {
            let _ = std::fs::remove_file(&file);
        }
        Err(e) => log::warn!("Ses çıkışı geri alınamadı: {e:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_endpoints_round_trip() {
        let s = Saved { console: "{0.0.0.00000000}.{a}".into(), communications: "{0.0.0.00000000}.{b}".into() };
        assert_eq!(Saved::parse(&s.to_text()), Some(s));
    }

    #[test]
    fn communications_defaults_to_console_and_garbage_is_rejected() {
        let s = Saved::parse("console={x}\n").unwrap();
        assert_eq!(s.communications, "{x}");
        assert!(Saved::parse("").is_none());
        assert!(Saved::parse("console=\n").is_none());
    }
}
