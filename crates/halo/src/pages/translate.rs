//! Translate add-on page: live Google Translate (100+ languages, zero offline
//! download), with Auto-detect or manual source language dropdown, target
//! language dropdown, Swap, and 1-click Copy.

use super::card::{fill_box, pill_card, stroke_box};
use crate::commands::Command;
use crate::gfx::{TextStyle, Weight};
use crate::icons::Icon;
use crate::services::translate::{lang_name, LANGS};
use crate::state::AppState;
use crate::ui::{wid, wid_n, PillStyle, Ui, PILL_SMALL};
use halo_core::geom::{palette, Color, Rect};

const HEIGHT: f32 = 196.0;
const CARD_R: f32 = 14.0;

pub fn height(_st: &AppState) -> f32 {
    HEIGHT
}

pub fn draw(ui: &mut Ui, st: &mut AppState, area: Rect) {
    let top_h = 28.0;
    let top = Rect::new(area.x, area.y, area.w, top_h);
    draw_lang_bar(ui, st, top);

    let card = pill_card(st, area);
    let body = Rect::new(area.x, area.y + top_h + 10.0, area.w, (area.h - top_h - 10.0).max(80.0));
    if st.ui.tr_pick_open != 0 {
        draw_lang_picker(ui, st, body, card);
        return;
    }

    let gap = 10.0;
    let col_w = (body.w - gap) / 2.0;
    let left = Rect::new(body.x, body.y, col_w, body.h);
    let right = Rect::new(body.x + col_w + gap, body.y, col_w, body.h);
    let foot_y = left.bottom() - PILL_SMALL - 8.0;

    // Left: source input card
    fill_box(ui, card, left, CARD_R, palette::SURFACE);
    stroke_box(ui, card, left, CARD_R, Color::white(0.07), 1.0);
    let inp_r = Rect::new(left.x + 10.0, left.y + 8.0, left.w - 20.0, 30.0);
    let resp = ui.text_input(wid("tr.input"), inp_r, &mut st.ui.tr_input, "Type or paste text…", 1000);
    if resp.submitted && !st.ui.tr_input.trim().is_empty() {
        trigger(st);
    }
    let prev_y = inp_r.bottom() + 6.0;
    let prev_h = (foot_y - prev_y - 6.0).max(0.0);
    if !st.ui.tr_input.is_empty() && prev_h > 12.0 {
        let preview_r = Rect::new(left.x + 12.0, prev_y, left.w - 24.0, prev_h);
        ui.c.clip(preview_r);
        ui.c.text(&st.ui.tr_input, preview_r, &TextStyle::footnote().wrap().top().color(palette::TEXT_DIM));
        ui.c.unclip();
    }

    // Left bottom controls: Clear + Translate
    if !st.ui.tr_input.is_empty() || !st.ui.tr_output.is_empty() {
        let clr_w = ui.pill_width("Clear", false, true);
        let clr_r = Rect::new(left.x + 10.0, foot_y, clr_w, PILL_SMALL);
        if ui.pill(wid("tr.clear"), clr_r, "Clear", None, PillStyle::Utility).clicked {
            st.ui.tr_input.clear();
            st.ui.tr_output.clear();
            st.ui.tr_detected = None;
            st.ui.tr_error = None;
            st.ui.tr_scroll = 0.0;
        }
    }
    let go_w = ui.pill_width("Translate", false, true);
    let go_r = Rect::new(left.right() - 10.0 - go_w, foot_y, go_w, PILL_SMALL);
    if ui.pill(wid("tr.go"), go_r, "Translate", None, PillStyle::Primary(st.accent)).clicked
        && !st.ui.tr_input.trim().is_empty()
    {
        trigger(st);
    }

    // Right: translated output card (clipped + scrollable)
    fill_box(ui, card, right, CARD_R, palette::SURFACE);
    stroke_box(ui, card, right, CARD_R, Color::white(0.07), 1.0);
    let out_y = right.y + 10.0;
    let out_h = (foot_y - out_y - 6.0).max(20.0);
    let out_r = Rect::new(right.x + 12.0, out_y, right.w - 24.0, out_h);
    if st.ui.tr_loading {
        ui.c.text("Translating…", out_r, &TextStyle::caption().top().color(palette::TEXT_DIM));
    } else if let Some(err) = &st.ui.tr_error {
        ui.c.text(err, out_r, &TextStyle::footnote().wrap().top().color(palette::ORANGE));
    } else if st.ui.tr_output.is_empty() {
        ui.c.text("Translation appears here", out_r, &TextStyle::caption().top().color(palette::TEXT_FAINT));
    } else {
        let out_st = TextStyle::caption().wrap().top().color(palette::TEXT);
        let text_h = ui.c.measure(&st.ui.tr_output, &out_st, out_r.w - 6.0).1;
        let max_scroll = (text_h - out_r.h).max(0.0);
        if max_scroll > 0.0 {
            let notches = ui.wheel_in(out_r);
            if notches != 0.0 {
                st.ui.tr_scroll = (st.ui.tr_scroll - notches * 28.0).clamp(0.0, max_scroll);
            } else {
                st.ui.tr_scroll = st.ui.tr_scroll.clamp(0.0, max_scroll);
            }
        } else {
            st.ui.tr_scroll = 0.0;
        }
        let scrolled_r = Rect::new(out_r.x, out_r.y - st.ui.tr_scroll, out_r.w - 6.0, text_h.max(out_r.h));
        ui.c.clip(out_r);
        ui.c.text(&st.ui.tr_output, scrolled_r, &out_st);
        ui.c.unclip();
        if max_scroll > 0.0 {
            let track_h = out_r.h;
            let thumb_h = (track_h * (out_r.h / text_h)).clamp(16.0, track_h);
            let thumb_y = out_r.y + (st.ui.tr_scroll / max_scroll) * (track_h - thumb_h);
            ui.c.fill_rrect(Rect::new(out_r.right() - 3.0, thumb_y, 3.0, thumb_h), 1.5, Color::white(0.22));
        }
    }

    // 1-Click Copy button bottom-right
    if !st.ui.tr_output.is_empty() {
        let cp_w = ui.pill_width("Copy", true, true);
        let cp_r = Rect::new(right.right() - 10.0 - cp_w, foot_y, cp_w, PILL_SMALL);
        if ui.pill(wid("tr.copy"), cp_r, "Copy", Some(Icon::Clipboard), PillStyle::Primary(st.accent)).clicked {
            st.cmd(Command::ClipBack(st.ui.tr_output.clone()));
            st.notify(Icon::Check, palette::GREEN, "Translation copied", "Ready to paste", 2.5, None);
        }
    }
}

