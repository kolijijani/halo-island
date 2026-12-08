//! Crash recovery (`--wait-restart`), PC spec collection, and one-click
//! crash/bug report submission to Halo Reports (`halo-island.pages.dev`).
//!
//! Zero cost at rest: no background threads, timers or polls. Only runs on an
//! actual crash, right after a crash restart, or when the user clicks Feedback.

use crate::paths;
use crate::services::http::{Client, Method};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject,
    DrawTextW, Ellipse, EndPaint, FillRect, InvalidateRect, RoundRect, SelectObject, SetBkColor,
    SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_SWISS, HBRUSH, HDC, HFONT,
    HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_SELECTED};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcessId, OpenProcess, WaitForSingleObject,
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, PROCESS_INFORMATION, PROCESS_SYNCHRONIZE,
    STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const REPORT_ENDPOINT: &str = "https://halo-island.pages.dev/api/report";
pub const WAIT_RESTART_ARG: &str = "--wait-restart";
pub const CRASH_RESTART_ARG: &str = "--crash-restart";

const USER_AGENT: &str = concat!("HaloIsland/", env!("CARGO_PKG_VERSION"));
const DIALOG_CLASS: PCWSTR = w!("Halo.ReportDialog");
const ID_EDIT: isize = 101;
const ID_SEND: isize = 102;
const ID_CANCEL: isize = 103;
const ID_STATUS: isize = 104;
const ID_ATTACH: isize = 106;
const ID_KIND_BUG: isize = 107;
const ID_KIND_FEATURE: isize = 108;
const ID_KIND_FEEDBACK: isize = 109;
const ID_PLACEHOLDER: isize = 110;
const WM_APP_SEND_DONE: u32 = WM_APP + 42;
const BS_OWNERDRAW_STYLE: u32 = 0x0000_000B;
const SS_NOTIFY_STYLE: u32 = 0x0000_0100;

// Advanced Settings dark palette (BGR COLORREF, matching settings_window::DARK).
const COL_GROUND: COLORREF = COLORREF(0x001E_1C1C); // #1C1C1E
const COL_TRACK: COLORREF = COLORREF(0x0026_2424); // #242426 (sidebar / segmented track)
const COL_CARD: COLORREF = COLORREF(0x002E_2C2C); // #2C2C2E (Settings group card)
const COL_CARD_PRESS: COLORREF = COLORREF(0x003D_3A3A); // #3A3A3D (Settings group press)
const COL_BORDER: COLORREF = COLORREF(0x003A_3838); // #38383A (subtle 8% white rule)
const COL_DIVIDER: COLORREF = COLORREF(0x0030_2E2E); // #2E2E30
const COL_ACCENT: COLORREF = COLORREF(0x00FF_840A); // #0A84FF
const COL_ACCENT_PRESS: COLORREF = COLORREF(0x00E3_7100); // #0071E3
const COL_ACCENT_DIM: COLORREF = COLORREF(0x008A_4E17);
const COL_SWITCH_OFF: COLORREF = COLORREF(0x004A_4848); // #48484A
const COL_TEXT: COLORREF = COLORREF(0x00F7_F5F5); // #F5F5F7
const COL_TEXT_DIM: COLORREF = COLORREF(0x009D_9898); // #98989D
const COL_TEXT_MUTED: COLORREF = COLORREF(0x0073_6E6E); // #6E6E73

static OUTFIT_GDI_ONCE: Once = Once::new();

fn ensure_outfit_gdi_loaded() {
    OUTFIT_GDI_ONCE.call_once(|| unsafe {
        for bytes in crate::gfx::EMBEDDED_FONTS {
            let mut count: u32 = 0;
            let _ = AddFontMemResourceEx(
                bytes.as_ptr() as *const _,
                bytes.len() as u32,
                None,
                &mut count,
            );
        }
    });
}

