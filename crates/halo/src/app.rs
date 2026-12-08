//! The app: owns the island window, state, renderer and services; routes
//! window messages, service events and page commands.

use crate::activities::{self, Mode};
use crate::clock;
use crate::commands::{BeamCmd, Command, MediaCmd, NotifyCmd, HaloCmd, PairCmd, PhoneCmd, UsageCmd};
use crate::events::{AppEvent, AppleMusicStatus, EventSink, HaloEvent, SendHwnd, WM_APP_APPBAR, WM_APP_DOCK_CLICK, WM_APP_DOCK_WIN_KEY, WM_APP_EVENT, WM_APP_FRAME, WM_APP_TRAY};
use crate::gfx::{px_rect, px_union, scale_about, union_rect, Canvas, Gfx, HitMask};
use crate::icons::Icon;
use crate::island::{Geom, Island, SHOULDER};
use crate::face;
use crate::pages::{self, PageKind};
use crate::paths;
use crate::pill;
use crate::services::notifications::NotifyEvent;
use crate::services::{self, Services};
use crate::settings_host::{self, SettingsWindow};
use crate::settings_window::Section;
use crate::state::{
    AppState, BeamState, FpsAccess, HudKind, InlineAction, Locate, LyricsState, LyricsStatus, Notice, NoticeAction, NotifyAccess, HaloLink, PairedPhone, PhoneAsk,
    PhoneDrop, PhoneTransfer, PhoneView, PrayerState,
};
use crate::tray::{self, Tray};
use crate::ui::{wid, CursorKind, Hit, Input, KeyInput, MouseButton, Ui};
use crate::window::{self, FrameClock, FrameTick, MonitorInfo};
use crate::{dragdrop, selftest, shell};
use halo_core::spot;
use halo_core::addons::Status as AddonStatus;
use halo_core::frametime::{ambient_divisor, MotionStats};
use halo_core::geom::{palette, Color, Point, Rect};
use halo_core::halo_account;
use halo_core::pairdrop::{MeetEvent, PeerEvent};
use halo_core::phonedrop::{Event as PhoneEvent, QrMatrix};
use halo_core::prayer::{Due, PlaceList, Prayer, PrayerMoment};
use halo_core::mascot::Pose;
use halo_core::settings::{IdleStyle, NotchTheme, PrayerSound, Settings};
use halo_core::settings::MonitorChoice;
use halo_core::store::{load_json, save_json_atomic, LoadOutcome, Store};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use windows::core::{w, Result};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::{GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEKEYBOARD};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Not exported by windows-rs 0.58's WindowsAndMessaging module.
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The full-screen slide (mockups/halo-3mode-demo.html: 0.6 s each way).
const FS_SLIDE: f64 = 0.6;
const TIMER_HOVER: usize = 1;
const TIMER_COLLAPSE: usize = 2;
const TIMER_WAKE: usize = 3;
const TIMER_SAVE: usize = 4;
const TIMER_MINUTE: usize = 6;
pub const TIMER_SELFTEST: usize = 7;
const TIMER_TRAY: usize = 8;
const TIMER_RAISE: usize = 9;
/// Show over games: the readout's peek ends.
const TIMER_PEEK: usize = 10;
/// The next read of the update file (`crate::updates`).
const TIMER_UPDATE: usize = 11;
/// Halo's drink water reminder (`app_halo`), only while it's switched on.
pub(crate) const TIMER_WATER: usize = 12;
/// One-shot dock hover dwell before opening live DWM window preview (260 ms).
const TIMER_DOCK_PREVIEW_OPEN: usize = 13;
/// One-shot grace timer after mouse leaves dock/preview so cursor can cross gap (240 ms).
const TIMER_DOCK_PREVIEW_CLOSE: usize = 14;
/// One-shot auto-dismiss timer for the Screenshot Preview Pop-up (8 s, paused on hover).
const TIMER_SCREENSHOT_DISMISS: usize = 15;
/// Live throughput tick (2 s) for the Network desktop widget; runs ONLY while
/// a "network" widget is active and the user is at the PC (not locked/display off/battery saver).
const TIMER_WIDGET_NET: usize = 16;
/// Global cursor gaze tick (66 ms) for idle eyes; runs ONLY while idle eyes
/// are visible and the user is at the PC, and redraws only when gaze changes.
const TIMER_EYE_GAZE: usize = 17;
/// Live 1 s tick for desktop widgets that display seconds (analog clock, wide Swiss clock,
/// active Focus timer, playing media scrubber); runs ONLY while placed & user is present.
const TIMER_WIDGET_SEC: usize = 18;
/// Polls LBUTTON + cursor bounds ONLY while an elevated `WM_DROPFILES` drag hovers the island.
const TIMER_DRAG_HOVER: usize = 19;
/// ~12.5 FPS (80 ms) timer for animated desktop widgets (weather icons / playing live lyrics).
/// Keeps the main VSYNC loop asleep at 0% CPU between ticks; paused on lock/display-off/battery saver.
const TIMER_WIDGET_ANIM: usize = 20;
const EYE_GAZE_MS: u32 = 66;
const DOCK_PREVIEW_OPEN_MS: u32 = 180;
const DOCK_PREVIEW_SWITCH_MS: u32 = 85;
const DOCK_PREVIEW_CLOSE_MS: u32 = 240;
const SCREENSHOT_DISMISS_MS: u32 = 8_000;
const SCREENSHOT_LEAVE_MS: u32 = 3_500;
/// Show over games: how long the readout shows over a game, the least time
/// between two peeks for a frame-rate drop, and Alt+Shift+F's id.
const PEEK_S: f64 = 5.0;
const DROP_PEEK_EVERY_S: f64 = 30.0;
const HOTKEY_PEEK: i32 = 1;
/// Alt+Shift+S pauses and resumes the Script page's reading from any app.
const HOTKEY_SCRIPT: i32 = 2;
/// Record pressed: how long the Record page says "Opening the recorder"
/// without word from it (a cold start of the recorder takes a few seconds).
const REC_OPENING_S: f64 = 15.0;
/// How long the Record page shows why a recording didn't start.
const REC_ERROR_S: f64 = 8.0;
/// Raises that follow a new foreground window, and their spacing.
const RAISE_REPEATS: u8 = 4;
const RAISE_INTERVAL_MS: u32 = 500;

const WM_CAPTURECHANGED_: u32 = 0x0215;
const WM_WTSSESSION_CHANGE_: u32 = 0x02B1;
const WTS_SESSION_LOCK_: usize = 7;
const WTS_SESSION_UNLOCK_: usize = 8;

/// Phone drop closes itself after this long without a request from a phone.
const PHONE_IDLE_S: f64 = 600.0;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Posted messages that arrived while the app was borrowed (a nested
    /// message loop ran inside a handler). Replayed when the borrow ends.
    static MISSED: RefCell<Vec<(u32, WPARAM, LPARAM)>> = const { RefCell::new(Vec::new()) };
    /// A WM_APP_FRAME was swallowed: re-arm the frame clock.
    static FRAME_MISSED: Cell<bool> = const { Cell::new(false) };
}

/// Modal work that must run without the App borrowed (it pumps messages).
pub enum Deferred {
    DragOut(Vec<String>),
    Menu(POINT),
    /// Right-click context menu on the bottom dock (`(screen_pt, tucked, target)`).
    DockMenu(POINT, bool, crate::dock::DockMenuTarget),
    /// The header's "…": the tabs that didn't fit, at the pointer.
    TabMenu(Vec<PageKind>),
    /// Destroy the floating Screenshot Preview Pop-up outside its own `wndproc`
    /// so `DestroyWindow` never re-enters `with_app` while borrowed.
    CloseScreenshotPopup,
}

static CRASH_RESTART_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CRASH_RESTARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn crash_restart(code: &str, addr: &str) {
    use std::sync::atomic::Ordering;
    if !CRASH_RESTART_ON.load(Ordering::Relaxed) || CRASH_RESTARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    services::report::record_crash(code, addr);
    services::report::restart_after_crash();
}

unsafe extern "system" fn crash_filter(info: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let (code, addr) = if let Some(rec) = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
        let c = format!("{:#x}", rec.ExceptionCode.0);
        let a = format!("{:p}", rec.ExceptionAddress);
        perror!("native crash: code {c} at {a}");
        (c, a)
    } else {
        ("unknown".into(), String::new())
    };
    crash_restart(&code, &addr);
    1 // EXCEPTION_EXECUTE_HANDLER: end the process now
}

pub fn main_entry() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == services::report::WAIT_RESTART_ARG) {
        if let Some(pid) = args.get(i + 1).and_then(|s| s.parse::<u32>().ok()) {
            services::report::wait_for_pid_exit(pid);
        }
    }
    // Show over games' one-time OK runs this exe elevated, just for this.
    if let Some(i) = args.iter().position(|a| a == services::frames::ALLOW_ARG) {
        return services::frames::allow_main(args.get(i + 1).map_or("", String::as_str));
    }
    let selftest_dir = args.iter().position(|a| a == "--selftest").map(|i| args.get(i + 1).cloned().unwrap_or_else(|| "selftest-out".into()));
    if let Some(dir) = &selftest_dir {
        let home = std::path::Path::new(dir).join("home");
        let _ = std::fs::remove_dir_all(&home);
        std::env::set_var("HALO_HOME", &home);
    }
    crate::plog::init(paths::log_path());
    pinfo!("Halo {} starting (args: {:?})", env!("CARGO_PKG_VERSION"), &args[1..]);
    let is_selftest = selftest_dir.is_some();
    CRASH_RESTART_ON.store(!is_selftest, std::sync::atomic::Ordering::Relaxed);
    std::panic::set_hook(Box::new(move |info| {
        perror!("panic: {info}");
        let loc = info.location().map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        crash_restart("panic", &loc);
    }));
    // Native crashes (access violation in a driver or dxgi.dll) bypass the panic hook.
    unsafe {
        SetUnhandledExceptionFilter(Some(crash_filter));
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // Single instance (the self-test may run next to a normal instance).
    let mutex_name = if selftest_dir.is_some() { w!("Local\\Halo.Island.SelfTest") } else { w!("Local\\Halo.Island") };
    let _mutex = unsafe { CreateMutexW(None, true, mutex_name) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        pinfo!("another instance is running; exiting");
        return 0;
    }
    if let Err(e) = unsafe { OleInitialize(None) } {
        perror!("OleInitialize failed: {e}");
        return 2;
    }
    if crate::autostart::packaged() {
        pinfo!("running as the Microsoft Store package");
    } else if selftest_dir.is_none() {
        crate::autostart::heal_on_start();
    }
    // Install on next start: the new version's Setup, downloaded and checked
    // earlier, runs now, before any window, and opens the new version.
    if crate::updates::FEED_ON && selftest_dir.is_none() && !crate::autostart::packaged() && crate::updates::pending_install() {
        unsafe { OleUninitialize() };
        return 0;
    }
    let code = match run(selftest_dir) {
        Ok(code) => code,
        Err(e) => {
            perror!("fatal: {e}");
            3
        }
    };
    unsafe { OleUninitialize() };
    pinfo!("Halo exiting with code {code}");
    code
}

fn run(selftest_dir: Option<String>) -> Result<i32> {
    window::register_classes(island_wndproc, helper_wndproc)?;
    if let Err(e) = settings_host::register(settings_wndproc) {
        pwarn!("settings window: class not registered ({e})");
    }
    if let Err(e) = crate::dock::register(dock_wndproc) {
        pwarn!("dock window: class not registered ({e})");
    }
    if let Err(e) = crate::dock::register_stack(dock_stack_wndproc) {
        pwarn!("dock stack window: class not registered ({e})");
    }
    if let Err(e) = crate::dock::register_flyout(dock_flyout_wndproc) {
        pwarn!("dock flyout window: class not registered ({e})");
    }
    if let Err(e) = crate::dock::register_launchpad(dock_launchpad_wndproc) {
        pwarn!("dock launchpad window: class not registered ({e})");
    }
    if let Err(e) = crate::dock_widgets::register_widgets(dock_widgets_wndproc) {
        pwarn!("dock widgets window: class not registered ({e})");
    }
    if let Err(e) = crate::dock_genie::register() {
        pwarn!("dock genie window: class not registered ({e})");
    }
    if let Err(e) = crate::dock_preview::register(dock_preview_wndproc) {
        pwarn!("dock preview window: class not registered ({e})");
    }
    if let Err(e) = crate::screenshot_popup::register(screenshot_popup_wndproc) {
        pwarn!("screenshot popup window: class not registered ({e})");
    }
    let hwnd = window::create_island_window()?;
    let helper = window::create_helper_window()?;
    pinfo!("windows created");

    let (raw_settings, s_out): (Settings, _) = load_json(&paths::settings_path());
    if let Some(m) = s_out.message() {
        pwarn!("settings: {m}");
    }
    // A license from the license server that still checks out here: Pro.
    let mut raw_settings = raw_settings;
    services::license::carry_over();
    let license = services::license::status(false);
    raw_settings.licensed = license.is_ok();
    let settings = raw_settings.clone().sanitized();
    // Write new files, and write migrated / clamped values back so a
    // migration (e.g. the v2 hover delay) happens once and sticks.
    if s_out == LoadOutcome::Missing || (settings != raw_settings && s_out.writable()) {
        if let Err(e) = save_json_atomic(&paths::settings_path(), &settings) {
            pwarn!("saving settings failed: {e}");
        } else if s_out != LoadOutcome::Missing {
            pinfo!("settings: wrote back migrated / out-of-range values (v{})", settings.settings_version);
        }
    }
    let (store, d_out): (Store, _) = load_json(&paths::store_path());
    if let Some(m) = d_out.message() {
        pwarn!("data: {m}");
    }

    let (tx, rx) = mpsc::channel();
    let sink = EventSink::new(tx, SendHwnd::new(hwnd));
    let is_selftest = selftest_dir.is_some();
    let mut app = App::new(hwnd, helper, sink, rx, settings, store, selftest_dir, s_out.writable(), d_out.writable())?;
    app.st.ui.license = Some(license);
    app.st.ui.license_device = services::license::device();
    APP.with(|c| *c.borrow_mut() = Some(app));
    with_app(|app| app.start());
    // Auto-open Quick Setup once on first run for brand-new users (skipped when
    // HALO_HOME isolates a smoke or weight run).
    if s_out == LoadOutcome::Missing && !is_selftest && !paths::has_home_override() {
        with_app(|app| {
            let mut deferred = Vec::new();
            app.open_settings_window(Some(crate::settings_window::Section::QuickSetup), &mut deferred);
        });
    }
    pinfo!("started; entering message loop");

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let code = APP.with(|c| c.borrow_mut().take().map(|mut a| a.shutdown()).unwrap_or(0));
    crate::gfx::release_thread_factory();
    Ok(code)
}

/// Run `f` with the app if it isn't already borrowed (re-entrancy safe).
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let (r, hwnd) = APP.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => match g.as_mut() {
            Some(app) => {
                let r = f(app);
                if FRAME_MISSED.with(|m| m.replace(false)) {
                    app.clock.frame_handled();
                    app.request_frame();
                }
                (Some(r), Some(app.hwnd))
            }
            None => (None, None),
        },
        Err(_) => (None, None),
    });
    // Re-post messages a nested loop swallowed while we were borrowed.
    if let Some(hwnd) = hwnd {
        let missed = MISSED.with(|m| std::mem::take(&mut *m.borrow_mut()));
        for (msg, wp, lp) in missed {
            unsafe {
                let _ = PostMessageW(hwnd, msg, wp, lp);
            }
        }
    }
    r
}

thread_local! {
    /// Recorder messages that came while the app was busy (re-entered): the
    /// next `WM_APP_EVENT` hands them over.
    static REC_MISSED: RefCell<Vec<(halo_core::recorder::Message, isize)>> = const { RefCell::new(Vec::new()) };
}

/// A message from Halo Island Recorder (`halo_core::recorder`), read while
/// it waits in `SendMessageTimeout`: true tells it the island shows the
/// recording (or its Record page), so it keeps its own bar and controls
/// hidden; false, that it should show them.
unsafe fn recorder_message(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> bool {
    use halo_core::recorder::{parse_message, COPYDATA_ID, MESSAGE_MAX};
    let Some(cds) = (lp.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT).as_ref() else { return false };
    let len = cds.cbData as usize;
    if cds.dwData != COPYDATA_ID || cds.lpData.is_null() || len > MESSAGE_MAX {
        return false;
    }
    // The bytes are the sender's only until this returns: read them now.
    let Some(m) = parse_message(std::slice::from_raw_parts(cds.lpData as *const u8, len)) else { return false };
    let sender = wp.0 as isize;
    match with_app(|app| app.on_recorder_message(m.clone(), sender)) {
        Some(taken) => taken,
        None => {
            REC_MISSED.with(|q| q.borrow_mut().push((m, sender)));
            let _ = PostMessageW(hwnd, WM_APP_EVENT, WPARAM(0), LPARAM(0));
            false
        }
    }
}

/// Remember a message that couldn't be handled because the app was borrowed.
fn note_missed(msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    match msg {
        WM_APP_FRAME => {
            FRAME_MISSED.with(|f| f.set(true));
            true
        }
        WM_APP_EVENT | WM_MOUSELEAVE | WM_TIMER | WM_LBUTTONUP | WM_APP_TRAY | WM_APP_APPBAR | WM_APP_DOCK_CLICK | WM_APP_DOCK_WIN_KEY => {
            MISSED.with(|m| {
                let mut v = m.borrow_mut();
                if v.len() < 64 && !(msg != WM_TIMER && v.iter().any(|x| x.0 == msg && x.1 == wp)) {
                    v.push((msg, wp, lp));
                }
            });
            true
        }
        _ => false,
    }
}

unsafe extern "system" fn island_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA {
        return LRESULT(recorder_message(hwnd, wp, lp) as isize);
    }
    let mut deferred = Vec::new();
    let res = with_app(|app| app.handle_island(msg, wp, lp, &mut deferred));
    for d in deferred {
        run_deferred(d);
    }
    match res {
        Some(Some(r)) => r,
        Some(None) => DefWindowProcW(hwnd, msg, wp, lp),
        None if note_missed(msg, wp, lp) => LRESULT(0),
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn helper_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut deferred = Vec::new();
    let res = with_app(|app| app.handle_helper(msg, wp, lp, &mut deferred));
    for d in deferred {
        run_deferred(d);
    }
    match res {
        Some(Some(r)) => r,
        Some(None) => DefWindowProcW(hwnd, msg, wp, lp),
        // Helper messages are re-posted to the island window, which forwards
        // tray/appbar ids back to the helper handler.
        None if matches!(msg, WM_APP_TRAY | WM_APP_APPBAR | WM_APP_DOCK_CLICK | WM_APP_DOCK_WIN_KEY) => {
            let _ = note_missed(msg, wp, lp);
            LRESULT(0)
        }
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The Settings window's messages (`settings_window`).
unsafe extern "system" fn settings_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut deferred = Vec::new();
    let res = with_app(|app| app.handle_settings_window(hwnd, msg, wp, lp, &mut deferred));
    for d in deferred {
        run_deferred(d);
    }
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The bottom dock window's messages (`dock`).
unsafe extern "system" fn dock_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut deferred = Vec::new();
    let res = with_app(|app| app.handle_dock_window(hwnd, msg, wp, lp, &mut deferred));
    for d in deferred {
        run_deferred(d);
    }
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

static WIN_KEY_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WIN_KEY_COMBO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WIN_KEY_PASSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WIN_KEY_VK: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
static WIN_KEY_SCAN: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
static WIN_KEY_HELPER: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

struct DockWinKeyHook {
    tid: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for DockWinKeyHook {
    fn drop(&mut self) {
        if self.tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(self.tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Low-level keyboard hook active only while the Dock is enabled (on its own idle
/// `GetMessageW` thread so main-thread D3D/glass work never triggers `LowLevelHooksTimeout`).
///
/// Uses deferred Win-down: swallows `VK_LWIN`/`VK_RWIN` on `WM_KEYDOWN` so Windows 11
/// `win32k`/`StartMenuExperienceHost` never arms or opens the Start Menu on a solo press
/// (which toggles Halo Launchpad on release), while replaying `[Win down, key down]`
/// atomically for every `Win+<key>` shortcut (`Win+E`, `Win+D`, `Win+Tab`, `Win+Shift+S`,
/// `Win+Arrows`, etc.) and calling `LockWorkStation()` directly for `Win+L`.
unsafe extern "system" fn dock_ll_key_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    #[link(name = "user32")]
    extern "system" {
        fn LockWorkStation() -> i32;
    }
    use std::sync::atomic::Ordering;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_EXTENDEDKEY, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU,
        VK_RWIN, VK_SHIFT,
    };
    if code >= 0 {
        let kb = *(lp.0 as *const KBDLLHOOKSTRUCT);
        // Ignore our own synthetic keystrokes (Spaces chords or replayed Win+<key> down).
        if kb.dwExtraInfo != crate::shell::HALO_SYNTH_EXTRA && (kb.flags.0 & LLKHF_INJECTED.0) == 0 {
            let vk = kb.vkCode as u16;
            let msg = wp.0 as u32;
            let is_win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if is_win && is_down {
                if !WIN_KEY_DOWN.swap(true, Ordering::SeqCst) {
                    WIN_KEY_VK.store(vk, Ordering::SeqCst);
                    WIN_KEY_SCAN.store(kb.scanCode as u16, Ordering::SeqCst);
                    let mods_held = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0
                        || GetAsyncKeyState(VK_MENU.0 as i32) < 0
                        || GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;
                    if mods_held {
                        // Chord like Ctrl+Win+Left/D/F4 started with another modifier first: pass through.
                        WIN_KEY_COMBO.store(true, Ordering::SeqCst);
                        WIN_KEY_PASSED.store(true, Ordering::SeqCst);
                    } else {
                        WIN_KEY_COMBO.store(false, Ordering::SeqCst);
                        WIN_KEY_PASSED.store(false, Ordering::SeqCst);
                        return LRESULT(1);
                    }
                } else if !WIN_KEY_PASSED.load(Ordering::SeqCst) {
                    // Swallow auto-repeats while waiting to see if user taps solo Win or presses a combo key.
                    return LRESULT(1);
                }
            } else if is_win && is_up {
                let was_down = WIN_KEY_DOWN.swap(false, Ordering::SeqCst);
                let was_combo = WIN_KEY_COMBO.swap(false, Ordering::SeqCst);
                let was_passed = WIN_KEY_PASSED.swap(false, Ordering::SeqCst);
                if was_down && !was_combo && !was_passed {
                    let raw = WIN_KEY_HELPER.load(Ordering::Relaxed);
                    if raw != 0 {
                        let _ = PostMessageW(HWND(raw as *mut _), WM_APP_DOCK_WIN_KEY, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(1);
                }
                if !was_passed {
                    return LRESULT(1);
                }
            } else if is_down && WIN_KEY_DOWN.load(Ordering::SeqCst) {
                WIN_KEY_COMBO.store(true, Ordering::SeqCst);
                if !WIN_KEY_PASSED.load(Ordering::SeqCst) {
                    let mods_held = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0
                        || GetAsyncKeyState(VK_MENU.0 as i32) < 0
                        || GetAsyncKeyState(VK_SHIFT.0 as i32) < 0;
                    if vk == 0x4C && !mods_held {
                        // Win+L is handled in kernel raw input (ignores SendInput); lock directly.
                        let _ = LockWorkStation();
                        return LRESULT(1);
                    }
                    WIN_KEY_PASSED.store(true, Ordering::SeqCst);
                    let win_vk = WIN_KEY_VK.load(Ordering::SeqCst);
                    let win_scan = WIN_KEY_SCAN.load(Ordering::SeqCst);
                    let mk = |key: u16, scan: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: VIRTUAL_KEY(key),
                                wScan: scan,
                                dwFlags: flags,
                                time: 0,
                                dwExtraInfo: crate::shell::HALO_SYNTH_EXTRA,
                            },
                        },
                    };
                    let key_flags = if (kb.flags.0 & LLKHF_EXTENDED.0) != 0 {
                        KEYEVENTF_EXTENDEDKEY
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    };
                    let inputs = [
                        mk(win_vk, win_scan, KEYEVENTF_EXTENDEDKEY),
                        mk(vk, kb.scanCode as u16, key_flags),
                    ];
                    let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Low-level global mouse hook procedure to detect clicks outside dock popovers.
/// Active only while a dock popover (Control Center flyout, stack, or launchpad) is open.
unsafe extern "system" fn dock_ll_mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wp.0 as u32;
        if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN) {
            let info = *(lp.0 as *const MSLLHOOKSTRUCT);
            let pt = info.pt;
            let outside = with_app(|app| {
                if app.has_dock_popover_open() && !app.is_screen_point_in_dock_or_popovers(pt) {
                    Some(app.helper)
                } else {
                    None
                }
            });
            if let Some(Some(helper_hwnd)) = outside {
                let _ = PostMessageW(helper_hwnd, WM_APP_DOCK_CLICK, WPARAM(0), LPARAM(((pt.y as isize) << 16) | (pt.x as u16 as isize)));
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// The bottom dock's transient Downloads stack popover messages (`dock`).
unsafe extern "system" fn dock_stack_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let res = with_app(|app| app.handle_dock_stack_window(hwnd, msg, wp, lp));
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The bottom dock's transient System Tray Control Center popover messages (`dock`).
unsafe extern "system" fn dock_flyout_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let res = with_app(|app| app.handle_dock_flyout_window(hwnd, msg, wp, lp));
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The bottom dock's transient Launchpad overlay messages (`dock`).
unsafe extern "system" fn dock_launchpad_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut deferred = Vec::new();
    let res = with_app(|app| app.handle_dock_launchpad_window(hwnd, msg, wp, lp, &mut deferred));
    for d in deferred {
        run_deferred(d);
    }
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The bottom dock's transient live DWM window preview messages (`dock_preview`).
unsafe extern "system" fn dock_preview_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let res = with_app(|app| app.handle_dock_preview_window(hwnd, msg, wp, lp));
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The floating Screenshot Preview Pop-up messages (`screenshot_popup`).
unsafe extern "system" fn screenshot_popup_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut deferred = Vec::new();
    let res = with_app(|app| app.handle_screenshot_popup_window(hwnd, msg, wp, lp, &mut deferred));
    for d in deferred {
        run_deferred(d);
    }
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The desktop widgets messages (`dock_widgets`).
unsafe extern "system" fn dock_widgets_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut deferred = Vec::new();
    let res = with_app(|app| app.handle_dock_widgets_window(hwnd, msg, wp, lp, &mut deferred));
    for d in deferred {
        run_deferred(d);
    }
    match res {
        Some(Some(r)) => r,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn run_deferred(d: Deferred) {
    match d {
        Deferred::DragOut(paths) => {
            with_app(|app| app.release_mouse());
            if let Err(e) = dragdrop::drag_out(&paths) {
                pwarn!("drag out failed: {e}");
            }
            with_app(|app| app.request_frame());
        }
        Deferred::Menu(pt) => {
            let Some((helper, items)) = with_app(|app| {
                // Right-clicked on the open island (the tray's menu leaves it as it is).
                app.menu_open = app.expanded && app.hovering;
                (app.helper, tray::menu_items(&app.st.settings, app.st.pinned, crate::services::recorder::installed(), crate::updates::menu_line(&app.st, app.updater.is_some())))
            }) else {
                return;
            };
            let cmd = tray::show_menu(helper, pt, &items);
            with_app(|app| {
                app.menu_closed();
                if let Some(cmd) = cmd {
                    app.on_menu(cmd);
                }
            });
        }
        Deferred::DockMenu(pt, tucked, target) => {
            let Some(helper) = with_app(|app| app.helper) else { return };
            let cmd = crate::dock::show_menu(helper, pt, tucked, &target);
            if let Some(cmd) = cmd {
                let mut deferred = Vec::new();
                with_app(|app| app.on_dock_menu(cmd, &mut deferred));
                for d in deferred {
                    run_deferred(d);
                }
            }
        }
        Deferred::TabMenu(tabs) => {
            let Some(helper) = with_app(|app| {
                app.menu_open = true;
                app.helper
            }) else {
                return;
            };
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let names: Vec<&str> = tabs.iter().map(|p| p.title()).collect();
            let picked = tray::pick(helper, pt, &names);
            with_app(|app| {
                app.menu_closed();
                if let Some(p) = picked.and_then(|i| tabs.get(i)) {
                    app.set_page(*p);
                    app.request_frame();
                }
            });
        }
        Deferred::CloseScreenshotPopup => {
            with_app(|app| app.close_screenshot_popup());
        }
    }
}

pub struct App {
    hwnd: HWND,
    helper: HWND,
    gfx: Gfx,
    pub st: AppState,
    island: Island,
    mode: Mode,
    input: Input,
    hits: Vec<Hit>,
    hovering: bool,
    expanded: bool,
    drag_hover: bool,
    /// True when Halo runs elevated and uses `WM_DROPFILES` instead of OLE `RegisterDragDrop`
    /// (Windows UIPI blocks OLE drops from medium-integrity Explorer into elevated windows).
    elevated_drop: bool,
    drag_hover_armed: bool,
    text_focus: bool,
    prev_foreground: HWND,
    monitor: MonitorInfo,
    /// The Settings window, while it is open.
    settings_win: Option<SettingsWindow>,
    /// Floating bottom dock shelf, alive only while `Settings::dock_enabled` is true.
    dock: Option<crate::dock::Dock>,
    /// Running-apps WinEvent watcher, alive only while the bottom dock is enabled.
    dock_apps: Option<services::dock_apps::DockAppsWatcher>,
    /// Transient Downloads stack popover, alive only while open.
    dock_stack: Option<crate::dock::DockStack>,
    /// Transient System Tray Control Center flyout, alive only while open.
    dock_flyout: Option<crate::dock::DockControlCenter>,
    /// Transient Launchpad searchable AppsFolder overlay, alive only while open.
    dock_launchpad: Option<crate::dock::DockLaunchpad>,
    /// Desktop 2x2 Liquid Glass widgets pinned to wallpaper.
    dock_widgets: Option<crate::dock_widgets::DockWidgets>,
    /// Transient 72-slice Genie overlay, alive only during a ~340 ms minimize/restore.
    dock_genie: Option<crate::dock_genie::DockGenie>,
    /// Deferred `DockAppsChanged` refresh held while `dock_genie` is animating so `EnumWindows` never stalls frames.
    dock_apps_deferred: bool,
    /// Transient live DWM window hover preview popover, alive only while hovering a running app.
    dock_preview: Option<crate::dock_preview::DockPreview>,
    /// App key waiting on `TIMER_DOCK_PREVIEW_OPEN`.
    dock_preview_pending: Option<String>,
    /// Transient floating Screenshot Preview Pop-up, alive for ~8 s after a clipboard image capture.
    screenshot_popup: Option<crate::screenshot_popup::ScreenshotPopup>,
    /// Last Windows clipboard sequence number shown in `screenshot_popup` (avoids duplicates).
    last_clip_image_seq: u32,
    /// Lower-cased paths already imported from the Shelf folder during this session
    /// (prevents manually removed items from reappearing until folder change or restart).
    shelf_folder_seen: HashSet<String>,
    /// Clipboard image arrived while `fullscreen_hidden` (e.g. `ScreenClippingHost` still closing); flush on exit.
    pending_clip_image: bool,
    /// Global low-level mouse hook, active ONLY while transient dock popovers (Flyout/Stack/Launchpad) are open.
    dock_click_hook: Option<HHOOK>,
    dock_win_key_hook: Option<DockWinKeyHook>,
    /// Original `WINDOWPLACEMENT`s of windows safely maximized on dock startup so they restore on disable/exit.
    dock_saved_placements: Vec<(HWND, WINDOWPLACEMENT)>,
    /// True when the island was expanded by clicking an item on the dock and the pointer hasn't hovered the island yet.
    dock_expanded: bool,
    wifi_connected: Option<bool>,
    wifi_ssid: String,
    wifi_internet: Option<bool>,
    wifi_signal: Option<u8>,
    wifi_security: String,
    bt_name: String,
    bt_battery: Option<u8>,
    /// All connected Bluetooth devices reporting battery `(name, percent, kind)`.
    bt_batteries: Vec<(String, u8, u8)>,
    bt_battery_busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    clock: FrameClock,
    sink: EventSink,
    rx: Receiver<AppEvent>,
    services: Option<Services>,
    /// The Glass theme's screen copy, light/dark choice and glass.
    glass: crate::glass::Glass,
    /// Prayer times' adzan, while it plays.
    adzan: services::adzan::AdzanPlayer,
    adzan_preview: bool,
    /// Caffeine's reminder before last call: its minute and the day it showed.
    last_call: crate::last_call::Reminder,
    /// The self-test runs (for the whole run: `selftest` itself is taken out
    /// while a step runs).
    in_selftest: bool,
    /// The glass was still changing on the last frame (turning light or dark).
    glass_moving: bool,
    /// Animation time of the last frame (the vblank it was shown on).
    last_frame_t: f64,
    /// Recent main-thread frame stalls (>=1000 ms): `(last_hit_mono, count)`.
    stall_hits: (f64, u8),
    /// The window: a fixed-size surface the island is drawn in, centred on
    /// the monitor unless the island was dragged along the top edge.
    surface: Surface,
    /// The island's centre in the window, DIPs (where it hangs from): where
    /// it rests (`home_cx`), unless its outline needs more room there.
    cx: f32,
    /// Where the island's centre rests in the window, DIPs: the window's
    /// middle, or off it once dragged towards an edge (`place_surface`).
    home_cx: f32,
    /// Canvas pixels drawn last frame (the next frame clears them).
    prev_canvas_px: Option<RECT>,
    /// GPU renderer: the hit mask last pushed to the window, and when.
    mask: Option<(HitMask, f64)>,
    /// Smoothness of the morph in progress (logged when it settles).
    motion: Option<MotionStats>,
    motion_name: &'static str,
    /// Motions logged so far, and when a hitchy one was last logged.
    motions_logged: u32,
    hitch_logged_at: f64,
    /// Per-frame timing of the first few morphs (for the log): vblanks since
    /// the last frame, then ms from vblank to drawing, to draw, to present
    /// and to update the hit mask.
    trace: Vec<(u32, [f32; 4])>,
    /// DWM's counters when the morph began (refreshes, frames composed,
    /// frames missed), to tell our dropped frames from the compositor's.
    dwm_at_start: Option<(u64, u64, u64)>,
    /// Log lines written off the frame path (file writes can take tens of ms).
    log_queue: Vec<String>,
    /// Self-test: read the next frame back, and where it was.
    capture_next: bool,
    capture_rect: RECT,
    fullscreen_hidden: bool,
    /// Full screen: the island slides up and fades out before the window
    /// hides, and back down as it shows (started, leaving). Frames only
    /// while it moves.
    fs_slide: Option<(f64, bool)>,
    /// Halo's clipboard list hears Windows' copies (`app_halo::sync_clips`).
    clips_listening: bool,
    /// The last full-screen state reported, hidden or not.
    fullscreen_on: bool,
    /// Step aside: the app windows at the top edge of the island's monitor
    /// (screen pixels, cut to the band along it), as last reported.
    top_windows: Vec<[i32; 4]>,
    /// Follow-up raises still due (TIMER_RAISE).
    raises_left: u8,
    /// Window classes already logged for covering the island (once each).
    covered_by: HashSet<String>,
    shown: bool,
    /// The System page's sampler thread: from the start while its history is
    /// kept (`Settings::system_history_on`: System on, its history kept),
    /// else from the first time the page opens or a game's readout needs it.
    sysmon: Option<services::sysmon::SysMon>,
    /// The System page is open (its readings come each second).
    sysmon_on: bool,
    /// What the System reader was last told about nobody being there and battery saver.
    sysmon_rest: halo_core::sysmon::Rest,
    /// The Stocks page was on screen at the last look (`set_stocks_watch`).
    stocks_open: bool,
    /// What the AI tab's worker was last told (`set_usage_watch`).
    usage_watch: services::usage::Watch,
    /// Show over games: the game's frames, counted while the readout shows.
    frames: Option<services::frames::Frames>,
    /// The process whose frames count (the full-screen app).
    game_pid: Option<u32>,
    /// Show over games, peeks only: the readout shows over the game until this
    /// mono time (a peek), else the island hides so the game goes straight to
    /// the screen.
    game_peek_until: f64,
    /// When a frame-rate drop last made it peek.
    game_drop_at: f64,
    /// Show over games, the readout that stays: Alt+Shift+F hid it until the
    /// next game (or until pressed again).
    game_hidden: bool,
    /// Alt+Shift+F is registered (only while a game is in front).
    peek_hotkey: bool,
    /// Alt+Shift+S is registered (only while the Script page can read).
    script_hotkey: bool,
    /// The Script page has asked for the island to stay out of screen capture.
    script_excluded: bool,
    /// A recording has asked for the island to stay out of screen capture.
    rec_excluded: bool,
    /// A reading held the island open at the last tick.
    script_held: bool,
    /// The Script page was on screen at the last tick.
    script_shown: bool,
    /// App icons the System page asked for and hasn't got yet (the Shelf's
    /// thumbnail worker answers both pages with the same event).
    icon_wait: HashSet<String>,
    tray: Option<Tray>,
    taskbar_created_msg: u32,
    selftest: Option<selftest::SelfTest>,
    exit_code: i32,
    /// Settings as last written to disk (to diff page-made changes).
    saved_settings: Settings,
    /// False when the file existed but couldn't be read: never overwrite it.
    settings_writable: bool,
    store_writable: bool,
    /// The current press started as a double-click (its click is ignored).
    dbl_press: bool,
    /// Pending high surrogate from WM_CHAR.
    high_surrogate: Option<u16>,
    /// Unconsumed wheel notches accumulated for page switching.
    wheel_acc: f32,
    wheel_t: f64,
    page_switch_t: f64,
    /// Halo's eyes showed on the last frame, and Windows' last-input tick
    /// they last saw (`sync_mascot`).
    mascot_shown: bool,
    input_tick: u32,
    /// `TIMER_EYE_GAZE` running for idle eye tracking across the screen,
    /// plus the last quantized gaze vector drawn (to skip unchanged frames).
    eye_gaze_timer_on: bool,
    eye_gaze_key: Option<(f32, f32)>,
    /// Raw input asked for while Halo dozes or sleeps: the first key or
    /// mouse move anywhere wakes them with a wave, then it's given back.
    mascot_listens: bool,
    /// Caps Lock's pop-up is on: the keyboard's raw input comes to the
    /// island (`sync_raw_input`), and only the Caps Lock key is read from it.
    caps_listens: bool,
    /// Caps Lock as followed from raw input (`halo_core::popups::CapsLock`).
    caps: halo_core::popups::CapsLock,
    /// First microphone mute report seeds state silently (no pop-up at start).
    mic_known: bool,
    /// Tracks whether the previous foreground app was a meeting/presentation session
    /// so we auto-pause music only on entry (not repeatedly).
    was_quiet_session: bool,
    /// Last removable USB drive letter plugged in (for 1-click safe eject).
    last_usb_drive: Option<char>,
    /// Last display brightness reported by `WM_POWERBROADCAST` (None until seeded).
    last_brightness: Option<f32>,
    /// Windows' Animation effects are off (Settings › Accessibility ›
    /// Visual effects): pop-ups and the island's morphs land at once.
    reduce_motion: bool,
    /// Session locked / display off: pause ambient animation.
    locked: bool,
    display_off: bool,
    /// When the license server is next asked whether this PC still holds
    /// the license's seat (unix s; 0: at the first minute after start).
    license_look: i64,
    last_ws_trim: Option<std::time::Instant>,
    tray_retries: u32,
    /// Content of the previous mode, fading out while the outline morphs:
    /// (mode, start time, its geometry, the opacity it fades from).
    outgoing: Option<(Mode, f64, Geom, f32)>,
    /// A page switch in progress: (from page, start time, slide direction).
    page_anim: Option<(PageKind, f64, f32)>,
    /// Where the hover (dwell) timer was last armed; None when it isn't.
    hover_arm: Option<Point>,
    /// The pointer left the open island: close it on the next frame.
    collapse_due: bool,
    /// When the pointer last closed the island by leaving it.
    left_at: f64,
    /// The right-click menu is open over the open island. The pointer on
    /// the menu has left the island as far as Windows is concerned, so the
    /// menu holds the island open until it closes.
    menu_open: bool,
    /// Phone drop's web server while the Shelf's phone panel is open.
    phone: Option<services::phonedrop::PhoneDrop>,
    /// PC-to-PC LAN Beam service while the Shelf's Beam panel is open (0% idle when None).
    beam: Option<services::lan_beam::LanBeam>,
    /// The Shelf paths last handed to it (to notice changes).
    phone_offer: Vec<String>,
    /// The Shelf paths last handed to the paired-phones service.
    pair_offer: Option<Vec<String>>,
    /// Whether the island floated when the window was last laid out (its
    /// room differs: see `sync_room`).
    laid_floating: bool,
    /// The spot along the top edge (`Settings::island_x`) the window was
    /// last laid out for (see `sync_spot`).
    laid_spot: Option<f32>,
    /// A press on the closed island, which a sideways move turns into a drag.
    grab: Option<Grab>,
    /// New versions (`crate::updates`); None in the self-test and in a
    /// Store copy, which the Store updates.
    updater: Option<crate::updates::Updater>,
    /// Notifications' listener while it is on; None while it's
    /// off, in the download (no package identity) and in the self-test.
    notify: Option<services::notifications::Listener>,
}

/// The island window: position and size in screen pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Surface {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// A press on the closed island: let go where it was, it opens the
/// island; moved sideways first, it drags the island along the top edge.
#[derive(Clone, Copy, Debug)]
struct Grab {
    /// Where the pointer was pressed, screen pixels across.
    from_px: i32,
    /// The island's centre then, DIPs from the monitor's left edge.
    centre: f32,
    /// The pointer went past `spot::DRAG_SLOP`: a drag, not a click.
    moved: bool,
}

/// The grow springs overshoot by about 3 %; the surface leaves 5 %.
const OVERSHOOT: f32 = 1.05;
/// Hit-mask updates while the island moves (the mask is invisible, so it
/// may trail the outline by a frame or two).
const MASK_INTERVAL: f64 = 1.0 / 30.0;

/// How long outgoing content takes to fade (seconds).
const OUTGOING_FADE: f64 = 0.14;
/// Page switch cross-fade duration (seconds).
const PAGE_SWITCH: f64 = 0.26;
/// Pointer travel (DIPs) that restarts the hover dwell: the island opens
/// only once the pointer rests on it, not when it brushes past.
const DWELL_SLOP: f32 = 4.0;
/// The pointer coming back onto the island this soon after leaving it
/// (while it is still shrinking) opens it again at once, from where the
/// outline is: overshooting an edge costs no close-and-reopen.
const REOPEN_S: f64 = 0.3;
/// A hold that kept the island open (typing, a file drag, Phone drop, the
/// pin) ended while the pointer is elsewhere: close after this grace, so
/// the change can be seen.
const HOLD_GRACE_MS: u32 = 380;
/// Collapsed pill growth (w, h, radius) while the pointer is on it.
const HOVER_LIFT: (f32, f32, f32) = (12.0, 4.0, 2.0);
/// Step aside: an app window is at the top when its top edge is within this
/// many DIPs of the edge the island hangs from (a maximized window overhangs
/// it, a snapped one starts on it). One placed lower keeps its title and
/// tabs below the island, which covers a sliver of its frame at most.
const TOP_BAND: f32 = 8.0;
/// How long the inline notice pill shows its check mark (seconds).
const INLINE_DONE_S: f64 = 0.6;
/// Incoming content starts at this scale and this many DIPs up, and
/// settles down from the bezel as it fades in.
const CONTENT_SCALE_FROM: f32 = 0.94;
const CONTENT_DROP: f32 = 6.0;
/// Smallest scale the outgoing content shrinks to as the outline narrows.
const GHOST_MIN_SCALE: f32 = 0.6;

/// How much of the outgoing content still shows `age` seconds into its fade
/// (a smoothstep: it holds, then leaves).
fn outgoing_left(age: f64) -> f32 {
    let t = ((age / OUTGOING_FADE) as f32).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// Caps Lock's toggle (its light) as Windows has it for this thread: read
/// once as listening starts, to seed `halo_core::popups::CapsLock`. A
/// keyboard used meanwhile in another app may leave this thread's copy
/// behind (Windows syncs it with the thread's own key messages): checked
/// only on a real PC, as CI can't press a real key.
fn caps_lock_on() -> bool {
    (unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1) != 0
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        hwnd: HWND,
        helper: HWND,
        sink: EventSink,
        rx: Receiver<AppEvent>,
        settings: Settings,
        store: Store,
        selftest_dir: Option<String>,
        settings_writable: bool,
        store_writable: bool,
    ) -> Result<Self> {
        let monitor = window::pick_monitor(settings.monitor);
        let gfx = Gfx::new(monitor.dpi as f32, hwnd)?;
        let mut st = AppState::new(settings, store);
        st.now = clock::mono();
        st.local = clock::local_now();
        st.unix = clock::unix_now();
        st.accent = theme_accent(st.settings.notch_theme);
        // Notifications only where Windows lets this copy read them (the Store copy).
        // Classic is Halo's light or dark pill, as Windows apps are set.
        st.app_light = services::apps_use_light_theme();
        st.notify_can = true;
        let mode = Mode::Idle;
        let mut island = Island::new(activities::geom(&mode, &st));
        island.set_floating(pill::on(st.settings.notch_type).then_some(pill::TOP_GAP));
        let clock = FrameClock::start(SendHwnd::new(hwnd), monitor.handle);
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        // Halo Island Recorder installed: the Record tab can show (one registry read).
        st.recorder = selftest_dir.is_none() && services::recorder::installed();
        // The Downloader: not in the Microsoft Store build.
        st.downloader_offered = !crate::autostart::packaged();
        let selftest = selftest_dir.map(selftest::SelfTest::new);
        st.in_selftest = selftest.is_some();
        let saved_settings = st.settings.clone();
        Ok(Self {
            hwnd,
            helper,
            gfx,
            st,
            island,
            mode,
            input: Input::default(),
            hits: Vec::new(),
            hovering: false,
            expanded: false,
            drag_hover: false,
            elevated_drop: false,
            drag_hover_armed: false,
            text_focus: false,
            prev_foreground: HWND::default(),
            monitor,
            settings_win: None,
            dock: None,
            dock_apps: None,
            dock_stack: None,
            dock_flyout: None,
            dock_launchpad: None,
            dock_widgets: None,
            dock_genie: None,
            dock_apps_deferred: false,
            dock_preview: None,
            dock_preview_pending: None,
            screenshot_popup: None,
            last_clip_image_seq: crate::services::clipboard::sequence_number(),
            shelf_folder_seen: HashSet::new(),
            pending_clip_image: false,
            dock_click_hook: None,
            dock_win_key_hook: None,
            dock_saved_placements: Vec::new(),
            dock_expanded: false,
            wifi_connected: None,
            wifi_ssid: String::new(),
            wifi_internet: None,
            wifi_signal: None,
            wifi_security: String::new(),
            bt_name: String::new(),
            bt_battery: None,
            bt_batteries: Vec::new(),
            bt_battery_busy: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            clock,
            sink,
            rx,
            services: None,
            glass: crate::glass::Glass::new(services::apps_use_light_theme()),
            adzan: Default::default(),
            adzan_preview: false,
            last_call: Default::default(),
            in_selftest: selftest.is_some(),
            glass_moving: false,
            last_frame_t: 0.0,
            stall_hits: (0.0, 0),
            surface: Surface::default(),
            cx: 0.0,
            home_cx: 0.0,
            prev_canvas_px: None,
            mask: None,
            motion: None,
            motion_name: "morph",
            motions_logged: 0,
            hitch_logged_at: f64::NEG_INFINITY,
            trace: Vec::new(),
            dwm_at_start: None,
            log_queue: Vec::new(),
            capture_next: false,
            capture_rect: RECT::default(),
            fullscreen_hidden: false,
            fs_slide: None,
            clips_listening: false,
            fullscreen_on: false,
            top_windows: Vec::new(),
            raises_left: 0,
            covered_by: HashSet::new(),
            shown: false,
            sysmon: None,
            sysmon_on: false,
            sysmon_rest: halo_core::sysmon::Rest::default(),
            stocks_open: false,
            usage_watch: services::usage::Watch::default(),
            frames: None,
            game_pid: None,
            game_peek_until: 0.0,
            game_drop_at: f64::NEG_INFINITY,
            game_hidden: false,
            peek_hotkey: false,
            script_hotkey: false,
            script_excluded: false,
            rec_excluded: false,
            script_held: false,
            script_shown: false,
            icon_wait: HashSet::new(),
            tray: None,
            taskbar_created_msg,
            selftest,
            exit_code: 0,
            saved_settings,
            settings_writable,
            store_writable,
            dbl_press: false,
            high_surrogate: None,
            wheel_acc: 0.0,
            wheel_t: 0.0,
            page_switch_t: 0.0,
            mascot_shown: false,
            input_tick: 0,
            eye_gaze_timer_on: false,
            eye_gaze_key: None,
            mascot_listens: false,
            caps_listens: false,
            caps: Default::default(),
            mic_known: false,
            was_quiet_session: false,
            last_usb_drive: None,
            last_brightness: None,
            reduce_motion: crate::settings_host::animations_off(),
            locked: false,
            display_off: false,
            license_look: 0,
            last_ws_trim: None,
            tray_retries: 0,
            outgoing: None,
            page_anim: None,
            hover_arm: None,
            collapse_due: false,
            left_at: f64::NEG_INFINITY,
            menu_open: false,
            phone: None,
            beam: None,
            phone_offer: Vec::new(),
            pair_offer: None,
            laid_floating: false,
            laid_spot: None,
            grab: None,
            updater: None,
            notify: None,
        })
    }

    fn start(&mut self) {
        // Halo Pro's cloud sync: a newer copy from another PC comes first.
        self.cloud_pull();
        self.sync_halo();
        self.layout_surface();
        let fake = self.selftest.is_some();
        self.st.power = services::power::query();
        services::power::register(self.helper);
        if !fake {
            self.services = Some(Services::start(&self.sink, self.hwnd, self.helper, &self.st.settings, self.halo_account_activity()));
            // A Pro key unlocks the Pro add-ons' files from the start.
            if let Some(s) = self.services.as_ref() {
                s.set_pro(self.st.pro_on());
            }
            self.sync_top_watch();
            self.sync_dock();
            self.st.paired = self.services.as_ref().map(|s| paired_phones(s.pairs())).unwrap_or_default();
            self.sync_pair_offer();
            if self.st.settings.system_history_on() {
                self.start_sysmon();
            }
            // A frame count left running by a Halo that crashed, and whether
            // Windows lets this sign-in read frames (the System page shows it).
            services::frames::stop_stale();
            if self.st.settings.game_stats {
                self.check_fps();
            }
            // Notifications on: listen if Windows already allows it (its
            // question waits for the page's Allow).
            if self.st.notifications_on() {
                self.start_notify(false);
            }
            self.try_add_tray();
            services::power::register_session(self.helper);
            if crate::updates::FEED_ON && !crate::autostart::packaged() {
                self.updater = Some(crate::updates::Updater::start(paths::data_dir().join("update.json"), &mut self.st, crate::updates::unix_now()));
                self.schedule_update();
                self.fetch_setup();
            }
            if let Some(crash) = services::report::take_pending_crash() {
                let disp = format!(
                    "{}x{} @ DPI {}",
                    self.monitor.rect.right - self.monitor.rect.left,
                    self.monitor.rect.bottom - self.monitor.rect.top,
                    self.monitor.dpi
                );
                services::report::open_dialog("crash", Some(crash), String::new(), disp);
            }
        }
        if dragdrop::is_elevated() {
            // Elevated processes cannot receive OLE drops from medium-integrity Explorer (UIPI),
            // and registering an OLE target prevents Explorer from falling back to WM_DROPFILES.
            self.elevated_drop = true;
            dragdrop::set_island(self.hwnd);
            unsafe {
                windows::Win32::UI::Shell::DragAcceptFiles(self.hwnd, true);
                let _ = ChangeWindowMessageFilterEx(self.hwnd, WM_DROPFILES, MSGFLT_ALLOW, None);
                let _ = ChangeWindowMessageFilterEx(self.hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
                let _ = ChangeWindowMessageFilterEx(self.hwnd, 0x0049, MSGFLT_ALLOW, None);
            }
            pinfo!("drop target: elevated mode (WM_DROPFILES + UIPI filter)");
        } else {
            if let Err(e) = dragdrop::register(self.hwnd, self.sink.clone()) {
                pwarn!("drop target registration failed: {e}");
            }
            unsafe {
                windows::Win32::UI::Shell::DragAcceptFiles(self.hwnd, true);
                let _ = ChangeWindowMessageFilterEx(self.hwnd, WM_DROPFILES, MSGFLT_ALLOW, None);
                let _ = ChangeWindowMessageFilterEx(self.hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
                let _ = ChangeWindowMessageFilterEx(self.hwnd, 0x0049, MSGFLT_ALLOW, None);
            }
        }
        // Refresh shelf thumbnails.
        for p in self.st.store.shelf.paths() {
            self.st.cmds.push(Command::LoadThumb(p));
        }
        self.schedule_minute_timer();
        // Startup greeting animation: "Welcome" on first install / after update,
        // "hello" on every normal launch. Skipped in self-test, reduce-motion, or battery saver.
        if !fake && !self.reduce_motion && !self.st.power.saver {
            let ver = env!("CARGO_PKG_VERSION");
            let (kind, duration) = if self.st.settings.last_welcome_version.trim() != ver {
                self.st.settings.last_welcome_version = ver.to_string();
                self.save_now();
                (crate::state::GreetingKind::Welcome, crate::greeting::WELCOME_DURATION)
            } else {
                (crate::state::GreetingKind::Hello, crate::greeting::HELLO_DURATION)
            };
            self.st.greeting = Some(crate::state::Greeting { kind, started_at: clock::mono(), duration });
        }
        if let Some(t) = self.selftest.as_mut() {
            t.begin(&mut self.st);
            // 16 ms (~1 frame) avoids ~62.5 ms Windows timer quantization stalls
            // between selftest settle steps without altering any scene check.
            unsafe { SetTimer(self.hwnd, TIMER_SELFTEST, 16, None) };
        }
        self.request_frame();
    }

    fn shutdown(&mut self) -> i32 {
        self.save_now();
        self.settings_win = None;
        crate::dock::set_system_taskbar_hidden(false);
        services::dock_apps::restore_maximized_windows(&mut self.dock_saved_placements);
        crate::dock_genie::set_system_min_animate(true);
        self.dock = None;
        self.dock_apps = None;
        self.dock_stack = None;
        self.dock_flyout = None;
        self.dock_launchpad = None;
        self.dock_widgets = None;
        self.dock_genie = None;
        self.dock_preview = None;
        self.dock_preview_pending = None;
        self.screenshot_popup = None;
        if self.selftest.is_none() {
            crate::screenshot_popup::set_system_snip_toast_suppressed(false);
        }
        self.sync_dock_click_hook();
        self.unhook_dock_win_key();
        // Stops the frame count's trace session (it would outlive Halo).
        self.frames = None;
        self.set_peek_hotkey(false);
        self.set_script_hotkey(false);
        self.glass.stop(self.hwnd, &mut self.gfx);
        if let Some(p) = self.phone.take() {
            p.stop();
        }
        if let Some(t) = self.tray.take() {
            t.remove();
        }
        if let Some(s) = self.services.take() {
            s.stop(self.helper);
        }
        dragdrop::revoke(self.hwnd);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = DestroyWindow(self.helper);
        }
        self.exit_code
    }

    /// Leave the message loop. Never call DestroyWindow while the app is
    /// borrowed: WM_DESTROY would re-enter and be swallowed.
    fn quit(&mut self, code: i32) {
        self.exit_code = code;
        self.clock.set_active(false);
        unsafe { PostQuitMessage(code) };
    }

    pub fn request_frame(&mut self) {
        self.clock.set_divisor(1);
        self.clock.set_active(true);
    }

    /// Switch the renderer to `dpi` and size the window for that scale.
    fn set_dpi(&mut self, dpi: u32) {
        self.gfx.set_dpi(dpi as f32);
        self.layout_surface();
    }

    /// Size and place the window once for the largest island (the widest,
    /// tallest expanded page plus spring overshoot). The island is drawn
    /// centred in it, so a morph never moves or resizes the window: the
    /// centre stays put and both edges glide at sub-pixel precision. Call at
    /// start and whenever the scale, the monitor or the expanded width changes.
    fn layout_surface(&mut self) {
        let tallest = PageKind::ALL.iter().map(|p| pages::content_height(*p, &self.st)).fold(0.0f32, f32::max);
        self.layout_surface_for(self.st.settings.expanded_width, pages::HEADER_H + tallest + pages::PAD);
        // The band Step aside watches follows the monitor and its scale.
        self.sync_top_watch();
    }

    /// Step aside on: have the full-screen watcher report the app windows
    /// at the top edge of the island's monitor, where the island hangs from
    /// (below a taskbar at the top). Off (always, since 0.2.6; the self-test
    /// still draws it): it looks at nothing, and nothing is under the island.
    fn sync_top_watch(&mut self) {
        let m = &self.monitor;
        let px = (TOP_BAND * self.gfx.scale()).ceil() as i32;
        let band = self.st.settings.step_aside.then(|| RECT { left: m.rect.left, top: m.top(), right: m.rect.right, bottom: m.top() + px });
        if band.is_none() {
            self.top_windows.clear();
        }
        if let Some(s) = &self.services {
            s.watch_top(band);
        }
    }

    /// Lay the window out for an island body up to `body_w`×`body_h` DIPs.
    fn layout_surface_for(&mut self, body_w: f32, body_h: f32) {
        let s = self.gfx.scale();
        let mon_w = self.monitor.rect.right - self.monitor.rect.left;
        let (w, h) = surface_size(&self.island, body_w, body_h, s, mon_w);
        self.laid_floating = self.island.floating();
        self.place_surface(w, h);
    }

    /// Put the `w`×`h` px window at the top of the monitor: centred, or as
    /// near the spot the island was dragged to as the monitor allows. Past
    /// that the island goes the rest of the way inside the window
    /// (`place_island`).
    fn place_surface(&mut self, w: i32, h: i32) {
        let s = self.gfx.scale();
        let (left, mon_w) = (self.monitor.rect.left, self.monitor.rect.right - self.monitor.rect.left);
        self.laid_spot = self.st.settings.island_x;
        let (x, home) = match self.laid_spot {
            None => (left + (mon_w - w) / 2, w as f32 / 2.0 / s),
            Some(f) => {
                let at = left + (f * mon_w as f32).round() as i32;
                let x = spot::window_left(left, mon_w, w, at);
                (x, (at - x) as f32 / s)
            }
        };
        self.home_cx = home;
        let surface = Surface { x, y: self.monitor.top(), w, h };
        if surface != self.surface {
            self.surface = surface;
            self.prev_canvas_px = None;
            self.mask = None;
            if let Err(e) = self.gfx.set_surface(w, h) {
                pwarn!("window surface {w}x{h} failed: {e}");
            }
        }
        self.place_island();
    }

    /// The island's centre in the window this frame. In the middle, where
    /// it rests. Dragged towards an edge, moved in just enough to keep its
    /// outline (as wide as it is now) in the window: opening there, it
    /// grows away from the edge.
    fn place_island(&mut self) {
        self.cx = match self.laid_spot {
            None => self.home_cx,
            Some(_) => spot::fit_centre(self.home_cx, self.surface.w as f32 / self.gfx.scale(), self.island.current().w, self.island.side_room()),
        };
    }

    /// The spot along the top edge changed since the window was laid out
    /// (a drag, the menu's Move island to the centre): lay
    /// it out there. Called every frame; a layout only on that change.
    fn sync_spot(&mut self) {
        if self.st.settings.island_x != self.laid_spot {
            self.place_surface(self.surface.w, self.surface.h);
        }
    }

    /// Where a mouse message's point is on the screen, pixels across.
    fn screen_x(&self, lp: LPARAM) -> i32 {
        let mut pt = POINT { x: (lp.0 & 0xffff) as u16 as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32 };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut pt);
        }
        pt.x
    }

    /// The pointer moved while pressing the closed island: once it has
    /// gone `spot::DRAG_SLOP` sideways, the island follows it along the top
    /// edge, as far as it stays on the screen, and back to the middle when
    /// it comes within `spot::SNAP` of it.
    fn drag_island(&mut self, lp: LPARAM) {
        let Some(g) = self.grab else { return };
        let s = self.gfx.scale();
        let dx = self.screen_x(lp) - g.from_px;
        if !g.moved {
            if (dx.abs() as f32) < spot::DRAG_SLOP * s {
                return;
            }
            pinfo!("island: dragged along the top edge");
            // No WM_SETCURSOR comes while the mouse is captured.
            unsafe {
                if let Ok(c) = LoadCursorW(None, IDC_SIZEWE) {
                    SetCursor(c);
                }
            }
        }
        self.grab = Some(Grab { moved: true, ..g });
        let mon_w = (self.monitor.rect.right - self.monitor.rect.left) as f32 / s;
        let centre = spot::fit_centre(g.centre + dx as f32 / s, mon_w, self.island.current().w, self.island.side_room());
        self.st.settings.island_x = spot::remember(centre, mon_w);
        self.sync_spot();
        self.request_frame();
    }

    /// A drag along the top edge ended: the island stays there (saved), and
    /// doesn't open under the pointer that just let go of it.
    fn dropped_island(&mut self) {
        self.cancel_hover();
        match self.st.settings.island_x {
            Some(x) => pinfo!("island: moved to {:.0} % across the screen", x * 100.0),
            None => pinfo!("island: back in the middle"),
        }
        self.save_settings();
    }

    /// The island started or stopped floating since the window was laid out
    /// (a theme switch into or out of Pill, the self-test picking its theme
    /// after start, or the outline docking at the edge after rising back to
    /// it): lay the window out again for the new room, grown for the gap and
    /// the shadow or given back, so Classic, Halo and Glass keep exactly the
    /// window they start with and Pill gets its own. Called every frame
    /// after the island steps; a layout only on that change.
    fn sync_room(&mut self) {
        let floats = self.island.floating();
        if floats != self.laid_floating {
            self.layout_surface();
            let (w, h) = (self.surface.w, self.surface.h);
            self.log_queue.push(format!("island {}; window {w}x{h}", if floats { "floats below the top edge" } else { "hangs from the top edge" }));
        }
    }

    /// The island no longer fits the window (a target beyond the laid-out
    /// size, with room for its overshoot, or an outline past it): grow it.
    fn ensure_room(&mut self) {
        let g = self.island.current();
        let t = self.island.target();
        let (bw, bh) = ((t.w * OVERSHOOT).max(g.w), (t.h * OVERSHOOT).max(g.h));
        let s = self.gfx.scale();
        let need_w = ((bw + 2.0 * self.island.side_room()) * s).ceil() as i32;
        let need_h = ((bh + self.island.bottom_room() + self.island.top()) * s).ceil() as i32;
        if need_w > self.surface.w || need_h > self.surface.h {
            let tallest = PageKind::ALL.iter().map(|p| pages::content_height(*p, &self.st)).fold(0.0f32, f32::max);
            let body_h = (pages::HEADER_H + tallest + pages::PAD).max(bh / OVERSHOOT * 1.1);
            pinfo!("island outgrew the window; growing it to fit {bw:.0}x{bh:.0} DIP");
            self.layout_surface_for(self.st.settings.expanded_width.max(bw / OVERSHOOT * 1.1), body_h);
        }
    }

    /// Add the tray icon; Explorer can be busy at logon, so retry a few times.
    fn try_add_tray(&mut self) {
        if self.tray.is_some() {
            return;
        }
        match Tray::add(self.helper) {
            Ok(t) => {
                self.tray = Some(t);
                self.tray_retries = 0;
            }
            Err(e) => {
                self.tray_retries += 1;
                if self.tray_retries <= 15 {
                    pwarn!("tray icon failed ({e}); retry {} in 2 s", self.tray_retries);
                    unsafe {
                        SetTimer(self.hwnd, TIMER_TRAY, 2000, None);
                    }
                } else {
                    pwarn!("tray icon failed ({e}); giving up");
                }
            }
        }
    }

    /// Write settings only when they changed and the file is safe to overwrite.
    fn save_settings(&mut self) {
        if self.st.settings == self.saved_settings {
            return;
        }
        if !self.settings_writable {
            pwarn!("settings.json couldn't be read at start; not overwriting it");
            return;
        }
        match save_json_atomic(&paths::settings_path(), &self.st.settings) {
            Ok(()) => {
                self.saved_settings = self.st.settings.clone();
                self.cloud_push();
            }
            Err(e) => pwarn!("saving settings failed: {e}"),
        }
    }

    /// A click on the closed island (pressed and let go without dragging
    /// it): a notice jumps to its page or app, the download pill to its
    /// page, and the island opens.
    fn open_from_press(&mut self) {
        // Clicking a notice jumps to its page (a new version's
        // may be waiting under a volume change or a game's readout).
        let shown = self.mode == Mode::Notice;
        // Another app's notification opens that app instead.
        let mut opened = false;
        if let Some(n) = self.st.notice.take_if(|_| shown) {
            match n.action {
                Some(NoticeAction::OpenPage(p)) => self.st.page = p,
                Some(NoticeAction::OpenUpdate) => self.st.open_update(),
                Some(NoticeAction::StartFocus) => {
                    self.st.page = PageKind::Focus;
                    if !self.st.pomodoro.is_active() {
                        self.st.pomodoro.start(self.st.now);
                    }
                }
                Some(NoticeAction::OpenApp(id)) => {
                    shell::open_app(&id);
                    opened = true;
                }
                Some(NoticeAction::OpenDrive(letter)) => {
                    shell::open(&format!("{letter}:\\"));
                    opened = true;
                }
                None => {}
            }
        }
        // The download pill opens on its page.
        if self.mode == Mode::Activity(activities::Activity::Download) {
            self.st.page = PageKind::Downloads;
        }
        self.st.hud = None;
        if !opened {
            self.expand();
        }
    }

    fn release_mouse(&mut self) {
        self.input.down = false;
        self.input.pressed_id = None;
        unsafe {
            let _ = ReleaseCapture();
        }
    }

    // ------------------------------------------------------------ messages

    fn handle_island(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, deferred: &mut Vec<Deferred>) -> Option<LRESULT> {
        match msg {
            WM_APP_FRAME => {
                // Clear `pending` after the frame so a slow frame can't keep the
                // queue permanently non-empty (which starves WM_TIMER).
                let tick = self.clock.tick();
                self.frame(deferred, Some(tick));
                self.clock.frame_handled();
                Some(LRESULT(0))
            }
            WM_APP_EVENT => {
                while let Ok(ev) = self.rx.try_recv() {
                    self.on_event(ev);
                }
                for (m, sender) in REC_MISSED.with(|q| std::mem::take(&mut *q.borrow_mut())) {
                    self.on_recorder_message(m, sender);
                }
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_TIMER => {
                self.on_timer(wp.0);
                Some(LRESULT(0))
            }
            WM_NCHITTEST => {
                // In elevated WM_DROPFILES mode, Explorer probes the island with WM_NCHITTEST
                // while dragging files with LBUTTON held. Wait 60ms before activating DragHover
                // so a normal mouse click (where WM_LBUTTONDOWN immediately follows WM_NCHITTEST)
                // never flashes the drop glow or switches pages.
                if self.elevated_drop && !self.drag_hover && !self.drag_hover_armed && !self.input.down && !dragdrop::is_dragging_out() && self.grab.is_none() {
                    let ldown = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
                    if ldown {
                        self.drag_hover_armed = true;
                        unsafe {
                            SetTimer(self.hwnd, TIMER_DRAG_HOVER, 60, None);
                        }
                    }
                }
                None
            }
            WM_DROPFILES => {
                self.drag_hover_armed = false;
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_DRAG_HOVER);
                }
                use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};
                let hdrop = HDROP(wp.0 as *mut core::ffi::c_void);
                let mut paths = Vec::new();
                unsafe {
                    let count = DragQueryFileW(hdrop, u32::MAX, None);
                    for i in 0..count {
                        let len = DragQueryFileW(hdrop, i, None) as usize;
                        if len == 0 {
                            continue;
                        }
                        let mut buf = vec![0u16; len + 1];
                        let n = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
                        if n > 0 {
                            paths.push(String::from_utf16_lossy(&buf[..n.min(len)]));
                        }
                        if paths.len() >= halo_core::shelf::MAX_SHELF_ITEMS {
                            break;
                        }
                    }
                    DragFinish(hdrop);
                }
                if !paths.is_empty() {
                    paths.reverse();
                    self.on_event(AppEvent::ShelfAdd(paths));
                    self.request_frame();
                }
                Some(LRESULT(0))
            }
            // Someone is back while Halo dozes or sleeps: a frame wakes them
            // (`sync_mascot`, which also stops listening). Caps Lock's
            // pop-up reads the one key from the keyboard's raw input.
            WM_INPUT => {
                if self.caps_listens {
                    self.raw_key(HRAWINPUT(lp.0 as _));
                }
                if self.mascot_listens {
                    self.request_frame();
                }
                None
            }
            WM_MOUSEMOVE => {
                let p = self.mouse_dip(lp);
                if self.grab.is_some() {
                    self.input.mouse = Some(p);
                    self.drag_island(lp);
                    return Some(LRESULT(0));
                }
                if pill::diorama::slide(p.x, clock::mono()) {
                    // The glass ball in hand follows the pointer (captured, so anywhere).
                    self.input.mouse = Some(p);
                    self.request_frame();
                    return Some(LRESULT(0));
                }
                if self.over_stale_mask(p) {
                    // The pointer is over a part of the hit mask the outline
                    // already left: it isn't on the island.
                    if self.hovering {
                        self.hovering = false;
                        self.input.mouse = None;
                        self.cancel_hover();
                        self.pointer_left();
                        if !self.expanded && self.mode == Mode::Notice {
                            if let Some(n) = self.st.notice.as_mut().filter(|n| n.until.is_finite()) {
                                n.until = n.until.max(clock::mono() + 1.2);
                            }
                        }
                        self.request_frame();
                    }
                    return Some(LRESULT(0));
                }
                self.input.mouse = Some(p);
                if !self.hovering {
                    self.hovering = true;
                    if self.st.prayer.adzan && !self.adzan_preview {
                        self.fade_out_adzan();
                    }
                    self.dock_expanded = false;
                    self.collapse_due = false;
                    unsafe {
                        let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut tme);
                        let _ = KillTimer(self.hwnd, TIMER_COLLAPSE);
                    }
                    if !self.expanded && clock::mono() - self.left_at < REOPEN_S {
                        // Back onto the island while it is still closing.
                        self.expand();
                    } else if !self.expanded {
                        self.arm_hover(p);
                    }
                } else if let Some(p0) = self.hover_arm.filter(|_| !self.expanded) {
                    // Dwell: moving on restarts the wait, so brushing past on
                    // the way to a tab or title bar doesn't open the island.
                    if (p.x - p0.x).hypot(p.y - p0.y) > DWELL_SLOP {
                        self.arm_hover(p);
                    }
                }
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.hovering = false;
                self.input.mouse = None;
                self.cancel_hover();
                self.pointer_left();
                if !self.expanded && self.mode == Mode::Notice {
                    if let Some(n) = self.st.notice.as_mut().filter(|n| n.until.is_finite()) {
                        n.until = n.until.max(clock::mono() + 1.2);
                    }
                }
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if self.drag_hover_armed {
                    self.drag_hover_armed = false;
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_DRAG_HOVER);
                    }
                }
                let p = self.mouse_dip(lp);
                if self.over_shadow(p) {
                    // A press on the floating pill's shadow (software renderer): not the island.
                    return Some(LRESULT(0));
                }
                self.dbl_press = msg == WM_LBUTTONDBLCLK;
                self.input.mouse = Some(p);
                self.input.down = true;
                self.input.just_pressed = true;
                self.input.press_pos = Some(p);
                self.input.pressed_id = self.hit_at(p).map(|h| h.id);
                unsafe { SetCapture(self.hwnd) };
                if !self.expanded {
                    let inline = self.st.notice.as_ref().and_then(|n| n.inline).filter(|_| self.input.pressed_id == Some(wid("notice.act")));
                    if let Some(a) = inline {
                        // The notice's inline pill acts in place without
                        // expanding. The press is consumed here, so the
                        // release can't click the pill a second time.
                        self.input.pressed_id = None;
                        self.run_inline_action(a);
                    } else if self.input.pressed_id == Some(wid(activities::PRAYER_OK_ID)) {
                        // The prayer countdown's OK, the same way.
                        self.input.pressed_id = None;
                        self.prayer_countdown_ok();
                    } else if self.input.pressed_id == Some(wid(pill::diorama::BALL_ID)) {
                        // Diorama's glass ball: in hand until the button comes
                        // up, sliding with the pointer; the island neither
                        // opens nor moves.
                        self.input.pressed_id = None;
                        pill::diorama::grab(&self.st, p.x);
                        self.cancel_hover();
                    } else {
                        // Opens when the button comes up (`open_from_press`),
                        // unless the pointer moves sideways first: then it
                        // drags the island along the top edge (`drag_island`).
                        let centre = (self.surface.x - self.monitor.rect.left) as f32 / self.gfx.scale() + self.cx;
                        self.grab = Some(Grab { from_px: self.screen_x(lp), centre, moved: false });
                        // Held still on it, it doesn't open by itself either.
                        self.cancel_hover();
                    }
                } else if self.text_focus && self.input.pressed_id != self.input.focused {
                    self.blur_text();
                }
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                if pill::diorama::let_go(&self.st, clock::mono()) {
                    // The ball rolls on to its end; the island stays closed under the pointer.
                    self.input.pressed_id = None;
                    self.cancel_hover();
                }
                if let Some(g) = self.grab.take() {
                    // What the closed island showed under the press doesn't click.
                    self.input.pressed_id = None;
                    if g.moved {
                        self.dropped_island();
                    } else {
                        self.open_from_press();
                    }
                }
                let p = self.mouse_dip(lp);
                self.input.mouse = Some(p);
                let hit = self.hit_at(p).map(|h| h.id);
                if self.adzan_preview && hit != Some(crate::ui::wid("prayer.preview")) {
                    self.adzan_ended();
                }
                if let (Some(pid), Some(h)) = (self.input.pressed_id, hit) {
                    // The second press of a double-click doesn't click again
                    // (no double toggles / double opens).
                    if pid == h && !self.dbl_press {
                        self.input.clicked = Some((h, MouseButton::Left));
                    }
                }
                if self.input.down {
                    self.input.released = self.input.pressed_id.map(|id| (id, p));
                }
                self.dbl_press = false;
                self.release_mouse();
                if !self.hovering_inside(p) {
                    self.input.mouse = None;
                }
                if !self.hovering {
                    // Released outside after a press inside (a slider drag).
                    self.pointer_left();
                }
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED_ => {
                // Capture taken by someone else mid-press: drop the stale press
                // (a drag leaves the island where it got to).
                if lp.0 != self.hwnd.0 as isize && self.grab.take().is_some_and(|g| g.moved) {
                    self.dropped_island();
                }
                if lp.0 != self.hwnd.0 as isize && pill::diorama::let_go(&self.st, clock::mono()) {
                    self.request_frame();
                }
                if lp.0 != self.hwnd.0 as isize && (self.input.down || self.input.pressed_id.is_some()) {
                    self.input.down = false;
                    self.input.pressed_id = None;
                    if !self.hovering {
                        self.pointer_left();
                    }
                    self.request_frame();
                }
                Some(LRESULT(0))
            }
            WM_SYSCOMMAND if (wp.0 & 0xFFF0) == SC_CLOSE as usize => {
                // Alt+F4 while typing in a field just closes the island, not the app.
                self.blur_text();
                self.collapse();
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                let p = self.mouse_dip(lp);
                if self.over_shadow(p) {
                    return Some(LRESULT(0));
                }
                if !self.expanded && self.mode == Mode::Notice && self.st.notice.is_some() {
                    self.st.notice = None;
                    self.request_frame();
                    return Some(LRESULT(0));
                }
                match self.hit_at(p) {
                    Some(h) => self.input.clicked = Some((h.id, MouseButton::Right)),
                    None => {
                        let mut pt = POINT::default();
                        unsafe {
                            let _ = GetCursorPos(&mut pt);
                        }
                        deferred.push(Deferred::Menu(pt));
                    }
                }
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_MBUTTONUP => {
                // Collapsed zero-expand gesture: middle-click toggles play/pause.
                let p = self.mouse_dip(lp);
                if !self.expanded && !self.over_shadow(p) && self.st.media.as_ref().is_some_and(|m| m.can_play_pause) {
                    if let Some(svc) = self.services.as_ref() {
                        svc.media_cmd(MediaCmd::PlayPause);
                    }
                    self.request_frame();
                }
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16 as f32 / WHEEL_DELTA as f32;
                if !self.expanded && self.hovering {
                    // Collapsed zero-expand gesture: wheel adjusts master volume
                    // directly (triggers the Volume HUD via Core Audio callback).
                    if let Some(svc) = self.services.as_ref() {
                        svc.adjust_volume(delta * 0.04);
                    }
                } else {
                    self.input.wheel += delta;
                }
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_SETCURSOR => {
                let kind = self.input.mouse.and_then(|p| self.hit_at(p)).map(|h| h.cursor).unwrap_or(CursorKind::Arrow);
                unsafe {
                    let id = match kind {
                        CursorKind::Arrow => IDC_ARROW,
                        CursorKind::Hand => IDC_HAND,
                        CursorKind::Text => IDC_IBEAM,
                    };
                    if let Ok(c) = LoadCursorW(None, id) {
                        SetCursor(c);
                    }
                }
                Some(LRESULT(1))
            }
            WM_MOUSEACTIVATE => Some(LRESULT(if self.text_focus { MA_ACTIVATE as isize } else { MA_NOACTIVATE as isize })),
            WM_CHAR => {
                if self.text_focus {
                    let u = wp.0 as u32;
                    let c = if (0xD800..0xDC00).contains(&u) {
                        self.high_surrogate = Some(u as u16);
                        None
                    } else if (0xDC00..0xE000).contains(&u) {
                        self.high_surrogate.take().and_then(|h| char::decode_utf16([h, u as u16]).next().and_then(|r| r.ok()))
                    } else {
                        self.high_surrogate = None;
                        char::from_u32(u)
                    };
                    if let Some(c) = c.filter(|c| !c.is_control()) {
                        self.input.keys.push(KeyInput::Char(c));
                        self.request_frame();
                    }
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                let vk = VIRTUAL_KEY(wp.0 as u16);
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                if self.expanded && ctrl {
                    if vk == VK_K {
                        self.st.ui.quick_open = !self.st.ui.quick_open;
                        self.st.ui.quick_query.clear();
                        self.st.ui.quick_sel = 0;
                        if self.st.ui.quick_open {
                            self.focus_text();
                            self.input.focused = Some(wid("quick.input"));
                            self.input.caret = 0;
                        } else {
                            self.blur_text();
                        }
                        self.request_frame();
                        return Some(LRESULT(0));
                    }
                    if vk == VK_TAB {
                        let next = pages::step_tab(self.st.page, &self.st, !shift);
                        self.set_page(next);
                        self.request_frame();
                        return Some(LRESULT(0));
                    }
                    if (0x31..=0x39).contains(&vk.0) {
                        let idx = (vk.0 - 0x31) as usize;
                        if let Some(&p) = pages::tabs(&self.st).get(idx) {
                            self.set_page(p);
                            self.request_frame();
                        }
                        return Some(LRESULT(0));
                    }
                }
                if self.text_focus {
                    let k = match vk {
                        VK_BACK => Some(KeyInput::Backspace),
                        VK_DELETE => Some(KeyInput::Delete),
                        VK_RETURN => Some(KeyInput::Enter),
                        VK_ESCAPE => Some(KeyInput::Escape),
                        VK_LEFT => Some(KeyInput::Left),
                        VK_RIGHT => Some(KeyInput::Right),
                        VK_UP => Some(KeyInput::Up),
                        VK_DOWN => Some(KeyInput::Down),
                        VK_HOME => Some(KeyInput::Home),
                        VK_END => Some(KeyInput::End),
                        VK_A if ctrl => Some(KeyInput::SelectAll),
                        VK_C if ctrl => Some(KeyInput::Copy),
                        VK_X if ctrl => Some(KeyInput::Cut),
                        VK_V if ctrl => {
                            if let Some(text) = services::clipboard::read_text(self.hwnd) {
                                for c in text.chars().filter(|c| !c.is_control()) {
                                    self.input.keys.push(KeyInput::Char(c));
                                }
                            }
                            None
                        }
                        _ => None,
                    };
                    if let Some(k) = k {
                        self.input.keys.push(k);
                    }
                    self.request_frame();
                    return Some(LRESULT(0));
                }
                None
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xffff) as u32 == WA_INACTIVE {
                    if self.adzan_preview {
                        self.adzan_ended();
                    }
                    if self.text_focus {
                        self.text_focus = false;
                        self.input.focused = None;
                        self.set_noactivate(true);
                        self.maybe_schedule_collapse();
                        self.request_frame();
                    }
                }
                None
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
                self.refresh_monitor();
                if msg == WM_SETTINGCHANGE {
                    self.reduce_motion = crate::settings_host::animations_off();
                    self.glass.app_light = services::apps_use_light_theme();
                    // Classic follows Windows' light and dark mode.
                    self.st.app_light = self.glass.app_light;
                }
                if msg == WM_SETTINGCHANGE && self.st.settings.notch_theme == NotchTheme::Glass {
                    self.st.accent = theme_accent(NotchTheme::Glass);
                } else if msg == WM_SETTINGCHANGE && !face::on(self.st.settings.notch_theme) && self.st.settings.notch_theme != NotchTheme::Diorama {
                    if let Some(a) = services::system_accent() {
                        self.st.accent = a;
                    }
                }
                self.sync_dock_tray();
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                self.quit(0);
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn handle_helper(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, deferred: &mut Vec<Deferred>) -> Option<LRESULT> {
        if msg == self.taskbar_created_msg && msg != 0 {
            if let Some(t) = self.tray.take() {
                t.remove();
            }
            self.tray_retries = 0;
            self.try_add_tray();
            if let Some(s) = self.services.as_ref() {
                s.on_taskbar_created();
            }
            if self.dock.is_some() && self.st.settings.dock_hide_taskbar && !self.in_selftest {
                crate::dock::set_system_taskbar_hidden(true);
            }
            // A restarted Explorer puts its taskbar at the top of the topmost band.
            self.start_raises();
            return Some(LRESULT(0));
        }
        match msg {
            WM_APP_TRAY => {
                let ev = (lp.0 & 0xffff) as u32;
                match ev {
                    WM_LBUTTONUP => {
                        if self.expanded {
                            self.collapse();
                        } else {
                            self.expand();
                        }
                        self.request_frame();
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        let mut pt = POINT::default();
                        unsafe {
                            let _ = GetCursorPos(&mut pt);
                        }
                        deferred.push(Deferred::Menu(pt));
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_APP_APPBAR => {
                if let Some(s) = self.services.as_ref() {
                    if let Some(fs) = s.on_appbar_message(wp, lp, self.monitor.handle) {
                        self.on_event(AppEvent::Fullscreen(fs));
                    }
                }
                Some(LRESULT(0))
            }
            WM_APP_DOCK_CLICK => {
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                self.on_dock_outside_click(POINT { x, y });
                Some(LRESULT(0))
            }
            WM_APP_DOCK_WIN_KEY => {
                if !self.locked && !self.display_off && !self.fullscreen_hidden && self.dock.is_some() {
                    self.toggle_dock_launchpad();
                }
                Some(LRESULT(0))
            }
            services::usb::WM_DEVICECHANGE => {
                if let Some(ev) = services::usb::handle_device_change(wp, lp) {
                    match ev {
                        services::usb::UsbEvent::Arrived { letter, label } => {
                            self.last_usb_drive = Some(letter);
                            if !self.locked && !self.display_off {
                                self.st.notify(
                                    Icon::Disk,
                                    palette::GREEN,
                                    format!("{label} ({letter}:)"),
                                    "USB drive connected",
                                    10.0,
                                    Some(NoticeAction::OpenDrive(letter)),
                                );
                                self.st.set_notice_inline(InlineAction::EjectUsb);
                                self.update_due();
                                self.request_frame();
                            }
                        }
                        services::usb::UsbEvent::Removed { letter } => {
                            if self.last_usb_drive == Some(letter) {
                                self.last_usb_drive = None;
                                if !self.locked
                                    && !self.display_off
                                    && self.st.notice.as_ref().is_none_or(|n| n.title != "Safely ejected")
                                {
                                    self.st.notify(
                                        Icon::Disk,
                                        palette::TEXT_DIM,
                                        format!("USB Drive ({letter}:)"),
                                        "Disconnected",
                                        3.0,
                                        None,
                                    );
                                    self.update_due();
                                    self.request_frame();
                                }
                            }
                        }
                    }
                }
                Some(LRESULT(1))
            }
            WM_POWERBROADCAST => {
                if let Some(on) = services::power::display_state_change(wp, lp) {
                    self.display_off = !on;
                }
                if let Some(level) = services::power::brightness_change(wp, lp) {
                    if let Some(f) = self.dock_flyout.as_mut() {
                        f.set_brightness_pct((level.clamp(0.0, 1.0) * 100.0).round() as u8);
                    }
                    self.on_event(AppEvent::Brightness { level });
                }
                let p = services::power::query();
                self.on_event(AppEvent::Power(p));
                self.tell_halo_account_activity();
                self.tell_sysmon_rest();
                self.sync_widget_net_timer();
                self.sync_widget_sec_timer();
                self.sync_widget_anim_timer();
                self.sync_eye_gaze();
                self.set_stocks_watch();
                self.set_usage_watch();
                self.update_due();
                self.request_frame();
                Some(LRESULT(1))
            }
            WM_WTSSESSION_CHANGE_ => {
                match wp.0 {
                    WTS_SESSION_LOCK_ => self.locked = true,
                    WTS_SESSION_UNLOCK_ => self.locked = false,
                    _ => {}
                }
                self.tell_halo_account_activity();
                self.tell_sysmon_rest();
                self.sync_widget_net_timer();
                self.sync_widget_sec_timer();
                self.sync_widget_anim_timer();
                self.sync_eye_gaze();
                self.set_stocks_watch();
                self.set_usage_watch();
                self.update_due();
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_HOTKEY if wp.0 == HOTKEY_PEEK as usize => {
                self.toggle_readout();
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_HOTKEY if wp.0 == HOTKEY_SCRIPT as usize => {
                self.st.now = clock::mono();
                pages::script::toggle(&mut self.st);
                self.request_frame();
                Some(LRESULT(0))
            }
            WM_CLIPBOARDUPDATE => {
                self.clip_copied();
                Some(LRESULT(0))
            }
            WM_QUERYENDSESSION => Some(LRESULT(1)),
            WM_ENDSESSION => {
                crate::dock::set_system_taskbar_hidden(false);
                services::dock_apps::restore_maximized_windows(&mut self.dock_saved_placements);
                self.save_now();
                // Windows ends Halo without shutdown(): stop the frame count's
                // trace session now, or it would outlive the sign-in.
                if wp.0 != 0 {
                    self.frames = None;
                }
                Some(LRESULT(0))
            }
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                self.refresh_monitor();
                None
            }
            _ => None,
        }
    }

    // ------------------------------------------------------------ the Settings window

    /// Advanced settings (the Settings page's last row, the menu's
    /// Advanced settings…): the island closes and the window opens, so the
    /// open island never sits over it.
    fn show_settings(&mut self, deferred: &mut Vec<Deferred>) {
        self.collapse();
        self.open_settings_window(None, deferred);
    }

    /// Open the Settings window on `section` (General when it opens), or
    /// bring it forward, on that section when one is given.
    fn open_settings_window(&mut self, section: Option<Section>, deferred: &mut Vec<Deferred>) {
        match self.settings_win.as_mut() {
            Some(w) => {
                if let Some(s) = section {
                    w.view.show_section(s);
                }
                w.raise();
            }
            None => match SettingsWindow::new(self.monitor.work, self.gfx.dpi.round() as u32, section.unwrap_or(Section::General)) {
                Ok(w) => {
                    pinfo!("settings window: open");
                    self.settings_win = Some(w);
                    // Start with Windows is read off the UI thread; its answer draws the switch.
                    crate::autostart::report(self.sink.clone(), None);
                }
                Err(e) => {
                    pwarn!("settings window: couldn't open it ({e})");
                    return;
                }
            },
        }
        if self.settings_win.as_ref().is_some_and(|w| w.view.section == Section::Addons) {
            self.halo_account(HaloCmd::CheckPro);
        }
        self.paint_settings(deferred);
    }

    /// Close it: the window, its renderer and its pixels go.
    fn close_settings_window(&mut self) {
        if self.settings_win.take().is_some() {
            pinfo!("settings window: closed");
        }
    }

    /// Draw the Settings window, run what its clicks asked for and draw it
    /// again with the result (a few times at most).
    fn paint_settings(&mut self, deferred: &mut Vec<Deferred>) {
        for _ in 0..4 {
            self.st.now = self.st.now.max(clock::mono());
            let now = self.st.now;
            let Some(w) = self.settings_win.as_mut() else { return };
            let before = w.view.section;
            let notice_before = self.st.notice.as_ref().map(|n| n.until);
            let out = w.paint(&mut self.st, now, None, false);
            let after = w.view.section;
            if out.close {
                self.close_settings_window();
                return;
            }
            // Add-ons lists the Pro add-ons by the account's Pro, as its tab does.
            if after != before && after == Section::Addons {
                self.halo_account(HaloCmd::CheckPro);
            }
            let notice_added = self.st.notice.as_ref().map(|n| n.until) != notice_before && self.st.notice.is_some();
            let ran = !self.st.cmds.is_empty();
            if ran {
                self.run_commands(deferred);
                self.request_frame();
            } else if notice_added {
                self.request_frame();
            }
            let dirty = self.settings_win.as_ref().is_some_and(|w| w.view.dirty);
            if !(out.again || ran || dirty) {
                break;
            }
        }
        // A switch sliding, a highlight gliding: the next frames come from the clock.
        if self.settings_moving() {
            self.request_frame();
        }
    }

    /// Draw the Settings window on this frame when something in it changed
    /// (all of it), or still glides (only what moves).
    fn paint_settings_if_dirty(&mut self, deferred: &mut Vec<Deferred>) {
        let Some(w) = self.settings_win.as_ref() else { return };
        if w.view.dirty {
            self.paint_settings(deferred);
        } else if w.view.moving {
            self.st.now = self.st.now.max(clock::mono());
            let now = self.st.now;
            if let Some(w) = self.settings_win.as_mut() {
                let only = w.view.next_clip();
                let _ = w.paint(&mut self.st, now, only, false);
            }
        }
    }

    /// Something in the Settings window glides: the frame clock keeps
    /// ticking at the display's rate until it has arrived.
    fn settings_moving(&self) -> bool {
        self.settings_win.as_ref().is_some_and(|w| w.view.moving)
    }

    fn dock_lite_active(&self) -> bool {
        self.st.power.saver
    }

    fn dock_look(&self) -> &'static halo_core::look::Look {
        if self.dock_lite_active() {
            return halo_core::look::halo(self.st.app_light);
        }
        match self.st.settings.dock_theme {
            halo_core::settings::DockThemeMode::LiquidGlass => halo_core::look::glass(self.st.app_light),
            halo_core::settings::DockThemeMode::Classic => &halo_core::look::CLASSIC,
            halo_core::settings::DockThemeMode::FollowIsland => {
                if self.st.settings.notch_theme == NotchTheme::Glass {
                    halo_core::look::glass(self.st.app_light)
                } else {
                    pill::look(&self.st, false)
                }
            }
        }
    }

    fn dock_config(&self) -> crate::dock::DockConfig {
        let s = &self.st.settings;
        let lite = self.dock_lite_active();
        crate::dock::DockConfig {
            icon_size: s.dock_icon_size,
            glass_material: s.dock_glass_material,
            badge_mode: s.dock_badge_mode,
            magnification: s.dock_magnification && !lite,
            bottom_most: s.dock_bottom_most,
            show_apps: s.dock_show_apps,
            show_downloads: s.dock_show_downloads,
            show_tray: s.dock_show_tray,
            lite,
        }
    }

    /// Create or destroy the bottom dock window to match `Settings::dock_enabled` + Halo Pro.
    fn sync_dock(&mut self) {
        if crate::dock::dock_allowed(self.st.settings.dock_enabled, self.st.pro_on(), self.in_selftest) {
            let look = self.dock_look();
            let cfg = self.dock_config();
            let hide_tb = self.st.settings.dock_hide_taskbar;
            crate::dock::set_system_taskbar_hidden(hide_tb);
            if self.dock.is_none() {
                if hide_tb && !self.in_selftest && self.selftest.is_none() {
                    let self_pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
                    self.dock_saved_placements =
                        services::dock_apps::maximize_existing_windows_on_monitor(self.monitor.handle, self_pid);
                }
                self.gfx.ensure_gpu_ready();
                let shared = self.gfx.d3d_handles();
                match crate::dock::Dock::with_look(&self.monitor, look, shared) {
                    Ok(mut d) => {
                        d.set_config(&self.monitor, cfg);
                        d.set_fullscreen_hidden(self.fullscreen_hidden);
                        d.set_snow_paused(self.locked || self.display_off || self.st.power.saver || self.reduce_motion || self.in_selftest || self.selftest.is_some());
                        let mut watcher = services::dock_apps::DockAppsWatcher::start(self.sink.clone());
                        d.set_apps(watcher.refresh_with_pinned_and_recent(
                            &self.st.settings.dock_pinned,
                            &mut self.st.settings.dock_recent,
                        ));
                        d.set_tray(self.dock_tray_state());
                        crate::dock_genie::set_system_min_animate(false);
                        crate::dock_genie_gpu::warm_up();
                        if !self.in_selftest && self.selftest.is_none() {
                            services::dock_apps::warm_launchpad_once(
                                &self.st.settings.dock_pinned,
                                &self.st.settings.dock_recent,
                            );
                        }
                        // Seed thumbnail for the currently active window so Genie works immediately when Dock turns ON.
                        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                        if !fg.is_invalid() {
                            let mut fg_pid = 0u32;
                            let self_pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
                            unsafe {
                                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                                    fg,
                                    Some(&mut fg_pid),
                                );
                            }
                            if fg_pid != 0 && fg_pid != self_pid {
                                if let Some((img, rc)) = crate::dock_genie::capture_window(fg) {
                                    d.set_app_thumb_with_rect(fg, img, rc);
                                }
                            }
                        }
                        pinfo!("dock: enabled");
                        self.dock = Some(d);
                        self.dock_apps = Some(watcher);
                        self.sync_dock_autohide(true);
                        self.request_frame();
                    }
                    Err(e) => pwarn!("dock: couldn't create window ({e})"),
                }
            } else {
                if !hide_tb && !self.dock_saved_placements.is_empty() {
                    services::dock_apps::restore_maximized_windows(&mut self.dock_saved_placements);
                }
                if let Some(d) = self.dock.as_mut() {
                    let mut changed = d.set_config(&self.monitor, cfg);
                    if let Some(w) = self.dock_apps.as_mut() {
                        changed |= d.set_apps(w.refresh_with_pinned_and_recent(
                            &self.st.settings.dock_pinned,
                            &mut self.st.settings.dock_recent,
                        ));
                    }
                    if changed {
                        self.request_frame();
                    }
                }
                if !cfg.show_downloads
                    && self.dock_stack.as_ref().is_some_and(|s| s.mode() == crate::dock::StackMode::Downloads)
                {
                    self.close_dock_stack_quiet();
                }
                if !cfg.show_tray {
                    self.close_dock_flyout_quiet();
                }
                self.sync_dock_autohide(true);
                self.sync_dock_tray();
            }
        } else {
            crate::dock::set_system_taskbar_hidden(false);
            services::dock_apps::restore_maximized_windows(&mut self.dock_saved_placements);
            crate::dock_genie::set_system_min_animate(true);
            self.dock_apps = None;
            self.dock_stack = None;
            self.dock_flyout = None;
            self.dock_launchpad = None;
            self.dock_genie = None;
            self.close_dock_preview();
            if self.dock.take().is_some() {
                pinfo!("dock: disabled");
            }
        }
        self.sync_dock_win_key_hook();
        self.sync_dock_widgets();
    }

    fn sync_dock_autohide(&mut self, allow_refit: bool) {
        if self.in_selftest || self.selftest.is_some() || self.locked || self.display_off {
            return;
        }
        let instant = self.reduce_motion || self.st.power.saver;
        let hide_tb = self.st.settings.dock_hide_taskbar;
        let Some(d) = self.dock.as_mut() else { return };
        let self_pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
        let has_max =
            services::dock_apps::has_maximized_window_on_monitor(self.monitor.handle, self_pid);
        let transitioned = d.set_auto_tuck(has_max, instant);
        if has_max && hide_tb && (allow_refit || transitioned) {
            crate::dock::ensure_primary_work_area_full();
            services::dock_apps::refit_maximized_windows_on_monitor(self.monitor.handle, self_pid);
        }
        if transitioned {
            self.request_frame();
        }
    }

    fn dock_tray_state(&self) -> crate::dock::DockTrayState {
        let dl_pill = self.st.downloads.pill();
        let weather = self.st.weather.last.as_ref().map(|(w, _)| w);
        crate::dock::DockTrayState {
            hour: self.st.local.hour,
            minute: self.st.local.minute,
            weekday: self.st.local.weekday(),
            day: self.st.local.day,
            month: self.st.local.month,
            use_24h: self.st.settings.use_24h,
            volume_pct: (self.st.volume.level.clamp(0.0, 1.0) * 100.0).round() as u8,
            muted: self.st.volume.muted,
            volume_known: self.st.volume.known,
            has_battery: self.st.power.has_battery,
            battery_pct: self.st.power.percent,
            charging: self.st.power.charging,
            on_ac: self.st.power.on_ac,
            wifi_connected: self.wifi_connected,
            weather_temp_c: weather.map(|w| w.temp_c.round() as i16),
            weather_code: weather.map(|w| w.code),
            tasks_open: self.st.store.tasks.open_count().min(u16::MAX as usize) as u16,
            shelf_count: self.st.store.shelf.items.len().min(u16::MAX as usize) as u16,
            downloads_active: dl_pill.as_ref().map_or(0, |p| p.count.min(u16::MAX as usize) as u16),
            download_progress: dl_pill
                .and_then(|p| p.fraction)
                .map(|f| (f.clamp(0.0, 1.0) * 100.0).round() as u8),
            focus_active: self.st.pomodoro.is_active(),
        }
    }

    /// Push passive `AppState` and island theme changes to the dock and its System Tray Capsule;
    /// rests while locked or display is off and marks dirty only on visible change.
    fn dock_live_state(&self) -> crate::dock::DockLive {
        crate::dock::DockLive {
            ssid: self.wifi_ssid.clone(),
            internet: self.wifi_internet,
            wifi_signal: self.wifi_signal,
            wifi_security: self.wifi_security.clone(),
            bt_name: self.bt_name.clone(),
            bt_battery: self.bt_battery,
            media: self.st.media.as_ref().map(|m| crate::dock::DockMedia {
                title: m.title.clone(),
                artist: if m.artist.is_empty() { m.app_name.clone() } else { m.artist.clone() },
                playing: m.is_playing(),
                can_prev: m.can_prev,
                can_next: m.can_next,
                can_play_pause: m.can_play_pause,
                art: m.art.clone(),
            }),
        }
    }

    fn dock_cc_extra(&self) -> crate::dock::DockCcExtra {
        let mut ai_rows = Vec::new();
        for (id, r) in &self.st.usage.readings {
            if let Some(snap) = &r.snapshot {
                let pct = snap
                    .windows
                    .first()
                    .map(|w| (w.used.clamp(0.0, 1.0) * 100.0).round() as u8)
                    .unwrap_or(0);
                let detail = snap
                    .windows
                    .first()
                    .map(|w| w.label.clone())
                    .or_else(|| snap.plan.clone())
                    .unwrap_or_else(|| "Active".to_string());
                ai_rows.push(crate::dock::DockAiRow {
                    name: id.name().to_string(),
                    pct,
                    detail,
                });
            }
        }
        let sys = self.st.system.latest.as_ref();
        let cpu_pct = sys
            .and_then(|r| r.cpu.as_ref())
            .map(|c| (c.load.clamp(0.0, 1.0) * 100.0).round() as u8);
        crate::dock::DockCcExtra {
            saver: self.st.power.saver,
            cpu_pct: cpu_pct.unwrap_or(0),
            cpu_known: cpu_pct.is_some(),
            power_w: sys.and_then(|r| {
                r.power
                    .as_ref()
                    .map(|p| p.total_w)
                    .or_else(|| r.cpu.as_ref().and_then(|c| c.power_w))
            }),
            battery_secs: services::power::battery_life_seconds(),
            ai_rows,
        }
    }

    fn sync_dock_tray(&mut self) {
        if self.locked || self.display_off {
            return;
        }
        let tray = self.dock_tray_state();
        let live = self.dock_live_state();
        let look = self.dock_look();
        let extra = self.dock_cc_extra();
        let mut changed = false;
        if let Some(d) = self.dock.as_mut() {
            changed |= d.set_tray(tray);
            changed |= d.set_look(look);
        }
        if let Some(s) = self.dock_stack.as_mut() {
            changed |= s.set_look(look);
        }
        if let Some(f) = self.dock_flyout.as_mut() {
            changed |= f.set_tray(tray);
            changed |= f.set_live(live);
            changed |= f.set_extra(extra);
            changed |= f.set_look(look);
        }
        if let Some(lp) = self.dock_launchpad.as_mut() {
            changed |= lp.set_look(look);
            changed |= lp.set_pinned(self.st.settings.dock_pinned.clone());
        }
        if let Some(p) = self.dock_preview.as_mut() {
            changed |= p.set_look(look);
        }
        if let Some(sp) = self.screenshot_popup.as_mut() {
            changed |= sp.set_look(look);
        }
        if changed {
            self.request_frame();
        }
    }

    fn cancel_dock_preview_timers(&self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_OPEN);
            let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_CLOSE);
        }
    }

    fn close_dock_preview(&mut self) {
        self.cancel_dock_preview_timers();
        self.dock_preview_pending = None;
        if self.dock_preview.take().is_some() {
            if let Some(d) = self.dock.as_mut() {
                d.set_preview_open(false);
            }
            self.request_frame();
        }
    }

    fn open_dock_preview_for(&mut self, app: &services::dock_apps::RunningApp, anchor: Rect) {
        if self.locked
            || self.display_off
            || self.fullscreen_hidden
            || self.selftest.is_some()
            || self.dock_stack.is_some()
            || self.dock_flyout.is_some()
            || self.dock_launchpad.is_some()
        {
            self.close_dock_preview();
            return;
        }
        let windows = crate::dock_preview::collect_preview_windows(app, |hwnd| {
            self.dock.as_ref().and_then(|d| d.app_thumb(hwnd))
        });
        if windows.is_empty() {
            self.close_dock_preview();
            return;
        }
        if let Some(p) = self.dock_preview.as_mut() {
            if p.update_windows(&self.monitor, app, windows, anchor) {
                self.request_frame();
                return;
            }
            self.close_dock_preview();
            return;
        }
        let look = self.dock_look();
        let shared = self.gfx.d3d_handles();
        match crate::dock_preview::DockPreview::open(&self.monitor, app, windows, anchor, look, shared) {
            Ok(p) => {
                self.dock_preview = Some(p);
                if let Some(d) = self.dock.as_mut() {
                    d.set_preview_open(true);
                }
                self.request_frame();
            }
            Err(e) => pwarn!("dock preview: couldn't open ({e})"),
        }
    }

    fn on_dock_hover_move(&mut self) {
        let hovered = self.dock.as_ref().and_then(|d| d.hovered_running_app());
        let blocked = self.dock_stack.is_some()
            || self.dock_flyout.is_some()
            || self.dock_launchpad.is_some()
            || self.fullscreen_hidden
            || self.locked
            || self.display_off;
        if blocked {
            self.close_dock_preview();
            return;
        }
        match hovered {
            Some((app, _anchor)) => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_CLOSE);
                }
                if let Some(p) = self.dock_preview.as_ref() {
                    if p.app_key != app.key && self.dock_preview_pending.as_deref() != Some(app.key.as_str()) {
                        // Debounce preview switching while sweeping across dock icons so we never thrash
                        // SetWindowPos + DwmRegisterThumbnail + UpdateLayeredWindow on every hovered slot.
                        self.dock_preview_pending = Some(app.key);
                        unsafe {
                            let _ = SetTimer(self.hwnd, TIMER_DOCK_PREVIEW_OPEN, DOCK_PREVIEW_SWITCH_MS, None);
                        }
                    } else if p.app_key == app.key {
                        self.dock_preview_pending = None;
                        unsafe {
                            let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_OPEN);
                        }
                    }
                } else if self.dock_preview_pending.as_deref() != Some(app.key.as_str()) {
                    self.dock_preview_pending = Some(app.key);
                    unsafe {
                        let _ = SetTimer(self.hwnd, TIMER_DOCK_PREVIEW_OPEN, DOCK_PREVIEW_OPEN_MS, None);
                    }
                }
            }
            None => {
                self.dock_preview_pending = None;
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_OPEN);
                }
                if self.dock_preview.is_some() {
                    unsafe {
                        let _ = SetTimer(self.hwnd, TIMER_DOCK_PREVIEW_CLOSE, DOCK_PREVIEW_CLOSE_MS, None);
                    }
                }
            }
        }
    }

    fn on_dock_hover_leave(&mut self) {
        self.dock_preview_pending = None;
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_OPEN);
        }
        if self.dock_preview.is_some() {
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_DOCK_PREVIEW_CLOSE, DOCK_PREVIEW_CLOSE_MS, None);
            }
        }
    }

    fn sync_dock_preview_apps(&mut self) {
        let Some(key) = self.dock_preview.as_ref().map(|p| p.app_key.clone()) else {
            return;
        };
        let Some((app, anchor)) = self.dock.as_ref().and_then(|d| d.running_app_by_key(&key)) else {
            self.close_dock_preview();
            return;
        };
        let windows = crate::dock_preview::collect_preview_windows(&app, |hwnd| {
            self.dock.as_ref().and_then(|d| d.app_thumb(hwnd))
        });
        if windows.is_empty() {
            self.close_dock_preview();
            return;
        }
        if let Some(p) = self.dock_preview.as_mut() {
            if !p.update_windows(&self.monitor, &app, windows, anchor) {
                self.close_dock_preview();
            } else {
                self.request_frame();
            }
        }
    }

    fn can_animate_dock_flyout(&self) -> bool {
        self.selftest.is_none()
            && !self.reduce_motion
            && !self.st.power.saver
            && !self.locked
            && !self.display_off
            && !self.fullscreen_hidden
    }

    fn reveal_deferred_dock_flyouts(&mut self) {
        if let Some(s) = self.dock_stack.as_mut() {
            s.reveal();
        }
        if let Some(f) = self.dock_flyout.as_mut() {
            f.reveal();
        }
        if let Some(lp) = self.dock_launchpad.as_mut() {
            lp.reveal();
        }
    }

    fn start_flyout_open_genie(&mut self, snap: Option<(crate::gfx::Image, RECT)>, icon_rect: Rect) {
        let Some((img, win_rc)) = snap else {
            self.reveal_deferred_dock_flyouts();
            return;
        };
        let shared = self.gfx.d3d_handles();
        match crate::dock_genie::DockGenie::start_flyout(
            &self.monitor,
            img,
            win_rc,
            icon_rect,
            crate::dock_genie::GenieDir::Restore,
            shared,
        ) {
            Ok(g) => self.dock_genie = Some(g),
            Err(_) => self.reveal_deferred_dock_flyouts(),
        }
    }

    fn start_flyout_close_genie(&mut self, snap: Option<(crate::gfx::Image, RECT)>, icon_rect: Option<Rect>) {
        let (Some((img, win_rc)), Some(ir)) = (snap, icon_rect) else {
            return;
        };
        let shared = self.gfx.d3d_handles();
        if let Ok(g) = crate::dock_genie::DockGenie::start_flyout(
            &self.monitor,
            img,
            win_rc,
            ir,
            crate::dock_genie::GenieDir::Minimize,
            shared,
        ) {
            self.dock_genie = Some(g);
        }
    }

    fn close_dock_stack(&mut self) {
        self.close_dock_stack_with(true);
    }

    fn close_dock_stack_quiet(&mut self) {
        self.close_dock_stack_with(false);
    }

    fn close_dock_stack_with(&mut self, animate: bool) {
        if let Some(mut s) = self.dock_stack.take() {
            let mode = s.mode();
            let was_shown = s.is_shown();
            let icon_rect = self.dock.as_ref().map(|d| d.stack_icon_screen_rect(mode));
            let snap = (animate && was_shown && self.can_animate_dock_flyout())
                .then(|| {
                    let shared = self.gfx.d3d_handles();
                    s.capture_snapshot(clock::mono(), shared)
                })
                .flatten();
            drop(s);
            if snap.is_some() {
                self.start_flyout_close_genie(snap, icon_rect);
            } else if !was_shown {
                self.dock_genie = None;
            }
            if let Some(d) = self.dock.as_mut() {
                d.set_stack_open(false);
            }
            self.sync_dock_click_hook();
            self.request_frame();
        }
    }

    fn close_dock_flyout(&mut self) {
        self.close_dock_flyout_with(true);
    }

    fn close_dock_flyout_quiet(&mut self) {
        self.close_dock_flyout_with(false);
    }

    fn close_dock_flyout_with(&mut self, animate: bool) {
        if let Some(mut f) = self.dock_flyout.take() {
            let view = f.view;
            let was_shown = f.is_shown();
            let icon_rect = self.dock.as_ref().map(|d| d.tray_flyout_icon_screen_rect(view));
            let snap = (animate && was_shown && self.can_animate_dock_flyout())
                .then(|| {
                    let shared = self.gfx.d3d_handles();
                    f.capture_snapshot(clock::mono(), shared)
                })
                .flatten();
            drop(f);
            if snap.is_some() {
                self.start_flyout_close_genie(snap, icon_rect);
            } else if !was_shown {
                self.dock_genie = None;
            }
            if let Some(d) = self.dock.as_mut() {
                d.set_ctrl_open(false);
            }
            self.sync_dock_click_hook();
            self.request_frame();
        }
    }

    fn close_dock_launchpad(&mut self) {
        self.close_dock_launchpad_with(true);
    }

    fn close_dock_launchpad_quiet(&mut self) {
        self.close_dock_launchpad_with(false);
    }

    fn close_dock_launchpad_with(&mut self, animate: bool) {
        if let Some(mut lp) = self.dock_launchpad.take() {
            let was_shown = lp.is_shown();
            let icon_rect = self.dock.as_ref().map(|d| d.launchpad_icon_screen_rect());
            let snap = (animate && was_shown && self.can_animate_dock_flyout())
                .then(|| {
                    let shared = self.gfx.d3d_handles();
                    lp.capture_snapshot(clock::mono(), shared)
                })
                .flatten();
            drop(lp);
            if snap.is_some() {
                self.start_flyout_close_genie(snap, icon_rect);
            } else if !was_shown {
                self.dock_genie = None;
            }
            if let Some(d) = self.dock.as_mut() {
                d.set_launchpad_open(false);
            }
            self.sync_dock_click_hook();
            self.request_frame();
        }
    }

    fn close_dock_popovers(&mut self) {
        self.close_dock_stack();
        self.close_dock_flyout();
        self.close_dock_launchpad();
        self.close_dock_preview();
        self.sync_dock_click_hook();
    }

    fn close_dock_popovers_quiet(&mut self) {
        self.close_dock_stack_quiet();
        self.close_dock_flyout_quiet();
        self.close_dock_launchpad_quiet();
        self.close_dock_preview();
        self.sync_dock_click_hook();
    }

    fn open_dock_control_center(&mut self, anchor_rect: Rect, view: crate::dock::CcView) {
        if view != crate::dock::CcView::Calendar {
            let d = services::network::query_details();
            self.wifi_connected = Some(d.connected);
            if let Some(s) = d.ssid {
                self.wifi_ssid = s;
            } else if !d.connected {
                self.wifi_ssid.clear();
            }
            self.wifi_internet = Some(d.internet);
            self.wifi_signal = d.signal_pct;
            self.wifi_security = d.security;
        }
        let look = self.dock_look();
        let tray = self.dock_tray_state();
        let live = self.dock_live_state();
        let shared = self.gfx.d3d_handles();
        match crate::dock::DockControlCenter::open(&self.monitor, anchor_rect, tray, live, look, shared.clone()) {
            Ok(mut f) => {
                let _ = f.set_extra(self.dock_cc_extra());
                if view != crate::dock::CcView::Main {
                    f.set_view(view);
                }
                let icon_rect = self
                    .dock
                    .as_ref()
                    .map(|d| d.tray_flyout_icon_screen_rect(view))
                    .unwrap_or(anchor_rect);
                let animate = self.can_animate_dock_flyout();
                let snap = if animate {
                    f.set_defer_show(true);
                    f.sync_glass(!self.fullscreen_on, &self.sink, self.monitor.handle, shared.clone());
                    f.capture_snapshot(clock::mono(), shared)
                } else {
                    None
                };
                self.dock_flyout = Some(f);
                if let Some(d) = self.dock.as_mut() {
                    d.set_ctrl_open(true);
                }
                if animate {
                    self.start_flyout_open_genie(snap, icon_rect);
                }
                self.sync_dock_click_hook();
                self.request_frame();
            }
            Err(e) => pwarn!("dock control center: couldn't open ({e})"),
        }
    }

    pub(crate) fn has_dock_popover_open(&self) -> bool {
        self.dock_flyout.is_some() || self.dock_stack.is_some() || self.dock_launchpad.is_some()
    }

    fn is_our_foreground_window(&self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() {
            return false;
        }
        fg == self.hwnd
            || self.dock.as_ref().is_some_and(|d| d.hwnd == fg)
            || self.dock_flyout.as_ref().is_some_and(|f| f.hwnd == fg)
            || self.dock_stack.as_ref().is_some_and(|s| s.hwnd == fg)
            || self.dock_launchpad.as_ref().is_some_and(|lp| lp.hwnd == fg)
            || self.settings_win.as_ref().is_some_and(|w| w.hwnd == fg)
    }

    pub(crate) fn is_screen_point_in_dock_or_popovers(&self, pt: POINT) -> bool {
        let in_hwnd = |hwnd: HWND| -> bool {
            if hwnd.is_invalid() {
                return false;
            }
            let mut rc = RECT::default();
            unsafe {
                if GetWindowRect(hwnd, &mut rc).is_ok() {
                    pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom
                } else {
                    false
                }
            }
        };

        if let Some(d) = self.dock.as_ref() {
            if in_hwnd(d.hwnd) {
                return true;
            }
        }
        if let Some(f) = self.dock_flyout.as_ref() {
            if in_hwnd(f.hwnd) {
                return true;
            }
        }
        if let Some(s) = self.dock_stack.as_ref() {
            if in_hwnd(s.hwnd) {
                return true;
            }
        }
        if let Some(lp) = self.dock_launchpad.as_ref() {
            if in_hwnd(lp.hwnd) {
                return true;
            }
        }
        false
    }

    pub(crate) fn on_dock_outside_click(&mut self, pt: POINT) {
        if !self.has_dock_popover_open() {
            return;
        }
        if self.is_screen_point_in_dock_or_popovers(pt) {
            return;
        }
        if self.dock_flyout.as_mut().is_some_and(|f| f.owns_tray_popup_point(pt)) {
            return;
        }
        self.close_dock_popovers();
    }

    fn sync_dock_click_hook(&mut self) {
        let needed = self.has_dock_popover_open();
        if needed && self.dock_click_hook.is_none() {
            let hook = unsafe {
                SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(dock_ll_mouse_proc),
                    None,
                    0,
                )
            };
            match hook {
                Ok(h) => self.dock_click_hook = Some(h),
                Err(e) => crate::pwarn!("dock outside click hook failed: {e}"),
            }
        } else if !needed {
            if let Some(h) = self.dock_click_hook.take() {
                unsafe {
                    let _ = UnhookWindowsHookEx(h);
                }
            }
        }
    }

    fn sync_dock_win_key_hook(&mut self) {
        let needed = !self.in_selftest && self.dock.is_some();
        if needed && self.dock_win_key_hook.is_none() {
            WIN_KEY_HELPER.store(self.helper.0 as isize, std::sync::atomic::Ordering::Relaxed);
            let (tx, rx) = std::sync::mpsc::sync_channel::<std::result::Result<u32, windows::core::Error>>(1);
            let spawned = std::thread::Builder::new()
                .name("halo-win-key".into())
                .stack_size(64 * 1024)
                .spawn(move || unsafe {
                    use windows::Win32::System::Threading::GetCurrentThreadId;
                    let mut msg = MSG::default();
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    match SetWindowsHookExW(WH_KEYBOARD_LL, Some(dock_ll_key_proc), None, 0) {
                        Ok(hook) => {
                            let _ = tx.send(Ok(GetCurrentThreadId()));
                            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                            let _ = UnhookWindowsHookEx(hook);
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e));
                        }
                    }
                });
            match spawned {
                Ok(thread) => match rx.recv() {
                    Ok(Ok(tid)) => {
                        self.dock_win_key_hook = Some(DockWinKeyHook { tid, thread: Some(thread) });
                    }
                    Ok(Err(e)) => {
                        crate::pwarn!("dock win-key hook failed: {e}");
                        let _ = thread.join();
                    }
                    Err(e) => {
                        crate::pwarn!("dock win-key hook channel failed: {e}");
                        let _ = thread.join();
                    }
                },
                Err(e) => crate::pwarn!("dock win-key hook thread failed: {e}"),
            }
        } else if !needed {
            self.unhook_dock_win_key();
        }
    }

    fn unhook_dock_win_key(&mut self) {
        WIN_KEY_DOWN.store(false, std::sync::atomic::Ordering::SeqCst);
        WIN_KEY_COMBO.store(false, std::sync::atomic::Ordering::SeqCst);
        WIN_KEY_PASSED.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = self.dock_win_key_hook.take();
    }

    fn toggle_dock_launchpad(&mut self) {
        self.close_dock_stack_quiet();
        self.close_dock_flyout_quiet();
        if self.dock_launchpad.is_some() {
            self.close_dock_launchpad();
        } else {
            if let Some(d) = self.dock.as_ref() {
                services::dock_apps::merge_live_apps_into_launchpad(d.apps());
            }
            let look = self.dock_look();
            let shared = self.gfx.d3d_handles();
            let pinned = self.st.settings.dock_pinned.clone();
            match crate::dock::DockLaunchpad::open(&self.monitor, pinned, look, shared.clone()) {
                Ok(mut lp) => {
                    let icon_rect = self
                        .dock
                        .as_ref()
                        .map(|d| d.launchpad_icon_screen_rect())
                        .unwrap_or(Rect::new(
                            self.monitor.rect.left as f32 + 64.0,
                            self.monitor.rect.bottom as f32 - 58.0,
                            44.0,
                            44.0,
                        ));
                    let animate = self.can_animate_dock_flyout();
                    let snap = if animate {
                        lp.set_defer_show(true);
                        lp.sync_glass(!self.fullscreen_on, &self.sink, self.monitor.handle, shared.clone());
                        lp.capture_snapshot(clock::mono(), shared)
                    } else {
                        None
                    };
                    self.dock_launchpad = Some(lp);
                    if let Some(d) = self.dock.as_mut() {
                        d.set_launchpad_open(true);
                    }
                    if animate {
                        self.start_flyout_open_genie(snap, icon_rect);
                    }
                    self.sync_dock_click_hook();
                    self.request_frame();
                }
                Err(e) => pwarn!("dock launchpad: couldn't open ({e})"),
            }
        }
    }

    fn refresh_dock_apps(&mut self) {
        if self.locked || self.display_off {
            return;
        }
        let prev_rec = self.st.settings.dock_recent.clone();
        let mut changed = false;
        if let (Some(d), Some(w)) = (self.dock.as_mut(), self.dock_apps.as_mut()) {
            let apps = w.refresh_with_pinned_and_recent(
                &self.st.settings.dock_pinned,
                &mut self.st.settings.dock_recent,
            );
            changed = d.set_apps(apps) | d.refresh_trash_stats();
        }
        if self.st.settings.dock_recent != prev_rec {
            self.save_settings();
        }
        self.sync_dock_autohide(true);
        if changed {
            self.request_frame();
        }
        self.sync_dock_preview_apps();
    }

    fn paint_dock_genie_if_needed(&mut self, dt: f32) {
        if self.dock_genie.is_none() {
            return;
        }
        let instant = self.reduce_motion || self.st.power.saver;
        let shared = self.gfx.d3d_handles();
        let mut finished = false;
        let mut landed = false;
        if let Some(g) = self.dock_genie.as_mut() {
            if instant || self.fullscreen_hidden || !g.tick_and_paint(dt, shared) {
                finished = true;
            } else if g.take_landed() {
                landed = true;
            }
        }
        if landed {
            self.reveal_deferred_dock_flyouts();
            if let Some(g) = self.dock_genie.as_ref() {
                g.raise_topmost();
            }
        }
        if finished {
            self.reveal_deferred_dock_flyouts();
            self.dock_genie = None;
            if std::mem::take(&mut self.dock_apps_deferred) {
                self.refresh_dock_apps();
            }
            self.sync_dock_autohide(true);
        }
    }

    fn dock_moving(&self) -> bool {
        self.dock.as_ref().is_some_and(|d| d.needs_frame())
            || self.dock_stack.as_ref().is_some_and(|s| s.needs_frame())
            || self.dock_flyout.as_ref().is_some_and(|f| f.needs_frame())
            || self.dock_launchpad.as_ref().is_some_and(|lp| lp.needs_frame())
            || self.dock_preview.as_ref().is_some_and(|p| p.needs_frame())
            || self.screenshot_popup.as_ref().is_some_and(|sp| sp.needs_frame())
            || self.dock_widgets.as_ref().is_some_and(|w| w.needs_frame())
            || self.dock_genie.is_some()
    }

    fn paint_dock_if_needed(&mut self, now: f64, dt: f32, _deferred: &mut Vec<Deferred>) {
        let shared = self.gfx.d3d_handles();
        let copy_on = self.selftest.is_none()
            && !self.locked
            && !self.display_off
            && !self.fullscreen_on
            && !self.fullscreen_hidden;
        let snow_paused = self.locked
            || self.display_off
            || self.st.power.saver
            || self.reduce_motion
            || self.selftest.is_some();
        if let Some(d) = self.dock.as_mut() {
            d.set_snow_paused(snow_paused);
            d.sync_glass(copy_on, &self.sink, self.monitor.handle, shared.clone());
        }
        if let Some(s) = self.dock_stack.as_mut() {
            s.sync_glass(copy_on, &self.sink, self.monitor.handle, shared.clone());
        }
        if let Some(f) = self.dock_flyout.as_mut() {
            f.sync_glass(copy_on, &self.sink, self.monitor.handle, shared.clone());
        }
        if let Some(lp) = self.dock_launchpad.as_mut() {
            lp.sync_glass(copy_on, &self.sink, self.monitor.handle, shared.clone());
            lp.sync_catalog();
        }
        if !self.dock_moving() {
            return;
        }
        let instant = self.reduce_motion || self.st.power.saver;
        if let Some(d) = self.dock.as_mut() {
            if d.needs_frame() {
                d.paint(now, dt, instant, shared.clone());
            }
        }
        if let Some(s) = self.dock_stack.as_mut() {
            if s.needs_frame() {
                s.paint(now, dt, shared.clone());
            }
        }
        if let Some(f) = self.dock_flyout.as_mut() {
            if f.needs_frame() {
                f.paint(now, dt, shared.clone());
            }
        }
        if let Some(lp) = self.dock_launchpad.as_mut() {
            if lp.needs_frame() {
                lp.paint(now, dt, shared.clone());
            }
        }
        if let Some(p) = self.dock_preview.as_mut() {
            if p.needs_frame() {
                p.paint(shared.clone());
            }
        }
        if let Some(sp) = self.screenshot_popup.as_mut() {
            if sp.needs_frame() {
                sp.paint(shared.clone());
            }
        }
        let look = self.dock_look();
        let need_widgets_paint = self.dock_widgets.as_mut().is_some_and(|w| {
            !self.locked && !self.display_off && (w.needs_frame() || w.check_periodic_tick())
        });
        let mut sync_timers = false;
        if need_widgets_paint {
            let live_widgets = self.dock_widget_live_data();
            if let Some(w) = self.dock_widgets.as_mut() {
                let was_sec = w.has_second_tick_widget();
                let was_lyrics = w.has_live_lyrics();
                let _ = w.set_live_data(live_widgets);
                sync_timers = was_sec != w.has_second_tick_widget() || was_lyrics != w.has_live_lyrics();
                w.paint(&self.monitor, look);
            }
        }
        if sync_timers {
            self.sync_widget_sec_timer();
            self.sync_widget_anim_timer();
        }
    }

    fn handle_dock_window(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, deferred: &mut Vec<Deferred>) -> Option<LRESULT> {
        let instant = self.reduce_motion || self.st.power.saver;
        let (res, act) = self.dock.as_mut()?.handle_message(hwnd, msg, wp, lp, instant);
        match msg {
            WM_MOUSEMOVE => self.on_dock_hover_move(),
            WM_MOUSELEAVE => self.on_dock_hover_leave(),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => self.close_dock_preview(),
            _ => {}
        }
        match act {
            crate::dock::DockAction::None => {}
            crate::dock::DockAction::RequestFrame => self.request_frame(),
            crate::dock::DockAction::OpenLaunchpad => {
                self.toggle_dock_launchpad();
            }
            crate::dock::DockAction::ToggleIsland => {
                self.close_dock_popovers();
                if self.expanded {
                    self.collapse();
                } else {
                    self.expand_from_dock();
                }
                self.request_frame();
            }
            crate::dock::DockAction::OpenPage(pk) => {
                self.close_dock_popovers();
                self.st.page = pk;
                self.expand_from_dock();
                self.request_frame();
            }
            crate::dock::DockAction::OpenSettings => {
                self.close_dock_popovers();
                self.collapse();
                self.open_settings_window(Some(Section::Dock), deferred);
            }
            crate::dock::DockAction::ToggleAppWindow { hwnd: target, minimized, focused, icon_rect, launch } => {
                let target = unsafe {
                    let r = GetAncestor(target, GA_ROOT);
                    if r.is_invalid() { target } else { r }
                };
                // Stale/destroyed HWND (e.g. app closed or hid to tray between dock refreshes):
                // fall back to launching the app spec instead of silently doing nothing.
                if target.is_invalid() || !unsafe { IsWindow(target).as_bool() } {
                    self.close_dock_popovers();
                    if let Some(spec) = launch {
                        crate::shell::open_dock_spec(&spec);
                    }
                    self.request_frame();
                    return res;
                }
                let live_visible = unsafe { IsWindowVisible(target).as_bool() };
                let live_minimized = unsafe { IsIconic(target).as_bool() } || !live_visible;
                let live_focused = if live_minimized {
                    false
                } else {
                    let fg = unsafe { GetForegroundWindow() };
                    if fg.is_invalid() {
                        focused
                    } else {
                        let mut fg_pid = 0u32;
                        let self_pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
                        unsafe {
                            let _ = GetWindowThreadProcessId(fg, Some(&mut fg_pid));
                        }
                        if fg_pid == self_pid {
                            focused
                        } else {
                            let fg_root = unsafe {
                                let r = GetAncestor(fg, GA_ROOTOWNER);
                                if r.is_invalid() { fg } else { r }
                            };
                            fg == target || fg_root == target
                        }
                    }
                };
                let _ = minimized;
                if (live_focused && !live_minimized) || live_minimized {
                    self.close_dock_popovers_quiet();
                    self.dock_genie = None;
                } else {
                    self.close_dock_popovers();
                }
                if live_focused && !live_minimized {
                    // Clicking the already-focused app minimizes it with Genie and caches its window thumbnail + rect.
                    // Reuse pre-sampled thumbnail (`halo-genie-sampler` on dock hover) first for 0.0 ms UI-thread stall!
                    services::dock_apps::suppress_minimize_genie(target);
                    let mut started_genie = false;
                    let pre_sampled = self.dock.as_ref().and_then(|d| {
                        let img = d.app_thumb(target)?;
                        let rc = crate::dock_genie::live_window_rect(target).or_else(|| d.app_thumb_rect(target))?;
                        Some((img, rc))
                    });
                    if let Some((img, win_rc)) = pre_sampled.or_else(|| crate::dock_genie::capture_window(target)) {
                        if let Some(d) = self.dock.as_mut() {
                            d.set_app_thumb_with_rect(target, img.clone(), win_rc);
                        }
                        if !instant {
                            let shared = self.gfx.d3d_handles();
                            if let Ok(g) = crate::dock_genie::DockGenie::start(
                                &self.monitor,
                                img,
                                win_rc,
                                icon_rect,
                                crate::dock_genie::GenieDir::Minimize,
                                shared,
                            ) {
                                self.dock_genie = Some(g.with_dwm_reenable(target));
                                started_genie = true;
                            }
                        }
                        self.request_frame();
                    }
                    let minimized_ok = if started_genie {
                        crate::dock_genie::minimize_window_begin_no_dwm(target)
                    } else {
                        crate::dock_genie::minimize_window_no_dwm(target)
                    };
                    if !minimized_ok {
                        self.dock_genie = None;
                    }
                } else if live_minimized {
                    // Clicking a minimized app restores it with a single continuous Genie (real window stays
                    // hidden until the Genie expansion lands, then cross-dissolves seamlessly).
                    let cached_thumb = self.dock.as_ref().and_then(|d| d.app_thumb(target));
                    let target_rc = self
                        .dock
                        .as_ref()
                        .and_then(|d| d.app_thumb_rect(target))
                        .or_else(|| crate::dock_genie::restored_window_rect(target));
                    if !instant {
                        if let (Some(img), Some(win_rc)) = (cached_thumb, target_rc) {
                            let shared = self.gfx.d3d_handles();
                            if let Ok(g) = crate::dock_genie::DockGenie::start(
                                &self.monitor,
                                img,
                                win_rc,
                                icon_rect,
                                crate::dock_genie::GenieDir::Restore,
                                shared,
                            ) {
                                self.dock_genie = Some(g.with_restore_target(target));
                                self.request_frame();
                                return res;
                            }
                        }
                    }
                    crate::dock_genie::restore_window_no_dwm(target);
                } else {
                    services::dock_apps::focus_window(target);
                }
            }
            crate::dock::DockAction::LaunchPinnedApp(spec) => {
                self.close_dock_popovers();
                let instant = self.reduce_motion || self.st.power.saver;
                if let Some(d) = self.dock.as_mut() {
                    d.trigger_launch(&spec, instant);
                }
                self.request_frame();
                crate::shell::open_dock_spec(&spec);
            }
            crate::dock::DockAction::ToggleSpacesStack(icon_rect) => {
                self.close_dock_flyout_quiet();
                self.close_dock_launchpad_quiet();
                if self.dock_stack.as_ref().is_some_and(|s| s.mode() == crate::dock::StackMode::Spaces) {
                    self.close_dock_stack();
                } else {
                    self.close_dock_stack_quiet();
                    let look = self.dock_look();
                    let shared = self.gfx.d3d_handles();
                    match crate::dock::DockStack::open_spaces(&self.monitor, icon_rect, look, shared.clone()) {
                        Ok(mut s) => {
                            let animate = self.can_animate_dock_flyout();
                            let snap = if animate {
                                s.set_defer_show(true);
                                s.sync_glass(!self.fullscreen_on, &self.sink, self.monitor.handle, shared.clone());
                                s.capture_snapshot(clock::mono(), shared)
                            } else {
                                None
                            };
                            self.dock_stack = Some(s);
                            if animate {
                                self.start_flyout_open_genie(snap, icon_rect);
                            }
                            self.sync_dock_click_hook();
                            self.request_frame();
                        }
                        Err(e) => pwarn!("spaces stack: couldn't open ({e})"),
                    }
                }
            }
            crate::dock::DockAction::ToggleFolderStack { path, icon_rect } => {
                self.close_dock_flyout_quiet();
                self.close_dock_launchpad_quiet();
                if self.dock_stack.as_ref().is_some_and(|s| s.mode() == crate::dock::StackMode::Folder) {
                    self.close_dock_stack();
                } else {
                    self.close_dock_stack_quiet();
                    let look = self.dock_look();
                    let shared = self.gfx.d3d_handles();
                    match crate::dock::DockStack::open_folder(&self.monitor, icon_rect, look, shared.clone(), &path) {
                        Ok(mut s) => {
                            let animate = self.can_animate_dock_flyout();
                            let snap = if animate {
                                s.set_defer_show(true);
                                s.sync_glass(!self.fullscreen_on, &self.sink, self.monitor.handle, shared.clone());
                                s.capture_snapshot(clock::mono(), shared)
                            } else {
                                None
                            };
                            self.dock_stack = Some(s);
                            if animate {
                                self.start_flyout_open_genie(snap, icon_rect);
                            }
                            self.sync_dock_click_hook();
                            self.request_frame();
                        }
                        Err(e) => pwarn!("folder stack: couldn't open ({e})"),
                    }
                }
            }
            crate::dock::DockAction::ToggleDownloadsStack(icon_rect) => {
                self.close_dock_flyout_quiet();
                self.close_dock_launchpad_quiet();
                if self.dock_stack.as_ref().is_some_and(|s| s.mode() == crate::dock::StackMode::Downloads) {
                    self.close_dock_stack();
                } else {
                    self.close_dock_stack_quiet();
                    let look = self.dock_look();
                    let shared = self.gfx.d3d_handles();
                    match crate::dock::DockStack::open(&self.monitor, icon_rect, look, shared.clone()) {
                        Ok(mut s) => {
                            let animate = self.can_animate_dock_flyout();
                            let snap = if animate {
                                s.set_defer_show(true);
                                s.sync_glass(!self.fullscreen_on, &self.sink, self.monitor.handle, shared.clone());
                                s.capture_snapshot(clock::mono(), shared)
                            } else {
                                None
                            };
                            self.dock_stack = Some(s);
                            if let Some(d) = self.dock.as_mut() {
                                d.set_stack_open(true);
                            }
                            if animate {
                                self.start_flyout_open_genie(snap, icon_rect);
                            }
                            self.sync_dock_click_hook();
                            self.request_frame();
                        }
                        Err(e) => pwarn!("dock stack: couldn't open ({e})"),
                    }
                }
            }
            crate::dock::DockAction::ToggleRecycleBinStack(icon_rect) => {
                self.close_dock_flyout_quiet();
                self.close_dock_launchpad_quiet();
                if self.dock_stack.as_ref().is_some_and(|s| s.mode() == crate::dock::StackMode::RecycleBin) {
                    self.close_dock_stack();
                } else {
                    self.close_dock_stack_quiet();
                    let look = self.dock_look();
                    let shared = self.gfx.d3d_handles();
                    match crate::dock::DockStack::open_recycle_bin(&self.monitor, icon_rect, look, shared.clone()) {
                        Ok(mut s) => {
                            let animate = self.can_animate_dock_flyout();
                            let snap = if animate {
                                s.set_defer_show(true);
                                s.sync_glass(!self.fullscreen_on, &self.sink, self.monitor.handle, shared.clone());
                                s.capture_snapshot(clock::mono(), shared)
                            } else {
                                None
                            };
                            self.dock_stack = Some(s);
                            if let Some(d) = self.dock.as_mut() {
                                d.set_stack_open(true);
                            }
                            if animate {
                                self.start_flyout_open_genie(snap, icon_rect);
                            }
                            self.sync_dock_click_hook();
                            self.request_frame();
                        }
                        Err(e) => pwarn!("recycle bin stack: couldn't open ({e})"),
                    }
                }
            }
            crate::dock::DockAction::CloseAppWindow(target_hwnd) => {
                self.close_dock_popovers();
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        target_hwnd,
                        windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            crate::dock::DockAction::AdjustVolume(delta) => {
                if let Some(svc) = self.services.as_ref() {
                    svc.adjust_volume(delta);
                }
            }
            crate::dock::DockAction::ToggleControlCenter(anchor_rect) => {
                self.close_dock_stack_quiet();
                self.close_dock_launchpad_quiet();
                if let Some(f) = self.dock_flyout.as_mut() {
                    if f.view == crate::dock::CcView::Main {
                        self.close_dock_flyout();
                    } else {
                        f.set_view(crate::dock::CcView::Main);
                        self.request_frame();
                    }
                } else {
                    self.open_dock_control_center(anchor_rect, crate::dock::CcView::Main);
                }
            }
            crate::dock::DockAction::ToggleTray(anchor_rect) => {
                self.close_dock_stack_quiet();
                self.close_dock_launchpad_quiet();
                if let Some(f) = self.dock_flyout.as_mut() {
                    if f.view == crate::dock::CcView::Tray {
                        self.close_dock_flyout();
                    } else {
                        f.set_view(crate::dock::CcView::Tray);
                        self.request_frame();
                    }
                } else {
                    self.open_dock_control_center(anchor_rect, crate::dock::CcView::Tray);
                }
            }
            crate::dock::DockAction::ToggleCalendar(anchor_rect) => {
                self.close_dock_stack_quiet();
                self.close_dock_launchpad_quiet();
                if let Some(f) = self.dock_flyout.as_mut() {
                    if f.view == crate::dock::CcView::Calendar {
                        self.close_dock_flyout();
                    } else {
                        f.set_view(crate::dock::CcView::Calendar);
                        self.request_frame();
                    }
                } else {
                    self.open_dock_control_center(anchor_rect, crate::dock::CcView::Calendar);
                }
            }
            crate::dock::DockAction::ShowMenu(pt, tucked, target) => {
                self.close_dock_popovers();
                deferred.push(Deferred::DockMenu(pt, tucked, target));
            }
            crate::dock::DockAction::DropToShelf(paths) => {
                self.close_dock_popovers();
                let n = self.st.store.shelf.add_paths(&paths, self.st.unix);
                for p in &paths {
                    self.st.cmds.push(Command::LoadThumb(p.clone()));
                }
                self.st.save();
                self.st.mascot.greet(self.st.now);
                self.st.page = PageKind::Shelf;
                self.expand_from_dock();
                self.sync_dock_tray();
                self.request_frame();
                pinfo!("dock shelf drop: {n} new item(s)");
            }
            crate::dock::DockAction::DropToRecycleBin(paths) => {
                self.close_dock_popovers();
                crate::shell::recycle_files_and_notify(&paths, Some(self.sink.clone()));
                self.request_frame();
            }
            crate::dock::DockAction::OpenFilesWithApp { hwnd: target, exe, files } => {
                self.close_dock_popovers();
                crate::shell::open_with_exe(exe.as_deref(), &files);
                services::dock_apps::focus_window(target);
            }
            crate::dock::DockAction::ReorderPinned(new_order) => {
                if !new_order.is_empty() && self.st.settings.dock_pinned != new_order {
                    self.st.settings.dock_pinned = new_order;
                    self.save_settings();
                    if let Some(w) = self.settings_win.as_mut() {
                        w.view.dirty = true;
                        self.paint_settings(deferred);
                    }
                }
                self.request_frame();
            }
            crate::dock::DockAction::RemovePinnedApp(spec) => {
                let before = self.st.settings.clone();
                self.st.settings.dock_pinned.retain(|p| !p.eq_ignore_ascii_case(&spec));
                if self.st.settings.dock_pinned != before.dock_pinned {
                    self.settings_changed(&before);
                    self.save_settings();
                    if let Some(w) = self.settings_win.as_mut() {
                        w.view.dirty = true;
                        self.paint_settings(deferred);
                    }
                }
                self.request_frame();
            }
        }
        res
    }

    fn handle_dock_stack_window(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let (res, act) = self.dock_stack.as_mut()?.handle_message(hwnd, msg, wp, lp);
        match act {
            crate::dock::StackAction::None => {}
            crate::dock::StackAction::RequestFrame => self.request_frame(),
            crate::dock::StackAction::OpenPath(path) => {
                self.close_dock_stack();
                crate::shell::open(&path);
            }
            crate::dock::StackAction::SpacesCmd(cmd) => {
                self.close_dock_stack();
                crate::shell::spaces_action(&cmd);
            }
            crate::dock::StackAction::EmptyRecycleBin => {
                self.close_dock_stack();
                crate::shell::empty_recycle_bin_now(self.hwnd, Some(self.sink.clone()));
            }
            crate::dock::StackAction::OpenRecycleBin => {
                self.close_dock_stack();
                crate::shell::open_system_uri("shell:RecycleBinFolder");
            }
            crate::dock::StackAction::Close => self.close_dock_stack(),
        }
        res
    }

    pub(super) fn on_clipboard_image(&mut self) {
        if self.locked || self.display_off || self.selftest.is_some() {
            return;
        }
        if self.fullscreen_hidden {
            self.pending_clip_image = true;
            return;
        }
        self.pending_clip_image = false;
        let seq = services::clipboard::sequence_number();
        if seq != 0 && seq == self.last_clip_image_seq {
            return;
        }
        let Some(img) = services::clipboard::read_image(self.helper) else {
            return;
        };
        if img.width < 16 || img.height < 16 {
            return;
        }
        self.last_clip_image_seq = seq;
        let dock_on = self.st.settings.dock_enabled && self.dock.is_some();
        if let Some(sp) = self.screenshot_popup.as_mut() {
            sp.replace_image(&self.monitor, dock_on, img);
        } else {
            let look = self.dock_look();
            let shared = self.gfx.d3d_handles();
            match crate::screenshot_popup::ScreenshotPopup::open(&self.monitor, dock_on, img, look, shared) {
                Ok(sp) => self.screenshot_popup = Some(sp),
                Err(e) => {
                    pwarn!("screenshot popup: couldn't open ({e})");
                    return;
                }
            }
        }
        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS, SCREENSHOT_DISMISS_MS, None);
        }
        self.request_frame();
    }

    fn close_screenshot_popup(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS);
        }
        if self.screenshot_popup.take().is_some() {
            self.request_frame();
        }
    }

    fn save_screenshot_popup(&self) -> std::result::Result<std::path::PathBuf, String> {
        let sp = self.screenshot_popup.as_ref().ok_or_else(|| "no screenshot".to_string())?;
        let img = sp.image();
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let name = crate::screenshot_popup::format_filename(
            st.wYear as i32,
            st.wMonth as u32,
            st.wDay as u32,
            st.wHour as u32,
            st.wMinute as u32,
            st.wSecond as u32,
        );
        let dir = paths::screenshots_dir();
        let mut path = dir.join(&name);
        if path.exists() {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Halo");
            for i in 1u32..=99 {
                let cand = dir.join(format!("{stem}-{i}.png"));
                if !cand.exists() {
                    path = cand;
                    break;
                }
            }
        }
        crate::png::save_rgba(&path, img.width, img.height, &img.rgba)?;
        Ok(path)
    }

    fn handle_screenshot_popup_window(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        deferred: &mut Vec<Deferred>,
    ) -> Option<LRESULT> {
        let (res, act) = self.screenshot_popup.as_mut()?.handle_message(hwnd, msg, wp, lp);
        match act {
            crate::screenshot_popup::ShotAction::None => {}
            crate::screenshot_popup::ShotAction::RequestFrame => self.request_frame(),
            crate::screenshot_popup::ShotAction::MouseEnter => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS);
                }
                self.request_frame();
            }
            crate::screenshot_popup::ShotAction::MouseLeave => {
                unsafe {
                    let _ = SetTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS, SCREENSHOT_LEAVE_MS, None);
                }
                self.request_frame();
            }
            crate::screenshot_popup::ShotAction::Dismiss => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS);
                }
                deferred.push(Deferred::CloseScreenshotPopup);
            }
            crate::screenshot_popup::ShotAction::Save => match self.save_screenshot_popup() {
                Ok(path) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS);
                    }
                    deferred.push(Deferred::CloseScreenshotPopup);
                    self.st.notify(Icon::Camera, palette::GREEN, "Screenshot saved", name, 3.0, None);
                    self.request_frame();
                }
                Err(e) => pwarn!("screenshot save failed: {e}"),
            },
            crate::screenshot_popup::ShotAction::PinShelf => match self.save_screenshot_popup() {
                Ok(path) => {
                    let path_str = path.to_string_lossy().into_owned();
                    let n = self.st.store.shelf.add_paths(&[path_str], self.st.unix);
                    self.save_now();
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS);
                    }
                    deferred.push(Deferred::CloseScreenshotPopup);
                    self.st.notify(
                        Icon::Camera,
                        palette::BLUE,
                        if n > 0 { "Pinned to Shelf" } else { "Already on Shelf" },
                        "Saved to Pictures\\Screenshots",
                        3.0,
                        Some(NoticeAction::OpenPage(PageKind::Shelf)),
                    );
                    self.request_frame();
                }
                Err(e) => pwarn!("screenshot shelf pin failed: {e}"),
            },
            crate::screenshot_popup::ShotAction::Open => match self.save_screenshot_popup() {
                Ok(path) => {
                    let path_str = path.to_string_lossy().into_owned();
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_SCREENSHOT_DISMISS);
                    }
                    deferred.push(Deferred::CloseScreenshotPopup);
                    crate::shell::open(&path_str);
                }
                Err(e) => pwarn!("screenshot open failed: {e}"),
            },
        }
        res
    }

    fn handle_dock_preview_window(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let (res, act) = self.dock_preview.as_mut()?.handle_message(hwnd, msg, wp, lp);
        match act {
            crate::dock_preview::PreviewAction::None => {}
            crate::dock_preview::PreviewAction::RequestFrame => self.request_frame(),
            crate::dock_preview::PreviewAction::MouseEnter => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_CLOSE);
                }
                self.request_frame();
            }
            crate::dock_preview::PreviewAction::MouseLeave => {
                unsafe {
                    let _ = SetTimer(self.hwnd, TIMER_DOCK_PREVIEW_CLOSE, DOCK_PREVIEW_CLOSE_MS, None);
                }
                self.request_frame();
            }
            crate::dock_preview::PreviewAction::FocusWindow { hwnd: target, minimized, icon_rect } => {
                self.close_dock_preview();
                self.dock_genie = None;
                let instant = self.reduce_motion || self.st.power.saver;
                if minimized {
                    let cached_thumb = self.dock.as_ref().and_then(|d| d.app_thumb(target));
                    let target_rc = self
                        .dock
                        .as_ref()
                        .and_then(|d| d.app_thumb_rect(target))
                        .or_else(|| crate::dock_genie::restored_window_rect(target));
                    if !instant {
                        if let (Some(img), Some(win_rc)) = (cached_thumb, target_rc) {
                            let shared = self.gfx.d3d_handles();
                            if let Ok(g) = crate::dock_genie::DockGenie::start(
                                &self.monitor,
                                img,
                                win_rc,
                                icon_rect,
                                crate::dock_genie::GenieDir::Restore,
                                shared,
                            ) {
                                self.dock_genie = Some(g.with_restore_target(target));
                                self.request_frame();
                                return res;
                            }
                        }
                    }
                    crate::dock_genie::restore_window_no_dwm(target);
                } else {
                    services::dock_apps::focus_window(target);
                }
            }
            crate::dock_preview::PreviewAction::CloseWindow(target) => {
                unsafe {
                    let _ = PostMessageW(target, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                if let (Some(d), Some(w)) = (self.dock.as_mut(), self.dock_apps.as_mut()) {
                    let apps = w.refresh_with_pinned_and_recent(
                        &self.st.settings.dock_pinned,
                        &mut self.st.settings.dock_recent,
                    );
                    let _ = d.set_apps(apps);
                }
                self.sync_dock_preview_apps();
                self.request_frame();
            }
            crate::dock_preview::PreviewAction::Dismiss => self.close_dock_preview(),
        }
        res
    }

    fn handle_dock_flyout_window(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let (res, act) = self.dock_flyout.as_mut()?.handle_message(hwnd, msg, wp, lp);
        match act {
            crate::dock::FlyoutAction::None => {}
            crate::dock::FlyoutAction::RequestFrame => self.request_frame(),
            crate::dock::FlyoutAction::SetVolume(target) => {
                let target = target.clamp(0.0, 1.0);
                let cur = if self.st.volume.known { self.st.volume.level } else { 0.64 };
                let delta = target - cur;
                self.st.volume.level = target;
                self.st.volume.muted = target <= 0.005;
                self.st.volume.known = true;
                if let Some(svc) = self.services.as_ref() {
                    if delta.abs() > 0.003 {
                        svc.adjust_volume(delta);
                    }
                }
                self.sync_dock_tray();
                self.request_frame();
            }
            crate::dock::FlyoutAction::SetBrightness(pct) => {
                services::power::set_brightness_async(pct);
                self.request_frame();
            }
            crate::dock::FlyoutAction::ToggleMute => {
                let target = if self.st.volume.muted || self.st.volume.level <= 0.01 { 0.64 } else { 0.0 };
                let cur = if self.st.volume.known { self.st.volume.level } else { 0.64 };
                self.st.volume.level = target;
                self.st.volume.muted = target <= 0.005;
                self.st.volume.known = true;
                if let Some(svc) = self.services.as_ref() {
                    svc.adjust_volume(target - cur);
                }
                self.sync_dock_tray();
                self.request_frame();
            }
            crate::dock::FlyoutAction::ToggleFocus => {
                let now = clock::mono();
                self.st.now = now;
                if self.st.pomodoro.is_active() {
                    self.st.pomodoro.reset();
                } else {
                    self.st.pomodoro.start(now);
                }
                self.sync_dock_tray();
                self.request_frame();
            }
            crate::dock::FlyoutAction::OpenUri(uri) => {
                self.close_dock_flyout();
                crate::shell::open_system_uri(uri);
            }
            crate::dock::FlyoutAction::OpenSystemPage => {
                self.close_dock_flyout();
                self.st.page = PageKind::System;
                self.expand_from_dock();
                self.request_frame();
            }
            crate::dock::FlyoutAction::OpenAiPage => {
                self.close_dock_flyout();
                self.st.page = PageKind::Ai;
                self.expand_from_dock();
                self.request_frame();
            }
            crate::dock::FlyoutAction::Media(cmd) => {
                if let Some(svc) = self.services.as_ref() {
                    svc.media_cmd(cmd);
                }
                self.request_frame();
            }
            crate::dock::FlyoutAction::Close => self.close_dock_flyout(),
        }
        res
    }

    fn handle_dock_launchpad_window(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        deferred: &mut Vec<Deferred>,
    ) -> Option<LRESULT> {
        let (res, act) = self.dock_launchpad.as_mut()?.handle_message(hwnd, msg, wp, lp);
        match act {
            crate::dock::LaunchpadAction::None => {}
            crate::dock::LaunchpadAction::RequestFrame => self.request_frame(),
            crate::dock::LaunchpadAction::LaunchApp(spec) => {
                self.close_dock_launchpad();
                let instant = self.reduce_motion || self.st.power.saver;
                if let Some(d) = self.dock.as_mut() {
                    d.trigger_launch(&spec, instant);
                }
                self.request_frame();
                crate::shell::open_dock_spec(&spec);
            }
            crate::dock::LaunchpadAction::TogglePin(spec) => {
                let before = self.st.settings.clone();
                if self.st.settings.dock_pinned.iter().any(|p| p.eq_ignore_ascii_case(&spec)) {
                    self.st.settings.dock_pinned.retain(|p| !p.eq_ignore_ascii_case(&spec));
                } else {
                    self.st.settings.dock_pinned.push(spec);
                }
                self.settings_changed(&before);
                self.save_settings();
                if let Some(lp) = self.dock_launchpad.as_mut() {
                    lp.set_pinned(self.st.settings.dock_pinned.clone());
                }
                if let Some(w) = self.settings_win.as_mut() {
                    w.view.dirty = true;
                    self.paint_settings(deferred);
                }
                self.request_frame();
            }
            crate::dock::LaunchpadAction::OpenSettings => {
                self.close_dock_launchpad();
                self.collapse();
                self.open_settings_window(Some(Section::Dock), deferred);
            }
            crate::dock::LaunchpadAction::Close => self.close_dock_launchpad(),
        }
        res
    }

    fn dock_widget_live_data(&self) -> crate::dock_widgets::WidgetLiveData {
        let fps = self.st.game.rate.map(|r| r.fps.round().max(0.0) as u32);
        let game_name = self.st.game.app.clone().unwrap_or_default();

        let (media_title, media_artist, media_playing, media_art, media_art_color, media_lyric_prev, media_lyric, media_lyric_next, media_lyric_frac, media_progress, media_elapsed_secs, media_duration_secs) =
            if let Some(m) = self.st.media.as_ref() {
                let pos = m.timeline.position_at(self.st.now);
                let dur = m.timeline.duration_s.max(0.0);
                let frac = if dur > 0.5 { (pos / dur) as f32 } else { 0.0 };
                let (prev, cur, next, lfrac) = if self.st.lyrics.track_key == m.track_key {
                    self.st
                        .lyrics
                        .lyrics
                        .as_ref()
                        .and_then(|l| {
                            let shifted = pos
                                + halo_core::nowplaying::lyrics_lead_s(&m.app_id)
                                + self.st.settings.lyrics_offset_ms as f64 / 1000.0;
                            let idx = l.line_index_at(shifted);
                            match idx {
                                Some(idx) => {
                                    let prev = (0..idx).rev().find_map(|i| {
                                        let s = l.lines.get(i)?.text.trim();
                                        (!s.is_empty()).then(|| s.to_string())
                                    }).unwrap_or_default();
                                    let cur_ln = l.lines.get(idx)?;
                                    let cur_trim = cur_ln.text.trim();
                                    let cur = if cur_trim.is_empty() { "♪".to_string() } else { cur_trim.to_string() };
                                    let next_ln = l.lines.get(idx + 1);
                                    let next = ((idx + 1)..l.lines.len()).find_map(|i| {
                                        let s = l.lines.get(i)?.text.trim();
                                        (!s.is_empty()).then(|| s.to_string())
                                    }).unwrap_or_default();
                                    let span = next_ln.map(|n| (n.time_s - cur_ln.time_s).max(0.5)).unwrap_or(4.0);
                                    let raw = ((shifted - cur_ln.time_s) / span).clamp(0.0, 1.0) as f32;
                                    // Quantize to 5% steps so PartialEq avoids redundant repaints
                                    let q = (raw * 20.0).round() / 20.0;
                                    Some((prev, cur, next, q))
                                }
                                None => {
                                    // Intro before first timed line: preview the upcoming first lyric line.
                                    let next = l.lines.iter().find_map(|ln| {
                                        let s = ln.text.trim();
                                        (!s.is_empty()).then(|| s.to_string())
                                    }).unwrap_or_default();
                                    if next.is_empty() {
                                        None
                                    } else {
                                        Some((String::new(), "♪".to_string(), next, 0.0))
                                    }
                                }
                            }
                        })
                        .unwrap_or_default()
                } else {
                    (String::new(), String::new(), String::new(), 0.0)
                };
                (
                    m.title.clone(),
                    m.artist.clone(),
                    m.is_playing(),
                    m.art.as_ref().map(|img| crate::dock_widgets::MediaArt(img.clone())),
                    m.art_color,
                    prev,
                    cur,
                    next,
                    lfrac,
                    (frac.clamp(0.0, 1.0) * 200.0).round() / 200.0,
                    pos.max(0.0) as u32,
                    dur.max(0.0) as u32,
                )
            } else {
                (String::new(), String::new(), false, None, None, String::new(), String::new(), String::new(), 0.0, 0.0, 0, 0)
            };

        let (weather_temp_c, weather_code, weather_desc, weather_city) =
            if let Some((w, _)) = self.st.weather.last.as_ref() {
                (
                    Some(w.temp_c.round() as i16),
                    Some(w.code),
                    halo_core::halo::weather_words(w.code).to_string(),
                    self.st
                        .weather_ip
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .map(|c| c.name.clone())
                        .unwrap_or_default(),
                )
            } else {
                (None, None, String::new(), String::new())
            };

        let focus_active = self.st.pomodoro.is_active();
        let focus_secs = self.st.pomodoro.remaining(self.st.now).ceil().max(0.0) as u32;
        let focus_frac = self.st.pomodoro.progress(self.st.now);
        let focus_phase = format!("{:?}", self.st.pomodoro.phase).to_uppercase();

        let tasks_open = self.st.store.tasks.open_count();
        let tasks_preview: Vec<String> = self
            .st
            .store
            .tasks
            .tasks
            .iter()
            .filter(|t| !t.done)
            .take(3)
            .map(|t| t.text.clone())
            .collect();

        let (prayer_name, prayer_time, prayer_in, prayer_place, prayer_times, prayer_active_idx) =
            if let Some(site) = self.st.prayer_site() {
                let now = self.st.prayer_now();
                let day = site.local_day(now);
                let times: Vec<(String, String)> = halo_core::prayer::day_times(&site, day)
                    .map(|dt| {
                        Prayer::ALL
                            .iter()
                            .map(|&p| (p.name().to_string(), site.hhmm(dt.prayer(p))))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(m) = halo_core::prayer::next_prayer(&site, now) {
                    let name = m.prayer.name().to_string();
                    let rem = (m.at - now).max(0);
                    let time = site.hhmm(m.at);
                    let in_str = if rem >= 3600 {
                        format!("in {}h {:02}m", rem / 3600, (rem % 3600) / 60)
                    } else {
                        format!("in {}m", (rem / 60).max(1))
                    };
                    let place = self
                        .st
                        .prayer
                        .place
                        .as_ref()
                        .map(|p| p.label.clone())
                        .unwrap_or_default();
                    let active_idx = Prayer::ALL.iter().position(|&p| p == m.prayer).unwrap_or(0);
                    (name, time, in_str, place, times, active_idx)
                } else {
                    (String::new(), String::new(), String::new(), String::new(), times, 0)
                }
            } else {
                (String::new(), String::new(), String::new(), String::new(), Vec::new(), 0)
            };

        let mut bt_batteries: Vec<crate::dock_widgets::BatteryDevice> = self
            .bt_batteries
            .iter()
            .map(|(name, pct, kind)| crate::dock_widgets::BatteryDevice {
                name: name.clone(),
                percent: *pct,
                charging: false,
                plugged: false,
                kind: crate::dock_widgets::BatteryDeviceKind::from_bt_tag(*kind),
            })
            .collect();
        if let Some(pct) = self.bt_battery {
            if !self.bt_name.is_empty()
                && !bt_batteries.iter().any(|b| b.name.eq_ignore_ascii_case(&self.bt_name))
            {
                let kind = crate::dock_widgets::BatteryDeviceKind::from_bt_tag(
                    services::bluetooth::guess_bt_device_kind(&self.bt_name),
                );
                bt_batteries.push(crate::dock_widgets::BatteryDevice {
                    name: self.bt_name.clone(),
                    percent: pct,
                    charging: false,
                    plugged: false,
                    kind,
                });
            }
        }

        let mut gcal_event_days = 0u32;
        let mut gcal_events = Vec::new();
        let now_local = crate::clock::local_now();
        let today = (now_local.year, now_local.month, now_local.day);
        let now_unix = self.st.unix;
        let use_24h = self.st.settings.use_24h;
        if let Some((cal, _)) = self.st.gcal.data.last.as_ref() {
            for ev in &cal.events {
                if ev.start_day.0 == now_local.year && ev.start_day.1 == now_local.month && ev.start_day.2 < 32 {
                    gcal_event_days |= 1u32 << ev.start_day.2;
                }
                if ev.end_day.0 == now_local.year && ev.end_day.1 == now_local.month {
                    let s_day = if ev.start_day.0 == now_local.year && ev.start_day.1 == now_local.month {
                        ev.start_day.2
                    } else {
                        1
                    };
                    for d in s_day..=ev.end_day.2.min(31) {
                        gcal_event_days |= 1u32 << d;
                    }
                }
                if gcal_events.len() < 3 && !ev.is_past(now_unix, today) {
                    let live = ev.is_ongoing(now_unix);
                    let day_prefix = if ev.occurs_on(today.0, today.1, today.2) {
                        "Today".to_string()
                    } else {
                        const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                        let m = MON[ev.start_day.1.saturating_sub(1).min(11) as usize];
                        format!("{m} {}", ev.start_day.2)
                    };
                    let fmt_hm = |(h, m): (u8, u8)| -> String {
                        if use_24h {
                            format!("{h:02}:{m:02}")
                        } else {
                            let (h12, ap) = match h {
                                0 => (12, "AM"),
                                1..=11 => (h, "AM"),
                                12 => (12, "PM"),
                                _ => (h - 12, "PM"),
                            };
                            format!("{h12}:{m:02} {ap}")
                        }
                    };
                    let time_label = if ev.all_day {
                        format!("{day_prefix} · All day")
                    } else if live {
                        match (ev.start_hm, ev.end_hm) {
                            (Some(s), Some(e)) => format!("Now · {}–{}", fmt_hm(s), fmt_hm(e)),
                            (Some(s), None) => format!("Now · {}", fmt_hm(s)),
                            _ => "Now".into(),
                        }
                    } else {
                        match ev.start_hm {
                            Some(s) => format!("{day_prefix} · {}", fmt_hm(s)),
                            None => day_prefix,
                        }
                    };
                    gcal_events.push(crate::dock_widgets::WidgetCalendarEvent {
                        summary: ev.summary.clone(),
                        time_label,
                        live,
                        url: ev.html_link.clone(),
                    });
                }
            }
        }

        crate::dock_widgets::WidgetLiveData {
            fps,
            game_name,
            media_title,
            media_artist,
            media_playing,
            media_art,
            media_art_color,
            media_lyric_prev,
            media_lyric,
            media_lyric_next,
            media_lyric_frac,
            media_progress,
            media_elapsed_secs,
            media_duration_secs,
            weather_temp_c,
            weather_code,
            weather_desc,
            weather_city,
            focus_active,
            focus_phase,
            focus_secs,
            focus_frac,
            tasks_open,
            tasks_preview,
            prayer_name,
            prayer_time,
            prayer_in,
            prayer_place,
            prayer_times,
            prayer_active_idx,
            net_down_kbps: 0.0,
            net_up_kbps: 0.0,
            bt_batteries,
            gcal_connected: self.st.gcal.connected,
            gcal_connecting: self.st.gcal.connecting,
            gcal_loading: self.st.gcal.data.asking,
            gcal_event_days,
            gcal_events,
        }
    }

    fn sync_dock_widgets(&mut self) {
        let enabled = !self.in_selftest && self.st.settings.dock_widgets;

        if enabled {
            // Seed starter independent widgets if none exist yet.
            if self.st.settings.desktop_widgets.is_empty() {
                self.st.settings.desktop_widgets = crate::dock_widgets::default_desktop_widgets(&self.monitor);
                self.save_settings();
            }
            // Resolve any newly added widgets (`WIDGET_AUTO_POS`) onto the monitor's right-aligned DPI grid.
            let mut placed_new = false;
            for idx in 0..self.st.settings.desktop_widgets.len() {
                let w = &self.st.settings.desktop_widgets[idx];
                if w.x == crate::dock_widgets::WIDGET_AUTO_POS || w.y == crate::dock_widgets::WIDGET_AUTO_POS {
                    let size = w.size;
                    let (nx, ny) = crate::dock_widgets::next_widget_spawn_pos_for_monitor(
                        &self.monitor,
                        &self.st.settings.desktop_widgets,
                        size,
                    );
                    self.st.settings.desktop_widgets[idx].x = nx;
                    self.st.settings.desktop_widgets[idx].y = ny;
                    placed_new = true;
                }
            }
            if placed_new {
                self.save_settings();
            }
            let look = self.dock_look();
            if self.dock_widgets.is_none() {
                let shared = self.gfx.d3d_handles();
                match crate::dock_widgets::DockWidgets::open(&self.monitor, &self.st.settings.desktop_widgets, look, shared) {
                    Ok(w) => {
                        pinfo!("dock widgets: opened");
                        self.dock_widgets = Some(w);
                        self.request_frame();
                    }
                    Err(e) => pwarn!("dock widgets: couldn't open ({e})"),
                }
            } else if let Some(w) = self.dock_widgets.as_mut() {
                let changed = w.sync_items(&self.monitor, &self.st.settings.desktop_widgets)
                    | w.set_look(look);
                if changed {
                    self.request_frame();
                }
            }
        } else if self.dock_widgets.take().is_some() {
            pinfo!("dock widgets: closed");
            self.request_frame();
        }
        self.sync_widget_net_timer();
        self.sync_widget_sec_timer();
        self.sync_widget_anim_timer();
        if self.dock_widgets_need_weather() {
            self.ensure_weather(true);
        }
        if self.dock_widgets_need_gcal() {
            self.ensure_gcal(false);
        }
        self.refresh_bt_batteries();
    }

    /// Queries connected Bluetooth battery devices on a one-shot background thread
    /// ONLY when a battery desktop widget is active and the user is present (0% CPU otherwise).
    fn refresh_bt_batteries(&self) {
        if self.in_selftest || self.locked || self.display_off || self.st.power.saver {
            return;
        }
        if !self.dock_widgets.as_ref().is_some_and(|w| w.has_battery_widget()) {
            return;
        }
        use std::sync::atomic::Ordering;
        if self.bt_battery_busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let busy = self.bt_battery_busy.clone();
        let sink = self.sink.clone();
        let _ = std::thread::Builder::new()
            .name("halo-bt-bat".into())
            .spawn(move || {
                let list = services::bluetooth::query_connected_batteries();
                busy.store(false, Ordering::Release);
                sink.send(AppEvent::BluetoothBatteries(list));
            });
    }

    /// Starts/stops `TIMER_WIDGET_NET` (2 s) so the Network widget stays live
    /// only when actually placed and while the user is present (0% CPU otherwise).
    fn sync_widget_net_timer(&self) {
        let want = !self.locked
            && !self.display_off
            && !self.st.power.saver
            && self.dock_widgets.as_ref().is_some_and(|w| w.has_network_widget());
        unsafe {
            if want {
                let _ = SetTimer(self.hwnd, TIMER_WIDGET_NET, 2_000, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_WIDGET_NET);
            }
        }
    }

    /// Starts/stops `TIMER_WIDGET_SEC` (1 s) for widgets that display live seconds
    /// (analog clock, wide Swiss clock, active Focus countdown, playing media scrubber).
    fn sync_widget_sec_timer(&self) {
        let want = !self.locked
            && !self.display_off
            && !self.st.power.saver
            && self.dock_widgets.as_ref().is_some_and(|w| w.has_second_tick_widget());
        unsafe {
            if want {
                let _ = SetTimer(self.hwnd, TIMER_WIDGET_SEC, 1_000, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_WIDGET_SEC);
            }
        }
    }

    /// Starts/stops `TIMER_WIDGET_ANIM` (80 ms, ~12.5 FPS) for weather icon motion or
    /// playing live lyrics, so the main VSYNC loop sleeps at 0% CPU between ticks.
    fn sync_widget_anim_timer(&self) {
        let allow_weather = !self.reduce_motion;
        let want = !self.locked
            && !self.display_off
            && !self.st.power.saver
            && self.dock_widgets.as_ref().is_some_and(|w| {
                w.has_live_lyrics() || (allow_weather && w.has_weather_widget())
            });
        unsafe {
            if want {
                // 80 ms (~12.5 FPS): smooth weather/lyric motion without keeping VSYNC awake.
                let _ = SetTimer(self.hwnd, TIMER_WIDGET_ANIM, 80, None);
            } else {
                let _ = KillTimer(self.hwnd, TIMER_WIDGET_ANIM);
            }
        }
    }

    fn handle_dock_widgets_window(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
        deferred: &mut Vec<Deferred>,
    ) -> Option<LRESULT> {
        let (res, act) = self.dock_widgets.as_mut()?.handle_message(hwnd, msg, wp, lp, &self.monitor);
        if let Some(act) = act {
            match act {
                crate::dock_widgets::WidgetsAction::SaveDesktopWidgets(items) => {
                    let before = self.st.settings.clone();
                    self.st.settings.desktop_widgets = items;
                    self.settings_changed(&before);
                    self.save_settings();
                    if let Some(w) = self.settings_win.as_mut() {
                        w.view.dirty = true;
                        self.paint_settings(deferred);
                    }
                    self.request_frame();
                }
                crate::dock_widgets::WidgetsAction::OpenSettings => {
                    self.collapse();
                    self.open_settings_window(Some(Section::Widgets), deferred);
                }
                crate::dock_widgets::WidgetsAction::OptimizeDevice => {
                    self.request_frame();
                    let sink = self.sink.clone();
                    let _ = std::thread::Builder::new().name("halo-optimize".into()).spawn(move || {
                        let freed_mb = crate::dock_widgets::run_device_optimize();
                        sink.send(AppEvent::WidgetOptimizeDone { freed_mb });
                    });
                }
                crate::dock_widgets::WidgetsAction::MediaPrev => {
                    if let Some(svc) = self.services.as_ref() {
                        svc.media_cmd(MediaCmd::Prev);
                    }
                }
                crate::dock_widgets::WidgetsAction::MediaPlayPause => {
                    if let Some(svc) = self.services.as_ref() {
                        svc.media_cmd(MediaCmd::PlayPause);
                    }
                }
                crate::dock_widgets::WidgetsAction::MediaNext => {
                    if let Some(svc) = self.services.as_ref() {
                        svc.media_cmd(MediaCmd::Next);
                    }
                }
                crate::dock_widgets::WidgetsAction::FocusToggle => {
                    if self.st.pomodoro.is_active() {
                        self.st.pomodoro.reset();
                    } else {
                        self.st.pomodoro.start(self.st.now);
                    }
                    if let Some(w) = self.dock_widgets.as_mut() {
                        w.mark_dirty();
                    }
                    self.sync_widget_sec_timer();
                    self.request_frame();
                }
                crate::dock_widgets::WidgetsAction::GcalConnect => {
                    self.gcal_connect();
                }
                crate::dock_widgets::WidgetsAction::OpenCalendar => {
                    let anchor = self
                        .dock
                        .as_ref()
                        .map(|d| d.tray_flyout_icon_screen_rect(crate::dock::CcView::Calendar))
                        .unwrap_or_else(|| Rect::new(self.monitor.work.right as f32 - 360.0, self.monitor.work.bottom as f32 - 24.0, 32.0, 20.0));
                    if let Some(f) = self.dock_flyout.as_mut() {
                        if f.view == crate::dock::CcView::Calendar {
                            self.close_dock_flyout();
                        } else {
                            f.set_view(crate::dock::CcView::Calendar);
                            self.request_frame();
                        }
                    } else {
                        self.open_dock_control_center(anchor, crate::dock::CcView::Calendar);
                    }
                }
                crate::dock_widgets::WidgetsAction::Redraw => {
                    self.request_frame();
                }
                crate::dock_widgets::WidgetsAction::OpenUrl(url) => {
                    crate::shell::open(&url);
                }
            }
        }
        res
    }

    fn on_dock_menu(&mut self, cmd: crate::dock::DockCmd, deferred: &mut Vec<Deferred>) {
        let instant = self.reduce_motion || self.st.power.saver;
        match cmd {
            crate::dock::DockCmd::ToggleTuck => {
                if let Some(d) = self.dock.as_mut() {
                    d.toggle_tuck(instant);
                }
                self.request_frame();
            }
            crate::dock::DockCmd::OpenSettings => {
                self.collapse();
                self.open_settings_window(Some(Section::Dock), deferred);
            }
            crate::dock::DockCmd::DisableDock => {
                if self.st.settings.dock_enabled {
                    let before = self.st.settings.clone();
                    self.st.settings.dock_enabled = false;
                    self.settings_changed(&before);
                    self.save_settings();
                    if let Some(w) = self.settings_win.as_mut() {
                        w.view.dirty = true;
                        self.paint_settings(deferred);
                    }
                }
            }
            crate::dock::DockCmd::PinFolder => {
                crate::shell::pick_folder_for_dock(self.hwnd, self.sink.clone());
            }
            crate::dock::DockCmd::ActivateWindow(hwnd) => {
                services::dock_apps::focus_window(hwnd);
            }
            crate::dock::DockCmd::LaunchApp(spec) => {
                let instant = self.reduce_motion || self.st.power.saver;
                if let Some(d) = self.dock.as_mut() {
                    d.trigger_launch(&spec, instant);
                }
                self.request_frame();
                crate::shell::open_dock_spec(&spec);
            }
            crate::dock::DockCmd::KeepInDock(spec) => {
                if !self.st.settings.dock_pinned.iter().any(|p| p.eq_ignore_ascii_case(&spec)) {
                    let before = self.st.settings.clone();
                    self.st.settings.dock_pinned.push(spec);
                    self.settings_changed(&before);
                    self.save_settings();
                    if let Some(w) = self.settings_win.as_mut() {
                        w.view.dirty = true;
                        self.paint_settings(deferred);
                    }
                }
            }
            crate::dock::DockCmd::RemoveFromDock(spec) => {
                let before = self.st.settings.clone();
                self.st.settings.dock_pinned.retain(|p| !p.eq_ignore_ascii_case(&spec));
                if self.st.settings.dock_pinned != before.dock_pinned {
                    self.settings_changed(&before);
                    self.save_settings();
                    if let Some(w) = self.settings_win.as_mut() {
                        w.view.dirty = true;
                        self.paint_settings(deferred);
                    }
                }
            }
            crate::dock::DockCmd::ShowInExplorer(path) => {
                crate::shell::reveal(&path);
            }
            crate::dock::DockCmd::QuitApp(wins, primary) => {
                services::dock_apps::close_windows(&wins, primary);
            }
            crate::dock::DockCmd::OpenRecycleBin => {
                crate::shell::open_system_uri("shell:RecycleBinFolder");
            }
            crate::dock::DockCmd::EmptyRecycleBin => {
                crate::shell::empty_recycle_bin(self.helper, Some(self.sink.clone()));
            }
        }
    }

    fn handle_settings_window(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, deferred: &mut Vec<Deferred>) -> Option<LRESULT> {
        let w = self.settings_win.as_mut().filter(|w| w.hwnd == hwnd)?;
        let xy = |lp: LPARAM| ((lp.0 & 0xffff) as u16 as i16 as i32, ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32);
        match msg {
            WM_NCHITTEST => {
                // Empty parts of the card move the window; the shadow takes nothing.
                let (x, y) = xy(lp);
                let p = w.mouse_dip(x - w.at.0, y - w.at.1);
                let hit = if !w.card().contains(p) {
                    HTNOWHERE
                } else if w.drags_at(p) {
                    HTCAPTION
                } else {
                    HTCLIENT
                };
                Some(LRESULT(hit as isize))
            }
            // A double-click on an empty part doesn't maximize it.
            WM_NCLBUTTONDBLCLK => Some(LRESULT(0)),
            WM_MOUSEMOVE => {
                let (x, y) = xy(lp);
                let p = w.mouse_dip(x, y);
                if !w.tracking {
                    w.tracking = true;
                    unsafe {
                        let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                }
                // Drawn again only when what's under the pointer changes.
                if w.view.hover(p) {
                    self.paint_settings(deferred);
                }
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                w.tracking = false;
                w.view.leave();
                self.paint_settings(deferred);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                let (x, y) = xy(lp);
                let p = w.mouse_dip(x, y);
                w.view.press(p);
                unsafe {
                    SetCapture(hwnd);
                }
                self.paint_settings(deferred);
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let (x, y) = xy(lp);
                let p = w.mouse_dip(x, y);
                w.view.release(p);
                unsafe {
                    let _ = ReleaseCapture();
                }
                self.paint_settings(deferred);
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED => {
                w.view.input.down = false;
                w.view.input.pressed_id = None;
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                let raw = ((wp.0 >> 16) & 0xffff) as u16 as i16 as i32;
                let delta = raw as f32 / WHEEL_DELTA as f32;
                let (x, y) = xy(lp);
                let p = w.mouse_dip(x - w.at.0, y - w.at.1);
                // Whole notches glide; a precision touchpad's small steps follow the fingers.
                if raw % WHEEL_DELTA as i32 == 0 {
                    w.view.wheel(p, delta);
                } else {
                    w.view.scroll_by(p, delta * crate::settings_window::WHEEL_STEP);
                }
                self.paint_settings(deferred);
                Some(LRESULT(0))
            }
            WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
                let kind = w.view.input.mouse.map_or(CursorKind::Arrow, |p| w.view.cursor_at(p));
                unsafe {
                    let id = match kind {
                        CursorKind::Arrow => IDC_ARROW,
                        CursorKind::Hand => IDC_HAND,
                        CursorKind::Text => IDC_IBEAM,
                    };
                    if let Ok(c) = LoadCursorW(None, id) {
                        SetCursor(c);
                    }
                }
                Some(LRESULT(1))
            }
            // Windows switched between light and dark: the window follows.
            WM_SETTINGCHANGE => {
                w.refresh_mode();
                self.paint_settings(deferred);
                None
            }
            // Typing into a field (Halo Pro's key): its keys go to the view.
            WM_CHAR if w.view.input.focused.is_some() => {
                if let Some(c) = char::from_u32(wp.0 as u32).filter(|c| !c.is_control()) {
                    w.view.input.keys.push(KeyInput::Char(c));
                    w.view.dirty = true;
                    self.paint_settings(deferred);
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                if w.view.input.focused.is_some() {
                    let k = match VIRTUAL_KEY(wp.0 as u16) {
                        VK_BACK => Some(KeyInput::Backspace),
                        VK_DELETE => Some(KeyInput::Delete),
                        VK_RETURN => Some(KeyInput::Enter),
                        VK_ESCAPE => Some(KeyInput::Escape),
                        VK_LEFT => Some(KeyInput::Left),
                        VK_RIGHT => Some(KeyInput::Right),
                        VK_HOME => Some(KeyInput::Home),
                        VK_END => Some(KeyInput::End),
                        VK_A if ctrl => Some(KeyInput::SelectAll),
                        VK_C if ctrl => Some(KeyInput::Copy),
                        VK_X if ctrl => Some(KeyInput::Cut),
                        VK_V if ctrl => {
                            for c in services::clipboard::read_text(hwnd).unwrap_or_default().chars().filter(|c| !c.is_control()) {
                                w.view.input.keys.push(KeyInput::Char(c));
                            }
                            None
                        }
                        _ => None,
                    };
                    w.view.input.keys.extend(k);
                    w.view.dirty = true;
                    self.paint_settings(deferred);
                    if let Some(t) = self.settings_win.as_mut().and_then(|w| w.view.input.copy_out.take()) {
                        services::clipboard::set_text(self.helper, &t);
                    }
                } else if ctrl && wp.0 == b'F' as usize {
                    w.view.focus_search();
                    self.paint_settings(deferred);
                } else if wp.0 == VK_ESCAPE.0 as usize || (ctrl && wp.0 == b'W' as usize) {
                    self.close_settings_window();
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                self.close_settings_window();
                Some(LRESULT(0))
            }
            WM_MOVE => {
                w.at = xy(lp);
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                // Dragged onto a display with another scale: Windows' place for it, drawn at that scale.
                if let Some(r) = unsafe { (lp.0 as *const RECT).as_ref() } {
                    w.at = (r.left, r.top);
                }
                w.set_dpi((wp.0 & 0xffff) as u32);
                self.paint_settings(deferred);
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_DRAG_HOVER => {
                let ldown = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
                let external_drag = ldown && !self.input.down && !dragdrop::is_dragging_out() && self.grab.is_none();
                let mut over = false;
                if external_drag {
                    let mut pt = POINT::default();
                    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                        let s = self.gfx.scale().max(1.0);
                        let p = Point::new((pt.x - self.surface.x) as f32 / s, (pt.y - self.surface.y) as f32 / s);
                        over = self.hit_mask().contains(p);
                    }
                }
                if over {
                    if !self.drag_hover {
                        self.on_event(AppEvent::DragHover(true));
                        self.request_frame();
                        unsafe {
                            SetTimer(self.hwnd, TIMER_DRAG_HOVER, 150, None);
                        }
                    }
                } else {
                    self.drag_hover_armed = false;
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_DRAG_HOVER);
                    }
                    if self.drag_hover {
                        self.on_event(AppEvent::DragHover(false));
                        self.request_frame();
                    }
                }
            }
            TIMER_HOVER => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_HOVER);
                }
                if !self.hovering || self.expanded || self.grab.is_some() {
                    self.hover_arm = None;
                } else if self.mode == Mode::Notice && self.st.notice.as_ref().is_some_and(|n| n.inline.is_some()) {
                    // A notice with an inline pill stays put under a resting
                    // pointer so the pill can be clicked (a click on the rest
                    // of the notice still opens its page). The dwell stays
                    // armed: the next movement restarts it.
                } else if self.input.mouse.and_then(|p| self.hit_at(p)).is_some_and(|h| h.id == wid(activities::PRAYER_OK_ID)) {
                    // So does the prayer countdown under a pointer resting on
                    // its OK (resting on the rest of it still opens).
                } else if self.input.mouse.and_then(|p| self.hit_at(p)).is_some_and(|h| h.id == wid(pill::diorama::BALL_ID)) {
                    // And Diorama's resting pill under a pointer resting on its
                    // glass ball, which is there to be slid.
                } else {
                    self.expand();
                }
            }
            TIMER_RAISE => {
                self.raises_left = self.raises_left.saturating_sub(1);
                if self.shown && !self.fullscreen_hidden {
                    self.raise_if_covered();
                } else {
                    self.raises_left = 0;
                }
                if self.raises_left == 0 {
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_RAISE);
                    }
                }
            }
            TIMER_PEEK => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_PEEK);
                }
                let now = clock::mono();
                if self.expanded || self.hovering {
                    // Not from under the pointer: it hides once the island closes.
                    self.game_peek_until = now + 1.0;
                    unsafe {
                        SetTimer(self.hwnd, TIMER_PEEK, 1000, None);
                    }
                } else {
                    self.game_peek_until = 0.0;
                    self.apply_fullscreen(now);
                }
            }
            TIMER_COLLAPSE => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_COLLAPSE);
                }
                let dock_auto_close = self.dock_expanded
                    && !self.hovering
                    && !self.text_focus
                    && !self.drag_hover
                    && !self.menu_open
                    && !self.phone_holds();
                if self.free_to_collapse() || dock_auto_close {
                    self.collapse();
                }
            }
            TIMER_WAKE => unsafe {
                let _ = KillTimer(self.hwnd, TIMER_WAKE);
            },
            TIMER_SAVE => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_SAVE);
                }
                self.save_now();
            }
            TIMER_MINUTE => {
                self.schedule_minute_timer();
                self.close_idle_phone();
                if !self.locked && !self.display_off && !self.st.power.saver {
                    if let Some(w) = self.dock_widgets.as_mut() {
                        w.sample_telemetry();
                        w.mark_dirty();
                        self.request_frame();
                    }
                    self.refresh_bt_batteries();
                    if self.dock_widgets_need_gcal() {
                        self.ensure_gcal(false);
                    }
                }
                // Settings › Halo Pro counts a trial down: a new minute, a new
                // line, on the minute the island already keeps.
                if let Some(w) = self.settings_win.as_mut().filter(|w| w.view.section == Section::HaloPro) {
                    w.view.dirty = true;
                    self.request_frame();
                }
                // A license from the server: once a day, ask whether this PC still holds its seat.
                let away = self.locked || self.display_off || self.st.power.saver || self.selftest.is_some();
                if let Some(job) = services::license::look_due(&self.st, &mut self.license_look, away, &self.sink) {
                    if let Some(s) = self.services.as_ref() {
                        s.run_job(job);
                    }
                }
                self.maybe_trim_working_set();
            }
            TIMER_TRAY => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_TRAY);
                }
                self.try_add_tray();
            }
            TIMER_WATER => self.water_due(),
            TIMER_EYE_GAZE => {
                self.sample_eye_gaze();
                return;
            }
            TIMER_WIDGET_NET => {
                if !self.locked && !self.display_off && !self.st.power.saver {
                    if let Some(w) = self.dock_widgets.as_mut() {
                        if w.has_network_widget() {
                            w.sample_network();
                            w.mark_dirty_matching(|k| k == "network");
                            self.request_frame();
                        } else {
                            self.sync_widget_net_timer();
                        }
                    } else {
                        self.sync_widget_net_timer();
                    }
                } else {
                    self.sync_widget_net_timer();
                }
                return;
            }
            TIMER_WIDGET_SEC => {
                if !self.locked && !self.display_off && !self.st.power.saver {
                    if let Some(w) = self.dock_widgets.as_mut() {
                        if w.mark_second_tick_dirty() {
                            self.request_frame();
                        } else {
                            self.sync_widget_sec_timer();
                        }
                    } else {
                        self.sync_widget_sec_timer();
                    }
                } else {
                    self.sync_widget_sec_timer();
                }
                return;
            }
            TIMER_WIDGET_ANIM => {
                if !self.locked && !self.display_off && !self.st.power.saver {
                    let allow_weather = !self.reduce_motion;
                    if let Some(w) = self.dock_widgets.as_mut() {
                        if w.mark_anim_dirty(allow_weather) {
                            self.request_frame();
                        } else {
                            self.sync_widget_anim_timer();
                        }
                    } else {
                        self.sync_widget_anim_timer();
                    }
                } else {
                    self.sync_widget_anim_timer();
                }
                return;
            }
            TIMER_DOCK_PREVIEW_OPEN => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_OPEN);
                }
                let pending = self.dock_preview_pending.take();
                if let (Some(key), Some((app, anchor))) =
                    (pending, self.dock.as_ref().and_then(|d| d.hovered_running_app()))
                {
                    if app.key == key {
                        self.open_dock_preview_for(&app, anchor);
                    }
                }
            }
            TIMER_DOCK_PREVIEW_CLOSE => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_DOCK_PREVIEW_CLOSE);
                }
                let mut pt = POINT::default();
                let keep = unsafe { GetCursorPos(&mut pt).is_ok() }
                    && self
                        .dock_preview
                        .as_ref()
                        .is_some_and(|p| p.contains_screen_point_or_bridge(pt));
                if !keep {
                    self.close_dock_preview();
                }
            }
            TIMER_SCREENSHOT_DISMISS => {
                self.close_screenshot_popup();
            }
            TIMER_UPDATE => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_UPDATE);
                }
                self.update_due();
            }
            TIMER_SELFTEST => {
                if let Some(mut t) = self.selftest.take() {
                    let done = t.step(self);
                    if let Some(code) = done {
                        unsafe {
                            let _ = KillTimer(self.hwnd, TIMER_SELFTEST);
                        }
                        self.quit(code);
                    }
                    self.selftest = Some(t);
                }
            }
            _ => {}
        }
        self.request_frame();
    }

    fn on_apple_music(&mut self, status: AppleMusicStatus) {
        let (color, title, subtitle) = match status {
            AppleMusicStatus::Accepted => (palette::GREEN, "Apple Music lyrics on", "LRCLIB fills in the rest"),
            AppleMusicStatus::Rejected => (palette::ORANGE, "Apple Music token not accepted", "Copy a fresh one from music.apple.com"),
            AppleMusicStatus::Unreachable => (palette::ORANGE, "Can't reach Apple Music", "Token saved; trying again later"),
            AppleMusicStatus::NoAccess => (palette::ORANGE, "No lyrics from Apple Music", "They need an Apple Music subscription"),
        };
        self.st.notify(Icon::Lyrics, color, title, subtitle, 6.0, None);
    }

    // ------------------------------------------------------------ AI usage

    /// The AI tab's worker reads while the tab is on screen, or every few
    /// minutes for the person who switched on its heads-up notices; both rest
    /// while nobody is at the PC, the notices also on battery saver. Its
    /// thread starts the first time either wants it (`Services::usage_watch`).
    fn set_usage_watch(&mut self) {
        // The self-test's scenes show made-up readings: nothing is read.
        let here = !self.locked && !self.display_off && self.selftest.is_none();
        let w = services::usage::Watch {
            open: here && self.mode == Mode::Expanded(PageKind::Ai),
            notices: here && self.st.settings.usage.notices && self.st.ai_usage_on() && !self.st.power.saver,
            near_pct: self.st.settings.usage.near_pct,
            use_24h: self.st.settings.use_24h,
            hidden: services::usage::picked(&self.st.settings.usage.hidden),
            added: services::usage::picked(&self.st.settings.usage.added),
        };
        // Already told: nothing to do, every frame.
        if w == self.usage_watch {
            return;
        }
        self.usage_watch = w;
        if let Some(s) = self.services.as_ref() {
            s.usage_watch(w);
        }
    }

    /// Hide and Show change the AI tab's settings; the rest is its worker's.
    fn usage_cmd(&mut self, c: UsageCmd) {
        match c {
            UsageCmd::Hide(id) | UsageCmd::Show(id) => {
                let u = &mut self.st.settings.usage;
                u.hidden.retain(|k| k != id.key());
                u.added.retain(|k| k != id.key());
                let list = if matches!(c, UsageCmd::Show(_)) { &mut u.added } else { &mut u.hidden };
                list.push(id.key().into());
                let before = self.saved_settings.clone();
                self.settings_changed(&before);
                self.save_settings();
            }
            c => {
                if let Some(s) = self.services.as_ref() {
                    s.usage_cmd(c);
                }
            }
        }
    }

    /// What the AI tab's worker found goes into `st.usage`. Its heads-up
    /// notices wait their turn for the island (`tick` puts them up one at a
    /// time once it is free); the frame `on_event` asks for looks at once.
    fn on_usage(&mut self, ev: services::usage::UsageEvent) {
        match ev {
            services::usage::UsageEvent::Alerts(alerts) => self.st.hold_usage_alerts(alerts),
            ev => self.st.usage.apply(ev),
        }
    }

    // ------------------------------------------------------------ Halo

    /// How the Halo worker should pace itself: in use (unlocked, display
    /// on) and the power source.
    fn halo_account_activity(&self) -> services::halo_account::Activity {
        let p = self.st.power;
        services::halo_account::Activity {
            in_use: !self.locked && !self.display_off,
            on_ac: p.on_ac || !p.has_battery,
            saver: p.saver,
            // The Halo page left the app: nothing keeps its day list live.
            watching: false,
        }
    }

    /// The Stocks page asks Yahoo Finance for prices only while it is on
    /// screen and someone is at the PC (`pages::stocks::watch`); the worker
    /// starts the first time it opens.
    fn set_stocks_watch(&mut self) {
        // The self-test's scenes show a made-up market: nothing is asked.
        let open = self.mode == Mode::Expanded(PageKind::Stocks) && !self.locked && !self.display_off && self.selftest.is_none();
        // Closed, and the worker already told so: nothing to do, every frame.
        if !open && !self.stocks_open {
            return;
        }
        self.stocks_open = open;
        if let Some(s) = self.services.as_ref() {
            s.stocks_watch(pages::stocks::watch(&self.st, open));
        }
    }

    fn tell_halo_account_activity(&self) {
        if let Some(s) = self.services.as_ref() {
            s.halo_account_activity(self.halo_account_activity());
        }
    }

    fn halo_account(&self, c: HaloCmd) {
        if let Some(s) = self.services.as_ref() {
            s.halo_account(c);
        }
    }

    fn on_halo(&mut self, ev: HaloEvent) {
        let now = self.st.now;
        let link_before = self.st.halo_account.link.clone();
        let pro_before = self.st.pro_on();
        match ev {
            HaloEvent::Restored { account } => {
                self.st.halo_account.link = HaloLink::Connected { account };
                self.ask_pro();
            }
            HaloEvent::Connecting { code, url, expires_in_s } => {
                // The connect page, with the code filled in, in the browser.
                shell::open(&url);
                self.st.halo_account.link = HaloLink::Connecting { code, url, until: now + expires_in_s as f64 };
            }
            HaloEvent::Connected { account } => {
                self.st.notify(Icon::Check, palette::GREEN, "Connected to Halo", format!("as {account}"), 6.0, None);
                self.st.halo_account.link = HaloLink::Connected { account };
                self.ask_pro();
            }
            HaloEvent::ConnectFailed(code) => {
                self.st.halo_account.link = HaloLink::Off;
                let (title, subtitle) = halo_account::connect_failure_text(&code);
                self.st.notify(Icon::Unlink, palette::ORANGE, title, subtitle, 6.0, None);
            }
            HaloEvent::Money { arrived } => {
                let o = &mut self.st.halo_account;
                o.updated_unix = Some(self.st.unix);
                let fresh = halo_account::unseen(&mut o.shown, &arrived);
                if let Some(n) = halo_account::money_notice(&fresh) {
                    let (icon, color) = match n.flow {
                        Some(halo_account::Flow::In) => (Icon::MoneyIn, palette::GREEN),
                        Some(halo_account::Flow::Out) => (Icon::MoneyOut, palette::BLUE),
                        _ => (Icon::Wallet, palette::BLUE),
                    };
                    self.halo_notice(icon, color, n.title, n.shown, Some(n.hidden));
                }
            }
            HaloEvent::Activity(a) => {
                let o = &mut self.st.halo_account;
                o.seen.note(&a.days, now);
                o.activity = Some(a);
                o.updated_unix = Some(self.st.unix);
            }
            HaloEvent::ActivityChecked => self.st.halo_account.updated_unix = Some(self.st.unix),
            HaloEvent::Bills { today, bills } => {
                let day = if today.is_empty() { self.st.day_key() } else { today };
                self.st.halo_account.bills = bills;
                self.st.halo_account.bills_today = day.clone();
                self.st.halo_account.updated_unix = Some(self.st.unix);
                self.remind_bills(&day);
            }
            HaloEvent::Pro(pro) => self.st.halo_account.pro = Some(pro),
            HaloEvent::Disconnected { by_server } => {
                self.st.halo_account = crate::state::HaloState::default();
                let (title, subtitle) =
                    if by_server { ("Halo disconnected", "Sign in again in Settings") } else { ("Disconnected from Halo", "Sign in again any time in Settings") };
                self.st.notify(Icon::Unlink, palette::TEXT_DIM, title, subtitle, 6.0, None);
            }
        }
        // Signed in or out, the Halo page's height changes: the window fits the tallest page again.
        if self.st.halo_account.link != link_before {
            self.layout_surface();
        }
        if self.st.pro_on() != pro_before {
            self.pro_changed();
        }
    }

    /// Signed in (at start, or just now) with AI usage or the Downloader on:
    /// whether the account has Studio Pro, now, so their tabs don't wait for
    /// the Add-ons page to open (`pages::addons::pro_wanted`).
    fn ask_pro(&self) {
        if pages::addons::pro_wanted(&self.st) {
            self.halo_account(HaloCmd::CheckPro);
        }
    }

    /// Studio Pro came, or went (the server's word, or signing out): the
    /// Downloader's downloads stop as it goes, and its files come with it
    /// (`Services::set_pro`). Its tab follows by itself (`downloader_on`), and
    /// its page on screen leaves for Add-ons.
    fn pro_changed(&mut self) {
        let pro = self.st.pro_on();
        if !pro {
            self.downloads_off();
        }
        if let Some(s) = self.services.as_ref() {
            s.set_pro(pro);
        }
    }

    /// A money or bill notice. Its sum waits for Show unless the tray's "Show
    /// amounts on the island" is on (`hidden` None: nothing to hide). While a
    /// full-screen app hides the island it waits, and shows when the island
    /// is back if it isn't old by then.
    fn halo_notice(&mut self, icon: Icon, color: Color, title: String, shown: String, hidden: Option<String>) {
        let now = self.st.now;
        let hide = hidden.is_some() && !self.st.settings.halo_show_amounts;
        let notice = Notice {
            icon,
            color,
            title,
            title_dim: String::new(),
            subtitle: if hide { hidden.unwrap_or_default() } else { shown.clone() },
            until: now + halo_account::NOTICE_S,
            action: None,
            inline: hide.then_some(InlineAction::ShowAmount),
            reveal: hide.then_some(shown),
        };
        if self.fullscreen_hidden {
            self.st.halo_account.held = Some((notice, now));
        } else {
            self.st.notice = Some(notice);
        }
    }

    fn show_held_notice(&mut self, now: f64) {
        if let Some((mut n, at)) = self.st.halo_account.held.take() {
            if now - at <= halo_account::HELD_MAX_S {
                n.until = now + halo_account::NOTICE_S;
                self.st.notice = Some(n);
            }
        }
    }

    /// One reminder per bill, the day before it (or on the day, if the PC was
    /// off), from the morning on; the rest come with the next look.
    fn remind_bills(&mut self, today: &str) {
        let st = &mut self.st;
        halo_account::prune_noticed(&mut st.store.halo_noticed, today);
        if st.local.hour < halo_account::BILL_HOUR {
            return;
        }
        let Some(b) = halo_account::bills_to_remind(&st.halo_account.bills, today, &st.store.halo_noticed).first().map(|b| (*b).clone()) else { return };
        st.store.halo_noticed.push(halo_account::notice_key(&b));
        st.save();
        let (shown, hidden) = halo_account::bill_subtitles(&b);
        let icon = if b.is_card() { Icon::Card } else { Icon::Calendar };
        self.halo_notice(icon, palette::ORANGE, halo_account::bill_title(&b, today), shown, hidden);
    }

    /// Apply side effects of a settings change (from the menu, a reload or a page).
    fn settings_changed(&mut self, before: &Settings) {
        // Halo Pro's parts stop without Pro; water and the clipboard follow their switches.
        self.sync_halo();
        // Caps Lock's pop-up: the keyboard's raw input only while it is on.
        self.sync_raw_input();
        if before.hud_mic != self.st.settings.hud_mic {
            self.mic_known = false;
            if let Some(svc) = self.services.as_ref() {
                svc.set_mic_watch(self.st.settings.hud_mic);
            }
        }
        // Show over games and Hide in full-screen apps follow each other.
        self.st.settings.pair_game_stats(before);
        let now = &self.st.settings;
        if before.notch_theme != now.notch_theme {
            self.st.accent = theme_accent(now.notch_theme);
        }
        if before.hide_in_fullscreen != now.hide_in_fullscreen {
            // Apply at once: show the island over the full-screen app, or hide it.
            self.on_event(AppEvent::Fullscreen(self.fullscreen_on));
        }
        if before.step_aside != self.st.settings.step_aside && self.selftest.is_none() {
            // Step aside starts or stops watching the top of the screen.
            self.sync_top_watch();
        }
        if (before.dock_enabled != self.st.settings.dock_enabled
            || before.dock_theme != self.st.settings.dock_theme
            || before.dock_glass_material != self.st.settings.dock_glass_material
            || before.dock_badge_mode != self.st.settings.dock_badge_mode
            || before.dock_icon_size != self.st.settings.dock_icon_size
            || before.dock_magnification != self.st.settings.dock_magnification
            || before.dock_hide_taskbar != self.st.settings.dock_hide_taskbar
            || before.dock_bottom_most != self.st.settings.dock_bottom_most
            || before.dock_show_apps != self.st.settings.dock_show_apps
            || before.dock_show_downloads != self.st.settings.dock_show_downloads
            || before.dock_show_tray != self.st.settings.dock_show_tray
            || before.dock_pinned != self.st.settings.dock_pinned
            || before.dock_widgets != self.st.settings.dock_widgets
            || before.desktop_widgets != self.st.settings.desktop_widgets
            || before.dock_widget_items != self.st.settings.dock_widget_items
            || before.dock_widget_position != self.st.settings.dock_widget_position
            || before.dock_widget_offset != self.st.settings.dock_widget_offset
            || (before.pro || self.st.studio_pro() == Some(true)) != self.st.pro_on()
            || before.notch_theme != self.st.settings.notch_theme
            || before.notch_type != self.st.settings.notch_type
            || before.custom_look != self.st.settings.custom_look)
            && !self.in_selftest
        {
            self.sync_dock();
        }
        let now = &self.st.settings;
        if !before.lyrics && now.lyrics {
            if let Some(m) = self.st.media.clone() {
                let stale = self.st.lyrics.track_key != m.track_key || self.st.lyrics.status == LyricsStatus::Idle;
                if stale && !m.title.is_empty() {
                    if let Some(svc) = self.services.as_ref() {
                        self.st.lyrics = LyricsState { track_key: m.track_key.clone(), status: LyricsStatus::Loading, ..Default::default() };
                        svc.request_lyrics(&m);
                    }
                }
            }
        }
        self.st.pomodoro.cfg = self.st.settings.pomodoro.clone();
        // Prayer times: off stops it at once; a new place, or following the location again.
        let prayer_id = halo_core::addons::PRAYER_TIMES.id;
        if before.addon_on(prayer_id) && !self.st.settings.addon_on(prayer_id) {
            self.prayer_off();
        }
        if before.prayer.place != self.st.settings.prayer.place {
            self.resolve_prayer_place();
        }
        if !before.prayer.follow_location && self.st.settings.prayer.follow_location && self.st.prayer_on() {
            self.locate();
        }
        // Widgets off: what it kept in memory and the last weather go.
        if before.widgets_on() && !self.st.settings.widgets_on() {
            self.st.widgets_off();
        }
        // A Pro key activated or removed: the Pro add-ons follow (`pro_on`).
        if (before.pro || self.st.studio_pro() == Some(true)) != self.st.pro_on() {
            self.pro_changed();
        }
        // The Downloader: off stops its downloads before its tools are deleted.
        let downloader_id = halo_core::addons::DOWNLOADER.id;
        if before.addon_on(downloader_id) && !self.st.settings.addon_on(downloader_id) {
            self.downloads_off();
        }
        // An add-on switched on downloads its files; off deletes them. An
        // adzan voice follows the Sound picked (`Settings::fetch_on`).
        for a in halo_core::addons::FETCHED {
            let on = self.st.settings.fetch_on(a.id);
            if before.fetch_on(a.id) != on {
                pinfo!("add-ons: {} switched {}", a.id, if on { "on" } else { "off" });
                self.st.addons.insert(a.id, if !on { AddonStatus::Off } else if a.downloads() { AddonStatus::Checking } else { AddonStatus::Ready });
                if let Some(s) = self.services.as_ref() {
                    s.set_addon(a.id, on);
                }
            }
        }
        // Notifications switched on in Settings' tabs row: listen, Windows'
        // question first; off: stop.
        let notify_was = !before.hidden_tabs.iter().any(|k| k == PageKind::Notifications.key());
        if self.st.notify_can && notify_was != self.st.notifications_on() && self.selftest.is_none() {
            if self.st.notifications_on() {
                self.start_notify(true);
            } else {
                self.stop_notify();
            }
        }
        if before.game_stats != self.st.settings.game_stats {
            if self.st.settings.game_stats && self.st.game.access == FpsAccess::Unknown {
                self.check_fps();
            }
            self.sync_game();
        }
        if before.game_peek != self.st.settings.game_peek && self.st.game.active {
            // Over a game: peeks start with one (it hides after its few
            // seconds), and the readout that stays shows at once.
            self.game_peek_until = 0.0;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_PEEK);
            }
            self.peek_game(if self.st.settings.game_peek { "peeks picked" } else { "picked to stay" });
        }
        // The AI tab's heads-up notices: its worker reads every few minutes only while they're on,
        // and carries the near threshold and 24-hour clock format.
        if before.usage.notices != self.st.settings.usage.notices
            || before.usage.near_pct != self.st.settings.usage.near_pct
            || before.use_24h != self.st.settings.use_24h
        {
            self.set_usage_watch();
        }
        // Apply "Open where you left off" / "Opens on" immediately while collapsed, and keep the
        // active page valid if the user hid its tab.
        if !self.expanded
            && !self.st.settings.remember_page
            && (before.remember_page || before.start_page != self.st.settings.start_page)
        {
            self.st.page = self.resolved_start_page();
        } else if self.st.page != PageKind::Settings && !pages::tabs(&self.st).contains(&self.st.page) {
            self.st.page = self.resolved_start_page();
        }
        // The display the island hangs on, or its width when open (the
        // Settings window has both).
        if before.monitor != self.st.settings.monitor {
            self.monitor = window::pick_monitor(self.st.settings.monitor);
            self.set_dpi(self.monitor.dpi);
            self.refresh_monitor();
        } else if before.expanded_width != self.st.settings.expanded_width {
            self.layout_surface();
        }
        if let Some(w) = self.settings_win.as_mut() {
            w.view.dirty = true;
        }
        // System's readings at rest: its history switch, while System is on.
        let history = self.st.settings.system_history_on();
        if before.system_history_on() != history && self.selftest.is_none() {
            match &self.sysmon {
                Some(s) => s.background(history),
                None if history => self.start_sysmon(),
                None => {}
            }
            // Off while the page is closed: the kept minute goes, so the next opening starts fresh.
            if !history && !self.sysmon_on && !self.st.game.active {
                self.st.system.clear();
            }
        }
    }

    fn on_menu(&mut self, cmd: tray::MenuCmd) {
        use tray::MenuCmd::*;
        let before = self.st.settings.clone();
        let s = &mut self.st.settings;
        match cmd {
            ToggleDock => {
                if !s.pro {
                    self.collapse();
                    self.open_settings_window(Some(Section::HaloPro), &mut Vec::new());
                    return;
                }
                s.dock_enabled = !s.dock_enabled;
            }
            ToggleDockHideTaskbar => s.dock_hide_taskbar = !s.dock_hide_taskbar,
            ToggleDesktopWidgets => s.dock_widgets = !s.dock_widgets,
            ToggleSounds => s.sounds = !s.sounds,
            TogglePinned => self.st.pinned = !self.st.pinned,
            CentreIsland => s.island_x = None,
            RecordScreen => crate::services::recorder::record_screen(self.hwnd),
            ShowSettings => self.show_settings(&mut Vec::new()),
            ShowPro => {
                self.collapse();
                self.open_settings_window(Some(Section::HaloPro), &mut Vec::new());
            }
            // The About sheet on the Settings page: what's new, or the
            // app itself — not a browser.
            WhatsNew => self.open_sheet(crate::pages::settings::Sheet::WhatsNew),
            About => self.open_sheet(crate::pages::settings::Sheet::About),
            // "Update to x…": the island opens on the Update sheet.
            Update => {
                self.st.open_update();
                self.expand();
            }
            CheckForUpdates => self.check_for_updates(),
            Feedback => {
                let disp = format!(
                    "{}x{} @ DPI {}",
                    self.monitor.rect.right - self.monitor.rect.left,
                    self.monitor.rect.bottom - self.monitor.rect.top,
                    self.monitor.dpi
                );
                services::report::open_dialog("bug", None, String::new(), disp);
            }
            Quit => {
                self.quit(0);
                return;
            }
        }
        self.settings_changed(&before);
        self.save_settings();
        self.request_frame();
    }

    // ------------------------------------------------------------ events

    pub fn on_event(&mut self, ev: AppEvent) {
        let now = clock::mono();
        self.st.now = now;
        let media_before = matches!(ev, AppEvent::Media(_) | AppEvent::MediaTimeline { .. }).then(|| self.media_snapshot());
        // What the Settings window shows that a service reports.
        let shown = matches!(
            ev,
            AppEvent::Autostart(_) | AppEvent::Update(_) | AppEvent::Halo(_) | AppEvent::Addon { .. } | AppEvent::Usage(_) | AppEvent::Located(_) | AppEvent::Notify(_)
        );
        if let Some(w) = self.settings_win.as_mut().filter(|_| shown) {
            w.view.dirty = true;
        }
        // A download's bytes coming in while nobody can see the island (locked,
        // display off) wait for the next frame something else asks for: the
        // pill catches up then, as nothing else of it moves on its own.
        let unseen = matches!(ev, AppEvent::Download { line: halo_core::ytdlp::Line::Progress { .. }, .. }) && (self.locked || self.display_off);
        match ev {
            AppEvent::Backdrop => {
                let mut redraw = self.glass.on_backdrop(self.hwnd, &mut self.gfx);
                if let Some(d) = self.dock.as_mut() {
                    redraw |= d.on_backdrop();
                }
                if let Some(s) = self.dock_stack.as_mut() {
                    redraw |= s.on_backdrop();
                }
                if let Some(f) = self.dock_flyout.as_mut() {
                    redraw |= f.on_backdrop();
                }
                if let Some(lp) = self.dock_launchpad.as_mut() {
                    redraw |= lp.on_backdrop();
                }
                if redraw {
                    self.request_frame();
                }
            }
            AppEvent::Media(session) => {
                let prev_key = self.st.media.as_ref().map(|m| m.track_key.clone());
                match session {
                    Some(mut s) => {
                        // Keep already-decoded art if the track didn't change.
                        if s.art.is_none() {
                            if let Some(prev) = &self.st.media {
                                if prev.track_key == s.track_key {
                                    s.art = prev.art.clone();
                                    s.art_color = prev.art_color;
                                }
                            }
                        }
                        let changed = prev_key.as_deref() != Some(s.track_key.as_str());
                        if changed {
                            self.st.lyrics = LyricsState { track_key: s.track_key.clone(), status: LyricsStatus::Idle, ..Default::default() };
                            if self.st.settings.lyrics && !s.title.is_empty() {
                                if let Some(svc) = self.services.as_ref() {
                                    self.st.lyrics.status = LyricsStatus::Loading;
                                    svc.request_lyrics(&s);
                                }
                            }
                        }
                        self.st.media = Some(s);
                    }
                    None => {
                        self.st.media = None;
                        self.st.lyrics = LyricsState::default();
                    }
                }
                if let Some(w) = self.dock_widgets.as_mut() {
                    w.mark_dirty();
                }
                if self.dock_flyout.is_some() {
                    self.sync_dock_tray();
                }
            }
            AppEvent::MediaTimeline { track_key, timeline } => {
                if let Some(m) = self.st.media.as_mut() {
                    if m.track_key == track_key {
                        m.timeline = timeline;
                        if let Some(w) = self.dock_widgets.as_mut() {
                            w.mark_dirty();
                        }
                    }
                }
            }
            AppEvent::MediaArt { track_key, art } => {
                if let Some(m) = self.st.media.as_mut() {
                    if m.track_key == track_key {
                        m.art_color = art.as_ref().map(|a| a.accent_color());
                        m.art = art;
                        if let Some(w) = self.dock_widgets.as_mut() {
                            w.mark_dirty();
                        }
                    }
                }
            }
            AppEvent::Lyrics { track_key, result } => {
                if self.st.lyrics.track_key == track_key {
                    if let Some(w) = self.dock_widgets.as_mut() {
                        w.mark_dirty();
                    }
                    match result {
                        crate::events::LyricsResult::Found { lyrics, source, ruby, wants_ja_readings } => {
                            self.st.lyrics.status = LyricsStatus::Found;
                            self.st.lyrics.lyrics = Some(lyrics);
                            self.st.lyrics.source = source;
                            self.st.lyrics.ruby = ruby;
                            self.st.lyrics.wants_ja_readings = wants_ja_readings;
                            // The first Japanese song whose kanji went unread
                            // switches Japanese readings on, as its switch in
                            // Add-ons would: it downloads once (3.8 MB) and
                            // the song is read again with romaji. Only people
                            // who play Japanese songs get it; switched off by
                            // hand, it stays off (the Music page still offers it).
                            if halo_core::addons::ja_switches_on(&self.st.settings, wants_ja_readings) {
                                pinfo!("lyrics: a Japanese song's kanji went unread; switching Japanese readings on");
                                self.st.settings.set_addon(halo_core::addons::JAPANESE_READINGS.id, true);
                                self.st.cmd(Command::SaveSettings);
                            }
                        }
                        crate::events::LyricsResult::Instrumental => self.st.lyrics.status = LyricsStatus::Instrumental,
                        crate::events::LyricsResult::NotFound => self.st.lyrics.status = LyricsStatus::NotFound,
                        crate::events::LyricsResult::Error(e) => self.st.lyrics.status = LyricsStatus::Error(e),
                    }
                }
            }
            AppEvent::Volume { level, muted } => {
                let first = !self.st.volume.known;
                self.st.volume = crate::state::VolumeState { level, muted, known: true };
                self.sync_dock_tray();
                if !first && self.st.settings.hud_volume {
                    self.st.show_hud(HudKind::Volume { level, muted }, 1.6);
                }
            }
            AppEvent::Mic { muted } => {
                let first = !self.mic_known;
                self.mic_known = true;
                if !first && self.st.settings.hud_mic && !self.locked && !self.display_off {
                    self.st.offer_popup(HudKind::Mic { muted });
                }
            }
            AppEvent::Brightness { level } => {
                let prev = self.last_brightness.replace(level);
                let pct = (level.clamp(0.0, 1.0) * 100.0).round() as u8;
                if let Some(f) = self.dock_flyout.as_mut() {
                    if f.set_brightness_pct(pct) {
                        self.request_frame();
                    }
                }
                if prev.is_some_and(|p| (p - level).abs() > 0.004) && self.st.settings.hud_brightness && !self.locked && !self.display_off {
                    self.st.show_hud(HudKind::Brightness { level }, 1.6);
                }
            }
            AppEvent::Power(p) => {
                let old = self.st.power;
                self.st.power = p;
                self.sync_dock_tray();
                if p.saver != old.saver {
                    self.sync_dock();
                }
                if self.st.settings.hud_power && p.has_battery {
                    if p.on_ac != old.on_ac {
                        if p.on_ac && !self.locked && !self.display_off {
                            self.st.mascot.greet(self.st.now);
                        }
                        self.st.show_hud(HudKind::Charging { percent: p.percent, plugged: p.on_ac }, 2.2);
                    } else if !p.on_ac
                        && ((old.percent > 20 && p.percent <= 20)
                            || (old.percent > 15 && p.percent <= 15)
                            || (old.percent > 10 && p.percent <= 10))
                    {
                        if !self.locked && !self.display_off {
                            self.st.mascot.greet(self.st.now);
                        }
                        self.st.show_hud(HudKind::LowBattery { percent: p.percent }, 4.0);
                    } else if p.on_ac
                        && ((old.percent < 80 && p.percent >= 80) || (old.percent < 100 && p.percent >= 100))
                    {
                        if !self.locked && !self.display_off {
                            self.st.mascot.greet(self.st.now);
                        }
                        self.st.show_hud(HudKind::Charging { percent: p.percent, plugged: true }, 3.0);
                    }
                }
                if self.st.settings.hud_power_mode && p.saver != old.saver && !self.locked && !self.display_off {
                    let label = if p.saver { "Battery Saver" } else { "Balanced" }.into();
                    self.st.offer_popup(HudKind::PowerMode { label });
                }
            }
            AppEvent::Bluetooth { name, connected, battery, audio } => {
                if connected {
                    self.bt_name = name.clone();
                    self.bt_battery = battery;
                } else if self.bt_name == name {
                    self.bt_name.clear();
                    self.bt_battery = None;
                }
                self.sync_dock_tray();
                self.refresh_bt_batteries();
                if self.st.settings.hud_bluetooth {
                    self.st.offer_popup(HudKind::Bluetooth { name, connected, battery, audio });
                }
            }
            AppEvent::BluetoothSeed { name, battery } => {
                if self.bt_name.is_empty() {
                    self.bt_name = name;
                    self.bt_battery = battery;
                    self.sync_dock_tray();
                }
                self.refresh_bt_batteries();
            }
            AppEvent::BluetoothBatteries(list) => {
                if self.bt_batteries != list {
                    self.bt_batteries = list;
                    // Backfill battery % on an active Bluetooth connect HUD if it arrived without one.
                    if let Some(ref mut hud) = self.st.hud {
                        if let HudKind::Bluetooth { name, connected: true, battery, .. } = &mut hud.kind {
                            if battery.is_none() {
                                if let Some((_, pct, _)) = self.bt_batteries.iter().find(|(n, _, _)| n.eq_ignore_ascii_case(name)) {
                                    *battery = Some(*pct);
                                    if self.bt_name.eq_ignore_ascii_case(name) {
                                        self.bt_battery = Some(*pct);
                                    }
                                    self.request_frame();
                                }
                            }
                        }
                    }
                    if self.dock_widgets.is_some() {
                        let live = self.dock_widget_live_data();
                        if let Some(w) = self.dock_widgets.as_mut() {
                            if w.set_live_data(live) {
                                self.request_frame();
                            }
                        }
                    }
                }
            }
            AppEvent::Wifi(w) => {
                let first = self.wifi_connected.is_none();
                self.wifi_connected = Some(w.connected);
                let d = services::network::query_details();
                let ssid = d.ssid.or_else(|| w.ssid.clone());
                self.wifi_ssid = ssid.clone().unwrap_or_default();
                self.wifi_internet = Some(w.internet);
                self.wifi_signal = d.signal_pct;
                self.wifi_security = d.security;
                self.sync_dock_tray();
                // Nobody can see it: old news by the time they're back; initial seed stays silent.
                if !first && self.st.settings.hud_wifi && !self.locked && !self.display_off {
                    self.st.offer_popup(HudKind::Wifi { connected: w.connected, ssid, internet: w.internet });
                }
            }
            AppEvent::UsbEjected { letter, ok, err } => {
                if ok {
                    if self.last_usb_drive == Some(letter) {
                        self.last_usb_drive = None;
                    }
                    self.st.notify(
                        Icon::Check,
                        palette::GREEN,
                        "Safely ejected",
                        format!("You can remove {letter}: now"),
                        3.5,
                        None,
                    );
                } else {
                    self.st.notify(
                        Icon::Disk,
                        palette::RED,
                        format!("Couldn't eject {letter}:"),
                        err.unwrap_or_else(|| "Drive is in use".to_string()),
                        4.5,
                        None,
                    );
                }
                self.update_due();
                self.request_frame();
            }
            AppEvent::Fullscreen(on) => {
                self.fullscreen_on = on;
                // The readout and its peeks first, then whether the island shows.
                self.sync_game();
                self.sync_dock_autohide(true);
            }
            AppEvent::Foreground => {
                // Switching to another app closes transient dock popovers unless a tray icon's context menu is active.
                if !self.is_our_foreground_window()
                    && !self.dock_flyout.as_ref().is_some_and(|f| f.suppress_foreground_close())
                    && !self.dock_launchpad.as_ref().is_some_and(|lp| lp.in_reveal_grace())
                {
                    self.close_dock_popovers();
                }
                // All monitors: the island goes where the active window is.
                if self.st.settings.monitor == MonitorChoice::All {
                    self.refresh_monitor();
                }
                self.sync_dock_autohide(false);
                self.start_raises();
                let quiet_now = services::fullscreen::in_quiet_session();
                if quiet_now && !self.was_quiet_session {
                    if self.st.media.as_ref().is_some_and(|m| m.timeline.playing) {
                        if let Some(s) = self.services.as_ref() {
                            s.media_cmd(MediaCmd::PlayPause);
                        }
                        if let Some(ms) = self.st.media.as_mut() {
                            let now = self.st.now;
                            ms.timeline.position_s = ms.timeline.position_at(now);
                            ms.timeline.sampled_at = now;
                            ms.timeline.playing = false;
                            self.st.media_paused_at = Some(now);
                        }
                    }
                }
                self.was_quiet_session = quiet_now;
            }
            AppEvent::DockAppsChanged => {
                if self.dock_genie.is_some() {
                    self.dock_apps_deferred = true;
                } else {
                    self.refresh_dock_apps();
                }
            }
            AppEvent::DockWindowThumb { hwnd: raw_hwnd, capture: (img, r) } => {
                if let Some(d) = self.dock.as_mut() {
                    let rc = RECT { left: r[0], top: r[1], right: r[2], bottom: r[3] };
                    d.set_app_thumb_with_rect(HWND(raw_hwnd as *mut _), img, rc);
                }
            }
            AppEvent::WidgetOptimizeDone { freed_mb } => {
                if let Some(w) = self.dock_widgets.as_mut() {
                    w.finish_optimize(freed_mb);
                    self.request_frame();
                }
            }
            AppEvent::DockPinFolder(spec) => {
                if !self.st.settings.dock_pinned.iter().any(|p| p.eq_ignore_ascii_case(&spec)) {
                    let before = self.st.settings.clone();
                    self.st.settings.dock_pinned.push(spec);
                    self.settings_changed(&before);
                    self.save_settings();
                    if let Some(w) = self.settings_win.as_mut() {
                        w.view.dirty = true;
                    }
                    self.request_frame();
                }
            }
            AppEvent::DockWindowMinimizing { hwnd: raw_hwnd, capture } => {
                let instant = self.reduce_motion || self.st.power.saver;
                if !self.locked && !self.display_off && !self.fullscreen_hidden && self.dock.is_some() {
                    let target = HWND(raw_hwnd as *mut _);
                    let mut icon_rect = self.dock.as_ref().and_then(|d| d.icon_screen_rect_for_hwnd(target));
                    if icon_rect.is_none() {
                        if let (Some(d), Some(w)) = (self.dock.as_mut(), self.dock_apps.as_mut()) {
                            let apps = w.refresh_with_pinned_and_recent(
                                &self.st.settings.dock_pinned,
                                &mut self.st.settings.dock_recent,
                            );
                            d.set_apps(apps);
                            icon_rect = d.icon_screen_rect_for_hwnd(target);
                        }
                    }
                    if let Some(icon_rect) = icon_rect {
                        let cap = capture
                            .map(|(img, r)| (img, RECT { left: r[0], top: r[1], right: r[2], bottom: r[3] }))
                            .or_else(|| {
                                let img = self.dock.as_ref().and_then(|d| d.app_thumb(target))?;
                                let rc = self
                                    .dock
                                    .as_ref()
                                    .and_then(|d| d.app_thumb_rect(target))
                                    .or_else(|| crate::dock_genie::restored_window_rect(target))?;
                                Some((img, rc))
                            })
                            .or_else(|| {
                                // Fallback so apps never silently skip Genie even if PrintWindow fails.
                                let rc = crate::dock_genie::restored_window_rect(target)?;
                                let mut px = vec![0u8; 64 * 40 * 4];
                                for chunk in px.chunks_exact_mut(4) {
                                    chunk.copy_from_slice(&[0x28, 0x22, 0x20, 0xFF]);
                                }
                                Some((crate::gfx::ImageData::new(64, 40, px), rc))
                            });
                        if let Some((img, win_rc)) = cap {
                            if let Some(d) = self.dock.as_mut() {
                                d.set_app_thumb_with_rect(target, img.clone(), win_rc);
                            }
                            if !instant {
                                self.dock_genie = None;
                                let shared = self.gfx.d3d_handles();
                                if let Ok(g) = crate::dock_genie::DockGenie::start(
                                    &self.monitor,
                                    img,
                                    win_rc,
                                    icon_rect,
                                    crate::dock_genie::GenieDir::Minimize,
                                    shared,
                                ) {
                                    self.dock_genie = Some(g);
                                }
                            }
                            self.request_frame();
                        }
                    }
                }
            }
            AppEvent::TopWindows(places) => {
                // The self-test puts its own window under the island.
                if self.selftest.is_none() {
                    self.top_windows = places;
                    self.sync_dock_autohide(true);
                    self.request_frame();
                }
            }
            AppEvent::ShelfAdd(paths) if self.expanded && self.st.page == PageKind::Script && pages::script::take_drop(&mut self.st, &paths) => {
                // A text file dropped on the Script page becomes the script.
                self.drag_hover = false;
                self.st.drag_hover = false;
                self.request_frame();
            }
            AppEvent::ShelfAdd(paths) => {
                let n = self.st.store.shelf.add_paths(&paths, self.st.unix);
                for p in &paths {
                    self.st.cmds.push(Command::LoadThumb(p.clone()));
                }
                self.st.save();
                self.st.mascot.greet(self.st.now);
                self.st.page = PageKind::Shelf;
                self.drag_hover = false;
                self.st.drag_hover = false;
                self.expand();
                pinfo!("shelf: {n} new item(s)");
            }
            AppEvent::ShelfFolderPicked(dir) => {
                self.st.settings.shelf_folder = dir.clone();
                self.shelf_folder_seen.clear();
                self.st.store.shelf.clear_unpinned();
                self.st.save();
                self.save_settings();
                self.scan_shelf_folder();
                if let Some(w) = self.settings_win.as_mut() {
                    w.view.dirty = true;
                }
                self.st.toast("Shelf folder updated");
                self.request_frame();
                pinfo!("shelf folder set to: {dir}");
            }
            AppEvent::DragHover(on) => {
                self.drag_hover = on;
                self.st.drag_hover = on;
                if on {
                    // The Script page takes a text file; everything else goes to the Shelf.
                    if !(self.expanded && self.st.page == PageKind::Script) {
                        self.st.page = PageKind::Shelf;
                    }
                    self.expand();
                } else {
                    self.maybe_schedule_collapse();
                }
            }
            AppEvent::ShelfThumb { path, image } => {
                // The answer to an app icon the System page asked for (only that
                // answer touches its icons), and to the Shelf when it asked too.
                let ours = self.icon_wait.remove(&path);
                let for_shelf = !ours || self.st.shelf_thumbs.contains_key(&path);
                if ours {
                    let px = pages::system::icon_px(self.gfx.scale());
                    self.st.app_icons.insert(path.clone(), image.as_ref().map(|i| pages::system::shrink_icon(i, px)));
                }
                if for_shelf {
                    self.st.shelf_thumbs.insert(path, image);
                }
            }
            AppEvent::System(m) => {
                // A reading still on its way when the page closed is dropped.
                if self.sysmon_on || self.st.game.active {
                    self.st.system = *m;
                }
                // Over a game the frame rate goes with each reading, once a second.
                if self.st.game.active {
                    self.st.game.rate = self.frames.as_ref().and_then(|f| f.rate());
                    let fps = self.st.game.rate.map(|r| r.fps);
                    let before: Vec<f32> = self.st.game.history.values().collect();
                    self.st.game.history.push(fps);
                    if let Some(w) = self.dock_widgets.as_mut().filter(|w| w.has_fps_widget()) {
                        w.mark_dirty();
                    }
                    // Peeks only: a sharp drop shows the readout (at most every half minute).
                    let now = clock::mono();
                    if let Some(fps) = fps.filter(|_| self.st.settings.game_peek) {
                        if now >= self.game_peek_until && now - self.game_drop_at >= DROP_PEEK_EVERY_S && halo_core::frames::sharp_drop(&before, fps) {
                            self.game_drop_at = now;
                            self.peek_game("the frame rate dropped");
                        }
                    }
                }
            }
            AppEvent::FpsAccess(a) => {
                if self.st.game.access == FpsAccess::Asking {
                    self.blur_text();
                }
                if a != self.st.game.access {
                    pinfo!("show over games: frames {a:?}");
                }
                self.st.game.access = a;
                self.sync_game();
            }
            AppEvent::PawnIoInstalled(res) => match res {
                Ok(true) => {
                    pinfo!("pawnio: installed (reboot required)");
                    self.st.game.pawnio = crate::state::PawnIoStatus::RebootNeeded;
                    self.st.toast("Restart PC to finish CPU sensor setup");
                }
                Ok(false) => {
                    pinfo!("pawnio: installed and ready");
                    self.st.game.pawnio = crate::state::PawnIoStatus::Idle;
                    self.st.toast("CPU temp sensor installed");
                }
                Err(e) => {
                    pwarn!("pawnio: install failed ({e})");
                    self.st.game.pawnio = crate::state::PawnIoStatus::Failed(e);
                }
            },
            AppEvent::AppleMusic(status) => self.on_apple_music(status),
            AppEvent::Phone(e) => self.on_phone(e),
            AppEvent::Beam(e) => self.on_beam(e),
            AppEvent::Paired(e) => self.on_paired(e),
            AppEvent::Halo(ev) => self.on_halo(ev),
            AppEvent::Autostart(on) => self.st.ui.autostart = Some(on),
            AppEvent::CleanerStep(line) => {
                if self.st.ui.cleaner_log.len() >= 40 {
                    self.st.ui.cleaner_log.remove(0);
                }
                self.st.ui.cleaner_log.push(line);
            }
            AppEvent::Cleaned(bytes) => {
                self.st.ui.cleaning = None;
                self.st.ui.cleaned_last = Some((bytes, now));
                let msg = format!("Freed {}", halo_core::sysmon::fmt_bytes(bytes));
                self.st.ui.cleaner_log.push(format!("✓ Completed — {msg}"));
                self.st.toast(&msg);
            }
            AppEvent::Translated { req_id, result } => {
                if req_id == self.st.ui.tr_req_id {
                    self.st.ui.tr_loading = false;
                    match result {
                        Ok((text, det)) => {
                            self.st.ui.tr_output = text;
                            self.st.ui.tr_detected = det;
                            self.st.ui.tr_error = None;
                        }
                        Err(e) => {
                            self.st.ui.tr_error = Some(e);
                        }
                    }
                }
            }
            AppEvent::EmailDone { req_id, result } => {
                if req_id == self.st.ui.em_req_id {
                    self.st.ui.em_loading = false;
                    match result {
                        Ok(text) => {
                            self.st.ui.em_output = text;
                            self.st.ui.em_error = None;
                        }
                        Err(e) => {
                            self.st.ui.em_error = Some(e);
                        }
                    }
                }
            }
            AppEvent::Addon { id, status } => {
                // A late report from before a switch-off doesn't bring it back.
                if self.st.settings.fetch_on(id) || status == AddonStatus::Off {
                    self.st.addons.insert(id, status);
                }
                if id == halo_core::addons::PRAYER_TIMES.id {
                    if status == AddonStatus::Ready && self.st.settings.addon_on(id) && self.st.prayer.places.is_none() {
                        self.prayer_ready();
                    } else if status == AddonStatus::Off {
                        self.prayer_off();
                    }
                }
                // Japanese readings arrived for the song that asked for them:
                // read it again (its lyrics come from the cache).
                if id == halo_core::addons::JAPANESE_READINGS.id && status == AddonStatus::Ready && self.st.lyrics.wants_ja_readings {
                    if let (Some(svc), Some(m)) = (self.services.as_ref(), self.st.media.as_ref()) {
                        if m.track_key == self.st.lyrics.track_key {
                            pinfo!("lyrics: Japanese readings are on this PC; reading the song again");
                            svc.request_lyrics(m);
                        }
                    }
                }
            }
            AppEvent::Update(services::update::UpdateEvent::Checked(r)) => {
                let open = self.updater.as_mut().is_some_and(|u| u.checked(&mut self.st, r, crate::updates::unix_now()));
                self.schedule_update();
                self.fetch_setup();
                // Check for updates… found one to install: the Update sheet.
                if open {
                    self.expand();
                }
                // A frame, so a new version's notice goes up now, not with the next redraw.
                self.request_frame();
            }
            AppEvent::Update(services::update::UpdateEvent::Downloaded(r)) => {
                if self.updater.as_mut().is_some_and(|u| u.fetched(&mut self.st, r)) {
                    self.expand();
                }
                self.request_frame();
            }
            AppEvent::Located(found) => self.on_located(found),
            AppEvent::Cities { file, got } => pages::prayer::cities_came(&mut self.st, file, got),
            ev @ (AppEvent::Weather(_) | AppEvent::WeatherPlace(_)) => self.on_weather(ev),
            AppEvent::News(got) => self.on_news(got),
            AppEvent::Gcal(ev) => self.on_gcal(ev),
            AppEvent::License(r) => self.on_license(r),
            AppEvent::LicenseStanding { seat, standing } => {
                if let Some(active_device) = services::license::on_standing(&mut self.st, seat, standing, &mut self.license_look) {
                    self.st.ui.license_conflict = Some((active_device, None));
                    if !matches!(self.mode, Mode::Expanded(_)) {
                        self.st.cmds.push(Command::SetPage(pages::PageKind::Settings));
                    }
                }
                self.sync_dock();
                self.request_frame();
            }
            AppEvent::LicenseConflictChoice { take_over, code } => {
                if take_over {
                    if let Some(code) = code {
                        self.st.ui.pro_redeeming = true;
                        let job = services::license::redeem_job(code, true, self.sink.clone());
                        if !self.services.as_ref().is_some_and(|s| s.run_job(job)) {
                            self.st.ui.pro_redeeming = false;
                            self.st.ui.pro_trouble = Some("The license check couldn't start. Try again.".into());
                        }
                    } else if let Some(lic) = self.st.ui.license.as_ref().and_then(|l| l.as_ref().ok()).map(|g| g.lic.clone()) {
                        let job = services::license::takeover_job(lic, self.sink.clone());
                        let _ = self.services.as_ref().is_some_and(|s| s.run_job(job));
                    }
                } else if code.is_some() {
                    self.st.ui.pro_trouble = Some("Kept active on the other PC.".into());
                } else {
                    services::license::pause_conflict(&mut self.st);
                }
                self.sync_dock();
                self.request_frame();
            }
            AppEvent::Stocks(ev) => self.st.stocks.apply(ev, self.st.unix),
            AppEvent::Notify(ev) => self.on_notify(ev),
            AppEvent::Usage(ev) => self.on_usage(ev),
            AppEvent::AdzanEnded => self.adzan_ended(),
            AppEvent::Download { id, line } => {
                self.download_line(id, line);
                self.sync_dock_tray();
            }
            AppEvent::DownloadEnded { id, ok } => {
                self.download_ended(id, ok);
                self.sync_dock_tray();
            }
            AppEvent::Log(s) => pinfo!("{s}"),
        }
        if let Some(before) = media_before {
            self.after_media_change(before, now);
        }
        if !unseen {
            self.request_frame();
        }
    }

    /// (player, track, playing) of the current media session.
    fn media_snapshot(&self) -> Option<(String, String, bool)> {
        self.st.media.as_ref().map(|m| (m.app_id.clone(), m.track_key.clone(), m.is_playing()))
    }

    /// Track the pause grace period and the title peek after a media update.
    fn after_media_change(&mut self, before: Option<(String, String, bool)>, now: f64) {
        let Some(m) = self.st.media.as_ref() else {
            self.st.media_paused_at = None;
            return;
        };
        let playing = m.is_playing();
        let same_player = before.as_ref().is_some_and(|b| b.0 == m.app_id);
        let new_track = before.as_ref().is_none_or(|b| b.1 != m.track_key);
        if playing {
            self.st.media_paused_at = None;
        } else if !same_player {
            // A different (or first) session that isn't playing: no grace.
            self.st.media_paused_at = None;
        } else if before.as_ref().is_some_and(|b| b.2) {
            // Playing -> paused: the pill lingers for a while.
            self.st.media_paused_at = Some(now);
        }
        // A new track starting while collapsed: show its title for a moment.
        if playing && new_track && !self.expanded {
            self.st.ui.peek_until = now + 3.0;
        }
    }

    // ------------------------------------------------------------ island state

    /// The island open on one of its About sheets (What's New, About).
    fn open_sheet(&mut self, sheet: crate::pages::settings::Sheet) {
        if self.expanded && self.st.page == PageKind::Settings {
            self.st.ui.about_sheet = Some(sheet);
        } else {
            self.st.open_about_sheet(sheet);
            self.expand();
        }
    }

    fn resolved_start_page(&self) -> PageKind {
        let tabs = pages::tabs(&self.st);
        let p = PageKind::from_key(&self.st.settings.start_page);
        if tabs.contains(&p) { p } else { pages::first_tab(&self.st) }
    }

    fn expand(&mut self) {
        if !self.expanded {
            self.expanded = true;
            self.cancel_hover();
            // A recorder installed or removed since the last look (one registry read).
            if self.selftest.is_none() {
                self.st.recorder = services::recorder::installed();
            }
            self.check_recorder_alive();
            // A recording under way opens on its page: Pause and Stop are there.
            if self.st.rec_live() && self.st.record_on() {
                self.st.page = PageKind::Record;
            } else if self.st.page == PageKind::Record && !self.st.record_on() {
                self.st.page = self.resolved_start_page();
            } else if self.st.page != PageKind::Settings && !pages::tabs(&self.st).contains(&self.st.page) {
                self.st.page = self.resolved_start_page();
            }
            if self.st.page == PageKind::Notifications {
                self.notify_cmd(NotifyCmd::Check);
            } else if matches!(self.st.page, PageKind::Addons | PageKind::Ai) {
                self.halo_account(HaloCmd::CheckPro);
            }
        }
        self.request_frame();
    }

    /// Expand Halo Island when triggered from the bottom dock, and arm auto-hide
    /// so it collapses back automatically if the pointer never moves onto the island.
    fn expand_from_dock(&mut self) {
        self.expand();
        if self.expanded && !self.hovering && !self.text_focus && !self.drag_hover && !self.menu_open && !self.phone_holds() {
            self.dock_expanded = true;
            const DOCK_EXPAND_GRACE_MS: u32 = 2500;
            unsafe {
                SetTimer(self.hwnd, TIMER_COLLAPSE, DOCK_EXPAND_GRACE_MS.max(self.st.settings.collapse_delay_ms), None);
            }
        }
    }

    /// (Re)start the hover dwell from `p`.
    fn arm_hover(&mut self, p: Point) {
        self.hover_arm = Some(p);
        unsafe {
            SetTimer(self.hwnd, TIMER_HOVER, self.st.settings.hover_delay_ms.max(1), None);
        }
    }

    fn cancel_hover(&mut self) {
        self.hover_arm = None;
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_HOVER);
        }
    }

    fn report_display(&self) -> String {
        format!(
            "{}x{} @ DPI {}",
            self.monitor.rect.right - self.monitor.rect.left,
            self.monitor.rect.bottom - self.monitor.rect.top,
            self.monitor.dpi
        )
    }

    fn maybe_trim_working_set(&mut self) {
        if self.expanded || self.dock_expanded || self.settings_win.is_some() {
            return;
        }
        const TRIM_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);
        if self.last_ws_trim.is_some_and(|t| t.elapsed() < TRIM_COOLDOWN) {
            return;
        }
        self.last_ws_trim = Some(std::time::Instant::now());
        unsafe {
            use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
        if !self.in_selftest && self.selftest.is_none() {
            if let Some(mb) = services::report::process_working_set_mb() {
                if mb >= 250 {
                    services::report::report_anomaly(
                        "MEM_SPIKE",
                        &format!("working set {mb} MB after trim"),
                        self.report_display(),
                    );
                }
            }
        }
    }

    fn collapse(&mut self) {
        let was_open = self.expanded || self.dock_expanded;
        self.dock_expanded = false;
        if self.expanded {
            self.expanded = false;
            if self.adzan_preview {
                self.adzan_ended();
            }
            if self.text_focus {
                self.blur_text();
            }
            self.set_sysmon(false);
            // Sums shown in the Halo tab hide again, and it opens on Today next time.
            self.st.halo_account.reveal = false;
            self.st.halo_account.day = halo_account::DayPick::Today;
            self.st.halo_account.scroll = 0.0;
            self.st.ui.tab_more_open = false;
            self.st.ui.power_menu_open = false;
            self.st.ui.power_confirm = None;
            self.st.ui.tab_drag = None;
            // When "Open where you left off" is off, reset to the configured start page for the
            // next open; otherwise close Settings back to the page it was opened from.
            if !self.st.settings.remember_page {
                self.st.ui.before_settings = None;
                self.st.page = self.resolved_start_page();
            } else if self.st.page == PageKind::Settings {
                self.st.page = self.st.ui.before_settings.take().filter(|p| pages::tabs(&self.st).contains(p)).unwrap_or_else(|| pages::first_tab(&self.st));
            }
            self.st.update.sheet = false;
            self.st.update.said = None;
            // A notice that arrived while expanded gets its full time now.
            let min_until = self.st.now + 4.0;
            if let Some(n) = self.st.notice.as_mut() {
                n.until = n.until.max(min_until);
            }
        }
        self.request_frame();
        if was_open {
            self.maybe_trim_working_set();
        }
    }

    /// Nothing holds the open island: no pointer on it, no pin, typing,
    /// file drag, press or Phone drop.
    fn free_to_collapse(&self) -> bool {
        !self.hovering && !self.st.pinned && !self.text_focus && !self.drag_hover && !self.menu_open && self.input.pressed_id.is_none() && !self.phone_holds()
    }

    /// The right-click menu closed: the island stays open with the pointer
    /// back on it, and closes after the hold's grace without.
    fn menu_closed(&mut self) {
        if !std::mem::take(&mut self.menu_open) || !self.expanded || self.hovering {
            return;
        }
        let mut pt = POINT::default();
        let on_island = unsafe { GetCursorPos(&mut pt).is_ok() && windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut pt).as_bool() } && {
            let s = self.gfx.scale();
            self.hovering_inside(Point::new(pt.x as f32 / s, pt.y as f32 / s))
        };
        if on_island {
            // As a move onto it would: watch for the pointer leaving again.
            self.hovering = true;
            unsafe {
                let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut tme);
            }
        } else {
            self.maybe_schedule_collapse();
        }
    }

    /// The pointer left the open island: it starts closing on the next frame,
    /// or after `collapse_delay_ms` when the user set a grace.
    fn pointer_left(&mut self) {
        if !self.expanded || !self.free_to_collapse() {
            return;
        }
        match self.st.settings.collapse_delay_ms {
            0 => {
                self.collapse_due = true;
                self.request_frame();
            }
            ms => unsafe {
                SetTimer(self.hwnd, TIMER_COLLAPSE, ms, None);
            },
        }
    }

    /// A hold ended (see [`HOLD_GRACE_MS`]): close soon unless the pointer is on the island.
    fn maybe_schedule_collapse(&mut self) {
        if self.expanded && !self.hovering && !self.st.pinned && !self.text_focus && !self.drag_hover && !self.menu_open && !self.phone_holds() {
            unsafe {
                SetTimer(self.hwnd, TIMER_COLLAPSE, HOLD_GRACE_MS.max(self.st.settings.collapse_delay_ms), None);
            }
        }
    }

    /// The System page opened or closed. Open, its readings arrive each
    /// second; with the history kept the minute behind them arrives at once,
    /// else each opening starts a fresh minute.
    fn set_sysmon(&mut self, on: bool) {
        if on == self.sysmon_on {
            return;
        }
        self.sysmon_on = on;
        // The self-test shows sample readings; the real sources get their own check.
        if self.selftest.is_some() {
            return;
        }
        if on && self.sysmon.is_none() {
            self.start_sysmon();
        }
        if let Some(s) = &self.sysmon {
            s.open(on);
        }
        // The readout over a game still draws from them.
        if !on && !self.st.settings.system_history_on() && !self.st.game.active {
            self.st.system.clear();
        }
    }

    fn start_sysmon(&mut self) {
        self.sysmon_rest = self.rest_now();
        match services::sysmon::SysMon::start(self.sink.clone(), self.st.settings.system_history_on(), self.sysmon_rest) {
            Ok(s) => self.sysmon = Some(s),
            Err(e) => pwarn!("sysmon: couldn't start ({e})"),
        }
    }

    /// Nobody at the PC (locked, or the display off) and battery saver.
    fn rest_now(&self) -> halo_core::sysmon::Rest {
        halo_core::sysmon::Rest { away: self.locked || self.display_off, saver: self.st.power.saver }
    }

    /// The System reader rests while nobody is at the PC, and its kept minute
    /// also on battery saver (`halo_core::sysmon::reads`). What it drops, the
    /// page drops too, so a minute from before never shows as the last one.
    fn tell_sysmon_rest(&mut self) {
        let rest = self.rest_now();
        if rest == self.sysmon_rest || self.selftest.is_some() {
            return;
        }
        self.sysmon_rest = rest;
        if let Some(s) = &self.sysmon {
            s.rest(rest);
        }
        if !halo_core::sysmon::reads(self.sysmon_on, self.st.game.active, self.st.settings.system_history_on(), rest) {
            self.st.system.clear();
        }
    }

    /// Over a full-screen app the island hides when the setting says Hide, and
    /// under Show over games while the readout is away: between its peeks
    /// (peeks only), or once Alt+Shift+F hid it. Then nothing covers the game,
    /// and Windows sends its frames straight to the screen.
    fn fullscreen_hides(&self, now: f64) -> bool {
        self.fullscreen_on && (self.st.settings.hide_in_fullscreen || (self.st.game.active && self.readout_away(now)))
    }

    /// Show over games: the readout is off the screen. It stays unless the
    /// person picked peeks (`Settings::game_peek`) or hid it.
    fn readout_away(&self, now: f64) -> bool {
        if self.st.settings.game_peek {
            now >= self.game_peek_until
        } else {
            self.game_hidden
        }
    }

    /// Shows or hides the island for what is in front now.
    fn apply_fullscreen(&mut self, now: f64) {
        let hide = self.fullscreen_hides(now);
        if hide != self.fullscreen_hidden {
            self.fullscreen_hidden = hide;
            // Leaving, the window hides once the slide is over (`frame`).
            // The self-test looks at the end state at once.
            let slide = self.selftest.is_none();
            if !hide || !slide {
                unsafe {
                    let _ = ShowWindow(self.hwnd, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
                }
                self.gfx.set_shown(!hide);
            }
            if let Some(d) = self.dock.as_mut() {
                d.set_fullscreen_hidden(hide);
            }
            if hide {
                self.close_dock_preview();
            }
            self.fs_slide = slide.then_some((now, hide));
            self.request_frame();
            if hide {
                self.collapse();
                self.cancel_hover();
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_COLLAPSE);
                }
                self.hovering = false;
                self.input.mouse = None;
            } else if std::mem::take(&mut self.pending_clip_image) {
                self.on_clipboard_image();
            }
            let why = if self.fullscreen_on && !self.st.settings.hide_in_fullscreen && self.st.game.active { " (show over games)" } else { "" };
            pinfo!("fullscreen app {}: island {}{why}", if self.fullscreen_on { "in front" } else { "gone" }, if hide { "hidden" } else { "shown" });
            // Notices held back wait for the game to leave, not for a peek.
            if !hide && !self.fullscreen_on {
                self.show_held_notice(now);
            }
        }
        if !hide {
            // A borderless game or a browser in F11 may have taken the
            // top of the topmost band, and an island shown again after
            // a full-screen app is not raised by showing it.
            self.start_raises();
        }
    }

    /// Show over games: the readout shows over the game, and stays (peeks
    /// only: for a few seconds).
    fn peek_game(&mut self, why: &str) {
        let now = clock::mono();
        if !self.st.settings.game_peek {
            self.game_hidden = false;
            pinfo!("show over games: readout shows and stays ({why})");
            self.apply_fullscreen(now);
            return;
        }
        self.game_peek_until = now + PEEK_S;
        unsafe {
            SetTimer(self.hwnd, TIMER_PEEK, (PEEK_S * 1000.0) as u32, None);
        }
        pinfo!("show over games: readout shows ({why})");
        self.apply_fullscreen(now);
    }

    /// Alt+Shift+F: hide the readout, or show it again (peeks only: show it
    /// for a few seconds, or hide it again before its time).
    fn toggle_readout(&mut self) {
        if !self.st.game.active {
            return;
        }
        let now = clock::mono();
        if !self.st.settings.game_peek {
            self.game_hidden = !self.game_hidden;
            pinfo!("show over games: readout {} (Alt+Shift+F)", if self.game_hidden { "hidden until the next game" } else { "shows again" });
            self.apply_fullscreen(now);
            return;
        }
        if now < self.game_peek_until {
            self.game_peek_until = 0.0;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_PEEK);
            }
            self.apply_fullscreen(now);
        } else {
            self.peek_game("Alt+Shift+F");
        }
    }

    /// Alt+Shift+F belongs to Halo only while a game is in front.
    fn set_peek_hotkey(&mut self, on: bool) {
        if on == self.peek_hotkey {
            return;
        }
        unsafe {
            if on {
                match RegisterHotKey(self.helper, HOTKEY_PEEK, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, u32::from(b'F')) {
                    Ok(()) => self.peek_hotkey = true,
                    Err(e) => pwarn!("show over games: Alt+Shift+F is taken ({e})"),
                }
            } else {
                let _ = UnregisterHotKey(self.helper, HOTKEY_PEEK);
                self.peek_hotkey = false;
            }
        }
    }

    /// Alt+Shift+S belongs to Halo only while the Script page can read.
    fn set_script_hotkey(&mut self, on: bool) {
        if on == self.script_hotkey {
            return;
        }
        unsafe {
            if on {
                match RegisterHotKey(self.helper, HOTKEY_SCRIPT, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, u32::from(b'S')) {
                    Ok(()) => self.script_hotkey = true,
                    Err(e) => pwarn!("script: Alt+Shift+S is taken ({e})"),
                }
            } else {
                let _ = UnregisterHotKey(self.helper, HOTKEY_SCRIPT);
                self.script_hotkey = false;
            }
        }
    }

    /// The Script page: a reading pauses while its page isn't on screen, the
    /// island may close once nothing holds it, and the shortcut is Halo's
    /// only while there's a script to read on the page. Whether Record shows
    /// is asked as the page comes on screen.
    fn script_tick(&mut self) {
        let shown = self.expanded && self.st.page == PageKind::Script && !self.locked && !self.display_off && !self.fullscreen_hidden;
        if shown && !self.script_shown && self.selftest.is_none() {
            self.st.recorder = services::recorder::installed();
        }
        self.script_shown = shown;
        if !shown && self.st.script.playing() {
            self.st.script.pause(self.st.now);
        }
        let held = self.st.script_holds_island();
        if self.script_held && !held {
            self.maybe_schedule_collapse();
        }
        self.script_held = held;
        let can_read = self.st.page == PageKind::Script && !self.st.store.script.is_empty() && (self.expanded || self.st.script.active);
        self.set_script_hotkey(can_read && self.selftest.is_none());
    }

    /// Halo Island Recorder's word on its recording, or "show yourself"
    /// (`recorder_message`). True when the island takes it: it shows the
    /// recording, or opened on its Record page.
    fn on_recorder_message(&mut self, m: halo_core::recorder::Message, sender: isize) -> bool {
        use halo_core::recorder::{Message, Phase};
        // Only an installed recorder that reads the Record page's links
        // writes: the Record tab can show from now on (remembered).
        self.st.recorder = true;
        if !self.st.store.recorder_island {
            self.st.store.recorder_island = true;
            self.st.cmd(Command::SaveStore);
        }
        if !self.st.record_on() {
            return false;
        }
        let taken = match m {
            // Hidden for a full-screen app, the island can't be the recorder's face.
            Message::Show if self.fullscreen_hidden => false,
            // A show while Record is still opening the recorder comes from
            // the launch Record caused: taken, and the island stays as it is.
            Message::Show if self.st.rec.opening_until > clock::mono() => true,
            Message::Show => {
                self.st.page = PageKind::Record;
                self.expand();
                true
            }
            Message::State { phase, elapsed_ms, error } => {
                let now = clock::mono();
                let rec = &mut self.st.rec;
                rec.opening_until = 0.0;
                if phase == Phase::Idle {
                    rec.phase = None;
                    rec.sender = 0;
                    rec.error = error.map(|e| (e, now + REC_ERROR_S));
                } else {
                    rec.phase = Some(phase);
                    rec.elapsed_ms = elapsed_ms;
                    rec.at = now;
                    rec.sender = sender;
                    rec.error = None;
                }
                true
            }
        };
        self.request_frame();
        taken
    }

    /// A recorder gone mid-recording (closed, crashed) leaves no recording
    /// behind on the island. A window check, only while one is under way.
    fn check_recorder_alive(&mut self) {
        let sender = self.st.rec.sender;
        if self.st.rec_live() && sender != 0 && !unsafe { IsWindow(HWND(sender as *mut core::ffi::c_void)) }.as_bool() {
            pinfo!("recorder: its window went away mid-recording");
            self.st.rec = crate::state::RecView::default();
            self.request_frame();
        }
    }

    /// Out of the recorder's video (and every other capture) while a recording
    /// runs, on the Windows versions that can leave a window out.
    fn sync_recording_capture(&mut self, on: bool) {
        if on == self.rec_excluded {
            return;
        }
        self.rec_excluded = on;
        if !on || window::windows_build().is_some_and(|b| b >= crate::glass::EXCLUDE_FROM_CAPTURE_BUILD) {
            window::exclude_from_capture(self.hwnd, window::CaptureOwner::Recording, on);
        }
    }

    /// Out of screen shares and recordings while the Script page shows, and
    /// until the island has closed over it.
    fn sync_script_capture(&mut self, on: bool) {
        if on == self.script_excluded {
            return;
        }
        self.script_excluded = on;
        if !on {
            window::exclude_from_capture(self.hwnd, window::CaptureOwner::Script, false);
            return;
        }
        let ok = window::windows_build().is_some_and(|b| b >= crate::glass::EXCLUDE_FROM_CAPTURE_BUILD)
            && window::exclude_from_capture(self.hwnd, window::CaptureOwner::Script, true);
        if self.st.script_hidden != Some(ok) {
            pinfo!("script: {}", if ok { "left out of screen capture" } else { "Windows can't leave the island out of screen capture" });
        }
        self.st.script_hidden = Some(ok);
    }

    /// Show over games: the readout shows while the setting is on and a
    /// full-screen app has the island's monitor with the island over it.
    /// It follows the full-screen app; the readings and the frame count run
    /// only meanwhile.
    fn sync_game(&mut self) {
        let want = self.st.settings.game_stats && self.fullscreen_on && !self.st.settings.hide_in_fullscreen && self.selftest.is_none();
        if want != self.st.game.active {
            self.st.game.active = want;
            self.set_peek_hotkey(want);
            if !want {
                self.game_peek_until = 0.0;
                self.game_hidden = false;
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_PEEK);
                }
            }
            if want && self.sysmon.is_none() {
                self.start_sysmon();
            }
            // A failure last time is tried again with each new game.
            if want && matches!(self.st.game.access, FpsAccess::Failed(_)) {
                self.st.game.access = FpsAccess::Unknown;
            }
            if let Some(s) = &self.sysmon {
                s.game(want);
            }
            if !want {
                self.frames = None;
                self.game_pid = None;
                self.st.game.rate = None;
                self.st.game.app = None;
                if !self.sysmon_on && !self.st.settings.system_history_on() {
                    self.st.system.clear();
                }
            }
            pinfo!("show over games: readout {}", if want { "on" } else { "off" });
        }
        if !want {
            self.apply_fullscreen(clock::mono());
            return;
        }
        let pid = services::fullscreen::fullscreen_pid();
        if pid != self.game_pid {
            self.game_pid = pid;
            self.st.game.app = pid.and_then(services::sysmon::app_name);
            self.st.game.rate = None;
            self.st.game.history = Default::default();
            if let (Some(f), Some(p)) = (&self.frames, pid) {
                f.set_target(p);
            }
            pinfo!("show over games: {} in front", self.st.game.app.as_deref().unwrap_or("an app"));
            // A game came to the front: the readout shows for a moment.
            self.peek_game("a game came to the front");
        } else {
            self.apply_fullscreen(clock::mono());
        }
        let Some(pid) = pid else { return };
        if self.frames.is_none() && matches!(self.st.game.access, FpsAccess::Unknown | FpsAccess::Ready) {
            match services::frames::Frames::start(pid) {
                Ok(f) => {
                    self.frames = Some(f);
                    self.st.game.access = FpsAccess::Ready;
                }
                // Tells the one-time OK apart from a sign-out still to come
                // (once: a check that said yes isn't asked again).
                Err(services::frames::StartError::NoAccess) if self.st.game.access == FpsAccess::Ready => {
                    self.st.game.access = FpsAccess::NeedsOk;
                }
                Err(services::frames::StartError::NoAccess) => self.check_fps(),
                Err(services::frames::StartError::Failed(why)) => {
                    pwarn!("frames: couldn't start ({why})");
                    self.st.game.access = FpsAccess::Failed(why);
                }
            }
        }
    }

    /// Asks (off the UI thread) whether Windows lets Halo read frames.
    fn check_fps(&mut self) {
        if self.selftest.is_some() || matches!(self.st.game.access, FpsAccess::Checking | FpsAccess::Asking) {
            return;
        }
        self.st.game.access = FpsAccess::Checking;
        services::frames::check_async(self.sink.clone());
    }

    /// Puts the island back on top after another window came forward. Apps
    /// often make themselves topmost just after they take the focus, with no
    /// event of their own, so a few more checks follow over the next two
    /// seconds. (Exclusive full-screen still covers every window.)
    fn start_raises(&mut self) {
        if !self.shown || self.fullscreen_hidden {
            return;
        }
        self.raise_if_covered();
        self.raises_left = RAISE_REPEATS;
        unsafe {
            SetTimer(self.hwnd, TIMER_RAISE, RAISE_INTERVAL_MS, None);
        }
    }

    /// Raises the island when a window sits above it or it lost its topmost
    /// style, and logs each culprit once.
    fn raise_if_covered(&mut self) {
        let topmost = unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0;
        let above = services::fullscreen::window_above(self.hwnd);
        if topmost && above.is_none() {
            return;
        }
        let key = if topmost { above.clone().unwrap_or_default() } else { String::new() };
        if self.covered_by.insert(key) {
            match (&above, topmost) {
                (_, false) => pinfo!("island lost its topmost style; raised again"),
                (Some(class), true) => pinfo!("island covered by a {class} window; raised again"),
                (None, true) => {}
            }
        }
        self.raise_topmost();
    }

    /// Top of the topmost band, without taking the focus.
    fn raise_topmost(&self) {
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        if let Some(d) = self.dock.as_ref() {
            d.raise_topmost();
        }
        if let Some(g) = self.dock_genie.as_ref() {
            g.raise_topmost();
        }
        if let Some(lp) = self.dock_launchpad.as_ref() {
            unsafe {
                let _ = SetWindowPos(lp.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        if let Some(f) = self.dock_flyout.as_ref() {
            unsafe {
                let _ = SetWindowPos(f.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        if let Some(s) = self.dock_stack.as_ref() {
            unsafe {
                let _ = SetWindowPos(s.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    fn set_noactivate(&self, on: bool) {
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let flag = WS_EX_NOACTIVATE.0 as isize;
            let new = if on { ex | flag } else { ex & !flag };
            if new != ex {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, new);
            }
        }
    }

    fn focus_text(&mut self) {
        if self.text_focus {
            return;
        }
        self.text_focus = true;
        unsafe {
            self.prev_foreground = GetForegroundWindow();
            self.set_noactivate(false);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.hwnd);
        }
    }

    fn blur_text(&mut self) {
        self.input.focused = None;
        if !self.text_focus {
            return;
        }
        self.text_focus = false;
        self.set_noactivate(true);
        unsafe {
            if !self.prev_foreground.is_invalid() && IsWindow(self.prev_foreground).as_bool() && GetForegroundWindow() == self.hwnd {
                let _ = SetForegroundWindow(self.prev_foreground);
            }
        }
        self.maybe_schedule_collapse();
    }

    fn refresh_monitor(&mut self) {
        let m = match self.st.settings.monitor {
            MonitorChoice::Cursor => {
                window::monitor_info(windows::Win32::Graphics::Gdi::HMONITOR(self.monitor.handle as *mut core::ffi::c_void))
                    .unwrap_or_else(|| window::pick_monitor(MonitorChoice::Primary))
            }
            c => window::pick_monitor(c),
        };
        if m != self.monitor {
            pinfo!("monitor: {:?} dpi {}", m.rect, m.dpi);
            self.monitor = m;
            self.set_dpi(m.dpi);
            self.layout_surface();
        }
        if let Some(d) = self.dock.as_mut() {
            d.set_monitor(&self.monitor, services::apps_use_light_theme());
        }
        if let Some(w) = self.dock_widgets.as_mut() {
            w.on_monitor_changed(&self.monitor);
        }
        // The refresh rate may have changed too (60 <-> 144 Hz).
        self.clock.set_monitor(m.handle);
        self.request_frame();
    }

    fn mouse_dip(&self, lp: LPARAM) -> Point {
        let x = (lp.0 & 0xffff) as u16 as i16 as f32;
        let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
        let s = self.gfx.scale();
        Point::new(x / s, y / s)
    }

    fn hit_at(&self, p: Point) -> Option<Hit> {
        self.hits.iter().rev().find(|h| h.rect.contains(p)).copied()
    }

    /// Whether `p` is over a part of the window that takes the mouse: the
    /// whole canvas while expanded (hit margin), only the island collapsed
    /// (floating: its outline and the gap above it, see [`hit_mask_for`]).
    fn hovering_inside(&self, p: Point) -> bool {
        if self.expanded {
            return self.island.canvas_rect_at(self.cx).contains(p);
        }
        if self.island.floating() {
            return self.hit_mask().contains(p);
        }
        self.island.body_rect_at(self.cx).contains(p)
    }

    /// Where the window takes the mouse now (see [`hit_mask_for`]).
    fn hit_mask(&self) -> HitMask {
        hit_mask_for(&self.island, self.cx, self.expanded, self.rests_hidden())
    }

    /// The closed island rests invisible, a strip at the top edge that only
    /// catches the pointer: the Hidden idle look. (Stepped aside, Halo's
    /// mini handle shows.)
    fn rests_hidden(&self) -> bool {
        self.mode == Mode::Idle && self.st.settings.idle_style == IdleStyle::Hidden
    }

    /// Step aside: where the island rests (what it shows at rest, the clock
    /// or the song, never the strip it steps aside to), from the edge it
    /// hangs from to its bottom, in screen pixels. Classic's shoulders and
    /// the floating Pill's gap count: they cover what is under them too.
    fn rest_rect(&self) -> RECT {
        let g = activities::geom(&activities::resting_mode(&self.st), &self.st);
        let floating = self.island.floating();
        let w = g.w + if floating { 0.0 } else { 2.0 * SHOULDER };
        let h = g.h + if floating { pill::TOP_GAP } else { 0.0 };
        let s = self.gfx.scale();
        let cx = self.surface.x as f32 + self.cx * s;
        let left = (cx - w * s / 2.0).floor() as i32;
        let right = (cx + w * s / 2.0).ceil() as i32;
        RECT { left, top: self.surface.y, right, bottom: self.surface.y + (h * s).ceil() as i32 }
    }

    /// Step aside (off since 0.2.6, see `Settings::step_aside`) while an app window
    /// reaches under where the island rests. Over a full-screen app the
    /// full-screen choice decides instead (Hide, or Stay on top for the
    /// readout over games). Each frame, before the mode is picked: it only
    /// compares a few rects.
    fn sync_aside(&mut self) {
        let r = self.rest_rect();
        let under = self.top_windows.iter().any(|t| t[0] < r.right && t[2] > r.left && t[1] < r.bottom && t[3] > r.top);
        let aside = self.st.settings.step_aside && !self.fullscreen_on && under;
        if aside != self.st.aside {
            self.st.aside = aside;
            let why = if aside { "a window is under the island; it rests out of the way" } else { "nothing under the island; it rests as before" };
            self.log_queue.push(format!("step aside: {why}"));
        }
    }

    /// Whether `p`, where the window took the mouse, is off the island.
    /// GPU renderer: the invisible hit mask trails a moving outline by up to
    /// [`MASK_INTERVAL`], and a pointer over the part the island already left
    /// (well outside its shape and shoulders) gets no hover. Software
    /// renderer: see [`App::over_shadow`].
    fn over_stale_mask(&self, p: Point) -> bool {
        if self.input.down {
            return false;
        }
        if !self.gfx.needs_hit_mask() {
            return self.over_shadow(p);
        }
        if self.island.settled() {
            return false;
        }
        let r = if self.expanded { self.island.canvas_rect_at(self.cx) } else { self.island.hover_rect_at(self.cx).inset(-SHOULDER - 2.0, 0.0) };
        !Rect::new(r.x, r.y, r.w, r.h + 2.0).contains(p)
    }

    /// Software renderer, floating island (the Pill theme) collapsed: a
    /// layered window takes the mouse wherever its pixels aren't fully
    /// transparent. That renderer draws the pill without its shadow
    /// (`pill::shape::draw_body`), so what's left beside the outline is its
    /// anti-aliased edge: a pointer there is off the island (no hover, no
    /// click, no menu). (The GPU renderer's hit mask decides on its own.)
    /// `p` is a pixel's corner: its centre is tested, so an edge pixel the
    /// outline mostly covers still counts.
    fn over_shadow(&self, p: Point) -> bool {
        if self.expanded || !self.island.floating() || self.gfx.needs_hit_mask() {
            return false;
        }
        let half = 0.5 / self.gfx.scale();
        !self.hit_mask().contains(Point::new(p.x + half, p.y + half))
    }

    fn target_mode(&self) -> Mode {
        if self.expanded {
            return Mode::Expanded(self.st.page);
        }
        activities::collapsed_mode(&self.st)
    }

    /// Island geometry for `m`. The resting pill lifts a little under the
    /// pointer: instant feedback while the hover dwell runs.
    fn geom_for(&self, m: &Mode) -> Geom {
        let mut g = activities::geom(m, &self.st);
        // The theme builder's corners, at rest (Halo Pro, Classic).
        let custom = self.st.settings.custom_look.filter(|_| self.st.settings.pro && self.st.settings.notch_theme == NotchTheme::Classic);
        if let (Some(c), Mode::Idle | Mode::Activity(_)) = (custom, m) {
            g.r = c.radius.clamp(2.0, g.h / 2.0);
        }
        let liftable = match m {
            Mode::Idle => self.st.settings.idle_style != IdleStyle::Hidden,
            Mode::Activity(_) => true,
            _ => false,
        };
        if liftable && self.hovering && !self.expanded {
            if pill::on(self.st.settings.notch_type) {
                // Floating, it swells evenly about its middle and stays a capsule.
                pill::motion::hover_lift(g)
            } else {
                Geom::new(g.w + HOVER_LIFT.0, g.h + HOVER_LIFT.1, g.r + HOVER_LIFT.2)
            }
        } else {
            g
        }
    }

    // ------------------------------------------------------------ frame

    /// Halo's eyes (Settings › Halo Mascot). Fresh and awake each time they
    /// come back to the island; still while nobody is there or on battery
    /// saver. Input since the last frame, by Windows' own count (read only on
    /// frames drawn anyway: blinks, the doze, the pointer), holds off the
    /// doze or wakes them with a wave.
    fn sync_mascot(&mut self) {
        let shown = self.mode == Mode::Idle && !self.fullscreen_hidden && activities::mascot_shows(&self.st);
        let now = self.st.now;
        let m = &mut self.st.mascot;
        m.still = self.locked || self.display_off || self.st.power.saver;
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        let tick = if shown && unsafe { GetLastInputInfo(&mut li) }.as_bool() { li.dwTime } else { self.input_tick };
        if shown && !self.mascot_shown {
            m.reset(now);
        } else if shown && tick != self.input_tick {
            // When it came, so the doze lands 8 s after it, not after this frame.
            let age = unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.wrapping_sub(tick) as f64 / 1000.0;
            m.input(now - age.min(now - m.last_input()).max(0.0));
        }
        self.input_tick = tick;
        self.mascot_shown = shown;
        let listen = shown && !m.still && matches!(m.pose(now), Pose::Doze(_) | Pose::Sleep);
        if listen != self.mascot_listens {
            self.mascot_listens = listen;
            // Mouse and keyboard (generic desktop page, usages 2 and 6), from
            // anywhere while they're asked for.
            self.register_raw_input();
        }
        self.sync_eye_gaze();
    }

    /// Reads the OS cursor in island canvas DIPs and its quantized gaze vector.
    fn cursor_gaze_dip(&self) -> Option<(Point, (f32, f32))> {
        let mut pt = POINT::default();
        let ok = unsafe {
            GetCursorPos(&mut pt).is_ok()
                && windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut pt).as_bool()
        };
        if !ok {
            return None;
        }
        let scale = self.gfx.scale().max(1.0);
        let dip = Point::new(pt.x as f32 / scale, pt.y as f32 / scale);
        let eye_c = self.island.body_rect_at(self.cx).center();
        Some((dip, halo_core::peek::gaze(eye_c, dip)))
    }

    /// Starts/stops `TIMER_EYE_GAZE` so idle eyes track the cursor anywhere on
    /// screen only while visible and while the user is active at the PC.
    fn sync_eye_gaze(&mut self) {
        let want = !self.locked
            && !self.display_off
            && !self.st.power.saver
            && self.selftest.is_none()
            && self.mode == Mode::Idle
            && !self.fullscreen_hidden
            && activities::idle_eyes_shown(&self.st);
        if want && !self.eye_gaze_timer_on {
            self.eye_gaze_timer_on = true;
            if let Some((dip, key)) = self.cursor_gaze_dip() {
                self.input.gaze_mouse = Some(dip);
                self.input.gaze_moved_at = clock::mono();
                self.eye_gaze_key = Some(key);
            }
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_EYE_GAZE, EYE_GAZE_MS, None);
            }
        } else if !want && self.eye_gaze_timer_on {
            self.eye_gaze_timer_on = false;
            self.input.gaze_mouse = None;
            self.eye_gaze_key = None;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_EYE_GAZE);
            }
        }
    }

    fn sample_eye_gaze(&mut self) {
        if self.locked
            || self.display_off
            || self.st.power.saver
            || self.mode != Mode::Idle
            || self.fullscreen_hidden
            || !activities::idle_eyes_shown(&self.st)
        {
            self.sync_eye_gaze();
            return;
        }
        let Some((dip, key)) = self.cursor_gaze_dip() else {
            return;
        };
        let now = clock::mono();
        if self.eye_gaze_key != Some(key) {
            self.eye_gaze_key = Some(key);
            self.input.gaze_mouse = Some(dip);
            self.input.gaze_moved_at = now;
            if self.input.mouse.is_none() {
                self.request_frame();
            }
        } else if face::on(self.st.settings.notch_theme)
            && self.input.mouse.is_none()
            && self.input.gaze_moved_at.is_finite()
            && now - self.input.gaze_moved_at >= 2.5
        {
            self.input.gaze_moved_at = f64::NEG_INFINITY;
            self.request_frame();
        }
    }

    /// Caps Lock's pop-up on or off: the keyboard's raw input comes to the
    /// island while it is (with Halo's doze, mouse too). Nothing of it is
    /// kept or logged: `raw_key` looks at the Caps Lock key alone.
    fn sync_raw_input(&mut self) {
        let caps = self.st.settings.hud_caps && self.selftest.is_none();
        if caps == self.caps_listens {
            return;
        }
        self.caps_listens = caps;
        // Where it stands as listening starts; each press let go flips it.
        self.caps = halo_core::popups::CapsLock::seeded(caps_lock_on());
        self.register_raw_input();
    }

    /// What raw input the island wants now: the keyboard for Caps Lock or
    /// a dozing Halo, the mouse for a dozing Halo.
    fn register_raw_input(&self) {
        let dev = |usage, on: bool| {
            let (flags, target) = if on { (RIDEV_INPUTSINK, self.hwnd) } else { (RIDEV_REMOVE, HWND::default()) };
            RAWINPUTDEVICE { usUsagePage: 1, usUsage: usage, dwFlags: flags, hwndTarget: target }
        };
        let devs = [dev(2, self.mascot_listens), dev(6, self.mascot_listens || self.caps_listens)];
        if unsafe { RegisterRawInputDevices(&devs, std::mem::size_of::<RAWINPUTDEVICE>() as u32) }.is_err() {
            pwarn!("raw input: could not register");
        }
    }

    /// One raw input event: Caps Lock let go turns into its pop-up with its
    /// new state. Every other key is passed over unread.
    fn raw_key(&mut self, h: HRAWINPUT) {
        let mut raw = RAWINPUT::default();
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        let got = unsafe { GetRawInputData(h, RID_INPUT, Some(&mut raw as *mut _ as *mut core::ffi::c_void), &mut size, std::mem::size_of::<RAWINPUTHEADER>() as u32) };
        if got == u32::MAX || raw.header.dwType != RIM_TYPEKEYBOARD.0 {
            return;
        }
        let kb = unsafe { raw.data.keyboard };
        let up = u32::from(kb.Flags) & RI_KEY_BREAK != 0;
        let Some(on) = self.caps.key(kb.VKey, up) else { return };
        if !self.locked && !self.display_off {
            self.st.offer_popup(HudKind::CapsLock { on });
            self.request_frame();
        }
    }

    fn refresh_time(&mut self) {
        self.st.now = clock::mono();
        self.st.local = clock::local_shown();
        self.st.unix = clock::unix_now();
        self.sync_dock_tray();
    }

    fn tick(&mut self) {
        self.check_recorder_alive();
        let now = self.st.now;
        // The pop-up's time is up: the next waiting one comes on.
        self.st.hud_tick();
        if let Some(n) = &self.st.notice {
            if !self.expanded && !(self.hovering && self.mode == Mode::Notice) && now >= n.until {
                self.st.notice = None;
            }
        }
        if let Some(g) = self.st.greeting {
            if self.expanded || now >= g.started_at + g.duration {
                self.st.greeting = None;
            }
        }
        // A new version's notice (or "Updated to") waits for the island to be
        // free. The first frame counts (the window shows at its end).
        let free = !self.fullscreen_hidden && !self.locked && !self.display_off && !self.expanded && self.st.notice.is_none() && self.st.greeting.is_none();
        if self.updater.as_mut().is_some_and(|u| u.announce(&mut self.st, free)) {
            self.request_frame();
        }
        // The AI tab's heads-up notices wait the same way, one at a time.
        // Over a game whose readout only peeks they wait for the game to
        // leave, as held money notices do, not for a peek.
        let peeks = self.st.game.active && self.st.settings.game_peek;
        if self.st.show_usage_notice(free && !peeks, self.expanded && self.st.page == PageKind::Ai) {
            self.request_frame();
        }
        if let Some(ended) = self.st.pomodoro.tick(now) {
            pages::focus::on_phase_ended(&mut self.st, ended);
            self.st.mascot.greet(now);
        }
        self.prayer_tick();
        // Caffeine's reminder before last call waits for the island the same
        // way, behind a prayer's notice, which doesn't wait. The self-test's
        // clock jumps between pictures: it shows none.
        let here = !self.fullscreen_hidden && !self.locked && !self.display_off && !self.expanded && !peeks;
        if !self.in_selftest && self.last_call.tick(&mut self.st, here) {
            self.request_frame();
        }
        self.script_tick();
        // Prayer times, System, Stocks, AI usage or Downloader switched off: its tab is gone.
        let gone = match self.st.page {
            PageKind::Prayer => !self.st.prayer_on(),
            PageKind::System => !self.st.system_on(),
            PageKind::Games => !self.st.games_on(),
            PageKind::Stocks => !self.st.stocks_on(),
            PageKind::Caffeine => !self.st.caffeine_on(),
            PageKind::Translate => !self.st.translate_on(),
            PageKind::Email => !self.st.email_on(),
            PageKind::Widgets => !self.st.widgets_on(),
            PageKind::Downloads => !self.st.downloader_on(),
            PageKind::Notifications => !self.st.notifications_on(),
            PageKind::Ai => !self.st.ai_usage_on(),
            _ => false,
        };
        if gone {
            self.st.page = PageKind::Addons;
        }
    }

    /// Draw and show one frame. `tick` is the vblank that triggered it (None
    /// for self-test captures, which run off the clock).
    fn frame(&mut self, deferred: &mut Vec<Deferred>, tick: Option<FrameTick>) {
        let sliding_out = self.fs_slide.is_some_and(|(t0, out)| out && clock::mono() - t0 < FS_SLIDE);
        if self.fullscreen_hidden && !sliding_out {
            if self.fs_slide.take().is_some() {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.gfx.set_shown(false);
            }
            if let Some(d) = self.dock.as_mut() {
                d.set_fullscreen_hidden(true);
                d.sync_glass(false, &self.sink, self.monitor.handle, None);
            }
            if let Some(s) = self.dock_stack.as_mut() {
                s.sync_glass(false, &self.sink, self.monitor.handle, None);
            }
            if let Some(f) = self.dock_flyout.as_mut() {
                f.sync_glass(false, &self.sink, self.monitor.handle, None);
            }
            if let Some(lp) = self.dock_launchpad.as_mut() {
                lp.sync_glass(false, &self.sink, self.monitor.handle, None);
            }
            self.close_dock_preview();
            // Nothing is drawn, but timers, chimes and commands keep working.
            // Glass stops copying the screen: nobody sees the island.
            let off = RECT::default();
            self.glass.sync(false, self.hwnd, &self.sink, self.monitor.handle, off, &mut self.gfx);
            self.refresh_time();
            self.tick();
            // Halo stops listening for input: nobody sees the island.
            self.sync_mascot();
            self.run_commands(deferred);
            self.paint_settings_if_dirty(deferred);
            self.clock.set_active(self.settings_moving());
            self.motion = None;
            self.schedule_wake();
            return;
        }
        let rendered_at = clock::mono();
        self.refresh_time();
        // Stamp the frame with the vblank it will be shown after, so every
        // animation step is a whole number of refresh periods: even motion at
        // 60, 144 or 240 Hz, whatever the thread's wake-up jitter.
        let period = tick.map_or_else(|| self.clock.period(), |t| t.period);
        let anim_t = tick.map_or(rendered_at, |t| t.vblank + t.period).max(self.last_frame_t);
        let resumed = tick.is_some_and(|t| t.resumed) || self.last_frame_t == 0.0;
        // Coming out of rest, a motion advances one refresh, not the whole
        // time the clock was parked.
        let mut dt = if resumed { period } else { anim_t - self.last_frame_t };
        self.last_frame_t = anim_t;
        self.st.now = self.st.now.max(anim_t);
        self.tick();
        let now = self.st.now;
        self.sync_mascot();

        // The pointer left the open island since the last frame: the close
        // starts on this frame, no timer in between.
        if std::mem::take(&mut self.collapse_due) && self.expanded && self.free_to_collapse() {
            self.collapse();
            self.left_at = clock::mono();
        }

        // A window under where the island rests: it rests out of the way.
        self.sync_aside();
        let target = self.target_mode();
        let mut retarget = false;
        if target != self.mode {
            let new_content = activities::content_key(&target) != activities::content_key(&self.mode);
            // A morph turned around mid-fade (the pointer came back while the
            // island closed): the content coming back is the one still fading
            // out, and it fades back in from where it is, not from nothing.
            let back = self
                .outgoing
                .filter(|o| new_content && activities::content_key(&o.0) == activities::content_key(&target))
                .map(|(_, t0, _, from)| from * outgoing_left(now - t0));
            if new_content {
                // The leaving content fades from how visible it is now.
                self.outgoing = Some((self.mode, now, self.island.target(), self.island.content_alpha()));
            }
            if let (Mode::Expanded(a), Mode::Expanded(b)) = (self.mode, target) {
                if a != b {
                    let dir = if b.tab_index() > a.tab_index() { 1.0 } else { -1.0 };
                    self.page_anim = Some((a, now, dir));
                }
            }
            self.motion_name = motion_name(&self.mode, &target);
            // Reduced motion: a pop-up comes and goes without the morph.
            let hud = matches!(target, Mode::Hud(_)) || matches!(self.mode, Mode::Hud(_));
            self.st.ui.hud.still = self.reduce_motion;
            if self.reduce_motion && hud {
                self.island.snap(self.geom_for(&target));
                self.outgoing = None;
            } else {
                self.island.set_target(self.geom_for(&target), now, new_content);
            }
            if let Some(a) = back {
                self.island.resume_content(a);
            }
            self.mode = target;
            retarget = true;
            if let Mode::Expanded(p) = target {
                self.st.ui.entrance = pages::entrance::start(p, now, self.reduce_motion || self.st.power.saver || self.in_selftest);
            }
            if target == Mode::Expanded(PageKind::Downloads) {
                self.downloads_page_shown();
            }
            if target == Mode::Expanded(PageKind::Widgets) {
                self.widgets_shown(true);
            }
            if target == Mode::Expanded(PageKind::Today) {
                self.today_shown();
            }
        } else {
            if self.mode == Mode::Expanded(PageKind::Widgets) {
                self.widgets_shown(false);
            }
            if self.mode == Mode::Expanded(PageKind::Today) {
                self.today_shown();
            }
            // Size can change within a mode (a page's height, the hover lift); follow it.
            let g = self.geom_for(&self.mode);
            if g != self.island.target() {
                if self.island.settled() {
                    self.motion_name = "resize";
                }
                self.island.set_target(g, now, false);
                retarget = true;
            }
        }
        // A motion that starts on this frame moves one refresh's worth, even
        // when the previous frame was a slower ambient one.
        if retarget {
            dt = dt.min(period);
        }
        let dt = dt.clamp(0.0, 0.05) as f32;
        if !self.locked && !self.display_off {
            self.paint_dock_genie_if_needed(dt);
        }
        self.set_sysmon(
            matches!(self.mode, Mode::Expanded(PageKind::System | PageKind::Games))
                || (self.mode == Mode::Expanded(PageKind::Widgets) && matches!(self.st.ui.widget_card, 3 | 4)),
        );
        self.set_stocks_watch();
        self.set_usage_watch();
        // The Pill theme floats the island below the top edge; Halo's mini
        // handle floats 2 DIPs below it, sliding up out of the island.
        self.island.set_floating(island_gap(&self.st, self.mode));
        self.island.step(dt, now);
        self.sync_room();
        self.ensure_room();
        self.sync_spot();
        self.place_island();
        self.note_motion(retarget, rendered_at, period, dt as f64);

        let scale = self.gfx.scale();
        let (sw, sh) = (self.surface.w, self.surface.h);
        let body = self.island.body_rect_at(self.cx);
        let canvas_r = self.island.canvas_rect_at(self.cx);
        let geom = self.island.current();
        let content_alpha = self.island.content_alpha();
        // Clear what the island covered last frame as well as this one.
        let canvas_px = px_rect(canvas_r, scale, 1, sw, sh);
        let full = RECT { left: 0, top: 0, right: sw, bottom: sh };
        let dirty = px_union(self.prev_canvas_px.unwrap_or(full), canvas_px);
        self.prev_canvas_px = Some(canvas_px);
        if std::mem::take(&mut self.capture_next) {
            self.capture_rect = px_rect(canvas_r, scale, 0, sw, sh);
            self.gfx.request_capture(self.capture_rect);
        }
        let mut hits = std::mem::take(&mut self.hits);
        hits.clear();

        // The Hidden look rests invisible; Halo's mini handle stays drawn.
        let hidden_idle = self.rests_hidden();
        let floating = self.island.floating();
        // Software renderer: what of the floating island's hit area isn't
        // drawn (the gap above it) is painted at 1/255 (see hit_mask_for).
        let float_hit = if floating && !self.expanded { self.hit_mask().rect } else { None };
        // Content is masked to the island silhouette only while the outline
        // or the content moves. At rest every layout fits inside the body,
        // and skipping the mask layer keeps ambient frames cheap.
        let morphing = !self.island.settled() || self.outgoing.is_some();
        let mode = self.mode;
        let transition = self.page_anim.and_then(|(from, t0, dir)| {
            let t = ((now - t0) / PAGE_SWITCH) as f32;
            (t < 1.0).then_some(pages::PageTransition { from, t, dir })
        });
        if transition.is_none() {
            self.page_anim = None;
        }
        // Pages lay out at their final size, centred on the morphing outline,
        // so the header and the page body don't slide with the edges; the
        // outline reveals them.
        let lay = match mode {
            Mode::Expanded(_) => {
                let tgt = self.island.target();
                Rect::new(body.center().x - tgt.w / 2.0, body.y, tgt.w, tgt.h)
            }
            _ => body,
        };
        let mut wheel_left = 0.0;
        let draw_from = clock::mono();
        let mut drawn_at = draw_from;
        // Glass: copy the screen under the window while the GPU draws (the
        // self-test brings its own backdrop), then draw this frame's glass
        // before the frame starts. The look follows the glass, light or dark.
        let glass_theme = self.st.settings.notch_theme == NotchTheme::Glass;
        let window_px = RECT { left: self.surface.x, top: self.surface.y, right: self.surface.x + sw, bottom: self.surface.y + sh };
        // Only while someone can see it: not while hidden, locked or the display
        // is off. Not over a full-screen app either: copying a game's screen
        // every frame costs the game (Glass draws smoked glass there).
        let copy_on = glass_theme
            && self.selftest.is_none()
            && !hidden_idle
            && !self.locked
            && !self.display_off
            && !self.fullscreen_on
            && matches!(self.gfx.renderer(), crate::gfx::Renderer::Gpu { .. });
        self.glass.sync(copy_on, self.hwnd, &self.sink, self.monitor.handle, window_px, &mut self.gfx);
        self.sync_script_capture(self.st.page == PageKind::Script && (self.expanded || !self.island.settled()));
        self.sync_recording_capture(self.st.rec_live() && self.st.record_on());
        let mut glass_moving = false;
        let glass = if glass_theme && !hidden_idle {
            let small = !matches!(mode, Mode::Expanded(_));
            let shoulder = if floating { -1.0 } else { SHOULDER };
            let (light, p, moving) = self.glass.frame(body, geom.r, shoulder, small, now, dt, scale, &mut self.gfx);
            glass_moving = moving;
            self.gfx.set_look(halo_core::look::glass(light));
            self.gfx.prepare_glass(&p, canvas_px);
            Some(p)
        } else {
            self.gfx.set_look(pill::look(&self.st, false));
            None
        };
        // Full screen coming or going: up 20 DIPs and faded, eased.
        let slide = self.fs_slide.map(|(t0, out)| {
            let e = pages::ease_out_cubic(((now - t0) / FS_SLIDE) as f32);
            if out {
                e
            } else {
                1.0 - e
            }
        });
        if self.fs_slide.is_some_and(|(t0, out)| !out && now - t0 >= FS_SLIDE) {
            self.fs_slide = None;
        }
        let (repaint, anim, focus, ui_live) = match self.gfx.begin(dirty) {
            Ok(mut canvas) => {
                if let Some(k) = slide {
                    canvas.translate(0.0, -20.0 * k);
                    canvas.set_alpha(1.0 - k);
                }
                if self.expanded && !canvas.on_gpu() {
                    // Near-invisible hit margin: a forgiving edge for the open
                    // panel. Collapsed, only the visible shape takes the mouse.
                    // (The GPU renderer keeps this in its hit mask instead.)
                    canvas.fill_rect(canvas_r, Color::black(1.0 / 255.0));
                } else if let Some(r) = float_hit.filter(|_| !canvas.on_gpu()) {
                    // The gap above the floating pill (or the Hidden style's
                    // band at the top edge) takes the mouse too.
                    canvas.fill_rect(r, Color::black(1.0 / 255.0));
                }
                let bare_aside = mode == Mode::Aside && !morphing;
                if bare_aside {
                    // Mini handle draws its own sleek 120x4 capsule (matching the tucked dock handle).
                } else if let Some(p) = glass.as_ref() {
                    canvas.glass(p, canvas_r);
                } else {
                    let island_color = if hidden_idle { Color::black(1.0 / 255.0) } else { palette::ISLAND };
                    let border = if hidden_idle { None } else { Some(canvas.look().border) };
                    if floating {
                        // Hidden floats nothing: its band takes the mouse.
                        if !hidden_idle {
                            pill::shape::draw_body(&mut canvas, body, geom.r, island_color, border);
                        }
                    } else {
                        canvas.notch(body, geom.r, SHOULDER, island_color, border);
                    }
                }

                // Content scales about the top centre, where the island hangs
                // (floating, about the middle of the pill end of the morph).
                let pivot = if floating { pill::motion::pivot(body, self.island.target()) } else { Point::new(body.center().x, body.y) };
                if morphing {
                    canvas.clip(body);
                    if floating {
                        canvas.push_outline_mask(&pill::shape::segments(body, geom.r));
                    } else {
                        canvas.push_shape_mask(body, geom.r, SHOULDER);
                    }
                }

                // Outgoing content: laid out at its own (old) size, centred,
                // shrinking with the outline instead of being sliced, and
                // fading out on a smoothstep (it holds, then leaves). Drawn as
                // one layer, so it shrinks as a picture. Ghost input: no clicks.
                if let Some((m, t0, g, from)) = self.outgoing {
                    if now - t0 >= OUTGOING_FADE {
                        self.outgoing = None;
                    } else {
                        let old_body = Rect::new(body.center().x - g.w / 2.0, body.y, g.w, g.h);
                        let alpha = from * outgoing_left(now - t0);
                        let shrink = if floating { pill::motion::ghost_scale(geom, g, GHOST_MIN_SCALE) } else { (geom.w / g.w.max(1.0)).clamp(GHOST_MIN_SCALE, 1.0) };
                        let xf = scale_about(pivot, shrink);
                        let st = &mut self.st;
                        canvas.layered(old_body, alpha, xf, |c| {
                            let mut ghost_input = Input::default();
                            let mut ghost_hits = Vec::new();
                            let mut ghost = Ui::new(c, &mut ghost_input, &mut ghost_hits, now);
                            match m {
                                Mode::Expanded(page) => pages::draw_expanded(&mut ghost, st, old_body, page, None),
                                _ => activities::draw(&mut ghost, st, &m, old_body),
                            }
                        });
                    }
                }

                // Incoming content settles down from the bezel as it fades in,
                // as one layer, so its text doesn't re-hint every frame.
                let out = if content_alpha < 1.0 {
                    let grow = scale_about(pivot, CONTENT_SCALE_FROM + (1.0 - CONTENT_SCALE_FROM) * content_alpha);
                    let drop_by = if floating { pill::motion::CONTENT_DROP } else { CONTENT_DROP };
                    let xf = grow * Matrix3x2::translation(0.0, -drop_by * (1.0 - content_alpha));
                    let (input, st) = (&mut self.input, &mut self.st);
                    canvas.layered(union_rect(lay, body), content_alpha, xf, |c| draw_content(c, input, &mut hits, st, mode, lay, body, transition, now))
                } else {
                    draw_content(&mut canvas, &mut self.input, &mut hits, &mut self.st, mode, lay, body, transition, now)
                };
                if let Some((active_device, pending_code)) = self.st.ui.license_conflict.clone() {
                    if self.settings_win.is_none() && matches!(self.mode, Mode::Expanded(_)) {
                        let mut ui = Ui::new(&mut canvas, &mut self.input, &mut hits, now);
                        if let Some(take_over) = crate::ui::draw_license_conflict(&mut ui, body, &active_device) {
                            self.st.ui.license_conflict = None;
                            self.sink.send(AppEvent::LicenseConflictChoice { take_over, code: pending_code });
                        }
                    }
                }
                wheel_left = self.input.wheel;
                if morphing {
                    canvas.pop_shape_mask();
                    canvas.unclip();
                }
                drop(canvas);
                if let Err(e) = self.gfx.end() {
                    pwarn!("EndDraw failed: {e}");
                }
                drawn_at = clock::mono();
                out
            }
            Err(e) => {
                pwarn!("begin frame failed: {e}");
                (false, false, None, false)
            }
        };
        self.hits = hits;

        // Unconsumed wheel over the header switches pages: one page per whole
        // notch, with a short cooldown so touchpads don't race through. Over
        // page content a wheel the page didn't use does nothing (a short list
        // must not jump pages where a long one would scroll).
        if let Mode::Expanded(p) = self.mode {
            let over_header = self.input.mouse.is_some_and(|m| m.y < body.y + pages::HEADER_H);
            if wheel_left != 0.0 && over_header {
                if now - self.wheel_t > 0.25 || wheel_left.signum() != self.wheel_acc.signum() {
                    self.wheel_acc = 0.0;
                }
                self.wheel_t = now;
                self.wheel_acc += wheel_left;
                if self.wheel_acc.abs() >= 1.0 && now - self.page_switch_t > 0.3 {
                    let next = pages::step_tab(p, &self.st, self.wheel_acc < 0.0);
                    self.st.cmds.push(Command::SetPage(next));
                    self.wheel_acc = 0.0;
                    self.page_switch_t = now;
                }
            }
        }
        if let Some(t) = self.input.copy_out.take() {
            services::clipboard::set_text(self.helper, &t);
        }
        self.input.end_frame();

        // Present. A renderer switch (GPU lost, or back) leaves the other
        // renderer's content in the window's bitmap: push the hit mask in
        // full, and redraw everything on the next frame too.
        let mut renderer_changed = self.gfx.take_renderer_changed();
        let (x, y) = (self.surface.x, self.surface.y);
        if let Err(e) = self.gfx.present(x, y) {
            pwarn!("present failed: {e}");
        }
        renderer_changed |= self.gfx.take_renderer_changed();
        if renderer_changed {
            self.mask = None;
            self.prev_canvas_px = None;
        }
        let presented_at = clock::mono();
        if self.gfx.needs_hit_mask() {
            self.update_hit_mask(now);
        }
        if let (Some(t), true) = (tick, self.motion.is_some() && self.motions_logged < 6 && self.trace.len() < 200) {
            let ms = |a: f64, b: f64| ((b - a) * 1000.0) as f32;
            self.trace.push((t.periods, [ms(t.vblank, draw_from), ms(draw_from, drawn_at), ms(drawn_at, presented_at), ms(presented_at, clock::mono())]));
        }
        if !self.shown {
            self.shown = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.gfx.set_shown(true);
        }

        match focus {
            Some(true) => self.focus_text(),
            Some(false) => self.blur_text(),
            None => {}
        }
        self.run_commands(deferred);
        self.paint_settings_if_dirty(deferred);
        let ambient_ok = !self.locked && !self.display_off;
        if ambient_ok {
            self.paint_dock_if_needed(anim_t, dt, deferred);
        }

        // Decide whether to keep the frame clock running. Real motion runs
        // at the display's full refresh rate; ambient motion runs on every
        // n-th refresh (the equalizer near 60 fps, a drifting progress bar
        // near 30) and pauses while the session is locked or the display off.
        let eq_live = ambient_ok && activities::is_live(&self.mode, &self.st);
        let drift_live = ambient_ok && ui_live;
        self.glass_moving = glass_moving;
        let moving = !self.island.settled()
            || anim
            || repaint
            || renderer_changed
            || glass_moving
            || !self.st.cmds.is_empty()
            || self.outgoing.is_some()
            || self.page_anim.is_some()
            || self.fs_slide.is_some()
            || self.settings_moving()
            || (ambient_ok && self.dock_moving());
        // The display mode's rate, not the measured period: a divisor that
        // flips between 1 and 2 would be the uneven cadence it exists to avoid.
        let hz = self.clock.nominal_hz();
        self.clock.set_divisor(if moving {
            1
        } else if eq_live {
            ambient_divisor(hz, 60.0)
        } else {
            ambient_divisor(hz, 30.0)
        });
        self.clock.set_active(moving || eq_live || drift_live);
        self.schedule_wake();
        if !self.log_queue.is_empty() {
            let lines = std::mem::take(&mut self.log_queue);
            std::thread::spawn(move || lines.iter().for_each(|l| crate::plog::write("INFO", l)));
        }
        if !self.in_selftest && self.selftest.is_none() && !self.locked && !self.display_off && !resumed {
            let frame_ms = (clock::mono() - rendered_at) * 1000.0;
            if frame_ms >= 1000.0 {
                let t = clock::mono();
                let count = if t - self.stall_hits.0 <= 60.0 { self.stall_hits.1.saturating_add(1) } else { 1 };
                self.stall_hits = (t, count);
                if count >= 2 {
                    self.stall_hits = (0.0, 0);
                    services::report::report_anomaly(
                        "UI_STALL",
                        &format!("frame blocked {:.0} ms", frame_ms),
                        self.report_display(),
                    );
                }
            }
        }
    }

    /// GPU renderer: keep the window's invisible hit mask on the island.
    /// While the outline moves it follows at [`MASK_INTERVAL`]; at rest it
    /// matches exactly.
    fn update_hit_mask(&mut self, now: f64) {
        let mask = self.hit_mask();
        let due = match &self.mask {
            None => true,
            Some((m, at)) => *m != mask && (self.island.settled() || now - at >= MASK_INTERVAL),
        };
        if !due {
            return;
        }
        let prev = self.mask.map(|(m, _)| m);
        match self.gfx.push_hit_mask(self.surface.x, self.surface.y, &mask, prev.as_ref()) {
            Ok(()) => self.mask = Some((mask, now)),
            Err(e) => {
                pwarn!("hit mask update failed: {e}");
                self.mask = None;
            }
        }
    }

    /// Track how smoothly the outline moves. The first morphs after start
    /// are logged (the CI smoke test reads them); after that only morphs
    /// that dropped frames, at most one a minute.
    fn note_motion(&mut self, retarget: bool, t: f64, period: f64, dt: f64) {
        let moving = !self.island.settled();
        if retarget || !moving {
            if let Some(mut m) = self.motion.take() {
                if !moving {
                    m.frame(t);
                }
                let early = self.motions_logged < 20;
                if m.frames >= 4 && (early || (m.hitches > 0 && t - self.hitch_logged_at > 60.0)) {
                    let dwm = match (self.dwm_at_start, dwm_counters()) {
                        (Some(a), Some(b)) => format!(", dwm {} refreshes / {} composed / {} missed", b.0.wrapping_sub(a.0), b.1.wrapping_sub(a.1), b.2.wrapping_sub(a.2)),
                        _ => String::new(),
                    };
                    self.log_queue.push(format!("{} ({}{dwm})", m.summary(), self.renderer_name()));
                    if self.motions_logged < 6 && !self.trace.is_empty() {
                        let col = |i: usize| self.trace.iter().map(|f| format!("{:.1}", f.1[i])).collect::<Vec<_>>().join(" ");
                        let periods: Vec<String> = self.trace.iter().map(|f| f.0.to_string()).collect();
                        self.log_queue.push(format!("  vblanks {}; late ms {}; draw ms {}; present ms {}; mask ms {}", periods.join(" "), col(0), col(1), col(2), col(3)));
                    }
                    self.motions_logged += 1;
                    if !early {
                        self.hitch_logged_at = t;
                    }
                }
            }
        }
        if moving {
            match self.motion.as_mut() {
                Some(m) => m.frame(t),
                None => {
                    self.motion = Some(MotionStats::begin(self.motion_name, t, period, dt));
                    self.trace.clear();
                    self.dwm_at_start = dwm_counters();
                }
            }
        }
    }

    fn renderer_name(&self) -> &'static str {
        match self.gfx.renderer() {
            crate::gfx::Renderer::Gpu { warp: false } => "gpu",
            crate::gfx::Renderer::Gpu { warp: true } => "gpu-warp",
            crate::gfx::Renderer::Software => "software",
        }
    }

    /// Wake up for the next visible change (HUD expiry, countdown second, …).
    fn schedule_wake(&mut self) {
        let now = self.st.now;
        let mut next: Option<f64> = None;
        let mut consider = |t: f64| {
            if t > now {
                next = Some(next.map_or(t, |n: f64| n.min(t)));
            }
        };
        if let Some(h) = &self.st.hud {
            consider(h.until);
        }
        if let Some(n) = &self.st.notice {
            if !(self.hovering && self.mode == Mode::Notice) {
                consider(n.until);
            }
        }
        if let Some(g) = self.st.greeting {
            consider(g.started_at + g.duration);
        }
        // While hidden for a full-screen app only the phase end matters.
        let visible = !self.fullscreen_hidden;
        if let Some(b) = self.st.pomodoro.next_second_boundary(now).filter(|_| visible) {
            consider(now + b + 0.005);
        }
        if let halo_core::pomodoro::RunState::Running { ends_at } = self.st.pomodoro.run {
            consider(ends_at + 0.005);
        }
        // A recording's time, on the closed island and its page: a frame for
        // each new second while it records (none while paused), resting while
        // nobody is at the PC (the lock and display events ask for a frame).
        let watched_rec = visible && !self.locked && !self.display_off && self.st.record_on();
        if let Some(b) = self.st.rec_next_second().filter(|_| watched_rec) {
            consider(now + b + 0.005);
        }
        // The music pill wakes for every sung line (in every theme), and Pill's
        // pills for their own changes; nobody sees those while the session is
        // locked or the display is off, so they rest then (the lock and
        // display events ask for a frame, which picks them up again).
        let singing = self.mode == Mode::Activity(activities::Activity::Media);
        let watched = visible && !((pill::on(self.st.settings.notch_type) || singing) && (self.locked || self.display_off));
        if let Some(t) = activities::next_wake(&self.mode, &self.st).filter(|_| watched) {
            consider(t);
        }
        // Caffeine's reminder comes on its minute, the island asleep or not
        // (one wake a day at most).
        if let Some(t) = self.last_call.wake(&self.st) {
            consider(t);
        }
        if let Mode::Expanded(p) = self.mode {
            // A page's own changes rest while nobody is at the PC (the Prayer
            // page's countdown ticks every second); the lock and display
            // events ask for a frame, which picks them up again.
            let away = self.locked || self.display_off;
            if let Some(t) = pages::next_wake(p, &self.st).filter(|_| visible && !away) {
                consider(t + 0.005);
            }
        }
        if let Some(t) = next {
            let ms = (((t - now) * 1000.0).ceil() as u32).clamp(10, 3_600_000);
            unsafe {
                SetTimer(self.hwnd, TIMER_WAKE, ms, None);
            }
        }
    }

    fn schedule_minute_timer(&mut self) {
        let t = clock::local_now();
        let ms = (60 - t.second as u32).max(1) * 1000 + 20;
        unsafe {
            SetTimer(self.hwnd, TIMER_MINUTE, ms, None);
        }
    }

    // ------------------------------------------------------------ new versions

    /// Arm the update file's timer for the next read, or stop it while a
    /// read runs.
    fn schedule_update(&mut self) {
        let secs = self.updater.as_ref().and_then(|u| u.due_in(crate::updates::unix_now()));
        unsafe {
            match secs {
                // SetTimer waits at most about 24 days; the only timed read
                // is the one at start.
                Some(s) => {
                    SetTimer(self.hwnd, TIMER_UPDATE, s.saturating_mul(1000).clamp(1000, 0x7FFF_FFFF) as u32, None);
                }
                None => {
                    let _ = KillTimer(self.hwnd, TIMER_UPDATE);
                }
            }
        }
    }

    /// The timer fired, or someone came back to the PC: read the update file
    /// if a read is due and someone is here, not on battery saver. Otherwise
    /// it waits; the lock, display and power events call this again.
    fn update_due(&mut self) {
        let now = crate::updates::unix_now();
        let away = self.locked || self.display_off || self.st.power.saver;
        match self.updater.as_ref().and_then(|u| u.due_in(now)) {
            Some(0) if away => {}
            Some(0) => self.read_update_file(now),
            _ => self.schedule_update(),
        }
    }

    /// Check for updates… (the menu): read the update file now, even on
    /// battery saver (someone asked); the answer goes on the island.
    fn check_for_updates(&mut self) {
        let now = crate::updates::unix_now();
        if self.updater.as_mut().is_some_and(|u| u.ask(now)) {
            self.read_update_file(now);
        }
        self.request_frame();
    }

    /// Read the update file on the add-on thread; the answer comes back as
    /// `UpdateEvent::Checked`.
    fn read_update_file(&mut self, now: u64) {
        let job = services::update::check_job(self.sink.clone());
        let started = self.services.as_ref().is_some_and(|s| s.run_job(job));
        if let Some(u) = self.updater.as_mut() {
            u.begin();
            if !started {
                u.checked(&mut self.st, Err("the add-on thread isn't running".into()), now);
                self.schedule_update();
            }
        }
    }

    /// The offered version's Setup, once per release, on the add-on thread
    /// (after a look at the file, and at start for one already offered).
    fn fetch_setup(&mut self) {
        let Some((d, path)) = self.updater.as_mut().and_then(|u| u.want_setup(&mut self.st)) else { return };
        let job = services::update::download_job(self.sink.clone(), d, path);
        if !self.services.as_ref().is_some_and(|s| s.run_job(job)) && self.updater.as_mut().is_some_and(|u| u.fetched(&mut self.st, Err("the add-on thread isn't running".into()))) {
            self.expand();
        }
    }

    /// Install now (the Update sheet): run the downloaded Setup, which
    /// closes this copy and opens the new version, and quit (saving, as on
    /// any quit). Without one it opens the release's page.
    fn update_now(&mut self) {
        if let Some((setup, d)) = self.updater.as_ref().and_then(|u| u.ready_setup(&self.st)) {
            match services::update::install(&setup, &d) {
                Ok(()) => {
                    pinfo!("updates: installing {}", d.file_name());
                    self.quit(0);
                    return;
                }
                Err(e) => pwarn!("updates: couldn't run the Setup ({e}); opening the release page"),
            }
        }
        if let Some(url) = self.updater.as_ref().and_then(|u| u.download_page(&self.st)) {
            pinfo!("updates: opening {url}");
            shell::open(&url);
        }
    }

    /// Run a notice's inline action in place (the island stays collapsed),
    /// then show a check mark in the pill briefly before the notice leaves.
    fn run_inline_action(&mut self, a: InlineAction) {
        self.refresh_time();
        if a == InlineAction::Open {
            // Another app's notification: that app opens and the notice goes.
            if let Some(Notice { action: Some(NoticeAction::OpenApp(id)), .. }) = self.st.notice.take() {
                shell::open_app(&id);
            }
            return;
        }
        if a == InlineAction::DownloadClip {
            self.st.notice = None;
            self.st.page = PageKind::Downloads;
            self.expand();
            return;
        }
        if a == InlineAction::TranslateClip {
            self.st.notice = None;
            self.st.page = PageKind::Translate;
            self.expand();
            return;
        }
        if a == InlineAction::EjectUsb {
            if let Some(letter) = self.last_usb_drive {
                if let Some(n) = self.st.notice.as_mut() {
                    n.subtitle = format!("Ejecting {letter}:...");
                    n.inline = None;
                    n.until = self.st.now + 8.0;
                }
                let sink = self.sink.clone();
                let _ = std::thread::Builder::new().name("halo-usb-eject".into()).spawn(move || {
                    match services::usb::eject_drive(letter) {
                        Ok(()) => sink.send(AppEvent::UsbEjected { letter, ok: true, err: None }),
                        Err(e) => sink.send(AppEvent::UsbEjected { letter, ok: false, err: Some(e) }),
                    }
                });
            }
            return;
        }
        if a == InlineAction::StopAdzan {
            self.adzan.stop();
            self.st.prayer.adzan = false;
        }
        if a == InlineAction::Hide {
            // Gone at once, the way a notice leaves when its time is up.
            if let Some(n) = self.st.notice.as_mut() {
                n.until = self.st.now;
            }
            // A new version's: it doesn't come back.
            if let Some(u) = self.updater.as_mut() {
                u.seen(&mut self.st);
            }
            return;
        }
        if a == InlineAction::WhatsNew && self.st.notice.as_ref().is_some_and(|n| n.icon != Icon::Check) {
            shell::open(&crate::version::notes_url());
        }
        let st = &mut self.st;
        // Already done: the check mark is showing.
        if st.notice.as_ref().is_none_or(|n| n.icon == Icon::Check) {
            return;
        }
        if a == InlineAction::ShowAmount {
            // The sum and sender take the subtitle's place for a few seconds; the
            // pill turns into a check (activities.rs inline_done).
            let until = st.now + halo_account::SHOWN_S;
            if let Some(n) = st.notice.as_mut() {
                if let Some(text) = n.reveal.take() {
                    n.subtitle = text;
                    n.until = n.until.max(until);
                }
            }
            return;
        }
        match a {
            InlineAction::StartFocus => st.pomodoro.start(st.now),
            InlineAction::ShowAmount | InlineAction::StopAdzan | InlineAction::Hide | InlineAction::WhatsNew | InlineAction::Open | InlineAction::DownloadClip | InlineAction::TranslateClip | InlineAction::EjectUsb => {}
        }
        let until = st.now + INLINE_DONE_S;
        if let Some(n) = st.notice.as_mut() {
            n.icon = Icon::Check;
            n.until = until;
        }
        pinfo!("notice: inline action {a:?} done");
    }

    // ------------------------------------------------------------ prayer times

    /// Prayer times' files are in place: read its places, settle the place,
    /// and ask where the PC is when following the location.
    fn prayer_ready(&mut self) {
        let a = &halo_core::addons::PRAYER_TIMES;
        let path = paths::addons_dir().join(a.id).join(a.tag).join("places.json");
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| PlaceList::parse(&t)) {
            Ok(list) => {
                pinfo!("prayer: {} places", list.places.len());
                self.st.prayer.places = Some(std::sync::Arc::new(list));
            }
            Err(e) => {
                pwarn!("prayer: can't read the places ({e})");
                return;
            }
        }
        self.resolve_prayer_place();
        if self.st.settings.prayer.follow_location {
            self.locate();
        }
    }

    /// Prayer times switched off: nothing plays, nothing is kept.
    fn prayer_off(&mut self) {
        self.adzan.stop();
        self.st.prayer = PrayerState::default();
    }

    /// The place the times are for: the chosen one, or until there is one,
    /// the one the PC's time zone suggests. A place from the world list is
    /// kept as it is once settled; at start it comes from the lines settings
    /// keep of it (nothing online).
    fn resolve_prayer_place(&mut self) {
        let Some(list) = self.st.prayer.places.clone() else { return };
        let chosen = match self.st.settings.prayer.place.as_deref() {
            Some(id) if self.st.prayer.place.as_ref().is_some_and(|p| p.id == id) => self.st.prayer.place.clone(),
            Some(id) => halo_core::prayer::find(&list, self.st.settings.prayer.world_place.as_deref(), id),
            None => None,
        };
        let suggested = chosen.is_none();
        let place = chosen.or_else(|| halo_core::prayer::suggested_place_id(self.utc_offset_min()).and_then(|id| list.find(id)).cloned());
        let changed = place.as_ref().map(|p| &p.id) != self.st.prayer.place.as_ref().map(|p| &p.id);
        self.st.prayer.place = place;
        self.st.prayer.suggested = suggested;
        if changed {
            pinfo!("prayer: times for {}", self.st.prayer.place.as_ref().map_or("no place", |p| p.id.as_str()));
            // A new place: prayer times that passed there don't ring now.
            self.st.prayer.handled_until = Some(self.st.prayer_now());
        }
    }

    /// The PC's UTC offset in minutes, from its clock.
    fn utc_offset_min(&self) -> i32 {
        let l = &self.st.local;
        let local = halo_core::datetime::days_from_civil(l.year, l.month, l.day) * 86_400 + l.hour as i64 * 3600 + l.minute as i64 * 60 + l.second as i64;
        (((local - self.st.unix) as f64 / 900.0).round() * 15.0) as i32
    }

    /// Ask Windows where the PC is (the answer: `AppEvent::Located`).
    pub(super) fn locate(&mut self) {
        // `in_selftest`: `selftest` is taken out while a step runs.
        if self.st.prayer.locate == Locate::Asking || self.in_selftest {
            return;
        }
        self.st.prayer.locate = Locate::Asking;
        self.st.prayer.located_at = Some(self.st.unix);
        services::location::locate(self.sink.clone());
    }

    /// The nearest listed place becomes the place, while following the
    /// location (`pages::prayer::located`). The point is never saved.
    fn on_located(&mut self, found: services::location::Located) {
        use services::location::Located;
        // The Weather widget asked where the PC is (no Prayer place): read it there.
        if let Located::At(lat, lng) = found {
            let first = self.st.weather_at.is_none();
            self.st.weather_at = Some((lat, lng));
            if first && (self.st.settings.widgets_on() || self.dock_widgets_need_weather()) && self.st.weather.due(self.st.unix, halo_core::halo::WEATHER_FRESH_S) && !self.in_selftest {
                self.st.weather.asked();
                services::weather::fetch(lat, lng, self.sink.clone());
            }
        }
        // Windows can't say (or only had a coarse IP fix): fall back to
        // ipwho.is when Weather or Desktop Widgets need a place.
        let need_ip = (self.mode == Mode::Expanded(PageKind::Widgets) && self.st.settings.widgets.contains(&halo_core::halo::Widget::Weather))
            || self.st.settings.dock_widgets;
        if !matches!(found, Located::At(..)) && need_ip && !self.in_selftest && self.st.weather_place().is_none() {
            self.weather_by_ip();
        }
        match found {
            Located::Denied => self.st.prayer.locate = Locate::Denied,
            Located::Unknown => self.st.prayer.locate = Locate::Unknown,
            Located::TimedOut => self.st.prayer.locate = Locate::TimedOut,
            // Asked for the Weather widget alone (no Prayer places): the ask is
            // over, so a later "Use my location" asks again.
            Located::At(..) if self.st.prayer.places.is_none() => self.st.prayer.locate = Locate::Idle,
            // Kemenag's places, or the world's cities around it (looked up online).
            Located::At(lat, lng) => pages::prayer::located(&mut self.st, lat, lng),
        }
    }

    /// Each frame (and each minute): the prayer times that just came, and
    /// asking where the PC is again every 3 hours while following it.
    fn prayer_tick(&mut self) {
        if !self.st.prayer_on() {
            return;
        }
        if self.st.settings.prayer.follow_location && self.st.prayer.located_at.is_none_or(|t| self.st.unix - t >= 3 * 3600) {
            self.locate();
        }
        let Some(site) = self.st.prayer_site() else { return };
        let now = self.st.prayer_now();
        let Some(from) = self.st.prayer.handled_until else {
            self.st.prayer.handled_until = Some(now);
            return;
        };
        if now <= from {
            return;
        }
        self.st.prayer.handled_until = Some(now);
        for m in halo_core::prayer::prayers_between(&site, from, now) {
            match halo_core::prayer::due(m.at, now) {
                Due::Ring => self.prayer_moment(m, true),
                Due::Quiet => self.prayer_moment(m, false),
                Due::Skip => {}
            }
        }
    }

    /// A prayer's time came: the island says so and plays the chosen sound.
    /// Quiet when it's late (after a sleep) or a full-screen app hides the island.
    fn prayer_moment(&mut self, m: PrayerMoment, ring: bool) {
        let Some(site) = self.st.prayer_site() else { return };
        let place = self.st.prayer.place.as_ref().map_or(String::new(), |p| p.label.clone());
        let quiet = !ring || self.fullscreen_hidden || services::fullscreen::in_quiet_session();
        let sound = if quiet { PrayerSound::Silent } else { self.st.settings.prayer.sound };
        let mut adzan = false;
        match halo_core::addons::adzan_file(sound, m.prayer == Prayer::Subuh) {
            // A voice whose file isn't here (not downloaded yet, or deleted): the tone.
            Some((a, file)) => {
                adzan = self.play_adzan(a, file);
                if !adzan {
                    self.st.cmd(Command::Play(crate::commands::Sound::Chime));
                }
            }
            None if sound == PrayerSound::Silent => {}
            None => self.st.cmd(Command::Play(crate::commands::Sound::Chime)),
        }
        let title = pages::prayer::moment_title(m.prayer);
        let subtitle = format!("{} \u{b7} {place}", site.hhmm(m.at));
        let secs = if adzan { 200.0 } else { 60.0 };
        self.st.notify(Icon::Moon, self.st.accent, title, subtitle, secs, Some(NoticeAction::OpenPage(PageKind::Prayer)));
        if adzan {
            self.st.set_notice_inline(InlineAction::StopAdzan);
        }
        pinfo!("prayer: {} at {}{}", m.prayer.name(), site.hhmm(m.at), if quiet { ", quietly" } else { "" });
    }

    /// Start the adzan; music that plays pauses (and stays paused).
    fn play_adzan(&mut self, a: &halo_core::addons::Addon, file: &str) -> bool {
        let mut path = paths::addons_dir().join(a.id).join(a.tag).join(file);
        if !path.is_file() {
            let local = std::path::Path::new("addons").join(a.id).join(file);
            if local.is_file() {
                path = local;
            } else {
                pwarn!("prayer: {file} isn't on this PC; the tone instead");
                return false;
            }
        }
        let vol = self.st.settings.prayer.volume.clamp(0.0, 1.0) as f64;
        match self.adzan.play(&path, vol, &self.sink) {
            Ok(()) => {
                self.st.prayer.adzan = true;
                if self.st.settings.prayer.pause_music && self.st.media.as_ref().is_some_and(|m| m.is_playing()) {
                    self.st.media_cmd(MediaCmd::PlayPause);
                }
                true
            }
            Err(e) => {
                pwarn!("prayer: the adzan didn't play ({e}); the tone instead");
                false
            }
        }
    }

    /// Fade out the playing adzan over 0.3 s (on island hover).
    fn fade_out_adzan(&mut self) {
        self.adzan.fade_out_stop(300);
        self.st.prayer.adzan = false;
        self.adzan_preview = false;
        let soon = self.st.now + 4.0;
        if let Some(n) = self.st.notice.as_mut().filter(|n| n.inline == Some(InlineAction::StopAdzan)) {
            n.until = n.until.min(soon);
        }
    }

    /// OK on the countdown before a prayer: the closed island goes back to
    /// what it would show (the song and its sung line) until the prayer's
    /// time. Its moment still comes then: `prayer_tick` doesn't look at the
    /// countdown.
    fn prayer_countdown_ok(&mut self) {
        self.refresh_time();
        if let (Some(m), Some(site)) = (self.st.prayer_countdown_ok(), self.st.prayer_site()) {
            pinfo!("prayer: countdown put away until {} at {}", m.prayer.name(), site.hhmm(m.at));
        }
    }

    /// Prayer times' Sound picker: hear the voice picked (the other four
    /// prayers' one), or stop it if it plays. Nothing plays while its file
    /// is still downloading.
    fn preview_adzan(&mut self) {
        if self.st.prayer.adzan {
            self.adzan_ended();
            return;
        }
        if self.st.settings.prayer.sound == PrayerSound::Tone {
            services::sound::play(crate::commands::Sound::Chime);
            return;
        }
        if let Some((a, file)) = halo_core::addons::adzan_file(self.st.settings.prayer.sound, false) {
            if self.play_adzan(a, file) {
                self.adzan_preview = true;
            }
        }
    }

    fn adzan_ended(&mut self) {
        self.adzan.stop();
        self.st.prayer.adzan = false;
        self.adzan_preview = false;
        // The notice leaves soon after the adzan.
        let soon = self.st.now + 4.0;
        if let Some(n) = self.st.notice.as_mut().filter(|n| n.inline == Some(InlineAction::StopAdzan)) {
            n.until = n.until.min(soon);
        }
    }

    fn set_page(&mut self, p: PageKind) {
        self.st.ui.quick_open = false;
        self.st.ui.quick_query.clear();
        self.st.ui.quick_sel = 0;
        if p != self.st.page {
            if self.adzan_preview {
                self.adzan_ended();
            }
            self.st.page = p;
            self.st.ui.addon_about = None;
            // Settings is never where the island opens next time.
            if p != PageKind::Settings {
                self.st.update.sheet = false;
                self.st.ui.about_sheet = None;
                self.st.update.said = None;
                self.st.store.last_page = p.key().to_string();
                unsafe {
                    SetTimer(self.hwnd, TIMER_SAVE, 800, None);
                }
            } else {
                crate::autostart::report(self.sink.clone(), None);
            }
            self.set_sysmon(
                self.expanded
                    && (matches!(p, PageKind::System | PageKind::Games)
                        || (p == PageKind::Widgets && matches!(self.st.ui.widget_card, 3 | 4))),
            );
            if self.text_focus {
                self.blur_text();
            }
            if p == PageKind::Notifications {
                self.notify_cmd(NotifyCmd::Check);
            } else if matches!(p, PageKind::Addons | PageKind::Ai) {
                self.halo_account(HaloCmd::CheckPro);
            }
        }
    }

    fn run_commands(&mut self, deferred: &mut Vec<Deferred>) {
        let cmds = std::mem::take(&mut self.st.cmds);
        for c in cmds {
            match c {
                Command::Media(m) => {
                    if let Some(s) = self.services.as_ref() {
                        s.media_cmd(m.clone());
                    }
                    // Optimistic UI for play/pause.
                    if m == MediaCmd::PlayPause {
                        if let Some(ms) = self.st.media.as_mut() {
                            let now = self.st.now;
                            let pos = ms.timeline.position_at(now);
                            ms.timeline.position_s = pos;
                            ms.timeline.sampled_at = now;
                            ms.timeline.playing = !ms.timeline.playing;
                            // The player's confirmation will match this, so
                            // start (or end) the pause grace period here.
                            self.st.media_paused_at = (!ms.timeline.playing).then_some(now);
                        }
                    }
                }
                Command::OpenPath(p) => shell::open(&p),
                Command::RevealPath(p) => shell::reveal(&p),
                Command::DragOut(paths) => deferred.push(Deferred::DragOut(paths)),
                Command::ScanShelfFolder => self.scan_shelf_folder(),
                Command::PickShelfFolder => shell::pick_shelf_folder(self.hwnd, self.sink.clone()),
                Command::TabMenu(tabs) => deferred.push(Deferred::TabMenu(tabs)),
                Command::LicenseConflictChoice { take_over, code } => {
                    self.sink.send(AppEvent::LicenseConflictChoice { take_over, code });
                }
                Command::LoadThumb(p) => {
                    if !self.st.shelf_thumbs.contains_key(&p) {
                        self.st.shelf_thumbs.insert(p.clone(), None);
                        services::imaging::load_thumb_async(p, self.sink.clone());
                    }
                }
                Command::FocusText => self.focus_text(),
                Command::BlurText => self.blur_text(),
                Command::RecordScreen => services::recorder::record_screen(self.hwnd),
                Command::Record => {
                    let rec = self.st.settings.record;
                    services::recorder::record(self.hwnd, rec.target, rec.inputs());
                    self.st.rec.opening_until = self.st.now + REC_OPENING_S;
                    self.st.rec.error = None;
                    // A window or an area is picked on the recorder's overlay:
                    // the open island would sit over it.
                    if rec.target != halo_core::recorder::Target::Screen {
                        self.collapse();
                    }
                }
                Command::RecordPause => services::recorder::pause(),
                Command::RecordResume => services::recorder::resume(),
                Command::RecordStop => services::recorder::stop(),
                Command::ScriptPaste => {
                    // Read here, not through the text field path: that one drops line breaks.
                    let text = services::clipboard::read_text(self.hwnd).map(|t| halo_core::script::clean(&t)).filter(|t| !t.is_empty());
                    match text {
                        Some(text) => pages::script::set_text(&mut self.st, text),
                        None => pages::script::note(&mut self.st, "Copy your script first"),
                    }
                }
                Command::SaveSettings => {
                    let before = self.saved_settings.clone();
                    self.settings_changed(&before);
                    self.save_settings();
                }
                Command::ClipBack(t) => {
                    crate::services::clipboard::set_text(self.helper, &t);
                    self.st.toast("Copied");
                    self.st.notify(Icon::Clipboard, palette::BLUE, "Copied again", "", 2.0, None);
                }
                Command::PreviewAdzan => self.preview_adzan(),
                Command::PreviewHud(kind) => {
                    let secs = AppState::popup_secs(&kind);
                    self.st.show_hud(kind, secs);
                    self.request_frame();
                }
                Command::CleanDevice => {
                    self.st.ui.cleaner_open = true;
                    if self.st.ui.cleaning.is_none() {
                        self.st.ui.cleaner_log.clear();
                        self.st.ui.cleaning = Some(self.st.now);
                        services::cleaner::run(self.sink.clone());
                        self.request_frame();
                    }
                }
                Command::Translate { req_id, text, sl, tl } => {
                    services::translate::translate_async(req_id, text, sl, tl, self.sink.clone());
                }
                Command::EmailRun { req_id, mode, tone, text } => {
                    services::email::run_async(req_id, mode, tone, text, self.sink.clone());
                }
                Command::OpenSettings => self.show_settings(deferred),
                Command::ShowWhatsNew => self.open_sheet(crate::pages::settings::Sheet::WhatsNew),
                Command::SaveStore => unsafe {
                    SetTimer(self.hwnd, TIMER_SAVE, 800, None);
                },
                Command::SetPage(p) => self.set_page(p),
                Command::CheckFps => self.check_fps(),
                Command::AllowFps => {
                    // The island takes the focus for Windows' prompt (a
                    // background app's prompt waits in the taskbar), as for typing.
                    self.focus_text();
                    self.st.game.access = FpsAccess::Asking;
                    services::frames::request_access(self.sink.clone(), SendHwnd::new(self.hwnd));
                }
                Command::InstallPawnIo => {
                    if self.st.game.pawnio != crate::state::PawnIoStatus::Installing {
                        let job = services::pawnio::install_job(self.sink.clone());
                        if self.services.as_ref().is_some_and(|s| s.run_job(job)) {
                            self.st.game.pawnio = crate::state::PawnIoStatus::Installing;
                        } else {
                            self.st.game.pawnio =
                                crate::state::PawnIoStatus::Failed("Downloader unavailable".into());
                        }
                        self.request_frame();
                    }
                }
                Command::OpenBugReport => {
                    let disp = format!(
                        "{}x{} @ DPI {}",
                        self.monitor.rect.right - self.monitor.rect.left,
                        self.monitor.rect.bottom - self.monitor.rect.top,
                        self.monitor.dpi
                    );
                    services::report::open_dialog("bug", None, String::new(), disp);
                }
                Command::LoadAppIcon(path) => {
                    if !self.st.app_icons.contains_key(&path) {
                        self.st.app_icons.insert(path.clone(), None);
                        self.icon_wait.insert(path.clone());
                        services::imaging::load_thumb_async(path, self.sink.clone());
                    }
                }
                Command::SetPinned(b) => {
                    self.st.pinned = b;
                    if !b {
                        self.maybe_schedule_collapse();
                    }
                }
                Command::Collapse => self.collapse(),
                Command::Power(action) => {
                    services::power::execute(action);
                }
                Command::SetPowerPlan(plan) => {
                    if services::power::set_power_plan(plan) {
                        self.st.ui.power_plan = Some(plan);
                        if self.st.settings.hud_power_mode && !self.locked && !self.display_off {
                            self.st.offer_popup(HudKind::PowerMode { label: plan.label().into() });
                        }
                    }
                }
                Command::Play(s) => services::sound::play(s),
                Command::OpenUrl(u) => shell::open(&u),
                Command::RedeemLicense(code) => {
                    let job = services::license::redeem_job(code, false, self.sink.clone());
                    if !self.services.as_ref().is_some_and(|s| s.run_job(job)) {
                        self.st.ui.pro_redeeming = false;
                        self.st.ui.pro_trouble = Some("The license check couldn't start. Try again.".into());
                    }
                }
                Command::ForgetLicense => {
                    services::license::forget();
                    self.st.ui.license = Some(Err(None));
                    self.sync_dock();
                }
                Command::Update => self.update_now(),
                Command::CheckForUpdates => self.check_for_updates(),
                Command::InstallOnNextStart => {
                    if let Some(u) = self.updater.as_mut() {
                        u.install_on_next_start(&mut self.st);
                    }
                }
                Command::SetAutostart(on) => {
                    self.st.ui.autostart = Some(on);
                    crate::autostart::report(self.sink.clone(), Some(on));
                }
                Command::Phone(c) => self.phone_cmd(c),
                Command::Beam(c) => self.beam_cmd(c),
                Command::Pair(c) => self.pair_cmd(c),
                Command::Usage(c) => self.usage_cmd(c),
                // The self-test's pictures use the files it seeds (none from the website).
                Command::GetCities(file) => {
                    if self.selftest.is_none() {
                        services::cities::fetch(file, self.sink.clone());
                    }
                }
                Command::Locate => {
                    // A press asks again; an internet-address guess from before is asked again too.
                    self.st.weather_ip = None;
                    self.locate();
                }
                Command::Download(c) => self.download_cmd(c),
                Command::Notify(c) => self.notify_cmd(c),
                Command::GcalConnect => self.gcal_connect(),
                Command::GcalDisconnect => self.gcal_disconnect(),
                Command::GcalRefresh => self.ensure_gcal(true),
            }
        }
        self.sync_phone_offer();
        self.sync_pair_offer();
    }

    // ------------------------------------------------------------ notifications

    /// Notifications came on (`ask`: by its chip in Settings' tabs row, so
    /// Windows' question comes now) or the app started with it on.
    fn start_notify(&mut self, ask: bool) {
        self.st.notify_access = NotifyAccess::Unknown;
        services::notifications::set_hide_windows_banner(self.st.settings.notifications.hide_windows_banner);
        if self.notify.is_none() {
            self.notify = services::notifications::Listener::start(self.sink.clone(), ask);
        }
    }

    /// Off: stop listening (dropping the listener stops it).
    fn stop_notify(&mut self) {
        services::notifications::set_hide_windows_banner(false);
        self.notify = None;
        self.st.notify_access = NotifyAccess::Unknown;
    }

    fn notify_cmd(&mut self, c: NotifyCmd) {
        match c {
            NotifyCmd::Ask => {
                if let Some(l) = self.notify.as_mut() {
                    l.ask();
                }
            }
            NotifyCmd::Check => {
                if let Some(l) = self.notify.as_mut() {
                    l.check();
                }
            }
            NotifyCmd::OpenWindowsSettings => shell::open_notification_settings(),
        }
    }

    fn on_notify(&mut self, ev: NotifyEvent) {
        if !self.st.notifications_on() {
            return;
        }
        match ev {
            NotifyEvent::Access(a) => {
                self.st.notify_access = a;
                if let Some(l) = self.notify.as_mut() {
                    l.follow(a);
                }
            }
            NotifyEvent::Apps(apps) => {
                let mut changed = false;
                for (id, name) in apps {
                    changed |= self.st.settings.notifications.remember(&id, &name).1;
                }
                if changed {
                    self.st.cmd(Command::SaveSettings);
                }
            }
            NotifyEvent::Seen(seen) => {
                let (shows, changed) = self.st.settings.notifications.remember(&seen.app_id, &seen.app);
                if changed {
                    self.st.cmd(Command::SaveSettings);
                }
                let quiet = self.fullscreen_hidden || services::fullscreen::in_quiet_session();
                // Nobody would see it: Windows keeps it in its own list.
                if !shows || self.locked || self.display_off || (quiet && self.st.settings.notifications.mute_fullscreen) {
                    return;
                }
                if let Some(n) = pages::notifications::message_notice(&seen, &self.st.settings.notifications, self.st.accent, self.st.now) {
                    self.st.show_or_hold(n, quiet);
                }
            }
        }
    }

    // ------------------------------------------------------------ phone drop

    /// The QR code waits for a phone, or a phone waits for an answer (Shelf
    /// page only), or a reading is under way (Script page only).
    fn beam_cmd(&mut self, c: BeamCmd) {
        match c {
            BeamCmd::Open => {
                if let Some(old) = self.beam.take() {
                    old.stop();
                }
                let mut bs = BeamState::default();
                if self.selftest.is_some() {
                    bs.error = Some("Nearby is off in the self-test.".into());
                } else {
                    let inbox = paths::shelf_folder_dir(&self.st.settings.shelf_folder);
                    match services::lan_beam::LanBeam::start(self.sink.clone(), inbox) {
                        Ok(svc) => {
                            bs.pc_name = svc.pc_name().to_string();
                            bs.ip = Some(svc.ip_string());
                            self.beam = Some(svc);
                        }
                        Err(e) => {
                            bs.pc_name = services::phonedrop::pc_name();
                            bs.error = Some(e);
                        }
                    }
                }
                self.st.beam = Some(bs);
            }
            BeamCmd::Close => {
                if let Some(old) = self.beam.take() {
                    old.stop();
                }
                self.st.beam = None;
                self.maybe_schedule_collapse();
            }
            BeamCmd::SendClipboard { ip, port, peer_name } => {
                let text = services::clipboard::read_text(self.hwnd).unwrap_or_default();
                if text.trim().is_empty() {
                    if let Some(bs) = self.st.beam.as_mut() {
                        bs.outcome = Some(("Clipboard is empty.".into(), false, self.st.now + 5.0));
                    }
                    return;
                }
                if let Some(svc) = &self.beam {
                    svc.send_text(ip, port, peer_name, text);
                }
            }
            BeamCmd::SendShelf { ip, port, peer_name } => {
                let paths: Vec<PathBuf> = self.st.store.shelf.paths().into_iter().map(PathBuf::from).collect();
                if paths.is_empty() {
                    if let Some(bs) = self.st.beam.as_mut() {
                        bs.outcome = Some(("Shelf has no files to send.".into(), false, self.st.now + 5.0));
                    }
                    return;
                }
                if let Some(svc) = &self.beam {
                    svc.send_files(ip, port, peer_name, paths);
                }
            }
            BeamCmd::Answer { id, accept } => {
                if let Some(svc) = &self.beam {
                    svc.answer(id, accept);
                }
                if let Some(bs) = self.st.beam.as_mut() {
                    if let Some(offer) = bs.pending.take_if(|o| o.id == id) {
                        if !accept {
                            bs.outcome = Some((format!("Declined {} from {}", offer.label, offer.from), false, self.st.now + 5.0));
                        }
                    }
                }
            }
        }
    }

    fn on_beam(&mut self, ev: services::lan_beam::BeamEvent) {
        use services::lan_beam::BeamEvent;
        let now = self.st.now;
        let until = now + 6.0;
        match ev {
            BeamEvent::Peers(peers) => {
                if let Some(bs) = self.st.beam.as_mut() {
                    bs.peers = peers;
                }
            }
            BeamEvent::Offer(offer) => {
                if let Some(bs) = self.st.beam.as_mut() {
                    bs.pending = Some(offer);
                }
            }
            BeamEvent::OfferCancelled(id) => {
                if let Some(bs) = self.st.beam.as_mut() {
                    let _ = bs.pending.take_if(|o| o.id == id);
                }
            }
            BeamEvent::Progress(msg) => {
                if let Some(bs) = self.st.beam.as_mut() {
                    bs.busy = Some(msg);
                }
            }
            BeamEvent::ReceivedText { from, text } => {
                services::clipboard::set_text(self.hwnd, &text);
                if let Some(bs) = self.st.beam.as_mut() {
                    bs.busy = None;
                    bs.outcome = Some((format!("Copied clipboard text from {from}"), true, until));
                }
                self.st.toast(format!("Copied text from {from}"));
            }
            BeamEvent::ReceivedFiles { from, paths } => {
                let n = paths.len();
                if n > 0 {
                    self.st.store.shelf.add_paths(&paths, self.st.unix);
                    self.st.save();
                }
                let msg = if n == 1 {
                    format!("Received 1 file from {from}")
                } else {
                    format!("Received {n} files from {from}")
                };
                if let Some(bs) = self.st.beam.as_mut() {
                    bs.busy = None;
                    bs.outcome = Some((msg.clone(), true, until));
                }
                self.st.toast(msg);
            }
            BeamEvent::Sent { to, summary } => {
                if let Some(bs) = self.st.beam.as_mut() {
                    bs.busy = None;
                    bs.outcome = Some((format!("Sent {summary} to {to}"), true, until));
                }
            }
            BeamEvent::Error(err) => {
                if let Some(bs) = self.st.beam.as_mut() {
                    bs.busy = None;
                    bs.outcome = Some((err, false, until));
                }
            }
        }
    }

    fn phone_holds(&self) -> bool {
        self.st.page_holds_island()
    }

    fn phone_cmd(&mut self, c: PhoneCmd) {
        match c {
            PhoneCmd::Open => self.open_phone(),
            PhoneCmd::Close => self.close_phone(),
            PhoneCmd::Answer { id, accept } => {
                if let Some(svc) = &self.phone {
                    svc.answer(id, accept);
                }
                let until = self.st.now + pages::shelf::PHONE_OUTCOME_S;
                if let Some(pd) = self.st.phone.as_mut() {
                    if let Some(a) = pd.ask.take_if(|a| a.id == id) {
                        if accept {
                            pd.transfer = Some(PhoneTransfer { id, from: a.from, file: 0, files: a.files.len(), done: 0, total: a.total });
                        } else {
                            pd.outcome = Some((format!("Declined {} from {}", files_label(a.files.len()), a.from), false, until));
                        }
                    }
                }
                self.maybe_schedule_collapse();
            }
        }
    }

    fn open_phone(&mut self) {
        if let Some(old) = self.phone.take() {
            old.stop();
        }
        let mut pd = PhoneDrop::default();
        if self.selftest.is_some() {
            pd.error = Some("Phone drop is off in the self-test.".into());
        } else {
            let offer = self.st.store.shelf.paths();
            match services::phonedrop::PhoneDrop::start(self.sink.clone(), offer.iter().map(PathBuf::from).collect()) {
                Ok((svc, url)) => {
                    pd.qr = QrMatrix::encode(&url);
                    pd.url = url;
                    self.phone_offer = offer;
                    self.phone = Some(svc);
                }
                Err(e) => {
                    pwarn!("phone drop: {e}");
                    pd.error = Some(e);
                }
            }
        }
        self.st.phone = Some(pd);
        self.st.page = PageKind::Shelf;
        self.expand();
    }

    fn close_phone(&mut self) {
        if let Some(svc) = self.phone.take() {
            svc.stop();
        }
        if matches!(self.st.phone.as_ref().map(|p| &p.view), Some(PhoneView::Pairing { .. })) {
            if let Some(s) = &self.services {
                s.pair_cancel();
            }
        }
        self.st.phone = None;
        self.phone_offer.clear();
        self.maybe_schedule_collapse();
        self.request_frame();
    }

    /// Minute tick: nobody has used the link for a while, so close it.
    fn close_idle_phone(&mut self) {
        let idle = self.phone.as_ref().is_some_and(|svc| !svc.busy() && svc.idle_secs() >= PHONE_IDLE_S);
        let quiet = self.st.phone.as_ref().is_some_and(|p| p.ask.is_none() && p.transfer.is_none());
        if idle && quiet {
            pinfo!("phone drop: closed after {:.0} minutes without a phone", PHONE_IDLE_S / 60.0);
            self.close_phone();
        }
    }

    /// Keep the files a phone can save in step with the Shelf.
    fn sync_phone_offer(&mut self) {
        let Some(svc) = &self.phone else { return };
        let paths = self.st.store.shelf.paths();
        if paths != self.phone_offer {
            svc.set_offer(paths.iter().map(PathBuf::from).collect());
            self.phone_offer = paths;
        }
    }

    fn on_phone(&mut self, e: PhoneEvent) {
        let now = self.st.now;
        let until = now + pages::shelf::PHONE_OUTCOME_S;
        let Some(pd) = self.st.phone.as_mut() else { return };
        match e {
            PhoneEvent::Visit { from } => {
                pd.visitor = Some(from);
                self.maybe_schedule_collapse();
            }
            PhoneEvent::Ask(a) => {
                pd.outcome = None;
                pd.visitor.get_or_insert_with(|| a.from.clone());
                let files: Vec<(String, u64)> = a.files.iter().map(|f| (f.name.clone(), f.size)).collect();
                pinfo!("phone drop: {} asks to send {}", a.from, files_label(files.len()));
                pd.ask = Some(PhoneAsk { id: a.id, from: a.from.clone(), total: a.total(), files });
                self.st.page = PageKind::Shelf;
                self.expand();
                self.st.chime();
            }
            PhoneEvent::AskEnded { id } => {
                if let Some(a) = pd.ask.take_if(|a| a.id == id) {
                    pd.outcome = Some((format!("{} stopped waiting", a.from), false, until));
                }
                self.maybe_schedule_collapse();
            }
            PhoneEvent::Progress { id, file, files, done, total } => match pd.transfer.as_mut() {
                Some(t) if t.id == id => {
                    t.file = file;
                    t.files = files;
                    t.done = done;
                    t.total = total;
                }
                _ => {
                    let from = pd.visitor.clone().unwrap_or_else(|| "Phone".into());
                    pd.transfer = Some(PhoneTransfer { id, from, file, files, done, total });
                }
            },
            PhoneEvent::Received { from, paths, .. } => {
                pd.transfer = None;
                let n = paths.len();
                let title = format!("{} from {from} {} on the Shelf", files_label(n), if n == 1 { "is" } else { "are" });
                pd.outcome = Some((title.clone(), true, until));
                let added: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                self.st.store.shelf.add_paths(&added, self.st.unix);
                for p in added {
                    self.st.cmds.push(Command::LoadThumb(p));
                }
                self.st.save();
                pinfo!("phone drop: {} from {from}", files_label(n));
                if !self.expanded {
                    self.st.notify(Icon::Phone, palette::GREEN, title, "Open the Shelf to see them", 6.0, Some(NoticeAction::OpenPage(PageKind::Shelf)));
                }
                self.st.chime();
                self.maybe_schedule_collapse();
            }
            PhoneEvent::Clip { from, text } => {
                crate::services::clipboard::set_text(self.helper, &text);
                if self.st.settings.clips {
                    let cap = if self.st.settings.pro { 50 } else { 5 };
                    self.st.clips.push(&text, cap);
                }
                pd.outcome = Some((format!("Copied text from {from}"), true, until));
                pinfo!("phone drop: text copied from {from}");
                let preview: String = text.lines().next().unwrap_or("").chars().take(48).collect();
                if self.expanded {
                    self.st.toast(format!("Copied from {from}"));
                } else {
                    self.st.notify(Icon::Clipboard, palette::BLUE, format!("Copied from {from}"), preview, 4.0, None);
                }
                self.st.chime();
            }
            PhoneEvent::Failed { from, reason, detail, .. } => {
                pd.transfer = None;
                pd.outcome = Some((format!("Nothing kept from {from}. {reason}."), false, until));
                pwarn!("phone drop: transfer from {from} failed: {reason} {detail}");
                self.maybe_schedule_collapse();
            }
        }
    }

    // ------------------------------------------------------------ paired phones

    fn pair_cmd(&mut self, c: PairCmd) {
        let now = self.st.now;
        match c {
            PairCmd::Begin => {
                // Phone Drop from any network (a paired phone) is Halo Pro's;
                // the same-Wi-Fi code stays free.
                if !self.st.settings.pro {
                    if let Some(pd) = self.st.phone.as_mut() {
                        pd.outcome = Some(("Phone Drop from any network is Halo Pro".into(), false, now + pages::shelf::PHONE_OUTCOME_S));
                    }
                    return;
                }
                let r = match &self.services {
                    Some(s) => s.pair_begin(),
                    None => Err("Pairing is off in the self-test.".into()),
                };
                let Some(pd) = self.st.phone.as_mut() else { return };
                pd.outcome = None;
                match r {
                    Ok(url) => {
                        pinfo!("pair drop: showing a pairing code");
                        pd.view = PhoneView::Pairing { qr: QrMatrix::encode(&url), url, until: now + halo_core::pairdrop::meet::PAIRING_FOR.as_secs_f64() };
                    }
                    Err(e) => {
                        pwarn!("pair drop: {e}");
                        pd.outcome = Some((e, false, now + pages::shelf::PHONE_OUTCOME_S));
                    }
                }
            }
            PairCmd::Back => {
                if matches!(self.st.phone.as_ref().map(|p| &p.view), Some(PhoneView::Pairing { .. })) {
                    if let Some(s) = &self.services {
                        s.pair_cancel();
                    }
                }
                if let Some(pd) = self.st.phone.as_mut() {
                    pd.view = PhoneView::Lan;
                }
            }
            PairCmd::List => {
                if matches!(self.st.phone.as_ref().map(|p| &p.view), Some(PhoneView::Pairing { .. })) {
                    if let Some(s) = &self.services {
                        s.pair_cancel();
                    }
                }
                if let Some(pd) = self.st.phone.as_mut() {
                    pd.view = PhoneView::Paired;
                }
            }
            PairCmd::Remove(room) => {
                if let Some(s) = &self.services {
                    s.pair_remove(&room);
                }
                if let Some(i) = self.st.paired.iter().position(|p| p.room == room) {
                    let p = self.st.paired.remove(i);
                    pinfo!("pair drop: removed a paired phone");
                    if let Some(pd) = self.st.phone.as_mut() {
                        pd.outcome = Some((format!("{} can't send to this PC any more", p.name), false, now + pages::shelf::PHONE_OUTCOME_S));
                        pd.outcome_line = Some("Pair it again any time from Pair a phone.".into());
                    }
                }
            }
        }
        self.request_frame();
    }

    /// Keep the files paired phones may save in step with the Shelf.
    fn sync_pair_offer(&mut self) {
        let Some(svc) = &self.services else { return };
        let paths = self.st.store.shelf.paths();
        if self.pair_offer.as_ref() != Some(&paths) {
            svc.pair_shelf(paths.iter().map(PathBuf::from).collect());
            self.pair_offer = Some(paths);
        }
    }

    fn on_paired(&mut self, e: MeetEvent) {
        let now = self.st.now;
        let until = now + pages::shelf::PHONE_OUTCOME_S;
        match e {
            MeetEvent::Pairs(list) => self.st.paired = paired_phones(list),
            MeetEvent::Server { reachable } => {
                if self.st.pair_server.is_some() || !reachable {
                    pinfo!("pair drop: meeting server {}", if reachable { "reachable again" } else { "unreachable" });
                }
                self.st.pair_server = Some(reachable);
            }
            MeetEvent::Paired { name, .. } => {
                pinfo!("pair drop: a phone finished pairing");
                if let Some(pd) = self.st.phone.as_mut() {
                    pd.view = PhoneView::Lan;
                    pd.outcome = Some((format!("{name} is paired"), true, until));
                    pd.outcome_line = Some("It can now send from any network, even with this panel closed.".into());
                }
                if !self.hovering {
                    // The island closes now that nothing waits: say it on the pill.
                    self.st.notify(Icon::Phone, palette::GREEN, format!("{name} is paired"), "It can send from any network now", 6.0, Some(NoticeAction::OpenPage(PageKind::Shelf)));
                }
                self.st.chime();
                self.maybe_schedule_collapse();
            }
            MeetEvent::Phone { phone, ev, .. } => match ev {
                PeerEvent::Hello { .. } => pinfo!("pair drop: a paired phone connected"),
                PeerEvent::Progress { files, done: 0, .. } => {
                    if !self.expanded {
                        self.st.notify(Icon::Phone, palette::GREEN, format!("{phone} is sending {}", files_label(files)), "They go straight onto the Shelf", 4.0, None);
                    }
                }
                PeerEvent::Progress { .. } => {}
                PeerEvent::Received { paths } => {
                    let n = paths.len();
                    let title = format!("{} from {phone} {} on the Shelf", files_label(n), if n == 1 { "is" } else { "are" });
                    let added: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                    self.st.store.shelf.add_paths(&added, self.st.unix);
                    for p in added {
                        self.st.cmds.push(Command::LoadThumb(p));
                    }
                    self.st.save();
                    pinfo!("pair drop: {} from a paired phone", files_label(n));
                    if let Some(pd) = self.st.phone.as_mut() {
                        pd.outcome = Some((title.clone(), true, until));
                        pd.outcome_line = None;
                    }
                    if !self.expanded {
                        self.st.notify(Icon::Phone, palette::GREEN, title, "Open the Shelf to see them", 6.0, Some(NoticeAction::OpenPage(PageKind::Shelf)));
                    }
                    self.st.chime();
                    self.maybe_schedule_collapse();
                }
                PeerEvent::Clip { text } => {
                    crate::services::clipboard::set_text(self.helper, &text);
                    if self.st.settings.clips {
                        let cap = if self.st.settings.pro { 50 } else { 5 };
                        self.st.clips.push(&text, cap);
                    }
                    pinfo!("pair drop: text copied from a paired phone");
                    let preview: String = text.lines().next().unwrap_or("").chars().take(48).collect();
                    if self.expanded {
                        self.st.toast(format!("Copied from {phone}"));
                    } else {
                        self.st.notify(Icon::Clipboard, palette::BLUE, format!("Copied from {phone}"), preview, 4.0, None);
                    }
                    self.st.chime();
                }
                PeerEvent::Failed { reason, detail } => {
                    pwarn!("pair drop: a send from a paired phone failed: {reason} {detail}");
                    if !self.expanded {
                        self.st.notify(Icon::Phone, palette::TEXT, format!("Nothing kept from {phone}"), format!("{reason}."), 6.0, None);
                    } else if let Some(pd) = self.st.phone.as_mut() {
                        pd.outcome = Some((format!("Nothing kept from {phone}. {reason}."), false, until));
                        pd.outcome_line = None;
                    }
                }
                PeerEvent::Ended { .. } => {}
            },
        }
        self.request_frame();
    }

    /// Lazily scan the Shelf folder (`settings.shelf_folder` or `Downloads\Halo Island`)
    /// when the Shelf opens and import newly added files/folders from the PC.
    fn scan_shelf_folder(&mut self) {
        let dir = paths::shelf_folder_dir(&self.st.settings.shelf_folder);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return;
        };
        let mut entries: Vec<(std::time::SystemTime, String)> = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.is_empty() || name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let path = entry.path().to_string_lossy().into_owned();
            let key = path.to_lowercase();
            if self.shelf_folder_seen.contains(&key) {
                continue;
            }
            let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
            entries.push((modified, path));
        }
        if entries.is_empty() {
            return;
        }
        // Sort oldest -> newest so `Shelf::add_paths` (newest-first) puts the latest file at index 0.
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let cap = halo_core::shelf::MAX_SHELF_ITEMS;
        let skip = entries.len().saturating_sub(cap);
        let mut new_paths = Vec::new();
        for (_, path) in entries.into_iter().skip(skip) {
            let key = path.to_lowercase();
            self.shelf_folder_seen.insert(key.clone());
            if !self.st.store.shelf.items.iter().any(|it| it.path.to_lowercase() == key) {
                new_paths.push(path);
            }
        }
        if new_paths.is_empty() {
            return;
        }
        let n = self.st.store.shelf.add_paths(&new_paths, self.st.unix);
        for p in &new_paths {
            self.st.cmds.push(Command::LoadThumb(p.clone()));
        }
        if n > 0 {
            self.st.save();
            self.sync_dock_tray();
            self.request_frame();
            pinfo!("shelf folder scan: {n} new item(s) from {}", dir.display());
        }
    }

    fn save_now(&mut self) {
        if !self.store_writable {
            pwarn!("data.json couldn't be read at start; not overwriting it");
            return;
        }
        if let Err(e) = save_json_atomic(&paths::store_path(), &self.st.store) {
            pwarn!("saving data failed: {e}");
        }
        self.cloud_push();
    }

    // ------------------------------------------------------------ self-test hooks

    /// Self-test only: render as if the monitor had `dpi` (120 = 125 %, 144 = 150 %, 192 = 200 %).
    pub fn selftest_set_dpi(&mut self, dpi: u32) {
        let dpi = dpi.clamp(96, 480);
        self.monitor.dpi = dpi;
        self.set_dpi(dpi);
        self.request_frame();
    }

    pub fn selftest_set_expanded(&mut self, on: bool) {
        if on {
            self.expand();
        } else {
            self.collapse();
        }
    }

    /// Self-test: whether the island is open.
    pub fn selftest_expanded(&self) -> bool {
        self.expanded
    }

    /// Self-test: a maximized window across the top of the island's monitor
    /// (what the full-screen watcher reports for one), or no window there.
    pub fn selftest_window_under(&mut self, under: bool) {
        let m = &self.monitor;
        let px = (TOP_BAND * self.gfx.scale()).ceil() as i32;
        self.top_windows = if under { vec![[m.rect.left, m.top(), m.rect.right, m.top() + px]] } else { Vec::new() };
    }

    /// Self-test: what the closed island shows now, and whether it stepped aside.
    pub fn selftest_mode(&self) -> (Mode, bool) {
        (self.mode, self.st.aside)
    }

    /// Self-test only: start the real Phone drop service, fetch its page from
    /// the network address it picked, and stop it. Returns (ok, detail).
    pub fn selftest_phone_drop(&mut self) -> (bool, String) {
        match services::phonedrop::PhoneDrop::start(self.sink.clone(), Vec::new()) {
            Err(e) => (false, e),
            Ok((svc, url)) => {
                let r = selftest::fetch_phone_page(&url);
                svc.stop();
                r
            }
        }
    }

    /// At rest: outline settled, mode current, no page switch or outgoing fade.
    /// The Settings window is open.
    pub fn settings_window_open(&self) -> bool {
        self.settings_win.is_some()
    }

    /// The Settings window on `section`, light or dark, opened if it isn't:
    /// its pixels (premultiplied BGRA) and their size.
    pub fn selftest_settings_shot(&mut self, section: Section, light: bool) -> (i32, i32, Vec<u8>) {
        let mut deferred = Vec::new();
        if self.settings_win.is_none() {
            self.open_settings_window(Some(section), &mut deferred);
        }
        self.st.now = self.st.now.max(clock::mono());
        let now = self.st.now;
        let Some(w) = self.settings_win.as_mut() else { return (0, 0, Vec::new()) };
        w.view.show_section(section);
        w.view.input.mouse = None;
        w.set_light(light);
        let _ = w.paint(&mut self.st, now, None, true);
        w.take_capture()
    }

    pub fn selftest_close_settings(&mut self) {
        self.close_settings_window();
    }

    /// Draw the Settings window `n` times: whole (`only` None, as after a
    /// click) or only a part (as a frame of a glide): each frame's time to
    /// draw and show (ms), sorted.
    pub fn selftest_settings_frames(&mut self, n: usize, only: Option<Rect>) -> Vec<f64> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            self.st.now = self.st.now.max(clock::mono());
            let now = self.st.now;
            let Some(w) = self.settings_win.as_mut() else { break };
            let t = std::time::Instant::now();
            let _ = w.paint(&mut self.st, now, only, false);
            out.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        out.sort_by(|a, b| a.total_cmp(b));
        out
    }

    /// Film the Settings window as a person uses it (`settings_host::film`)
    /// on this monitor, at `hz`. Its clicks change a setting: it goes back
    /// as it was, unsaved, afterwards.
    pub fn selftest_settings_film(&mut self, hz: f64, on_frame: impl FnMut(usize, i32, i32, &[u8], Option<RECT>)) -> Option<settings_host::Film> {
        let (before, queued) = (self.st.settings.clone(), self.st.cmds.len());
        let film = settings_host::film(&mut self.st, self.monitor.work, self.gfx.dpi.round() as u32, hz, on_frame);
        self.st.settings = before;
        self.st.cmds.truncate(queued);
        self.st.now = clock::mono();
        film.inspect_err(|e| pwarn!("selftest: the Settings window's film couldn't open its windows ({e})")).ok()
    }

    /// The scale the Settings window draws at.
    pub fn selftest_settings_scale(&self) -> f32 {
        self.settings_win.as_ref().map_or(1.0, |w| w.scale())
    }

    /// Where its card is in its window (DIPs).
    pub fn selftest_settings_card(&self) -> Rect {
        self.settings_win.as_ref().map_or(settings_host::card_rect(crate::settings_window::CARD_H), |w| w.card())
    }

    pub fn selftest_settled(&self) -> bool {
        self.island.settled()
            && self.target_mode() == self.mode
            && self.page_anim.is_none()
            && self.outgoing.is_none()
            && !self.glass_moving
            && !pages::entrance::moving(&self.st)
            && !(self.st.hud.is_some() && self.st.ui.hud.moving(self.st.now))
            && !crate::pill::notice::glowing(self.st.now)
    }

    /// Self-test: the frame just drawn left the frame clock running, so
    /// something moves or asked for more frames (false = the app rests,
    /// drawing nothing until an event or a timer wakes it).
    pub fn selftest_frames_wanted(&self) -> bool {
        self.clock.active()
    }

    /// Self-test, Glass theme: `px` (BGRA, the window's size) is what's under
    /// the window, and Windows is in light (`app_light`) or dark mode.
    pub fn selftest_glass_backdrop(&mut self, px: Vec<u8>, w: i32, h: i32, app_light: bool) {
        self.glass.app_light = app_light;
        self.glass.inject(px, w, h, &mut self.gfx);
    }

    /// Self-test: a new scene starts (the glass takes its side at once).
    pub fn selftest_glass_reseed(&mut self) {
        self.glass.reseed();
    }

    /// Self-test: the lens strength, and whether the glass shows the backdrop.
    pub fn selftest_glass_switches(&mut self, lens: f32, use_copy: bool) {
        self.glass.lens = lens;
        self.glass.use_copy = use_copy;
    }

    /// Self-test: the last frame's glass came from the shader, the backdrop
    /// is on the GPU, and the look content was painted in.
    pub fn selftest_glass_state(&self) -> (bool, bool, &'static halo_core::look::Look) {
        (self.gfx.glass_drew(), self.gfx.glass_has_copy(), self.gfx.look())
    }

    /// Self-test: the captured rectangle (surface pixels).
    pub fn selftest_capture_rect(&self) -> RECT {
        self.capture_rect
    }

    /// Self-test: frames are drawn by Microsoft's software rasterizer, not a GPU.
    pub fn selftest_software_gpu(&self) -> bool {
        self.gfx.software_gpu()
    }

    /// Render a frame right now (bypassing the clock) and return the pixels
    /// of the island's canvas (island, shoulders and hit margin) and where
    /// that canvas sits on screen.
    pub fn selftest_capture(&mut self) -> (i32, i32, Vec<u8>, (i32, i32)) {
        let mut d = Vec::new();
        self.capture_next = true;
        self.frame(&mut d, None);
        let r = self.capture_rect;
        (r.right - r.left, r.bottom - r.top, self.gfx.take_capture(), (self.surface.x + r.left, self.surface.y + r.top))
    }

    /// The window's screen rectangle as laid out (left, top, width, height).
    pub fn selftest_surface(&self) -> (i32, i32, i32, i32) {
        (self.surface.x, self.surface.y, self.surface.w, self.surface.h)
    }

    pub fn renderer(&self) -> &'static str {
        self.renderer_name()
    }

    pub fn selftest_hover(&mut self, p: Option<Point>) {
        self.input.mouse = p;
        self.hovering = p.is_some();
    }

    /// The middle of a widget drawn in the last frame, found by its id.
    pub fn selftest_hit_center(&self, id: crate::ui::WidgetId) -> Option<Point> {
        self.hits.iter().find(|h| h.id == id).map(|h| h.rect.center())
    }

    pub fn selftest_click(&mut self, p: Point) {
        self.input.mouse = Some(p);
        if let Some(h) = self.hit_at(p) {
            self.input.clicked = Some((h.id, MouseButton::Left));
        }
    }

    /// A press and release at `p` (DIPs) through the island's own mouse
    /// messages, for what acts at mouse-down (`selftest_click` only sets the
    /// click). Returns whether the island opened.
    pub fn selftest_press(&mut self, p: Point) -> bool {
        let s = self.gfx.scale();
        let (x, y) = ((p.x * s).round() as i32 & 0xffff, (p.y * s).round() as i32 & 0xffff);
        let lp = LPARAM(((y << 16) | x) as isize);
        // Nothing a left press defers (the right button's menu is what does).
        let mut deferred = Vec::new();
        self.handle_island(WM_LBUTTONDOWN, WPARAM(0), lp, &mut deferred);
        self.handle_island(WM_LBUTTONUP, WPARAM(0), lp, &mut deferred);
        self.expanded
    }

    /// A press on the island at `p` (DIPs), a move `dx` DIPs sideways and
    /// the release there, through the island's own mouse messages. Returns
    /// whether the island opened.
    pub fn selftest_drag(&mut self, p: Point, dx: f32) -> bool {
        let s = self.gfx.scale();
        let lp = |p: Point| LPARAM(((((p.y * s).round() as i32 & 0xffff) << 16) | ((p.x * s).round() as i32 & 0xffff)) as isize);
        let to = Point::new(p.x + dx, p.y);
        let mut deferred = Vec::new();
        self.handle_island(WM_LBUTTONDOWN, WPARAM(0), lp(p), &mut deferred);
        self.handle_island(WM_MOUSEMOVE, WPARAM(0x0001), lp(to), &mut deferred);
        self.handle_island(WM_LBUTTONUP, WPARAM(0), lp(to), &mut deferred);
        self.expanded
    }

    /// The left button goes down at `p` (window DIPs) and stays down.
    pub fn selftest_button_down(&mut self, p: Point) {
        let lp = self.selftest_lparam(p);
        self.handle_island(WM_LBUTTONDOWN, WPARAM(0), lp, &mut Vec::new());
    }

    /// The pointer moves to `p` with the left button down.
    pub fn selftest_move(&mut self, p: Point) {
        let lp = self.selftest_lparam(p);
        self.handle_island(WM_MOUSEMOVE, WPARAM(0x0001), lp, &mut Vec::new());
    }

    /// The left button comes up at `p`.
    pub fn selftest_button_up(&mut self, p: Point) {
        let lp = self.selftest_lparam(p);
        self.handle_island(WM_LBUTTONUP, WPARAM(0), lp, &mut Vec::new());
    }

    fn selftest_lparam(&self, p: Point) -> LPARAM {
        let s = self.gfx.scale();
        LPARAM(((((p.y * s).round() as i32 & 0xffff) << 16) | ((p.x * s).round() as i32 & 0xffff)) as isize)
    }

    /// The island's centre, DIPs from its monitor's left edge.
    pub fn selftest_island_centre(&self) -> f32 {
        (self.surface.x - self.monitor.rect.left) as f32 / self.gfx.scale() + self.cx
    }

    /// The island's monitor's width in DIPs.
    pub fn selftest_monitor_width(&self) -> f32 {
        (self.monitor.rect.right - self.monitor.rect.left) as f32 / self.gfx.scale()
    }

    /// Room the island keeps beside its body (shoulders and hit margin, or the pill's shadow).
    pub fn selftest_side_room(&self) -> f32 {
        self.island.side_room()
    }

    /// The island body in window DIPs (where clicks land).
    pub fn island_body(&self) -> Rect {
        self.island.body_rect_at(self.cx)
    }

    /// The island body relative to the last captured frame (DIPs).
    pub fn island_body_in_capture(&self) -> Rect {
        let s = self.gfx.scale();
        let r = self.capture_rect;
        self.island.body_rect_at(self.cx).offset(-(r.left as f32) / s, -(r.top as f32) / s)
    }

    pub fn scale(&self) -> f32 {
        self.gfx.scale()
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

/// Halo's orange in his theme, Diorama's own (which its day and night looks
/// paint as theirs), Windows' accent colour otherwise.
fn theme_accent(theme: NotchTheme) -> Color {
    if face::on(theme) {
        face::ORANGE
    } else if theme == NotchTheme::Diorama {
        halo_core::look::DIORAMA_ACCENT
    } else if theme == NotchTheme::Glass {
        services::system_accent_base().unwrap_or(palette::BLUE)
    } else {
        services::system_accent().unwrap_or(palette::BLUE)
    }
}

/// The island's current content: a page (expanded) or the collapsed activity.
/// Returns (repaint, anim, focus, live) as requested by the drawing code.
#[allow(clippy::too_many_arguments)]
/// How far below the top edge the island floats: Halo's mini handle at
/// `HANDLE_GAP` over a maximized window, the Pill type at its gap, or
/// hanging from the edge.
fn island_gap(st: &AppState, mode: Mode) -> Option<f32> {
    if mode == Mode::Aside {
        Some(activities::HANDLE_GAP)
    } else {
        pill::on(st.settings.notch_type).then_some(pill::TOP_GAP)
    }
}

fn draw_content(
    c: &mut Canvas,
    input: &mut Input,
    hits: &mut Vec<Hit>,
    st: &mut AppState,
    mode: Mode,
    lay: Rect,
    body: Rect,
    transition: Option<pages::PageTransition>,
    now: f64,
) -> (bool, bool, Option<bool>, bool) {
    let mut ui = Ui::new(c, input, hits, now);
    match mode {
        Mode::Expanded(page) => pages::draw_expanded(&mut ui, st, lay, page, transition),
        _ => activities::draw(&mut ui, st, &mode, body),
    }
    (ui.repaint_requested(), ui.anim_requested(), ui.focus_request(), ui.live_requested())
}

/// DWM's (refreshes, frames composed, frames missed) counters, if available.
fn dwm_counters() -> Option<(u64, u64, u64)> {
    use windows::Win32::Graphics::Dwm::{DwmGetCompositionTimingInfo, DWM_TIMING_INFO};
    let mut info = DWM_TIMING_INFO { cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
    Some((info.cRefresh, info.cFrame, info.cFramesMissed))
}

/// The window's size in pixels for an island body up to `body_w`×`body_h`
/// DIPs at `scale`, on a monitor `mon_w` pixels wide: room for the spring's
/// overshoot, and the island's own room around the body (Classic: the
/// shoulders and hit margin; floating: the gap above, the shadow's room
/// beside and below).
fn surface_size(island: &Island, body_w: f32, body_h: f32, scale: f32, mon_w: i32) -> (i32, i32) {
    let mut w = ((body_w * OVERSHOOT + 2.0 * island.side_room()) * scale).ceil() as i32;
    // An even margin on both sides puts the centre on the monitor's centre.
    if (mon_w - w) % 2 != 0 {
        w += 1;
    }
    // The gap the island rests at, not where an outline sliding into or out
    // of it is now: the window never resizes during that motion.
    let top = if island.floating() { pill::TOP_GAP } else { 0.0 };
    let h = ((body_h * OVERSHOOT + island.bottom_room() + top) * scale).ceil() as i32;
    (w, h)
}

/// Where the island window takes the mouse (DIPs, window space). Open: the
/// whole canvas, a forgiving margin around the panel. Collapsed: the
/// island's own outline. While it floats (the Pill theme) the gap above it
/// takes the mouse too, down to the pill's middle, so a pointer thrown at
/// the top edge lands on it as it lands on Classic's island; beside and
/// below the pill (its shadow) clicks pass through. The Hidden idle style's
/// invisible island takes it only in a band at the top edge as tall as its
/// body, as Classic's hidden strip does, so what sits under the gap keeps
/// its clicks. The GPU renderer pushes this as the window's hit mask; the
/// software renderer paints it at alpha 1/255 under the island.
fn hit_mask_for(island: &Island, cx: f32, expanded: bool, hidden: bool) -> HitMask {
    if expanded {
        return HitMask { rect: Some(island.canvas_rect_at(cx)), notch: None, pill: None };
    }
    let body = island.body_rect_at(cx);
    if !island.floating() {
        return HitMask { rect: None, notch: Some((body, island.current().r, SHOULDER)), pill: None };
    }
    if hidden {
        return HitMask { rect: Some(Rect::new(body.x, 0.0, body.w, body.h)), notch: None, pill: None };
    }
    let gap = island.hover_rect_at(cx);
    HitMask { rect: Some(Rect::new(gap.x, gap.y, gap.w, body.y + body.h / 2.0 - gap.y)), notch: None, pill: Some((body, island.current().r)) }
}

/// Name of a morph for the motion log.
fn motion_name(from: &Mode, to: &Mode) -> &'static str {
    match (from, to) {
        (Mode::Expanded(_), Mode::Expanded(_)) => "page",
        (_, Mode::Expanded(_)) => "expand",
        (Mode::Expanded(_), _) => "collapse",
        _ => "pill",
    }
}

/// "1 file", "3 files".
/// The panel's list: most recently used first.
fn paired_phones(pairs: Vec<halo_core::pairdrop::Pair>) -> Vec<PairedPhone> {
    let mut v: Vec<PairedPhone> = pairs.into_iter().map(|p| PairedPhone { room: p.room(), name: p.name, seen: p.seen.max(p.added) }).collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.seen));
    v
}

fn files_label(n: usize) -> String {
    format!("{n} {}", if n == 1 { "file" } else { "files" })
}

// The Downloads page's commands and yt-dlp's reports.
#[path = "app_downloads.rs"]
mod downloads;

// Halo Island's own parts: Pro, water, clipboard, cloud sync, weather.
#[path = "app_halo.rs"]
mod halo;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::island::HIT_MARGIN;

    /// The window's centre in DIPs (any value: the geometry follows it).
    const CX: f32 = 336.6;
    const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

    fn island(g: Geom, floating: bool) -> Island {
        let mut i = Island::new(g);
        i.set_floating(floating.then_some(pill::TOP_GAP));
        i
    }

    fn pt(x: f32, y: f32) -> Point {
        Point::new(x, y)
    }

    /// The pixel centre `over_shadow` tests for the pixel at (x, y) px.
    fn px_centre(x: i32, y: i32, s: f32) -> Point {
        pt((x as f32 + 0.5) / s, (y as f32 + 0.5) / s)
    }

    #[test]
    fn classic_hangs_from_the_edge() {
        let i = island(Geom::new(84.0, 30.0, 14.0), false);
        let body = i.body_rect_at(CX);
        assert_eq!(body, Rect::new(CX - 42.0, 0.0, 84.0, 30.0));
        assert_eq!(i.hover_rect_at(CX), body, "Classic hovers on its body");
        let side = SHOULDER + HIT_MARGIN;
        assert_eq!(i.canvas_rect_at(CX), Rect::new(CX - 42.0 - side, 0.0, 84.0 + 2.0 * side, 30.0 + HIT_MARGIN));
        assert_eq!((i.top(), i.side_room(), i.bottom_room()), (0.0, side, HIT_MARGIN));
    }

    #[test]
    fn pill_floats_below_the_edge() {
        let i = island(Geom::new(152.0, 32.0, 16.0), true);
        let (gap, side, below) = (pill::TOP_GAP, i.side_room(), i.bottom_room());
        assert!(i.floating() && i.top() == gap && side > 0.0 && below > 0.0, "room for the gap and the shadow");
        let body = i.body_rect_at(CX);
        assert_eq!(body, Rect::new(CX - 76.0, gap, 152.0, 32.0));
        assert_eq!(i.hover_rect_at(CX), Rect::new(CX - 76.0, 0.0, 152.0, gap + 32.0), "the gap above it and the body");
        assert_eq!(i.canvas_rect_at(CX), Rect::new(CX - 76.0 - side, 0.0, 152.0 + 2.0 * side, gap + 32.0 + below));
    }

    #[test]
    fn classic_masks_are_unchanged() {
        let i = island(Geom::new(84.0, 30.0, 14.0), false);
        let body = i.body_rect_at(CX);
        assert_eq!(hit_mask_for(&i, CX, false, false), HitMask { rect: None, notch: Some((body, 14.0, SHOULDER)), pill: None });
        // Hidden is Classic's own strip there, with its shoulders.
        assert_eq!(hit_mask_for(&i, CX, false, true), HitMask { rect: None, notch: Some((body, 14.0, SHOULDER)), pill: None });
        assert_eq!(hit_mask_for(&i, CX, true, false), HitMask { rect: Some(i.canvas_rect_at(CX)), notch: None, pill: None });
    }

    #[test]
    fn pill_takes_the_gap_not_its_shadow() {
        let i = island(Geom::new(152.0, 32.0, 16.0), true);
        let body = i.body_rect_at(CX);
        let m = hit_mask_for(&i, CX, false, false);
        assert_eq!(m.pill, Some((body, 16.0)));
        // A pointer thrown at the top edge: anywhere above the pill.
        for x in [body.x + 0.1, CX, body.right() - 0.1] {
            assert!(m.contains(pt(x, 0.0)), "top edge at x {x}");
            assert!(m.contains(pt(x, pill::TOP_GAP - 0.1)), "just above the pill at x {x}");
        }
        assert!(m.contains(pt(body.x + 0.5, body.y + 0.5)), "the top corners: the gap reaches the pill's middle");
        assert!(m.contains(pt(CX, body.bottom() - 0.5)), "the pill's bottom edge");
        // Beside it at the top edge, beside and below it (its shadow): through.
        assert!(!m.contains(pt(body.x - 0.5, 0.0)) && !m.contains(pt(body.right() + 0.5, 0.0)));
        for d in [0.5, 3.0, 8.0] {
            assert!(!m.contains(pt(body.x - d, body.center().y)), "beside, {d} out");
            assert!(!m.contains(pt(body.right() + d, body.center().y)), "beside, {d} out");
            assert!(!m.contains(pt(CX, body.bottom() + d)), "below, {d} down");
        }
        assert!(!m.contains(pt(body.x + 1.0, body.bottom() - 1.0)), "the round bottom corners");
    }

    #[test]
    fn pill_open_takes_the_card_its_margin_and_the_gap() {
        let i = island(Geom::new(620.0, 216.0, 40.0), true);
        let canvas = i.canvas_rect_at(CX);
        let m = hit_mask_for(&i, CX, true, false);
        assert_eq!(m, HitMask { rect: Some(canvas), notch: None, pill: None });
        let body = i.body_rect_at(CX);
        assert!(m.contains(pt(CX, 0.0)), "the gap above the card");
        assert!(m.contains(pt(body.x - i.side_room() + 0.5, body.center().y)), "the margin beside it");
        assert!(m.contains(pt(CX, body.bottom() + i.bottom_room() - 0.5)), "the margin below it");
        assert!(!m.contains(pt(canvas.right() + 0.5, body.center().y)) && !m.contains(pt(CX, canvas.bottom() + 0.5)));
    }

    #[test]
    fn hidden_pill_takes_a_band_at_the_edge() {
        // Classic's hidden strip (150 x 5, drawn at least 8 tall), floating:
        // the mouse finds it at the top edge in a band as tall as Classic's,
        // not down the gap and the invisible body under it.
        let i = island(Geom::new(150.0, 5.0, 2.5), true);
        let classic = island(Geom::new(150.0, 5.0, 2.5), false).body_rect_at(CX);
        let body = i.body_rect_at(CX);
        let m = hit_mask_for(&i, CX, false, true);
        assert_eq!(m, HitMask { rect: Some(Rect::new(classic.x, 0.0, classic.w, classic.h)), notch: None, pill: None });
        assert!(m.contains(pt(CX, 0.0)) && m.contains(pt(body.x + 0.1, classic.h - 0.1)));
        assert!(!m.contains(pt(CX, classic.h)) && !m.contains(pt(CX, body.center().y)), "below the band, the invisible body included");
    }

    #[test]
    fn pixels_at_every_scale() {
        // What over_shadow sees, pixel by pixel, at 100 / 125 / 150 / 200 %:
        // every pixel row of the gap above the pill takes the mouse, the
        // pixels beside and under the pill don't.
        let i = island(Geom::new(84.0, 32.0, 16.0), true);
        let body = i.body_rect_at(CX);
        let m = hit_mask_for(&i, CX, false, false);
        for s in SCALES {
            let x = (CX * s) as i32;
            let top_px = (pill::TOP_GAP * s).round() as i32;
            assert_eq!(top_px as f32, pill::TOP_GAP * s, "the gap is whole pixels at {s}");
            for y in 0..top_px {
                assert!(m.contains(px_centre(x, y, s)), "gap row {y} at {s}");
            }
            let mid = ((body.y + body.h / 2.0) * s) as i32;
            let left = (body.x * s).floor() as i32 - 1;
            let right = (body.right() * s).ceil() as i32;
            assert!(!m.contains(px_centre(left, mid, s)) && !m.contains(px_centre(right, mid, s)), "beside at {s}");
            assert!(m.contains(px_centre(left + 2, mid, s)) && m.contains(px_centre(right - 2, mid, s)), "inside the ends at {s}");
            let below = (body.bottom() * s).ceil() as i32;
            assert!(!m.contains(px_centre(x, below, s)) && m.contains(px_centre(x, below - 1, s)), "the bottom edge at {s}");
            assert!(m.contains(px_centre(x, 0, s)), "the top edge at {s}");
        }
    }

    #[test]
    fn window_room_follows_the_theme_and_comes_back() {
        // A theme switch lays the window out again: Pill grows it for the gap
        // (and needs less room beside: no shoulders), Classic gets its exact
        // size back.
        let mut i = island(Geom::new(84.0, 30.0, 14.0), false);
        for s in SCALES {
            for mon_w in [1920, 1366, 2560, 3841] {
                let classic = surface_size(&i, 620.0, 400.0, s, mon_w);
                // The formula Classic has always laid out with.
                let mut w = ((620.0 * OVERSHOOT + 2.0 * (SHOULDER + HIT_MARGIN)) * s).ceil() as i32;
                if (mon_w - w) % 2 != 0 {
                    w += 1;
                }
                assert_eq!(classic, (w, ((400.0 * OVERSHOOT + HIT_MARGIN) * s).ceil() as i32), "Classic at {s} on {mon_w}");
                assert_eq!((mon_w - classic.0) % 2, 0, "centred on whole pixels");

                i.set_floating(Some(pill::TOP_GAP));
                let floating = surface_size(&i, 620.0, 400.0, s, mon_w);
                let want_h = ((400.0 * OVERSHOOT + i.bottom_room() + pill::TOP_GAP) * s).ceil() as i32;
                assert_eq!(floating.1, want_h, "Pill has room for the gap at {s}");
                assert_eq!((mon_w - floating.0) % 2, 0);
                i.set_floating(None);
                assert_eq!(surface_size(&i, 620.0, 400.0, s, mon_w), classic, "back to Classic at {s} on {mon_w}");
            }
        }
    }
}
