//! Running-apps watcher for the bottom dock (`dock`).
//!
//! Uses `SetWinEventHook` (`WINEVENT_OUTOFCONTEXT`) on the UI thread — zero
//! background threads, zero polling timers, and completely unhooked when the
//! dock is turned off.

use crate::events::{AppEvent, EventSink};
use crate::gfx::{Image, ImageData};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, OsString};
use std::io::Read;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{GUID, Interface, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, CloseHandle, HMODULE, HWND, LPARAM, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetObjectW, MonitorFromWindow, SelectObject, BI_RGB,
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand, PKEY_Link_TargetParsingPath,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, SetActiveWindow};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, SHGetPropertyStoreForWindow, SHGetPropertyStoreFromParsingName, GPS_DEFAULT, PROPERTYKEY,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW,
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SIGDN, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::*;

#[link(name = "user32")]
unsafe extern "system" {
    fn PrivateExtractIconsW(
        szfilename: *const u16,
        niconindex: i32,
        cxicon: i32,
        cyicon: i32,
        phicon: *mut HICON,
        piconid: *mut u32,
        nicons: u32,
        flags: u32,
    ) -> u32;
}

const ICON_PX: u32 = 128;
const MAX_ICON_CACHE: usize = 64;
const MAX_APPS: usize = 24;

#[derive(Clone, Debug)]
pub struct RunningApp {
    pub key: String,
    pub name: String,
    pub exe: Option<String>,
    pub aumid: Option<String>,
    pub launch: Option<String>,
    pub profile_directory: Option<String>,
    pub pinned: bool,
    pub running: bool,
    pub hwnd: HWND,
    pub windows: Vec<(HWND, String)>,
    pub minimized: bool,
    pub focused: bool,
    pub icon: Option<Image>,
    pub thumb: Option<Image>,
    pub badge: u16,
    pub progress: Option<f32>,
}

impl Default for RunningApp {
    fn default() -> Self {
        Self {
            key: String::new(),
            name: String::new(),
            exe: None,
            aumid: None,
            launch: None,
            profile_directory: None,
            pinned: false,
            running: true,
            hwnd: HWND::default(),
            windows: Vec::new(),
            minimized: false,
            focused: false,
            icon: None,
            thumb: None,
            badge: 0,
            progress: None,
        }
    }
}

impl PartialEq for RunningApp {
    fn eq(&self, other: &Self) -> bool {
        self.visual_eq(other)
    }
}

impl RunningApp {
    pub fn visual_eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.name == other.name
            && self.exe == other.exe
            && self.aumid == other.aumid
            && self.launch == other.launch
            && self.pinned == other.pinned
            && self.running == other.running
            && self.hwnd == other.hwnd
            && self.windows.len() == other.windows.len()
            && self.minimized == other.minimized
            && self.focused == other.focused
            && self.icon.as_ref().map(|i| i.id) == other.icon.as_ref().map(|i| i.id)
            && self.thumb.as_ref().map(|i| i.id) == other.thumb.as_ref().map(|i| i.id)
            && self.badge == other.badge
            && self.progress.map(|p| (p * 100.0).round() as i32)
                == other.progress.map(|p| (p * 100.0).round() as i32)
    }
}

struct PreCapture {
    hwnd: HWND,
    img: Image,
    rect: RECT,
    at: Instant,
}

struct HookState {
    sink: EventSink,
    pending: Cell<bool>,
    self_pid: u32,
    pre_capture: RefCell<Option<PreCapture>>,
    suppress_minimize: Cell<Option<(HWND, Instant)>>,
}

thread_local! {
    static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

/// Suppress the next native `EVENT_SYSTEM_MINIMIZESTART` Genie trigger for `hwnd`
/// when Halo itself minimized it from a Dock click (prevents double-Genie).
pub fn suppress_minimize_genie(hwnd: HWND) {
    HOOK.with(|h| {
        if let Some(st) = h.borrow().as_ref() {
            st.suppress_minimize.set(Some((hwnd, Instant::now())));
        }
    });
}

#[derive(Clone)]
struct PinnedMeta {
    name: String,
    exe: Option<String>,
    aumid: Option<String>,
    profile_directory: Option<String>,
    icon: Option<Image>,
}

pub struct DockAppsWatcher {
    hooks: Vec<HWINEVENTHOOK>,
    icons: HashMap<String, Option<Image>>,
    pinned_cache: HashMap<String, PinnedMeta>,
    procs: HashMap<u32, (Option<String>, Option<String>)>,
    order: Vec<String>,
    self_pid: u32,
}

impl DockAppsWatcher {
    /// Start watching top-level window lifecycle and foreground changes on the UI thread.
    pub fn start(sink: EventSink) -> Self {
        let self_pid = unsafe { GetCurrentProcessId() };
        HOOK.with(|h| {
            *h.borrow_mut() = Some(HookState {
                sink,
                pending: Cell::new(false),
                self_pid,
                pre_capture: RefCell::new(None),
                suppress_minimize: Cell::new(None),
            });
        });
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_CAPTURESTART),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        let mut hooks = Vec::with_capacity(ranges.len());
        for (min, max) in ranges {
            let hh = unsafe {
                SetWinEventHook(min, max, HMODULE::default(), Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT)
            };
            if !hh.is_invalid() {
                hooks.push(hh);
            }
        }
        Self {
            hooks,
            icons: HashMap::new(),
            pinned_cache: HashMap::new(),
            procs: HashMap::new(),
            order: Vec::new(),
            self_pid,
        }
    }

    /// Enumerate pinned, up to 3 recent unpinned apps, and running unpinned apps in stable dock order.
    pub fn refresh_with_pinned_and_recent(
        &mut self,
        pinned_specs: &[String],
        recent_specs: &mut Vec<String>,
    ) -> Vec<RunningApp> {
        HOOK.with(|h| {
            if let Some(st) = h.borrow().as_ref() {
                st.pending.set(false);
            }
        });
        if self.procs.len() > 256 {
            self.procs.clear();
        }

        let fg = unsafe {
            let raw = GetForegroundWindow();
            if raw.is_invalid() {
                raw
            } else {
                let root = GetAncestor(raw, GA_ROOT);
                if root.is_invalid() { raw } else { root }
            }
        };

        struct Collect {
            self_pid: u32,
            raw: Vec<InspectedWin>,
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(lp.0 as *mut Collect) };
            if let Some(item) = inspect_window(hwnd, ctx.self_pid) {
                ctx.raw.push(item);
            }
            BOOL(1)
        }

        let mut ctx = Collect { self_pid: self.self_pid, raw: Vec::new() };
        unsafe {
            let _ = EnumWindows(Some(enum_cb), LPARAM(&mut ctx as *mut Collect as isize));
        }

        let mut raw_wins = ctx.raw;
        for w in &mut raw_wins {
            let (p_exe, p_aumid) = self.process_info(w.pid);
            if w.exe.is_none() {
                w.exe = p_exe;
            }
            if w.aumid.is_none() {
                w.aumid = p_aumid;
            }
        }

        // 1. Build pinned items in exact user-configured order.
        let mut pinned_items: Vec<RunningApp> = Vec::with_capacity(pinned_specs.len());
        for spec in pinned_specs {
            let spec_trim = spec.trim();
            if spec_trim.is_empty() {
                continue;
            }
            let key = format!("pin:{}", spec_trim.to_ascii_lowercase());
            if pinned_items.iter().any(|p| p.key == key) {
                continue;
            }
            let meta = self.resolve_pinned_meta(&key, spec_trim);
            if meta.icon.is_none() && meta.exe.is_none() && meta.aumid.is_none() {
                continue;
            }
            pinned_items.push(RunningApp {
                key,
                name: meta.name,
                exe: meta.exe,
                aumid: meta.aumid,
                launch: Some(spec_trim.to_string()),
                profile_directory: meta.profile_directory,
                pinned: true,
                running: false,
                hwnd: HWND::default(),
                windows: Vec::new(),
                minimized: false,
                focused: false,
                icon: meta.icon,
                thumb: None,
                badge: 0,
                progress: None,
            });
        }

        // 2. Match running windows against pinned items (2-pass so learned pin EXEs
        // catch sibling windows earlier in Z-order), then group remaining windows per app.
        let mut unmatched: Vec<InspectedWin> = Vec::new();
        for w in raw_wins {
            if let Some(pin_idx) = best_pinned_match(&pinned_items, &w) {
                attach_window_to_app(&mut pinned_items[pin_idx], w, fg, &mut |key, hwnd, exe, launch| {
                    self.cached_icon(key, hwnd, exe, launch)
                });
            } else {
                unmatched.push(w);
            }
        }

        let mut by_key: HashMap<String, RunningApp> = HashMap::new();
        for w in unmatched {
            if let Some(pin_idx) = best_pinned_match(&pinned_items, &w) {
                attach_window_to_app(&mut pinned_items[pin_idx], w, fg, &mut |key, hwnd, exe, launch| {
                    self.cached_icon(key, hwnd, exe, launch)
                });
                continue;
            }

            let is_fg = w.hwnd == fg;
            let title_badge = badge_from_title(&w.title);
            let run_id = running_identity(&w);
            let key = format!("run:{run_id}");
            let launch = match (&w.aumid, &w.exe) {
                (Some(a), _) => Some(format!("shell:AppsFolder\\{a}")),
                (None, Some(e)) => Some(e.clone()),
                _ => None,
            };
            if let Some(existing) = by_key.get_mut(&key) {
                if is_fg {
                    existing.hwnd = w.hwnd;
                    existing.focused = true;
                    existing.minimized = w.minimized;
                } else if existing.minimized && !w.minimized {
                    existing.hwnd = w.hwnd;
                    existing.minimized = false;
                }
                existing.badge = existing.badge.saturating_add(title_badge);
                existing.windows.push((w.hwnd, w.title));
                continue;
            }
            let icon = self.cached_icon(&key, w.hwnd, w.exe.as_deref(), launch.as_deref());
            let name = friendly_app_name(w.exe.as_deref(), w.aumid.as_deref(), &w.title);
            by_key.insert(
                key.clone(),
                RunningApp {
                    key,
                    name,
                    exe: w.exe,
                    aumid: w.aumid,
                    launch,
                    profile_directory: w.profile_directory,
                    pinned: false,
                    running: true,
                    hwnd: w.hwnd,
                    windows: vec![(w.hwnd, w.title)],
                    minimized: w.minimized,
                    focused: is_fg,
                    icon,
                    thumb: None,
                    badge: title_badge,
                    progress: None,
                },
            );
        }

        // If a desktop exe has one profiled window group (e.g. Chrome Default) plus a
        // profile-less secondary window (e.g. Incognito/dialog), fold them into one icon.
        let plain_keys: Vec<String> = by_key
            .keys()
            .filter(|k| !k.contains("#profile:") && !k.contains("._crx_"))
            .cloned()
            .collect();
        for pk in plain_keys {
            let prefix = format!("{pk}#profile:");
            let mut prof_matches: Vec<String> = by_key
                .keys()
                .filter(|k| k.starts_with(&prefix))
                .cloned()
                .collect();
            if prof_matches.len() == 1 {
                if let Some(extra) = by_key.remove(&pk) {
                    if let Some(target) = by_key.get_mut(&prof_matches.remove(0)) {
                        if extra.focused || (target.minimized && !extra.minimized) {
                            target.hwnd = extra.hwnd;
                            target.focused |= extra.focused;
                            target.minimized &= extra.minimized;
                        }
                        target.badge = target.badge.saturating_add(extra.badge);
                        target.windows.extend(extra.windows);
                    }
                }
            }
        }

        // Maintain stable left-to-right ordering for unpinned running apps.
        self.order.retain(|k| by_key.contains_key(k));
        for k in by_key.keys() {
            if !self.order.iter().any(|o| o == k) {
                self.order.push(k.clone());
            }
        }

        let mut running_unpinned = Vec::new();
        for k in &self.order {
            if let Some(app) = by_key.remove(k) {
                if let Some(spec) = app.launch.as_ref().or(app.exe.as_ref()) {
                    recent_specs.retain(|r| !r.eq_ignore_ascii_case(spec));
                    recent_specs.insert(0, spec.clone());
                }
                running_unpinned.push(app);
            }
        }
        recent_specs.clear();

        let mut out = pinned_items;
        for app in running_unpinned {
            if out.len() >= MAX_APPS {
                break;
            }
            out.push(app);
        }
        out
    }

    fn process_info(&mut self, pid: u32) -> (Option<String>, Option<String>) {
        if let Some(c) = self.procs.get(&pid) {
            return c.clone();
        }
        let exe = process_exe_path(pid);
        let aumid = process_aumid(pid);
        let r = (exe, aumid);
        self.procs.insert(pid, r.clone());
        r
    }

    fn resolve_pinned_meta(&mut self, key: &str, spec: &str) -> PinnedMeta {
        if let Some(hit) = self.pinned_cache.get(key) {
            return hit.clone();
        }
        if self.pinned_cache.len() >= MAX_ICON_CACHE {
            self.pinned_cache.clear();
        }
        const APPS_PREFIX: &str = "shell:AppsFolder\\";
        if let Some(folder_raw) = spec.strip_prefix("folder:") {
            let folder = folder_raw.trim();
            let name = std::path::Path::new(folder)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(folder)
                .to_string();
            let meta = PinnedMeta {
                name,
                exe: None,
                aumid: None,
                profile_directory: None,
                icon: None,
            };
            self.pinned_cache.insert(key.to_string(), meta.clone());
            return meta;
        }
        let mut aumid = None;
        let mut exe = None;
        let mut profile_directory = None;
        if spec.len() > APPS_PREFIX.len()
            && spec.is_char_boundary(APPS_PREFIX.len())
            && spec[..APPS_PREFIX.len()].eq_ignore_ascii_case(APPS_PREFIX)
        {
            let id = spec[APPS_PREFIX.len()..].to_string();
            if let Some(t) = shell_link_target(spec).filter(|t| t.to_ascii_lowercase().ends_with(".exe")) {
                exe = Some(t);
            }
            if id.eq_ignore_ascii_case("Microsoft.Windows.Explorer") {
                let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
                exe = Some(format!("{windir}\\explorer.exe"));
            }
            aumid = Some(id);
        } else if spec.to_ascii_lowercase().ends_with(".lnk") {
            aumid = shell_item_aumid(spec);
            exe = shell_link_target(spec);
            let (sc_aumid, sc_prof) = shortcut_identity(spec);
            aumid = sc_aumid.or(aumid);
            profile_directory = sc_prof;
        } else {
            exe = Some(spec.to_string());
        }

        let icon = extract_app_icon(HWND::default(), exe.as_deref(), Some(spec));
        let mut name = shell_display_name(spec)
            .unwrap_or_else(|| friendly_app_name(exe.as_deref(), aumid.as_deref(), spec));
        if exe.is_some() && name.to_ascii_lowercase().ends_with(".exe") {
            name = friendly_app_name(exe.as_deref(), None, &name);
        }
        let meta = PinnedMeta {
            name,
            exe,
            aumid,
            profile_directory,
            icon,
        };
        self.pinned_cache.insert(key.to_string(), meta.clone());
        meta
    }

    fn cached_icon(&mut self, key: &str, hwnd: HWND, exe_path: Option<&str>, spec: Option<&str>) -> Option<Image> {
        if let Some(hit) = self.icons.get(key) {
            return hit.clone();
        }
        if self.icons.len() >= MAX_ICON_CACHE {
            self.icons.clear();
        }
        let img = extract_app_icon(hwnd, exe_path, spec);
        self.icons.insert(key.to_string(), img.clone());
        img
    }
}

