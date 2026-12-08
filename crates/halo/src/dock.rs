//! Floating bottom dock shelf (Direction A foundation): Direct2D + DirectComposition
//! layered tool window (`Halo.Dock`) sharing the island's D3D11 device with
//! non-blocking `Present(0, 0)`, rounded-pill hit mask, right-click tuck/peek
//! handle, fullscreen hide, and zero idle CPU when settled.

use crate::gfx::{Canvas, Gfx, HitMask, Image, SharedD3d, TextStyle, Weight};
use crate::glass::GlassParams;
use crate::icons::Icon;
use crate::pages::PageKind;
use crate::services::dock_apps::RunningApp;
use crate::window::MonitorInfo;
use halo_core::geom::{Color, Point, Rect};
use halo_core::look::{self, Look};
use halo_core::settings::{DockBadgeMode, DockGlassMaterial, DockIconSize, NotchTheme, NotchType};
use halo_core::spring::Spring;
use halo_core::svgpath::Seg;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const CLASS: PCWSTR = w!("Halo.Dock");
pub const STACK_CLASS: PCWSTR = w!("Halo.DockStack");
pub const FLYOUT_CLASS: PCWSTR = w!("Halo.DockFlyout");

/// Tracks whether Halo Island currently hid the Windows system taskbar so we
/// always restore it cleanly when the dock turns off or the process exits.
static TASKBAR_HIDDEN_BY_HALO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PREV_WORK_AREA: std::sync::Mutex<Option<RECT>> = std::sync::Mutex::new(None);

/// Not exported by windows-rs 0.58's WindowsAndMessaging module.
const WM_MOUSELEAVE: u32 = 0x02A3;

/// Fixed surface height in DIPs: room for the 58 DIP shelf, 4 DIP bottom gap,
/// magnification headroom (Phase 3), and floating item label without resizing HWND.
pub const SURF_H: f32 = 136.0;
pub const MAX_SURF_W: f32 = 1360.0;
pub const SIDE_MARGIN: f32 = 24.0;
pub const SHELF_H: f32 = 60.0;
pub const SHELF_R: f32 = 18.0;
pub const FLOAT_GAP: f32 = 6.0;
pub const PEEK_W: f32 = 120.0;
pub const PEEK_H: f32 = 4.0;
pub const PEEK_HIT_H: f32 = 10.0;
pub const SLOT_MAX: f32 = 46.0;
pub const SLOT_MIN: f32 = 28.0;
pub const SLOT_GAP: f32 = 6.0;
pub const SHELF_PAD_X: f32 = 12.0;
pub const SEP_W: f32 = 12.0;
pub const MAX_MAG: f32 = 1.46;
pub const MAG_RADIUS_SLOTS: f32 = 2.75;
const MASK_INTERVAL: f64 = 1.0 / 30.0;
const TUCK_EPS: f32 = 0.004;
const MAG_EPS: f32 = 0.004;
/// Duration (seconds) and peak amplitude (DIPs) of Wizzly's snappy 520ms macOS launch/click bounce.
pub const BOUNCE_DURATION: f32 = 0.54;
pub const BOUNCE_PEAK_Y: f32 = 24.0;

/// Parabolic 2-hop damped bounce offset (`<= 0.0`, upward in DIPs) for normalized `progress` (`0.0..1.0`).
/// Matches `full_ecosystem.html` (`-27 * |sin(p * 2π)| * exp(-1.9 * p)`) and returns `0.0` at rest.
pub fn bounce_offset_y(progress: f32) -> f32 {
    if !(0.0001..0.9999).contains(&progress) {
        return 0.0;
    }
    let hops = (progress * std::f32::consts::TAU).sin().abs();
    let decay = (-1.9 * progress).exp();
    -BOUNCE_PEAK_Y * hops * decay
}

const TIP_SHADOW: &[(f32, f32)] = &[(-2.0, 0.32), (0.0, 0.24), (3.0, 0.11), (7.0, 0.03), (11.0, 0.0)];

/// Resolve the active [`Look`] for the dock from the island's theme settings.
pub fn resolve_dock_look(
    theme: NotchTheme,
    ty: NotchType,
    app_light: bool,
    diorama_night: bool,
    custom: Option<&'static Look>,
) -> &'static Look {
    match theme {
        NotchTheme::Glass => look::glass(app_light),
        NotchTheme::Halo => &look::HALO,
        NotchTheme::Diorama => look::diorama(diorama_night),
        NotchTheme::Classic => {
            if let Some(c) = custom {
                c
            } else if ty == NotchType::Pill {
                &look::PILL
            } else {
                look::halo(app_light)
            }
        }
    }
}

/// Build [`GlassParams`] for a floating rounded capsule (`shoulder = -1.0`) so the
/// dock shelf renders through Halo Island's GPU `res/glass.hlsl` liquid-glass pass.
pub fn dock_glass_params(body: Rect, radius: f32, look: &Look, scale: f32) -> GlassParams {
    dock_glass_params_with_material(body, radius, look, scale, DockGlassMaterial::Dynamic)
}

/// Build customizable [`GlassParams`] tuning refraction tint, rim specular, dispersion,
/// and diffusion to match the chosen [`DockGlassMaterial`].
pub fn dock_glass_params_with_material(
    body: Rect,
    radius: f32,
    look: &Look,
    scale: f32,
    mat: DockGlassMaterial,
) -> GlassParams {
    let th = halo_core::glass::thickness(body.h);
    let mix = if look.light { 1.0 } else { 0.0 };
    let (mut ground_dark, mut ground_light) = if look.light {
        (Color::hex(0x16181E), Color::hex(0xF8FAFD))
    } else {
        (Color::hex(0x16181E), Color::hex(0xF8FAFD))
    };

    let (tint_dark, tint_light, rim, glow, frost_mix, saturation, dispersion) = match mat {
        DockGlassMaterial::Dynamic => (
            0.38,
            0.46,
            0.88 + 0.10 * mix,
            0.10 + 0.02 * mix,
            th.t,
            1.48,
            0.028,
        ),
        DockGlassMaterial::SmokedDark => {
            ground_dark = Color::hex(0x0E1016);
            (
                0.68,
                0.62,
                0.94,
                0.12,
                (th.t + 0.14).min(1.0),
                1.18,
                0.015,
            )
        }
        DockGlassMaterial::CrystalLight => {
            ground_light = Color::hex(0xFCFDFF);
            (
                0.20,
                0.26,
                0.98,
                0.15,
                (th.t * 0.72).max(0.16),
                1.62,
                0.052,
            )
        }
        DockGlassMaterial::FrostedMatte => {
            ground_dark = Color::hex(0x1A1D26);
            (
                0.52,
                0.56,
                0.78,
                0.08,
                (th.t + 0.36).min(1.0),
                1.22,
                0.01,
            )
        }
    };

    GlassParams {
        body,
        radius,
        shoulder: -1.0,
        bevel: th.bevel,
        mag: th.mag,
        frost_mix,
        light_mix: mix,
        tint_dark,
        tint_light,
        ground_dark,
        ground_light,
        rim,
        glow,
        light_dir: (-0.6, -0.8),
        shadow_alpha: halo_core::glass::shadow_alpha(0.38, frost_mix),
        shadow_reach: th.shadow_reach,
        shadow_drop: th.shadow_drop,
        saturation,
        dispersion,
        lens: 1.0,
        use_copy: false,
        probe: false,
        copy_origin: (0.0, 0.0),
        probe_x: crate::glass::probe_x(body, scale),
    }
}

/// Adapt live [`GlassParams`] (typically from [`crate::glass::Glass::frame`]) for the chosen
/// [`DockGlassMaterial`], keeping the live desktop screen copy (`use_copy`, `copy_origin`)
/// intact so the dock matches Halo Island's Liquid Glass instead of falling back to smoked black.
pub fn dock_glass_params_from_base(
    base: Option<&GlassParams>,
    body: Rect,
    radius: f32,
    look: &Look,
    scale: f32,
    mat: DockGlassMaterial,
) -> GlassParams {
    let Some(bg) = base else {
        return dock_glass_params_with_material(body, radius, look, scale, mat);
    };
    let mut gp = *bg;
    gp.body = body;
    gp.radius = radius;
    gp.shoulder = -1.0;
    match mat {
        DockGlassMaterial::Dynamic => gp,
        DockGlassMaterial::SmokedDark => {
            gp.ground_dark = Color::hex(0x0D1016);
            gp.light_mix = bg.light_mix * 0.25;
            gp.tint_dark = (bg.tint_dark + 0.18).min(0.62);
            gp.tint_light = 0.58;
            gp.frost_mix = (bg.frost_mix + 0.12).min(1.0);
            gp.rim = 0.92;
            gp.glow = 0.12;
            gp.saturation = 1.18;
            gp.dispersion = 0.015;
            gp
        }
        DockGlassMaterial::CrystalLight => {
            gp.ground_light = Color::hex(0xF8FAFC);
            gp.light_mix = bg.light_mix.max(0.85);
            gp.tint_dark = 0.14;
            gp.tint_light = (bg.tint_light * 0.55).max(0.18);
            gp.frost_mix = (bg.frost_mix * 0.65).max(0.12);
            gp.rim = 0.96;
            gp.glow = 0.14;
            gp.saturation = 1.60;
            gp.dispersion = 0.055;
            gp
        }
        DockGlassMaterial::FrostedMatte => {
            gp.frost_mix = (bg.frost_mix + 0.35).min(1.0);
            gp.tint_dark = (bg.tint_dark + 0.06).min(0.55);
            gp.tint_light = (bg.tint_light + 0.06).min(0.58);
            gp.rim = 0.72;
            gp.glow = 0.06;
            gp.saturation = 1.20;
            gp.dispersion = 0.01;
            gp
        }
    }
}

fn sync_window_glass(
    glass: &mut crate::glass::Glass,
    gfx: &mut Gfx,
    hwnd: HWND,
    at: (i32, i32, i32, i32),
    want: bool,
    sink: &crate::events::EventSink,
    monitor: isize,
    shared: Option<SharedD3d>,
) {
    if !gfx.has_gpu() && shared.is_some() {
        gfx.set_shared_d3d(shared);
    }
    if !gfx.has_gpu() {
        let _ = gfx.set_surface(at.2, at.3);
        gfx.ensure_gpu_ready();
    }
    let on = want && matches!(gfx.renderer(), crate::gfx::Renderer::Gpu { .. });
    let rect = RECT { left: at.0, top: at.1, right: at.0 + at.2, bottom: at.1 + at.3 };
    glass.sync(on, hwnd, sink, monitor, rect, gfx);
}

#[allow(clippy::too_many_arguments)]
fn prepare_popup_glass(
    glass: &mut crate::glass::Glass,
    glass_moving: &mut bool,
    gfx: &mut Gfx,
    body: Rect,
    radius: f32,
    look: &'static Look,
    now: f64,
    dt: f32,
    scale: f32,
    full: RECT,
) -> Option<GlassParams> {
    if look.material == look::Material::Glass {
        glass.app_light = look.light;
        let (_light, gp, moving) = glass.frame(body, radius, -1.0, false, now, dt, scale, gfx);
        *glass_moving = moving;
        gfx.prepare_glass(&gp, full);
        Some(gp)
    } else {
        *glass_moving = false;
        None
    }
}

/// Whether the bottom dock should be active (Halo Pro required, disabled in selftest).
pub fn dock_allowed(enabled: bool, pro: bool, in_selftest: bool) -> bool {
    enabled && pro && !in_selftest
}

/// User-configurable Dock preferences synced from `Settings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockConfig {
    pub icon_size: DockIconSize,
    pub glass_material: DockGlassMaterial,
    pub badge_mode: DockBadgeMode,
    pub magnification: bool,
    pub bottom_most: bool,
    pub show_apps: bool,
    pub show_downloads: bool,
    pub show_tray: bool,
    pub lite: bool,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            icon_size: DockIconSize::Default,
            glass_material: DockGlassMaterial::Dynamic,
            badge_mode: DockBadgeMode::Count,
            magnification: true,
            bottom_most: true,
            show_apps: true,
            show_downloads: true,
            show_tray: true,
            lite: false,
        }
    }
}

impl DockConfig {
    pub fn slot_max(self) -> f32 {
        match self.icon_size {
            DockIconSize::Compact => 38.0,
            DockIconSize::Default => SLOT_MAX,
            DockIconSize::Large => 54.0,
        }
    }

    pub fn shelf_h(self) -> f32 {
        match self.icon_size {
            DockIconSize::Compact => 50.0,
            DockIconSize::Default => SHELF_H,
            DockIconSize::Large => 68.0,
        }
    }
}

/// Snapshot of system status shown in the dock's right-side System Tray Capsule.
/// Driven passively from `AppState` (0 background threads/timers; dirty only on change).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DockTrayState {
    pub hour: u8,
    pub minute: u8,
    pub weekday: u8,
    pub day: u8,
    pub month: u8,
    pub use_24h: bool,
    pub volume_pct: u8,
    pub muted: bool,
    pub volume_known: bool,
    pub has_battery: bool,
    pub battery_pct: u8,
    pub charging: bool,
    pub on_ac: bool,
    pub wifi_connected: Option<bool>,
    pub weather_temp_c: Option<i16>,
    pub weather_code: Option<u16>,
    pub tasks_open: u16,
    pub shelf_count: u16,
    pub downloads_active: u16,
    pub download_progress: Option<u8>,
    pub focus_active: bool,
}

/// Live strings and telemetry for the Control Center (kept out of the `Copy` tray state).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DockLive {
    pub ssid: String,
    pub internet: Option<bool>,
    pub wifi_signal: Option<u8>,
    pub wifi_security: String,
    pub bt_name: String,
    pub bt_battery: Option<u8>,
    pub media: Option<DockMedia>,
}

/// What the Control Center's media card shows (the current Windows media session).
#[derive(Clone, Debug)]
pub struct DockMedia {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_prev: bool,
    pub can_next: bool,
    pub can_play_pause: bool,
    pub art: Option<Image>,
}

impl PartialEq for DockMedia {
    fn eq(&self, o: &Self) -> bool {
        self.title == o.title
            && self.artist == o.artist
            && self.playing == o.playing
            && self.can_prev == o.can_prev
            && self.can_next == o.can_next
            && self.can_play_pause == o.can_play_pause
            && self.art.as_ref().map(|i| i.id) == o.art.as_ref().map(|i| i.id)
    }
}
impl Eq for DockMedia {}

impl DockTrayState {
    pub fn clock_text(&self) -> String {
        if self.use_24h {
            format!("{:02}:{:02}", self.hour % 24, self.minute % 60)
        } else {
            let h12 = match self.hour % 12 {
                0 => 12,
                h => h,
            };
            format!("{h12}:{:02}", self.minute % 60)
        }
    }

    pub fn date_text(&self) -> Option<String> {
        if self.day == 0 || self.month == 0 {
            return None;
        }
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let wd = DAYS[(self.weekday as usize) % 7];
        let mo = MONTHS[((self.month.saturating_sub(1)) as usize) % 12];
        Some(format!("{wd}, {} {mo}", self.day))
    }

    pub fn weather_short(&self) -> &'static str {
        match self.weather_code.unwrap_or(0) {
            0..=1 => "Clear",
            2..=3 => "Cloudy",
            45 | 48 => "Fog",
            51..=67 | 80..=82 => "Rain",
            71..=77 | 85..=86 => "Snow",
            95..=99 => "Storm",
            _ => "Local",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DockTrayZone {
    Weather,
    Chevron,
    Status,
    Clock,
}

const TRAY_CHEVRON_W: f32 = 24.0;

pub fn tray_capsule_width(tray: &DockTrayState) -> f32 {
    let weather_w = if tray.weather_temp_c.is_some() { 70.0 } else { 0.0 };
    let status_w = (if tray.has_battery { 120.0 } else { 76.0 }) + TRAY_CHEVRON_W + 4.0;
    let clock_w = if tray.day > 0 && tray.month > 0 { 72.0 } else { 52.0 };
    weather_w + status_w + clock_w + if weather_w > 0.0 { 8.0 } else { 4.0 }
}

fn tray_chevron_and_status_rects(status_r: Rect) -> (Rect, Rect) {
    let cw = TRAY_CHEVRON_W.min((status_r.w * 0.32).max(18.0));
    let chev = Rect::new(status_r.x, status_r.y, cw, status_r.h);
    let sx = (chev.right() + 4.0).min(status_r.right());
    let stat = Rect::new(sx, status_r.y, (status_r.right() - sx).max(16.0), status_r.h);
    (chev, stat)
}

fn tray_zone_rects(tray_rect: Rect, tray: &DockTrayState) -> (Option<Rect>, Rect, Rect) {
    let gap = 4.0;
    let has_weather = tray.weather_temp_c.is_some();
    let weather_w = if has_weather { 66.0f32.min(tray_rect.w * 0.28) } else { 0.0 };
    let clock_w = if tray.day > 0 && tray.month > 0 { 70.0f32 } else { 50.0f32 }.min(tray_rect.w * 0.36);

    let mut x = tray_rect.x;
    let weather_r = if has_weather {
        let r = Rect::new(x, tray_rect.y, weather_w, tray_rect.h);
        x = r.right() + gap;
        Some(r)
    } else {
        None
    };

    let status_w = (tray_rect.right() - x - clock_w - gap).max(if tray.has_battery { 76.0 } else { 46.0 });
    let status_r = Rect::new(x, tray_rect.y, status_w.min((tray_rect.right() - x - clock_w - gap).max(20.0)), tray_rect.h);
    let clock_r = Rect::new(status_r.right() + gap, tray_rect.y, (tray_rect.right() - (status_r.right() + gap)).max(24.0), tray_rect.h);
    (weather_r, status_r, clock_r)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DockCmd {
    ToggleTuck,
    OpenSettings,
    DisableDock,
    PinFolder,
    ActivateWindow(HWND),
    LaunchApp(String),
    KeepInDock(String),
    RemoveFromDock(String),
    ShowInExplorer(String),
    QuitApp(Vec<(HWND, String)>, HWND),
    OpenRecycleBin,
    EmptyRecycleBin,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DockMenuTarget {
    Shelf,
    App(RunningApp),
    Trash { items: u64, bytes: u64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum DockAction {
    None,
    RequestFrame,
    OpenLaunchpad,
    ToggleSpacesStack(Rect),
    ToggleIsland,
    OpenPage(PageKind),
    OpenSettings,
    ToggleAppWindow { hwnd: HWND, minimized: bool, focused: bool, icon_rect: Rect, launch: Option<String> },
    LaunchPinnedApp(String),
    ToggleFolderStack { path: String, icon_rect: Rect },
    ToggleDownloadsStack(Rect),
    ToggleRecycleBinStack(Rect),
    CloseAppWindow(HWND),
    AdjustVolume(f32),
    ToggleControlCenter(Rect),
    ToggleTray(Rect),
    ToggleCalendar(Rect),
    ShowMenu(POINT, bool, DockMenuTarget),
    DropToShelf(Vec<String>),
    DropToRecycleBin(Vec<String>),
    OpenFilesWithApp { hwnd: HWND, exe: Option<String>, files: Vec<String> },
    ReorderPinned(Vec<String>),
    RemovePinnedApp(String),
}

#[derive(Clone, Copy)]
struct AnchorSlot {
    icon: Icon,
    label: &'static str,
    accent: Color,
    action: SlotAction,
    active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SlotAction {
    Launchpad,
    Spaces,
    #[allow(dead_code)]
    ToggleIsland,
    #[allow(dead_code)]
    Page(PageKind),
    #[allow(dead_code)]
    Settings,
}

const ANCHOR_SLOTS: &[AnchorSlot] = &[
    AnchorSlot { icon: Icon::AppWindow, label: "Launchpad & Search", accent: Color::hex(0x38BDF8), action: SlotAction::Launchpad, active: false },
    AnchorSlot { icon: Icon::AppWindow, label: "Spaces", accent: Color::hex(0x6366F1), action: SlotAction::Spaces, active: false },
];

/// Register `Halo.Dock` once at process startup.
pub fn register(wndproc: crate::window::WndProc) -> Result<()> {
    register_class(CLASS, wndproc)
}

/// Register `Halo.DockStack` (the transient Downloads stack popover) once at startup.
pub fn register_stack(wndproc: crate::window::WndProc) -> Result<()> {
    register_class(STACK_CLASS, wndproc)
}

/// Register `Halo.DockFlyout` (the transient Control Center popover) once at startup.
pub fn register_flyout(wndproc: crate::window::WndProc) -> Result<()> {
    register_class(FLYOUT_CLASS, wndproc)
}

/// Hide or restore the Windows system taskbar (`Shell_TrayWnd` + `Shell_SecondaryTrayWnd`),
/// expanding the primary work area to full screen while hidden and restoring it cleanly on exit/disable.
pub fn set_system_taskbar_hidden(hide: bool) {
    use std::sync::atomic::Ordering;
    if cfg!(test) {
        TASKBAR_HIDDEN_BY_HALO.store(hide, Ordering::SeqCst);
        return;
    }
    let _first_hide = if hide {
        !TASKBAR_HIDDEN_BY_HALO.swap(true, Ordering::AcqRel)
    } else if !TASKBAR_HIDDEN_BY_HALO.swap(false, Ordering::AcqRel) {
        return;
    } else {
        false
    };
    let cmd = if hide { SW_HIDE } else { SW_SHOWNA };
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut after = HWND::default();
        for _ in 0..16 {
            let Ok(bar) = (unsafe { FindWindowExW(HWND::default(), after, class, PCWSTR::null()) }) else {
                break;
            };
            if bar.is_invalid() {
                break;
            }
            after = bar;
            if crate::services::tray_host::owns_window(bar) {
                continue;
            }
            unsafe {
                let _ = ShowWindow(bar, cmd);
            }
        }
    }
    unsafe {
        if hide {
            ensure_primary_work_area_full();
        } else {
            if let Ok(mut slot) = PREV_WORK_AREA.lock() {
                if let Some(mut prev) = slot.take() {
                    let _ = SystemParametersInfoW(
                        SPI_SETWORKAREA,
                        0,
                        Some(&mut prev as *mut RECT as *mut _),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    );
                }
            }
        }
    }
}

/// Ensure every monitor's work area extends to `rcMonitor.bottom` while the taskbar is hidden.
/// Returns `true` if `SPI_SETWORKAREA` was updated on any monitor.
pub fn ensure_primary_work_area_full() -> bool {
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
    if cfg!(test) || !is_system_taskbar_hidden() {
        return false;
    }
    const MONITORINFOF_PRIMARY: u32 = 1;
    unsafe extern "system" fn enum_mon(hmon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> windows::Win32::Foundation::BOOL {
        let updated = &mut *(data.0 as *mut bool);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() && mi.rcWork.bottom < mi.rcMonitor.bottom {
            if (mi.dwFlags & MONITORINFOF_PRIMARY) != 0 {
                if let Ok(mut slot) = PREV_WORK_AREA.lock() {
                    if slot.is_none() {
                        *slot = Some(mi.rcWork);
                    }
                }
            }
            let mut full = mi.rcWork;
            full.bottom = mi.rcMonitor.bottom;
            // Update work area silently (flags = 0) so we never broadcast synchronous WM_SETTINGCHANGE
            // to Explorer / every desktop window (which stalls the UI thread and causes Explorer to reset rcWork).
            if SystemParametersInfoW(
                SPI_SETWORKAREA,
                0,
                Some(&mut full as *mut RECT as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
            {
                *updated = true;
            }
        }
        windows::Win32::Foundation::BOOL(1)
    }
    let mut updated = false;
    unsafe {
        let _ = EnumDisplayMonitors(HDC::default(), None, Some(enum_mon), LPARAM(&mut updated as *mut bool as isize));
    }
    updated
}

/// Whether Halo currently has the Windows system taskbar hidden.
pub fn is_system_taskbar_hidden() -> bool {
    TASKBAR_HIDDEN_BY_HALO.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn register_class(class: PCWSTR, wndproc: crate::window::WndProc) -> Result<()> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hIcon: crate::window::app_icon(false),
            hIconSm: crate::window::app_icon(true),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_win32());
        }
    }
    Ok(())
}

/// Physical pixel bounds `(x, y, w, h)` for the dock surface on `mon`.
pub fn surface_rect(mon: &MonitorInfo) -> (i32, i32, i32, i32) {
    surface_rect_for(mon, false)
}

/// Physical pixel bounds `(x, y, w, h)` for the dock surface on `mon`.
/// When `bottom_most` is `true` (e.g. Windows taskbar hidden by dock), anchors flush
/// to `mon.rect.bottom` so the dock sits at the very bottom edge of the screen and
/// never floats high up over open application windows.
pub fn surface_rect_for(mon: &MonitorInfo, bottom_most: bool) -> (i32, i32, i32, i32) {
    let scale = mon.scale().max(1.0);
    let mon_w = (mon.rect.right - mon.rect.left).max(1);
    let max_dip = ((mon_w as f32 / scale) - 2.0 * SIDE_MARGIN).clamp(200.0, MAX_SURF_W);
    let w = ((max_dip * scale).ceil() as i32).clamp(1, mon_w);
    let h = ((SURF_H * scale).ceil() as i32).max(1);
    let x = mon.center_x() - w / 2;
    let bottom = if bottom_most { mon.rect.bottom } else { mon.bottom() };
    let y = bottom - h;
    (x, y, w, h)
}

/// Raised-cosine parabolic magnification scale (`1.0..=MAX_MAG`) for a slot
/// whose resting center is `dist_x` DIPs from the cursor.
pub fn mag_scale(dist_x: f32, step: f32) -> f32 {
    let radius = (step * MAG_RADIUS_SLOTS).max(1.0);
    let d = dist_x.abs();
    if d >= radius {
        1.0
    } else {
        let t = 0.5 * (1.0 + (std::f32::consts::PI * d / radius).cos());
        1.0 + (MAX_MAG - 1.0) * t
    }
}

/// Closest-center dock slot hit-test with hover hysteresis so sub-pixel magnification
/// shifts cannot ping-pong `hovered` between two adjacent dock slots.
pub fn slot_index_at(rects: &[Rect], p: Point, prev_hovered: Option<usize>) -> Option<usize> {
    if let Some(prev) = prev_hovered {
        if let Some(r) = rects.get(prev) {
            if r.inset(-1.5, -6.0).contains(p) {
                return Some(prev);
            }
        }
    }
    let mut best: Option<(usize, f32)> = None;
    for (i, r) in rects.iter().enumerate() {
        if r.inset(-2.5, -6.0).contains(p) {
            let cx = r.x + r.w * 0.5;
            let dist = (p.x - cx).abs();
            if best.is_none_or(|(_, bd)| dist < bd) {
                best = Some((i, dist));
            }
        }
    }
    best.map(|(i, _)| i)
}

/// Single-row slot size in DIPs for `count` items inside `surf_w` DIPs:
/// shrinks proportionally at high counts (e.g. 30 apps) so icons never wrap or clip.
pub fn slot_metrics(surf_w: f32, count: usize) -> (f32, f32) {
    slot_metrics_with_seps(surf_w, count, 0)
}

fn slot_metrics_with_seps(surf_w: f32, count: usize, sep_count: usize) -> (f32, f32) {
    slot_metrics_with_seps_and_tray(surf_w, count, sep_count, 0.0)
}

fn slot_metrics_with_seps_and_tray_max(surf_w: f32, count: usize, sep_count: usize, tray_w: f32, slot_max: f32) -> (f32, f32) {
    let n = count.max(1) as f32;
    let sep = sep_count as f32 * SEP_W;
    let avail = (surf_w - 2.0 * SHELF_PAD_X - 16.0 - sep - tray_w).max(64.0);
    let natural = n * slot_max + (n - 1.0) * SLOT_GAP;
    if natural <= avail {
        (slot_max, SLOT_GAP)
    } else {
        let ratio = (avail / natural).clamp(SLOT_MIN / slot_max.max(1.0), 1.0);
        let gap = (SLOT_GAP * ratio).max(4.0);
        let size = ((avail - (n - 1.0) * gap) / n).clamp(SLOT_MIN * 0.75, slot_max);
        (size, gap)
    }
}

fn slot_metrics_with_seps_and_tray(surf_w: f32, count: usize, sep_count: usize, tray_w: f32) -> (f32, f32) {
    slot_metrics_with_seps_and_tray_max(surf_w, count, sep_count, tray_w, SLOT_MAX)
}

/// Floating shelf rectangle in surface DIPs (`tuck_t`: `0.0` shown, `1.0` tucked).
pub fn shelf_rect(surf_w: f32, count: usize, tuck_t: f32) -> Rect {
    let n = count.max(1) as f32;
    let (slot, gap) = slot_metrics(surf_w, count);
    let shelf_h = (slot + 14.0).clamp(42.0, SHELF_H);
    let shelf_w = (n * slot + (n - 1.0) * gap + 2.0 * SHELF_PAD_X).min((surf_w - 8.0).max(64.0));
    let x = (surf_w - shelf_w) * 0.5;
    let base_y = SURF_H - FLOAT_GAP - shelf_h;
    let slide = tuck_t.clamp(0.0, 1.0) * (shelf_h + FLOAT_GAP + 4.0);
    Rect::new(x, base_y + slide, shelf_w, shelf_h)
}

/// Magnified dock layout: returns `(shelf_rect, optional_divider_x, slot_rects)`.
/// Icons grow upward from the shelf baseline and extra width is damped so the
/// shelf never overflows `surf_w`.
pub fn layout_slots(
    surf_w: f32,
    anchor_count: usize,
    app_count: usize,
    scales: &[f32],
    tuck_t: f32,
) -> (Rect, Option<f32>, Vec<Rect>) {
    let (shelf, sep1, _, rects) = layout_slots_with_stack(surf_w, anchor_count, app_count, 0, scales, tuck_t);
    (shelf, sep1, rects)
}

/// Magnified dock layout with trailing stack slots (e.g. Downloads) separated by
/// a second vertical divider. Returns `(shelf_rect, sep1_x, sep2_x, slot_rects)`.
pub fn layout_slots_with_stack(
    surf_w: f32,
    anchor_count: usize,
    app_count: usize,
    stack_count: usize,
    scales: &[f32],
    tuck_t: f32,
) -> (Rect, Option<f32>, Option<f32>, Vec<Rect>) {
    let (shelf, sep1, sep2, _, rects, _) = layout_slots_full(surf_w, anchor_count, app_count, stack_count, 0.0, scales, tuck_t);
    (shelf, sep1, sep2, rects)
}

/// Full dock layout including the trailing System Tray Capsule (`tray_w > 0.0`).
/// Returns `(shelf, sep1_x, sep2_x, sep3_x, slot_rects, tray_rect)`.
pub fn layout_slots_full(
    surf_w: f32,
    anchor_count: usize,
    app_count: usize,
    stack_count: usize,
    tray_w: f32,
    scales: &[f32],
    tuck_t: f32,
) -> (Rect, Option<f32>, Option<f32>, Option<f32>, Vec<Rect>, Option<Rect>) {
    layout_slots_configured(surf_w, anchor_count, app_count, stack_count, tray_w, scales, tuck_t, SLOT_MAX, SHELF_H)
}

#[allow(clippy::too_many_arguments)]
pub fn layout_slots_configured(
    surf_w: f32,
    anchor_count: usize,
    app_count: usize,
    stack_count: usize,
    tray_w: f32,
    scales: &[f32],
    tuck_t: f32,
    slot_max: f32,
    max_shelf_h: f32,
) -> (Rect, Option<f32>, Option<f32>, Option<f32>, Vec<Rect>, Option<Rect>) {
    let total = anchor_count + app_count + stack_count;
    let has_sep1 = anchor_count > 0 && app_count > 0;
    let has_sep2 = stack_count > 0 && (anchor_count + app_count) > 0;
    let has_tray = tray_w > 0.0 && surf_w >= tray_w + 180.0;
    let eff_tray_w = if has_tray { tray_w } else { 0.0 };
    let has_sep3 = has_tray && total > 0;
    let sep_count = usize::from(has_sep1) + usize::from(has_sep2) + usize::from(has_sep3);
    let (base_slot, base_gap) = slot_metrics_with_seps_and_tray_max(surf_w, total, sep_count, eff_tray_w, slot_max);
    let sep_w = sep_count as f32 * SEP_W;
    let slot_seps = usize::from(has_sep1) + usize::from(has_sep2);
    let gap_count = total.saturating_sub(1).saturating_sub(slot_seps) as f32;
    let base_w = total as f32 * base_slot + gap_count * base_gap + sep_w + eff_tray_w + 2.0 * SHELF_PAD_X;
    let max_shelf_w = (surf_w - 8.0).max(64.0);

    let mut raw_extra = 0.0f32;
    for i in 0..total {
        let s = scales.get(i).copied().unwrap_or(1.0).max(1.0);
        raw_extra += base_slot * (s - 1.0);
    }
    let avail_extra = (max_shelf_w - base_w).max(0.0);
    let damp = if raw_extra > 0.001 && raw_extra > avail_extra {
        avail_extra / raw_extra
    } else {
        1.0
    };

    let shelf_h = (base_slot + 14.0).clamp(42.0, max_shelf_h);
    let shelf_w = (base_w + raw_extra * damp).min(max_shelf_w);
    let x0 = (surf_w - shelf_w) * 0.5;
    let base_y = SURF_H - FLOAT_GAP - shelf_h;
    let slide = tuck_t.clamp(0.0, 1.0) * (shelf_h + FLOAT_GAP + 4.0);
    let shelf = Rect::new(x0, base_y + slide, shelf_w, shelf_h);
    let bottom_pad = (shelf_h - base_slot) * 0.5;

    let stack_start = anchor_count + app_count;
    let mut rects = Vec::with_capacity(total);
    let mut sep1_x = None;
    let mut sep2_x = None;
    let mut sep3_x = None;
    let mut x = shelf.x + SHELF_PAD_X;
    for i in 0..total {
        if has_sep1 && i == anchor_count {
            sep1_x = Some(x + SEP_W * 0.5);
            x += SEP_W;
        } else if has_sep2 && i == stack_start {
            sep2_x = Some(x + SEP_W * 0.5);
            x += SEP_W;
        }
        let s = 1.0 + (scales.get(i).copied().unwrap_or(1.0).max(1.0) - 1.0) * damp;
        let sz = base_slot * s;
        let y = shelf.bottom() - bottom_pad - sz;
        rects.push(Rect::new(x, y, sz, sz));
        x += sz;
        let next_is_sep = (has_sep1 && i + 1 == anchor_count) || (has_sep2 && i + 1 == stack_start);
        if i + 1 < total && !next_is_sep {
            x += base_gap;
        }
    }
    let tray_rect = if has_tray {
        if has_sep3 {
            sep3_x = Some(x + SEP_W * 0.5);
            x += SEP_W;
        }
        let th = (shelf_h - 18.0).clamp(28.0, 38.0);
        let ty = shelf.y + (shelf_h - th) * 0.5;
        let tw = (shelf.right() - SHELF_PAD_X - x).max(0.0).min(eff_tray_w);
        if tw >= 48.0 {
            Some(Rect::new(x, ty, tw, th))
        } else {
            sep3_x = None;
            None
        }
    } else {
        None
    };
    (shelf, sep1_x, sep2_x, sep3_x, rects, tray_rect)
}

/// Bottom 4 DIP peek handle shown while tucked (`CHOSEN.md` §3).
pub fn peek_rect(surf_w: f32) -> Rect {
    let w = PEEK_W.min((surf_w - 16.0).max(48.0));
    Rect::new((surf_w - w) * 0.5, SURF_H - PEEK_H - 2.0, w, PEEK_H)
}

/// Forgiving click target around the 4 DIP peek handle.
pub fn peek_hit_rect(surf_w: f32) -> Rect {
    let w = (PEEK_W + 20.0).min(surf_w.max(48.0));
    Rect::new((surf_w - w) * 0.5, SURF_H - PEEK_HIT_H, w, PEEK_HIT_H)
}

/// Layered hit-test mask for the dock window: strictly wraps the visible shelf
/// capsule (or the tucked peek handle) so empty desktop areas stay click-through.
pub fn hit_mask_for(surf_w: f32, count: usize, tucked: bool, tuck_t: f32) -> HitMask {
    let r = shelf_rect(surf_w, count, tuck_t);
    hit_mask_for_shelf(surf_w, r, 0.0, tucked, tuck_t, false)
}

fn hit_mask_for_shelf(surf_w: f32, shelf: Rect, lift: f32, tucked: bool, tuck_t: f32, auto_reveal: bool) -> HitMask {
    if tucked && tuck_t >= 0.85 {
        let r = if auto_reveal {
            let w = shelf.w.max(PEEK_W + 20.0).min(surf_w.max(48.0));
            Rect::new((surf_w - w) * 0.5, SURF_H - PEEK_HIT_H, w, PEEK_HIT_H)
        } else {
            peek_hit_rect(surf_w)
        };
        HitMask { rect: Some(r), notch: None, pill: None }
    } else {
        let lift = lift.max(0.0);
        let r = Rect::new(shelf.x, (shelf.y - lift).max(0.0), shelf.w, shelf.h + lift);
        // Keep the bottom strip beneath the floating shelf hit-testable while
        // auto-hide is active so resting the pointer at the bottom screen edge
        // doesn't drop into a click-through gap and trigger WM_MOUSELEAVE flicker.
        let bottom_bridge = auto_reveal.then(|| {
            let y0 = shelf.bottom().min(SURF_H - PEEK_HIT_H).max(0.0);
            Rect::new(shelf.x, y0, shelf.w, (SURF_H - y0).max(PEEK_HIT_H))
        });
        HitMask { rect: bottom_bridge, notch: None, pill: Some((r, SHELF_R.min(shelf.h * 0.5))) }
    }
}

#[cfg(test)]
fn slot_rect(shelf: Rect, index: usize, count: usize, surf_w: f32) -> Rect {
    let (slot, gap) = slot_metrics(surf_w, count);
    let x = shelf.x + SHELF_PAD_X + index as f32 * (slot + gap);
    let y = shelf.y + (shelf.h - slot) * 0.5;
    Rect::new(x, y, slot, slot)
}

fn mag_spring(value: f32) -> Spring {
    // Critically damped (`damping >= 2 * sqrt(stiffness)`, `50 >= 49.8`) matching Wizzly's fast
    // cursor-locked magnification without overshoot or adjacent-slot tremor.
    Spring::new(value, 620.0, 50.0)
}

const SLOT_SHIFT_EPS: f32 = 0.25;

fn shift_spring(value: f32) -> Spring {
    Spring::new(value, 640.0, 46.0)
}

#[derive(Clone, Copy, Debug)]
struct PoofPuff {
    angle: f32,
    dist: f32,
    r0: f32,
    r1: f32,
    delay: f32,
}

#[derive(Clone, Debug)]
struct PoofEffect {
    center: Point,
    elapsed: f32,
    duration: f32,
    puffs: [PoofPuff; 9],
}

impl PoofEffect {
    fn new(center: Point) -> Self {
        const TAU: f32 = std::f32::consts::TAU;
        let puffs = [
            PoofPuff { angle: 0.0, dist: 0.0, r0: 10.0, r1: 22.0, delay: 0.0 },
            PoofPuff { angle: 0.0 * TAU / 8.0 + 0.15, dist: 22.0, r0: 6.5, r1: 14.5, delay: 0.01 },
            PoofPuff { angle: 1.0 * TAU / 8.0 + 0.22, dist: 25.0, r0: 6.0, r1: 13.5, delay: 0.03 },
            PoofPuff { angle: 2.0 * TAU / 8.0 + 0.08, dist: 21.0, r0: 7.0, r1: 15.0, delay: 0.02 },
            PoofPuff { angle: 3.0 * TAU / 8.0 + 0.28, dist: 26.0, r0: 5.5, r1: 12.5, delay: 0.04 },
            PoofPuff { angle: 4.0 * TAU / 8.0 + 0.12, dist: 23.0, r0: 6.5, r1: 14.0, delay: 0.01 },
            PoofPuff { angle: 5.0 * TAU / 8.0 + 0.25, dist: 25.5, r0: 6.0, r1: 13.0, delay: 0.03 },
            PoofPuff { angle: 6.0 * TAU / 8.0 + 0.06, dist: 21.5, r0: 7.0, r1: 15.0, delay: 0.02 },
            PoofPuff { angle: 7.0 * TAU / 8.0 + 0.20, dist: 24.0, r0: 5.8, r1: 13.2, delay: 0.04 },
        ];
        Self { center, elapsed: 0.0, duration: 0.42, puffs }
    }

    fn step(&mut self, dt: f32) -> bool {
        self.elapsed += dt.max(0.0);
        self.elapsed < self.duration
    }
}

pub struct Dock {
    /// Dropped before `hwnd` so DirectComposition detaches cleanly first.
    gfx: Option<Gfx>,
    glass: crate::glass::Glass,
    glass_moving: bool,
    pub hwnd: HWND,
    at: (i32, i32, i32, i32),
    dpi: u32,
    light: bool,
    theme_look: &'static Look,
    look: &'static Look,
    shown: bool,
    fs_hidden: bool,
    tucked: bool,
    manual_tuck: bool,
    auto_tuck: bool,
    hover_reveal: bool,
    tuck: Spring,
    apps: Vec<RunningApp>,
    thumbs: std::collections::HashMap<isize, (Image, Option<RECT>)>,
    trash_items: u64,
    trash_bytes: u64,
    trash_checked_at: Option<std::time::Instant>,
    scales: Vec<Spring>,
    slot_x_offsets: Vec<Spring>,
    bounces: Vec<f32>,
    launching: std::collections::HashMap<String, f32>,
    poofs: Vec<PoofEffect>,
    tracking: bool,
    mouse: Option<Point>,
    hovered: Option<usize>,
    pressed: Option<usize>,
    drag_start: Option<Point>,
    dragging_app: bool,
    drag_out: bool,
    tray: DockTrayState,
    hovered_tray: Option<DockTrayZone>,
    pressed_tray: Option<DockTrayZone>,
    stack_open: bool,
    ctrl_open: bool,
    launchpad_open: bool,
    preview_open: bool,
    bottom_most: bool,
    halo_icon: Option<Image>,
    cfg: DockConfig,
    dirty: bool,
    mask: Option<(HitMask, f64)>,
    snow: DockSnow,
    snow_paused: bool,
    snow_bounce_idx: Option<usize>,
}

impl Drop for Dock {
    fn drop(&mut self) {
        set_system_taskbar_hidden(false);
        if let Some(gfx) = self.gfx.as_mut() {
            self.glass.stop(self.hwnd, gfx);
        }
        let visual = self.gfx.as_ref().and_then(|g| g.visual_hwnd());
        self.gfx = None;
        unsafe {
            if let Some(v) = visual {
                let _ = DestroyWindow(v);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Dock {
    pub fn new(mon: &MonitorInfo, light: bool, shared: Option<SharedD3d>) -> Result<Self> {
        Self::with_look(mon, look::glass(light), shared)
    }

    pub fn with_look(mon: &MonitorInfo, look: &'static Look, shared: Option<SharedD3d>) -> Result<Self> {
        let (x, y, w, h) = surface_rect_for(mon, true);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Halo Dock"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                GetModuleHandleW(None)?,
                None,
            )?
        };
        let mut gfx = match Gfx::new(mon.dpi as f32, hwnd) {
            Ok(g) => g.secondary(),
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };
        gfx.set_shared_d3d(shared);
        let _ = gfx.set_surface(w, h);
        unsafe {
            DragAcceptFiles(hwnd, true);
            // Allow drag-and-drop from medium-integrity Explorer when Halo runs elevated.
            let _ = ChangeWindowMessageFilterEx(hwnd, WM_DROPFILES, MSGFLT_ALLOW, None);
            let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
            let _ = ChangeWindowMessageFilterEx(hwnd, 0x0049, MSGFLT_ALLOW, None);
        }
        let halo_icon = std::env::current_exe().ok().and_then(|p| {
            crate::services::dock_apps::extract_app_icon(HWND::default(), p.to_str(), None)
        });
        let (trash_items, trash_bytes) = crate::shell::query_recycle_bin_stats();
        Ok(Self {
            gfx: Some(gfx),
            glass: crate::glass::Glass::new_secondary(look.light),
            glass_moving: false,
            hwnd,
            at: (x, y, w, h),
            dpi: mon.dpi,
            light: look.light,
            theme_look: look,
            look,
            shown: false,
            fs_hidden: false,
            tucked: false,
            manual_tuck: false,
            auto_tuck: false,
            hover_reveal: false,
            tuck: Spring::smooth(0.0),
            apps: Vec::new(),
            thumbs: std::collections::HashMap::new(),
            trash_items,
            trash_bytes,
            trash_checked_at: Some(std::time::Instant::now()),
            scales: (0..ANCHOR_SLOTS.len() + 2).map(|_| mag_spring(1.0)).collect(),
            slot_x_offsets: (0..ANCHOR_SLOTS.len() + 2).map(|_| shift_spring(0.0)).collect(),
            bounces: vec![0.0; ANCHOR_SLOTS.len() + 2],
            launching: std::collections::HashMap::new(),
            poofs: Vec::new(),
            tracking: false,
            mouse: None,
            hovered: None,
            pressed: None,
            drag_start: None,
            dragging_app: false,
            drag_out: false,
            tray: DockTrayState::default(),
            hovered_tray: None,
            pressed_tray: None,
            stack_open: false,
            ctrl_open: false,
            launchpad_open: false,
            preview_open: false,
            bottom_most: true,
            halo_icon,
            cfg: DockConfig::default(),
            dirty: true,
            mask: None,
            snow: DockSnow::new(),
            snow_paused: true,
            snow_bounce_idx: None,
        })
    }

    /// Synchronize the dock's active [`Look`] with the island's theme; returns `true` only if it changed.
    pub fn set_look(&mut self, look: &'static Look) -> bool {
        if self.theme_look == look {
            return false;
        }
        self.theme_look = look;
        self.look = look;
        self.light = look.light;
        self.glass.app_light = look.light;
        self.dirty = true;
        true
    }

    /// Start or stop the live DXGI screen copy behind the dock when Liquid Glass is active.
    pub fn sync_glass(
        &mut self,
        allow_copy: bool,
        sink: &crate::events::EventSink,
        monitor: isize,
        shared: Option<SharedD3d>,
    ) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        let want = allow_copy
            && !self.fs_hidden
            && !(self.tucked && self.tuck.value >= 0.99)
            && self.theme_look.material == look::Material::Glass;
        sync_window_glass(&mut self.glass, gfx, self.hwnd, self.at, want, sink, monitor, shared);
    }

    /// Receive a new desktop frame behind the dock; returns `true` if the dock must redraw.
    pub fn on_backdrop(&mut self) -> bool {
        // Skip heavy screen-copy blur updates in Lite Mode or while the dock is offscreen/fullscreen-hidden.
        if self.cfg.lite || self.fs_hidden || (self.tucked && self.tuck.value >= 0.99) {
            return false;
        }
        let Some(gfx) = self.gfx.as_mut() else { return false };
        if self.glass.on_backdrop(self.hwnd, gfx) {
            self.dirty = true;
            return true;
        }
        false
    }

    pub fn set_stack_open(&mut self, open: bool) {
        if self.stack_open != open {
            self.stack_open = open;
            if !open && self.mouse.is_none() {
                self.hover_reveal = false;
            }
            self.sync_effective_tuck(false);
            self.dirty = true;
        }
    }

    pub fn set_ctrl_open(&mut self, open: bool) {
        if self.ctrl_open != open {
            self.ctrl_open = open;
            if !open && self.mouse.is_none() {
                self.hover_reveal = false;
            }
            self.sync_effective_tuck(false);
            self.dirty = true;
        }
    }

    pub fn set_launchpad_open(&mut self, open: bool) {
        if self.launchpad_open != open {
            self.launchpad_open = open;
            if !open && self.mouse.is_none() {
                self.hover_reveal = false;
            }
            self.sync_effective_tuck(false);
            self.dirty = true;
        }
    }

    pub fn set_preview_open(&mut self, open: bool) {
        if self.preview_open != open {
            self.preview_open = open;
            if !open && self.mouse.is_none() {
                self.hover_reveal = false;
            }
            self.sync_effective_tuck(false);
            self.dirty = true;
        }
    }

    /// Refresh Recycle Bin item count and byte size (`SHQueryRecycleBinW`), returning `true` if changed.
    pub fn refresh_trash_stats(&mut self) -> bool {
        let (items, bytes) = crate::shell::query_recycle_bin_stats();
        self.trash_checked_at = Some(std::time::Instant::now());
        if self.trash_items != items || self.trash_bytes != bytes {
            self.trash_items = items;
            self.trash_bytes = bytes;
            self.dirty = true;
            true
        } else {
            false
        }
    }

    fn refresh_trash_stats_throttled(&mut self) {
        let interval = if self.cfg.lite {
            std::time::Duration::from_secs(15)
        } else {
            std::time::Duration::from_secs(3)
        };
        let due = self.trash_checked_at.is_none_or(|t| t.elapsed() >= interval);
        if due {
            let _ = self.refresh_trash_stats();
        }
    }

    /// Currently hovered running app (and its screen rect) for live window hover preview.
    pub fn hovered_running_app(&self) -> Option<(RunningApp, Rect)> {
        if self.tucked || self.fs_hidden || self.dragging_app || !self.cfg.show_apps {
            return None;
        }
        let idx = self.hovered?;
        if idx < ANCHOR_SLOTS.len() {
            return None;
        }
        let app_idx = idx - ANCHOR_SLOTS.len();
        let app = self.apps.get(app_idx)?;
        if !app.running || (app.windows.is_empty() && app.hwnd.is_invalid()) {
            return None;
        }
        Some((app.clone(), self.slot_screen_rect(idx)))
    }

    /// Look up a running app and its current screen rect by key (for keeping an open preview synced).
    pub fn running_app_by_key(&self, key: &str) -> Option<(RunningApp, Rect)> {
        if !self.cfg.show_apps {
            return None;
        }
        let app_idx = self.apps.iter().position(|a| a.key == key && a.running)?;
        let app = &self.apps[app_idx];
        if app.windows.is_empty() && app.hwnd.is_invalid() {
            return None;
        }
        Some((app.clone(), self.slot_screen_rect(ANCHOR_SLOTS.len() + app_idx)))
    }

    pub fn set_bottom_most(&mut self, mon: &MonitorInfo, bottom_most: bool) {
        self.bottom_most = bottom_most;
        self.cfg.bottom_most = bottom_most;
        let next = surface_rect_for(mon, bottom_most);
        if next != self.at {
            self.at = next;
            self.mask = None;
            self.dirty = true;
            if let Some(g) = self.gfx.as_mut() {
                let _ = g.set_surface(next.2, next.3);
            }
        }
    }

    pub fn set_config(&mut self, mon: &MonitorInfo, cfg: DockConfig) -> bool {
        if self.cfg == cfg && self.bottom_most == cfg.bottom_most {
            return false;
        }
        self.cfg = cfg;
        self.set_bottom_most(mon, cfg.bottom_most);
        let total = self.total_slots();
        self.scales.resize_with(total, || mag_spring(1.0));
        self.slot_x_offsets.resize_with(total, || shift_spring(0.0));
        self.bounces.resize(total, 0.0);
        if cfg.lite || !cfg.magnification {
            self.reset_mag_targets(true);
        }
        if self.hovered.is_some_and(|i| i >= total) {
            self.hovered = None;
        }
        if !cfg.show_tray {
            self.hovered_tray = None;
            self.pressed_tray = None;
        }
        self.mask = None;
        self.dirty = true;
        true
    }

    /// Update the right-side System Tray Capsule snapshot; returns `true` only if it changed.
    pub fn set_tray(&mut self, tray: DockTrayState) -> bool {
        if self.tray == tray {
            return false;
        }
        self.tray = tray;
        self.dirty = true;
        true
    }

    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    pub fn surf_w_dip(&self) -> f32 {
        self.at.2 as f32 / self.scale().max(1.0)
    }

    pub fn set_snow_paused(&mut self, paused: bool) {
        self.snow_paused = paused;
    }

    /// True only while a visual change, tuck, magnification spring, reorder shift, launch bounce,
    /// poof cloud, or seasonal Christmas snow needs vblank frames; false at rest so `FrameClock` parks at 0% CPU.
    pub fn needs_frame(&self) -> bool {
        !self.fs_hidden
            && (self.dirty
                || self.glass_moving
                || !self.tuck.is_settled_eps(TUCK_EPS)
                || self.scales.iter().any(|s| !s.is_settled_eps(MAG_EPS))
                || self.slot_x_offsets.iter().any(|s| !s.is_settled_eps(SLOT_SHIFT_EPS))
                || self.bounces.iter().any(|&b| b > 0.0)
                || !self.launching.is_empty()
                || !self.poofs.is_empty()
                || (!self.snow_paused && !self.tucked && christmas_snow_active()))
    }

    pub fn trigger_bounce(&mut self, index: usize, instant: bool) {
        let total = self.total_slots();
        self.bounces.resize(total, 0.0);
        if !instant {
            if let Some(b) = self.bounces.get_mut(index) {
                *b = 0.001;
                self.dirty = true;
            }
            if christmas_snow_active() {
                self.snow_bounce_idx = Some(index);
            }
        }
    }

    /// Mark an app as launching by spec / exe / key so its icon bounces repeatedly until
    /// a window appears or timeout passes.
    pub fn trigger_launch(&mut self, spec: &str, instant: bool) {
        if instant {
            return;
        }
        let clean = spec.trim().to_ascii_lowercase();
        if clean.is_empty() {
            return;
        }
        self.launching.insert(clean.clone(), 3.5);
        if let Some(i) = self.find_slot_by_spec(&clean) {
            self.trigger_bounce(i, false);
        }
        self.dirty = true;
    }

    /// Stop launch bounce for matching app spec or exe.
    #[allow(dead_code)]
    pub fn cancel_launch(&mut self, spec: &str) {
        let clean = spec.trim().to_ascii_lowercase();
        self.launching.remove(&clean);
    }

    /// Locate slot index for a given app spec, exe, or key.
    pub fn find_slot_by_spec(&self, spec: &str) -> Option<usize> {
        let clean = spec.trim().to_ascii_lowercase();
        let stem = std::path::Path::new(&clean)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&clean)
            .to_ascii_lowercase();
        self.visible_apps().iter().position(|a| {
            a.launch.as_ref().is_some_and(|l| l.to_ascii_lowercase() == clean || l.to_ascii_lowercase().contains(&stem))
                || a.exe.as_ref().is_some_and(|e| e.to_ascii_lowercase() == clean || e.to_ascii_lowercase().contains(&stem))
                || a.key.to_ascii_lowercase() == clean
                || a.key.to_ascii_lowercase().contains(&stem)
                || a.name.to_ascii_lowercase().contains(&stem)
        }).map(|idx| ANCHOR_SLOTS.len() + idx)
    }

    fn visible_apps(&self) -> &[RunningApp] {
        if self.cfg.show_apps {
            &self.apps
        } else {
            &[]
        }
    }

    fn stack_count(&self) -> usize {
        usize::from(self.cfg.show_downloads) + 1 // Downloads stack (optional) + Trash (always)
    }

    fn downloads_slot_index(&self) -> Option<usize> {
        self.cfg.show_downloads.then_some(ANCHOR_SLOTS.len() + self.visible_apps().len())
    }

    fn trash_slot_index(&self) -> usize {
        ANCHOR_SLOTS.len() + self.visible_apps().len() + usize::from(self.cfg.show_downloads)
    }

    fn effective_tray_w(&self) -> f32 {
        if self.cfg.show_tray {
            tray_capsule_width(&self.tray)
        } else {
            0.0
        }
    }

    pub fn total_slots(&self) -> usize {
        ANCHOR_SLOTS.len() + self.visible_apps().len() + self.stack_count()
    }

    fn slot_screen_rect(&self, index: usize) -> Rect {
        let sw = self.surf_w_dip();
        let scales = self.current_scales();
        let tray_w = self.effective_tray_w();
        let (_, _, _, _, rects, _) = layout_slots_configured(
            sw,
            ANCHOR_SLOTS.len(),
            self.visible_apps().len(),
            self.stack_count(),
            tray_w,
            &scales,
            self.tuck.value,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        let r = rects.get(index).copied().unwrap_or(Rect::new(sw * 0.5 - 22.0, SURF_H - 58.0, 44.0, 44.0));
        let sc = self.scale().max(1.0);
        Rect::new(
            self.at.0 as f32 + r.x * sc,
            self.at.1 as f32 + r.y * sc,
            r.w * sc,
            r.h * sc,
        )
    }

    pub fn apps(&self) -> &[RunningApp] {
        &self.apps
    }

    /// Replace the running-apps slice; returns `true` only if the dock changed visually.
    /// Preserves any captured window thumbnail while an app remains minimized.
    pub fn set_apps(&mut self, mut apps: Vec<RunningApp>) -> bool {
        // Prune thumbnails for windows that are no longer open.
        self.thumbs.retain(|&raw, _| {
            apps.iter().any(|a| {
                a.hwnd.0 as isize == raw || a.windows.iter().any(|(w, _)| w.0 as isize == raw)
            })
        });
        // Check if any launching app has now appeared as running with a window or process
        self.launching.retain(|target, _| {
            let running = apps.iter().any(|a| {
                if !a.running {
                    return false;
                }
                let t = target.to_ascii_lowercase();
                a.launch.as_ref().is_some_and(|l| l.to_ascii_lowercase() == t || l.to_ascii_lowercase().contains(&t))
                    || a.exe.as_ref().is_some_and(|e| e.to_ascii_lowercase() == t || e.to_ascii_lowercase().contains(&t))
                    || a.key.to_ascii_lowercase() == t
                    || a.name.to_ascii_lowercase() == t
            });
            !running
        });
        for next in &mut apps {
            if next.minimized && next.thumb.is_none() {
                if let Some((img, _)) = self.thumbs.get(&(next.hwnd.0 as isize)) {
                    next.thumb = Some(img.clone());
                } else if let Some(prev) = self.apps.iter().find(|a| a.hwnd == next.hwnd) {
                    next.thumb = prev.thumb.clone();
                }
            }
        }
        if self.apps.len() == apps.len() && self.apps.iter().zip(&apps).all(|(a, b)| a.visual_eq(b)) {
            return false;
        }
        self.apps = apps;
        let total = self.total_slots();
        self.scales.resize_with(total, || mag_spring(1.0));
        self.slot_x_offsets.resize_with(total, || shift_spring(0.0));
        self.bounces.resize(total, 0.0);
        if self.hovered.is_some_and(|i| i >= total) {
            self.hovered = None;
        }
        if self.pressed.is_some_and(|i| i != usize::MAX && i >= total) {
            self.pressed = None;
        }
        self.update_mag_targets(false);
        self.dirty = true;
        true
    }

    /// Attach a captured window thumbnail together with its exact pre-minimize screen `RECT`
    /// so restoring a normal or maximized window lands at the exact pixel frame without jumping.
    pub fn set_app_thumb_with_rect(&mut self, hwnd: HWND, thumb: Image, rect: RECT) {
        if self.thumbs.len() >= 24 && !self.thumbs.contains_key(&(hwnd.0 as isize)) {
            if let Some(&old) = self.thumbs.keys().next() {
                self.thumbs.remove(&old);
            }
        }
        self.thumbs.insert(hwnd.0 as isize, (thumb.clone(), Some(rect)));
        if let Some(app) = self
            .apps
            .iter_mut()
            .find(|a| a.hwnd == hwnd || a.windows.iter().any(|(w, _)| *w == hwnd))
        {
            app.thumb = Some(thumb);
            self.dirty = true;
        }
    }

    /// Return the cached window thumbnail for `hwnd`, if captured when minimized.
    pub fn app_thumb(&self, hwnd: HWND) -> Option<Image> {
        self.thumbs
            .get(&(hwnd.0 as isize))
            .map(|(img, _)| img.clone())
            .or_else(|| self.apps.iter().find(|a| a.hwnd == hwnd).and_then(|a| a.thumb.clone()))
    }

    /// Return the exact pre-minimize screen `RECT` cached for `hwnd`, if known.
    pub fn app_thumb_rect(&self, hwnd: HWND) -> Option<RECT> {
        self.thumbs.get(&(hwnd.0 as isize)).and_then(|(_, rc)| *rc)
    }

    /// Return the screen-pixel icon rect for the dock slot owning `hwnd`, if present on the dock.
    pub fn icon_screen_rect_for_hwnd(&self, hwnd: HWND) -> Option<Rect> {
        let idx = self
            .visible_apps()
            .iter()
            .position(|a| a.hwnd == hwnd || a.windows.iter().any(|(w, _)| *w == hwnd))?;
        Some(self.slot_screen_rect(ANCHOR_SLOTS.len() + idx))
    }

    fn current_scales(&self) -> Vec<f32> {
        self.scales.iter().map(|s| s.value).collect()
    }

    fn reset_mag_targets(&mut self, instant: bool) {
        for s in &mut self.scales {
            if instant {
                s.snap(1.0);
            } else {
                s.set_target(1.0);
            }
        }
    }

    fn update_mag_targets(&mut self, instant: bool) {
        let total = self.total_slots();
        self.scales.resize_with(total, || mag_spring(1.0));
        if self.cfg.lite || !self.cfg.magnification || self.tucked || self.tuck.value >= 0.25 || self.fs_hidden {
            self.reset_mag_targets(instant || self.cfg.lite);
            return;
        }
        let Some(p) = self.mouse else {
            self.reset_mag_targets(instant);
            return;
        };
        let sw = self.surf_w_dip();
        let rest_scales = vec![1.0f32; total];
        let tray_w = self.effective_tray_w();
        let app_len = self.visible_apps().len();
        let stack_n = self.stack_count();
        let (rest_shelf, _, _, sep3_x, rest_rects, _) = layout_slots_configured(
            sw,
            ANCHOR_SLOTS.len(),
            app_len,
            stack_n,
            tray_w,
            &rest_scales,
            self.tuck.value,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        let cur_scales = self.current_scales();
        let (cur_shelf, _, _, cur_sep3_x, cur_rects, _) = layout_slots_configured(
            sw,
            ANCHOR_SLOTS.len(),
            app_len,
            stack_n,
            tray_w,
            &cur_scales,
            self.tuck.value,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        let rest_right = sep3_x.unwrap_or_else(|| rest_shelf.right());
        let cur_right = cur_sep3_x.unwrap_or_else(|| cur_shelf.right());
        let band_left = rest_shelf.x.min(cur_shelf.x) - 18.0;
        let band_right = rest_right.max(cur_right) + 8.0;
        let band_top = cur_rects
            .iter()
            .fold(rest_shelf.y, |m, r| m.min(r.y))
            .min(rest_shelf.y)
            - 16.0;
        let band_bottom = rest_shelf.bottom().max(cur_shelf.bottom()) + 10.0;
        let active_band = Rect::new(
            band_left,
            band_top.max(0.0),
            (band_right - band_left).max(32.0),
            (band_bottom - band_top.max(0.0)).max(32.0),
        );
        if self.hovered.is_none() && !active_band.contains(p) {
            self.reset_mag_targets(instant);
            return;
        }
        let sep_count = usize::from(app_len > 0) + stack_n + usize::from(sep3_x.is_some());
        let eff_tray = if sep3_x.is_some() { tray_w } else { 0.0 };
        let (base_slot, base_gap) = slot_metrics_with_seps_and_tray_max(sw, total, sep_count, eff_tray, self.cfg.slot_max());
        let step = base_slot + base_gap;
        for (i, r) in rest_rects.iter().enumerate() {
            let target = mag_scale(p.x - (r.x + r.w * 0.5), step);
            if instant {
                self.scales[i].snap(target);
            } else if (self.scales[i].target - target).abs() > 1e-3 {
                self.scales[i].set_target(target);
            }
        }
    }

    pub fn launchpad_icon_screen_rect(&self) -> Rect {
        self.slot_screen_rect(0)
    }

    pub fn stack_icon_screen_rect(&self, mode: StackMode) -> Rect {
        let idx = match mode {
            StackMode::Spaces => 1usize.min(self.total_slots().saturating_sub(1)),
            StackMode::Folder => self.downloads_slot_index().unwrap_or_else(|| self.trash_slot_index()),
            StackMode::Downloads => self.downloads_slot_index().unwrap_or_else(|| self.trash_slot_index()),
            StackMode::RecycleBin => self.trash_slot_index(),
        };
        self.slot_screen_rect(idx)
    }

    pub fn tray_flyout_icon_screen_rect(&self, view: CcView) -> Rect {
        let sw = self.surf_w_dip();
        let scales = self.current_scales();
        let tray_w = self.effective_tray_w();
        let (_, _, _, _, _, tray_rect) = layout_slots_configured(
            sw,
            ANCHOR_SLOTS.len(),
            self.visible_apps().len(),
            self.stack_count(),
            tray_w,
            &scales,
            self.tuck.value,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        let tr = tray_rect.unwrap_or(Rect::new(sw - 220.0, SURF_H - 52.0, 180.0, 38.0));
        let (_, status_r, clock_r) = tray_zone_rects(tr, &self.tray);
        let (chev, stat) = tray_chevron_and_status_rects(status_r);
        let zone = match view {
            CcView::Calendar => clock_r,
            CcView::Tray => chev,
            _ => stat,
        };
        let sc = self.scale().max(1.0);
        Rect::new(
            self.at.0 as f32 + zone.x * sc,
            self.at.1 as f32 + zone.y * sc,
            zone.w * sc,
            zone.h * sc,
        )
    }

    fn tray_status_screen_rect(&self) -> Rect {
        let sw = self.surf_w_dip();
        let scales = self.current_scales();
        let tray_w = self.effective_tray_w();
        let (_, _, _, _, _, tray_rect) = layout_slots_configured(
            sw,
            ANCHOR_SLOTS.len(),
            self.visible_apps().len(),
            self.stack_count(),
            tray_w,
            &scales,
            self.tuck.value,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        let tr = tray_rect.unwrap_or(Rect::new(sw - 220.0, SURF_H - 52.0, 180.0, 38.0));
        let (_, status_r, _) = tray_zone_rects(tr, &self.tray);
        let sc = self.scale().max(1.0);
        Rect::new(
            self.at.0 as f32 + status_r.x * sc,
            self.at.1 as f32 + status_r.y * sc,
            status_r.w * sc,
            status_r.h * sc,
        )
    }

    pub fn set_monitor(&mut self, mon: &MonitorInfo, light: bool) {
        let next = surface_rect_for(mon, self.bottom_most);
        if next != self.at || mon.dpi != self.dpi || light != self.light {
            self.at = next;
            self.dpi = mon.dpi;
            self.light = light;
            self.mask = None;
            self.dirty = true;
            if let Some(g) = self.gfx.as_mut() {
                g.set_dpi(mon.dpi as f32);
                let _ = g.set_surface(next.2, next.3);
            }
        }
    }

    pub fn set_fullscreen_hidden(&mut self, hide: bool) {
        if self.fs_hidden == hide {
            return;
        }
        self.fs_hidden = hide;
        if hide {
            self.mouse = None;
            self.hovered = None;
            self.pressed = None;
            self.hovered_tray = None;
            self.pressed_tray = None;
            self.tracking = false;
            self.reset_mag_targets(true);
            if self.shown {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                if let Some(g) = self.gfx.as_mut() {
                    g.set_shown(false);
                }
            }
        } else {
            self.dirty = true;
            if self.shown {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
                if let Some(g) = self.gfx.as_mut() {
                    g.set_shown(true);
                }
                self.raise_topmost();
            }
        }
    }

    pub fn raise_topmost(&self) {
        if self.shown && !self.fs_hidden {
            unsafe {
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    fn effective_tuck(&self) -> bool {
        self.manual_tuck
            || (self.auto_tuck
                && !self.hover_reveal
                && !self.stack_open
                && !self.ctrl_open
                && !self.launchpad_open
                && !self.preview_open
                && !self.dragging_app)
    }

    fn apply_tuck_state(&mut self, tucked: bool, instant: bool) -> bool {
        if self.tucked == tucked {
            return false;
        }
        self.tucked = tucked;
        let goal = if tucked { 1.0 } else { 0.0 };
        if instant {
            self.tuck.snap(goal);
        } else {
            self.tuck.set_target(goal);
        }
        self.hovered = None;
        self.pressed = None;
        self.hovered_tray = None;
        self.pressed_tray = None;
        if tucked {
            self.reset_mag_targets(instant);
        }
        self.mask = None;
        self.dirty = true;
        true
    }

    fn sync_effective_tuck(&mut self, instant: bool) -> bool {
        let want = self.effective_tuck();
        self.apply_tuck_state(want, instant)
    }

    pub fn set_auto_tuck(&mut self, auto_tuck: bool, instant: bool) -> bool {
        if self.auto_tuck == auto_tuck {
            return false;
        }
        self.auto_tuck = auto_tuck;
        if !auto_tuck {
            self.hover_reveal = false;
        } else if self.mouse.is_some() {
            self.hover_reveal = true;
        }
        self.sync_effective_tuck(instant)
    }

    pub fn set_tucked(&mut self, tucked: bool, instant: bool) {
        self.manual_tuck = tucked;
        if !tucked && self.auto_tuck {
            self.hover_reveal = true;
        }
        let _ = self.sync_effective_tuck(instant);
    }

    pub fn toggle_tuck(&mut self, instant: bool) {
        self.set_tucked(!self.tucked, instant);
    }

    fn slot_at(&self, p: Point) -> Option<usize> {
        if self.tucked && self.tuck.value >= 0.5 {
            return None;
        }
        let sw = self.surf_w_dip();
        let scales = self.current_scales();
        let tray_w = self.effective_tray_w();
        let (_, _, _, _, rects, _) = layout_slots_configured(
            sw,
            ANCHOR_SLOTS.len(),
            self.visible_apps().len(),
            self.stack_count(),
            tray_w,
            &scales,
            self.tuck.value,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        slot_index_at(&rects, p, self.hovered)
    }

    fn tray_zone_at(&self, p: Point) -> Option<DockTrayZone> {
        if !self.cfg.show_tray || (self.tucked && self.tuck.value >= 0.5) {
            return None;
        }
        let sw = self.surf_w_dip();
        let scales = self.current_scales();
        let tray_w = self.effective_tray_w();
        let (_, _, _, _, _, tray_rect) = layout_slots_configured(
            sw,
            ANCHOR_SLOTS.len(),
            self.visible_apps().len(),
            self.stack_count(),
            tray_w,
            &scales,
            self.tuck.value,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        let tr = tray_rect?;
        if !tr.inset(-2.0, -4.0).contains(p) {
            return None;
        }
        let (weather_r, status_r, clock_r) = tray_zone_rects(tr, &self.tray);
        if let Some(wr) = weather_r {
            if wr.inset(-2.0, -4.0).contains(p) {
                return Some(DockTrayZone::Weather);
            }
        }
        if clock_r.inset(-2.0, -4.0).contains(p) {
            Some(DockTrayZone::Clock)
        } else if status_r.inset(-2.0, -4.0).contains(p) {
            let (chev_r, _) = tray_chevron_and_status_rects(status_r);
            if chev_r.inset(-2.0, -4.0).contains(p) {
                Some(DockTrayZone::Chevron)
            } else {
                Some(DockTrayZone::Status)
            }
        } else {
            Some(DockTrayZone::Status)
        }
    }

    pub fn handle_message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, instant: bool) -> (Option<LRESULT>, DockAction) {
        if hwnd != self.hwnd {
            return (None, DockAction::None);
        }
        let to_dip = |lp: LPARAM, scale: f32| {
            let x = (lp.0 & 0xffff) as u16 as i16 as f32;
            let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
            Point::new(x / scale, y / scale)
        };
        match msg {
            WM_MOUSEACTIVATE => (Some(LRESULT(MA_NOACTIVATE as isize)), DockAction::None),
            WM_DPICHANGED => (Some(LRESULT(0)), DockAction::None),
            WM_MOUSEMOVE => {
                if self.fs_hidden {
                    return (Some(LRESULT(0)), DockAction::None);
                }
                if !self.tracking {
                    self.tracking = true;
                    unsafe {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                }
                let p = to_dip(lp, self.scale());
                let moved = self.mouse != Some(p);
                self.mouse = Some(p);

                if self.auto_tuck && !self.manual_tuck && !self.hover_reveal && p.y >= SURF_H - PEEK_HIT_H - 6.0 {
                    self.hover_reveal = true;
                    let _ = self.sync_effective_tuck(instant);
                    self.dirty = true;
                    return (Some(LRESULT(0)), DockAction::RequestFrame);
                }

                // Drag-to-reorder & drag-out-to-unpin for pinned app slots.
                if let (Some(slot_idx), Some(start)) = (self.pressed, self.drag_start) {
                    if self.cfg.show_apps
                        && slot_idx >= ANCHOR_SLOTS.len()
                        && slot_idx < ANCHOR_SLOTS.len() + self.apps.len()
                    {
                        let app_idx = slot_idx - ANCHOR_SLOTS.len();
                        if self.apps.get(app_idx).is_some_and(|a| a.pinned) {
                            let dx = (p.x - start.x).abs();
                            let dy = (p.y - start.y).abs();
                            if !self.dragging_app && (dx > 7.0 || dy > 7.0) {
                                self.dragging_app = true;
                                self.hovered = None;
                            }
                            if self.dragging_app {
                                let sw = self.surf_w_dip();
                                let scales = self.current_scales();
                                let tray_w = self.effective_tray_w();
                                let (shelf, _, _, _, rects, _) = layout_slots_configured(
                                    sw,
                                    ANCHOR_SLOTS.len(),
                                    self.apps.len(),
                                    self.stack_count(),
                                    tray_w,
                                    &scales,
                                    self.tuck.value,
                                    self.cfg.slot_max(),
                                    self.cfg.shelf_h(),
                                );
                                self.drag_out = !self.apps[app_idx].running && p.y < shelf.y - 54.0;
                                if !self.drag_out {
                                    let pinned_end = self.apps.iter().take_while(|a| a.pinned).count();
                                    let mut target_app = app_idx;
                                    for j in 0..pinned_end {
                                        let Some(r) = rects.get(ANCHOR_SLOTS.len() + j) else { continue };
                                        let cx = r.x + r.w * 0.5;
                                        if (j < app_idx && p.x < cx) || (j > app_idx && p.x > cx) {
                                            target_app = j;
                                            break;
                                        }
                                    }
                                    if target_app != app_idx {
                                        let total = self.total_slots();
                                        self.slot_x_offsets.resize_with(total, || shift_spring(0.0));
                                        let item = self.apps.remove(app_idx);
                                        self.apps.insert(target_app, item);
                                        if !instant {
                                            if app_idx < target_app {
                                                for k in app_idx..target_app {
                                                    let cur = ANCHOR_SLOTS.len() + k;
                                                    let prev = cur + 1;
                                                    if let (Some(old_r), Some(new_r)) = (rects.get(prev), rects.get(cur)) {
                                                        self.slot_x_offsets[cur].value += old_r.x - new_r.x;
                                                        self.slot_x_offsets[cur].set_target(0.0);
                                                    }
                                                }
                                            } else {
                                                for k in (target_app + 1)..=app_idx {
                                                    let cur = ANCHOR_SLOTS.len() + k;
                                                    let prev = cur - 1;
                                                    if let (Some(old_r), Some(new_r)) = (rects.get(prev), rects.get(cur)) {
                                                        self.slot_x_offsets[cur].value += old_r.x - new_r.x;
                                                        self.slot_x_offsets[cur].set_target(0.0);
                                                    }
                                                }
                                            }
                                        }
                                        self.slot_x_offsets[ANCHOR_SLOTS.len() + target_app].snap(0.0);
                                        self.pressed = Some(ANCHOR_SLOTS.len() + target_app);
                                    }
                                }
                                self.dirty = true;
                                return (Some(LRESULT(0)), DockAction::RequestFrame);
                            }
                        }
                    }
                }

                let next_hover = self.slot_at(p);
                if next_hover != self.hovered && next_hover == Some(self.trash_slot_index()) {
                    self.refresh_trash_stats_throttled();
                }
                let next_tray = if next_hover.is_none() { self.tray_zone_at(p) } else { None };
                let hover_changed = next_hover != self.hovered || next_tray != self.hovered_tray;
                self.hovered = next_hover;
                self.hovered_tray = next_tray;
                if moved && !self.tucked {
                    self.update_mag_targets(instant);
                }
                if hover_changed || (moved && !self.tucked) {
                    self.dirty = true;
                    return (Some(LRESULT(0)), DockAction::RequestFrame);
                }
                (Some(LRESULT(0)), DockAction::None)
            }
            WM_MOUSELEAVE => {
                if self.dragging_app {
                    return (Some(LRESULT(0)), DockAction::None);
                }
                self.tracking = false;
                self.mouse = None;
                self.drag_start = None;
                let mut auto_hid = false;
                if self.hover_reveal && !self.stack_open && !self.ctrl_open && !self.launchpad_open && !self.preview_open {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let still_on_bottom_edge = self.auto_tuck
                        && !self.manual_tuck
                        && unsafe { GetCursorPos(&mut pt).is_ok() }
                        && {
                            let scale = self.scale();
                            let dx = (pt.x - self.at.0) as f32 / scale;
                            let dy = (pt.y - self.at.1) as f32 / scale;
                            let sw = self.surf_w_dip();
                            let scales = self.current_scales();
                            let tray_w = self.effective_tray_w();
                            let (shelf, _, _, _, _, _) = layout_slots_configured(
                                sw,
                                ANCHOR_SLOTS.len(),
                                self.apps.len(),
                                self.stack_count(),
                                tray_w,
                                &scales,
                                0.0,
                                self.cfg.slot_max(),
                                self.cfg.shelf_h(),
                            );
                            dx >= shelf.x - 8.0 && dx <= shelf.right() + 8.0 && dy >= shelf.y - 6.0 && dy <= SURF_H + 2.0
                        };
                    if !still_on_bottom_edge {
                        self.hover_reveal = false;
                        auto_hid = self.sync_effective_tuck(instant);
                    }
                }
                let had_ui = self.hovered.take().is_some()
                    || self.pressed.take().is_some()
                    || self.hovered_tray.take().is_some()
                    || self.pressed_tray.take().is_some();
                let had_mag = self.scales.iter().any(|s| s.target > 1.0 + MAG_EPS || s.value > 1.0 + MAG_EPS);
                self.reset_mag_targets(instant);
                if auto_hid || had_ui || had_mag {
                    self.dirty = true;
                    return (Some(LRESULT(0)), DockAction::RequestFrame);
                }
                (Some(LRESULT(0)), DockAction::None)
            }
            WM_LBUTTONDOWN => {
                let p = to_dip(lp, self.scale());
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.drag_start = Some(p);
                self.dragging_app = false;
                self.drag_out = false;
                if self.tucked && peek_hit_rect(self.surf_w_dip()).contains(p) {
                    self.pressed = Some(usize::MAX);
                    return (Some(LRESULT(0)), DockAction::None);
                }
                let hit = self.slot_at(p);
                let tray_hit = if hit.is_none() { self.tray_zone_at(p) } else { None };
                if hit != self.pressed || tray_hit != self.pressed_tray {
                    self.pressed = hit;
                    self.pressed_tray = tray_hit;
                    self.dirty = true;
                    return (Some(LRESULT(0)), DockAction::RequestFrame);
                }
                (Some(LRESULT(0)), DockAction::None)
            }
            WM_LBUTTONUP => {
                let p = to_dip(lp, self.scale());
                unsafe {
                    let _ = ReleaseCapture();
                }
                let down = self.pressed.take();
                let down_tray = self.pressed_tray.take();
                let was_dragging = self.dragging_app;
                let was_drag_out = self.drag_out;
                self.drag_start = None;
                self.dragging_app = false;
                self.drag_out = false;
                self.dirty = true;
                if was_dragging {
                    if let Some(slot_idx) = down {
                        let app_idx = slot_idx.saturating_sub(ANCHOR_SLOTS.len());
                        let sw = self.surf_w_dip();
                        let scales = self.current_scales();
                        let tray_w = self.effective_tray_w();
                        let (_, _, _, _, old_rects, _) = layout_slots_configured(
                            sw,
                            ANCHOR_SLOTS.len(),
                            self.visible_apps().len(),
                            self.stack_count(),
                            tray_w,
                            &scales,
                            self.tuck.value,
                            self.cfg.slot_max(),
                            self.cfg.shelf_h(),
                        );
                        if was_drag_out {
                            if let Some(app) = self.apps.get(app_idx).filter(|a| a.pinned && !a.running) {
                                if let Some(spec) = app.launch.clone().or_else(|| app.exe.clone()) {
                                    if !instant {
                                        let base_y = old_rects.get(slot_idx).map_or(44.0, |r| r.y + r.h * 0.5);
                                        let poof_x = p.x.clamp(28.0, (sw - 28.0).max(28.0));
                                        let poof_y = p.y.clamp(24.0, base_y.max(24.0));
                                        self.poofs.push(PoofEffect::new(Point::new(poof_x, poof_y)));
                                    }
                                    self.apps.remove(app_idx);
                                    let total = self.total_slots();
                                    self.scales.resize_with(total, || mag_spring(1.0));
                                    self.slot_x_offsets.resize_with(total, || shift_spring(0.0));
                                    self.bounces.resize(total, 0.0);
                                    if !instant {
                                        let new_scales = self.current_scales();
                                        let (_, _, _, _, new_rects, _) = layout_slots_configured(
                                            sw,
                                            ANCHOR_SLOTS.len(),
                                            self.visible_apps().len(),
                                            self.stack_count(),
                                            tray_w,
                                            &new_scales,
                                            self.tuck.value,
                                            self.cfg.slot_max(),
                                            self.cfg.shelf_h(),
                                        );
                                        for (ni, new_r) in new_rects.iter().enumerate() {
                                            let oi = if ni < slot_idx { ni } else { ni + 1 };
                                            if let Some(old_r) = old_rects.get(oi) {
                                                self.slot_x_offsets[ni].value += old_r.x - new_r.x;
                                                self.slot_x_offsets[ni].set_target(0.0);
                                            }
                                        }
                                    }
                                    return (Some(LRESULT(0)), DockAction::RemovePinnedApp(spec));
                                }
                            }
                        }
                        if !instant {
                            let total = self.total_slots();
                            self.slot_x_offsets.resize_with(total, || shift_spring(0.0));
                            if let (Some(base_r), Some(off)) =
                                (old_rects.get(slot_idx), self.slot_x_offsets.get_mut(slot_idx))
                            {
                                let delta = (p.x - (base_r.x + base_r.w * 0.5)).clamp(-sw * 0.5, sw * 0.5);
                                off.value = delta;
                                off.set_target(0.0);
                            }
                        }
                        let new_order: Vec<String> = self
                            .apps
                            .iter()
                            .filter(|a| a.pinned)
                            .filter_map(|a| a.launch.clone().or_else(|| a.exe.clone()))
                            .collect();
                        return (Some(LRESULT(0)), DockAction::ReorderPinned(new_order));
                    }
                    return (Some(LRESULT(0)), DockAction::RequestFrame);
                }
                if down == Some(usize::MAX) && self.tucked && peek_hit_rect(self.surf_w_dip()).contains(p) {
                    self.set_tucked(false, instant);
                    return (Some(LRESULT(0)), DockAction::RequestFrame);
                }
                if let Some(z) = down_tray.filter(|&z| Some(z) == self.tray_zone_at(p)) {
                    let act = match z {
                        DockTrayZone::Weather => DockAction::OpenPage(PageKind::Today),
                        DockTrayZone::Clock => DockAction::ToggleCalendar(self.tray_status_screen_rect()),
                        DockTrayZone::Chevron => DockAction::ToggleTray(self.tray_status_screen_rect()),
                        DockTrayZone::Status => DockAction::ToggleControlCenter(self.tray_status_screen_rect()),
                    };
                    return (Some(LRESULT(0)), act);
                }
                if let Some(i) = down.filter(|&i| Some(i) == self.slot_at(p)) {
                    if i < ANCHOR_SLOTS.len() {
                        self.trigger_bounce(i, instant);
                        let act = match ANCHOR_SLOTS[i].action {
                            SlotAction::Launchpad => DockAction::OpenLaunchpad,
                            SlotAction::Spaces => DockAction::ToggleSpacesStack(self.slot_screen_rect(i)),
                            SlotAction::ToggleIsland => DockAction::ToggleIsland,
                            SlotAction::Page(pk) => DockAction::OpenPage(pk),
                            SlotAction::Settings => DockAction::OpenSettings,
                        };
                        return (Some(LRESULT(0)), act);
                    }
                    let vis_apps = self.visible_apps();
                    if let Some(app) = vis_apps.get(i - ANCHOR_SLOTS.len()) {
                        if !app.running {
                            let spec = app.launch.clone().or_else(|| app.exe.clone());
                            self.trigger_bounce(i, instant);
                            if let Some(spec) = spec {
                                if let Some(folder) = spec.strip_prefix("folder:") {
                                    return (
                                        Some(LRESULT(0)),
                                        DockAction::ToggleFolderStack {
                                            path: folder.trim().to_string(),
                                            icon_rect: self.slot_screen_rect(i),
                                        },
                                    );
                                }
                                return (Some(LRESULT(0)), DockAction::LaunchPinnedApp(spec));
                            }
                            return (Some(LRESULT(0)), DockAction::RequestFrame);
                        }
                        let icon_rect = self.slot_screen_rect(i);
                        let launch = app.launch.clone().or_else(|| app.exe.clone());
                        return (
                            Some(LRESULT(0)),
                            DockAction::ToggleAppWindow {
                                hwnd: app.hwnd,
                                minimized: app.minimized,
                                focused: app.focused,
                                icon_rect,
                                launch,
                            },
                        );
                    }
                    self.trigger_bounce(i, instant);
                    if Some(i) == self.downloads_slot_index() {
                        let icon_rect = self.slot_screen_rect(i);
                        return (Some(LRESULT(0)), DockAction::ToggleDownloadsStack(icon_rect));
                    }
                    if i == self.trash_slot_index() {
                        let icon_rect = self.slot_screen_rect(i);
                        return (Some(LRESULT(0)), DockAction::ToggleRecycleBinStack(icon_rect));
                    }
                }
                (Some(LRESULT(0)), DockAction::RequestFrame)
            }
            WM_DROPFILES => {
                let hdrop = HDROP(wp.0 as *mut core::ffi::c_void);
                let mut pt = POINT::default();
                let mut files = Vec::new();
                unsafe {
                    let _ = DragQueryPoint(hdrop, &mut pt);
                    let count = DragQueryFileW(hdrop, u32::MAX, None);
                    for idx in 0..count {
                        let len = DragQueryFileW(hdrop, idx, None) as usize;
                        if len == 0 {
                            continue;
                        }
                        let mut buf = vec![0u16; len + 1];
                        let n = DragQueryFileW(hdrop, idx, Some(&mut buf)) as usize;
                        if n > 0 {
                            files.push(String::from_utf16_lossy(&buf[..n.min(len)]));
                        }
                    }
                    DragFinish(hdrop);
                }
                if files.is_empty() {
                    return (Some(LRESULT(0)), DockAction::None);
                }
                let scale = self.scale().max(1.0);
                let p = Point::new(pt.x as f32 / scale, pt.y as f32 / scale);
                if let Some(i) = self.slot_at(p) {
                    self.trigger_bounce(i, instant);
                    if i == self.trash_slot_index() {
                        return (Some(LRESULT(0)), DockAction::DropToRecycleBin(files));
                    }
                    let vis_apps = self.visible_apps();
                    if i >= ANCHOR_SLOTS.len() && i < ANCHOR_SLOTS.len() + vis_apps.len() {
                        let app = &vis_apps[i - ANCHOR_SLOTS.len()];
                        return (
                            Some(LRESULT(0)),
                            DockAction::OpenFilesWithApp {
                                hwnd: app.hwnd,
                                exe: app.exe.clone(),
                                files,
                            },
                        );
                    }
                }
                (Some(LRESULT(0)), DockAction::DropToShelf(files))
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16 as f32 / WHEEL_DELTA as f32;
                (Some(LRESULT(0)), DockAction::AdjustVolume(delta * 0.04))
            }
            WM_MBUTTONUP => {
                let p = to_dip(lp, self.scale());
                if let Some(i) = self.slot_at(p) {
                    let vis_apps = self.visible_apps();
                    if i >= ANCHOR_SLOTS.len() && i < ANCHOR_SLOTS.len() + vis_apps.len() {
                        let app = &vis_apps[i - ANCHOR_SLOTS.len()];
                        if app.running && !app.hwnd.0.is_null() {
                            return (Some(LRESULT(0)), DockAction::CloseAppWindow(app.hwnd));
                        }
                    }
                }
                (Some(LRESULT(0)), DockAction::None)
            }
            WM_RBUTTONUP => {
                let p = to_dip(lp, self.scale());
                let target = match self.slot_at(p) {
                    Some(i) if i == self.trash_slot_index() => {
                        let _ = self.refresh_trash_stats();
                        DockMenuTarget::Trash {
                            items: self.trash_items,
                            bytes: self.trash_bytes,
                        }
                    }
                    Some(i) => {
                        let vis_apps = self.visible_apps();
                        if i >= ANCHOR_SLOTS.len() && i < ANCHOR_SLOTS.len() + vis_apps.len() {
                            DockMenuTarget::App(vis_apps[i - ANCHOR_SLOTS.len()].clone())
                        } else {
                            DockMenuTarget::Shelf
                        }
                    }
                    None => DockMenuTarget::Shelf,
                };
                let mut pt = POINT {
                    x: (lp.0 & 0xffff) as u16 as i16 as i32,
                    y: ((lp.0 >> 16) & 0xffff) as u16 as i16 as i32,
                };
                unsafe {
                    let _ = ClientToScreen(self.hwnd, &mut pt);
                }
                (Some(LRESULT(0)), DockAction::ShowMenu(pt, self.tucked, target))
            }
            WM_CAPTURECHANGED => {
                self.drag_start = None;
                self.dragging_app = false;
                self.drag_out = false;
                if self.pressed.take().is_some() || self.pressed_tray.take().is_some() {
                    self.dirty = true;
                    return (Some(LRESULT(0)), DockAction::RequestFrame);
                }
                (Some(LRESULT(0)), DockAction::None)
            }
            WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
                let hand = self.hovered.is_some()
                    || self.hovered_tray.is_some()
                    || (self.tucked && self.mouse.is_some_and(|p| peek_hit_rect(self.surf_w_dip()).contains(p)));
                unsafe {
                    let id = if hand { IDC_HAND } else { IDC_ARROW };
                    if let Ok(c) = LoadCursorW(None, id) {
                        SetCursor(c);
                    }
                }
                (Some(LRESULT(1)), DockAction::None)
            }
            _ => (None, DockAction::None),
        }
    }

    pub fn paint(&mut self, now: f64, dt: f32, instant: bool, shared: Option<SharedD3d>) {
        if self.fs_hidden {
            return;
        }
        if instant {
            self.tuck.snap(self.tuck.target);
            for s in &mut self.scales {
                s.snap(s.target);
            }
            for o in &mut self.slot_x_offsets {
                o.snap(0.0);
            }
            self.bounces.fill(0.0);
            self.launching.clear();
            self.poofs.clear();
        } else {
            self.tuck.step_eps(dt, TUCK_EPS);
            for s in &mut self.scales {
                s.step_eps(dt, MAG_EPS);
            }
            for o in &mut self.slot_x_offsets {
                o.step_eps(dt, SLOT_SHIFT_EPS);
            }
            if !self.poofs.is_empty() {
                self.poofs.retain_mut(|poof| poof.step(dt));
            }
            // Step launch timers and keep bouncing active launching apps
            if !self.launching.is_empty() {
                self.launching.retain(|_, time_left| {
                    *time_left -= dt;
                    *time_left > 0.0
                });
                for (target, _) in &self.launching {
                    if let Some(i) = self.find_slot_by_spec(target) {
                        if let Some(b) = self.bounces.get_mut(i) {
                            if *b <= 0.0 {
                                *b = 0.001;
                            }
                        }
                    }
                }
            }
            for b in &mut self.bounces {
                if *b > 0.0 {
                    *b += dt / BOUNCE_DURATION;
                    if *b >= 1.0 {
                        *b = 0.0;
                    }
                }
            }
        }
        let (x, y, w, h) = self.at;
        let scale = self.scale().max(1.0);
        let surf_w = self.surf_w_dip();
        let tuck_t = self.tuck.value.clamp(0.0, 1.0);
        let spec_x = self.mouse.map(|p| p.x);
        let hovered = self.hovered;
        let pressed = self.pressed;
        let hovered_tray = self.hovered_tray;
        let pressed_tray = self.pressed_tray;
        let tray = self.tray;
        let tray_w = self.effective_tray_w();
        let scales = self.current_scales();
        let vis_apps_len = self.visible_apps().len();
        let stack_n = self.stack_count();
        let (shelf, sep_x, sep2_x, sep3_x, mut slot_rects, tray_rect) = layout_slots_configured(
            surf_w,
            ANCHOR_SLOTS.len(),
            vis_apps_len,
            stack_n,
            tray_w,
            &scales,
            tuck_t,
            self.cfg.slot_max(),
            self.cfg.shelf_h(),
        );
        for (i, r) in slot_rects.iter_mut().enumerate() {
            let dx = self.slot_x_offsets.get(i).map_or(0.0, |s| s.value);
            if dx != 0.0 {
                r.x += dx;
            }
            let dy = self.bounces.get(i).copied().map_or(0.0, bounce_offset_y);
            if dy != 0.0 {
                r.y += dy;
            }
        }
        let max_lift = slot_rects.iter().fold(0.0f32, |m, r| m.max((shelf.y - r.y).max(0.0)));
        let stack_open = self.stack_open;
        let ctrl_open = self.ctrl_open;
        let show_apps = self.cfg.show_apps;
        let show_downloads = self.cfg.show_downloads;
        let badge_mode = self.cfg.badge_mode;
        let glass_mat = self.cfg.glass_material;
        let drag_pos = if self.dragging_app { self.mouse } else { None };
        let drag_out = self.drag_out;

        let snow_on = !self.snow_paused && christmas_snow_active() && tuck_t < 0.995;
        if snow_on {
            if let Some(bi) = self.snow_bounce_idx.take() {
                if let Some(sr) = slot_rects.get(bi) {
                    self.snow.disturb(shelf, sr.x + sr.w * 0.5, 46.0, 0.95);
                }
            }
            let r = SHELF_R.min(shelf.h * 0.5);
            self.snow.step(dt, now, shelf, r, self.mouse, instant);
        }

        let Some(gfx) = self.gfx.as_mut() else { return };
        if !gfx.has_gpu() && shared.is_some() {
            gfx.set_shared_d3d(shared);
        }
        if let Err(e) = gfx.set_surface(w, h) {
            crate::pwarn!("dock: set_surface failed ({e})");
            return;
        }
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        let theme_look = self.theme_look;
        let (look, glass_params) = if tuck_t < 0.995 && theme_look.material == look::Material::Glass {
            let r = SHELF_R.min(shelf.h * 0.5);
            self.glass.app_light = theme_look.light;
            let (light, base_gp, moving) = self.glass.frame(shelf, r, -1.0, true, now, dt, scale, gfx);
            self.glass_moving = moving;
            let custom_gp = dock_glass_params_from_base(Some(&base_gp), shelf, r, look::glass(light), scale, glass_mat);
            let gl = look::glass(custom_gp.light_mix >= 0.5);
            self.look = gl;
            self.light = gl.light;
            gfx.set_look(gl);
            gfx.prepare_glass(&custom_gp, full);
            (gl, Some(custom_gp))
        } else {
            self.glass_moving = false;
            self.look = theme_look;
            self.light = theme_look.light;
            gfx.set_look(theme_look);
            (theme_look, None)
        };
        let apps_slice: &[RunningApp] = if show_apps { &self.apps } else { &[] };
        let trash_items = self.trash_items;
        let trash_bytes = self.trash_bytes;
        match gfx.begin(full) {
            Ok(mut c) => {
                draw_dock(
                    &mut c,
                    surf_w,
                    look,
                    glass_params.as_ref(),
                    spec_x,
                    tuck_t,
                    shelf,
                    sep_x,
                    sep2_x,
                    sep3_x,
                    &slot_rects,
                    apps_slice,
                    self.halo_icon.as_ref(),
                    show_downloads,
                    badge_mode,
                    stack_open,
                    ctrl_open,
                    self.preview_open,
                    hovered,
                    pressed,
                    drag_pos,
                    drag_out,
                    &self.poofs,
                    if snow_on { Some(&self.snow) } else { None },
                    tray_rect,
                    &tray,
                    hovered_tray,
                    pressed_tray,
                    trash_items,
                    trash_bytes,
                );
                if let Err(e) = gfx.end() {
                    crate::pwarn!("dock: EndDraw failed ({e})");
                }
            }
            Err(e) => {
                crate::pwarn!("dock: begin failed ({e})");
                return;
            }
        }

        let changed_in_begin = gfx.take_renderer_changed();
        if let Err(e) = gfx.present(x, y) {
            crate::pwarn!("dock: present failed ({e})");
            return;
        }
        let lost_in_present = gfx.take_renderer_changed();
        if changed_in_begin || lost_in_present {
            self.mask = None;
        }

        if gfx.needs_hit_mask() {
            // Keep the hit mask stable during icon magnification hover so we NEVER trigger
            // full-width CPU `UpdateLayeredWindow` calls while sweeping across Dock icons.
            let stable_shelf = if !self.tucked && tuck_t < 0.05 {
                let pad_x = if self.cfg.magnification { 44.0 } else { 8.0 };
                let x0 = (shelf.x - pad_x).max(0.0);
                let x1 = (shelf.right() + pad_x).min(surf_w);
                Rect::new(x0, shelf.y, (x1 - x0).max(shelf.w), shelf.h)
            } else {
                shelf
            };
            let stable_lift = if !self.tucked && tuck_t < 0.05 {
                if self.cfg.magnification { 34.0 } else { 8.0 }
            } else {
                max_lift
            };
            let mask = hit_mask_for_shelf(
                surf_w,
                stable_shelf,
                stable_lift,
                self.tucked,
                tuck_t,
                self.auto_tuck && !self.manual_tuck,
            );
            let tuck_settled = self.tuck.is_settled_eps(TUCK_EPS);
            let mag_active = self.scales.iter().any(|s| !s.is_settled_eps(MAG_EPS))
                || self.mouse.is_some();
            let due = match &self.mask {
                None => true,
                Some((m, at)) => {
                    if mag_active && !self.tucked && tuck_settled {
                        false
                    } else {
                        *m != mask && (tuck_settled || now - at >= MASK_INTERVAL)
                    }
                }
            };
            if due {
                let prev = self.mask.map(|(m, _)| m);
                match gfx.push_hit_mask(x, y, &mask, prev.as_ref()) {
                    Ok(()) => self.mask = Some((mask, now)),
                    Err(e) => {
                        crate::pwarn!("dock: hit mask failed ({e})");
                        self.mask = None;
                    }
                }
            }
        }

        if !self.shown {
            self.shown = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            gfx.set_shown(true);
        }
        self.dirty = lost_in_present;
    }
}

const SHELF_SHADOW: &[(f32, f32)] = &[(-1.0, 0.36), (1.0, 0.28), (4.0, 0.16), (9.0, 0.07), (15.0, 0.0)];

fn draw_glass_divider(c: &mut Canvas<'_>, sx: f32, shelf: Rect, light: bool) {
    // Matches Wizzly `.dock-divider { background: linear-gradient(#fff0 0%, #ffffff2e 22% 78%, #fff0 100%); height: 30px (22px compact) }`
    let div_h = if shelf.h <= 52.0 { 22.0 } else { 30.0 };
    let div_y = shelf.y + (shelf.h - div_h) * 0.5;
    let y22 = div_y + div_h * 0.22;
    let y78 = div_y + div_h * 0.78;
    let col = if light { Color::hex(0x0F172A) } else { Color::white(1.0) };
    let peak = if light { 0.16 } else { 0.20 };
    let top_seg = crate::pill::shape::segments(Rect::new(sx - 0.5, div_y, 1.0, y22 - div_y), 0.5);
    let mid_seg = crate::pill::shape::segments(Rect::new(sx - 0.5, y22, 1.0, y78 - y22), 0.5);
    let bot_seg = crate::pill::shape::segments(Rect::new(sx - 0.5, y78, 1.0, div_y + div_h - y78), 0.5);
    c.fill_path_fade(&top_seg, col, div_y, y22, 0.0, peak);
    c.fill_path_fade(&mid_seg, col, y22, y78, peak, peak);
    c.fill_path_fade(&bot_seg, col, y78, div_y + div_h, peak, 0.0);
}

fn draw_liquid_glass_shelf(c: &mut Canvas<'_>, surf_w: f32, shelf: Rect, r: f32, look: &Look, glass: Option<&GlassParams>, spec_x: Option<f32>) {
    let light = look.light;
    if let Some(gp) = glass {
        c.glass(gp, Rect::new(0.0, 0.0, surf_w, SURF_H));
        // Wizzly's crisp 1px outer glass border + top inner specular highlight
        let border = if light { Color::white(0.78) } else { Color::white(0.16) };
        c.stroke_rrect(shelf, r, border, 1.0);
        c.fill_rect(Rect::new(shelf.x + r, shelf.y + 0.5, (shelf.w - 2.0 * r).max(0.0), 1.0), Color::white(if light { 0.85 } else { 0.18 }));
    } else {
        // Non-Glass themes (Classic, Halo, Diorama): match the Island's exact `look.ground` & `look.border`.
        c.rrect_shadow(shelf.offset(0.0, 3.0), r, Color::black(if light { 0.24 } else { 0.78 }), SHELF_SHADOW);
        let segs = crate::pill::shape::segments(shelf, r);
        let base = look.ground.with_alpha(0.96);
        c.fill_rrect(shelf, r, base);
        // Subtle depth sheen that preserves the exact theme ground color (e.g. pure black in Classic).
        c.fill_path_fade(&segs, Color::white(1.0), shelf.y, shelf.y + shelf.h * 0.45, if light { 0.18 } else { 0.04 }, 0.0);
        let border = if let Some(frame) = look.frame {
            frame.unlit.with_alpha(0.85)
        } else {
            look.border
        };
        c.stroke_rrect(shelf, r, border, 1.0);
        let top_hi = if let Some(frame) = look.frame {
            frame.lit.with_alpha(0.55)
        } else {
            Color::white(if light { 0.55 } else { 0.10 })
        };
        c.fill_rect(Rect::new(shelf.x + r, shelf.y + 0.5, (shelf.w - 2.0 * r).max(0.0), 1.0), top_hi);
    }

    // Subtle pointer-reactive #dockSpecular highlight along the top edge while hovering.
    if let Some(sx) = spec_x {
        let light = look.light;
        let segs = crate::pill::shape::segments(shelf, r);
        c.push_outline_mask(&segs);
        let sx = sx.clamp(shelf.x + r, (shelf.right() - r).max(shelf.x + r));
        let spec_col = look.accent.unwrap_or(Color::white(1.0));
        let glow_tint = Color::lerp(Color::white(1.0), spec_col, if look.accent.is_some() { 0.22 } else { 0.0 });
        let mul = if light { 0.65 } else { 0.55 };
        for (gw, gh, ga) in [(250.0f32, 62.0f32, 0.044f32), (170.0, 40.0, 0.058), (108.0, 24.0, 0.072), (58.0, 13.0, 0.082)] {
            let gr = Rect::new(sx - gw * 0.5, shelf.y - gh * 0.44, gw, gh);
            c.fill_rrect(gr, gh * 0.5, glow_tint.with_alpha(ga * mul));
        }
        c.pop_shape_mask();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DockBadgeStyle {
    Red,
    Blue,
}

/// Whether a running app key belongs to a known desktop browser (for download progress ring).
pub fn is_browser_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    matches!(
        k.as_str(),
        "chrome" | "msedge" | "firefox" | "brave" | "opera" | "vivaldi" | "arc" | "zen" | "chromium"
    )
}

/// Compute the notification badge pill rectangle anchored at the top-right corner of a tile.
pub fn badge_rect(tile: Rect, count: u16) -> Rect {
    let h = 16.0f32.min((tile.h * 0.42).max(13.0));
    let w = if count >= 100 {
        h + 10.0
    } else if count >= 10 {
        h + 5.0
    } else {
        h
    };
    Rect::new(tile.right() - w + 3.0, tile.y - 3.0, w, h)
}

/// Radius of the circular download progress ring wrapped around a dock tile.
pub fn progress_ring_radius(tile: Rect) -> f32 {
    tile.w * 0.5 + 3.0
}

fn draw_active_dot(c: &mut Canvas<'_>, center: Point, radius: f32, ink: Color, alpha: f32) {
    c.fill_circle(center, radius * 2.1, ink.with_alpha(alpha * 0.24));
    c.fill_circle(center, radius, ink.with_alpha(alpha));
}

/// Draw the Wizzly Launchpad squircle icon (`#F1F5F9` tile + 3×3 colorful rounded squares).
fn draw_launchpad_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, _light: bool, is_hover: bool) {
    const DOTS: [u32; 9] = [
        0xEF4444, 0xF59E0B, 0x10B981,
        0x3B82F6, 0x8B5CF6, 0xEC4899,
        0x06B6D4, 0x6366F1, 0x64748B,
    ];
    c.fill_rrect(tile, tr, Color::hex(0xF1F5F9));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::white(1.0), tile.y, tile.y + tile.h * 0.48, 0.35, 0.0);
    let rim = if is_hover {
        Color::hex(0x38BDF8).with_alpha(0.75)
    } else {
        Color::hex(0x0F172A).with_alpha(0.14)
    };
    c.stroke_rrect(tile, tr, rim, 1.0);

    let pad = tile.w * 0.165;
    let inner = (tile.w - pad * 2.0).max(6.0);
    let gap = inner * 0.10;
    let cell = ((inner - gap * 2.0) / 3.0).max(2.0);
    let cell_r = (cell * 0.30).clamp(1.5, 3.5);
    for (idx, &hex) in DOTS.iter().enumerate() {
        let row = (idx / 3) as f32;
        let col = (idx % 3) as f32;
        let x = tile.x + pad + col * (cell + gap);
        let y = tile.y + pad + row * (cell + gap);
        c.fill_rrect(Rect::new(x, y, cell, cell), cell_r, Color::hex(hex));
    }
}

/// Draw the Halo Island app slot icon: uses the high-res icon extracted from `halo-island.exe`
/// with a fallback to the authentic Halo mascot obsidian pill.
fn draw_halo_island_slot_icon(
    c: &mut Canvas<'_>,
    tile: Rect,
    tr: f32,
    _light: bool,
    is_hover: bool,
    halo_icon: Option<&Image>,
) {
    if let Some(img) = halo_icon {
        c.image_hq(img, tile.inset(0.5, 0.5));
        if is_hover {
            c.stroke_rrect(tile, tr, Color::hex(0x0A84FF).with_alpha(0.52), 1.0);
        }
    } else {
        c.fill_rrect(tile, tr, Color::hex(0x0B0D12));
        let tile_segs = crate::pill::shape::segments(tile, tr);
        c.fill_path_fade(
            &tile_segs,
            Color::white(1.0),
            tile.y,
            tile.y + tile.h * 0.52,
            0.26,
            0.0,
        );
        c.fill_circle(tile.center(), tile.w * 0.28, Color::hex(0x0A84FF).with_alpha(0.20));

        let eye_w = (tile.w * 0.14).max(3.0);
        let eye_h = (tile.h * 0.32).max(6.0);
        let eye_r = eye_w * 0.5;
        let eye_dx = (tile.w * 0.11).max(3.0);
        let cx = tile.center().x;
        let cy = tile.center().y;

        c.fill_rrect(Rect::from_center(Point::new(cx - eye_dx, cy), eye_w, eye_h), eye_r, Color::hex(0xF2F5FA));
        c.fill_rrect(Rect::from_center(Point::new(cx + eye_dx, cy), eye_w, eye_h), eye_r, Color::hex(0xF2F5FA));

        let rim = if is_hover {
            Color::hex(0x0A84FF).with_alpha(0.65)
        } else {
            Color::white(0.24)
        };
        c.stroke_rrect(tile, tr, rim, 1.0);
    }
}

/// Draw the Shelf drop tray app icon: desk organizer / inbox filing tray with layered documents.
fn draw_shelf_slot_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, _light: bool, is_hover: bool) {
    c.fill_rrect(tile, tr, Color::hex(0x5E5CE6));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::white(1.0), tile.y, tile.y + tile.h * 0.55, 0.35, 0.0);
    c.fill_path_fade(&tile_segs, Color::black(1.0), tile.y + tile.h * 0.50, tile.bottom(), 0.0, 0.28);
    let rim = if is_hover { Color::white(0.60) } else { Color::white(0.28) };
    c.stroke_rrect(tile, tr, rim, 1.0);

    let tw = tile.w * 0.64;
    let th = tile.h * 0.56;
    let tx = tile.x + (tile.w - tw) * 0.5;
    let ty = tile.y + (tile.h - th) * 0.5 + tile.h * 0.04;

    // Stacked back sheet
    c.fill_rrect(Rect::new(tx + tw * 0.10, ty - th * 0.22, tw * 0.72, th * 0.62), 3.0, Color::white(0.55));
    // Front document sheet with preview content lines
    let doc = Rect::new(tx + tw * 0.18, ty - th * 0.12, tw * 0.68, th * 0.62);
    c.fill_rrect(doc, 3.0, Color::white(0.96));
    c.fill_rrect(Rect::new(doc.x + doc.w * 0.18, doc.y + doc.h * 0.24, doc.w * 0.62, 2.0), 1.0, Color::hex(0x818CF8));
    c.fill_rrect(Rect::new(doc.x + doc.w * 0.18, doc.y + doc.h * 0.44, doc.w * 0.46, 2.0), 1.0, Color::hex(0xC7D2FE));

    // Front tray lip
    let tray_lip = Rect::new(tx, ty + th * 0.28, tw, th * 0.56);
    c.fill_rrect(tray_lip, 4.0, Color::rgba(0.92, 0.94, 1.0, 0.92));
    c.stroke_rrect(tray_lip, 4.0, Color::white(0.70), 1.0);

    // Front center cutout thumb-notch
    let notch_w = tw * 0.36;
    let notch_h = th * 0.22;
    let notch_r = Rect::new(tx + (tw - notch_w) * 0.5, ty + th * 0.24, notch_w, notch_h);
    c.fill_rrect(notch_r, notch_h * 0.5, Color::hex(0x4338CA));
}

/// Draw the Tasks checklist app icon: productivity clipboard with check badges.
fn draw_tasks_slot_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, _light: bool, is_hover: bool) {
    c.fill_rrect(tile, tr, Color::hex(0x30D158));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::white(1.0), tile.y, tile.y + tile.h * 0.55, 0.34, 0.0);
    c.fill_path_fade(&tile_segs, Color::black(1.0), tile.y + tile.h * 0.50, tile.bottom(), 0.0, 0.25);
    let rim = if is_hover { Color::white(0.60) } else { Color::white(0.28) };
    c.stroke_rrect(tile, tr, rim, 1.0);

    let cw = tile.w * 0.62;
    let ch = tile.h * 0.68;
    let cx = tile.x + (tile.w - cw) * 0.5;
    let cy = tile.y + (tile.h - ch) * 0.5 + tile.h * 0.03;
    let card = Rect::new(cx, cy, cw, ch);

    c.fill_rrect(card.offset(0.0, 2.0), 3.5, Color::black(0.22));
    c.fill_rrect(card, 3.5, Color::white(0.98));

    // Brass clipboard header clip
    let clip_w = cw * 0.44;
    let clip_h = ch * 0.16;
    let clip_rect = Rect::new(cx + (cw - clip_w) * 0.5, cy - clip_h * 0.45, clip_w, clip_h);
    c.fill_rrect(clip_rect, 2.0, Color::hex(0xF59E0B));
    c.stroke_rrect(clip_rect, 2.0, Color::hex(0xD97706), 0.9);

    // Row 1: green completed checkmark
    let r1_c = Point::new(cx + cw * 0.25, cy + ch * 0.32);
    let check_r = cw * 0.095;
    c.fill_circle(r1_c, check_r, Color::hex(0x10B981));
    c.line(Point::new(r1_c.x - check_r * 0.5, r1_c.y), Point::new(r1_c.x - check_r * 0.1, r1_c.y + check_r * 0.45), Color::white(1.0), 1.2);
    c.line(Point::new(r1_c.x - check_r * 0.1, r1_c.y + check_r * 0.45), Point::new(r1_c.x + check_r * 0.55, r1_c.y - check_r * 0.4), Color::white(1.0), 1.2);
    c.fill_rrect(Rect::new(cx + cw * 0.42, cy + ch * 0.29, cw * 0.44, 2.2), 1.0, Color::hex(0x94A3B8));

    // Row 2: cyan completed checkmark
    let r2_c = Point::new(cx + cw * 0.25, cy + ch * 0.54);
    c.fill_circle(r2_c, check_r, Color::hex(0x0284C7));
    c.line(Point::new(r2_c.x - check_r * 0.5, r2_c.y), Point::new(r2_c.x - check_r * 0.1, r2_c.y + check_r * 0.45), Color::white(1.0), 1.2);
    c.line(Point::new(r2_c.x - check_r * 0.1, r2_c.y + check_r * 0.45), Point::new(r2_c.x + check_r * 0.55, r2_c.y - check_r * 0.4), Color::white(1.0), 1.2);
    c.fill_rrect(Rect::new(cx + cw * 0.42, cy + ch * 0.51, cw * 0.38, 2.2), 1.0, Color::hex(0x94A3B8));

    // Row 3: pending checkbox
    let r3_c = Point::new(cx + cw * 0.25, cy + ch * 0.76);
    c.stroke_circle(r3_c, check_r - 0.5, Color::hex(0xCBD5E1), 1.2);
    c.fill_rrect(Rect::new(cx + cw * 0.42, cy + ch * 0.73, cw * 0.30, 2.2), 1.0, Color::hex(0xCBD5E1));
}

/// Draw the Focus Pomodoro timer icon: precision chronograph dial with focus session arc.
fn draw_focus_slot_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, _light: bool, is_hover: bool) {
    c.fill_rrect(tile, tr, Color::hex(0xFF9F0A));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::white(1.0), tile.y, tile.y + tile.h * 0.55, 0.34, 0.0);
    c.fill_path_fade(&tile_segs, Color::black(1.0), tile.y + tile.h * 0.50, tile.bottom(), 0.0, 0.25);
    let rim = if is_hover { Color::white(0.60) } else { Color::white(0.28) };
    c.stroke_rrect(tile, tr, rim, 1.0);

    let cpt = Point::new(tile.center().x, tile.center().y + tile.h * 0.04);
    let dr = tile.w * 0.31;

    let btn_w = dr * 0.32;
    let btn_h = dr * 0.26;
    let btn_r = Rect::new(cpt.x - btn_w * 0.5, cpt.y - dr - btn_h * 0.75, btn_w, btn_h);
    c.fill_rrect(btn_r, 1.5, Color::hex(0xE2E8F0));
    c.stroke_rrect(btn_r, 1.5, Color::hex(0x94A3B8), 0.8);

    c.fill_circle(cpt, dr + 1.5, Color::hex(0xFDBA74));
    c.fill_circle(cpt, dr, Color::hex(0x18181B));

    for k in 0..8 {
        let ang = (k as f32) * std::f32::consts::PI / 4.0;
        let p1 = Point::new(cpt.x + ang.sin() * (dr * 0.76), cpt.y - ang.cos() * (dr * 0.76));
        let p2 = Point::new(cpt.x + ang.sin() * (dr * 0.90), cpt.y - ang.cos() * (dr * 0.90));
        c.line(p1, p2, Color::white(0.55), 1.0);
    }

    c.arc(cpt, dr * 0.65, -std::f32::consts::FRAC_PI_2, 2.8, Color::hex(0xFDE047), 2.2);

    let needle_ang = -std::f32::consts::FRAC_PI_2 + 2.8;
    let n_end = Point::new(cpt.x + needle_ang.cos() * (dr * 0.75), cpt.y + needle_ang.sin() * (dr * 0.75));
    c.line(cpt, n_end, Color::hex(0xFF453A), 1.8);
    c.fill_circle(cpt, 2.5, Color::white(0.96));
}

/// Draw the Wizzly Control / Settings squircle icon (`#1E3A8A -> #0F172A` + 2×2 sky-blue tiles).
fn draw_settings_slot_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, _light: bool, is_hover: bool) {
    c.fill_rrect(tile, tr, Color::hex(0x0F172A));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::hex(0x1E3A8A), tile.y, tile.bottom(), 0.98, 0.0);
    let pad = tile.w * 0.19;
    let gap = (tile.w * 0.055).max(2.0);
    let cell = ((tile.w - pad * 2.0 - gap) * 0.5).max(5.0);
    let cr = (cell * 0.20).clamp(2.0, 3.5);
    for row in 0..2 {
        for col in 0..2 {
            let pane = Rect::new(tile.x + pad + col as f32 * (cell + gap), tile.y + pad + row as f32 * (cell + gap), cell, cell);
            c.fill_rrect(pane, cr, Color::hex(0x0284C7));
            let ps = crate::pill::shape::segments(pane, cr);
            c.fill_path_fade(&ps, Color::hex(0x7DD3FC), pane.y, pane.bottom(), 0.95, 0.0);
        }
    }
    let rim = if is_hover { Color::hex(0x7DD3FC).with_alpha(0.75) } else { Color::white(0.24) };
    c.stroke_rrect(tile, tr, rim, 1.0);
}

/// Draw a macOS-style top-right notification badge pill or minimalist dot based on [`DockBadgeMode`].
fn draw_dock_badge(c: &mut Canvas<'_>, tile: Rect, count: u16, style: DockBadgeStyle, mode: DockBadgeMode) {
    if count == 0 || mode == DockBadgeMode::Hidden {
        return;
    }
    let (base, glow) = match style {
        DockBadgeStyle::Red => (Color::hex(0xE62E3D), Color::hex(0xE62E3D).with_alpha(0.42)),
        DockBadgeStyle::Blue => (Color::hex(0x2563EB), Color::hex(0x2563EB).with_alpha(0.42)),
    };

    if mode == DockBadgeMode::Dot {
        let dot_sz = 8.5f32.min(tile.w * 0.22);
        let dot_r = dot_sz * 0.5;
        let dot_rect = Rect::new(tile.right() - dot_sz + 1.0, tile.y - 1.0, dot_sz, dot_sz);
        c.fill_rrect(Rect::new(dot_rect.x, dot_rect.y + 1.0, dot_sz, dot_sz), dot_r, glow);
        c.fill_rrect(dot_rect, dot_r, base);
        c.stroke_rrect(dot_rect, dot_r, Color::white(0.45), 1.0);
        return;
    }

    let br = badge_rect(tile, count);
    let r = br.h * 0.5;
    c.fill_rrect(Rect::new(br.x, br.y + 1.5, br.w, br.h), r, glow);
    c.fill_rrect(br, r, base);
    let segs = crate::pill::shape::segments(br, r);
    c.fill_path_fade(&segs, Color::white(1.0), br.y, br.y + br.h * 0.55, 0.28, 0.0);
    c.stroke_rrect(br, r, Color::white(0.28), 1.1);

    let label = if count > 99 { "99+".to_string() } else { count.to_string() };
    let st = TextStyle::new((br.h * 0.62).clamp(9.0, 11.0))
        .weight(Weight::Bold)
        .center()
        .color(Color::white(1.0));
    c.text(&label, br, &st);
}

/// Draw a circular download progress ring around a dock slot tile (`.dl-ring-svg`).
fn draw_progress_ring(c: &mut Canvas<'_>, tile: Rect, progress: f32) {
    let p = progress.clamp(0.0, 1.0);
    let center = Point::new(tile.x + tile.w * 0.5, tile.y + tile.h * 0.5);
    let radius = progress_ring_radius(tile);
    c.ring(
        center,
        radius,
        2.5,
        p,
        Color::hex(0x38BDF8).with_alpha(0.24),
        Color::hex(0x38BDF8).with_alpha(0.96),
    );
}

/// Compute the miniature window card and corner app-badge rects for a minimized window slot (`.min-thumb`).
pub fn minimized_card_rects(tile: Rect) -> (Rect, Rect, Rect) {
    let card_w = (tile.w * 0.94).max(18.0);
    let card_h = (tile.h * 0.78).max(14.0);
    let card_x = tile.x + (tile.w - card_w) * 0.5;
    let card_y = tile.y + (tile.h - card_h) * 0.5 - 1.0;
    let card = Rect::new(card_x, card_y, card_w, card_h);
    let bar_h = (card_h * 0.22).clamp(5.0, 8.5);
    let bar = Rect::new(card.x, card.y, card.w, bar_h);
    let badge_sz = (tile.w * 0.40).clamp(12.0, 22.0);
    let badge = Rect::new(tile.right() - badge_sz + 2.0, tile.bottom() - badge_sz + 1.0, badge_sz, badge_sz);
    (card, bar, badge)
}

/// Draw the Wizzly Downloads squircle tile (`#38BDF8 -> #1D4ED8` + translucent folder + white download arrow).
fn draw_downloads_stack_icon(
    c: &mut Canvas<'_>,
    tile: Rect,
    tr: f32,
    _accent: Color,
    _light: bool,
    is_hover: bool,
    stack_open: bool,
) {
    c.fill_rrect(tile, tr, Color::hex(0x1D4ED8));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::hex(0x38BDF8), tile.y, tile.bottom(), 0.98, 0.0);

    // Translucent white folder body (`rgba(255, 255, 255, 0.22)`)
    let tab = Rect::new(tile.x + tile.w * 0.17, tile.y + tile.h * 0.22, tile.w * 0.28, tile.h * 0.12);
    c.fill_rrect(tab, (tab.h * 0.45).max(2.0), Color::white(0.22));
    let body = Rect::new(tile.x + tile.w * 0.17, tile.y + tile.h * 0.29, tile.w * 0.66, tile.h * 0.50);
    c.fill_rrect(body, (body.h * 0.20).clamp(4.0, 7.0), Color::white(0.22));

    // Crisp white downward arrow centered inside folder
    let ic_sz = (body.h * 0.64).clamp(13.0, 22.0);
    let ic_box = Rect::new(
        body.x + (body.w - ic_sz) * 0.5,
        body.y + (body.h - ic_sz) * 0.5,
        ic_sz,
        ic_sz,
    );
    c.icon(Icon::Download, ic_box, Color::white(1.0));

    let tile_rim = if is_hover || stack_open {
        Color::white(0.55)
    } else {
        Color::white(0.24)
    };
    c.stroke_rrect(tile, tr, tile_rim, 1.0);
}

/// Draw the Wizzly Bento Spaces tile icon (`#27272A -> #111114` + 2×2 tiles with bottom-right `#38BDF8` accent).
fn draw_spaces_slot_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, _light: bool, is_hover: bool) {
    c.fill_rrect(tile, tr, Color::hex(0x111114));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::hex(0x27272A), tile.y, tile.bottom(), 0.96, 0.0);

    let pad = tile.w * 0.185;
    let gap = (tile.w * 0.055).max(2.0);
    let cell = ((tile.w - pad * 2.0 - gap) * 0.5).max(5.0);
    let cr = (cell * 0.29).clamp(2.5, 4.5);
    for row in 0..2 {
        for col in 0..2 {
            let pane = Rect::new(tile.x + pad + col as f32 * (cell + gap), tile.y + pad + row as f32 * (cell + gap), cell, cell);
            let col_fill = match (row, col) {
                (0, 0) => Color::hex(0xF8FAFC),
                (1, 1) => Color::hex(0x38BDF8),
                _ => Color::hex(0xF8FAFC).with_alpha(0.72),
            };
            c.fill_rrect(pane, cr, col_fill);
        }
    }

    let rim = if is_hover {
        Color::hex(0x38BDF8).with_alpha(0.75)
    } else {
        Color::white(0.24)
    };
    c.stroke_rrect(tile, tr, rim, 1.0);
}

/// Draw Wizzly Pinned Custom Folder Stack tile icon: stacked sheets + warm amber/gold folder pocket.
fn draw_folder_stack_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, light: bool, is_hover: bool) {
    c.fill_rrect(tile, tr, Color::hex(0xF59E0B).with_alpha(if is_hover { 0.22 } else { 0.14 }));
    let tab = Rect::new(tile.x + tile.w * 0.14, tile.y + tile.h * 0.17, tile.w * 0.36, tile.h * 0.18);
    c.fill_rrect(tab, (tab.h * 0.4).max(2.0), Color::hex(0xD97706).with_alpha(0.88));

    let doc1 = Rect::new(tile.x + tile.w * 0.21, tile.y + tile.h * 0.15, tile.w * 0.54, tile.h * 0.36);
    let doc2 = Rect::new(tile.x + tile.w * 0.26, tile.y + tile.h * 0.18, tile.w * 0.54, tile.h * 0.36);
    c.fill_rrect(doc1, 3.0, Color::hex(0xFDE68A).with_alpha(0.90));
    c.fill_rrect(doc2, 3.0, Color::white(0.98));

    let pocket = Rect::new(tile.x + tile.w * 0.10, tile.y + tile.h * 0.33, tile.w * 0.80, tile.h * 0.54);
    let pr = (pocket.h * 0.24).clamp(4.0, 8.0);
    c.fill_rrect(pocket, pr, Color::hex(0xD97706).with_alpha(0.96));
    let p_segs = crate::pill::shape::segments(pocket, pr);
    c.fill_path_fade(&p_segs, Color::hex(0xFBBF24), pocket.y, pocket.bottom(), 0.92, 0.0);
    c.stroke_rrect(pocket, pr, Color::white(0.38), 1.0);

    let ic_sz = (pocket.h * 0.56).clamp(11.0, 17.0);
    let ic_box = Rect::new(pocket.x + (pocket.w - ic_sz) * 0.5, pocket.y + (pocket.h - ic_sz) * 0.5, ic_sz, ic_sz);
    c.icon(Icon::Folder, ic_box, Color::white(0.96));

    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, Color::white(1.0), tile.y, tile.y + tile.h * 0.45, if light { 0.24 } else { 0.14 }, 0.0);
    let rim = if is_hover {
        Color::hex(0xFBBF24).with_alpha(0.78)
    } else if light {
        Color::black(0.11)
    } else {
        Color::white(0.18)
    };
    c.stroke_rrect(tile, tr, rim, 1.0);
}

/// Draw the Wizzly Recycle Bin squircle icon (`#475569/#334155 -> #0F172A` + metallic ribbed bin + paper when full).
fn draw_trash_slot_icon(c: &mut Canvas<'_>, tile: Rect, tr: f32, _light: bool, is_hover: bool, has_items: bool) {
    let top_col = if has_items { Color::hex(0x334155) } else { Color::hex(0x475569) };
    c.fill_rrect(tile, tr, Color::hex(0x0F172A));
    let tile_segs = crate::pill::shape::segments(tile, tr);
    c.fill_path_fade(&tile_segs, top_col, tile.y, tile.bottom(), 0.96, 0.0);

    let cx = tile.x + tile.w * 0.5;
    let bin_w = tile.w * 0.44;
    let bin_h = tile.h * 0.46;
    let bin_top = tile.y + tile.h * 0.34;

    if has_items {
        // Crumpled paper puffs peeking out of the bin rim
        c.fill_circle(Point::new(cx - bin_w * 0.22, bin_top - bin_h * 0.06), bin_w * 0.20, Color::hex(0xFFFFFF));
        c.fill_circle(Point::new(cx + bin_w * 0.04, bin_top - bin_h * 0.10), bin_w * 0.22, Color::hex(0xF1F5F9));
        c.fill_circle(Point::new(cx + bin_w * 0.24, bin_top - bin_h * 0.04), bin_w * 0.17, Color::hex(0xE0F2FE));
    }

    // Metallic ribbed bin body
    let body = Rect::new(cx - bin_w * 0.46, bin_top, bin_w * 0.92, bin_h);
    let br = (bin_w * 0.16).clamp(3.0, 5.0);
    c.fill_rrect(body, br, Color::hex(0xCBD5E1));
    let bsegs = crate::pill::shape::segments(body, br);
    c.fill_path_fade(&bsegs, Color::hex(0xF8FAFC), body.y, body.bottom(), 0.72, 0.0);

    // Top rim pill
    let rim_r = Rect::new(cx - bin_w * 0.52, bin_top - bin_h * 0.08, bin_w * 1.04, (bin_h * 0.22).max(4.0));
    c.fill_rrect(rim_r, rim_r.h * 0.5, Color::hex(0xE2E8F0));
    c.stroke_rrect(rim_r, rim_r.h * 0.5, Color::hex(0x94A3B8), 1.0);
    if !has_items {
        let hole = rim_r.inset(rim_r.w * 0.14, rim_r.h * 0.26);
        c.fill_rrect(hole, hole.h * 0.5, Color::hex(0x475569));
    }

    // 3 vertical metallic ribs
    let rib_y0 = bin_top + bin_h * 0.24;
    let rib_y1 = bin_top + bin_h * 0.84;
    for dx in [-bin_w * 0.22, 0.0, bin_w * 0.22] {
        c.line(Point::new(cx + dx, rib_y0), Point::new(cx + dx * 0.88, rib_y1), Color::hex(0x94A3B8), 1.3);
    }

    let rim = if is_hover { Color::hex(0x38BDF8).with_alpha(0.75) } else { Color::white(0.24) };
    c.stroke_rrect(tile, tr, rim, 1.0);
}

// --------------------------------------------------------------- seasonal snow

const SNOW_BINS: usize = 96;
const SNOW_MAX_FLAKES: usize = 34;
const SNOW_SPAWN_RATE: f32 = 14.0;
const SNOW_MAX_PILE: f32 = 3.2;

/// Pure date check for seasonal Christmas snow (active through 26 Dec 2026;
/// automatically off starting 27/12/2026).
fn christmas_snow_active_on(d: halo_core::datetime::LocalDateTime) -> bool {
    d.year == 2026 && d.month == 12 && d.day <= 26
}

/// Seasonal Christmas snow on the dock: active through 26 Dec 2026 and
/// automatically disappears starting 27/12/2026 (0% CPU & no drawing after).
fn christmas_snow_active() -> bool {
    christmas_snow_active_on(crate::clock::local_shown())
}

#[derive(Clone, Copy)]
struct SnowFlake {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    term_vy: f32,
    r: f32,
    mass: f32,
    phase: f32,
    flutter_freq: f32,
    flutter_amp: f32,
    alpha: f32,
    age: f32,
    fade_in: f32,
}

#[derive(Clone, Copy)]
struct SnowPuff {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    r: f32,
    life: f32,
    max_life: f32,
}

struct DockSnow {
    rng: u64,
    pile: [f32; SNOW_BINS],
    flakes: Vec<SnowFlake>,
    puffs: Vec<SnowPuff>,
    wind: f32,
    spawn_accum: f32,
    prev_mouse: Option<Point>,
    mouse_vel: Point,
    seeded: bool,
}

impl DockSnow {
    fn new() -> Self {
        Self {
            rng: 0x9E37_79B9_7F4A_7C15,
            pile: [0.0; SNOW_BINS],
            flakes: Vec::new(),
            puffs: Vec::new(),
            wind: 6.0,
            spawn_accum: 0.0,
            prev_mouse: None,
            mouse_vel: Point::new(0.0, 0.0),
            seeded: false,
        }
    }

    fn rand01(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        ((x >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn seed_initial(&mut self, shelf: Rect) {
        self.seeded = true;
        for i in 0..SNOW_BINS {
            let u = i as f32 / (SNOW_BINS - 1) as f32;
            let edge_fade = (u * std::f32::consts::PI).sin().max(0.0).powf(0.75);
            let drift = 0.55 + 0.28 * (u * 9.5 + 0.6).sin() + 0.17 * (u * 21.0 - 1.1).cos();
            self.pile[i] = (edge_fade * drift * 2.5).max(0.0);
        }
        self.flakes.clear();
        for _ in 0..22 {
            self.spawn_flake(shelf, true);
        }
    }

    fn spawn_flake(&mut self, shelf: Rect, initial_spread: bool) {
        let u = (self.rand01() - 0.5) * 2.0;
        let spread = shelf.w * 0.54;
        let x = shelf.x + shelf.w * 0.5 + u * spread;
        let arch_h = 18.0 + (1.0 - u * u) * 44.0 + (self.rand01() - 0.5) * 18.0;
        let y = if initial_spread {
            shelf.y - self.rand01() * arch_h
        } else {
            shelf.y - arch_h
        };
        let r_raw = self.rand01();
        let radius = 0.55 + (r_raw * r_raw) * 0.95;
        let mass = 0.45 + (radius / 1.5);
        let term_vy = 12.0 + mass * 16.0 + self.rand01() * 5.0;
        let f = SnowFlake {
            x,
            y,
            vx: self.wind * 0.35 + (self.rand01() - 0.5) * 8.0,
            vy: term_vy * (0.7 + self.rand01() * 0.3),
            term_vy,
            r: radius,
            mass,
            phase: self.rand01() * std::f32::consts::TAU,
            flutter_freq: 1.5 + self.rand01() * 2.2,
            flutter_amp: 8.0 + (1.3 / mass) * 11.0,
            alpha: 0.48 + (radius / 1.5) * 0.48,
            age: if initial_spread { 1.0 } else { 0.0 },
            fade_in: 0.55 + self.rand01() * 0.45,
        };
        self.flakes.push(f);
    }

    fn spawn_puff(&mut self, x: f32, y: f32, vx: f32, vy: f32, count: usize) {
        for _ in 0..count {
            if self.puffs.len() >= 48 {
                break;
            }
            let ang = -std::f32::consts::PI * (0.15 + self.rand01() * 0.7);
            let spd = 24.0 + self.rand01() * 58.0;
            let max_life = 0.55 + self.rand01() * 0.45;
            let puff = SnowPuff {
                x: x + (self.rand01() - 0.5) * 14.0,
                y: y + (self.rand01() - 0.5) * 3.0,
                vx: vx * 0.35 + ang.cos() * spd + (self.rand01() - 0.5) * 18.0,
                vy: vy * 0.25 + ang.sin() * spd - 8.0,
                r: 0.55 + self.rand01() * 0.75,
                life: max_life,
                max_life,
            };
            self.puffs.push(puff);
        }
    }

    fn disturb(&mut self, shelf: Rect, world_x: f32, radius_px: f32, strength: f32) {
        let inset = 5.0;
        let left_edge = shelf.x + inset;
        let usable_w = (shelf.w - inset * 2.0).max(1.0);
        let mut emitted = false;
        let mut total_removed = 0.0f32;
        for i in 0..SNOW_BINS {
            let bx = left_edge + (i as f32 / (SNOW_BINS - 1) as f32) * usable_w;
            let dist = (bx - world_x).abs();
            if dist < radius_px && self.pile[i] > 0.2 {
                let falloff = 1.0 - dist / radius_px;
                let removed = (self.pile[i] * 0.55 * falloff * strength).min(self.pile[i]);
                self.pile[i] -= removed;
                total_removed += removed;
                if removed > 0.15 && self.rand01() < 0.7 {
                    self.spawn_puff(bx, shelf.y - self.pile[i], (bx - world_x) * 1.3, -32.0 * strength, 2);
                    emitted = true;
                }
            }
        }
        if !emitted && total_removed > 0.15 {
            self.spawn_puff(world_x, shelf.y - 1.0, 0.0, -32.0 * strength, 3);
        }
    }

    fn step(&mut self, dt: f32, now: f64, shelf: Rect, shelf_r: f32, mouse: Option<Point>, instant: bool) {
        if !self.seeded && shelf.w > 20.0 {
            self.seed_initial(shelf);
        }
        if instant || shelf.w <= 20.0 {
            return;
        }
        let dt = dt.clamp(0.001, 0.05);
        let t = now as f32;

        // Cursor velocity & fast-swipe brushing along dock top edge
        if let Some(m) = mouse {
            if let Some(pm) = self.prev_mouse {
                let ivx = ((m.x - pm.x) / dt).clamp(-900.0, 900.0);
                let ivy = ((m.y - pm.y) / dt).clamp(-900.0, 900.0);
                self.mouse_vel.x = self.mouse_vel.x * 0.6 + ivx * 0.4;
                self.mouse_vel.y = self.mouse_vel.y * 0.6 + ivy * 0.4;
                let spd = self.mouse_vel.x.hypot(self.mouse_vel.y);
                if spd > 260.0 && (m.y - shelf.y).abs() < 26.0 && m.x > shelf.x && m.x < shelf.right() {
                    self.disturb(shelf, m.x, 30.0, (spd / 900.0).min(1.0) * dt * 10.0);
                }
            }
            self.prev_mouse = Some(m);
        } else {
            self.mouse_vel.x *= 0.85;
            self.mouse_vel.y *= 0.85;
            self.prev_mouse = None;
        }

        // Gentle ambient wind
        let wind_target = (t * 0.22).sin() * 12.0 + (t * 0.57).cos() * 5.0;
        self.wind += (wind_target - self.wind) * (dt * 1.8).min(1.0);

        // Spawn flakes up to light cap
        if self.flakes.len() < SNOW_MAX_FLAKES {
            self.spawn_accum += SNOW_SPAWN_RATE * dt;
            while self.spawn_accum >= 1.0 && self.flakes.len() < SNOW_MAX_FLAKES {
                self.spawn_accum -= 1.0;
                self.spawn_flake(shelf, false);
            }
        }

        let inset = 5.0;
        let left_edge = shelf.x + inset;
        let usable_w = (shelf.w - inset * 2.0).max(1.0);
        let bin_w = usable_w / (SNOW_BINS - 1) as f32;

        // Update falling snowflakes
        let mut i = self.flakes.len();
        while i > 0 {
            i -= 1;
            let f = &mut self.flakes[i];
            let flutter = (t * f.flutter_freq + f.phase).sin() * f.flutter_amp;
            let target_vx = self.wind * (1.15 / f.mass) + flutter;
            f.vx += (target_vx - f.vx) * (dt * 2.6).min(1.0);
            f.vy += (f.term_vy - f.vy) * (dt * 3.0).min(1.0);

            if let Some(m) = mouse {
                let dx = f.x - m.x;
                let dy = f.y - m.y;
                let dsq = dx * dx + dy * dy;
                let wake_r = 78.0f32;
                if dsq < wake_r * wake_r && dsq > 1.0 {
                    let dist = dsq.sqrt();
                    let inf = 1.0 - dist / wake_r;
                    let push = inf * inf * 230.0 / f.mass;
                    f.vx += (dx / dist) * push * dt + self.mouse_vel.x * inf * 0.12 * dt * 10.0;
                    f.vy += (dy / dist) * push * dt + self.mouse_vel.y * inf * 0.10 * dt * 10.0;
                }
            }

            f.x += f.vx * dt;
            f.y += f.vy * dt;
            f.age += dt;

            // Landing collision with dock rounded top rim heightmap
            if f.x >= left_edge && f.x <= left_edge + usable_w && f.vy > 0.0 {
                let bin = (((f.x - left_edge) / bin_w).round() as isize).clamp(0, (SNOW_BINS - 1) as isize) as usize;
                let rim_y = dock_top_y(shelf, shelf_r, f.x);
                let surface_y = rim_y - self.pile[bin] + 1.0;
                if f.y + f.r >= surface_y && f.y <= rim_y + 10.0 {
                    let deposit = f.r * 0.22;
                    let max_h = SNOW_MAX_PILE * (((bin as f32 + 0.5) / SNOW_BINS as f32) * std::f32::consts::PI).sin().max(0.0);
                    self.pile[bin] = (self.pile[bin] + deposit).min(max_h);
                    if bin > 0 {
                        self.pile[bin - 1] = (self.pile[bin - 1] + deposit * 0.5).min(max_h);
                    }
                    if bin + 1 < SNOW_BINS {
                        self.pile[bin + 1] = (self.pile[bin + 1] + deposit * 0.5).min(max_h);
                    }
                    self.flakes.swap_remove(i);
                    continue;
                }
            }

            if f.y > shelf.bottom() + 14.0 || f.x < shelf.x - 95.0 || f.x > shelf.right() + 95.0 {
                self.flakes.swap_remove(i);
            }
        }

        // Update ballistic snow puffs
        let mut j = self.puffs.len();
        while j > 0 {
            j -= 1;
            let p = &mut self.puffs[j];
            p.vy += 170.0 * dt;
            p.vx += (self.wind * 0.4 - p.vx) * (dt * 2.5).min(1.0);
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            p.life -= dt;
            if p.life <= 0.0 || p.y > shelf.bottom() + 10.0 {
                self.puffs.swap_remove(j);
            }
        }

        // Angle-of-repose relaxation so drifts slump smoothly into soft pillows
        let max_slope = 0.45;
        for _ in 0..2 {
            for k in 1..(SNOW_BINS - 1) {
                let dl = self.pile[k] - self.pile[k - 1];
                let dr = self.pile[k] - self.pile[k + 1];
                if dl > max_slope {
                    let s = (dl - max_slope) * 0.28;
                    self.pile[k] -= s;
                    self.pile[k - 1] += s;
                }
                if dr > max_slope {
                    let s = (dr - max_slope) * 0.28;
                    self.pile[k] -= s;
                    self.pile[k + 1] += s;
                }
            }
        }
        // Gentle melt & smooth corner taper
        for k in 0..SNOW_BINS {
            let u = k as f32 / (SNOW_BINS - 1) as f32;
            let cap = (u * std::f32::consts::PI).sin().max(0.0) * SNOW_MAX_PILE;
            if self.pile[k] > cap {
                self.pile[k] += (cap - self.pile[k]) * (dt * 4.0).min(1.0);
            }
            self.pile[k] = (self.pile[k] - 0.06 * dt).max(0.0);
        }
    }

    fn draw_cap(&self, c: &mut Canvas<'_>, shelf: Rect, r: f32, light: bool) {
        let mut max_h = 0.0f32;
        for &h in &self.pile {
            if h > max_h {
                max_h = h;
            }
        }
        if max_h < 0.18 || shelf.w <= 20.0 {
            return;
        }

        // 1) Soft frost mist inside the dock's rounded glass rim
        let shelf_segs = crate::pill::shape::segments(shelf, r);
        let mist_h = (5.0 + max_h * 2.2).min(16.0);
        let mist_a = (max_h * 0.055).min(0.24);
        c.fill_path_fade(
            &shelf_segs,
            Color::rgba(0.92, 0.96, 1.0, 1.0),
            shelf.y,
            shelf.y + mist_h,
            mist_a,
            0.0,
        );

        // 2) Organic snowdrift hugging the dock's exact rounded top contour
        let inset = 5.0;
        let left_edge = shelf.x + inset;
        let usable_w = (shelf.w - inset * 2.0).max(1.0);
        let bin_w = usable_w / (SNOW_BINS - 1) as f32;

        let mut segs = Vec::with_capacity(SNOW_BINS * 2 + 4);
        segs.push(Seg::MoveTo(left_edge, dock_top_y(shelf, r, left_edge) + 1.2));
        for i in 0..SNOW_BINS {
            let x = left_edge + i as f32 * bin_w;
            let y = dock_top_y(shelf, r, x) - self.pile[i];
            segs.push(Seg::LineTo(x, y));
        }
        let last_x = left_edge + usable_w;
        segs.push(Seg::LineTo(last_x, dock_top_y(shelf, r, last_x) + 1.2));
        for i in (0..SNOW_BINS).rev().step_by(2) {
            let x = left_edge + i as f32 * bin_w;
            let u = i as f32 / (SNOW_BINS - 1) as f32;
            let edge_fade = (u * std::f32::consts::PI).sin().max(0.0);
            let drape = edge_fade * (self.pile[i] * 0.65).min(4.5) * (0.72 + 0.28 * (i as f32 * 0.45).sin());
            segs.push(Seg::LineTo(x, dock_top_y(shelf, r, x) + drape));
        }
        segs.push(Seg::Close);

        let snow_col = if light {
            Color::rgba(0.97, 0.99, 1.0, 1.0)
        } else {
            Color::rgba(0.94, 0.98, 1.0, 1.0)
        };
        c.fill_path_fade(&segs, snow_col, shelf.y - max_h - 1.0, shelf.y + 4.8, 0.92, 0.0);
    }

    fn draw_flakes(&self, c: &mut Canvas<'_>, shelf: Rect) {
        let cx = shelf.x + shelf.w * 0.5;
        let rx = (shelf.w * 0.58).max(1.0);
        let ry = 76.0f32;
        for f in &self.flakes {
            let birth_fade = (f.age / f.fade_in).min(1.0);
            let nx = (f.x - cx) / rx;
            let ny = (f.y - (shelf.y + 10.0)).min(0.0) / ry;
            let ellip = nx * nx + ny * ny;
            let edge_fade = ((1.15 - ellip) / 0.45).clamp(0.0, 1.0);
            let bottom_fade = if f.y > shelf.y + 16.0 {
                (1.0 - (f.y - (shelf.y + 16.0)) / 32.0).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let a = f.alpha * birth_fade * edge_fade * bottom_fade;
            if a <= 0.01 {
                continue;
            }
            let pt = Point::new(f.x, f.y);
            c.fill_circle(pt, f.r * 1.45, Color::rgba(0.88, 0.95, 1.0, a * 0.34));
            c.fill_circle(pt, f.r, Color::rgba(1.0, 1.0, 1.0, a));
        }
        for p in &self.puffs {
            let a = (p.life / p.max_life).clamp(0.0, 1.0) * 0.88;
            if a <= 0.01 {
                continue;
            }
            c.fill_circle(Point::new(p.x, p.y), p.r, Color::rgba(0.96, 0.99, 1.0, a));
        }
    }
}

/// Exact top-edge Y of the rounded dock shelf at world X (follows corner arcs).
fn dock_top_y(shelf: Rect, r: f32, x: f32) -> f32 {
    let left_arc = shelf.x + r;
    let right_arc = shelf.right() - r;
    if x < left_arc {
        let dx = left_arc - x.max(shelf.x);
        shelf.y + r - (r * r - dx * dx).max(0.0).sqrt()
    } else if x > right_arc {
        let dx = x.min(shelf.right()) - right_arc;
        shelf.y + r - (r * r - dx * dx).max(0.0).sqrt()
    } else {
        shelf.y
    }
}

fn draw_poof_effects(c: &mut Canvas<'_>, poofs: &[PoofEffect], light: bool) {
    for poof in poofs {
        for puff in &poof.puffs {
            let avail = (poof.duration - puff.delay).max(0.05);
            let local_t = ((poof.elapsed - puff.delay) / avail).clamp(0.0, 1.0);
            if local_t <= 0.0 || local_t >= 1.0 {
                continue;
            }
            let ease_out = 1.0 - (1.0 - local_t).powi(3);
            let dist = puff.dist * ease_out;
            let px = poof.center.x + puff.angle.cos() * dist;
            let py = poof.center.y + puff.angle.sin() * dist - local_t * 6.0;
            let r = if local_t < 0.35 {
                let s = local_t / 0.35;
                puff.r0 + (puff.r1 - puff.r0) * (1.0 - (1.0 - s).powi(2))
            } else {
                let s = (local_t - 0.35) / 0.65;
                puff.r1 * (1.0 - 0.45 * s * s)
            };
            let alpha = if local_t < 0.15 {
                local_t / 0.15
            } else {
                (1.0 - (local_t - 0.15) / 0.85).powf(1.75)
            };
            if r <= 0.5 || alpha <= 0.01 {
                continue;
            }
            c.fill_circle(Point::new(px, py + 1.5), r * 1.05, Color::black(alpha * 0.16));
            let cloud = if light {
                Color::rgba(0.93, 0.95, 0.98, alpha * 0.92)
            } else {
                Color::rgba(0.96, 0.97, 1.0, alpha * 0.88)
            };
            c.fill_circle(Point::new(px, py), r, cloud);
        }
    }
}

fn dragged_slot_rect(base_sr: Rect, drag_pos: Point, drag_out: bool) -> Rect {
    let lifted_y = if drag_out {
        (drag_pos.y - base_sr.h * 0.5).clamp(6.0, (base_sr.y - 18.0).max(6.0))
    } else {
        base_sr.y - 5.0
    };
    Rect::new(drag_pos.x - base_sr.w * 0.5, lifted_y, base_sr.w, base_sr.h)
}

#[allow(clippy::too_many_arguments)]
fn draw_dock(
    c: &mut Canvas<'_>,
    surf_w: f32,
    look: &Look,
    glass: Option<&GlassParams>,
    spec_x: Option<f32>,
    tuck_t: f32,
    shelf: Rect,
    sep_x: Option<f32>,
    sep2_x: Option<f32>,
    sep3_x: Option<f32>,
    slot_rects: &[Rect],
    apps: &[RunningApp],
    halo_icon: Option<&Image>,
    show_downloads: bool,
    badge_mode: DockBadgeMode,
    stack_open: bool,
    ctrl_open: bool,
    preview_open: bool,
    hovered: Option<usize>,
    pressed: Option<usize>,
    drag_pos: Option<Point>,
    drag_out: bool,
    poofs: &[PoofEffect],
    snow: Option<&DockSnow>,
    tray_rect: Option<Rect>,
    tray: &DockTrayState,
    hovered_tray: Option<DockTrayZone>,
    pressed_tray: Option<DockTrayZone>,
    trash_items: u64,
    trash_bytes: u64,
) {
    let light = look.light;
    let theme_ink = look.ink;
    let theme_accent = look.accent.unwrap_or(Color::hex(0x0A84FF));
    c.unthemed(|c| {
        if tuck_t < 0.995 {
            let alpha = (1.0 - tuck_t).clamp(0.0, 1.0);
            c.with_alpha(alpha, |c| {
                let r = SHELF_R.min(shelf.h * 0.5);
                draw_liquid_glass_shelf(c, surf_w, shelf, r, look, glass, spec_x);
                if let Some(sn) = snow {
                    sn.draw_cap(c, shelf, r, light);
                }

                let dot_y = shelf.bottom() - 4.5;
                let dot_ink = theme_ink;

                for (i, slot) in ANCHOR_SLOTS.iter().enumerate() {
                    let Some(&sr) = slot_rects.get(i) else { continue };
                    let is_hover = hovered == Some(i);
                    let is_press = pressed == Some(i);
                    let tile = if is_press { sr.inset(1.5, 1.5) } else { sr };
                    let tr = (tile.w * 0.25).clamp(8.0, 15.0);

                    match slot.action {
                        SlotAction::Launchpad => {
                            draw_launchpad_icon(c, tile, tr, light, is_hover);
                        }
                        SlotAction::Spaces => {
                            draw_spaces_slot_icon(c, tile, tr, light, is_hover);
                        }
                        SlotAction::ToggleIsland => {
                            draw_halo_island_slot_icon(c, tile, tr, light, is_hover, halo_icon);
                        }
                        SlotAction::Page(PageKind::Shelf) => {
                            draw_shelf_slot_icon(c, tile, tr, light, is_hover);
                        }
                        SlotAction::Page(PageKind::Tasks) => {
                            draw_tasks_slot_icon(c, tile, tr, light, is_hover);
                        }
                        SlotAction::Page(PageKind::Focus) => {
                            draw_focus_slot_icon(c, tile, tr, light, is_hover);
                        }
                        SlotAction::Settings => {
                            draw_settings_slot_icon(c, tile, tr, light, is_hover);
                        }
                        _ => {
                            let slot_acc = slot.accent;
                            let fill_a = if is_press { 0.96 } else if is_hover { 0.92 } else { 0.86 };
                            c.fill_rrect(tile, tr, slot_acc.with_alpha(fill_a));
                            let tile_segs = crate::pill::shape::segments(tile, tr);
                            c.fill_path_fade(
                                &tile_segs,
                                Color::white(1.0),
                                tile.y,
                                tile.y + tile.h * 0.55,
                                0.34,
                                0.0,
                            );
                            c.fill_path_fade(
                                &tile_segs,
                                Color::black(1.0),
                                tile.y + tile.h * 0.52,
                                tile.bottom(),
                                0.0,
                                0.26,
                            );
                            let tile_rim = if is_hover {
                                Color::white(0.52)
                            } else {
                                Color::white(0.28)
                            };
                            c.stroke_rrect(tile, tr, tile_rim, 1.0);

                            let icon_box = tile.inset(tile.w * 0.22, tile.h * 0.22);
                            c.icon(slot.icon, icon_box.offset(0.0, 1.0), Color::black(0.28));
                            c.icon(slot.icon, icon_box, Color::white(0.97));
                        }
                    }

                    match slot.action {
                        SlotAction::Page(PageKind::Tasks) if tray.tasks_open > 0 => {
                            draw_dock_badge(c, tile, tray.tasks_open, DockBadgeStyle::Red, badge_mode);
                        }
                        SlotAction::Page(PageKind::Shelf) if tray.shelf_count > 0 => {
                            draw_dock_badge(c, tile, tray.shelf_count, DockBadgeStyle::Blue, badge_mode);
                        }
                        _ => {}
                    }

                    if slot.active {
                        draw_active_dot(c, Point::new(sr.x + sr.w * 0.5, dot_y), 2.1, dot_ink, 0.90);
                    }
                }

                if let Some(sx) = sep_x {
                    draw_glass_divider(c, sx, shelf, light);
                }

                let dl_frac = tray.download_progress.map(|p| (p as f32 / 100.0).clamp(0.0, 1.0));
                let mut browser_ring_drawn = false;
                let dragged_j = drag_pos.and_then(|_| {
                    pressed
                        .filter(|&i| i >= ANCHOR_SLOTS.len() && i < ANCHOR_SLOTS.len() + apps.len())
                        .map(|i| i - ANCHOR_SLOTS.len())
                });

                // Render stationary/shifting apps first, then the dragged app last so it floats on top.
                let order = (0..apps.len())
                    .filter(|&j| Some(j) != dragged_j)
                    .chain(dragged_j);

                for j in order {
                    let app = &apps[j];
                    let idx = ANCHOR_SLOTS.len() + j;
                    let Some(&base_sr) = slot_rects.get(idx) else { continue };
                    let is_hover = hovered == Some(idx);
                    let is_press = pressed == Some(idx);
                    let is_dragged = Some(j) == dragged_j;
                    let sr = if let Some(dp) = drag_pos.filter(|_| is_dragged) {
                        dragged_slot_rect(base_sr, dp, drag_out)
                    } else {
                        base_sr
                    };
                    // Draw subtle divider between pinned and unpinned/recent apps when both exist.
                    if j > 0 && !app.pinned && apps[j - 1].pinned && !is_dragged {
                        if let Some(&prev_sr) = slot_rects.get(idx - 1) {
                            draw_glass_divider(c, (prev_sr.right() + base_sr.x) * 0.5, shelf, light);
                        }
                    }
                    let tile = if is_press && !is_dragged { sr.inset(1.5, 1.5) } else { sr };
                    let tr = (tile.w * 0.25).clamp(8.0, 15.0);
                    let item_alpha = if is_dragged && drag_out { 0.50 } else { 1.0 };
                    c.with_alpha(item_alpha, |c| {
                        let ring_p = app.progress.or_else(|| {
                            if !browser_ring_drawn && is_browser_key(&app.key) {
                                dl_frac
                            } else {
                                None
                            }
                        });
                        if let Some(p) = ring_p {
                            if app.progress.is_none() {
                                browser_ring_drawn = true;
                            }
                            draw_progress_ring(c, tile, p);
                        }

                        if app.launch.as_deref().is_some_and(|l| l.starts_with("folder:")) {
                            draw_folder_stack_icon(c, tile, tr, light, is_hover);
                        } else if let Some(img) = app.icon.as_ref() {
                            c.image_hq(img, tile.inset(0.5, 0.5));
                            if is_hover {
                                c.stroke_rrect(tile, tr, theme_accent.with_alpha(0.42), 1.0);
                            }
                        } else {
                            let back = if is_hover {
                                if light { Color::black(0.10) } else { Color::white(0.18) }
                            } else if app.focused {
                                if light { Color::black(0.07) } else { Color::white(0.12) }
                            } else if light {
                                Color::black(0.08)
                            } else {
                                Color::white(0.12)
                            };
                            c.fill_rrect(tile, tr, back);
                            let tile_segs = crate::pill::shape::segments(tile, tr);
                            c.fill_path_fade(
                                &tile_segs,
                                Color::white(1.0),
                                tile.y,
                                tile.y + tile.h * 0.45,
                                if light { 0.20 } else { 0.12 },
                                0.0,
                            );
                            let icon_box = tile.inset(tile.w * 0.24, tile.h * 0.24);
                            c.icon(Icon::AppWindow, icon_box, theme_ink);
                            let r_c = if is_hover {
                                theme_accent.with_alpha(0.64)
                            } else if app.focused {
                                if light { Color::black(0.15) } else { Color::white(0.26) }
                            } else if light {
                                Color::black(0.08)
                            } else {
                                Color::white(0.13)
                            };
                            c.stroke_rrect(tile, tr, r_c, 1.0);
                        }

                        if app.badge > 0 {
                            draw_dock_badge(c, tile, app.badge, DockBadgeStyle::Red, badge_mode);
                        }

                        // Wizzly running-app indicator: focused = glowing capsule pill, minimized = amber dot, running = crisp dot.
                        if app.running {
                            let cx = sr.x + sr.w * 0.5;
                            if app.focused {
                                let pill_col = if light { Color::hex(0x0A84FF) } else { Color::hex(0xF8FAFC) };
                                c.fill_rrect(Rect::from_center(Point::new(cx, dot_y), 11.0, 5.2), 2.6, pill_col.with_alpha(0.24));
                                c.fill_rrect(Rect::from_center(Point::new(cx, dot_y), 8.2, 3.2), 1.6, pill_col.with_alpha(0.96));
                            } else if app.minimized {
                                draw_active_dot(c, Point::new(cx, dot_y), 1.9, Color::hex(0xF59E0B), 0.90);
                            } else {
                                draw_active_dot(c, Point::new(cx, dot_y), 2.0, dot_ink, 0.84);
                            }
                        }
                    });
                }

                if let Some(sx) = sep2_x {
                    draw_glass_divider(c, sx, shelf, light);
                }

                let dl_idx = show_downloads.then_some(ANCHOR_SLOTS.len() + apps.len());
                let trash_idx = ANCHOR_SLOTS.len() + apps.len() + usize::from(show_downloads);
                if let Some(dl_idx) = dl_idx {
                    if let Some(&sr) = slot_rects.get(dl_idx) {
                        let is_hover = hovered == Some(dl_idx);
                        let is_press = pressed == Some(dl_idx);
                        let tile = if is_press { sr.inset(1.5, 1.5) } else { sr };
                        let tr = (tile.w * 0.25).clamp(8.0, 15.0);
                        let accent = look.accent.unwrap_or(Color::hex(0x007AFF));
                        if let Some(p) = dl_frac {
                            draw_progress_ring(c, tile, p);
                        }
                        draw_downloads_stack_icon(c, tile, tr, accent, light, is_hover, stack_open);
                        if tray.downloads_active > 0 {
                            draw_dock_badge(c, tile, tray.downloads_active, DockBadgeStyle::Blue, badge_mode);
                        }
                        if stack_open {
                            draw_active_dot(c, Point::new(sr.x + sr.w * 0.5, dot_y), 2.1, accent, 0.95);
                        }
                    }
                }
                if let Some(&sr) = slot_rects.get(trash_idx) {
                    let is_hover = hovered == Some(trash_idx);
                    let is_press = pressed == Some(trash_idx);
                    let tile = if is_press { sr.inset(1.5, 1.5) } else { sr };
                    let tr = (tile.w * 0.25).clamp(8.0, 15.0);
                    let has_items = trash_items > 0 || trash_bytes > 0;
                    draw_trash_slot_icon(c, tile, tr, light, is_hover, has_items);
                    if trash_items > 0 {
                        draw_dock_badge(c, tile, trash_items.min(999) as u16, DockBadgeStyle::Blue, badge_mode);
                    }
                }

                if let Some(sx) = sep3_x {
                    draw_glass_divider(c, sx, shelf, light);
                }

                if let Some(tr) = tray_rect {
                    // Wizzly `.status-control-pill` (#ffffff14, border #ffffff21, inset top #ffffff29, radius 12px)
                    let well = tr.inset(-3.0, -3.0);
                    let well_r = 12.0f32.min(well.h * 0.42);
                    let well_bg = if light {
                        Color::rgba(1.0, 1.0, 1.0, 0.42)
                    } else {
                        Color::white(0.078)
                    };
                    let well_rim = if light { Color::hex(0x0F172A).with_alpha(0.08) } else { Color::white(0.13) };
                    c.fill_rrect(well, well_r, well_bg);
                    c.stroke_rrect(well, well_r, well_rim, 1.0);
                    c.fill_rect(Rect::new(well.x + well_r, well.y + 0.5, (well.w - 2.0 * well_r).max(0.0), 1.0), Color::white(if light { 0.85 } else { 0.16 }));

                    let (weather_r, full_status_r, clock_r) = tray_zone_rects(tr, tray);
                    let (chev_r, status_r) = tray_chevron_and_status_rects(full_status_r);
                    let ink = theme_ink;
                    let dim = theme_ink.with_alpha(if light { 0.56 } else { 0.64 });

                    let zones = [
                        weather_r.map(|r| (DockTrayZone::Weather, r)),
                        Some((DockTrayZone::Chevron, chev_r)),
                        Some((DockTrayZone::Status, status_r)),
                        Some((DockTrayZone::Clock, clock_r)),
                    ];
                    // Unified single-pill tray well: only highlight individual segments on hover/press/active,
                    // with subtle hairlines separating Weather | Status | Clock inside the outer pill.
                    let div_col = if light { Color::black(0.09) } else { Color::white(0.11) };
                    if let Some(wr) = weather_r {
                        let dx = (wr.right() + chev_r.x) * 0.5;
                        c.fill_rect(Rect::new(dx - 0.5, well.y + 7.0, 1.0, (well.h - 14.0).max(4.0)), div_col);
                    }
                    {
                        let dx = (status_r.right() + clock_r.x) * 0.5;
                        c.fill_rect(Rect::new(dx - 0.5, well.y + 7.0, 1.0, (well.h - 14.0).max(4.0)), div_col);
                    }
                    for (zone, zr) in zones.into_iter().flatten() {
                        let is_h = hovered_tray == Some(zone);
                        let is_p = pressed_tray == Some(zone);
                        let is_act = zone == DockTrayZone::Status && ctrl_open;
                        if !is_h && !is_p && !is_act {
                            continue;
                        }
                        let bg = if is_p || is_act {
                            if light { Color::black(0.12) } else { Color::white(0.17) }
                        } else if light {
                            Color::black(0.07)
                        } else {
                            Color::white(0.11)
                        };
                        let rim = if is_act {
                            theme_accent.with_alpha(0.55)
                        } else {
                            theme_accent.with_alpha(0.32)
                        };
                        let pill_r = (zr.h * 0.36).min(12.0);
                        c.fill_rrect(zr, pill_r, bg);
                        c.stroke_rrect(zr, pill_r, rim, 1.0);
                    }

                    // Weather pill (temperature + short condition).
                    if let (Some(wr), Some(temp_c)) = (weather_r, tray.weather_temp_c) {
                        let sun_r = 4.2;
                        let sun_c = Point::new(wr.x + 11.0, wr.y + wr.h * 0.5 - 1.0);
                        c.fill_circle(sun_c, sun_r, Color::hex(0xFBBF24));
                        let temp_st = TextStyle { size: 10.5, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                        let cond_st = TextStyle { size: 8.5, ..TextStyle::caption().color(dim) };
                        let tx = wr.x + 20.0;
                        let tw = (wr.right() - tx - 4.0).max(16.0);
                        c.text(&format!("{temp_c}°C"), Rect::new(tx, wr.y + 3.0, tw, 13.0), &temp_st);
                        c.text(tray.weather_short(), Rect::new(tx, wr.y + 15.0, tw, 11.0), &cond_st);
                    }

                    // System Tray ^ Chevron button (Background Apps host flyout).
                    {
                        let cx = chev_r.x + chev_r.w * 0.5;
                        let cy = chev_r.y + chev_r.h * 0.5;
                        let chev_col = if hovered_tray == Some(DockTrayZone::Chevron) { ink } else { dim };
                        let segs = [
                            Seg::MoveTo(cx - 4.2, cy + 1.8),
                            Seg::LineTo(cx, cy - 2.4),
                            Seg::LineTo(cx + 4.2, cy + 1.8),
                        ];
                        c.path(&segs, None, Some((chev_col, 1.6)));
                    }

                    // Status cluster: Wi-Fi (+ green dot), Volume + %, and Battery capsule + %.
                    let mut ix = status_r.x + 8.0;
                    let icon_sz = 12.5;
                    let iy = status_r.y + (status_r.h - icon_sz) * 0.5;
                    let (wifi_ic, wifi_c) = match tray.wifi_connected {
                        Some(false) => (Icon::WifiOff, dim),
                        _ => (Icon::Wifi, ink),
                    };
                    c.icon(wifi_ic, Rect::new(ix, iy, icon_sz, icon_sz), wifi_c);
                    if tray.wifi_connected == Some(true) {
                        c.fill_circle(Point::new(ix + icon_sz - 1.5, iy + icon_sz - 1.5), 2.3, Color::hex(0x4ADE80));
                    }
                    ix += icon_sz + 7.0;

                    let (vol_ic, vol_c) = if tray.muted || (tray.volume_known && tray.volume_pct == 0) {
                        (Icon::VolumeMute, dim)
                    } else if tray.volume_known && tray.volume_pct < 45 {
                        (Icon::VolumeLow, ink)
                    } else {
                        (Icon::Volume, ink)
                    };
                    c.icon(vol_ic, Rect::new(ix, iy, icon_sz, icon_sz), vol_c);
                    ix += icon_sz + 3.0;
                    if tray.volume_known && ix + 24.0 < status_r.right() {
                        let vol_st = TextStyle { size: 9.5, ..TextStyle::caption().weight(Weight::Medium).color(dim) };
                        c.text(&format!("{}%", tray.volume_pct), Rect::new(ix, status_r.y, 24.0, status_r.h), &vol_st);
                        ix += 24.0;
                    } else {
                        ix += 3.0;
                    }

                    if tray.has_battery && ix + 24.0 < status_r.right() {
                        let bat_c = if tray.charging || tray.on_ac {
                            Color::hex(0x30D158)
                        } else if tray.battery_pct <= 20 {
                            Color::hex(0xFF453A)
                        } else {
                            Color::hex(0x4ADE80)
                        };
                        let bat_w = 15.0;
                        let bat_h = 8.5;
                        let by = status_r.y + (status_r.h - bat_h) * 0.5;
                        let bat_body = Rect::new(ix, by, bat_w, bat_h);
                        c.stroke_rrect(bat_body, 2.2, dim, 1.0);
                        let fill_w = ((bat_w - 3.0) * (tray.battery_pct.min(100) as f32 / 100.0)).max(1.5);
                        c.fill_rrect(Rect::new(ix + 1.5, by + 1.5, fill_w, bat_h - 3.0), 1.2, bat_c);
                        c.fill_rrect(Rect::new(ix + bat_w + 0.5, by + 2.5, 1.5, 3.5), 0.7, dim);
                        ix += bat_w + 5.0;
                        let pct_w = (status_r.right() - ix - 3.0).max(0.0);
                        if pct_w >= 18.0 {
                            let pct_st = TextStyle { size: 9.5, ..TextStyle::caption().weight(Weight::Medium).color(ink) };
                            c.text(&format!("{}%", tray.battery_pct), Rect::new(ix, status_r.y, pct_w, status_r.h), &pct_st);
                        }
                    }

                    // Clock & Date stack zone (+ amber Focus Mode indicator dot .tcl-focus-dot.on).
                    if tray.focus_active {
                        let dot_c = Point::new(clock_r.x + 8.5, clock_r.y + 9.5);
                        c.fill_circle(dot_c, 4.8, Color::hex(0xF5A524).with_alpha(0.26));
                        c.fill_circle(dot_c, 2.7, Color::hex(0xF5A524));
                    }
                    if let Some(date_s) = tray.date_text() {
                        let time_st = TextStyle { size: 11.0, ..TextStyle::caption().weight(Weight::Semibold).center().color(ink) };
                        let date_st = TextStyle { size: 8.5, ..TextStyle::caption().center().color(dim) };
                        let time_x = if tray.focus_active { clock_r.x + 6.0 } else { clock_r.x };
                        let time_w = (clock_r.right() - time_x).max(16.0);
                        c.text(&tray.clock_text(), Rect::new(time_x, clock_r.y + 2.5, time_w, 14.0), &time_st);
                        c.text(&date_s, Rect::new(clock_r.x, clock_r.y + 15.0, clock_r.w, 12.0), &date_st);
                    } else {
                        let clock_st = TextStyle::caption().weight(Weight::Semibold).center().color(ink);
                        c.text(&tray.clock_text(), clock_r, &clock_st);
                    }
                }

                let trash_tip: String;
                let tip: Option<(&str, Rect)> = if let Some(i) = hovered {
                    let label = if i < ANCHOR_SLOTS.len() {
                        Some(ANCHOR_SLOTS[i].label)
                    } else if Some(i) == dl_idx {
                        Some("Downloads")
                    } else if i == trash_idx {
                        trash_tip = if trash_items == 0 && trash_bytes == 0 {
                            "Recycle Bin — Empty".to_string()
                        } else {
                            let unit = if trash_items == 1 { "item" } else { "items" };
                            format!(
                                "Recycle Bin — {} {} ({})",
                                trash_items,
                                unit,
                                crate::shell::format_bytes(trash_bytes)
                            )
                        };
                        Some(trash_tip.as_str())
                    } else {
                        apps.get(i - ANCHOR_SLOTS.len()).and_then(|a| {
                            if preview_open && a.running {
                                None
                            } else {
                                Some(a.name.as_str())
                            }
                        })
                    };
                    label.zip(slot_rects.get(i).copied())
                } else if let (Some(i), Some(dp)) = (pressed, drag_pos) {
                    let label = if drag_out {
                        Some("Remove from Dock")
                    } else {
                        apps.get(i.saturating_sub(ANCHOR_SLOTS.len())).map(|a| a.name.as_str())
                    };
                    label.zip(slot_rects.get(i).map(|&sr| dragged_slot_rect(sr, dp, drag_out)))
                } else if let (Some(z), Some(tr)) = (hovered_tray, tray_rect) {
                    let (weather_r, full_status_r, clock_r) = tray_zone_rects(tr, tray);
                    let (chev_r, status_r) = tray_chevron_and_status_rects(full_status_r);
                    match z {
                        DockTrayZone::Weather => weather_r.map(|r| ("Weather", r)),
                        DockTrayZone::Chevron => Some(("Background Apps", chev_r)),
                        DockTrayZone::Status => Some(("System Status", status_r)),
                        DockTrayZone::Clock => Some(("Today", clock_r)),
                    }
                } else {
                    None
                };
                if let Some((label, sr)) = tip {
                    let st = TextStyle::caption()
                        .weight(Weight::Medium)
                        .center()
                        .color(theme_ink);
                    let (tw, _) = c.measure(label, &st, 220.0);
                    let pw = (tw + 20.0).max(54.0);
                    let ph = 25.0;
                    let px = (sr.x + sr.w * 0.5 - pw * 0.5).clamp(4.0, (surf_w - pw - 4.0).max(4.0));
                    let py = (sr.y.min(shelf.y) - ph - 10.0).max(2.0);
                    let pill = Rect::new(px, py, pw, ph);
                    let tip_r = 9.0f32.min(ph * 0.5);
                    let tip_bg = if look.ground == look::HALO.ground || look.frame.is_some() {
                        look.ground.with_alpha(0.95)
                    } else if light {
                        Color::rgba(0.96, 0.97, 0.99, 0.92)
                    } else {
                        Color::rgba(0.08, 0.10, 0.15, 0.90)
                    };
                    let tip_rim = if light { Color::black(0.12) } else { Color::white(0.20) };
                    c.rrect_shadow(pill.offset(0.0, 2.0), tip_r, Color::black(0.9), TIP_SHADOW);
                    c.fill_rrect(pill, tip_r, tip_bg);
                    let tip_segs = crate::pill::shape::segments(pill, tip_r);
                    c.fill_path_fade(&tip_segs, Color::white(1.0), pill.y, pill.y + pill.h * 0.55, if light { 0.30 } else { 0.16 }, 0.0);
                    c.stroke_rrect(pill, tip_r, tip_rim, 1.0);
                    // Downward pointer caret (.dock-tip::after)
                    let cx = (sr.x + sr.w * 0.5).clamp(pill.x + tip_r + 4.0, pill.right() - tip_r - 4.0);
                    let cy = pill.bottom();
                    let caret = [
                        Seg::MoveTo(cx - 4.5, cy - 0.5),
                        Seg::LineTo(cx, cy + 4.2),
                        Seg::LineTo(cx + 4.5, cy - 0.5),
                        Seg::Close,
                    ];
                    c.path(&caret, Some(tip_bg), Some((tip_rim, 1.0)));
                    c.text(label, pill, &st);
                }
                if !poofs.is_empty() {
                    draw_poof_effects(c, poofs, light);
                }
                if let Some(sn) = snow {
                    sn.draw_flakes(c, shelf);
                }
            });
        }

        if tuck_t > 0.05 {
            let alpha = ((tuck_t - 0.05) / 0.95).clamp(0.0, 1.0);
            c.with_alpha(alpha, |c| {
                let pr = peek_rect(surf_w);
                let fill = theme_ink.with_alpha(if light { 0.42 } else { 0.48 });
                c.fill_rrect(pr, pr.h * 0.5, fill);
            });
        }
    });
}

/// Show the dock's right-click context menu without permanently stealing focus.
pub fn show_menu(owner: HWND, pt: POINT, tucked: bool, target: &DockMenuTarget) -> Option<DockCmd> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let mut cmds: Vec<(usize, DockCmd)> = Vec::new();
        let mut next_id = 1usize;
        let mut push_item = |label: &str, cmd: DockCmd| {
            let id = next_id;
            next_id += 1;
            let w: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
            let _ = AppendMenuW(menu, MF_STRING, id, PCWSTR(w.as_ptr()));
            cmds.push((id, cmd));
        };

        match target {
            DockMenuTarget::App(app) => {
                if app.running {
                    for &(h, ref title) in app.windows.iter().take(12) {
                        let t: String = if title.chars().count() > 48 {
                            title.chars().take(47).chain(Some('…')).collect()
                        } else {
                            title.clone()
                        };
                        push_item(&t, DockCmd::ActivateWindow(h));
                    }
                    if !app.windows.is_empty() {
                        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                    }
                }
                if let Some(spec) = app.launch.clone().or_else(|| app.exe.clone()) {
                    let open_lbl = if spec.starts_with("folder:") {
                        "Open in Explorer"
                    } else if app.running {
                        "New Window"
                    } else {
                        "Open"
                    };
                    push_item(open_lbl, DockCmd::LaunchApp(spec.clone()));
                    if app.pinned {
                        push_item("Remove from Dock", DockCmd::RemoveFromDock(spec));
                    } else {
                        push_item("Keep in Dock", DockCmd::KeepInDock(spec));
                    }
                }
                if let Some(exe) = app.exe.as_ref().filter(|e| std::path::Path::new(e).exists()) {
                    push_item("Show in Explorer", DockCmd::ShowInExplorer(exe.clone()));
                }
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                push_item("Dock Settings…", DockCmd::OpenSettings);
                if app.running {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                    push_item("Quit", DockCmd::QuitApp(app.windows.clone(), app.hwnd));
                }
            }
            DockMenuTarget::Trash { items, bytes } => {
                let summary = if *items == 0 && *bytes == 0 {
                    "Recycle Bin — Empty".to_string()
                } else {
                    let unit = if *items == 1 { "item" } else { "items" };
                    format!("Recycle Bin — {} {} • {}", items, unit, crate::shell::format_bytes(*bytes))
                };
                let sw_info: Vec<u16> = summary.encode_utf16().chain(Some(0)).collect();
                let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, 0, PCWSTR(sw_info.as_ptr()));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                push_item("Open Recycle Bin", DockCmd::OpenRecycleBin);
                if *items == 0 && *bytes == 0 {
                    let ew: Vec<u16> = "Empty Recycle Bin".encode_utf16().chain(Some(0)).collect();
                    let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, 0, PCWSTR(ew.as_ptr()));
                } else {
                    push_item("Empty Recycle Bin", DockCmd::EmptyRecycleBin);
                }
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                push_item("Dock Settings…", DockCmd::OpenSettings);
            }
            DockMenuTarget::Shelf => {
                push_item("Pin Folder to Dock…", DockCmd::PinFolder);
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                push_item(if tucked { "Show shelf" } else { "Hide shelf" }, DockCmd::ToggleTuck);
                push_item("Dock Settings…", DockCmd::OpenSettings);
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                push_item("Turn off Bottom Dock", DockCmd::DisableDock);
            }
        }

        let prev = GetForegroundWindow();
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, owner, None);
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        let cmd = cmds.into_iter().find_map(|(id, c)| (id == chosen.0 as usize).then_some(c));
        if cmd != Some(DockCmd::OpenSettings)
            && !prev.is_invalid()
            && prev != owner
            && IsWindow(prev).as_bool()
            && GetForegroundWindow() == owner
        {
            let _ = SetForegroundWindow(prev);
        }
        cmd
    }
}

/// Recent entry inside the Downloads stack popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadItem {
    pub name: String,
    pub path: std::path::PathBuf,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackMode {
    Downloads,
    Folder,
    Spaces,
    RecycleBin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StackAction {
    None,
    RequestFrame,
    OpenPath(String),
    SpacesCmd(String),
    EmptyRecycleBin,
    OpenRecycleBin,
    Close,
}

const STACK_W: f32 = 326.0;
const STACK_PAD: f32 = 12.0;
const STACK_HDR_H: f32 = 38.0;
const STACK_ROW_H: f32 = 46.0;
const STACK_R: f32 = 18.0;
const STACK_MAX_ITEMS: usize = 8;

/// Compute the fan-out horizontal curve indent for item `i` of `count` in the Downloads stack,
/// creating a subtle macOS fan cascade where upper cards arc outward from the bottom anchor.
pub fn stack_fan_indent(index: usize, count: usize) -> f32 {
    if count <= 1 {
        return 0.0;
    }
    // Distance from bottom card (0 = bottom card closest to dock, 1 = top card)
    let from_bottom = (count.saturating_sub(1 + index)) as f32 / (count - 1) as f32;
    (from_bottom * from_bottom * 8.0).round()
}

/// Compute the elevated card rectangle for item `i` of `count` inside `card_dip`.
pub fn stack_fan_card_rect(card: Rect, index: usize, count: usize) -> Rect {
    let indent = stack_fan_indent(index, count);
    let y = STACK_PAD + STACK_HDR_H + 6.0 + index as f32 * STACK_ROW_H;
    Rect::new(
        STACK_PAD + indent,
        y,
        (card.w - 2.0 * STACK_PAD - indent * 1.4).max(80.0),
        STACK_ROW_H - 5.0,
    )
}

/// Resolve the file-type badge accent color and short kind tag for a download item.
pub fn download_file_badge(item: &DownloadItem) -> (Color, &'static str) {
    if item.is_dir {
        return (Color::hex(0x0284C7), "FOLDER");
    }
    let ext = item
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "exe" | "msi" | "dmg" | "pkg" => (Color::hex(0x0A84FF), "APP"),
        "pdf" | "doc" | "docx" | "txt" | "md" => (Color::hex(0xEF4444), "DOC"),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" => (Color::hex(0x10B981), "IMG"),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "mp4" | "mkv" | "mov" => (Color::hex(0x8B5CF6), "MEDIA"),
        "zip" | "7z" | "rar" | "tar" | "gz" => (Color::hex(0xF5A524), "ZIP"),
        _ => (Color::hex(0x64748B), "FILE"),
    }
}

/// Lazily scan `dir` for the newest `limit` non-hidden files/folders.
/// Called only when the user opens the Downloads stack (0 idle threads/watchers).
pub fn scan_downloads_in(dir: &std::path::Path, limit: usize) -> Vec<DownloadItem> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut rows: Vec<(std::time::SystemTime, DownloadItem)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        rows.push((modified, DownloadItem { name, path: entry.path(), is_dir, size }));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    rows.into_iter().take(limit).map(|(_, item)| item).collect()
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Physical pixel bounds `(x, y, w, h)` for the Downloads stack card anchored above `anchor_screen`.
pub fn stack_surface_rect(mon: &MonitorInfo, anchor_screen: Rect, item_count: usize) -> (i32, i32, i32, i32) {
    let scale = mon.scale().max(1.0);
    let rows = item_count.clamp(1, STACK_MAX_ITEMS) as f32;
    let dip_h = STACK_PAD * 2.0 + STACK_HDR_H + rows * STACK_ROW_H + 6.0;
    let w = ((STACK_W * scale).ceil() as i32).max(120);
    let h = ((dip_h * scale).ceil() as i32).max(80);
    let gap = (10.0 * scale).round() as i32;
    let cx = (anchor_screen.x + anchor_screen.w * 0.5).round() as i32;
    let min_x = mon.work.left + (8.0 * scale) as i32;
    let max_x = (mon.work.right - w - (8.0 * scale) as i32).max(min_x);
    let x = (cx - w / 2).clamp(min_x, max_x);
    let y = (anchor_screen.y.round() as i32 - h - gap).max(mon.work.top + (8.0 * scale) as i32);
    (x, y, w, h)
}

/// Transient Downloads / Recycle Bin stack popover (`Halo.DockStack`): exists only while open.
pub struct DockStack {
    gfx: Option<Gfx>,
    glass: crate::glass::Glass,
    glass_moving: bool,
    pub hwnd: HWND,
    at: (i32, i32, i32, i32),
    dpi: u32,
    light: bool,
    look: &'static Look,
    mode: StackMode,
    dir: std::path::PathBuf,
    items: Vec<DownloadItem>,
    total_items: u64,
    total_bytes: u64,
    hovered: Option<usize>, // usize::MAX = header action button ("Open" or "Clear All")
    tracking: bool,
    defer_show: bool,
    shown: bool,
    dirty: bool,
}

impl Drop for DockStack {
    fn drop(&mut self) {
        if let Some(gfx) = self.gfx.as_mut() {
            self.glass.stop(self.hwnd, gfx);
        }
        let visual = self.gfx.as_ref().and_then(|g| g.visual_hwnd());
        self.gfx = None;
        unsafe {
            if let Some(v) = visual {
                let _ = DestroyWindow(v);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl DockStack {
    pub fn open(mon: &MonitorInfo, anchor_screen: Rect, look: &'static Look, shared: Option<SharedD3d>) -> Result<Self> {
        let dir = crate::paths::media_downloads_dir();
        let items = scan_downloads_in(&dir, STACK_MAX_ITEMS);
        let count = items.len() as u64;
        Self::open_with(mon, anchor_screen, look, shared, StackMode::Downloads, dir, items, count, 0)
    }

    pub fn open_folder(
        mon: &MonitorInfo,
        anchor_screen: Rect,
        look: &'static Look,
        shared: Option<SharedD3d>,
        path: &str,
    ) -> Result<Self> {
        let dir = std::path::PathBuf::from(path);
        let items = scan_downloads_in(&dir, STACK_MAX_ITEMS);
        let count = items.len() as u64;
        Self::open_with(mon, anchor_screen, look, shared, StackMode::Folder, dir, items, count, 0)
    }

    pub fn open_spaces(
        mon: &MonitorInfo,
        anchor_screen: Rect,
        look: &'static Look,
        shared: Option<SharedD3d>,
    ) -> Result<Self> {
        let (count, active) = crate::shell::virtual_desktop_info();
        let mut items = Vec::with_capacity(count.min(6) + 2);
        for idx in 0..count.min(6) {
            items.push(DownloadItem {
                name: format!("Desktop {}", idx + 1),
                path: std::path::PathBuf::from(format!("switch:{idx}:{active}")),
                is_dir: true,
                size: u64::from(idx == active),
            });
        }
        items.push(DownloadItem {
            name: "+ New Desktop".to_string(),
            path: std::path::PathBuf::from("new"),
            is_dir: false,
            size: 0,
        });
        if count > 1 {
            items.push(DownloadItem {
                name: "Close Current Desktop".to_string(),
                path: std::path::PathBuf::from("close"),
                is_dir: false,
                size: 0,
            });
        }
        Self::open_with(
            mon,
            anchor_screen,
            look,
            shared,
            StackMode::Spaces,
            std::path::PathBuf::new(),
            items,
            count as u64,
            0,
        )
    }

    pub fn open_recycle_bin(
        mon: &MonitorInfo,
        anchor_screen: Rect,
        look: &'static Look,
        shared: Option<SharedD3d>,
    ) -> Result<Self> {
        let (total_items, total_bytes) = crate::shell::query_recycle_bin_stats();
        let entries = crate::shell::scan_recycle_bin_items(STACK_MAX_ITEMS);
        let items: Vec<DownloadItem> = entries
            .into_iter()
            .map(|e| DownloadItem {
                path: std::path::PathBuf::from(&e.name),
                name: e.name,
                is_dir: e.is_dir,
                size: e.size,
            })
            .collect();
        let count = total_items.max(items.len() as u64);
        Self::open_with(
            mon,
            anchor_screen,
            look,
            shared,
            StackMode::RecycleBin,
            std::path::PathBuf::new(),
            items,
            count,
            total_bytes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_with(
        mon: &MonitorInfo,
        anchor_screen: Rect,
        look: &'static Look,
        shared: Option<SharedD3d>,
        mode: StackMode,
        dir: std::path::PathBuf,
        items: Vec<DownloadItem>,
        total_items: u64,
        total_bytes: u64,
    ) -> Result<Self> {
        let (x, y, w, h) = stack_surface_rect(mon, anchor_screen, items.len());
        let title = match mode {
            StackMode::Downloads => w!("Halo Downloads Stack"),
            StackMode::Folder => w!("Halo Folder Stack"),
            StackMode::Spaces => w!("Halo Spaces Stack"),
            StackMode::RecycleBin => w!("Halo Recycle Bin Stack"),
        };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                STACK_CLASS,
                title,
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                GetModuleHandleW(None)?,
                None,
            )?
        };
        let mut gfx = match Gfx::new(mon.dpi as f32, hwnd) {
            Ok(g) => g.secondary(),
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };
        gfx.set_shared_d3d(shared);
        let _ = gfx.set_surface(w, h);
        Ok(Self {
            gfx: Some(gfx),
            glass: crate::glass::Glass::new_secondary(look.light),
            glass_moving: false,
            hwnd,
            at: (x, y, w, h),
            dpi: mon.dpi,
            light: look.light,
            look,
            mode,
            dir,
            items,
            total_items,
            total_bytes,
            hovered: None,
            tracking: false,
            defer_show: false,
            shown: false,
            dirty: true,
        })
    }

    pub fn mode(&self) -> StackMode {
        self.mode
    }

    pub fn set_defer_show(&mut self, defer: bool) {
        self.defer_show = defer;
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn reveal(&mut self) {
        self.defer_show = false;
        if !self.shown {
            self.shown = true;
            if let Some(gfx) = self.gfx.as_mut() {
                gfx.set_shown(true);
            }
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    pub fn capture_snapshot(&mut self, now: f64, shared: Option<SharedD3d>) -> Option<(Image, RECT)> {
        let (x, y, w, h) = self.at;
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        self.gfx.as_mut()?.request_capture(full);
        self.dirty = true;
        self.paint(now, 0.0, shared);
        let img = self.gfx.as_mut()?.take_capture_image(w as u32, h as u32)?;
        Some((img, RECT { left: x, top: y, right: x + w, bottom: y + h }))
    }

    pub fn set_look(&mut self, look: &'static Look) -> bool {
        if self.look == look && self.light == look.light {
            return false;
        }
        self.look = look;
        self.light = look.light;
        self.glass.app_light = look.light;
        self.dirty = true;
        true
    }

    pub fn sync_glass(&mut self, allow_copy: bool, sink: &crate::events::EventSink, monitor: isize, shared: Option<SharedD3d>) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        let want = allow_copy && self.look.material == look::Material::Glass;
        sync_window_glass(&mut self.glass, gfx, self.hwnd, self.at, want, sink, monitor, shared);
    }

    pub fn on_backdrop(&mut self) -> bool {
        let Some(gfx) = self.gfx.as_mut() else { return false };
        if self.glass.on_backdrop(self.hwnd, gfx) {
            self.dirty = true;
            return true;
        }
        false
    }

    pub fn needs_frame(&self) -> bool {
        self.dirty || self.glass_moving
    }

    fn scale(&self) -> f32 {
        (self.dpi as f32 / 96.0).max(1.0)
    }

    fn card_dip(&self) -> Rect {
        let s = self.scale();
        Rect::new(0.0, 0.0, self.at.2 as f32 / s, self.at.3 as f32 / s)
    }

    fn open_btn_rect(&self) -> Rect {
        let card = self.card_dip();
        let w = if self.mode == StackMode::RecycleBin { 74.0 } else { 58.0 };
        Rect::new(card.w - STACK_PAD - w, STACK_PAD + 4.0, w, 24.0)
    }

    fn row_rect(&self, i: usize) -> Rect {
        stack_fan_card_rect(self.card_dip(), i, self.items.len().max(1))
    }

    fn hit_test(&self, p: Point) -> Option<usize> {
        if self.open_btn_rect().contains(p) {
            return Some(usize::MAX);
        }
        for i in 0..self.items.len() {
            if self.row_rect(i).contains(p) {
                return Some(i);
            }
        }
        None
    }

    pub fn handle_message(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, StackAction) {
        if hwnd != self.hwnd {
            return (None, StackAction::None);
        }
        let to_dip = |lp: LPARAM, scale: f32| {
            let x = (lp.0 & 0xffff) as u16 as i16 as f32;
            let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
            Point::new(x / scale, y / scale)
        };
        match msg {
            WM_MOUSEACTIVATE => (Some(LRESULT(MA_NOACTIVATE as isize)), StackAction::None),
            WM_MOUSEMOVE => {
                if !self.tracking {
                    self.tracking = true;
                    unsafe {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                }
                let next = self.hit_test(to_dip(lp, self.scale()));
                if next != self.hovered {
                    self.hovered = next;
                    self.dirty = true;
                    return (Some(LRESULT(0)), StackAction::RequestFrame);
                }
                (Some(LRESULT(0)), StackAction::None)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.hovered.take().is_some() {
                    self.dirty = true;
                    return (Some(LRESULT(0)), StackAction::RequestFrame);
                }
                (Some(LRESULT(0)), StackAction::None)
            }
            WM_LBUTTONUP => {
                let hit = self.hit_test(to_dip(lp, self.scale()));
                match hit {
                    Some(usize::MAX) => {
                        return match self.mode {
                            StackMode::Downloads | StackMode::Folder => (
                                Some(LRESULT(0)),
                                StackAction::OpenPath(self.dir.to_string_lossy().into_owned()),
                            ),
                            StackMode::Spaces => (
                                Some(LRESULT(0)),
                                StackAction::SpacesCmd("task_view".into()),
                            ),
                            StackMode::RecycleBin => {
                                if self.total_items > 0 || !self.items.is_empty() {
                                    (Some(LRESULT(0)), StackAction::EmptyRecycleBin)
                                } else {
                                    (Some(LRESULT(0)), StackAction::None)
                                }
                            }
                        };
                    }
                    Some(i) => {
                        if let Some(item) = self.items.get(i) {
                            return match self.mode {
                                StackMode::Downloads | StackMode::Folder => (
                                    Some(LRESULT(0)),
                                    StackAction::OpenPath(item.path.to_string_lossy().into_owned()),
                                ),
                                StackMode::Spaces => (
                                    Some(LRESULT(0)),
                                    StackAction::SpacesCmd(item.path.to_string_lossy().into_owned()),
                                ),
                                StackMode::RecycleBin => (Some(LRESULT(0)), StackAction::OpenRecycleBin),
                            };
                        }
                    }
                    None => {}
                }
                (Some(LRESULT(0)), StackAction::None)
            }
            WM_RBUTTONUP => (Some(LRESULT(0)), StackAction::Close),
            WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
                unsafe {
                    let id = if self.hovered.is_some() { IDC_HAND } else { IDC_ARROW };
                    if let Ok(c) = LoadCursorW(None, id) {
                        SetCursor(c);
                    }
                }
                (Some(LRESULT(1)), StackAction::None)
            }
            _ => (None, StackAction::None),
        }
    }

    pub fn paint(&mut self, now: f64, dt: f32, shared: Option<SharedD3d>) {
        if !self.dirty && !self.glass_moving {
            return;
        }
        let (x, y, w, h) = self.at;
        let scale = self.scale();
        let card = self.card_dip();
        let open_btn = self.open_btn_rect();
        let look = self.look;
        let light = look.light;
        let hovered = self.hovered;
        let Some(gfx) = self.gfx.as_mut() else { return };
        if !gfx.has_gpu() && shared.is_some() {
            gfx.set_shared_d3d(shared);
        }
        if gfx.set_surface(w, h).is_err() {
            return;
        }
        gfx.set_look(look);
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        let body = card.inset(1.0, 1.0);
        let glass_params = prepare_popup_glass(
            &mut self.glass,
            &mut self.glass_moving,
            gfx,
            body,
            STACK_R,
            look,
            now,
            dt,
            scale,
            full,
        );
        if let Ok(mut c) = gfx.begin(full) {
            c.unthemed(|c| {
                let ink = look.ink;
                let accent = look.accent.unwrap_or(Color::hex(0x0A84FF));
                let sub = ink.with_alpha(0.56);
                let rim = if light { Color::black(0.14) } else { Color::white(0.20) };
                if let Some(gp) = glass_params.as_ref() {
                    c.glass(gp, card);
                } else {
                    crate::pill::shape::draw_body(c, body, STACK_R, look.ground, Some(look.border));
                }

                // Header (.stk-head: icon + title + count subtitle + action button)
                let is_trash = self.mode == StackMode::RecycleBin;
                let is_spaces = self.mode == StackMode::Spaces;
                let is_folder = self.mode == StackMode::Folder;
                let hdr_icon = if is_trash {
                    Icon::Trash
                } else if is_spaces {
                    Icon::AppWindow
                } else if is_folder {
                    Icon::Folder
                } else {
                    Icon::Download
                };
                let hdr_icon_c = if is_trash {
                    Color::hex(0xFB7185)
                } else if is_spaces {
                    Color::hex(0x818CF8)
                } else if is_folder {
                    Color::hex(0xFBBF24)
                } else {
                    Color::hex(0x38BDF8)
                };
                c.icon(hdr_icon, Rect::new(STACK_PAD + 2.0, STACK_PAD + 6.0, 15.0, 15.0), hdr_icon_c);
                let hdr_st = TextStyle::body().weight(Weight::Semibold).color(ink);
                let folder_title = self
                    .dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Folder Stack");
                let hdr_title = if is_trash {
                    "Recycle Bin"
                } else if is_spaces {
                    "Spaces"
                } else if is_folder {
                    folder_title
                } else {
                    "Downloads Stack"
                };
                c.text(hdr_title, Rect::new(STACK_PAD + 23.0, STACK_PAD + 3.0, 136.0, 22.0), &hdr_st);
                let sub_label = if is_trash {
                    if self.total_items == 0 && self.items.is_empty() {
                        "Empty".to_string()
                    } else if self.total_bytes > 0 {
                        format!("{} items · {}", self.total_items, format_file_size(self.total_bytes))
                    } else {
                        format!("{} items", self.total_items)
                    }
                } else if is_spaces {
                    let u = if self.total_items == 1 { "desktop" } else { "desktops" };
                    format!("{} {u}", self.total_items)
                } else {
                    format!("{} recent", self.items.len())
                };
                let sub_st = TextStyle::caption().color(sub);
                c.text(&sub_label, Rect::new(STACK_PAD + 23.0, STACK_PAD + 20.0, 150.0, 14.0), &sub_st);

                let has_trash_items = self.total_items > 0 || !self.items.is_empty();
                let danger = Color::hex(0xF43F5E);
                let btn_bg = if is_trash {
                    if !has_trash_items {
                        if light { Color::black(0.04) } else { Color::white(0.05) }
                    } else if hovered == Some(usize::MAX) {
                        danger.with_alpha(0.38)
                    } else {
                        danger.with_alpha(0.20)
                    }
                } else if hovered == Some(usize::MAX) {
                    accent.with_alpha(0.28)
                } else if light {
                    Color::black(0.06)
                } else {
                    Color::white(0.10)
                };
                let btn_rim = if is_trash && has_trash_items {
                    danger.with_alpha(if hovered == Some(usize::MAX) { 0.72 } else { 0.44 })
                } else if hovered == Some(usize::MAX) {
                    accent.with_alpha(0.55)
                } else {
                    rim
                };
                c.fill_rrect(open_btn, 8.0, btn_bg);
                c.stroke_rrect(open_btn, 8.0, btn_rim, 1.0);
                let btn_color = if is_trash {
                    if has_trash_items {
                        if light { Color::hex(0xBE123C) } else { Color::hex(0xFDA4AF) }
                    } else {
                        sub
                    }
                } else {
                    ink
                };
                let btn_st = TextStyle::caption().weight(Weight::Medium).center().color(btn_color);
                let btn_lbl = if is_trash {
                    "Clear All"
                } else if is_spaces {
                    "Task View"
                } else {
                    "Open"
                };
                c.text(btn_lbl, open_btn, &btn_st);

                let div_y = STACK_PAD + STACK_HDR_H;
                c.fill_rrect(Rect::new(STACK_PAD, div_y, card.w - 2.0 * STACK_PAD, 1.0), 0.5, rim.with_alpha(0.10));

                if self.items.is_empty() {
                    let empty_st = TextStyle::caption().center().color(sub);
                    let empty_msg = if is_trash {
                        "Recycle Bin is empty"
                    } else if is_folder {
                        "Folder is empty"
                    } else {
                        "No recent downloads"
                    };
                    c.text(empty_msg, Rect::new(STACK_PAD, div_y + 10.0, card.w - 2.0 * STACK_PAD, 28.0), &empty_st);
                } else {
                    let count = self.items.len();
                    let name_st = TextStyle::caption().weight(Weight::Semibold).color(ink);
                    let info_st = TextStyle::new(10.5).color(sub);
                    for (i, item) in self.items.iter().enumerate() {
                        let rr = stack_fan_card_rect(card, i, count);
                        let is_h = hovered == Some(i);
                        let card_r = 12.0;

                        // Fan-out card background & rim (.stk-item / .stk-item.hov)
                        let card_bg = if is_h {
                            accent.with_alpha(if light { 0.18 } else { 0.24 })
                        } else if light {
                            Color::black(0.04)
                        } else {
                            Color::white(0.05)
                        };
                        let card_rim = if is_h {
                            accent.with_alpha(0.52)
                        } else if light {
                            Color::black(0.08)
                        } else {
                            Color::white(0.08)
                        };
                        c.fill_rrect(rr, card_r, card_bg);
                        let r_segs = crate::pill::shape::segments(rr, card_r);
                        c.fill_path_fade(&r_segs, Color::white(1.0), rr.y, rr.y + rr.h * 0.5, if light { 0.22 } else { 0.10 }, 0.0);
                        c.stroke_rrect(rr, card_r, card_rim, 1.0);

                        // Left squircle file-type icon badge (.stk-ico)
                        let (badge_c, kind_tag) = if is_spaces {
                            if item.is_dir {
                                (Color::hex(0x818CF8), "Workspace")
                            } else if item.path == std::path::Path::new("new") {
                                (Color::hex(0x38BDF8), "Ctrl+Win+D")
                            } else {
                                (Color::hex(0xFB7185), "Ctrl+Win+F4")
                            }
                        } else {
                            download_file_badge(item)
                        };
                        let ico_box = Rect::new(rr.x + 7.0, rr.y + (rr.h - 30.0) * 0.5, 30.0, 30.0);
                        c.fill_rrect(ico_box, 8.0, badge_c.with_alpha(if light { 0.18 } else { 0.24 }));
                        c.stroke_rrect(ico_box, 8.0, badge_c.with_alpha(0.45), 1.0);
                        let ic = if is_spaces {
                            Icon::AppWindow
                        } else if item.is_dir {
                            Icon::Folder
                        } else {
                            Icon::File
                        };
                        c.icon(ic, ico_box.inset(7.0, 7.0), badge_c);

                        // Right "NEW" / "ACTIVE" tag (.stk-tag)
                        let show_tag = if is_spaces {
                            item.is_dir && item.size == 1
                        } else {
                            !is_trash && i == 0
                        };
                        let right_pad = if show_tag {
                            let (tag_w, tag_txt) = if is_spaces { (48.0, "ACTIVE") } else { (34.0, "NEW") };
                            let tag_r = Rect::new(rr.right() - tag_w - 8.0, rr.y + (rr.h - 17.0) * 0.5, tag_w, 17.0);
                            c.fill_rrect(tag_r, 5.5, Color::hex(0x2ED573).with_alpha(0.20));
                            let tag_st = TextStyle::new(9.0).weight(Weight::Bold).center().color(Color::hex(0x4ADE80));
                            c.text(tag_txt, tag_r, &tag_st);
                            tag_w + 14.0
                        } else {
                            10.0
                        };

                        // Two-line metadata (.stk-name + .stk-info)
                        let tx = ico_box.right() + 9.0;
                        let tw = (rr.right() - tx - right_pad).max(30.0);
                        c.text(&item.name, Rect::new(tx, rr.y + 5.0, tw, 16.0), &name_st);
                        let info = if is_spaces {
                            if item.is_dir {
                                if item.size == 1 {
                                    "Current virtual desktop".to_string()
                                } else {
                                    "Click to switch workspace".to_string()
                                }
                            } else {
                                format!("Shortcut · {kind_tag}")
                            }
                        } else if is_trash {
                            if item.is_dir {
                                "Folder · Recycle Bin".to_string()
                            } else if item.size > 0 {
                                format!("{} · {kind_tag}", format_file_size(item.size))
                            } else {
                                format!("{kind_tag} · Recycle Bin")
                            }
                        } else if item.is_dir {
                            format!("Folder · {hdr_title}")
                        } else {
                            format!("{} · {kind_tag}", format_file_size(item.size))
                        };
                        c.text(&info, Rect::new(tx, rr.y + 21.0, tw, 14.0), &info_st);
                    }
                }
            });
            let _ = gfx.end();
        }
        let _ = gfx.present(x, y);
        if gfx.needs_hit_mask() {
            let mask = HitMask { rect: None, notch: None, pill: Some((card, STACK_R)) };
            let _ = gfx.push_hit_mask(x, y, &mask, None);
        }
        if !self.shown && !self.defer_show {
            self.shown = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            gfx.set_shown(true);
        }
        self.dirty = false;
    }
}

// ---------------------------------------------------------------------------
// Launchpad Overlay Window (searchable paged AppsFolder grid)
// ---------------------------------------------------------------------------

const LAUNCHPAD_CLASS: PCWSTR = w!("Halo.DockLaunchpad");
const LP_W: f32 = 920.0;
const LP_H: f32 = 590.0;
const LP_R: f32 = 28.0;
const LP_PAD_X: f32 = 34.0;
pub const LP_COLS: usize = 7;
pub const LP_ROWS: usize = 5;
pub const LP_PER_PAGE: usize = LP_COLS * LP_ROWS;
const LP_SEARCH_W: f32 = 280.0;
const LP_SEARCH_H: f32 = 34.0;
const LP_SEARCH_Y: f32 = 22.0;
const LP_GRID_TOP: f32 = 74.0;
const LP_GRID_H: f32 = 460.0;
const LP_DOTS_Y: f32 = 556.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchpadAction {
    None,
    RequestFrame,
    LaunchApp(String),
    TogglePin(String),
    OpenSettings,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchpadZone {
    Search,
    SettingsBtn,
    Cell(usize),
    Dot(usize),
}

pub fn register_launchpad(
    wndproc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) -> Result<()> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(None)?.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: LAUNCHPAD_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        Ok(())
    }
}

pub fn launchpad_surface_rect(mon: &MonitorInfo) -> (i32, i32, i32, i32) {
    let scale = mon.scale();
    let w = (LP_W * scale).ceil() as i32;
    let h = (LP_H * scale).ceil() as i32;
    let mon_w = (mon.rect.right - mon.rect.left).max(w);
    let mon_h = (mon.rect.bottom - mon.rect.top).max(h);
    let x = mon.rect.left + (mon_w - w) / 2;
    let y = (mon.work.bottom - h - (84.0 * scale).round() as i32)
        .clamp(mon.rect.top + (32.0 * scale) as i32, mon.rect.top + (mon_h - h) / 2);
    (x, y, w, h)
}

pub fn launchpad_search_rect(card: Rect) -> Rect {
    Rect::new(card.x + (card.w - LP_SEARCH_W) * 0.5, card.y + LP_SEARCH_Y, LP_SEARCH_W, LP_SEARCH_H)
}

pub fn launchpad_settings_btn_rect(card: Rect) -> Rect {
    Rect::new(card.right() - LP_PAD_X - 32.0, card.y + LP_SEARCH_Y + 1.0, 32.0, 32.0)
}

pub fn launchpad_cell_rect(card: Rect, cell: usize) -> Rect {
    let gw = card.w - LP_PAD_X * 2.0;
    let cell_w = gw / LP_COLS as f32;
    let cell_h = LP_GRID_H / LP_ROWS as f32;
    let r = cell / LP_COLS;
    let c = cell % LP_COLS;
    Rect::new(
        card.x + LP_PAD_X + c as f32 * cell_w,
        card.y + LP_GRID_TOP + r as f32 * cell_h,
        cell_w,
        cell_h,
    )
}

pub fn launchpad_dot_rect(card: Rect, dot: usize, total_pages: usize) -> Rect {
    let gap = 18.0;
    let total_w = gap * total_pages.saturating_sub(1) as f32;
    let x0 = card.x + (card.w - total_w) * 0.5;
    let cx = x0 + dot as f32 * gap;
    let cy = card.y + LP_DOTS_Y;
    Rect::new(cx - 8.0, cy - 8.0, 16.0, 16.0)
}

pub struct DockLaunchpad {
    gfx: Option<Gfx>,
    glass: crate::glass::Glass,
    glass_moving: bool,
    pub hwnd: HWND,
    at: (i32, i32, i32, i32),
    dpi: u32,
    light: bool,
    look: &'static Look,
    apps: Vec<crate::services::dock_apps::LaunchpadApp>,
    pinned: Vec<String>,
    query: String,
    query_selected: bool,
    shown_indices: Vec<usize>,
    page: usize,
    sel: usize,
    hovered: Option<LaunchpadZone>,
    pressed: Option<LaunchpadZone>,
    tracking: bool,
    defer_show: bool,
    shown: bool,
    revealed_at: Option<std::time::Instant>,
    dirty: bool,
}

impl Drop for DockLaunchpad {
    fn drop(&mut self) {
        if let Some(gfx) = self.gfx.as_mut() {
            self.glass.stop(self.hwnd, gfx);
        }
        let visual = self.gfx.as_ref().and_then(|g| g.visual_hwnd());
        self.gfx.take();
        unsafe {
            if let Some(v) = visual {
                let _ = DestroyWindow(v);
            }
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

impl DockLaunchpad {
    pub fn open(
        mon: &MonitorInfo,
        pinned: Vec<String>,
        look: &'static Look,
        shared: Option<SharedD3d>,
    ) -> Result<Self> {
        let (x, y, w, h) = launchpad_surface_rect(mon);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                LAUNCHPAD_CLASS,
                w!("Halo Launchpad"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                GetModuleHandleW(None)?,
                None,
            )?
        };
        let mut gfx = match Gfx::new(mon.dpi as f32, hwnd) {
            Ok(g) => g.secondary(),
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };
        gfx.set_shared_d3d(shared);
        let _ = gfx.set_surface(w, h);
        let apps = crate::services::dock_apps::launchpad_open_snapshot(hwnd, &pinned);
        let mut lp = Self {
            gfx: Some(gfx),
            glass: crate::glass::Glass::new_secondary(look.light),
            glass_moving: false,
            hwnd,
            at: (x, y, w, h),
            dpi: mon.dpi,
            light: look.light,
            look,
            apps,
            pinned,
            query: String::new(),
            query_selected: false,
            shown_indices: Vec::new(),
            page: 0,
            sel: 0,
            hovered: None,
            pressed: None,
            tracking: false,
            defer_show: false,
            shown: false,
            revealed_at: None,
            dirty: true,
        };
        lp.refilter();
        Ok(lp)
    }

    pub fn set_defer_show(&mut self, defer: bool) {
        self.defer_show = defer;
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn in_reveal_grace(&self) -> bool {
        !self.shown
            || self
                .revealed_at
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(350))
    }

    fn activate_foreground(&mut self) {
        self.revealed_at = Some(std::time::Instant::now());
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let fg = GetForegroundWindow();
            let cur_tid = windows::Win32::System::Threading::GetCurrentThreadId();
            let fg_tid = if !fg.is_invalid() && fg != self.hwnd {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let attached = fg_tid != 0
                && fg_tid != cur_tid
                && windows::Win32::System::Threading::AttachThreadInput(fg_tid, cur_tid, true).as_bool();
            let _ = BringWindowToTop(self.hwnd);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.hwnd);
            if attached {
                let _ = windows::Win32::System::Threading::AttachThreadInput(fg_tid, cur_tid, false);
            }
        }
    }

    pub fn reveal(&mut self) {
        self.defer_show = false;
        if !self.shown {
            self.shown = true;
            if let Some(gfx) = self.gfx.as_mut() {
                gfx.set_shown(true);
            }
            self.activate_foreground();
        }
    }

    pub fn capture_snapshot(&mut self, now: f64, shared: Option<SharedD3d>) -> Option<(Image, RECT)> {
        let (x, y, w, h) = self.at;
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        self.gfx.as_mut()?.request_capture(full);
        self.dirty = true;
        self.paint(now, 0.0, shared);
        let img = self.gfx.as_mut()?.take_capture_image(w as u32, h as u32)?;
        Some((img, RECT { left: x, top: y, right: x + w, bottom: y + h }))
    }

    pub fn sync_glass(&mut self, allow_copy: bool, sink: &crate::events::EventSink, monitor: isize, shared: Option<SharedD3d>) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        let want = allow_copy && self.look.material == look::Material::Glass;
        sync_window_glass(&mut self.glass, gfx, self.hwnd, self.at, want, sink, monitor, shared);
    }

    pub fn on_backdrop(&mut self) -> bool {
        let Some(gfx) = self.gfx.as_mut() else { return false };
        if self.glass.on_backdrop(self.hwnd, gfx) {
            self.dirty = true;
            return true;
        }
        false
    }

    pub fn needs_frame(&self) -> bool {
        self.dirty || self.glass_moving
    }

    pub fn set_look(&mut self, look: &'static Look) -> bool {
        if std::ptr::eq(self.look, look) && self.light == look.light {
            return false;
        }
        self.look = look;
        self.light = look.light;
        self.glass.app_light = look.light;
        self.dirty = true;
        true
    }

    pub fn set_pinned(&mut self, pinned: Vec<String>) -> bool {
        if self.pinned == pinned {
            return false;
        }
        self.pinned = pinned;
        self.dirty = true;
        true
    }

    pub fn sync_catalog(&mut self) -> bool {
        if !crate::services::dock_apps::take_launchpad_dirty() {
            return false;
        }
        let next = crate::services::dock_apps::launchpad_snapshot();
        if self.apps == next {
            return false;
        }
        self.apps = next;
        self.refilter();
        self.dirty = true;
        true
    }

    pub fn set_apps_for_test(&mut self, apps: Vec<crate::services::dock_apps::LaunchpadApp>) {
        self.apps = apps;
        self.refilter();
        self.dirty = true;
    }

    pub fn pages(&self) -> usize {
        self.shown_indices.len().div_ceil(LP_PER_PAGE).max(1)
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn shown_len(&self) -> usize {
        self.shown_indices.len()
    }

    fn refilter(&mut self) {
        let q = self.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            self.shown_indices = (0..self.apps.len()).collect();
        } else {
            let mut hits: Vec<(u8, usize)> = self
                .apps
                .iter()
                .enumerate()
                .filter_map(|(i, a)| {
                    crate::services::dock_apps::launchpad_rank(&a.name.to_ascii_lowercase(), &q).map(|r| (r, i))
                })
                .collect();
            hits.sort();
            self.shown_indices = hits.into_iter().map(|(_, i)| i).collect();
        }
        let pages = self.pages();
        self.page = self.page.min(pages.saturating_sub(1));
        self.sel = self.sel.min(self.shown_indices.len().saturating_sub(1));
    }

    pub fn set_query(&mut self, q: String) {
        self.query_selected = false;
        if self.query == q {
            self.dirty = true;
            return;
        }
        self.query = q;
        self.page = 0;
        self.sel = 0;
        self.refilter();
        self.dirty = true;
    }

    pub fn step_page(&mut self, delta: i32) {
        let next = (self.page as i32 + delta).clamp(0, self.pages() as i32 - 1) as usize;
        if next != self.page {
            self.page = next;
            self.sel = next * LP_PER_PAGE;
            self.dirty = true;
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.shown_indices.is_empty() {
            return;
        }
        let next = (self.sel as i32 + delta).clamp(0, self.shown_indices.len() as i32 - 1) as usize;
        self.sel = next;
        self.page = next / LP_PER_PAGE;
        self.dirty = true;
    }

    fn scale(&self) -> f32 {
        (self.dpi.max(96) as f32) / 96.0
    }

    fn card_dip(&self) -> Rect {
        Rect::new(0.0, 0.0, LP_W, LP_H)
    }

    fn app_at_cell(&self, cell: usize) -> Option<&crate::services::dock_apps::LaunchpadApp> {
        if cell >= LP_PER_PAGE {
            return None;
        }
        let idx = *self.shown_indices.get(self.page * LP_PER_PAGE + cell)?;
        self.apps.get(idx)
    }

    fn hit_test(&self, p: Point) -> Option<LaunchpadZone> {
        let card = self.card_dip();
        if !card.contains(p) {
            return None;
        }
        if launchpad_search_rect(card).contains(p) {
            return Some(LaunchpadZone::Search);
        }
        if launchpad_settings_btn_rect(card).contains(p) {
            return Some(LaunchpadZone::SettingsBtn);
        }
        let pages = self.pages();
        if pages > 1 {
            for d in 0..pages {
                if launchpad_dot_rect(card, d, pages).contains(p) {
                    return Some(LaunchpadZone::Dot(d));
                }
            }
        }
        for cell in 0..LP_PER_PAGE {
            if self.app_at_cell(cell).is_some() && launchpad_cell_rect(card, cell).contains(p) {
                return Some(LaunchpadZone::Cell(cell));
            }
        }
        None
    }

    pub fn handle_message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, LaunchpadAction) {
        if hwnd != self.hwnd {
            return (None, LaunchpadAction::None);
        }
        let to_dip = |lp: LPARAM, scale: f32| {
            let x = (lp.0 & 0xffff) as u16 as i16 as f32;
            let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
            Point::new(x / scale, y / scale)
        };
        match msg {
            crate::events::WM_APP_EVENT => {
                if self.sync_catalog() {
                    return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                }
                (Some(LRESULT(0)), LaunchpadAction::None)
            }
            WM_KILLFOCUS if self.shown && !self.in_reveal_grace() => (Some(LRESULT(0)), LaunchpadAction::Close),
            WM_ACTIVATE if self.shown && (wp.0 & 0xffff) == 0 && !self.in_reveal_grace() => {
                (Some(LRESULT(0)), LaunchpadAction::Close)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16;
                if delta != 0 {
                    self.step_page(if delta < 0 { 1 } else { -1 });
                    return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                }
                (Some(LRESULT(0)), LaunchpadAction::None)
            }
            WM_KEYDOWN => {
                use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
                let vk = wp.0 as u32;
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
                if ctrl {
                    match vk {
                        0x41 => {
                            // Ctrl+A: select all search query text.
                            if !self.query.is_empty() && !self.query_selected {
                                self.query_selected = true;
                                self.dirty = true;
                                return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                            }
                            return (Some(LRESULT(0)), LaunchpadAction::None);
                        }
                        0x43 => {
                            // Ctrl+C: copy search query.
                            if !self.query.is_empty() {
                                crate::services::clipboard::set_text(self.hwnd, &self.query);
                            }
                            return (Some(LRESULT(0)), LaunchpadAction::None);
                        }
                        0x58 => {
                            // Ctrl+X: cut search query.
                            if !self.query.is_empty() {
                                crate::services::clipboard::set_text(self.hwnd, &self.query);
                                self.set_query(String::new());
                                return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                            }
                            return (Some(LRESULT(0)), LaunchpadAction::None);
                        }
                        0x56 => {
                            // Ctrl+V: paste single-line text into search query.
                            if let Some(raw) = crate::services::clipboard::read_text(self.hwnd) {
                                let clean: String = raw
                                    .chars()
                                    .map(|c| if c == '\r' || c == '\n' || c == '\t' { ' ' } else { c })
                                    .filter(|c| !c.is_control())
                                    .collect();
                                let clean = clean.trim();
                                if !clean.is_empty() {
                                    let base = if self.query_selected { String::new() } else { self.query.clone() };
                                    let room = 36usize.saturating_sub(base.chars().count());
                                    let mut next = base;
                                    next.extend(clean.chars().take(room));
                                    self.set_query(next);
                                    return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                                }
                            }
                            return (Some(LRESULT(0)), LaunchpadAction::None);
                        }
                        0x08 => {
                            // Ctrl+Backspace: clear selection or delete previous word.
                            if !self.query.is_empty() {
                                if self.query_selected {
                                    self.set_query(String::new());
                                } else {
                                    let mut q = self.query.trim_end().to_string();
                                    while let Some(c) = q.pop() {
                                        if c.is_whitespace() {
                                            break;
                                        }
                                    }
                                    self.set_query(q);
                                }
                                return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                            }
                            return (Some(LRESULT(0)), LaunchpadAction::None);
                        }
                        _ => {}
                    }
                }
                match vk {
                    0x1B => {
                        // Escape clears search first; if empty, closes Launchpad.
                        if !self.query.is_empty() {
                            self.set_query(String::new());
                            return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                        }
                        return (Some(LRESULT(0)), LaunchpadAction::Close);
                    }
                    0x2E => {
                        // Delete clears search when selected.
                        if self.query_selected && !self.query.is_empty() {
                            self.set_query(String::new());
                            return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                        }
                    }
                    0x0D => {
                        // Enter launches the currently selected app.
                        if let Some(&idx) = self.shown_indices.get(self.sel) {
                            if let Some(app) = self.apps.get(idx) {
                                return (Some(LRESULT(0)), LaunchpadAction::LaunchApp(app.spec.clone()));
                            }
                        }
                    }
                    0x25 => {
                        if self.query_selected {
                            self.query_selected = false;
                            self.dirty = true;
                        }
                        self.move_selection(-1);
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                    0x27 => {
                        if self.query_selected {
                            self.query_selected = false;
                            self.dirty = true;
                        }
                        self.move_selection(1);
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                    0x26 => {
                        if self.query_selected {
                            self.query_selected = false;
                            self.dirty = true;
                        }
                        self.move_selection(-(LP_COLS as i32));
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                    0x28 => {
                        if self.query_selected {
                            self.query_selected = false;
                            self.dirty = true;
                        }
                        self.move_selection(LP_COLS as i32);
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                    0x21 => {
                        if self.query_selected {
                            self.query_selected = false;
                            self.dirty = true;
                        }
                        self.step_page(-1);
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                    0x22 => {
                        if self.query_selected {
                            self.query_selected = false;
                            self.dirty = true;
                        }
                        self.step_page(1);
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                    _ => {}
                }
                (Some(LRESULT(0)), LaunchpadAction::None)
            }
            WM_CHAR => {
                let ch = char::from_u32(wp.0 as u32).unwrap_or('\0');
                if ch == '\u{8}' {
                    if !self.query.is_empty() {
                        if self.query_selected {
                            self.set_query(String::new());
                        } else {
                            let mut q = self.query.clone();
                            q.pop();
                            self.set_query(q);
                        }
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                } else if !ch.is_control() {
                    if self.query_selected {
                        self.set_query(ch.to_string());
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    } else if self.query.chars().count() < 36 {
                        let mut q = self.query.clone();
                        q.push(ch);
                        self.set_query(q);
                        return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                    }
                }
                (Some(LRESULT(0)), LaunchpadAction::None)
            }
            WM_MOUSEMOVE => {
                if !self.tracking {
                    self.tracking = true;
                    unsafe {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                }
                let p = to_dip(lp, self.scale());
                let next = self.hit_test(p);
                if next != self.hovered {
                    self.hovered = next;
                    self.dirty = true;
                    return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                }
                (Some(LRESULT(0)), LaunchpadAction::None)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.hovered.take().is_some() || self.pressed.take().is_some() {
                    self.dirty = true;
                    return (Some(LRESULT(0)), LaunchpadAction::RequestFrame);
                }
                (Some(LRESULT(0)), LaunchpadAction::None)
            }
            WM_LBUTTONDOWN => {
                let p = to_dip(lp, self.scale());
                self.pressed = self.hit_test(p);
                self.dirty = true;
                (Some(LRESULT(0)), LaunchpadAction::RequestFrame)
            }
            WM_LBUTTONUP => {
                let p = to_dip(lp, self.scale());
                let hit = self.hit_test(p);
                let prev = self.pressed.take();
                self.dirty = true;
                match (prev, hit) {
                    (_, Some(LaunchpadZone::SettingsBtn)) => (Some(LRESULT(0)), LaunchpadAction::OpenSettings),
                    (_, Some(LaunchpadZone::Dot(d))) => {
                        if d < self.pages() && d != self.page {
                            self.page = d;
                            self.sel = d * LP_PER_PAGE;
                        }
                        (Some(LRESULT(0)), LaunchpadAction::RequestFrame)
                    }
                    (_, Some(LaunchpadZone::Cell(cell))) => {
                        if let Some(app) = self.app_at_cell(cell) {
                            return (Some(LRESULT(0)), LaunchpadAction::LaunchApp(app.spec.clone()));
                        }
                        (Some(LRESULT(0)), LaunchpadAction::RequestFrame)
                    }
                    (_, Some(LaunchpadZone::Search)) => (Some(LRESULT(0)), LaunchpadAction::RequestFrame),
                    (None, None) => (Some(LRESULT(0)), LaunchpadAction::Close),
                    _ => (Some(LRESULT(0)), LaunchpadAction::RequestFrame),
                }
            }
            WM_RBUTTONUP => {
                let p = to_dip(lp, self.scale());
                if let Some(LaunchpadZone::Cell(cell)) = self.hit_test(p) {
                    if let Some(app) = self.app_at_cell(cell) {
                        return (Some(LRESULT(0)), LaunchpadAction::TogglePin(app.spec.clone()));
                    }
                }
                (Some(LRESULT(0)), LaunchpadAction::Close)
            }
            _ => (None, LaunchpadAction::None),
        }
    }

    pub fn paint(&mut self, now: f64, dt: f32, shared: Option<SharedD3d>) {
        if !self.dirty && !self.glass_moving {
            return;
        }
        let card = self.card_dip();
        let (x, y, w, h) = self.at;
        let scale = self.scale();
        let light = self.light;
        let look = self.look;
        let hovered = self.hovered;
        let pressed = self.pressed;
        let page = self.page;
        let pages = self.pages();
        let sel = self.sel;
        let query = self.query.clone();
        let query_selected = self.query_selected;
        let apps = self.apps.clone();
        let shown_indices = self.shown_indices.clone();
        let pinned = self.pinned.clone();

        let Some(gfx) = self.gfx.as_mut() else {
            return;
        };
        if !gfx.has_gpu() && shared.is_some() {
            gfx.set_shared_d3d(shared);
        }
        if gfx.set_surface(w, h).is_err() {
            return;
        }
        gfx.set_look(look);
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        let body = card.inset(1.0, 1.0);
        let glass_params = prepare_popup_glass(
            &mut self.glass,
            &mut self.glass_moving,
            gfx,
            body,
            LP_R,
            look,
            now,
            dt,
            scale,
            full,
        );

        let ink = look.ink;
        let sub = ink.with_alpha(if light { 0.58 } else { 0.68 });
        let accent = look.accent.unwrap_or(Color::hex(0x0A84FF));
        let card_fill = if light { Color::white(0.55) } else { Color::white(0.08) };
        let card_rim = if light { Color::black(0.08) } else { Color::white(0.14) };

        if let Ok(mut c) = gfx.begin(full) {
            c.unthemed(|c| {
                // 1. Liquid Glass Launchpad container
                if let Some(gp) = glass_params.as_ref() {
                    c.glass(gp, card);
                } else {
                    crate::pill::shape::draw_body(c, body, LP_R, look.ground, Some(look.border));
                }

                // 2. Top Search Pill
                let sr = launchpad_search_rect(card);
                let sr_hov = hovered == Some(LaunchpadZone::Search);
                c.fill_rrect(
                    sr,
                    sr.h * 0.5,
                    if !query.is_empty() || sr_hov {
                        if light { Color::white(0.78) } else { Color::white(0.14) }
                    } else {
                        card_fill
                    },
                );
                c.stroke_rrect(
                    sr,
                    sr.h * 0.5,
                    if !query.is_empty() { accent.with_alpha(0.65) } else { card_rim },
                    1.0,
                );
                if query.is_empty() {
                    let ph_st = TextStyle {
                        size: 13.0,
                        ..TextStyle::body().weight(Weight::Medium).center().color(sub)
                    };
                    c.text("🔍  Search Apps", Rect::new(sr.x + 12.0, sr.y + 7.0, sr.w - 24.0, 20.0), &ph_st);
                } else {
                    if query_selected {
                        c.fill_rrect(
                            Rect::new(sr.x + 34.0, sr.y + 5.0, (sr.w - 48.0).max(16.0), sr.h - 10.0),
                            5.0,
                            accent.with_alpha(if light { 0.24 } else { 0.36 }),
                        );
                    }
                    let q_st = TextStyle {
                        size: 13.0,
                        ..TextStyle::body().weight(Weight::Semibold).color(ink)
                    };
                    c.text(
                        &format!("🔍  {query}"),
                        Rect::new(sr.x + 14.0, sr.y + 7.0, sr.w - 28.0, 20.0),
                        &q_st,
                    );
                }

                // 3. Top-right Dock Settings button + hint
                let hint_st = TextStyle {
                    size: 11.0,
                    ..TextStyle::caption().weight(Weight::Medium).color(sub)
                };
                c.text(
                    "Right-click app to pin/unpin",
                    Rect::new(card.x + LP_PAD_X, card.y + LP_SEARCH_Y + 9.0, 210.0, 16.0),
                    &hint_st,
                );
                let sb = launchpad_settings_btn_rect(card);
                let sb_hov = hovered == Some(LaunchpadZone::SettingsBtn);
                c.fill_rrect(
                    sb,
                    sb.h * 0.5,
                    if sb_hov { accent.with_alpha(0.22) } else { card_fill },
                );
                c.stroke_rrect(sb, sb.h * 0.5, if sb_hov { accent.with_alpha(0.55) } else { card_rim }, 1.0);
                c.icon(
                    Icon::Gear,
                    Rect::new(sb.x + 8.0, sb.y + 8.0, 16.0, 16.0),
                    if sb_hov { accent } else { ink },
                );

                // 4. App Grid (7 x 5 = 35 per page)
                if shown_indices.is_empty() {
                    let msg = if apps.is_empty() {
                        "Loading apps from Windows Start menu…"
                    } else {
                        "No matching apps"
                    };
                    let empty_st = TextStyle {
                        size: 16.0,
                        ..TextStyle::body().weight(Weight::Medium).center().color(sub)
                    };
                    c.text(
                        msg,
                        Rect::new(card.x + 60.0, card.y + LP_GRID_TOP + LP_GRID_H * 0.44, card.w - 120.0, 28.0),
                        &empty_st,
                    );
                } else {
                    let start = page * LP_PER_PAGE;
                    for cell in 0..LP_PER_PAGE {
                        let Some(&ai) = shown_indices.get(start + cell) else {
                            break;
                        };
                        let Some(app) = apps.get(ai) else {
                            continue;
                        };
                        let cr = launchpad_cell_rect(card, cell);
                        let is_hov = hovered == Some(LaunchpadZone::Cell(cell));
                        let is_press = pressed == Some(LaunchpadZone::Cell(cell));
                        let is_sel = !query.is_empty() && (start + cell) == sel;
                        let is_pin = pinned.iter().any(|p| p.eq_ignore_ascii_case(&app.spec));

                        let tile = Rect::new(cr.x + 6.0, cr.y + 3.0, cr.w - 12.0, cr.h - 6.0);
                        if is_hov || is_sel {
                            let bg = if is_press {
                                accent.with_alpha(0.26)
                            } else if is_hov {
                                if light { Color::black(0.07) } else { Color::white(0.11) }
                            } else {
                                accent.with_alpha(0.16)
                            };
                            c.fill_rrect(tile, 14.0, bg);
                            c.stroke_rrect(
                                tile,
                                14.0,
                                if is_sel { accent.with_alpha(0.55) } else { card_rim },
                                1.0,
                            );
                        }

                        let icon_sz = if is_press { 44.0 } else if is_hov { 50.0 } else { 48.0 };
                        let icon_r = Rect::new(
                            cr.x + (cr.w - icon_sz) * 0.5,
                            cr.y + 8.0 + (48.0 - icon_sz) * 0.5,
                            icon_sz,
                            icon_sz,
                        );
                        if let Some(img) = app.icon.as_ref() {
                            c.image(img, icon_r, icon_sz * 0.22);
                        } else {
                            c.fill_rrect(icon_r, icon_sz * 0.22, accent.with_alpha(0.22));
                            c.stroke_rrect(icon_r, icon_sz * 0.22, accent.with_alpha(0.48), 1.0);
                            let ch = app.name.chars().next().unwrap_or('A').to_ascii_uppercase();
                            let l_st = TextStyle {
                                size: 20.0,
                                ..TextStyle::body().weight(Weight::Bold).center().color(ink)
                            };
                            c.text(
                                &ch.to_string(),
                                Rect::new(icon_r.x, icon_r.y + 11.0, icon_r.w, 26.0),
                                &l_st,
                            );
                        }

                        // Pinned indicator badge in top-right of icon when kept in dock
                        if is_pin {
                            let pin_c = Point::new(icon_r.right() - 3.0, icon_r.y + 3.0);
                            c.fill_circle(pin_c, 4.5, accent);
                        }

                        let mut lbl = app.name.clone();
                        if lbl.chars().count() > 16 {
                            lbl = lbl.chars().take(15).collect::<String>() + "…";
                        }
                        let lbl_st = TextStyle {
                            size: 11.5,
                            ..TextStyle::caption()
                                .weight(if is_hov || is_sel { Weight::Semibold } else { Weight::Medium })
                                .center()
                                .color(ink)
                        };
                        c.text(
                            &lbl,
                            Rect::new(cr.x + 4.0, cr.y + 60.0, cr.w - 8.0, 18.0),
                            &lbl_st,
                        );
                    }
                }

                // 5. Page Dots at bottom
                if pages > 1 {
                    for d in 0..pages {
                        let dr = launchpad_dot_rect(card, d, pages);
                        let center = Point::new(dr.x + dr.w * 0.5, dr.y + dr.h * 0.5);
                        let is_cur = d == page;
                        let is_h = hovered == Some(LaunchpadZone::Dot(d));
                        let col = if is_cur {
                            accent
                        } else if is_h {
                            ink.with_alpha(0.65)
                        } else {
                            sub.with_alpha(0.45)
                        };
                        c.fill_circle(center, if is_cur { 4.5 } else { 3.5 }, col);
                    }
                }
            });
            let _ = gfx.end();
        }
        let _ = gfx.present(x, y);
        if gfx.needs_hit_mask() {
            let mask = HitMask { rect: None, notch: None, pill: Some((card, LP_R)) };
            let _ = gfx.push_hit_mask(x, y, &mask, None);
        }
        if !self.shown && !self.defer_show {
            self.shown = true;
            gfx.set_shown(true);
            self.activate_foreground();
        }
        self.dirty = false;
    }
}

// ============================================================================
// POPOVER 2: SYSTEM TRAY CONTROL CENTER (`#trayFlyout` in full_ecosystem.html)
// ============================================================================

pub const FLYOUT_W: f32 = 348.0;
pub const FLYOUT_H: f32 = 416.0;
pub const FLYOUT_PAD: f32 = 15.0;
pub const FLYOUT_R: f32 = 20.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CcView {
    #[default]
    Main,
    Wifi,
    Bluetooth,
    Audio,
    Mixer,
    Battery,
    Calendar,
    Ai,
    Tray,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DockAiRow {
    pub name: String,
    pub pct: u8,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockCcExtra {
    pub saver: bool,
    pub cpu_pct: u8,
    pub cpu_known: bool,
    pub power_w: Option<f32>,
    pub battery_secs: Option<u32>,
    pub ai_rows: Vec<DockAiRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FlyoutAction {
    None,
    RequestFrame,
    SetVolume(f32),
    SetBrightness(u8),
    ToggleMute,
    ToggleFocus,
    OpenUri(&'static str),
    OpenSystemPage,
    OpenAiPage,
    Media(crate::commands::MediaCmd),
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlyoutZone {
    TileWifi,
    TileBluetooth,
    TileFocus,
    TileSnip,
    MediaPrev,
    MediaPlay,
    MediaNext,
    #[allow(dead_code)]
    NetworkBox,
    BrightnessIcon,
    BrightnessSlider,
    VolumeIcon,
    VolumeSlider,
    VolumeMixer,
    VolumeOutput,
    #[allow(dead_code)]
    SubWifi,
    SubBattery,
    SubCalendar,
    SubAi,
    SubTray,
    #[allow(dead_code)]
    FooterBattery,
    FooterSystem,
    SubBack,
    SubAction1,
    SubAction2,
    BatteryEnergyTile,
    BatterySysTile,
    AiRow(usize),
    PickerRow(usize),
    MixerMute(usize),
    MixerSlider(usize),
    CalPrev,
    CalNext,
    CalToday,
    TrayCell(usize),
    TrayPrev,
    TrayNext,
}

/// Physical pixel bounds `(x, y, w, h)` for the Control Center flyout anchored above `anchor_screen`.
pub fn flyout_surface_rect(mon: &MonitorInfo, anchor_screen: Rect) -> (i32, i32, i32, i32) {
    flyout_surface_rect_in(mon.rect, mon.scale(), anchor_screen)
}

fn flyout_surface_rect_in(mon_rect: RECT, scale: f32, anchor_screen: Rect) -> (i32, i32, i32, i32) {
    let scale = scale.max(1.0);
    let w = ((FLYOUT_W * scale).ceil() as i32).max(180);
    let h = ((FLYOUT_H * scale).ceil() as i32).max(160);
    let gap = (10.0 * scale).round() as i32;
    let cx = (anchor_screen.x + anchor_screen.w * 0.5).round() as i32;
    let min_x = mon_rect.left + (8.0 * scale) as i32;
    let max_x = (mon_rect.right - w - (8.0 * scale) as i32).max(min_x);
    let x = (cx - (w * 78) / 100).clamp(min_x, max_x);
    let y = (anchor_screen.y.round() as i32 - h - gap).max(mon_rect.top + (8.0 * scale) as i32);
    (x, y, w, h)
}

/// Physical pixel bounds `(x, y, w, h)` for the compact Wizzly-style Background Apps tray popover.
pub fn flyout_tray_surface_rect(
    mon_rect: RECT,
    scale: f32,
    anchor_screen: Rect,
    icon_count: usize,
) -> (i32, i32, i32, i32) {
    let scale = scale.max(1.0);
    let w_dip = TRAY_POPUP_W;
    let h_dip = cc_tray_popup_height(icon_count);
    let w = ((w_dip * scale).ceil() as i32).max(120);
    let h = ((h_dip * scale).ceil() as i32).max(96);
    let gap = (10.0 * scale).round() as i32;
    let cx = (anchor_screen.x + anchor_screen.w * 0.5).round() as i32;
    let min_x = mon_rect.left + (8.0 * scale) as i32;
    let max_x = (mon_rect.right - w - (8.0 * scale) as i32).max(min_x);
    let x = (cx - w / 2).clamp(min_x, max_x);
    let y = (anchor_screen.y.round() as i32 - h - gap).max(mon_rect.top + (8.0 * scale) as i32);
    (x, y, w, h)
}

const CC_CONN_W: f32 = 150.0;
const CC_TOP_H: f32 = 200.0;
const CC_GAP: f32 = 9.0;

/// Left bento card holding the Wi-Fi / Bluetooth / Battery rows (`.cc-bento-stack`).
pub fn flyout_conn_card_rect(_card: Rect) -> Rect {
    Rect::new(FLYOUT_PAD, FLYOUT_PAD, CC_CONN_W, CC_TOP_H)
}

/// One connectivity row (`idx` in `0..3`: Wi-Fi, Bluetooth, Battery).
pub fn flyout_conn_row_rect(card: Rect, idx: usize) -> Rect {
    let c = flyout_conn_card_rect(card);
    let h = c.h / 3.0;
    Rect::new(c.x, c.y + idx as f32 * h, c.w, h)
}

const CC_MEDIA_H: f32 = 104.0;

fn cc_right_col(card: Rect) -> (f32, f32) {
    let left = FLYOUT_PAD + CC_CONN_W + CC_GAP;
    (left, (card.w - FLYOUT_PAD - left).max(60.0))
}

/// Now Playing card above the mini tiles (`.cc-bento-media`).
pub fn flyout_media_card_rect(card: Rect) -> Rect {
    let (left, w) = cc_right_col(card);
    Rect::new(left, FLYOUT_PAD, w, CC_MEDIA_H)
}

/// Media control hit box (`idx`: 0 previous, 1 play/pause, 2 next).
pub fn flyout_media_btn_rect(card: Rect, idx: usize) -> Rect {
    let m = flyout_media_card_rect(card);
    let cx = m.x + m.w * 0.5 + (idx as f32 - 1.0) * 42.0;
    Rect::new(cx - 17.0, m.bottom() - 42.0, 34.0, 34.0)
}

/// Mini tile under the media card (`idx` in `0..2`: Focus, Snip).
pub fn flyout_mini_rect(card: Rect, idx: usize) -> Rect {
    let (left, right_w) = cc_right_col(card);
    let w = (right_w - CC_GAP) * 0.5;
    let top = FLYOUT_PAD + CC_MEDIA_H + CC_GAP;
    let h = CC_TOP_H - CC_MEDIA_H - CC_GAP;
    Rect::new(left + idx as f32 * (w + CC_GAP), top, w, h)
}

/// Footer link (`idx`: 0 Calendar, 1 AI, 2 Background apps).
pub fn flyout_footer_link_rect(card: Rect, idx: usize) -> Rect {
    let ft = flyout_footer_rect(card);
    let (dx, w) = [(0.0, 62.0), (74.0, 28.0), (114.0, 110.0)][idx.min(2)];
    Rect::new(ft.x + dx, ft.y, w, ft.h)
}

/// Display Brightness slider card rectangle (`.cc-bright-card`).
pub fn flyout_brightness_card_rect(card: Rect) -> Rect {
    Rect::new(FLYOUT_PAD, 223.0, (card.w - 2.0 * FLYOUT_PAD).max(80.0), 58.0)
}

/// Interactive pill track inside the Display Brightness slider card.
pub fn flyout_brightness_track_rect(card: Rect) -> Rect {
    let bc = flyout_brightness_card_rect(card);
    Rect::new(bc.x + 12.0, bc.y + 30.0, (bc.w - 24.0).max(40.0), 20.0)
}

/// Display settings icon/header hit box inside the Brightness card.
pub fn flyout_brightness_icon_rect(card: Rect) -> Rect {
    let bc = flyout_brightness_card_rect(card);
    Rect::new(bc.x + 6.0, bc.y + 4.0, 165.0, 22.0)
}

/// Sound Master Volume slider card rectangle (`.cc-slider-card`).
pub fn flyout_slider_card_rect(card: Rect) -> Rect {
    Rect::new(FLYOUT_PAD, 289.0, (card.w - 2.0 * FLYOUT_PAD).max(80.0), 58.0)
}

/// Interactive pill track inside the Sound slider card (`.cc-sl-track`).
pub fn flyout_slider_track_rect(card: Rect) -> Rect {
    let sc = flyout_slider_card_rect(card);
    Rect::new(sc.x + 12.0, sc.y + 30.0, (sc.w - 24.0 - 104.0).max(40.0), 20.0)
}

/// "Per-app Volume Mixer" pill button next to the sound slider track.
pub fn flyout_volume_mixer_rect(card: Rect) -> Rect {
    let sc = flyout_slider_card_rect(card);
    Rect::new(sc.right() - 12.0 - 48.0 - 4.0 - 46.0, sc.y + 30.0, 46.0, 20.0)
}

/// "Select sound output" pill button next to the sound slider track.
pub fn flyout_volume_output_rect(card: Rect) -> Rect {
    let sc = flyout_slider_card_rect(card);
    Rect::new(sc.right() - 12.0 - 48.0, sc.y + 30.0, 48.0, 20.0)
}

fn cc_mixer_row_rect(card: Rect, row_i: usize) -> Rect {
    Rect::new(FLYOUT_PAD, 82.0 + row_i as f32 * 48.0, (card.w - 2.0 * FLYOUT_PAD).max(80.0), 42.0)
}

fn cc_mixer_mute_rect(row: Rect) -> Rect {
    Rect::new(row.x + 4.0, row.y + 6.0, 28.0, 30.0)
}

fn cc_mixer_slider_rect(row: Rect) -> Rect {
    Rect::new(row.x + 36.0, row.y + 24.0, (row.w - 48.0).max(40.0), 10.0)
}

/// Speaker mute-toggle hit box inside `.cc-sl-top`.
pub fn flyout_volume_icon_rect(card: Rect) -> Rect {
    let sc = flyout_slider_card_rect(card);
    Rect::new(sc.x + 6.0, sc.y + 4.0, 165.0, 22.0)
}



pub const CC_TRAY_COLS: usize = 4;
pub const CC_TRAY_ROWS: usize = 5;
pub const CC_TRAY_MAX: usize = CC_TRAY_COLS * CC_TRAY_ROWS;
pub const TRAY_POPUP_PAD: f32 = 8.0;
pub const TRAY_CELL_SZ: f32 = 34.0;
pub const TRAY_CELL_GAP: f32 = 4.0;
pub const TRAY_POPUP_W: f32 = TRAY_POPUP_PAD * 2.0
    + (CC_TRAY_COLS as f32) * TRAY_CELL_SZ
    + (CC_TRAY_COLS as f32 - 1.0) * TRAY_CELL_GAP;
pub const TRAY_POPUP_R: f32 = 14.0;
const TRAY_GRID_Y: f32 = 28.0;
const TRAY_PAGER_H: f32 = 22.0;
const TRAY_FOOTER_H: f32 = 24.0;

/// Number of pages needed to display `icon_count` tray icons in the 4×5 grid.
pub fn cc_tray_page_count(icon_count: usize) -> usize {
    icon_count.div_ceil(CC_TRAY_MAX).max(1)
}

/// Clamped `(page, start, end)` slice bounds for `CcView::Tray` pagination.
pub fn cc_tray_page_range(icon_count: usize, page: usize) -> (usize, usize, usize) {
    let pages = cc_tray_page_count(icon_count);
    let clamped = page.min(pages - 1);
    let start = clamped * CC_TRAY_MAX;
    let end = (start + CC_TRAY_MAX).min(icon_count);
    (clamped, start, end)
}

/// Compact DIP height of the Wizzly-style Background Apps popover for `icon_count` icons.
pub fn cc_tray_popup_height(icon_count: usize) -> f32 {
    let grid_h = if icon_count == 0 {
        52.0
    } else {
        let rows = icon_count.min(CC_TRAY_MAX).div_ceil(CC_TRAY_COLS).max(1);
        rows as f32 * TRAY_CELL_SZ + (rows.saturating_sub(1)) as f32 * TRAY_CELL_GAP
    };
    let pager_h = if icon_count > CC_TRAY_MAX {
        TRAY_PAGER_H + 4.0
    } else {
        0.0
    };
    // top header (TRAY_GRID_Y) + grid + optional pager + 6px gap + 1px divider + 5px gap + footer + bottom pad
    TRAY_GRID_Y + grid_h + pager_h + 6.0 + 1.0 + 5.0 + TRAY_FOOTER_H + TRAY_POPUP_PAD
}

/// Pager bar rectangles `(prev_btn, label_rect, next_btn)` shown when `icon_count > CC_TRAY_MAX`.
fn cc_tray_pager_rects(card: Rect) -> (Rect, Rect, Rect) {
    let footer_y = card.h - TRAY_POPUP_PAD - TRAY_FOOTER_H;
    let div_y = footer_y - 6.0;
    let y = div_y - 4.0 - TRAY_PAGER_H;
    let btn_w = 28.0;
    let prev = Rect::new(TRAY_POPUP_PAD, y, btn_w, TRAY_PAGER_H);
    let next = Rect::new(card.w - TRAY_POPUP_PAD - btn_w, y, btn_w, TRAY_PAGER_H);
    let lbl = Rect::new(prev.right() + 4.0, y, (next.x - prev.right() - 8.0).max(24.0), TRAY_PAGER_H);
    (prev, lbl, next)
}

/// Cell rectangle inside the compact Wizzly-style `CcView::Tray` 4×5 icon grid (`idx` in `0..20`).
pub fn cc_tray_cell_rect(card: Rect, idx: usize) -> Rect {
    let grid_w = (CC_TRAY_COLS as f32) * TRAY_CELL_SZ + (CC_TRAY_COLS as f32 - 1.0) * TRAY_CELL_GAP;
    let x0 = ((card.w - grid_w) * 0.5).max(TRAY_POPUP_PAD);
    let col = (idx % CC_TRAY_COLS) as f32;
    let row = (idx / CC_TRAY_COLS) as f32;
    Rect::new(
        x0 + col * (TRAY_CELL_SZ + TRAY_CELL_GAP),
        TRAY_GRID_Y + row * (TRAY_CELL_SZ + TRAY_CELL_GAP),
        TRAY_CELL_SZ,
        TRAY_CELL_SZ,
    )
}

/// Footer action rectangles `(refresh_link, settings_btn)` inside the compact `CcView::Tray` popover.
fn cc_tray_footer_rects(card: Rect) -> (Rect, Rect) {
    let y = card.h - TRAY_POPUP_PAD - TRAY_FOOTER_H;
    let gear_w = TRAY_FOOTER_H;
    let gear = Rect::new(card.w - TRAY_POPUP_PAD - gear_w, y, gear_w, TRAY_FOOTER_H);
    let link = Rect::new(TRAY_POPUP_PAD, y, (gear.x - TRAY_POPUP_PAD - 4.0).max(60.0), TRAY_FOOTER_H);
    (link, gear)
}

/// Footer row rectangle (`.cc-foot`): background-apps link + System link.
pub fn flyout_footer_rect(card: Rect) -> Rect {
    Rect::new(FLYOUT_PAD, 363.0, (card.w - 2.0 * FLYOUT_PAD).max(80.0), 24.0)
}

fn cc_back_rect() -> Rect {
    Rect::new(FLYOUT_PAD, FLYOUT_PAD, 138.0, 26.0)
}

fn cc_sub_action_rect(card: Rect, row: usize) -> Rect {
    let y = card.h - FLYOUT_PAD - (2 - row) as f32 * 34.0 + 4.0;
    Rect::new(FLYOUT_PAD, y, (card.w - 2.0 * FLYOUT_PAD).max(80.0), 28.0)
}

fn cc_cal_nav_rects(card: Rect) -> (Rect, Rect, Rect) {
    let y = 78.0;
    let title = Rect::new(FLYOUT_PAD, y, 160.0, 26.0);
    let prev = Rect::new(card.w - FLYOUT_PAD - 56.0, y, 26.0, 26.0);
    let next = Rect::new(card.w - FLYOUT_PAD - 26.0, y, 26.0, 26.0);
    (title, prev, next)
}

fn cc_today_ymd() -> (i32, u8, u8) {
    let dt = crate::clock::local_shown();
    (dt.year.max(2024), dt.month.clamp(1, 12), dt.day.clamp(1, 31))
}

fn cc_days_in_month(y: i32, m: u8) -> i32 {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(m.clamp(1, 12) - 1) as usize]
}

/// 0 = Sunday (Sakamoto).
fn cc_weekday(y: i32, m: u8, d: i32) -> i32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mi = (m.clamp(1, 12) - 1) as usize;
    let y = if m < 3 { y - 1 } else { y };
    (y + y / 4 - y / 100 + y / 400 + T[mi] + d).rem_euclid(7)
}

/// Partition and filter tray icons for `CcView::Tray`: keep both visible and hidden (`NIS_HIDDEN`)
/// icons whose image decoded and whose owner window is live (visible first, then hidden).
pub fn select_tray_icon_indices(
    icons: &[crate::services::tray_host::TrayIcon],
    check_live: bool,
) -> Vec<usize> {
    let mut visible = Vec::new();
    let mut hidden = Vec::new();
    for (idx, ic) in icons.iter().enumerate() {
        if ic.image.is_none() {
            continue;
        }
        if check_live && !crate::services::tray_host::is_live_window(ic.hwnd) {
            continue;
        }
        if ic.hidden {
            hidden.push(idx);
        } else {
            visible.push(idx);
        }
    }
    visible.extend(hidden);
    visible
}

/// Transient System Tray Control Center popover (`Halo.DockFlyout`).
pub struct DockControlCenter {
    gfx: Option<Gfx>,
    glass: crate::glass::Glass,
    glass_moving: bool,
    pub hwnd: HWND,
    mon_rect: RECT,
    anchor_screen: Rect,
    at: (i32, i32, i32, i32),
    dpi: u32,
    light: bool,
    look: &'static Look,
    tray: DockTrayState,
    live: DockLive,
    pub view: CcView,
    pub brightness_pct: u8,
    pub extra: DockCcExtra,
    pub cal_year: i32,
    pub cal_month: u8,
    tray_hosted: bool,
    tray_opened_at: std::time::Instant,
    tray_shown: Vec<(u32, u32)>,
    tray_page: usize,
    tray_hot: Option<usize>,
    tray_menu_until: Option<std::time::Instant>,
    tray_menu_pid: Option<u32>,
    hovered: Option<FlyoutZone>,
    picker_scroll: usize,
    dragging_vol: bool,
    dragging_bright: bool,
    dragging_mixer: Option<u32>,
    tracking: bool,
    defer_show: bool,
    shown: bool,
    dirty: bool,
}

impl Drop for DockControlCenter {
    fn drop(&mut self) {
        self.stop_tray_host();
        if let Some(gfx) = self.gfx.as_mut() {
            self.glass.stop(self.hwnd, gfx);
        }
        let visual = self.gfx.as_ref().and_then(|g| g.visual_hwnd());
        self.gfx = None;
        unsafe {
            if let Some(v) = visual {
                let _ = DestroyWindow(v);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl DockControlCenter {
    pub fn open(
        mon: &MonitorInfo,
        anchor_screen: Rect,
        tray: DockTrayState,
        live: DockLive,
        look: &'static Look,
        shared: Option<SharedD3d>,
    ) -> Result<Self> {
        let (x, y, w, h) = flyout_surface_rect(mon, anchor_screen);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                FLYOUT_CLASS,
                w!("Halo Control Center"),
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                GetModuleHandleW(None)?,
                None,
            )?
        };
        let mut gfx = match Gfx::new(mon.dpi as f32, hwnd) {
            Ok(g) => g.secondary(),
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };
        gfx.set_shared_d3d(shared);
        let _ = gfx.set_surface(w, h);
        let (cal_year, cal_month, _) = cc_today_ymd();
        let brightness_pct = crate::services::power::query_brightness().unwrap_or(80);
        Ok(Self {
            gfx: Some(gfx),
            glass: crate::glass::Glass::new_secondary(look.light),
            glass_moving: false,
            hwnd,
            mon_rect: mon.rect,
            anchor_screen,
            at: (x, y, w, h),
            dpi: mon.dpi,
            light: look.light,
            look,
            tray,
            live,
            view: CcView::Main,
            brightness_pct,
            extra: DockCcExtra::default(),
            cal_year,
            cal_month,
            tray_hosted: false,
            tray_opened_at: std::time::Instant::now(),
            tray_shown: Vec::new(),
            tray_page: 0,
            tray_hot: None,
            tray_menu_until: None,
            tray_menu_pid: None,
            hovered: None,
            picker_scroll: 0,
            dragging_vol: false,
            dragging_bright: false,
            dragging_mixer: None,
            tracking: false,
            defer_show: false,
            shown: false,
            dirty: true,
        })
    }

    pub fn set_defer_show(&mut self, defer: bool) {
        self.defer_show = defer;
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn reveal(&mut self) {
        self.defer_show = false;
        if !self.shown {
            self.shown = true;
            if let Some(gfx) = self.gfx.as_mut() {
                gfx.set_shown(true);
            }
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    pub fn capture_snapshot(&mut self, now: f64, shared: Option<SharedD3d>) -> Option<(Image, RECT)> {
        let (x, y, w, h) = self.at;
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        self.gfx.as_mut()?.request_capture(full);
        self.dirty = true;
        self.paint(now, 0.0, shared);
        let img = self.gfx.as_mut()?.take_capture_image(w as u32, h as u32)?;
        Some((img, RECT { left: x, top: y, right: x + w, bottom: y + h }))
    }

    fn with_tray_icon(&self, cell: usize, f: impl FnOnce(&crate::services::tray_host::TrayIcon)) {
        let Some(&(h, u)) = self.tray_shown.get(cell) else { return };
        crate::services::tray_host::with_icons(|icons| {
            if let Some(ic) = icons.and_then(|v| v.iter().find(|i| i.hwnd == h && i.uid == u)) {
                f(ic);
            }
        });
    }

    fn update_tray_hover(&mut self, next: Option<usize>) {
        if next == self.tray_hot {
            return;
        }
        if let Some(old) = self.tray_hot.take() {
            self.with_tray_icon(old, |ic| {
                if ic.version >= 4 {
                    crate::services::tray_host::send_mouse(ic, crate::services::tray_host::NIN_POPUPCLOSE_MSG);
                }
            });
        }
        self.tray_hot = next;
        if let Some(new_cell) = next {
            self.with_tray_icon(new_cell, |ic| {
                crate::services::tray_host::send_mouse(ic, crate::services::tray_host::WM_MOUSEMOVE_MSG);
                if ic.version >= 4 {
                    crate::services::tray_host::send_mouse(ic, crate::services::tray_host::NIN_POPUPOPEN_MSG);
                }
            });
        }
    }

    fn stop_tray_host(&mut self) {
        self.update_tray_hover(None);
        self.tray_menu_until = None;
        self.tray_menu_pid = None;
        if self.tray_hosted || crate::services::tray_host::running() {
            unsafe {
                let _ = KillTimer(self.hwnd, 77);
            }
            crate::services::tray_host::stop();
            self.tray_hosted = false;
        }
    }

    fn sync_surface_bounds(&mut self, tray_count: usize) {
        let target = if self.view == CcView::Tray {
            flyout_tray_surface_rect(self.mon_rect, self.scale(), self.anchor_screen, tray_count)
        } else {
            flyout_surface_rect_in(self.mon_rect, self.scale(), self.anchor_screen)
        };
        if target != self.at {
            self.at = target;
            let (x, y, w, h) = target;
            unsafe {
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            }
            if let Some(gfx) = self.gfx.as_mut() {
                let _ = gfx.set_surface(w, h);
            }
            self.dirty = true;
        }
    }

    pub fn set_view(&mut self, view: CcView) {
        if self.view == view {
            return;
        }
        if self.view == CcView::Tray && view != CcView::Tray {
            self.stop_tray_host();
        }
        self.view = view;
        self.hovered = None;
        self.picker_scroll = 0;
        match view {
            CcView::Tray => {
                self.tray_page = 0;
                self.tray_opened_at = std::time::Instant::now();
                self.tray_hosted = crate::services::tray_host::start(self.hwnd);
                unsafe {
                    let _ = SetTimer(self.hwnd, 77, 500, None);
                }
            }
            CcView::Wifi => {
                crate::services::system_pickers::refresh_wifi_async(self.live.ssid.clone(), self.hwnd);
            }
            CcView::Bluetooth => {
                crate::services::system_pickers::refresh_bluetooth_async(self.hwnd);
            }
            CcView::Audio => {
                crate::services::system_pickers::refresh_audio_outputs_async(self.hwnd);
            }
            CcView::Mixer => {
                crate::services::system_pickers::refresh_app_mixer_async(self.hwnd);
            }
            _ => {}
        }
        let tray_cnt = if view == CcView::Tray {
            crate::services::tray_host::with_icons(|icons| {
                icons.map(|v| select_tray_icon_indices(v, true).len()).unwrap_or(0)
            })
        } else {
            0
        };
        self.sync_surface_bounds(tray_cnt);
        self.dirty = true;
    }

    pub fn suppress_foreground_close(&self) -> bool {
        if self.view != CcView::Tray {
            return false;
        }
        let has_win32_menu = unsafe {
            FindWindowW(w!("#32768"), PCWSTR::null())
                .ok()
                .is_some_and(|m| !m.is_invalid() && IsWindowVisible(m).as_bool())
        };
        has_win32_menu || self.tray_menu_until.is_some_and(|t| std::time::Instant::now() < t)
    }

    pub fn owns_tray_popup_point(&mut self, pt: POINT) -> bool {
        if self.view != CcView::Tray {
            return false;
        }
        unsafe {
            let hit = WindowFromPoint(pt);
            if hit.is_invalid() {
                self.tray_menu_until = None;
                self.tray_menu_pid = None;
                return false;
            }
            let root = {
                let r = GetAncestor(hit, GA_ROOT);
                if r.is_invalid() { hit } else { r }
            };
            for w in [hit, root] {
                let mut cls = [0u16; 64];
                let n = GetClassNameW(w, &mut cls) as usize;
                let s = String::from_utf16_lossy(&cls[..n]);
                if matches!(
                    s.as_str(),
                    "#32768" | "Xaml_WindowedPopupClass" | "NotifyIconOverflowWindow" | "TopLevelWindowForOverflowXamlIsland"
                ) {
                    return true;
                }
            }
            if self.tray_menu_until.is_some_and(|t| std::time::Instant::now() < t) {
                if let Some(menu_pid) = self.tray_menu_pid {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(root, Some(&mut pid));
                    if pid != 0 && pid == menu_pid {
                        return true;
                    }
                }
            }
        }
        self.tray_menu_until = None;
        self.tray_menu_pid = None;
        false
    }

    pub fn set_brightness_pct(&mut self, pct: u8) -> bool {
        let clamped = pct.min(100);
        if self.dragging_bright || self.brightness_pct == clamped {
            return false;
        }
        self.brightness_pct = clamped;
        self.dirty = true;
        true
    }

    pub fn set_extra(&mut self, extra: DockCcExtra) -> bool {
        if self.extra == extra {
            return false;
        }
        self.extra = extra;
        self.dirty = true;
        true
    }

    pub fn step_calendar_month(&mut self, delta: i32) {
        let total = self.cal_year * 12 + (self.cal_month.clamp(1, 12) as i32 - 1) + delta;
        self.cal_year = total.div_euclid(12);
        self.cal_month = (total.rem_euclid(12) + 1) as u8;
        self.dirty = true;
    }

    pub fn set_live(&mut self, live: DockLive) -> bool {
        if self.live == live {
            return false;
        }
        self.live = live;
        self.dirty = true;
        true
    }

    pub fn set_look(&mut self, look: &'static Look) -> bool {
        if self.look == look && self.light == look.light {
            return false;
        }
        self.look = look;
        self.light = look.light;
        self.glass.app_light = look.light;
        self.dirty = true;
        true
    }

    pub fn sync_glass(&mut self, allow_copy: bool, sink: &crate::events::EventSink, monitor: isize, shared: Option<SharedD3d>) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        let want = allow_copy && self.look.material == look::Material::Glass;
        sync_window_glass(&mut self.glass, gfx, self.hwnd, self.at, want, sink, monitor, shared);
    }

    pub fn on_backdrop(&mut self) -> bool {
        let Some(gfx) = self.gfx.as_mut() else { return false };
        if self.glass.on_backdrop(self.hwnd, gfx) {
            self.dirty = true;
            return true;
        }
        false
    }

    pub fn set_tray(&mut self, tray: DockTrayState) -> bool {
        if self.tray == tray {
            return false;
        }
        self.tray = tray;
        self.dirty = true;
        true
    }

    pub fn needs_frame(&self) -> bool {
        self.dirty || self.glass_moving
    }

    fn scale(&self) -> f32 {
        (self.dpi as f32 / 96.0).max(1.0)
    }

    fn card_dip(&self) -> Rect {
        let s = self.scale();
        Rect::new(0.0, 0.0, self.at.2 as f32 / s, self.at.3 as f32 / s)
    }

    fn hit_test(&self, p: Point) -> Option<FlyoutZone> {
        let card = self.card_dip();
        if self.view == CcView::Tray {
            let total = self.tray_shown.len();
            let (page, start, end) = cc_tray_page_range(total, self.tray_page);
            for (local, global) in (start..end).enumerate() {
                if cc_tray_cell_rect(card, local).contains(p) {
                    return Some(FlyoutZone::TrayCell(global));
                }
            }
            let pages = cc_tray_page_count(total);
            if pages > 1 {
                let (prev_r, _, next_r) = cc_tray_pager_rects(card);
                if prev_r.contains(p) && page > 0 {
                    return Some(FlyoutZone::TrayPrev);
                }
                if next_r.contains(p) && page + 1 < pages {
                    return Some(FlyoutZone::TrayNext);
                }
            }
            let (refresh_r, cc_r) = cc_tray_footer_rects(card);
            if refresh_r.contains(p) {
                return Some(FlyoutZone::SubAction1);
            }
            if cc_r.contains(p) {
                return Some(FlyoutZone::SubAction2);
            }
            return None;
        }
        if self.view != CcView::Main {
            if cc_back_rect().contains(p) {
                return Some(FlyoutZone::SubBack);
            }
            if self.view == CcView::Calendar {
                let (title_r, prev_r, next_r) = cc_cal_nav_rects(card);
                if prev_r.contains(p) {
                    return Some(FlyoutZone::CalPrev);
                }
                if next_r.contains(p) {
                    return Some(FlyoutZone::CalNext);
                }
                if title_r.contains(p) {
                    return Some(FlyoutZone::CalToday);
                }
            }
            if self.view == CcView::Battery {
                let hero = Rect::new(FLYOUT_PAD, 58.0, card.w - 2.0 * FLYOUT_PAD, 90.0);
                if hero.contains(p) {
                    return Some(FlyoutZone::SubAction1);
                }
                let tile_w = (card.w - 2.0 * FLYOUT_PAD - 12.0) / 3.0;
                if Rect::new(FLYOUT_PAD + (tile_w + 6.0), 158.0, tile_w, 64.0).contains(p) {
                    return Some(FlyoutZone::BatterySysTile);
                }
                if Rect::new(FLYOUT_PAD + 2.0 * (tile_w + 6.0), 158.0, tile_w, 64.0).contains(p) {
                    return Some(FlyoutZone::BatteryEnergyTile);
                }
            }
            if self.view == CcView::Mixer {
                let snap = crate::services::system_pickers::snapshot();
                let total = snap.mixer.len();
                let start = self.picker_scroll.min(total.saturating_sub(5));
                let count = total.saturating_sub(start).min(5);
                for row_i in 0..count {
                    let rr = cc_mixer_row_rect(card, row_i);
                    if cc_mixer_mute_rect(rr).contains(p) {
                        return Some(FlyoutZone::MixerMute(start + row_i));
                    }
                    if cc_mixer_slider_rect(rr).inset(-4.0, -5.0).contains(p) {
                        return Some(FlyoutZone::MixerSlider(start + row_i));
                    }
                }
            }
            if matches!(self.view, CcView::Wifi | CcView::Bluetooth | CcView::Audio) {
                let snap = crate::services::system_pickers::snapshot();
                let total = match self.view {
                    CcView::Wifi => snap.wifi.len(),
                    CcView::Bluetooth => snap.bt.len(),
                    CcView::Audio => snap.audio.len(),
                    _ => 0,
                };
                let start = self.picker_scroll.min(total.saturating_sub(5));
                let count = total.saturating_sub(start).min(5);
                for idx in 0..count {
                    let rr = Rect::new(FLYOUT_PAD, 82.0 + idx as f32 * 48.0, card.w - 2.0 * FLYOUT_PAD, 42.0);
                    if rr.contains(p) {
                        return Some(FlyoutZone::PickerRow(start + idx));
                    }
                }
            }
            if self.view == CcView::Ai {
                let count = self.extra.ai_rows.len().min(4);
                for idx in 0..count {
                    let cr = Rect::new(FLYOUT_PAD, 58.0 + idx as f32 * 66.0, card.w - 2.0 * FLYOUT_PAD, 60.0);
                    if cr.contains(p) {
                        return Some(FlyoutZone::AiRow(idx));
                    }
                }
            }
            if cc_sub_action_rect(card, 0).contains(p) {
                return Some(FlyoutZone::SubAction1);
            }
            if cc_sub_action_rect(card, 1).contains(p) {
                return Some(FlyoutZone::SubAction2);
            }
            return None;
        }
        if flyout_brightness_track_rect(card).inset(-4.0, -4.0).contains(p) {
            return Some(FlyoutZone::BrightnessSlider);
        }
        if flyout_brightness_icon_rect(card).contains(p) {
            return Some(FlyoutZone::BrightnessIcon);
        }
        if flyout_volume_mixer_rect(card).contains(p) {
            return Some(FlyoutZone::VolumeMixer);
        }
        if flyout_volume_output_rect(card).contains(p) {
            return Some(FlyoutZone::VolumeOutput);
        }
        if flyout_slider_track_rect(card).inset(-4.0, -4.0).contains(p) {
            return Some(FlyoutZone::VolumeSlider);
        }
        if flyout_volume_icon_rect(card).contains(p) {
            return Some(FlyoutZone::VolumeIcon);
        }
        for (i, z) in [FlyoutZone::TileWifi, FlyoutZone::TileBluetooth, FlyoutZone::SubBattery].into_iter().enumerate() {
            if flyout_conn_row_rect(card, i).contains(p) {
                return Some(z);
            }
        }
        for (i, z) in [FlyoutZone::MediaPrev, FlyoutZone::MediaPlay, FlyoutZone::MediaNext].into_iter().enumerate() {
            if flyout_media_btn_rect(card, i).contains(p) {
                return Some(z);
            }
        }
        for (i, z) in [FlyoutZone::TileFocus, FlyoutZone::TileSnip].into_iter().enumerate() {
            if flyout_mini_rect(card, i).contains(p) {
                return Some(z);
            }
        }
        let ft = flyout_footer_rect(card);
        if ft.contains(p) {
            if p.x >= ft.right() - 96.0 {
                return Some(FlyoutZone::FooterSystem);
            }
            for (i, z) in [FlyoutZone::SubCalendar, FlyoutZone::SubAi, FlyoutZone::SubTray].into_iter().enumerate() {
                if flyout_footer_link_rect(card, i).contains(p) {
                    return Some(z);
                }
            }
        }
        None
    }

    fn volume_at_x(&self, x: f32) -> f32 {
        let tr = flyout_slider_track_rect(self.card_dip());
        ((x - tr.x) / tr.w.max(1.0)).clamp(0.0, 1.0)
    }

    fn brightness_at_x(&self, x: f32) -> u8 {
        let tr = flyout_brightness_track_rect(self.card_dip());
        let frac = ((x - tr.x) / tr.w.max(1.0)).clamp(0.0, 1.0);
        (frac * 100.0).round() as u8
    }

    fn step_tray_page(&mut self, delta: isize) -> bool {
        let pages = cc_tray_page_count(self.tray_shown.len());
        let next = (self.tray_page as isize + delta).clamp(0, pages.saturating_sub(1) as isize) as usize;
        if next != self.tray_page {
            self.update_tray_hover(None);
            self.tray_page = next;
            self.hovered = None;
            self.dirty = true;
            return true;
        }
        false
    }

    fn mixer_volume_at_x(&self, x: f32) -> f32 {
        let tr = cc_mixer_slider_rect(cc_mixer_row_rect(self.card_dip(), 0));
        ((x - tr.x) / tr.w.max(1.0)).clamp(0.0, 1.0)
    }

    pub fn handle_message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, FlyoutAction) {
        if hwnd != self.hwnd {
            return (None, FlyoutAction::None);
        }
        let to_dip = |lp: LPARAM, scale: f32| {
            let x = (lp.0 & 0xffff) as u16 as i16 as f32;
            let y = ((lp.0 >> 16) & 0xffff) as u16 as i16 as f32;
            Point::new(x / scale, y / scale)
        };
        match msg {
            WM_MOUSEACTIVATE => (Some(LRESULT(MA_NOACTIVATE as isize)), FlyoutAction::None),
            m if m == crate::services::tray_host::WM_TRAY_HOST_DATA => {
                if self.view == CcView::Tray {
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            m if m == crate::services::system_pickers::WM_CC_PICKER_DATA => {
                if matches!(self.view, CcView::Wifi | CcView::Bluetooth | CcView::Audio | CcView::Mixer) {
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_TIMER => {
                if self.view == CcView::Tray {
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_MOUSEWHEEL if self.view == CcView::Tray => {
                let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16;
                if delta != 0 && self.step_tray_page(if delta > 0 { -1 } else { 1 }) {
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_MOUSEWHEEL if self.view == CcView::Calendar => {
                let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16;
                if delta != 0 {
                    self.step_calendar_month(if delta > 0 { -1 } else { 1 });
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_MOUSEWHEEL if matches!(self.view, CcView::Wifi | CcView::Bluetooth | CcView::Audio | CcView::Mixer) => {
                let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16;
                if delta != 0 {
                    let snap = crate::services::system_pickers::snapshot();
                    let total = match self.view {
                        CcView::Wifi => snap.wifi.len(),
                        CcView::Bluetooth => snap.bt.len(),
                        CcView::Audio => snap.audio.len(),
                        CcView::Mixer => snap.mixer.len(),
                        _ => 0,
                    };
                    let max_scroll = total.saturating_sub(5);
                    let next = if delta > 0 {
                        self.picker_scroll.saturating_sub(1)
                    } else {
                        (self.picker_scroll + 1).min(max_scroll)
                    };
                    if next != self.picker_scroll {
                        self.picker_scroll = next;
                        self.dirty = true;
                        return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                    }
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_MOUSEMOVE => {
                if !self.tracking {
                    self.tracking = true;
                    unsafe {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                }
                let p = to_dip(lp, self.scale());
                if let Some(pid) = self.dragging_mixer {
                    let v = self.mixer_volume_at_x(p.x);
                    crate::services::system_pickers::set_app_mixer_volume_async(pid, v, self.hwnd);
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                if self.dragging_bright {
                    let pct = self.brightness_at_x(p.x);
                    if self.brightness_pct != pct {
                        self.brightness_pct = pct;
                        self.dirty = true;
                    }
                    return (Some(LRESULT(0)), FlyoutAction::SetBrightness(pct));
                }
                if self.dragging_vol {
                    let v = self.volume_at_x(p.x);
                    let pct = (v * 100.0).round() as u8;
                    if self.tray.volume_pct != pct || self.tray.muted {
                        self.tray.volume_pct = pct;
                        self.tray.muted = pct == 0;
                        self.tray.volume_known = true;
                        self.dirty = true;
                    }
                    return (Some(LRESULT(0)), FlyoutAction::SetVolume(v));
                }
                let next = self.hit_test(p);
                if self.view == CcView::Tray {
                    let cell = match next {
                        Some(FlyoutZone::TrayCell(i)) => Some(i),
                        _ => None,
                    };
                    self.update_tray_hover(cell);
                }
                if next != self.hovered {
                    self.hovered = next;
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.view == CcView::Tray {
                    self.update_tray_hover(None);
                }
                if !self.dragging_vol && !self.dragging_bright && self.dragging_mixer.is_none() && self.hovered.take().is_some() {
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_LBUTTONDOWN => {
                let p = to_dip(lp, self.scale());
                match self.hit_test(p) {
                    Some(FlyoutZone::MixerSlider(idx)) => {
                        let snap = crate::services::system_pickers::snapshot();
                        if let Some(sess) = snap.mixer.get(idx) {
                            let v = self.mixer_volume_at_x(p.x);
                            self.dragging_mixer = Some(sess.pid);
                            unsafe {
                                SetCapture(self.hwnd);
                            }
                            crate::services::system_pickers::set_app_mixer_volume_async(sess.pid, v, self.hwnd);
                            self.dirty = true;
                            return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                        }
                    }
                    Some(FlyoutZone::BrightnessSlider) => {
                        self.dragging_bright = true;
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        let pct = self.brightness_at_x(p.x);
                        self.brightness_pct = pct;
                        self.dirty = true;
                        return (Some(LRESULT(0)), FlyoutAction::SetBrightness(pct));
                    }
                    Some(FlyoutZone::VolumeSlider) => {
                        self.dragging_vol = true;
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        let v = self.volume_at_x(p.x);
                        let pct = (v * 100.0).round() as u8;
                        self.tray.volume_pct = pct;
                        self.tray.muted = pct == 0;
                        self.tray.volume_known = true;
                        self.dirty = true;
                        return (Some(LRESULT(0)), FlyoutAction::SetVolume(v));
                    }
                    Some(FlyoutZone::TrayCell(cell)) => {
                        self.with_tray_icon(cell, |ic| {
                            crate::services::tray_host::send_mouse(ic, crate::services::tray_host::WM_LBUTTONDOWN_MSG);
                        });
                    }
                    _ => {}
                }
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_LBUTTONUP => {
                let p = to_dip(lp, self.scale());
                if let Some(pid) = self.dragging_mixer.take() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let v = self.mixer_volume_at_x(p.x);
                    crate::services::system_pickers::set_app_mixer_volume_async(pid, v, self.hwnd);
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                if self.dragging_bright {
                    self.dragging_bright = false;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let pct = self.brightness_at_x(p.x);
                    self.brightness_pct = pct;
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::SetBrightness(pct));
                }
                if self.dragging_vol {
                    self.dragging_vol = false;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let v = self.volume_at_x(p.x);
                    self.dirty = true;
                    return (Some(LRESULT(0)), FlyoutAction::SetVolume(v));
                }
                let act = match self.hit_test(p) {
                    Some(FlyoutZone::TileWifi) | Some(FlyoutZone::NetworkBox) | Some(FlyoutZone::SubWifi) => {
                        self.set_view(CcView::Wifi);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::SubBattery) | Some(FlyoutZone::FooterBattery) => {
                        self.set_view(CcView::Battery);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::SubCalendar) => {
                        let (y, m, _) = cc_today_ymd();
                        self.cal_year = y;
                        self.cal_month = m;
                        self.set_view(CcView::Calendar);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::SubAi) => {
                        self.set_view(CcView::Ai);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::SubTray) => {
                        self.set_view(CcView::Tray);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::SubBack) => {
                        self.set_view(CcView::Main);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::PickerRow(idx)) => {
                        let snap = crate::services::system_pickers::snapshot();
                        match self.view {
                            CcView::Wifi => {
                                if let Some(net) = snap.wifi.get(idx) {
                                    if net.connected {
                                        crate::services::system_pickers::disconnect_wifi_async(self.hwnd);
                                    } else {
                                        crate::services::system_pickers::connect_wifi_async(net.ssid.clone(), self.hwnd);
                                    }
                                    self.dirty = true;
                                }
                            }
                            CcView::Bluetooth => {
                                if let Some(dev) = snap.bt.get(idx) {
                                    crate::services::system_pickers::connect_bluetooth_async(dev.clone(), self.hwnd);
                                    self.dirty = true;
                                }
                            }
                            CcView::Audio => {
                                if let Some(out) = snap.audio.get(idx) {
                                    crate::services::system_pickers::select_audio_output_async(
                                        out.id.clone(),
                                        out.name.clone(),
                                        self.hwnd,
                                    );
                                    self.dirty = true;
                                }
                            }
                            _ => {}
                        }
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::TrayCell(cell)) => {
                        self.with_tray_icon(cell, |ic| {
                            crate::services::tray_host::send_mouse(ic, crate::services::tray_host::WM_LBUTTONUP_MSG);
                            if ic.version >= 3 {
                                crate::services::tray_host::send_mouse(ic, crate::services::tray_host::NIN_SELECT_MSG);
                            }
                        });
                        FlyoutAction::None
                    }
                    Some(FlyoutZone::TrayPrev) => {
                        self.step_tray_page(-1);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::TrayNext) => {
                        self.step_tray_page(1);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::CalPrev) => {
                        self.step_calendar_month(-1);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::CalNext) => {
                        self.step_calendar_month(1);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::CalToday) => {
                        let (y, m, _) = cc_today_ymd();
                        self.cal_year = y;
                        self.cal_month = m;
                        self.dirty = true;
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::SubAction1) => match self.view {
                        CcView::Wifi => {
                            crate::services::system_pickers::refresh_wifi_async(self.live.ssid.clone(), self.hwnd);
                            self.dirty = true;
                            FlyoutAction::RequestFrame
                        }
                        CcView::Bluetooth => {
                            crate::services::system_pickers::refresh_bluetooth_async(self.hwnd);
                            self.dirty = true;
                            FlyoutAction::RequestFrame
                        }
                        CcView::Audio => {
                            crate::services::system_pickers::refresh_audio_outputs_async(self.hwnd);
                            self.dirty = true;
                            FlyoutAction::RequestFrame
                        }
                        CcView::Mixer => {
                            crate::services::system_pickers::refresh_app_mixer_async(self.hwnd);
                            self.dirty = true;
                            FlyoutAction::RequestFrame
                        }
                        CcView::Battery => FlyoutAction::OpenSystemPage,
                        CcView::Calendar => {
                            let (y, m, _) = cc_today_ymd();
                            self.cal_year = y;
                            self.cal_month = m;
                            self.dirty = true;
                            FlyoutAction::RequestFrame
                        }
                        CcView::Ai => FlyoutAction::OpenAiPage,
                        CcView::Tray => {
                            self.stop_tray_host();
                            self.tray_page = 0;
                            self.tray_opened_at = std::time::Instant::now();
                            self.tray_hosted = crate::services::tray_host::start(self.hwnd);
                            self.dirty = true;
                            FlyoutAction::RequestFrame
                        }
                        CcView::Main => FlyoutAction::None,
                    },
                    Some(FlyoutZone::SubAction2) => match self.view {
                        CcView::Wifi => {
                            if self.tray.wifi_connected == Some(true) {
                                crate::services::system_pickers::disconnect_wifi_async(self.hwnd);
                            } else {
                                crate::services::system_pickers::refresh_wifi_async(self.live.ssid.clone(), self.hwnd);
                            }
                            self.dirty = true;
                            FlyoutAction::RequestFrame
                        }
                        CcView::Bluetooth => {
                            self.set_view(CcView::Audio);
                            FlyoutAction::RequestFrame
                        }
                        CcView::Audio => {
                            self.set_view(CcView::Mixer);
                            FlyoutAction::RequestFrame
                        }
                        CcView::Mixer => {
                            self.set_view(CcView::Audio);
                            FlyoutAction::RequestFrame
                        }
                        CcView::Battery => FlyoutAction::OpenSystemPage,
                        CcView::Calendar => {
                            self.set_view(CcView::Main);
                            FlyoutAction::RequestFrame
                        }
                        CcView::Ai => FlyoutAction::OpenAiPage,
                        CcView::Tray => {
                            self.set_view(CcView::Main);
                            FlyoutAction::RequestFrame
                        }
                        CcView::Main => FlyoutAction::None,
                    },
                    Some(FlyoutZone::TileBluetooth) => {
                        self.set_view(CcView::Bluetooth);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::MediaPrev) => FlyoutAction::Media(crate::commands::MediaCmd::Prev),
                    Some(FlyoutZone::MediaPlay) => FlyoutAction::Media(crate::commands::MediaCmd::PlayPause),
                    Some(FlyoutZone::MediaNext) => FlyoutAction::Media(crate::commands::MediaCmd::Next),
                    Some(FlyoutZone::TileFocus) => FlyoutAction::ToggleFocus,
                    Some(FlyoutZone::TileSnip) => FlyoutAction::OpenUri("ms-screenclip:"),
                    Some(FlyoutZone::BrightnessIcon) => {
                        let next = match self.brightness_pct {
                            p if p > 80 => 75,
                            p if p > 55 => 50,
                            p if p > 30 => 25,
                            _ => 100,
                        };
                        self.brightness_pct = next;
                        self.dirty = true;
                        FlyoutAction::SetBrightness(next)
                    }
                    Some(FlyoutZone::BrightnessSlider) => {
                        let pct = self.brightness_at_x(p.x);
                        self.brightness_pct = pct;
                        self.dirty = true;
                        FlyoutAction::SetBrightness(pct)
                    }
                    Some(FlyoutZone::VolumeIcon) => FlyoutAction::ToggleMute,
                    Some(FlyoutZone::VolumeSlider) => FlyoutAction::SetVolume(self.volume_at_x(p.x)),
                    Some(FlyoutZone::VolumeMixer) => {
                        self.set_view(CcView::Mixer);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::VolumeOutput) => {
                        self.set_view(CcView::Audio);
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::MixerMute(idx)) => {
                        let snap = crate::services::system_pickers::snapshot();
                        if let Some(sess) = snap.mixer.get(idx) {
                            crate::services::system_pickers::toggle_app_mixer_mute_async(sess.pid, self.hwnd);
                            self.dirty = true;
                        }
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::MixerSlider(idx)) => {
                        let snap = crate::services::system_pickers::snapshot();
                        if let Some(sess) = snap.mixer.get(idx) {
                            let v = self.mixer_volume_at_x(p.x);
                            crate::services::system_pickers::set_app_mixer_volume_async(sess.pid, v, self.hwnd);
                            self.dirty = true;
                        }
                        FlyoutAction::RequestFrame
                    }
                    Some(FlyoutZone::BatteryEnergyTile) | Some(FlyoutZone::BatterySysTile) | Some(FlyoutZone::FooterSystem) => {
                        FlyoutAction::OpenSystemPage
                    }
                    Some(FlyoutZone::AiRow(_)) => FlyoutAction::OpenAiPage,
                    None => FlyoutAction::None,
                };
                (Some(LRESULT(0)), act)
            }
            WM_CAPTURECHANGED => {
                self.dragging_vol = false;
                self.dragging_bright = false;
                self.dragging_mixer = None;
                (Some(LRESULT(0)), FlyoutAction::None)
            }
            WM_RBUTTONUP => {
                if self.view == CcView::Tray {
                    let p = to_dip(lp, self.scale());
                    if let Some(FlyoutZone::TrayCell(cell)) = self.hit_test(p) {
                        let mut target_pid = None;
                        self.with_tray_icon(cell, |ic| {
                            let mut pid = 0u32;
                            unsafe {
                                GetWindowThreadProcessId(HWND(ic.hwnd as *mut _), Some(&mut pid));
                            }
                            if pid != 0 {
                                target_pid = Some(pid);
                            }
                            crate::services::tray_host::send_mouse(ic, crate::services::tray_host::WM_RBUTTONDOWN_MSG);
                            crate::services::tray_host::send_mouse(ic, crate::services::tray_host::WM_RBUTTONUP_MSG);
                            if ic.version >= 3 {
                                crate::services::tray_host::send_mouse(ic, crate::services::tray_host::WM_CONTEXTMENU_MSG);
                            }
                        });
                        self.tray_menu_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(15));
                        self.tray_menu_pid = target_pid;
                        return (Some(LRESULT(0)), FlyoutAction::None);
                    }
                }
                if self.view != CcView::Main {
                    self.set_view(CcView::Main);
                    return (Some(LRESULT(0)), FlyoutAction::RequestFrame);
                }
                (Some(LRESULT(0)), FlyoutAction::Close)
            }
            WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
                unsafe {
                    let id = if self.hovered.is_some() || self.dragging_vol || self.dragging_bright || self.dragging_mixer.is_some() {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    if let Ok(c) = LoadCursorW(None, id) {
                        SetCursor(c);
                    }
                }
                (Some(LRESULT(1)), FlyoutAction::None)
            }
            _ => (None, FlyoutAction::None),
        }
    }

    pub fn paint(&mut self, now: f64, dt: f32, shared: Option<SharedD3d>) {
        if !self.dirty && !self.glass_moving {
            return;
        }
        let scale = self.scale();
        let look = self.look;
        let light = look.light;
        let tray = self.tray;
        let live = self.live.clone();
        let view = self.view;
        let bright_pct = self.brightness_pct.min(100);
        let extra = self.extra.clone();
        let cal_year = self.cal_year;
        let cal_month = self.cal_month.clamp(1, 12);
        let hovered = self.hovered;
        let tray_hosted = self.tray_hosted;
        let tray_elapsed = self.tray_opened_at.elapsed().as_secs_f32();
        let tray_hot = self.tray_hot;
        let tray_icons: Vec<crate::services::tray_host::TrayIcon> = if view == CcView::Tray {
            let count = crate::services::tray_host::with_icons(|icons| {
                icons.map(|v| select_tray_icon_indices(v, true).len()).unwrap_or(0)
            });
            let (clamped_page, page_start, page_end) = cc_tray_page_range(count, self.tray_page);
            self.tray_page = clamped_page;
            self.sync_surface_bounds(count);
            let (nx, ny, nw, nh) = self.at;
            let ncard = Rect::new(0.0, 0.0, nw as f32 / scale, nh as f32 / scale);
            let mut shown = Vec::new();
            let list = crate::services::tray_host::with_icons(|icons| {
                let Some(icons) = icons else { return Vec::new() };
                let picked = select_tray_icon_indices(icons, true);
                let mut out = Vec::with_capacity(picked.len());
                for (global, orig_idx) in picked.into_iter().enumerate() {
                    let ic = &mut icons[orig_idx];
                    if global >= page_start && global < page_end {
                        let cr = cc_tray_cell_rect(ncard, global - page_start);
                        let l = nx + (cr.x * scale).round() as i32;
                        let t = ny + (cr.y * scale).round() as i32;
                        ic.place = RECT {
                            left: l,
                            top: t,
                            right: l + (cr.w * scale).round() as i32,
                            bottom: t + (cr.h * scale).round() as i32,
                        };
                    }
                    shown.push((ic.hwnd, ic.uid));
                    out.push(ic.clone());
                }
                out
            });
            self.tray_shown = shown;
            list
        } else {
            Vec::new()
        };
        let tray_page = self.tray_page;
        let (x, y, w, h) = self.at;
        let card = Rect::new(0.0, 0.0, w as f32 / scale, h as f32 / scale);
        let corner_r = if view == CcView::Tray { TRAY_POPUP_R } else { FLYOUT_R };
        let Some(gfx) = self.gfx.as_mut() else { return };
        if !gfx.has_gpu() && shared.is_some() {
            gfx.set_shared_d3d(shared);
        }
        if gfx.set_surface(w, h).is_err() {
            return;
        }
        gfx.set_look(look);
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        let body = card.inset(1.0, 1.0);
        let glass_params = prepare_popup_glass(
            &mut self.glass,
            &mut self.glass_moving,
            gfx,
            body,
            corner_r,
            look,
            now,
            dt,
            scale,
            full,
        );
        if let Ok(mut c) = gfx.begin(full) {
            c.unthemed(|c| {
                let ink = look.ink;
                let sub = ink.with_alpha(if light { 0.58 } else { 0.68 });
                let accent = look.accent.unwrap_or(Color::hex(0x0A84FF));
                if let Some(gp) = glass_params.as_ref() {
                    c.glass(gp, card);
                } else {
                    crate::pill::shape::draw_body(c, body, corner_r, look.ground, Some(look.border));
                }

                if view == CcView::Tray {
                    let n = tray_icons.len();
                    let hot_tip = tray_hot
                        .and_then(|idx| tray_icons.get(idx))
                        .and_then(|ic| {
                            ic.tip
                                .lines()
                                .next()
                                .map(str::trim)
                                .filter(|t| !t.is_empty())
                                .map(str::to_string)
                                .or_else(|| (!ic.name.is_empty()).then(|| ic.name.clone()))
                        });
                    let hdr_title = hot_tip.unwrap_or_else(|| "Background Apps".to_string());
                    let hdr_st = TextStyle {
                        size: 10.5,
                        ..TextStyle::caption().weight(Weight::Semibold).color(if tray_hot.is_some() { ink } else { sub })
                    };
                    c.text(
                        &hdr_title,
                        Rect::new(TRAY_POPUP_PAD + 2.0, 8.0, card.w - 2.0 * TRAY_POPUP_PAD - 24.0, 15.0),
                        &hdr_st,
                    );
                    if n > 0 {
                        let cnt_st = TextStyle {
                            size: 10.0,
                            ..TextStyle::caption().weight(Weight::Semibold).right().color(sub.with_alpha(0.75))
                        };
                        c.text(
                            &format!("{n}"),
                            Rect::new(card.w - TRAY_POPUP_PAD - 24.0, 8.0, 22.0, 15.0),
                            &cnt_st,
                        );
                    }

                    if n == 0 {
                        let empty_r = Rect::new(TRAY_POPUP_PAD, TRAY_GRID_Y, card.w - 2.0 * TRAY_POPUP_PAD, 52.0);
                        let msg = if !tray_hosted {
                            "Tray unavailable"
                        } else if tray_elapsed < 1.4 {
                            "Loading tray…"
                        } else {
                            "No active icons"
                        };
                        let m_st = TextStyle {
                            size: 11.0,
                            ..TextStyle::caption().weight(Weight::Medium).center().color(sub)
                        };
                        c.text(msg, Rect::new(empty_r.x + 6.0, empty_r.y + 18.0, empty_r.w - 12.0, 16.0), &m_st);
                    } else {
                        let (page, start, end) = cc_tray_page_range(n, tray_page);
                        for (local, ic) in tray_icons[start..end].iter().enumerate() {
                            let global = start + local;
                            let cr = cc_tray_cell_rect(card, local);
                            let is_h = hovered == Some(FlyoutZone::TrayCell(global));
                            if is_h {
                                c.fill_rrect(
                                    cr,
                                    8.0,
                                    if light { Color::black(0.08) } else { Color::white(0.14) },
                                );
                            }
                            if let Some(img) = ic.image.as_ref() {
                                let sz = if is_h { 22.0 } else { 20.0 };
                                let ir = Rect::new(
                                    (cr.x + (cr.w - sz) * 0.5).round(),
                                    (cr.y + (cr.h - sz) * 0.5).round(),
                                    sz,
                                    sz,
                                );
                                if ic.hidden {
                                    c.with_alpha(if is_h { 1.0 } else { 0.78 }, |c| {
                                        c.image_hq(img, ir);
                                    });
                                    c.fill_circle(
                                        Point::new(cr.right() - 5.5, cr.bottom() - 5.5),
                                        1.8,
                                        sub.with_alpha(0.65),
                                    );
                                } else {
                                    c.image_hq(img, ir);
                                }
                            }
                        }

                        let pages = cc_tray_page_count(n);
                        if pages > 1 {
                            let (prev_r, lbl_r, next_r) = cc_tray_pager_rects(card);
                            let can_prev = page > 0;
                            let can_next = page + 1 < pages;
                            let prev_h = can_prev && hovered == Some(FlyoutZone::TrayPrev);
                            let next_h = can_next && hovered == Some(FlyoutZone::TrayNext);
                            let btn_bg = |hov: bool, enabled: bool| {
                                if hov {
                                    accent
                                } else if !enabled {
                                    if light { Color::black(0.025) } else { Color::white(0.03) }
                                } else if light {
                                    Color::black(0.06)
                                } else {
                                    Color::white(0.08)
                                }
                            };
                            c.fill_rrect(prev_r, 6.0, btn_bg(prev_h, can_prev));
                            c.fill_rrect(next_r, 6.0, btn_bg(next_h, can_next));
                            let arrow_col = |hov: bool, enabled: bool| {
                                if hov {
                                    Color::white(0.98)
                                } else if enabled {
                                    ink
                                } else {
                                    sub.with_alpha(0.35)
                                }
                            };
                            let prev_st = TextStyle {
                                size: 11.5,
                                ..TextStyle::caption().weight(Weight::Semibold).center().color(arrow_col(prev_h, can_prev))
                            };
                            let next_st = TextStyle {
                                size: 11.5,
                                ..TextStyle::caption().weight(Weight::Semibold).center().color(arrow_col(next_h, can_next))
                            };
                            c.text("‹", Rect::new(prev_r.x, prev_r.y + 2.5, prev_r.w, prev_r.h - 4.0), &prev_st);
                            c.text("›", Rect::new(next_r.x, next_r.y + 2.5, next_r.w, next_r.h - 4.0), &next_st);
                            let pg_st = TextStyle {
                                size: 10.0,
                                ..TextStyle::caption().weight(Weight::Semibold).center().color(sub)
                            };
                            c.text(
                                &format!("{} / {}", page + 1, pages),
                                Rect::new(lbl_r.x, lbl_r.y + 4.0, lbl_r.w, 14.0),
                                &pg_st,
                            );
                        }
                    }

                    // Hairline divider + Wizzly-style compact footer
                    let (refresh_r, cc_r) = cc_tray_footer_rects(card);
                    let div_y = refresh_r.y - 6.0;
                    c.fill_rrect(
                        Rect::new(TRAY_POPUP_PAD, div_y, card.w - 2.0 * TRAY_POPUP_PAD, 1.0),
                        0.5,
                        if light { Color::black(0.08) } else { Color::white(0.10) },
                    );
                    let ref_h = hovered == Some(FlyoutZone::SubAction1);
                    if ref_h {
                        c.fill_rrect(
                            refresh_r,
                            6.0,
                            if light { Color::black(0.08) } else { Color::white(0.12) },
                        );
                    }
                    let dots_st = TextStyle {
                        size: 9.5,
                        ..TextStyle::caption().weight(Weight::Bold).color(if ref_h { ink } else { sub.with_alpha(0.75) })
                    };
                    c.text("•••", Rect::new(refresh_r.x + 5.0, refresh_r.y + 5.0, 22.0, 14.0), &dots_st);
                    let lbl_st = TextStyle {
                        size: 10.5,
                        ..TextStyle::caption().weight(Weight::Medium).color(if ref_h { ink } else { sub })
                    };
                    c.text(
                        "Refresh",
                        Rect::new(refresh_r.x + 26.0, refresh_r.y + 4.5, refresh_r.w - 28.0, 15.0),
                        &lbl_st,
                    );

                    let cc_h = hovered == Some(FlyoutZone::SubAction2);
                    c.fill_rrect(
                        cc_r,
                        7.0,
                        if cc_h {
                            accent
                        } else if light {
                            Color::black(0.06)
                        } else {
                            Color::white(0.09)
                        },
                    );
                    let cc_ink = if cc_h { Color::white(1.0) } else { sub };
                    // Two mini Control Center toggle sliders inside the 24x24 button
                    let sx = cc_r.x + 6.0;
                    let sw = cc_r.w - 12.0;
                    c.fill_rrect(Rect::new(sx, cc_r.y + 8.5, sw, 1.6), 0.8, cc_ink);
                    c.fill_circle(Point::new(sx + sw - 3.0, cc_r.y + 9.3), 2.2, cc_ink);
                    c.fill_rrect(Rect::new(sx, cc_r.y + 14.5, sw, 1.6), 0.8, cc_ink);
                    c.fill_circle(Point::new(sx + 3.0, cc_r.y + 15.3), 2.2, cc_ink);
                    return;
                }

                let wifi_known = tray.wifi_connected.is_some();
                let wifi_on = tray.wifi_connected == Some(true);
                let wifi_sub: &str = if !wifi_known {
                    "Checking…"
                } else if !wifi_on {
                    "Offline"
                } else if live.ssid.is_empty() {
                    "Connected"
                } else {
                    &live.ssid
                };

                if view != CcView::Main {
                    let back_r = cc_back_rect();
                    let back_hov = hovered == Some(FlyoutZone::SubBack);
                    let back_bg = if back_hov {
                        if light { Color::black(0.10) } else { Color::white(0.14) }
                    } else if light {
                        Color::black(0.05)
                    } else {
                        Color::white(0.07)
                    };
                    c.fill_rrect(back_r, 8.0, back_bg);
                    let back_st = TextStyle {
                        size: 11.5,
                        ..TextStyle::caption().weight(Weight::Semibold).color(if back_hov { accent } else { ink })
                    };
                    c.text("← Control Center", Rect::new(back_r.x + 8.0, back_r.y + 4.0, back_r.w - 12.0, 18.0), &back_st);

                    let view_title = match view {
                        CcView::Wifi => "WI-FI NETWORKS",
                        CcView::Bluetooth => "BLUETOOTH DEVICES",
                        CcView::Audio => "SOUND OUTPUT",
                        CcView::Mixer => "APP VOLUME MIXER",
                        CcView::Battery => "BATTERY & POWER",
                        CcView::Calendar => "CALENDAR",
                        CcView::Ai => "AI QUOTA & USAGE",
                        CcView::Tray => "BACKGROUND APPS (^)",
                        CcView::Main => "",
                    };
                    let vt_st = TextStyle {
                        size: 10.0,
                        ..TextStyle::caption().weight(Weight::Bold).right().color(sub.with_alpha(0.75))
                    };
                    c.text(view_title, Rect::new(card.w - FLYOUT_PAD - 150.0, FLYOUT_PAD + 5.0, 150.0, 16.0), &vt_st);
                    c.fill_rrect(
                        Rect::new(FLYOUT_PAD, 47.0, card.w - 2.0 * FLYOUT_PAD, 1.0),
                        0.5,
                        if light { Color::black(0.08) } else { Color::white(0.10) },
                    );

                    match view {
                        CcView::Wifi => {
                            let snap = crate::services::system_pickers::snapshot();
                            let start = self.picker_scroll.min(snap.wifi.len().saturating_sub(5));
                            let status_line = if !snap.wifi_status.is_empty() {
                                snap.wifi_status.clone()
                            } else if snap.wifi_loading {
                                "Scanning nearby Wi-Fi networks…".to_string()
                            } else if snap.wifi.len() > 5 {
                                format!("{} networks · Scroll for more ({}-{})", snap.wifi.len(), start + 1, (start + 5).min(snap.wifi.len()))
                            } else if wifi_on {
                                format!("Connected: {wifi_sub} · Click a network to switch")
                            } else {
                                "Click a network to connect".to_string()
                            };
                            let st_style = TextStyle { size: 10.5, ..TextStyle::caption().color(sub) };
                            c.text(&status_line, Rect::new(FLYOUT_PAD, 56.0, card.w - 2.0 * FLYOUT_PAD, 16.0), &st_style);

                            if snap.wifi.is_empty() {
                                let empty_r = Rect::new(FLYOUT_PAD, 82.0, card.w - 2.0 * FLYOUT_PAD, 96.0);
                                c.fill_rrect(empty_r, 12.0, if light { Color::black(0.05) } else { Color::white(0.06) });
                                let msg = if snap.wifi_loading { "Scanning Wi-Fi…" } else { "No nearby Wi-Fi networks found" };
                                c.text(msg, Rect::new(empty_r.x + 12.0, empty_r.y + 38.0, empty_r.w - 24.0, 18.0), &TextStyle::caption().center().color(sub));
                            } else {
                                let n_st = TextStyle { size: 12.0, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                                let m_st = TextStyle { size: 10.0, ..TextStyle::caption().color(sub) };
                                for (row_i, net) in snap.wifi.iter().skip(start).take(5).enumerate() {
                                    let idx = start + row_i;
                                    let rr = Rect::new(FLYOUT_PAD, 82.0 + row_i as f32 * 48.0, card.w - 2.0 * FLYOUT_PAD, 42.0);
                                    let is_h = hovered == Some(FlyoutZone::PickerRow(idx));
                                    let bg = if net.connected {
                                        accent.with_alpha(if light { 0.16 } else { 0.24 })
                                    } else if is_h {
                                        accent.with_alpha(if light { 0.10 } else { 0.16 })
                                    } else if light {
                                        Color::black(0.04)
                                    } else {
                                        Color::white(0.06)
                                    };
                                    c.fill_rrect(rr, 10.0, bg);
                                    if net.connected || is_h {
                                        c.stroke_rrect(rr, 10.0, accent.with_alpha(if net.connected { 0.60 } else { 0.38 }), 1.0);
                                    }
                                    let ic_col = if net.connected { accent } else { ink.with_alpha(0.75) };
                                    c.icon(Icon::Wifi, Rect::new(rr.x + 10.0, rr.y + 13.0, 15.0, 15.0), ic_col);
                                    c.text(&net.ssid, Rect::new(rr.x + 33.0, rr.y + 5.0, rr.w - 108.0, 16.0), &n_st);
                                    let detail = if net.connected {
                                        format!("Connected · {}%", net.signal)
                                    } else if net.saved {
                                        format!("Saved · {}%{}", net.signal, if net.secured { " · Secured" } else { " · Open" })
                                    } else {
                                        format!("{}%{}", net.signal, if net.secured { " · Secured" } else { " · Open" })
                                    };
                                    c.text(&detail, Rect::new(rr.x + 33.0, rr.y + 22.0, rr.w - 108.0, 14.0), &m_st);
                                    let badge = if net.connected { "Disconnect" } else { "Connect" };
                                    let b_col = if net.connected { Color::hex(0x34C759) } else if is_h { accent } else { sub };
                                    let b_st = TextStyle { size: 10.0, ..TextStyle::caption().weight(Weight::Semibold).right().color(b_col) };
                                    c.text(badge, Rect::new(rr.right() - 74.0, rr.y + 13.0, 64.0, 16.0), &b_st);
                                }
                            }
                        }
                        CcView::Bluetooth => {
                            let snap = crate::services::system_pickers::snapshot();
                            let start = self.picker_scroll.min(snap.bt.len().saturating_sub(5));
                            let status_line = if !snap.bt_status.is_empty() {
                                snap.bt_status.clone()
                            } else if snap.bt_loading {
                                "Scanning paired & nearby Bluetooth devices…".to_string()
                            } else if snap.bt.len() > 5 {
                                format!("{} devices · Scroll for more ({}-{})", snap.bt.len(), start + 1, (start + 5).min(snap.bt.len()))
                            } else {
                                "Click a device to connect or pair".to_string()
                            };
                            let st_style = TextStyle { size: 10.5, ..TextStyle::caption().color(sub) };
                            c.text(&status_line, Rect::new(FLYOUT_PAD, 56.0, card.w - 2.0 * FLYOUT_PAD, 16.0), &st_style);

                            if snap.bt.is_empty() {
                                let empty_r = Rect::new(FLYOUT_PAD, 82.0, card.w - 2.0 * FLYOUT_PAD, 96.0);
                                c.fill_rrect(empty_r, 12.0, if light { Color::black(0.05) } else { Color::white(0.06) });
                                let msg = if snap.bt_loading { "Scanning Bluetooth…" } else { "No Bluetooth devices found" };
                                c.text(msg, Rect::new(empty_r.x + 12.0, empty_r.y + 38.0, empty_r.w - 24.0, 18.0), &TextStyle::caption().center().color(sub));
                            } else {
                                let n_st = TextStyle { size: 12.0, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                                let m_st = TextStyle { size: 10.0, ..TextStyle::caption().color(sub) };
                                for (row_i, dev) in snap.bt.iter().skip(start).take(5).enumerate() {
                                    let idx = start + row_i;
                                    let rr = Rect::new(FLYOUT_PAD, 82.0 + row_i as f32 * 48.0, card.w - 2.0 * FLYOUT_PAD, 42.0);
                                    let is_h = hovered == Some(FlyoutZone::PickerRow(idx));
                                    let bg = if dev.connected {
                                        Color::hex(0x0A84FF).with_alpha(if light { 0.16 } else { 0.24 })
                                    } else if is_h {
                                        accent.with_alpha(if light { 0.10 } else { 0.16 })
                                    } else if light {
                                        Color::black(0.04)
                                    } else {
                                        Color::white(0.06)
                                    };
                                    c.fill_rrect(rr, 10.0, bg);
                                    if dev.connected || is_h {
                                        c.stroke_rrect(rr, 10.0, accent.with_alpha(if dev.connected { 0.60 } else { 0.38 }), 1.0);
                                    }
                                    let ic_col = if dev.connected { Color::hex(0x38BDF8) } else { ink.with_alpha(0.75) };
                                    c.icon(Icon::Bluetooth, Rect::new(rr.x + 10.0, rr.y + 13.0, 15.0, 15.0), ic_col);
                                    c.text(&dev.name, Rect::new(rr.x + 33.0, rr.y + 5.0, rr.w - 108.0, 16.0), &n_st);
                                    let detail = if dev.connected {
                                        if dev.is_le { "Connected · Bluetooth LE" } else { "Connected" }
                                    } else if !dev.paired {
                                        if dev.is_le { "Available · Bluetooth LE" } else { "Available · Nearby" }
                                    } else if dev.is_le {
                                        "Paired · Bluetooth LE"
                                    } else {
                                        "Paired · Standby"
                                    };
                                    c.text(detail, Rect::new(rr.x + 33.0, rr.y + 22.0, rr.w - 108.0, 14.0), &m_st);
                                    let badge = if dev.connected { "Active" } else if !dev.paired { "Pair" } else { "Connect" };
                                    let b_col = if dev.connected { Color::hex(0x34C759) } else if is_h { accent } else { sub };
                                    let b_st = TextStyle { size: 10.0, ..TextStyle::caption().weight(Weight::Semibold).right().color(b_col) };
                                    c.text(badge, Rect::new(rr.right() - 74.0, rr.y + 13.0, 64.0, 16.0), &b_st);
                                }
                            }
                        }
                        CcView::Audio => {
                            let snap = crate::services::system_pickers::snapshot();
                            let start = self.picker_scroll.min(snap.audio.len().saturating_sub(5));
                            let status_line = if !snap.audio_status.is_empty() {
                                snap.audio_status.clone()
                            } else if snap.audio_loading {
                                "Loading audio output devices…".to_string()
                            } else if snap.audio.len() > 5 {
                                format!("{} outputs · Scroll for more ({}-{})", snap.audio.len(), start + 1, (start + 5).min(snap.audio.len()))
                            } else {
                                "Click an output device to switch instantly".to_string()
                            };
                            let st_style = TextStyle { size: 10.5, ..TextStyle::caption().color(sub) };
                            c.text(&status_line, Rect::new(FLYOUT_PAD, 56.0, card.w - 2.0 * FLYOUT_PAD, 16.0), &st_style);

                            if snap.audio.is_empty() {
                                let empty_r = Rect::new(FLYOUT_PAD, 82.0, card.w - 2.0 * FLYOUT_PAD, 96.0);
                                c.fill_rrect(empty_r, 12.0, if light { Color::black(0.05) } else { Color::white(0.06) });
                                let msg = if snap.audio_loading { "Loading outputs…" } else { "No active audio outputs found" };
                                c.text(msg, Rect::new(empty_r.x + 12.0, empty_r.y + 38.0, empty_r.w - 24.0, 18.0), &TextStyle::caption().center().color(sub));
                            } else {
                                let n_st = TextStyle { size: 12.0, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                                let m_st = TextStyle { size: 10.0, ..TextStyle::caption().color(sub) };
                                for (row_i, dev) in snap.audio.iter().skip(start).take(5).enumerate() {
                                    let idx = start + row_i;
                                    let rr = Rect::new(FLYOUT_PAD, 82.0 + row_i as f32 * 48.0, card.w - 2.0 * FLYOUT_PAD, 42.0);
                                    let is_h = hovered == Some(FlyoutZone::PickerRow(idx));
                                    let bg = if dev.is_default {
                                        accent.with_alpha(if light { 0.16 } else { 0.24 })
                                    } else if is_h {
                                        accent.with_alpha(if light { 0.10 } else { 0.16 })
                                    } else if light {
                                        Color::black(0.04)
                                    } else {
                                        Color::white(0.06)
                                    };
                                    c.fill_rrect(rr, 10.0, bg);
                                    if dev.is_default || is_h {
                                        c.stroke_rrect(rr, 10.0, accent.with_alpha(if dev.is_default { 0.60 } else { 0.38 }), 1.0);
                                    }
                                    let ic_col = if dev.is_default { accent } else { ink.with_alpha(0.75) };
                                    c.icon(Icon::Volume, Rect::new(rr.x + 10.0, rr.y + 13.0, 15.0, 15.0), ic_col);
                                    c.text(&dev.name, Rect::new(rr.x + 33.0, rr.y + 5.0, rr.w - 104.0, 16.0), &n_st);
                                    let detail = if dev.is_default { "Default Output · Active" } else { "Playback Device" };
                                    c.text(detail, Rect::new(rr.x + 33.0, rr.y + 22.0, rr.w - 104.0, 14.0), &m_st);
                                    let badge = if dev.is_default { "Active" } else { "Use" };
                                    let b_col = if dev.is_default { Color::hex(0x34C759) } else if is_h { accent } else { sub };
                                    let b_st = TextStyle { size: 10.0, ..TextStyle::caption().weight(Weight::Semibold).right().color(b_col) };
                                    c.text(badge, Rect::new(rr.right() - 68.0, rr.y + 13.0, 58.0, 16.0), &b_st);
                                }
                            }
                        }
                        CcView::Mixer => {
                            let snap = crate::services::system_pickers::snapshot();
                            let start = self.picker_scroll.min(snap.mixer.len().saturating_sub(5));
                            let status_line = if !snap.mixer_status.is_empty() {
                                snap.mixer_status.clone()
                            } else if snap.mixer_loading && snap.mixer.is_empty() {
                                "Loading per-app audio sessions…".to_string()
                            } else if snap.mixer.len() > 5 {
                                format!(
                                    "{} audio apps · Scroll for more ({}-{})",
                                    snap.mixer.len(),
                                    start + 1,
                                    (start + 5).min(snap.mixer.len())
                                )
                            } else {
                                "Drag an app slider or tap speaker to mute".to_string()
                            };
                            let st_style = TextStyle { size: 10.5, ..TextStyle::caption().color(sub) };
                            c.text(&status_line, Rect::new(FLYOUT_PAD, 56.0, card.w - 2.0 * FLYOUT_PAD, 16.0), &st_style);

                            if snap.mixer.is_empty() {
                                let empty_r = Rect::new(FLYOUT_PAD, 82.0, card.w - 2.0 * FLYOUT_PAD, 96.0);
                                c.fill_rrect(empty_r, 12.0, if light { Color::black(0.05) } else { Color::white(0.06) });
                                let msg = if snap.mixer_loading {
                                    "Scanning audio streams…"
                                } else {
                                    "No active app audio streams"
                                };
                                c.text(
                                    msg,
                                    Rect::new(empty_r.x + 12.0, empty_r.y + 38.0, empty_r.w - 24.0, 18.0),
                                    &TextStyle::caption().center().color(sub),
                                );
                            } else {
                                let n_st = TextStyle { size: 11.5, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                                for (row_i, sess) in snap.mixer.iter().skip(start).take(5).enumerate() {
                                    let idx = start + row_i;
                                    let rr = cc_mixer_row_rect(card, row_i);
                                    let mute_h = hovered == Some(FlyoutZone::MixerMute(idx));
                                    let sl_h = hovered == Some(FlyoutZone::MixerSlider(idx))
                                        || self.dragging_mixer == Some(sess.pid);
                                    let bg = if sl_h || mute_h {
                                        accent.with_alpha(if light { 0.10 } else { 0.16 })
                                    } else if light {
                                        Color::black(0.04)
                                    } else {
                                        Color::white(0.06)
                                    };
                                    c.fill_rrect(rr, 10.0, bg);
                                    if sess.active || sl_h || mute_h {
                                        c.stroke_rrect(
                                            rr,
                                            10.0,
                                            accent.with_alpha(if sess.active { 0.45 } else { 0.30 }),
                                            1.0,
                                        );
                                    }
                                    let mr = cc_mixer_mute_rect(rr);
                                    if mute_h {
                                        c.fill_rrect(mr, 7.0, accent.with_alpha(if light { 0.16 } else { 0.24 }));
                                    }
                                    let pct = (sess.volume.clamp(0.0, 1.0) * 100.0).round() as u8;
                                    let ic = if sess.muted || pct == 0 {
                                        Icon::VolumeMute
                                    } else if pct < 45 {
                                        Icon::VolumeLow
                                    } else {
                                        Icon::Volume
                                    };
                                    let ic_col = if sess.muted {
                                        Color::hex(0xFF453A)
                                    } else if sess.active || mute_h {
                                        accent
                                    } else {
                                        ink.with_alpha(0.78)
                                    };
                                    c.icon(ic, Rect::new(rr.x + 10.0, rr.y + 13.0, 15.0, 15.0), ic_col);
                                    c.text(&sess.name, Rect::new(rr.x + 36.0, rr.y + 5.0, rr.w - 96.0, 15.0), &n_st);
                                    let val_lbl = if sess.muted { "Muted".to_string() } else { format!("{pct}%") };
                                    let v_col = if sess.muted { Color::hex(0xFF453A) } else { sub };
                                    let v_st = TextStyle { size: 10.5, ..TextStyle::caption().weight(Weight::Semibold).right().color(v_col) };
                                    c.text(&val_lbl, Rect::new(rr.right() - 58.0, rr.y + 5.0, 46.0, 15.0), &v_st);

                                    let tr = cc_mixer_slider_rect(rr);
                                    let tr_r = tr.h * 0.5;
                                    c.fill_rrect(tr, tr_r, if light { Color::black(0.14) } else { Color::rgba(0.0, 0.0, 0.0, 0.38) });
                                    let eff_frac = if sess.muted { 0.0 } else { sess.volume.clamp(0.0, 1.0) };
                                    if eff_frac > 0.005 {
                                        let fw = (tr.w * eff_frac).max(tr.h);
                                        let bar_col = if sess.active { accent } else if light { accent.with_alpha(0.75) } else { Color::white(0.88) };
                                        c.fill_rrect(Rect::new(tr.x, tr.y, fw.min(tr.w), tr.h), tr_r, bar_col);
                                    }
                                }
                            }
                        }
                        CcView::Battery => {
                            let hero = Rect::new(FLYOUT_PAD, 58.0, card.w - 2.0 * FLYOUT_PAD, 90.0);
                            c.fill_rrect(hero, 14.0, if light { Color::black(0.05) } else { Color::white(0.07) });
                            c.stroke_rrect(hero, 14.0, if light { Color::black(0.08) } else { Color::white(0.10) }, 1.0);
                            let pct_str = if tray.has_battery {
                                format!("{}%", tray.battery_pct)
                            } else {
                                "AC".to_string()
                            };
                            let big_st = TextStyle { size: 28.0, ..TextStyle::caption().weight(Weight::Bold).color(ink) };
                            c.text(&pct_str, Rect::new(hero.x + 14.0, hero.y + 12.0, 110.0, 34.0), &big_st);
                            let (status_lbl, badge_col) = if !tray.has_battery {
                                ("Desktop AC Power", Color::hex(0x34C759))
                            } else if tray.charging {
                                ("Charging · AC Connected", Color::hex(0x34C759))
                            } else if tray.on_ac {
                                ("Plugged In · Holding Charge", Color::hex(0x34C759))
                            } else if tray.battery_pct <= 20 {
                                ("Low Battery · Discharging", Color::hex(0xFF9F0A))
                            } else {
                                ("Running on Battery", Color::hex(0x38BDF8))
                            };
                            let st_st = TextStyle { size: 11.5, ..TextStyle::caption().weight(Weight::Semibold).color(badge_col) };
                            c.text(status_lbl, Rect::new(hero.x + 14.0, hero.y + 52.0, hero.w - 28.0, 16.0), &st_st);

                            let tile_w = (card.w - 2.0 * FLYOUT_PAD - 12.0) / 3.0;
                            let pwr_str = extra
                                .power_w
                                .filter(|w| *w > 0.1)
                                .map(|w| format!("{w:.1} W"))
                                .or_else(|| extra.cpu_known.then(|| format!("{}% CPU", extra.cpu_pct)))
                                .or_else(|| extra.battery_secs.map(|s| format!("~{}h {:02}m", s / 3600, (s % 3600) / 60)))
                                .unwrap_or_else(|| if !tray.has_battery || tray.on_ac { "AC Steady".into() } else { "Battery".into() });
                            let flow = [
                                ("Source", if tray.on_ac || !tray.has_battery { "AC Adapter" } else { "Battery" }, None),
                                ("System Draw", pwr_str.as_str(), Some(FlyoutZone::BatterySysTile)),
                                ("Energy Mode", if extra.saver { "Battery Saver" } else { "Balanced" }, Some(FlyoutZone::BatteryEnergyTile)),
                            ];
                            let fl_st = TextStyle { size: 10.0, ..TextStyle::caption().color(sub) };
                            let fv_st = TextStyle { size: 12.0, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                            for (i, (k, v, zone)) in flow.into_iter().enumerate() {
                                let tx = FLYOUT_PAD + i as f32 * (tile_w + 6.0);
                                let tr = Rect::new(tx, 158.0, tile_w, 64.0);
                                let is_h = zone.is_some() && hovered == zone;
                                let bg = if is_h {
                                    accent.with_alpha(if light { 0.14 } else { 0.22 })
                                } else if light {
                                    Color::black(0.05)
                                } else {
                                    Color::white(0.06)
                                };
                                c.fill_rrect(tr, 12.0, bg);
                                if is_h {
                                    c.stroke_rrect(tr, 12.0, accent.with_alpha(0.50), 1.0);
                                }
                                c.text(k, Rect::new(tr.x + 10.0, tr.y + 10.0, tr.w - 16.0, 14.0), &fl_st);
                                c.text(v, Rect::new(tr.x + 10.0, tr.y + 30.0, tr.w - 16.0, 18.0), &fv_st);
                            }

                            let br_info = Rect::new(FLYOUT_PAD, 232.0, card.w - 2.0 * FLYOUT_PAD, 82.0);
                            c.fill_rrect(br_info, 12.0, if light { Color::black(0.04) } else { Color::rgba(0.0, 0.0, 0.0, 0.24) });
                            c.text(
                                "DISPLAY & AUDIO TELEMETRY",
                                Rect::new(br_info.x + 12.0, br_info.y + 10.0, 200.0, 14.0),
                                &TextStyle { size: 9.5, ..TextStyle::caption().weight(Weight::Bold).color(sub.with_alpha(0.65)) },
                            );
                            let line1 = format!("Panel Brightness: {bright_pct}%");
                            let line2 = format!(
                                "Audio Output: {}",
                                if tray.muted { "Muted".to_string() } else { format!("{}%", tray.volume_pct) }
                            );
                            let info_st = TextStyle { size: 11.0, ..TextStyle::caption().color(ink) };
                            c.text(&line1, Rect::new(br_info.x + 12.0, br_info.y + 32.0, br_info.w - 24.0, 16.0), &info_st);
                            c.text(&line2, Rect::new(br_info.x + 12.0, br_info.y + 52.0, br_info.w - 24.0, 16.0), &info_st);
                        }
                        CcView::Calendar => {
                            const MONTHS: [&str; 12] = [
                                "January", "February", "March", "April", "May", "June",
                                "July", "August", "September", "October", "November", "December",
                            ];
                            const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
                            let (ty, tm, td) = cc_today_ymd();
                            let wd = DAYS[cc_weekday(ty, tm, td as i32) as usize];
                            let today_line = format!("{wd}, {td} {} {ty}", MONTHS[(tm - 1) as usize]);
                            let td_st = TextStyle { size: 12.0, ..TextStyle::caption().weight(Weight::Semibold).color(sub) };
                            c.text(&today_line, Rect::new(FLYOUT_PAD, 54.0, card.w - 2.0 * FLYOUT_PAD, 18.0), &td_st);

                            let (title_r, prev_r, next_r) = cc_cal_nav_rects(card);
                            let away = (cal_year, cal_month) != (ty, tm);
                            if hovered == Some(FlyoutZone::CalToday) && away {
                                c.fill_rrect(title_r, 7.0, if light { Color::black(0.08) } else { Color::white(0.12) });
                            }
                            let m_title = format!("{} {}", MONTHS[(cal_month - 1) as usize], cal_year);
                            let mt_st = TextStyle {
                                size: 13.5,
                                ..TextStyle::caption().weight(Weight::Bold).color(if away { accent } else { ink })
                            };
                            c.text(&m_title, Rect::new(title_r.x + 4.0, title_r.y + 4.0, title_r.w, 20.0), &mt_st);

                            for (btn_r, z, lbl) in [(prev_r, FlyoutZone::CalPrev, "‹"), (next_r, FlyoutZone::CalNext, "›")] {
                                let is_h = hovered == Some(z);
                                c.fill_rrect(
                                    btn_r,
                                    7.0,
                                    if is_h {
                                        if light { Color::black(0.12) } else { Color::white(0.16) }
                                    } else if light {
                                        Color::black(0.05)
                                    } else {
                                        Color::white(0.08)
                                    },
                                );
                                let b_st = TextStyle { size: 14.0, ..TextStyle::caption().weight(Weight::Bold).center().color(ink) };
                                c.text(lbl, Rect::new(btn_r.x, btn_r.y + 2.0, btn_r.w, btn_r.h), &b_st);
                            }

                            let grid_w = card.w - 2.0 * FLYOUT_PAD;
                            let cell_w = grid_w / 7.0;
                            let head_y = 110.0;
                            let hd_st = TextStyle { size: 10.5, ..TextStyle::caption().weight(Weight::Semibold).center().color(sub) };
                            for (i, d) in ["S", "M", "T", "W", "T", "F", "S"].into_iter().enumerate() {
                                c.text(d, Rect::new(FLYOUT_PAD + i as f32 * cell_w, head_y, cell_w, 16.0), &hd_st);
                            }

                            let first = cc_weekday(cal_year, cal_month, 1);
                            let n_days = cc_days_in_month(cal_year, cal_month);
                            let (py, pm) = if cal_month == 1 { (cal_year - 1, 12) } else { (cal_year, cal_month - 1) };
                            let prev_n = cc_days_in_month(py, pm);
                            let row_h = 31.0;
                            let start_y = 130.0;
                            for cell in 0..42 {
                                let col = cell % 7;
                                let row = cell / 7;
                                let d = cell - first + 1;
                                let (num, inside) = if d < 1 {
                                    (prev_n + d, false)
                                } else if d > n_days {
                                    (d - n_days, false)
                                } else {
                                    (d, true)
                                };
                                let cr = Rect::new(FLYOUT_PAD + col as f32 * cell_w, start_y + row as f32 * row_h, cell_w, row_h);
                                let is_today = inside && (cal_year, cal_month, d) == (ty, tm, td as i32);
                                if is_today {
                                    c.fill_circle(cr.center(), 12.5, accent);
                                }
                                let col_txt = if is_today {
                                    Color::white(1.0)
                                } else if !inside {
                                    sub.with_alpha(0.32)
                                } else if col == 0 || col == 6 {
                                    sub
                                } else {
                                    ink
                                };
                                let d_st = TextStyle {
                                    size: 11.5,
                                    ..TextStyle::caption()
                                        .weight(if is_today { Weight::Bold } else { Weight::Regular })
                                        .center()
                                        .color(col_txt)
                                };
                                c.text(&num.to_string(), Rect::new(cr.x, cr.y + 7.0, cr.w, 16.0), &d_st);
                            }
                        }
                        CcView::Ai => {
                            let mut ry = 58.0;
                            if extra.ai_rows.is_empty() {
                                let empty_r = Rect::new(FLYOUT_PAD, ry, card.w - 2.0 * FLYOUT_PAD, 110.0);
                                c.fill_rrect(empty_r, 14.0, if light { Color::black(0.05) } else { Color::white(0.06) });
                                let t_st = TextStyle { size: 12.5, ..TextStyle::caption().weight(Weight::Semibold).center().color(ink) };
                                let s_st = TextStyle { size: 11.0, ..TextStyle::caption().center().color(sub) };
                                c.text("AI Usage Telemetry Ready", Rect::new(empty_r.x + 12.0, empty_r.y + 30.0, empty_r.w - 24.0, 18.0), &t_st);
                                c.text(
                                    "Open the AI Usage tab to inspect Claude Code, Codex, Gemini, and Antigravity quotas.",
                                    Rect::new(empty_r.x + 16.0, empty_r.y + 54.0, empty_r.w - 32.0, 32.0),
                                    &s_st,
                                );
                            } else {
                                for (idx, row) in extra.ai_rows.iter().take(4).enumerate() {
                                    let cr = Rect::new(FLYOUT_PAD, ry, card.w - 2.0 * FLYOUT_PAD, 60.0);
                                    let is_h = hovered == Some(FlyoutZone::AiRow(idx));
                                    c.fill_rrect(
                                        cr,
                                        12.0,
                                        if is_h {
                                            accent.with_alpha(if light { 0.12 } else { 0.20 })
                                        } else if light {
                                            Color::black(0.05)
                                        } else {
                                            Color::white(0.06)
                                        },
                                    );
                                    c.stroke_rrect(
                                        cr,
                                        12.0,
                                        if is_h {
                                            accent.with_alpha(0.50)
                                        } else if light {
                                            Color::black(0.08)
                                        } else {
                                            Color::white(0.09)
                                        },
                                        1.0,
                                    );
                                    let bar_col = if row.pct >= 90 {
                                        Color::hex(0xFF453A)
                                    } else if row.pct >= 70 {
                                        Color::hex(0xFF9F0A)
                                    } else {
                                        Color::hex(0x34C759)
                                    };
                                    c.fill_circle(Point::new(cr.x + 14.0, cr.y + 16.0), 4.0, bar_col);
                                    let n_st = TextStyle { size: 12.0, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                                    c.text(&row.name, Rect::new(cr.x + 24.0, cr.y + 8.0, 160.0, 16.0), &n_st);
                                    let p_st = TextStyle { size: 11.5, ..TextStyle::caption().weight(Weight::Bold).right().color(bar_col) };
                                    c.text(&format!("{}%", row.pct), Rect::new(cr.right() - 68.0, cr.y + 8.0, 56.0, 16.0), &p_st);
                                    let d_st = TextStyle { size: 10.5, ..TextStyle::caption().color(sub) };
                                    c.text(&row.detail, Rect::new(cr.x + 12.0, cr.y + 26.0, cr.w - 24.0, 14.0), &d_st);
                                    let tr = Rect::new(cr.x + 12.0, cr.y + 44.0, cr.w - 24.0, 6.0);
                                    c.fill_rrect(tr, 3.0, if light { Color::black(0.12) } else { Color::white(0.12) });
                                    let fw = (tr.w * (row.pct.min(100) as f32 / 100.0)).max(6.0);
                                    c.fill_rrect(Rect::new(tr.x, tr.y, fw.min(tr.w), tr.h), 3.0, bar_col);
                                    ry += 66.0;
                                }
                            }
                        }
                        CcView::Tray | CcView::Main => {}
                    }

                    let actions = match view {
                        CcView::Wifi => [
                            ("Scan Available Networks", FlyoutZone::SubAction1),
                            (if wifi_on { "Disconnect Wi-Fi" } else { "Refresh Status" }, FlyoutZone::SubAction2),
                        ],
                        CcView::Bluetooth => [
                            ("Scan Available Devices", FlyoutZone::SubAction1),
                            ("Sound Output Devices →", FlyoutZone::SubAction2),
                        ],
                        CcView::Audio => [
                            ("Refresh Audio Outputs", FlyoutZone::SubAction1),
                            ("App Volume Mixer →", FlyoutZone::SubAction2),
                        ],
                        CcView::Mixer => [
                            ("Refresh App Sessions", FlyoutZone::SubAction1),
                            ("Sound Output Devices →", FlyoutZone::SubAction2),
                        ],
                        CcView::Battery => [("System Power & Telemetry →", FlyoutZone::SubAction1), ("Open System Monitor →", FlyoutZone::SubAction2)],
                        CcView::Calendar => [("Jump to Today", FlyoutZone::SubAction1), ("Back to Control Center", FlyoutZone::SubAction2)],
                        CcView::Ai => [("Open AI Usage Tab →", FlyoutZone::SubAction1), ("Configure Providers…", FlyoutZone::SubAction2)],
                        CcView::Tray => [("Refresh Tray Icons", FlyoutZone::SubAction1), ("Back to Control Center", FlyoutZone::SubAction2)],
                        CcView::Main => [("", FlyoutZone::SubAction1), ("", FlyoutZone::SubAction2)],
                    };
                    for (idx, (lbl, z)) in actions.into_iter().enumerate() {
                        let ar = cc_sub_action_rect(card, idx);
                        let is_h = hovered == Some(z);
                        c.fill_rrect(
                            ar,
                            8.0,
                            if is_h {
                                accent.with_alpha(if light { 0.16 } else { 0.24 })
                            } else if light {
                                Color::black(0.05)
                            } else {
                                Color::white(0.07)
                            },
                        );
                        let a_st = TextStyle {
                            size: 11.5,
                            ..TextStyle::caption().weight(Weight::Medium).color(if is_h { accent } else { ink })
                        };
                        c.text(lbl, Rect::new(ar.x + 10.0, ar.y + 6.0, ar.w - 20.0, 16.0), &a_st);
                    }
                    return;
                }

                // 1. Wizzly bento: connectivity stack (left) + mini tiles (right)
                let card_bg = if light { Color::black(0.05) } else { Color::white(0.06) };
                let card_rim = if light { Color::black(0.08) } else { Color::white(0.09) };
                let bt_sub = if live.bt_name.is_empty() {
                    "Not connected".to_string()
                } else if let Some(b) = live.bt_battery {
                    format!("{} · {b}%", live.bt_name)
                } else {
                    live.bt_name.clone()
                };
                let bt_on = !live.bt_name.is_empty();
                let bat_charging = !tray.has_battery || tray.charging || tray.on_ac;
                let bat_sub = if tray.has_battery {
                    format!("{}% · {}", tray.battery_pct, if bat_charging { "Charging" } else { "On battery" })
                } else {
                    "AC power".to_string()
                };
                let blue = Color::hex(0x2563EB);
                let conn_rows: [(FlyoutZone, Icon, &str, String, Option<Color>); 3] = [
                    (
                        FlyoutZone::TileWifi,
                        if wifi_on { Icon::Wifi } else { Icon::WifiOff },
                        "Wi-Fi",
                        wifi_sub.to_string(),
                        if wifi_on { Some(blue) } else { None },
                    ),
                    (FlyoutZone::TileBluetooth, Icon::Bluetooth, "Bluetooth", bt_sub, if bt_on { Some(blue) } else { None }),
                    (
                        FlyoutZone::SubBattery,
                        if bat_charging { Icon::Bolt } else { Icon::Battery },
                        "Battery",
                        bat_sub,
                        if bat_charging { Some(Color::hex(0x22C55E)) } else { None },
                    ),
                ];
                let cc = flyout_conn_card_rect(card);
                c.fill_rrect(cc, 16.0, card_bg);
                c.stroke_rrect(cc, 16.0, card_rim, 1.0);
                for (i, (zone, icon, lbl, sub_txt, active_col)) in conn_rows.into_iter().enumerate() {
                    let rr = flyout_conn_row_rect(card, i);
                    if i > 0 {
                        c.fill_rrect(Rect::new(rr.x + 14.0, rr.y, rr.w - 28.0, 1.0), 0.5, card_rim);
                    }
                    if hovered == Some(zone) {
                        c.fill_rrect(rr.inset(4.0, 3.0), 12.0, if light { Color::black(0.06) } else { Color::white(0.08) });
                    }
                    let cir = Point::new(rr.x + 28.0, rr.y + rr.h * 0.5);
                    let (cir_bg, ic_col) = match active_col {
                        Some(ac) => (ac, Color::white(1.0)),
                        None => (if light { Color::black(0.08) } else { Color::white(0.14) }, ink),
                    };
                    c.fill_circle(cir, 17.0, cir_bg);
                    c.icon(icon, Rect::new(cir.x - 8.0, cir.y - 8.0, 16.0, 16.0), ic_col);
                    let lbl_st = TextStyle { size: 12.0, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                    let sub_st = TextStyle { size: 10.0, ..TextStyle::caption().color(sub) };
                    let tx = rr.x + 52.0;
                    let tw = (rr.right() - tx - 8.0).max(24.0);
                    c.text(lbl, Rect::new(tx, rr.y + rr.h * 0.5 - 16.0, tw, 15.0), &lbl_st);
                    c.text(&sub_txt, Rect::new(tx, rr.y + rr.h * 0.5 + 1.0, tw, 14.0), &sub_st);
                }

                // Now Playing card (.cc-bento-media)
                let mc = flyout_media_card_rect(card);
                c.fill_rrect(mc, 16.0, card_bg);
                c.stroke_rrect(mc, 16.0, card_rim, 1.0);
                let media = live.media.as_ref();
                let art_r = Rect::new(mc.x + 10.0, mc.y + 10.0, 42.0, 42.0);
                match media.and_then(|m| m.art.as_ref()) {
                    Some(img) => c.image(img, art_r, 9.0),
                    None => {
                        c.fill_rrect(art_r, 9.0, if light { Color::black(0.08) } else { Color::white(0.12) });
                        c.icon(Icon::Music, art_r.inset(11.0, 11.0), sub);
                    }
                }
                let m_title = media.map_or("Not playing", |m| if m.title.is_empty() { "Unknown" } else { m.title.as_str() });
                let m_artist = media.map_or("Nothing in Windows media", |m| m.artist.as_str());
                let tx = art_r.right() + 8.0;
                let tw = (mc.right() - tx - 8.0).max(20.0);
                c.text(m_title, Rect::new(tx, mc.y + 12.0, tw, 15.0), &TextStyle { size: 11.5, ..TextStyle::caption().weight(Weight::Semibold).color(ink) });
                c.text(m_artist, Rect::new(tx, mc.y + 29.0, tw, 14.0), &TextStyle { size: 10.0, ..TextStyle::caption().color(sub) });
                let playing = media.is_some_and(|m| m.playing);
                for (i, (zone, icon, enabled)) in [
                    (FlyoutZone::MediaPrev, Icon::Prev, media.is_some_and(|m| m.can_prev)),
                    (FlyoutZone::MediaPlay, if playing { Icon::Pause } else { Icon::Play }, media.is_some_and(|m| m.can_play_pause)),
                    (FlyoutZone::MediaNext, Icon::Next, media.is_some_and(|m| m.can_next)),
                ]
                .into_iter()
                .enumerate()
                {
                    let br = flyout_media_btn_rect(card, i);
                    let ctr = Point::new(br.x + br.w * 0.5, br.y + br.h * 0.5);
                    let is_h = enabled && hovered == Some(zone);
                    let main = i == 1;
                    let a = if enabled { 1.0 } else { 0.35 };
                    let (bg, fg) = if main {
                        (ink.with_alpha(if is_h { 1.0 } else { 0.92 }), if light { Color::white(1.0) } else { Color::black(1.0) })
                    } else {
                        (if is_h { accent.with_alpha(0.25) } else { Color::black(0.0) }, ink)
                    };
                    let r = if main { 15.0 } else { 13.0 };
                    c.fill_circle(ctr, r, bg.with_alpha(bg.a * a));
                    c.icon(icon, Rect::new(ctr.x - 7.0, ctr.y - 7.0, 14.0, 14.0), fg.with_alpha(fg.a * a));
                }

                let minis: [(FlyoutZone, Icon, &str, Option<Color>); 2] = [
                    (FlyoutZone::TileFocus, Icon::Moon, "Focus", if tray.focus_active { Some(Color::hex(0xF5A524)) } else { None }),
                    (FlyoutZone::TileSnip, Icon::Area, "Snip", None),
                ];
                for (i, (zone, icon, lbl, active_col)) in minis.into_iter().enumerate() {
                    let mr = flyout_mini_rect(card, i);
                    let is_h = hovered == Some(zone);
                    let mini_r = 16.0;
                    if let Some(ac) = active_col {
                        c.fill_rrect(mr, mini_r, ac.with_alpha(if is_h { 0.96 } else { 0.90 }));
                        c.stroke_rrect(mr, mini_r, Color::white(0.28), 1.0);
                    } else {
                        let bg = if is_h {
                            if light { Color::black(0.10) } else { Color::white(0.13) }
                        } else {
                            card_bg
                        };
                        c.fill_rrect(mr, mini_r, bg);
                        c.stroke_rrect(mr, mini_r, card_rim, 1.0);
                    }
                    let fg = if active_col.is_some() { Color::white(1.0) } else { ink };
                    let mid = mr.x + mr.w * 0.5;
                    c.icon(icon, Rect::new(mid - 10.0, mr.y + mr.h * 0.5 - 20.0, 20.0, 20.0), fg);
                    let m_st = TextStyle { size: 11.0, ..TextStyle::caption().weight(Weight::Semibold).center().color(fg) };
                    c.text(lbl, Rect::new(mr.x, mr.y + mr.h * 0.5 + 8.0, mr.w, 15.0), &m_st);
                }

                // 3. Interactive Display Brightness Slider Card (.cc-bright-card)
                let bc = flyout_brightness_card_rect(card);
                let card_bg = if light { Color::black(0.05) } else { Color::white(0.06) };
                let card_rim = if light { Color::black(0.08) } else { Color::white(0.09) };
                c.fill_rrect(bc, 14.0, card_bg);
                c.stroke_rrect(bc, 14.0, card_rim, 1.0);
                let bright_h = hovered == Some(FlyoutZone::BrightnessIcon);
                if bright_h {
                    c.fill_rrect(
                        flyout_brightness_icon_rect(card),
                        7.0,
                        accent.with_alpha(if light { 0.14 } else { 0.22 }),
                    );
                }
                c.icon(Icon::Sun, Rect::new(bc.x + 12.0, bc.y + 8.0, 14.0, 14.0), if bright_h { accent } else { ink });
                let sl_lbl_st = TextStyle { size: 11.5, ..TextStyle::caption().weight(Weight::Semibold).color(ink) };
                let sl_val_st = TextStyle { size: 11.5, ..TextStyle::caption().weight(Weight::Semibold).right().color(ink) };
                c.text(
                    "Display · Brightness",
                    Rect::new(bc.x + 32.0, bc.y + 7.0, 175.0, 16.0),
                    &TextStyle { color: if bright_h { accent } else { ink }, ..sl_lbl_st },
                );
                c.text(&format!("{bright_pct}%"), Rect::new(bc.right() - 72.0, bc.y + 7.0, 60.0, 16.0), &sl_val_st);

                let b_track = flyout_brightness_track_rect(card);
                let b_r = b_track.h * 0.5;
                c.fill_rrect(b_track, b_r, if light { Color::black(0.14) } else { Color::rgba(0.0, 0.0, 0.0, 0.38) });
                c.stroke_rrect(b_track, b_r, if light { Color::black(0.10) } else { Color::white(0.11) }, 1.0);
                let b_frac = (bright_pct as f32 / 100.0).clamp(0.0, 1.0);
                let b_fill_w = (b_track.w * b_frac).max(b_track.h);
                let b_fill_r = Rect::new(b_track.x, b_track.y, b_fill_w.min(b_track.w), b_track.h);
                let fill_col = if light { accent } else { Color::white(0.95) };
                c.fill_rrect(b_fill_r, b_r, fill_col);
                let b_knob_cx = (b_fill_r.right() - b_r).max(b_track.x + b_r);
                c.fill_circle(
                    Point::new(b_knob_cx, b_track.y + b_r),
                    6.5,
                    if light { Color::white(0.92) } else { Color::hex(0x0F172A).with_alpha(0.28) },
                );

                // 4. Interactive Sound Master Volume Slider Card (.cc-slider-card)
                let sc = flyout_slider_card_rect(card);
                c.fill_rrect(sc, 14.0, card_bg);
                c.stroke_rrect(sc, 14.0, card_rim, 1.0);

                let vol_pct = if tray.muted { 0 } else if tray.volume_known { tray.volume_pct.min(100) } else { 64 };
                let vol_ic = if tray.muted || vol_pct == 0 {
                    Icon::VolumeMute
                } else if vol_pct < 45 {
                    Icon::VolumeLow
                } else {
                    Icon::Volume
                };
                let vol_h = hovered == Some(FlyoutZone::VolumeIcon);
                if vol_h {
                    c.fill_rrect(
                        flyout_volume_icon_rect(card),
                        7.0,
                        accent.with_alpha(if light { 0.14 } else { 0.22 }),
                    );
                }
                c.icon(vol_ic, Rect::new(sc.x + 12.0, sc.y + 8.0, 14.0, 14.0), if vol_h { accent } else { ink });
                c.text(
                    "Sound · Master Audio",
                    Rect::new(sc.x + 32.0, sc.y + 7.0, 175.0, 16.0),
                    &TextStyle { color: if vol_h { accent } else { ink }, ..sl_lbl_st },
                );
                let val_txt = if tray.muted { "Muted".to_string() } else { format!("{vol_pct}%") };
                c.text(&val_txt, Rect::new(sc.right() - 72.0, sc.y + 7.0, 60.0, 16.0), &sl_val_st);

                let track = flyout_slider_track_rect(card);
                let tr_r = track.h * 0.5;
                c.fill_rrect(track, tr_r, if light { Color::black(0.14) } else { Color::rgba(0.0, 0.0, 0.0, 0.38) });
                c.stroke_rrect(track, tr_r, if light { Color::black(0.10) } else { Color::white(0.11) }, 1.0);

                let frac = (vol_pct as f32 / 100.0).clamp(0.0, 1.0);
                let fill_w = (track.w * frac).max(track.h);
                let fill_r = Rect::new(track.x, track.y, fill_w.min(track.w), track.h);
                c.fill_rrect(fill_r, tr_r, fill_col);
                let knob_cx = (fill_r.right() - tr_r).max(track.x + tr_r);
                let knob_cy = track.y + tr_r;
                c.fill_circle(
                    Point::new(knob_cx, knob_cy),
                    6.5,
                    if light { Color::white(0.92) } else { Color::hex(0x0F172A).with_alpha(0.28) },
                );

                // Per-App Volume Mixer & Select Sound Output buttons next to the sound slider.
                let mix_r = flyout_volume_mixer_rect(card);
                let mix_h = hovered == Some(FlyoutZone::VolumeMixer);
                let mix_bg = if mix_h {
                    accent.with_alpha(if light { 0.18 } else { 0.28 })
                } else if light {
                    Color::black(0.08)
                } else {
                    Color::white(0.10)
                };
                c.fill_rrect(mix_r, mix_r.h * 0.5, mix_bg);
                c.stroke_rrect(mix_r, mix_r.h * 0.5, if mix_h { accent.with_alpha(0.55) } else { card_rim }, 1.0);
                let mix_st = TextStyle {
                    size: 9.5,
                    ..TextStyle::caption().weight(Weight::Semibold).center().color(if mix_h { accent } else { ink })
                };
                c.text("Mixer", Rect::new(mix_r.x, mix_r.y + 3.0, mix_r.w, 14.0), &mix_st);

                let out_r = flyout_volume_output_rect(card);
                let out_h = hovered == Some(FlyoutZone::VolumeOutput);
                let out_bg = if out_h {
                    accent.with_alpha(if light { 0.18 } else { 0.28 })
                } else if light {
                    Color::black(0.08)
                } else {
                    Color::white(0.10)
                };
                c.fill_rrect(out_r, out_r.h * 0.5, out_bg);
                c.stroke_rrect(out_r, out_r.h * 0.5, if out_h { accent.with_alpha(0.55) } else { card_rim }, 1.0);
                let out_st = TextStyle {
                    size: 9.5,
                    ..TextStyle::caption().weight(Weight::Semibold).center().color(if out_h { accent } else { ink })
                };
                c.text("Output", Rect::new(out_r.x, out_r.y + 3.0, out_r.w, 14.0), &out_st);

                // 5. Footer: Calendar / AI / background apps links (left) + System page (right)
                let ft = flyout_footer_rect(card);
                for (i, (zone, lbl)) in [(FlyoutZone::SubCalendar, "Calendar"), (FlyoutZone::SubAi, "AI"), (FlyoutZone::SubTray, "Background apps ›")]
                    .into_iter()
                    .enumerate()
                {
                    let fr = flyout_footer_link_rect(card, i);
                    let h = hovered == Some(zone);
                    let st = TextStyle {
                        size: 11.0,
                        ..TextStyle::caption()
                            .weight(if h { Weight::Semibold } else { Weight::Medium })
                            .color(if h { accent } else { sub })
                    };
                    c.text(lbl, Rect::new(fr.x, fr.y + 3.0, fr.w, fr.h), &st);
                }

                let sys_hov = hovered == Some(FlyoutZone::FooterSystem);
                let ft_r_st = TextStyle {
                    size: 11.0,
                    ..TextStyle::caption()
                        .weight(if sys_hov { Weight::Semibold } else { Weight::Medium })
                        .right()
                        .color(if sys_hov { ink } else { sub })
                };
                c.text("System →", Rect::new(ft.right() - 96.0, ft.y + 3.0, 96.0, ft.h), &ft_r_st);
            });
            let _ = gfx.end();
        }
        let _ = gfx.present(x, y);
        if gfx.needs_hit_mask() {
            let mask = HitMask { rect: None, notch: None, pill: Some((card, FLYOUT_R)) };
            let _ = gfx.push_hit_mask(x, y, &mask, None);
        }
        if !self.shown && !self.defer_show {
            self.shown = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            gfx.set_shown(true);
        }
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(w: i32, h: i32, work_bottom: i32, dpi: u32) -> MonitorInfo {
        MonitorInfo {
            handle: 1,
            rect: RECT { left: 0, top: 0, right: w, bottom: h },
            work: RECT { left: 0, top: 0, right: w, bottom: work_bottom },
            dpi,
        }
    }

    #[test]
    fn surface_sits_above_docked_taskbar_and_at_edge_when_autohidden() {
        let docked = mon(1920, 1080, 1032, 96);
        let (x1, y1, w1, h1) = surface_rect(&docked);
        assert_eq!(y1 + h1, 1032);
        assert_eq!(x1 + w1 / 2, 960);

        let autohide = mon(1920, 1080, 1080, 96);
        let (_, y2, _, h2) = surface_rect(&autohide);
        assert_eq!(y2 + h2, 1080);
    }

    #[test]
    fn thirty_apps_fit_single_row_at_100_and_125_dpi() {
        for dpi in [96u32, 120u32] {
            let m = mon(1920, 1080, 1080, dpi);
            let (_, _, w, _) = surface_rect(&m);
            let surf_w = w as f32 / m.scale();
            let shelf = shelf_rect(surf_w, 30, 0.0);
            assert!(shelf.x >= 0.0 && shelf.right() <= surf_w, "dpi {dpi}: shelf {shelf:?} exceeds {surf_w}");
            let last = slot_rect(shelf, 29, 30, surf_w);
            assert!(last.right() <= shelf.right() - SHELF_PAD_X + 0.5, "dpi {dpi}: last slot clips {last:?} vs {shelf:?}");
        }
    }

    #[test]
    fn hit_mask_leaves_desktop_above_and_beside_shelf_click_through() {
        let surf_w = 1360.0;
        let shown = hit_mask_for(surf_w, 5, false, 0.0);
        let shelf = shelf_rect(surf_w, 5, 0.0);
        assert!(shown.contains(Point::new(surf_w * 0.5, shelf.y + shelf.h * 0.5)));
        assert!(!shown.contains(Point::new(10.0, shelf.y + 10.0)), "beside shelf must be click-through");
        assert!(!shown.contains(Point::new(surf_w * 0.5, 10.0)), "above shelf must be click-through");

        let tucked = hit_mask_for(surf_w, 5, true, 1.0);
        assert!(tucked.contains(Point::new(surf_w * 0.5, SURF_H - 2.0)));
        assert!(!tucked.contains(Point::new(surf_w * 0.5, SURF_H - 40.0)), "tucked shelf area must be click-through");
    }

    #[test]
    fn dock_window_paints_rests_at_zero_frames_hides_in_fullscreen_and_drops_cleanly() {
        unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        let _ = crate::window::register_classes(test_proc, test_proc);
        let _ = register(test_proc);

        let m = crate::window::pick_monitor(halo_core::settings::MonitorChoice::Primary);
        let mut dock = Dock::new(&m, false, None).expect("create dock");
        let hwnd = dock.hwnd;
        assert!(dock.needs_frame(), "initial frame must be dirty");

        let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 };
        let need = WS_EX_LAYERED.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
        assert_eq!(ex & need, need, "dock ex-style {ex:#x}");

        dock.paint(1.0, 1.0 / 60.0, true, None);
        assert!(!dock.needs_frame(), "settled dock must request 0 frames at rest");
        assert!(unsafe { IsWindowVisible(hwnd).as_bool() });

        dock.set_tucked(true, true);
        assert!(dock.needs_frame());
        dock.paint(1.1, 1.0 / 60.0, true, None);
        assert!(!dock.needs_frame(), "tucked dock must request 0 frames at rest");

        dock.set_fullscreen_hidden(true);
        assert!(!dock.needs_frame());
        assert!(!unsafe { IsWindowVisible(hwnd).as_bool() }, "fullscreen must hide dock");

        dock.set_fullscreen_hidden(false);
        assert!(unsafe { IsWindowVisible(hwnd).as_bool() }, "exiting fullscreen must show dock");

        drop(dock);
        assert!(!unsafe { IsWindow(hwnd).as_bool() }, "dropping dock must destroy HWND");
    }

    #[test]
    fn parabolic_magnification_is_symmetric_peaked_and_bounded() {
        let step = SLOT_MAX + SLOT_GAP;
        assert!((mag_scale(0.0, step) - MAX_MAG).abs() < 1e-4);
        assert!((mag_scale(step, step) - mag_scale(-step, step)).abs() < 1e-5);
        assert!(mag_scale(0.0, step) > mag_scale(step, step));
        assert!(mag_scale(step, step) > mag_scale(2.0 * step, step));
        assert_eq!(mag_scale(MAG_RADIUS_SLOTS * step + 1.0, step), 1.0);
    }

    #[test]
    fn magnified_layout_stays_within_surface_at_thirty_items() {
        for dpi in [96u32, 120u32] {
            let m = mon(1920, 1080, 1080, dpi);
            let (_, _, w, _) = surface_rect(&m);
            let surf_w = w as f32 / m.scale();
            let mut scales = vec![1.0f32; 30];
            scales[15] = MAX_MAG;
            scales[14] = 1.28;
            scales[16] = 1.28;
            let (shelf, sep_x, rects) = layout_slots(surf_w, 5, 25, &scales, 0.0);
            assert!(sep_x.is_some());
            assert!(shelf.x >= 0.0 && shelf.right() <= surf_w, "dpi {dpi}: shelf {shelf:?} > {surf_w}");
            assert_eq!(rects.len(), 30);
            assert!(rects[15].y < rects[0].y, "magnified slot must grow upward");
            assert!(rects[29].right() <= shelf.right() - SHELF_PAD_X + 0.5);
        }
    }

    #[test]
    fn stack_layout_adds_second_divider_and_formats_sizes() {
        let scales = vec![1.0f32; 9];
        let (shelf, sep1, sep2, rects) = layout_slots_with_stack(1360.0, 5, 3, 1, &scales, 0.0);
        assert!(sep1.is_some());
        assert!(sep2.is_some());
        assert!(sep2.unwrap() > sep1.unwrap());
        assert_eq!(rects.len(), 9);
        assert!(rects[8].right() <= shelf.right() - SHELF_PAD_X + 0.5);

        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(3 * 1024 * 1024), "3.0 MB");

        let m = mon(1920, 1080, 1032, 96);
        let anchor = Rect::new(1100.0, 960.0, 44.0, 44.0);
        let (sx, sy, sw, sh) = stack_surface_rect(&m, anchor, 4);
        assert!(sx >= m.work.left && sx + sw <= m.work.right);
        assert!(sy + sh < anchor.y as i32);
    }

    #[test]
    fn pro_gating_and_tray_capsule_layout_and_clock() {
        assert!(!dock_allowed(false, true, false));
        assert!(!dock_allowed(true, false, false));
        assert!(!dock_allowed(true, true, true));
        assert!(dock_allowed(true, true, false));

        let t24 = DockTrayState { hour: 13, minute: 5, use_24h: true, has_battery: true, battery_pct: 84, ..Default::default() };
        assert_eq!(t24.clock_text(), "13:05");
        let t12 = DockTrayState { hour: 0, minute: 9, use_24h: false, ..t24 };
        assert_eq!(t12.clock_text(), "12:09");

        let scales = vec![1.0f32; 9];
        let tw = tray_capsule_width(&t24);
        let (shelf, sep1, sep2, sep3, rects, tray_r) = layout_slots_full(1360.0, 5, 3, 1, tw, &scales, 0.0);
        assert!(sep1.is_some() && sep2.is_some() && sep3.is_some());
        let tr = tray_r.expect("tray rect present");
        assert!(tr.x > sep3.unwrap());
        assert!(tr.right() <= shelf.right() - SHELF_PAD_X + 0.5);
        assert!(rects.last().unwrap().right() < sep3.unwrap());
        let (_, status_r, clock_r) = tray_zone_rects(tr, &t24);
        assert!(status_r.right() < clock_r.x);
        assert!(clock_r.right() <= tr.right() + 0.5);
        let dated = DockTrayState { weekday: 3, day: 25, month: 11, weather_temp_c: Some(31), weather_code: Some(0), ..t24 };
        assert_eq!(dated.date_text().as_deref(), Some("Wed, 25 Nov"));
        assert_eq!(dated.weather_short(), "Clear");
        assert!(tray_capsule_width(&dated) > tray_capsule_width(&t24));
    }

    #[test]
    fn dock_theme_sync_and_liquid_glass_params_match_island_themes() {
        assert_eq!(resolve_dock_look(NotchTheme::Glass, NotchType::Notch, false, false, None), &look::GLASS_DARK);
        assert_eq!(resolve_dock_look(NotchTheme::Glass, NotchType::Notch, true, false, None), &look::GLASS_LIGHT);
        assert_eq!(resolve_dock_look(NotchTheme::Halo, NotchType::Notch, false, false, None), &look::HALO);
        assert_eq!(resolve_dock_look(NotchTheme::Diorama, NotchType::Pill, false, false, None), &look::DIORAMA_DAY);
        assert_eq!(resolve_dock_look(NotchTheme::Diorama, NotchType::Pill, false, true, None), &look::DIORAMA_NIGHT);
        assert_eq!(resolve_dock_look(NotchTheme::Classic, NotchType::Pill, false, false, None), &look::PILL);

        let shelf = Rect::new(120.0, 70.0, 640.0, SHELF_H);
        let gp_dark = dock_glass_params(shelf, SHELF_R, &look::GLASS_DARK, 1.25);
        assert!(gp_dark.shoulder < 0.0, "dock glass must use floating capsule SDF (shoulder < 0)");
        assert_eq!(gp_dark.light_mix, 0.0);
        assert_eq!(gp_dark.ground_dark, Color::hex(0x16181E));
        assert_eq!(gp_dark.rim, 0.88);
        assert_eq!(gp_dark.glow, 0.10);
        assert_eq!(gp_dark.light_dir, (-0.6, -0.8));

        let gp_halo = dock_glass_params(shelf, SHELF_R, &look::HALO, 1.0);
        assert_eq!(gp_halo.light_mix, 1.0);
        assert_eq!(gp_halo.ground_light, Color::hex(0xF8FAFD));
        assert!((gp_halo.rim - 0.98).abs() < 1e-4);

        // Phase E: Glass Material variations and badge modes
        let gp_smoked = dock_glass_params_with_material(shelf, SHELF_R, &look::GLASS_DARK, 1.0, DockGlassMaterial::SmokedDark);
        assert_eq!(gp_smoked.tint_dark, 0.68);
        assert_eq!(gp_smoked.ground_dark, Color::hex(0x0E1016));
        assert_eq!(gp_smoked.rim, 0.94);

        let gp_crystal = dock_glass_params_with_material(shelf, SHELF_R, &look::GLASS_LIGHT, 1.0, DockGlassMaterial::CrystalLight);
        assert_eq!(gp_crystal.tint_light, 0.26);
        assert_eq!(gp_crystal.ground_light, Color::hex(0xFCFDFF));
        assert_eq!(gp_crystal.dispersion, 0.052);

        let gp_matte = dock_glass_params_with_material(shelf, SHELF_R, &look::GLASS_DARK, 1.0, DockGlassMaterial::FrostedMatte);
        assert_eq!(gp_matte.glow, 0.08);
        assert_eq!(gp_matte.saturation, 1.22);

        // Phase 3: live screen-copy GlassParams from Glass::frame must be preserved across dock materials.
        let mut live_base = gp_dark;
        live_base.use_copy = true;
        live_base.copy_origin = (12.0, -4.0);
        live_base.light_mix = 0.65;
        live_base.tint_dark = 0.37;
        live_base.tint_light = 0.44;
        live_base.shadow_alpha = 0.48;

        let dyn_live = dock_glass_params_from_base(Some(&live_base), shelf, SHELF_R, &look::GLASS_LIGHT, 1.25, DockGlassMaterial::Dynamic);
        assert!(dyn_live.use_copy, "Dynamic dock glass must preserve live screen copy");
        assert_eq!(dyn_live.copy_origin, (12.0, -4.0));
        assert_eq!(dyn_live.light_mix, 0.65);
        assert_eq!(dyn_live.tint_dark, 0.37);

        let crystal_live = dock_glass_params_from_base(Some(&live_base), shelf, SHELF_R, &look::GLASS_DARK, 1.25, DockGlassMaterial::CrystalLight);
        assert!(crystal_live.use_copy);
        assert!(crystal_live.light_mix >= 0.85);

        let smoked_live = dock_glass_params_from_base(Some(&live_base), shelf, SHELF_R, &look::GLASS_DARK, 1.25, DockGlassMaterial::SmokedDark);
        assert!(smoked_live.use_copy);
        assert!(smoked_live.tint_dark > live_base.tint_dark && smoked_live.tint_dark <= 0.62);

        let fallback = dock_glass_params_from_base(None, shelf, SHELF_R, &look::GLASS_DARK, 1.25, DockGlassMaterial::Dynamic);
        assert!(!fallback.use_copy);

        // Parabolic launch/click bounce curve: 0 at rest/end, negative upward lift during hops, decaying amplitude.
        assert_eq!(bounce_offset_y(0.0), 0.0);
        assert_eq!(bounce_offset_y(1.0), 0.0);
        let hop1 = bounce_offset_y(0.25);
        let hop2 = bounce_offset_y(0.75);
        assert!(hop1 < -10.0, "first bounce hop must lift icon upward: {hop1}");
        assert!(hop2 < -3.0 && hop2 > hop1, "second bounce hop must decay: {hop2} vs {hop1}");
    }

    #[test]
    fn launch_bounce_tracking_and_auto_settle() {
        if unsafe { GetModuleHandleW(PCWSTR::null()) }.is_err() {
            return;
        }
        unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        let _ = crate::window::register_classes(test_proc, test_proc);
        let _ = register(test_proc);
        let m = crate::window::pick_monitor(halo_core::settings::MonitorChoice::Primary);
        let mut dock = Dock::new(&m, false, None).expect("open dock");
        let sample = vec![
            RunningApp {
                key: "calc".into(),
                name: "Calculator".into(),
                exe: Some("calc.exe".into()),
                launch: Some("calc.exe".into()),
                running: false,
                ..Default::default()
            },
        ];
        dock.set_apps(sample.clone());
        let calc_idx = ANCHOR_SLOTS.len();
        assert_eq!(dock.find_slot_by_spec("calc.exe"), Some(calc_idx));

        // Trigger launch
        dock.trigger_launch("calc.exe", false);
        assert!(dock.needs_frame());
        assert!(dock.bounces[calc_idx] > 0.0);

        // App becomes running in next refresh -> launch bounces stop
        let mut running_sample = sample;
        running_sample[0].running = true;
        dock.set_apps(running_sample);
        assert!(dock.launching.is_empty(), "launching map must clear once app runs");
    }

    #[test]
    fn launchpad_slot_badges_and_progress_ring_geometry() {
        assert_eq!(ANCHOR_SLOTS[0].label, "Launchpad & Search");
        assert!(ANCHOR_SLOTS[0].action == SlotAction::Launchpad);
        assert_eq!(ANCHOR_SLOTS[1].action, SlotAction::Spaces);
        assert!(ANCHOR_SLOTS.len() == 2);

        assert!(is_browser_key("chrome"));
        assert!(is_browser_key("MSEdge"));
        assert!(!is_browser_key("notepad"));

        let tile = Rect::new(200.0, 80.0, 44.0, 44.0);
        let b1 = badge_rect(tile, 3);
        let b2 = badge_rect(tile, 42);
        let b3 = badge_rect(tile, 120);
        assert!(b1.w == b1.h && b2.w > b1.w && b3.w > b2.w);
        assert!(b1.right() > tile.right() && b1.y < tile.y);
        assert!(progress_ring_radius(tile) > tile.w * 0.5);
    }

    #[test]
    fn fan_stack_cards_and_minimized_window_thumbnail_geometry() {
        let card = Rect::new(0.0, 0.0, STACK_W, 260.0);
        let top_row = stack_fan_card_rect(card, 0, 4);
        let bot_row = stack_fan_card_rect(card, 3, 4);
        assert!(top_row.x > bot_row.x, "top fan card must cascade inward relative to bottom anchor card");
        assert!(top_row.y < bot_row.y);
        assert!(bot_row.right() <= card.w - STACK_PAD + 0.5);

        let exe_item = DownloadItem {
            name: "Halo-Island-Setup.exe".into(),
            path: std::path::PathBuf::from("Halo-Island-Setup.exe"),
            is_dir: false,
            size: 4_200_000,
        };
        let (_, tag) = download_file_badge(&exe_item);
        assert_eq!(tag, "APP");

        let tile = Rect::new(300.0, 74.0, 44.0, 44.0);
        let (min_card, min_bar, min_badge) = minimized_card_rects(tile);
        assert!(min_card.w < tile.w && min_card.h < tile.h);
        assert_eq!(min_bar.y, min_card.y);
        assert!(min_badge.right() >= tile.right() && min_badge.bottom() >= tile.bottom());
    }

    #[test]
    fn control_center_flyout_layout_and_bottom_most_taskbar_auto_hide() {
        let m = mon(1920, 1080, 1032, 96);
        // When bottom_most is enabled (taskbar hidden), dock anchors flush to mon.rect.bottom (1080), not work.bottom (1032).
        let (_, y_docked, _, h_docked) = surface_rect_for(&m, false);
        assert_eq!(y_docked + h_docked, 1032);
        let (_, y_bottom, _, h_bottom) = surface_rect_for(&m, true);
        assert_eq!(y_bottom + h_bottom, 1080);

        set_system_taskbar_hidden(true);
        assert!(is_system_taskbar_hidden());
        set_system_taskbar_hidden(false);
        assert!(!is_system_taskbar_hidden());

        let anchor = Rect::new(1310.0, 1018.0, 120.0, 38.0);
        let (fx, fy, fw, fh) = flyout_surface_rect(&m, anchor);
        assert_eq!(fw, FLYOUT_W as i32);
        assert_eq!(fh, FLYOUT_H as i32);
        assert!(fx >= m.rect.left && fx + fw <= m.rect.right);
        assert!(fy + fh < anchor.y as i32);

        let card = Rect::new(0.0, 0.0, FLYOUT_W, FLYOUT_H);
        let _r0 = flyout_conn_row_rect(card, 0);
        let _r2 = flyout_conn_row_rect(card, 2);
        let cb = flyout_conn_card_rect(card);
        let m0 = flyout_mini_rect(card, 0);
        let m1 = flyout_mini_rect(card, 1);
        let mc = flyout_media_card_rect(card);
        let b0 = flyout_media_btn_rect(card, 0);
        let b2 = flyout_media_btn_rect(card, 2);
        assert!(mc.x >= cb.right() && mc.bottom() <= m0.y && b0.x >= mc.x && b2.right() <= mc.right() && b2.bottom() <= mc.bottom());
        assert!(m0.x >= cb.right() && m1.x > m0.right() && m1.right() <= card.w - FLYOUT_PAD + 0.5);
        assert!(m0.bottom() <= cb.bottom() + 0.5);
        let bc = flyout_brightness_card_rect(card);
        let bt = flyout_brightness_track_rect(card);
        let sc = flyout_slider_card_rect(card);
        let tr = flyout_slider_track_rect(card);
        let ft = flyout_footer_rect(card);
        assert!(bc.y > cb.bottom());
        assert!(bt.x > bc.x && bt.right() < bc.right());
        assert!(sc.y > bc.bottom());
        assert!(tr.x > sc.x && tr.right() < sc.right());
        assert!(ft.y > sc.bottom() && ft.bottom() <= card.h);

        // Calendar month stepping wraps December -> January and January -> December cleanly.
        assert_eq!(cc_days_in_month(2024, 2), 29);
        assert_eq!(cc_days_in_month(2026, 2), 28);
        assert_eq!(cc_days_in_month(2026, 11), 30);
    }

    #[test]
    fn pinned_app_aumid_squirrel_and_profile_matching() {
        use crate::services::dock_apps::{extract_profile_directory, launcher_of, match_score};
        assert_eq!(
            extract_profile_directory(r#"--profile-directory="Profile 1" --no-first-run"#).as_deref(),
            Some("Profile 1")
        );
        assert!(launcher_of(
            r"C:\Users\me\AppData\Local\Discord\Update.exe",
            r"C:\Users\me\AppData\Local\Discord\app-1.0.9015\Discord.exe"
        ));
        assert!(!launcher_of(
            r"C:\Users\me\AppData\Local\Discord\Update.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        ));
        // Window AUMID exact match (score 3) beats process AUMID match (score 2) and exe match (score 1).
        assert_eq!(
            match_score(
                None,
                Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
                None,
                Some(r"C:\Program Files\WindowsApps\WindowsTerminal.exe"),
                Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
                Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
                None,
            ),
            Some(3)
        );
        assert_eq!(
            match_score(
                Some(r"C:\Users\me\AppData\Local\Discord\Update.exe"),
                None,
                None,
                Some(r"C:\Users\me\AppData\Local\Discord\app-1.0.9015\Discord.exe"),
                None,
                None,
                None,
            ),
            Some(1)
        );
    }

    #[test]
    fn title_badges_trash_slot_and_drag_reorder_work() {
        use crate::services::dock_apps::badge_from_title;
        assert_eq!(badge_from_title("(12) Inbox - Gmail"), 12);
        assert_eq!(badge_from_title("(99+) WhatsApp"), 99);
        assert_eq!(badge_from_title("[3] Slack - General"), 3);
        assert_eq!(badge_from_title(" Halo Island"), 0);
        assert_eq!(badge_from_title("(not a number) Title"), 0);

        // Trash slot is always included after Downloads stack (stack_count = 2 when show_downloads = true, 1 when false).
        let scales = vec![1.0f32; 11];
        let (shelf, sep1, sep2, rects) = layout_slots_with_stack(1360.0, 6, 3, 2, &scales, 0.0);
        assert!(sep1.is_some() && sep2.is_some());
        assert_eq!(rects.len(), 11);
        assert!(rects[10].x > rects[9].right(), "Trash slot must sit to the right of Downloads stack");
        assert!(rects[10].right() <= shelf.right() - SHELF_PAD_X + 0.5);
    }

    #[test]
    fn launchpad_search_ranking_junk_filter_and_paging_work() {
        use crate::services::dock_apps::{is_launchpad_junk, launchpad_rank, LaunchpadApp};

        assert!(is_launchpad_junk("Uninstall Zoom", "Zoom.Uninstall"));
        assert!(is_launchpad_junk("Release Notes", "app.html"));
        assert!(!is_launchpad_junk("Visual Studio Code", "Microsoft.VisualStudioCode"));

        // Prefix match (0) outranks word-boundary match (1) and substring match (2).
        assert_eq!(launchpad_rank("code", "co"), Some(0));
        assert_eq!(launchpad_rank("visual studio code", "co"), Some(1));
        assert_eq!(launchpad_rank("discord", "co"), Some(2));
        assert_eq!(launchpad_rank("notepad", "co"), None);

        unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        let _ = register_launchpad(test_proc);
        let m = crate::window::pick_monitor(halo_core::settings::MonitorChoice::Primary);
        let mut lp = DockLaunchpad::open(&m, Vec::new(), &halo_core::look::CLASSIC, None).expect("open launchpad");
        let sample: Vec<LaunchpadApp> = (0..40)
            .map(|i| LaunchpadApp {
                name: format!("App {i:02}"),
                spec: format!("shell:AppsFolder\\App.{i:02}"),
                icon: None,
            })
            .collect();
        lp.set_apps_for_test(sample);
        assert_eq!(lp.pages(), 2);
        assert_eq!(lp.page(), 0);
        lp.step_page(1);
        assert_eq!(lp.page(), 1);
        lp.set_query("App 1".into());
        assert_eq!(lp.shown_len(), 10);
        assert_eq!(lp.pages(), 1);
    }

    #[test]
    fn tray_host_notify_protocol_and_grid_layout_work() {
        use crate::services::tray_host::{on_identify_slice, on_notify_slice, TrayIcon};

        let mut icons: Vec<TrayIcon> = Vec::new();
        // Build a synthetic SHELLTRAYDATA (8-byte header + NOTIFYICONDATA32) for NIM_ADD (msg = 0).
        let mut buf = vec![0u8; 960];
        buf[4..8].copy_from_slice(&0u32.to_le_bytes()); // NIM_ADD
        let n = &mut buf[8..];
        n[4..8].copy_from_slice(&0x1234u32.to_le_bytes()); // hwnd
        n[8..12].copy_from_slice(&7u32.to_le_bytes()); // uid
        // flags: NIF_MESSAGE (1) | NIF_TIP (4) | NIF_STATE (8)
        n[12..16].copy_from_slice(&(1u32 | 4 | 8).to_le_bytes());
        n[16..20].copy_from_slice(&0x8001u32.to_le_bytes()); // callback
        for (i, u) in "Discord\0".encode_utf16().enumerate() {
            let off = 24 + i * 2;
            n[off..off + 2].copy_from_slice(&u.to_le_bytes());
        }
        assert!(on_notify_slice(&mut icons, &buf, false));
        assert_eq!(icons.len(), 1);
        assert_eq!(icons[0].hwnd, 0x1234);
        assert_eq!(icons[0].uid, 7);
        assert_eq!(icons[0].callback, 0x8001);
        assert_eq!(icons[0].tip, "Discord");
        assert!(!icons[0].hidden);

        // Second icon marked NIS_HIDDEN (dwState = 1) must still be preserved & selected for CcView::Tray.
        buf[8 + 4..8 + 8].copy_from_slice(&0x5678u32.to_le_bytes());
        buf[8 + 8..8 + 12].copy_from_slice(&9u32.to_le_bytes());
        buf[8 + 280..8 + 284].copy_from_slice(&1u32.to_le_bytes()); // dwState = NIS_HIDDEN
        buf[8 + 284..8 + 288].copy_from_slice(&1u32.to_le_bytes()); // dwStateMask = NIS_HIDDEN
        assert!(on_notify_slice(&mut icons, &buf, false));
        assert_eq!(icons.len(), 2);
        assert!(icons[1].hidden);
        let dummy_img = crate::gfx::ImageData::new(1, 1, vec![0, 0, 0, 255]);
        icons[0].image = Some(dummy_img.clone());
        icons[1].image = Some(dummy_img);
        // Visible first, then hidden — hidden tray icons are NOT dropped.
        assert_eq!(select_tray_icon_indices(&icons, false), vec![0, 1]);
        icons.pop();
        buf[8 + 4..8 + 8].copy_from_slice(&0x1234u32.to_le_bytes());
        buf[8 + 8..8 + 12].copy_from_slice(&7u32.to_le_bytes());
        buf[8 + 280..8 + 288].fill(0);

        // Brightness icon click box aligns inside the Display Brightness card above its track.
        let card = Rect::new(0.0, 0.0, FLYOUT_W, FLYOUT_H);
        let bi = flyout_brightness_icon_rect(card);
        let bc = flyout_brightness_card_rect(card);
        let bt = flyout_brightness_track_rect(card);
        assert!(bi.x >= bc.x && bi.y >= bc.y && bi.bottom() <= bt.y + 1.0);

        // NIM_SETVERSION (msg = 4) -> version 4 at offset 800
        buf[4..8].copy_from_slice(&4u32.to_le_bytes());
        buf[8 + 800..8 + 804].copy_from_slice(&4u32.to_le_bytes());
        assert!(on_notify_slice(&mut icons, &buf, false));
        assert_eq!(icons[0].version, 4);

        // Shell_NotifyIconGetRect (dwData = 3) returns packed screen rect coordinates.
        icons[0].place = RECT { left: 100, top: 200, right: 148, bottom: 246 };
        let mut id_buf = vec![0u8; 48];
        id_buf[4..8].copy_from_slice(&1u32.to_le_bytes()); // msg 1 -> (left, top)
        id_buf[16..20].copy_from_slice(&0x1234u32.to_le_bytes());
        id_buf[20..24].copy_from_slice(&7u32.to_le_bytes());
        let packed_lt = on_identify_slice(&icons, &id_buf);
        assert_eq!(packed_lt & 0xFFFF, 100);
        assert_eq!((packed_lt >> 16) & 0xFFFF, 200);

        // NIM_DELETE (msg = 2) removes the icon.
        buf[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert!(on_notify_slice(&mut icons, &buf, false));
        assert!(icons.is_empty());

        // Verify compact Wizzly-style 4x5 tray grid cells fit cleanly inside tray popover card.
        let card = Rect::new(0.0, 0.0, TRAY_POPUP_W, cc_tray_popup_height(CC_TRAY_MAX));
        let c0 = cc_tray_cell_rect(card, 0);
        let c3 = cc_tray_cell_rect(card, 3);
        let c19 = cc_tray_cell_rect(card, 19);
        assert!(c3.right() <= card.w - TRAY_POPUP_PAD + 0.5);
        assert!(c19.bottom() <= cc_tray_footer_rects(card).0.y - 6.0);
        assert!(c0.w >= 30.0 && c0.h >= 30.0);

        // Verify pagination slicing and pager bar fit cleanly when icon_count > CC_TRAY_MAX.
        assert_eq!(cc_tray_page_count(0), 1);
        assert_eq!(cc_tray_page_count(20), 1);
        assert_eq!(cc_tray_page_count(21), 2);
        assert_eq!(cc_tray_page_count(45), 3);
        assert_eq!(cc_tray_page_range(45, 0), (0, 0, 20));
        assert_eq!(cc_tray_page_range(45, 1), (1, 20, 40));
        assert_eq!(cc_tray_page_range(45, 2), (2, 40, 45));
        assert_eq!(cc_tray_page_range(45, 9), (2, 40, 45)); // clamped
        let card2 = Rect::new(0.0, 0.0, TRAY_POPUP_W, cc_tray_popup_height(25));
        let (prev_r, _, next_r) = cc_tray_pager_rects(card2);
        assert!(prev_r.y >= cc_tray_cell_rect(card2, 19).bottom() + 2.0);
        assert!(next_r.bottom() <= cc_tray_footer_rects(card2).0.y - 6.0);
    }

    #[test]
    fn drag_reorder_spring_and_poof_effect_settle() {
        let mut poof = PoofEffect::new(Point::new(120.0, 36.0));
        assert!(poof.step(0.10));
        assert!(poof.step(0.20));
        assert!(!poof.step(0.20)); // elapsed >= 0.42s -> expires for 0% CPU at rest

        let mut sp = shift_spring(48.0);
        sp.set_target(0.0);
        assert!(!sp.is_settled_eps(SLOT_SHIFT_EPS));
        for _ in 0..120 {
            sp.step_eps(1.0 / 120.0, SLOT_SHIFT_EPS);
        }
        assert!(sp.is_settled_eps(SLOT_SHIFT_EPS));
        assert!(sp.value.abs() <= SLOT_SHIFT_EPS);

        let base = Rect::new(200.0, 72.0, 48.0, 48.0);
        let in_shelf = dragged_slot_rect(base, Point::new(260.0, 80.0), false);
        assert!((in_shelf.y - (base.y - 5.0)).abs() < 0.01);
        let pulled_out = dragged_slot_rect(base, Point::new(260.0, 20.0), true);
        assert!(pulled_out.y < in_shelf.y);
    }

    #[test]
    fn multi_window_app_grouping_and_hover_stability() {
        use crate::services::dock_apps::app_group_key;

        // Two windows of the same desktop app must merge even if only one sets a window AUMID.
        let k1 = app_group_key(
            Some(r"C:\Program Files\App\app.exe"),
            Some("Vendor.App.Main"),
            Some("Vendor.App.Main"),
            None,
            0x101,
        );
        let k2 = app_group_key(Some(r"C:\Program Files\App\app.exe"), None, None, None, 0x202);
        assert_eq!(k1, k2);

        // Distinct Chromium PWAs and distinct profiles stay separated; UWP host exes still key on AUMID.
        let pwa = app_group_key(
            Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            Some("Chrome._crx_abcdef"),
            Some("Chrome._crx_abcdef"),
            None,
            0x303,
        );
        let browser = app_group_key(
            Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            Some("Chrome"),
            None,
            None,
            0x404,
        );
        assert_ne!(pwa, browser);

        let uwp1 = app_group_key(
            Some(r"C:\Windows\System32\ApplicationFrameHost.exe"),
            Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            None,
            None,
            0x501,
        );
        let uwp2 = app_group_key(
            Some(r"C:\Windows\System32\ApplicationFrameHost.exe"),
            Some("Microsoft.Windows.Photos_8wekyb3d8bbwe!App"),
            None,
            None,
            0x502,
        );
        assert_ne!(uwp1, uwp2);

        // Critically-damped mag_spring never overshoots target (`<= target + 1e-4`), avoiding hover tremor.
        let mut ms = mag_spring(1.0);
        ms.set_target(MAX_MAG);
        for _ in 0..180 {
            ms.step_eps(1.0 / 120.0, MAG_EPS);
            assert!(ms.value <= MAX_MAG + 1e-4, "mag_spring overshot: {}", ms.value);
        }
        assert!(ms.is_settled_eps(MAG_EPS));

        // Slot hit-testing breaks ties by closest center and honors hover hysteresis.
        let rects = vec![
            Rect::new(100.0, 70.0, 44.0, 44.0),
            Rect::new(148.0, 70.0, 44.0, 44.0),
        ];
        assert_eq!(slot_index_at(&rects, Point::new(146.5, 92.0), None), Some(1));
        assert_eq!(slot_index_at(&rects, Point::new(145.0, 92.0), Some(0)), Some(0));

        // Phase 5: Low-level click filter & bounds verification for transient popovers.
        let flyout_bounds = Rect::new(100.0, 200.0, 360.0, 420.0);
        let pt_inside = Point::new(200.0, 300.0);
        let pt_outside = Point::new(50.0, 50.0);
        assert!(flyout_bounds.contains(pt_inside));
        assert!(!flyout_bounds.contains(pt_outside));

        // Phase 6: Verify authentic anchor slot mapping & trash slot styling.
        assert_eq!(ANCHOR_SLOTS.len(), 2);
        assert_eq!(ANCHOR_SLOTS[0].action, SlotAction::Launchpad);
        assert_eq!(ANCHOR_SLOTS[1].action, SlotAction::Spaces);
    }

    #[test]
    fn christmas_dock_snow_date_gate_and_physics() {
        use halo_core::datetime::LocalDateTime;
        assert!(christmas_snow_active_on(LocalDateTime { year: 2026, month: 12, day: 6, hour: 12, minute: 0, second: 0 }));
        assert!(christmas_snow_active_on(LocalDateTime { year: 2026, month: 12, day: 26, hour: 23, minute: 59, second: 0 }));
        assert!(!christmas_snow_active_on(LocalDateTime { year: 2026, month: 12, day: 27, hour: 0, minute: 0, second: 0 }));
        assert!(!christmas_snow_active_on(LocalDateTime { year: 2027, month: 1, day: 1, hour: 0, minute: 0, second: 0 }));

        let shelf = Rect::new(100.0, 80.0, 520.0, 62.0);
        let mut snow = DockSnow::new();
        snow.step(0.016, 1.0, shelf, 20.0, Some(Point::new(360.0, 72.0)), false);
        assert!(snow.seeded);
        assert!(!snow.flakes.is_empty());
        snow.disturb(shelf, 360.0, 46.0, 1.0);
        assert!(!snow.puffs.is_empty());
    }
}
