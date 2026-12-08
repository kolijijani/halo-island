//! Floating Screenshot Preview Pop-up (`Halo.ScreenshotPopup`).
//!
//! Appears briefly in the bottom-right corner whenever a new screenshot bitmap
//! lands on the clipboard (event-driven via `WM_CLIPBOARDUPDATE`, 0% idle CPU).
//! Lets the user immediately inspect the capture and Save PNG, Pin to Shelf,
//! Open, or Dismiss. Dropping the popup immediately frees the full-resolution
//! RGBA buffer so idle memory returns to zero.

use crate::dock::{dock_glass_params, register_class};
use crate::gfx::{Gfx, HitMask, Image, ImageData, SharedD3d, TextStyle, Weight};
use crate::icons::Icon;
use crate::services::clipboard::{make_thumbnail_pbgra, ClipboardImage};
use crate::window::MonitorInfo;
use halo_core::geom::{Color, Point, Rect};
use halo_core::look::{self, Look};
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const SCREENSHOT_POPUP_CLASS: PCWSTR = w!("Halo.ScreenshotPopup");
const WM_MOUSELEAVE: u32 = 0x02A3;

const SNIP_TOAST_PRIMARY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\Microsoft.ScreenSketch_8wekyb3d8bbwe!App");
const SNIP_TOAST_CBS: PCWSTR = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\MicrosoftWindows.Client.CBS_cw5n1h2txyewy!ScreenClipping"
);
const SNIP_TOAST_SYS: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\Windows.SystemToast.ScreenClip");
const VAL_ENABLED: PCWSTR = w!("Enabled");
const VAL_PREV_ENABLED: PCWSTR = w!("HaloPrevEnabled");
const ABSENT_SENTINEL: u32 = 0xFFFF_FFFF;

/// Suppress Windows Snipping Tool's duplicate bottom-right toast banner while Halo Island's
/// Screenshot Preview Pop-up is active, restoring the user's exact prior setting on exit.
pub fn set_system_snip_toast_suppressed(suppress: bool) {
    if crate::autostart::packaged() {
        return;
    }
    suppress_or_restore_key(SNIP_TOAST_PRIMARY, true, suppress);
    suppress_or_restore_key(SNIP_TOAST_CBS, false, suppress);
    suppress_or_restore_key(SNIP_TOAST_SYS, false, suppress);
}

fn suppress_or_restore_key(subkey: PCWSTR, create_if_missing: bool, suppress: bool) {
    unsafe {
        let mut key = HKEY::default();
        let opened = if suppress && create_if_missing {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey,
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut key,
                None,
            )
            .is_ok()
        } else {
            RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ | KEY_WRITE, &mut key).is_ok()
        };
        if !opened || key.is_invalid() {
            return;
        }
        if suppress {
            if read_reg_dword(key, VAL_PREV_ENABLED).is_none() {
                let prev = read_reg_dword(key, VAL_ENABLED).unwrap_or(ABSENT_SENTINEL);
                write_reg_dword(key, VAL_PREV_ENABLED, prev);
            }
            write_reg_dword(key, VAL_ENABLED, 0);
        } else if let Some(prev) = read_reg_dword(key, VAL_PREV_ENABLED) {
            if prev == ABSENT_SENTINEL {
                let _ = RegDeleteValueW(key, VAL_ENABLED);
            } else {
                write_reg_dword(key, VAL_ENABLED, prev);
            }
            let _ = RegDeleteValueW(key, VAL_PREV_ENABLED);
        }
        let _ = RegCloseKey(key);
    }
}

unsafe fn read_reg_dword(key: HKEY, name: PCWSTR) -> Option<u32> {
    let mut val = 0u32;
    let mut ty = REG_DWORD;
    let mut size = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        RegQueryValueExW(
            key,
            name,
            None,
            Some(&mut ty),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        )
    }
    .is_ok();
    (ok && ty == REG_DWORD && size == 4).then_some(val)
}

unsafe fn write_reg_dword(key: HKEY, name: PCWSTR, val: u32) {
    let bytes = val.to_ne_bytes();
    let _ = unsafe { RegSetValueExW(key, name, 0, REG_DWORD, Some(&bytes)) };
}

