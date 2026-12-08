//! Widgets: Halo Island's own page. Left, the widget slots (Settings ›
//! General › Widgets tab: 2 free, all 5 with Halo Pro); right, today's
//! glasses of water and, while Clipboard is on, what was copied (5 free;
//! with Pro every item, and a search). As the tab opens
//! (`pages::entrance`) the widget tiles rise in one after another, a light
//! crossing each, their drawings popping in (the clock's hands sweep round);
//! then the water card, its ring and water filling, and the clipboard rows.
//! For a few seconds after (`entrance::alive`) the weather drawing and the
//! water's surface move, then the tab rests: nothing moves by itself after.
//! A click on the Weather tile picks its city from the Prayer picker's
//! places (places.json and the website's world list), or goes back to
//! where the PC is.

use super::entrance::{alive, hover, rise, scaled, shine, still, Entrance};
use super::PageKind;
use crate::commands::{Command, MediaCmd};
use crate::icons::Icon;
use crate::state::CityFile;
use halo_core::datetime::{days_from_civil, fmt_clock, fmt_duration, weekday_from_days};
use halo_core::prayer::{self, world, PlaceList};
use crate::gfx::{TextStyle, Weight};
use crate::state::AppState;
use crate::ui::{wid, wid_n, PillStyle, Ui, PILL_GAP, PILL_SMALL};
use halo_core::geom::{palette, Color, Point, Rect};
use halo_core::halo::{self, Widget};
use halo_core::spring::bouncy_at;

const HEIGHT: f32 = 220.0;
#[allow(dead_code)]
const TILE_H: f32 = 58.0;
#[allow(dead_code)]
const TILE_GAP: f32 = 8.0;
#[allow(dead_code)]
const RIGHT_W: f32 = 230.0;
const CLIP_H: f32 = 22.0;
const DOTS_W: f32 = 20.0;
const CARD_COUNT: usize = 5;
const CARD_TILE: Color = Color::rgba(1.0, 1.0, 1.0, 0.055);
const CYAN_ACC: Color = Color::hex(0x4CC2FF);
const AMBER_ACC: Color = Color::hex(0xF5A623);
const RED_ACC: Color = Color::hex(0xEB5757);

pub fn height(_st: &AppState) -> f32 {
    HEIGHT
}

/// While the tab is open, the Weather widget's next try after a failure
/// (the app reads it then, `App::widgets_shown`).
pub fn next_wake(st: &AppState) -> Option<f64> {
    let at = st.weather.retry_at.filter(|_| st.settings.widgets.contains(&Widget::Weather) || matches!(st.ui.widget_card, 2 | 4))?;
    Some(st.now + (at - st.unix).max(0) as f64 + 0.05)
}

pub fn draw(ui: &mut Ui, st: &mut AppState, area: Rect) {
    let dots_r = Rect::new(area.right() - DOTS_W, area.y, DOTS_W, area.h);
    let content = Rect::new(area.x, area.y, (dots_r.x - 8.0 - area.x).max(0.0), area.h);
    let card = st.ui.widget_card.min(CARD_COUNT - 1);
    if st.ui.weather_pick.is_some() {
        draw_city_picker(ui, st, content);
    } else {
        match card {
            0 => draw_media_card(ui, st, content),
            1 => draw_calendar_card(ui, st, content),
            2 => draw_weather_card(ui, st, content),
            3 => draw_hw_card(ui, st, content),
            _ => draw_pills_and_tools_card(ui, st, content),
        }
    }
    draw_pagination_dots(ui, st, dots_r);
}

// ------------------------------------------------------------ pagination dots

fn draw_pagination_dots(ui: &mut Ui, st: &mut AppState, r: Rect) {
    const GAP: f32 = 7.0;
    const ACTIVE_H: f32 = 14.0;
    const DOT_D: f32 = 5.5;
    let total_h = ACTIVE_H + (CARD_COUNT - 1) as f32 * DOT_D + (CARD_COUNT - 1) as f32 * GAP;
    let mut y = r.center().y - total_h / 2.0;
    let cx = r.center().x;
    let cur = st.ui.widget_card.min(CARD_COUNT - 1);
    for i in 0..CARD_COUNT {
        let active = i == cur;
        let h = if active { ACTIVE_H } else { DOT_D };
        let hit = Rect::new(r.x, y - 3.5, r.w, h + 7.0);
        let b = ui.button(wid_n("widgets.dot", i as u64), hit);
        if b.clicked {
            st.ui.widget_card = i;
            st.ui.weather_pick = None;
        }
        let pill = Rect::new(cx - DOT_D / 2.0, y, DOT_D, h);
        let col = if active {
            Color::white(0.95)
        } else if b.hovered {
            Color::white(0.55)
        } else {
            Color::white(0.24)
        };
        ui.c.fill_rrect(pill, DOT_D / 2.0, col);
        y += h + GAP;
    }
}

// ------------------------------------------------------------ card 0: media (ref 792 / 827 / 837)

