//! Opening files, folders and URLs.
//!
//! `ShellExecuteW` never runs on the UI thread: shell handlers may run a
//! nested modal loop there that swallows the island's messages, and a UNC
//! path can block for many seconds while the network times out. Every call
//! gets a short-lived "halo-shell" STA thread instead.
//!
//! Targets arrive from drag-and-drop (shelf paths) and from pages (URLs), so
//! only two kinds are handed to the shell: existing absolute local or UNC
//! file-system paths, and `http`/`https` URLs. Anything else (`ms-settings:`,
//! `javascript:`, `shell:`, relative names that would be searched on `PATH`)
//! is logged and refused. Fixed exceptions: Settings > Apps > Startup
//! ([`open_startup_settings`]) and Settings > Privacy > Notifications
//! ([`open_notification_settings`]), constant URIs; Halo Island Recorder's
//! own action links ([`open_recorder_link`]): its fixed scheme and one
//! percent-encoded value, as `halo_core::recorder` builds them; and an app
//! by its AppUserModelID in the Apps folder ([`open_app`]), the characters
//! of an id only; the AI tab's Sign in: the Claude app's own `claude://`
//! link ([`open_claude_app`]) and a service's sign-in command in a console
//! window ([`run_in_console`]), its program checked, its arguments fixed.

use std::sync::atomic::{AtomicUsize, Ordering};
use windows::core::{w, HSTRING};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Shell calls allowed to be in progress at once. Calls stuck on an
/// unreachable share hold a slot each; past this, new ones are refused
/// instead of piling up threads.
const MAX_IN_FLIGHT: usize = 8;
/// Longest target accepted (the extended-length path limit).
const MAX_TARGET_CHARS: usize = 32_767;
/// Longest target quoted in a log line.
const LOG_CHARS: usize = 260;

