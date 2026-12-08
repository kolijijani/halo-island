//! On-demand in-app pickers for the Dock Control Center:
//! - Wi-Fi networks (`netsh wlan show networks mode=bssid` + `connect` / `disconnect`)
//! - Bluetooth paired devices (WinRT `DeviceInformation` + RFCOMM/GATT wake)
//! - Sound output playback endpoints (CoreAudio `IMMDeviceEnumerator` + `IPolicyConfig`)
//!
//! Idle cost: zero. Nothing runs at rest; each scan or action runs on a short-lived
//! worker thread only when the user opens that sub-view or clicks an item, then posts
//! [`WM_CC_PICKER_DATA`] to the Control Center HWND so it repaints cleanly.

use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Posted to the Control Center HWND whenever an async scan or switch completes.
pub const WM_CC_PICKER_DATA: u32 = WM_APP + 0x57;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u8,
    pub secured: bool,
    pub connected: bool,
    pub saved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BtDevice {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
    pub is_le: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOutput {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppMixerSession {
    pub pid: u32,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub active: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PickerSnapshot {
    pub wifi: Vec<WifiNetwork>,
    pub wifi_loading: bool,
    pub wifi_status: String,
    pub bt: Vec<BtDevice>,
    pub bt_loading: bool,
    pub bt_status: String,
    pub audio: Vec<AudioOutput>,
    pub audio_loading: bool,
    pub audio_status: String,
    pub mixer: Vec<AppMixerSession>,
    pub mixer_loading: bool,
    pub mixer_status: String,
}

static CACHE: OnceLock<Mutex<PickerSnapshot>> = OnceLock::new();

fn cache() -> &'static Mutex<PickerSnapshot> {
    CACHE.get_or_init(|| Mutex::new(PickerSnapshot::default()))
}

pub fn snapshot() -> PickerSnapshot {
    cache().lock().map(|g| g.clone()).unwrap_or_default()
}

fn notify(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            HWND(hwnd_raw as *mut _),
            WM_CC_PICKER_DATA,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

// ---------------------------------------------------------------------------
// Wi-Fi
// ---------------------------------------------------------------------------

pub fn refresh_wifi_async(current_ssid: String, notify_hwnd: HWND) {
    if cfg!(test) {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.wifi_loading = true;
        g.wifi_status.clear();
    }
    let raw = notify_hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("halo-cc-wifi".into())
        .spawn(move || {
            let cur = (!current_ssid.is_empty()).then_some(current_ssid.as_str());
            let (list, hint) = scan_wifi_networks(cur);
            if let Ok(mut g) = cache().lock() {
                g.wifi = list;
                g.wifi_loading = false;
                if !hint.is_empty() {
                    g.wifi_status = hint;
                }
            }
            notify(raw);
        });
}

pub fn connect_wifi_async(ssid: String, notify_hwnd: HWND) {
    if cfg!(test) || ssid.is_empty() {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.wifi_status = format!("Connecting to {ssid}…");
    }
    let raw = notify_hwnd.0 as isize;
    notify(raw);
    let _ = std::thread::Builder::new()
        .name("halo-cc-wifi-conn".into())
        .spawn(move || {
            let out = Command::new("netsh")
                .args(["wlan", "connect", &format!("name={ssid}"), &format!("ssid={ssid}")])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            let ok = out.as_ref().is_ok_and(|o| o.status.success());
            let msg = if ok {
                format!("Joining {ssid}…")
            } else {
                format!("No saved profile for {ssid}")
            };
            let (list, _) = scan_wifi_networks(ok.then_some(ssid.as_str()));
            if let Ok(mut g) = cache().lock() {
                g.wifi = list;
                g.wifi_loading = false;
                g.wifi_status = msg;
            }
            notify(raw);
        });
}

pub fn disconnect_wifi_async(notify_hwnd: HWND) {
    if cfg!(test) {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.wifi_status = "Disconnecting…".into();
    }
    let raw = notify_hwnd.0 as isize;
    notify(raw);
    let _ = std::thread::Builder::new()
        .name("halo-cc-wifi-disc".into())
        .spawn(move || {
            let _ = Command::new("netsh")
                .args(["wlan", "disconnect"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            let (list, _) = scan_wifi_networks(None);
            if let Ok(mut g) = cache().lock() {
                g.wifi = list;
                g.wifi_loading = false;
                g.wifi_status = "Disconnected".into();
            }
            notify(raw);
        });
}

fn saved_wifi_profiles() -> HashSet<String> {
    let mut set = HashSet::new();
    let Ok(out) = Command::new("netsh")
        .args(["wlan", "show", "profiles"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return set;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some((_, rhs)) = line.split_once(':') {
            let trimmed = rhs.trim();
            if !trimmed.is_empty() && line.to_ascii_lowercase().contains("profile") {
                set.insert(trimmed.to_string());
            }
        }
    }
    set
}

fn scan_wifi_networks(current_ssid: Option<&str>) -> (Vec<WifiNetwork>, String) {
    let saved = saved_wifi_profiles();
    let Ok(out) = Command::new("netsh")
        .args(["wlan", "show", "networks", "mode=bssid"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return (Vec::new(), String::new());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let low = text.to_ascii_lowercase();
    let hint = if low.contains("location") && (low.contains("permission") || low.contains("privacy") || low.contains("require")) {
        "Enable Windows Location permission to scan nearby Wi-Fi".to_string()
    } else if low.contains("powered down") || low.contains("not running") {
        "Wi-Fi adapter is turned off".to_string()
    } else {
        String::new()
    };
    (parse_netsh_networks(&text, current_ssid, &saved), hint)
}

pub(crate) fn parse_netsh_networks(
    text: &str,
    current_ssid: Option<&str>,
    saved: &HashSet<String>,
) -> Vec<WifiNetwork> {
    let mut out: Vec<WifiNetwork> = Vec::new();
    let mut cur_ssid: Option<String> = None;
    let mut cur_sec = true;
    let mut cur_sig: u8 = 0;

    let flush = |out: &mut Vec<WifiNetwork>,
                 cur_ssid: &mut Option<String>,
                 cur_sec: bool,
                 cur_sig: u8| {
        if let Some(ssid) = cur_ssid.take() {
            if ssid.is_empty() {
                return;
            }
            let connected = current_ssid.is_some_and(|c| c.eq_ignore_ascii_case(&ssid));
            let is_saved = saved.contains(&ssid) || connected;
            if let Some(existing) = out.iter_mut().find(|n| n.ssid.eq_ignore_ascii_case(&ssid)) {
                existing.signal = existing.signal.max(cur_sig);
                existing.connected |= connected;
                existing.saved |= is_saved;
            } else {
                out.push(WifiNetwork {
                    ssid,
                    signal: cur_sig,
                    secured: cur_sec,
                    connected,
                    saved: is_saved,
                });
            }
        }
    };

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.starts_with("SSID ") {
            flush(&mut out, &mut cur_ssid, cur_sec, cur_sig);
            cur_sec = true;
            cur_sig = 0;
            if let Some((_, rhs)) = line.split_once(':') {
                let s = rhs.trim();
                if !s.is_empty() {
                    cur_ssid = Some(s.to_string());
                }
            }
        } else if line.to_ascii_lowercase().starts_with("authentication") {
            if let Some((_, rhs)) = line.split_once(':') {
                cur_sec = !rhs.trim().eq_ignore_ascii_case("open");
            }
        } else if line.to_ascii_lowercase().starts_with("signal") {
            if let Some((_, rhs)) = line.split_once(':') {
                if let Ok(v) = rhs.trim().trim_end_matches('%').trim().parse::<u8>() {
                    cur_sig = cur_sig.max(v.min(100));
                }
            }
        }
    }
    flush(&mut out, &mut cur_ssid, cur_sec, cur_sig);

    // Ensure currently connected SSID is always present even if hidden from broadcast scan.
    if let Some(c) = current_ssid {
        if !c.is_empty() && !out.iter().any(|n| n.ssid.eq_ignore_ascii_case(c)) {
            out.push(WifiNetwork {
                ssid: c.to_string(),
                signal: 100,
                secured: true,
                connected: true,
                saved: true,
            });
        }
    }

    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.saved.cmp(&a.saved))
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    out
}

// ---------------------------------------------------------------------------
// Bluetooth
// ---------------------------------------------------------------------------

pub fn refresh_bluetooth_async(notify_hwnd: HWND) {
    if cfg!(test) {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.bt_loading = true;
        g.bt_status.clear();
    }
    let raw = notify_hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("halo-cc-bt".into())
        .spawn(move || {
            let list = scan_bluetooth_devices();
            if let Ok(mut g) = cache().lock() {
                g.bt = list;
                g.bt_loading = false;
            }
            notify(raw);
        });
}

pub fn connect_bluetooth_async(dev: BtDevice, notify_hwnd: HWND) {
    if cfg!(test) {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.bt_status = if dev.paired {
            format!("Connecting {}…", dev.name)
        } else {
            format!("Pairing {}…", dev.name)
        };
    }
    let raw = notify_hwnd.0 as isize;
    notify(raw);
    let _ = std::thread::Builder::new()
        .name("halo-cc-bt-conn".into())
        .spawn(move || {
            let (ok, msg) = if dev.paired {
                let ok = wake_bluetooth_device(&dev);
                let msg = if ok {
                    format!("Requested connection to {}", dev.name)
                } else {
                    format!("Could not reach {}", dev.name)
                };
                (ok, msg)
            } else {
                let ok = pair_bluetooth_device(&dev);
                let msg = if ok {
                    format!("Paired {}", dev.name)
                } else {
                    format!("Pairing {} requires Windows prompt", dev.name)
                };
                (ok, msg)
            };
            let _ = ok;
            let list = scan_bluetooth_devices();
            if let Ok(mut g) = cache().lock() {
                g.bt = list;
                g.bt_loading = false;
                g.bt_status = msg;
            }
            notify(raw);
        });
}

fn scan_bluetooth_devices() -> Vec<BtDevice> {
    use windows::core::HSTRING;
    use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Foundation::IPropertyValue;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let mut out: Vec<BtDevice> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for (is_le, paired, selector) in [
        (false, true, BluetoothDevice::GetDeviceSelectorFromPairingState(true).ok()),
        (true, true, BluetoothLEDevice::GetDeviceSelectorFromPairingState(true).ok()),
        (false, false, BluetoothDevice::GetDeviceSelectorFromPairingState(false).ok()),
        (true, false, BluetoothLEDevice::GetDeviceSelectorFromPairingState(false).ok()),
    ] {
        let Some(sel) = selector else { continue };
        let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(&sel) else {
            continue;
        };
        let Ok(coll) = op.get() else { continue };
        let n = coll.Size().unwrap_or(0);
        for i in 0..n {
            let Ok(info) = coll.GetAt(i) else { continue };
            let name = info.Name().map(|s| s.to_string_lossy()).unwrap_or_default();
            let id = info.Id().map(|s| s.to_string_lossy()).unwrap_or_default();
            if name.trim().is_empty() || id.is_empty() {
                continue;
            }
            let key = name.trim().to_ascii_lowercase();
            let connected = paired
                && info
                    .Properties()
                    .ok()
                    .and_then(|props| props.Lookup(&HSTRING::from("System.Devices.Aep.IsConnected")).ok())
                    .and_then(|v| windows::core::Interface::cast::<IPropertyValue>(&v).ok())
                    .and_then(|pv| pv.GetBoolean().ok())
                    .unwrap_or(false);
            if let Some(existing) = out.iter_mut().find(|d| d.name.eq_ignore_ascii_case(&name)) {
                existing.connected |= connected;
                existing.paired |= paired;
                continue;
            }
            if seen.insert(key) {
                out.push(BtDevice {
                    id,
                    name: name.trim().to_string(),
                    connected,
                    paired,
                    is_le,
                });
            }
        }
    }

    if com {
        unsafe { CoUninitialize() };
    }
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.paired.cmp(&a.paired))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

fn pair_bluetooth_device(dev: &BtDevice) -> bool {
    use windows::core::HSTRING;
    use windows::Devices::Enumeration::{DeviceInformation, DevicePairingResultStatus};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let id = HSTRING::from(dev.id.as_str());
    let ok = DeviceInformation::CreateFromIdAsync(&id)
        .ok()
        .and_then(|op| op.get().ok())
        .and_then(|info| info.Pairing().ok())
        .and_then(|p| p.PairAsync().ok())
        .and_then(|op| op.get().ok())
        .and_then(|res| res.Status().ok())
        .is_some_and(|st| matches!(st, DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired));
    if com {
        unsafe { CoUninitialize() };
    }
    ok
}

fn wake_bluetooth_device(dev: &BtDevice) -> bool {
    use windows::core::HSTRING;
    use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice, BluetoothLEDevice};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let id = HSTRING::from(dev.id.as_str());
    let ok = if dev.is_le {
        BluetoothLEDevice::FromIdAsync(&id)
            .ok()
            .and_then(|op| op.get().ok())
            .and_then(|d| d.GetGattServicesWithCacheModeAsync(BluetoothCacheMode::Uncached).ok())
            .and_then(|op| op.get().ok())
            .is_some()
    } else {
        BluetoothDevice::FromIdAsync(&id)
            .ok()
            .and_then(|op| op.get().ok())
            .and_then(|d| d.RequestAccessAsync().ok())
            .and_then(|op| op.get().ok())
            .is_some()
    };
    if com {
        unsafe { CoUninitialize() };
    }
    ok
}

// ---------------------------------------------------------------------------
// Sound Output (CoreAudio IMMDeviceEnumerator + IPolicyConfig)
// ---------------------------------------------------------------------------

pub fn refresh_audio_outputs_async(notify_hwnd: HWND) {
    if cfg!(test) {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.audio_loading = true;
        g.audio_status.clear();
    }
    let raw = notify_hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("halo-cc-audio".into())
        .spawn(move || {
            let list = list_audio_outputs();
            if let Ok(mut g) = cache().lock() {
                g.audio = list;
                g.audio_loading = false;
            }
            notify(raw);
        });
}

pub fn select_audio_output_async(id: String, name: String, notify_hwnd: HWND) {
    if cfg!(test) || id.is_empty() {
        return;
    }
    let raw = notify_hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("halo-cc-audio-set".into())
        .spawn(move || {
            let ok = set_default_audio_output(&id);
            let list = list_audio_outputs();
            if let Ok(mut g) = cache().lock() {
                g.audio = list;
                g.audio_loading = false;
                g.audio_status = if ok {
                    format!("Switched to {name}")
                } else {
                    "Could not switch audio output".into()
                };
            }
            notify(raw);
        });
}

pub fn list_audio_outputs() -> Vec<AudioOutput> {
    use windows::core::GUID;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

    const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };

    let mut out = Vec::new();
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let Ok(enm): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            if com {
                CoUninitialize();
            }
            return out;
        };
        let default_id = enm
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|d| d.GetId().ok())
            .map(|pw| {
                let s = pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pw.0 as *const _));
                s
            })
            .unwrap_or_default();

        if let Ok(coll) = enm.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
            let count = coll.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(dev) = coll.Item(i) else { continue };
                let id = dev
                    .GetId()
                    .ok()
                    .map(|pw| {
                        let s = pw.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(pw.0 as *const _));
                        s
                    })
                    .unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                let name = dev
                    .OpenPropertyStore(STGM_READ)
                    .ok()
                    .and_then(|store| store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME).ok())
                    .and_then(|pv| PropVariantToStringAlloc(&pv).ok())
                    .map(|pw| {
                        let s = pw.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(pw.0 as *const _));
                        s
                    })
                    .unwrap_or_else(|| "Audio Output".to_string());
                let is_default = id == default_id;
                out.push(AudioOutput { id, name, is_default });
            }
        }
        if com {
            CoUninitialize();
        }
    }
    out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Switch Windows default audio playback endpoint directly via COM `IPolicyConfig::SetDefaultEndpoint`.