fn draw_media_card(ui: &mut Ui, st: &mut AppState, r: Rect) {
    let Some(m) = st.media.clone() else {
        let e = Entrance::of(ui, st, PageKind::Widgets);
        super::empty_state(ui, r, Icon::Music, "Nothing playing", "Start music or video to control it here", e);
        return;
    };
    let accent = m.art_color.unwrap_or(Color::hex(0xE07A4F));
    let playing = m.is_playing();
    let pos = m.timeline.position_at(st.now);
    let dur = m.timeline.duration_s;
    let title = if m.title.trim().is_empty() { "Unknown title" } else { m.title.trim() };
    let artist = if m.artist.trim().is_empty() { m.album.trim() } else { m.artist.trim() };
    let app = m.app_name.trim();

    if st.ui.widget_lyrics {
        // Lyrics mode (ref 827): compact circular art + Title · Artist header, 3-line lyrics, seekbar, circular buttons + lyrics toggle
        let mini_r = Rect::new(r.x + 6.0, r.y + 2.0, 24.0, 24.0);
        if let Some(img) = &m.art {
            ui.c.image(img, mini_r, 12.0);
        } else {
            ui.c.fill_circle(mini_r.center(), 12.0, CARD_TILE);
            ui.c.icon(Icon::Music, Rect::from_center(mini_r.center(), 12.0, 12.0), accent);
        }
        let hdr = if artist.is_empty() { title.to_string() } else { format!("{title}  \u{b7}  {artist}") };
        ui.c.text(&hdr, Rect::new(mini_r.right() + 10.0, r.y + 4.0, r.w - 48.0, 20.0), &TextStyle::body().weight(Weight::Semibold).color(palette::TEXT));

        let (prev_l, curr_l, next_l) = if let Some(lrc) = &st.lyrics.lyrics {
            let idx = lrc.line_index_at(pos);
            let get = |i: Option<usize>| i.and_then(|k| lrc.lines.get(k)).map(|l| l.text.as_str()).unwrap_or("");
            match idx {
                Some(i) => (if i > 0 { get(Some(i - 1)) } else { "" }, get(Some(i)), get(Some(i + 1))),
                None => ("", get(Some(0)), get(Some(1))),
            }
        } else {
            ("", "No synced lyrics for this track", "")
        };
        ui.c.text(prev_l, Rect::new(r.x + 12.0, r.y + 38.0, r.w - 24.0, 18.0), &TextStyle::body().center().color(palette::TEXT_FAINT));
        ui.c.text(curr_l, Rect::new(r.x + 12.0, r.y + 62.0, r.w - 24.0, 26.0), &TextStyle::new(19.0).weight(Weight::Bold).center().color(palette::TEXT));
        ui.c.text(next_l, Rect::new(r.x + 12.0, r.y + 92.0, r.w - 24.0, 18.0), &TextStyle::body().center().color(palette::TEXT_DIM));
    } else {
        // Standard mode (ref 792 & 837): 84x84 rounded art + play badge, title/artist/source, 6-bar equalizer
        let art_r = Rect::new(r.x + 6.0, r.y + 4.0, 84.0, 84.0);
        match &m.art {
            Some(img) => {
                ui.c.image(img, art_r, 18.0);
                ui.c.stroke_rrect(art_r, 18.0, Color::white(0.10), 1.0);
            }
            None => {
                ui.c.fill_rrect(art_r, 18.0, accent.with_alpha(0.28));
                ui.c.fill_circle(art_r.center(), 24.0, Color::rgba(0.0, 0.0, 0.0, 0.25));
                ui.c.fill_circle(art_r.center(), 7.0, Color::rgba(0.0, 0.0, 0.0, 0.45));
            }
        }
        // Corner play badge on album art
        let badge_c = Point::new(art_r.right() - 16.0, art_r.bottom() - 16.0);
        ui.c.fill_circle(badge_c, 12.0, Color::hex(0x12151C));
        ui.c.icon(if playing { Icon::Play } else { Icon::Pause }, Rect::from_center(badge_c, 11.0, 11.0), accent);

        // 6-bar equalizer top-right
        let eq_x = r.right() - 48.0;
        let eq_cy = r.y + 44.0;
        let eq_live = if playing { alive(ui, st, PageKind::Widgets) } else { None };
        let base_h = [14.0f32, 9.0, 20.0, 12.0, 17.0, 10.0];
        for (i, &bh0) in base_h.iter().enumerate() {
            let bh = match eq_live {
                Some((t, k)) => 5.0 + (bh0 - 4.0) * (1.0 - k + k * (0.35 + 0.65 * (0.5 + 0.5 * (t * 5.6 + i as f32 * 0.95).sin()))),
                None if playing => bh0,
                None => 4.0,
            };
            ui.c.fill_rrect(Rect::new(eq_x + i as f32 * 6.5, eq_cy - bh / 2.0, 3.2, bh), 1.6, accent);
        }

        let tx = art_r.right() + 18.0;
        let tw = (eq_x - 14.0 - tx).max(60.0);
        ui.c.text(title, Rect::new(tx, r.y + 14.0, tw, 24.0), &TextStyle::new(18.0).weight(Weight::Bold).color(palette::TEXT));
        ui.c.text(artist, Rect::new(tx, r.y + 40.0, tw, 20.0), &TextStyle::body().color(palette::TEXT_DIM));
        if !app.is_empty() {
            ui.c.text(&format!("Playing from {app}"), Rect::new(tx, r.y + 62.0, tw, 18.0), &TextStyle::caption().color(palette::TEXT_FAINT));
        }
    }

    // Seekbar row: `1:42  [====o--------]  -2:19`
    let bar_y = r.y + 122.0;
    let time_w = 44.0;
    let bar_r = Rect::new(r.x + time_w + 8.0, bar_y, (r.w - 2.0 * (time_w + 8.0)).max(60.0), 6.0);
    let ts = TextStyle::caption().tabular().color(palette::TEXT_DIM);
    if dur > 0.0 {
        let prog = m.timeline.progress_at(st.now).clamp(0.0, 1.0);
        let scrub = ui.progress_bar(wid("widgets.media.seek"), bar_r, prog, accent, m.can_seek);
        if let Some(f) = scrub.released {
            st.media_cmd(MediaCmd::Seek(f as f64 * dur));
        }
        let shown_p = scrub.held.unwrap_or(prog);
        let knob = Point::new(bar_r.x + bar_r.w * shown_p, bar_r.center().y);
        ui.c.fill_circle(knob, 7.0, accent.with_alpha(0.35));
        ui.c.fill_circle(knob, 5.0, Color::white(0.98));
        let rem = (dur - pos).max(0.0);
        ui.c.text(&fmt_duration(pos), Rect::new(r.x, bar_y - 6.0, time_w, 18.0), &ts.right());
        ui.c.text(&format!("-{}", fmt_duration(rem)), Rect::new(bar_r.right() + 8.0, bar_y - 6.0, time_w, 18.0), &ts);
    } else {
        ui.c.fill_rrect(bar_r, 3.0, palette::TRACK);
    }

    // Bottom transport row: Source badge pill (left), Prev / Play-Pause / Next circular buttons (center), Lyrics toggle (right)
    let cy = r.bottom() - 34.0;
    let cx = r.center().x;

    if !app.is_empty() && !st.ui.widget_lyrics {
        let initial = app.chars().next().unwrap_or('M').to_ascii_uppercase().to_string();
        let pill_r = Rect::new(r.x + 6.0, cy - 18.0, 66.0, 36.0);
        ui.c.fill_rrect(pill_r, 18.0, CARD_TILE);
        let c1 = Point::new(pill_r.x + 18.0, cy);
        ui.c.stroke_rrect(Rect::from_center(c1, 28.0, 28.0), 14.0, accent, 1.6);
        ui.c.text(&initial, Rect::from_center(c1, 28.0, 28.0), &TextStyle::caption().weight(Weight::Bold).center());
        ui.c.fill_circle(Point::new(c1.x + 9.0, c1.y + 9.0), 4.0, palette::GREEN);
        let c2 = Point::new(pill_r.right() - 18.0, cy);
        ui.c.icon(Icon::Music, Rect::from_center(c2, 15.0, 15.0), palette::TEXT_DIM);
    }

    for (id, dx, icon, en) in [
        ("widgets.media.prev", -64.0f32, Icon::Prev, m.can_prev),
        ("widgets.media.next", 64.0f32, Icon::Next, m.can_next),
    ] {
        let pt = Point::new(cx + dx, cy);
        let b = ui.button(wid(id), Rect::from_center(pt, 36.0, 36.0));
        ui.c.fill_circle(pt, 18.0, if b.hovered { Color::white(0.12) } else { CARD_TILE });
        ui.c.icon(icon, Rect::from_center(pt, 15.0, 15.0), accent.with_alpha(if en { 0.95 } else { 0.4 }));
        if b.clicked && en {
            st.media_cmd(if dx < 0.0 { MediaCmd::Prev } else { MediaCmd::Next });
        }
    }

    let play_pt = Point::new(cx, cy);
    let pb = ui.button(wid("widgets.media.play"), Rect::from_center(play_pt, 48.0, 48.0));
    ui.c.fill_circle(play_pt, 24.0, if pb.hovered { Color::white(0.15) } else { Color::white(0.08) });
    ui.c.icon(if playing { Icon::Pause } else { Icon::Play }, Rect::from_center(play_pt, 18.0, 18.0), accent);
    if pb.clicked && m.can_play_pause {
        st.media_cmd(MediaCmd::PlayPause);
    }

    // Lyrics icon button bottom-right
    let lyr_pt = Point::new(r.right() - 22.0, cy);
    let lb = ui.button(wid("widgets.media.lyrics"), Rect::from_center(lyr_pt, 32.0, 32.0));
    if lb.clicked {
        st.ui.widget_lyrics = !st.ui.widget_lyrics;
    }
    ui.c.fill_circle(lyr_pt, 16.0, if st.ui.widget_lyrics { CYAN_ACC.with_alpha(0.22) } else if lb.hovered { Color::white(0.12) } else { CARD_TILE });
    ui.c.icon(Icon::Lyrics, Rect::from_center(lyr_pt, 15.0, 15.0), if st.ui.widget_lyrics { CYAN_ACC } else { palette::TEXT_DIM });
}

// ------------------------------------------------------------ card 1: calendar (ref 808)

fn step_widget_ym(ym: (i32, u8), delta: i32) -> (i32, u8) {
    let total = ym.0 * 12 + (ym.1.clamp(1, 12) as i32 - 1) + delta;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8)
}

