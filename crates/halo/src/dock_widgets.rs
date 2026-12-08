//! Desktop Widgets (macOS Sonoma / Tahoe style) for Halo Island.
//!
//! 2x2 grid of Liquid Glass tiles sitting flush on the desktop wallpaper (`HWND_BOTTOM`),
//! under open windows. 0% CPU at rest, redraws only when state changes or on 5s tick.
//! Supports Clock, Digital Clock, Date/Calendar, Battery, System (CPU/RAM/Disk), and Hidden.

use std::f32::consts::PI;
use std::time::Instant;

use halo_core::datetime::LocalDateTime;
use halo_core::geom::{Color, Point, Rect};
use halo_core::look::Look;
use halo_core::settings::{DesktopWidgetItem, DesktopWidgetSize, MAX_DESKTOP_WIDGETS};
use windows::core::{w, PCWSTR, Result};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::NetworkManagement::IpHelper::{GetBestInterface, GetIfEntry2, MIB_IF_ROW2};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NdisPhysicalMedium802_3, NdisPhysicalMediumNative802_11};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::clock;
use crate::gfx::{Align, Canvas, Gfx, Image, SharedD3d, TextStyle, Weight};
use crate::window::MonitorInfo;

pub const WIDGETS_CLASS: PCWSTR = w!("Halo.DockWidgets");

pub const WIDGET_TILE: f32 = 164.0;
pub const WIDGET_GAP: f32 = 14.0;
pub const WIDGET_RADIUS: f32 = 26.0;
pub const WIDGET_MARGIN: f32 = 22.0;
pub const WIDGET_PAD: f32 = 12.0;

/// Tile dimensions (width, height) in DIPs for a given widget size category.
pub fn widget_tile_dip(size: DesktopWidgetSize) -> (f32, f32) {
    match size {
        DesktopWidgetSize::Small2x2 => (WIDGET_TILE, WIDGET_TILE),
        DesktopWidgetSize::Wide4x2 => (2.0 * WIDGET_TILE + WIDGET_GAP, WIDGET_TILE),
    }
}

/// Number of horizontal grid cells occupied by a widget size.
pub const fn widget_grid_span(size: DesktopWidgetSize) -> i32 {
    match size {
        DesktopWidgetSize::Small2x2 => 1,
        DesktopWidgetSize::Wide4x2 => 2,
    }
}

/// Sentinel coordinate meaning "place on the monitor's right-aligned desktop grid".
pub const WIDGET_AUTO_POS: i32 = i32::MIN;

/// Desktop grid layout metrics in physical pixels for `mon`.
/// Right-anchored so the rightmost column always sits flush at `work.right - margin`
/// on every resolution and DPI scale (zero wasted gap on 125%/150% laptops).
/// Returns `(origin_x, origin_y, step_px, cols, rows)`.
fn desktop_grid_metrics(mon: &MonitorInfo) -> (i32, i32, i32, i32, i32) {
    let scale = mon.scale().max(1.0);
    let wa = mon.work;
    let margin = (20.0 * scale).round() as i32;
    let top = (16.0 * scale).round() as i32;
    let gap = (WIDGET_GAP * scale).round() as i32;
    let tile_px = (WIDGET_TILE * scale).round() as i32;
    let step = tile_px + gap;
    let pad = (WIDGET_PAD * scale).round() as i32;
    let usable_w = (wa.right - wa.left - 2 * margin + gap).max(step);
    let usable_h = (wa.bottom - wa.top - top - margin + gap).max(step);
    let cols = (usable_w / step).max(2);
    let rows = (usable_h / step).max(1);
    let right_col_x = wa.right - margin - tile_px - pad;
    let origin_x = right_col_x - (cols - 1) * step;
    let origin_y = wa.top + top - pad;
    (origin_x, origin_y, step, cols, rows)
}

/// Snap a physical pixel coordinate to the nearest unoccupied desktop grid slot.
pub fn snap_pos_to_grid(
    mon: &MonitorInfo,
    pos: (i32, i32),
    size: DesktopWidgetSize,
    others: &[((i32, i32), DesktopWidgetSize)],
) -> (i32, i32) {
    let (ox, oy, step, cols, rows) = desktop_grid_metrics(mon);
    let span = widget_grid_span(size);
    let max_col = (cols - span).max(0);
    let max_row = (rows - 1).max(0);

    let to_cell = |p: (i32, i32), s: DesktopWidgetSize| -> (i32, i32, i32) {
        let sp = widget_grid_span(s);
        let c = (((p.0 - ox) as f32 / step as f32).round() as i32).clamp(0, (cols - sp).max(0));
        let r = (((p.1 - oy) as f32 / step as f32).round() as i32).clamp(0, max_row);
        (c, r, sp)
    };

    let occupied: Vec<(i32, i32, i32)> = others.iter().map(|&(p, s)| to_cell(p, s)).collect();
    let overlaps = |c: i32, r: i32| -> bool {
        occupied.iter().any(|&(oc, or, osp)| r == or && c < oc + osp && oc < c + span)
    };

    let (target_c, target_r, _) = to_cell(pos, size);
    let mut best = (target_c, target_r);
    if overlaps(target_c, target_r) {
        let mut best_dist = i32::MAX;
        for r in 0..=max_row {
            for c in 0..=max_col {
                if !overlaps(c, r) {
                    let d = (c - target_c).abs() * 2 + (r - target_r).abs() * 2
                        + if r == target_r { 0 } else { 1 };
                    if d < best_dist {
                        best_dist = d;
                        best = (c, r);
                    }
                }
            }
        }
    }

    let scale = mon.scale().max(1.0);
    let (tw, th) = widget_tile_dip(size);
    let w_px = ((tw + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
    let h_px = ((th + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
    WidgetWindow::clamp_pos(mon, (ox + best.0 * step, oy + best.1 * step), w_px, h_px)
}

/// Default starter layout when a user first enables independent desktop widgets.
pub fn default_desktop_widgets(mon: &MonitorInfo) -> Vec<DesktopWidgetItem> {
    let (ox, oy, step, cols, _rows) = desktop_grid_metrics(mon);
    let right_col = ox + (cols - 1) * step;
    let left_col = ox + (cols - 2).max(0) * step;
    let row0 = oy;
    let row1 = oy + step;
    vec![
        DesktopWidgetItem { id: 1, kind: "clock".into(), size: DesktopWidgetSize::Small2x2, x: left_col, y: row0 },
        DesktopWidgetItem { id: 2, kind: "date".into(), size: DesktopWidgetSize::Small2x2, x: right_col, y: row0 },
        DesktopWidgetItem { id: 3, kind: "battery".into(), size: DesktopWidgetSize::Small2x2, x: left_col, y: row1 },
        DesktopWidgetItem { id: 4, kind: "system".into(), size: DesktopWidgetSize::Small2x2, x: right_col, y: row1 },
    ]
}

/// Categorized Desktop Widget entry for the visual Widget Menu.
#[derive(Clone, Copy, Debug)]
pub struct WidgetCatalogEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub size: DesktopWidgetSize,
}

/// All selectable Desktop Widgets, strictly grouped by size (2×2, 4×2).
pub const WIDGET_GALLERY: &[WidgetCatalogEntry] = &[
    // 2×2 Square widgets
    WidgetCatalogEntry { id: "clock", name: "Analog Clock", subtitle: "Braun Swiss dial", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "digital_clock", name: "Digital Clock", subtitle: "Standby stacked time", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "date", name: "Calendar", subtitle: "Monthly mini grid", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "battery", name: "Battery", subtitle: "PC & Bluetooth devices", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "daylight", name: "Daylight", subtitle: "Sun horizon curve", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "network", name: "Network", subtitle: "Down / Up speed", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "focus", name: "Focus Timer", subtitle: "Pomodoro countdown", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "optimize_compact", name: "Quick Boost", subtitle: "1-click RAM clean", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "lyric_compact", name: "Mini Lyric", subtitle: "Compact now playing", size: DesktopWidgetSize::Small2x2 },
    WidgetCatalogEntry { id: "fps", name: "FPS Stats", subtitle: "Live frame rate", size: DesktopWidgetSize::Small2x2 },
    // 4×2 Wide widgets
    WidgetCatalogEntry { id: "media", name: "Lyric · Sing", subtitle: "Apple Music live lyrics", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "lyric_editorial", name: "Lyric · Poster", subtitle: "Editorial typography", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "lyric_sleeve", name: "Lyric · Sleeve", subtitle: "Album art & lyrics", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "clock_weather", name: "Swiss Clock+", subtitle: "Wide clock & weather", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "weather", name: "Weather", subtitle: "5-hour forecast", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "world_clock", name: "World Clock", subtitle: "KUL · TYO · LON", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "prayer", name: "Prayer Times", subtitle: "Quiet daily timeline", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "system", name: "System Bars", subtitle: "CPU, RAM & Disk", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "battery_wide", name: "Batteries", subtitle: "All PC & Bluetooth", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "optimize", name: "Device Boost", subtitle: "1-click RAM & cache", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "calendar_events", name: "Calendar & Events", subtitle: "Monthly grid & Google Calendar", size: DesktopWidgetSize::Wide4x2 },
    WidgetCatalogEntry { id: "tasks", name: "Tasks", subtitle: "Clean checklist", size: DesktopWidgetSize::Wide4x2 },
];

pub fn widgets_for_size(size: DesktopWidgetSize) -> Vec<&'static WidgetCatalogEntry> {
    WIDGET_GALLERY.iter().filter(|e| e.size == size).collect()
}

/// Pick a clean non-overlapping, DPI-scaled, right-edge-first grid coordinate on `mon`.
pub fn next_widget_spawn_pos_for_monitor(
    mon: &MonitorInfo,
    existing: &[DesktopWidgetItem],
    size: DesktopWidgetSize,
) -> (i32, i32) {
    let (ox, oy, step, cols, rows) = desktop_grid_metrics(mon);
    let span = widget_grid_span(size);
    let max_col = (cols - span).max(0);
    let max_row = (rows - 1).max(0);
    let occupied: Vec<(i32, i32, i32)> = existing
        .iter()
        .filter(|w| w.x != WIDGET_AUTO_POS && w.y != WIDGET_AUTO_POS)
        .map(|w| {
            let sp = widget_grid_span(w.size);
            let c = (((w.x - ox) as f32 / step as f32).round() as i32).clamp(0, (cols - sp).max(0));
            let r = (((w.y - oy) as f32 / step as f32).round() as i32).clamp(0, max_row);
            (c, r, sp)
        })
        .collect();
    let scale = mon.scale().max(1.0);
    let (tw, th) = widget_tile_dip(size);
    let w_px = ((tw + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
    let h_px = ((th + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
    // Fill right-edge columns first (top-to-bottom, right-to-left) so newly added widgets sit flush on the right edge.
    for r in 0..=max_row {
        for c in (0..=max_col).rev() {
            let hit = occupied.iter().any(|&(oc, or, osp)| r == or && c < oc + osp && oc < c + span);
            if !hit {
                return WidgetWindow::clamp_pos(mon, (ox + c * step, oy + r * step), w_px, h_px);
            }
        }
    }
    WidgetWindow::clamp_pos(mon, (ox + max_col * step, oy), w_px, h_px)
}

/// Visual weather condition category mapped from Open-Meteo WMO codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WeatherKind {
    ClearSun,
    ClearNight,
    PartlyCloudy,
    Overcast,
    Fog,
    Drizzle,
    Rain,
    HeavyRain,
    Snow,
    Thunderstorm,
}

impl WeatherKind {
    fn from_wmo(code: Option<u16>, desc: &str, hour: u8) -> Self {
        let is_night = hour < 6 || hour >= 19;
        match code {
            Some(0) => if is_night { Self::ClearNight } else { Self::ClearSun },
            Some(1 | 2) => Self::PartlyCloudy,
            Some(3) => Self::Overcast,
            Some(45 | 48) => Self::Fog,
            Some(51..=57) => Self::Drizzle,
            Some(61 | 63 | 80 | 81) => Self::Rain,
            Some(65 | 66 | 67 | 82) => Self::HeavyRain,
            Some(71..=77 | 85 | 86) => Self::Snow,
            Some(95..=99) => Self::Thunderstorm,
            _ => {
                let d = desc.to_ascii_lowercase();
                if d.contains("thunder") || d.contains("storm") {
                    Self::Thunderstorm
                } else if d.contains("heavy") {
                    Self::HeavyRain
                } else if d.contains("rain") || d.contains("drizzle") {
                    Self::Rain
                } else if d.contains("snow") {
                    Self::Snow
                } else if d.contains("fog") || d.contains("mist") {
                    Self::Fog
                } else if d.contains("overcast") {
                    Self::Overcast
                } else if d.contains("cloud") {
                    Self::PartlyCloudy
                } else if is_night {
                    Self::ClearNight
                } else {
                    Self::ClearSun
                }
            }
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::ClearSun => "Sunny",
            Self::ClearNight => "Clear Night",
            Self::PartlyCloudy => "Partly Cloudy",
            Self::Overcast => "Overcast",
            Self::Fog => "Foggy",
            Self::Drizzle => "Light Rain",
            Self::Rain => "Rain",
            Self::HeavyRain => "Heavy Rain",
            Self::Snow => "Snow",
            Self::Thunderstorm => "Thunderstorm",
        }
    }
}

/// Draw a soft multi-puff vector cloud centered at `(cx, cy)` with width `w`.
fn draw_cloud_shape(c: &mut Canvas<'_>, cx: f32, cy: f32, w: f32, col: Color) {
    let r1 = w * 0.24;
    let r2 = w * 0.30;
    let r3 = w * 0.21;
    let base_h = w * 0.28;
    let base_y = cy + w * 0.04;
    c.fill_circle(Point::new(cx - w * 0.22, cy + w * 0.02), r1, col);
    c.fill_circle(Point::new(cx - w * 0.02, cy - w * 0.09), r2, col);
    c.fill_circle(Point::new(cx + w * 0.23, cy + w * 0.03), r3, col);
    c.fill_rrect(Rect::new(cx - w * 0.44, base_y, w * 0.88, base_h), base_h * 0.5, col);
}

/// Draw an animated vector weather icon centered at `(cx, cy)` scaled to `size` DIPs.
fn draw_weather_icon(c: &mut Canvas<'_>, cx: f32, cy: f32, size: f32, kind: WeatherKind, phase: f32, light: bool) {
    let sun_gold = Color::hex(0xFFB800);
    let sun_warm = Color::hex(0xFFD60A);
    let cloud_light = if light { Color::rgba(0.38, 0.44, 0.52, 0.92) } else { Color::rgba(0.92, 0.95, 1.0, 0.94) };
    let cloud_mid = if light { Color::rgba(0.30, 0.36, 0.45, 0.92) } else { Color::rgba(0.72, 0.78, 0.86, 0.90) };
    let cloud_dark = if light { Color::rgba(0.22, 0.27, 0.35, 0.95) } else { Color::rgba(0.46, 0.53, 0.64, 0.95) };
    let rain_col = if light { Color::hex(0x0A84FF) } else { Color::hex(0x5AC8FA) };
    let heavy_col = if light { Color::hex(0x0066CC) } else { Color::hex(0x38BDF8) };

    match kind {
        WeatherKind::ClearSun => {
            let pulse = 1.0 + (phase * 2.0).sin() * 0.07;
            let r = size * 0.24;
            c.fill_circle(Point::new(cx, cy), r * 1.55 * pulse, sun_gold.with_alpha(0.20));
            c.fill_circle(Point::new(cx, cy), r, sun_warm);
            let rot = phase * 0.45;
            let ray_w = (size * 0.055).clamp(1.2, 2.4);
            for i in 0..8 {
                let a = rot + i as f32 * (std::f32::consts::TAU / 8.0);
                let (sa, ca) = a.sin_cos();
                let p0 = Point::new(cx + ca * r * 1.38, cy + sa * r * 1.38);
                let p1 = Point::new(cx + ca * r * 1.85, cy + sa * r * 1.85);
                c.line(p0, p1, sun_gold.with_alpha(0.92), ray_w);
            }
        }
        WeatherKind::ClearNight => {
            let r = size * 0.28;
            let moon_col = if light { Color::hex(0x5E5CE6) } else { Color::hex(0xE2E8F0) };
            c.fill_circle(Point::new(cx - size * 0.04, cy), r * 1.25, moon_col.with_alpha(0.16));
            c.fill_circle(Point::new(cx - size * 0.04, cy), r, moon_col);
            let cut = if light { Color::rgba(0.95, 0.96, 0.98, 0.95) } else { Color::rgba(0.09, 0.11, 0.16, 0.95) };
            c.fill_circle(Point::new(cx + size * 0.08, cy - size * 0.08), r * 0.82, cut);
            // Twinkling stars
            let stars = [
                (cx + size * 0.28, cy - size * 0.22, 0.0f32),
                (cx + size * 0.34, cy + size * 0.04, 1.9),
                (cx - size * 0.30, cy - size * 0.24, 3.6),
            ];
            for (sx, sy, off) in stars {
                let tw = 0.35 + 0.65 * ((phase * 2.4 + off).sin() * 0.5 + 0.5);
                c.fill_circle(Point::new(sx, sy), (size * 0.045).max(1.1), sun_warm.with_alpha(tw));
            }
        }
        WeatherKind::PartlyCloudy => {
            let sx = cx + size * 0.16;
            let sy = cy - size * 0.14;
            let sr = size * 0.18;
            let rot = phase * 0.4;
            c.fill_circle(Point::new(sx, sy), sr * 1.35, sun_gold.with_alpha(0.22));
            c.fill_circle(Point::new(sx, sy), sr, sun_warm);
            for i in 0..6 {
                let a = rot + i as f32 * (std::f32::consts::TAU / 6.0);
                let (sa, ca) = a.sin_cos();
                c.line(
                    Point::new(sx + ca * sr * 1.32, sy + sa * sr * 1.32),
                    Point::new(sx + ca * sr * 1.68, sy + sa * sr * 1.68),
                    sun_gold.with_alpha(0.85),
                    (size * 0.045).clamp(1.0, 1.8),
                );
            }
            let drift = (phase * 1.1).sin() * size * 0.045;
            draw_cloud_shape(c, cx - size * 0.06 + drift, cy + size * 0.08, size * 0.72, cloud_light);
        }
        WeatherKind::Overcast => {
            let d1 = (phase * 0.85).sin() * size * 0.04;
            let d2 = -(phase * 1.05).sin() * size * 0.045;
            draw_cloud_shape(c, cx + size * 0.10 + d1, cy - size * 0.08, size * 0.64, cloud_mid);
            draw_cloud_shape(c, cx - size * 0.06 + d2, cy + size * 0.08, size * 0.76, cloud_light);
        }
        WeatherKind::Fog => {
            draw_cloud_shape(c, cx, cy - size * 0.14, size * 0.68, cloud_mid);
            let bar_h = (size * 0.065).clamp(1.6, 3.0);
            for i in 0..3 {
                let shift = (phase * 1.3 + i as f32 * 1.4).sin() * size * 0.07;
                let w = size * (0.64 - i as f32 * 0.10);
                let y = cy + size * (0.14 + i as f32 * 0.13);
                c.fill_rrect(
                    Rect::new(cx - w * 0.5 + shift, y, w, bar_h),
                    bar_h * 0.5,
                    cloud_light.with_alpha(0.70 - i as f32 * 0.14),
                );
            }
        }
        WeatherKind::Drizzle | WeatherKind::Rain => {
            let is_drizzle = kind == WeatherKind::Drizzle;
            let drift = (phase * 0.9).sin() * size * 0.03;
            draw_cloud_shape(c, cx + drift, cy - size * 0.12, size * 0.74, if is_drizzle { cloud_light } else { cloud_mid });
            let count = if is_drizzle { 3 } else { 4 };
            let speed = if is_drizzle { 1.35 } else { 2.0 };
            let drop_len = size * if is_drizzle { 0.12 } else { 0.17 };
            let stroke = (size * 0.05).clamp(1.1, 2.0);
            for i in 0..count {
                let frac = (phase * speed + i as f32 * 0.37).fract();
                let x = cx - size * 0.22 + (i as f32 / (count - 1).max(1) as f32) * size * 0.44 - frac * size * 0.08;
                let y = cy + size * 0.14 + frac * size * 0.26;
                let alpha = (1.0 - (frac - 0.5).abs() * 1.8).clamp(0.25, 0.95);
                c.line(
                    Point::new(x, y),
                    Point::new(x - drop_len * 0.35, y + drop_len),
                    rain_col.with_alpha(alpha),
                    stroke,
                );
            }
        }
        WeatherKind::HeavyRain => {
            let drift = (phase * 1.2).sin() * size * 0.035;
            draw_cloud_shape(c, cx + drift, cy - size * 0.14, size * 0.78, cloud_dark);
            let stroke = (size * 0.055).clamp(1.2, 2.2);
            let drop_len = size * 0.22;
            for i in 0..6 {
                let frac = (phase * 3.1 + i as f32 * 0.29).fract();
                let x = cx - size * 0.28 + (i as f32 / 5.0) * size * 0.56 - frac * size * 0.10;
                let y = cy + size * 0.10 + frac * size * 0.28;
                let alpha = (1.0 - (frac - 0.5).abs() * 1.6).clamp(0.30, 1.0);
                c.line(
                    Point::new(x, y),
                    Point::new(x - drop_len * 0.38, y + drop_len),
                    heavy_col.with_alpha(alpha),
                    stroke,
                );
            }
            // Subtle splash dots at bottom
            for i in 0..3 {
                let s = (phase * 3.1 + i as f32 * 0.41).fract();
                if s > 0.72 {
                    let sx = cx - size * 0.20 + i as f32 * size * 0.20;
                    c.fill_circle(Point::new(sx, cy + size * 0.44), (size * 0.035).max(1.0), heavy_col.with_alpha(0.75));
                }
            }
        }
        WeatherKind::Snow => {
            let drift = (phase * 0.7).sin() * size * 0.03;
            draw_cloud_shape(c, cx + drift, cy - size * 0.14, size * 0.74, cloud_light);
            let flake_col = if light { Color::hex(0x38BDF8) } else { Color::rgba(0.95, 0.98, 1.0, 0.95) };
            let r = (size * 0.052).clamp(1.2, 2.4);
            for i in 0..5 {
                let frac = (phase * 0.85 + i as f32 * 0.23).fract();
                let sway = (phase * 2.2 + i as f32 * 1.7).sin() * size * 0.06;
                let x = cx - size * 0.24 + (i as f32 / 4.0) * size * 0.48 + sway;
                let y = cy + size * 0.12 + frac * size * 0.30;
                let alpha = (1.0 - (frac - 0.5).abs() * 1.8).clamp(0.25, 0.95);
                c.fill_circle(Point::new(x, y), r, flake_col.with_alpha(alpha));
            }
        }
        WeatherKind::Thunderstorm => {
            let flash = (phase * 0.85).fract() > 0.80;
            let bolt_col = if flash { Color::hex(0xFFF066) } else { sun_gold.with_alpha(0.85) };
            if flash {
                c.fill_circle(Point::new(cx, cy + size * 0.02), size * 0.36, sun_warm.with_alpha(0.22));
            }
            draw_cloud_shape(c, cx, cy - size * 0.15, size * 0.78, cloud_dark);
            // Rain streaks flanking the lightning bolt
            let drop_len = size * 0.18;
            let stroke = (size * 0.045).clamp(1.1, 1.9);
            for (idx, off_x) in [(-0.26f32, 0.0f32), (-0.14, 0.45), (0.16, 0.22), (0.28, 0.68)].iter().enumerate() {
                let frac = (phase * 2.8 + off_x.1 + idx as f32 * 0.11).fract();
                let x = cx + size * off_x.0 - frac * size * 0.07;
                let y = cy + size * 0.10 + frac * size * 0.26;
                c.line(
                    Point::new(x, y),
                    Point::new(x - drop_len * 0.35, y + drop_len),
                    heavy_col.with_alpha(0.78),
                    stroke,
                );
            }
            // Zigzag lightning bolt
            let bw = (size * 0.07).clamp(1.4, 2.8);
            let p0 = Point::new(cx + size * 0.03, cy + size * 0.06);
            let p1 = Point::new(cx - size * 0.06, cy + size * 0.24);
            let p2 = Point::new(cx + size * 0.04, cy + size * 0.24);
            let p3 = Point::new(cx - size * 0.04, cy + size * 0.44);
            c.line(p0, p1, bolt_col, bw);
            c.line(p1, p2, bolt_col, bw);
            c.line(p2, p3, bolt_col, bw);
        }
    }
}

fn preview_live_data() -> WidgetLiveData {
    WidgetLiveData {
        fps: Some(144),
        game_name: "Valorant".into(),
        media_title: "Midnight City".into(),
        media_artist: "M83".into(),
        media_playing: true,
        media_art: None,
        media_art_color: Some(Color::hex(0x0A84FF)),
        media_lyric_prev: "Waiting in a car".into(),
        media_lyric: "Waiting for a ride in the dark".into(),
        media_lyric_next: "The night city grows".into(),
        media_lyric_frac: 0.55,
        media_progress: 0.42,
        media_elapsed_secs: 102,
        media_duration_secs: 243,
        weather_temp_c: Some(31),
        weather_code: Some(1),
        weather_desc: "Partly Cloudy".into(),
        weather_city: "Kuala Lumpur".into(),
        focus_active: true,
        focus_phase: "Focus".into(),
        focus_secs: 24 * 60 + 30,
        focus_frac: 0.65,
        tasks_open: 3,
        tasks_preview: vec![
            "Review design spec".into(),
            "Ship desktop widgets".into(),
            "Send weekly update".into(),
        ],
        prayer_name: "Asar".into(),
        prayer_time: "4:32 PM".into(),
        prayer_in: "in 48m".into(),
        prayer_place: "Kuala Lumpur".into(),
        prayer_times: vec![
            ("Subuh".into(), "5:58".into()),
            ("Zohor".into(), "13:12".into()),
            ("Asar".into(), "16:32".into()),
            ("Maghrib".into(), "19:14".into()),
            ("Isyak".into(), "20:26".into()),
        ],
        prayer_active_idx: 2,
        net_down_kbps: 48_200.0,
        net_up_kbps: 12_400.0,
        bt_batteries: vec![
            BatteryDevice { name: "AirPods Pro".into(), percent: 78, charging: false, plugged: false, kind: BatteryDeviceKind::Audio },
            BatteryDevice { name: "MX Master".into(), percent: 42, charging: false, plugged: false, kind: BatteryDeviceKind::Mouse },
        ],
        gcal_connected: true,
        gcal_connecting: false,
        gcal_loading: false,
        gcal_event_days: (1u32 << 4) | (1u32 << 7) | (1u32 << 12) | (1u32 << 18) | (1u32 << 24),
        gcal_events: vec![
            WidgetCalendarEvent {
                summary: "Design sync".into(),
                time_label: "Now · 14:00–14:45".into(),
                live: true,
                url: None,
            },
            WidgetCalendarEvent {
                summary: "Sprint review".into(),
                time_label: "Today · 16:30".into(),
                live: false,
                url: None,
            },
            WidgetCalendarEvent {
                summary: "Product roadmap".into(),
                time_label: "Tomorrow · 10:00".into(),
                live: false,
                url: None,
            },
        ],
    }
}

/// Render an exact WYSIWYG scaled-down preview of a desktop widget inside the Settings Widget Menu
/// using the same surface + content renderer as `DockWidgets::paint()`.
pub fn draw_widget_preview(c: &mut Canvas, r: Rect, kind: &str, size: DesktopWidgetSize, look: &'static Look) {
    let (tw, th) = widget_tile_dip(size);
    let pad = 4.0;
    let max_w = (r.w - pad * 2.0).max(20.0);
    let max_h = (r.h - pad * 2.0).max(16.0);
    let scale = (max_w / tw).min(max_h / th);
    let pw = tw * scale;
    let ph = th * scale;
    let ox = r.x + (r.w - pw) * 0.5;
    let oy = r.y + (r.h - ph) * 0.5;

    let tr = Rect::new(0.0, 0.0, tw, th);
    let t = clock::local_now();
    let live = preview_live_data();
    let net = NetTelemetry {
        online: true,
        kind: "Wi-Fi".into(),
        detail: "Office 5G".into(),
        down_kbps: live.net_down_kbps,
        up_kbps: live.net_up_kbps,
    };

    let prev = c.save_transform();
    c.translate(ox, oy);
    c.scale_about(Point::new(0.0, 0.0), scale);
    c.clip(tr);
    DockWidgets::draw_tile_surface_and_content(
        c,
        tr,
        kind,
        look,
        &t,
        &live,
        &net,
        0.34,
        0.62,
        0.54,
        9.8,
        184,
        OptimizeState::Idle,
        "",
        1.0,
        0.35,
        None,
    );
    c.unclip();
    c.restore_transform(prev);
}

/// All selectable Desktop Widget types (id, display label).
pub const WIDGET_CATALOG: &[(&str, &str)] = &[
    ("media", "Lyric A · Apple Music Sing (2×1)"),
    ("lyric_editorial", "Lyric B · Editorial Poster (2×1)"),
    ("lyric_sleeve", "Lyric C · Album Sleeve & Lyrics (2×1)"),
    ("lyric_compact", "Lyric D · Compact Lyric (1×1)"),
    ("digital_clock", "Clock A · Standby Stacked (1×1)"),
    ("clock", "Clock B · Braun Analog (1×1)"),
    ("clock_weather", "Clock C · Wide Swiss Clock (2×1)"),
    ("date", "Calendar · Monthly Mini Grid (1×1)"),
    ("calendar_events", "Calendar & Events · Google Calendar (4×2)"),
    ("world_clock", "World Clock · KUL/TYO/LON (2×1)"),
    ("weather", "Weather · 5-Hour Forecast (2×1)"),
    ("daylight", "Daylight · Horizon Curve (1×1)"),
    ("prayer", "Prayer · Quiet Timeline (2×1)"),
    ("optimize", "Optimize A · 1-Click Boost (2×1)"),
    ("optimize_compact", "Optimize B · Compact Boost (1×1)"),
    ("system", "System · Precision Bars (2×1)"),
    ("battery", "Battery · PC & Bluetooth (2×2)"),
    ("battery_wide", "Batteries · All Devices (4×2)"),
    ("network", "Network · Down/Up Telemetry (1×1)"),
    ("focus", "Focus · Pomodoro Timer (1×1)"),
    ("tasks", "Tasks · Clean Checklist"),
    ("hw_strip", "Hardware Strip (FPS / CPU / RAM)"),
    ("fps", "FPS & Game Stats"),
    ("span", "Wide Span (Extend Left Tile)"),
    ("none", "Disabled (Hidden)"),
];

pub fn widget_catalog_index(id: &str) -> usize {
    let norm = if id == "calendar" { "date" } else { id };
    WIDGET_CATALOG
        .iter()
        .position(|(k, _)| *k == norm)
        .unwrap_or(WIDGET_CATALOG.len() - 1)
}

pub fn widget_catalog_label(id: &str) -> &'static str {
    WIDGET_CATALOG[widget_catalog_index(id)].1
}

/// Cheap `Arc`-backed album art handle compared by unique image id (zero pixel copy/diff).
#[derive(Clone, Debug)]
pub struct MediaArt(pub Image);

impl PartialEq for MediaArt {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

/// Category of a power-reporting device shown in the Battery desktop widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryDeviceKind {
    Pc,
    Audio,
    Mouse,
    Keyboard,
    Gamepad,
    Bluetooth,
}

impl BatteryDeviceKind {
    pub fn from_bt_tag(tag: u8) -> Self {
        match tag {
            1 => Self::Audio,
            2 => Self::Mouse,
            3 => Self::Keyboard,
            4 => Self::Gamepad,
            _ => Self::Bluetooth,
        }
    }
}

/// One battery-powered device displayed in the Battery widget (PC or Bluetooth peripheral).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatteryDevice {
    pub name: String,
    pub percent: u8,
    pub charging: bool,
    pub plugged: bool,
    pub kind: BatteryDeviceKind,
}

/// Compact event row pushed into the `calendar_events` Desktop Widget.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WidgetCalendarEvent {
    pub summary: String,
    pub time_label: String,
    pub live: bool,
    pub url: Option<String>,
}

/// Live snapshot of Halo Island state pushed into Desktop Widgets on paint/change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WidgetLiveData {
    pub fps: Option<u32>,
    pub game_name: String,
    pub media_title: String,
    pub media_artist: String,
    pub media_playing: bool,
    pub media_art: Option<MediaArt>,
    pub media_art_color: Option<Color>,
    pub media_lyric_prev: String,
    pub media_lyric: String,
    pub media_lyric_next: String,
    pub media_lyric_frac: f32,
    pub media_progress: f32,
    pub media_elapsed_secs: u32,
    pub media_duration_secs: u32,
    pub weather_temp_c: Option<i16>,
    pub weather_code: Option<u16>,
    pub weather_desc: String,
    pub weather_city: String,
    pub focus_active: bool,
    pub focus_phase: String,
    pub focus_secs: u32,
    pub focus_frac: f32,
    pub tasks_open: usize,
    pub tasks_preview: Vec<String>,
    pub prayer_name: String,
    pub prayer_time: String,
    pub prayer_in: String,
    pub prayer_place: String,
    pub prayer_times: Vec<(String, String)>,
    pub prayer_active_idx: usize,
    pub net_down_kbps: f32,
    pub net_up_kbps: f32,
    pub bt_batteries: Vec<BatteryDevice>,
    pub gcal_connected: bool,
    pub gcal_connecting: bool,
    pub gcal_loading: bool,
    /// Bitmask of day-of-month (bits 1..=31) in the current month with Google Calendar events.
    pub gcal_event_days: u32,
    pub gcal_events: Vec<WidgetCalendarEvent>,
}

/// Theme-derived palette so every widget strictly obeys Halo Island's active `Look`
/// (`Classic`, `Glass`, `Halo`, `Diorama` — Light & Dark).
#[derive(Clone, Copy)]
struct WidgetPalette {
    ink1: Color,
    ink2: Color,
    ink3: Color,
    hairline: Color,
    surface_sub: Color,
    accent: Color,
    signal: Color,
    ok: Color,
    amber: Color,
    btn_fg: Color,
}

impl WidgetPalette {
    fn from_look(look: &Look) -> Self {
        let ink1 = look.ink;
        let ink2 = look.ink.with_alpha(if look.light { 0.62 } else { 0.64 });
        let ink3 = look.ink.with_alpha(if look.light { 0.38 } else { 0.36 });
        let hairline = look.ink.with_alpha(if look.light { 0.10 } else { 0.10 });
        let surface_sub = look.ink.with_alpha(if look.light { 0.06 } else { 0.075 });
        let accent = look.accent.unwrap_or(ink1);
        let signal = look.accent.unwrap_or(RED);
        let ok = if look.light { Color::hex(0x1F9D55) } else { GREEN };
        let amber = if look.light { Color::hex(0xD97706) } else { ORANGE };
        // Button foreground contrasts cleanly against `accent`
        let btn_fg = if look.accent.is_some() {
            Color::hex(0x111318)
        } else if look.light {
            Color::hex(0xF5F5F7)
        } else {
            Color::hex(0x111318)
        };
        Self { ink1, ink2, ink3, hairline, surface_sub, accent, signal, ok, amber, btn_fg }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OptimizeState {
    Idle,
    Cleaning { started: Instant },
    Done { freed_mb: u64, at: Instant },
}

const DAYS: [&str; 7] = ["SUNDAY", "MONDAY", "TUESDAY", "WEDNESDAY", "THURSDAY", "FRIDAY", "SATURDAY"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];

const RED: Color = Color::hex(0xFF453A);
const GREEN: Color = Color::hex(0x30D158);
const YELLOW: Color = Color::hex(0xFFD60A);
#[allow(dead_code)]
const BLUE: Color = Color::hex(0x0A84FF);
#[allow(dead_code)]
const PURPLE: Color = Color::hex(0xBF5AF2);
const ORANGE: Color = Color::hex(0xFF9F0A);

/// Register `Halo.DockWidgets` window class once at startup.
pub fn register_widgets(wndproc: crate::window::WndProc) -> Result<()> {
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
            lpszClassName: WIDGETS_CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_win32());
        }
    }
    Ok(())
}

