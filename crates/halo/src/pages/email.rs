//! Email add-on page: rephrase & fix grammar of a pasted draft, or generate a
//! complete email from a short prompt, in 5 tones via Pollinations AI
//! (`services::email`). Nothing runs at rest; animation only ticks during
//! page entrance and while a request is in flight.

use super::card::{fill_box, pill_card, stroke_box};
use super::entrance::{scaled, Entrance};
use super::settings::{picker, picker_width};
use super::PageKind;
use crate::commands::Command;
use crate::gfx::{TextStyle, Weight};
use crate::icons::Icon;
use crate::state::{AppState, EmailMode, EmailTone};
use crate::ui::{wid, PillStyle, Ui, PILL_GAP, PILL_SMALL};
use halo_core::geom::{palette, Color, Point, Rect};

const HEIGHT: f32 = 224.0;
const CARD_R: f32 = 14.0;
const BAR_H: f32 = 28.0;
const INPUT_MAX: usize = 2000;

pub fn height(_st: &AppState) -> f32 {
    HEIGHT
}

pub fn draw(ui: &mut Ui, st: &mut AppState, area: Rect) {
    let e = Entrance::of(ui, st, PageKind::Email);
    let accent = st.accent;
    let card = pill_card(st, area);

    // Top control bar: Mode segmented picker (left) + Tone segmented picker (right).
    // Uses Halo's native gliding `settings::picker` so it blends with every theme.
    let mode_names = [EmailMode::Rephrase.label(), EmailMode::Generate.label()];
    let tone_names = [
        EmailTone::Formal.label(),
        EmailTone::Friendly.label(),
        EmailTone::Concise.label(),
        EmailTone::Polite.label(),
        EmailTone::Persuasive.label(),
    ];
    let mode_w = picker_width(ui, &mode_names);
    let tone_w = picker_width(ui, &tone_names);
    let single_row = mode_w + tone_w + 8.0 <= area.w;

    let mode_sel = match st.ui.em_mode {
        EmailMode::Rephrase => 0,
        EmailMode::Generate => 1,
    };
    if let Some(i) = picker(ui, "email.mode", area.x, area.y, BAR_H, &mode_names, mode_sel) {
        st.ui.em_mode = if i == 1 { EmailMode::Generate } else { EmailMode::Rephrase };
    }

    let tone_sel = EmailTone::ALL.iter().position(|t| *t == st.ui.em_tone).unwrap_or(0);
    let (tone_x, tone_y, body_y) = if single_row {
        (area.right() - tone_w, area.y, area.y + BAR_H + 10.0)
    } else {
        (area.x, area.y + BAR_H + 6.0, area.y + 2.0 * BAR_H + 14.0)
    };
    if let Some(i) = picker(ui, "email.tone", tone_x, tone_y, BAR_H, &tone_names, tone_sel) {
        if let Some(&t) = EmailTone::ALL.get(i) {
            st.ui.em_tone = t;
            if !st.ui.em_output.is_empty() && !st.ui.em_input.trim().is_empty() && !st.ui.em_loading {
                trigger(st);
            }
        }
    }

    // Two concentric cards side by side (follows Pill's 40pt bottom corners automatically).
    let body = Rect::new(area.x, body_y, area.w, (area.bottom() - body_y).max(96.0));
    let gap = 10.0;
    let col_w = (body.w - gap) / 2.0;
    let left = Rect::new(body.x, body.y, col_w, body.h);
    let right = Rect::new(body.x + col_w + gap, body.y, col_w, body.h);

    draw_input_card(ui, st, left, card, accent, &e);
    draw_output_card(ui, st, right, card, accent, &e);
}

