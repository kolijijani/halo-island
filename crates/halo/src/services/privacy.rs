//! Event-driven Camera & Microphone active watcher (Privacy Dot).
//! Watches Windows `CapabilityAccessManager\ConsentStore\{webcam,microphone}` via
//! `RegNotifyChangeKeyValue` + `WaitForMultipleObjects`. Zero CPU at rest.

use crate::events::{AppEvent, EventSink};
use std::thread::JoinHandle;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegNotifyChangeKeyValue, RegOpenKeyExW, RegQueryValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
    REG_QWORD, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};

const CAM_PATH: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\webcam";
const MIC_PATH: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";

pub struct PrivacyWatcher {
    stop_event: isize,
    thread: Option<JoinHandle<()>>,
}

impl PrivacyWatcher {
    pub fn start(sink: EventSink) -> Result<Self, String> {
        let stop = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|e| format!("CreateEventW: {e}"))?;
        let stop_raw = stop.0 as isize;
        let thread = std::thread::Builder::new()
            .name("halo-privacy".into())
            .spawn(move || run_watcher(HANDLE(stop_raw as *mut _), sink))
            .map_err(|e| format!("spawn: {e}"))?;
        Ok(Self { stop_event: stop_raw, thread: Some(thread) })
    }
}

impl Drop for PrivacyWatcher {
    fn drop(&mut self) {
        let h = HANDLE(self.stop_event as *mut _);
        unsafe {
            let _ = SetEvent(h);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_key(path: &str, access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let w = wide(path);
    let mut hkey = HKEY::default();
    let ok = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()), 0, access, &mut hkey).is_ok() };
    ok.then_some(hkey)
}

fn read_u64(hkey: HKEY, name: &str) -> Option<u64> {
    let w = wide(name);
    let mut ty = REG_VALUE_TYPE::default();
    let mut val = 0u64;
    let mut size = std::mem::size_of::<u64>() as u32;
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(w.as_ptr()),
            None,
            Some(&mut ty),
            Some(&mut val as *mut u64 as *mut u8),
            Some(&mut size),
        )
        .is_ok()
    };
    (ok && ty == REG_QWORD && size == 8).then_some(val)
}

fn subkey_active(parent: HKEY) -> bool {
    let mut idx = 0u32;
    let mut name_buf = [0u16; 260];
    loop {
        let mut len = name_buf.len() as u32;
        let res = unsafe {
            RegEnumKeyExW(parent, idx, PWSTR(name_buf.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None)
        };
        if res.is_err() {
            break;
        }
        idx += 1;
        let mut sub = HKEY::default();
        if unsafe { RegOpenKeyExW(parent, PCWSTR(name_buf.as_ptr()), 0, KEY_READ, &mut sub).is_ok() } {
            let start = read_u64(sub, "LastUsedTimeStart").unwrap_or(0);
            let stop = read_u64(sub, "LastUsedTimeStop").unwrap_or(1);
            let active = start > 0 && stop == 0;
            unsafe {
                let _ = RegCloseKey(sub);
            }
            if active {
                return true;
            }
        }
    }
    false
}

fn is_capability_active(base_path: &str) -> bool {
    if let Some(root) = open_key(base_path, KEY_READ) {
        let hit = subkey_active(root);
        unsafe {
            let _ = RegCloseKey(root);
        }
        if hit {
            return true;
        }
    }
    let non_pkg = format!("{base_path}\\NonPackaged");
    if let Some(np) = open_key(&non_pkg, KEY_READ) {
        let hit = subkey_active(np);
        unsafe {
            let _ = RegCloseKey(np);
        }
        return hit;
    }
    false
}

fn run_watcher(stop_event: HANDLE, sink: EventSink) {
    let cam_key = open_key(CAM_PATH, KEY_READ | KEY_NOTIFY);
    let mic_key = open_key(MIC_PATH, KEY_READ | KEY_NOTIFY);
    if cam_key.is_none() && mic_key.is_none() {
        return;
    }
    let cam_ev = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok();
    let mic_ev = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok();

    let mut last = (is_capability_active(CAM_PATH), is_capability_active(MIC_PATH));
    if last.0 || last.1 {
        sink.send(AppEvent::Privacy { cam: last.0, mic: last.1 });
    }

    let flags = REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME;
    loop {
        let mut handles = Vec::with_capacity(3);
        handles.push(stop_event);
        if let (Some(k), Some(ev)) = (cam_key, cam_ev) {
            if unsafe { RegNotifyChangeKeyValue(k, true, flags, ev, true).is_ok() } {
                handles.push(ev);
            }
        }
        if let (Some(k), Some(ev)) = (mic_key, mic_ev) {
            if unsafe { RegNotifyChangeKeyValue(k, true, flags, ev, true).is_ok() } {
                handles.push(ev);
            }
        }
        if handles.len() == 1 {
            break;
        }
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait == WAIT_OBJECT_0 {
            break;
        }
        let cur = (is_capability_active(CAM_PATH), is_capability_active(MIC_PATH));
        if cur != last {
            last = cur;
            sink.send(AppEvent::Privacy { cam: cur.0, mic: cur.1 });
        }
    }

    if let Some(ev) = cam_ev {
        unsafe { let _ = CloseHandle(ev); }
    }
    if let Some(ev) = mic_ev {
        unsafe { let _ = CloseHandle(ev); }
    }
    if let Some(k) = cam_key {
        unsafe { let _ = RegCloseKey(k); }
    }
    if let Some(k) = mic_key {
        unsafe { let _ = RegCloseKey(k); }
    }
}
