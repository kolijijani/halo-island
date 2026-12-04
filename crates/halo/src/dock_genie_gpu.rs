//! Wizzly-grade GPU Genie engine (`halo-genie-gpu`):
//!
//! 1. **Persistent Warm DirectComposition Overlay + Dedicated VSync Worker Thread**:
//!    Created once on first use with its own standalone hardware `D3D11CreateDevice` +
//!    `IDCompositionDevice` + `IDXGISwapChain1`. Eliminates the 50–90 ms `CreateWindowExW` /
//!    `CreateSwapChainForComposition` / `GenerateMips` hitch on click and decouples animation
//!    frames completely from UI-thread message/layout jitter.
//! 2. **Zero Cost at Rest (`AGENTS.md`)**:
//!    When no animation is active, the overlay is cleared transparent, hidden (`SW_HIDE`), its
//!    per-animation texture is dropped, and the worker blocks in kernel `GetMessageW` (0.00% CPU,
//!    0 GPU, while keeping its Win32 message queue responsive to `SetWindowPos` / broadcasts).
//! 3. **Analytic Cubic S-Curve Bezier Funnel + `swallowed_v` Pixel Shader (`SV_VertexID`)**:
//!    Draws a single tight 4-vertex bounding quad (`Draw(4, 0)`) with zero vertex buffers,
//!    analytic 1-pixel edge antialiasing along the curved walls, `swallowed_v` suction into
//!    the dock icon, and a 3-tap horizontal anti-shimmer filter.

use crate::dock_genie::GenieDir;
use crate::gfx::{Image, SharedD3d};
use crate::window::MonitorInfo;
use halo_core::geom::Rect;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use windows::core::{s, w, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const ROWS: usize = 128;
const FMT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const CLASS: PCWSTR = w!("Halo.GenieDCompOverlay");
const WM_APP_GENIE_WAKE: u32 = WM_APP + 1;

pub const MINIMIZE_SECS: f64 = 0.34;
pub const RESTORE_SECS: f64 = 0.32;
pub const FLYOUT_SECS: f64 = 0.24;
const RESTORE_FADE: f64 = 0.055;

const CORNER: f32 = 8.0;
const SHADOW_SIGMA: f32 = 10.0;
const SHADOW_DROP: f32 = 4.0;
const SHADOW_ALPHA: f32 = 0.32;

const STATE_MOVING: u8 = 0;
const STATE_LANDED: u8 = 1;
const STATE_DONE: u8 = 2;
const STATE_CANCELLED: u8 = 3;

/// Analytic cubic S-curve Bezier Genie funnel shader with 1px wall AA, `swallowed_v` icon suction,
/// rounded-window corner SDF, and 3-tap horizontal anti-shimmer filter.
const GENIE_SHADER: &str = r#"
cbuffer GenieParams : register(b0) {
    float top_l;
    float top_r;
    float bot_l;
    float bot_r;
    float cur_top_y;
    float cur_bot_y;
    float swallowed_v;
    float opacity;
    float quad_l;
    float quad_t;
    float quad_r;
    float quad_b;
    float surf_w;
    float surf_h;
    float inv_tex_w;
    float corner_r;
};

Texture2D win_tex : register(t0);
SamplerState lin_samp : register(s0);

struct VSOut {
    float4 pos : SV_Position;
};

VSOut vs_main(uint vid : SV_VertexID) {
    float px = (vid & 1) ? quad_r : quad_l;
    float py = (vid & 2) ? quad_b : quad_t;
    VSOut o;
    o.pos = float4(
        (px / surf_w) * 2.0 - 1.0,
        1.0 - (py / surf_h) * 2.0,
        0.0,
        1.0
    );
    return o;
}

float4 ps_main(VSOut input) : SV_Target {
    float px = input.pos.x;
    float py = input.pos.y;

    float dy = max(cur_bot_y - cur_top_y, 1.0);
    float v = (py - cur_top_y) / dy;
    float vc = saturate(v);

    // Smooth 1px antialiasing on top and bottom edges
    float av = saturate(min(py - cur_top_y + 0.5, cur_bot_y - py + 0.5));
    if (av <= 0.001) return float4(0.0, 0.0, 0.0, 0.0);

    // Cubic S-curve Genie funnel
    float s = vc * vc * (3.0 - 2.0 * vc);
    float xl = lerp(top_l, bot_l, s);
    float xr = lerp(top_r, bot_r, s);

    // Smooth 1px antialiasing along left and right Bezier walls
    float ah = saturate(min(px - xl + 0.5, xr - px + 0.5));
    if (ah <= 0.001) return float4(0.0, 0.0, 0.0, 0.0);

    float w = max(xr - xl, 0.5);
    float u = saturate((px - xl) / w);
    float tex_v = saturate(vc * (1.0 - swallowed_v));

    // Rounded window corner clip scaled proportionally with current slice width
    float ca = 1.0;
    if (corner_r > 0.5) {
        float cr = min(corner_r, min(w * 0.25, dy * 0.25));
        float lx = min(px - xl, xr - px);
        float ly = min(py - cur_top_y, cur_bot_y - py);
        if (lx < cr && ly < cr) {
            float d = length(float2(cr - lx, cr - ly)) - cr;
            ca = saturate(0.5 - d);
        }
    }

    // 3-tap horizontal filter prevents shimmer when pinched narrow
    float du = clamp(0.45 / w, inv_tex_w * 0.5, 0.08);
    float4 c0 = win_tex.Sample(lin_samp, float2(saturate(u - du), tex_v));
    float4 c1 = win_tex.Sample(lin_samp, float2(u, tex_v));
    float4 c2 = win_tex.Sample(lin_samp, float2(saturate(u + du), tex_v));
    float4 col = c0 * 0.25 + c1 * 0.50 + c2 * 0.25;

    float a = av * ah * ca * opacity;
    return col * a;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GenieParams {
    top_l: f32,
    top_r: f32,
    bot_l: f32,
    bot_r: f32,
    cur_top_y: f32,
    cur_bot_y: f32,
    swallowed_v: f32,
    opacity: f32,
    quad_l: f32,
    quad_t: f32,
    quad_r: f32,
    quad_b: f32,
    surf_w: f32,
    surf_h: f32,
    inv_tex_w: f32,
    corner_r: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct R {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl R {
    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
    #[allow(dead_code)]
    fn grow(&self, m: f64) -> R {
        R { x: self.x - m, y: self.y - m, w: self.w + 2.0 * m, h: self.h + 2.0 * m }
    }
    #[allow(dead_code)]
    fn union(&self, o: &R) -> R {
        let (l, t) = (self.x.min(o.x), self.y.min(o.y));
        R { x: l, y: t, w: self.right().max(o.right()) - l, h: self.bottom().max(o.bottom()) - t }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    w: f32,
    h: f32,
    margin: f32,
    radius: f32,
    sigma: f32,
    shadow: f32,
    drop: f32,
}

fn rounded_corners() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
        let mut buf = [0u16; 16];
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                w!("CurrentBuildNumber"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut len),
            )
        };
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        r.is_ok() && String::from_utf16_lossy(&buf[..n]).parse::<u32>().is_ok_and(|b| b >= 22000)
    })
}

