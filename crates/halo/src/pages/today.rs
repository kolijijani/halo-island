//! Today page: the monthly calendar and the user's Google Calendar events.
//!
//! On the left: the weekday, date, and this month's weeks (today filled, dots
//! under days with events; click any day to filter). On the right: upcoming
//! Google Calendar events (or the selected day's events), with a one-click
//! browser OAuth2 PKCE connect flow when signed out.

use super::entrance::{alive, hover, rise, scaled, still, Entrance};
use super::PageKind;
use crate::commands::Command;
use crate::gfx::{TextStyle, Weight};
use crate::icons::Icon;
use crate::state::AppState;
use crate::ui::{wid, wid_n, Ui};
use halo_core::datetime::{days_from_civil, weekday_from_days, LocalDateTime};
use halo_core::gcal::{CalendarEvent, GcalCalendar};
use halo_core::geom::{palette, Color, Point, Rect};
use halo_core::net::Failure;

const HEIGHT: f32 = 200.0;

/// Below this content width the calendar grid makes way for the events list.
const COMPACT_BELOW: f32 = 480.0;
const CELL_W: f32 = 23.0;
const GRID_W: f32 = 7.0 * CELL_W;
const CELL_H: f32 = 22.0;
/// The initials row, under the weekday and the date.
const GRID_Y: f32 = 48.0;
const INITIALS_H: f32 = 16.0;
const COL_GAP: f32 = 20.0;

const WEEKDAY_LONG: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const WEEKDAY_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_LONG: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTH_SHORT: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
/// Monday-first initials.
const INITIALS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];

const HEAD_H: f32 = 22.0;
const TITLE_H: f32 = 18.0;
const META_H: f32 = 15.0;
const LOC_H: f32 = 15.0;
const EVENT_GAP: f32 = 7.0;
const ROW_INSET: f32 = 8.0;
const TEXT_INSET: f32 = 12.0;
const WHEEL_STEP: f32 = 48.0;

pub fn height(_st: &AppState) -> f32 {
    HEIGHT
}

/// While the page is open, wake when Google Calendar is due for a refresh or retry.
pub fn next_wake(st: &AppState) -> Option<f64> {
    if !st.gcal.connected || st.gcal.connecting {
        return None;
    }
    let at = st.gcal.data.next_ask(halo_core::gcal::FRESH_S)?;
    Some(st.now + (at - st.unix).max(0) as f64 + 0.05)
}

pub fn draw(ui: &mut Ui, st: &mut AppState, area: Rect) {
    let area = Rect::new(area.x, area.y, area.w, HEIGHT);
    let compact = area.w < COMPACT_BELOW;
    let x = if compact { area.x } else { area.x + GRID_W + COL_GAP };
    let right = Rect::new(x, area.y, (area.right() - x).max(0.0), area.h);
    let e = Entrance::of(ui, st, PageKind::Today);
    let live = alive(ui, st, PageKind::Today);
    if !compact {
        draw_weeks_grid(ui, st, Rect::new(area.x, area.y, GRID_W, area.h), e, live);
    }
    draw_events(ui, st, right, e, live);
}

// ------------------------------------------------------------------ the weeks

fn step_ym(ym: (i32, u8), delta: i32) -> (i32, u8) {
    let total = ym.0 * 12 + (ym.1.clamp(1, 12) as i32 - 1) + delta;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u8)
}

