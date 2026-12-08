//! Notifications page, the bell tab while Notifications is on (Windows'
//! Store copy, on by default): other apps' notifications on the island
//! (`halo_core::notifications`, read by `services::notifications`).
//!
//! First a bell and what Windows allows, with Allow while Windows hasn't
//! been asked and Windows settings once it said no there. Under a line, two
//! columns: the apps that have sent a notification since it came on,
//! each with a switch (WhatsApp, Telegram and Phone Link start on), and what
//! the island shows of a message: who it's from, and the message itself
//! (either off, it waits for Show). A change saves at once
//! (`Command::SaveSettings`). The page keeps no notifications: they come and
//! go on the closed island.
//!
//! As the page opens (`pages::entrance`) the bell pops and rings once (a
//! short swing), its buttons pop, the rule draws out from the left and the
//! rows rise in, one after another down each column.

use super::entrance::{rise, scaled, Entrance};
use super::PageKind;
use crate::commands::{Command, NotifyCmd};
use crate::gfx::{TextStyle, Weight};
use crate::icons::Icon;
use crate::pages::settings::switch_row;
use crate::state::{AppState, InlineAction, Notice, NoticeAction, NotifyAccess};
use halo_core::notifications::{self, NotificationSettings, Seen};
use crate::ui::{wid, wid_n, PillStyle, Ui, PILL_GAP, PILL_SMALL};
use halo_core::geom::{palette, Color, Point, Rect};

const HEAD_H: f32 = 44.0;
/// The bell's disc, and the text column right of it.
const DISC: f32 = 36.0;
const TEXT_X: f32 = 48.0;
const RULE_Y: f32 = 54.0;
const LABELS_Y: f32 = 62.0;
const ROWS_Y: f32 = 80.0;
const ROW_H: f32 = 28.0;
const COL_GAP: f32 = 24.0;
/// The apps listed at most: with the rows above, the page stays shorter than
/// the System page (256), so the window keeps its size.
pub const MAX_ROWS: usize = 6;
/// Rows the right column takes (all apps, who it's from, the message, mute in
/// fullscreen), and the note that stands in for an empty list.
const MIN_ROWS: usize = 4;

/// The island's notice for one notification (None: it has no words): who
/// it's from and the message, or Show for what the person keeps hidden, as
/// in a Money in notice; Open, or a click on it, opens the app when Windows
/// gave a real AppUserModelID.
pub fn message_notice(seen: &Seen, choices: &NotificationSettings, accent: Color, now: f64) -> Option<Notice> {
    let said = notifications::compose(seen, choices.who, choices.text)?;
    let can_open = !seen.app_id.is_empty() && !seen.app_id.starts_with("toast:");
    let inline = if said.reveal.is_some() {
        Some(InlineAction::ShowAmount)
    } else if can_open {
        Some(InlineAction::Open)
    } else {
        None
    };
    Some(Notice {
        icon: Icon::Message,
        color: notifications::color(&seen.app_id, &seen.app).unwrap_or(accent),
        title: said.title,
        title_dim: said.title_dim,
        subtitle: said.subtitle,
        until: now + notifications::NOTICE_S,
        action: can_open.then(|| NoticeAction::OpenApp(seen.app_id.clone())),
        inline,
        reveal: said.reveal,
    })
}

pub fn height(st: &AppState) -> f32 {
    ROWS_Y + st.settings.notifications.apps.len().clamp(MIN_ROWS, MAX_ROWS) as f32 * ROW_H
}