static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub struct PendingCrash {
    pub code: String,
    pub addr: String,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn last_crash_path() -> PathBuf {
    paths::log_path().with_file_name("last-crash.txt")
}

fn restart_log_path() -> PathBuf {
    paths::log_path().with_file_name("crash-restarts.txt")
}

fn anomaly_cooldown_path() -> PathBuf {
    paths::log_path().with_file_name("anomaly-cooldown.txt")
}

const ANOMALY_CODE_COOLDOWN_SECS: u64 = 7 * 86_400;
const ANOMALY_GLOBAL_COOLDOWN_SECS: u64 = 86_400;

/// Returns true if an anomaly prompt is allowed under the cooldown rules:
/// at most once per 7 days for the same `(version, code)` and at most once per 24 h overall.
fn allow_anomaly_prompt(code: &str, now: u64) -> bool {
    let ver = env!("CARGO_PKG_VERSION");
    let raw = std::fs::read_to_string(anomaly_cooldown_path()).unwrap_or_default();
    for line in raw.lines() {
        let mut parts = line.splitn(3, '|');
        let (Some(ts_s), Some(lver), Some(lcode)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(ts) = ts_s.trim().parse::<u64>() else { continue };
        let age = now.saturating_sub(ts);
        if age < ANOMALY_GLOBAL_COOLDOWN_SECS {
            return false;
        }
        if lver == ver && lcode == code && age < ANOMALY_CODE_COOLDOWN_SECS {
            return false;
        }
    }
    true
}

fn record_anomaly_prompt(code: &str, now: u64) {
    let ver = env!("CARGO_PKG_VERSION");
    let p = anomaly_cooldown_path();
    let mut lines: Vec<String> = std::fs::read_to_string(&p)
        .unwrap_or_default()
        .lines()
        .filter(|l| {
            l.split('|')
                .next()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .is_some_and(|ts| now.saturating_sub(ts) < ANOMALY_CODE_COOLDOWN_SECS)
        })
        .map(String::from)
        .collect();
    lines.push(format!("{now}|{ver}|{code}"));
    let _ = std::fs::write(p, lines.join("\n") + "\n");
}

/// Prompt the user to share diagnostics for a detected performance/runtime anomaly.
/// Respects cooldowns so users are never spammed, and never runs if a report dialog is open.
pub fn report_anomaly(code: &str, detail: &str, display: String) {
    crate::pwarn!("anomaly detected: {code} ({detail})");
    if DIALOG_OPEN.load(Ordering::Acquire) {
        return;
    }
    let now = unix_now();
    if !allow_anomaly_prompt(code, now) {
        return;
    }
    record_anomaly_prompt(code, now);
    open_dialog(
        "anomaly",
        Some(PendingCrash {
            code: code.to_string(),
            addr: detail.to_string(),
        }),
        String::new(),
        display,
    );
}

/// Track repeated DXGI device-lost / device-reset events in this session.
pub fn record_gpu_device_lost(hresult: i32) {
    use std::sync::atomic::AtomicU32;
    static GPU_LOST_COUNT: AtomicU32 = AtomicU32::new(0);
    let n = GPU_LOST_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 3 {
        report_anomaly(
            "GPU_DEVICE_LOST",
            &format!("HRESULT 0x{:08X} ({n}x in session)", hresult as u32),
            String::new(),
        );
    }
}

/// Current process working set in megabytes (lightweight one-shot query, no background polling).
pub fn process_working_set_mb() -> Option<u64> {
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            c.cb,
        )
    }
    .is_ok();
    ok.then_some((c.WorkingSetSize as u64) / (1024 * 1024))
}

/// Record the crash code/address to `last-crash.txt` right before exiting.
pub fn record_crash(code: &str, addr: &str) {
    let ts = unix_now();
    let body = format!("{ts}\n{code}\n{addr}\n");
    let _ = std::fs::write(last_crash_path(), body);
}

/// Consume `last-crash.txt` on startup if it was written within the last 5 minutes.
pub fn take_pending_crash() -> Option<PendingCrash> {
    let p = last_crash_path();
    let raw = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    let mut lines = raw.lines();
    let ts: u64 = lines.next()?.trim().parse().ok()?;
    let code = lines.next().unwrap_or("").trim().to_string();
    let addr = lines.next().unwrap_or("").trim().to_string();
    if unix_now().saturating_sub(ts) > 300 {
        return None;
    }
    Some(PendingCrash { code, addr })
}

/// Wait up to 5 s for the crashed parent PID to exit and release `Local\Halo.Island`.
pub fn wait_for_pid_exit(pid: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, 5_000);
            let _ = CloseHandle(h);
        }
    }
    std::thread::sleep(Duration::from_millis(250));
}

/// Spawn a fresh copy directly via `CreateProcessW` (no `cmd.exe`, works with
/// spaces in paths and elevated tokens). Allows up to 3 restarts per 60 s so
/// a startup crash can never loop endlessly.
pub fn restart_after_crash() {
    let now = unix_now();
    let log_p = restart_log_path();
    let mut stamps: Vec<u64> = std::fs::read_to_string(&log_p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse::<u64>().ok())
        .filter(|&t| now.saturating_sub(t) < 60)
        .collect();
    if stamps.len() >= 3 {
        crate::pwarn!("crash restart suppressed: {} restarts in last 60s", stamps.len());
        return;
    }
    stamps.push(now);
    let out: String = stamps.iter().map(|t| format!("{t}\n")).collect();
    let _ = std::fs::write(&log_p, out);

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let pid = unsafe { GetCurrentProcessId() };
    let cmd = format!(
        "\"{}\" {} {} {}",
        exe.display(),
        WAIT_RESTART_ARG,
        pid,
        CRASH_RESTART_ARG
    );
    let mut cmd_w: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let mut si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        let ok = CreateProcessW(
            None,
            PWSTR(cmd_w.as_mut_ptr()),
            None,
            None,
            false,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            None,
            None,
            &mut si,
            &mut pi,
        );
        if ok.is_ok() {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
    }
}