fn draw_weeks_grid(ui: &mut Ui, st: &mut AppState, r: Rect, e: Entrance, live: Option<(f32, f32)>) {
    let t = st.local;
    if !valid_date(&t) {
        return;
    }
    let (view_y, view_m) = st.ui.today_cal_month.unwrap_or((t.year, t.month));
    let is_cur = (view_y, view_m) == (t.year, t.month);

    let today = days_from_civil(t.year, t.month, t.day);
    let weekday = WEEKDAY_LONG[weekday_from_days(today) as usize % 7].to_uppercase();
    let caption = if is_cur { weekday } else { format!("{view_y}") };
    ui.c.text(&caption, Rect::new(r.x, r.y, r.w - 50.0, 16.0), &TextStyle::caption().weight(Weight::Bold).color(st.accent));
    let date = if is_cur {
        format!("{} {}", t.day, MONTH_LONG[(t.month.clamp(1, 12) - 1) as usize])
    } else {
        MONTH_LONG[(view_m.clamp(1, 12) - 1) as usize].to_string()
    };
    ui.c.text(&date, Rect::new(r.x, r.y + 16.0, r.w - 50.0, 24.0), &TextStyle::value());
    let rule = e.draw(0.08, 0.5);
    if rule > 0.0 {
        let dw = ui.c.measure(&date, &TextStyle::value(), r.w - 50.0).0.ceil();
        ui.c.fill_rrect(Rect::new(r.x, r.y + 42.0, (dw * rule).max(2.0), 2.0), 1.0, st.accent.with_alpha(0.6));
    }

    // Month navigation controls (< / > and Today reset when viewing another month)
    let nav_y = r.y + 17.0;
    let next_r = Rect::new(r.right() - 20.0, nav_y, 20.0, 20.0);
    let prev_r = Rect::new(next_r.x - 24.0, nav_y, 20.0, 20.0);
    for (id, rect, glyph, delta) in [("today.cal.prev", prev_r, "‹", -1), ("today.cal.next", next_r, "›", 1)] {
        let b = ui.button(wid(id), rect);
        ui.c.fill_rrect(rect, 6.0, if b.hovered { Color::white(0.14) } else { Color::white(0.06) });
        ui.c.text(glyph, Rect::new(rect.x, rect.y - 1.0, rect.w, rect.h), &TextStyle::body().weight(Weight::Bold).center().color(palette::TEXT));
        if b.clicked {
            let nxt = step_ym((view_y, view_m), delta);
            st.ui.today_cal_month = if nxt == (t.year, t.month) { None } else { Some(nxt) };
        }
    }
    if !is_cur {
        let reset_r = Rect::new(r.right() - 44.0, r.y - 1.0, 44.0, 15.0);
        let rb = ui.button(wid("today.cal.reset"), reset_r);
        ui.c.fill_rrect(reset_r, 5.0, if rb.hovered { st.accent.with_alpha(0.32) } else { st.accent.with_alpha(0.18) });
        ui.c.text("Today", reset_r, &TextStyle::caption().weight(Weight::Semibold).center().color(st.accent));
        if rb.clicked {
            st.ui.today_cal_month = None;
        }
    }

    let top = r.y + GRID_Y + INITIALS_H;
    let first = days_from_civil(view_y, view_m, 1);
    let offset = (weekday_from_days(first) as i64 + 6) % 7;
    let days = halo_core::datetime::days_in_month(view_y, view_m) as i64;
    let rows = ((offset + days + 6) / 7) as f32;

    let weekend = Rect::new(r.x + 5.0 * CELL_W + 1.0, r.y + GRID_Y - 3.0, 2.0 * CELL_W - 2.0, INITIALS_H + rows * CELL_H + 3.0);
    rise(ui, e.pop(0.1), |ui| ui.c.fill_rrect(weekend, 9.0, Color::white(0.035)));

    if is_cur {
        let i = offset + t.day as i64 - 1;
        let band_w = GRID_W * e.draw(0.16, 0.5);
        if band_w > 1.0 {
            let band = Rect::new(r.x, top + (i / 7) as f32 * CELL_H - 1.0, band_w, 22.0);
            ui.c.fill_rrect(band, (band_w / 2.0).min(11.0), st.accent.with_alpha(0.13));
        }
    }

    let initials_st = TextStyle::caption().weight(Weight::Semibold).color(palette::TEXT_FAINT).center();
    for (col, s) in INITIALS.iter().enumerate() {
        ui.c.text(s, Rect::new(r.x + col as f32 * CELL_W, r.y + GRID_Y, CELL_W, INITIALS_H), &initials_st);
    }

    let cal = st.gcal.data.last.as_ref().map(|(c, _)| c);
    let selected = st.ui.today_selected_day;
    let num_st = TextStyle::footnote().tabular().center();
    let mut clicked_day: Option<(i32, u8, u8)> = None;

    for d in 1..=days {
        let idx = offset + d - 1;
        let (row, col) = ((idx / 7) as f32, (idx % 7) as usize);
        let cell = Rect::new(r.x + col as f32 * CELL_W, top + row * CELL_H, CELL_W, 20.0);
        let day_tuple = (view_y, view_m, d as u8);
        let is_today = is_cur && d == t.day as i64;
        let is_past = view_y < t.year || (view_y == t.year && (view_m < t.month || (view_m == t.month && d < t.day as i64)));
        let is_selected = selected == Some(day_tuple);
        let has_event = cal.is_some_and(|c| c.day_has_event(view_y, view_m, d as u8));

        let resp = ui.button(wid_n("today.day", d as u64), cell);
        if resp.clicked {
            clicked_day = Some(day_tuple);
        }

        let label = d.to_string();
        if is_today {
            let c = cell.center();
            let breathe = live.map_or(0.0, |(tm, k)| (tm * 2.4).sin() * 0.8 * k);
            scaled(ui, c, e.pop(0.24), |ui| {
                ui.c.fill_circle(c, 12.0 + breathe, st.accent.with_alpha(0.16));
                ui.c.fill_circle(c, 9.5, st.accent);
                ui.c.fill_circle(Point::new(c.x, c.y - 3.0), 5.0, Color::white(0.12));
            });
            if is_selected {
                ui.c.stroke_rrect(Rect::new(c.x - 10.5, c.y - 10.5, 21.0, 21.0), 10.5, Color::white(0.85), 1.2);
            }
            ui.c.text(&label, cell, &num_st.weight(Weight::Bold).color(ink_on(st.accent)));
        } else {
            if is_selected {
                let c = cell.center();
                ui.c.fill_circle(c, 9.5, st.accent.with_alpha(0.25));
                ui.c.stroke_rrect(Rect::new(c.x - 9.5, c.y - 9.5, 19.0, 19.0), 9.5, st.accent.with_alpha(0.85), 1.0);
            } else if resp.hovered {
                ui.c.fill_circle(cell.center(), 9.5, Color::white(0.08));
            }
            let ink = if is_selected {
                Color::white(0.98)
            } else if is_past {
                Color::white(0.32)
            } else if col >= 5 {
                palette::TEXT_DIM
            } else {
                Color::white(0.9)
            };
            ui.c.text(&label, cell, &num_st.color(ink));
        }

        if has_event {
            let dot_c = if is_today {
                ink_on(st.accent).with_alpha(0.85)
            } else if is_past {
                st.accent.with_alpha(0.45)
            } else {
                st.accent
            };
            ui.c.fill_circle(Point::new(cell.center().x, cell.bottom() - 1.5), 1.7, dot_c);
        }
    }

    if let Some(day) = clicked_day {
        st.ui.today_selected_day = if st.ui.today_selected_day == Some(day) { None } else { Some(day) };
        st.ui.today_scroll = 0.0;
    }
}

