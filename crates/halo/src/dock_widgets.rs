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
use windows::core::{w, PCWSTR, Result};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::clock;
use crate::gfx::{Align, Canvas, Gfx, SharedD3d, TextStyle, Weight};
use crate::window::MonitorInfo;

pub const WIDGETS_CLASS: PCWSTR = w!("Halo.DockWidgets");

pub const WIDGET_TILE: f32 = 164.0;
pub const WIDGET_GAP: f32 = 14.0;
pub const WIDGET_RADIUS: f32 = 26.0;
pub const WIDGET_MARGIN: f32 = 22.0;

/// All selectable 2×2 Desktop Widget types (id, display label).
pub const WIDGET_CATALOG: &[(&str, &str)] = &[
    ("clock", "Analog Clock"),
    ("digital_clock", "Digital Clock"),
    ("date", "Calendar & Date"),
    ("battery", "Battery"),
    ("system", "System (CPU / RAM / SSD)"),
    ("fps", "FPS & Game Stats"),
    ("media", "Music Player & Lyrics"),
    ("weather", "Weather"),
    ("focus", "Focus Timer"),
    ("tasks", "Tasks"),
    ("prayer", "Prayer Times"),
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

/// Live snapshot of Halo Island state pushed into Desktop Widgets on paint/change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WidgetLiveData {
    pub fps: Option<u32>,
    pub game_name: String,
    pub media_title: String,
    pub media_artist: String,
    pub media_playing: bool,
    pub media_lyric_prev: String,
    pub media_lyric: String,
    pub media_lyric_next: String,
    pub media_lyric_frac: f32,
    pub media_progress: f32,
    pub weather_temp_c: Option<i16>,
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
}

const DAYS: [&str; 7] = ["SUNDAY", "MONDAY", "TUESDAY", "WEDNESDAY", "THURSDAY", "FRIDAY", "SATURDAY"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];

const RED: Color = Color::hex(0xFF453A);
const GREEN: Color = Color::hex(0x30D158);
const YELLOW: Color = Color::hex(0xFFD60A);
const BLUE: Color = Color::hex(0x0A84FF);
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

fn query_power() -> (u8, bool, bool) {
    let mut ps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut ps) }.is_ok() {
        if ps.BatteryFlag != 128 && ps.BatteryLifePercent <= 100 {
            let ac = ps.ACLineStatus == 1;
            return (ps.BatteryLifePercent, ac, ac && (ps.BatteryFlag & 8 != 0));
        }
    }
    (100, true, false)
}

fn query_memory() -> f32 {
    let mut m = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
        return m.dwMemoryLoad as f32 / 100.0;
    }
    0.0
}

fn query_disk() -> f32 {
    let mut free = 0u64;
    let mut total = 0u64;
    if unsafe { GetDiskFreeSpaceExW(w!("C:\\"), None, Some(&mut total), Some(&mut free)) }.is_ok() && total > 0 {
        return 1.0 - free as f32 / total as f32;
    }
    0.0
}

#[derive(Clone, Debug, PartialEq)]
pub enum WidgetsAction {
    SaveLayout {
        items: Vec<String>,
        position: String,
        offset: Option<(i32, i32)>,
    },
    OpenSettings,
}

pub struct DockWidgets {
    pub hwnd: HWND,
    gfx: Option<Gfx>,
    #[allow(dead_code)]
    dpi: u32,
    light: bool,
    look: &'static Look,
    pub items: Vec<String>,
    pub position: String,
    pub offset: Option<(i32, i32)>,
    pos: (i32, i32),
    size_px: i32,
    dragging: bool,
    drag_start: (i32, i32),
    initial_pos: (i32, i32),
    cpu_prev: Option<(u64, u64)>,
    cpu: f32,
    mem: f32,
    disk: f32,
    live: WidgetLiveData,
    last_poll: Instant,
    dirty: bool,
}