impl Drop for DockAppsWatcher {
    fn drop(&mut self) {
        for h in self.hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        HOOK.with(|h| {
            *h.borrow_mut() = None;
        });
    }
}

/// True when screen point `pt` falls inside the top-right caption button strip (`_ □ ×`)
/// of a window with extended frame bounds `rc` at DPI `scale`. Fast-rejects 99% of clicks.
fn in_caption_buttons_zone(pt: POINT, rc: RECT, scale: f32) -> bool {
    let strip_h = (56.0 * scale.max(1.0)).ceil() as i32;
    let strip_w = (240.0 * scale.max(1.0)).ceil() as i32;
    pt.y >= rc.top - 4 && pt.y <= rc.top + strip_h && pt.x >= rc.right - strip_w && pt.x <= rc.right + 4
}

fn window_dpi_scale(hwnd: HWND) -> f32 {
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_invalid() {
            let (mut dx, mut dy) = (96u32, 96u32);
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx >= 96 {
                return dx as f32 / 96.0;
            }
        }
        1.0
    }
}

fn window_frame_rect(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let mut rc = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rc as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(hwnd, &mut rc).ok()?;
        }
        Some(rc)
    }
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_invalid() {
        return;
    }
    if event == EVENT_SYSTEM_CAPTURESTART {
        // Pre-capture only when mouse-down hits a window's top-right titlebar buttons (`_ □ ×`).
        // Fast-rejects all regular app clicks in < 2 microseconds so idle/active cost stays zero.
        let root = unsafe {
            let r = GetAncestor(hwnd, GA_ROOT);
            if r.is_invalid() { hwnd } else { r }
        };
        if unsafe { !IsWindow(root).as_bool() || !IsWindowVisible(root).as_bool() || IsIconic(root).as_bool() } {
            return;
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(root, Some(&mut pid));
        }
        let is_self = HOOK.with(|h| h.borrow().as_ref().is_some_and(|st| st.self_pid == pid));
        if is_self {
            return;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt).is_err() } {
            return;
        }
        let Some(rc) = window_frame_rect(root) else {
            return;
        };
        if !in_caption_buttons_zone(pt, rc, window_dpi_scale(root)) {
            return;
        }
        if let Some((img, cap_rc)) = crate::dock_genie::capture_window(root) {
            HOOK.with(|h| {
                if let Some(st) = h.borrow().as_ref() {
                    *st.pre_capture.borrow_mut() = Some(PreCapture {
                        hwnd: root,
                        img,
                        rect: cap_rc,
                        at: Instant::now(),
                    });
                }
            });
        }
        return;
    }
    if event == EVENT_SYSTEM_MINIMIZESTART {
        let root = unsafe {
            let r = GetAncestor(hwnd, GA_ROOT);
            if r.is_invalid() { hwnd } else { r }
        };
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(root, Some(&mut pid));
        }
        HOOK.with(|h| {
            if let Some(st) = h.borrow().as_ref() {
                if st.self_pid != pid {
                    let suppressed = match st.suppress_minimize.get() {
                        Some((h_sup, at)) if h_sup == root && at.elapsed() < Duration::from_millis(600) => {
                            st.suppress_minimize.set(None);
                            true
                        }
                        _ => false,
                    };
                    if !suppressed {
                        let cached = {
                            let mut slot = st.pre_capture.borrow_mut();
                            match slot.take() {
                                Some(pc) if pc.hwnd == root && pc.at.elapsed() < Duration::from_secs(3) => {
                                    Some((pc.img, pc.rect))
                                }
                                _ => None,
                            }
                        };
                        let cap = cached.or_else(|| crate::dock_genie::capture_window(root));
                        st.sink.send(AppEvent::DockWindowMinimizing {
                            hwnd: root.0 as isize,
                            capture: cap.map(|(img, r)| (img, [r.left, r.top, r.right, r.bottom])),
                        });
                    }
                }
                if !st.pending.replace(true) {
                    st.sink.send(AppEvent::DockAppsChanged);
                }
            }
        });
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        // Release any stale titlebar pre-capture and seed a fresh thumbnail for the newly active window
        // so Genie minimize works immediately for every app (including custom titlebars & Win+Down).
        let root = unsafe {
            let r = GetAncestor(hwnd, GA_ROOT);
            if r.is_invalid() { hwnd } else { r }
        };
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(root, Some(&mut pid));
        }
        let should_seed = unsafe {
            IsWindow(root).as_bool() && IsWindowVisible(root).as_bool() && !IsIconic(root).as_bool()
        };
        HOOK.with(|h| {
            if let Some(st) = h.borrow().as_ref() {
                let mut slot = st.pre_capture.borrow_mut();
                if slot.as_ref().is_some_and(|pc| pc.at.elapsed() >= Duration::from_secs(3)) {
                    *slot = None;
                }
                drop(slot);
                if should_seed && st.self_pid != pid {
                    if let Some((img, r)) = crate::dock_genie::capture_window(root) {
                        st.sink.send(AppEvent::DockWindowThumb {
                            hwnd: root.0 as isize,
                            capture: (img, [r.left, r.top, r.right, r.bottom]),
                        });
                    }
                }
            }
        });
    }
    let is_obj = matches!(
        event,
        EVENT_OBJECT_CREATE
            | EVENT_OBJECT_DESTROY
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_HIDE
            | EVENT_OBJECT_CLOAKED
            | EVENT_OBJECT_UNCLOAKED
    );
    if is_obj && (id_object != OBJID_WINDOW.0 || id_child != 0) {
        return;
    }
    if is_obj {
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let is_self = pid != 0 && HOOK.with(|h| h.borrow().as_ref().is_some_and(|st| st.self_pid == pid));
        if is_self {
            return;
        }
    }
    // Ignore child controls when still alive.
    if event != EVENT_OBJECT_DESTROY {
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if !root.is_invalid() && root != hwnd {
            return;
        }
    }
    HOOK.with(|h| {
        if let Some(st) = h.borrow().as_ref() {
            if !st.pending.replace(true) {
                st.sink.send(AppEvent::DockAppsChanged);
            }
        }
    });
}

