//! Removable USB drive arrival/removal (`WM_DEVICECHANGE`) and 1-click safe eject.
//! Zero background threads or polling: Windows delivers `WM_DEVICECHANGE` directly
//! to the island's window; eject runs on a short-lived worker thread on click.

use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetVolumeInformationW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

pub const WM_DEVICECHANGE: u32 = 0x0219;
const DBT_DEVICEARRIVAL: usize = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
const DBT_DEVTYP_VOLUME: u32 = 0x0002;
const DRIVE_REMOVABLE: u32 = 2;

const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
const IOCTL_STORAGE_MEDIA_REMOVAL: u32 = 0x002D_4804;
const IOCTL_STORAGE_EJECT_MEDIA: u32 = 0x002D_4808;

#[repr(C)]
struct DevBroadcastVolume {
    dbcv_size: u32,
    dbcv_devicetype: u32,
    dbcv_reserved: u32,
    dbcv_unitmask: u32,
    dbcv_flags: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsbEvent {
    Arrived { letter: char, label: String },
    Removed { letter: char },
}

/// Inspect a `WM_DEVICECHANGE` message and return a removable USB volume event, if any.
pub fn handle_device_change(wp: WPARAM, lp: LPARAM) -> Option<UsbEvent> {
    let arrived = match wp.0 {
        DBT_DEVICEARRIVAL => true,
        DBT_DEVICEREMOVECOMPLETE => false,
        _ => return None,
    };
    if lp.0 == 0 {
        return None;
    }
    let hdr = unsafe { &*(lp.0 as *const DevBroadcastVolume) };
    if hdr.dbcv_devicetype != DBT_DEVTYP_VOLUME || hdr.dbcv_unitmask == 0 {
        return None;
    }
    let bit = hdr.dbcv_unitmask.trailing_zeros();
    if bit >= 26 {
        return None;
    }
    let letter = (b'A' + bit as u8) as char;
    if !arrived {
        return Some(UsbEvent::Removed { letter });
    }
    let root: Vec<u16> = format!("{letter}:\\\0").encode_utf16().collect();
    let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
    if kind != DRIVE_REMOVABLE {
        return None;
    }
    let mut name_buf = [0u16; 128];
    let ok = unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            Some(&mut name_buf),
            None,
            None,
            None,
            None,
        )
        .is_ok()
    };
    let label = if ok {
        let len = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
        String::from_utf16_lossy(&name_buf[..len]).trim().to_string()
    } else {
        String::new()
    };
    let label = if label.is_empty() { "USB Drive".to_string() } else { label };
    Some(UsbEvent::Arrived { letter, label })
}

/// Lock, dismount, and safely eject a removable drive (`'E'`, etc.).
/// Call from a background thread so UI never blocks.
pub fn eject_drive(letter: char) -> Result<(), String> {
    let path: Vec<u16> = format!("\\\\.\\{letter}:\0").encode_utf16().collect();
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    }
    .map_err(|e| format!("open {letter}: failed ({e})"))?;

    let mut returned = 0u32;
    let res = (|| -> Result<(), String> {
        unsafe {
            DeviceIoControl(handle, FSCTL_LOCK_VOLUME, None, 0, None, 0, Some(&mut returned), None)
                .map_err(|_| "Drive is in use".to_string())?;
            DeviceIoControl(handle, FSCTL_DISMOUNT_VOLUME, None, 0, None, 0, Some(&mut returned), None)
                .map_err(|_| "Could not dismount drive".to_string())?;
            let prevent: u8 = 0;
            let _ = DeviceIoControl(
                handle,
                IOCTL_STORAGE_MEDIA_REMOVAL,
                Some(&prevent as *const u8 as *const c_void),
                1,
                None,
                0,
                Some(&mut returned),
                None,
            );
            DeviceIoControl(handle, IOCTL_STORAGE_EJECT_MEDIA, None, 0, None, 0, Some(&mut returned), None)
                .map_err(|_| "Eject failed".to_string())?;
        }
        Ok(())
    })();

    unsafe {
        let _ = CloseHandle(handle);
    }
    res
}