const POPUP_W: f32 = 288.0;
const POPUP_H: f32 = 236.0;
const OUTER_R: f32 = 18.0;
const PAD: f32 = 12.0;
const HDR_H: f32 = 24.0;
const PREVIEW_H: f32 = 144.0;
const BTN_H: f32 = 28.0;
const MARGIN_RIGHT: f32 = 16.0;
const MARGIN_BOTTOM_NO_DOCK: f32 = 18.0;
const MARGIN_BOTTOM_DOCK: f32 = 90.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotHit {
    Close,
    Preview,
    Save,
    PinShelf,
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotAction {
    None,
    RequestFrame,
    MouseEnter,
    MouseLeave,
    Save,
    PinShelf,
    Open,
    Dismiss,
}

pub fn register(wndproc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT) -> Result<()> {
    register_class(SCREENSHOT_POPUP_CLASS, wndproc)
}

pub fn popup_surface_rect(mon: &MonitorInfo, dock_enabled: bool) -> (i32, i32, i32, i32) {
    let scale = mon.dpi as f32 / 96.0;
    let w = (POPUP_W * scale).round() as i32;
    let h = (POPUP_H * scale).round() as i32;
    let margin_r = (MARGIN_RIGHT * scale).round() as i32;
    let margin_b = (if dock_enabled { MARGIN_BOTTOM_DOCK } else { MARGIN_BOTTOM_NO_DOCK } * scale).round() as i32;
    let x = (mon.work.right - w - margin_r).max(mon.work.left + 8);
    let y = (mon.work.bottom - h - margin_b).max(mon.work.top + 8);
    (x, y, w, h)
}

fn close_btn_rect(surf: Rect) -> Rect {
    Rect::new(surf.right() - PAD - 22.0, surf.y + PAD, 22.0, 22.0)
}

fn preview_well_rect(surf: Rect) -> Rect {
    Rect::new(surf.x + PAD, surf.y + PAD + HDR_H + 6.0, surf.w - PAD * 2.0, PREVIEW_H)
}

fn action_rects(surf: Rect) -> (Rect, Rect, Rect) {
    let y = surf.bottom() - PAD - BTN_H;
    let total_w = surf.w - PAD * 2.0;
    let gap = 6.0;
    let open_w = 56.0;
    let rem = total_w - open_w - gap * 2.0;
    let save_w = (rem * 0.48).floor();
    let shelf_w = rem - save_w;
    let save_r = Rect::new(surf.x + PAD, y, save_w, BTN_H);
    let shelf_r = Rect::new(save_r.right() + gap, y, shelf_w, BTN_H);
    let open_r = Rect::new(shelf_r.right() + gap, y, open_w, BTN_H);
    (save_r, shelf_r, open_r)
}

pub fn hit_test(surf: Rect, pt: Point) -> Option<ShotHit> {
    if close_btn_rect(surf).contains(pt) {
        return Some(ShotHit::Close);
    }
    if preview_well_rect(surf).contains(pt) {
        return Some(ShotHit::Preview);
    }
    let (save_r, shelf_r, open_r) = action_rects(surf);
    if save_r.contains(pt) {
        return Some(ShotHit::Save);
    }
    if shelf_r.contains(pt) {
        return Some(ShotHit::PinShelf);
    }
    if open_r.contains(pt) {
        return Some(ShotHit::Open);
    }
    None
}

fn fit_aspect(bounds: Rect, src_w: u32, src_h: u32) -> Rect {
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let scale = (bounds.w / sw).min(bounds.h / sh);
    let w = (sw * scale).min(bounds.w);
    let h = (sh * scale).min(bounds.h);
    Rect::new(bounds.x + (bounds.w - w) * 0.5, bounds.y + (bounds.h - h) * 0.5, w, h)
}

/// Format a deterministic screenshot filename from local wall-clock parts.
pub fn format_filename(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> String {
    format!("Halo-{year:04}{month:02}{day:02}-{hour:02}{min:02}{sec:02}.png")
}

pub struct ScreenshotPopup {
    gfx: Option<Gfx>,
    pub hwnd: HWND,
    at: (i32, i32, i32, i32),
    dpi: u32,
    look: &'static Look,
    image: ClipboardImage,
    thumb: Image,
    hovered: Option<ShotHit>,
    tracking: bool,
    shown: bool,
    dirty: bool,
}

impl Drop for ScreenshotPopup {
    fn drop(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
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

impl ScreenshotPopup {
    pub fn open(
        mon: &MonitorInfo,
        dock_enabled: bool,
        image: ClipboardImage,
        look: &'static Look,
        shared: Option<SharedD3d>,
    ) -> Result<Self> {
        let (x, y, w, h) = popup_surface_rect(mon, dock_enabled);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                SCREENSHOT_POPUP_CLASS,
                w!("Halo Screenshot Preview"),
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
        let (tw, th, px) = make_thumbnail_pbgra(&image, 480, 280);
        let thumb = ImageData::new(tw, th, px);
        Ok(Self {
            gfx: Some(gfx),
            hwnd,
            at: (x, y, w, h),
            dpi: mon.dpi,
            look,
            image,
            thumb,
            hovered: None,
            tracking: false,
            shown: false,
            dirty: true,
        })
    }

    pub fn replace_image(&mut self, mon: &MonitorInfo, dock_enabled: bool, image: ClipboardImage) {
        let (tw, th, px) = make_thumbnail_pbgra(&image, 480, 280);
        self.thumb = ImageData::new(tw, th, px);
        self.image = image;
        let next = popup_surface_rect(mon, dock_enabled);
        if next != self.at {
            self.at = next;
            self.dpi = mon.dpi;
            if let Some(g) = self.gfx.as_mut() {
                g.set_dpi(mon.dpi as f32);
            }
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    next.0,
                    next.1,
                    next.2,
                    next.3,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        self.dirty = true;
    }

    pub fn set_look(&mut self, look: &'static Look) -> bool {
        if std::ptr::eq(self.look, look) {
            return false;
        }
        self.look = look;
        self.dirty = true;
        true
    }

    pub fn image(&self) -> &ClipboardImage {
        &self.image
    }

    pub fn needs_frame(&self) -> bool {
        self.dirty || !self.shown
    }

    fn scale(&self) -> f32 {
        (self.dpi as f32 / 96.0).max(1.0)
    }

    fn surface_dip(&self) -> Rect {
        let s = self.scale();
        Rect::new(0.0, 0.0, self.at.2 as f32 / s, self.at.3 as f32 / s)
    }

    fn to_dip(&self, lp: LPARAM) -> Point {
        let s = self.scale();
        let x = (lp.0 & 0xffff) as i16 as f32 / s;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / s;
        Point::new(x, y)
    }

    pub fn handle_message(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> (Option<LRESULT>, ShotAction) {
        if hwnd != self.hwnd {
            return (None, ShotAction::None);
        }
        match msg {
            WM_MOUSEACTIVATE => (Some(LRESULT(MA_NOACTIVATE as isize)), ShotAction::None),
            WM_MOUSEMOVE => {
                let was_tracking = self.tracking;
                if !self.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    self.tracking = true;
                }
                let hit = hit_test(self.surface_dip(), self.to_dip(lp));
                if hit != self.hovered {
                    self.hovered = hit;
                    self.dirty = true;
                    return (
                        Some(LRESULT(0)),
                        if !was_tracking { ShotAction::MouseEnter } else { ShotAction::RequestFrame },
                    );
                }
                (Some(LRESULT(0)), if !was_tracking { ShotAction::MouseEnter } else { ShotAction::None })
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.hovered.take().is_some() {
                    self.dirty = true;
                }
                (Some(LRESULT(0)), ShotAction::MouseLeave)
            }
            WM_LBUTTONUP => {
                let act = match hit_test(self.surface_dip(), self.to_dip(lp)) {
                    Some(ShotHit::Close) => ShotAction::Dismiss,
                    Some(ShotHit::Save) => ShotAction::Save,
                    Some(ShotHit::PinShelf) => ShotAction::PinShelf,
                    Some(ShotHit::Open | ShotHit::Preview) => ShotAction::Open,
                    None => ShotAction::None,
                };
                (Some(LRESULT(0)), act)
            }
            WM_RBUTTONUP => (Some(LRESULT(0)), ShotAction::Dismiss),
            WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
                unsafe {
                    let id = if self.hovered.is_some() { IDC_HAND } else { IDC_ARROW };
                    if let Ok(c) = LoadCursorW(None, id) {
                        SetCursor(c);
                    }
                }
                (Some(LRESULT(1)), ShotAction::None)
            }
            _ => (None, ShotAction::None),
        }
    }

    pub fn paint(&mut self, shared: Option<SharedD3d>) {
        let (x, y, w, h) = self.at;
        let scale = self.scale();
        let surf = self.surface_dip();
        let look = self.look;
        let light = look.light;
        let hovered = self.hovered;
        let dims = format!("{} × {}", self.image.width, self.image.height);

        let Some(gfx) = self.gfx.as_mut() else { return };
        if !gfx.has_gpu() && shared.is_some() {
            gfx.set_shared_d3d(shared);
        }
        if gfx.set_surface(w, h).is_err() {
            return;
        }
        gfx.set_look(look);
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        let body = surf.inset(1.0, 1.0);
        let glass_params = if look.material == look::Material::Glass {
            let gp = dock_glass_params(body, OUTER_R, look, scale);
            gfx.prepare_glass(&gp, full);
            Some(gp)
        } else {
            None
        };

        if let Ok(mut c) = gfx.begin(full) {
            c.unthemed(|c| {
                let ink = look.ink;
                let sub = ink.with_alpha(0.58);
                let accent = look.accent.unwrap_or(Color::hex(0x0A84FF));

                if let Some(gp) = glass_params.as_ref() {
                    c.glass(gp, surf);
                } else {
                    crate::pill::shape::draw_body(c, body, OUTER_R, look.ground, Some(look.border));
                }

                // Header: icon + title + dimensions + close button
                let ico_r = Rect::new(surf.x + PAD, surf.y + PAD + 3.0, 16.0, 16.0);
                c.icon(Icon::Camera, ico_r, accent);
                let title_st = TextStyle::new(12.0).weight(Weight::Semibold).color(ink);
                c.text("Screenshot", Rect::new(ico_r.right() + 6.0, surf.y + PAD + 2.0, 96.0, 18.0), &title_st);
                let dim_st = TextStyle::new(10.5).weight(Weight::Medium).color(sub);
                c.text(&dims, Rect::new(ico_r.right() + 84.0, surf.y + PAD + 3.0, 100.0, 16.0), &dim_st);

                let close_r = close_btn_rect(surf);
                let close_h = hovered == Some(ShotHit::Close);
                let close_bg = if close_h {
                    Color::hex(0xEF4444).with_alpha(0.90)
                } else if light {
                    Color::black(0.06)
                } else {
                    Color::white(0.09)
                };
                c.fill_rrect(close_r, 7.0, close_bg);
                let x_col = if close_h { Color::white(0.98) } else { ink.with_alpha(0.72) };
                c.icon(Icon::Close, close_r.inset(5.0, 5.0), x_col);

                // Preview well + aspect-fitted thumbnail
                let well = preview_well_rect(surf);
                let well_bg = if light { Color::black(0.06) } else { Color::black(0.32) };
                let well_rim = if hovered == Some(ShotHit::Preview) {
                    accent.with_alpha(0.65)
                } else if light {
                    Color::black(0.10)
                } else {
                    Color::white(0.12)
                };
                c.fill_rrect(well, 11.0, well_bg);
                let inner = well.inset(4.0, 4.0);
                let fitted = fit_aspect(inner, self.thumb.width, self.thumb.height);
                c.image(&self.thumb, fitted, 7.0);
                c.stroke_rrect(well, 11.0, well_rim, 1.0);

                // Action buttons: Save, Pin to Shelf, Open
                let (save_r, shelf_r, open_r) = action_rects(surf);
                let draw_btn = |c: &mut crate::gfx::Canvas<'_>, r: Rect, label: &str, hit: ShotHit, primary: bool| {
                    let is_h = hovered == Some(hit);
                    let bg = if primary {
                        if is_h { accent.with_alpha(0.95) } else { accent.with_alpha(0.84) }
                    } else if is_h {
                        accent.with_alpha(if light { 0.16 } else { 0.24 })
                    } else if light {
                        Color::black(0.06)
                    } else {
                        Color::white(0.09)
                    };
                    let fg = if primary { Color::white(0.98) } else { ink };
                    c.fill_rrect(r, 9.0, bg);
                    if !primary {
                        let rim = if is_h {
                            accent.with_alpha(0.55)
                        } else if light {
                            Color::black(0.08)
                        } else {
                            Color::white(0.12)
                        };
                        c.stroke_rrect(r, 9.0, rim, 1.0);
                    }
                    let st = TextStyle::new(11.0).weight(Weight::Semibold).center().color(fg);
                    c.text(label, Rect::new(r.x, r.y + 6.5, r.w, 16.0), &st);
                };

                draw_btn(c, save_r, "Save PNG", ShotHit::Save, true);
                draw_btn(c, shelf_r, "Pin to Shelf", ShotHit::PinShelf, false);
                draw_btn(c, open_r, "Open", ShotHit::Open, false);
            });
            let _ = gfx.end();
        }
        let _ = gfx.present(x, y);
        if gfx.needs_hit_mask() {
            let mask = HitMask { rect: None, notch: None, pill: Some((surf, OUTER_R)) };
            let _ = gfx.push_hit_mask(x, y, &mask, None);
        }
        if !self.shown {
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
    use crate::services::clipboard::{decode_dib, make_thumbnail_pbgra, ClipboardImage};

    #[test]
    fn hit_test_covers_all_buttons() {
        let surf = Rect::new(0.0, 0.0, POPUP_W, POPUP_H);
        assert_eq!(hit_test(surf, close_btn_rect(surf).center()), Some(ShotHit::Close));
        assert_eq!(hit_test(surf, preview_well_rect(surf).center()), Some(ShotHit::Preview));
        let (save_r, shelf_r, open_r) = action_rects(surf);
        assert_eq!(hit_test(surf, save_r.center()), Some(ShotHit::Save));
        assert_eq!(hit_test(surf, shelf_r.center()), Some(ShotHit::PinShelf));
        assert_eq!(hit_test(surf, open_r.center()), Some(ShotHit::Open));
    }

    #[test]
    fn decode_dib_32bit_bottom_up_forces_opaque_when_alpha_zero() {
        let mut dib = vec![0u8; 40 + 2 * 2 * 4];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes()); // bottom-up
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        // Bottom row (y=1 in top-down): BGR=(10, 20, 30, 0), (40, 50, 60, 0)
        dib[40..44].copy_from_slice(&[10, 20, 30, 0]);
        dib[44..48].copy_from_slice(&[40, 50, 60, 0]);
        // Top row (y=0 in top-down): BGR=(1, 2, 3, 0), (4, 5, 6, 0)
        dib[48..52].copy_from_slice(&[1, 2, 3, 0]);
        dib[52..56].copy_from_slice(&[4, 5, 6, 0]);

        let img = decode_dib(&dib).expect("valid dib");
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(&img.rgba[0..4], &[3, 2, 1, 255]);
        assert_eq!(&img.rgba[8..12], &[30, 20, 10, 255]);
    }

    #[test]
    fn thumbnail_downscales_and_keeps_aspect() {
        let img = ClipboardImage { width: 1000, height: 500, rgba: vec![255; 1000 * 500 * 4] };
        let (tw, th, px) = make_thumbnail_pbgra(&img, 200, 200);
        assert_eq!((tw, th), (200, 100));
        assert_eq!(px.len(), (tw * th * 4) as usize);
    }

    #[test]
    fn filename_format_is_padded() {
        assert_eq!(format_filename(2026, 4, 9, 7, 5, 3), "Halo-20260409-070503.png");
    }

    #[test]
    fn snip_toast_suppression_preserves_and_restores_original_value() {
        use windows::Win32::System::Registry::RegDeleteKeyW;
        let test_key = w!("Software\\HaloIsland_TestSnipToast");
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, test_key);
        }

        // Case 1: `Enabled` initially absent -> suppressed -> crash re-entry -> restored to absent.
        suppress_or_restore_key(test_key, true, true);
        suppress_or_restore_key(test_key, true, true); // crash recovery idempotency
        unsafe {
            let mut k = HKEY::default();
            assert!(RegOpenKeyExW(HKEY_CURRENT_USER, test_key, 0, KEY_READ, &mut k).is_ok());
            assert_eq!(read_reg_dword(k, VAL_ENABLED), Some(0));
            assert_eq!(read_reg_dword(k, VAL_PREV_ENABLED), Some(ABSENT_SENTINEL));
            let _ = RegCloseKey(k);
        }
        suppress_or_restore_key(test_key, false, false);
        unsafe {
            let mut k = HKEY::default();
            assert!(RegOpenKeyExW(HKEY_CURRENT_USER, test_key, 0, KEY_READ, &mut k).is_ok());
            assert_eq!(read_reg_dword(k, VAL_ENABLED), None);
            assert_eq!(read_reg_dword(k, VAL_PREV_ENABLED), None);
            let _ = RegCloseKey(k);
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, test_key);
        }
    }
}