static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Open a file, folder or URL with its default handler (asynchronously).
pub fn open(target: &str) {
    let kind = match classify(target) {
        Ok(k) => k,
        Err(why) => {
            crate::pwarn!("open refused ({why}): {}", for_log(target));
            return;
        }
    };
    let target = target.to_string();
    run("open", move || {
        if kind == Target::Path && std::fs::metadata(&target).is_err() {
            crate::pwarn!("open refused (not found): {}", for_log(&target));
            return;
        }
        let t = HSTRING::from(target.as_str());
        let r = unsafe { ShellExecuteW(None, w!("open"), &t, None, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("open failed ({}): {}", r.0 as isize, for_log(&target));
        }
    });
}

/// Open a built-in Windows shell/settings URI (`ms-screenclip:`, `ms-settings:*`, etc.).
pub fn open_system_uri(uri: &str) {
    if !is_safe_windows_uri(uri) {
        crate::pwarn!("open_system_uri refused: {}", for_log(uri));
        return;
    }
    let target = uri.to_string();
    run("open_system_uri", move || {
        let t = HSTRING::from(target.as_str());
        let r = unsafe { ShellExecuteW(None, w!("open"), &t, None, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("open_system_uri failed ({}): {}", r.0 as isize, for_log(&target));
        }
    });
}

/// Open dropped `files` with a running desktop app (`exe`), or fall back to each
/// file's default handler if `exe` is unavailable or inside `WindowsApps`.
pub fn open_with_exe(exe: Option<&str>, files: &[String]) {
    let clean: Vec<String> = files
        .iter()
        .filter(|f| matches!(classify(f), Ok(Target::Path)))
        .cloned()
        .collect();
    if clean.is_empty() {
        return;
    }
    let exe = exe
        .filter(|e| matches!(classify(e), Ok(Target::Path)) && !e.to_ascii_lowercase().contains(r"\windowsapps\"))
        .map(str::to_string);
    let Some(exe) = exe else {
        for f in &clean {
            open(f);
        }
        return;
    };
    run("open_with", move || {
        if std::fs::metadata(&exe).is_err() {
            return;
        }
        let args = clean
            .iter()
            .filter(|f| std::fs::metadata(f).is_ok())
            .map(|f| format!("\"{f}\""))
            .collect::<Vec<_>>()
            .join(" ");
        if args.is_empty() {
            return;
        }
        let exe_h = HSTRING::from(exe.as_str());
        let args_h = HSTRING::from(args.as_str());
        let r = unsafe { ShellExecuteW(None, w!("open"), &exe_h, &args_h, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("open_with failed ({}): {}", r.0 as isize, for_log(&exe));
        }
    });
}

/// Open one of Halo Island Recorder's action links (asynchronously). Only
/// the shape `halo_core::recorder` builds reaches the shell.
pub fn open_recorder_link(link: &str) {
    if !halo_core::recorder::is_action_link(link) {
        crate::pwarn!("recorder link refused: {}", for_log(link));
        return;
    }
    let link = link.to_string();
    run("recorder", move || {
        let t = HSTRING::from(link.as_str());
        let r = unsafe { ShellExecuteW(None, w!("open"), &t, None, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("recorder link failed ({})", r.0 as isize);
        }
    });
}

/// Open Settings > Apps > Startup (asynchronously). The Store build sends
/// people there when they turned Halo's startup task off in Windows, the only
/// place it can be turned back on.
pub fn open_startup_settings() {
    run("open", || {
        let r = unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:startupapps"), None, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("open failed ({}): ms-settings:startupapps", r.0 as isize);
        }
    });
}

/// Open Settings > Privacy & security > Notifications (asynchronously),
/// where Windows lists the apps that may read notifications: the only
/// place Notifications can be allowed again once turned off.
pub fn open_notification_settings() {
    run("open", || {
        let r = unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:privacy-notifications"), None, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("open failed ({}): ms-settings:privacy-notifications", r.0 as isize);
        }
    });
}

/// Open the app with this AppUserModelID the way Start does, through the
/// Apps folder (asynchronously): a notification's Open. Only an id made of
/// the characters ids use reaches the shell ([`app_id_ok`]).
pub fn open_app(app_id: &str) {
    if !app_id_ok(app_id) {
        crate::pwarn!("open app refused (not an app id): {}", for_log(app_id));
        return;
    }
    let args = format!("shell:AppsFolder\\{app_id}");
    run("open", move || {
        let r = unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &HSTRING::from(args.as_str()), None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("open app failed ({}): {}", r.0 as isize, for_log(&args));
        }
    });
}

/// Launch a dock app specification (`shell:AppsFolder\<AUMID>`, `folder:<path>`, `.lnk`, or `.exe` path) asynchronously.
pub fn open_dock_spec(spec: &str) {
    const APPS_PREFIX: &str = "shell:AppsFolder\\";
    let s = spec.trim();
    if let Some(folder) = s.strip_prefix("folder:") {
        open(folder.trim());
    } else if s.len() > APPS_PREFIX.len()
        && s.is_char_boundary(APPS_PREFIX.len())
        && s[..APPS_PREFIX.len()].eq_ignore_ascii_case(APPS_PREFIX)
    {
        open_app(&s[APPS_PREFIX.len()..]);
    } else {
        open(s);
    }
}

/// Open Windows' modern folder picker on the `halo-shell` STA thread and send `DockPinFolder` on selection.
pub fn pick_folder_for_dock(owner: windows::Win32::Foundation::HWND, sink: crate::events::EventSink) {
    let raw_owner = owner.0 as isize;
    run("pick_folder_for_dock", move || unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
        use windows::Win32::UI::Shell::{
            FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        };
        let Ok(dlg) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return;
        };
        if let Ok(opts) = dlg.GetOptions() {
            let _ = dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }
        let _ = dlg.SetTitle(w!("Pin Folder to Halo Dock"));
        if dlg.Show(HWND(raw_owner as *mut _)).is_err() {
            return;
        }
        if let Ok(item) = dlg.GetResult() {
            if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                let chosen = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.0 as *const _));
                if let Some(p) = chosen.filter(|p| !p.trim().is_empty()) {
                    sink.send(crate::events::AppEvent::DockPinFolder(format!("folder:{}", p.trim())));
                }
            }
        }
    });
}

