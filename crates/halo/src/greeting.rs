//! Startup island greeting animations:
//! - Every app launch: cursive write-on "hello" (Apple-inspired).
//! - First-time install or after app update: cursive write-on "Welcome" + sparkles.
//!
//! Pure Direct2D/CoreGraphics vector strokes (`Canvas::path`): zero new crates,
//! zero idle CPU once the ~2.3–2.8 s animation completes.

use crate::island::Geom;
use crate::state::{AppState, GreetingKind};
use crate::ui::Ui;
use halo_core::geom::{clamp01, Point, Rect};
use halo_core::svgpath::Seg;

pub const HELLO_DURATION: f64 = 2.8;
pub const WELCOME_DURATION: f64 = 3.3;

pub fn geom(st: &AppState) -> Geom {
    match st.greeting.map(|g| g.kind) {
        Some(GreetingKind::Welcome) => Geom::new(224.0, 44.0, 22.0),
        _ => Geom::new(164.0, 40.0, 20.0),
    }
}

enum Cmd {
    Move(f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
}

/// Apple-inspired continuous cursive "hello" in design space (~8..106 x 5..33).
const HELLO_PATH: &[Cmd] = &[
    // h: tall upstroke, top loop, slanted downstroke, arch
    Cmd::Move(8.0, 27.0),
    Cmd::Cubic(14.0, 22.0, 23.0, 12.0, 22.0, 7.0),
    Cmd::Cubic(21.0, 4.0, 17.5, 5.5, 16.5, 11.0),
    Cmd::Cubic(15.0, 18.0, 14.5, 25.5, 14.0, 32.0),
    Cmd::Cubic(15.5, 25.0, 21.0, 19.5, 25.0, 20.0),
    Cmd::Cubic(28.5, 20.5, 27.5, 28.5, 29.0, 31.0),
    Cmd::Cubic(30.5, 32.8, 34.5, 31.0, 38.0, 27.5),
    // e: loop up-right, back-left, rounded base
    Cmd::Cubic(43.5, 23.0, 46.5, 20.5, 44.0, 19.2),
    Cmd::Cubic(41.0, 18.0, 36.8, 22.5, 37.5, 28.0),
    Cmd::Cubic(38.2, 32.5, 44.5, 32.5, 49.5, 27.5),
    // l (1st): tall loop
    Cmd::Cubic(55.5, 21.5, 62.0, 11.5, 60.5, 6.8),
    Cmd::Cubic(59.2, 4.0, 56.0, 6.2, 54.8, 12.0),
    Cmd::Cubic(53.2, 19.5, 52.5, 26.5, 54.2, 30.8),
    Cmd::Cubic(55.5, 33.0, 60.0, 32.0, 64.0, 27.5),
    // l (2nd): tall loop
    Cmd::Cubic(70.0, 21.5, 76.5, 11.5, 75.0, 6.8),
    Cmd::Cubic(73.7, 4.0, 70.5, 6.2, 69.3, 12.0),
    Cmd::Cubic(67.7, 19.5, 67.0, 26.5, 68.7, 30.8),
    Cmd::Cubic(70.0, 33.0, 74.5, 32.0, 78.5, 27.5),
    // o: rounded bowl + graceful exit flick
    Cmd::Cubic(82.5, 22.5, 88.5, 19.0, 91.5, 22.0),
    Cmd::Cubic(93.8, 24.5, 91.0, 31.8, 85.0, 32.2),
    Cmd::Cubic(79.5, 32.5, 78.5, 25.5, 82.0, 21.2),
    Cmd::Cubic(85.2, 18.2, 91.5, 20.5, 92.8, 24.2),
    Cmd::Cubic(94.2, 26.2, 99.5, 25.8, 105.0, 22.0),
];

/// Flowing calligraphic "Welcome" in design space (~6..146 x 6..33).
const WELCOME_PATH: &[Cmd] = &[
    // Capital W
    Cmd::Move(6.0, 12.5),
    Cmd::Cubic(8.5, 8.0, 11.5, 8.5, 12.5, 14.0),
    Cmd::Cubic(13.8, 21.0, 14.5, 29.0, 16.2, 31.5),
    Cmd::Cubic(18.0, 33.2, 20.5, 24.0, 22.8, 16.0),
    Cmd::Cubic(24.0, 12.2, 25.0, 12.2, 26.0, 16.5),
    Cmd::Cubic(27.2, 22.5, 28.0, 29.5, 29.8, 31.5),
    Cmd::Cubic(31.8, 33.2, 35.2, 22.0, 38.2, 10.5),
    Cmd::Cubic(39.2, 7.5, 41.2, 7.2, 42.2, 9.5),
    // e
    Cmd::Move(39.5, 27.2),
    Cmd::Cubic(44.5, 24.0, 48.0, 21.0, 45.8, 19.6),
    Cmd::Cubic(43.0, 18.4, 39.2, 22.5, 40.0, 28.0),
    Cmd::Cubic(40.8, 32.4, 46.5, 32.4, 51.2, 27.6),
    // l
    Cmd::Cubic(56.5, 21.5, 62.2, 11.5, 60.8, 7.2),
    Cmd::Cubic(59.5, 4.8, 56.8, 6.8, 55.6, 12.5),
    Cmd::Cubic(54.2, 19.8, 53.6, 26.5, 55.2, 30.8),
    Cmd::Cubic(56.4, 32.8, 60.5, 31.8, 64.2, 27.6),
    // c
    Cmd::Cubic(67.5, 23.5, 72.2, 19.4, 75.0, 21.4),
    Cmd::Cubic(73.2, 19.8, 67.5, 21.5, 66.8, 27.2),
    Cmd::Cubic(66.2, 32.2, 72.5, 32.8, 77.8, 27.6),
    // o
    Cmd::Cubic(81.2, 23.0, 86.8, 19.2, 89.8, 22.0),
    Cmd::Cubic(92.0, 24.4, 89.2, 31.6, 83.8, 32.0),
    Cmd::Cubic(78.6, 32.2, 77.8, 25.4, 81.2, 21.4),
    Cmd::Cubic(84.2, 18.4, 89.8, 20.6, 91.2, 24.2),
    Cmd::Cubic(92.5, 26.0, 96.2, 25.4, 98.8, 22.8),
    // m
    Cmd::Cubic(100.5, 20.5, 102.2, 20.5, 102.8, 24.5),
    Cmd::Cubic(103.2, 27.8, 103.0, 30.8, 103.2, 31.6),
    Cmd::Cubic(104.2, 25.2, 107.8, 20.2, 110.5, 20.8),
    Cmd::Cubic(112.5, 21.4, 112.0, 28.0, 112.4, 31.6),
    Cmd::Cubic(113.5, 25.2, 117.2, 20.2, 120.0, 20.8),
    Cmd::Cubic(122.2, 21.4, 121.6, 28.8, 123.2, 31.2),
    Cmd::Cubic(124.5, 32.8, 127.8, 31.2, 130.8, 27.6),
    // e + exit flourish
    Cmd::Cubic(135.8, 23.2, 138.8, 20.8, 136.6, 19.6),
    Cmd::Cubic(133.8, 18.4, 130.0, 22.5, 130.8, 28.0),
    Cmd::Cubic(131.6, 32.5, 138.5, 32.2, 145.0, 25.5),
];

fn sample_subpaths(cmds: &[Cmd]) -> Vec<Vec<(f32, f32)>> {
    const STEPS: usize = 14;
    let mut subpaths: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut cur = (0.0f32, 0.0f32);
    for cmd in cmds {
        match *cmd {
            Cmd::Move(x, y) => {
                cur = (x, y);
                subpaths.push(vec![cur]);
            }
            Cmd::Cubic(x1, y1, x2, y2, x3, y3) => {
                if subpaths.is_empty() {
                    subpaths.push(vec![cur]);
                }
                let path = subpaths.last_mut().unwrap();
                let (x0, y0) = cur;
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let mt = 1.0 - t;
                    let mt2 = mt * mt;
                    let t2 = t * t;
                    let x = mt2 * mt * x0 + 3.0 * mt2 * t * x1 + 3.0 * mt * t2 * x2 + t2 * t * x3;
                    let y = mt2 * mt * y0 + 3.0 * mt2 * t * y1 + 3.0 * mt * t2 * y2 + t2 * t * y3;
                    path.push((x, y));
                }
                cur = (x3, y3);
            }
        }
    }
    subpaths
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = clamp01(t);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

fn ease_out_back(t: f32) -> f32 {
    let t = clamp01(t);
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2)
}