/// Bring a running app window to the foreground, restoring/unhiding it if minimized or hidden.
///
/// Global Win32 activation routine built for a `WS_EX_NOACTIVATE` dock:
/// 1. Unhides hidden windows (`!IsWindowVisible`) and restores minimized windows via
///    `ShowWindow(SW_RESTORE)` + `WM_SYSCOMMAND(SC_RESTORE)` + `ShowWindowAsync` fallbacks
///    (covers CEF/Electron/Qt/Wallpaper Engine/custom-chrome apps).
/// 2. Follows modal/owned popups via `GetLastActivePopup`.
/// 3. Bypasses Windows Foreground Lock via temporary `AttachThreadInput` + `BringWindowToTop`
///    + `SetForegroundWindow` + `SetActiveWindow`.
/// 4. Falls back to Z-order pulse (`HWND_TOPMOST` -> `HWND_NOTOPMOST`) and `SwitchToThisWindow`
///    for elevated (UIPI) or stubborn DirectX/CEF windows.
pub fn focus_window(hwnd: HWND) {
    unsafe {
        if hwnd.is_invalid() || !IsWindow(hwnd).as_bool() {
            return;
        }

        // 1. Unhide / restore the root window if hidden or minimized.
        if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_SHOW);
            }
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            if IsIconic(hwnd).as_bool() {
                let _ = PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(SC_RESTORE as usize), LPARAM(0));
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            }
        }

        // 2. If the app has an active modal/owned popup, focus that popup so activation succeeds.
        let popup = GetLastActivePopup(hwnd);
        let activate = if !popup.is_invalid()
            && popup != hwnd
            && IsWindow(popup).as_bool()
            && IsWindowVisible(popup).as_bool()
            && IsWindowEnabled(popup).as_bool()
        {
            popup
        } else {
            hwnd
        };

        // 3. Bypass Windows Foreground Lock (dock is WS_EX_NOACTIVATE, so Halo isn't foreground).
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() { GetWindowThreadProcessId(fg, None) } else { 0 };
        let target_tid = GetWindowThreadProcessId(activate, None);

        let attached_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let attached_tgt = target_tid != 0
            && target_tid != cur_tid
            && target_tid != fg_tid
            && AttachThreadInput(cur_tid, target_tid, true).as_bool();

        if activate != hwnd {
            let _ = BringWindowToTop(hwnd);
        }
        let _ = BringWindowToTop(activate);
        let _ = SetForegroundWindow(activate);
        let _ = SetActiveWindow(activate);

        if attached_tgt {
            let _ = AttachThreadInput(cur_tid, target_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }

        // 4. Hard fallback for stubborn Z-order / elevated (UIPI) / CEF windows.
        if GetForegroundWindow() != activate {
            let ex = GetWindowLongW(activate, GWL_EXSTYLE) as u32;
            let was_topmost = (ex & WS_EX_TOPMOST.0) != 0;
            if !was_topmost {
                let _ = SetWindowPos(
                    activate,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                let _ = SetWindowPos(
                    activate,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }
            let _ = SetForegroundWindow(activate);
        }

        if IsIconic(hwnd).as_bool() || GetForegroundWindow() != activate {
            SwitchToThisWindow(activate, true);
        }
    }
}

/// Send `WM_CLOSE` to all windows belonging to a running app in the dock.
pub fn close_windows(windows: &[(HWND, String)], primary: HWND) {
    unsafe {
        if windows.is_empty() {
            if !primary.is_invalid() && IsWindow(primary).as_bool() {
                let _ = PostMessageW(primary, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        for &(h, _) in windows {
            if !h.is_invalid() && IsWindow(h).as_bool() {
                let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// True if any visible, uncloaked, non-minimized top-level app window on `monitor`
/// is maximized (`IsZoomed`) or spans the monitor height/width so the dock should auto-hide.
pub fn has_maximized_window_on_monitor(monitor: isize, self_pid: u32) -> bool {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
    if monitor == 0 {
        return false;
    }
    let hmon = HMONITOR(monitor as *mut c_void);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mon_rc = unsafe {
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcMonitor
        } else {
            return false;
        }
    };
    let mon_w = (mon_rc.right - mon_rc.left).max(1);
    let mon_h = (mon_rc.bottom - mon_rc.top).max(1);

    struct Check {
        hmon: HMONITOR,
        mon_rc: RECT,
        mon_w: i32,
        mon_h: i32,
        self_pid: u32,
        found: bool,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lp.0 as *mut Check) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == ctx.self_pid {
                return BOOL(1);
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0 {
                return BOOL(1);
            }
            if (ex & WS_EX_NOACTIVATE.0) != 0 {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return BOOL(1);
            }
            let mut cls_buf = [0u16; 64];
            let cls_n = GetClassNameW(hwnd, &mut cls_buf) as usize;
            let cls = String::from_utf16_lossy(&cls_buf[..cls_n]);
            if matches!(
                cls.as_str(),
                "#32769"
                    | "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
                    | "XamlExplorerHostIslandWindow"
                    | "MultitaskingViewFrame"
            ) {
                return BOOL(1);
            }
            if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) != ctx.hmon {
                return BOOL(1);
            }
            if IsZoomed(hwnd).as_bool() {
                ctx.found = true;
                return BOOL(0);
            }
            if let Some(rc) = window_frame_rect(hwnd) {
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                // Also auto-hide if a window's bottom reaches the dock zone (within 72px of screen bottom)
                // while spanning almost the full height (e.g. snapped / borderless maximized).
                if h >= (ctx.mon_h * 92 / 100) && w >= (ctx.mon_w * 48 / 100) && rc.bottom >= ctx.mon_rc.bottom - 72 {
                    ctx.found = true;
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }

    let mut chk = Check {
        hmon,
        mon_rc,
        mon_w,
        mon_h,
        self_pid,
        found: false,
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut chk as *mut Check as isize));
    }
    chk.found
}

/// Safely maximize normal resizable top-level app windows on `monitor` when the dock starts,
/// returning `(HWND, WINDOWPLACEMENT)` pairs so original placements can be restored on exit/disable.
pub fn maximize_existing_windows_on_monitor(monitor: isize, self_pid: u32) -> Vec<(HWND, WINDOWPLACEMENT)> {
    use windows::Win32::Graphics::Gdi::HMONITOR;
    if monitor == 0 {
        return Vec::new();
    }
    let hmon = HMONITOR(monitor as *mut c_void);

    struct Collect {
        hmon: HMONITOR,
        self_pid: u32,
        targets: Vec<(HWND, WINDOWPLACEMENT)>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lp.0 as *mut Collect) };
        unsafe {
            if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == ctx.self_pid {
                return BOOL(1);
            }
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (style & WS_MAXIMIZEBOX.0) == 0
                || (style & WS_THICKFRAME.0) == 0
                || (style & WS_CAPTION.0) == 0
                || (style & WS_POPUP.0) != 0
            {
                return BOOL(1);
            }
            if (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_DLGMODALFRAME.0)) != 0 {
                return BOOL(1);
            }
            if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                if !owner.is_invalid() {
                    return BOOL(1);
                }
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return BOOL(1);
            }
            if GetWindowTextLengthW(hwnd) <= 0 {
                return BOOL(1);
            }
            let mut cls_buf = [0u16; 64];
            let cls_n = GetClassNameW(hwnd, &mut cls_buf) as usize;
            let cls = String::from_utf16_lossy(&cls_buf[..cls_n]);
            if matches!(
                cls.as_str(),
                "#32770"
                    | "#32769"
                    | "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
            ) {
                return BOOL(1);
            }
            if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) != ctx.hmon {
                return BOOL(1);
            }
            // If already maximized (under the old smaller work area), re-maximizing after SPI_SETWORKAREA
            // lets Windows expand it to full screen; if normal-sized, save placement and maximize cleanly.
            let mut wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut wp).is_ok() {
                if !IsZoomed(hwnd).as_bool() {
                    ctx.targets.push((hwnd, wp));
                } else {
                    expand_maximized_window_to_monitor_bottom(hwnd, ctx.hmon);
                }
            }
        }
        BOOL(1)
    }

    let mut col = Collect {
        hmon,
        self_pid,
        targets: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut col as *mut Collect as isize));
        let fg = GetForegroundWindow();
        for &(hwnd, _) in &col.targets {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
        if !fg.is_invalid() && IsWindow(fg).as_bool() {
            let _ = SetForegroundWindow(fg);
        }
    }
    col.targets
}

/// Restore windows previously maximized by `maximize_existing_windows_on_monitor`.
pub fn restore_maximized_windows(saved: &mut Vec<(HWND, WINDOWPLACEMENT)>) {
    unsafe {
        for (hwnd, wp) in saved.drain(..) {
            if !hwnd.is_invalid() && IsWindow(hwnd).as_bool() && IsZoomed(hwnd).as_bool() {
                let _ = SetWindowPlacement(hwnd, &wp);
            }
        }
    }
}

/// Remember `(hwnd, rc.bottom)` pairs we already attempted to expand so a window that refuses
/// to resize (e.g. character-grid terminal or fixed max-height app) never triggers a repeat loop.
static REFIT_ATTEMPTED: OnceLock<Mutex<HashMap<isize, (i32, std::time::Instant)>>> = OnceLock::new();

/// If a zoomed window's bottom stops short of `hmon`'s full bottom (e.g. clamped to the old
/// taskbar work area), stretch it down cleanly to `rcMonitor.bottom` while preserving its
/// invisible DWM frame border and zoomed state.
unsafe fn expand_maximized_window_to_monitor_bottom(
    hwnd: HWND,
    hmon: windows::Win32::Graphics::Gdi::HMONITOR,
) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
        return;
    }
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return;
    }
    // Maximized windows extend slightly past monitor edges by the invisible resize border (~8px).
    let border = (rc.right - mi.rcMonitor.right).clamp(0, 24);
    let target_bottom = mi.rcMonitor.bottom + border;
    // Only refit when short by a genuine taskbar-sized gap (>= 16px), not tiny grid rounding.
    if rc.bottom + 16 < target_bottom {
        let key = hwnd.0 as isize;
        let map = REFIT_ATTEMPTED.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(mut guard) = map.lock() {
            let now = std::time::Instant::now();
            if guard
                .get(&key)
                .is_some_and(|&(b, ts)| b == rc.bottom && now.duration_since(ts).as_secs_f32() < 1.5)
            {
                return;
            }
            if guard.len() > 64 {
                guard.retain(|&h, _| {
                    let hw = HWND(h as *mut c_void);
                    IsWindow(hw).as_bool() && IsZoomed(hw).as_bool()
                });
            }
            guard.insert(key, (rc.bottom, now));
        }
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            rc.left,
            rc.top,
            (rc.right - rc.left).max(1),
            (target_bottom - rc.top).max(1),
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

/// Refit any currently maximized top-level app windows on `monitor` whose bottom still stops above
/// the hidden taskbar/dock zone so they span all the way to the bottom edge of the screen.
pub fn refit_maximized_windows_on_monitor(monitor: isize, self_pid: u32) {
    use windows::Win32::Graphics::Gdi::HMONITOR;
    if monitor == 0 {
        return;
    }
    let hmon = HMONITOR(monitor as *mut c_void);

    struct Ctx {
        hmon: HMONITOR,
        self_pid: u32,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &*(lp.0 as *const Ctx) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || !IsZoomed(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == ctx.self_pid {
                return BOOL(1);
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0 {
                return BOOL(1);
            }
            if (ex & WS_EX_NOACTIVATE.0) != 0 {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return BOOL(1);
            }
            let mut cls_buf = [0u16; 64];
            let cls_n = GetClassNameW(hwnd, &mut cls_buf) as usize;
            let cls = String::from_utf16_lossy(&cls_buf[..cls_n]);
            if matches!(
                cls.as_str(),
                "#32769"
                    | "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
                    | "XamlExplorerHostIslandWindow"
                    | "MultitaskingViewFrame"
            ) {
                return BOOL(1);
            }
            if MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) != ctx.hmon {
                return BOOL(1);
            }
            expand_maximized_window_to_monitor_bottom(hwnd, ctx.hmon);
        }
        BOOL(1)
    }

    let ctx = Ctx { hmon, self_pid };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&ctx as *const Ctx as isize));
    }
}