fn look_of(win: R, mon: &MonitorInfo) -> Look {
    let s = mon.scale().max(1.0);
    let wk = mon.work;
    let maxed = win.x <= wk.left as f64 + 4.0
        && win.y <= wk.top as f64 + 4.0
        && win.right() >= wk.right as f64 - 4.0
        && win.bottom() >= wk.bottom as f64 - 4.0;
    if maxed {
        return Look {
            w: win.w as f32,
            h: win.h as f32,
            margin: (2.0 * s).ceil(),
            radius: 0.0,
            sigma: 1.0,
            shadow: 0.0,
            drop: 0.0,
        };
    }
    let (sigma, drop) = (SHADOW_SIGMA * s, SHADOW_DROP * s);
    Look {
        w: win.w as f32,
        h: win.h as f32,
        margin: (drop + 3.0 * sigma).ceil(),
        radius: if rounded_corners() { CORNER * s } else { 0.0 },
        sigma,
        shadow: SHADOW_ALPHA,
        drop,
    }
}

fn look_of_flyout(win: R, mon: &MonitorInfo) -> Look {
    let s = mon.scale().max(1.0);
    Look {
        w: win.w as f32,
        h: win.h as f32,
        margin: (2.0 * s).ceil(),
        radius: 0.0,
        sigma: 1.0,
        shadow: 0.0,
        drop: 0.0,
    }
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn smoother(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}

pub fn shape(win: R, icon: R, p: f64) -> Vec<(f64, f64, f64)> {
    let squeeze = smooth(p / 0.38);
    let slide = smoother((p - 0.05) / 0.95);
    shape_with(win, icon, squeeze, slide)
}

pub fn shape_for(win: R, icon: R, t: f64, dir: GenieDir) -> Vec<(f64, f64, f64)> {
    let t = t.clamp(0.0, 1.0);
    match dir {
        GenieDir::Minimize => shape(win, icon, t),
        GenieDir::Restore => {
            let u = 0.45 * (1.0 - (1.0 - t).powi(2)) + 0.55 * smooth(t);
            let slide = 1.0 - u;
            let squeeze = 1.0 - smooth((u - 0.42) / 0.58);
            shape_with(win, icon, squeeze, slide)
        }
    }
}

fn shape_with(win: R, icon: R, squeeze: f64, slide: f64) -> Vec<(f64, f64, f64)> {
    let travel = icon.bottom() - win.y;
    let funnel = (icon.y - win.y).max(1.0);
    (0..=ROWS)
        .map(|i| {
            let v = i as f64 / ROWS as f64;
            let y = (win.y + win.h * v + travel * slide).min(icon.bottom());
            let f = smooth((y - win.y) / funnel);
            let l = win.x + (icon.x - win.x) * f * squeeze;
            let r = win.right() + (icon.right() - win.right()) * f * squeeze;
            (l, r, y)
        })
        .collect()
}

/// Compute Wizzly's analytic Bezier funnel parameters `(top_l, top_r, bot_l, bot_r, cur_top_y, cur_bot_y, swallowed_v)`
/// in monitor-local coordinates `(0..surf_w, 0..surf_h)` at normalized progress `t` (`0.0..=1.0`).
fn funnel_params(win: R, icon: R, t: f64, dir: GenieDir, opacity: f32, surf_w: f32, surf_h: f32, inv_tex_w: f32, corner_r: f32) -> GenieParams {
    let t = t.clamp(0.0, 1.0);
    let (bot_pinch, top_pinch, slide) = match dir {
        GenieDir::Minimize => {
            // Phase 1 (0..0.36): bottom corners pinch rapidly toward dock icon;
            // Phase 2 (0.04..1.0): window glides downward and gets swallowed into the icon.
            let bp = smooth(t / 0.36);
            let tp = smooth((t - 0.16) / 0.78);
            let sl = smoother((t - 0.03) / 0.97);
            (bp, tp, sl)
        }
        GenieDir::Restore => {
            // Smooth continuous expansion all the way to t=1.0 without stalling near full size.
            let u = smooth(t);
            let sl = 1.0 - u;
            let bp = 1.0 - smooth((u - 0.36) / 0.64);
            let tp = 1.0 - smooth((u - 0.06) / 0.74);
            (bp, tp, sl)
        }
    };

    let travel = (icon.bottom() - win.y).max(1.0);
    let cur_top_y = (win.y + travel * slide).min(icon.bottom() - 2.0);
    let virt_bot_y = win.bottom() + travel * slide;
    let cur_bot_y = virt_bot_y.min(icon.bottom()).max(cur_top_y + 2.0);

    let swallowed_v = if win.h > 1.0 {
        ((virt_bot_y - cur_bot_y) / win.h).clamp(0.0, 0.985) as f32
    } else {
        0.0
    };

    let top_l = (win.x + (icon.x - win.x) * top_pinch) as f32;
    let top_r = (win.right() + (icon.right() - win.right()) * top_pinch) as f32;
    let bot_l = (win.x + (icon.x - win.x) * bot_pinch) as f32;
    let bot_r = (win.right() + (icon.right() - win.right()) * bot_pinch) as f32;

    let quad_l = top_l.min(bot_l).floor() - 2.0;
    let quad_r = top_r.max(bot_r).ceil() + 2.0;
    let quad_t = (cur_top_y as f32).floor() - 2.0;
    let quad_b = (cur_bot_y as f32).ceil() + 2.0;

    GenieParams {
        top_l,
        top_r,
        bot_l,
        bot_r,
        cur_top_y: cur_top_y as f32,
        cur_bot_y: cur_bot_y as f32,
        swallowed_v,
        opacity: opacity.clamp(0.0, 1.0),
        quad_l: quad_l.max(0.0),
        quad_t: quad_t.max(0.0),
        quad_r: quad_r.min(surf_w),
        quad_b: quad_b.min(surf_h),
        surf_w,
        surf_h,
        inv_tex_w,
        corner_r,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Moving,
    Landed,
    Done,
}

unsafe extern "system" fn overlay_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(h, msg, w, l),
    }
}