fn draw_calendar_card(ui: &mut Ui, st: &mut AppState, r: Rect) {
    let months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let days = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let loc = st.local;
    let (view_y, view_m) = st.ui.widget_cal_month.unwrap_or((loc.year, loc.month));
    let is_cur = (view_y, view_m) == (loc.year, loc.month);
    let m_idx = (view_m.saturating_sub(1) as usize).min(11);
    let w_idx = (loc.weekday() as usize).min(6);

    // Left dark rounded box
    let left = Rect::new(r.x + 4.0, r.y + 4.0, 142.0, r.h - 8.0);
    ui.c.fill_rrect(left, 16.0, CARD_TILE);
    ui.c.text(months[m_idx], Rect::new(left.x + 8.0, left.y + 12.0, left.w - 16.0, 22.0), &TextStyle::new(16.0).weight(Weight::Bold).center().color(CYAN_ACC));
    ui.c.text(&format!("{view_y}"), Rect::new(left.x + 8.0, left.y + 34.0, left.w - 16.0, 18.0), &TextStyle::caption().tabular().center().color(palette::TEXT_DIM));
    if is_cur {
        ui.c.text(&format!("{}", loc.day), Rect::new(left.x + 6.0, left.y + 52.0, left.w - 12.0, 72.0), &TextStyle::new(58.0).weight(Weight::Bold).tabular().center().color(palette::TEXT));
        ui.c.text(days[w_idx], Rect::new(left.x + 8.0, left.bottom() - 56.0, left.w - 16.0, 18.0), &TextStyle::body().weight(Weight::Semibold).center().color(palette::TEXT_DIM));
    } else {
        let reset_r = Rect::new(left.x + 28.0, left.y + 72.0, left.w - 56.0, 26.0);
        let rb = ui.button(wid("widgets.cal.reset"), reset_r);
        ui.c.fill_rrect(reset_r, 8.0, if rb.hovered { CYAN_ACC.with_alpha(0.28) } else { CYAN_ACC.with_alpha(0.16) });
        ui.c.text("Today", reset_r, &TextStyle::body().weight(Weight::Semibold).center().color(CYAN_ACC));
        if rb.clicked {
            st.ui.widget_cal_month = None;
        }
    }

    // Month prev / next buttons at bottom of left box
    let btn_y = left.bottom() - 30.0;
    let prev_r = Rect::new(left.x + 14.0, btn_y, 52.0, 22.0);
    let next_r = Rect::new(left.right() - 66.0, btn_y, 52.0, 22.0);
    for (id, rect, glyph, delta) in [("widgets.cal.prev", prev_r, "‹", -1), ("widgets.cal.next", next_r, "›", 1)] {
        let b = ui.button(wid(id), rect);
        ui.c.fill_rrect(rect, 7.0, if b.hovered { Color::white(0.14) } else { Color::white(0.06) });
        ui.c.text(glyph, Rect::new(rect.x, rect.y - 1.0, rect.w, rect.h), &TextStyle::body().weight(Weight::Bold).center().color(palette::TEXT));
        if b.clicked {
            let nxt = step_widget_ym((view_y, view_m), delta);
            st.ui.widget_cal_month = if nxt == (loc.year, loc.month) { None } else { Some(nxt) };
        }
    }

    // Right 7-column month grid
    let gx = left.right() + 20.0;
    let gw = (r.right() - 8.0 - gx).max(140.0);
    let col_w = gw / 7.0;
    let hdr = ["S", "M", "T", "W", "T", "F", "S"];
    for (i, h) in hdr.iter().enumerate() {
        ui.c.text(h, Rect::new(gx + i as f32 * col_w, r.y + 8.0, col_w, 18.0), &TextStyle::body().weight(Weight::Bold).center().color(Color::white(0.38)));
    }
    ui.c.fill_rect(Rect::new(gx + 4.0, r.y + 31.0, gw - 8.0, 1.0), Color::white(0.08));

    let first_wd = weekday_from_days(days_from_civil(view_y, view_m, 1)) as usize;
    let next_m = if view_m == 12 { (view_y + 1, 1) } else { (view_y, view_m + 1) };
    let dim = (days_from_civil(next_m.0, next_m.1, 1) - days_from_civil(view_y, view_m, 1)).clamp(28, 31) as usize;
    let row_h = (r.h - 40.0) / 6.0;
    for d in 1..=dim {
        let cell = first_wd + (d - 1);
        let (col, row) = (cell % 7, cell / 7);
        let cr = Rect::new(gx + col as f32 * col_w, r.y + 36.0 + row as f32 * row_h, col_w, row_h);
        let today = is_cur && d as u8 == loc.day;
        let weekend = col == 0 || col == 6;
        if today {
            ui.c.fill_circle(cr.center(), 13.5, CYAN_ACC);
        }
        let col_txt = if today {
            Color::white(1.0)
        } else if weekend {
            Color::white(0.42)
        } else {
            Color::white(0.95)
        };
        ui.c.text(&format!("{d}"), cr, &TextStyle::body().weight(Weight::Bold).tabular().center().color(col_txt));
    }
}

// ------------------------------------------------------------ card 2: weather (ref 825)

fn draw_weather_card(ui: &mut Ui, st: &mut AppState, r: Rect) {
    let left_w = r.w * 0.47;
    let left = Rect::new(r.x + 12.0, r.y + 8.0, left_w - 20.0, r.h - 16.0);
    let place = st.weather_place().map(|(_, _, p)| p).unwrap_or_else(|| "Pick city".into());
    let pb = ui.button(wid("widgets.weather.card_city"), Rect::new(left.x, left.y + 4.0, left.w, 22.0));
    if pb.clicked {
        st.ui.weather_pick = Some(String::new());
        st.ui.weather_found = None;
    }
    ui.c.text(&place, Rect::new(left.x, left.y + 4.0, left.w, 22.0), &TextStyle::new(16.0).weight(Weight::Medium).color(if pb.hovered { CYAN_ACC } else { palette::TEXT_DIM }));

    let (_, cond_str) = tile_text(st, Widget::Weather);
    let temp_str = st.weather.last.as_ref().map(|(w, _)| format!("{:.0}°", w.temp_c)).unwrap_or_else(|| "—°".into());

    // Sun + Cloud cyan emblem matching ref 825
    let ic = Point::new(left.x + 36.0, left.y + 86.0);
    let sun_c = Point::new(ic.x - 16.0, ic.y - 12.0);
    ui.c.fill_circle(sun_c, 10.0, CYAN_ACC);
    for k in 0..6 {
        let a = k as f32 * std::f32::consts::TAU / 6.0;
        let (s, co) = a.sin_cos();
        ui.c.line(Point::new(sun_c.x + co * 13.0, sun_c.y + s * 13.0), Point::new(sun_c.x + co * 18.0, sun_c.y + s * 18.0), CYAN_ACC.with_alpha(0.65), 2.0);
    }
    ui.c.fill_circle(Point::new(ic.x - 2.0, ic.y + 4.0), 11.0, CYAN_ACC);
    ui.c.fill_circle(Point::new(ic.x + 9.0, ic.y - 2.0), 14.0, CYAN_ACC);
    ui.c.fill_circle(Point::new(ic.x + 21.0, ic.y + 5.0), 10.0, CYAN_ACC);
    ui.c.fill_rrect(Rect::new(ic.x - 12.0, ic.y + 4.0, 43.0, 12.0), 6.0, CYAN_ACC);

    ui.c.text(&temp_str, Rect::new(left.x + 76.0, left.y + 54.0, left.w - 72.0, 62.0), &TextStyle::new(50.0).weight(Weight::Bold).tabular().color(palette::TEXT));
    ui.c.text(&cond_str, Rect::new(left.x, left.bottom() - 34.0, left.w, 24.0), &TextStyle::new(18.0).weight(Weight::Bold).color(palette::TEXT));

    // Vertical divider
    let div_x = r.x + left_w;
    ui.c.fill_rect(Rect::new(div_x, r.y + 18.0, 1.0, r.h - 36.0), Color::white(0.10));

    // Right 3 tiles: Wind, Feels Like, Humidity
    let rx = div_x + 18.0;
    let rw = (r.right() - 8.0 - rx).max(100.0);
    let w = st.weather.last.as_ref().map(|(w, _)| *w);
    let wind = w.and_then(|x| x.wind_kmh).map(|k| format!("{k:.0} km/h \u{2197}")).unwrap_or_else(|| "—".into());
    let feels = w.and_then(|x| x.feels_like).map(|f| format!("{f:.0}°")).unwrap_or_else(|| "—".into());
    let hum = w.and_then(|x| x.humidity).map(|h| format!("{h}%")).unwrap_or_else(|| "—".into());
    let rows = [("Wind", wind, 0u8), ("Feels Like", feels, 1u8), ("Humidity", hum, 2u8)];
    let gap = 8.0;
    let th = (r.h - 12.0 - gap * 2.0) / 3.0;
    for (i, (lbl, val, kind)) in rows.iter().enumerate() {
        let tr = Rect::new(rx, r.y + 6.0 + i as f32 * (th + gap), rw, th);
        ui.c.fill_rrect(tr, 12.0, CARD_TILE);
        let gc = Point::new(tr.x + 20.0, tr.center().y);
        match *kind {
            0 => {
                for l in 0..3 {
                    let ly = gc.y - 5.0 + l as f32 * 5.0;
                    let lw = if l == 1 { 14.0 } else { 10.0 };
                    ui.c.line(Point::new(gc.x - 7.0, ly), Point::new(gc.x - 7.0 + lw, ly), CYAN_ACC.with_alpha(0.75), 1.8);
                }
            }
            1 => {
                ui.c.fill_rrect(Rect::new(gc.x - 2.0, gc.y - 8.0, 4.0, 12.0), 2.0, CYAN_ACC.with_alpha(0.75));
                ui.c.fill_circle(Point::new(gc.x, gc.y + 5.0), 4.2, CYAN_ACC.with_alpha(0.85));
            }
            _ => {
                ui.c.fill_circle(Point::new(gc.x, gc.y + 2.5), 5.0, CYAN_ACC.with_alpha(0.75));
                ui.c.fill_circle(Point::new(gc.x, gc.y - 2.5), 2.8, CYAN_ACC.with_alpha(0.75));
            }
        }
        ui.c.text(lbl, Rect::new(tr.x + 38.0, tr.y + 7.0, tr.w - 48.0, 16.0), &TextStyle::caption().color(palette::TEXT_DIM));
        ui.c.text(val, Rect::new(tr.x + 38.0, tr.y + 24.0, tr.w - 48.0, 22.0), &TextStyle::new(16.0).weight(Weight::Bold).tabular().color(palette::TEXT));
    }
}

// ------------------------------------------------------------ card 3: hardware monitor 2x3 (ref 800)