/// Extract Chromium's explicitly selected profile directory from launch arguments.
pub fn extract_profile_directory(args: &str) -> Option<String> {
    let mut args = args.trim().chars().peekable();
    while args.peek().is_some() {
        while args.peek().is_some_and(|c| c.is_whitespace()) {
            args.next();
        }
        let mut token = String::new();
        let mut quote = None;
        while let Some(&c) = args.peek() {
            if let Some(q) = quote {
                args.next();
                if c == q {
                    quote = None;
                } else {
                    token.push(c);
                }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
                args.next();
            } else if c.is_whitespace() {
                break;
            } else {
                token.push(c);
                args.next();
            }
        }
        if let Some((key, value)) = token.split_once('=') {
            if key.eq_ignore_ascii_case("--profile-directory") && !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Squirrel apps are pinned through `...\App\Update.exe` while their windows belong to `...\App\app-1.2.3\App.exe`.
pub fn launcher_of(pinned: &str, running: &str) -> bool {
    let p = std::path::Path::new(pinned);
    let (Some(dir), Some(file)) = (p.parent(), p.file_name()) else {
        return false;
    };
    let prefix = format!("{}\\", dir.to_string_lossy());
    if running.len() <= prefix.len()
        || !running.is_char_boundary(prefix.len())
        || !running[..prefix.len()].eq_ignore_ascii_case(&prefix)
    {
        return false;
    }
    let file = file.to_string_lossy();
    let run_file = std::path::Path::new(running)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    file.eq_ignore_ascii_case("Update.exe") || file.eq_ignore_ascii_case(&run_file)
}

pub fn match_score(
    pin_exe: Option<&str>,
    pin_aumid: Option<&str>,
    pin_profile: Option<&str>,
    win_exe: Option<&str>,
    win_aumid: Option<&str>,
    win_window_aumid: Option<&str>,
    win_profile: Option<&str>,
) -> Option<u8> {
    let same_exe = pin_exe
        .zip(win_exe)
        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b) || launcher_of(a, b));
    if let Some(profile) = pin_profile {
        if !same_exe {
            return None;
        }
        if let Some(actual) = win_profile {
            return profile.eq_ignore_ascii_case(actual).then_some(4);
        }
        if let Some((_, suffix)) = win_window_aumid.and_then(|s| s.rsplit_once('.')) {
            if profile.replace(' ', "").eq_ignore_ascii_case(suffix) {
                return Some(4);
            }
        }
    }
    if let Some(pin) = pin_aumid {
        if win_window_aumid.is_some_and(|id| pin.eq_ignore_ascii_case(id)) {
            return Some(3);
        }
        if win_window_aumid.is_none() && win_aumid.is_some_and(|id| pin.eq_ignore_ascii_case(id)) {
            return Some(2);
        }
    }
    if pin_profile.is_some() && (win_window_aumid.is_some() || win_profile.is_some()) {
        return None;
    }
    if same_exe {
        return Some(1);
    }
    None
}

struct InspectedWin {
    hwnd: HWND,
    pid: u32,
    exe: Option<String>,
    aumid: Option<String>,
    window_aumid: Option<String>,
    profile_directory: Option<String>,
    title: String,
    minimized: bool,
}

fn best_pinned_match(items: &[RunningApp], w: &InspectedWin) -> Option<usize> {
    let (mut high, mut owner) = (0u8, None);
    for (i, it) in items.iter().enumerate().filter(|(_, it)| it.pinned) {
        if let Some(score) = match_score(
            it.exe.as_deref(),
            it.aumid.as_deref(),
            it.profile_directory.as_deref(),
            w.exe.as_deref(),
            w.aumid.as_deref(),
            w.window_aumid.as_deref(),
            w.profile_directory.as_deref(),
        ) {
            if score > high {
                high = score;
                owner = Some(i);
            } else if score == high {
                owner = None;
            }
        }
    }
    owner
}

fn attach_window_to_app<F>(pin: &mut RunningApp, w: InspectedWin, fg: HWND, cached_icon: &mut F)
where
    F: FnMut(&str, HWND, Option<&str>, Option<&str>) -> Option<Image>,
{
    let is_fg = w.hwnd == fg;
    let title_badge = badge_from_title(&w.title);
    if !pin.running {
        pin.running = true;
        pin.hwnd = w.hwnd;
        pin.minimized = w.minimized;
        pin.focused = is_fg;
        if pin.exe.is_none() {
            pin.exe = w.exe.clone();
        }
        if pin.icon.is_none() {
            pin.icon = cached_icon(&pin.key, w.hwnd, pin.exe.as_deref(), pin.launch.as_deref());
        }
    } else if is_fg {
        pin.hwnd = w.hwnd;
        pin.focused = true;
        pin.minimized = w.minimized;
    } else if pin.minimized && !w.minimized {
        pin.hwnd = w.hwnd;
        pin.minimized = false;
    }
    pin.badge = pin.badge.saturating_add(title_badge);
    pin.windows.push((w.hwnd, w.title));
}

fn is_generic_host_exe(exe: &str) -> bool {
    let name = std::path::Path::new(exe)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    matches!(
        name.to_ascii_lowercase().as_str(),
        "applicationframehost.exe"
            | "rundll32.exe"
            | "dllhost.exe"
            | "conhost.exe"
            | "javaw.exe"
            | "java.exe"
            | "python.exe"
            | "pythonw.exe"
            | "electron.exe"
            | "wwahost.exe"
    )
}

fn is_pwa_aumid(aumid: Option<&str>) -> bool {
    aumid.is_some_and(|id| id.contains("._crx_") || id.contains("._CRX_"))
}

pub fn app_group_key(
    exe: Option<&str>,
    aumid: Option<&str>,
    window_aumid: Option<&str>,
    profile_directory: Option<&str>,
    hwnd_raw: usize,
) -> String {
    if is_pwa_aumid(window_aumid) {
        let base = window_aumid.unwrap_or("pwa");
        if let Some(profile) = profile_directory {
            return format!("{base}#profile:{profile}").to_ascii_lowercase();
        }
        return base.to_ascii_lowercase();
    }
    if let Some(profile) = profile_directory {
        let base = exe
            .filter(|e| !is_generic_host_exe(e))
            .or(aumid)
            .or(exe)
            .unwrap_or("unknown");
        return format!("{base}#profile:{profile}").to_ascii_lowercase();
    }
    if let Some(e) = exe.filter(|e| !is_generic_host_exe(e)) {
        return e.to_ascii_lowercase();
    }
    aumid
        .map(|s| s.to_string())
        .or_else(|| exe.map(|s| s.to_string()))
        .unwrap_or_else(|| format!("hwnd:{hwnd_raw:#x}"))
        .to_ascii_lowercase()
}

fn running_identity(w: &InspectedWin) -> String {
    app_group_key(
        w.exe.as_deref(),
        w.aumid.as_deref(),
        w.window_aumid.as_deref(),
        w.profile_directory.as_deref(),
        w.hwnd.0 as usize,
    )
}

fn inspect_window(hwnd: HWND, self_pid: u32) -> Option<InspectedWin> {
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == self_pid {
            return None;
        }

        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0 {
            return None;
        }
        if (ex & WS_EX_NOACTIVATE.0) != 0 {
            return None;
        }
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.is_invalid() && (ex & WS_EX_APPWINDOW.0) == 0 {
                return None;
            }
        }

        // Skip cloaked UWP / other-virtual-desktop windows.
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return None;
        }

        let mut cls_buf = [0u16; 64];
        let cls_n = GetClassNameW(hwnd, &mut cls_buf) as usize;
        let cls = String::from_utf16_lossy(&cls_buf[..cls_n]);
        if matches!(
            cls.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow"
        ) {
            return None;
        }

        let mut title_buf = vec![0u16; (title_len as usize).min(128) + 1];
        let tn = GetWindowTextW(hwnd, &mut title_buf) as usize;
        let title = String::from_utf16_lossy(&title_buf[..tn]).trim().to_string();
        if title.is_empty() || title == "Program Manager" || title == "Windows Input Experience" {
            return None;
        }

        let (window_aumid, relaunch) = window_property_identity(hwnd);
        let mut aumid = window_aumid.clone();
        let mut exe = None;
        if cls == "ApplicationFrameWindow" {
            let mut inner = (pid, 0u32);
            unsafe extern "system" fn child_cb(c: HWND, l: LPARAM) -> BOOL {
                let st = unsafe { &mut *(l.0 as *mut (u32, u32)) };
                let mut cp = 0u32;
                unsafe { GetWindowThreadProcessId(c, Some(&mut cp)) };
                if cp != 0 && cp != st.0 {
                    st.1 = cp;
                    return BOOL(0);
                }
                BOOL(1)
            }
            let _ = EnumChildWindows(hwnd, Some(child_cb), LPARAM(&mut inner as *mut _ as isize));
            if inner.1 != 0 {
                pid = inner.1;
                exe = process_exe_path(pid);
                aumid = aumid.or_else(|| process_aumid(pid));
            }
            if aumid.is_none() {
                return None;
            }
        }

        let profile_directory = relaunch.as_deref().and_then(extract_profile_directory);
        let minimized = IsIconic(hwnd).as_bool();
        Some(InspectedWin {
            hwnd,
            pid,
            exe,
            aumid,
            window_aumid,
            profile_directory,
            title,
            minimized,
        })
    }
}

fn process_exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        Some(OsString::from_wide(&buf[..len as usize]).to_string_lossy().into_owned())
    }
}

fn friendly_exe_name(path: &str) -> Option<String> {
    let stem = std::path::Path::new(path).file_stem()?.to_str()?.trim();
    if stem.is_empty() || stem.eq_ignore_ascii_case("ApplicationFrameHost") {
        return None;
    }
    let mut chars = stem.chars();
    let first = chars.next()?;
    let mut out = String::with_capacity(stem.len());
    for c in first.to_uppercase() {
        out.push(c);
    }
    out.push_str(chars.as_str());
    Some(out)
}

fn shorten_title(title: &str) -> String {
    let part = title.rsplit(" - ").next().unwrap_or(title).trim();
    let s = if part.is_empty() { title } else { part };
    s.chars().take(28).collect()
}

fn process_aumid(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = GetApplicationUserModelId(h, &mut len, PWSTR(buf.as_mut_ptr())).is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(len as usize);
        let s = String::from_utf16_lossy(&buf[..n]);
        (!s.is_empty()).then_some(s)
    }
}

fn read_prop_string(ps: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let pv = ps.GetValue(key).ok()?;
        let s = BSTR::try_from(&pv).ok()?.to_string();
        (!s.is_empty()).then_some(s)
    }
}

fn store_prop_string(parsing: &str, key: &PROPERTYKEY) -> Option<String> {
    unsafe {
        let w: Vec<u16> = parsing.encode_utf16().chain(Some(0)).collect();
        let ps: IPropertyStore = SHGetPropertyStoreFromParsingName(PCWSTR(w.as_ptr()), None, GPS_DEFAULT).ok()?;
        read_prop_string(&ps, key)
    }
}

fn shell_link_target(parsing: &str) -> Option<String> {
    store_prop_string(parsing, &PKEY_Link_TargetParsingPath)
}

fn shell_item_aumid(parsing: &str) -> Option<String> {
    store_prop_string(parsing, &PKEY_AppUserModel_ID)
}

fn window_property_identity(h: HWND) -> (Option<String>, Option<String>) {
    unsafe {
        let Ok(ps) = SHGetPropertyStoreForWindow::<_, IPropertyStore>(h) else {
            return (None, None);
        };
        (
            read_prop_string(&ps, &PKEY_AppUserModel_ID),
            read_prop_string(&ps, &PKEY_AppUserModel_RelaunchCommand),
        )
    }
}

fn shortcut_identity(parsing: &str) -> (Option<String>, Option<String>) {
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else {
            return (None, None);
        };
        let w: Vec<u16> = parsing.encode_utf16().chain(Some(0)).collect();
        let Ok(persist) = link.cast::<IPersistFile>() else {
            return (None, None);
        };
        if persist.Load(PCWSTR(w.as_ptr()), STGM_READ).is_err() {
            return (None, None);
        }
        let aumid = link
            .cast::<IPropertyStore>()
            .ok()
            .and_then(|store| read_prop_string(&store, &PKEY_AppUserModel_ID));
        let mut args = [0u16; 2048];
        let args = link.GetArguments(&mut args).ok().map(|_| {
            let n = args.iter().position(|&c| c == 0).unwrap_or(args.len());
            String::from_utf16_lossy(&args[..n])
        });
        (aumid, args.as_deref().and_then(extract_profile_directory))
    }
}

pub fn shell_display_name(parsing: &str) -> Option<String> {
    unsafe {
        let w: Vec<u16> = parsing.encode_utf16().chain(Some(0)).collect();
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s.filter(|s| !s.trim().is_empty())
    }
}

pub fn friendly_app_name(exe: Option<&str>, aumid: Option<&str>, fallback: &str) -> String {
    if let Some(a) = aumid {
        if let Some(n) = shell_display_name(&format!("shell:AppsFolder\\{a}")) {
            return n;
        }
    }
    if let Some(e) = exe {
        if let Some(n) = shell_display_name(e) {
            return n.trim_end_matches(".exe").to_string();
        }
        if let Some(n) = friendly_exe_name(e) {
            return n;
        }
    }
    shorten_title(fallback)
}