fn reg_sz(subkey: &str, name: &str) -> Option<String> {
    let sub_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = [0u16; 128];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(name_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
    };
    if r.is_err() {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    let s = String::from_utf16_lossy(&buf[..n]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn os_version_string() -> String {
    let key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let build = reg_sz(key, "CurrentBuildNumber").unwrap_or_default();
    let disp = reg_sz(key, "DisplayVersion").unwrap_or_default();
    let build_num: u32 = build.parse().unwrap_or(0);
    let family = if build_num >= 22000 { "Windows 11" } else { "Windows 10" };
    match (disp.is_empty(), build.is_empty()) {
        (false, false) => format!("{family} {disp} (Build {build})"),
        (true, false) => format!("{family} (Build {build})"),
        _ => family.to_string(),
    }
}

fn cpu_spec_string() -> String {
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let mut brand = String::new();
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::__cpuid;
        let max_ext = __cpuid(0x8000_0000).eax;
        if max_ext >= 0x8000_0004 {
            let mut bytes = [0u8; 48];
            for (i, leaf) in [0x8000_0002u32, 0x8000_0003, 0x8000_0004].into_iter().enumerate() {
                let r = __cpuid(leaf);
                let off = i * 16;
                bytes[off..off + 4].copy_from_slice(&r.eax.to_le_bytes());
                bytes[off + 4..off + 8].copy_from_slice(&r.ebx.to_le_bytes());
                bytes[off + 8..off + 12].copy_from_slice(&r.ecx.to_le_bytes());
                bytes[off + 12..off + 16].copy_from_slice(&r.edx.to_le_bytes());
            }
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            brand = String::from_utf8_lossy(&bytes[..end])
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    if brand.is_empty() {
        brand = reg_sz("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString")
            .unwrap_or_else(|| "Unknown CPU".into());
    }
    if cores > 0 {
        format!("{brand} ({cores} threads)")
    } else {
        brand
    }
}

fn ram_gb() -> f64 {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
        (mem.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0) * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn log_tail_and_gpu(fallback_gpu: &str) -> (String, String) {
    let raw = std::fs::read_to_string(paths::log_path()).unwrap_or_default();
    let lines: Vec<&str> = raw.lines().collect();
    let mut gpu = fallback_gpu.to_string();
    if gpu.is_empty() {
        for l in lines.iter().rev() {
            if let Some(pos) = l.find("renderer: adapter ") {
                gpu = l[pos + "renderer: adapter ".len()..].trim().to_string();
                break;
            }
        }
    }
    let keep = lines.len().saturating_sub(35);
    let mut tail = String::new();
    for l in &lines[keep..] {
        // Skip noisy per-frame motion timing dumps so real events stay visible.
        if l.contains("vblanks ") {
            continue;
        }
        tail.push_str(l);
        tail.push('\n');
    }
    if tail.len() > 10_000 {
        let start = tail.len() - 10_000;
        let boundary = tail.ceil_char_boundary(start);
        tail = tail[boundary..].to_string();
    }
    (tail, gpu)
}

fn submit_report(
    kind: &str,
    crash: Option<&PendingCrash>,
    gpu_hint: &str,
    display: &str,
    note: &str,
    include_diagnostics: bool,
) -> Result<u64, String> {
    let (log_tail, gpu, os_ver, cpu, ram, disp) = if include_diagnostics {
        let (tail, gpu) = log_tail_and_gpu(gpu_hint);
        (
            tail,
            gpu,
            os_version_string(),
            cpu_spec_string(),
            ram_gb(),
            display.to_string(),
        )
    } else {
        (String::new(), String::new(), String::new(), String::new(), 0.0, String::new())
    };
    let payload = serde_json::json!({
        "kind": kind,
        "app_version": env!("CARGO_PKG_VERSION"),
        "os_version": os_ver,
        "cpu": cpu,
        "gpu": gpu,
        "ram_gb": ram,
        "display": disp,
        "crash_code": crash.map_or("", |c| c.code.as_str()),
        "crash_addr": crash.map_or("", |c| c.addr.as_str()),
        "note": note.trim(),
        "log_tail": log_tail,
    });
    let body = payload.to_string();
    let client = Client::private(USER_AGENT).map_err(|e| format!("http init failed: {e}"))?;
    let resp = client
        .send(Method::Post, REPORT_ENDPOINT, &[], Some(&body), Duration::from_secs(12))
        .map_err(|e| format!("send failed: {e}"))?;
    if resp.status < 200 || resp.status >= 300 {
        return Err(format!("server returned HTTP {}", resp.status));
    }
    let id = serde_json::from_str::<serde_json::Value>(&resp.body)
        .ok()
        .and_then(|v| v.get("id").and_then(|n| n.as_u64()))
        .unwrap_or(0);
    Ok(id)
}

struct DialogState {
    kind: &'static str,
    selected_kind: usize, // 0 = bug, 1 = feature, 2 = feedback
    is_crash: bool,
    attach_diag: bool,
    crash: Option<PendingCrash>,
    gpu_hint: String,
    display: String,
    kind_btns: [HWND; 3],
    attach_chk: HWND,
    intro_lbl: HWND,
    cat_lbl: HWND,
    details_lbl: HWND,
    edit: HWND,
    placeholder: HWND,
    edit_card: RECT,
    seg_track: RECT,
    divider_y: i32,
    send_btn: HWND,
    cancel_btn: HWND,
    status: HWND,
    sending: bool,
    br_ground: HBRUSH,
    br_track: HBRUSH,
    br_card: HBRUSH,
    font_title: HFONT,
    font_label: HFONT,
    font_body: HFONT,
    font_sub: HFONT,
    font_bold: HFONT,
}

impl Drop for DialogState {
    fn drop(&mut self) {
        unsafe {
            if !self.br_ground.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.br_ground.0));
            }
            if !self.br_track.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.br_track.0));
            }
            if !self.br_card.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.br_card.0));
            }
            if !self.font_title.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font_title.0));
            }
            if !self.font_label.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font_label.0));
            }
            if !self.font_body.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font_body.0));
            }
            if !self.font_sub.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font_sub.0));
            }
            if !self.font_bold.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.font_bold.0));
            }
        }
    }
}