fn draw_hw_card(ui: &mut Ui, st: &mut AppState, r: Rect) {
    ui.c.text("Hardware Monitor", Rect::new(r.x + 4.0, r.y, r.w - 8.0, 22.0), &TextStyle::new(16.0).weight(Weight::Bold).color(palette::TEXT));

    let reading = st.system.latest.as_ref();
    let cpu = reading.and_then(|x| x.cpu.as_ref()).map(|c| c.load.clamp(0.0, 1.0));
    let mem = reading.and_then(|x| x.memory.as_ref());
    let gpu = reading.and_then(|x| x.gpu.as_ref()).map(|g| g.util.clamp(0.0, 1.0));
    let net = reading.and_then(|x| x.network.as_ref());
    let disk = reading
        .and_then(|x| x.disk.as_ref())
        .and_then(|d| d.active)
        .or_else(|| reading.and_then(|x| x.system_drive()).map(|d| d.used_frac()))
        .map(|a| a.clamp(0.0, 1.0));

    let ram_frac = mem.map(|m| m.used_frac().clamp(0.0, 1.0)).unwrap_or(0.0);
    let ram_txt = match mem {
        Some(m) => format!("{:.1} / {:.1} GB", m.used as f64 / 1073741824.0, m.total as f64 / 1073741824.0),
        None => "—".to_string(),
    };
    let up_mbps = net.map(|n| n.up_bps * 8.0 / 1_000_000.0).unwrap_or(0.0);
    let dn_mbps = net.map(|n| n.down_bps * 8.0 / 1_000_000.0).unwrap_or(0.0);

    // 2 columns x 3 rows matching ref 800: Left (CPU, RAM, GPU), Right (NET UP, NET DOWN, DISK)
    let cells: [(&str, String, Option<f32>, Color, u8); 6] = [
        ("CPU", cpu.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "—".into()), Some(cpu.unwrap_or(0.0)), CYAN_ACC, 0),
        ("NET UP", if net.is_some() { format!("{up_mbps:.1} Mbps") } else { "—".into() }, None, CYAN_ACC, 3),
        ("RAM", ram_txt, Some(ram_frac), AMBER_ACC, 1),
        ("NET DOWN", if net.is_some() { format!("{dn_mbps:.1} Mbps") } else { "—".into() }, None, CYAN_ACC, 4),
        ("GPU", gpu.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "—".into()), Some(gpu.unwrap_or(0.0)), RED_ACC, 2),
        ("DISK", disk.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "—".into()), Some(disk.unwrap_or(0.0)), CYAN_ACC, 5),
    ];

    let top_y = r.y + 28.0;
    let gap = 8.0;
    let cw = (r.w - gap) / 2.0;
    let ch = (r.bottom() - top_y - gap * 2.0) / 3.0;
    for (i, (label, val, bar_frac, col, glyph)) in cells.iter().enumerate() {
        let (c, row) = (i % 2, i / 2);
        let tile = Rect::new(r.x + c as f32 * (cw + gap), top_y + row as f32 * (ch + gap), cw, ch);
        ui.c.fill_rrect(tile, 12.0, CARD_TILE);
        draw_hw_glyph(ui, Point::new(tile.x + 20.0, tile.center().y - 2.0), *glyph, *col);
        ui.c.text(label, Rect::new(tile.x + 40.0, tile.y + 6.0, tile.w - 50.0, 15.0), &TextStyle::footnote().weight(Weight::Medium).color(palette::TEXT_DIM));
        ui.c.text(val, Rect::new(tile.x + 40.0, tile.y + 21.0, tile.w - 50.0, 22.0), &TextStyle::new(16.5).weight(Weight::Bold).tabular().color(palette::TEXT));
        if let Some(frac) = bar_frac {
            let bar = Rect::new(tile.x + 40.0, tile.bottom() - 9.0, tile.w - 52.0, 3.5);
            ui.c.fill_rrect(bar, 1.75, Color::white(0.12));
            if *frac > 0.01 {
                ui.c.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * *frac).max(4.0), bar.h), 1.75, *col);
            }
        }
    }
}

fn draw_hw_glyph(ui: &mut Ui, c: Point, kind: u8, col: Color) {
    match kind {
        0 => {
            // CPU chip
            let box_r = Rect::from_center(c, 13.0, 13.0);
            ui.c.stroke_rrect(box_r, 2.5, col, 1.6);
            ui.c.fill_rrect(Rect::from_center(c, 5.5, 5.5), 1.0, col);
            for d in [-3.5f32, 0.0, 3.5] {
                ui.c.line(Point::new(c.x + d, box_r.y - 3.0), Point::new(c.x + d, box_r.y), col, 1.4);
                ui.c.line(Point::new(c.x + d, box_r.bottom()), Point::new(c.x + d, box_r.bottom() + 3.0), col, 1.4);
                ui.c.line(Point::new(box_r.x - 3.0, c.y + d), Point::new(box_r.x, c.y + d), col, 1.4);
                ui.c.line(Point::new(box_r.right(), c.y + d), Point::new(box_r.right() + 3.0, c.y + d), col, 1.4);
            }
        }
        1 => {
            // RAM module
            let box_r = Rect::from_center(c, 16.0, 10.0);
            ui.c.stroke_rrect(box_r, 2.0, col, 1.6);
            for d in [-4.5f32, -1.5, 1.5, 4.5] {
                ui.c.line(Point::new(c.x + d, c.y - 2.5), Point::new(c.x + d, c.y + 2.5), col, 1.4);
            }
        }
        2 => {
            // GPU card
            let box_r = Rect::from_center(c, 16.0, 11.0);
            ui.c.stroke_rrect(box_r, 2.0, col, 1.6);
            ui.c.fill_circle(Point::new(c.x - 3.0, c.y), 2.8, col);
            ui.c.line(Point::new(c.x + 2.5, c.y - 2.0), Point::new(c.x + 6.0, c.y - 2.0), col, 1.4);
            ui.c.line(Point::new(c.x + 2.5, c.y + 2.0), Point::new(c.x + 6.0, c.y + 2.0), col, 1.4);
        }
        3 => {
            // Up arrow
            ui.c.line(Point::new(c.x, c.y + 7.0), Point::new(c.x, c.y - 7.0), col, 1.8);
            ui.c.line(Point::new(c.x - 5.0, c.y - 2.0), Point::new(c.x, c.y - 7.0), col, 1.8);
            ui.c.line(Point::new(c.x + 5.0, c.y - 2.0), Point::new(c.x, c.y - 7.0), col, 1.8);
        }
        4 => {
            // Down arrow
            ui.c.line(Point::new(c.x, c.y - 7.0), Point::new(c.x, c.y + 7.0), col, 1.8);
            ui.c.line(Point::new(c.x - 5.0, c.y + 2.0), Point::new(c.x, c.y + 7.0), col, 1.8);
            ui.c.line(Point::new(c.x + 5.0, c.y + 2.0), Point::new(c.x, c.y + 7.0), col, 1.8);
        }
        _ => {
            // Disk stack
            for dy in [-4.5f32, 0.0, 4.5] {
                ui.c.stroke_rrect(Rect::from_center(Point::new(c.x, c.y + dy), 14.0, 4.2), 2.1, col, 1.4);
            }
        }
    }
}

// ------------------------------------------------------------ card 4: compact pills (ref 789 / 809 / 814 / 819) + water & clips