fn ft(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

fn query_system_battery() -> Option<BatteryDevice> {
    let mut ps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut ps) }.is_ok() {
        if ps.BatteryFlag != 128 && ps.BatteryLifePercent <= 100 {
            let ac = ps.ACLineStatus == 1;
            return Some(BatteryDevice {
                name: "This PC".to_string(),
                percent: ps.BatteryLifePercent,
                charging: ac && (ps.BatteryFlag & 8 != 0),
                plugged: ac,
                kind: BatteryDeviceKind::Pc,
            });
        }
    }
    None
}

fn collect_batteries(live: &WidgetLiveData) -> Vec<BatteryDevice> {
    let mut list = Vec::with_capacity(1 + live.bt_batteries.len());
    if let Some(pc) = query_system_battery() {
        list.push(pc);
    }
    list.extend(live.bt_batteries.iter().cloned());
    list
}

fn query_memory_detail() -> (f32, f32, f32) {
    let mut m = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() && m.ullTotalPhys > 0 {
        let total_gb = m.ullTotalPhys as f32 / (1024.0 * 1024.0 * 1024.0);
        let avail_gb = m.ullAvailPhys as f32 / (1024.0 * 1024.0 * 1024.0);
        return (m.dwMemoryLoad as f32 / 100.0, (total_gb - avail_gb).max(0.0), total_gb);
    }
    (0.0, 0.0, 0.0)
}

/// Safe 1-Click Device Optimize: trims process working set and clears stale (>24h) unlocked files in `%TEMP%`.
/// Returns estimated megabytes freed (RAM + temp cache). Runs on a background thread so UI never stalls.
pub fn run_device_optimize() -> u64 {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    let avail_before = {
        let mut m = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { m.ullAvailPhys } else { 0 }
    };

    // 1. Trim current process working set cleanly (usize::MAX == -1 on Windows)
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }

    // 2. Clear stale (>24h) unlocked temp files in user %TEMP% (capped to 400 files for speed)
    let mut temp_freed_bytes: u64 = 0;
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(24 * 3600));
    if let (Some(cutoff), Ok(entries)) = (cutoff, std::fs::read_dir(std::env::temp_dir())) {
        for entry in entries.flatten().take(400) {
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if meta.modified().ok().is_some_and(|mt| mt < cutoff) {
                let sz = meta.len();
                if std::fs::remove_file(entry.path()).is_ok() {
                    temp_freed_bytes = temp_freed_bytes.saturating_add(sz);
                }
            }
        }
    }

    let avail_after = {
        let mut m = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { m.ullAvailPhys } else { 0 }
    };
    let ram_freed = avail_after.saturating_sub(avail_before);
    (ram_freed.saturating_add(temp_freed_bytes)) / (1024 * 1024)
}

fn query_disk_detail() -> (f32, u64) {
    let mut free = 0u64;
    let mut total = 0u64;
    if unsafe { GetDiskFreeSpaceExW(w!("C:\\"), None, Some(&mut total), Some(&mut free)) }.is_ok() && total > 0 {
        let free_gb = free / (1024 * 1024 * 1024);
        return (1.0 - free as f32 / total as f32, free_gb);
    }
    (0.0, 0)
}

#[derive(Clone, Debug, PartialEq)]
pub enum WidgetsAction {
    SaveDesktopWidgets(Vec<DesktopWidgetItem>),
    OpenSettings,
    OptimizeDevice,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    FocusToggle,
    GcalConnect,
    OpenCalendar,
    Redraw,
    OpenUrl(String),
}

struct WidgetWindow {
    id: u32,
    kind: String,
    size: DesktopWidgetSize,
    pos: (i32, i32),
    hwnd: HWND,
    gfx: Option<Gfx>,
    w_px: i32,
    h_px: i32,
    dragging: bool,
    drag_start: (i32, i32),
    initial_pos: (i32, i32),
    cal_month: Option<(i32, u8)>,
    dirty: bool,
}

