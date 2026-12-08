//! The Glass theme's view of the screen: a copy of the patch under the
//! island's window, for the glass to bend, frost and tint.
//!
//! Runs only while the Glass theme is on. A thread of its own owns a Direct3D
//! device on the island monitor's adapter and duplicates that output (DXGI
//! Desktop Duplication). The island window is left out of screen capture
//! (`window::exclude_from_capture`), so the copy shows what's under it, never
//! the island itself. Windows hands over a frame only when the desktop
//! changed; the thread copies the window's rectangle and, when those pixels
//! really differ from the last copy, keeps them and wakes the UI thread.
//!
//! The copy stays in memory and is overwritten each time: never saved, never
//! logged, never sent. Interruptions (the secure desktop of a UAC prompt, a
//! display mode change or reconnect, a GPU reset) are waited out. Only what
//! can't change gives up for good, and the island then draws smoked glass:
//! a rotated display, or a display this PC never let Halo copy (Remote
//! Desktop, or no adapter that shows it can copy it). A display in HDR is
//! copied in half floats and mapped to 8-bit sRGB here (halo_core::hdr);
//! any other display is asked for 8 bits, which Windows converts to even
//! when its colour management composes the desktop in 16 bits. The log
//! says why.

use crate::events::{AppEvent, EventSink};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{Interface, Result};
use halo_core::hdr::{white_from_level, HalfToSrgb, DEFAULT_WHITE};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HMONITOR, SRCCOPY,
};

/// One copy of the window's rectangle: BGRA, top-down, `w * 4` bytes a row,
/// taken with the window's top-left at (`left`, `top`) screen pixels.
pub struct Frame {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u8>,
    pub left: i32,
    pub top: i32,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Starting,
    Running,
    /// Gave up for good (the island draws smoked glass); why, for the log.
    Failed(String),
}

struct Slot {
    /// The window's rectangle in screen pixels.
    rect: Mutex<RECT>,
    dirty_rect: AtomicBool,
    latest: Mutex<Option<Arc<Frame>>>,
    generation: AtomicU64,
    status: Mutex<Status>,
    stop: AtomicBool,
    announced: AtomicBool,
}

struct Worker {
    monitor: isize,
    sink: EventSink,
    slots: Mutex<Vec<Arc<Slot>>>,
    stop: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

static WORKERS: Mutex<Vec<Arc<Worker>>> = Mutex::new(Vec::new());
/// Stopping worker threads handed off from `Backdrop::drop` so the UI thread never blocks
/// on `JoinHandle::join()`, while a subsequent worker on the same monitor awaits full
/// `IDXGIOutputDuplication` teardown before calling `DuplicateOutput1`.
static STOPPING: Mutex<Vec<(isize, JoinHandle<()>)>> = Mutex::new(Vec::new());

pub struct Backdrop {
    slot: Arc<Slot>,
    worker: Arc<Worker>,
    taken: u64,
}

impl Backdrop {
    /// Start copying `rect` (screen pixels) on `monitor`. Shares the monitor's
    /// single DXGI output duplication thread when both the island and dock use
    /// Liquid Glass on the same display.
    pub fn start(sink: EventSink, monitor: isize, rect: RECT) -> Self {
        let slot = Arc::new(Slot {
            rect: Mutex::new(rect),
            dirty_rect: AtomicBool::new(true),
            latest: Mutex::new(None),
            generation: AtomicU64::new(0),
            status: Mutex::new(Status::Starting),
            stop: AtomicBool::new(false),
            announced: AtomicBool::new(false),
        });
        let worker = {
            let mut pool = WORKERS.lock().unwrap_or_else(|p| p.into_inner());
            pool.retain(|w| !w.stop.load(Ordering::Relaxed));
            if let Some(existing) = pool.iter().find(|w| w.monitor == monitor).cloned() {
                existing.slots.lock().unwrap_or_else(|p| p.into_inner()).push(slot.clone());
                existing
            } else {
                let w = Arc::new(Worker {
                    monitor,
                    sink: sink.clone(),
                    slots: Mutex::new(vec![slot.clone()]),
                    stop: AtomicBool::new(false),
                    thread: Mutex::new(None),
                });
                let w_run = w.clone();
                let tell = sink.clone();
                let thread = std::thread::Builder::new()
                    .name("halo-backdrop".into())
                    .spawn(move || {
                        let status = match run(&w_run) {
                            Ok(()) => {
                                w_run.stop.store(true, Ordering::Relaxed);
                                return;
                            }
                            Err(why) => why,
                        };
                        crate::pinfo!("glass: screen copy stopped ({status}); smoked glass instead");
                        w_run.stop.store(true, Ordering::Relaxed);
                        let slots = w_run.slots.lock().unwrap_or_else(|p| p.into_inner());
                        for s in slots.iter() {
                            *s.status.lock().unwrap_or_else(|p| p.into_inner()) = Status::Failed(status.clone());
                        }
                        w_run.sink.send(AppEvent::Backdrop);
                    })
                    .ok();
                if thread.is_none() {
                    w.stop.store(true, Ordering::Relaxed);
                    *slot.status.lock().unwrap_or_else(|p| p.into_inner()) = Status::Failed("couldn't start the copy thread".into());
                    tell.send(AppEvent::Backdrop);
                } else {
                    *w.thread.lock().unwrap_or_else(|p| p.into_inner()) = thread;
                    pool.push(w.clone());
                }
                w
            }
        };
        Self { slot, worker, taken: 0 }
    }