fn draw_pills_and_tools_card(ui: &mut Ui, st: &mut AppState, r: Rect) {
    // Top row: Clock + Weather capsule (ref 809 / 814 / 819) on left + Water card on right
    let top_h = 50.0;
    let right_w = 220.0;
    let cw_pill = Rect::new(r.x, r.y, (r.w - right_w - 10.0).max(160.0), top_h);
    ui.c.fill_rrect(cw_pill, top_h / 2.0, Color::hex(0x0F1217));
    ui.c.stroke_rrect(cw_pill, top_h / 2.0, Color::white(0.08), 1.0);

    let time = fmt_clock(&st.local, st.settings.use_24h);
    let mid_x = cw_pill.x + cw_pill.w * 0.48;
    ui.c.text(&time, Rect::new(cw_pill.x + 14.0, cw_pill.y, mid_x - cw_pill.x - 20.0, cw_pill.h), &TextStyle::new(18.0).weight(Weight::Bold).tabular().center().color(palette::TEXT));
    ui.c.fill_rect(Rect::new(mid_x, cw_pill.y + 11.0, 1.5, cw_pill.h - 22.0), Color::white(0.15));

    // Cyan cloud icon + temperature + status dot (green normal / orange battery saver)
    let cc = Point::new(mid_x + 26.0, cw_pill.center().y + 1.0);
    ui.c.fill_circle(Point::new(cc.x - 5.0, cc.y - 3.0), 5.5, CYAN_ACC);
    ui.c.fill_circle(Point::new(cc.x + 3.0, cc.y - 1.0), 6.5, CYAN_ACC);
    ui.c.fill_rrect(Rect::new(cc.x - 8.0, cc.y + 1.0, 18.0, 5.5), 2.75, CYAN_ACC);

    let temp = st.weather.last.as_ref().map(|(w, _)| format!("{:.0}°", w.temp_c)).unwrap_or_else(|| "—°".into());
    ui.c.text(&temp, Rect::new(mid_x + 42.0, cw_pill.y, 48.0, cw_pill.h), &TextStyle::new(18.0).weight(Weight::Bold).tabular().color(palette::TEXT));
    let dot_col = if st.power.saver || (st.power.has_battery && st.power.percent <= 20) { AMBER_ACC } else { palette::GREEN };
    ui.c.fill_circle(Point::new(cw_pill.right() - 22.0, cw_pill.center().y), 5.5, dot_col);

    draw_water(ui, st, Rect::new(r.right() - right_w, r.y, right_w, top_h));

    // Middle row: 5-Tile Hardware Monitor Strip (ref 789: FPS | CPU | RAM | GPU | DISK)
    let strip_y = r.y + top_h + 10.0;
    let strip_h = 66.0;
    let strip_r = Rect::new(r.x, strip_y, r.w, strip_h);
    ui.c.fill_rrect(strip_r, strip_h / 2.0, Color::hex(0x0F1217));
    ui.c.stroke_rrect(strip_r, strip_h / 2.0, Color::white(0.08), 1.0);

    let reading = st.system.latest.as_ref();
    let fps = st.game.rate.map(|x| format!("{:.0}", x.fps.round())).unwrap_or_else(|| "—".into());
    let cpu = reading.and_then(|x| x.cpu.as_ref()).map(|c| c.load.clamp(0.0, 1.0));
    let ram = reading.and_then(|x| x.memory.as_ref()).map(|m| m.used_frac().clamp(0.0, 1.0));
    let gpu = reading.and_then(|x| x.gpu.as_ref()).map(|g| g.util.clamp(0.0, 1.0));
    let disk = reading
        .and_then(|x| x.disk.as_ref())
        .and_then(|d| d.active)
        .or_else(|| reading.and_then(|x| x.system_drive()).map(|d| d.used_frac()))
        .map(|a| a.clamp(0.0, 1.0));

    let slots: [(&str, String, Option<f32>, Color, u8); 5] = [
        ("FPS", fps, None, CYAN_ACC, 9),
        ("CPU", cpu.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "—".into()), Some(cpu.unwrap_or(0.0)), CYAN_ACC, 0),
        ("RAM", ram.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "—".into()), Some(ram.unwrap_or(0.0)), AMBER_ACC, 1),
        ("GPU", gpu.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "—".into()), Some(gpu.unwrap_or(0.0)), RED_ACC, 2),
        ("DISK", disk.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "—".into()), Some(disk.unwrap_or(0.0)), CYAN_ACC, 5),
    ];

    let inner_pad = 10.0;
    let gap = 7.0;
    let sw = (strip_r.w - 2.0 * inner_pad - gap * 4.0) / 5.0;
    for (i, (lbl, val, frac, col, glyph)) in slots.iter().enumerate() {
        let tr = Rect::new(strip_r.x + inner_pad + i as f32 * (sw + gap), strip_r.y + 7.0, sw, strip_h - 14.0);
        ui.c.fill_rrect(tr, 12.0, CARD_TILE);
        let gc = Point::new(tr.x + 15.0, tr.center().y - 2.0);
        if *glyph == 9 {
            ui.c.icon(Icon::Gauge, Rect::from_center(gc, 15.0, 15.0), *col);
        } else {
            draw_hw_glyph(ui, gc, *glyph, *col);
        }
        ui.c.text(lbl, Rect::new(tr.x + 28.0, tr.y + 5.0, tr.w - 32.0, 13.0), &TextStyle::new(10.0).weight(Weight::Semibold).color(palette::TEXT_DIM));
        ui.c.text(val, Rect::new(tr.x + 28.0, tr.y + 18.0, tr.w - 32.0, 20.0), &TextStyle::new(15.0).weight(Weight::Bold).tabular().color(palette::TEXT));
        if let Some(f) = frac {
            let bar = Rect::new(tr.x + 12.0, tr.bottom() - 7.5, tr.w - 24.0, 3.0);
            ui.c.fill_rrect(bar, 1.5, Color::white(0.12));
            if *f > 0.01 {
                ui.c.fill_rrect(Rect::new(bar.x, bar.y, (bar.w * *f).max(4.0), bar.h), 1.5, *col);
            }
        }
    }

    // Bottom row: Clipboard history
    let clips_y = strip_r.bottom() + 8.0;
    draw_clips(ui, st, Rect::new(r.x, clips_y, r.w, (r.bottom() - clips_y).max(0.0)));
}

// ------------------------------------------------------------ widgets

#[allow(dead_code)]
fn draw_tiles(ui: &mut Ui, st: &mut AppState, r: Rect) {
    let list = st.settings.widgets.clone();
    let e = Entrance::of(ui, st, PageKind::Widgets);
    if list.is_empty() {
        super::empty_state(ui, r, Icon::Addons, "No widgets yet", "Add widgets in Settings \u{203a} General", e);
        return;
    }
    let live = alive(ui, st, PageKind::Widgets);
    let cols = 2;
    let w = (r.w - TILE_GAP) / cols as f32;
    for (i, wdg) in list.iter().enumerate() {
        let (col, row) = (i % cols, i / cols);
        let t = Rect::new(r.x + col as f32 * (w + TILE_GAP), r.y + row as f32 * (TILE_H + TILE_GAP), w, TILE_H);
        let n = i.min(5) as f32;
        let (hover_k, pressed, open) = if *wdg == Widget::Weather {
            let b = ui.button(wid("widgets.weather"), t);
            (hover(ui, st, wid("widgets.weather"), b.hovered), b.pressed, b.clicked)
        } else {
            (0.0, false, false)
        };
        let tint = tile_tint(st, *wdg);
        let dip = if pressed { 0.98 } else { 1.0 };
        scaled(ui, t.center(), dip, |ui| {
            rise(ui, e.pop(0.06 * n), |ui| tile_face(ui, t, tint, hover_k));
        });
        shine(ui, e, t, 12.0, 0.3 + 0.06 * n);
        let title_st = TextStyle::caption().weight(Weight::Semibold).color(palette::TEXT_DIM);
        ui.c.text(wdg.title(), Rect::new(t.x + 12.0, t.y + 8.0, t.w - 24.0, 15.0), &title_st);
        // Where the weather is for, after the title (an estimate says so).
        if let Some((_, _, place)) = st.weather_place().filter(|_| *wdg == Widget::Weather) {
            let x = t.x + 12.0 + ui.c.measure(wdg.title(), &title_st, t.w).0.ceil() + 6.0;
            ui.c.text(&place, Rect::new(x, t.y + 8.0, (t.right() - 28.0 - x).max(0.0), 15.0), &TextStyle::caption().color(palette::TEXT_FAINT));
        }
        if open {
            st.ui.weather_pick = Some(String::new());
            st.ui.weather_found = None;
        }
        let (big, small) = tile_text(st, *wdg);
        let (big_st, small_st) = (TextStyle::headline().tabular(), TextStyle::caption().color(palette::TEXT_DIM));
        ui.c.text(&big, Rect::new(t.x + 12.0, t.y + 24.0, t.w - 24.0, 20.0), &big_st);
        ui.c.text(&small, Rect::new(t.x + 12.0, t.y + 42.0, t.w - 24.0, 14.0), &small_st);
        // Its drawing on the right, where the words leave room for it.
        let words = ui.c.measure(&big, &big_st, t.w).0.max(ui.c.measure(&small, &small_st, t.w).0);
        let c = Point::new(t.right() - 22.0, t.center().y + 2.0);
        let k = e.pop(0.12 + 0.06 * n);
        match wdg {
            _ if t.x + 12.0 + words > c.x - 18.0 => {}
            Widget::Moon => scaled(ui, c, k, |ui| {
                ui.c.fill_circle(c, 15.0, Color::white(0.05));
                moon(ui, c, 11.0, halo::moon_age(st.unix));
            }),
            Widget::Weather => scaled(ui, c, k, |ui| weather_glyph(ui, st, c, live)),
            Widget::WorldClock => clock_face(ui, st, c, e.draw(0.14 + 0.06 * n, 0.7), tint),
            Widget::Calendar => scaled(ui, c, k, |ui| calendar_glyph(ui, c, tint)),
            Widget::Countdown => scaled(ui, c, k, |ui| ui.c.icon(Icon::Timer, Rect::from_center(c, 18.0, 18.0), tint)),
        }
        // The Weather tile opens a picker: a pin shows it, nudging in under the pointer.
        if hover_k > 0.0 {
            let p = Rect::new(t.right() - 20.0, t.y + 7.0 + 2.0 * (1.0 - hover_k), 12.0, 12.0);
            ui.c.icon(Icon::Pin, p, tint.with_alpha(hover_k));
        }
    }
}