fn shell_parsing_icon(parsing: &str, max_px: u32) -> Option<Image> {
    unsafe {
        let w: Vec<u16> = parsing.encode_utf16().chain(Some(0)).collect();
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let f: IShellItemImageFactory = item.cast().ok()?;
        let hbm = f
            .GetImage(
                SIZE {
                    cx: max_px as i32,
                    cy: max_px as i32,
                },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;
        let img = hbitmap_to_image(hbm, max_px);
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        img
    }
}

unsafe fn hbitmap_to_image(hbm: HBITMAP, target: u32) -> Option<Image> {
    let mut bm = BITMAP::default();
    if GetObjectW(
        HGDIOBJ(hbm.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut c_void),
    ) == 0
        || bm.bmBits.is_null()
        || bm.bmBitsPixel != 32
    {
        return None;
    }
    let (w, h, stride) = (
        bm.bmWidth as usize,
        bm.bmHeight.unsigned_abs() as usize,
        bm.bmWidthBytes as usize,
    );
    if w == 0 || h == 0 {
        return None;
    }
    let mut v = vec![0u8; w * h * 4];
    let src = bm.bmBits as *const u8;
    for y in 0..h {
        let sy = if bm.bmHeight > 0 { h - 1 - y } else { y };
        std::ptr::copy_nonoverlapping(src.add(sy * stride), v.as_mut_ptr().add(y * w * 4), w * 4);
    }
    for p in v.chunks_exact_mut(4) {
        let a = p[3];
        p[0] = p[0].min(a);
        p[1] = p[1].min(a);
        p[2] = p[2].min(a);
    }
    if w as u32 <= target && h as u32 <= target {
        return Some(ImageData::new(w as u32, h as u32, v));
    }
    let tw = target as usize;
    let mut out = vec![0u8; tw * tw * 4];
    for ty in 0..tw {
        let sy = (ty * h / tw).min(h - 1);
        for tx in 0..tw {
            let sx = (tx * w / tw).min(w - 1);
            let si = (sy * w + sx) * 4;
            let di = (ty * tw + tx) * 4;
            out[di..di + 4].copy_from_slice(&v[si..si + 4]);
        }
    }
    Some(ImageData::new(target, target, out))
}

pub(crate) fn extract_app_icon(hwnd: HWND, exe_path: Option<&str>, spec: Option<&str>) -> Option<Image> {
    if let Some(s) = spec {
        if s.len() > 6 && s[..6].eq_ignore_ascii_case("shell:") || s.to_ascii_lowercase().ends_with(".lnk") {
            if let Some(img) = shell_parsing_icon(s, ICON_PX * 2) {
                return Some(normalize_icon_bounds(img, ICON_PX));
            }
        }
    }
    unsafe {
        let mut owned = false;
        let mut hicon = HICON::default();
        let mut from_hi_res = false;

        // 1. Prefer high-resolution 256×256 / 128×128 icon embedded directly in the executable
        // so Windows uses the crisp 256×256 PNG frame instead of the legacy 32×32 WM_GETICON.
        if let Some(path) = exe_path {
            if !path.to_ascii_lowercase().ends_with("applicationframehost.exe") {
                let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
                for px in [256i32, 128, 64] {
                    let mut out = HICON::default();
                    let mut id = 0u32;
                    let n = PrivateExtractIconsW(
                        wide.as_ptr(),
                        0,
                        px,
                        px,
                        &mut out,
                        &mut id,
                        1,
                        0,
                    );
                    if n != 0 && n != u32::MAX && !out.is_invalid() {
                        hicon = out;
                        owned = true;
                        from_hi_res = px >= 128;
                        break;
                    }
                }
            }
        }

        // 2. Fallback to live window icon (UWP / dynamic window icons).
        if hicon.is_invalid() {
            for kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
                let mut res = 0usize;
                if SendMessageTimeoutW(
                    hwnd,
                    WM_GETICON,
                    WPARAM(kind as usize),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    40,
                    Some(&mut res),
                )
                .0 != 0
                    && res != 0
                {
                    hicon = HICON(res as *mut _);
                    break;
                }
            }
        }

        if hicon.is_invalid() {
            let cls = GetClassLongPtrW(hwnd, GCLP_HICON);
            if cls != 0 {
                hicon = HICON(cls as *mut _);
            }
        }

        // 3. Final fallback to shell file info icon.
        if hicon.is_invalid() {
            if let Some(path) = exe_path {
                let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
                let mut info = SHFILEINFOW::default();
                let ok = SHGetFileInfoW(
                    windows::core::PCWSTR(wide.as_ptr()),
                    windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
                    Some(&mut info),
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_ICON | SHGFI_LARGEICON,
                );
                if ok != 0 && !info.hIcon.is_invalid() {
                    hicon = info.hIcon;
                    owned = true;
                }
            }
        }

        if hicon.is_invalid() {
            return None;
        }
        let img = if from_hi_res {
            // Render at 256×256, crop transparent padding, and downsample to 128×128 for sharpness.
            hicon_to_image(hicon, ICON_PX * 2).map(|raw| normalize_icon_bounds(raw, ICON_PX))
        } else {
            hicon_to_image(hicon, ICON_PX).map(|raw| normalize_icon_bounds(raw, ICON_PX))
        };
        if owned {
            let _ = DestroyIcon(hicon);
        }
        img
    }
}

/// Crop transparent padding around an icon's visible glyph and resample uniformly to `target × target`.
fn normalize_icon_bounds(img: Image, target: u32) -> Image {
    let w = img.width as usize;
    let h = img.height as usize;
    if w == 0 || h == 0 || img.pixels.len() < w * h * 4 {
        return img;
    }

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for y in 0..h {
        let row = y * w * 4;
        for x in 0..w {
            if img.pixels[row + x * 4 + 3] > 8 {
                if x < min_x { min_x = x; }
                if x > max_x { max_x = x; }
                if y < min_y { min_y = y; }
                if y > max_y { max_y = y; }
            }
        }
    }
    if min_x > max_x || min_y > max_y {
        return img;
    }

    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    if bw >= w * 94 / 100 && bh >= h * 94 / 100 && img.width == target && img.height == target {
        return img;
    }

    let side = bw.max(bh) as f32;
    let pad = (side * 0.02).max(1.0);
    let crop_side = side + pad * 2.0;
    let cx = min_x as f32 + bw as f32 * 0.5;
    let cy = min_y as f32 + bh as f32 * 0.5;
    let x0 = cx - crop_side * 0.5;
    let y0 = cy - crop_side * 0.5;

    let tw = target as usize;
    let mut out = vec![0u8; tw * tw * 4];
    let sample = |sx: isize, sy: isize| -> [f32; 4] {
        if sx < 0 || sy < 0 || sx >= w as isize || sy >= h as isize {
            return [0.0; 4];
        }
        let i = (sy as usize * w + sx as usize) * 4;
        [
            img.pixels[i] as f32,
            img.pixels[i + 1] as f32,
            img.pixels[i + 2] as f32,
            img.pixels[i + 3] as f32,
        ]
    };

    for ty in 0..tw {
        let sy = y0 + (ty as f32 + 0.5) * (crop_side / tw as f32) - 0.5;
        let iy = sy.floor() as isize;
        let fy = sy - iy as f32;
        for tx in 0..tw {
            let sx = x0 + (tx as f32 + 0.5) * (crop_side / tw as f32) - 0.5;
            let ix = sx.floor() as isize;
            let fx = sx - ix as f32;

            let c00 = sample(ix, iy);
            let c10 = sample(ix + 1, iy);
            let c01 = sample(ix, iy + 1);
            let c11 = sample(ix + 1, iy + 1);

            let di = (ty * tw + tx) * 4;
            for ch in 0..4 {
                let top = c00[ch] + (c10[ch] - c00[ch]) * fx;
                let bot = c01[ch] + (c11[ch] - c01[ch]) * fx;
                out[di + ch] = (top + (bot - top) * fy).clamp(0.0, 255.0).round() as u8;
            }
        }
    }
    ImageData::new(target, target, out)
}

fn hicon_to_image(hicon: HICON, size: u32) -> Option<Image> {
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(hdc);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
            let _ = DeleteDC(hdc);
            return None;
        }
        let prev = SelectObject(hdc, HGDIOBJ(hbmp.0));
        let len = (size * size * 4) as usize;
        std::ptr::write_bytes(bits as *mut u8, 0, len);
        let drawn = DrawIconEx(hdc, 0, 0, hicon, size as i32, size as i32, 0, None, DI_NORMAL).is_ok();
        let mut pixels = vec![0u8; len];
        if drawn {
            std::ptr::copy_nonoverlapping(bits as *const u8, pixels.as_mut_ptr(), len);
        }
        SelectObject(hdc, prev);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let _ = DeleteDC(hdc);
        if !drawn {
            return None;
        }

        let has_alpha = pixels.chunks_exact(4).any(|p| p[3] != 0);
        if has_alpha {
            for p in pixels.chunks_exact_mut(4) {
                let a = p[3] as u32;
                if a < 255 {
                    p[0] = ((p[0] as u32 * a + 127) / 255) as u8;
                    p[1] = ((p[1] as u32 * a + 127) / 255) as u8;
                    p[2] = ((p[2] as u32 * a + 127) / 255) as u8;
                }
            }
        } else {
            // Legacy icon with zero alpha byte: mark non-black pixels opaque.
            let mut any = false;
            for p in pixels.chunks_exact_mut(4) {
                if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                    p[3] = 255;
                    any = true;
                }
            }
            if !any {
                return None;
            }
        }
        Some(ImageData::new(size, size, pixels))
    }
}

/// Extract unread notification count from a window title prefix: `"(12) Inbox"` → `12`, `"(99+) Chats"` → `99`.
pub fn badge_from_title(title: &str) -> u16 {
    let t = title.trim_start();
    let Some(rest) = t.strip_prefix('(').or_else(|| t.strip_prefix('[')) else {
        return 0;
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 4 {
        return 0;
    }
    let after = &rest[digits.len()..];
    let after = after.strip_prefix('+').unwrap_or(after);
    if !after.starts_with(") ") && !after.starts_with(")\t") && !after.starts_with("] ") && !after.starts_with("]\t") {
        return 0;
    }
    digits.parse::<u16>().unwrap_or(0)
}

/// An installed or standalone portable GUI application shown inside the Dock Launchpad overlay.
#[derive(Clone, Debug)]
pub struct LaunchpadApp {
    pub name: String,
    /// `shell:AppsFolder\<id>`, `.lnk` shortcut path, or standalone `.exe` path.
    pub spec: String,
    pub icon: Option<Image>,
}

impl PartialEq for LaunchpadApp {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.spec == other.spec
            && self.icon.is_some() == other.icon.is_some()
    }
}

const LAUNCHPAD_ICON_PX: u32 = 64;
const LAUNCHPAD_CACHE_MAGIC: &[u8; 8] = b"HLPC\x01\x00\x00\x00";

const PKEY_FILE_DESCRIPTION: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee),
    pid: 3,
};
const PKEY_SOFTWARE_PRODUCT_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee),
    pid: 7,
};

static LAUNCHPAD_CATALOG: OnceLock<Mutex<Vec<LaunchpadApp>>> = OnceLock::new();
static LAUNCHPAD_HYDRATED: AtomicBool = AtomicBool::new(false);
static LAUNCHPAD_BUILT_ONCE: AtomicBool = AtomicBool::new(false);
static LAUNCHPAD_LOADING: AtomicBool = AtomicBool::new(false);
static LAUNCHPAD_DIRTY: AtomicBool = AtomicBool::new(false);

fn launchpad_catalog() -> &'static Mutex<Vec<LaunchpadApp>> {
    LAUNCHPAD_CATALOG.get_or_init(|| Mutex::new(Vec::new()))
}

fn hydrate_launchpad_from_disk_once() {
    if LAUNCHPAD_HYDRATED.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Some(cached) = load_launchpad_cache_from_disk() {
        let mut cat = launchpad_catalog().lock().unwrap_or_else(|e| e.into_inner());
        if cat.is_empty() {
            *cat = cached;
        }
    }
}

fn load_launchpad_cache_from_disk() -> Option<Vec<LaunchpadApp>> {
    let bytes = std::fs::read(crate::paths::launchpad_cache_path()).ok()?;
    if bytes.len() < 12 || &bytes[0..8] != LAUNCHPAD_CACHE_MAGIC {
        return None;
    }
    let mut pos = 8usize;
    let read_u16 = |b: &[u8], p: &mut usize| -> Option<u16> {
        let end = p.checked_add(2)?;
        let s: [u8; 2] = b.get(*p..end)?.try_into().ok()?;
        *p = end;
        Some(u16::from_le_bytes(s))
    };
    let read_u32 = |b: &[u8], p: &mut usize| -> Option<u32> {
        let end = p.checked_add(4)?;
        let s: [u8; 4] = b.get(*p..end)?.try_into().ok()?;
        *p = end;
        Some(u32::from_le_bytes(s))
    };
    let count = read_u32(&bytes, &mut pos)?.min(2048) as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let nlen = read_u16(&bytes, &mut pos)? as usize;
        let nend = pos.checked_add(nlen)?;
        let name = std::str::from_utf8(bytes.get(pos..nend)?).ok()?.to_string();
        pos = nend;

        let slen = read_u16(&bytes, &mut pos)? as usize;
        let send = pos.checked_add(slen)?;
        let spec = std::str::from_utf8(bytes.get(pos..send)?).ok()?.to_string();
        pos = send;

        let has_icon = *bytes.get(pos)?;
        pos += 1;
        let icon = if has_icon != 0 {
            let w = read_u16(&bytes, &mut pos)? as u32;
            let h = read_u16(&bytes, &mut pos)? as u32;
            if w == 0 || h == 0 || w > 128 || h > 128 {
                return None;
            }
            let plen = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
            let pend = pos.checked_add(plen)?;
            let px = bytes.get(pos..pend)?.to_vec();
            pos = pend;
            Some(ImageData::new(w, h, px))
        } else {
            None
        };

        // Drop cached standalone .exe / .lnk entries whose file was deleted since last launch.
        if !spec.to_ascii_lowercase().starts_with("shell:") && !Path::new(&spec).is_file() {
            continue;
        }
        out.push(LaunchpadApp { name, spec, icon });
    }
    (!out.is_empty()).then_some(out)
}