// ------------------------------------------------------------------ google events

fn empty_line(st: &AppState) -> Option<String> {
    if !st.gcal.connected {
        return None;
    }
    let d = &st.gcal.data;
    match (&d.last, &d.trouble) {
        (Some(_), _) => None,
        (None, Some(f)) => Some(failure_line(*f)),
        (None, None) => Some("Loading Google Calendar\u{2026}".into()),
    }
}

fn failure_line(f: Failure) -> String {
    match f {
        Failure::NotConfigured => "Reconnect Google Calendar to load events.".into(),
        f => f.line("Google Calendar"),
    }
}

fn event_h(ev: &CalendarEvent) -> f32 {
    TITLE_H + META_H + if ev.location.is_some() { LOC_H } else { 0.0 } + EVENT_GAP
}

fn day_heading(day: (i32, u8, u8)) -> String {
    let m = MONTH_SHORT[(day.1.clamp(1, 12) - 1) as usize];
    format!("EVENTS · {} {}", day.2, m.to_uppercase())
}

fn short_date_prefix(ev: &CalendarEvent, today: (i32, u8, u8)) -> String {
    if ev.start_day == today {
        return "Today".into();
    }
    let days = days_from_civil(ev.start_day.0, ev.start_day.1, ev.start_day.2);
    let wd = WEEKDAY_SHORT[weekday_from_days(days) as usize % 7];
    let m = MONTH_SHORT[(ev.start_day.1.clamp(1, 12) - 1) as usize];
    format!("{wd} {} {m}", ev.start_day.2)
}

