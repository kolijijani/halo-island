//! Native CPU package temperature reader via **PawnIO** (`PawnIOLib.dll` +
//! signed `IntelMSR.bin` / `AMDFamily17.bin` modules).
//!
//! Loaded lazily on demand while the System/Games page is open or a game is in
//! front (`sysmon` sensor samples), and closed completely (`pawnio_close` +
//! `FreeLibrary`) whenever the island returns to rest so zero driver handles or
//! DLLs stay resident while idle.

use crate::events::{AppEvent, EventSink};
use crate::services::addons::Job;
use crate::services::http::Client;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{s, w, HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, HANDLE, HMODULE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject, SYNCHRONIZATION_SYNCHRONIZE,
};

const PAWNIO_MISS_BACKOFF: Duration = Duration::from_secs(30);
const UI_PROBE_TTL: Duration = Duration::from_secs(5);
const MAX_MODULE_BYTES: u64 = 256 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PAWNIO_SETUP_URL: &str =
    "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
const PAWNIO_SETUP_SIZE: u64 = 3_410_960;
const PAWNIO_SETUP_SHA256: &str =
    "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";

const PAWNIO_MODULES_URL: &str =
    "https://github.com/namazso/PawnIO.Modules/releases/download/0.2.12/release_0_2_12.zip";
const PAWNIO_MODULES_SIZE: u64 = 83_556;
const PAWNIO_MODULES_SHA256: &str =
    "09698897ce19b92f1043a2e322cfcf0b1fe823e0b576971b178a65244fb0af9d";

const MSR_IA32_THERM_STATUS: u64 = 0x19C;
const MSR_IA32_TEMPERATURE_TARGET: u64 = 0x1A2;
const MSR_IA32_PACKAGE_THERM_STATUS: u64 = 0x1B1;
const SMN_THM_TCON_CUR_TMP: u64 = 0x0005_9800;

static INSTALL_EPOCH: AtomicU32 = AtomicU32::new(1);

/// Bumps the probe epoch after the one-click PawnIO installer finishes so an
/// active `PawnIoReader` clears its backoff and opens immediately.
pub fn notify_installed() {
    INSTALL_EPOCH.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug)]
enum CpuKind {
    Intel,
    AmdZen { tctl_offset_c: f32 },
}

impl CpuKind {
    fn module_name(self) -> &'static str {
        match self {
            CpuKind::Intel => "IntelMSR.bin",
            CpuKind::AmdZen { .. } => "AMDFamily17.bin",
        }
    }
}

fn detect_cpu() -> Option<CpuKind> {
    static CPU: OnceLock<Option<CpuKind>> = OnceLock::new();
    *CPU.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            use core::arch::x86_64::__cpuid;
            let leaf0 = __cpuid(0);
            if leaf0.eax < 1 {
                return None;
            }
            let mut vendor = [0u8; 12];
            vendor[0..4].copy_from_slice(&leaf0.ebx.to_le_bytes());
            vendor[4..8].copy_from_slice(&leaf0.edx.to_le_bytes());
            vendor[8..12].copy_from_slice(&leaf0.ecx.to_le_bytes());

            if &vendor == b"GenuineIntel" {
                return Some(CpuKind::Intel);
            }
            if &vendor == b"AuthenticAMD" {
                let leaf1 = __cpuid(1);
                let base_family = (leaf1.eax >> 8) & 0xF;
                let family = if base_family == 0xF {
                    base_family + ((leaf1.eax >> 20) & 0xFF)
                } else {
                    base_family
                };
                if (0x17..=0x1A).contains(&family) {
                    let brand = read_cpu_brand();
                    let tctl_offset_c = amd_tctl_offset(&brand);
                    return Some(CpuKind::AmdZen { tctl_offset_c });
                }
            }
            None
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            None
        }
    })
}