pub fn set_default_audio_output(device_id: &str) -> bool {
    use std::ffi::c_void;
    use windows::core::{GUID, HRESULT, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    // Standard undocumented Windows COM PolicyConfigClient / IPolicyConfig (Vista through Win11).
    const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    #[repr(C)]
    struct IPolicyConfigVtbl {
        // IUnknown (0..2)
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        // IPolicyConfig (3..12)
        _reserved: [usize; 10],
        // Slot 13: SetDefaultEndpoint(PCWSTR wszDeviceId, ERole eRole) -> HRESULT
        set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, u32) -> HRESULT,
    }

    let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let raw_unk: windows::core::Result<windows::core::IUnknown> =
            CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL);
        let mut ok = false;
        if let Ok(unk) = raw_unk {
            let mut iface: *mut c_void = std::ptr::null_mut();
            let hr = windows::core::Interface::query(&unk, &IID_IPOLICY_CONFIG, &mut iface);
            if hr.is_ok() && !iface.is_null() {
                let vtbl = *(iface as *const *const IPolicyConfigVtbl);
                // Set for eConsole (0), eMultimedia (1), eCommunications (2).
                let mut any_ok = false;
                for role in 0..3u32 {
                    if ((*vtbl).set_default_endpoint)(iface, PCWSTR(wide.as_ptr()), role).is_ok() {
                        any_ok = true;
                    }
                }
                ((*vtbl).release)(iface);
                ok = any_ok;
            }
        }
        if com {
            CoUninitialize();
        }
        ok
    }
}