fn draw_events(ui: &mut Ui, st: &mut AppState, r: Rect, e: Entrance, live: Option<(f32, f32)>) {
    if r.w < 120.0 {
        return;
    }

    let head = Rect::new(r.x + ROW_INSET, r.y + 2.0, r.w - 2.0 * ROW_INSET, HEAD_H - 2.0);
    let warn = st.gcal.data.trouble.is_some();
    let fresh = st.gcal.connected && st.gcal.data.last.is_some() && !warn;
    let dot = Point::new(head.x + 3.0, head.y + 7.0);
    let dot_c = if warn {
        palette::ORANGE
    } else if fresh {
        st.accent
    } else {
        palette::TEXT_FAINT
    };
    if let Some((t, k)) = live.filter(|_| fresh) {
        let p = (t * 0.7).fract();
        ui.c.fill_circle(dot, 3.0 + 6.0 * p, dot_c.with_alpha(0.45 * (1.0 - p) * k));
    }
    scaled(ui, dot, e.pop(0.05), |ui| ui.c.fill_circle(dot, 3.0, dot_c));

    let heading = match st.ui.today_selected_day {
        Some(day) => day_heading(day),
        None => "GOOGLE CALENDAR".into(),
    };
    let words = Rect::new(head.x + 11.0, head.y, (head.w - 110.0).max(60.0), head.h);
    ui.c.text(&heading, words, &TextStyle::caption().weight(Weight::Bold).color(st.accent));

    // Right-aligned header actions when connected.
    if st.gcal.connected {
        let mut rx = head.right();
        let signout_w = 46.0;
        let signout_r = Rect::new(rx - signout_w, head.y - 1.0, signout_w, 16.0);
        let sr = ui.button(wid("today.gcal.disconnect"), signout_r);
        if sr.clicked {
            st.ui.today_selected_day = None;
            st.cmd(Command::GcalDisconnect);
        }
        let sc = if sr.hovered { palette::ORANGE } else { palette::TEXT_FAINT };
        ui.c.text("Sign out", signout_r, &TextStyle::caption().color(sc).right());
        rx -= signout_w + 8.0;

        let sync_w = 34.0;
        let sync_r = Rect::new(rx - sync_w, head.y - 1.0, sync_w, 16.0);
        let rr = ui.button(wid("today.gcal.refresh"), sync_r);
        if rr.clicked {
            st.cmd(Command::GcalRefresh);
        }
        let rc = if rr.hovered { st.accent } else { palette::TEXT_FAINT };
        ui.c.text("Sync", sync_r, &TextStyle::caption().color(rc).right());
        rx -= sync_w + 8.0;

        if st.ui.today_selected_day.is_some() {
            let all_w = 24.0;
            let all_r = Rect::new(rx - all_w, head.y - 1.0, all_w, 16.0);
            let ar = ui.button(wid("today.gcal.all"), all_r);
            if ar.clicked {
                st.ui.today_selected_day = None;
                st.ui.today_scroll = 0.0;
            }
            let ac = if ar.hovered { Color::white(0.95) } else { st.accent };
            ui.c.text("All", all_r, &TextStyle::caption().weight(Weight::Semibold).color(ac).right());
        }
    }

    let rule = e.draw(0.05, 0.6);
    if rule > 0.0 {
        let y = r.y + HEAD_H - 2.0;
        ui.c.fill_rect(Rect::new(head.x, y, head.w * rule, 1.0), st.accent.with_alpha(0.35));
        if rule < 1.0 {
            ui.c.fill_rect(Rect::new(head.x + head.w * rule - 18.0, y, 18.0, 1.0), st.accent.with_alpha(0.8 * (1.0 - rule)));
        }
    }

    let list = Rect::new(r.x, r.y + HEAD_H, r.w, r.h - HEAD_H);

    // Disconnected CTA.
    if !st.gcal.connected {
        draw_connect_cta(ui, st, list, e);
        return;
    }

    if let Some(line) = empty_line(st) {
        let style = TextStyle::body().color(palette::TEXT_DIM).wrap().top();
        ui.c.text(&line, Rect::new(list.x + ROW_INSET, list.y + 8.0, list.w - 2.0 * ROW_INSET, 44.0), &style);
        if st.gcal.data.last.is_none() && st.gcal.data.trouble.is_none() {
            draw_skeleton(ui, Rect::new(list.x, list.y + 34.0, list.w, list.h - 34.0), e, live);
        } else if st.gcal.data.trouble.is_some() {
            let retry_r = Rect::new(list.x + ROW_INSET, list.y + 56.0, 84.0, 26.0);
            let resp = ui.button(wid("today.gcal.retry"), retry_r);
            if resp.clicked {
                st.cmd(Command::GcalRefresh);
            }
            ui.c.fill_rrect(retry_r, 8.0, Color::white(if resp.hovered { 0.14 } else { 0.08 }));
            ui.c.text("Try again", retry_r, &TextStyle::caption().weight(Weight::Semibold).center());
        }
        return;
    }

    let Some(cal): Option<GcalCalendar> = st.gcal.data.last.as_ref().map(|(c, _)| c.clone()) else {
        return;
    };
    let today = (st.local.year, st.local.month, st.local.day);
    let shown: Vec<&CalendarEvent> = match st.ui.today_selected_day {
        Some((y, m, d)) => cal.for_day(y, m, d),
        None => cal.upcoming(st.unix, today, 30),
    };

    if shown.is_empty() {
        let msg = if let Some((_, m, d)) = st.ui.today_selected_day {
            format!("No events on {} {}.", d, MONTH_SHORT[(m.clamp(1, 12) - 1) as usize])
        } else {
            "No upcoming events in the next 30 days.".into()
        };
        ui.c.text(
            &msg,
            Rect::new(list.x + ROW_INSET, list.y + 10.0, list.w - 2.0 * ROW_INSET, 40.0),
            &TextStyle::body().color(palette::TEXT_DIM).wrap().top(),
        );
        return;
    }

    let total: f32 = shown.iter().map(|ev| event_h(ev)).sum();
    let max = (total - list.h).max(0.0);
    let notches = ui.wheel_in(list);
    st.ui.today_scroll = (st.ui.today_scroll - notches * WHEEL_STEP).clamp(0.0, max);
    let scroll = glide(ui, st, max);

    ui.c.clip(list);
    let mut y = list.y + 4.0 - scroll;
    for (i, ev) in shown.iter().enumerate() {
        let h = event_h(ev);
        let row = Rect::new(list.x, y, list.w, h - EVENT_GAP / 2.0);
        y += h;
        if row.bottom() <= list.y || row.y >= list.bottom() {
            continue;
        }
        let whole = row.y >= list.y - 0.5 && row.bottom() <= list.bottom() + 0.5;
        let id = wid_n("today.event", i as u64);
        let (hovered, pressed) = match (&ev.html_link, whole) {
            (Some(link), true) => {
                let resp = ui.button(id, row);
                if resp.clicked {
                    st.cmd(Command::OpenUrl(link.clone()));
                }
                (resp.hovered, resp.pressed)
            }
            _ => (false, false),
        };
        let hv = hover(ui, st, id, hovered);
        let n = i.min(5) as f32;
        draw_event(ui, st, row, ev, today, hv, pressed, (e.pop(0.12 + 0.06 * n), e.draw(0.2 + 0.06 * n, 0.45)));
    }
    ui.c.unclip();

    if max > 0.0 {
        let th = (list.h * list.h / total).max(18.0);
        let ty = list.y + (list.h - th) * scroll / max;
        let a = if ui.hovered(list) { 0.3 } else { 0.14 };
        rise(ui, e.pop(0.3), |ui| ui.c.fill_rrect(Rect::new(list.right() - 3.0, ty, 2.0, th), 1.0, Color::white(a)));
    }
}

