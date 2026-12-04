//! 1-Click Device Cleaner: cleans `%TEMP%`, empties Recycle Bin, flushes DNS
//! resolver cache, and clears unlocked Windows Explorer thumbnail cache files
//! on a short-lived background thread (zero cost at rest), streaming live CLI
//! progress lines via [`AppEvent::CleanerStep`].

use crate::events::{AppEvent, EventSink};
use halo_core::sysmon::fmt_bytes;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

pub fn run(sink: EventSink) {
    let s = sink.clone();
    let spawned = std::thread::Builder::new().name("halo-cleaner".into()).spawn(move || {
        let freed = clean_all(&s);
        s.send(AppEvent::Cleaned(freed));
    });
    if spawned.is_err() {
        sink.send(AppEvent::CleanerStep("! Failed to start cleaner worker".into()));
        sink.send(AppEvent::Cleaned(0));
    }
}

fn log(sink: &EventSink, msg: impl Into<String>) {
    sink.send(AppEvent::CleanerStep(msg.into()));
}

fn clean_all(sink: &EventSink) -> u64 {
    log(sink, "> halo-clean --temp --recycle-bin --dns --thumbs");
    std::thread::sleep(Duration::from_millis(60));

    let mut freed = 0u64;
    // 1. %TEMP%
    let temp = std::env::temp_dir();
    log(sink, format!("[1/4] Scanning {} ...", temp.display()));
    let mut count = 0usize;
    let mut last_emit = Instant::now();
    let temp_freed = clean_dir_contents(&temp, sink, &mut count, &mut last_emit);
    freed = freed.saturating_add(temp_freed);
    log(sink, format!("✓ %TEMP%: deleted {count} items ({})", fmt_bytes(temp_freed)));
    std::thread::sleep(Duration::from_millis(90));

    #[cfg(windows)]
    {
        // 2. Empty Recycle Bin
        log(sink, "[2/4] Querying & emptying Windows Recycle Bin ...");
        let (rb_items, rb_bytes) = empty_recycle_bin();
        freed = freed.saturating_add(rb_bytes);
        if rb_items > 0 || rb_bytes > 0 {
            log(sink, format!("✓ Recycle Bin: emptied {rb_items} items ({})", fmt_bytes(rb_bytes)));
        } else {
            log(sink, "✓ Recycle Bin: already clean (0 B)");
        }
        std::thread::sleep(Duration::from_millis(90));

        // 3. Flush DNS Resolver Cache
        log(sink, "[3/4] Flushing Windows DNS Resolver Cache (dnsapi) ...");
        let dns_ok = flush_dns();
        log(sink, if dns_ok { "✓ DNS Resolver Cache flushed" } else { "• DNS cache skipped" });
        std::thread::sleep(Duration::from_millis(90));

        // 4. Windows Explorer thumbnail cache
        log(sink, "[4/4] Cleaning Explorer thumbnail cache (thumbcache_*.db) ...");
        let mut th_count = 0usize;
        let mut th_bytes = 0u64;
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let exp = Path::new(&local).join("Microsoft").join("Windows").join("Explorer");
            (th_count, th_bytes) = clean_thumbcache(&exp, sink);
            freed = freed.saturating_add(th_bytes);
        }
        log(sink, format!("✓ Thumbnail cache: cleared {th_count} files ({})", fmt_bytes(th_bytes)));
        std::thread::sleep(Duration::from_millis(70));
    }
    freed
}

fn clean_dir_contents(dir: &Path, sink: &EventSink, count: &mut usize, last_emit: &mut Instant) -> u64 {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut freed = 0u64;
    for entry in rd.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        if meta.is_dir() {
            freed = freed.saturating_add(clean_dir_contents(&p, sink, count, last_emit));
            if fs::remove_dir(&p).is_ok() {
                *count += 1;
            }
        } else {
            let len = meta.len();
            if fs::remove_file(&p).is_ok() {
                freed = freed.saturating_add(len);
                *count += 1;
                if last_emit.elapsed() >= Duration::from_millis(28) {
                    *last_emit = Instant::now();
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    log(sink, format!("  del {name} ({})", fmt_bytes(len)));
                }
            }
        }
    }
    freed
}

#[cfg(windows)]
fn clean_thumbcache(dir: &Path, sink: &EventSink) -> (usize, u64) {
    let Ok(rd) = fs::read_dir(dir) else { return (0, 0) };
    let mut freed = 0u64;
    let mut count = 0usize;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        let low = s.to_ascii_lowercase();
        if low.starts_with("thumbcache_") && low.ends_with(".db") {
            let p = entry.path();
            if let Ok(meta) = fs::metadata(&p) {
                let len = meta.len();
                if fs::remove_file(&p).is_ok() {
                    freed = freed.saturating_add(len);
                    count += 1;
                    log(sink, format!("  del {s} ({})", fmt_bytes(len)));
                }
            }
        }
    }
    (count, freed)
}

#[cfg(windows)]
#[repr(C)]
struct ShQueryRbInfo {
    cb_size: u32,
    i64_size: i64,
    i64_num_items: i64,
}

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn SHQueryRecycleBinW(psz_root_path: *const u16, p_sh_query_rb_info: *mut ShQueryRbInfo) -> i32;
    fn SHEmptyRecycleBinW(hwnd: isize, psz_root_path: *const u16, dw_flags: u32) -> i32;
}

#[cfg(windows)]
#[link(name = "dnsapi")]
extern "system" {
    fn DnsFlushResolverCache() -> i32;
}

#[cfg(windows)]
fn empty_recycle_bin() -> (u64, u64) {
    const SHERB_NOCONFIRMATION: u32 = 0x0000_0001;
    const SHERB_NOPROGRESSUI: u32 = 0x0000_0002;
    const SHERB_NOSOUND: u32 = 0x0000_0004;
    unsafe {
        let mut info = ShQueryRbInfo {
            cb_size: std::mem::size_of::<ShQueryRbInfo>() as u32,
            i64_size: 0,
            i64_num_items: 0,
        };
        let ok = SHQueryRecycleBinW(std::ptr::null(), &mut info) == 0;
        let before = if ok && info.i64_size > 0 { info.i64_size as u64 } else { 0 };
        let items = if ok && info.i64_num_items > 0 { info.i64_num_items as u64 } else { 0 };
        if before > 0 || items > 0 {
            let hr = SHEmptyRecycleBinW(0, std::ptr::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND);
            if hr == 0 {
                return (items, before);
            }
        }
        (0, 0)
    }
}

#[cfg(windows)]
fn flush_dns() -> bool {
    unsafe { DnsFlushResolverCache() != 0 }
}