fn save_launchpad_cache_to_disk(apps: &[LaunchpadApp]) {
    let path = crate::paths::launchpad_cache_path();
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut buf = Vec::with_capacity(12 + apps.len() * (64 + (LAUNCHPAD_ICON_PX * LAUNCHPAD_ICON_PX * 4) as usize));
    buf.extend_from_slice(LAUNCHPAD_CACHE_MAGIC);
    let count = apps.len().min(2048) as u32;
    buf.extend_from_slice(&count.to_le_bytes());
    for app in apps.iter().take(count as usize) {
        let nb = app.name.as_bytes();
        let sb = app.spec.as_bytes();
        if nb.len() > u16::MAX as usize || sb.len() > u16::MAX as usize {
            continue;
        }
        buf.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        buf.extend_from_slice(nb);
        buf.extend_from_slice(&(sb.len() as u16).to_le_bytes());
        buf.extend_from_slice(sb);
        if let Some(img) = app.icon.as_ref().filter(|i| {
            i.width > 0
                && i.height > 0
                && i.width <= 128
                && i.height <= 128
                && i.pixels.len() == (i.width * i.height * 4) as usize
        }) {
            buf.push(1);
            buf.extend_from_slice(&(img.width as u16).to_le_bytes());
            buf.extend_from_slice(&(img.height as u16).to_le_bytes());
            buf.extend_from_slice(&img.pixels);
        } else {
            buf.push(0);
        }
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, &buf).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Returns true if a background Launchpad catalog/icon update arrived since last check.
pub fn take_launchpad_dirty() -> bool {
    LAUNCHPAD_DIRTY.swap(false, Ordering::AcqRel)
}

/// Snapshot the cached Launchpad catalog, hydrating from disk once if available.
pub fn launchpad_snapshot() -> Vec<LaunchpadApp> {
    hydrate_launchpad_from_disk_once();
    launchpad_catalog().lock().map(|c| c.clone()).unwrap_or_default()
}

/// Snapshot Launchpad apps on `DockLaunchpad::open` and trigger the one-time build only if never built.
pub fn launchpad_open_snapshot(notify_hwnd: HWND, extra_specs: &[String]) -> Vec<LaunchpadApp> {
    hydrate_launchpad_from_disk_once();
    if !LAUNCHPAD_BUILT_ONCE.load(Ordering::Acquire) {
        build_launchpad_once_async(notify_hwnd, extra_specs.to_vec());
    }
    launchpad_catalog().lock().map(|c| c.clone()).unwrap_or_default()
}

/// Warm the Launchpad catalog & disk cache once when the Dock starts so the very first Launchpad
/// open has every icon ready at `T = 0ms` without polling or repeating work at rest.
pub fn warm_launchpad_once(pinned: &[String], recent: &[String]) {
    if LAUNCHPAD_BUILT_ONCE.load(Ordering::Acquire) {
        return;
    }
    let mut extras = Vec::with_capacity(pinned.len() + recent.len());
    extras.extend(pinned.iter().cloned());
    extras.extend(recent.iter().cloned());
    build_launchpad_once_async(HWND::default(), extras);
}

/// Seamlessly register any newly launched/pinned standalone `.exe` from live Dock items in memory
/// without re-scanning folders or re-extracting existing icons.
pub fn merge_live_apps_into_launchpad(live: &[RunningApp]) {
    hydrate_launchpad_from_disk_once();
    if live.is_empty() {
        return;
    }
    let mut cat = launchpad_catalog().lock().unwrap_or_else(|e| e.into_inner());
    if cat.is_empty() {
        return;
    }
    let self_exe = std::env::current_exe()
        .ok()
        .map(|p| normalize_exe_key(&p.to_string_lossy()))
        .unwrap_or_default();
    let mut changed = false;
    for app in live {
        let Some(exe) = app.exe.as_deref() else { continue };
        let exe_norm = normalize_exe_key(exe);
        if exe_norm.is_empty()
            || !exe_norm.ends_with(".exe")
            || is_excluded_exe_path(&exe_norm, &self_exe)
            || !Path::new(exe).is_file()
        {
            continue;
        }
        let stem_lower = Path::new(exe)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let name_norm = normalize_name_key(&app.name);
        if is_standalone_junk_exe(&stem_lower, &name_norm) {
            continue;
        }
        let already = cat.iter().any(|c| {
            normalize_exe_key(&c.spec) == exe_norm || normalize_name_key(&c.name) == name_norm
        });
        if already {
            continue;
        }
        let icon = app
            .icon
            .as_ref()
            .map(|img| normalize_icon_bounds(img.clone(), LAUNCHPAD_ICON_PX))
            .or_else(|| extract_exe_embedded_icon(exe, LAUNCHPAD_ICON_PX));
        let Some(icon) = icon else { continue };
        let name = if app.name.trim().is_empty() {
            standalone_exe_display_name(exe, None)
        } else {
            app.name.trim().to_string()
        };
        cat.push(LaunchpadApp {
            name,
            spec: exe.to_string(),
            icon: Some(icon),
        });
        changed = true;
    }
    if changed {
        cat.sort_by_key(|a| a.name.to_ascii_lowercase());
        save_launchpad_cache_to_disk(&cat);
    }
}

/// True if an entry in `shell:AppsFolder` is an uninstaller, readme, or doc link rather than an app.
pub fn is_launchpad_junk(name: &str, id: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let id = id.to_ascii_lowercase();
    const WORDS: [&str; 9] = [
        "uninstall",
        "readme",
        "read me",
        "release notes",
        "documentation",
        "help file",
        "website",
        "license",
        "changelog",
    ];
    WORDS.iter().any(|w| n.contains(w))
        || id.starts_with("http:")
        || id.starts_with("https:")
        || id.ends_with(".url")
        || id.ends_with(".txt")
        || id.ends_with(".pdf")
        || id.ends_with(".chm")
        || id.ends_with(".html")
}

/// Score how well an app name (lowercase) matches a search query (lowercase):
/// `0` = starts with query, `1` = any word starts with query, `2` = contains query anywhere.
pub fn launchpad_rank(name_lower: &str, query_lower: &str) -> Option<u8> {
    if name_lower.starts_with(query_lower) {
        Some(0)
    } else if name_lower.split([' ', '-', '.', '_']).any(|w| w.starts_with(query_lower)) {
        Some(1)
    } else if name_lower.contains(query_lower) {
        Some(2)
    } else {
        None
    }
}

fn normalize_exe_key(path: &str) -> String {
    path.trim()
        .trim_matches('"')
        .trim()
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn normalize_name_key(name: &str) -> String {
    let mut s = name.trim().to_ascii_lowercase();
    for suf in [
        ".exe",
        ".lnk",
        " (64-bit)",
        " (64bit)",
        " (x64)",
        " (32-bit)",
        " (32bit)",
        " (x86)",
    ] {
        if let Some(stripped) = s.strip_suffix(suf) {
            s = stripped.trim().to_string();
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn known_folder_id_to_exe(id: &str) -> Option<String> {
    let lower = id.replace('/', "\\").to_ascii_lowercase();
    if !lower.ends_with(".exe") {
        return None;
    }
    const MAP: [(&str, &str); 5] = [
        ("{6d809377-6af0-444b-8957-a3773f02200e}\\", "c:\\program files\\"),
        ("{7c5a40ef-a0fb-4bfc-874a-c0f2e0b9fa8e}\\", "c:\\program files (x86)\\"),
        ("{f38bf404-1d43-42f2-9305-67de0b28fc23}\\", "c:\\windows\\"),
        ("{1ac14e77-02e7-4e5d-b744-2eb1ae5198b7}\\", "c:\\windows\\system32\\"),
        ("{d65231b0-b2f1-4857-a4ce-a8e7c6ea7d27}\\", "c:\\windows\\syswow64\\"),
    ];
    for (guid, dir) in MAP {
        if let Some(rest) = lower.strip_prefix(guid) {
            return Some(format!("{dir}{rest}"));
        }
    }
    if lower.as_bytes().get(1) == Some(&b':') {
        return Some(lower);
    }
    None
}

fn is_excluded_exe_path(path_lower: &str, self_exe_lower: &str) -> bool {
    if !self_exe_lower.is_empty() && path_lower == self_exe_lower {
        return true;
    }
    const EXCLUDED_DIRS: [&str; 17] = [
        "\\windows\\",
        "\\$recycle.bin\\",
        "\\appdata\\local\\temp\\",
        "\\temp\\",
        "\\windowsapps\\",
        "\\installer\\",
        "\\package cache\\",
        "\\microsoft\\edgewebview\\",
        "\\steamworks shared\\",
        "\\common files\\",
        "\\node_modules\\",
        "\\target\\debug\\",
        "\\target\\release\\",
        "\\.cargo\\",
        "\\.rustup\\",
        "\\.vscode\\extensions\\",
        "\\.gemini\\",
    ];
    EXCLUDED_DIRS.iter().any(|d| path_lower.contains(d))
}

fn is_standalone_junk_exe(stem_lower: &str, display_lower: &str) -> bool {
    if stem_lower.is_empty() {
        return true;
    }
    const EXACT_OR_SUB: [&str; 16] = [
        "uninstall",
        "setup",
        "vc_redist",
        "vcredist",
        "dxsetup",
        "dxwebsetup",
        "autoupdate",
        "crashpad",
        "crashhandler",
        "crashreporter",
        "subprocess",
        "webview2",
        "webhelper",
        "squirrel",
        "elevate",
        "launcher_helper",
    ];
    if stem_lower.starts_with("unins")
        || stem_lower.starts_with("install")
        || stem_lower.ends_with("installer")
        || stem_lower.contains("_installer")
        || stem_lower.contains("-installer")
        || stem_lower.ends_with("helper")
        || stem_lower.ends_with("service")
        || stem_lower.ends_with("overlay")
        || stem_lower.ends_with("broker")
        || stem_lower == "update"
        || stem_lower == "updater"
        || EXACT_OR_SUB.iter().any(|w| stem_lower.contains(w))
    {
        return true;
    }
    const DISP_BAD: [&str; 9] = [
        "uninstall",
        "setup",
        "redistributable",
        "crash handler",
        "crash reporter",
        "auto-updater",
        "update helper",
        "web helper",
        "bootstrapper",
    ];
    display_lower.ends_with(" installer") || DISP_BAD.iter().any(|w| display_lower.contains(w))
}

/// Fast header-only check that `path` is a real Win32/Win64 GUI executable (`IMAGE_SUBSYSTEM_WINDOWS_GUI == 2`),
/// rejecting console CLI tools and DLLs in a single 2 KB read.
fn is_gui_pe_exe(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 2048];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    if n < 128 || &buf[0..2] != b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes([buf[60], buf[61], buf[62], buf[63]]) as usize;
    if pe_off + 24 + 70 > n || &buf[pe_off..pe_off + 4] != b"PE\0\0" {
        return false;
    }
    let characteristics = u16::from_le_bytes([buf[pe_off + 22], buf[pe_off + 23]]);
    if (characteristics & 0x2000) != 0 {
        return false; // IMAGE_FILE_DLL
    }
    let opt = pe_off + 24;
    let magic = u16::from_le_bytes([buf[opt], buf[opt + 1]]);
    if magic != 0x10B && magic != 0x20B {
        return false;
    }
    let subsystem = u16::from_le_bytes([buf[opt + 68], buf[opt + 69]]);
    subsystem == 2 // IMAGE_SUBSYSTEM_WINDOWS_GUI
}

/// Extract embedded `RT_GROUP_ICON` directly from an `.exe` (`None` if the `.exe` has no embedded icon).
fn extract_exe_embedded_icon(exe_path: &str, target_px: u32) -> Option<Image> {
    unsafe {
        let wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
        for px in [256i32, 128, 64] {
            let mut out = HICON::default();
            let mut id = 0u32;
            let n = PrivateExtractIconsW(wide.as_ptr(), 0, px, px, &mut out, &mut id, 1, 0);
            if n != 0 && n != u32::MAX && !out.is_invalid() {
                let render_px = if px >= 128 { target_px * 2 } else { target_px };
                let img = hicon_to_image(out, render_px).map(|raw| normalize_icon_bounds(raw, target_px));
                let _ = DestroyIcon(out);
                if img.is_some() {
                    return img;
                }
            }
        }
        None
    }
}

fn clean_app_description(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_end_matches(".exe").trim_end_matches(".EXE").trim().to_string();
    if s.is_empty() {
        return None;
    }
    let low = s.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "application"
            | "windows application"
            | "electron"
            | "nwjs"
            | "bootstrap packaged game"
            | "launcher"
    ) || low.starts_with("todo:")
    {
        return None;
    }
    if s.chars().count() > 48 {
        s = s.chars().take(48).collect::<String>().trim().to_string();
    }
    Some(s)
}

fn standalone_exe_display_name(exe_path: &str, hint: Option<&str>) -> String {
    if let Some(h) = hint.and_then(clean_app_description) {
        return h;
    }
    if let Some(desc) = store_prop_string(exe_path, &PKEY_FILE_DESCRIPTION).and_then(|d| clean_app_description(&d)) {
        return desc;
    }
    if let Some(prod) = store_prop_string(exe_path, &PKEY_SOFTWARE_PRODUCT_NAME).and_then(|p| clean_app_description(&p))
    {
        return prod;
    }
    friendly_exe_name(exe_path).unwrap_or_else(|| "App".to_string())
}

#[derive(Clone)]
enum DiscoveredCandidate {
    AppsFolder { name: String, spec: String },
    Shortcut { name: String, lnk_path: String, target_exe: Option<String> },
    StandaloneExe { exe_path: String, hint_name: Option<String> },
}

unsafe fn shell_item_name(it: &IShellItem, kind: SIGDN) -> Option<String> {
    let p = unsafe { it.GetDisplayName(kind).ok()? };
    let s = unsafe { p.to_string().ok() };
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s.filter(|s| !s.trim().is_empty())
}

fn enumerate_apps_folder_with_seen(
    seen_exes: &mut HashSet<String>,
    seen_names: &mut HashSet<String>,
) -> Vec<DiscoveredCandidate> {
    use std::os::windows::ffi::OsStrExt;
    let mut raw: Vec<(String, String)> = Vec::new();
    let folder_w: Vec<u16> = std::ffi::OsStr::new("shell:AppsFolder")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(folder_w.as_ptr()), None) else {
            return Vec::new();
        };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else {
            return Vec::new();
        };
        loop {
            let mut one = [None];
            let mut n = 0u32;
            if en.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(it) = one[0].take() else { break };
            let (Some(name), Some(id)) = (
                shell_item_name(&it, SIGDN_NORMALDISPLAY),
                shell_item_name(&it, SIGDN_PARENTRELATIVEPARSING),
            ) else {
                continue;
            };
            if is_launchpad_junk(&name, &id) {
                continue;
            }
            if let Some(fs_path) = shell_item_name(&it, SIGDN_FILESYSPATH) {
                let norm = normalize_exe_key(&fs_path);
                if norm.ends_with(".exe") {
                    seen_exes.insert(norm);
                } else if norm.ends_with(".lnk") {
                    if let Some(t) = shell_link_target(&fs_path) {
                        seen_exes.insert(normalize_exe_key(&t));
                    }
                }
            }
            if let Some(mapped_exe) = known_folder_id_to_exe(&id) {
                seen_exes.insert(mapped_exe);
            }
            seen_names.insert(normalize_name_key(&name));
            raw.push((name, format!("shell:AppsFolder\\{id}")));
        }
    }
    raw.sort_by_key(|a| a.0.to_ascii_lowercase());
    raw.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
    raw.into_iter()
        .map(|(name, spec)| DiscoveredCandidate::AppsFolder { name, spec })
        .collect()
}

fn scan_dir_for_apps(
    dir: &Path,
    depth: u8,
    allow_loose_exe: bool,
    folder_budget: &mut usize,
    out: &mut Vec<(PathBuf, bool)>,
) {
    if *folder_budget == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    *folder_budget = folder_budget.saturating_sub(1);
    for entry in rd.flatten().take(96) {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            if depth > 0 {
                scan_dir_for_apps(&path, depth - 1, true, folder_budget, out);
            }
        } else if ft.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "lnk" {
                out.push((path, true));
            } else if ext == "exe" && allow_loose_exe {
                out.push((path, false));
            }
        }
    }
}