// ---------------------------------------------------------------------------
// Per-App Volume Mixer (WASAPI IAudioSessionManager2 + ISimpleAudioVolume)
// ---------------------------------------------------------------------------

static MIXER_VOL_QUEUE: OnceLock<Mutex<Option<(u32, f32, isize)>>> = OnceLock::new();
static MIXER_VOL_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn refresh_app_mixer_async(notify_hwnd: HWND) {
    if cfg!(test) {
        return;
    }
    if let Ok(mut g) = cache().lock() {
        g.mixer_loading = true;
        g.mixer_status.clear();
    }
    let raw = notify_hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("halo-cc-mixer".into())
        .spawn(move || {
            let list = list_app_audio_sessions();
            if let Ok(mut g) = cache().lock() {
                g.mixer = list;
                g.mixer_loading = false;
            }
            notify(raw);
        });
}

pub fn set_app_mixer_volume_async(pid: u32, level: f32, notify_hwnd: HWND) {
    let clamped = level.clamp(0.0, 1.0);
    if let Ok(mut g) = cache().lock() {
        if let Some(s) = g.mixer.iter_mut().find(|s| s.pid == pid) {
            s.volume = clamped;
            if clamped > 0.005 {
                s.muted = false;
            }
        }
    }
    if cfg!(test) {
        return;
    }
    let raw = notify_hwnd.0 as isize;
    let q = MIXER_VOL_QUEUE.get_or_init(|| Mutex::new(None));
    if let Ok(mut slot) = q.lock() {
        *slot = Some((pid, clamped, raw));
    }
    if MIXER_VOL_BUSY
        .compare_exchange(false, true, std::sync::atomic::Ordering::AcqRel, std::sync::atomic::Ordering::Acquire)
        .is_ok()
    {
        let _ = std::thread::Builder::new()
            .name("halo-cc-mixer-vol".into())
            .spawn(move || {
                loop {
                    let next = MIXER_VOL_QUEUE
                        .get()
                        .and_then(|m| m.lock().ok().and_then(|mut g| g.take()));
                    let Some((target_pid, target_vol, hwnd_raw)) = next else {
                        break;
                    };
                    apply_app_audio_session(target_pid, Some(target_vol), if target_vol > 0.005 { Some(false) } else { None });
                    notify(hwnd_raw);
                }
                MIXER_VOL_BUSY.store(false, std::sync::atomic::Ordering::Release);
            });
    }
}