/// A tile's colour: the sky's for the weather, a calendar's red, and so on.
#[allow(dead_code)]
fn tile_tint(st: &AppState, w: Widget) -> Color {
    match w {
        Widget::Weather => match st.weather.last.as_ref().map(|(w, _)| w.code) {
            Some(0) => palette::YELLOW,
            Some(95..=99) => palette::PURPLE,
            Some(_) => palette::CYAN,
            None => palette::TEXT_FAINT,
        },
        Widget::Calendar => palette::RED,
        Widget::WorldClock => palette::BLUE,
        Widget::Moon => Color::white(0.85),
        Widget::Countdown => palette::ORANGE,
    }
}

/// A tile's face: the surface, a glow of its colour from the top right, a
/// highlight along the top edge (light from above), and under the pointer
/// a brighter face and an outline in its colour.
#[allow(dead_code)]
fn tile_face(ui: &mut Ui, t: Rect, tint: Color, hover: f32) {
    ui.c.fill_rrect(t, 12.0, Color::lerp(palette::SURFACE, palette::SURFACE_HOVER, hover * 0.6));
    // ponytail: the glow is two flat discs placed clear of the rounded corner, not a radial gradient; add a gradient brush if it looks banded.
    let g = Point::new(t.right() - 24.0, t.y + 24.0);
    ui.c.fill_circle(g, 14.0, tint.with_alpha(0.05 + 0.04 * hover));
    ui.c.fill_circle(g, 9.0, tint.with_alpha(0.05 + 0.04 * hover));
    ui.c.fill_rect(Rect::new(t.x + 12.0, t.y + 0.5, t.w - 24.0, 1.0), Color::white(0.07));
    if hover > 0.0 {
        ui.c.stroke_rrect(t, 12.0, tint.with_alpha(0.35 * hover), 1.0);
    }
}

/// The weather as a drawing: a sun whose rays turn, a cloud that drifts or
/// rain that falls, for a few seconds as the tab opens (`entrance::alive`).
#[allow(dead_code)]
fn weather_glyph(ui: &mut Ui, st: &AppState, c: Point, live: Option<(f32, f32)>) {
    let (t, k) = live.unwrap_or((0.0, 0.0));
    let code = st.weather.last.as_ref().map(|(w, _)| w.code);
    let cloud = |ui: &mut Ui, c: Point, a: f32| {
        ui.c.fill_circle(Point::new(c.x - 5.0, c.y + 1.0), 6.0, Color::white(a));
        ui.c.fill_circle(Point::new(c.x + 2.0, c.y - 2.0), 7.5, Color::white(a));
        ui.c.fill_rrect(Rect::new(c.x - 11.0, c.y + 1.0, 21.0, 7.0), 3.5, Color::white(a));
    };
    match code {
        None => ui.c.icon(Icon::Pin, Rect::from_center(c, 16.0, 16.0), palette::TEXT_FAINT),
        Some(0) => {
            ui.c.fill_circle(c, 9.0, palette::YELLOW.with_alpha(0.22 + 0.06 * (t * 2.0).sin() * k));
            ui.c.fill_circle(c, 6.0, palette::YELLOW);
            let turn = t * 0.5 * k;
            for i in 0..8 {
                let a = turn + i as f32 * std::f32::consts::TAU / 8.0;
                let (s, co) = a.sin_cos();
                ui.c.line(Point::new(c.x + co * 9.0, c.y + s * 9.0), Point::new(c.x + co * 12.0, c.y + s * 12.0), palette::YELLOW.with_alpha(0.85), 1.6);
            }
        }
        Some(code) => {
            let wet = matches!(code, 51..=67 | 80..=82 | 95..=99);
            let snow = matches!(code, 71..=77 | 85 | 86);
            let dx = (t * 0.9).sin() * 1.5 * k;
            if wet || snow {
                for i in 0..3 {
                    let x = c.x - 5.0 + i as f32 * 5.0;
                    let fall = ((t * 1.6 + i as f32 * 0.33).fract() * k) * 5.0;
                    let y = c.y + 8.0 + fall;
                    let ink = palette::CYAN.with_alpha(0.9 - 0.5 * fall / 5.0);
                    if snow {
                        ui.c.fill_circle(Point::new(x, y + 1.0), 1.3, Color::white(0.85));
                    } else {
                        ui.c.line(Point::new(x, y), Point::new(x - 1.0, y + 3.0), ink, 1.4);
                    }
                }
            } else if code <= 3 {
                // Partly cloudy: the sun behind.
                ui.c.fill_circle(Point::new(c.x + 5.0, c.y - 5.0), 5.5, palette::YELLOW.with_alpha(0.9));
            }
            cloud(ui, Point::new(c.x + dx, c.y - 2.0), if code == 45 || code == 48 { 0.5 } else { 0.85 });
        }
    }
}

/// A small clock face at the PC's time, its hands sweeping round from
/// twelve as the tab opens (`k`).
#[allow(dead_code)]
fn clock_face(ui: &mut Ui, st: &AppState, c: Point, k: f32, tint: Color) {
    if k <= 0.0 {
        return;
    }
    let l = &st.local;
    ui.c.with_alpha(k.min(1.0), |cv| {
        cv.fill_circle(c, 13.0, Color::white(0.06));
        cv.stroke_circle(c, 13.0, tint.with_alpha(0.6), 1.2);
    });
    let hand = |ui: &mut Ui, turns: f32, len: f32, w: f32, col: Color| {
        let a = turns * k * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        ui.c.line(c, Point::new(c.x + a.cos() * len, c.y + a.sin() * len), col, w);
    };
    let (h, m) = (l.hour as f32 % 12.0, l.minute as f32);
    hand(ui, (h + m / 60.0) / 12.0, 6.5, 2.0, palette::TEXT);
    hand(ui, m / 60.0, 9.5, 1.4, tint);
    ui.c.fill_circle(c, 1.8, tint);
}

/// A calendar leaf: a red top on a light page.
#[allow(dead_code)]
fn calendar_glyph(ui: &mut Ui, c: Point, tint: Color) {
    let page = Rect::from_center(c, 22.0, 22.0);
    ui.c.fill_rrect(page, 5.0, Color::white(0.12));
    ui.c.fill_rrect(Rect::new(page.x, page.y, page.w, 7.0), 3.0, tint);
    for i in 0..3 {
        ui.c.fill_rect(Rect::new(page.x + 5.0 + i as f32 * 5.0, page.y + 11.0, 3.0, 3.0), Color::white(0.4));
        ui.c.fill_rect(Rect::new(page.x + 5.0 + i as f32 * 5.0, page.y + 16.0, 3.0, 3.0), Color::white(0.25));
    }
}

fn tile_text(st: &AppState, w: Widget) -> (String, String) {
    match w {
        Widget::Weather => {
            use crate::state::Locate;
            let placed = st.weather_place().is_some();
            let locating = !placed && (st.prayer.locate == Locate::Asking || st.weather_ip_asking);
            match st.prayer.locate {
                // No place to read it for, and no reading kept: say why
                // instead of "can't reach it", and what to do.
                _ if placed || locating || st.weather.last.is_some() => halo::weather_tile(&st.weather, st.unix, locating),
                Locate::Denied => ("—".into(), "Location off · click to pick a city".into()),
                // The internet-address guess couldn't go out either.
                _ if st.weather_ip == Some(Err(halo_core::net::Failure::Offline)) => ("—".into(), "Offline".into()),
                Locate::TimedOut => ("—".into(), "Location timed out · click to pick a city".into()),
                _ if st.weather_ip.is_some() => ("—".into(), "Location unknown · click to pick a city".into()),
                _ => halo::weather_tile(&st.weather, st.unix, locating),
            }
        }
        Widget::Calendar => {
            const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            let l = &st.local;
            (format!("{} {}", l.day, MONTHS[(l.month.clamp(1, 12) - 1) as usize]), DAYS[l.weekday() as usize % 7].to_string())
        }
        Widget::WorldClock => {
            let parts: Vec<String> = halo::CITIES.iter().map(|(c, off)| format!("{} {}", &c[..3], halo::clock_at(st.unix, *off))).collect();
            (parts[..2].join("  "), parts[2..].join("  "))
        }
        Widget::Moon => {
            let age = halo::moon_age(st.unix);
            (format!("{:.0}%", halo::moon_lit(age) * 100.0), halo::moon_name(age).to_string())
        }
        Widget::Countdown => match halo::days_until(&st.local.day_key(), &st.settings.countdown_day) {
            Some(d) if d >= 0 => (format!("{d} days"), st.settings.countdown_label.clone()),
            Some(_) => ("Done".into(), st.settings.countdown_label.clone()),
            None => ("—".into(), "No date set".into()),
        },
    }
}