/// Open a Windows folder picker to choose the Shelf folder; sends `AppEvent::ShelfFolderPicked`.
pub fn pick_shelf_folder(owner: windows::Win32::Foundation::HWND, sink: crate::events::EventSink) {
    let raw_owner = owner.0 as isize;
    run("pick_shelf_folder", move || unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
        use windows::Win32::UI::Shell::{
            FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        };
        let Ok(dlg) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return;
        };
        if let Ok(opts) = dlg.GetOptions() {
            let _ = dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PICKFOLDERS);
        }
        let _ = dlg.SetTitle(w!("Choose Shelf Folder"));
        if dlg.Show(HWND(raw_owner as *mut _)).is_err() {
            return;
        }
        if let Ok(item) = dlg.GetResult() {
            if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                let chosen = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.0 as *const _));
                if let Some(p) = chosen.filter(|p| !p.trim().is_empty()) {
                    sink.send(crate::events::AppEvent::ShelfFolderPicked(p.trim().to_string()));
                }
            }
        }
    });
}

/// Query `(total_desktops, active_index)` from Explorer's `VirtualDesktops` registry state (0 COM GUID fragility).
pub fn virtual_desktop_info() -> (usize, usize) {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops"),
            0,
            KEY_READ,
            &mut key,
        )
        .is_err()
            || key.is_invalid()
        {
            return (1, 0);
        }
        let mut ids_len = 0u32;
        let _ = RegQueryValueExW(key, w!("VirtualDesktopIDs"), None, None, None, Some(&mut ids_len));
        let mut ids = vec![0u8; ids_len as usize];
        if ids_len >= 16 {
            let _ = RegQueryValueExW(key, w!("VirtualDesktopIDs"), None, None, Some(ids.as_mut_ptr()), Some(&mut ids_len));
        }
        let count = (ids_len as usize / 16).max(1);

        let mut cur = [0u8; 16];
        let mut cur_len = 16u32;
        let mut active = 0usize;
        if RegQueryValueExW(key, w!("CurrentVirtualDesktop"), None, None, Some(cur.as_mut_ptr()), Some(&mut cur_len)).is_ok()
            && cur_len == 16
        {
            for (idx, chunk) in ids.chunks_exact(16).enumerate() {
                if chunk == cur {
                    active = idx;
                    break;
                }
            }
        }
        let _ = RegCloseKey(key);
        (count, active.min(count.saturating_sub(1)))
    }
}

/// Marker written to `KEYBDINPUT.dwExtraInfo` so Halo's own Win-key hook ignores synthetic chords.
pub const HALO_SYNTH_EXTRA: usize = 0x4841_4C4F;

/// Trigger a Windows Virtual Desktops (Spaces) shortcut asynchronously via `SendInput`.
pub fn spaces_action(cmd: &str) {
    let cmd = cmd.to_string();
    run("spaces_action", move || unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
            KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
            VK_D, VK_F4, VK_LCONTROL, VK_LEFT, VK_LWIN, VK_RIGHT, VK_TAB,
        };
        let is_ext = |vk: VIRTUAL_KEY| matches!(vk, VK_LWIN | VK_LEFT | VK_RIGHT);
        let key_ev = |vk: VIRTUAL_KEY, up: bool| {
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if is_ext(vk) {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if up {
                flags |= KEYEVENTF_KEYUP;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: HALO_SYNTH_EXTRA,
                    },
                },
            }
        };
        let send = |events: &[INPUT]| {
            let _ = SendInput(events, std::mem::size_of::<INPUT>() as i32);
        };
        // Give the Spaces popover ~65ms to finish dismissing so Explorer's desktop hotkey
        // listener receives the chord cleanly (especially Ctrl+Win+F4 to close a workspace).
        std::thread::sleep(std::time::Duration::from_millis(65));
        let chord = |mods: &[VIRTUAL_KEY], tap: VIRTUAL_KEY| {
            let down_mods: Vec<INPUT> = mods.iter().map(|&m| key_ev(m, false)).collect();
            send(&down_mods);
            std::thread::sleep(std::time::Duration::from_millis(25));
            send(&[key_ev(tap, false)]);
            std::thread::sleep(std::time::Duration::from_millis(25));
            send(&[key_ev(tap, true)]);
            std::thread::sleep(std::time::Duration::from_millis(25));
            let up_mods: Vec<INPUT> = mods.iter().rev().map(|&m| key_ev(m, true)).collect();
            send(&up_mods);
        };
        if cmd == "task_view" {
            chord(&[VK_LWIN], VK_TAB);
        } else if cmd == "new" {
            chord(&[VK_LCONTROL, VK_LWIN], VK_D);
        } else if cmd == "close" {
            chord(&[VK_LCONTROL, VK_LWIN], VK_F4);
        } else if let Some(rest) = cmd.strip_prefix("switch:") {
            let mut parts = rest.split(':');
            if let (Some(Ok(target)), Some(Ok(cur))) = (parts.next().map(str::parse::<isize>), parts.next().map(str::parse::<isize>)) {
                let diff = target - cur;
                let dir = if diff > 0 { VK_RIGHT } else { VK_LEFT };
                let steps = diff.unsigned_abs().min(16);
                if steps == 0 {
                    chord(&[VK_LWIN], VK_TAB);
                } else {
                    for i in 0..steps {
                        if i > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(45));
                        }
                        chord(&[VK_LCONTROL, VK_LWIN], dir);
                    }
                }
            }
        }
    });
}