fn enumerate_registry_gui_exes() -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    unsafe fn enum_key_values(subkey: &str, mut on_val: impl FnMut(String, Option<String>)) {
        let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey = HKEY::default();
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(wide.as_ptr()), 0, KEY_READ, &mut hkey) }.is_err() {
            return;
        }
        let mut name_buf = vec![0u16; 520];
        let mut data_buf = vec![0u8; 520];
        for idx in 0..450u32 {
            let mut name_len = name_buf.len() as u32;
            let mut val_type = 0u32;
            let mut data_len = data_buf.len() as u32;
            let status = unsafe {
                RegEnumValueW(
                    hkey,
                    idx,
                    PWSTR(name_buf.as_mut_ptr()),
                    &mut name_len,
                    None,
                    Some(&mut val_type),
                    Some(data_buf.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if status.is_err() {
                break;
            }
            let vname = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let vdata = if val_type == REG_SZ.0 && data_len >= 2 {
                let u16s = std::slice::from_raw_parts(data_buf.as_ptr() as *const u16, (data_len as usize) / 2);
                let end = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
                let s = String::from_utf16_lossy(&u16s[..end]).trim().to_string();
                (!s.is_empty()).then_some(s)
            } else {
                None
            };
            on_val(vname, vdata);
        }
        let _ = unsafe { RegCloseKey(hkey) };
    }

    unsafe {
        // 1. Explorer MuiCache: `<full_exe_path>.FriendlyAppName` -> PE FileDescription
        enum_key_values(
            "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\MuiCache",
            |vname, vdata| {
                let low = vname.to_ascii_lowercase();
                if let Some(pos) = low.rfind(".friendlyappname") {
                    let exe = vname[..pos].trim().trim_matches('"').to_string();
                    if exe.to_ascii_lowercase().ends_with(".exe") && exe.as_bytes().get(1) == Some(&b':') {
                        let norm = normalize_exe_key(&exe);
                        if seen.insert(norm) {
                            out.push((exe, vdata));
                        }
                    }
                }
            },
        );

        // 2. Explorer FeatureUsage\AppSwitched: interactive GUI apps focused by the user
        enum_key_values(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FeatureUsage\\AppSwitched",
            |vname, _| {
                let exe = vname.trim().trim_matches('"').to_string();
                if exe.to_ascii_lowercase().ends_with(".exe") && exe.as_bytes().get(1) == Some(&b':') {
                    let norm = normalize_exe_key(&exe);
                    if seen.insert(norm) {
                        out.push((exe, None));
                    }
                }
            },
        );

        // 3. Compatibility Assistant Store: standalone/portable EXEs launched directly from any drive/folder
        enum_key_values(
            "Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Compatibility Assistant\\Store",
            |vname, _| {
                let exe = vname.trim().trim_matches('"').to_string();
                if exe.to_ascii_lowercase().ends_with(".exe") && exe.as_bytes().get(1) == Some(&b':') {
                    let norm = normalize_exe_key(&exe);
                    if seen.insert(norm) {
                        out.push((exe, None));
                    }
                }
            },
        );
    }
    out
}

fn push_discovered_lnk(
    lnk: &Path,
    self_exe: &str,
    seen_exes: &mut HashSet<String>,
    seen_names: &mut HashSet<String>,
    out: &mut Vec<DiscoveredCandidate>,
) {
    let lnk_str = lnk.to_string_lossy().into_owned();
    let stem = lnk
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if stem.is_empty() || is_launchpad_junk(&stem, &lnk_str) {
        return;
    }
    let target = shell_link_target(&lnk_str);
    if let Some(t) = target.as_deref() {
        let t_norm = normalize_exe_key(t);
        if t_norm.ends_with(".exe") {
            if is_excluded_exe_path(&t_norm, self_exe) || !Path::new(t).is_file() {
                return;
            }
            let t_stem = Path::new(t)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if is_standalone_junk_exe(&t_stem, &stem.to_ascii_lowercase()) || !seen_exes.insert(t_norm) {
                return;
            }
        } else if is_launchpad_junk(&stem, t) {
            return;
        }
    }
    let name_norm = normalize_name_key(&stem);
    if name_norm.is_empty() || !seen_names.insert(name_norm) {
        return;
    }
    out.push(DiscoveredCandidate::Shortcut {
        name: stem,
        lnk_path: lnk_str,
        target_exe: target,
    });
}

fn push_discovered_exe(
    exe_str: &str,
    hint: Option<String>,
    self_exe: &str,
    seen_exes: &mut HashSet<String>,
    seen_names: &mut HashSet<String>,
    out: &mut Vec<DiscoveredCandidate>,
) {
    let exe_norm = normalize_exe_key(exe_str);
    if !exe_norm.ends_with(".exe")
        || exe_norm.as_bytes().get(1) != Some(&b':')
        || is_excluded_exe_path(&exe_norm, self_exe)
        || seen_exes.contains(&exe_norm)
    {
        return;
    }
    let p = Path::new(exe_str);
    if !p.is_file() || !is_gui_pe_exe(p) {
        return;
    }
    let stem_lower = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let display = standalone_exe_display_name(exe_str, hint.as_deref());
    let name_norm = normalize_name_key(&display);
    if name_norm.is_empty()
        || is_launchpad_junk(&display, exe_str)
        || is_standalone_junk_exe(&stem_lower, &name_norm)
        || seen_names.contains(&name_norm)
    {
        return;
    }
    seen_exes.insert(exe_norm);
    seen_names.insert(name_norm);
    out.push(DiscoveredCandidate::StandaloneExe {
        exe_path: exe_str.to_string(),
        hint_name: Some(display),
    });
}

fn discover_all_launchpad_candidates(extra_specs: &[String]) -> Vec<DiscoveredCandidate> {
    let mut seen_exes: HashSet<String> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let self_exe = std::env::current_exe()
        .ok()
        .map(|p| normalize_exe_key(&p.to_string_lossy()))
        .unwrap_or_default();

    let mut out = enumerate_apps_folder_with_seen(&mut seen_exes, &mut seen_names);

    // 1. User's own Dock pinned & recent items
    for spec in extra_specs {
        let s = spec.trim();
        let low = s.to_ascii_lowercase();
        if low.starts_with("shell:") || low.starts_with("folder:") || s.is_empty() {
            continue;
        }
        if low.ends_with(".lnk") {
            push_discovered_lnk(Path::new(s), &self_exe, &mut seen_exes, &mut seen_names, &mut out);
        } else if low.ends_with(".exe") {
            push_discovered_exe(s, None, &self_exe, &mut seen_exes, &mut seen_names, &mut out);
        }
    }

    // 2. Desktop (.lnk + standalone .exe + up to 2 subfolder levels) & TaskBar Pinned shortcuts
    let mut dir_files: Vec<(PathBuf, bool)> = Vec::new();
    let mut desktop_budget = 80usize;
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut desktop_roots: Vec<PathBuf> = Vec::new();
    if let Some(up) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        desktop_roots.push(up.join("Desktop"));
        desktop_roots.push(up.join("OneDrive").join("Desktop"));
    }
    if let Some(od) = std::env::var_os("OneDrive").map(PathBuf::from) {
        desktop_roots.push(od.join("Desktop"));
    }
    if let Some(pub_dir) = std::env::var_os("PUBLIC").map(PathBuf::from) {
        desktop_roots.push(pub_dir.join("Desktop"));
    }
    for root in desktop_roots {
        let key = normalize_exe_key(&root.to_string_lossy());
        if seen_dirs.insert(key) && root.is_dir() {
            scan_dir_for_apps(&root, 2, true, &mut desktop_budget, &mut dir_files);
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        let tb = appdata
            .join("Microsoft")
            .join("Internet Explorer")
            .join("Quick Launch")
            .join("User Pinned")
            .join("TaskBar");
        let mut tb_budget = 4usize;
        if tb.is_dir() {
            scan_dir_for_apps(&tb, 0, false, &mut tb_budget, &mut dir_files);
        }
    }

    // 3. Common portable / unpacked app directories (subfolders of Downloads, Local\Programs, Games, PortableApps)
    let mut portable_budget = 120usize;
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let progs = local.join("Programs");
        if progs.is_dir() {
            scan_dir_for_apps(&progs, 2, false, &mut portable_budget, &mut dir_files);
        }
    }
    if let Some(up) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        let dl = up.join("Downloads");
        if dl.is_dir() {
            // Subfolders only (`allow_loose_exe = false` at root) so raw setup `.exe` downloads are skipped,
            // while extracted portable/cracked app folders (`Downloads\MyApp\MyApp.exe`) are picked up.
            scan_dir_for_apps(&dl, 2, false, &mut portable_budget, &mut dir_files);
        }
    }
    for root in [
        "C:\\Games",
        "D:\\Games",
        "E:\\Games",
        "C:\\PortableApps",
        "D:\\PortableApps",
    ] {
        let p = Path::new(root);
        if p.is_dir() {
            scan_dir_for_apps(p, 2, true, &mut portable_budget, &mut dir_files);
        }
    }

    for (path, is_lnk) in dir_files {
        if is_lnk {
            push_discovered_lnk(&path, &self_exe, &mut seen_exes, &mut seen_names, &mut out);
        } else {
            push_discovered_exe(&path.to_string_lossy(), None, &self_exe, &mut seen_exes, &mut seen_names, &mut out);
        }
    }

    // 4. Explorer MuiCache + AppSwitched + Compatibility Assistant Store (catches portable/cracked EXEs anywhere on any drive)
    for (exe, hint) in enumerate_registry_gui_exes() {
        push_discovered_exe(&exe, hint, &self_exe, &mut seen_exes, &mut seen_names, &mut out);
    }

    out
}