/// The Weather widget's city: typed, picked from the Prayer picker's
/// places and the world's cities (the website's files, asked as the Prayer
/// picker asks them), or "Use my location" to follow the PC again.
fn draw_city_picker(ui: &mut Ui, st: &mut AppState, r: Rect) {
    const ROW: f32 = 26.0;
    let accent = st.accent;
    let mut q = st.ui.weather_pick.take().unwrap_or_default();
    let here = "Use my location";
    let here_w = ui.pill_width(here, false, true);
    let done_w = ui.pill_width("Done", false, true);
    let done = Rect::new(r.right() - done_w, r.y + 2.0, done_w, PILL_SMALL);
    let here_r = Rect::new(done.x - PILL_GAP - here_w, done.y, here_w, PILL_SMALL);
    let field = Rect::new(r.x, r.y, (here_r.x - 8.0 - r.x).max(0.0), PILL_SMALL + 4.0);
    let resp = ui.text_input_row(wid("widgets.city"), field, &mut q, "Type a city, like Kuala Lumpur", 40, accent, Some(Icon::Search));
    let file = world::file_for(&world::fold(&q));
    if let Some(f) = &file {
        if !st.prayer.cities.contains_key(f) {
            st.prayer.cities.insert(f.clone(), CityFile::Asking);
            st.cmd(Command::GetCities(f.clone()));
        }
    }
    let city_file = file.as_ref().and_then(|f| st.prayer.cities.get(f)).cloned();
    let world_here = match &city_file {
        Some(CityFile::Here(w)) => Some(w.clone()),
        _ => None,
    };
    let key = format!("{q}\u{0}{}", world_here.is_some());
    if st.ui.weather_found.as_ref().is_none_or(|(k, _)| *k != key) {
        let empty = PlaceList { places: Vec::new() };
        let list = st.prayer.places.clone();
        let found = prayer::search(list.as_deref().unwrap_or(&empty), world_here.as_deref(), &q, 4);
        st.ui.weather_found = Some((key, found));
    }
    let found = st.ui.weather_found.as_ref().map(|f| f.1.clone()).unwrap_or_default();
    let mut picked = None;
    let top = r.y + PILL_SMALL + 14.0;
    if found.is_empty() {
        let line = match (&city_file, q.trim().is_empty()) {
            (_, true) => match &st.settings.weather_city {
                Some(c) => format!("The weather is for {}. Type another city.", c.name),
                None => "The weather follows where this PC is. Type a city to pick one.".into(),
            },
            (Some(CityFile::Asking), _) => "Looking up cities\u{2026}".into(),
            (Some(CityFile::Failed(f)), _) => f.line("The city list"),
            _ => "No city with that name".into(),
        };
        ui.c.text(&line, Rect::new(r.x, top, r.w, 32.0), &TextStyle::footnote().color(palette::TEXT_DIM).wrap().top());
    }
    for (i, p) in found.iter().enumerate() {
        let row = Rect::new(r.x, top + i as f32 * ROW, r.w, ROW - 2.0);
        let b = ui.button(wid_n("widgets.city.row", i as u64), row);
        if b.hovered || b.pressed {
            ui.c.fill_rrect(row, 6.0, palette::SURFACE);
        }
        let lw = ui.c.measure(&p.label, &TextStyle::footnote(), row.w).0.ceil();
        ui.c.text(&p.label, Rect::new(row.x + 6.0, row.y, lw + 2.0, row.h), &TextStyle::footnote().weight(Weight::Semibold));
        ui.c.text(&p.prov, Rect::new(row.x + lw + 14.0, row.y, (row.w - lw - 20.0).max(0.0), row.h), &TextStyle::footnote().color(palette::TEXT_DIM));
        if b.clicked {
            picked = Some(p.clone());
        }
    }
    if resp.submitted {
        picked = picked.or_else(|| found.first().cloned());
    }
    let mut close = resp.cancelled || ui.pill(wid("widgets.city.done"), done, "Done", None, PillStyle::Utility).clicked;
    let follow = ui.pill(wid("widgets.city.here"), here_r, here, None, PillStyle::UtilityAccent(accent)).clicked;
    if picked.is_some() || follow {
        st.settings.weather_city = picked.map(|p| halo::WeatherCity { name: p.label, lat: p.lat, lng: p.lng });
        // Another place: a new reading, asked at once (the old one stays kept on disk).
        st.weather = Default::default();
        st.cmd(Command::SaveSettings);
        if follow {
            // Where the PC is now, asked again whatever Windows said before.
            st.weather_at = None;
            st.cmd(Command::Locate);
        }
        close = true;
    }
    if close {
        st.ui.weather_found = None;
        st.cmd(Command::BlurText);
    } else {
        st.ui.weather_pick = Some(q);
    }
}

/// The moon, lit by `age` (0 new, 0.5 full): a disc and the dark part's
/// ellipse over it.
#[allow(dead_code)]
fn moon(ui: &mut Ui, c: Point, r: f32, age: f64) {
    ui.c.fill_circle(c, r, Color::white(0.18));
    let lit = halo::moon_lit(age) as f32;
    if lit < 0.02 {
        return;
    }
    let waxing = age < 0.5;
    // The lit part: a half disc and an ellipse that adds or takes away.
    let k = (2.0 * lit - 1.0).abs();
    let half = Rect::new(if waxing { c.x } else { c.x - r }, c.y - r, r, 2.0 * r);
    ui.c.clip(half);
    ui.c.fill_circle(c, r, Color::white(0.92));
    ui.c.unclip();
    let e = Rect::from_center(c, 2.0 * r * k, 2.0 * r);
    ui.c.fill_rrect(e, (r * k).min(r), if lit > 0.5 { Color::white(0.92) } else { Color::white(0.18) });
}

// ------------------------------------------------------------ water

/// Today's water: the ring, "Water · 63%" (or "Goal reached")
/// over the glasses drunk large and the goal beside them, then − and +.
/// As the tab opens the card rises in, the ring draws to today's share and
/// the buttons pop (`pages::entrance`); the words and numbers stay put.
/// Inside the ring the water stands at today's share, its surface swaying
/// for a few seconds (`entrance::alive`); a press on − or + settles it to
/// the new level on the spring and sends a ripple out of the ring. The card
/// has a faint cyan wash rising from its bottom to the same share.
fn draw_water(ui: &mut Ui, st: &mut AppState, r: Rect) {
    let day = st.local.day_key();
    let goal = st.settings.water_goal;
    let n = st.store.halo_water.today(&day);
    let share = n as f32 / goal.max(1) as f32;
    let e = Entrance::of(ui, st, PageKind::Widgets);
    let live = alive(ui, st, PageKind::Widgets);
    let (ring, minus_k, plus_k) = (e.draw(0.08, 0.6), e.pop(0.14), e.pop(0.20));
    // Since the last press: the level going from where it was on the
    // spring, and a ripple.
    let tap = st.ui.water_tap.map(|(at, from)| ((ui.now - at) as f32, from)).filter(|(t, _)| *t < 0.8);
    if tap.is_some() {
        ui.request_anim();
    } else {
        st.ui.water_tap = None;
    }
    let level = match tap {
        Some((t, from)) => from + (share.min(1.0) - from) * bouncy_at(t),
        None => share.min(1.0) * ring,
    };
    let done = n >= goal;
    let c = Point::new(r.x + 25.0, r.center().y);
    rise(ui, e.pop(0.0), |ui| {
        ui.c.fill_rrect(r, 12.0, palette::SURFACE);
        // The wash: from the card's bottom to today's share of it, inside its rounded corners.
        let wash = (r.h - 12.0) * level;
        if wash > 0.5 {
            ui.c.fill_rect(Rect::new(r.x + 12.0, r.bottom() - 6.0 - wash, r.w - 24.0, wash), palette::CYAN.with_alpha(0.05));
        }
        ui.c.fill_rect(Rect::new(r.x + 12.0, r.y + 0.5, r.w - 24.0, 1.0), Color::white(0.07));
        if done {
            ui.c.stroke_rrect(r, 12.0, palette::CYAN.with_alpha(0.3 * ring), 1.0);
        }
    });
    shine(ui, e, r, 12.0, 0.5);
    water_in_ring(ui, c, 10.5, level, live, tap.map(|t| t.0));
    ui.c.ring(c, 14.0, 4.0, level, Color::white(0.12), palette::CYAN);
    if let Some((t, _)) = tap {
        let p = t / 0.8;
        ui.c.stroke_circle(c, 14.0 + 10.0 * p, palette::CYAN.with_alpha(0.5 * (1.0 - p)), 1.5);
    }

    let x = r.x + 50.0;
    let head = if done { "Goal reached".to_string() } else { format!("Water \u{b7} {:.0}%", share * 100.0) };
    let head_c = if done { palette::CYAN } else { palette::TEXT_DIM };
    ui.c.text(&head, Rect::new(x, r.y + 7.0, 100.0, 15.0), &TextStyle::caption().weight(Weight::Semibold).color(head_c));
    let big = TextStyle::value().tabular();
    let count = n.to_string();
    let cw = ui.c.measure(&count, &big, 60.0).0.ceil();
    ui.c.text(&count, Rect::new(x, r.y + 22.0, cw + 2.0, 24.0), &big);
    let of = format!("/ {goal} glasses");
    ui.c.text(&of, Rect::new(x + cw + 4.0, r.y + 26.0, 100.0, 18.0), &TextStyle::footnote().tabular().color(palette::TEXT_DIM));

    let plus = Rect::new(r.right() - 10.0 - PILL_SMALL, r.center().y - PILL_SMALL / 2.0, PILL_SMALL, PILL_SMALL);
    let minus = Rect::new(plus.x - PILL_GAP - PILL_SMALL, plus.y, PILL_SMALL, PILL_SMALL);
    let mut delta = 0;
    if scaled(ui, minus.center(), minus_k, |ui| ui.pill(wid("widgets.water.minus"), minus, "", Some(Icon::Minus), PillStyle::Utility)).clicked {
        delta = -1;
    }
    // A glow behind + while there's water to drink.
    if !done {
        scaled(ui, plus.center(), plus_k, |ui| ui.c.fill_circle(plus.center(), PILL_SMALL / 2.0 + 3.0, palette::CYAN.with_alpha(0.14)));
    }
    if scaled(ui, plus.center(), plus_k, |ui| ui.pill(wid("widgets.water.plus"), plus, "", Some(Icon::Plus), PillStyle::Primary(palette::CYAN))).clicked {
        delta = 1;
    }
    if delta != 0 {
        st.store.halo_water.add(&day, delta);
        st.cmd(Command::SaveStore);
        ui.request_repaint();
        if !still(st) {
            st.ui.water_tap = Some((ui.now, level));
        }
    }
}