    /// The window moved or changed size.
    pub fn set_rect(&self, rect: RECT) {
        let mut r = self.slot.rect.lock().unwrap_or_else(|p| p.into_inner());
        if *r != rect {
            *r = rect;
            self.slot.dirty_rect.store(true, Ordering::Release);
        }
    }

    pub fn status(&self) -> Status {
        self.slot.status.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The newest copy, once each.
    pub fn take_new(&mut self) -> Option<Arc<Frame>> {
        if self.slot.generation.load(Ordering::Acquire) == self.taken {
            return None;
        }
        let f = self.slot.latest.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
        self.taken = f.generation;
        Some(f)
    }
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        self.slot.stop.store(true, Ordering::Relaxed);
        let empty = {
            let mut slots = self.worker.slots.lock().unwrap_or_else(|p| p.into_inner());
            slots.retain(|s| !s.stop.load(Ordering::Relaxed));
            slots.is_empty()
        };
        if empty {
            self.worker.stop.store(true, Ordering::Relaxed);
            if let Ok(mut pool) = WORKERS.lock() {
                pool.retain(|w| !Arc::ptr_eq(w, &self.worker) && !w.stop.load(Ordering::Relaxed));
            }
            let thread = self.worker.thread.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(t) = thread {
                // Never join on the UI thread (would block WndProc up to 250 ms);
                // hand off to STOPPING so any subsequent worker on this monitor joins it first.
                if let Ok(mut stopping) = STOPPING.lock() {
                    stopping.retain(|(_, h)| !h.is_finished());
                    stopping.push((self.worker.monitor, t));
                }
            }
        }
    }
}

/// Every output showing `monitor`, with its adapter. Laptops with two GPUs
/// can list the display under both; only the one that drives it can copy it.
unsafe fn find_outputs(monitor: isize) -> std::result::Result<Vec<(IDXGIAdapter1, IDXGIOutput, DXGI_OUTPUT_DESC)>, String> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| format!("no DXGI factory: {e}"))?;
    let mut found = Vec::new();
    let mut a = 0;
    while let Ok(adapter) = factory.EnumAdapters1(a) {
        let mut o = 0;
        while let Ok(output) = adapter.EnumOutputs(o) {
            if let Ok(desc) = output.GetDesc() {
                if desc.Monitor == HMONITOR(monitor as *mut core::ffi::c_void) {
                    found.push((adapter.clone(), output, desc));
                }
            }
            o += 1;
        }
        a += 1;
    }
    if found.is_empty() {
        return Err("the island's monitor isn't on any adapter's outputs".into());
    }
    Ok(found)
}