#[cfg(target_arch = "x86_64")]
fn read_cpu_brand() -> String {
    use core::arch::x86_64::__cpuid;
    let ext = __cpuid(0x8000_0000);
    if ext.eax < 0x8000_0004 {
        return String::new();
    }
    let mut bytes = [0u8; 48];
    for (i, leaf) in (0x8000_0002u32..=0x8000_0004u32).enumerate() {
        let r = __cpuid(leaf);
        let off = i * 16;
        bytes[off..off + 4].copy_from_slice(&r.eax.to_le_bytes());
        bytes[off + 4..off + 8].copy_from_slice(&r.ebx.to_le_bytes());
        bytes[off + 8..off + 12].copy_from_slice(&r.ecx.to_le_bytes());
        bytes[off + 12..off + 16].copy_from_slice(&r.edx.to_le_bytes());
    }
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn amd_tctl_offset(brand: &str) -> f32 {
    if brand.contains("1600X") || brand.contains("1700X") || brand.contains("1800X") {
        20.0
    } else if brand.contains("2700X") {
        10.0
    } else if brand.contains("Threadripper 19") || brand.contains("Threadripper 29") {
        27.0
    } else {
        0.0
    }
}

/// Official PawnIO module filename needed for this PC's processor, if supported.
pub fn required_module_name() -> Option<&'static str> {
    detect_cpu().map(CpuKind::module_name)
}

pub fn is_supported_cpu() -> bool {
    detect_cpu().is_some()
}

pub fn is_driver_installed() -> bool {
    find_dll_path().is_some()
}

pub fn is_module_present() -> bool {
    required_module_name().and_then(find_module_path).is_some()
}

/// Cached `(driver_installed, module_present)` for UI rendering so the Games
/// page never hits the registry or disk on every frame.
pub fn ui_status() -> (bool, bool) {
    static CACHE: Mutex<Option<(u32, Instant, bool, bool)>> = Mutex::new(None);
    let epoch = INSTALL_EPOCH.load(Ordering::Relaxed);
    if let Ok(guard) = CACHE.lock() {
        if let Some((ep, at, drv, mdl)) = *guard {
            if ep == epoch && at.elapsed() < UI_PROBE_TTL {
                return (drv, mdl);
            }
        }
    }
    let drv = is_driver_installed();
    let mdl = is_module_present();
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((epoch, Instant::now(), drv, mdl));
    }
    (drv, mdl)
}

/// Background job on the sleeping `"halo-addons"` worker thread: downloads and
/// SHA-256-verifies the official signed PawnIO CPU module (and `PawnIO_setup.exe`
/// if the driver is not installed yet), runs silent setup, and wakes the reader.
pub fn install_job(sink: EventSink) -> Job {
    Box::new(move |client: Result<&Client, &str>| {
        let res = client.map_err(str::to_string).and_then(install_inner);
        if res.is_ok() {
            notify_installed();
        }
        sink.send(AppEvent::PawnIoInstalled(res));
    })
}

fn verify_bytes(bytes: &[u8], expected_size: u64, expected_sha256: &str, label: &str) -> Result<(), String> {
    if bytes.len() as u64 != expected_size {
        return Err(format!("{label}: size mismatch ({} B)", bytes.len()));
    }
    let digest = halo_core::sha256::hex(&halo_core::sha256::sha256(bytes));
    if digest != expected_sha256 {
        return Err(format!("{label}: SHA-256 mismatch"));
    }
    Ok(())
}