fn draw_connect_cta(ui: &mut Ui, st: &mut AppState, list: Rect, e: Entrance) {
    let card = Rect::new(list.x + ROW_INSET, list.y + 10.0, (list.w - 2.0 * ROW_INSET).max(0.0), (list.h - 20.0).max(0.0));
    rise(ui, e.pop(0.14), |ui| {
        ui.c.fill_rrect(card, 12.0, Color::white(0.04));
        ui.c.stroke_rrect(card, 12.0, Color::white(0.08), 1.0);
    });

    let inner_x = card.x + 14.0;
    let inner_w = (card.w - 28.0).max(0.0);
    ui.c.text(
        "Connect Google Calendar",
        Rect::new(inner_x, card.y + 14.0, inner_w, 20.0),
        &TextStyle::body().weight(Weight::Semibold),
    );
    ui.c.text(
        "View your Gmail schedule beside the calendar.",
        Rect::new(inner_x, card.y + 36.0, inner_w, 34.0),
        &TextStyle::footnote().color(palette::TEXT_DIM).wrap().top(),
    );

    if let Some(err) = &st.gcal.error {
        ui.c.text(
            err,
            Rect::new(inner_x, card.y + 72.0, inner_w, 28.0),
            &TextStyle::caption().color(palette::ORANGE).wrap().top(),
        );
    }

    let btn_y = (card.bottom() - 40.0).max(card.y + 78.0);
    let btn = Rect::new(inner_x, btn_y, 132.0_f32.min(inner_w), 28.0);
    if st.gcal.connecting {
        ui.c.fill_rrect(btn, 9.0, st.accent.with_alpha(0.22));
        ui.c.text("Waiting for browser\u{2026}", btn, &TextStyle::caption().weight(Weight::Semibold).color(st.accent).center());
    } else {
        let resp = ui.button(wid("today.gcal.connect"), btn);
        if resp.clicked {
            st.cmd(Command::GcalConnect);
        }
        let fill = if resp.pressed {
            st.accent.with_alpha(0.8)
        } else if resp.hovered {
            st.accent.with_alpha(0.95)
        } else {
            st.accent.with_alpha(0.85)
        };
        ui.c.fill_rrect(btn, 9.0, fill);
        ui.c.text("Connect Google", btn, &TextStyle::caption().weight(Weight::Bold).color(ink_on(st.accent)).center());
    }
}