/// Move `files` to the Windows Recycle Bin asynchronously (undoable, respects Explorer confirmation settings),
/// then notify `sink` (`DockAppsChanged`) so the dock's Recycle Bin stats refresh.
pub fn recycle_files_and_notify(files: &[String], sink: Option<crate::events::EventSink>) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FO_DELETE, SHFILEOPSTRUCTW};
    let mut from: Vec<u16> = Vec::new();
    for f in files {
        let trimmed = f.trim();
        if !trimmed.is_empty() {
            from.extend(trimmed.encode_utf16());
            from.push(0);
        }
    }
    if from.is_empty() {
        return;
    }
    from.push(0);
    run("recycle", move || {
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from.as_ptr()),
            fFlags: FOF_ALLOWUNDO.0 as u16,
            ..Default::default()
        };
        unsafe {
            let _ = SHFileOperationW(&mut op);
        }
        if let Some(s) = sink {
            s.send(crate::events::AppEvent::DockAppsChanged);
        }
    });
}

/// Move `files` to the Windows Recycle Bin asynchronously (undoable, respects Explorer confirmation settings).
#[allow(dead_code)]
pub fn recycle_files(files: &[String]) {
    recycle_files_and_notify(files, None);
}

/// Empty the Windows Recycle Bin (`SHEmptyRecycleBinW`) on a worker thread and refresh dock stats.
pub fn empty_recycle_bin(owner: windows::Win32::Foundation::HWND, sink: Option<crate::events::EventSink>) {
    empty_recycle_bin_with_flags(owner, 0, sink);
}

/// Immediately empty the Windows Recycle Bin without confirmation popup (used by the Recycle Bin stack's "Clear All").
pub fn empty_recycle_bin_now(owner: windows::Win32::Foundation::HWND, sink: Option<crate::events::EventSink>) {
    use windows::Win32::UI::Shell::{SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
    empty_recycle_bin_with_flags(owner, SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND, sink);
}

fn empty_recycle_bin_with_flags(
    owner: windows::Win32::Foundation::HWND,
    flags: u32,
    sink: Option<crate::events::EventSink>,
) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::SHEmptyRecycleBinW;
    let owner_raw = owner.0 as isize;
    run("empty_recycle_bin", move || {
        unsafe {
            let hwnd = windows::Win32::Foundation::HWND(owner_raw as *mut _);
            let _ = SHEmptyRecycleBinW(hwnd, PCWSTR::null(), flags);
        }
        if let Some(s) = sink {
            s.send(crate::events::AppEvent::DockAppsChanged);
        }
    });
}