fn luid(adapter: &IDXGIAdapter1) -> Option<(u32, i32)> {
    unsafe { adapter.GetDesc1().ok().map(|d| (d.AdapterLuid.LowPart, d.AdapterLuid.HighPart)) }
}

unsafe fn device_on(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_9_3];
    let (mut dev, mut ctx) = (None, None);
    D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&levels), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
    match (dev, ctx) {
        (Some(d), Some(c)) => Ok((d, c)),
        _ => Err(windows::Win32::Foundation::E_FAIL.into()),
    }
}

/// The display is in HDR (Windows sends it HDR10).
unsafe fn is_hdr(output: &IDXGIOutput) -> bool {
    output.cast::<IDXGIOutput6>().ok().and_then(|o| o.GetDesc1().ok()).is_some_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
}

/// Windows' SDR content brightness on the display `gdi` ("\\.\DISPLAY1"), in
/// scRGB units (1.0 = 80 nits): where white windows sit on an HDR desktop.
unsafe fn sdr_white(gdi: &str) -> Option<f32> {
    let (mut np, mut nm) = (0u32, 0u32);
    if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).0 != 0 {
        return None;
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
    if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).0 != 0 {
        return None;
    }
    for p in paths.iter().take(np as usize) {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            },
            ..Default::default()
        };
        if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
            continue;
        }
        if !String::from_utf16_lossy(&source.viewGdiDeviceName).trim_end_matches('\0').eq_ignore_ascii_case(gdi) {
            continue;
        }
        let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            },
            ..Default::default()
        };
        if DisplayConfigGetDeviceInfo(&mut white.header) != 0 {
            return None;
        }
        return Some(white_from_level(white.SDRWhiteLevel));
    }
    None
}

/// Duplicate `output`: a display in HDR in half floats (Windows' own 8-bit
/// version of it comes out pale), any other in the 8-bit BGRA the glass
/// samples. Windows' colour management can compose an SDR desktop in 16
/// bits too; asking for 8 bits has Windows convert it.
unsafe fn duplicate(output: &IDXGIOutput, dev: &ID3D11Device, hdr: bool) -> std::result::Result<IDXGIOutputDuplication, String> {
    let formats: &[DXGI_FORMAT] = if hdr { &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM] } else { &[DXGI_FORMAT_B8G8R8A8_UNORM] };
    let dup = match output.cast::<IDXGIOutput5>() {
        Ok(o5) => o5.DuplicateOutput1(dev, 0, formats),
        Err(_) => output.cast::<IDXGIOutput1>().map_err(|e| format!("no IDXGIOutput1: {e}"))?.DuplicateOutput(dev),
    };
    dup.map_err(|e| {
        if e.code() == DXGI_ERROR_UNSUPPORTED {
            format!("Windows can't copy this display from the adapter that drives it ({e})")
        } else if e.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE {
            format!("too many screen copies running ({e})")
        } else {
            format!("screen copy refused ({e})")
        }
    })
}

/// `r` minus `origin`, clipped to `w`×`h`.
fn local(r: RECT, origin: (i32, i32), w: i32, h: i32) -> RECT {
    RECT {
        left: (r.left - origin.0).clamp(0, w),
        top: (r.top - origin.1).clamp(0, h),
        right: (r.right - origin.0).clamp(0, w),
        bottom: (r.bottom - origin.1).clamp(0, h),
    }
}