fn draw_lang_bar(ui: &mut Ui, st: &mut AppState, r: Rect) {
    let swap_w = 32.0;
    let pill_w = ((r.w - swap_w - 16.0) / 2.0).min(190.0);
    let src_r = Rect::new(r.x, r.y, pill_w, r.h);
    let swap_r = Rect::new(src_r.right() + 8.0, r.y, swap_w, r.h);
    let tgt_r = Rect::new(swap_r.right() + 8.0, r.y, pill_w, r.h);

    let src_lbl = if st.ui.tr_source == "auto" {
        match &st.ui.tr_detected {
            Some(code) => format!("Auto ({})", lang_name(code)),
            None => "Auto-detect".to_string(),
        }
    } else {
        lang_name(&st.ui.tr_source).to_string()
    };
    let sb = ui.button(wid("tr.src_btn"), src_r);
    let src_open = st.ui.tr_pick_open == 1;
    ui.c.fill_rrect(src_r, 14.0, if src_open { st.accent.with_alpha(0.22) } else if sb.hovered { palette::SURFACE_HOVER } else { palette::SURFACE });
    ui.c.stroke_rrect(src_r, 14.0, Color::white(0.08), 1.0);
    ui.c.text(&src_lbl, Rect::new(src_r.x + 12.0, src_r.y, src_r.w - 24.0, src_r.h), &TextStyle::caption().weight(Weight::Semibold).color(if src_open { st.accent } else { palette::TEXT }));
    if sb.clicked {
        st.ui.tr_pick_open = if src_open { 0 } else { 1 };
        st.ui.tr_lang_query.clear();
    }

    // Swap button
    let swb = ui.button(wid("tr.swap"), swap_r);
    ui.c.fill_rrect(swap_r, 14.0, if swb.hovered { palette::SURFACE_HOVER } else { palette::SURFACE });
    ui.c.text("\u{21c4}", swap_r, &TextStyle::body().weight(Weight::Semibold).center());
    if swb.clicked {
        let from = if st.ui.tr_source == "auto" {
            st.ui.tr_detected.clone().unwrap_or_else(|| "en".into())
        } else {
            st.ui.tr_source.clone()
        };
        st.ui.tr_source = st.ui.tr_target.clone();
        st.ui.tr_target = from;
        if !st.ui.tr_output.is_empty() {
            std::mem::swap(&mut st.ui.tr_input, &mut st.ui.tr_output);
            trigger(st);
        }
    }

    let tgt_lbl = lang_name(&st.ui.tr_target);
    let tb = ui.button(wid("tr.tgt_btn"), tgt_r);
    let tgt_open = st.ui.tr_pick_open == 2;
    ui.c.fill_rrect(tgt_r, 14.0, if tgt_open { st.accent.with_alpha(0.22) } else if tb.hovered { palette::SURFACE_HOVER } else { palette::SURFACE });
    ui.c.stroke_rrect(tgt_r, 14.0, Color::white(0.08), 1.0);
    ui.c.text(tgt_lbl, Rect::new(tgt_r.x + 12.0, tgt_r.y, tgt_r.w - 24.0, tgt_r.h), &TextStyle::caption().weight(Weight::Semibold).color(if tgt_open { st.accent } else { palette::TEXT }));
    if tb.clicked {
        st.ui.tr_pick_open = if tgt_open { 0 } else { 2 };
        st.ui.tr_lang_query.clear();
    }
}