fn shaders() -> Option<&'static (Vec<u8>, Vec<u8>)> {
    static CODE: OnceLock<Option<(Vec<u8>, Vec<u8>)>> = OnceLock::new();
    CODE.get_or_init(|| unsafe {
        let vs = crate::glass::compile_hlsl(GENIE_SHADER, s!("vs_main"), s!("vs_4_0")).ok()?;
        let ps = crate::glass::compile_hlsl(GENIE_SHADER, s!("ps_main"), s!("ps_4_0")).ok()?;
        Some((vs, ps))
    })
    .as_ref()
}

struct GenieJob {
    mon_rect: RECT,
    img_w: u32,
    img_h: u32,
    pixels: Vec<u8>,
    win: R,
    icon: R,
    corner_r: f32,
    dir: GenieDir,
    flyout: bool,
    duration: f64,
    state: Arc<AtomicU8>,
    frame0_tx: Option<std::sync::mpsc::SyncSender<()>>,
}

struct WorkerShared {
    job: Mutex<Option<GenieJob>>,
    overlay_hwnd: Mutex<isize>,
}

impl WorkerShared {
    fn wake(&self) {
        let raw = *self.overlay_hwnd.lock().unwrap_or_else(|e| e.into_inner());
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(HWND(raw as *mut _), WM_APP_GENIE_WAKE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Pre-warm the standalone `halo-genie-gpu` D3D11/DComp worker on a background thread so the first click has zero cold-start hitch.
pub fn warm_up() {
    let _ = std::thread::Builder::new().name("halo-genie-warm".into()).spawn(|| {
        let _ = worker();
    });
}

fn worker() -> Option<&'static Arc<WorkerShared>> {
    static WORKER: OnceLock<Option<Arc<WorkerShared>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            shaders()?;
            let shared = Arc::new(WorkerShared {
                job: Mutex::new(None),
                overlay_hwnd: Mutex::new(0),
            });
            let shared_cl = shared.clone();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<bool>(1);
            std::thread::Builder::new()
                .name("halo-genie-gpu".into())
                .spawn(move || genie_worker_loop(shared_cl, ready_tx))
                .ok()?;
            if ready_rx.recv().unwrap_or(false) {
                Some(shared)
            } else {
                None
            }
        })
        .as_ref()
}