impl Drop for WidgetWindow {
    fn drop(&mut self) {
        self.gfx.take();
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

impl WidgetWindow {
    fn open(mon: &MonitorInfo, item: &DesktopWidgetItem) -> Result<Self> {
        let scale = mon.scale().max(1.0);
        let (tw, th) = widget_tile_dip(item.size);
        let w_px = ((tw + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
        let h_px = ((th + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
        let pos = Self::clamp_pos(mon, (item.x, item.y), w_px, h_px);

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                WIDGETS_CLASS,
                w!("Halo Desktop Widget"),
                WS_POPUP,
                pos.0,
                pos.1,
                w_px,
                h_px,
                None,
                None,
                GetModuleHandleW(None)?,
                None,
            )?
        };

        // Software layered DIB renders directly into `hwnd` via `UpdateLayeredWindowIndirect`
        // (zero extra GPU swapchain/visual HWND, crisp alpha hit-testing, and sits cleanly on desktop).
        let mut gfx = match Gfx::new(mon.dpi as f32, hwnd) {
            Ok(g) => g.software_only(),
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };
        let _ = gfx.set_surface(w_px, h_px);

        Ok(Self {
            id: item.id,
            kind: item.kind.clone(),
            size: item.size,
            pos,
            hwnd,
            gfx: Some(gfx),
            w_px,
            h_px,
            dragging: false,
            drag_start: (0, 0),
            initial_pos: (0, 0),
            cal_month: None,
            dirty: true,
        })
    }

    fn clamp_pos(mon: &MonitorInfo, pos: (i32, i32), w_px: i32, h_px: i32) -> (i32, i32) {
        let wa = mon.work;
        let max_x = (wa.right - w_px).max(wa.left);
        let max_y = (wa.bottom - h_px).max(wa.top);
        (pos.0.clamp(wa.left, max_x), pos.1.clamp(wa.top, max_y))
    }

    fn tile_rect(&self) -> Rect {
        let (tw, th) = widget_tile_dip(self.size);
        Rect::new(WIDGET_PAD, WIDGET_PAD, tw, th)
    }

    fn resize_for_monitor(&mut self, mon: &MonitorInfo) {
        let scale = mon.scale().max(1.0);
        let (tw, th) = widget_tile_dip(self.size);
        let w_px = ((tw + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
        let h_px = ((th + 2.0 * WIDGET_PAD) * scale).ceil() as i32;
        self.w_px = w_px;
        self.h_px = h_px;
        self.pos = Self::clamp_pos(mon, self.pos, w_px, h_px);
        if let Some(gfx) = self.gfx.as_mut() {
            gfx.set_dpi(mon.dpi as f32);
            let _ = gfx.set_surface(w_px, h_px);
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND::default(), self.pos.0, self.pos.1, w_px, h_px, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        place_on_desktop(self.hwnd, Some(self.pos));
        self.dirty = true;
    }

    fn to_item(&self) -> DesktopWidgetItem {
        DesktopWidgetItem {
            id: self.id,
            kind: self.kind.clone(),
            size: self.size,
            x: self.pos.0,
            y: self.pos.1,
        }
    }
}

pub struct DockWidgets {
    windows: Vec<WidgetWindow>,
    #[allow(dead_code)]
    dpi: u32,
    light: bool,
    look: &'static Look,
    cpu_prev: Option<(u64, u64)>,
    cpu: f32,
    mem: f32,
    disk: f32,
    mem_used_gb: f32,
    mem_total_gb: f32,
    disk_free_gb: u64,
    live: WidgetLiveData,
    last_poll: Instant,
    dirty: bool,
    /// Smooth lyric crossfade state (animates only ~0.48s on lyric change; 0% CPU at rest).
    lyric_prev_display: String,
    lyric_curr_display: String,
    lyric_change_at: Option<Instant>,
    /// 1-Click Optimize animation state (animates only ~1.0s on user click; 0% CPU at rest).
    opt_state: OptimizeState,
    /// Live active-interface network telemetry (sampled only when "network" widget is placed).
    net_prev: Option<(u64, u64, u64, Instant)>,
    net: NetTelemetry,
    /// Throttled weather icon animation clock (~15 FPS, active only when a weather widget is placed).
    weather_anim_start: Instant,
    last_weather_frame: Instant,
}

#[derive(Clone, Default)]
struct NetTelemetry {
    online: bool,
    kind: String,
    detail: String,
    down_kbps: f32,
    up_kbps: f32,
}

fn desktop_insert_after(hwnd: HWND) -> HWND {
    unsafe {
        let mut shell_host = HWND::default();
        let progman = FindWindowW(w!("Progman"), PCWSTR::null()).unwrap_or_default();
        if !progman.is_invalid() {
            let def = FindWindowExW(progman, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null()).unwrap_or_default();
            if !def.is_invalid() {
                shell_host = progman;
            }
        }
        if shell_host.is_invalid() {
            let mut worker = HWND::default();
            for _ in 0..32 {
                let Ok(next) = FindWindowExW(HWND::default(), worker, w!("WorkerW"), PCWSTR::null()) else {
                    break;
                };
                if next.is_invalid() {
                    break;
                }
                worker = next;
                let def = FindWindowExW(worker, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null()).unwrap_or_default();
                if !def.is_invalid() {
                    shell_host = worker;
                    break;
                }
            }
        }
        if !shell_host.is_invalid() {
            if let Ok(above) = GetWindow(shell_host, GW_HWNDPREV) {
                if !above.is_invalid() && above != hwnd {
                    return above;
                } else if above == hwnd {
                    return HWND::default();
                }
            }
        }
        HWND_NOTOPMOST
    }
}

fn place_on_desktop(hwnd: HWND, pos: Option<(i32, i32)>) {
    if hwnd.is_invalid() {
        return;
    }
    let after = desktop_insert_after(hwnd);
    unsafe {
        if let Some((x, y)) = pos {
            let flags = if after.is_invalid() {
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
            } else {
                SWP_NOSIZE | SWP_NOACTIVATE
            };
            let _ = SetWindowPos(hwnd, after, x, y, 0, 0, flags);
        } else if !after.is_invalid() {
            let _ = SetWindowPos(hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

impl DockWidgets {
    pub fn open(
        mon: &MonitorInfo,
        items: &[DesktopWidgetItem],
        look: &'static Look,
        _shared: Option<SharedD3d>,
    ) -> Result<Self> {
        let mut w = Self {
            windows: Vec::new(),
            dpi: mon.dpi,
            light: look.light,
            look,
            cpu_prev: None,
            cpu: 0.0,
            mem: 0.0,
            disk: 0.0,
            mem_used_gb: 0.0,
            mem_total_gb: 0.0,
            disk_free_gb: 0,
            live: WidgetLiveData::default(),
            last_poll: Instant::now(),
            dirty: true,
            lyric_prev_display: String::new(),
            lyric_curr_display: String::new(),
            lyric_change_at: None,
            opt_state: OptimizeState::Idle,
            net_prev: None,
            net: NetTelemetry::default(),
            weather_anim_start: Instant::now(),
            last_weather_frame: Instant::now(),
        };
        w.sync_items(mon, items);
        w.sample_telemetry();
        w.paint(mon, look);
        Ok(w)
    }

    pub fn sync_items(&mut self, mon: &MonitorInfo, items: &[DesktopWidgetItem]) -> bool {
        let capped = &items[..items.len().min(MAX_DESKTOP_WIDGETS)];
        let mut changed = false;

        // Remove windows whose id is no longer present
        let before_len = self.windows.len();
        self.windows.retain(|w| capped.iter().any(|it| it.id == w.id));
        if self.windows.len() != before_len {
            changed = true;
        }

        // Update existing or spawn new windows
        for item in capped {
            if item.kind == "none" || item.kind == "span" || item.kind == "strip" {
                continue;
            }
            if let Some(w) = self.windows.iter_mut().find(|w| w.id == item.id) {
                let mut resized = false;
                if w.kind != item.kind {
                    w.kind = item.kind.clone();
                    w.dirty = true;
                    changed = true;
                }
                if w.size != item.size {
                    w.size = item.size;
                    resized = true;
                    changed = true;
                }
                if !w.dragging && w.pos != (item.x, item.y) {
                    w.pos = WidgetWindow::clamp_pos(mon, (item.x, item.y), w.w_px, w.h_px);
                    place_on_desktop(w.hwnd, Some(w.pos));
                    w.dirty = true;
                    changed = true;
                }
                if resized {
                    w.resize_for_monitor(mon);
                }
            } else if let Ok(w) = WidgetWindow::open(mon, item) {
                unsafe {
                    let _ = ShowWindow(w.hwnd, SW_SHOWNOACTIVATE);
                }
                place_on_desktop(w.hwnd, Some(w.pos));
                self.windows.push(w);
                changed = true;
            }
        }

        if changed {
            self.sample_network();
            self.dirty = true;
        }
        changed
    }

    pub fn set_raised(&self, raised: bool) {
        for w in &self.windows {
            if w.hwnd.is_invalid() {
                continue;
            }
            if raised {
                unsafe {
                    let _ = SetWindowPos(w.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            } else {
                place_on_desktop(w.hwnd, None);
            }
        }
    }

    pub fn on_monitor_changed(&mut self, mon: &MonitorInfo) {
        self.dpi = mon.dpi;
        for w in &mut self.windows {
            w.resize_for_monitor(mon);
        }
        self.dirty = true;
    }

    pub fn has_live_lyrics(&self) -> bool {
        self.live.media_playing
            && (!self.live.media_lyric.is_empty() || !self.live.media_title.is_empty())
            && self.windows.iter().any(|w| {
                matches!(
                    w.kind.as_str(),
                    "media" | "lyric_editorial" | "lyric_sleeve" | "lyric_compact"
                )
            })
    }

    pub fn is_animating(&self) -> bool {
        if let Some(t0) = self.lyric_change_at {
            if t0.elapsed().as_secs_f32() < 0.50 {
                return true;
            }
        }
        matches!(self.opt_state, OptimizeState::Cleaning { .. })
    }

    pub fn lyric_fade_progress(&self) -> f32 {
        match self.lyric_change_at {
            Some(t0) => {
                let raw = (t0.elapsed().as_secs_f32() / 0.48).clamp(0.0, 1.0);
                // Smooth cubic ease-out: 1 - (1 - t)^3
                1.0 - (1.0 - raw).powi(3)
            }
            None => 1.0,
        }
    }

    pub fn begin_optimize(&mut self) {
        self.opt_state = OptimizeState::Cleaning { started: Instant::now() };
        self.dirty = true;
    }

    pub fn finish_optimize(&mut self, freed_mb: u64) {
        self.sample_telemetry();
        self.opt_state = OptimizeState::Done { freed_mb, at: Instant::now() };
        self.dirty = true;
    }

    pub fn needs_frame(&self) -> bool {
        self.dirty || self.windows.iter().any(|w| w.dirty || w.dragging) || self.is_animating()
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Mark only widgets matching `pred(kind)` dirty, avoiding repaints of unrelated tiles.
    pub fn mark_dirty_matching(&mut self, mut pred: impl FnMut(&str) -> bool) -> bool {
        let mut any = false;
        for w in &mut self.windows {
            if pred(w.kind.as_str()) {
                w.dirty = true;
                any = true;
            }
        }
        any
    }

    /// Mark only second-tick widgets dirty (`TIMER_WIDGET_SEC`).
    pub fn mark_second_tick_dirty(&mut self) -> bool {
        let focus_active = self.live.focus_active;
        let media_playing = self.live.media_playing;
        let mut any = false;
        for w in &mut self.windows {
            let hit = match w.kind.as_str() {
                "clock" => true,
                "clock_weather" => w.size == DesktopWidgetSize::Wide4x2,
                "focus" => focus_active,
                "media" | "lyric_editorial" | "lyric_sleeve" | "lyric_compact" => media_playing,
                _ => false,
            };
            if hit {
                w.dirty = true;
                any = true;
            }
        }
        any
    }

    /// Mark only animated widgets (weather icons / playing live lyrics) dirty on `TIMER_WIDGET_ANIM`.
    pub fn mark_anim_dirty(&mut self, allow_weather_motion: bool) -> bool {
        let live_lyrics = self.has_live_lyrics();
        let mut any = false;
        for w in &mut self.windows {
            let hit = (allow_weather_motion && matches!(w.kind.as_str(), "weather" | "clock_weather"))
                || (live_lyrics
                    && matches!(
                        w.kind.as_str(),
                        "media" | "lyric_editorial" | "lyric_sleeve" | "lyric_compact"
                    ));
            if hit {
                w.dirty = true;
                any = true;
            }
        }
        if any && allow_weather_motion {
            self.last_weather_frame = Instant::now();
        }
        any
    }

    pub fn has_network_widget(&self) -> bool {
        self.windows.iter().any(|w| w.kind == "network")
    }

    pub fn has_weather_widget(&self) -> bool {
        self.windows.iter().any(|w| matches!(w.kind.as_str(), "weather" | "clock_weather"))
    }

    pub fn has_battery_widget(&self) -> bool {
        self.windows.iter().any(|w| matches!(w.kind.as_str(), "battery" | "battery_wide"))
    }

    pub fn has_fps_widget(&self) -> bool {
        self.windows.iter().any(|w| w.kind == "fps")
    }

    pub fn has_gcal_widget(&self) -> bool {
        self.windows.iter().any(|w| w.kind == "calendar_events")
    }

    /// True when at least one placed widget displays live seconds (analog clock,
    /// wide Swiss clock, active Pomodoro countdown, or playing media scrubber).
    pub fn has_second_tick_widget(&self) -> bool {
        self.windows.iter().any(|w| match w.kind.as_str() {
            "clock" => true,
            "clock_weather" => w.size == DesktopWidgetSize::Wide4x2,
            "focus" => self.live.focus_active,
            "media" | "lyric_editorial" | "lyric_sleeve" | "lyric_compact" => self.live.media_playing,
            _ => false,
        })
    }

    /// Advances weather icon animation at ~15 FPS (66 ms interval) only for weather tiles.
    /// Pauses completely when `allow_motion` is false (locked, display off, battery saver, reduce motion)
    /// or when no weather widget is active.
    pub fn tick_weather_anim(&mut self, allow_motion: bool) -> bool {
        if !allow_motion || !self.has_weather_widget() {
            return false;
        }
        // 66 ms (~15 FPS): smooth rain/sun/cloud motion at 4x lower CPU than 60 FPS.
        if self.last_weather_frame.elapsed().as_millis() >= 66 {
            self.last_weather_frame = Instant::now();
            for w in &mut self.windows {
                if matches!(w.kind.as_str(), "weather" | "clock_weather") {
                    w.dirty = true;
                }
            }
            true
        } else {
            false
        }
    }

    /// Samples only the active internet-routed adapter (`GetBestInterface` + `GetIfEntry2`).
    /// Does nothing if no "network" widget is active (0% CPU when unused).
    pub fn sample_network(&mut self) {
        if !self.has_network_widget() {
            self.net_prev = None;
            return;
        }
        let Some((luid, in_octets, out_octets, kind, detail)) = query_active_network() else {
            self.net_prev = None;
            self.net = NetTelemetry {
                online: false,
                kind: "Offline".to_string(),
                detail: "No internet".to_string(),
                down_kbps: 0.0,
                up_kbps: 0.0,
            };
            return;
        };
        let now = Instant::now();
        let (down_kbps, up_kbps) = match self.net_prev {
            Some((prev_luid, prev_in, prev_out, prev_at)) if prev_luid == luid => {
                let dt = now.duration_since(prev_at).as_secs_f64();
                if dt >= 0.25 {
                    let dn = in_octets.saturating_sub(prev_in) as f64 / 1024.0 / dt;
                    let up = out_octets.saturating_sub(prev_out) as f64 / 1024.0 / dt;
                    (dn as f32, up as f32)
                } else {
                    (self.net.down_kbps, self.net.up_kbps)
                }
            }
            _ => (0.0, 0.0),
        };
        self.net_prev = Some((luid, in_octets, out_octets, now));
        self.net = NetTelemetry {
            online: true,
            kind,
            detail,
            down_kbps,
            up_kbps,
        };
    }

    pub fn sample_telemetry(&mut self) {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_ok() {
            let id = ft(idle);
            let tot = ft(kernel) + ft(user);
            if let Some((pi, pt)) = self.cpu_prev {
                let dtot = tot.saturating_sub(pt);
                let didle = id.saturating_sub(pi);
                if dtot > 0 {
                    self.cpu = (1.0 - didle as f32 / dtot as f32).clamp(0.0, 1.0);
                }
            }
            self.cpu_prev = Some((id, tot));
        }
        let (mem_frac, used_gb, total_gb) = query_memory_detail();
        self.mem = mem_frac;
        self.mem_used_gb = used_gb;
        self.mem_total_gb = total_gb;
        let (disk_frac, free_gb) = query_disk_detail();
        self.disk = disk_frac;
        self.disk_free_gb = free_gb;
        self.sample_network();
        self.last_poll = Instant::now();
        if let OptimizeState::Done { at, .. } = self.opt_state {
            if at.elapsed().as_secs() >= 12 {
                self.opt_state = OptimizeState::Idle;
            }
        }
    }

    pub fn check_periodic_tick(&mut self) -> bool {
        if self.last_poll.elapsed().as_secs() >= 5 {
            self.sample_telemetry();
            self.mark_dirty_matching(|k| {
                matches!(k, "system" | "hw_strip" | "fps" | "optimize" | "optimize_compact")
            })
        } else {
            false
        }
    }

    pub fn set_live_data(&mut self, live: WidgetLiveData) -> bool {
        if self.live != live {
            if live.media_lyric != self.lyric_curr_display {
                self.lyric_prev_display = std::mem::replace(&mut self.lyric_curr_display, live.media_lyric.clone());
                self.lyric_change_at = Some(Instant::now());
            }
            self.live = live;
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn set_look(&mut self, look: &'static Look) -> bool {
        if self.look.ground != look.ground
            || self.look.ink != look.ink
            || self.look.material != look.material
            || self.light != look.light
        {
            self.look = look;
            self.light = look.light;
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn paint(&mut self, _mon: &MonitorInfo, look: &'static Look) {
        let global_dirty = self.dirty;
        let lyric_anim = self.lyric_change_at.is_some_and(|t0| t0.elapsed().as_secs_f32() < 0.50);
        let opt_anim = matches!(self.opt_state, OptimizeState::Cleaning { .. });
        if !global_dirty && !lyric_anim && !opt_anim && !self.windows.iter().any(|w| w.dirty) {
            return;
        }
        let cpu = self.cpu;
        let mem = self.mem;
        let disk = self.disk;
        let lyric_fade = self.lyric_fade_progress();
        let opt_state = self.opt_state;
        let mem_used_gb = self.mem_used_gb;
        let disk_free_gb = self.disk_free_gb;
        let weather_phase = self.weather_anim_start.elapsed().as_secs_f32();
        let t = clock::local_now();
        let live = &self.live;
        let lyric_prev_anim = self.lyric_prev_display.as_str();
        let net = &self.net;

        for w in &mut self.windows {
            let anim_hit = (lyric_anim
                && matches!(w.kind.as_str(), "media" | "lyric_editorial" | "lyric_sleeve" | "lyric_compact"))
                || (opt_anim && matches!(w.kind.as_str(), "optimize" | "optimize_compact"));
            if !global_dirty && !w.dirty && !anim_hit {
                continue;
            }
            let tr = w.tile_rect();
            let pos = w.pos;
            let w_px = w.w_px;
            let h_px = w.h_px;
            let kind = w.kind.as_str();
            let cal_month = w.cal_month;

            let Some(gfx) = w.gfx.as_mut() else { continue };
            let dirty_rect = RECT { left: 0, top: 0, right: w_px, bottom: h_px };
            let Ok(mut c) = gfx.begin(dirty_rect) else { continue };

            Self::draw_tile_surface_and_content(
                &mut c,
                tr,
                kind,
                look,
                &t,
                live,
                net,
                cpu,
                mem,
                disk,
                mem_used_gb,
                disk_free_gb,
                opt_state,
                lyric_prev_anim,
                lyric_fade,
                weather_phase,
                cal_month,
            );

            drop(c);
            let _ = gfx.end();
            let _ = gfx.present(pos.0, pos.1);
            w.dirty = false;

            if !w.dragging {
                place_on_desktop(w.hwnd, None);
            }
        }
        self.dirty = false;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_tile_surface_and_content(
        c: &mut Canvas<'_>,
        tr: Rect,
        kind: &str,
        look: &'static Look,
        t: &LocalDateTime,
        live: &WidgetLiveData,
        net: &NetTelemetry,
        cpu: f32,
        mem: f32,
        disk: f32,
        mem_used_gb: f32,
        disk_free_gb: u64,
        opt_state: OptimizeState,
        lyric_prev_anim: &str,
        lyric_fade: f32,
        weather_phase: f32,
        cal_month: Option<(i32, u8)>,
    ) {
        if look.material == halo_core::look::Material::Glass {
            Self::draw_glass_tile(c, tr, look);
        } else {
            crate::pill::shape::draw_body(c, tr, WIDGET_RADIUS, look.ground, Some(look.border));
        }

        match kind {
            "clock" => Self::draw_analog_clock(c, tr, t, look),
            "digital_clock" => Self::draw_digital_clock(c, tr, t, look, live),
            "clock_weather" => Self::draw_clock_weather_tile(c, tr, t, look, live, weather_phase),
            "date" | "calendar" => Self::draw_date_tile(c, tr, t, look, cal_month),
            "calendar_events" => Self::draw_calendar_events_tile(c, tr, t, look, live, cal_month),
            "battery" => Self::draw_battery_tile(c, tr, look, live),
            "battery_wide" => Self::draw_battery_wide_tile(c, tr, look, live),
            "system" => Self::draw_system_tile_stats(c, tr, look, live, cpu, mem, disk, mem_used_gb, disk_free_gb),
            "hw_strip" => Self::draw_hw_strip_tile(c, tr, live, cpu, mem, disk),
            "fps" => Self::draw_fps_tile(c, tr, look, live, cpu, mem),
            "media" => Self::draw_media_tile(c, tr, look, live, lyric_prev_anim, lyric_fade),
            "lyric_editorial" => Self::draw_lyric_editorial(c, tr, look, live, lyric_prev_anim, lyric_fade),
            "lyric_sleeve" => Self::draw_lyric_sleeve(c, tr, look, live, lyric_prev_anim, lyric_fade),
            "lyric_compact" => Self::draw_lyric_compact(c, tr, look, live, lyric_prev_anim, lyric_fade),
            "weather" => Self::draw_weather_tile(c, tr, look, live, t, weather_phase),
            "daylight" => Self::draw_daylight_tile(c, tr, look, t),
            "world_clock" => Self::draw_world_clock_tile(c, tr, look, t),
            "optimize" => Self::draw_optimize_tile(c, tr, look, mem, opt_state, false),
            "optimize_compact" => Self::draw_optimize_tile(c, tr, look, mem, opt_state, true),
            "network" => Self::draw_network_tile(c, tr, look, net),
            "focus" => Self::draw_focus_tile(c, tr, look, live),
            "tasks" => Self::draw_tasks_tile(c, tr, t, look, live),
            "prayer" => Self::draw_prayer_tile(c, tr, look, live),
            _ => {
                let _ = (mem_used_gb, disk_free_gb);
            }
        }
    }

    fn draw_glass_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look) {
        // Layered frosted glass matching Halo Island & Dock Liquid Glass aesthetics
        for i in 1..=3 {
            let grow = i as f32 * 2.5;
            let sh = Rect::new(tr.x - grow * 0.5, tr.y + grow * 0.45, tr.w + grow, tr.h + grow);
            c.fill_rrect(sh, WIDGET_RADIUS + grow * 0.5, Color::black(0.08 / i as f32));
        }
        let base = if look.light {
            look.ground.with_alpha(0.76)
        } else {
            look.ground.with_alpha(0.68)
        };
        c.fill_rrect(tr, WIDGET_RADIUS, base);

        let segs = crate::pill::shape::segments(tr, WIDGET_RADIUS);
        c.fill_path_fade(
            &segs,
            Color::white(1.0),
            tr.y,
            tr.y + tr.h * 0.52,
            if look.light { 0.42 } else { 0.16 },
            0.0,
        );
        c.fill_path_fade(
            &segs,
            Color::black(1.0),
            tr.y + tr.h * 0.60,
            tr.bottom(),
            0.0,
            if look.light { 0.05 } else { 0.16 },
        );

        let inner_rim = if look.light { Color::white(0.75) } else { Color::white(0.24) };
        c.stroke_rrect(tr.inset(0.5, 0.5), WIDGET_RADIUS - 0.5, inner_rim, 1.0);
        let outer_rim = if look.light { Color::black(0.12) } else { Color::white(0.12) };
        c.stroke_rrect(tr, WIDGET_RADIUS, outer_rim, 1.0);
    }

    pub fn tile_rect_for_index(idx: usize) -> Rect {
        let (col, row) = (idx % 2, idx / 2);
        let x = WIDGET_MARGIN + col as f32 * (WIDGET_TILE + WIDGET_GAP);
        let y = WIDGET_MARGIN + row as f32 * (WIDGET_TILE + WIDGET_GAP);
        Rect::new(x, y, WIDGET_TILE, WIDGET_TILE)
    }

    /// Clock B · Braun Precision Analog (clean dial ring + date aperture + signal second hand).
    fn draw_analog_clock(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look) {
        let pal = WidgetPalette::from_look(look);
        let center = Point::new(tr.x + tr.w * 0.5, tr.y + tr.h * 0.5);
        let r = 60.0;
        c.stroke_circle(center, r + 2.0, pal.hairline, 1.2);

        for i in 0..12 {
            let a = i as f32 * PI / 6.0;
            let (sa, ca) = (a.sin(), -a.cos());
            let r0 = if i % 3 == 0 { r - 9.0 } else { r - 5.0 };
            let p0 = Point::new(center.x + r0 * sa, center.y + r0 * ca);
            let p1 = Point::new(center.x + r * sa, center.y + r * ca);
            let w = if i % 3 == 0 { 2.2 } else { 1.2 };
            let col = if i % 3 == 0 { pal.ink1 } else { pal.ink3 };
            c.line(p0, p1, col, w);
        }

        // Date aperture at 3 o'clock
        let ap = Rect::new(center.x + 17.0, center.y - 7.0, 18.0, 14.0);
        c.fill_rrect(ap, 3.0, pal.surface_sub);
        let ds = format!("{:02}", t.day);
        let dst = TextStyle::new(8.5).weight(Weight::Semibold).tabular().color(pal.ink1).align(Align::Center);
        c.text(&ds, Rect::new(ap.x, ap.y + 2.0, ap.w, 10.0), &dst);

        let hr = (t.hour % 12) as f32 + t.minute as f32 / 60.0;
        let min = t.minute as f32 + t.second as f32 / 60.0;
        let sec = t.second as f32;

        Self::draw_hand(c, center, hr * PI / 6.0, 34.0, 3.4, pal.ink1, 5.0);
        Self::draw_hand(c, center, min * PI / 30.0, 48.0, 2.2, pal.ink1, 7.0);
        Self::draw_hand(c, center, sec * PI / 30.0, 52.0, 1.3, pal.signal, 10.0);
        c.fill_circle(center, 3.2, pal.signal);
    }

    fn draw_hand(c: &mut Canvas<'_>, center: Point, angle: f32, len: f32, width: f32, col: Color, tail: f32) {
        let (sa, ca) = (angle.sin(), -angle.cos());
        let p0 = Point::new(center.x - tail * sa, center.y - tail * ca);
        let p1 = Point::new(center.x + len * sa, center.y + len * ca);
        c.line(p0, p1, col, width);
    }

    /// Clock A · Standby Stacked Numerals (1x1).
    fn draw_digital_clock(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look, live: &WidgetLiveData) {
        let pal = WidgetPalette::from_look(look);
        let day_idx = (t.weekday() as usize).min(6);
        let m_idx = (t.month as usize).saturating_sub(1).min(11);
        let loc = if !live.weather_city.is_empty() {
            live.weather_city.to_uppercase()
        } else if !live.prayer_place.is_empty() {
            live.prayer_place.to_uppercase()
        } else {
            "LOCAL TIME".to_string()
        };
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text(&loc, Rect::new(tr.x + 16.0, tr.y + 14.0, tr.w - 32.0, 13.0), &head_st);

        let hr_st = TextStyle::new(46.0).weight(Weight::Regular).tabular().color(pal.ink1);
        let min_st = TextStyle::new(46.0).weight(Weight::Bold).tabular().color(pal.ink1);
        c.text(&format!("{:02}", t.hour), Rect::new(tr.x + 16.0, tr.y + 32.0, tr.w - 32.0, 48.0), &hr_st);
        c.text(&format!("{:02}", t.minute), Rect::new(tr.x + 16.0, tr.y + 76.0, tr.w - 32.0, 48.0), &min_st);

        let short_day = &DAYS[day_idx][..3];
        let short_mon = &MONTHS[m_idx][..3];
        let foot = format!("{short_day}, {} {short_mon}", t.day);
        let foot_st = TextStyle::new(11.0).weight(Weight::Medium).color(pal.ink2);
        c.text(&foot, Rect::new(tr.x + 16.0, tr.bottom() - 26.0, tr.w - 32.0, 14.0), &foot_st);
    }

    /// Clock C · Wide Swiss Clock & Weather (4x2 / 2x2).
    fn draw_clock_weather_tile(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look, live: &WidgetLiveData, weather_phase: f32) {
        let pal = WidgetPalette::from_look(look);
        let wide = tr.w > WIDGET_TILE + 20.0;
        let day_idx = (t.weekday() as usize).min(6);
        let m_idx = (t.month as usize).saturating_sub(1).min(11);
        let hdr = format!("{} · {} {} {}", DAYS[day_idx], t.day, MONTHS[m_idx].to_uppercase(), t.year);
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text(&hdr, Rect::new(tr.x + 16.0, tr.y + 15.0, tr.w - 32.0, 13.0), &head_st);

        let time_s = format!("{:02}:{:02}", t.hour, t.minute);
        let big_st = TextStyle::new(if wide { 52.0 } else { 36.0 }).weight(Weight::Semibold).tabular().color(pal.ink1);
        c.text(&time_s, Rect::new(tr.x + 16.0, tr.y + 46.0, if wide { 170.0 } else { tr.w - 32.0 }, 56.0), &big_st);

        let wkind = WeatherKind::from_wmo(live.weather_code, &live.weather_desc, t.hour);
        let temp_s = live.weather_temp_c.map(|v| format!("{v}°")).unwrap_or_else(|| "—°".into());
        if wide {
            draw_weather_icon(c, tr.right() - 88.0, tr.y + 62.0, 30.0, wkind, weather_phase, look.light);
            let t_st = TextStyle::new(22.0).weight(Weight::Medium).tabular().color(pal.ink1).align(Align::Right);
            c.text(&temp_s, Rect::new(tr.right() - 72.0, tr.y + 50.0, 56.0, 26.0), &t_st);
            let desc_lbl = wkind.label();
            let city = if !live.weather_city.is_empty() {
                format!("{desc_lbl} · {}", live.weather_city)
            } else {
                desc_lbl.to_string()
            };
            let c_st = TextStyle::new(10.5).color(pal.ink2).align(Align::Right);
            c.text(&city, Rect::new(tr.right() - 168.0, tr.y + 82.0, 152.0, 15.0), &c_st);
        }
        let foot_st = TextStyle::new(10.5).color(pal.ink3);
        if wide {
            let leap = (t.year % 4 == 0 && t.year % 100 != 0) || t.year % 400 == 0;
            let mdays = [31u32, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
            let doy: u32 = mdays.iter().take((t.month as usize).saturating_sub(1)).sum::<u32>() + t.day as u32;
            let wk = ((doy + 6) / 7).max(1);
            c.text(&format!("Sec {:02}", t.second), Rect::new(tr.x + 16.0, tr.bottom() - 26.0, 110.0, 14.0), &foot_st);
            let r_st = TextStyle::new(10.5).color(pal.ink3).align(Align::Right);
            c.text(&format!("Week {wk} · Day {doy}"), Rect::new(tr.right() - 156.0, tr.bottom() - 26.0, 140.0, 14.0), &r_st);
        } else {
            let foot = format!("{temp_s} · {}", if live.weather_city.is_empty() { "Local" } else { &live.weather_city });
            c.text(&foot, Rect::new(tr.x + 16.0, tr.bottom() - 26.0, tr.w - 32.0, 14.0), &foot_st);
        }
    }

    /// Calendar · Monthly Mini Grid (1x1).
    fn draw_date_tile(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look, cal_month: Option<(i32, u8)>) {
        let pal = WidgetPalette::from_look(look);
        let (view_y, view_m) = cal_month.unwrap_or((t.year, t.month));
        let is_cur = (view_y, view_m) == (t.year, t.month);
        let m_idx = (view_m as usize).saturating_sub(1).min(11);
        let head_st = TextStyle::new(10.5).weight(Weight::Bold).color(pal.signal);
        let title = if is_cur {
            MONTHS[m_idx].to_uppercase()
        } else {
            format!("{} {}", &MONTHS[m_idx][..3].to_uppercase(), view_y)
        };
        c.text(&title, Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 60.0, 14.0), &head_st);

        let nav_st = TextStyle::new(11.0).weight(Weight::Bold).color(pal.ink2).align(Align::Center);
        let prev_r = Rect::new(tr.right() - 46.0, tr.y + 11.0, 16.0, 16.0);
        let next_r = Rect::new(tr.right() - 26.0, tr.y + 11.0, 16.0, 16.0);
        c.fill_rrect(prev_r, 5.0, pal.surface_sub);
        c.fill_rrect(next_r, 5.0, pal.surface_sub);
        c.text("‹", Rect::new(prev_r.x, prev_r.y - 1.0, prev_r.w, prev_r.h), &nav_st);
        c.text("›", Rect::new(next_r.x, next_r.y - 1.0, next_r.w, next_r.h), &nav_st);

        let days_in_month = halo_core::datetime::days_in_month(view_y, view_m);
        // Monday-first offset (0=Mon..6=Sun)
        let first_mon0 = (halo_core::datetime::weekday_from_days(halo_core::datetime::days_from_civil(view_y, view_m, 1)) as i32 + 6) % 7;

        let col_w = (tr.w - 24.0) / 7.0;
        let hdrs = ["M", "T", "W", "T", "F", "S", "S"];
        let h_st = TextStyle::new(8.5).weight(Weight::Semibold).color(pal.ink3).align(Align::Center);
        for (i, h) in hdrs.iter().enumerate() {
            c.text(h, Rect::new(tr.x + 12.0 + i as f32 * col_w, tr.y + 34.0, col_w, 12.0), &h_st);
        }

        let d_st = TextStyle::new(9.5).weight(Weight::Medium).tabular().color(pal.ink2).align(Align::Center);
        let today_st = TextStyle::new(9.5).weight(Weight::Bold).tabular().color(Color::white(1.0)).align(Align::Center);
        for day in 1..=days_in_month {
            let cell = first_mon0 + (day as i32 - 1);
            let col = cell % 7;
            let row = cell / 7;
            if row > 5 {
                break;
            }
            let cx = tr.x + 12.0 + col as f32 * col_w;
            let cy = tr.y + 49.0 + row as f32 * 17.5;
            if is_cur && day == t.day {
                c.fill_circle(Point::new(cx + col_w * 0.5, cy + 6.5), 8.0, pal.signal);
                c.text(&day.to_string(), Rect::new(cx, cy, col_w, 13.0), &today_st);
            } else {
                c.text(&day.to_string(), Rect::new(cx, cy, col_w, 13.0), &d_st);
            }
        }
    }

    /// Calendar & Events · Wide 4×2 (left: monthly mini grid with event dots, right: Google Calendar events).
    fn draw_calendar_events_tile(
        c: &mut Canvas<'_>,
        tr: Rect,
        t: &LocalDateTime,
        look: &Look,
        live: &WidgetLiveData,
        cal_month: Option<(i32, u8)>,
    ) {
        let pal = WidgetPalette::from_look(look);
        let left_w = (tr.w * 0.47).floor();
        let (view_y, view_m) = cal_month.unwrap_or((t.year, t.month));
        let is_cur = (view_y, view_m) == (t.year, t.month);

        // Left half: monthly calendar mini grid
        let m_idx = (view_m as usize).saturating_sub(1).min(11);
        let head_st = TextStyle::new(10.0).weight(Weight::Bold).color(pal.signal);
        let title = if is_cur {
            MONTHS[m_idx].to_uppercase()
        } else {
            format!("{} {}", &MONTHS[m_idx][..3].to_uppercase(), view_y)
        };
        c.text(
            &title,
            Rect::new(tr.x + 14.0, tr.y + 12.0, left_w - 58.0, 14.0),
            &head_st,
        );

        let nav_st = TextStyle::new(10.5).weight(Weight::Bold).color(pal.ink2).align(Align::Center);
        let prev_r = Rect::new(tr.x + left_w - 42.0, tr.y + 10.0, 16.0, 15.0);
        let next_r = Rect::new(tr.x + left_w - 22.0, tr.y + 10.0, 16.0, 15.0);
        c.fill_rrect(prev_r, 4.5, pal.surface_sub);
        c.fill_rrect(next_r, 4.5, pal.surface_sub);
        c.text("‹", Rect::new(prev_r.x, prev_r.y - 1.0, prev_r.w, prev_r.h), &nav_st);
        c.text("›", Rect::new(next_r.x, next_r.y - 1.0, next_r.w, next_r.h), &nav_st);

        let days_in_month = halo_core::datetime::days_in_month(view_y, view_m);
        let first_mon0 = (halo_core::datetime::weekday_from_days(halo_core::datetime::days_from_civil(view_y, view_m, 1)) as i32 + 6) % 7;

        let col_w = (left_w - 22.0) / 7.0;
        let hdrs = ["M", "T", "W", "T", "F", "S", "S"];
        let h_st = TextStyle::new(8.0).weight(Weight::Semibold).color(pal.ink3).align(Align::Center);
        for (i, h) in hdrs.iter().enumerate() {
            c.text(h, Rect::new(tr.x + 11.0 + i as f32 * col_w, tr.y + 30.0, col_w, 11.0), &h_st);
        }

        let d_st = TextStyle::new(9.0).weight(Weight::Medium).tabular().color(pal.ink2).align(Align::Center);
        let today_st = TextStyle::new(9.0).weight(Weight::Bold).tabular().color(Color::white(1.0)).align(Align::Center);
        for day in 1..=days_in_month {
            let cell = first_mon0 + (day as i32 - 1);
            let col = cell % 7;
            let row = cell / 7;
            if row > 5 {
                break;
            }
            let cx = tr.x + 11.0 + col as f32 * col_w;
            let cy = tr.y + 44.0 + row as f32 * 17.5;
            let has_ev = is_cur && day < 32 && (live.gcal_event_days & (1u32 << day)) != 0;
            if is_cur && day == t.day {
                c.fill_circle(Point::new(cx + col_w * 0.5, cy + 6.0), 7.5, pal.signal);
                c.text(&day.to_string(), Rect::new(cx, cy, col_w, 12.0), &today_st);
            } else {
                c.text(&day.to_string(), Rect::new(cx, cy, col_w, 12.0), &d_st);
                if has_ev {
                    c.fill_circle(Point::new(cx + col_w * 0.5, cy + 13.5), 1.8, pal.accent);
                }
            }
        }

        // Center divider
        let split_x = tr.x + left_w + 4.0;
        c.line(
            Point::new(split_x, tr.y + 14.0),
            Point::new(split_x, tr.bottom() - 14.0),
            pal.hairline,
            1.0,
        );

        // Right half: upcoming Google Calendar events
        let rx = split_x + 10.0;
        let rw = (tr.right() - rx - 14.0).max(40.0);
        let rhead_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("EVENTS", Rect::new(rx, tr.y + 12.0, rw, 13.0), &rhead_st);

        if !live.gcal_connected {
            let title_st = TextStyle::new(11.0).weight(Weight::Semibold).color(pal.ink1);
            let sub_st = TextStyle::new(9.5).color(pal.ink3);
            c.text("Google Calendar", Rect::new(rx, tr.y + 42.0, rw, 15.0), &title_st);
            c.text(
                if live.gcal_connecting { "Waiting for browser…" } else { "Connect Gmail to sync" },
                Rect::new(rx, tr.y + 60.0, rw, 14.0),
                &sub_st,
            );
            let btn = Rect::new(rx, tr.bottom() - 40.0, rw.min(126.0), 26.0);
            c.fill_rrect(btn, 7.0, pal.accent);
            let btn_st = TextStyle::new(10.0)
                .weight(Weight::Semibold)
                .color(pal.btn_fg)
                .align(Align::Center);
            c.text(
                if live.gcal_connecting { "Connecting…" } else { "Connect Google" },
                Rect::new(btn.x, btn.y + 6.0, btn.w, 14.0),
                &btn_st,
            );
            return;
        }

        if live.gcal_events.is_empty() {
            let empty_st = TextStyle::new(10.5).weight(Weight::Medium).color(pal.ink2);
            let sub_st = TextStyle::new(9.5).color(pal.ink3);
            if live.gcal_loading {
                c.text("Syncing calendar…", Rect::new(rx, tr.y + 56.0, rw, 15.0), &sub_st);
            } else {
                c.text("No upcoming events", Rect::new(rx, tr.y + 54.0, rw, 15.0), &empty_st);
                c.text("Schedule is clear", Rect::new(rx, tr.y + 72.0, rw, 14.0), &sub_st);
            }
            return;
        }

        let title_st = TextStyle::new(10.5).weight(Weight::Semibold).color(pal.ink1);
        let meta_st = TextStyle::new(9.0).tabular().color(pal.ink3);
        let live_st = TextStyle::new(9.0).weight(Weight::Semibold).tabular().color(pal.ok);

        for (i, ev) in live.gcal_events.iter().take(3).enumerate() {
            let ry = tr.y + 32.0 + i as f32 * 39.0;
            let card = Rect::new(rx, ry, rw, 34.0);
            c.fill_rrect(card, 7.0, pal.surface_sub);
            let bar = Rect::new(card.x + 4.0, card.y + 6.0, 2.5, card.h - 12.0);
            c.fill_rrect(bar, 1.25, if ev.live { pal.ok } else { pal.accent });
            let tx = card.x + 11.0;
            let tw = (card.w - 16.0).max(16.0);
            c.text(&ev.summary, Rect::new(tx, card.y + 4.0, tw, 14.0), &title_st);
            c.text(
                &ev.time_label,
                Rect::new(tx, card.y + 18.0, tw, 12.0),
                if ev.live { &live_st } else { &meta_st },
            );
        }
    }

    /// World Clock · Airport-Code Monochrome (KUL / TYO / LON).
    fn draw_world_clock_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, t: &LocalDateTime) {
        let pal = WidgetPalette::from_look(look);
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("WORLD CLOCK", Rect::new(tr.x + 16.0, tr.y + 14.0, tr.w - 32.0, 13.0), &head_st);

        let zones: [(&str, i32, &str); 3] = [("KUL", 0, "Local"), ("TYO", 1, "+1 hr"), ("LON", -8, "-8 hrs")];
        let wide = tr.w > WIDGET_TILE + 20.0;
        let count = if wide { 3 } else { 2 };
        let col_w = (tr.w - 32.0) / count as f32;
        let code_st = TextStyle::new(10.5).weight(Weight::Bold).color(pal.ink2);
        let time_st = TextStyle::new(if wide { 20.0 } else { 16.5 }).weight(Weight::Semibold).tabular().color(pal.ink1);
        let sub_st = TextStyle::new(9.5).color(pal.ink3);

        for (i, (code, off, lbl)) in zones.iter().take(count).enumerate() {
            let x = tr.x + 16.0 + i as f32 * col_w;
            if i > 0 {
                c.line(Point::new(x - 6.0, tr.y + 44.0), Point::new(x - 6.0, tr.y + 114.0), pal.hairline, 1.0);
            }
            let h = ((t.hour as i32 + off) % 24 + 24) % 24;
            let day_tag = if (6..19).contains(&h) { "Day" } else { "Night" };
            c.text(code, Rect::new(x, tr.y + 42.0, col_w - 8.0, 14.0), &code_st);
            c.text(&format!("{h:02}:{:02}", t.minute), Rect::new(x, tr.y + 62.0, col_w - 8.0, 26.0), &time_st);
            c.text(&format!("{lbl} · {day_tag}"), Rect::new(x, tr.y + 92.0, col_w - 8.0, 14.0), &sub_st);
        }
        let foot_st = TextStyle::new(9.5).color(pal.ink3);
        c.text("Synced to system clock", Rect::new(tr.x + 16.0, tr.bottom() - 24.0, tr.w - 32.0, 13.0), &foot_st);
    }

    /// Daylight · Minimal Horizon Curve (1x1).
    fn draw_daylight_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, t: &LocalDateTime) {
        let pal = WidgetPalette::from_look(look);
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("DAYLIGHT", Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 13.0), &head_st);

        // Horizon baseline
        let hy = tr.y + 96.0;
        let x0 = tr.x + 16.0;
        let x1 = tr.right() - 16.0;
        c.line(Point::new(x0, hy), Point::new(x1, hy), pal.hairline, 1.2);

        // Smooth parabolic sun arc from 07:00 to 19:00
        let mins = t.hour as f32 * 60.0 + t.minute as f32;
        let frac = ((mins - 420.0) / 720.0).clamp(0.0, 1.0);
        let steps = 24usize;
        let mut prev_pt = Point::new(x0, hy);
        for s in 1..=steps {
            let u = s as f32 / steps as f32;
            let px = x0 + (x1 - x0) * u;
            let py = hy - 44.0 * (4.0 * u * (1.0 - u));
            let pt = Point::new(px, py);
            let col = if u <= frac { pal.amber } else { pal.ink3 };
            let w = if u <= frac { 2.2 } else { 1.4 };
            c.line(prev_pt, pt, col, w);
            prev_pt = pt;
        }
        let sx = x0 + (x1 - x0) * frac;
        let sy = hy - 44.0 * (4.0 * frac * (1.0 - frac));
        c.fill_circle(Point::new(sx, sy), 4.5, pal.amber);

        let st_l = TextStyle::new(10.0).weight(Weight::Medium).tabular().color(pal.ink2);
        let st_r = TextStyle::new(10.0).weight(Weight::Medium).tabular().color(pal.ink2).align(Align::Right);
        c.text("07:03", Rect::new(x0, tr.bottom() - 28.0, 54.0, 14.0), &st_l);
        c.text("19:01", Rect::new(x1 - 54.0, tr.bottom() - 28.0, 54.0, 14.0), &st_r);
    }

    fn draw_hw_strip_tile(c: &mut Canvas<'_>, tr: Rect, live: &WidgetLiveData, cpu: f32, mem: f32, disk: f32) {
        let cyan = Color::hex(0x4CC2FF);
        c.text("HARDWARE", Rect::new(tr.x + 12.0, tr.y + 12.0, tr.w - 24.0, 14.0), &TextStyle::new(10.0).weight(Weight::Bold).color(cyan));
        let fps_s = live.fps.map(|f| format!("{f}")).unwrap_or_else(|| "—".into());
        let rows: [(&str, String, Option<f32>, Color); 4] = [
            ("FPS", fps_s, None, cyan),
            ("CPU", format!("{:.0}%", (cpu * 100.0).clamp(0.0, 100.0)), Some(cpu.clamp(0.0, 1.0)), cyan),
            ("RAM", format!("{:.0}%", (mem * 100.0).clamp(0.0, 100.0)), Some(mem.clamp(0.0, 1.0)), ORANGE),
            ("DISK", format!("{:.0}%", (disk * 100.0).clamp(0.0, 100.0)), Some(disk.clamp(0.0, 1.0)), RED),
        ];
        let mut y = tr.y + 30.0;
        for (lbl, val, frac, col) in rows {
            let box_r = Rect::new(tr.x + 10.0, y, tr.w - 20.0, 28.0);
            c.fill_rrect(box_r, 8.0, Color::rgba(1.0, 1.0, 1.0, 0.06));
            c.text(lbl, Rect::new(box_r.x + 8.0, box_r.y + 5.0, 44.0, 14.0), &TextStyle::new(10.0).weight(Weight::Bold).color(Color::white(0.55)));
            c.text(&val, Rect::new(box_r.x + 48.0, box_r.y + 4.0, box_r.w - 56.0, 16.0), &TextStyle::new(12.5).weight(Weight::Bold).tabular().color(Color::white(0.96)).align(Align::Right));
            if let Some(f) = frac {
                let bar = Rect::new(box_r.x + 8.0, box_r.bottom() - 5.0, box_r.w - 16.0, 2.5);
                c.fill_rrect(bar, 1.25, Color::white(0.14));
                if f > 0.01 {
                    c.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * f).max(3.0), bar.h), 1.25, col);
                }
            }
            y += 31.0;
        }
    }

    fn battery_level_color(dev: &BatteryDevice, pal: &WidgetPalette) -> Color {
        if dev.charging {
            pal.ok
        } else if dev.percent <= 20 && !dev.plugged {
            pal.signal
        } else if dev.percent <= 35 && !dev.plugged {
            pal.amber
        } else {
            pal.ok
        }
    }

    /// Minimal vector glyph for a battery device inside a ring or row badge.
    fn draw_battery_device_icon(c: &mut Canvas<'_>, center: Point, size: f32, kind: BatteryDeviceKind, charging: bool, col: Color) {
        if charging {
            let g_st = TextStyle::new(size * 1.15).weight(Weight::Bold).color(col).align(Align::Center);
            c.text("⚡", Rect::new(center.x - size, center.y - size * 0.68, size * 2.0, size * 1.4), &g_st);
            return;
        }
        let s = size * 0.5;
        let sw = (size * 0.12).clamp(1.2, 2.0);
        match kind {
            BatteryDeviceKind::Pc => {
                // Clean laptop silhouette: screen + thin base
                c.stroke_rrect(Rect::new(center.x - s * 0.85, center.y - s * 0.65, s * 1.7, s * 1.05), 1.8, col, sw);
                c.line(
                    Point::new(center.x - s * 1.08, center.y + s * 0.62),
                    Point::new(center.x + s * 1.08, center.y + s * 0.62),
                    col,
                    sw * 1.15,
                );
            }
            BatteryDeviceKind::Audio => {
                // Compact Bluetooth speaker / audio cabinet with woofer circle + tweeter dot
                c.stroke_rrect(Rect::new(center.x - s * 0.62, center.y - s * 0.88, s * 1.24, s * 1.76), 2.4, col, sw);
                c.fill_circle(Point::new(center.x, center.y - s * 0.42), (s * 0.16).max(1.2), col);
                c.stroke_circle(Point::new(center.x, center.y + s * 0.24), (s * 0.34).max(2.0), col, sw);
            }
            BatteryDeviceKind::Mouse => {
                c.stroke_rrect(Rect::new(center.x - s * 0.55, center.y - s * 0.82, s * 1.1, s * 1.64), s * 0.55, col, sw);
                c.line(Point::new(center.x, center.y - s * 0.46), Point::new(center.x, center.y - s * 0.12), col, sw);
            }
            BatteryDeviceKind::Keyboard => {
                c.stroke_rrect(Rect::new(center.x - s * 0.95, center.y - s * 0.52, s * 1.9, s * 1.04), 2.0, col, sw);
                c.line(Point::new(center.x - s * 0.55, center.y + s * 0.16), Point::new(center.x + s * 0.55, center.y + s * 0.16), col, sw);
            }
            BatteryDeviceKind::Gamepad => {
                c.stroke_rrect(Rect::new(center.x - s * 0.92, center.y - s * 0.48, s * 1.84, s * 0.96), s * 0.48, col, sw);
                c.fill_circle(Point::new(center.x - s * 0.4, center.y), (s * 0.16).max(1.2), col);
                c.fill_circle(Point::new(center.x + s * 0.4, center.y), (s * 0.16).max(1.2), col);
            }
            BatteryDeviceKind::Bluetooth => {
                // Crisp Bluetooth rune
                c.line(Point::new(center.x, center.y - s * 0.85), Point::new(center.x, center.y + s * 0.85), col, sw);
                c.line(Point::new(center.x, center.y - s * 0.85), Point::new(center.x + s * 0.52, center.y - s * 0.32), col, sw);
                c.line(Point::new(center.x + s * 0.52, center.y - s * 0.32), Point::new(center.x - s * 0.45, center.y + s * 0.42), col, sw);
                c.line(Point::new(center.x, center.y + s * 0.85), Point::new(center.x + s * 0.52, center.y + s * 0.32), col, sw);
                c.line(Point::new(center.x + s * 0.52, center.y + s * 0.32), Point::new(center.x - s * 0.45, center.y - s * 0.42), col, sw);
            }
        }
    }

    fn draw_battery_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let pal = WidgetPalette::from_look(look);
        let devices = collect_batteries(live);

        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        if devices.is_empty() {
            // Desktop PC with no internal battery and no Bluetooth battery devices connected.
            c.text("POWER", Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 13.0), &head_st);
            let center = Point::new(tr.x + tr.w * 0.5, tr.y + 74.0);
            c.ring(center, 34.0, 6.0, 1.0, pal.surface_sub, pal.ok);
            Self::draw_battery_device_icon(c, center, 15.0, BatteryDeviceKind::Pc, true, pal.ok);
            let pct_st = TextStyle::new(16.0).weight(Weight::Semibold).color(pal.ink1);
            c.text("AC", Rect::new(tr.x + 14.0, tr.bottom() - 32.0, 44.0, 20.0), &pct_st);
            let state_st = TextStyle::new(10.0).weight(Weight::Medium).color(pal.ink2).align(Align::Right);
            c.text("Plugged", Rect::new(tr.right() - 82.0, tr.bottom() - 27.0, 68.0, 14.0), &state_st);
            return;
        }

        if devices.len() == 1 {
            let dev = &devices[0];
            let title = if dev.kind == BatteryDeviceKind::Pc {
                "BATTERY".to_string()
            } else {
                dev.name.to_uppercase()
            };
            c.text(&title, Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 13.0), &head_st);

            let center = Point::new(tr.x + tr.w * 0.5, tr.y + 74.0);
            let col = Self::battery_level_color(dev, &pal);
            c.ring(center, 34.0, 6.0, dev.percent as f32 / 100.0, pal.surface_sub, col);
            Self::draw_battery_device_icon(c, center, 15.0, dev.kind, dev.charging, col);

            let pct_str = format!("{}%", dev.percent);
            let pct_st = TextStyle::new(20.0).weight(Weight::Semibold).tabular().color(pal.ink1);
            c.text(&pct_str, Rect::new(tr.x + 14.0, tr.bottom() - 34.0, 66.0, 22.0), &pct_st);

            let state = if dev.charging {
                "Charging"
            } else if dev.plugged {
                "Plugged"
            } else if dev.kind == BatteryDeviceKind::Pc {
                "Battery"
            } else {
                "Bluetooth"
            };
            let state_st = TextStyle::new(10.5).weight(Weight::Medium).color(pal.ink2).align(Align::Right);
            c.text(state, Rect::new(tr.right() - 78.0, tr.bottom() - 28.0, 64.0, 14.0), &state_st);
            return;
        }

        // 2 or more battery devices in 1 compact 2×2 widget.
        c.text("BATTERIES", Rect::new(tr.x + 14.0, tr.y + 12.0, tr.w - 46.0, 13.0), &head_st);
        let cnt_st = TextStyle::new(9.5).weight(Weight::Semibold).tabular().color(pal.ink2).align(Align::Right);
        c.text(&format!("{}", devices.len()), Rect::new(tr.right() - 36.0, tr.y + 12.0, 22.0, 13.0), &cnt_st);

        let max_rows = if devices.len() > 4 { 3 } else { devices.len() };
        let body_top = tr.y + 30.0;
        let body_h = (tr.bottom() - 12.0 - body_top) - if devices.len() > 4 { 14.0 } else { 0.0 };
        let row_h = (body_h / max_rows as f32).min(46.0);
        let bar_h = if max_rows <= 2 { 5.0 } else { 4.0 };
        let name_fs = if max_rows <= 2 { 10.5 } else { 9.5 };
        let pct_fs = if max_rows <= 2 { 11.0 } else { 9.5 };

        for (i, dev) in devices.iter().take(max_rows).enumerate() {
            let y = body_top + i as f32 * row_h;
            let col = Self::battery_level_color(dev, &pal);
            let icon_center = Point::new(tr.x + 20.0, y + row_h * 0.36);
            Self::draw_battery_device_icon(c, icon_center, if max_rows <= 2 { 10.5 } else { 9.0 }, dev.kind, dev.charging, col);

            let name_st = TextStyle::new(name_fs).weight(Weight::Medium).color(pal.ink1);
            c.text(
                &dev.name,
                Rect::new(tr.x + 30.0, y + (row_h * 0.36) - (name_fs * 0.62), tr.w - 76.0, name_fs + 3.0),
                &name_st,
            );

            let pct_st = TextStyle::new(pct_fs).weight(Weight::Semibold).tabular().color(pal.ink1).align(Align::Right);
            c.text(
                &format!("{}%", dev.percent),
                Rect::new(tr.right() - 48.0, y + (row_h * 0.36) - (pct_fs * 0.62), 34.0, pct_fs + 3.0),
                &pct_st,
            );

            let bar_y = y + row_h - bar_h - if max_rows <= 2 { 8.0 } else { 5.0 };
            let bar_w = tr.w - 28.0;
            c.fill_rrect(Rect::new(tr.x + 14.0, bar_y, bar_w, bar_h), bar_h * 0.5, pal.surface_sub);
            let fill_w = (bar_w * (dev.percent as f32 / 100.0)).max(bar_h);
            c.fill_rrect(Rect::new(tr.x + 14.0, bar_y, fill_w.min(bar_w), bar_h), bar_h * 0.5, col);
        }

        if devices.len() > 4 {
            let more_st = TextStyle::new(9.0).weight(Weight::Medium).color(pal.ink3).align(Align::Center);
            c.text(
                &format!("+{} more devices", devices.len() - 3),
                Rect::new(tr.x + 14.0, tr.bottom() - 22.0, tr.w - 28.0, 12.0),
                &more_st,
            );
        }
    }

    fn draw_battery_wide_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let pal = WidgetPalette::from_look(look);
        let devices = collect_batteries(live);

        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        let title = if devices.len() <= 1 { "BATTERY" } else { "BATTERIES" };
        c.text(title, Rect::new(tr.x + 16.0, tr.y + 13.0, 120.0, 13.0), &head_st);
        let cnt_label = match devices.len() {
            0 => "AC Power".to_string(),
            1 => "1 device".to_string(),
            n => format!("{n} devices"),
        };
        let cnt_st = TextStyle::new(9.5).weight(Weight::Medium).color(pal.ink2).align(Align::Right);
        c.text(&cnt_label, Rect::new(tr.right() - 96.0, tr.y + 13.0, 80.0, 13.0), &cnt_st);

        if devices.is_empty() {
            let center = Point::new(tr.x + 62.0, tr.y + 84.0);
            c.ring(center, 36.0, 6.5, 1.0, pal.surface_sub, pal.ok);
            Self::draw_battery_device_icon(c, center, 16.0, BatteryDeviceKind::Pc, true, pal.ok);
            c.text("AC Power", Rect::new(tr.x + 116.0, tr.y + 56.0, tr.w - 132.0, 22.0), &TextStyle::new(18.0).weight(Weight::Semibold).color(pal.ink1));
            c.text("Plugged in · No battery detected", Rect::new(tr.x + 116.0, tr.y + 84.0, tr.w - 132.0, 16.0), &TextStyle::new(11.0).color(pal.ink2));
            return;
        }

        if devices.len() == 1 {
            let dev = &devices[0];
            let col = Self::battery_level_color(dev, &pal);
            let center = Point::new(tr.x + 64.0, tr.y + 84.0);
            c.ring(center, 36.0, 6.5, dev.percent as f32 / 100.0, pal.surface_sub, col);
            Self::draw_battery_device_icon(c, center, 16.0, dev.kind, dev.charging, col);

            let x = tr.x + 118.0;
            let w = tr.w - 134.0;
            c.text(&format!("{}%", dev.percent), Rect::new(x, tr.y + 44.0, w, 30.0), &TextStyle::new(26.0).weight(Weight::Semibold).tabular().color(pal.ink1));
            c.text(&dev.name, Rect::new(x, tr.y + 78.0, w, 16.0), &TextStyle::new(12.5).weight(Weight::Medium).color(pal.ink1));
            let state = if dev.charging {
                "Charging"
            } else if dev.plugged {
                "Plugged in"
            } else if dev.kind == BatteryDeviceKind::Pc {
                "On Battery"
            } else {
                "Bluetooth connected"
            };
            c.text(state, Rect::new(x, tr.y + 98.0, w, 14.0), &TextStyle::new(10.5).color(pal.ink2));
            return;
        }

        if devices.len() <= 4 {
            // Side-by-side circular rings (2, 3, or 4 devices) with vector icon, %, and name.
            let n = devices.len();
            let inner_w = tr.w - 24.0;
            let cell_w = inner_w / n as f32;
            let radius = match n {
                2 => 30.0,
                3 => 26.0,
                _ => 22.0,
            };
            let stroke = if n <= 3 { 5.2 } else { 4.5 };
            let ring_y = tr.y + 66.0;

            for (i, dev) in devices.iter().enumerate() {
                let cx = tr.x + 12.0 + cell_w * (i as f32 + 0.5);
                let col = Self::battery_level_color(dev, &pal);
                c.ring(Point::new(cx, ring_y), radius, stroke, dev.percent as f32 / 100.0, pal.surface_sub, col);
                Self::draw_battery_device_icon(c, Point::new(cx, ring_y), radius * 0.46, dev.kind, dev.charging, col);

                let pct_st = TextStyle::new(if n <= 3 { 13.0 } else { 11.5 })
                    .weight(Weight::Semibold)
                    .tabular()
                    .color(pal.ink1)
                    .align(Align::Center);
                c.text(&format!("{}%", dev.percent), Rect::new(cx - cell_w * 0.48, ring_y + radius + 6.0, cell_w * 0.96, 16.0), &pct_st);

                let name_st = TextStyle::new(9.5).weight(Weight::Medium).color(pal.ink2).align(Align::Center);
                c.text(&dev.name, Rect::new(cx - cell_w * 0.46, ring_y + radius + 23.0, cell_w * 0.92, 13.0), &name_st);
            }
            return;
        }

        // 5+ devices: 2-column compact bar list (up to 6 devices).
        let col_gap = 14.0;
        let col_w = (tr.w - 32.0 - col_gap) * 0.5;
        let row_h = 33.0;
        let top = tr.y + 34.0;
        for (i, dev) in devices.iter().take(6).enumerate() {
            let col_idx = i % 2;
            let row_idx = i / 2;
            let x = tr.x + 16.0 + col_idx as f32 * (col_w + col_gap);
            let y = top + row_idx as f32 * row_h;
            let col = Self::battery_level_color(dev, &pal);

            Self::draw_battery_device_icon(c, Point::new(x + 6.0, y + 8.0), 9.0, dev.kind, dev.charging, col);
            c.text(&dev.name, Rect::new(x + 16.0, y + 1.0, col_w - 50.0, 14.0), &TextStyle::new(10.0).weight(Weight::Medium).color(pal.ink1));
            c.text(&format!("{}%", dev.percent), Rect::new(x + col_w - 34.0, y + 1.0, 34.0, 14.0), &TextStyle::new(10.0).weight(Weight::Semibold).tabular().color(pal.ink1).align(Align::Right));

            c.fill_rrect(Rect::new(x, y + 19.0, col_w, 4.0), 2.0, pal.surface_sub);
            let fill_w = (col_w * (dev.percent as f32 / 100.0)).max(4.0);
            c.fill_rrect(Rect::new(x, y + 19.0, fill_w.min(col_w), 4.0), 2.0, col);
        }
    }

    fn draw_system_tile_stats(
        c: &mut Canvas<'_>,
        tr: Rect,
        look: &Look,
        live: &WidgetLiveData,
        cpu: f32,
        mem: f32,
        disk: f32,
        mem_used_gb: f32,
        disk_free_gb: u64,
    ) {
        let pal = WidgetPalette::from_look(look);
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("SYSTEM MONITOR", Rect::new(tr.x + 16.0, tr.y + 14.0, 130.0, 13.0), &head_st);
        if let Some(fps) = live.fps {
            let fps_st = TextStyle::new(10.0).weight(Weight::Medium).tabular().color(pal.ink2).align(Align::Right);
            c.text(&format!("{fps} FPS"), Rect::new(tr.right() - 96.0, tr.y + 14.0, 80.0, 13.0), &fps_st);
        }

        let rows: [(&str, f32, String, f32); 3] = [
            ("CPU", cpu.clamp(0.0, 1.0), format!("{}%", (cpu * 100.0).round() as u8), 1.0),
            (
                "RAM",
                mem.clamp(0.0, 1.0),
                if mem_used_gb > 0.1 {
                    format!("{mem_used_gb:.1}G")
                } else {
                    format!("{}%", (mem * 100.0).round() as u8)
                },
                1.0,
            ),
            (
                "SSD",
                disk.clamp(0.0, 1.0),
                if disk_free_gb > 0 {
                    format!("{disk_free_gb}G")
                } else {
                    format!("{}%", (disk * 100.0).round() as u8)
                },
                0.55,
            ),
        ];

        let pad = 16.0;
        let lbl_w = 34.0;
        let val_w = 42.0;
        let bar_x = tr.x + pad + lbl_w;
        let bar_w = (tr.w - pad * 2.0 - lbl_w - val_w - 8.0).max(36.0);
        let lbl_st = TextStyle::new(11.0).weight(Weight::Medium).color(pal.ink2);
        let val_st = TextStyle::new(11.0).weight(Weight::Medium).tabular().color(pal.ink1).align(Align::Right);

        for (i, (lbl, frac, val, alpha)) in rows.into_iter().enumerate() {
            let y = tr.y + 44.0 + i as f32 * 36.0;
            c.text(lbl, Rect::new(tr.x + pad, y, lbl_w, 16.0), &lbl_st);
            let bar = Rect::new(bar_x, y + 5.0, bar_w, 5.0);
            c.fill_rrect(bar, 2.5, pal.surface_sub);
            let fill_w = (bar.w * frac).max(5.0);
            c.fill_rrect(Rect::new(bar.x, bar.y, fill_w, bar.h), 2.5, pal.ink1.with_alpha(alpha));
            c.text(&val, Rect::new(tr.right() - pad - val_w, y, val_w, 16.0), &val_st);
        }
    }

    /// Optimize A (2x1) & Optimize B (1x1) — 1-Click Device Boost following Halo's active theme.
    fn draw_optimize_tile(
        c: &mut Canvas<'_>,
        tr: Rect,
        look: &Look,
        mem: f32,
        opt_state: OptimizeState,
        compact: bool,
    ) {
        let pal = WidgetPalette::from_look(look);
        let wide = !compact && tr.w > WIDGET_TILE + 20.0;
        let pct = (mem.clamp(0.0, 1.0) * 100.0).round() as u8;
        let (ring_col, status_title, status_sub, btn_lbl, ring_frac) = match opt_state {
            OptimizeState::Idle => (
                if pct >= 70 { pal.amber } else { pal.ok },
                format!("RAM at {pct}%"),
                "Trim RAM · Clear Temp".to_string(),
                if wide { "Optimize" } else { "1-Click Boost" },
                mem.clamp(0.05, 1.0),
            ),
            OptimizeState::Cleaning { started } => {
                let p = (started.elapsed().as_secs_f32() / 0.9).clamp(0.0, 1.0);
                let sweep = (mem * (1.0 - 0.35 * p)).clamp(0.12, 1.0);
                (pal.accent, "Optimizing…".to_string(), "Trimming working sets".to_string(), "Cleaning…", sweep)
            }
            OptimizeState::Done { freed_mb, .. } => {
                let freed = if freed_mb >= 1024 {
                    format!("{:.1} GB", freed_mb as f32 / 1024.0)
                } else if freed_mb > 0 {
                    format!("{freed_mb} MB")
                } else {
                    "Optimal".to_string()
                };
                (
                    pal.ok,
                    format!("Freed {freed}"),
                    "RAM & temp cache cleared".to_string(),
                    "Optimal ✓",
                    mem.clamp(0.05, 1.0),
                )
            }
        };

        if wide {
            let center = Point::new(tr.x + 56.0, tr.y + tr.h * 0.5);
            c.ring(center, 34.0, 6.0, ring_frac, pal.surface_sub, ring_col);
            let pct_st = TextStyle::new(16.0).weight(Weight::Bold).tabular().color(pal.ink1).align(Align::Center);
            c.text(&format!("{pct}%"), Rect::new(center.x - 28.0, center.y - 10.0, 56.0, 20.0), &pct_st);

            let tx = tr.x + 106.0;
            let tw = tr.w - 210.0;
            let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
            c.text("DEVICE OPTIMIZER", Rect::new(tx, tr.y + 44.0, tw, 13.0), &head_st);
            let t_st = TextStyle::new(15.0).weight(Weight::Semibold).color(pal.ink1);
            c.text(&status_title, Rect::new(tx, tr.y + 62.0, tw, 20.0), &t_st);
            let s_st = TextStyle::new(11.0).color(pal.ink2);
            c.text(&status_sub, Rect::new(tx, tr.y + 85.0, tw, 16.0), &s_st);

            let btn = Rect::new(tr.right() - 100.0, tr.y + tr.h * 0.5 - 16.0, 84.0, 32.0);
            c.fill_rrect(btn, 16.0, pal.accent);
            let bst = TextStyle::new(11.5).weight(Weight::Semibold).color(pal.btn_fg).align(Align::Center);
            c.text(btn_lbl, Rect::new(btn.x, btn.y + 8.0, btn.w, 16.0), &bst);
        } else {
            let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
            c.text("OPTIMIZE", Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 13.0), &head_st);

            let pct_st = TextStyle::new(32.0).weight(Weight::Semibold).tabular().color(pal.ink1);
            c.text(&format!("{pct}%"), Rect::new(tr.x + 14.0, tr.y + 48.0, 90.0, 38.0), &pct_st);
            let sub_st = TextStyle::new(10.5).color(pal.ink2);
            c.text(
                match opt_state {
                    OptimizeState::Done { .. } => &status_title,
                    _ => "RAM load",
                },
                Rect::new(tr.x + 14.0, tr.y + 88.0, tr.w - 28.0, 14.0),
                &sub_st,
            );

            let btn = Rect::new(tr.x + 14.0, tr.bottom() - 42.0, tr.w - 28.0, 28.0);
            c.fill_rrect(btn, 14.0, pal.accent);
            let bst = TextStyle::new(11.0).weight(Weight::Semibold).color(pal.btn_fg).align(Align::Center);
            c.text(btn_lbl, Rect::new(btn.x, btn.y + 6.0, btn.w, 16.0), &bst);
        }
    }

    /// Network · Swiss Telemetry Grid (1x1) — tracks the active internet-routed adapter (Wi-Fi / LAN).
    fn draw_network_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, net: &NetTelemetry) {
        let pal = WidgetPalette::from_look(look);
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("NETWORK", Rect::new(tr.x + 14.0, tr.y + 14.0, 74.0, 13.0), &head_st);

        // Active connection badge on top-right (status dot + Wi-Fi / LAN / Offline)
        let kind_txt = if net.kind.is_empty() { "Offline" } else { net.kind.as_str() };
        let dot_col = if net.online { pal.ok } else { pal.ink3 };
        let badge_st = TextStyle::new(9.5).weight(Weight::Semibold).color(if net.online { pal.ink2 } else { pal.ink3 }).align(Align::Right);
        c.text(kind_txt, Rect::new(tr.x + 86.0, tr.y + 14.0, tr.w - 100.0, 13.0), &badge_st);
        let dot_x = tr.right() - 14.0 - (kind_txt.len() as f32 * 5.6 + 8.0).min(tr.w - 102.0);
        c.fill_circle(Point::new(dot_x, tr.y + 20.0), 3.0, dot_col);

        let fmt_rate = |kbps: f32| -> String {
            if kbps >= 1024.0 {
                format!("{:.1} MB/s", kbps / 1024.0)
            } else if kbps >= 1.0 {
                format!("{:.0} KB/s", kbps)
            } else if kbps > 0.05 {
                format!("{:.1} KB/s", kbps)
            } else {
                "0 KB/s".to_string()
            }
        };

        let lbl_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        let dn_st = TextStyle::new(19.0).weight(Weight::Semibold).tabular().color(if net.online { pal.ink1 } else { pal.ink3 });
        let up_st = TextStyle::new(15.5).weight(Weight::Medium).tabular().color(if net.online { pal.ink2 } else { pal.ink3 });

        c.text("DOWN", Rect::new(tr.x + 14.0, tr.y + 38.0, tr.w - 28.0, 12.0), &lbl_st);
        c.text(&fmt_rate(net.down_kbps), Rect::new(tr.x + 14.0, tr.y + 52.0, tr.w - 28.0, 24.0), &dn_st);

        c.text("UP", Rect::new(tr.x + 14.0, tr.y + 84.0, tr.w - 28.0, 12.0), &lbl_st);
        c.text(&fmt_rate(net.up_kbps), Rect::new(tr.x + 14.0, tr.y + 98.0, tr.w - 28.0, 20.0), &up_st);

        let foot = if net.detail.is_empty() { "No internet" } else { net.detail.as_str() };
        let foot_st = TextStyle::new(10.0).color(pal.ink3);
        c.text(foot, Rect::new(tr.x + 14.0, tr.bottom() - 24.0, tr.w - 28.0, 13.0), &foot_st);
    }

    fn draw_fps_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData, cpu: f32, mem: f32) {
        let accent = look.accent.unwrap_or(GREEN);
        let head_st = TextStyle::new(10.0).weight(Weight::Bold).color(accent);
        c.text("FPS & GAME", Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 14.0), &head_st);

        let (fps_txt, fps_col) = match live.fps {
            Some(f) if f >= 60 => (format!("{f}"), GREEN),
            Some(f) if f >= 30 => (format!("{f}"), YELLOW),
            Some(f) => (format!("{f}"), RED),
            None => ("—".to_string(), look.ink.with_alpha(0.55)),
        };
        let big_st = TextStyle::new(40.0).weight(Weight::Bold).color(fps_col);
        c.text(&fps_txt, Rect::new(tr.x + 14.0, tr.y + 34.0, tr.w - 58.0, 44.0), &big_st);
        let unit_st = TextStyle::new(11.0).weight(Weight::Semibold).color(look.ink.with_alpha(0.60));
        c.text("FPS", Rect::new(tr.x + 104.0, tr.y + 56.0, 44.0, 16.0), &unit_st);

        let game = if live.game_name.is_empty() { "Desktop / Idle" } else { &live.game_name };
        let g_st = TextStyle::new(11.0).weight(Weight::Medium).color(look.ink.with_alpha(0.82));
        c.text(game, Rect::new(tr.x + 14.0, tr.y + 84.0, tr.w - 28.0, 16.0), &g_st);

        let pill_bg = if look.light { Color::black(0.06) } else { Color::white(0.08) };
        let p_w = (tr.w - 34.0) * 0.5;
        let lbl_st = TextStyle::new(9.5).weight(Weight::Bold).color(look.ink.with_alpha(0.56));
        let val_st = TextStyle::new(12.0).weight(Weight::Bold).color(look.ink);
        for (i, (k, v)) in [
            ("CPU", format!("{}%", (cpu * 100.0).round() as u8)),
            ("RAM", format!("{}%", (mem * 100.0).round() as u8)),
        ]
        .into_iter()
        .enumerate()
        {
            let pr = Rect::new(tr.x + 14.0 + i as f32 * (p_w + 6.0), tr.y + 110.0, p_w, 38.0);
            c.fill_rrect(pr, 10.0, pill_bg);
            c.text(k, Rect::new(pr.x + 8.0, pr.y + 5.0, pr.w - 12.0, 12.0), &lbl_st);
            c.text(&v, Rect::new(pr.x + 8.0, pr.y + 18.0, pr.w - 12.0, 16.0), &val_st);
        }
    }

    fn fmt_mmss(secs: u32) -> String {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }

    fn draw_music_scrubber(
        c: &mut Canvas<'_>,
        r: Rect,
        frac: f32,
        elapsed_secs: u32,
        duration_secs: u32,
        pal: &WidgetPalette,
    ) {
        let f = frac.clamp(0.0, 1.0);
        let (el_txt, rem_txt) = if duration_secs > 0 {
            let rem = duration_secs.saturating_sub(elapsed_secs);
            (Self::fmt_mmss(elapsed_secs), format!("-{}", Self::fmt_mmss(rem)))
        } else {
            let est_tot = 240u32;
            let est_el = (f * est_tot as f32).round() as u32;
            (Self::fmt_mmss(est_el), format!("-{}", Self::fmt_mmss(est_tot.saturating_sub(est_el))))
        };
        let t_st = TextStyle::new(9.5).weight(Weight::Medium).color(pal.ink2);
        let t_st_r = TextStyle::new(9.5).weight(Weight::Medium).color(pal.ink2).align(Align::Right);
        let lbl_w = 34.0;
        c.text(&el_txt, Rect::new(r.x, r.y - 4.0, lbl_w, 12.0), &t_st);
        c.text(&rem_txt, Rect::new(r.right() - lbl_w - 4.0, r.y - 4.0, lbl_w + 4.0, 12.0), &t_st_r);

        let tx = r.x + lbl_w + 6.0;
        let tw = (r.w - (lbl_w + 6.0) * 2.0 - 4.0).max(24.0);
        let ty = r.y;
        let track = Rect::new(tx, ty, tw, 4.0);
        c.fill_rrect(track, 2.0, pal.surface_sub);
        let fill_w = (tw * f).max(4.0);
        c.fill_rrect(Rect::new(tx, ty, fill_w, 4.0), 2.0, pal.accent);
        // Playhead knob dot so it reads unmistakably as a music scrubber
        c.fill_circle(Point::new(tx + fill_w, ty + 2.0), 4.0, pal.accent);
    }

    fn draw_smooth_lyric(
        c: &mut Canvas<'_>,
        r: Rect,
        curr: &str,
        prev: &str,
        fade: f32,
        size: f32,
        weight: Weight,
        col: Color,
        wrap: bool,
    ) {
        let f = fade.clamp(0.0, 1.0);
        if f < 0.99 && !prev.is_empty() && prev != curr {
            let out_a = (1.0 - f).clamp(0.0, 1.0);
            let mut st_out = TextStyle::new(size).weight(weight).color(col.with_alpha(col.a * out_a));
            if wrap {
                st_out = st_out.wrap();
            }
            c.text(prev, Rect::new(r.x, r.y - 6.0 * f, r.w, r.h), &st_out);
        }
        let mut st_in = TextStyle::new(size).weight(weight).color(col.with_alpha(col.a * f.max(0.02)));
        if wrap {
            st_in = st_in.wrap();
        }
        c.text(curr, Rect::new(r.x, r.y + 6.0 * (1.0 - f), r.w, r.h), &st_in);
    }

    /// Lyric A · Apple Music Sing (follows active Halo theme, smooth vertical fade + music scrubber with minutes).
    fn draw_media_tile(
        c: &mut Canvas<'_>,
        tr: Rect,
        look: &Look,
        live: &WidgetLiveData,
        prev_anim: &str,
        fade: f32,
    ) {
        let pal = WidgetPalette::from_look(look);
        let wide = tr.w > WIDGET_TILE + 20.0;

        // Top track header: real album art when playing, clean note badge fallback only when absent
        let cover = Rect::new(tr.x + 16.0, tr.y + 14.0, 28.0, 28.0);
        if let Some(art) = &live.media_art {
            c.image(&art.0, cover, 7.0);
            c.stroke_rrect(cover, 7.0, pal.hairline, 1.0);
        } else {
            let bg = live.media_art_color.map(|col| col.with_alpha(0.28)).unwrap_or(pal.surface_sub);
            c.fill_rrect(cover, 7.0, bg);
            c.stroke_rrect(cover, 7.0, pal.hairline, 1.0);
            let note_st = TextStyle::new(12.0).weight(Weight::Bold).color(pal.accent).align(Align::Center);
            c.text("♪", Rect::new(cover.x, cover.y + 6.0, cover.w, 16.0), &note_st);
        }

        let title = if live.media_title.is_empty() { "No media playing" } else { &live.media_title };
        let artist = if live.media_artist.is_empty() {
            if live.media_playing { "Synced lyrics ready" } else { "Play music to show lyrics" }
        } else {
            &live.media_artist
        };
        let title_st = TextStyle::new(11.5).weight(Weight::Semibold).color(pal.ink1);
        c.text(title, Rect::new(cover.right() + 9.0, tr.y + 13.0, tr.w - 64.0, 15.0), &title_st);
        let artist_st = TextStyle::new(10.0).color(pal.ink2);
        c.text(artist, Rect::new(cover.right() + 9.0, tr.y + 27.0, tr.w - 64.0, 13.0), &artist_st);

        // 3-line synced lyric stack with smooth crossfade/glide
        let lx = tr.x + 16.0;
        let lw = tr.w - 32.0;
        if live.media_lyric.is_empty() {
            let empty_st = TextStyle::new(12.0).weight(Weight::Medium).color(pal.ink3).wrap();
            c.text("Synced lyrics will appear here", Rect::new(lx, tr.y + 66.0, lw, 38.0), &empty_st);
        } else {
            if !live.media_lyric_prev.is_empty() {
                let prev_st = TextStyle::new(11.5).weight(Weight::Medium).color(pal.ink3);
                c.text(&live.media_lyric_prev, Rect::new(lx, tr.y + 50.0, lw, 16.0), &prev_st);
            }
            let cur_sz = if wide { 16.0 } else { 13.0 };
            Self::draw_smooth_lyric(
                c,
                Rect::new(lx, tr.y + 70.0, lw, 40.0),
                &live.media_lyric,
                prev_anim,
                fade,
                cur_sz,
                Weight::Bold,
                pal.ink1,
                true,
            );
            if !live.media_lyric_next.is_empty() {
                let next_st = TextStyle::new(11.5).weight(Weight::Medium).color(pal.ink2);
                c.text(&live.media_lyric_next, Rect::new(lx, tr.y + 114.0, lw, 16.0), &next_st);
            }
        }

        // Unmistakable music scrubber with left/right minutes + playhead knob
        Self::draw_music_scrubber(
            c,
            Rect::new(tr.x + 16.0, tr.bottom() - 20.0, tr.w - 32.0, 12.0),
            live.media_progress,
            live.media_elapsed_secs,
            live.media_duration_secs,
            &pal,
        );
    }

    /// Lyric B · Editorial Poster (oversized expressive lyric with smooth crossfade).
    fn draw_lyric_editorial(
        c: &mut Canvas<'_>,
        tr: Rect,
        look: &Look,
        live: &WidgetLiveData,
        prev_anim: &str,
        fade: f32,
    ) {
        let pal = WidgetPalette::from_look(look);
        let wide = tr.w > WIDGET_TILE + 20.0;
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("LIVE LYRICS", Rect::new(tr.x + 16.0, tr.y + 14.0, tr.w - 32.0, 14.0), &head_st);

        let text = if !live.media_lyric.is_empty() {
            format!("“{}”", live.media_lyric)
        } else if !live.media_title.is_empty() {
            live.media_title.clone()
        } else {
            "Play music for live lyrics".to_string()
        };
        let prev_q = if prev_anim.is_empty() { String::new() } else { format!("“{prev_anim}”") };
        Self::draw_smooth_lyric(
            c,
            Rect::new(tr.x + 16.0, tr.y + 38.0, tr.w - 32.0, 84.0),
            &text,
            &prev_q,
            fade,
            if wide { 19.0 } else { 14.5 },
            Weight::Semibold,
            pal.ink1,
            true,
        );

        let footer = if live.media_title.is_empty() {
            "Halo Music".to_string()
        } else if live.media_artist.is_empty() {
            live.media_title.clone()
        } else {
            format!("{} — {}", live.media_artist, live.media_title)
        };
        let foot_st = TextStyle::new(10.5).weight(Weight::Medium).color(pal.ink2);
        c.text(&footer, Rect::new(tr.x + 16.0, tr.bottom() - 26.0, tr.w - 96.0, 14.0), &foot_st);

        if live.media_duration_secs > 0 {
            let clk = format!(
                "{} / {}",
                Self::fmt_mmss(live.media_elapsed_secs),
                Self::fmt_mmss(live.media_duration_secs)
            );
            let clk_st = TextStyle::new(10.0).weight(Weight::Medium).color(pal.ink3).align(Align::Right);
            c.text(&clk, Rect::new(tr.right() - 84.0, tr.bottom() - 26.0, 68.0, 14.0), &clk_st);
        }
    }

    /// Lyric C · Album Sleeve + Synced Column with interactive prev/play/next buttons.
    fn draw_lyric_sleeve(
        c: &mut Canvas<'_>,
        tr: Rect,
        look: &Look,
        live: &WidgetLiveData,
        prev_anim: &str,
        fade: f32,
    ) {
        let pal = WidgetPalette::from_look(look);
        let wide = tr.w > WIDGET_TILE + 20.0;
        if !wide {
            Self::draw_lyric_compact(c, tr, look, live, prev_anim, fade);
            return;
        }
        let sleeve = Rect::new(tr.x + 16.0, tr.y + 18.0, 118.0, 128.0);
        let has_art = if let Some(art) = &live.media_art {
            c.image(&art.0, sleeve, 14.0);
            // Bottom scrim so track title & artist remain crisp over any album cover
            let segs = crate::pill::shape::segments(sleeve, 14.0);
            c.fill_path_fade(&segs, Color::black(1.0), sleeve.y + sleeve.h * 0.45, sleeve.bottom(), 0.0, 0.78);
            c.stroke_rrect(sleeve, 14.0, Color::white(0.16), 1.0);
            true
        } else {
            let bg = live.media_art_color.map(|col| col.with_alpha(0.32)).unwrap_or(pal.surface_sub);
            c.fill_rrect(sleeve, 14.0, bg);
            c.stroke_rrect(sleeve, 14.0, pal.hairline, 1.0);
            let note_st = TextStyle::new(26.0).weight(Weight::Bold).color(pal.ink3).align(Align::Center);
            c.text("♪", Rect::new(sleeve.x, sleeve.y + 34.0, sleeve.w, 32.0), &note_st);
            false
        };
        let art_t = if live.media_title.is_empty() { "No Track" } else { &live.media_title };
        let art_a = if live.media_artist.is_empty() { "Idle" } else { &live.media_artist };
        let st_t = TextStyle::new(11.5).weight(Weight::Bold).color(if has_art { Color::white(0.96) } else { pal.ink1 });
        let st_a = TextStyle::new(10.0).color(if has_art { Color::white(0.74) } else { pal.ink2 });
        c.text(art_t, Rect::new(sleeve.x + 10.0, sleeve.bottom() - 35.0, sleeve.w - 20.0, 15.0), &st_t);
        c.text(art_a, Rect::new(sleeve.x + 10.0, sleeve.bottom() - 20.0, sleeve.w - 20.0, 13.0), &st_a);

        let rx = sleeve.right() + 14.0;
        let rw = tr.right() - rx - 16.0;
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text(
            if live.media_playing { "NOW PLAYING" } else { "PAUSED" },
            Rect::new(rx, tr.y + 16.0, rw, 13.0),
            &head_st,
        );

        let cur = if live.media_lyric.is_empty() { "Synced lyrics ready" } else { &live.media_lyric };
        if !live.media_lyric_prev.is_empty() {
            let pst = TextStyle::new(10.5).color(pal.ink3);
            c.text(&live.media_lyric_prev, Rect::new(rx, tr.y + 36.0, rw, 14.0), &pst);
        }
        Self::draw_smooth_lyric(
            c,
            Rect::new(rx, tr.y + 54.0, rw, 38.0),
            cur,
            prev_anim,
            fade,
            13.5,
            Weight::Bold,
            pal.ink1,
            true,
        );
        if !live.media_lyric_next.is_empty() {
            let nst = TextStyle::new(10.5).color(pal.ink2);
            c.text(&live.media_lyric_next, Rect::new(rx, tr.y + 94.0, rw, 14.0), &nst);
        }

        let by = tr.bottom() - 28.0;
        let btns = [(rx + 12.0, "‹‹", false), (rx + 46.0, if live.media_playing { "❚❚" } else { "▶" }, true), (rx + 80.0, "››", false)];
        for (cx, glyph, primary) in btns {
            let bg = if primary { pal.accent } else { pal.surface_sub };
            let fg = if primary { pal.btn_fg } else { pal.ink1 };
            c.fill_circle(Point::new(cx, by), 12.0, bg);
            let gst = TextStyle::new(9.5).weight(Weight::Bold).color(fg).align(Align::Center);
            c.text(glyph, Rect::new(cx - 12.0, by - 6.0, 24.0, 12.0), &gst);
        }
    }

    /// Lyric D · Compact Square Lyric (1x1).
    fn draw_lyric_compact(
        c: &mut Canvas<'_>,
        tr: Rect,
        look: &Look,
        live: &WidgetLiveData,
        prev_anim: &str,
        fade: f32,
    ) {
        let pal = WidgetPalette::from_look(look);
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("LYRICS", Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 13.0), &head_st);

        let cur = if !live.media_lyric.is_empty() {
            live.media_lyric.as_str()
        } else if !live.media_title.is_empty() {
            live.media_title.as_str()
        } else {
            "Play music"
        };
        Self::draw_smooth_lyric(
            c,
            Rect::new(tr.x + 14.0, tr.y + 38.0, tr.w - 28.0, 76.0),
            cur,
            prev_anim,
            fade,
            13.5,
            Weight::Semibold,
            pal.ink1,
            true,
        );

        let title = if live.media_title.is_empty() { "Idle" } else { &live.media_title };
        let tst = TextStyle::new(10.5).color(pal.ink2);
        if let Some(art) = &live.media_art {
            let thumb = Rect::new(tr.x + 14.0, tr.bottom() - 31.0, 18.0, 18.0);
            c.image(&art.0, thumb, 4.5);
            c.stroke_rrect(thumb, 4.5, pal.hairline, 0.8);
            c.text(title, Rect::new(thumb.right() + 6.0, tr.bottom() - 28.0, tr.w - 82.0, 14.0), &tst);
        } else {
            c.text(title, Rect::new(tr.x + 14.0, tr.bottom() - 28.0, tr.w - 58.0, 14.0), &tst);
        }

        let pc = Point::new(tr.right() - 24.0, tr.bottom() - 22.0);
        c.fill_circle(pc, 11.0, pal.accent);
        let pst = TextStyle::new(9.0).weight(Weight::Bold).color(pal.btn_fg).align(Align::Center);
        c.text(
            if live.media_playing { "❚❚" } else { "▶" },
            Rect::new(pc.x - 10.0, pc.y - 6.0, 20.0, 12.0),
            &pst,
        );
    }

    /// Weather · Animated Forecast (4x2 & 2x2, follows active Halo theme).
    fn draw_weather_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData, t: &LocalDateTime, weather_phase: f32) {
        let pal = WidgetPalette::from_look(look);
        let wide = tr.w > WIDGET_TILE + 20.0;
        let city = if live.weather_city.is_empty() { "Weather" } else { &live.weather_city };
        let head_st = TextStyle::new(11.0).weight(Weight::Medium).color(pal.ink2);
        c.text(city, Rect::new(tr.x + 16.0, tr.y + 13.0, tr.w - 32.0, 15.0), &head_st);

        let wkind = WeatherKind::from_wmo(live.weather_code, &live.weather_desc, t.hour);
        let temp_txt = live.weather_temp_c.map(|v| format!("{v}°")).unwrap_or_else(|| "—°".to_string());
        let desc = wkind.label();
        let temp_st = TextStyle::new(40.0).weight(Weight::Regular).tabular().color(pal.ink1);
        c.text(&temp_txt, Rect::new(tr.x + 16.0, tr.y + 30.0, 110.0, 46.0), &temp_st);

        if wide {
            // Animated hero weather icon right of temperature
            draw_weather_icon(c, tr.x + 136.0, tr.y + 54.0, 42.0, wkind, weather_phase, look.light);

            let desc_st = TextStyle::new(12.0).weight(Weight::Semibold).color(pal.ink1).align(Align::Right);
            c.text(desc, Rect::new(tr.right() - 148.0, tr.y + 36.0, 132.0, 16.0), &desc_st);
            if let Some(tc) = live.weather_temp_c {
                let lo = format!("{}°", tc - 4);
                let hi = format!("{}°", tc + 3);
                let rng_st = TextStyle::new(10.0).tabular().color(pal.ink2);
                let rng_r = TextStyle::new(10.0).tabular().color(pal.ink2).align(Align::Right);
                let ry = tr.y + 58.0;
                c.text(&lo, Rect::new(tr.right() - 122.0, ry, 24.0, 13.0), &rng_st);
                let bar = Rect::new(tr.right() - 94.0, ry + 5.0, 50.0, 3.5);
                c.fill_rrect(bar, 1.75, pal.surface_sub);
                c.fill_rrect(Rect::new(bar.x + 8.0, bar.y, 30.0, bar.h), 1.75, pal.amber);
                c.text(&hi, Rect::new(tr.right() - 40.0, ry, 24.0, 13.0), &rng_r);
            }
            c.line(Point::new(tr.x + 16.0, tr.y + 88.0), Point::new(tr.right() - 16.0, tr.y + 88.0), pal.hairline, 1.0);

            let now_hr = t.hour;
            let col_w = (tr.w - 32.0) / 5.0;
            let h_st = TextStyle::new(9.0).color(pal.ink3).align(Align::Center);
            let v_st = TextStyle::new(11.5).weight(Weight::Semibold).tabular().color(pal.ink1).align(Align::Center);
            for i in 0..5 {
                let x = tr.x + 16.0 + i as f32 * col_w;
                let hr = (now_hr + i as u8) % 24;
                let lbl = if i == 0 { "Now".to_string() } else { format!("{hr:02}:00") };
                let slot_kind = WeatherKind::from_wmo(live.weather_code, &live.weather_desc, hr);
                let tv = live
                    .weather_temp_c
                    .map(|tc| format!("{}°", tc - (i as i16 / 2)))
                    .unwrap_or_else(|| "—°".to_string());
                c.text(&lbl, Rect::new(x, tr.y + 94.0, col_w, 12.0), &h_st);
                draw_weather_icon(c, x + col_w * 0.5, tr.y + 116.0, 17.0, slot_kind, weather_phase + i as f32 * 0.35, look.light);
                c.text(&tv, Rect::new(x, tr.y + 130.0, col_w, 15.0), &v_st);
            }
        } else {
            draw_weather_icon(c, tr.right() - 36.0, tr.y + 52.0, 34.0, wkind, weather_phase, look.light);
            let desc_st = TextStyle::new(12.0).weight(Weight::Medium).color(pal.ink2).wrap();
            c.text(desc, Rect::new(tr.x + 16.0, tr.y + 96.0, tr.w - 32.0, 34.0), &desc_st);
        }
    }

    /// Focus · Tactile Pomodoro Timer (1x1, follows active Halo theme).
    fn draw_focus_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let pal = WidgetPalette::from_look(look);
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        let phase = if live.focus_phase.is_empty() { "FOCUS" } else { &live.focus_phase };
        c.text(phase, Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 13.0), &head_st);

        let mins = live.focus_secs / 60;
        let secs = live.focus_secs % 60;
        let clock_str = format!("{mins:02}:{secs:02}");
        let big_st = TextStyle::new(34.0).weight(Weight::Semibold).tabular().color(pal.ink1);
        c.text(&clock_str, Rect::new(tr.x + 14.0, tr.y + 52.0, tr.w - 28.0, 40.0), &big_st);

        let bar = Rect::new(tr.x + 14.0, tr.y + 102.0, tr.w - 28.0, 3.5);
        c.fill_rrect(bar, 1.75, pal.surface_sub);
        if live.focus_frac > 0.01 {
            c.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * live.focus_frac.clamp(0.0, 1.0)).max(4.0), bar.h), 1.75, pal.accent);
        }

        let st_txt = if live.focus_active { "Deep work" } else { "Ready" };
        let sub_st = TextStyle::new(11.0).color(pal.ink2);
        c.text(st_txt, Rect::new(tr.x + 14.0, tr.bottom() - 30.0, tr.w - 58.0, 15.0), &sub_st);

        let pc = Point::new(tr.right() - 25.0, tr.bottom() - 23.0);
        c.fill_circle(pc, 12.0, pal.accent);
        let pst = TextStyle::new(9.0).weight(Weight::Bold).color(pal.btn_fg).align(Align::Center);
        c.text(
            if live.focus_active { "❚❚" } else { "▶" },
            Rect::new(pc.x - 10.0, pc.y - 6.0, 20.0, 12.0),
            &pst,
        );
    }

    /// Tasks · Things-Style Clean Checklist (2x1 two-column date+list, 1x1 compact).
    fn draw_tasks_tile(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look, live: &WidgetLiveData) {
        let pal = WidgetPalette::from_look(look);
        let wide = tr.w > WIDGET_TILE + 20.0;
        if wide {
            let day_idx = (t.weekday() as usize).min(6);
            let wd = &DAYS[day_idx][..3];
            let wd_st = TextStyle::new(10.5).weight(Weight::Semibold).color(pal.signal);
            c.text(wd, Rect::new(tr.x + 16.0, tr.y + 28.0, 72.0, 14.0), &wd_st);

            let num_st = TextStyle::new(42.0).weight(Weight::Regular).tabular().color(pal.ink1);
            c.text(&t.day.to_string(), Rect::new(tr.x + 16.0, tr.y + 46.0, 72.0, 46.0), &num_st);

            let cnt = format!("{} open", live.tasks_open);
            let cnt_st = TextStyle::new(10.5).color(pal.ink3);
            c.text(&cnt, Rect::new(tr.x + 16.0, tr.y + 102.0, 72.0, 14.0), &cnt_st);

            let div_x = tr.x + 96.0;
            c.line(Point::new(div_x, tr.y + 24.0), Point::new(div_x, tr.bottom() - 24.0), pal.hairline, 1.0);

            let rx = div_x + 14.0;
            let rw = tr.right() - rx - 16.0;
            if live.tasks_preview.is_empty() {
                let ok_st = TextStyle::new(12.5).weight(Weight::Medium).color(pal.ink2);
                c.text("All caught up", Rect::new(rx, tr.y + 68.0, rw, 20.0), &ok_st);
                return;
            }
            let row_st = TextStyle::new(11.5).weight(Weight::Medium).color(pal.ink1);
            for (i, task) in live.tasks_preview.iter().take(3).enumerate() {
                let y = tr.y + 34.0 + i as f32 * 34.0;
                let chk = Rect::new(rx, y + 2.0, 13.0, 13.0);
                c.stroke_rrect(chk, 3.5, pal.ink3, 1.3);
                c.text(task, Rect::new(rx + 21.0, y, rw - 21.0, 18.0), &row_st);
            }
            return;
        }

        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text("TASKS", Rect::new(tr.x + 14.0, tr.y + 14.0, 80.0, 13.0), &head_st);

        let cnt = format!("{} open", live.tasks_open);
        let cnt_st = TextStyle::new(10.0).weight(Weight::Medium).color(pal.ink2).align(Align::Right);
        c.text(&cnt, Rect::new(tr.right() - 74.0, tr.y + 14.0, 60.0, 13.0), &cnt_st);

        if live.tasks_preview.is_empty() {
            let ok_st = TextStyle::new(12.5).weight(Weight::Medium).color(pal.ink2).align(Align::Center);
            c.text("All caught up", Rect::new(tr.x + 12.0, tr.y + 68.0, tr.w - 24.0, 20.0), &ok_st);
            return;
        }

        let row_st = TextStyle::new(11.5).weight(Weight::Medium).color(pal.ink1);
        for (i, task) in live.tasks_preview.iter().take(3).enumerate() {
            let y = tr.y + 42.0 + i as f32 * 34.0;
            let chk = Rect::new(tr.x + 14.0, y + 2.0, 13.0, 13.0);
            c.stroke_rrect(chk, 3.5, pal.ink3, 1.3);
            c.text(task, Rect::new(tr.x + 34.0, y, tr.w - 48.0, 18.0), &row_st);
        }
    }

    /// Prayer · Quiet Architectural Timeline (2x1 & 1x1, follows active Halo theme).
    fn draw_prayer_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let pal = WidgetPalette::from_look(look);
        let wide = tr.w > WIDGET_TILE + 20.0;
        let place = if live.prayer_place.is_empty() { "PRAYER TIMES" } else { &live.prayer_place };
        let head_st = TextStyle::new(9.5).weight(Weight::Semibold).color(pal.ink3);
        c.text(place, Rect::new(tr.x + 16.0, tr.y + 14.0, tr.w - 32.0, 13.0), &head_st);

        if live.prayer_name.is_empty() {
            let sub_st = TextStyle::new(11.5).color(pal.ink2).align(Align::Center);
            c.text("Enable Prayer in Settings", Rect::new(tr.x + 12.0, tr.y + 68.0, tr.w - 24.0, 20.0), &sub_st);
            return;
        }

        let sz = if wide { 23.0 } else { 20.0 };
        let name_st = TextStyle::new(sz).weight(Weight::Semibold).color(pal.ink1);
        let nw = c.measure(&live.prayer_name, &name_st, tr.w - 110.0).0.ceil();
        c.text(&live.prayer_name, Rect::new(tr.x + 16.0, tr.y + 34.0, nw + 4.0, 30.0), &name_st);
        let time_st = TextStyle::new(sz).weight(Weight::Regular).tabular().color(pal.ink2);
        c.text(&live.prayer_time, Rect::new(tr.x + 16.0 + nw + 8.0, tr.y + 34.0, 90.0, 30.0), &time_st);

        let in_st = TextStyle::new(11.5).weight(Weight::Semibold).tabular().color(pal.ok).align(if wide { Align::Right } else { Align::Left });
        if wide {
            c.text(&live.prayer_in, Rect::new(tr.right() - 104.0, tr.y + 42.0, 88.0, 16.0), &in_st);
            c.line(Point::new(tr.x + 16.0, tr.y + 84.0), Point::new(tr.right() - 16.0, tr.y + 84.0), pal.hairline, 1.0);

            let slots: Vec<(&str, &str)> = if live.prayer_times.len() >= 5 {
                live.prayer_times.iter().take(5).map(|(n, tm)| (n.as_str(), tm.as_str())).collect()
            } else {
                vec![("Subuh", "—"), ("Zohor", "—"), ("Asar", "—"), ("Maghrib", "—"), ("Isyak", "—")]
            };
            let col_w = (tr.w - 32.0) / 5.0;
            for (i, (pn, pt)) in slots.iter().enumerate() {
                let active = i == live.prayer_active_idx || pn.eq_ignore_ascii_case(&live.prayer_name);
                let x = tr.x + 16.0 + i as f32 * col_w;
                let n_st = TextStyle::new(9.5)
                    .weight(if active { Weight::Semibold } else { Weight::Regular })
                    .color(if active { pal.ok } else { pal.ink3 })
                    .align(Align::Center);
                let t_st = TextStyle::new(11.0)
                    .weight(if active { Weight::Bold } else { Weight::Medium })
                    .tabular()
                    .color(if active { pal.ink1 } else { pal.ink2 })
                    .align(Align::Center);
                c.text(pn, Rect::new(x, tr.y + 96.0, col_w, 13.0), &n_st);
                c.text(pt, Rect::new(x, tr.y + 113.0, col_w, 15.0), &t_st);
                if active {
                    c.fill_rrect(Rect::new(x + col_w * 0.5 - 9.0, tr.y + 134.0, 18.0, 2.0), 1.0, pal.ok);
                }
            }
        } else {
            c.text(&live.prayer_in, Rect::new(tr.x + 16.0, tr.y + 82.0, tr.w - 32.0, 16.0), &in_st);
        }
    }

    fn snapshot_items(&self) -> Vec<DesktopWidgetItem> {
        self.windows.iter().map(WidgetWindow::to_item).collect()
    }

    pub fn handle_message(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM, mon: &MonitorInfo) -> (Option<LRESULT>, Option<WidgetsAction>) {
        let Some(idx) = self.windows.iter().position(|w| w.hwnd == hwnd) else {
            return (None, None);
        };
        let scale = mon.scale().max(1.0);
        let dip_pt = |lp: LPARAM| -> Point {
            let px = (lp.0 & 0xFFFF) as i16 as f32;
            let py = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
            Point::new(px / scale, py / scale)
        };

        match msg {
            WM_LBUTTONDOWN => {
                let pt = dip_pt(lp);
                let tr = self.windows[idx].tile_rect();
                if tr.contains(pt) {
                    let kind = self.windows[idx].kind.as_str();
                    // Interactive widget button hit-tests before starting drag
                    if kind == "optimize" && tr.w > WIDGET_TILE + 20.0 {
                        let btn = Rect::new(tr.right() - 104.0, tr.y + tr.h * 0.5 - 20.0, 92.0, 40.0);
                        if btn.contains(pt) {
                            self.begin_optimize();
                            return (Some(LRESULT(0)), Some(WidgetsAction::OptimizeDevice));
                        }
                    } else if kind == "optimize_compact" || kind == "optimize" {
                        let btn = Rect::new(tr.x + 10.0, tr.bottom() - 46.0, tr.w - 20.0, 34.0);
                        if btn.contains(pt) {
                            self.begin_optimize();
                            return (Some(LRESULT(0)), Some(WidgetsAction::OptimizeDevice));
                        }
                    } else if kind == "lyric_sleeve" && tr.w > WIDGET_TILE + 20.0 {
                        let rx = tr.x + 144.0;
                        let by = tr.bottom() - 28.0;
                        if (pt.y - by).abs() <= 16.0 {
                            if (pt.x - (rx + 12.0)).abs() <= 15.0 {
                                return (Some(LRESULT(0)), Some(WidgetsAction::MediaPrev));
                            } else if (pt.x - (rx + 46.0)).abs() <= 15.0 {
                                return (Some(LRESULT(0)), Some(WidgetsAction::MediaPlayPause));
                            } else if (pt.x - (rx + 80.0)).abs() <= 15.0 {
                                return (Some(LRESULT(0)), Some(WidgetsAction::MediaNext));
                            }
                        }
                    } else if kind == "lyric_compact" {
                        let pc = Point::new(tr.right() - 24.0, tr.bottom() - 22.0);
                        if (pt.x - pc.x).abs() <= 16.0 && (pt.y - pc.y).abs() <= 16.0 {
                            return (Some(LRESULT(0)), Some(WidgetsAction::MediaPlayPause));
                        }
                    } else if kind == "focus" {
                        let pc = Point::new(tr.right() - 25.0, tr.bottom() - 23.0);
                        if (pt.x - pc.x).abs() <= 16.0 && (pt.y - pc.y).abs() <= 16.0 {
                            return (Some(LRESULT(0)), Some(WidgetsAction::FocusToggle));
                        }
                    } else if kind == "date" || kind == "calendar" {
                        let prev_r = Rect::new(tr.right() - 48.0, tr.y + 9.0, 20.0, 20.0);
                        let next_r = Rect::new(tr.right() - 28.0, tr.y + 9.0, 20.0, 20.0);
                        let reset_r = Rect::new(tr.x + 10.0, tr.y + 9.0, tr.w - 60.0, 20.0);
                        let delta = if prev_r.contains(pt) { Some(-1) } else if next_r.contains(pt) { Some(1) } else { None };
                        if let Some(delta) = delta {
                            let now = clock::local_now();
                            let cur = self.windows[idx].cal_month.unwrap_or((now.year, now.month));
                            let total = cur.0 * 12 + (cur.1.clamp(1, 12) as i32 - 1) + delta;
                            let nxt = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8);
                            self.windows[idx].cal_month = if nxt == (now.year, now.month) { None } else { Some(nxt) };
                            self.windows[idx].dirty = true;
                            self.dirty = true;
                            return (Some(LRESULT(0)), Some(WidgetsAction::Redraw));
                        } else if self.windows[idx].cal_month.is_some() && reset_r.contains(pt) {
                            self.windows[idx].cal_month = None;
                            self.windows[idx].dirty = true;
                            self.dirty = true;
                            return (Some(LRESULT(0)), Some(WidgetsAction::Redraw));
                        }
                    } else if kind == "calendar_events" {
                        let left_w = (tr.w * 0.47).floor();
                        let prev_r = Rect::new(tr.x + left_w - 44.0, tr.y + 8.0, 20.0, 20.0);
                        let next_r = Rect::new(tr.x + left_w - 24.0, tr.y + 8.0, 20.0, 20.0);
                        let reset_r = Rect::new(tr.x + 10.0, tr.y + 8.0, left_w - 56.0, 20.0);
                        let delta = if prev_r.contains(pt) { Some(-1) } else if next_r.contains(pt) { Some(1) } else { None };
                        if let Some(delta) = delta {
                            let now = clock::local_now();
                            let cur = self.windows[idx].cal_month.unwrap_or((now.year, now.month));
                            let total = cur.0 * 12 + (cur.1.clamp(1, 12) as i32 - 1) + delta;
                            let nxt = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8);
                            self.windows[idx].cal_month = if nxt == (now.year, now.month) { None } else { Some(nxt) };
                            self.windows[idx].dirty = true;
                            self.dirty = true;
                            return (Some(LRESULT(0)), Some(WidgetsAction::Redraw));
                        } else if self.windows[idx].cal_month.is_some() && reset_r.contains(pt) {
                            self.windows[idx].cal_month = None;
                            self.windows[idx].dirty = true;
                            self.dirty = true;
                            return (Some(LRESULT(0)), Some(WidgetsAction::Redraw));
                        }
                        let rx = tr.x + left_w + 14.0;
                        let rw = (tr.right() - rx - 14.0).max(40.0);
                        if !self.live.gcal_connected {
                            let btn = Rect::new(rx, tr.bottom() - 40.0, rw.min(126.0), 26.0);
                            if btn.contains(pt) && !self.live.gcal_connecting {
                                return (Some(LRESULT(0)), Some(WidgetsAction::GcalConnect));
                            }
                        } else {
                            for (i, ev) in self.live.gcal_events.iter().take(3).enumerate() {
                                let card = Rect::new(rx, tr.y + 32.0 + i as f32 * 39.0, rw, 34.0);
                                if card.contains(pt) {
                                    if let Some(url) = ev.url.clone() {
                                        return (Some(LRESULT(0)), Some(WidgetsAction::OpenUrl(url)));
                                    }
                                }
                            }
                        }
                    }
                    let mut p = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut p);
                        let _ = SetCapture(hwnd);
                    }
                    let w = &mut self.windows[idx];
                    w.dragging = true;
                    w.drag_start = (p.x, p.y);
                    w.initial_pos = w.pos;
                    return (Some(LRESULT(0)), None);
                }
            }
            WM_MOUSEMOVE => {
                if self.windows[idx].dragging {
                    let mut p = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut p);
                    }
                    let w = &mut self.windows[idx];
                    let dx = p.x - w.drag_start.0;
                    let dy = p.y - w.drag_start.1;
                    w.pos = (w.initial_pos.0 + dx, w.initial_pos.1 + dy);
                    place_on_desktop(w.hwnd, Some(w.pos));
                    return (Some(LRESULT(0)), None);
                }
            }
            WM_LBUTTONUP => {
                if !self.windows[idx].dragging {
                    return (Some(LRESULT(0)), None);
                }
                if self.windows[idx].dragging {
                    let w = &mut self.windows[idx];
                    w.dragging = false;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let mut p = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut p);
                    }
                    let moved = (p.x - w.drag_start.0).abs() > 4 || (p.y - w.drag_start.1).abs() > 4;
                    if moved {
                        let target_pos = w.pos;
                        let target_size = w.size;
                        let others: Vec<((i32, i32), DesktopWidgetSize)> = self
                            .windows
                            .iter()
                            .enumerate()
                            .filter(|&(i, _)| i != idx)
                            .map(|(_, o)| (o.pos, o.size))
                            .collect();
                        let snapped = snap_pos_to_grid(mon, target_pos, target_size, &others);
                        let w = &mut self.windows[idx];
                        w.pos = snapped;
                        place_on_desktop(w.hwnd, Some(w.pos));
                        return (Some(LRESULT(0)), Some(WidgetsAction::SaveDesktopWidgets(self.snapshot_items())));
                    }
                }

                let pt = dip_pt(lp);
                if self.windows[idx].tile_rect().contains(pt) {
                    match self.windows[idx].kind.as_str() {
                        "clock" | "digital_clock" => crate::shell::open_system_uri("ms-clock:"),
                        "date" | "calendar" | "calendar_events" => {
                            return (Some(LRESULT(0)), Some(WidgetsAction::OpenCalendar));
                        }
                        "battery" | "battery_wide" => crate::shell::open_system_uri("ms-settings:batterysaver"),
                        "system" => {
                            let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
                            crate::shell::open(&format!(r"{root}\System32\Taskmgr.exe"));
                        }
                        _ => {}
                    }
                    return (Some(LRESULT(0)), None);
                }
            }
            WM_RBUTTONUP => {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                }
                let act = self.show_context_menu(p, idx);
                return (Some(LRESULT(0)), act);
            }
            WM_NCHITTEST => {
                let mut screen_pt = POINT {
                    x: (lp.0 & 0xFFFF) as i16 as i32,
                    y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut screen_pt);
                }
                let dip = Point::new(screen_pt.x as f32 / scale, screen_pt.y as f32 / scale);
                if self.windows[idx].tile_rect().contains(dip) {
                    return (Some(LRESULT(HTCLIENT as isize)), None);
                } else {
                    return (Some(LRESULT(HTTRANSPARENT as isize)), None);
                }
            }
            _ => {}
        }

        (None, None)
    }

    fn show_context_menu(&mut self, pt: POINT, idx: usize) -> Option<WidgetsAction> {
        let hwnd = self.windows[idx].hwnd;
        let header = format!(
            "{} ({})",
            widget_catalog_label(&self.windows[idx].kind),
            self.windows[idx].size.label()
        );

        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let append = |id: usize, label: &str, enabled: bool| {
                let w: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
                let mut flags = MF_STRING;
                if !enabled {
                    flags |= MF_DISABLED | MF_GRAYED;
                }
                let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
            };

            append(1, &header, false);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append(2, "Widget Settings…", true);
            append(3, "Remove Widget", true);

            let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, hwnd, None);
            let _ = DestroyMenu(menu);

            match chosen.0 {
                2 => return Some(WidgetsAction::OpenSettings),
                3 => {
                    self.windows.remove(idx);
                    self.sample_network();
                    return Some(WidgetsAction::SaveDesktopWidgets(self.snapshot_items()));
                }
                _ => {}
            }
        }
        None
    }
}