fn overlaps(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Whether any dirty or moved rectangle of the current frame touches `area`.
/// `meta` is the frame's metadata size in bytes, which bounds both lists.
unsafe fn frame_touches(dup: &IDXGIOutputDuplication, meta: u32, area: &RECT, moves: &mut Vec<DXGI_OUTDUPL_MOVE_RECT>, dirty: &mut Vec<RECT>) -> bool {
    if meta == 0 {
        return true;
    }
    let move_size = std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>();
    moves.resize(meta as usize / move_size + 1, DXGI_OUTDUPL_MOVE_RECT::default());
    let mut used = 0u32;
    if dup.GetFrameMoveRects((moves.len() * move_size) as u32, moves.as_mut_ptr(), &mut used).is_err() {
        return true;
    }
    if moves[..(used as usize / move_size).min(moves.len())].iter().any(|m| overlaps(&m.DestinationRect, area)) {
        return true;
    }
    let rect_size = std::mem::size_of::<RECT>();
    dirty.resize(meta as usize / rect_size + 1, RECT::default());
    let mut used = 0u32;
    if dup.GetFrameDirtyRects((dirty.len() * rect_size) as u32, dirty.as_mut_ptr(), &mut used).is_err() {
        return true;
    }
    dirty[..(used as usize / rect_size).min(dirty.len())].iter().any(|d| overlaps(d, area))
}

/// Interruptions are waited out with a growing pause; a display that never
/// once let itself be copied gives up after this long.
const NEVER_WORKED: Duration = Duration::from_secs(10);

/// Pause before trying again after an interruption (`tries` so far).
fn backoff(s: &Worker, tries: u32) -> bool {
    let wait = Duration::from_millis((100u64 << tries.min(4)).min(1000));
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if s.stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

struct SlotCache {
    key: usize,
    staging: Option<(ID3D11Texture2D, i32, i32, DXGI_FORMAT)>,
    last: Option<Arc<Frame>>,
    fresh: bool,
}

/// Copy loop. Ok(()) when asked to stop; Err(why) when it can't go on.
fn run(s: &Worker) -> std::result::Result<(), String> {
    let monitor = s.monitor;
    // Ensure any retiring duplication worker on this monitor has fully released its
    // IDXGIOutputDuplication before opening a new one (prevents concurrent DuplicateOutput1 races).
    let prev_threads: Vec<JoinHandle<()>> = {
        let mut stopping = STOPPING.lock().unwrap_or_else(|p| p.into_inner());
        let mut take = Vec::new();
        let mut keep = Vec::new();
        for (m, h) in stopping.drain(..) {
            if m == monitor || h.is_finished() {
                take.push(h);
            } else {
                keep.push((m, h));
            }
        }
        *stopping = keep;
        take
    };
    for h in prev_threads {
        let _ = h.join();
    }
    unsafe {
        let started = Instant::now();
        let mut device: Option<(ID3D11Device, ID3D11DeviceContext)> = None;
        // The adapter `device` lives on.
        let mut device_on_luid = None;
        // Half floats to 8-bit sRGB, for the SDR white it was made for.
        let mut to_srgb: Option<HalfToSrgb> = None;
        let (mut moves, mut dirty) = (Vec::new(), Vec::new());
        let mut caches: Vec<SlotCache> = Vec::new();
        let mut desktop_tex: Option<(ID3D11Texture2D, u32, u32, DXGI_FORMAT)> = None;
        let mut announced = false;
        let mut tries = 0u32;
        // Retry after an interruption, unless stopping or this display never
        // once worked (then `why` is the reason to give up).
        let retry = |tries: &mut u32, announced: bool, why: String| -> std::result::Result<bool, String> {
            if !announced && started.elapsed() > NEVER_WORKED {
                return Err(why);
            }
            *tries += 1;
            Ok(backoff(s, *tries))
        };
        'dup: loop {
            if s.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            // Displays move, rotate and reconnect: find this one afresh each time.
            let found = match find_outputs(monitor) {
                Ok(v) => v,
                Err(why) => {
                    if !retry(&mut tries, announced, why)? {
                        return Ok(());
                    }
                    continue;
                }
            };
            // The adapter that worked last time first, then the others.
            let mut order: Vec<usize> = (0..found.len()).collect();
            order.sort_by_key(|&i| luid(&found[i].0) != device_on_luid);
            let mut why = String::new();
            let mut got = None;
            for i in order {
                let (adapter, output, odesc) = &found[i];
                if !matches!(odesc.Rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED) {
                    return Err("the display is rotated".into());
                }
                if device.is_none() || luid(adapter) != device_on_luid {
                    match device_on(adapter) {
                        Ok(d) => {
                            device = Some(d);
                            device_on_luid = luid(adapter);
                            desktop_tex = None;
                            for c in &mut caches {
                                c.staging = None;
                            }
                        }
                        Err(e) => {
                            why = format!("no Direct3D device on the display's adapter: {e}");
                            device = None;
                            continue;
                        }
                    }
                }
                let Some((dev, _)) = device.as_ref() else { continue };
                let hdr = is_hdr(output);
                match duplicate(output, dev, hdr) {
                    Ok(d) => {
                        got = Some((d, *odesc, hdr));
                        break;
                    }
                    Err(e) => {
                        // Refused while a UAC prompt or the lock screen is up, or a
                        // mode change runs; the device may be from before a reset;
                        // or this adapter only lists the display another GPU drives.
                        why = e;
                        device = None;
                    }
                }
            }
            let Some((dup, odesc, hdr)) = got else {
                if !retry(&mut tries, announced, why)? {
                    return Ok(());
                }
                continue;
            };
            let Some((dev, ctx)) = device.clone() else { continue };
            let origin = (odesc.DesktopCoordinates.left, odesc.DesktopCoordinates.top);
            let name = String::from_utf16_lossy(&odesc.DeviceName).trim_end_matches('\0').to_string();
            // SDR windows sit at Windows' SDR brightness on an HDR desktop;
            // anything else arriving in half floats has white at 1.0.
            let white = if hdr { sdr_white(&name).unwrap_or(DEFAULT_WHITE) } else { 1.0 };
            if to_srgb.as_ref().map(|t| t.white()) != Some(white) {
                to_srgb = Some(HalfToSrgb::new(white));
            }
            let ddesc = dup.GetDesc();
            let (ow, oh) = (ddesc.ModeDesc.Width as i32, ddesc.ModeDesc.Height as i32);
            for c in &mut caches {
                c.fresh = true; // a new duplication starts with the whole screen
            }
            // Cap steady-state desktop readbacks to ~15 FPS (66 ms) so animated
            // backgrounds (Wallpaper Engine, video) don't drive 60–144 FPS full-screen
            // GPU copies + CPU readbacks; geometry/first-frame changes bypass the cap.
            const MIN_CAPTURE_GAP: Duration = Duration::from_millis(66);
            let mut last_capture = Instant::now().checked_sub(MIN_CAPTURE_GAP).unwrap_or_else(Instant::now);
            loop {
                if s.stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let active_needs_fresh = {
                    let g = s.slots.lock().unwrap_or_else(|p| p.into_inner());
                    g.iter().any(|sl| {
                        !sl.stop.load(Ordering::Relaxed)
                            && (sl.dirty_rect.load(Ordering::Acquire) || !sl.announced.load(Ordering::Relaxed))
                    })
                };
                if !active_needs_fresh {
                    let elapsed = last_capture.elapsed();
                    if elapsed < MIN_CAPTURE_GAP {
                        std::thread::sleep((MIN_CAPTURE_GAP - elapsed).min(MIN_CAPTURE_GAP));
                        if s.stop.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                    }
                }
                let wait_ms = if active_needs_fresh && desktop_tex.is_some() { 32 } else { 250 };
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut res: Option<IDXGIResource> = None;
                let got_new_frame = match dup.AcquireNextFrame(wait_ms, &mut info, &mut res) {
                    Ok(()) => true,
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        if !active_needs_fresh || desktop_tex.is_none() {
                            continue;
                        }
                        false
                    }
                    Err(e) => {
                        // Lost (desktop switch, mode change) or the GPU was reset:
                        // start over from the display, after a pause.
                        if e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET {
                            device = None;
                            desktop_tex = None;
                            crate::services::report::record_gpu_device_lost(e.code().0);
                        }
                        if !retry(&mut tries, announced, format!("frame wait failed: {e}"))? {
                            return Ok(());
                        }
                        continue 'dup;
                    }
                };
                let active: Vec<Arc<Slot>> = {
                    let mut g = s.slots.lock().unwrap_or_else(|p| p.into_inner());
                    g.retain(|sl| !sl.stop.load(Ordering::Relaxed));
                    g.clone()
                };
                if active.is_empty() {
                    if got_new_frame {
                        let _ = dup.ReleaseFrame();
                    }
                    return Ok(());
                }
                caches.retain(|c| active.iter().any(|sl| Arc::as_ptr(sl) as usize == c.key));
                let mut tdesc = D3D11_TEXTURE2D_DESC::default();
                if got_new_frame {
                    if let Some(t) = res.as_ref().and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                        t.GetDesc(&mut tdesc);
                        let half = tdesc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
                        if tdesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM && !half {
                            let _ = dup.ReleaseFrame();
                            return Err(format!("the display sends {:?} pixels", tdesc.Format));
                        }
                        if info.LastPresentTime != 0 {
                            let need_alloc = desktop_tex.as_ref().is_none_or(|(_, tw, th, tf)| {
                                *tw != tdesc.Width || *th != tdesc.Height || *tf != tdesc.Format
                            });
                            if need_alloc {
                                let mut copy_desc = tdesc;
                                copy_desc.Usage = D3D11_USAGE_DEFAULT;
                                copy_desc.BindFlags = 0;
                                copy_desc.CPUAccessFlags = 0;
                                copy_desc.MiscFlags = 0;
                                let mut dt = None;
                                if dev.CreateTexture2D(&copy_desc, None, Some(&mut dt)).is_ok() {
                                    desktop_tex = dt.map(|tex2d| (tex2d, tdesc.Width, tdesc.Height, tdesc.Format));
                                }
                            }
                            if let Some((dt, _, _, _)) = desktop_tex.as_ref() {
                                ctx.CopyResource(dt, &t);
                            }
                        }
                    }
                } else if let Some((_, tw, th, tf)) = desktop_tex.as_ref() {
                    tdesc.Width = *tw;
                    tdesc.Height = *th;
                    tdesc.Format = *tf;
                }
                let src_tex: Option<ID3D11Texture2D> = if got_new_frame && info.LastPresentTime != 0 {
                    res.as_ref().and_then(|r| r.cast::<ID3D11Texture2D>().ok())
                } else {
                    desktop_tex.as_ref().map(|(dt, _, _, _)| dt.clone())
                };
                let half = tdesc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
                let convert = if half { to_srgb.as_ref() } else { None };
                let mut woke = false;
                for slot in &active {
                    let key = Arc::as_ptr(slot) as usize;
                    let idx = match caches.iter().position(|c| c.key == key) {
                        Some(i) => i,
                        None => {
                            caches.push(SlotCache { key, staging: None, last: None, fresh: true });
                            caches.len() - 1
                        }
                    };
                    let cache = &mut caches[idx];
                    if slot.dirty_rect.swap(false, Ordering::AcqRel) {
                        cache.fresh = true;
                    }
                    let rect = *slot.rect.lock().unwrap_or_else(|p| p.into_inner());
                    let area = local(rect, origin, ow, oh);
                    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
                    let wanted = w > 0
                        && h > 0
                        && area.right > area.left
                        && area.bottom > area.top
                        && (cache.fresh
                            || (got_new_frame
                                && info.LastPresentTime != 0
                                && frame_touches(&dup, info.TotalMetadataBufferSize, &area, &mut moves, &mut dirty)));
                    let mut copied = None;
                    if wanted {
                        if let Some(t) = src_tex.as_ref() {
                            match copy_area(&dev, &ctx, t, tdesc.Format, convert, &mut cache.staging, area, rect, origin, w, h) {
                                Ok(px) => copied = Some(px),
                                Err(e) => crate::pwarn!("glass: copying the screen failed ({e})"),
                            }
                        }
                    }
                    if let Some(px) = copied {
                        cache.fresh = false;
                        // Dirty rectangles also cover redraws that changed nothing.
                        let same = cache
                            .last
                            .as_ref()
                            .is_some_and(|l| l.w == w && l.h == h && l.left == rect.left && l.top == rect.top && l.px == px);
                        if !same {
                            let generation = slot.generation.load(Ordering::Relaxed) + 1;
                            let f = Arc::new(Frame { w, h, px, left: rect.left, top: rect.top, generation });
                            *slot.latest.lock().unwrap_or_else(|p| p.into_inner()) = Some(f.clone());
                            slot.generation.store(generation, Ordering::Release);
                            cache.last = Some(f);
                            announced = true;
                            if !slot.announced.swap(true, Ordering::Relaxed) {
                                *slot.status.lock().unwrap_or_else(|p| p.into_inner()) = Status::Running;
                                let mode = if hdr { format!(", HDR, SDR white {:.0} nits", white * 80.0) } else { String::new() };
                                crate::pinfo!("glass: screen copy on ({name}, {ow}x{oh}{mode}, window {w}x{h} px)");
                            }
                            woke = true;
                        }
                    }
                }
                if got_new_frame {
                    let _ = dup.ReleaseFrame();
                }
                last_capture = Instant::now();
                tries = 0;
                if woke {
                    s.sink.send(AppEvent::Backdrop);
                }
            }
        }
    }
}