struct GpuSurface {
    hwnd: HWND,
    mon_rect: RECT,
    surf_w: u32,
    surf_h: u32,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuf: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    raster: ID3D11RasterizerState,
    blend: ID3D11BlendState,
}

impl GpuSurface {
    unsafe fn create(mon_rect: RECT) -> Result<Self> {
        let (vsb, psb) = shaders().ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let surf_w = (mon_rect.right - mon_rect.left).max(64) as u32;
        let surf_h = (mon_rect.bottom - mon_rect.top).max(64) as u32;

        static REG: OnceLock<()> = OnceLock::new();
        let hinst = GetModuleHandleW(None)?;
        REG.get_or_init(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(overlay_proc),
                hInstance: hinst.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        });

        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            CLASS,
            w!("Halo Genie GPU Overlay"),
            WS_POPUP,
            mon_rect.left,
            mon_rect.top,
            surf_w as i32,
            surf_h as i32,
            None,
            None,
            hinst,
            None,
        )?;

        let mut dev: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
        let dev = dev.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let ctx = ctx.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

        let dxgi: IDXGIDevice = dev.cast()?;
        if let Ok( dxgi1 ) = dev.cast::<IDXGIDevice1>() {
            // MaximumFrameLatency = 1 eliminates swapchain queue lag!
            let _ = dxgi1.SetMaximumFrameLatency(1);
        }
        let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: surf_w,
            Height: surf_h,
            Format: FMT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 3,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let swap = factory.CreateSwapChainForComposition(&dev, &desc, None)?;
        let dcomp = crate::gfx::dcomp_create_device(&dxgi)?;
        let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
        let visual = dcomp.CreateVisual()?;
        visual.SetContent(&swap)?;
        target.SetRoot(&visual)?;
        dcomp.Commit()?;

        let mut vs = None;
        dev.CreateVertexShader(vsb, None, Some(&mut vs))?;
        let mut ps = None;
        dev.CreatePixelShader(psb, None, Some(&mut ps))?;

        let mut cbuf = None;
        dev.CreateBuffer(
            &D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<GenieParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            },
            None,
            Some(&mut cbuf),
        )?;

        let mut sampler = None;
        dev.CreateSamplerState(
            &D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            },
            Some(&mut sampler),
        )?;

        let mut raster = None;
        dev.CreateRasterizerState(
            &D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                MultisampleEnable: false.into(),
                DepthClipEnable: false.into(),
                ..Default::default()
            },
            Some(&mut raster),
        )?;

        let mut bd = D3D11_BLEND_DESC::default();
        bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut blend = None;
        dev.CreateBlendState(&bd, Some(&mut blend))?;

        let missing = || windows::core::Error::from(E_FAIL);
        Ok(Self {
            hwnd,
            mon_rect,
            surf_w,
            surf_h,
            dev,
            ctx,
            swap,
            dcomp,
            _target: target,
            _visual: visual,
            vs: vs.ok_or_else(missing)?,
            ps: ps.ok_or_else(missing)?,
            cbuf: cbuf.ok_or_else(missing)?,
            sampler: sampler.ok_or_else(missing)?,
            raster: raster.ok_or_else(missing)?,
            blend: blend.ok_or_else(missing)?,
        })
    }

    unsafe fn ensure_monitor(&mut self, mon: RECT) -> Result<()> {
        if self.mon_rect == mon {
            return Ok(());
        }
        let w = (mon.right - mon.left).max(64) as u32;
        let h = (mon.bottom - mon.top).max(64) as u32;
        self.mon_rect = mon;
        let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, mon.left, mon.top, w as i32, h as i32, SWP_NOACTIVATE);
        if (w, h) != (self.surf_w, self.surf_h) {
            self.ctx.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            self.swap.ResizeBuffers(2, w, h, FMT, DXGI_SWAP_CHAIN_FLAG(0))?;
            self.surf_w = w;
            self.surf_h = h;
            let _ = self.dcomp.Commit();
        }
        Ok(())
    }

    unsafe fn upload_texture(&self, w: u32, h: u32, pixels: &[u8]) -> Result<ID3D11ShaderResourceView> {
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const _,
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        self.dev.CreateTexture2D(
            &D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: FMT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            },
            Some(&init),
            Some(&mut tex),
        )?;
        let tex = tex.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let mut srv = None;
        self.dev.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
        srv.ok_or_else(|| windows::core::Error::from(E_FAIL))
    }

    unsafe fn draw_frame(&self, srv: &ID3D11ShaderResourceView, params: &GenieParams, sync_interval: u32) -> Result<()> {
        let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
        let mut rtv = None;
        self.dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
        let rtv = rtv.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

        self.ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0]);
        self.ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
        self.ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None::<&ID3D11DepthStencilView>);
        self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
            Width: self.surf_w as f32,
            Height: self.surf_h as f32,
            MaxDepth: 1.0,
            ..Default::default()
        }]));
        self.ctx.RSSetState(&self.raster);
        self.ctx.IASetInputLayout(None::<&ID3D11InputLayout>);
        self.ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        self.ctx.VSSetShader(&self.vs, None);
        self.ctx.VSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
        self.ctx.PSSetShader(&self.ps, None);
        self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
        self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        self.ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));

        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        self.ctx.Map(&self.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
        *(m.pData as *mut GenieParams) = *params;
        self.ctx.Unmap(&self.cbuf, 0);

        self.ctx.Draw(4, 0);

        self.ctx.PSSetShaderResources(0, Some(&[None]));
        self.ctx.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
        self.swap.Present(sync_interval, DXGI_PRESENT(0)).ok()
    }

    unsafe fn clear_and_hide(&self) {
        if let Ok(back) = self.swap.GetBuffer::<ID3D11Texture2D>(0) {
            let mut rtv = None;
            if self.dev.CreateRenderTargetView(&back, None, Some(&mut rtv)).is_ok() {
                if let Some(rtv) = rtv {
                    self.ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0]);
                    let _ = self.swap.Present(0, DXGI_PRESENT(0));
                }
            }
        }
        let _ = ShowWindow(self.hwnd, SW_HIDE);
    }
}

