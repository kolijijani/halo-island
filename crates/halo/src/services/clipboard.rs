//! Plain-text clipboard read and write, for pasting into the island's text
//! fields, the Script page's Paste and the Apple Music token. Both stay on
//! the UI thread: they are user actions that need the result right away.
//! Nothing watches the clipboard (the history that did left the app after
//! 0.2.8).
//!
//! The clipboard is a shared, global lock: another process (a clipboard
//! manager, Windows clipboard history, RDP) may hold it for a few
//! milliseconds right after a copy, so opening it is retried briefly instead
//! of failing the first time. Every open is paired with a close through
//! [`OpenGuard`].

use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_UNICODETEXT};

/// Largest clipboard text we read or write: 1 MiB of UTF-16 (512 Ki units).
const MAX_TEXT_UNITS: usize = 1024 * 1024 / 2;
/// Largest clipboard bitmap we decode: 64 MiB (covers 4K 32-bit screenshots).
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_DIM: u32 = 8192;

/// Pauses between `OpenClipboard` attempts (at most ~50 ms in total).
const OPEN_RETRY_MS: [u64; 4] = [4, 8, 16, 24];

/// Decoded clipboard image: straight RGBA, top-down rows (`width * 4` stride).
#[derive(Clone, Debug)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Monotonic Windows clipboard sequence counter (no lock needed).
pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Fast check for whether the clipboard currently holds a bitmap image
/// (`CF_DIB` or `CF_DIBV5`), without opening the clipboard.
pub fn has_image() -> bool {
    unsafe {
        IsClipboardFormatAvailable(u32::from(CF_DIB.0)).is_ok()
            || IsClipboardFormatAvailable(u32::from(CF_DIBV5.0)).is_ok()
    }
}

/// Read the current clipboard bitmap (`CF_DIBV5` or `CF_DIB`) as straight RGBA.
pub fn read_image(hwnd: HWND) -> Option<ClipboardImage> {
    if !has_image() {
        return None;
    }
    let _open = OpenGuard::open(hwnd)?;
    unsafe {
        for fmt in [CF_DIBV5, CF_DIB] {
            if IsClipboardFormatAvailable(u32::from(fmt.0)).is_err() {
                continue;
            }
            if let Ok(handle) = GetClipboardData(u32::from(fmt.0)) {
                if let Some(img) = with_locked_cap(handle, MAX_IMAGE_BYTES, decode_dib).flatten() {
                    return Some(img);
                }
            }
        }
    }
    None
}

/// Decode a Windows DIB (`BITMAPINFOHEADER` / `BITMAPV5HEADER` + pixel data)
/// into top-down straight RGBA. Supports 32-bit and 24-bit BI_RGB / BI_BITFIELDS.
pub fn decode_dib(dib: &[u8]) -> Option<ClipboardImage> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let width_i = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height_i = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;

    if width_i <= 0 || height_i == 0 {
        return None;
    }
    let width = width_i as u32;
    let height = height_i.unsigned_abs();
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return None;
    }
    let top_down = height_i < 0;

    // BI_RGB (0) and BI_BITFIELDS (3) only.
    if compression != 0 && compression != 3 {
        return None;
    }
    if bit_count != 24 && bit_count != 32 {
        return None;
    }

    // For BITMAPINFOHEADER (40 bytes) + BI_BITFIELDS (3), 3 DWORD masks follow the header.
    let masks_bytes = if header_size == 40 && compression == 3 { 12 } else { 0 };
    let palette_bytes = clr_used.saturating_mul(4);
    let pixel_offset = header_size.checked_add(masks_bytes)?.checked_add(palette_bytes)?;
    if pixel_offset >= dib.len() {
        return None;
    }

    let bpp = (bit_count / 8) as usize;
    let src_stride = (width as usize * bpp + 3) & !3;
    let needed = src_stride.checked_mul(height as usize)?;
    if pixel_offset.checked_add(needed)? > dib.len() {
        return None;
    }

    let src = &dib[pixel_offset..pixel_offset + needed];
    let px_count = (width as usize).checked_mul(height as usize)?;
    let mut rgba = vec![0u8; px_count.checked_mul(4)?];

    let mut any_nonzero_alpha = false;
    for y in 0..height as usize {
        let src_y = if top_down { y } else { height as usize - 1 - y };
        let row = &src[src_y * src_stride..src_y * src_stride + width as usize * bpp];
        let dst_row = &mut rgba[y * width as usize * 4..(y + 1) * width as usize * 4];
        if bpp == 4 {
            for x in 0..width as usize {
                let s = x * 4;
                let d = x * 4;
                let a = row[s + 3];
                if a != 0 {
                    any_nonzero_alpha = true;
                }
                dst_row[d] = row[s + 2];     // R
                dst_row[d + 1] = row[s + 1]; // G
                dst_row[d + 2] = row[s];     // B
                dst_row[d + 3] = a;
            }
        } else {
            for x in 0..width as usize {
                let s = x * 3;
                let d = x * 4;
                dst_row[d] = row[s + 2];     // R
                dst_row[d + 1] = row[s + 1]; // G
                dst_row[d + 2] = row[s];     // B
                dst_row[d + 3] = 255;
            }
            any_nonzero_alpha = true;
        }
    }

    // Windows GDI screenshots often leave the 4th byte as 0 in 32-bit DIBs.
    if !any_nonzero_alpha {
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    Some(ClipboardImage { width, height, rgba })
}