fn draw_input_card(
    ui: &mut Ui,
    st: &mut AppState,
    r: Rect,
    card: Option<(Rect, f32)>,
    accent: Color,
    e: &Entrance,
) {
    fill_box(ui, card, r, CARD_R, palette::SURFACE);
    stroke_box(ui, card, r, CARD_R, Color::white(0.07), 1.0);

    // Micro header: DRAFT / PROMPT + live char count
    let head_r = Rect::new(r.x + 12.0, r.y + 8.0, r.w - 24.0, 14.0);
    let label = match st.ui.em_mode {
        EmailMode::Rephrase => "DRAFT",
        EmailMode::Generate => "PROMPT",
    };
    ui.c.text(
        label,
        head_r,
        &TextStyle::new(10.0).weight(Weight::Semibold).color(palette::TEXT_DIM),
    );
    let count = st.ui.em_input.chars().count();
    if count > 0 {
        ui.c.text(
            &format!("{count}/{INPUT_MAX}"),
            head_r,
            &TextStyle::new(10.0).tabular().right().color(palette::TEXT_FAINT),
        );
    }

    // Text input field (Ctrl+V paste, Enter to submit)
    let inp_r = Rect::new(r.x + 10.0, r.y + 26.0, r.w - 20.0, 30.0);
    let placeholder = match st.ui.em_mode {
        EmailMode::Rephrase => "Paste or type draft… (Enter)",
        EmailMode::Generate => "Describe email… (Enter)",
    };
    let resp = ui.text_input(wid("email.input"), inp_r, &mut st.ui.em_input, placeholder, INPUT_MAX);
    if resp.submitted && !st.ui.em_input.trim().is_empty() && !st.ui.em_loading {
        trigger(st);
    }

    // Wrapped preview of pasted/typed text
    let preview_y = inp_r.bottom() + 6.0;
    let foot_y = r.bottom() - PILL_SMALL - 8.0;
    let preview_h = (foot_y - preview_y - 6.0).max(0.0);
    if preview_h > 14.0 {
        let prev_r = Rect::new(r.x + 12.0, preview_y, r.w - 24.0, preview_h);
        if st.ui.em_input.is_empty() {
            let hint = match st.ui.em_mode {
                EmailMode::Rephrase => "Fix grammar, spelling & tone automatically.",
                EmailMode::Generate => "Writes a ready-to-send email with Subject line.",
            };
            ui.c.text(hint, prev_r, &TextStyle::footnote().wrap().top().color(palette::TEXT_FAINT));
        } else {
            ui.c.clip(prev_r);
            ui.c.text(&st.ui.em_input, prev_r, &TextStyle::footnote().wrap().top().color(palette::TEXT_DIM));
            ui.c.unclip();
        }
    }

    // Bottom action bar: Clear (left) + Polish/Generate (right)
    if !st.ui.em_input.is_empty() || !st.ui.em_output.is_empty() || st.ui.em_error.is_some() {
        let clr_w = ui.pill_width("Clear", false, true);
        let clr_r = Rect::new(r.x + 10.0, foot_y, clr_w, PILL_SMALL);
        if scaled(ui, clr_r.center(), e.pop(0.06), |ui| {
            ui.pill(wid("email.clear"), clr_r, "Clear", None, PillStyle::Utility)
        })
        .clicked
        {
            st.ui.em_input.clear();
            st.ui.em_output.clear();
            st.ui.em_error = None;
            st.ui.em_loading = false;
            st.ui.em_scroll = 0.0;
            st.ui.em_req_id = st.ui.em_req_id.wrapping_add(1);
        }
    }

    let go_label = if st.ui.em_loading {
        "Working…"
    } else {
        match st.ui.em_mode {
            EmailMode::Rephrase => "Polish",
            EmailMode::Generate => "Generate",
        }
    };
    let can_run = !st.ui.em_input.trim().is_empty() && !st.ui.em_loading;
    let go_icon = if st.ui.em_loading { None } else { Some(Icon::Bolt) };
    let go_w = ui.pill_width(go_label, go_icon.is_some(), true);
    let go_r = Rect::new(r.right() - 10.0 - go_w, foot_y, go_w, PILL_SMALL);
    if can_run {
        if scaled(ui, go_r.center(), e.pop(0.10), |ui| {
            ui.pill(wid("email.go"), go_r, go_label, go_icon, PillStyle::Primary(accent))
        })
        .clicked
        {
            trigger(st);
        }
    } else {
        scaled(ui, go_r.center(), e.pop(0.10), |ui| {
            ui.c.fill_rrect(go_r, go_r.h / 2.0, Color::white(0.06));
            ui.c.text(
                go_label,
                go_r,
                &TextStyle::footnote().weight(Weight::Semibold).center().color(palette::TEXT_FAINT),
            );
        });
    }
}