fn genie_worker_loop(shared: Arc<WorkerShared>, ready_tx: std::sync::mpsc::SyncSender<bool>) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
    let init_rect = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    let mut surf = match unsafe { GpuSurface::create(init_rect) } {
        Ok(s) => {
            *shared.overlay_hwnd.lock().unwrap_or_else(|e| e.into_inner()) = s.hwnd.0 as isize;
            let _ = ready_tx.send(true);
            s
        }
        Err(e) => {
            crate::pwarn!("halo-genie-gpu: hardware DComp init failed ({e})");
            let _ = ready_tx.send(false);
            return;
        }
    };

    loop {
        // 1. Drain all queued Win32 messages first (clears wakeups posted before our lock check).
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // 2. Pop queued job; if idle, sleep at 0% CPU in GetMessageW so Win32 messages
        // (`WM_WINDOWPOSCHANGING`, `HWND_BROADCAST`, DWM) never deadlock the UI thread.
        let maybe_job = shared.job.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(job) = maybe_job else {
            unsafe {
                let mut msg = MSG::default();
                let ret = GetMessageW(&mut msg, None, 0, 0);
                if ret.0 <= 0 {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            continue;
        };

        if job.state.load(Ordering::Acquire) == STATE_CANCELLED {
            continue;
        }

        unsafe {
            if surf.ensure_monitor(job.mon_rect).is_err() {
                job.state.store(STATE_DONE, Ordering::Release);
                continue;
            }
            let Ok(srv) = surf.upload_texture(job.img_w, job.img_h, &job.pixels) else {
                job.state.store(STATE_DONE, Ordering::Release);
                continue;
            };

            let sw = surf.surf_w as f32;
            let sh = surf.surf_h as f32;
            let inv_tex_w = 1.0 / (job.img_w.max(1) as f32);

            // Frame 0: present immediately and show topmost so there is ZERO blank gap before real window hides.
            let p0 = funnel_params(job.win, job.icon, 0.0, job.dir, if job.dir == GenieDir::Restore { 0.15 } else { 1.0 }, sw, sh, inv_tex_w, job.corner_r);
            let _ = surf.draw_frame(&srv, &p0, 0);
            let _ = surf.dcomp.Commit();
            let _ = SetWindowPos(surf.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let mut t0 = Instant::now();
            let _ = DwmFlush();
            if let Some(tx) = job.frame0_tx.as_ref() {
                let _ = tx.send(());
            }
            // For Minimize, hold Frame 0 for one extra VSync while the UI thread finishes
            // `ShowWindow(SW_MINIMIZE)` behind our opaque overlay (prevents double-image blink),
            // then anchor `t0` right before that VSync so the first motion frame advances cleanly.
            if !job.flyout && job.dir == GenieDir::Minimize {
                t0 = Instant::now();
                let _ = DwmFlush();
            }

            let mut signalled_restore = false;
            let mut fade_t0: Option<Instant> = None;
            let mut flyout_hold: u8 = 0;

            loop {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                // Preempt immediately if user clicked another app mid-flight!
                if job.state.load(Ordering::Acquire) == STATE_CANCELLED || shared.job.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                    break;
                }

                let elapsed = t0.elapsed().as_secs_f64();
                let t = (elapsed / job.duration.max(0.05)).min(1.0);

                // For Restore, wake the real window underneath at t>=0.78 (~70ms before landing)
                // so heavy windows (Chrome/VS Code/Explorer) finish repainting behind our topmost
                // overlay before the 3-frame end crossfade dissolves seamlessly into the live window.
                if !job.flyout && job.dir == GenieDir::Restore && !signalled_restore && t >= 0.78 {
                    signalled_restore = true;
                    job.state.store(STATE_LANDED, Ordering::Release);
                }

                let alpha = if let Some(ft0) = fade_t0 {
                    let ft = (ft0.elapsed().as_secs_f64() / RESTORE_FADE).min(1.0);
                    (1.0 - smooth(ft)) as f32
                } else {
                    match job.dir {
                        GenieDir::Minimize if t > 0.80 => (1.0 - smooth((t - 0.80) / 0.20)) as f32,
                        GenieDir::Restore if t < 0.08 => (0.15 + 0.85 * smooth(t / 0.08)) as f32,
                        _ => 1.0,
                    }
                };

                let p = funnel_params(job.win, job.icon, t, job.dir, alpha, sw, sh, inv_tex_w, job.corner_r);
                if surf.draw_frame(&srv, &p, 0).is_err() {
                    job.state.store(STATE_DONE, Ordering::Release);
                    break;
                }
                let _ = DwmFlush();

                if flyout_hold > 0 {
                    flyout_hold -= 1;
                    if flyout_hold == 0 {
                        job.state.store(STATE_DONE, Ordering::Release);
                        break;
                    }
                } else if let Some(ft0) = fade_t0 {
                    if ft0.elapsed().as_secs_f64() >= RESTORE_FADE {
                        job.state.store(STATE_DONE, Ordering::Release);
                        break;
                    }
                } else if t >= 1.0 {
                    if job.flyout && job.dir == GenieDir::Restore {
                        // Reveal the real flyout window behind our final frame for 2 VSyncs so DWM
                        // maps its DirectComposition visual tree before our overlay hides.
                        signalled_restore = true;
                        job.state.store(STATE_LANDED, Ordering::Release);
                        flyout_hold = 2;
                    } else if !job.flyout && job.dir == GenieDir::Restore {
                        fade_t0 = Some(Instant::now());
                    } else {
                        job.state.store(STATE_DONE, Ordering::Release);
                        break;
                    }
                }
            }

            // Only hide overlay if no new job is queued right behind this one.
            if shared.job.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                surf.clear_and_hide();
            }
        }
    }
}