/// Lightweight entry describing an item currently inside the Windows Recycle Bin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecycleBinEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Enumerate up to `limit` items currently in the Windows Recycle Bin using Shell COM
/// (`FOLDERID_RecycleBinFolder`). Called lazily only when the user opens the Recycle Bin stack.
pub fn scan_recycle_bin_items(limit: usize) -> Vec<RecycleBinEntry> {
    use windows::core::{GUID, Interface};
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::SystemServices::SFGAO_FOLDER;
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, FOLDERID_RecycleBinFolder, IEnumShellItems, IShellItem, IShellItem2,
        KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY,
    };

    if cfg!(test) || limit == 0 {
        return Vec::new();
    }
    const PKEY_SIZE: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac),
        pid: 12,
    };
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(folder): windows::core::Result<IShellItem> =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
        else {
            return out;
        };
        let Ok(enumerator): windows::core::Result<IEnumShellItems> =
            folder.BindToHandler(None, &BHID_EnumItems)
        else {
            return out;
        };
        let mut batch: [Option<IShellItem>; 1] = [None];
        while out.len() < limit {
            let mut fetched = 0u32;
            if enumerator.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            if let Some(item) = batch[0].take() {
                let name = item
                    .GetDisplayName(SIGDN_NORMALDISPLAY)
                    .ok()
                    .map(|pw| {
                        let s = pw.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(pw.0 as *const _));
                        s
                    })
                    .unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let is_dir = item
                    .GetAttributes(SFGAO_FOLDER)
                    .map(|a| (a.0 & SFGAO_FOLDER.0) != 0)
                    .unwrap_or(false);
                let size = if is_dir {
                    0
                } else {
                    item.cast::<IShellItem2>()
                        .ok()
                        .and_then(|i2| i2.GetUInt64(&PKEY_SIZE).ok())
                        .unwrap_or(0)
                };
                out.push(RecycleBinEntry { name, is_dir, size });
            }
        }
    }
    out
}

/// Query total item count and total byte size across all Recycle Bins (`SHQueryRecycleBinW`).
pub fn query_recycle_bin_stats() -> (u64, u64) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    if unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.is_ok() {
        (info.i64NumItems.max(0) as u64, info.i64Size.max(0) as u64)
    } else {
        (0, 0)
    }
}

/// Format byte size cleanly (`0 B`, `420 KB`, `12.4 MB`, `1.85 GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.0} KB", (b / KB).max(1.0))
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

/// Open the Claude app through its own link, `claude://` (asynchronously):
/// the AI tab's Sign in, used once the app's settings are on this PC, so
/// the link has the app to go to. It signs Claude Code in.
pub fn open_claude_app() {
    run("open", || {
        let r = unsafe { ShellExecuteW(None, w!("open"), w!("claude://"), None, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("open failed ({}): claude://", r.0 as isize);
        }
    });
}

/// Run a service's own sign-in command in a console window that stays open
/// after it (`cmd /k`), asynchronously: the AI tab's Sign in. `program` is
/// an existing absolute path, or a bare name (`claude`) for cmd to find on
/// PATH; `args` are the fixed words after it. Neither may hold a quote or a
/// character cmd reads (`% & | < > ^ !`), so the line runs as written.
pub fn run_in_console(program: &std::path::Path, args: &'static str) {
    let text = program.to_string_lossy().into_owned();
    let plain = |s: &str| !s.is_empty() && !s.chars().any(|c| c.is_control() || matches!(c, '"' | '%' | '&' | '|' | '<' | '>' | '^' | '!'));
    let bare = program.components().count() == 1 && !text.contains(['\\', '/', ':']);
    if !plain(&text) || !plain(args) || !(bare || program.is_absolute()) {
        crate::pwarn!("console refused: {}", for_log(&text));
        return;
    }
    // cmd from Windows' own folder, never one found elsewhere first.
    let root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| r"C:\Windows".into());
    let cmd = HSTRING::from(root.join("System32").join("cmd.exe").as_os_str());
    // With /s, cmd drops the first and last quote and runs what's between.
    let line = HSTRING::from(format!("/s /k \"\"{text}\" {args}\""));
    run("console", move || {
        let r = unsafe { ShellExecuteW(None, w!("open"), &cmd, &line, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("console failed ({})", r.0 as isize);
        }
    });
}

/// An AppUserModelID as Windows hands one over: a packaged app's
/// "Family_hash!App", a desktop app's dotted name, or a path under a known
/// folder ("{GUID}\\Folder\\app.exe"). Letters, digits, spaces and
/// `. _ - ! { } \ ( )` only, no "..", no leading or trailing space, 255
/// characters at most: nothing that could end explorer's argument or leave
/// the Apps folder.
pub(crate) fn app_id_ok(id: &str) -> bool {
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '!' | '{' | '}' | '\\' | '(' | ')');
    !id.is_empty()
        && id.chars().count() <= 255
        && id.trim() == id
        && !id.contains("..")
        && !id.starts_with('\\')
        && id.chars().all(allowed)
}