fn extract_modules_zip(zip_path: &Path, dir: &Path) -> Result<(), String> {
    let sys_tar = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
        .unwrap_or_else(|| PathBuf::from("tar.exe"));
    let tar_ok = std::process::Command::new(&sys_tar)
        .arg("-xf")
        .arg(zip_path)
        .arg("-C")
        .arg(dir)
        .args(["IntelMSR.bin", "AMDFamily17.bin", "COPYING"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    if tar_ok {
        return Ok(());
    }
    let ps_cmd = format!(
        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
        zip_path.display().to_string().replace('\'', "''"),
        dir.display().to_string().replace('\'', "''"),
    );
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("could not extract modules: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("could not unpack PawnIO module archive".into())
    }
}

fn install_inner(client: &Client) -> Result<bool, String> {
    let module_name = required_module_name().ok_or_else(|| "Unsupported processor".to_string())?;
    let dir = crate::paths::pawnio_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("could not create folder: {e}"))?;

    if !is_module_present() {
        let (status, bytes) = client
            .get_bytes(
                PAWNIO_MODULES_URL,
                Duration::from_secs(120),
                PAWNIO_MODULES_SIZE + 64 * 1024,
                |_| {},
            )
            .map_err(|e| format!("module download failed: {e}"))?;
        if status != 200 {
            return Err(format!("module download HTTP {status}"));
        }
        verify_bytes(&bytes, PAWNIO_MODULES_SIZE, PAWNIO_MODULES_SHA256, "PawnIO.Modules")?;
        let zip_path = dir.join("pawnio_modules.zip");
        fs::write(&zip_path, &bytes).map_err(|e| format!("could not save module archive: {e}"))?;
        let extracted = extract_modules_zip(&zip_path, &dir);
        let _ = fs::remove_file(&zip_path);
        extracted?;
        if !dir.join(module_name).is_file() {
            return Err(format!("{module_name} missing after extraction"));
        }
    }

    let mut reboot_needed = false;
    if !is_driver_installed() {
        let (status, bytes) = client
            .get_bytes(
                PAWNIO_SETUP_URL,
                Duration::from_secs(240),
                PAWNIO_SETUP_SIZE + 64 * 1024,
                |_| {},
            )
            .map_err(|e| format!("PawnIO download failed: {e}"))?;
        if status != 200 {
            return Err(format!("PawnIO download HTTP {status}"));
        }
        verify_bytes(&bytes, PAWNIO_SETUP_SIZE, PAWNIO_SETUP_SHA256, "PawnIO_setup.exe")?;
        let setup_path = dir.join("PawnIO_setup.exe");
        fs::write(&setup_path, &bytes).map_err(|e| format!("could not save installer: {e}"))?;
        let run = std::process::Command::new(&setup_path)
            .args(["-install", "-silent"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = fs::remove_file(&setup_path);
        let exit = run.map_err(|e| format!("could not launch PawnIO installer: {e}"))?;
        match exit.code() {
            Some(0) => {}
            Some(3010) => reboot_needed = true,
            Some(code) => return Err(format!("PawnIO setup exited ({code})")),
            None => return Err("PawnIO setup terminated".into()),
        }
    }

    Ok(reboot_needed)
}

fn reg_install_dir(subkey: PCWSTR, value: PCWSTR) -> Option<PathBuf> {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, KEY_READ, &mut key).is_err() {
            return None;
        }
        let mut buf = [0u16; 260];
        let mut bytes = (buf.len() * 2) as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let ok = RegQueryValueExW(
            key,
            value,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut bytes),
        )
        .is_ok()
            && (kind == REG_SZ || kind == REG_EXPAND_SZ)
            && bytes >= 2;
        let _ = RegCloseKey(key);
        if !ok {
            return None;
        }
        let len = (bytes as usize / 2).min(buf.len());
        let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
        let s = String::from_utf16_lossy(&buf[..end]).trim().trim_matches('"').to_string();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

pub fn find_dll_path() -> Option<PathBuf> {
    let mut candidates = Vec::with_capacity(5);
    if let Some(d) = reg_install_dir(
        w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO"),
        w!("InstallLocation"),
    ) {
        candidates.push(d.join("PawnIOLib.dll"));
    }
    if let Some(d) = reg_install_dir(w!(r"SOFTWARE\PawnIO"), w!("Install_Dir")) {
        candidates.push(d.join("PawnIOLib.dll"));
    }
    for var in ["ProgramW6432", "ProgramFiles"] {
        if let Some(pf) = std::env::var_os(var) {
            candidates.push(PathBuf::from(pf).join("PawnIO").join("PawnIOLib.dll"));
        }
    }
    candidates.push(PathBuf::from(r"C:\Program Files\PawnIO\PawnIOLib.dll"));
    candidates.push(crate::paths::pawnio_dir().join("PawnIOLib.dll"));

    candidates.into_iter().find(|p| p.is_file())
}

pub fn find_module_path(module_name: &str) -> Option<PathBuf> {
    let local = crate::paths::pawnio_dir().join(module_name);
    if local.is_file() {
        return Some(local);
    }
    if let Some(dll) = find_dll_path() {
        if let Some(dir) = dll.parent() {
            let direct = dir.join(module_name);
            if direct.is_file() {
                return Some(direct);
            }
            let sub = dir.join("modules").join(module_name);
            if sub.is_file() {
                return Some(sub);
            }
        }
    }
    None
}

type FnOpen = unsafe extern "system" fn(out_handle: *mut HANDLE) -> HRESULT;
type FnLoad = unsafe extern "system" fn(handle: HANDLE, blob: *const u8, size: usize) -> HRESULT;
type FnExecute = unsafe extern "system" fn(
    handle: HANDLE,
    name: PCSTR,
    input: *const u64,
    in_size: usize,
    output: *mut u64,
    out_size: usize,
    return_size: *mut usize,
) -> HRESULT;
type FnClose = unsafe extern "system" fn(handle: HANDLE) -> HRESULT;

struct Session {
    dll: HMODULE,
    handle: HANDLE,
    fn_execute: FnExecute,
    fn_close: FnClose,
    cpu: CpuKind,
    intel_tj_max: i32,
    pci_mutex: Option<HANDLE>,
    failures: u8,
}

impl Session {
    fn open(cpu: CpuKind, dll_path: &Path, mod_path: &Path) -> Option<Self> {
        let meta = fs::metadata(mod_path).ok()?;
        if !(16..=MAX_MODULE_BYTES).contains(&meta.len()) {
            return None;
        }
        let blob = fs::read(mod_path).ok()?;

        let wide: Vec<u16> = dll_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            let dll = LoadLibraryExW(
                PCWSTR(wide.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .ok()?;

            let resolve = || -> Option<(FnOpen, FnLoad, FnExecute, FnClose)> {
                let open: FnOpen = std::mem::transmute(GetProcAddress(dll, s!("pawnio_open"))?);
                let load: FnLoad = std::mem::transmute(GetProcAddress(dll, s!("pawnio_load"))?);
                let exec: FnExecute = std::mem::transmute(GetProcAddress(dll, s!("pawnio_execute"))?);
                let close: FnClose = std::mem::transmute(GetProcAddress(dll, s!("pawnio_close"))?);
                Some((open, load, exec, close))
            };

            let Some((fn_open, fn_load, fn_execute, fn_close)) = resolve() else {
                let _ = FreeLibrary(dll);
                return None;
            };

            let mut handle = HANDLE::default();
            if fn_open(&mut handle).is_err() || handle.is_invalid() {
                let _ = FreeLibrary(dll);
                return None;
            }

            if fn_load(handle, blob.as_ptr(), blob.len()).is_err() {
                let _ = fn_close(handle);
                let _ = FreeLibrary(dll);
                return None;
            }

            let pci_mutex = match cpu {
                CpuKind::Intel => None,
                CpuKind::AmdZen { .. } => open_pci_mutex(),
            };

            let mut session = Self {
                dll,
                handle,
                fn_execute,
                fn_close,
                cpu,
                intel_tj_max: 100,
                pci_mutex,
                failures: 0,
            };

            if matches!(cpu, CpuKind::Intel) {
                if let Some(val) = session.exec_u64(s!("ioctl_read_msr"), MSR_IA32_TEMPERATURE_TARGET) {
                    let tj = ((val >> 16) & 0xFF) as i32;
                    if (70..=125).contains(&tj) {
                        session.intel_tj_max = tj;
                    }
                }
            }

            Some(session)
        }
    }

    fn exec_u64(&self, fn_name: PCSTR, arg: u64) -> Option<u64> {
        let input = [arg];
        let mut output = [0u64];
        let mut ret_size = 0usize;
        let hr = unsafe {
            (self.fn_execute)(
                self.handle,
                fn_name,
                input.as_ptr(),
                1,
                output.as_mut_ptr(),
                1,
                &mut ret_size,
            )
        };
        (hr.is_ok() && ret_size >= 1).then_some(output[0])
    }

    fn read_temp(&mut self) -> Option<f32> {
        let temp = match self.cpu {
            CpuKind::Intel => self.read_intel_temp(),
            CpuKind::AmdZen { tctl_offset_c } => self.read_amd_temp(tctl_offset_c),
        };
        if temp.is_some() {
            self.failures = 0;
        } else {
            self.failures = self.failures.saturating_add(1);
        }
        temp
    }

    fn read_intel_temp(&self) -> Option<f32> {
        let decode = |status: u64| -> Option<f32> {
            if (status & 0x8000_0000) == 0 {
                return None;
            }
            let delta = ((status >> 16) & 0x7F) as i32;
            let c = (self.intel_tj_max - delta) as f32;
            (5.0..=115.0).contains(&c).then_some(c)
        };
        self.exec_u64(s!("ioctl_read_msr"), MSR_IA32_PACKAGE_THERM_STATUS)
            .and_then(decode)
            .or_else(|| self.exec_u64(s!("ioctl_read_msr"), MSR_IA32_THERM_STATUS).and_then(decode))
    }

    fn read_amd_temp(&self, tctl_offset_c: f32) -> Option<f32> {
        let val = if let Some(m) = self.pci_mutex {
            let wait = unsafe { WaitForSingleObject(m, 25) };
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                return None;
            }
            let res = self.exec_u64(s!("ioctl_read_smn"), SMN_THM_TCON_CUR_TMP);
            unsafe {
                let _ = ReleaseMutex(m);
            }
            res?
        } else {
            self.exec_u64(s!("ioctl_read_smn"), SMN_THM_TCON_CUR_TMP)?
        };

        let raw = val as u32;
        if raw == 0 || raw == 0xFFFF_FFFF {
            return None;
        }
        let mut c = ((raw >> 21) & 0x7FF) as f32 * 0.125;
        if (raw & 0x0008_0000) != 0 {
            c -= 49.0;
        }
        c -= tctl_offset_c;
        (c.is_finite() && (5.0..=115.0).contains(&c)).then_some(c)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if let Some(m) = self.pci_mutex.take() {
                let _ = CloseHandle(m);
            }
            if !self.handle.is_invalid() {
                let _ = (self.fn_close)(self.handle);
            }
            if !self.dll.is_invalid() {
                let _ = FreeLibrary(self.dll);
            }
        }
    }
}

fn open_pci_mutex() -> Option<HANDLE> {
    unsafe {
        OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!(r"Global\Access_PCI"))
            .or_else(|_| CreateMutexW(None, false, w!(r"Global\Access_PCI")))
            .or_else(|_| CreateMutexW(None, false, w!(r"Local\Access_PCI")))
            .ok()
            .filter(|h| !h.is_invalid())
    }
}