/// Downscale straight RGBA into premultiplied BGRA (`ImageData` format)
/// fitting within `max_w × max_h` while preserving aspect ratio.
pub fn make_thumbnail_pbgra(img: &ClipboardImage, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let sw = img.width.max(1);
    let sh = img.height.max(1);
    let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32).min(1.0);
    let tw = ((sw as f32 * scale).round() as u32).max(1);
    let th = ((sh as f32 * scale).round() as u32).max(1);

    let mut out = vec![0u8; (tw * th * 4) as usize];
    for y in 0..th {
        let sy0 = (y as u64 * sh as u64 / th as u64) as u32;
        let sy1 = (((y + 1) as u64 * sh as u64 / th as u64) as u32).max(sy0 + 1).min(sh);
        for x in 0..tw {
            let sx0 = (x as u64 * sw as u64 / tw as u64) as u32;
            let sx1 = (((x + 1) as u64 * sw as u64 / tw as u64) as u32).max(sx0 + 1).min(sw);
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            // Sample up to 4x4 grid inside each box so 4K screenshots downscale in <1 ms.
            let step_y = ((sy1 - sy0) / 4).max(1);
            let step_x = ((sx1 - sx0) / 4).max(1);
            let mut sy = sy0;
            while sy < sy1 {
                let mut sx = sx0;
                while sx < sx1 {
                    let o = ((sy * sw + sx) * 4) as usize;
                    r += img.rgba[o] as u64;
                    g += img.rgba[o + 1] as u64;
                    b += img.rgba[o + 2] as u64;
                    a += img.rgba[o + 3] as u64;
                    n += 1;
                    sx += step_x;
                }
                sy += step_y;
            }
            let n = n.max(1);
            let ra = (r / n) as u32;
            let ga = (g / n) as u32;
            let ba = (b / n) as u32;
            let aa = (a / n) as u32;
            let d = ((y * tw + x) * 4) as usize;
            // Premultiplied BGRA for Direct2D `ImageData`.
            out[d] = ((ba * aa + 127) / 255) as u8;
            out[d + 1] = ((ga * aa + 127) / 255) as u8;
            out[d + 2] = ((ra * aa + 127) / 255) as u8;
            out[d + 3] = aa as u8;
        }
    }
    (tw, th, out)
}

/// Current clipboard text (for paste into text fields).
pub fn read_text(hwnd: HWND) -> Option<String> {
    let _open = OpenGuard::open(hwnd)?;
    unsafe { read_unicode_text() }
}