fn glide(ui: &mut Ui, st: &mut AppState, max: f32) -> f32 {
    let target = st.ui.today_scroll;
    let (shown, at) = st.ui.today_scroll_shown;
    let dt = (ui.now - at).clamp(0.0, 0.1) as f32;
    let mut now = (target + (shown - target) * (-dt * 22.0).exp()).clamp(0.0, max);
    if (now - target).abs() < 0.3 || still(st) {
        now = target;
    } else {
        ui.request_anim();
    }
    st.ui.today_scroll_shown = (now, ui.now);
    now
}

fn draw_event(
    ui: &mut Ui,
    st: &AppState,
    r: Rect,
    ev: &CalendarEvent,
    today: (i32, u8, u8),
    hover: f32,
    pressed: bool,
    (face, bar): (f32, f32),
) {
    let ongoing = ev.is_ongoing(st.unix);
    let bar_c = if ongoing { palette::GREEN } else { st.accent };
    let dip = if pressed { 0.985 } else { 1.0 };
    scaled(ui, r.center(), dip, |ui| {
        rise(ui, face, |ui| {
            ui.c.fill_rrect(r, 10.0, Color::white(0.035 + 0.075 * hover));
            if hover > 0.0 {
                ui.c.stroke_rrect(r, 10.0, bar_c.with_alpha(0.25 * hover), 1.0);
            }
        });
        if bar > 0.0 {
            let bh = (r.h - 12.0).max(4.0) * bar;
            ui.c.fill_rrect(Rect::new(r.x + 3.0, r.y + 6.0, 2.5 + hover, bh), 1.5, bar_c.with_alpha(0.6 + 0.4 * hover));
        }
    });

    let x = r.x + TEXT_INSET;
    let w = (r.w - TEXT_INSET - ROW_INSET).max(0.0);
    let link_w = if ev.html_link.is_some() { 18.0 } else { 0.0 };
    ui.c.text(&ev.summary, Rect::new(x, r.y + 2.0, (w - link_w).max(0.0), TITLE_H), &TextStyle::body().weight(Weight::Semibold));

    if hover > 0.0 && ev.html_link.is_some() {
        let a = Rect::new(r.right() - ROW_INSET - 12.0 + 3.0 * (1.0 - hover), r.y + 4.0, 12.0, 12.0);
        ui.c.icon(Icon::Open, a, bar_c.with_alpha(hover));
    }

    let time_s = ev.time_label(st.settings.use_24h);
    let meta = if ongoing {
        format!("Now · {time_s}")
    } else if st.ui.today_selected_day.is_some() {
        time_s
    } else {
        format!("{} · {time_s}", short_date_prefix(ev, today))
    };
    let meta_c = if ongoing { palette::GREEN } else { palette::TEXT_FAINT };
    ui.c.text(&meta, Rect::new(x, r.y + 2.0 + TITLE_H, w, META_H), &TextStyle::caption().color(meta_c));

    if let Some(loc) = &ev.location {
        ui.c.text(loc, Rect::new(x, r.y + 2.0 + TITLE_H + META_H, w, LOC_H), &TextStyle::footnote().color(palette::TEXT_DIM));
    }
}