pub fn toggle_app_mixer_mute_async(pid: u32, notify_hwnd: HWND) {
    let mut next_mute = None;
    if let Ok(mut g) = cache().lock() {
        if let Some(s) = g.mixer.iter_mut().find(|s| s.pid == pid) {
            s.muted = !s.muted;
            next_mute = Some(s.muted);
        }
    }
    if cfg!(test) {
        return;
    }
    let Some(muted) = next_mute else { return };
    let raw = notify_hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("halo-cc-mixer-mute".into())
        .spawn(move || {
            apply_app_audio_session(pid, None, Some(muted));
            notify(raw);
        });
}

fn friendly_process_audio_name(pid: u32, display_name: &str) -> String {
    let trimmed = display_name.trim();
    if pid == 0 {
        return "System Sounds".to_string();
    }
    if !trimmed.is_empty() && !trimmed.starts_with('@') && !trimmed.contains(":\\") {
        return trimmed.to_string();
    }
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
            let _ = CloseHandle(h);
            if ok && len > 0 {
                let full = String::from_utf16_lossy(&buf[..len as usize]);
                if let Some(stem) = std::path::Path::new(&full).file_stem().and_then(|s| s.to_str()) {
                    let lower = stem.to_ascii_lowercase();
                    return match lower.as_str() {
                        "chrome" => "Google Chrome".into(),
                        "msedge" => "Microsoft Edge".into(),
                        "firefox" => "Firefox".into(),
                        "spotify" => "Spotify".into(),
                        "discord" => "Discord".into(),
                        "vlc" => "VLC Media Player".into(),
                        "code" => "VS Code".into(),
                        "halo" | "halo-island" => "Halo Island".into(),
                        _ => {
                            let mut chars = stem.chars();
                            match chars.next() {
                                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                                None => format!("PID {pid}"),
                            }
                        }
                    };
                }
            }
        }
    }
    format!("App ({pid})")
}