/// Put `text` on the clipboard as `CF_UNICODETEXT` (`hwnd` becomes the owner).
pub fn set_text(hwnd: HWND, text: &str) {
    let mut units: Vec<u16> = text.encode_utf16().take(MAX_TEXT_UNITS).collect();
    trim_split_surrogate(&mut units);
    units.push(0);

    // A failed open is logged by the guard.
    let Some(_open) = OpenGuard::open(hwnd) else { return };
    unsafe {
        if let Err(e) = EmptyClipboard() {
            crate::pwarn!("clipboard: EmptyClipboard failed ({e})");
            return;
        }
        let bytes = units.len() * std::mem::size_of::<u16>();
        let mem = match GlobalAlloc(GMEM_MOVEABLE, bytes) {
            Ok(m) => m,
            Err(e) => {
                crate::pwarn!("clipboard: GlobalAlloc({bytes}) failed ({e})");
                return;
            }
        };
        let dst = GlobalLock(mem) as *mut u16;
        if dst.is_null() {
            crate::pwarn!("clipboard: GlobalLock failed ({})", windows::core::Error::from_win32());
            let _ = GlobalFree(mem);
            return;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
        // Returns FALSE once the lock count reaches zero; that is success.
        let _ = GlobalUnlock(mem);
        if let Err(e) = SetClipboardData(u32::from(CF_UNICODETEXT.0), HANDLE(mem.0)) {
            // Ownership only moves to the system on success.
            crate::pwarn!("clipboard: SetClipboardData failed ({e})");
            // GlobalFree's wrapper reports success as an error (it returns NULL); ignore it.
            let _ = GlobalFree(mem);
        }
    }
}

/// An open clipboard; closed on drop.
struct OpenGuard;

impl OpenGuard {
    fn open(hwnd: HWND) -> Option<Self> {
        let mut last = None;
        for (i, pause) in std::iter::once(0).chain(OPEN_RETRY_MS).enumerate() {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(pause));
            }
            match unsafe { OpenClipboard(hwnd) } {
                Ok(()) => return Some(Self),
                Err(e) => last = Some(e),
            }
        }
        if let Some(e) = last {
            crate::pwarn!("clipboard: OpenClipboard failed after {} attempts ({e})", OPEN_RETRY_MS.len() + 1);
        }
        None
    }
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        unsafe {
            if let Err(e) = CloseClipboard() {
                crate::pwarn!("clipboard: CloseClipboard failed ({e})");
            }
        }
    }
}

/// Reads `CF_UNICODETEXT` (the system converts from `CF_TEXT`/`CF_OEMTEXT`).
/// Must be called with the clipboard open.
unsafe fn read_unicode_text() -> Option<String> {
    if IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).is_err() {
        return None;
    }
    let handle = GetClipboardData(u32::from(CF_UNICODETEXT.0)).ok()?;
    with_locked(handle, |bytes| {
        if bytes.as_ptr().align_offset(std::mem::align_of::<u16>()) == 0 {
            // Global memory is 8-byte aligned: read the UTF-16 in place.
            decode_clipboard_text(std::slice::from_raw_parts(bytes.as_ptr().cast::<u16>(), bytes.len() / 2))
        } else {
            let units: Vec<u16> =
                (0..bytes.len() / 2).map(|i| u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]])).collect();
            decode_clipboard_text(&units)
        }
    })
    .flatten()
}

/// Locks a clipboard `HGLOBAL` and lends its bytes (at most `cap`) to `f`.
/// The clipboard keeps ownership; we only lock and unlock.
unsafe fn with_locked_cap<R>(handle: HANDLE, cap: usize, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    let mem = HGLOBAL(handle.0);
    let size = GlobalSize(mem).min(cap);
    let ptr = GlobalLock(mem) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let r = f(std::slice::from_raw_parts(ptr, size));
    let _ = GlobalUnlock(mem);
    Some(r)
}

unsafe fn with_locked<R>(handle: HANDLE, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    with_locked_cap(handle, MAX_TEXT_UNITS * 2, f)
}

/// UTF-16 clipboard text up to the first NUL (or the end of the buffer).
/// A surrogate pair cut by the size cap is dropped instead of becoming U+FFFD.
fn decode_clipboard_text(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let mut text = units[..end].to_vec();
    trim_split_surrogate(&mut text);
    if text.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(&text))
}

/// Drops a trailing lone high surrogate (left over from truncation).
fn trim_split_surrogate(units: &mut Vec<u16>) {
    if units.last().is_some_and(|u| (0xD800..=0xDBFF).contains(u)) {
        units.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn reads_up_to_the_nul() {
        let mut u = utf16("hello");
        u.push(0);
        u.extend(utf16("garbage after nul"));
        assert_eq!(decode_clipboard_text(&u).as_deref(), Some("hello"));
    }

    #[test]
    fn missing_nul_reads_the_whole_buffer() {
        assert_eq!(decode_clipboard_text(&utf16("no terminator")).as_deref(), Some("no terminator"));
    }

    #[test]
    fn empty_text_is_none() {
        assert_eq!(decode_clipboard_text(&[0, 65, 66]), None);
        assert_eq!(decode_clipboard_text(&[]), None);
    }

    #[test]
    fn split_surrogate_pair_is_dropped() {
        let mut u = utf16("ok \u{1F600}");
        u.pop(); // cut the low surrogate, as a size cap would
        assert_eq!(decode_clipboard_text(&u).as_deref(), Some("ok "));
    }
}