/// Reads byte counters and connection type for the exact adapter Windows currently
/// routes internet traffic through (`GetBestInterface` -> `GetIfEntry2`).
fn query_active_network() -> Option<(u64, u64, u64, String, String)> {
    const ROUTE_PROBE: [u8; 4] = [1, 1, 1, 1];
    let mut index = 0u32;
    if unsafe { GetBestInterface(u32::from_ne_bytes(ROUTE_PROBE), &mut index) } != 0 {
        return None;
    }
    let mut row = MIB_IF_ROW2 {
        InterfaceIndex: index,
        ..Default::default()
    };
    if unsafe { GetIfEntry2(&mut row) }.is_err() || row.OperStatus != IfOperStatusUp {
        return None;
    }
    let luid = unsafe { row.InterfaceLuid.Value };
    let alias_end = row.Alias.iter().position(|c| *c == 0).unwrap_or(row.Alias.len());
    let alias = String::from_utf16_lossy(&row.Alias[..alias_end]);
    let low = alias.to_ascii_lowercase();

    let kind = if row.Type == 71
        || row.PhysicalMediumType == NdisPhysicalMediumNative802_11
        || low.contains("wi-fi")
        || low.contains("wifi")
        || low.contains("wlan")
    {
        "Wi-Fi".to_string()
    } else if row.Type == 6
        || row.PhysicalMediumType == NdisPhysicalMedium802_3
        || low.contains("ethernet")
        || low.contains("lan")
    {
        "LAN".to_string()
    } else if row.Type == 243 || row.Type == 244 || low.contains("cellular") || low.contains("mobile") {
        "Cellular".to_string()
    } else if row.Type == 53 || row.Type == 131 {
        "VPN".to_string()
    } else if !alias.is_empty() {
        alias.chars().take(12).collect()
    } else {
        "Online".to_string()
    };

    let bps = row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed);
    let speed = if bps > 0 && bps < (u64::MAX / 2) {
        if bps >= 1_000_000_000 {
            let gbps = bps as f64 / 1_000_000_000.0;
            if (gbps - gbps.round()).abs() < 0.05 {
                format!("{:.0} Gbps", gbps)
            } else {
                format!("{:.1} Gbps", gbps)
            }
        } else if bps >= 1_000_000 {
            format!("{} Mbps", bps / 1_000_000)
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let short_alias: String = if alias.is_empty() {
        kind.clone()
    } else {
        alias.chars().take(14).collect()
    };
    let detail = if speed.is_empty() {
        short_alias
    } else {
        format!("{short_alias} · {speed}")
    };

    Some((luid, row.InOctets, row.OutOctets, kind, detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dock_widgets_grid_geometry() {
        let r0 = DockWidgets::tile_rect_for_index(0);
        let r1 = DockWidgets::tile_rect_for_index(1);
        let r2 = DockWidgets::tile_rect_for_index(2);
        let r3 = DockWidgets::tile_rect_for_index(3);

        assert_eq!(r0.w, WIDGET_TILE);
        assert_eq!(r0.h, WIDGET_TILE);
        assert_eq!(r1.x, r0.x + WIDGET_TILE + WIDGET_GAP);
        assert_eq!(r1.y, r0.y);
        assert_eq!(r2.x, r0.x);
        assert_eq!(r2.y, r0.y + WIDGET_TILE + WIDGET_GAP);
        assert_eq!(r3.x, r1.x);
        assert_eq!(r3.y, r2.y);
    }

    #[test]
    fn test_independent_desktop_widgets_defaults_and_clamping() {
        let mon = MonitorInfo {
            handle: 1,
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1040 },
            dpi: 96,
        };
        let defaults = default_desktop_widgets(&mon);
        assert_eq!(defaults.len(), 4);
        assert!(defaults[1].x > defaults[0].x);
        assert_eq!(defaults[1].y, defaults[0].y);
        assert!(defaults[2].y > defaults[0].y);
        assert_eq!(defaults[2].x, defaults[0].x);

        let clamped = WidgetWindow::clamp_pos(&mon, (5000, -50), 188, 188);
        assert_eq!(clamped, (1920 - 188, 0));

        let snapped1 = snap_pos_to_grid(&mon, (30, 20), DesktopWidgetSize::Small2x2, &[]);
        let snapped2 = snap_pos_to_grid(&mon, (35, 25), DesktopWidgetSize::Small2x2, &[(snapped1, DesktopWidgetSize::Small2x2)]);
        assert_ne!(snapped1, snapped2, "grid snap must avoid overlapping an occupied cell");

        // Verify right-edge flush alignment on a 125% DPI office laptop (1920x1080 @ 120 DPI).
        let laptop = MonitorInfo {
            handle: 2,
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1032 },
            dpi: 120,
        };
        let scale = laptop.scale();
        let margin = (20.0 * scale).round() as i32;
        let pad = (WIDGET_PAD * scale).round() as i32;
        let tile_px = (WIDGET_TILE * scale).round() as i32;
        let (sx, _sy) = next_widget_spawn_pos_for_monitor(&laptop, &[], DesktopWidgetSize::Small2x2);
        assert_eq!(sx + pad + tile_px, laptop.work.right - margin, "2x2 widget must sit flush at right margin on 125% DPI");
        let (wx, _wy) = next_widget_spawn_pos_for_monitor(&laptop, &[], DesktopWidgetSize::Wide4x2);
        let wide_px = tile_px * 2 + (WIDGET_GAP * scale).round() as i32;
        assert_eq!(wx + pad + wide_px, laptop.work.right - margin, "4x2 widget must sit flush at right margin on 125% DPI");
    }
}