fn draw_lang_picker(ui: &mut Ui, st: &mut AppState, r: Rect, card: Option<(Rect, f32)>) {
    fill_box(ui, card, r, CARD_R, palette::SURFACE);
    stroke_box(ui, card, r, CARD_R, Color::white(0.08), 1.0);
    let search_r = Rect::new(r.x + 10.0, r.y + 8.0, r.w - 76.0, 26.0);
    let _ = ui.text_input(wid("tr.lang_q"), search_r, &mut st.ui.tr_lang_query, "Search 100+ languages…", 40);
    let close_r = Rect::new(r.right() - 58.0, r.y + 8.0, 48.0, 26.0);
    let cb = ui.button(wid("tr.lang_close"), close_r);
    ui.c.fill_rrect(close_r, 8.0, if cb.hovered { palette::SURFACE_HOVER } else { Color::white(0.06) });
    ui.c.text("Done", close_r, &TextStyle::footnote().center());
    if cb.clicked {
        st.ui.tr_pick_open = 0;
        return;
    }

    let q = st.ui.tr_lang_query.trim().to_ascii_lowercase();
    let is_src = st.ui.tr_pick_open == 1;
    let filtered: Vec<(&str, &str)> = LANGS
        .iter()
        .copied()
        .filter(|(code, _)| is_src || *code != "auto")
        .filter(|(code, name)| q.is_empty() || name.to_ascii_lowercase().contains(&q) || code.to_ascii_lowercase().contains(&q))
        .take(16)
        .collect();

    let cols = 4usize;
    let gx = r.x + 10.0;
    let gy = r.y + 40.0;
    let cw = (r.w - 20.0 - 18.0) / cols as f32;
    let ch = 26.0;
    for (i, (code, name)) in filtered.iter().enumerate() {
        let (c, row) = (i % cols, i / cols);
        let cr = Rect::new(gx + c as f32 * (cw + 6.0), gy + row as f32 * (ch + 4.0), cw, ch);
        let selected = if is_src { st.ui.tr_source == *code } else { st.ui.tr_target == *code };
        let b = ui.button(wid_n("tr.lang_opt", i as u64), cr);
        let bg = if selected { st.accent.with_alpha(0.22) } else if b.hovered { palette::SURFACE_HOVER } else { Color::white(0.04) };
        ui.c.fill_rrect(cr, 7.0, bg);
        ui.c.text(name, Rect::new(cr.x + 8.0, cr.y, cr.w - 16.0, cr.h), &TextStyle::footnote().weight(if selected { Weight::Semibold } else { Weight::Regular }).color(if selected { st.accent } else { palette::TEXT }));
        if b.clicked {
            if is_src {
                st.ui.tr_source = (*code).to_string();
            } else {
                st.ui.tr_target = (*code).to_string();
            }
            st.ui.tr_pick_open = 0;
            if !st.ui.tr_input.trim().is_empty() {
                trigger(st);
            }
        }
    }
}

fn trigger(st: &mut AppState) {
    st.ui.tr_req_id = st.ui.tr_req_id.wrapping_add(1);
    st.ui.tr_loading = true;
    st.ui.tr_error = None;
    st.ui.tr_scroll = 0.0;
    st.cmd(Command::Translate {
        req_id: st.ui.tr_req_id,
        text: st.ui.tr_input.clone(),
        sl: st.ui.tr_source.clone(),
        tl: st.ui.tr_target.clone(),
    });
}