pub struct GenieGpu {
    state: Arc<AtomicU8>,
    shared: Arc<WorkerShared>,
    reported_landed: bool,
}

impl Drop for GenieGpu {
    fn drop(&mut self) {
        if self.state.load(Ordering::Acquire) != STATE_DONE {
            self.state.store(STATE_CANCELLED, Ordering::Release);
            self.shared.wake();
        }
    }
}

impl GenieGpu {
    #[allow(dead_code)]
    pub fn new(mon: &MonitorInfo, img: &Image, win_rc: RECT, icon: Rect, dir: GenieDir, _shared: SharedD3d) -> Result<Self> {
        Self::start_worker_job(mon, img, win_rc, icon, dir, false)
    }

    #[allow(dead_code)]
    pub fn new_flyout(mon: &MonitorInfo, img: &Image, win_rc: RECT, icon: Rect, dir: GenieDir, _shared: SharedD3d) -> Result<Self> {
        Self::start_worker_job(mon, img, win_rc, icon, dir, true)
    }

    pub fn start_standalone(mon: &MonitorInfo, img: &Image, win_rc: RECT, icon: Rect, dir: GenieDir, flyout: bool) -> Result<Self> {
        Self::start_worker_job(mon, img, win_rc, icon, dir, flyout)
    }