/// Copy the window's rectangle out of the desktop image (8-bit BGRA, or half
/// floats mapped through `to_srgb`) into memory as 8-bit BGRA. (The window
/// sits on this display; a part off it would keep an older copy.)
#[allow(clippy::too_many_arguments)]
unsafe fn copy_area(
    dev: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    desktop: &ID3D11Texture2D,
    format: DXGI_FORMAT,
    to_srgb: Option<&HalfToSrgb>,
    staging: &mut Option<(ID3D11Texture2D, i32, i32, DXGI_FORMAT)>,
    area: RECT,
    rect: RECT,
    origin: (i32, i32),
    w: i32,
    h: i32,
) -> Result<Vec<u8>> {
    if !staging.as_ref().is_some_and(|s| s.1 == w && s.2 == h && s.3 == format) {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32,
            Height: h as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut tex = None;
        dev.CreateTexture2D(&desc, None, Some(&mut tex))?;
        *staging = tex.map(|t| (t, w, h, format));
    }
    let Some((st, ..)) = staging.as_ref() else { return Err(windows::Win32::Foundation::E_FAIL.into()) };
    // Where the visible part of the window lands inside the window.
    let (dx, dy) = ((area.left + origin.0 - rect.left) as u32, (area.top + origin.1 - rect.top) as u32);
    let src = D3D11_BOX { left: area.left as u32, top: area.top as u32, front: 0, right: area.right as u32, bottom: area.bottom as u32, back: 1 };
    ctx.CopySubresourceRegion(st, 0, dx, dy, 0, desktop, 0, Some(&src));
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
    let row = w as usize * 4;
    let mut out = vec![0u8; row * h as usize];
    let half = format == DXGI_FORMAT_R16G16B16A16_FLOAT;
    let built;
    let to_srgb = match (half, to_srgb) {
        (true, None) => {
            built = HalfToSrgb::new(1.0);
            Some(&built)
        }
        (_, t) => t,
    };
    for y in 0..h as usize {
        let line = (m.pData as *const u8).add(y * m.RowPitch as usize);
        let dst = &mut out[y * row..(y + 1) * row];
        if let (true, Some(t)) = (half, to_srgb) {
            t.convert_row(std::slice::from_raw_parts(line, row * 2), dst);
        } else {
            dst.copy_from_slice(std::slice::from_raw_parts(line, row));
        }
    }
    // The desktop's alpha means nothing; the frosting treats the copy as opaque.
    for a in out.iter_mut().skip(3).step_by(4) {
        *a = 255;
    }
    ctx.Unmap(st, 0);
    Ok(out)
}

/// Fast one-shot GDI capture of `rect` (screen pixels) used to seed Liquid Glass
/// popups before their window is shown, avoiding any dark smoked-glass flash while
/// `halo-backdrop` waits on `AcquireNextFrame`.
pub fn capture_rect_once(rect: RECT) -> Option<Vec<u8>> {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return None;
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return None;
        };
        let old = SelectObject(mem_dc, dib);
        let ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, rect.left, rect.top, SRCCOPY).is_ok() && !bits.is_null();
        let out = if ok {
            let _ = GdiFlush();
            let len = (w as usize) * (h as usize) * 4;
            let mut px = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
            for a in px.iter_mut().skip(3).step_by(4) {
                *a = 255;
            }
            Some(px)
        } else {
            None
        };
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        out
    }
}