fn draw_output_card(
    ui: &mut Ui,
    st: &mut AppState,
    r: Rect,
    card: Option<(Rect, f32)>,
    accent: Color,
    e: &Entrance,
) {
    fill_box(ui, card, r, CARD_R, palette::SURFACE);
    stroke_box(ui, card, r, CARD_R, Color::white(0.07), 1.0);

    // Micro header: RESULT + active tone pill badge
    let head_r = Rect::new(r.x + 12.0, r.y + 8.0, r.w - 24.0, 14.0);
    ui.c.text(
        "RESULT",
        head_r,
        &TextStyle::new(10.0).weight(Weight::Semibold).color(palette::TEXT_DIM),
    );
    let tone_lbl = st.ui.em_tone.label();
    let badge_st = TextStyle::new(9.5).weight(Weight::Semibold).color(accent).center();
    let badge_w = ui.c.measure(tone_lbl, &badge_st, 120.0).0.ceil() + 12.0;
    let badge_r = Rect::new(r.right() - 10.0 - badge_w, r.y + 7.0, badge_w, 16.0);
    ui.c.fill_rrect(badge_r, 8.0, accent.with_alpha(0.16));
    ui.c.text(tone_lbl, badge_r, &badge_st);

    let foot_y = r.bottom() - PILL_SMALL - 8.0;
    let out_y = r.y + 28.0;
    let out_h = (foot_y - out_y - 6.0).max(20.0);
    let out_r = Rect::new(r.x + 12.0, out_y, r.w - 24.0, out_h);

    if st.ui.em_loading {
        // Gentle pulsing dots only while a request is in flight (zero idle cost).
        ui.request_anim();
        let phase = (ui.now * 3.2) as f32;
        for i in 0..3 {
            let a = 0.25 + 0.75 * ((phase - i as f32 * 0.7).sin() * 0.5 + 0.5);
            let cx = out_r.x + 5.0 + i as f32 * 10.0;
            let cy = out_r.y + 8.0;
            ui.c.fill_circle(Point::new(cx, cy), 3.0, accent.with_alpha(a));
        }
        let msg = match st.ui.em_mode {
            EmailMode::Rephrase => "Polishing your email…",
            EmailMode::Generate => "Writing your email…",
        };
        ui.c.text(
            msg,
            Rect::new(out_r.x + 36.0, out_r.y, out_r.w - 36.0, 18.0),
            &TextStyle::caption().top().color(palette::TEXT_DIM),
        );
    } else if let Some(err) = &st.ui.em_error {
        ui.c.text(err, out_r, &TextStyle::footnote().wrap().top().color(palette::ORANGE));
    } else if st.ui.em_output.is_empty() {
        ui.c.text(
            "Your polished email will appear here, ready to copy in one click.",
            out_r,
            &TextStyle::footnote().wrap().top().color(palette::TEXT_FAINT),
        );
    } else {
        let out_st = TextStyle::footnote().wrap().top().color(palette::TEXT);
        let text_h = ui.c.measure(&st.ui.em_output, &out_st, out_r.w - 6.0).1;
        let max_scroll = (text_h - out_r.h).max(0.0);
        if max_scroll > 0.0 {
            let notches = ui.wheel_in(out_r);
            if notches != 0.0 {
                st.ui.em_scroll = (st.ui.em_scroll - notches * 28.0).clamp(0.0, max_scroll);
            } else {
                st.ui.em_scroll = st.ui.em_scroll.clamp(0.0, max_scroll);
            }
        } else {
            st.ui.em_scroll = 0.0;
        }
        let scrolled_r = Rect::new(out_r.x, out_r.y - st.ui.em_scroll, out_r.w - 6.0, text_h.max(out_r.h));
        ui.c.clip(out_r);
        ui.c.text(&st.ui.em_output, scrolled_r, &out_st);
        ui.c.unclip();
        if max_scroll > 0.0 {
            let track_h = out_r.h;
            let thumb_h = (track_h * (out_r.h / text_h)).clamp(16.0, track_h);
            let thumb_y = out_r.y + (st.ui.em_scroll / max_scroll) * (track_h - thumb_h);
            ui.c.fill_rrect(Rect::new(out_r.right() - 3.0, thumb_y, 3.0, thumb_h), 1.5, Color::white(0.22));
        }

        // Bottom actions: Copy (right) + Reuse as draft (left of Copy)
        let cp_w = ui.pill_width("Copy", true, true);
        let cp_r = Rect::new(r.right() - 10.0 - cp_w, foot_y, cp_w, PILL_SMALL);
        if scaled(ui, cp_r.center(), e.pop(0.14), |ui| {
            ui.pill(wid("email.copy"), cp_r, "Copy", Some(Icon::Clipboard), PillStyle::Primary(accent))
        })
        .clicked
        {
            st.cmd(Command::ClipBack(st.ui.em_output.clone()));
            st.notify(
                Icon::Check,
                palette::GREEN,
                "Email copied",
                "Ready to paste into your mail app",
                2.5,
                None,
            );
        }

        let use_w = ui.pill_width("Refine", true, true);
        let use_r = Rect::new(cp_r.x - PILL_GAP - use_w, foot_y, use_w, PILL_SMALL);
        if use_r.x >= r.x + 10.0
            && scaled(ui, use_r.center(), e.pop(0.12), |ui| {
                ui.pill(wid("email.refine"), use_r, "Refine", Some(Icon::Undo), PillStyle::Utility)
            })
            .clicked
        {
            st.ui.em_input = st.ui.em_output.clone();
            st.ui.em_mode = EmailMode::Rephrase;
        }
    }
}

fn trigger(st: &mut AppState) {
    let text = st.ui.em_input.trim().to_string();
    if text.is_empty() {
        return;
    }
    st.ui.em_req_id = st.ui.em_req_id.wrapping_add(1);
    st.ui.em_loading = true;
    st.ui.em_error = None;
    st.ui.em_scroll = 0.0;
    st.cmd(Command::EmailRun {
        req_id: st.ui.em_req_id,
        mode: st.ui.em_mode,
        tone: st.ui.em_tone,
        text,
    });
}