fn details_copy(is_crash: bool, selected_kind: usize) -> (PCWSTR, PCWSTR) {
    if is_crash {
        return (
            w!("What were you doing? (optional)"),
            w!("Add any quick note about what happened right before..."),
        );
    }
    match selected_kind {
        0 => (
            w!("What went wrong?"),
            w!("Describe the issue and steps to reproduce it..."),
        ),
        1 => (
            w!("What would you like to see?"),
            w!("Describe your idea and how it would help you..."),
        ),
        _ => (
            w!("Your feedback"),
            w!("Tell us what you like or what we can improve..."),
        ),
    }
}

unsafe fn draw_round_box(hdc: HDC, r: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    let br = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let old_br = SelectObject(hdc, HGDIOBJ(br.0));
    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
    let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(hdc, old_br);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(br.0));
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

unsafe fn draw_owner_button(st: &DialogState, dis: &DRAWITEMSTRUCT) {
    let hdc = dis.hDC;
    let r = dis.rcItem;
    let id = dis.CtlID as isize;
    let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;

    let _ = SetBkMode(hdc, TRANSPARENT);

    if id == ID_ATTACH {
        // Settings-style rounded card row with toggle switch on the right.
        let _ = FillRect(hdc, &r, st.br_ground);
        let bg = if pressed { COL_CARD_PRESS } else { COL_CARD };
        draw_round_box(hdc, r, 10, bg, COL_BORDER);

        let old_f = SelectObject(hdc, HGDIOBJ(st.font_body.0));
        SetTextColor(hdc, if disabled { COL_TEXT_DIM } else { COL_TEXT });
        let mut title_r = RECT { left: r.left + 14, top: r.top + 8, right: r.right - 64, bottom: r.top + 26 };
        let mut title: Vec<u16> = "Include diagnostics".encode_utf16().collect();
        let _ = DrawTextW(hdc, &mut title, &mut title_r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        SelectObject(hdc, HGDIOBJ(st.font_sub.0));
        SetTextColor(hdc, COL_TEXT_DIM);
        let mut sub_r = RECT { left: r.left + 14, top: r.top + 26, right: r.right - 64, bottom: r.top + 42 };
        let mut sub: Vec<u16> = "System info & recent logs \u{00b7} no personal data".encode_utf16().collect();
        let _ = DrawTextW(hdc, &mut sub, &mut sub_r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        SelectObject(hdc, old_f);

        // Toggle switch pill (36x20) matching Settings.
        let sw = 36;
        let sh = 20;
        let sx = r.right - 14 - sw;
        let sy = r.top + (r.bottom - r.top - sh) / 2;
        let sw_r = RECT { left: sx, top: sy, right: sx + sw, bottom: sy + sh };
        let sw_fill = if st.attach_diag {
            if disabled { COL_ACCENT_DIM } else { COL_ACCENT }
        } else {
            COL_SWITCH_OFF
        };
        draw_round_box(hdc, sw_r, sh, sw_fill, sw_fill);

        let knob = 16;
        let kx = if st.attach_diag { sx + sw - knob - 2 } else { sx + 2 };
        let ky = sy + 2;
        let kb = CreateSolidBrush(COL_TEXT);
        let kp = CreatePen(PS_SOLID, 1, COL_TEXT);
        let ob = SelectObject(hdc, HGDIOBJ(kb.0));
        let op = SelectObject(hdc, HGDIOBJ(kp.0));
        let _ = Ellipse(hdc, kx, ky, kx + knob, ky + knob);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(HGDIOBJ(kb.0));
        let _ = DeleteObject(HGDIOBJ(kp.0));
        return;
    }

    if matches!(id, ID_KIND_BUG | ID_KIND_FEATURE | ID_KIND_FEEDBACK) {
        let _ = FillRect(hdc, &r, st.br_track);
        let idx = (id - ID_KIND_BUG) as usize;
        let active = st.selected_kind == idx;
        if active || pressed {
            let f = if active {
                if disabled { COL_ACCENT_DIM } else { COL_ACCENT }
            } else {
                COL_CARD_PRESS
            };
            draw_round_box(hdc, r, 8, f, f);
        }
        let mut buf = [0u16; 64];
        let len = GetWindowTextW(dis.hwndItem, &mut buf) as usize;
        let old_f = SelectObject(hdc, HGDIOBJ(if active { st.font_bold.0 } else { st.font_body.0 }));
        SetTextColor(hdc, if active { COL_TEXT } else { COL_TEXT_DIM });
        let mut tr = r;
        let _ = DrawTextW(hdc, &mut buf[..len], &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(hdc, old_f);
        return;
    }

    let _ = FillRect(hdc, &r, st.br_ground);
    let (fill, border, text_col, bold) = match id {
        ID_SEND => {
            let f = if disabled {
                COL_ACCENT_DIM
            } else if pressed {
                COL_ACCENT_PRESS
            } else {
                COL_ACCENT
            };
            (f, f, COL_TEXT, true)
        }
        _ => {
            let f = if pressed { COL_CARD_PRESS } else { COL_CARD };
            (f, COL_BORDER, if disabled { COL_TEXT_DIM } else { COL_TEXT }, false)
        }
    };

    draw_round_box(hdc, r, 16, fill, border);

    let mut buf = [0u16; 64];
    let len = GetWindowTextW(dis.hwndItem, &mut buf) as usize;
    let old_f = SelectObject(hdc, HGDIOBJ(if bold { st.font_bold.0 } else { st.font_body.0 }));
    SetTextColor(hdc, text_col);
    let mut tr = r;
    let _ = DrawTextW(hdc, &mut buf[..len], &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    SelectObject(hdc, old_f);
}

unsafe extern "system" fn dialog_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if !ptr.is_null() {
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if !ptr.is_null() {
                let st = &*ptr;
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let _ = FillRect(hdc, &rc, st.br_ground);
                if st.seg_track.right > st.seg_track.left {
                    draw_round_box(hdc, st.seg_track, 10, COL_TRACK, COL_BORDER);
                }
                draw_round_box(hdc, st.edit_card, 10, COL_CARD, COL_BORDER);
                let div_br = CreateSolidBrush(COL_DIVIDER);
                let div_r = RECT { left: 28, top: st.divider_y, right: rc.right - 28, bottom: st.divider_y + 1 };
                let _ = FillRect(hdc, &div_r, div_br);
                let _ = DeleteObject(HGDIOBJ(div_br.0));
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CTLCOLORSTATIC => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if !ptr.is_null() {
                let st = &*ptr;
                let hdc = HDC(wp.0 as *mut _);
                let ctl = HWND(lp.0 as *mut _);
                if ctl == st.placeholder {
                    SetTextColor(hdc, COL_TEXT_MUTED);
                    SetBkColor(hdc, COL_CARD);
                    return LRESULT(st.br_card.0 as isize);
                }
                let _ = SetBkMode(hdc, TRANSPARENT);
                let dim = ctl == st.status || ctl == st.intro_lbl || ctl == st.cat_lbl || ctl == st.details_lbl;
                SetTextColor(hdc, if dim { COL_TEXT_DIM } else { COL_TEXT });
                return LRESULT(st.br_ground.0 as isize);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CTLCOLOREDIT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if !ptr.is_null() {
                let st = &*ptr;
                let hdc = HDC(wp.0 as *mut _);
                SetTextColor(hdc, COL_TEXT);
                SetBkColor(hdc, COL_CARD);
                return LRESULT(st.br_card.0 as isize);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DRAWITEM => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if !ptr.is_null() && lp.0 != 0 {
                let st = &*ptr;
                let dis = &*(lp.0 as *const DRAWITEMSTRUCT);
                draw_owner_button(st, dis);
                return LRESULT(1);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xffff) as isize;
            let code = (wp.0 >> 16) as u32;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if id == ID_PLACEHOLDER {
                    let _ = SetFocus(st.edit);
                    return LRESULT(0);
                }
                if id == ID_EDIT && code == EN_CHANGE {
                    let empty = GetWindowTextLengthW(st.edit) == 0;
                    let _ = ShowWindow(st.placeholder, if empty { SW_SHOW } else { SW_HIDE });
                    return LRESULT(0);
                }
                if matches!(id, ID_KIND_BUG | ID_KIND_FEATURE | ID_KIND_FEEDBACK) && !st.sending {
                    let idx = (id - ID_KIND_BUG) as usize;
                    st.selected_kind = idx;
                    st.attach_diag = idx == 0;
                    let (lbl, ph) = details_copy(false, idx);
                    let _ = SetWindowTextW(st.details_lbl, lbl);
                    let _ = SetWindowTextW(st.placeholder, ph);
                    for b in st.kind_btns {
                        if !b.is_invalid() {
                            let _ = InvalidateRect(b, None, false);
                        }
                    }
                    let _ = InvalidateRect(st.attach_chk, None, false);
                    return LRESULT(0);
                }
                if id == ID_ATTACH && !st.sending {
                    st.attach_diag = !st.attach_diag;
                    let _ = InvalidateRect(st.attach_chk, None, false);
                    return LRESULT(0);
                }
                if id == ID_CANCEL {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                if id == ID_SEND && !st.sending {
                    let len = GetWindowTextLengthW(st.edit).max(0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let got = GetWindowTextW(st.edit, &mut buf) as usize;
                    let note = String::from_utf16_lossy(&buf[..got]);

                    let kind = if st.is_crash {
                        st.kind
                    } else {
                        match st.selected_kind {
                            0 => "bug",
                            1 => "feature",
                            _ => "feedback",
                        }
                    };
                    if kind != "crash" && kind != "anomaly" && note.trim().is_empty() {
                        let _ = SetWindowTextW(st.status, w!("Please write a short message first."));
                        return LRESULT(0);
                    }
                    let include_diag = st.attach_diag;

                    st.sending = true;
                    let _ = EnableWindow(st.send_btn, false);
                    let _ = EnableWindow(st.edit, false);
                    let _ = EnableWindow(st.attach_chk, false);
                    for b in st.kind_btns {
                        if !b.is_invalid() {
                            let _ = EnableWindow(b, false);
                        }
                    }
                    let _ = SetWindowTextW(st.status, w!("Sending\u{2026}"));

                    let crash = st.crash.clone();
                    let gpu = st.gpu_hint.clone();
                    let disp = st.display.clone();
                    let hwnd_raw = hwnd.0 as isize;
                    let _ = std::thread::Builder::new()
                        .name("halo-report-send".into())
                        .spawn(move || {
                            let res = submit_report(
                                kind,
                                crash.as_ref(),
                                &gpu,
                                &disp,
                                &note,
                                include_diag,
                            );
                            let boxed = Box::into_raw(Box::new(res));
                            let _ = PostMessageW(
                                HWND(hwnd_raw as *mut _),
                                WM_APP_SEND_DONE,
                                WPARAM(0),
                                LPARAM(boxed as isize),
                            );
                        });
                    return LRESULT(0);
                }
            }
            LRESULT(0)
        }
        WM_APP_SEND_DONE => {
            let res_ptr = lp.0 as *mut Result<u64, String>;
            let res = if !res_ptr.is_null() {
                Some(*Box::from_raw(res_ptr))
            } else {
                None
            };
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DialogState;
            if let (Some(res), false) = (res, ptr.is_null()) {
                let st = &mut *ptr;
                st.sending = false;
                match res {
                    Ok(id) => {
                        let msg = if id > 0 {
                            format!("Sent (#{id}). Thank you!")
                        } else {
                            "Sent. Thank you!".to_string()
                        };
                        let wmsg: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                        let _ = SetWindowTextW(st.status, PCWSTR(wmsg.as_ptr()));
                        let _ = SetWindowTextW(st.cancel_btn, w!("Close"));
                        let _ = InvalidateRect(st.cancel_btn, None, false);
                        let _ = SetTimer(hwnd, 1, 1400, None);
                    }
                    Err(e) => {
                        let msg = format!("Failed: {e}");
                        let wmsg: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                        let _ = SetWindowTextW(st.status, PCWSTR(wmsg.as_ptr()));
                        let _ = EnableWindow(st.send_btn, true);
                        let _ = EnableWindow(st.edit, true);
                        let _ = EnableWindow(st.attach_chk, true);
                        for b in st.kind_btns {
                            if !b.is_invalid() {
                                let _ = EnableWindow(b, true);
                            }
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = KillTimer(hwnd, 1);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut DialogState;
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Open the lightweight crash / bug report popup on its own thread (never blocks UI).
pub fn open_dialog(
    kind: &'static str,
    crash: Option<PendingCrash>,
    gpu_hint: String,
    display: String,
) {
    if DIALOG_OPEN.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("halo-report-ui".into())
        .spawn(move || {
            run_dialog(kind, crash, gpu_hint, display);
            DIALOG_OPEN.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        DIALOG_OPEN.store(false, Ordering::Release);
    }
}

fn run_dialog(kind: &'static str, crash: Option<PendingCrash>, gpu_hint: String, display: String) {
    unsafe {
        ensure_outfit_gdi_loaded();
        let Ok(hinst) = GetModuleHandleW(None) else {
            return;
        };
        let br_ground = CreateSolidBrush(COL_GROUND);
        let br_track = CreateSolidBrush(COL_TRACK);
        let br_card = CreateSolidBrush(COL_CARD);
        let app_icon = LoadIconW(hinst, PCWSTR(1 as *const u16)).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(dialog_wndproc),
            hInstance: hinst.into(),
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: br_ground,
            lpszClassName: DIALOG_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let is_crash = kind == "crash" || kind == "anomaly";
        let is_anomaly = kind == "anomaly";
        let w = 492;
        let h = if is_crash { 436 } else { 496 };
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let x = ((sw - w) / 2).max(40);
        let y = ((sh - h) / 2).max(40);

        let title = if is_anomaly {
            w!("Halo Island — Performance Alert")
        } else if is_crash {
            w!("Halo Island — Crash Report")
        } else {
            w!("Halo Island — Send Feedback")
        };
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_COMPOSITED,
            DIALOG_CLASS,
            title,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            None,
            None,
            hinst,
            None,
        ) else {
            let _ = DeleteObject(HGDIOBJ(br_ground.0));
            let _ = DeleteObject(HGDIOBJ(br_track.0));
            let _ = DeleteObject(HGDIOBJ(br_card.0));
            return;
        };
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &COL_GROUND.0 as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            &COL_TEXT.0 as *const _ as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            std::mem::size_of_val(&round) as u32,
        );

        let mk_font = |height: i32, weight: i32| {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                w!("Outfit"),
            )
        };
        let font_title = mk_font(-21, 600);
        let font_label = mk_font(-13, 500);
        let font_body = mk_font(-14, 400);
        let font_sub = mk_font(-12, 400);
        let font_bold = mk_font(-13, 600);
        let set_font = |c: HWND, f: HFONT| {
            let _ = SendMessageW(c, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(1));
        };

        let pad = 28;
        let cw = 420; // 492 window - ~16 frame - 56 horizontal margins

        let heading = if is_anomaly {
            w!("Performance Alert")
        } else if is_crash {
            w!("Crash Report")
        } else {
            w!("Send Feedback")
        };
        if let Ok(hd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            heading,
            WS_CHILD | WS_VISIBLE,
            pad,
            18,
            cw,
            24,
            hwnd,
            None,
            hinst,
            None,
        ) {
            set_font(hd, font_title);
        }

        let intro_str = if is_anomaly {
            let detail = crash
                .as_ref()
                .map(|c| {
                    if c.addr.is_empty() {
                        c.code.clone()
                    } else {
                        format!("{}: {}", c.code, c.addr)
                    }
                })
                .unwrap_or_else(|| "unusual performance".to_string());
            format!(
                "Halo Island detected unusual performance ({detail}). Share diagnostics to help us investigate?"
            )
        } else if let Some(c) = crash.as_ref() {
            format!(
                "Halo Island recovered from an unexpected error ({}). Share diagnostics to help us fix it?",
                if c.code.is_empty() { "unexpected error" } else { &c.code }
            )
        } else {
            "Share a bug report, feature idea, or feedback with the Halo Island team.".to_string()
        };
        let intro_w: Vec<u16> = intro_str.encode_utf16().chain(std::iter::once(0)).collect();
        let intro_lbl = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR(intro_w.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            46,
            cw,
            36,
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(intro_lbl, font_body);

        let selected_kind = match kind {
            "feature" => 1usize,
            "feedback" => 2usize,
            _ => 0usize,
        };
        let mut kind_btns = [HWND::default(); 3];
        let mut cat_lbl = HWND::default();
        let mut seg_track = RECT::default();
        if !is_crash {
            cat_lbl = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Category"),
                WS_CHILD | WS_VISIBLE,
                pad + 2,
                92,
                cw,
                18,
                hwnd,
                None,
                hinst,
                None,
            )
            .unwrap_or_default();
            set_font(cat_lbl, font_label);

            seg_track = RECT { left: pad, top: 114, right: pad + cw, bottom: 150 };
            let labels = [
                (ID_KIND_BUG, w!("Bug report")),
                (ID_KIND_FEATURE, w!("Feature")),
                (ID_KIND_FEEDBACK, w!("Feedback")),
            ];
            let inset = 3;
            let pill_w = (cw - inset * 2) / 3;
            for (i, (cid, text)) in labels.into_iter().enumerate() {
                let bx = pad + inset + i as i32 * pill_w;
                let bw = if i == 2 { pad + cw - inset - bx } else { pill_w };
                if let Ok(b) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("BUTTON"),
                    text,
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW_STYLE),
                    bx,
                    114 + inset,
                    bw,
                    36 - inset * 2,
                    hwnd,
                    HMENU(cid as *mut _),
                    hinst,
                    None,
                ) {
                    set_font(b, font_body);
                    kind_btns[i] = b;
                }
            }
        }

        let (det_text, ph_text) = details_copy(is_crash, selected_kind);
        let det_y = if is_crash { 96 } else { 164 };
        let details_lbl = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            det_text,
            WS_CHILD | WS_VISIBLE,
            pad + 2,
            det_y,
            cw,
            18,
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(details_lbl, font_label);

        let card_y = det_y + 22;
        let card_h = 128;
        let edit_card = RECT {
            left: pad,
            top: card_y,
            right: pad + cw,
            bottom: card_y + card_h,
        };
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(0x0004 | 0x0040 | 0x1000),
            edit_card.left + 14,
            edit_card.top + 11,
            (edit_card.right - edit_card.left) - 28,
            card_h - 22,
            hwnd,
            HMENU(ID_EDIT as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(edit, font_body);

        let placeholder = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            ph_text,
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_NOTIFY_STYLE),
            edit_card.left + 15,
            edit_card.top + 11,
            (edit_card.right - edit_card.left) - 30,
            38,
            hwnd,
            HMENU(ID_PLACEHOLDER as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(placeholder, font_body);

        let chk_y = edit_card.bottom + 14;
        let attach_chk = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            pad,
            chk_y,
            cw,
            50,
            hwnd,
            HMENU(ID_ATTACH as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(attach_chk, font_body);
        let default_diag = true;

        let divider_y = chk_y + 62;
        let btn_y = divider_y + 14;
        let status = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!(""),
            WS_CHILD | WS_VISIBLE,
            pad,
            btn_y + 7,
            214,
            20,
            hwnd,
            HMENU(ID_STATUS as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(status, font_sub);

        let send_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            w!("Send"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            pad + cw - 196,
            btn_y,
            102,
            32,
            hwnd,
            HMENU(ID_SEND as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(send_btn, font_bold);

        let cancel_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            w!("Dismiss"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW_STYLE),
            pad + cw - 86,
            btn_y,
            86,
            32,
            hwnd,
            HMENU(ID_CANCEL as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(cancel_btn, font_body);

        let state = Box::new(DialogState {
            kind,
            selected_kind,
            is_crash,
            attach_diag: default_diag,
            crash,
            gpu_hint,
            display,
            kind_btns,
            attach_chk,
            intro_lbl,
            cat_lbl,
            details_lbl,
            edit,
            placeholder,
            edit_card,
            seg_track,
            divider_y,
            send_btn,
            cancel_btn,
            status,
            sending: false,
            br_ground,
            br_track,
            br_card,
            font_title,
            font_label,
            font_body,
            font_sub,
            font_bold,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = windows::Win32::Graphics::Gdi::UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(edit);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