/// The water inside the ring (radius `r`), filled to `level` 0..1: a disc
/// clipped below a surface that sways for a while after the tab opens
/// (`live`) or a press (`tap`: seconds since).
fn water_in_ring(ui: &mut Ui, c: Point, r: f32, level: f32, live: Option<(f32, f32)>, tap: Option<f32>) {
    if level <= 0.01 {
        return;
    }
    let (t, k) = live.unwrap_or((0.0, 0.0));
    let slosh = tap.map_or(0.0, |t| (1.0 - t / 0.8).max(0.0));
    let amp = 1.2 * k + 2.0 * slosh;
    let top = c.y + r - 2.0 * r * level.min(1.0);
    // The surface: a few columns, each a little higher or lower on the wave.
    const COLS: usize = 6;
    let w = 2.0 * r / COLS as f32;
    for i in 0..COLS {
        let x = c.x - r + i as f32 * w;
        let y = top + amp * (t * 3.0 + i as f32 * 0.9 + tap.unwrap_or(0.0) * 12.0).sin();
        ui.c.clip(Rect::new(x, y, w + 0.5, c.y + r - y));
        ui.c.fill_circle(c, r, palette::CYAN.with_alpha(0.32));
        ui.c.unclip();
    }
}

// ------------------------------------------------------------ clipboard

fn draw_clips(ui: &mut Ui, st: &mut AppState, r: Rect) {
    if !st.settings.clips {
        ui.c.text("Clipboard is off (Settings › General).", Rect::new(r.x, r.y, r.w, 18.0), &TextStyle::footnote().color(palette::TEXT_DIM));
        return;
    }
    let mut y = r.y;
    let mut q = std::mem::take(&mut st.ui.clip_query);
    ui.text_input(wid("widgets.clips.search"), Rect::new(r.x, y, r.w, PILL_SMALL), &mut q, "Search clipboard", 60);
    st.ui.clip_query = q;
    y += PILL_SMALL + 6.0;
    let found: Vec<(String, bool)> = st.clips.find(&st.ui.clip_query).into_iter().map(|s| (s.to_string(), st.clips.is_pinned(s))).collect();
    if found.is_empty() {
        let empty = if st.ui.clip_query.trim().is_empty() { "Nothing copied yet." } else { "No matching clip." };
        ui.c.text(empty, Rect::new(r.x, y, r.w, 18.0), &TextStyle::footnote().color(palette::TEXT_FAINT));
        return;
    }
    let e = Entrance::of(ui, st, PageKind::Widgets);
    let fits = ((r.bottom() - y) / CLIP_H).floor().max(0.0) as usize;
    let mut toggle_pin: Option<String> = None;
    for (i, (t, pinned)) in found.iter().take(fits).enumerate() {
        let row = Rect::new(r.x, y + i as f32 * CLIP_H, r.w, CLIP_H - 2.0);
        let id = wid_n("widgets.clip", i as u64);
        let resp = ui.button(id, row);
        let h = hover(ui, st, id, resp.hovered);
        // Each row rises in after the water card, one after another; under
        // the pointer it lights and shows it goes back on the clipboard.
        let k = e.pop(0.24 + 0.05 * i.min(6) as f32);
        rise(ui, k, |ui| {
            let base = if *pinned { st.accent.with_alpha(0.08) } else { Color::white(0.03) };
            ui.c.fill_rrect(row, 6.0, Color::lerp(base, palette::SURFACE_HOVER, h));
            let dot = Point::new(row.x + 9.0, row.center().y);
            let dot_col = if *pinned { st.accent } else { Color::lerp(Color::white(0.3), st.accent, h) };
            ui.c.fill_circle(dot, 2.0 + 0.5 * h, dot_col);
        });
        let pin_r = Rect::new(row.right() - 20.0, row.center().y - 9.0, 18.0, 18.0);
        let mut pin_clicked = false;
        if *pinned || h > 0.05 {
            let pin_col = if *pinned {
                st.accent
            } else if ui.hovered(pin_r) {
                palette::TEXT
            } else {
                palette::TEXT_DIM.with_alpha(h)
            };
            pin_clicked = ui.icon_button(wid_n("widgets.clip.pin", i as u64), pin_r, Icon::Pin, pin_col, 11.0).clicked;
        }
        if h > 0.0 {
            let ic = Rect::new(pin_r.x - 14.0 + 2.0 * (1.0 - h), row.center().y - 6.0, 12.0, 12.0);
            ui.c.icon(Icon::Clipboard, ic, st.accent.with_alpha(h));
        }
        let line: String = t.lines().next().unwrap_or("").chars().take(60).collect();
        let right_pad = if *pinned || h > 0.05 { 36.0 } else { 8.0 };
        let text_r = Rect::new(row.x + 18.0, row.y, (row.w - 18.0 - right_pad).max(0.0), row.h);
        ui.c.text(&line, text_r, &TextStyle::footnote());
        if pin_clicked {
            toggle_pin = Some(t.clone());
        } else if resp.clicked {
            st.cmd(Command::ClipBack(t.clone()));
        }
    }
    if let Some(text) = toggle_pin {
        let now_pinned = st.clips.toggle_pin(&text);
        st.toast(if now_pinned { "Pinned" } else { "Unpinned" });
        ui.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Locate;
    use halo_core::net::Failure;
    use halo_core::settings::Settings;
    use halo_core::store::Store;

    fn weather(st: &AppState) -> (String, String) {
        tile_text(st, Widget::Weather)
    }

    #[test]
    fn the_weather_tile_says_why_it_has_no_reading() {
        let mut st = AppState::new(Settings::default(), Store::default());
        // Still asking Windows.
        st.prayer.locate = Locate::Asking;
        assert_eq!(weather(&st).1, "Reading…");
        // Windows said no: the permission, not the network.
        st.prayer.locate = Locate::Denied;
        assert_eq!(weather(&st).1, "Location off · click to pick a city");
        // No answer in time.
        st.prayer.locate = Locate::TimedOut;
        assert_eq!(weather(&st).1, "Location timed out · click to pick a city");
        // Windows couldn't tell, and the internet address couldn't either.
        st.prayer.locate = Locate::Unknown;
        st.weather_ip = Some(Err(Failure::Unreachable));
        assert_eq!(weather(&st).1, "Location unknown · click to pick a city");
        // ...because there is no internet: that, not "unknown".
        st.weather_ip = Some(Err(Failure::Offline));
        assert_eq!(weather(&st), ("—".into(), "Offline".into()));
        // A place: Open-Meteo's own failures and its reading.
        st.weather_at = Some((3.14, 101.69));
        st.weather.came(Err(Failure::Timeout), 0, 30, 600);
        assert_eq!(weather(&st), ("—".into(), "Timed out".into()));
        st.weather.came(Err(Failure::Unreachable), 30, 30, 600);
        assert_eq!(weather(&st).1, "Can't reach it");
        st.weather.came(Ok(halo::Weather { temp_c: 27.4, code: 2, ..Default::default() }), 60, 30, 600);
        st.unix = 60;
        assert_eq!(weather(&st), ("27°C".into(), "Cloudy".into()));
    }
}