fn draw_skeleton(ui: &mut Ui, r: Rect, e: Entrance, live: Option<(f32, f32)>) {
    let w = (r.w - TEXT_INSET - ROW_INSET).max(0.0);
    for i in 0..3 {
        let y = r.y + i as f32 * 42.0;
        if y + 34.0 > r.bottom() {
            break;
        }
        rise(ui, e.pop(0.15 + 0.07 * i as f32), |ui| {
            ui.c.fill_rrect(Rect::new(r.x, y, r.w, 36.0), 10.0, Color::white(0.03));
            ui.c.fill_rrect(Rect::new(r.x + TEXT_INSET, y + 8.0, w * [0.82, 0.7, 0.76][i], 9.0), 4.5, Color::white(0.07));
            ui.c.fill_rrect(Rect::new(r.x + TEXT_INSET, y + 22.0, w * 0.36, 6.0), 3.0, Color::white(0.05));
        });
    }
    if let Some((t, k)) = live {
        let x = r.x - 40.0 + (r.w + 80.0) * (t * 0.6).fract();
        ui.c.clip(Rect::new(r.x + 10.0, r.y, (r.w - 20.0).max(0.0), r.h));
        ui.c.fill_rect(Rect::new(x - 20.0, r.y, 40.0, 3.0 * 42.0 - 6.0), Color::white(0.04 * k));
        ui.c.unclip();
    }
}

fn valid_date(t: &LocalDateTime) -> bool {
    (1..=12).contains(&t.month) && t.day >= 1
}

fn ink_on(fill: Color) -> Color {
    if fill.luminance() > 0.6 {
        palette::ON_ACCENT_DARK
    } else {
        palette::ON_ACCENT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_core::settings::Settings;
    use halo_core::store::Store;

    fn state() -> AppState {
        AppState::new(Settings::default(), Store::default())
    }

    #[test]
    fn gcal_column_states_report_cleanly() {
        let mut st = state();
        st.unix = 1_794_564_000;
        st.gcal.connected = false;
        assert_eq!(empty_line(&st), None);

        st.gcal.connected = true;
        assert_eq!(empty_line(&st).as_deref(), Some("Loading Google Calendar…"));

        let (first, last) = (halo_core::gcal::RETRY_FIRST_S, halo_core::gcal::RETRY_LAST_S);
        st.gcal.data.came(Err(Failure::Offline), st.unix, first, last);
        assert!(empty_line(&st).unwrap().starts_with("No internet"));

        st.gcal.data.came(Ok(GcalCalendar { account: "user@gmail.com".into(), events: vec![] }), st.unix, first, last);
        assert_eq!(empty_line(&st), None);
    }
}