impl Drop for DockWidgets {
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
        items: Vec<String>,
        position: String,
        offset: Option<(i32, i32)>,
        look: &'static Look,
        _shared: Option<SharedD3d>,
    ) -> Result<Self> {
        let scale = mon.scale().max(1.0);
        let size_dip = 2.0 * WIDGET_MARGIN + 2.0 * WIDGET_TILE + WIDGET_GAP;
        let size_px = (size_dip * scale).ceil() as i32;
        let pos = Self::compute_pos(mon, size_px, scale, &position, offset);

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                WIDGETS_CLASS,
                w!("Halo Desktop Widgets"),
                WS_POPUP,
                pos.0,
                pos.1,
                size_px,
                size_px,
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
        let _ = gfx.set_surface(size_px, size_px);

        let mut w = Self {
            hwnd,
            gfx: Some(gfx),
            dpi: mon.dpi,
            light: look.light,
            look,
            items,
            position,
            offset,
            pos,
            size_px,
            dragging: false,
            drag_start: (0, 0),
            initial_pos: (0, 0),
            cpu_prev: None,
            cpu: 0.0,
            mem: 0.0,
            disk: 0.0,
            live: WidgetLiveData::default(),
            last_poll: Instant::now(),
            dirty: true,
        };
        w.sample_telemetry();
        w.paint(mon, look);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        place_on_desktop(hwnd, Some(pos));
        Ok(w)
    }

    fn compute_pos(mon: &MonitorInfo, size_px: i32, scale: f32, position: &str, offset: Option<(i32, i32)>) -> (i32, i32) {
        let wa = mon.work;
        let margin_gap = ((20.0 - WIDGET_MARGIN) * scale) as i32;
        let top_gap = ((16.0 - WIDGET_MARGIN) * scale) as i32;

        match position {
            "top-left" => (wa.left + margin_gap, wa.top + top_gap),
            "bottom-right" => (wa.right - margin_gap - size_px, wa.bottom - margin_gap - size_px),
            "bottom-left" => (wa.left + margin_gap, wa.bottom - margin_gap - size_px),
            "custom" => {
                if let Some(off) = offset {
                    let max_x = (wa.right - size_px).max(wa.left);
                    let max_y = (wa.bottom - size_px).max(wa.top);
                    (off.0.clamp(wa.left, max_x), off.1.clamp(wa.top, max_y))
                } else {
                    (wa.right - margin_gap - size_px, wa.top + top_gap)
                }
            }
            _ => (wa.right - margin_gap - size_px, wa.top + top_gap),
        }
    }

    pub fn set_raised(&self, raised: bool) {
        if self.hwnd.is_invalid() {
            return;
        }
        if raised {
            unsafe {
                let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        } else {
            place_on_desktop(self.hwnd, None);
        }
    }

    pub fn on_monitor_changed(&mut self, mon: &MonitorInfo) {
        let scale = mon.scale().max(1.0);
        let size_dip = 2.0 * WIDGET_MARGIN + 2.0 * WIDGET_TILE + WIDGET_GAP;
        let size_px = (size_dip * scale).ceil() as i32;
        self.dpi = mon.dpi;
        self.size_px = size_px;
        self.pos = Self::compute_pos(mon, size_px, scale, &self.position, self.offset);
        if let Some(gfx) = self.gfx.as_mut() {
            gfx.set_dpi(mon.dpi as f32);
            let _ = gfx.set_surface(size_px, size_px);
        }
        place_on_desktop(self.hwnd, Some(self.pos));
        self.dirty = true;
    }

    pub fn widget_at(&self, slot: usize) -> &str {
        if slot < self.items.len() {
            &self.items[slot]
        } else {
            match slot {
                0 => "clock",
                1 => "date",
                2 => "battery",
                3 => "system",
                _ => "none",
            }
        }
    }

    pub fn is_wide_slot(&self, slot: usize) -> bool {
        (slot == 0 && matches!(self.widget_at(1), "span" | "strip"))
            || (slot == 2 && matches!(self.widget_at(3), "span" | "strip"))
    }

    pub fn is_strip_slot(&self, slot: usize) -> bool {
        (slot == 0 && self.widget_at(1) == "strip") || (slot == 2 && self.widget_at(3) == "strip")
    }

    pub fn tile_rect(&self, slot: usize) -> Rect {
        if (slot == 1 || slot == 3) && matches!(self.widget_at(slot), "span" | "strip") {
            return Rect::new(0.0, 0.0, 0.0, 0.0);
        }
        let (col, row) = (slot % 2, slot / 2);
        let x = WIDGET_MARGIN + col as f32 * (WIDGET_TILE + WIDGET_GAP);
        let y = WIDGET_MARGIN + row as f32 * (WIDGET_TILE + WIDGET_GAP);
        let w = if self.is_wide_slot(slot) {
            2.0 * WIDGET_TILE + WIDGET_GAP
        } else {
            WIDGET_TILE
        };
        let h = if self.is_strip_slot(slot) {
            WIDGET_TILE * 0.5 - 4.0
        } else {
            WIDGET_TILE
        };
        Rect::new(x, y, w, h)
    }

    pub fn tile_at_point(&self, pt: Point) -> Option<usize> {
        (0..4).find(|&i| {
            let k = self.widget_at(i);
            if k == "none" || k == "span" || k == "strip" {
                return false;
            }
            self.tile_rect(i).contains(pt)
        })
    }

    pub fn slot_at_point(&self, pt: Point) -> Option<usize> {
        (0..4).find(|&i| self.tile_rect(i).contains(pt))
    }

    pub fn has_live_lyrics(&self) -> bool {
        self.live.media_playing
            && (!self.live.media_lyric.is_empty() || !self.live.media_title.is_empty())
            && (0..4).any(|i| self.widget_at(i) == "media")
    }

    pub fn needs_frame(&self) -> bool {
        self.dirty || self.dragging
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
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
        self.mem = query_memory();
        self.disk = query_disk();
        self.last_poll = Instant::now();
    }

    pub fn check_periodic_tick(&mut self) -> bool {
        if self.last_poll.elapsed().as_secs() >= 5 {
            self.sample_telemetry();
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn set_items(&mut self, items: Vec<String>) -> bool {
        if self.items != items {
            self.items = items;
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn set_live_data(&mut self, live: WidgetLiveData) -> bool {
        if self.live != live {
            self.live = live;
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn set_position_and_offset(&mut self, mon: &MonitorInfo, position: String, offset: Option<(i32, i32)>) -> bool {
        if self.position != position || self.offset != offset {
            self.position = position;
            self.offset = offset;
            let scale = mon.scale().max(1.0);
            self.pos = Self::compute_pos(mon, self.size_px, scale, &self.position, self.offset);
            place_on_desktop(self.hwnd, Some(self.pos));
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

    pub fn paint(&mut self, mon: &MonitorInfo, look: &'static Look) {
        let scale = mon.scale().max(1.0);
        let size_dip = 2.0 * WIDGET_MARGIN + 2.0 * WIDGET_TILE + WIDGET_GAP;
        let size_px = (size_dip * scale).ceil() as i32;

        if let Some(gfx) = self.gfx.as_mut() {
            if size_px != self.size_px {
                self.size_px = size_px;
                let _ = gfx.set_surface(size_px, size_px);
            }
        }

        let widgets: [String; 4] = [
            self.widget_at(0).to_string(),
            self.widget_at(1).to_string(),
            self.widget_at(2).to_string(),
            self.widget_at(3).to_string(),
        ];
        let cpu = self.cpu;
        let mem = self.mem;
        let disk = self.disk;
        let live = self.live.clone();
        let pos = self.pos;

        let tile_rects: [Rect; 4] = [
            self.tile_rect(0),
            self.tile_rect(1),
            self.tile_rect(2),
            self.tile_rect(3),
        ];

        let Some(gfx) = self.gfx.as_mut() else { return };
        let dirty_rect = RECT { left: 0, top: 0, right: self.size_px, bottom: self.size_px };
        let Ok(mut c) = gfx.begin(dirty_rect) else { return };

        let t = clock::local_now();

        for i in 0..4 {
            let kind = &widgets[i];
            if kind == "none" || kind == "span" || kind == "strip" {
                continue;
            }
            let tr = tile_rects[i];

            // True Halo Island Liquid Glass / Theme card
            if look.material == halo_core::look::Material::Glass {
                Self::draw_glass_tile(&mut c, tr, look);
            } else {
                crate::pill::shape::draw_body(&mut c, tr, WIDGET_RADIUS, look.ground, Some(look.border));
            }

            match kind.as_str() {
                "clock" => Self::draw_analog_clock(&mut c, tr, &t, look),
                "digital_clock" => Self::draw_digital_clock(&mut c, tr, &t, look),
                "date" | "calendar" => Self::draw_date_tile(&mut c, tr, &t, look),
                "battery" => Self::draw_battery_tile(&mut c, tr, look),
                "system" => Self::draw_system_tile_stats(&mut c, tr, look, cpu, mem, disk),
                "fps" => Self::draw_fps_tile(&mut c, tr, look, &live, cpu, mem),
                "media" => Self::draw_media_tile(&mut c, tr, look, &live),
                "weather" => Self::draw_weather_tile(&mut c, tr, look, &live),
                "focus" => Self::draw_focus_tile(&mut c, tr, look, &live),
                "tasks" => Self::draw_tasks_tile(&mut c, tr, look, &live),
                "prayer" => Self::draw_prayer_tile(&mut c, tr, look, &live),
                _ => {}
            }
        }

        drop(c);
        let _ = gfx.end();
        let _ = gfx.present(pos.0, pos.1);
        self.dirty = false;

        if !self.dragging {
            place_on_desktop(self.hwnd, None);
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

    fn draw_analog_clock(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look) {
        let center = Point::new(tr.x + tr.w * 0.5, tr.y + tr.h * 0.5);
        let r = 62.0;
        let accent = look.accent.unwrap_or(ORANGE);

        // Dial markers
        for i in 0..12 {
            let a = i as f32 * PI / 6.0;
            let (sa, ca) = (a.sin(), -a.cos());
            let r0 = if i % 3 == 0 { r - 9.0 } else { r - 5.0 };
            let p0 = Point::new(center.x + r0 * sa, center.y + r0 * ca);
            let p1 = Point::new(center.x + r * sa, center.y + r * ca);
            let w = if i % 3 == 0 { 2.5 } else { 1.5 };
            let col = if i % 3 == 0 { look.ink.with_alpha(0.92) } else { look.ink.with_alpha(0.45) };
            c.line(p0, p1, col, w);
        }

        let hr = (t.hour % 12) as f32 + t.minute as f32 / 60.0;
        let min = t.minute as f32 + t.second as f32 / 60.0;
        let sec = t.second as f32;

        // Hands
        Self::draw_hand(c, center, hr * PI / 6.0, 36.0, 4.0, look.ink, 6.0);
        Self::draw_hand(c, center, min * PI / 30.0, 52.0, 2.5, look.ink, 8.0);
        Self::draw_hand(c, center, sec * PI / 30.0, 56.0, 1.5, accent, 12.0);

        c.fill_circle(center, 3.5, accent);
    }

    fn draw_hand(c: &mut Canvas<'_>, center: Point, angle: f32, len: f32, width: f32, col: Color, tail: f32) {
        let (sa, ca) = (angle.sin(), -angle.cos());
        let p0 = Point::new(center.x - tail * sa, center.y - tail * ca);
        let p1 = Point::new(center.x + len * sa, center.y + len * ca);
        c.line(p0, p1, col, width);
    }

    fn draw_digital_clock(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look) {
        let day_idx = (t.weekday() as usize).min(6);
        let m_idx = (t.month as usize).saturating_sub(1).min(11);
        let header = format!("{}, {} {}", DAYS[day_idx], t.day, MONTHS[m_idx]).to_uppercase();

        let head_st = TextStyle::new(10.0).weight(Weight::Bold).color(look.accent.unwrap_or(RED)).align(Align::Center);
        c.text(&header, Rect::new(tr.x + 8.0, tr.y + 24.0, tr.w - 16.0, 14.0), &head_st);

        let time_str = format!("{:02}:{:02}", t.hour, t.minute);
        let time_st = TextStyle::new(38.0).weight(Weight::Bold).color(look.ink).align(Align::Center);
        c.text(&time_str, Rect::new(tr.x + 8.0, tr.y + 54.0, tr.w - 16.0, 44.0), &time_st);

        let ampm = if t.hour >= 12 { "PM" } else { "AM" };
        let sec_str = format!("{:02}s  {}", t.second, ampm);
        let sec_st = TextStyle::new(12.0).weight(Weight::Medium).color(look.ink.with_alpha(0.66)).align(Align::Center);
        c.text(&sec_str, Rect::new(tr.x + 8.0, tr.y + 104.0, tr.w - 16.0, 16.0), &sec_st);
    }

    fn draw_date_tile(c: &mut Canvas<'_>, tr: Rect, t: &LocalDateTime, look: &Look) {
        let day_idx = (t.weekday() as usize).min(6);
        let m_idx = (t.month as usize).saturating_sub(1).min(11);

        let head_st = TextStyle::new(12.0).weight(Weight::Bold).color(look.accent.unwrap_or(RED)).align(Align::Center);
        c.text(DAYS[day_idx], Rect::new(tr.x + 8.0, tr.y + 24.0, tr.w - 16.0, 16.0), &head_st);

        let day_str = format!("{}", t.day);
        let day_st = TextStyle::new(56.0).weight(Weight::Regular).color(look.ink).align(Align::Center);
        c.text(&day_str, Rect::new(tr.x + 8.0, tr.y + 44.0, tr.w - 16.0, 60.0), &day_st);

        let mon_st = TextStyle::new(13.0).weight(Weight::Medium).color(look.ink.with_alpha(0.80)).align(Align::Center);
        c.text(MONTHS[m_idx], Rect::new(tr.x + 8.0, tr.y + 122.0, tr.w - 16.0, 18.0), &mon_st);
    }

    fn draw_battery_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look) {
        let (pct, plugged, charging) = query_power();
        let center = Point::new(tr.x + tr.w * 0.5, tr.y + tr.h * 0.44);
        let r = 46.0;
        let w = 11.0;

        let col = if pct <= 20 && !plugged { RED } else { GREEN };
        let track = look.ink.with_alpha(if look.light { 0.14 } else { 0.16 });
        c.ring(center, r, w, pct as f32 / 100.0, track, col);

        let pct_str = format!("{pct}%");
        let pct_st = TextStyle::new(24.0).weight(Weight::Semibold).color(look.ink).align(Align::Center);
        c.text(&pct_str, Rect::new(center.x - 40.0, center.y - 14.0, 80.0, 28.0), &pct_st);

        let state = if charging { "Charging" } else if plugged { "Power Adapter" } else { "Battery" };
        let state_st = TextStyle::new(10.0).weight(Weight::Medium).color(look.ink.with_alpha(0.66)).align(Align::Center);
        c.text(state, Rect::new(tr.x + 8.0, tr.y + 124.0, tr.w - 16.0, 16.0), &state_st);
    }

    fn draw_system_tile_stats(c: &mut Canvas<'_>, tr: Rect, look: &Look, cpu: f32, mem: f32, disk: f32) {
        let head_st = TextStyle::new(11.0).weight(Weight::Bold).color(look.ink.with_alpha(0.58));
        c.text("SYSTEM", Rect::new(tr.x + 16.0, tr.y + 16.0, 100.0, 14.0), &head_st);

        let pad = 16.0;
        let bw = tr.w - 2.0 * pad;
        let mut ry = tr.y + 40.0;

        let items = [
            ("CPU", cpu, BLUE),
            ("RAM", mem, PURPLE),
            ("SSD", disk, YELLOW),
        ];

        for (lbl, val, col) in items {
            let l_st = TextStyle::new(11.0).weight(Weight::Semibold).color(look.ink.with_alpha(0.88));
            c.text(lbl, Rect::new(tr.x + pad, ry, 60.0, 14.0), &l_st);

            let pct_s = format!("{:.0}%", (val * 100.0).round());
            let r_st = TextStyle::new(11.0).weight(Weight::Medium).color(look.ink.with_alpha(0.60)).align(Align::Right);
            c.text(&pct_s, Rect::new(tr.x + tr.w - pad - 60.0, ry, 60.0, 14.0), &r_st);

            let by = ry + 16.0;
            let bg_r = Rect::new(tr.x + pad, by, bw, 6.0);
            c.fill_rrect(bg_r, 3.0, look.ink.with_alpha(if look.light { 0.12 } else { 0.14 }));

            let bar_w = (bw * val).clamp(6.0, bw);
            let fg_r = Rect::new(tr.x + pad, by, bar_w, 6.0);
            c.fill_rrect(fg_r, 3.0, col);

            ry += 36.0;
        }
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

    fn draw_media_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let accent = look.accent.unwrap_or(Color::hex(0xFF375F));
        let wide = tr.w > WIDGET_TILE + 20.0;
        let status = if live.media_title.is_empty() {
            "MUSIC"
        } else if live.media_playing {
            "NOW PLAYING"
        } else {
            "PAUSED"
        };
        let head_st = TextStyle::new(9.5).weight(Weight::Bold).color(accent);

        if live.media_title.is_empty() {
            c.text(status, Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 14.0), &head_st);
            let empty_st = TextStyle::new(13.0).weight(Weight::Semibold).color(look.ink.with_alpha(0.75)).align(Align::Center);
            c.text("No media", Rect::new(tr.x + 12.0, tr.y + 62.0, tr.w - 24.0, 20.0), &empty_st);
            let sub_st = TextStyle::new(10.5).color(look.ink.with_alpha(0.52)).align(Align::Center);
            c.text("Play a song for live karaoke lyrics", Rect::new(tr.x + 12.0, tr.y + 84.0, tr.w - 24.0, 16.0), &sub_st);
            return;
        }

        let track_col = if look.light { Color::black(0.12) } else { Color::white(0.14) };
        let glow_col = accent.with_alpha(0.38);
        let strip = tr.h < WIDGET_TILE - 20.0;

        if strip {
            // 4x1 Slim Karaoke Strip
            let title_st = TextStyle::new(11.5).weight(Weight::Bold).color(accent);
            c.text(&format!("♪ {}", live.media_title), Rect::new(tr.x + 16.0, tr.y + 12.0, 110.0, 18.0), &title_st);
            let lyr = if live.media_lyric.is_empty() { &live.media_artist } else { &live.media_lyric };
            let lr = Rect::new(tr.x + 132.0, tr.y + 10.0, tr.w - 148.0, 44.0);
            let glow_st = TextStyle::new(13.0).weight(Weight::Bold).color(glow_col).wrap();
            c.text(lyr, Rect::new(lr.x, lr.y + 1.0, lr.w, lr.h), &glow_st);
            let cur_st = TextStyle::new(13.0).weight(Weight::Bold).color(look.ink).wrap();
            c.text(lyr, lr, &cur_st);
            let bar = Rect::new(tr.x + 16.0, tr.bottom() - 12.0, tr.w - 32.0, 3.0);
            c.fill_rrect(bar, 1.5, track_col);
            let fill_w = (bar.w * live.media_progress.clamp(0.0, 1.0)).max(4.0);
            c.fill_rrect(Rect::new(bar.x, bar.y, fill_w, bar.h), 1.5, accent);
            return;
        }

        if wide {
            // 2x1 Wide Karaoke Layout: Left = track info + progress, Right = 3-line glowing lyrics
            let left_w = 132.0;
            c.text(status, Rect::new(tr.x + 16.0, tr.y + 16.0, left_w, 14.0), &head_st);
            let title_st = TextStyle::new(14.0).weight(Weight::Bold).color(look.ink).wrap();
            c.text(&live.media_title, Rect::new(tr.x + 16.0, tr.y + 36.0, left_w, 42.0), &title_st);
            let artist_st = TextStyle::new(11.0).color(look.ink.with_alpha(0.65));
            c.text(&live.media_artist, Rect::new(tr.x + 16.0, tr.y + 82.0, left_w, 18.0), &artist_st);

            let bar = Rect::new(tr.x + 16.0, tr.y + 138.0, left_w, 4.0);
            c.fill_rrect(bar, 2.0, track_col);
            let fill_w = (bar.w * live.media_progress.clamp(0.0, 1.0)).max(4.0);
            c.fill_rrect(Rect::new(bar.x, bar.y, fill_w, bar.h), 2.0, accent);

            // Right lyrics column (no background box, pure text + glow on active line)
            let lx = tr.x + left_w + 28.0;
            let lw = tr.w - left_w - 44.0;
            if live.media_lyric.is_empty() {
                let empty_st = TextStyle::new(11.5).weight(Weight::Semibold).color(look.ink.with_alpha(0.45)).align(Align::Center).wrap();
                c.text("♪ Synced lyrics will appear here", Rect::new(lx, tr.y + 56.0, lw, 40.0), &empty_st);
            } else {
                if !live.media_lyric_prev.is_empty() {
                    let prev_st = TextStyle::new(10.5).color(look.ink.with_alpha(0.35));
                    c.text(&live.media_lyric_prev, Rect::new(lx, tr.y + 18.0, lw, 18.0), &prev_st);
                }
                let cur_r = Rect::new(lx, tr.y + 42.0, lw, 68.0);
                let glow_st = TextStyle::new(13.5).weight(Weight::Bold).color(glow_col).wrap();
                c.text(&live.media_lyric, Rect::new(cur_r.x, cur_r.y + 1.0, cur_r.w, cur_r.h), &glow_st);
                c.text(&live.media_lyric, Rect::new(cur_r.x + 1.0, cur_r.y, cur_r.w, cur_r.h), &glow_st);
                let cur_st = TextStyle::new(13.5).weight(Weight::Bold).color(look.ink).wrap();
                c.text(&live.media_lyric, cur_r, &cur_st);

                if !live.media_lyric_next.is_empty() {
                    let next_st = TextStyle::new(10.5).color(look.ink.with_alpha(0.40));
                    c.text(&live.media_lyric_next, Rect::new(lx, tr.bottom() - 32.0, lw, 18.0), &next_st);
                }
            }
            return;
        }

        // 1x1 Compact Karaoke Layout (clean text + glow, no background box)
        c.text(status, Rect::new(tr.x + 14.0, tr.y + 14.0, tr.w - 28.0, 14.0), &head_st);
        let title_st = TextStyle::new(13.0).weight(Weight::Bold).color(look.ink);
        c.text(&live.media_title, Rect::new(tr.x + 14.0, tr.y + 30.0, tr.w - 28.0, 18.0), &title_st);
        let artist_st = TextStyle::new(10.5).color(look.ink.with_alpha(0.62));
        c.text(&live.media_artist, Rect::new(tr.x + 14.0, tr.y + 48.0, tr.w - 28.0, 14.0), &artist_st);

        if live.media_lyric.is_empty() {
            let lyr_st = TextStyle::new(10.5).weight(Weight::Semibold).color(look.ink.with_alpha(0.45)).wrap();
            c.text("♪ Lyrics ready when synced", Rect::new(tr.x + 14.0, tr.y + 74.0, tr.w - 28.0, 40.0), &lyr_st);
        } else {
            let cur_r = Rect::new(tr.x + 14.0, tr.y + 70.0, tr.w - 28.0, 44.0);
            let glow_st = TextStyle::new(12.0).weight(Weight::Bold).color(glow_col).wrap();
            c.text(&live.media_lyric, Rect::new(cur_r.x, cur_r.y + 1.0, cur_r.w, cur_r.h), &glow_st);
            let cur_st = TextStyle::new(12.0).weight(Weight::Bold).color(look.ink).wrap();
            c.text(&live.media_lyric, cur_r, &cur_st);
            if !live.media_lyric_next.is_empty() {
                let next_st = TextStyle::new(9.5).color(look.ink.with_alpha(0.40));
                c.text(&live.media_lyric_next, Rect::new(tr.x + 14.0, tr.y + 116.0, tr.w - 28.0, 16.0), &next_st);
            }
        }

        // Progress bar
        let bar = Rect::new(tr.x + 14.0, tr.y + 142.0, tr.w - 28.0, 4.0);
        c.fill_rrect(bar, 2.0, track_col);
        let fill_w = (bar.w * live.media_progress.clamp(0.0, 1.0)).max(4.0);
        c.fill_rrect(Rect::new(bar.x, bar.y, fill_w, bar.h), 2.0, accent);
    }

    fn draw_weather_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let accent = look.accent.unwrap_or(BLUE);
        let wide = tr.w > WIDGET_TILE + 20.0;
        let head_st = TextStyle::new(10.0).weight(Weight::Bold).color(accent);
        let city = if live.weather_city.is_empty() { "WEATHER" } else { &live.weather_city };
        c.text(city, Rect::new(tr.x + 16.0, tr.y + 16.0, tr.w - 32.0, 15.0), &head_st);

        let temp_txt = live
            .weather_temp_c
            .map(|t| format!("{t}°"))
            .unwrap_or_else(|| "—°".to_string());
        let strip = tr.h < WIDGET_TILE - 20.0;
        let desc = if live.weather_desc.is_empty() { "Waiting for weather" } else { &live.weather_desc };
        if strip {
            let temp_st = TextStyle::new(30.0).weight(Weight::Regular).color(look.ink);
            c.text(&temp_txt, Rect::new(tr.x + 16.0, tr.y + 32.0, 80.0, 36.0), &temp_st);
            let desc_st = TextStyle::new(13.5).weight(Weight::Semibold).color(look.ink.with_alpha(0.88));
            c.text(desc, Rect::new(tr.x + 104.0, tr.y + 38.0, tr.w - 120.0, 24.0), &desc_st);
            return;
        }
        let temp_st = TextStyle::new(if wide { 56.0 } else { 46.0 }).weight(Weight::Regular).color(look.ink);
        if wide {
            c.text(&temp_txt, Rect::new(tr.x + 16.0, tr.y + 42.0, 130.0, 64.0), &temp_st);
            let desc_st = TextStyle::new(16.0).weight(Weight::Semibold).color(look.ink.with_alpha(0.90)).wrap();
            c.text(desc, Rect::new(tr.x + 154.0, tr.y + 52.0, tr.w - 170.0, 52.0), &desc_st);
            let sub_st = TextStyle::new(11.0).color(look.ink.with_alpha(0.55));
            c.text("Live local conditions", Rect::new(tr.x + 154.0, tr.y + 112.0, tr.w - 170.0, 18.0), &sub_st);
        } else {
            c.text(&temp_txt, Rect::new(tr.x + 14.0, tr.y + 42.0, tr.w - 28.0, 52.0), &temp_st);
            let desc_st = TextStyle::new(12.5).weight(Weight::Semibold).color(look.ink.with_alpha(0.84));
            c.text(desc, Rect::new(tr.x + 14.0, tr.y + 108.0, tr.w - 28.0, 18.0), &desc_st);
        }
    }

    fn draw_focus_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let accent = if live.focus_active { ORANGE } else { look.accent.unwrap_or(ORANGE) };
        let head_st = TextStyle::new(10.0).weight(Weight::Bold).color(accent);
        let phase = if live.focus_phase.is_empty() { "FOCUS TIMER" } else { &live.focus_phase };
        c.text(phase, Rect::new(tr.x + 14.0, tr.y + 16.0, tr.w - 28.0, 15.0), &head_st);

        let mins = live.focus_secs / 60;
        let secs = live.focus_secs % 60;
        let clock_str = format!("{mins:02}:{secs:02}");
        let big_st = TextStyle::new(36.0).weight(Weight::Bold).color(look.ink).align(Align::Center);
        c.text(&clock_str, Rect::new(tr.x + 8.0, tr.y + 52.0, tr.w - 16.0, 42.0), &big_st);

        let st_txt = if live.focus_active { "Session active" } else { "Ready to focus" };
        let sub_st = TextStyle::new(11.0).color(look.ink.with_alpha(0.66)).align(Align::Center);
        c.text(st_txt, Rect::new(tr.x + 8.0, tr.y + 102.0, tr.w - 16.0, 16.0), &sub_st);

        let bar = Rect::new(tr.x + 16.0, tr.y + 132.0, tr.w - 32.0, 6.0);
        let track = if look.light { Color::black(0.12) } else { Color::white(0.14) };
        c.fill_rrect(bar, 3.0, track);
        if live.focus_frac > 0.01 {
            c.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * live.focus_frac.clamp(0.0, 1.0)).max(6.0), bar.h), 3.0, accent);
        }
    }

    fn draw_tasks_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let accent = look.accent.unwrap_or(PURPLE);
        let head_st = TextStyle::new(10.0).weight(Weight::Bold).color(accent);
        c.text("TASKS", Rect::new(tr.x + 14.0, tr.y + 15.0, 80.0, 14.0), &head_st);

        let cnt = format!("{} open", live.tasks_open);
        let cnt_st = TextStyle::new(10.0).weight(Weight::Semibold).color(look.ink.with_alpha(0.62)).align(Align::Right);
        c.text(&cnt, Rect::new(tr.right() - 74.0, tr.y + 15.0, 60.0, 14.0), &cnt_st);

        if live.tasks_preview.is_empty() {
            let ok_st = TextStyle::new(13.0).weight(Weight::Semibold).color(GREEN).align(Align::Center);
            c.text("All caught up", Rect::new(tr.x + 12.0, tr.y + 68.0, tr.w - 24.0, 20.0), &ok_st);
            return;
        }

        let row_bg = if look.light { Color::black(0.05) } else { Color::white(0.07) };
        let row_st = TextStyle::new(11.0).weight(Weight::Medium).color(look.ink);
        for (i, task) in live.tasks_preview.iter().take(3).enumerate() {
            let rr = Rect::new(tr.x + 12.0, tr.y + 38.0 + i as f32 * 38.0, tr.w - 24.0, 32.0);
            c.fill_rrect(rr, 9.0, row_bg);
            c.fill_circle(Point::new(rr.x + 11.0, rr.y + rr.h * 0.5), 3.0, accent);
            c.text(task, Rect::new(rr.x + 20.0, rr.y + 8.0, rr.w - 26.0, 16.0), &row_st);
        }
    }

    fn draw_prayer_tile(c: &mut Canvas<'_>, tr: Rect, look: &Look, live: &WidgetLiveData) {
        let teal = Color::hex(0x30B0A0);
        let head_st = TextStyle::new(10.0).weight(Weight::Bold).color(teal);
        c.text("PRAYER TIMES", Rect::new(tr.x + 14.0, tr.y + 15.0, tr.w - 28.0, 14.0), &head_st);

        if live.prayer_name.is_empty() {
            let sub_st = TextStyle::new(11.5).color(look.ink.with_alpha(0.60)).align(Align::Center);
            c.text("Enable Prayer add-on", Rect::new(tr.x + 12.0, tr.y + 68.0, tr.w - 24.0, 20.0), &sub_st);
            return;
        }

        let name_st = TextStyle::new(15.0).weight(Weight::Bold).color(look.ink);
        c.text(&live.prayer_name, Rect::new(tr.x + 14.0, tr.y + 38.0, tr.w - 28.0, 20.0), &name_st);

        let time_st = TextStyle::new(32.0).weight(Weight::Bold).color(teal);
        c.text(&live.prayer_time, Rect::new(tr.x + 14.0, tr.y + 62.0, tr.w - 28.0, 38.0), &time_st);

        let in_st = TextStyle::new(11.0).weight(Weight::Medium).color(look.ink.with_alpha(0.75));
        c.text(&live.prayer_in, Rect::new(tr.x + 14.0, tr.y + 108.0, tr.w - 28.0, 16.0), &in_st);

        if !live.prayer_place.is_empty() {
            let pl_st = TextStyle::new(10.0).color(look.ink.with_alpha(0.52));
            c.text(&live.prayer_place, Rect::new(tr.x + 14.0, tr.y + 128.0, tr.w - 28.0, 14.0), &pl_st);
        }
    }

    pub fn handle_message(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM, mon: &MonitorInfo) -> (Option<LRESULT>, Option<WidgetsAction>) {
        let scale = mon.scale().max(1.0);
        let dip_pt = |lp: LPARAM| -> Point {
            let px = (lp.0 & 0xFFFF) as i16 as f32;
            let py = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
            Point::new(px / scale, py / scale)
        };

        match msg {
            WM_LBUTTONDOWN => {
                let pt = dip_pt(lp);
                if self.tile_at_point(pt).is_some() {
                    let mut p = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut p);
                        let _ = SetCapture(hwnd);
                    }
                    self.dragging = true;
                    self.drag_start = (p.x, p.y);
                    self.initial_pos = self.pos;
                    return (Some(LRESULT(0)), None);
                }
            }
            WM_MOUSEMOVE => {
                if self.dragging {
                    let mut p = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut p);
                    }
                    let dx = p.x - self.drag_start.0;
                    let dy = p.y - self.drag_start.1;
                    self.pos = (self.initial_pos.0 + dx, self.initial_pos.1 + dy);
                    place_on_desktop(self.hwnd, Some(self.pos));
                    self.dirty = true;
                    return (Some(LRESULT(0)), None);
                }
            }
            WM_LBUTTONUP => {
                if self.dragging {
                    self.dragging = false;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    let mut p = POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut p);
                    }
                    let moved = (p.x - self.drag_start.0).abs() > 4 || (p.y - self.drag_start.1).abs() > 4;
                    if moved {
                        let act = self.snap_or_save_drag(mon);
                        return (Some(LRESULT(0)), act);
                    }
                }

                let pt = dip_pt(lp);
                if let Some(slot) = self.tile_at_point(pt) {
                    match self.widget_at(slot) {
                        "clock" | "digital_clock" => crate::shell::open_system_uri("ms-clock:"),
                        "date" | "calendar" => crate::shell::open_system_uri("outlookcal:"),
                        "battery" => crate::shell::open_system_uri("ms-settings:batterysaver"),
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
                let mut client_pt = p;
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut client_pt);
                }
                let dip = Point::new(client_pt.x as f32 / scale, client_pt.y as f32 / scale);
                let slot = self.slot_at_point(dip).unwrap_or(0);
                let act = self.show_context_menu(p, slot, mon);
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
                if self.tile_at_point(dip).is_some() {
                    return (Some(LRESULT(HTCLIENT as isize)), None);
                } else {
                    return (Some(LRESULT(HTTRANSPARENT as isize)), None);
                }
            }
            _ => {}
        }

        (None, None)
    }

    fn snap_or_save_drag(&mut self, mon: &MonitorInfo) -> Option<WidgetsAction> {
        let scale = mon.scale().max(1.0);
        let wa = mon.work;
        let margin_gap = ((20.0 - WIDGET_MARGIN) * scale) as i32;
        let top_gap = ((16.0 - WIDGET_MARGIN) * scale) as i32;

        let tr = (wa.right - margin_gap - self.size_px, wa.top + top_gap);
        let tl = (wa.left + margin_gap, wa.top + top_gap);
        let br = (wa.right - margin_gap - self.size_px, wa.bottom - margin_gap - self.size_px);
        let bl = (wa.left + margin_gap, wa.bottom - margin_gap - self.size_px);

        let thresh = 80.0 * scale;
        let dist = |p1: (i32, i32), p2: (i32, i32)| {
            let dx = (p1.0 - p2.0) as f32;
            let dy = (p1.1 - p2.1) as f32;
            (dx * dx + dy * dy).sqrt()
        };

        if dist(self.pos, tr) < thresh {
            self.pos = tr;
            self.position = "top-right".into();
            self.offset = None;
        } else if dist(self.pos, tl) < thresh {
            self.pos = tl;
            self.position = "top-left".into();
            self.offset = None;
        } else if dist(self.pos, br) < thresh {
            self.pos = br;
            self.position = "bottom-right".into();
            self.offset = None;
        } else if dist(self.pos, bl) < thresh {
            self.pos = bl;
            self.position = "bottom-left".into();
            self.offset = None;
        } else {
            self.position = "custom".into();
            let max_x = (wa.right - self.size_px).max(wa.left);
            let max_y = (wa.bottom - self.size_px).max(wa.top);
            self.pos = (self.pos.0.clamp(wa.left, max_x), self.pos.1.clamp(wa.top, max_y));
            self.offset = Some(self.pos);
        }

        place_on_desktop(self.hwnd, Some(self.pos));
        self.dirty = true;

        Some(WidgetsAction::SaveLayout {
            items: self.items.clone(),
            position: self.position.clone(),
            offset: self.offset,
        })
    }

    fn show_context_menu(&mut self, pt: POINT, slot: usize, mon: &MonitorInfo) -> Option<WidgetsAction> {
        let cur_kind = self.widget_at(slot).to_string();
        let cur_pos = self.position.clone();
        let slot_name = match slot {
            0 => "Top Left",
            1 => "Top Right",
            2 => "Bottom Left",
            3 => "Bottom Right",
            _ => "Tile",
        };
        let slot_label = format!("Tile {} - {} ({})", slot + 1, slot_name, widget_catalog_label(&cur_kind));

        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let mut cmds: Vec<(usize, Box<dyn FnOnce(&mut DockWidgets, &MonitorInfo) -> Option<WidgetsAction>>)> = Vec::new();
            let mut next_id = 1usize;

            let mut push_item = |label: &str, checked: bool, enabled: bool, f: Box<dyn FnOnce(&mut DockWidgets, &MonitorInfo) -> Option<WidgetsAction>>| {
                let id = next_id;
                next_id += 1;
                let w: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
                let mut flags = MF_STRING;
                if checked {
                    flags |= MF_CHECKED;
                }
                if !enabled {
                    flags |= MF_DISABLED | MF_GRAYED;
                }
                let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
                cmds.push((id, f));
            };

            push_item(&slot_label, false, false, Box::new(|_, _| None));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            if slot == 0 || slot == 2 {
                let is_strip = self.is_strip_slot(slot);
                let is_wide = self.is_wide_slot(slot) && !is_strip;
                let is_compact = !self.is_wide_slot(slot);
                let set_size = |val: &'static str| -> Box<dyn FnOnce(&mut DockWidgets, &MonitorInfo) -> Option<WidgetsAction>> {
                    let partner = slot + 1;
                    Box::new(move |w, _| {
                        while w.items.len() <= partner {
                            w.items.push("none".into());
                        }
                        w.items[partner] = val.into();
                        w.dirty = true;
                        Some(WidgetsAction::SaveLayout {
                            items: w.items.clone(),
                            position: w.position.clone(),
                            offset: w.offset,
                        })
                    })
                };
                push_item("Size: 2×2 (Compact)", is_compact, true, set_size("none"));
                push_item("Size: 4×2 (Wide)", is_wide, true, set_size("span"));
                push_item("Size: 4×1 (Slim Strip)", is_strip, true, set_size("strip"));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }

            let set_widget = |kind: &'static str| -> Box<dyn FnOnce(&mut DockWidgets, &MonitorInfo) -> Option<WidgetsAction>> {
                Box::new(move |w, _| {
                    while w.items.len() <= slot {
                        w.items.push("none".into());
                    }
                    w.items[slot] = kind.into();
                    w.dirty = true;
                    Some(WidgetsAction::SaveLayout {
                        items: w.items.clone(),
                        position: w.position.clone(),
                        offset: w.offset,
                    })
                })
            };

            let norm_cur = if cur_kind == "calendar" { "date" } else { cur_kind.as_str() };
            for &(id, label) in WIDGET_CATALOG {
                push_item(label, norm_cur == id, true, set_widget(id));
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let set_pos = |p: &'static str| -> Box<dyn FnOnce(&mut DockWidgets, &MonitorInfo) -> Option<WidgetsAction>> {
                Box::new(move |w, mon| {
                    w.position = p.into();
                    w.offset = None;
                    let scale = mon.scale().max(1.0);
                    w.pos = Self::compute_pos(mon, w.size_px, scale, &w.position, None);
                    place_on_desktop(w.hwnd, Some(w.pos));
                    w.dirty = true;
                    Some(WidgetsAction::SaveLayout {
                        items: w.items.clone(),
                        position: w.position.clone(),
                        offset: None,
                    })
                })
            };

            push_item("Snap: Top Right", cur_pos == "top-right", true, set_pos("top-right"));
            push_item("Snap: Top Left", cur_pos == "top-left", true, set_pos("top-left"));
            push_item("Snap: Bottom Right", cur_pos == "bottom-right", true, set_pos("bottom-right"));
            push_item("Snap: Bottom Left", cur_pos == "bottom-left", true, set_pos("bottom-left"));

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            push_item("Reset Widgets Layout", false, true, Box::new(|w, mon| {
                w.items = vec!["clock".into(), "date".into(), "battery".into(), "system".into()];
                w.position = "top-right".into();
                w.offset = None;
                let scale = mon.scale().max(1.0);
                w.pos = Self::compute_pos(mon, w.size_px, scale, &w.position, None);
                place_on_desktop(w.hwnd, Some(w.pos));
                w.dirty = true;
                Some(WidgetsAction::SaveLayout {
                    items: w.items.clone(),
                    position: w.position.clone(),
                    offset: None,
                })
            }));

            push_item("Widget Settings…", false, true, Box::new(|_, _| Some(WidgetsAction::OpenSettings)));

            let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, self.hwnd, None);
            let _ = DestroyMenu(menu);

            if chosen.0 > 0 {
                if let Some((_, f)) = cmds.into_iter().find(|(id, _)| *id == chosen.0 as usize) {
                    return f(self, mon);
                }
            }
        }
        None
    }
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
    fn test_dock_widgets_positions_and_anchors() {
        let mon = MonitorInfo {
            handle: 1,
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1040 },
            dpi: 96,
        };
        let scale = 1.0;
        let size_px = 350;

        let tr = DockWidgets::compute_pos(&mon, size_px, scale, "top-right", None);
        let tl = DockWidgets::compute_pos(&mon, size_px, scale, "top-left", None);
        let br = DockWidgets::compute_pos(&mon, size_px, scale, "bottom-right", None);
        let bl = DockWidgets::compute_pos(&mon, size_px, scale, "bottom-left", None);

        assert!(tr.0 > tl.0);
        assert_eq!(tr.1, tl.1);
        assert!(br.1 > tr.1);
        assert_eq!(br.0, tr.0);
        assert_eq!(bl.0, tl.0);
        assert_eq!(bl.1, br.1);
    }
}