pub struct PawnIoReader {
    session: Option<Session>,
    miss_at: Option<Instant>,
    seen_epoch: u32,
}

impl PawnIoReader {
    pub fn new() -> Self {
        Self {
            session: None,
            miss_at: None,
            seen_epoch: INSTALL_EPOCH.load(Ordering::Relaxed),
        }
    }

    pub fn close(&mut self) {
        self.session = None;
    }

    pub fn read_cpu_temp(&mut self) -> Option<f32> {
        let cpu = detect_cpu()?;

        let epoch = INSTALL_EPOCH.load(Ordering::Relaxed);
        if epoch != self.seen_epoch {
            self.seen_epoch = epoch;
            self.miss_at = None;
        }

        if self.session.is_none() {
            if self.miss_at.is_some_and(|t| t.elapsed() < PAWNIO_MISS_BACKOFF) {
                return None;
            }
            let opened = find_dll_path()
                .zip(find_module_path(cpu.module_name()))
                .and_then(|(dll, module)| Session::open(cpu, &dll, &module));
            if opened.is_none() {
                self.miss_at = Some(Instant::now());
                return None;
            }
            self.miss_at = None;
            self.session = opened;
        }

        let temp = self.session.as_mut().and_then(Session::read_temp);
        if self.session.as_ref().is_some_and(|s| s.failures >= 3) {
            self.session = None;
            self.miss_at = Some(Instant::now());
        }
        temp
    }
}