/// Show a file selected in Explorer (asynchronously).
pub fn reveal(path: &str) {
    match classify(path) {
        Ok(Target::Path) => {}
        Ok(Target::Url) => {
            crate::pwarn!("reveal refused (not a file-system path): {}", for_log(path));
            return;
        }
        Err(why) => {
            crate::pwarn!("reveal refused ({why}): {}", for_log(path));
            return;
        }
    }
    let path = path.to_string();
    run("reveal", move || {
        if std::fs::metadata(&path).is_err() {
            crate::pwarn!("reveal refused (not found): {}", for_log(&path));
            return;
        }
        // `classify` rejected quotes, so the path cannot end the argument early.
        let args = HSTRING::from(format!("/select,\"{path}\""));
        let r = unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &args, None, SW_SHOWNORMAL) };
        if (r.0 as isize) <= 32 {
            crate::pwarn!("reveal failed ({}): {}", r.0 as isize, for_log(&path));
        }
    });
}

/// Run `job` on a new "halo-shell" thread inside a single-threaded apartment.
fn run(what: &'static str, job: impl FnOnce() + Send + 'static) {
    if IN_FLIGHT.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        crate::pwarn!("{what} refused: {MAX_IN_FLIGHT} shell requests are still pending");
        return;
    }
    let spawned = std::thread::Builder::new().name("halo-shell".into()).spawn(move || {
        let _slot = Slot;
        // Shell extensions are apartment-threaded COM objects; DDE is off.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_err() {
            crate::pwarn!("{what}: CoInitializeEx failed ({hr:?}); trying anyway");
        }
        job();
        if hr.is_ok() {
            unsafe { CoUninitialize() };
        }
    });
    if let Err(e) = spawned {
        // The closure (and its slot) never ran.
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        crate::pwarn!("{what} failed: shell thread did not start ({e})");
    }
}

/// One in-flight shell call; released when its thread ends (or unwinds).
struct Slot;

impl Drop for Slot {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------- validation

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// An `http`/`https` URL.
    Url,
    /// An absolute drive-letter or UNC path (existence is checked off-thread).
    Path,
}

/// What kind of target `s` is, or why it is refused. Pure syntax: no I/O.
fn classify(s: &str) -> Result<Target, &'static str> {
    if s.is_empty() {
        return Err("empty");
    }
    if s.chars().count() > MAX_TARGET_CHARS {
        return Err("too long");
    }
    if s.chars().any(char::is_control) {
        return Err("control characters");
    }
    if let Some(rest) = strip_prefix_ci(s, "https://").or_else(|| strip_prefix_ci(s, "http://")) {
        return web_url_rest(rest).map(|()| Target::Url);
    }
    if is_absolute_fs_path(s) {
        return Ok(Target::Path);
    }
    if s.starts_with(r"\\.\") || s.starts_with(r"\\?\") {
        return Err("device or unsupported namespace path");
    }
    if has_scheme(s) {
        return Err("unsupported scheme");
    }
    Err("not an absolute path or web URL")
}

/// Safe built-in Windows shell/settings URIs (`ms-screenclip:`, `ms-settings:*`, etc.).
fn is_safe_windows_uri(s: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "ms-screenclip:",
        "ms-settings:",
        "ms-availablenetworks:",
        "ms-actioncenter:",
        "ms-clock:",
        "outlookcal:",
        "shell:recyclebinfolder",
    ];
    let lower = s.to_ascii_lowercase();
    PREFIXES.iter().any(|p| lower.starts_with(p))
        && !s.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}'))
}

/// The part of an http(s) URL after `scheme://`: needs a host, and no
/// characters a browser's command line could split on (valid URLs
/// percent-encode them).
fn web_url_rest(rest: &str) -> Result<(), &'static str> {
    if rest.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}')) {
        return Err("invalid URL characters");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Strip any user info; the host must be non-empty.
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    if host.is_empty() && !authority.starts_with('[') {
        return Err("URL without a host");
    }
    Ok(())
}

/// `C:\…` (or `C:/…`), `\\server\share…`, and their `\\?\` long forms.
fn is_absolute_fs_path(s: &str) -> bool {
    if let Some(rest) = strip_prefix_ci(s, r"\\?\UNC\") {
        return is_unc_tail(rest);
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return is_drive_path(rest);
    }
    if let Some(rest) = s.strip_prefix(r"\\") {
        return is_unc_tail(rest);
    }
    is_drive_path(s)
}