fn extract_candidate_icon(cand: &DiscoveredCandidate) -> Option<Image> {
    match cand {
        DiscoveredCandidate::AppsFolder { spec, .. } => {
            shell_parsing_icon(spec, LAUNCHPAD_ICON_PX * 2).map(|img| normalize_icon_bounds(img, LAUNCHPAD_ICON_PX))
        }
        DiscoveredCandidate::Shortcut { lnk_path, target_exe, .. } => shell_parsing_icon(lnk_path, LAUNCHPAD_ICON_PX * 2)
            .map(|img| normalize_icon_bounds(img, LAUNCHPAD_ICON_PX))
            .or_else(|| target_exe.as_deref().and_then(|e| extract_exe_embedded_icon(e, LAUNCHPAD_ICON_PX))),
        DiscoveredCandidate::StandaloneExe { exe_path, .. } => {
            extract_exe_embedded_icon(exe_path, LAUNCHPAD_ICON_PX)
        }
    }
}

fn build_launchpad_once_async(notify_hwnd: HWND, extra_specs: Vec<String>) {
    if LAUNCHPAD_BUILT_ONCE.load(Ordering::Acquire) || LAUNCHPAD_LOADING.swap(true, Ordering::AcqRel) {
        return;
    }
    let hwnd_raw = notify_hwnd.0 as isize;
    let ok = std::thread::Builder::new().name("halo-launchpad".into()).spawn(move || {
        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() });
        hydrate_launchpad_from_disk_once();
        let notify = || {
            LAUNCHPAD_DIRTY.store(true, Ordering::Release);
            if hwnd_raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        crate::events::WM_APP_EVENT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        };

        let existing: HashMap<String, Option<Image>> = launchpad_catalog()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|a| (a.spec.to_ascii_lowercase(), a.icon.clone()))
            .collect();
        let had_cached_catalog = !existing.is_empty();

        let candidates = discover_all_launchpad_candidates(&extra_specs);
        let mut built: Vec<LaunchpadApp> = Vec::with_capacity(candidates.len());

        for cand in candidates {
            let (name, spec, require_embedded_icon) = match &cand {
                DiscoveredCandidate::AppsFolder { name, spec } => (name.clone(), spec.clone(), false),
                DiscoveredCandidate::Shortcut { name, lnk_path, .. } => (name.clone(), lnk_path.clone(), false),
                DiscoveredCandidate::StandaloneExe { exe_path, hint_name } => (
                    hint_name
                        .clone()
                        .unwrap_or_else(|| standalone_exe_display_name(exe_path, None)),
                    exe_path.clone(),
                    true,
                ),
            };
            let key = spec.to_ascii_lowercase();
            // Never reload an icon that was already cached in memory / disk.
            let icon = if let Some(Some(cached_img)) = existing.get(&key) {
                Some(cached_img.clone())
            } else {
                extract_candidate_icon(&cand)
            };
            if require_embedded_icon && icon.is_none() {
                continue;
            }
            built.push(LaunchpadApp { name, spec, icon });
        }

        built.sort_by_key(|a| a.name.to_ascii_lowercase());
        built.dedup_by(|a, b| normalize_name_key(&a.name) == normalize_name_key(&b.name));

        let changed = {
            let mut cat = launchpad_catalog().lock().unwrap_or_else(|e| e.into_inner());
            if *cat != built {
                *cat = built.clone();
                true
            } else {
                false
            }
        };

        if changed || !had_cached_catalog {
            save_launchpad_cache_to_disk(&built);
        }
        LAUNCHPAD_BUILT_ONCE.store(true, Ordering::Release);
        LAUNCHPAD_LOADING.store(false, Ordering::Release);
        if changed {
            notify();
        }
    });
    if ok.is_err() {
        LAUNCHPAD_LOADING.store(false, Ordering::Release);
    }
}

/// Legacy entry point kept for callers; delegates to the one-time builder so icons are never reloaded repeatedly.
#[allow(dead_code)]
pub fn refresh_launchpad_async(notify_hwnd: HWND) {
    build_launchpad_once_async(notify_hwnd, Vec::new());
}

static NOTIFY_ICON_CACHE: OnceLock<Mutex<HashMap<String, Option<Image>>>> = OnceLock::new();

fn notify_icon_cache() -> &'static Mutex<HashMap<String, Option<Image>>> {
    NOTIFY_ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn match_app_icon_by_terms(terms: &[String]) -> Option<Image> {
    hydrate_launchpad_from_disk_once();
    {
        let cat = launchpad_catalog().lock().unwrap_or_else(|e| e.into_inner());
        for term in terms {
            if let Some(img) = cat
                .iter()
                .find(|a| a.icon.is_some() && normalize_name_key(&a.name) == *term)
                .and_then(|a| a.icon.clone())
            {
                return Some(img);
            }
        }
        for term in terms {
            if term.len() < 3 {
                continue;
            }
            if let Some(img) = cat
                .iter()
                .find(|a| {
                    a.icon.is_some()
                        && (normalize_name_key(&a.name).contains(term.as_str())
                            || a.spec.to_ascii_lowercase().contains(term.as_str()))
                })
                .and_then(|a| a.icon.clone())
            {
                return Some(img);
            }
        }
    }

    // Fallback when Launchpad catalog hasn't been populated yet: query shell:AppsFolder directly.
    let mut seen_exes = HashSet::new();
    let mut seen_names = HashSet::new();
    let candidates = enumerate_apps_folder_with_seen(&mut seen_exes, &mut seen_names);
    for term in terms {
        if let Some(spec) = candidates.iter().find_map(|c| match c {
            DiscoveredCandidate::AppsFolder { name, spec }
                if normalize_name_key(name) == *term
                    || (term.len() >= 3
                        && (normalize_name_key(name).contains(term.as_str())
                            || spec.to_ascii_lowercase().contains(term.as_str()))) =>
            {
                Some(spec.as_str())
            }
            _ => None,
        }) {
            if let Some(img) = shell_parsing_icon(spec, 64) {
                return Some(normalize_icon_bounds(img, 48));
            }
        }
    }
    None
}

/// Lazily resolve and cache the real Windows application icon (`Image`) for a
/// notification sender `(app_id, app_name)` shown in Advanced Settings › Notifications.
pub fn resolve_notification_app_icon(app_id: &str, app_name: &str) -> Option<Image> {
    let key = format!("{}|{}", app_id.trim().to_ascii_lowercase(), app_name.trim().to_ascii_lowercase());
    if let Some(hit) = notify_icon_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return hit.clone();
    }

    let mut resolved: Option<Image> = None;

    // 1. Direct AUMID / Shell parsing name (Store / UWP / registered Win32 apps).
    let trimmed_id = app_id.trim();
    if !trimmed_id.is_empty() && !trimmed_id.starts_with("toast:") {
        let parsing = if trimmed_id.len() > 6 && trimmed_id[..6].eq_ignore_ascii_case("shell:") {
            trimmed_id.to_string()
        } else {
            format!("shell:AppsFolder\\{trimmed_id}")
        };
        if let Some(img) = shell_parsing_icon(&parsing, 64) {
            resolved = Some(normalize_icon_bounds(img, 48));
        } else if Path::new(trimmed_id).is_file() {
            resolved = extract_app_icon(HWND::default(), Some(trimmed_id), Some(trimmed_id))
                .map(|img| normalize_icon_bounds(img, 48));
        }
    }

    // 2. Match against Launchpad catalog & shell:AppsFolder by app name / id tokens.
    if resolved.is_none() {
        let mut terms: Vec<String> = Vec::new();
        let norm_name = normalize_name_key(app_name);
        if !norm_name.is_empty() {
            terms.push(norm_name.clone());
        }
        // Strip common suffixes like "web", "desktop", "app" (e.g. "WhatsApp Web" -> "whatsapp").
        for suffix in ["web", "desktop", "app", "beta", "canary", "ptb"] {
            if let Some(stripped) = norm_name.strip_suffix(suffix) {
                if stripped.len() >= 3 && !terms.iter().any(|t| t == stripped) {
                    terms.push(stripped.to_string());
                }
            }
        }
        if let Some(rest) = trimmed_id.strip_prefix("toast:") {
            let norm_toast = normalize_name_key(rest);
            if !norm_toast.is_empty() && !terms.iter().any(|t| t == &norm_toast) {
                terms.push(norm_toast);
            }
        } else if !trimmed_id.is_empty() {
            let low = trimmed_id.to_ascii_lowercase();
            if !terms.iter().any(|t| t == &low) {
                terms.push(low);
            }
        }
        resolved = match_app_icon_by_terms(&terms);
    }

    // 3. Web notification fallback: if a site/PWA wasn't matched as an installed app,
    // use the installed browser icon rather than a letter placeholder.
    if resolved.is_none() {
        let low = format!("{} {}", app_id.to_ascii_lowercase(), app_name.to_ascii_lowercase());
        if low.contains("web") || low.contains(".com") || low.contains("http") || low.contains("chrome") || low.contains("edge") {
            let browsers = [
                "googlechrome".to_string(),
                "microsoftedge".to_string(),
                "brave".to_string(),
                "firefox".to_string(),
                "opera".to_string(),
                "vivaldi".to_string(),
            ];
            resolved = match_app_icon_by_terms(&browsers);
        }
    }

    notify_icon_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, resolved.clone());
    resolved
}