pub fn list_app_audio_sessions() -> Vec<AppMixerSession> {
    use std::collections::BTreeMap;
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
        IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    let mut by_pid: BTreeMap<u32, AppMixerSession> = BTreeMap::new();
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let Ok(enm): windows::core::Result<IMMDeviceEnumerator> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            if com {
                CoUninitialize();
            }
            return Vec::new();
        };
        if let Ok(dev) = enm.GetDefaultAudioEndpoint(eRender, eConsole) {
            if let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                if let Ok(sessions) = mgr.GetSessionEnumerator() {
                    let count = sessions.GetCount().unwrap_or(0);
                    for i in 0..count {
                        let Ok(ctrl) = sessions.GetSession(i) else { continue };
                        let state = ctrl.GetState().unwrap_or(AudioSessionStateExpired);
                        if state == AudioSessionStateExpired {
                            continue;
                        }
                        let active = state == AudioSessionStateActive;
                        let disp = ctrl
                            .GetDisplayName()
                            .ok()
                            .map(|pw| {
                                let s = pw.to_string().unwrap_or_default();
                                CoTaskMemFree(Some(pw.0 as *const _));
                                s
                            })
                            .unwrap_or_default();
                        let pid = ctrl
                            .cast::<IAudioSessionControl2>()
                            .ok()
                            .and_then(|c2| c2.GetProcessId().ok())
                            .unwrap_or(0);
                        let Ok(sav) = ctrl.cast::<ISimpleAudioVolume>() else { continue };
                        let vol = sav.GetMasterVolume().unwrap_or(1.0).clamp(0.0, 1.0);
                        let muted = sav.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                        let entry = by_pid.entry(pid).or_insert_with(|| AppMixerSession {
                            pid,
                            name: friendly_process_audio_name(pid, &disp),
                            volume: vol,
                            muted,
                            active,
                        });
                        entry.active |= active;
                        entry.volume = entry.volume.max(vol);
                        entry.muted &= muted;
                    }
                }
            }
        }
        if com {
            CoUninitialize();
        }
    }
    let mut list: Vec<AppMixerSession> = by_pid.into_values().collect();
    list.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| (a.pid == 0).cmp(&(b.pid == 0)))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    list
}

fn apply_app_audio_session(target_pid: u32, volume: Option<f32>, muted: Option<bool>) {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if let Ok(enm) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            if let Ok(dev) = enm.GetDefaultAudioEndpoint(eRender, eConsole) {
                if let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                    if let Ok(sessions) = mgr.GetSessionEnumerator() {
                        let count = sessions.GetCount().unwrap_or(0);
                        for i in 0..count {
                            let Ok(ctrl) = sessions.GetSession(i) else { continue };
                            if ctrl.GetState().unwrap_or(AudioSessionStateExpired) == AudioSessionStateExpired {
                                continue;
                            }
                            let pid = ctrl
                                .cast::<IAudioSessionControl2>()
                                .ok()
                                .and_then(|c2| c2.GetProcessId().ok())
                                .unwrap_or(0);
                            if pid != target_pid {
                                continue;
                            }
                            if let Ok(sav) = ctrl.cast::<ISimpleAudioVolume>() {
                                if let Some(m) = muted {
                                    let _ = sav.SetMute(m, std::ptr::null());
                                }
                                if let Some(v) = volume {
                                    let _ = sav.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
                                }
                            }
                        }
                    }
                }
            }
        }
        if com {
            CoUninitialize();
        }
    }
}