fn draw_sparkle(ui: &mut Ui, cx: f32, cy: f32, r: f32, color: halo_core::geom::Color) {
    if r <= 0.3 {
        return;
    }
    let ir = r * 0.24;
    let segs = [
        Seg::MoveTo(cx, cy - r),
        Seg::QuadTo(cx + ir, cy - ir, cx + r, cy),
        Seg::QuadTo(cx + ir, cy + ir, cx, cy + r),
        Seg::QuadTo(cx - ir, cy + ir, cx - r, cy),
        Seg::QuadTo(cx - ir, cy - ir, cx, cy - r),
        Seg::Close,
    ];
    ui.c.path(&segs, Some(color), None);
}

pub fn draw(ui: &mut Ui, st: &AppState, body: Rect) {
    let Some(g) = st.greeting else { return };
    let p = clamp01(((st.now - g.started_at) / g.duration.max(0.1)) as f32);

    // Apple / Lottie Trim-Path phases:
    // 0.00..0.48 write-on (front -> back), 0.48..0.62 hold,
    // 0.62..0.96 un-draw from front -> back (trimStart 0 -> 1),
    // 0.80..1.00 smooth fade-out.
    let draw_t = ease_in_out_cubic(p / 0.48);
    let erase_t = ease_in_out_cubic((p - 0.62) / 0.34);
    let fade_in = clamp01(p / 0.06);
    let fade_out = 1.0 - ease_in_out_cubic((p - 0.80) / 0.20);
    let alpha = fade_in * fade_out;
    if alpha <= 0.01 || erase_t >= 0.999 {
        return;
    }

    let cmds = match g.kind {
        GreetingKind::Hello => HELLO_PATH,
        GreetingKind::Welcome => WELCOME_PATH,
    };
    let subpaths = sample_subpaths(cmds);

    // Measure design bounds & total arc length.
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
    let mut total_len = 0.0f32;
    for sp in &subpaths {
        for (i, &(x, y)) in sp.iter().enumerate() {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            if i > 0 {
                let (px, py) = sp[i - 1];
                total_len += (x - px).hypot(y - py);
            }
        }
    }
    if total_len <= 1e-3 {
        return;
    }

    // Fit centered inside the pill body with comfortable padding.
    let pad_x = if g.kind == GreetingKind::Welcome { 24.0 } else { 22.0 };
    let pad_y = 7.0;
    let avail_w = (body.w - pad_x * 2.0).max(16.0);
    let avail_h = (body.h - pad_y * 2.0).max(12.0);
    let src_w = (max_x - min_x).max(1.0);
    let src_h = (max_y - min_y).max(1.0);
    let scale = (avail_w / src_w).min(avail_h / src_h);
    let ox = body.center().x - (min_x + max_x) * 0.5 * scale;
    let oy = body.center().y - (min_y + max_y) * 0.5 * scale;
    let map = |x: f32, y: f32| (ox + x * scale, oy + y * scale);

    // Emit visible slice [start_len, end_len] (write-on then erase from front to back).
    let start_len = total_len * erase_t;
    let end_len = total_len * draw_t;
    let mut acc = 0.0f32;
    let mut segs: Vec<Seg> = Vec::with_capacity(256);
    let mut tip: Option<(f32, f32)> = None;

    'outer: for sp in &subpaths {
        if sp.len() < 2 {
            continue;
        }
        let mut in_seg = false;
        for i in 1..sp.len() {
            let (ax, ay) = sp[i - 1];
            let (bx, by) = sp[i];
            let d = (bx - ax).hypot(by - ay);
            let seg_start = acc;
            let seg_end = acc + d;
            acc = seg_end;

            if d <= 1e-4 || seg_end <= start_len {
                continue;
            }
            if seg_start >= end_len {
                break 'outer;
            }

            let t0 = clamp01((start_len - seg_start) / d);
            let t1 = clamp01((end_len - seg_start) / d);
            if t1 > t0 {
                let (x0, y0) = map(ax + (bx - ax) * t0, ay + (by - ay) * t0);
                let (x1, y1) = map(ax + (bx - ax) * t1, ay + (by - ay) * t1);
                if !in_seg {
                    segs.push(Seg::MoveTo(x0, y0));
                    in_seg = true;
                }
                segs.push(Seg::LineTo(x1, y1));
                tip = Some((x1, y1));
            }
            if seg_end >= end_len {
                break 'outer;
            }
        }
    }

    if segs.is_empty() {
        return;
    }

    let look = ui.c.look();
    let ink = look.ink;
    let accent = look.accent.unwrap_or(st.accent);
    let stroke_w = if g.kind == GreetingKind::Welcome { 2.1 } else { 2.4 };

    // Soft theme-accent glow under the cursive stroke + crisp ink stroke on top.
    ui.c.path(&segs, None, Some((accent.with_alpha(0.24 * alpha), stroke_w + 2.4)));
    ui.c.path(&segs, None, Some((ink.with_alpha(0.96 * alpha), stroke_w)));

    // Subtle glowing pen tip while writing.
    if erase_t <= 0.001 && draw_t > 0.02 && draw_t < 0.985 {
        if let Some((tx, ty)) = tip {
            let tip_alpha = alpha * (1.0 - clamp01((draw_t - 0.92) / 0.065));
            ui.c.fill_circle(Point::new(tx, ty), 3.6, accent.with_alpha(0.32 * tip_alpha));
            ui.c.fill_circle(Point::new(tx, ty), 1.6, ink.with_alpha(0.95 * tip_alpha));
        }
    }

    // Celebratory sparkles for Welcome (first install / after update).
    if g.kind == GreetingKind::Welcome && p > 0.36 {
        let sparkles = [
            (body.x + 16.0, body.y + 11.0, 4.2f32, 0.36f32),
            (body.right() - 16.0, body.y + 12.0, 4.8f32, 0.42f32),
            (body.right() - 25.0, body.bottom() - 10.0, 3.2f32, 0.48f32),
        ];
        for (sx, sy, max_r, delay) in sparkles {
            let sp = clamp01((p - delay) / 0.16);
            if sp > 0.0 {
                let s = ease_out_back(sp).max(0.0);
                let twinkle = 0.85 + 0.15 * ((p - delay) * 18.0).sin();
                draw_sparkle(ui, sx, sy, max_r * s * twinkle, accent.with_alpha(0.90 * alpha));
            }
        }
    }
}