/// A button beside the line: its label, what it asks for, and whether it
/// is the one to press (the accent's colour).
type Button = (&'static str, NotifyCmd, bool);

const SETTINGS: Button = ("Windows settings", NotifyCmd::OpenWindowsSettings, false);

/// What the line under the title says, and the buttons beside it (right to left).
fn access_look(access: NotifyAccess) -> (&'static str, Vec<Button>) {
    match access {
        NotifyAccess::Unknown => ("Checking with Windows\u{2026}", vec![]),
        NotifyAccess::NoPackage => ("Windows lets only the Microsoft Store copy read notifications.", vec![]),
        NotifyAccess::Ask => ("Windows asks you once before the island can read notifications.", vec![("Allow", NotifyCmd::Ask, true)]),
        NotifyAccess::Asking => ("Answer Windows' question to go on.", vec![]),
        NotifyAccess::Unanswered => ("Windows got no answer. Ask again, or turn it on in Windows' settings.", vec![("Ask again", NotifyCmd::Ask, true), SETTINGS]),
        NotifyAccess::Denied => ("Turned off for Halo Island in Windows' settings.", vec![SETTINGS]),
        NotifyAccess::Allowed => ("On. New ones from the apps you pick show on the island.", vec![]),
        NotifyAccess::Failed => ("Windows didn't let the island listen. Switch it off and on in Settings.", vec![]),
    }
}

pub fn draw(ui: &mut Ui, st: &mut AppState, area: Rect) {
    let accent = st.accent;
    let head = Rect::new(area.x, area.y, area.w, HEAD_H);
    let cy = head.center().y;
    let c = Point::new(head.x + DISC / 2.0, cy);
    // The bell pops in as the page opens (`pages::entrance`), then rings:
    // a swing either side that dies away by the entrance's end.
    let e = Entrance::of(ui, st, PageKind::Notifications);
    let k = e.pop(0.0);
    let ring = e.draw(0.25, 0.7);
    let swing = if ring < 1.0 { 3.0 * (ring * std::f32::consts::TAU * 2.0).sin() * (1.0 - ring) } else { 0.0 };
    scaled(ui, c, k, |ui| {
        ui.c.fill_circle(c, DISC / 2.0, accent.with_alpha(0.22));
        ui.c.icon(Icon::Bell, Rect::from_center(Point::new(c.x + swing, c.y), 20.0, 20.0), accent);
    });
    let (line, buttons) = access_look(st.notify_access);
    let mut right = head.right();
    if st.notify_access == NotifyAccess::Allowed {
        let label = "Test popup";
        let w = ui.pill_width(label, false, true);
        let b = Rect::new(right - w, cy - PILL_SMALL / 2.0, w, PILL_SMALL);
        if scaled(ui, b.center(), e.pop(0.08), |ui| ui.pill(wid("notify.test"), b, label, None, PillStyle::Utility)).clicked {
            let sample = Seen {
                app_id: "toast:halo-test".into(),
                app: "Halo Island".into(),
                lines: vec!["Test notification".into(), "Notifications are working on the island.".into()],
            };
            if let Some(n) = message_notice(&sample, &st.settings.notifications, accent, st.now) {
                st.show_or_hold(n, false);
            }
        }
        right = b.x - PILL_GAP;
    }
    for (i, (label, cmd, primary)) in buttons.into_iter().enumerate() {
        let w = ui.pill_width(label, false, true);
        let b = Rect::new(right - w, cy - PILL_SMALL / 2.0, w, PILL_SMALL);
        let style = if primary { PillStyle::Primary(accent) } else { PillStyle::Utility };
        if scaled(ui, b.center(), e.pop(0.08 + 0.05 * i as f32), |ui| ui.pill(wid_n("notify.access", i as u64), b, label, None, style)).clicked {
            if cmd == NotifyCmd::Ask {
                st.notify_access = NotifyAccess::Asking;
            }
            st.cmd(Command::Notify(cmd));
        }
        right = b.x - PILL_GAP;
    }
    let right = if right < head.right() { right - 16.0 + PILL_GAP } else { right };
    let x = head.x + TEXT_X;
    let w = (right - x).max(0.0);
    ui.c.text("Notifications", Rect::new(x, cy - 19.0, w, 20.0), &TextStyle::headline());
    let line_color = if st.notify_access == NotifyAccess::Failed { palette::ORANGE } else { palette::TEXT_DIM };
    ui.c.text(line, Rect::new(x, cy + 1.0, w, 17.0), &TextStyle::footnote().color(line_color));

    let px = 1.0 / ui.c.scale().max(0.5);
    ui.c.fill_rect(Rect::new(area.x, area.y + RULE_Y, area.w * e.draw(0.1, 0.6), px), Color::white(0.10));
    let col_w = ((area.w - COL_GAP) / 2.0).max(0.0);
    let cols = [area.x, area.x + col_w + COL_GAP];
    let label_st = TextStyle::caption().weight(Weight::Semibold).color(palette::TEXT_FAINT);
    ui.c.text("APPS", Rect::new(cols[0], area.y + LABELS_Y, col_w, 14.0), &label_st);
    ui.c.text("THE ISLAND SHOWS", Rect::new(cols[1], area.y + LABELS_Y, col_w, 14.0), &label_st);

    // Active apps first (stable), then muted ones, up to MAX_ROWS.
    let row = |i: usize, col: usize| Rect::new(cols[col], area.y + ROWS_Y + i as f32 * ROW_H, col_w, ROW_H);
    let mut apps: Vec<(String, String, bool)> =
        st.settings.notifications.apps.iter().map(|a| (a.id.clone(), a.name.clone(), a.on)).collect();
    apps.sort_by_key(|(_, _, on)| !*on);
    apps.truncate(MAX_ROWS);
    if apps.is_empty() {
        let note = if st.settings.notifications.all_apps {
            "Apps show up here after their first notification. Every app starts on."
        } else {
            "Apps show up here after their first notification. WhatsApp, Telegram and Phone Link start on."
        };
        let r = Rect::new(cols[0], area.y + ROWS_Y + 4.0, col_w, MIN_ROWS as f32 * ROW_H - 4.0);
        ui.c.text(note, r, &TextStyle::footnote().color(palette::TEXT_DIM).wrap().top());
    }
    for (i, (id, name, on)) in apps.iter().enumerate() {
        let k = e.pop(0.15 + 0.05 * i as f32);
        let r = row(i, 0);
        let badge_r = 9.0;
        let badge_c = Point::new(r.x + badge_r, r.center().y);
        let badge_col = if *on { notifications::color(id, name).unwrap_or(accent) } else { palette::TEXT_DIM };
        let initial = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_uppercase().to_string();
        let label = if *on { name.clone() } else { format!("{name} · Muted") };
        let rest = Rect::new(r.x + 24.0, r.y, (r.w - 24.0).max(0.0), r.h);
        if rise(ui, k, |ui| {
            ui.c.fill_circle(badge_c, badge_r, badge_col.with_alpha(if *on { 0.22 } else { 0.10 }));
            ui.c.text(
                &initial,
                Rect::from_center(badge_c, badge_r * 2.0, badge_r * 2.0),
                &TextStyle::caption().weight(Weight::Semibold).color(badge_col).center(),
            );
            switch_row(ui, wid_n("notify.app", i as u64), rest, &label, Some(*on), accent)
        }) {
            st.settings.notifications.set(id, !on);
            st.cmd(Command::SaveSettings);
        }
    }

    // What a notice shows at once.
    let n = &st.settings.notifications;
    let (all_apps, who, text, mute_fullscreen) = (n.all_apps, n.who, n.text, n.mute_fullscreen);
    if rise(ui, e.pop(0.16), |ui| switch_row(ui, wid("notify.all_apps"), row(0, 1), "All apps", Some(all_apps), accent)) {
        st.settings.notifications.all_apps = !all_apps;
        st.cmd(Command::SaveSettings);
    }
    if rise(ui, e.pop(0.21), |ui| switch_row(ui, wid("notify.who"), row(1, 1), "Who it's from", Some(who), accent)) {
        st.settings.notifications.who = !who;
        st.cmd(Command::SaveSettings);
    }
    if rise(ui, e.pop(0.26), |ui| switch_row(ui, wid("notify.text"), row(2, 1), "Message text", Some(text), accent)) {
        st.settings.notifications.text = !text;
        st.cmd(Command::SaveSettings);
    }
    if rise(ui, e.pop(0.31), |ui| switch_row(ui, wid("notify.mute_fullscreen"), row(3, 1), "Mute in fullscreen", Some(mute_fullscreen), accent)) {
        st.settings.notifications.mute_fullscreen = !mute_fullscreen;
        st.cmd(Command::SaveSettings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_grows_with_its_apps_up_to_six_rows() {
        let mut st = AppState::new(Default::default(), Default::default());
        let empty = height(&st);
        assert_eq!(empty, ROWS_Y + MIN_ROWS as f32 * ROW_H, "room for the note and the two switches");
        for i in 0..10 {
            st.settings.notifications.remember(&format!("App.{i}"), &format!("App {i}"));
        }
        assert_eq!(height(&st), ROWS_Y + MAX_ROWS as f32 * ROW_H);
        assert!(height(&st) <= 256.0, "shorter than the System page");
    }

    #[test]
    fn allow_shows_only_while_windows_can_be_asked() {
        let asks = |a| access_look(a).1.into_iter().map(|b| b.1).collect::<Vec<_>>();
        assert_eq!(asks(NotifyAccess::Ask), [NotifyCmd::Ask]);
        assert_eq!(asks(NotifyAccess::Unanswered), [NotifyCmd::Ask, NotifyCmd::OpenWindowsSettings]);
        assert_eq!(asks(NotifyAccess::Denied), [NotifyCmd::OpenWindowsSettings]);
        for a in [NotifyAccess::Unknown, NotifyAccess::NoPackage, NotifyAccess::Asking, NotifyAccess::Allowed, NotifyAccess::Failed] {
            assert!(asks(a).is_empty(), "{a:?}");
        }
    }
}