    fn start_worker_job(mon: &MonitorInfo, img: &Image, win_rc: RECT, icon: Rect, dir: GenieDir, flyout: bool) -> Result<Self> {
        if img.width == 0 || img.height == 0 {
            return Err(E_FAIL.into());
        }
        let shared = worker().ok_or_else(|| windows::core::Error::from(E_FAIL))?.clone();

        let ox = mon.rect.left as f64;
        let oy = mon.rect.top as f64;
        let win_abs = R {
            x: win_rc.left as f64,
            y: win_rc.top as f64,
            w: (win_rc.right - win_rc.left).max(1) as f64,
            h: (win_rc.bottom - win_rc.top).max(1) as f64,
        };
        let look = if flyout { look_of_flyout(win_abs, mon) } else { look_of(win_abs, mon) };

        let win = R { x: win_abs.x - ox, y: win_abs.y - oy, w: win_abs.w, h: win_abs.h };
        let icon = R {
            x: icon.x as f64 - ox,
            y: icon.y as f64 - oy,
            w: (icon.w as f64).max(12.0),
            h: (icon.h as f64).max(12.0),
        };
        let duration = if flyout {
            FLYOUT_SECS
        } else if dir == GenieDir::Restore {
            RESTORE_SECS
        } else {
            MINIMIZE_SECS
        };

        let state = Arc::new(AtomicU8::new(STATE_MOVING));
        let (frame0_tx, frame0_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let job = GenieJob {
            mon_rect: mon.rect,
            img_w: img.width,
            img_h: img.height,
            pixels: img.pixels.clone(),
            win,
            icon,
            corner_r: look.radius,
            dir,
            flyout,
            duration,
            state: state.clone(),
            frame0_tx: Some(frame0_tx),
        };

        {
            let mut guard = shared.job.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(job);
        }
        shared.wake();
        // Wait briefly (~1-4 ms) until Frame 0 is visible on DComp so hiding the real window has 0 blank gap.
        let _ = frame0_rx.recv_timeout(std::time::Duration::from_millis(60));

        Ok(Self { state, shared, reported_landed: false })
    }

    pub fn raise_topmost(&self) {
        if self.state.load(Ordering::Acquire) == STATE_DONE {
            return;
        }
        let raw = *self.shared.overlay_hwnd.lock().unwrap_or_else(|e| e.into_inner());
        if raw != 0 {
            unsafe {
                let _ = SetWindowPos(
                    HWND(raw as *mut _),
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
            }
        }
    }

    /// Non-blocking status poll on UI thread (`< 10 ns` atomic load; actual rendering runs at VBlank on `halo-genie-gpu`).
    pub fn frame(&mut self, _dt: f64) -> Step {
        match self.state.load(Ordering::Acquire) {
            STATE_MOVING => Step::Moving,
            STATE_LANDED => {
                if !self.reported_landed {
                    self.reported_landed = true;
                    Step::Landed
                } else {
                    Step::Moving
                }
            }
            _ => Step::Done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_starts_at_window_and_lands_in_icon() {
        let win = R { x: 200.0, y: 100.0, w: 900.0, h: 600.0 };
        let icon = R { x: 920.0, y: 1000.0, w: 44.0, h: 44.0 };
        let start = shape(win, icon, 0.0);
        assert_eq!(start.len(), ROWS + 1);
        assert!(start.iter().all(|&(l, r, _)| (l - win.x).abs() < 1e-9 && (r - win.right()).abs() < 1e-9));
        assert!((start[0].2 - win.y).abs() < 1e-9 && (start[ROWS].2 - win.bottom()).abs() < 1e-9);
        let mid = shape(win, icon, 0.4);
        assert!(mid[ROWS].1 - mid[ROWS].0 < mid[0].1 - mid[0].0);
        let end = shape(win, icon, 1.0);
        assert!(end.iter().all(|&(l, r, y)| (y - icon.bottom()).abs() < 1e-6
            && l >= icon.x - 1e-6
            && r <= icon.right() + 1e-6));
    }

    #[test]
    fn restore_shape_moves_continuously_without_late_stall() {
        let win = R { x: 0.0, y: 0.0, w: 1920.0, h: 1040.0 };
        let icon = R { x: 936.0, y: 1020.0, w: 48.0, h: 48.0 };
        let mut prev_top = f64::INFINITY;
        for step in 0..=20 {
            let t = step as f64 / 20.0;
            let rows = shape_for(win, icon, t, GenieDir::Restore);
            let top_y = rows[0].2;
            assert!(top_y <= prev_top + 1e-9);
            if step > 0 {
                assert!(top_y < prev_top);
            }
            prev_top = top_y;
        }
        let landed = shape_for(win, icon, 1.0, GenieDir::Restore);
        assert!((landed[0].2 - win.y).abs() < 1e-6);
        assert!((landed[0].0 - win.x).abs() < 1e-6);
        assert!((landed[0].1 - win.right()).abs() < 1e-6);

        let r40 = shape_for(win, icon, 0.40, GenieDir::Restore);
        let r70 = shape_for(win, icon, 0.70, GenieDir::Restore);
        let total_travel = icon.bottom() - win.y;
        assert!((r40[0].2 - r70[0].2) > total_travel * 0.25);
    }

    #[test]
    fn minimize_moves_immediately_after_launch() {
        let win = R { x: 100.0, y: 100.0, w: 800.0, h: 600.0 };
        let icon = R { x: 480.0, y: 1000.0, w: 48.0, h: 48.0 };
        let early = shape(win, icon, 0.12);
        assert!(early[0].2 > win.y);
    }

    #[test]
    fn flyout_look_has_zero_rectangular_shadow_and_radius() {
        let mon = MonitorInfo {
            handle: 1,
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1040 },
            dpi: 144,
        };
        let look = look_of_flyout(R { x: 500.0, y: 400.0, w: 348.0, h: 416.0 }, &mon);
        assert_eq!(look.shadow, 0.0);
        assert_eq!(look.radius, 0.0);
        assert!(look.margin >= 3.0 && look.margin <= 4.0);
    }

    #[test]
    fn analytic_funnel_params_swallow_window_smoothly() {
        let win = R { x: 100.0, y: 80.0, w: 1200.0, h: 800.0 };
        let icon = R { x: 900.0, y: 1010.0, w: 48.0, h: 48.0 };
        let p0 = funnel_params(win, icon, 0.0, GenieDir::Minimize, 1.0, 1920.0, 1080.0, 1.0 / 1200.0, 8.0);
        assert!((p0.top_l - 100.0).abs() < 0.01);
        assert!((p0.swallowed_v - 0.0).abs() < 0.01);

        let p_mid = funnel_params(win, icon, 0.55, GenieDir::Minimize, 1.0, 1920.0, 1080.0, 1.0 / 1200.0, 8.0);
        assert!(p_mid.bot_r - p_mid.bot_l < p_mid.top_r - p_mid.top_l);
        assert!(p_mid.swallowed_v > 0.15, "window bottom must be getting swallowed into icon");
    }
}