/// `X:\rest` or `X:/rest` (a bare `X:` is relative to that drive's current folder).
fn is_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/') && is_clean_tail(&s[3..])
}

/// `server\share[\rest]` after the leading `\\`.
fn is_unc_tail(s: &str) -> bool {
    let mut parts = s.splitn(3, ['\\', '/']);
    let server = parts.next().unwrap_or("");
    let share = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("");
    let named = !server.is_empty() && server != "." && server != "?" && !share.is_empty();
    named && is_clean_tail(server) && is_clean_tail(share) && is_clean_tail(rest)
}

/// No characters that are invalid in Windows path components (`:` would be
/// an alternate data stream).
fn is_clean_tail(s: &str) -> bool {
    !s.chars().any(|c| matches!(c, '"' | '<' | '>' | '|' | '?' | '*' | ':'))
}

/// `name:` with a scheme of two or more characters (one letter is a drive).
fn has_scheme(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else { return false };
    scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

/// A target shortened and stripped of control characters for one log line.
fn for_log(s: &str) -> String {
    let mut out: String = s.chars().take(LOG_CHARS).map(|c| if c.is_control() { '?' } else { c }).collect();
    if s.chars().nth(LOG_CHARS).is_some() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ids_from_windows_open_and_nothing_else_does() {
        for id in [
            "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App",
            "Telegram.TelegramDesktop",
            "Microsoft.YourPhone_8wekyb3d8bbwe!App",
            r"{6D809377-6AF0-444B-8957-A3773F02200E}\Mozilla Firefox\firefox.exe",
            "Microsoft.Office.OUTLOOK.EXE.15",
        ] {
            assert!(app_id_ok(id), "{id}");
        }
        let long = "a".repeat(256);
        for id in ["", " Telegram", "a\"b", "a&b", "..\\..\\Windows", r"\\server\share", "x\ny", "app:id", "a/b", long.as_str()] {
            assert!(!app_id_ok(id), "{id}");
        }
    }

    #[test]
    fn accepts_absolute_paths() {
        for p in [
            r"C:\Users\me\file.txt",
            "c:/Users/me",
            r"D:\",
            r"\\server\share",
            r"\\server\share\dir\f.txt",
            r"\\?\C:\very\long\path",
            r"\\?\UNC\server\share\x",
            r"C:\a\..\b",
        ] {
            assert_eq!(classify(p), Ok(Target::Path), "{p}");
        }
    }

    #[test]
    fn accepts_web_urls() {
        for u in ["https://lrclib.net", "HTTP://example.com/a?b=1#c", "https://user@host:8080/x", "http://[::1]:80/"] {
            assert_eq!(classify(u), Ok(Target::Url), "{u}");
        }
    }

    #[test]
    fn refuses_everything_else() {
        for t in [
            "",
            "ms-settings:",
            "ms-settings:privacy",
            "javascript:alert(1)",
            "shell:startup",
            "file:///C:/Windows",
            "notepad",
            "calc.exe",
            r"..\x",
            r"dir\file.txt",
            r"\rooted\on\current\drive",
            "C:",
            "C:relative",
            r"\\.\PhysicalDrive0",
            r"\\?\Volume{1234}\x",
            r"\\server",
            r"\\",
            r"\\\share",
            "https://",
            "https:///path",
            "https://exa mple.com",
            "http://a\"b",
            "https://a\nb",
            r#"C:\a" /evil"#,
            "C:\\a\nb",
            r"C:\file.txt:stream",
            r"C:\a|b",
            r"C:\a*",
        ] {
            assert!(classify(t).is_err(), "{t:?} should be refused");
        }
    }

    #[test]
    fn scheme_detection() {
        assert!(has_scheme("ms-settings:x"));
        assert!(has_scheme("mailto:a@b"));
        assert!(!has_scheme(r"C:\x"));
        assert!(!has_scheme("plain"));
        assert!(!has_scheme("1x:y"));
    }

    #[test]
    fn log_text_is_one_short_line() {
        assert_eq!(for_log("a\nb"), "a?b");
        let long = "x".repeat(LOG_CHARS + 5);
        assert_eq!(for_log(&long).chars().count(), LOG_CHARS + 1);
    }
}
