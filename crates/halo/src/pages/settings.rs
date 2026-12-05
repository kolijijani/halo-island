//! Settings page, behind the gear on the right of the header: the everyday
//! settings. Its last row, Advanced settings, opens the Settings window
//! (`settings_window`) with every setting, and the island closes as the
//! window opens, so the two never overlap. The window draws this page's
//! switch, picker and Check now.
//!
//! The app's name comes first, beside its icon. Under a line, what the tray
//! menu also changes: the theme and
//! the idle look as pickers, four switches, and Hide or Stay on top in
//! full-screen apps; this copy's version; and which of the island's own pages
//! (Music, Today, Shelf, Tasks, Focus) have a tab.
//! A change saves at once and applies the way the tray's does
//! (`Command::SaveSettings`). New versions are always looked for; beside
//! the version, Check now reads the update file at once and says what it
//! found in its place. While a later version is out, Update to it takes
//! Check now's place: that opens the Update sheet, which takes the rows'
//! place (as the island's notice and the menu's "Update to" line do) until
//! the island closes or Settings does.

use super::entrance::{scaled, Entrance};
use super::PageKind;
use crate::activities::{text_with_dim, text_with_dim_width};
use crate::commands::Command;
use crate::gfx::{TextStyle, Weight};
use crate::icons::Icon;
use crate::pill::status;
use crate::state::{AppState, Said};
use crate::ui::{wid, wid_n, PillStyle, Ui, PILL_SMALL};
use crate::version::VERSION;
use halo_core::geom::{palette, Color, Point, Rect};
use halo_core::phonedrop::fmt_bytes;
use halo_core::settings::{IdleStyle, NotchTheme, NotchType};
use halo_core::update::Release;

/// Account row, a line, the pickers under their labels (or a row each on a
/// narrow island), then the switches and choices (three rows), the tabs,
/// and under a line Advanced settings. Shorter than the System page (256),
/// so the window keeps its size: a new version's Update goes in the
/// version's row, not a row of its own.
const TABS_Y: f32 = SWITCHES_Y + ROWS as f32 * ROW_H;
const ADVANCED_Y: f32 = TABS_Y + ROW_H;
const HEIGHT: f32 = ADVANCED_Y + ROW_H;
const ACCOUNT_H: f32 = 44.0;
/// The Halo app's icon, and the text column right of it.
const ICON: f32 = 36.0;
const TEXT_X: f32 = 48.0;
const RULE_Y: f32 = 54.0;
const LABELS_Y: f32 = 62.0;
const PICKERS_Y: f32 = 80.0;
const SWITCHES_Y: f32 = 114.0;
const ROW_H: f32 = 28.0;
const COL_GAP: f32 = 24.0;
/// A row's hover wash reaches this far past its text and switch.
const ROW_BLEED: f32 = 8.0;
/// Pickers: the selection's inset in the track, and each choice's padding.
/// Side by side, the theme and idle look pickers may close their choices up
/// to SEG_PAD_MIN to fit their columns (the five themes, and the Pill
/// theme's five idle looks, at the default width).
const SEG_INSET: f32 = 2.0;
const SEG_PAD: f32 = 11.0;
const SEG_PAD_MIN: f32 = 7.5;
/// Where they still don't fit (a narrow island), each takes a row, its
/// label on the left, in the room the labels-above layout uses, so the page
/// keeps its height.
const STACK_Y: [f32; 2] = [58.0, 86.0];
const STACK_GAP: f32 = 16.0;
/// The full-screen choice's picker, inside its row.
const ROW_PICKER_H: f32 = 24.0;
const SWITCH_W: f32 = 30.0;
/// Check now (or its answer): the room around its words.
const CHECK_PAD: f32 = 5.0;
/// Its hover wash, inside the row's.
const CHECK_H: f32 = 22.0;
/// Advanced settings' icon: it opens a window of its own.
const ADVANCED_ICON: f32 = 15.0;
const SWITCH_H: f32 = 18.0;
const KNOB_INSET: f32 = 2.0;
/// The tabs row's chips, like the Record page's inputs.
const CHIP_H: f32 = 24.0;
const CHIP_PAD: f32 = 8.0;
const CHIP_ICON: f32 = 14.0;
const CHIP_ICON_GAP: f32 = 5.0;
const CHIP_GAP: f32 = 6.0;

const NOTCH_TYPES: [(NotchType, &str); 2] = [(NotchType::Notch, "Notch"), (NotchType::Pill, "Pill")];
const THEMES: [(NotchTheme, &str); 4] = [(NotchTheme::Classic, "Classic"), (NotchTheme::Halo, "Halo"), (NotchTheme::Glass, "Glass"), (NotchTheme::Diorama, "Diorama")];

/// An idle look's name in the picker, matching what the chosen theme actually draws.
fn idle_name(ty: NotchType, theme: NotchTheme, s: IdleStyle) -> &'static str {
    match s {
        IdleStyle::Clock => "Clock",
        IdleStyle::Eyes if crate::face::on(theme) => "Halo",
        IdleStyle::Eyes => "Lumina",
        IdleStyle::Minimal if ty == NotchType::Pill && theme == NotchTheme::Diorama => "Minimal",
        IdleStyle::Minimal => "Neko",
        IdleStyle::Hidden => "Hidden",
        IdleStyle::Status => "Status",
    }
}

/// The idle looks `(ty, theme)` offers, as the picker names them.
fn idle_names(ty: NotchType, theme: NotchTheme) -> Vec<&'static str> {
    status::looks(ty, theme).iter().map(|s| idle_name(ty, theme, *s)).collect()
}

/// The switches, as the tray menu names them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Switch {
    Lyrics,
    Pronunciation,
    Sounds,
    Autostart,
}

/// What a row of the two columns holds: a switch, the full-screen choice
/// (the tray menu's "In full-screen apps" submenu), or this copy's version
/// with Check now.
#[derive(Clone, Copy)]
enum Row {
    Switch(Switch, &'static str),
    Fullscreen,
    Version,
}

const LEFT: &[Row] = &[
    Row::Switch(Switch::Lyrics, "Synced lyrics"),
    Row::Switch(Switch::Pronunciation, "Lyrics pronunciation"),
    Row::Switch(Switch::Sounds, "Sounds"),
];
// The version took the row of the new versions' switch (Clipboard history's
// before it), so the columns stay even.
const RIGHT: &[Row] = &[Row::Version, Row::Fullscreen, Row::Switch(Switch::Autostart, "Start with Windows")];
const COLUMNS: [&[Row]; 2] = [LEFT, RIGHT];
/// Rows in the taller column.
const ROWS: usize = if LEFT.len() > RIGHT.len() { LEFT.len() } else { RIGHT.len() };

/// The full-screen choices as the tray menu names them, and the
/// `hide_in_fullscreen` each one sets.
const FULLSCREEN: [(bool, &str); 2] = [(true, "Hide"), (false, "Stay on top")];

/// Advanced settings, the last row (the self-test presses it).
pub const ADVANCED_ID: &str = "settings.advanced";

pub fn height(st: &AppState) -> f32 {
    match about_sheet(st) {
        Some(Sheet::Update) => SHEET_H,
        Some(_) => ABOUT_H,
        None => HEIGHT,
    }
}

/// The sheet showing on the Settings page now: the Update sheet's own flag,
/// else the About sheet ("What's new", About Halo Island) while it is up.
fn about_sheet(st: &AppState) -> Option<Sheet> {
    if st.update.sheet {
        return Some(Sheet::Update);
    }
    st.ui.about_sheet.clone().or(None)
}

pub fn draw(ui: &mut Ui, st: &mut AppState, area: Rect) {
    match about_sheet(st) {
        Some(Sheet::Update) => {
            if let Some(rel) = st.update.offer.clone() {
                draw_sheet(ui, st, area, &rel);
            }
            return;
        }
        Some(Sheet::WhatsNew) => {
            draw_about_sheet(ui, st, area, "What's New", whats_new().to_string());
            return;
        }
        Some(Sheet::About) => {
            draw_about_sheet(ui, st, area, "About Halo Island", about_body());
            return;
        }
        None => {}
    }
    // As the page opens (`pages::entrance`) the mascot pops, the line draws
    // out from the left, the pickers' lifts and the switches pop column by
    // column, then the tabs' chips; the words show where they are at once.
    let e = Entrance::of(ui, st, PageKind::Settings);
    draw_head(ui, Rect::new(area.x, area.y, area.w, ACCOUNT_H), e.pop(0.0));
    rule(ui, Rect::new(area.x, area.y + RULE_Y, area.w, 0.0), e.draw(0.06, 0.6));

    let col_w = ((area.w - COL_GAP) / 2.0).max(0.0);
    let cols = [area.x, area.x + col_w + COL_GAP];
    let label_st = TextStyle::caption().weight(Weight::Semibold).color(palette::TEXT_FAINT);

    // Pickers: Type, Theme, Idle look.
    let type_names: Vec<&str> = NOTCH_TYPES.iter().map(|t| t.1).collect();
    let type_sel = NOTCH_TYPES.iter().position(|t| t.0 == st.settings.notch_type).unwrap_or(0);
    let theme_names: Vec<&str> = THEMES.iter().map(|t| t.1).collect();
    let theme_sel = THEMES.iter().position(|t| t.0 == st.settings.notch_theme).unwrap_or(0);
    let looks = status::looks(st.settings.notch_type, st.settings.notch_theme);
    let look_names = idle_names(st.settings.notch_type, st.settings.notch_theme);
    let look_sel = looks.iter().position(|s| *s == status::shown(st.settings.notch_type, st.settings.notch_theme, st.settings.idle_style)).unwrap_or(0);

    let min_w = |ui: &mut Ui, names: &[&str]| 2.0 * SEG_INSET + names.iter().map(|n| choice_width(ui, n, SEG_PAD_MIN)).sum::<f32>();
    let type_w = min_w(ui, &type_names);
    let theme_w = min_w(ui, &theme_names);
    let look_w = min_w(ui, &look_names);
    let gap = 12.0;
    let side_by_side = type_w + theme_w + look_w + 2.0 * gap <= area.w;
    let (type_pick, theme_pick, look_pick) = if side_by_side {
        let extra = ((area.w - (type_w + theme_w + look_w + 2.0 * gap)) / 3.0).max(0.0);
        let x0 = area.x;
        let x1 = x0 + type_w + extra + gap;
        let x2 = x1 + theme_w + extra + gap;
        ui.c.text("TYPE", Rect::new(x0, area.y + LABELS_Y, type_w + extra, 14.0), &label_st);
        ui.c.text("THEME", Rect::new(x1, area.y + LABELS_Y, theme_w + extra, 14.0), &label_st);
        ui.c.text("IDLE LOOK", Rect::new(x2, area.y + LABELS_Y, look_w + extra, 14.0), &label_st);
        let y = area.y + PICKERS_Y;
        let p0 = pad_to_fit(ui, &type_names, type_w + extra);
        let p1 = pad_to_fit(ui, &theme_names, theme_w + extra);
        let p2 = pad_to_fit(ui, &look_names, look_w + extra);
        (
            picker_padded(ui, "settings.type", x0, y, PILL_SMALL, &type_names, type_sel, p0, e.pop(0.08)),
            picker_padded(ui, "settings.theme", x1, y, PILL_SMALL, &theme_names, theme_sel, p1, e.pop(0.11)),
            picker_padded(ui, "settings.idle", x2, y, PILL_SMALL, &look_names, look_sel, p2, e.pop(0.14)),
        )
    } else {
        let labels = ["STYLE", "IDLE LOOK"];
        let label_w = labels.iter().map(|l| ui.c.measure(l, &label_st, 300.0).0.ceil()).fold(0.0f32, f32::max);
        let x = area.x + label_w + STACK_GAP;
        let row0 = Rect::new(area.x, area.y + STACK_Y[0], area.w, ROW_H);
        ui.c.text(labels[0], Rect::new(row0.x, row0.y, label_w + 2.0, row0.h), &label_st);
        let tw = min_w(ui, &type_names);
        let tp = picker_padded(ui, "settings.type", x, row0.center().y - ROW_PICKER_H / 2.0, ROW_PICKER_H, &type_names, type_sel, SEG_PAD_MIN, e.pop(0.08));
        let tx = x + tw + 8.0;
        let th_pad = pad_to_fit(ui, &theme_names, (row0.right() - tx).max(0.0)).max(0.0);
        let thp = picker_padded(ui, "settings.theme", tx, row0.center().y - ROW_PICKER_H / 2.0, ROW_PICKER_H, &theme_names, theme_sel, th_pad, e.pop(0.11));
        let row1 = Rect::new(area.x, area.y + STACK_Y[1], area.w, ROW_H);
        ui.c.text(labels[1], Rect::new(row1.x, row1.y, label_w + 2.0, row1.h), &label_st);
        let lp_pad = pad_to_fit(ui, &look_names, (row1.right() - x).max(0.0)).max(0.0);
        let lp = picker_padded(ui, "settings.idle", x, row1.center().y - ROW_PICKER_H / 2.0, ROW_PICKER_H, &look_names, look_sel, lp_pad, e.pop(0.14));
        (tp, thp, lp)
    };
    if let Some(i) = type_pick {
        let ty = NOTCH_TYPES[i].0;
        if !ty.free() && !st.settings.pro {
            st.notify(Icon::Lock, palette::YELLOW, "That notch type is Halo Pro", "Activate Halo Pro in Settings to use the floating Pill", 5.0, None);
        } else {
            st.settings.notch_type = ty;
            st.cmd(Command::SaveSettings);
        }
    }
    if let Some(i) = theme_pick {
        let t = THEMES[i].0;
        if !t.free() && !st.settings.pro {
            st.notify(Icon::Lock, palette::YELLOW, "That theme is Halo Pro", "Activate Halo Pro in Settings to use Glass and Diorama", 5.0, None);
        } else {
            st.settings.notch_theme = t;
            st.cmd(Command::SaveSettings);
        }
    }
    if let Some(i) = look_pick {
        st.settings.idle_style = looks[i];
        if matches!(looks[i], IdleStyle::Eyes | IdleStyle::Minimal) {
            st.mascot.greet(st.now);
        }
        st.cmd(Command::SaveSettings);
    }

    // Switches and the two choices, in two columns.
    let accent = st.accent;
    let card = super::card::pill_card(st, area);
    for (c, column) in COLUMNS.iter().enumerate() {
        for (r, &kind) in column.iter().enumerate() {
            let row = Rect::new(cols[c], area.y + SWITCHES_Y + r as f32 * ROW_H, col_w, ROW_H);
            match kind {
                Row::Switch(sw, label) => {
                    // A Mac starts apps at login, as its menu bar says.
                    let label = if cfg!(target_os = "macos") && sw == Switch::Autostart { "Start at login" } else { label };
                    let on = switch_on(st, sw);
                    let id = wid_n("settings.switch", (c * ROWS + r) as u64);
                    let pop = e.pop(0.18 + 0.05 * r as f32 + 0.03 * c as f32);
                    if switch_row_on(ui, id, row, label, on, accent, card, pop) {
                        flip(st, sw, on);
                    }
                }
                Row::Version => {
                    // Check now at its right end; while a later version is
                    // out, Update to it there instead (the Update sheet).
                    let update = st.update.offer.as_ref().map(|rel| update_label(ui, row, &rel.version));
                    let slot = match &update {
                        Some(text) => {
                            let w = ui.pill_width(text, false, true);
                            Some(Rect::new(row.right() - w, row.center().y - ROW_PICKER_H / 2.0, w, ROW_PICKER_H))
                        }
                        None => check_slot(ui, st, row),
                    };
                    let right = slot.map_or(row.right(), |b| b.x - 10.0);
                    text_with_dim(ui, "Version", VERSION, Rect::new(row.x, row.y, (right - row.x).max(0.0), row.h), TextStyle::body());
                    match (update, slot) {
                        (Some(text), Some(b)) => {
                            if ui.pill(wid("settings.update"), b, &text, None, PillStyle::Primary(accent)).clicked {
                                st.update.sheet = true;
                            }
                        }
                        (None, Some(b)) => draw_check(ui, st, b),
                        _ => {}
                    }
                }
                Row::Fullscreen => {
                    let sel = FULLSCREEN.iter().position(|f| f.0 == st.settings.hide_in_fullscreen).unwrap_or(0);
                    if let Some(i) = choice_row(ui, row, "In full-screen apps", "settings.fullscreen", &FULLSCREEN.map(|f| f.1), sel) {
                        st.settings.hide_in_fullscreen = FULLSCREEN[i].0;
                        st.cmd(Command::SaveSettings);
                    }
                }
            }
        }
    }
    draw_tabs(ui, st, Rect::new(area.x, area.y + TABS_Y, area.w, ROW_H), e);
    draw_advanced(ui, st, Rect::new(area.x, area.y + ADVANCED_Y, area.w, ROW_H), card, e);
}

/// A hairline across `r` (from its left edge, `k` of the way: the
/// entrance draws it out).
fn rule(ui: &mut Ui, r: Rect, k: f32) {
    let px = 1.0 / ui.c.scale().max(0.5);
    if k > 0.0 {
        ui.c.fill_rect(Rect::new(r.x, r.y, r.w * k.min(1.0), px), Color::white(0.10));
    }
}

/// The last row, under a line: Advanced settings, the window with every
/// setting (`Command::OpenSettings`; the island closes as it opens). The
/// whole row is the button, as a switch's row is.
fn draw_advanced(ui: &mut Ui, st: &mut AppState, r: Rect, card: Option<(Rect, f32)>, e: Entrance) {
    rule(ui, r, e.draw(0.3, 0.5));
    let hit = Rect::new(r.x - ROW_BLEED, r.y, r.w + 2.0 * ROW_BLEED, r.h);
    let resp = ui.button(wid(ADVANCED_ID), hit);
    let lit = resp.hovered || resp.pressed;
    row_wash(ui, wid(ADVANCED_ID), card, hit.inset(0.0, 1.0), 8.0, resp.hovered, resp.pressed);
    // Its icon says it opens a window: it leans out a little under the pointer.
    let lean = super::entrance::glide_k(ui, wid_n(ADVANCED_ID, 1), if lit { 2.0 } else { 0.0 });
    let icon = Rect::new(r.right() - ADVANCED_ICON + lean, r.center().y - ADVANCED_ICON / 2.0 - lean, ADVANCED_ICON, ADVANCED_ICON);
    scaled(ui, icon.center(), e.pop(0.36), |ui| ui.c.icon(Icon::Open, icon, if lit { palette::TEXT } else { palette::TEXT_DIM }));
    ui.c.text("Advanced settings", Rect::new(r.x, r.y, (icon.x - 10.0 - r.x).max(0.0), r.h), &TextStyle::body());
    if resp.clicked {
        st.cmd(Command::OpenSettings);
    }
}

/// "Tabs", then a chip for each of the island's own pages: on, its icon and
/// name; off (no tab in the row), the icon struck through and dim, as the
/// Record page marks an input that's off. A click flips it. Icons only
/// where the names don't fit. Notifications' chip shows only where the copy
/// can read them, and switches the whole of it off, not just its tab.
/// As the page opens the chips pop, left to right (`e`).
fn draw_tabs(ui: &mut Ui, st: &mut AppState, r: Rect, e: Entrance) {
    let body = TextStyle::body();
    let label_w = ui.c.measure("Tabs", &body, 200.0).0.ceil();
    ui.c.text("Tabs", Rect::new(r.x, r.y, label_w + 1.0, r.h), &body);
    let chip_st = TextStyle::footnote().weight(Weight::Semibold);
    let pages = super::hideable_tabs(st);
    let gaps = CHIP_GAP * (pages.len() - 1) as f32;
    let full: Vec<f32> =
        pages.iter().map(|p| (CHIP_PAD + CHIP_ICON + CHIP_ICON_GAP + ui.c.measure(p.title(), &chip_st, 200.0).0 + CHIP_PAD).ceil()).collect();
    let names = full.iter().sum::<f32>() + gaps <= r.w - label_w - 12.0;
    let widths: Vec<f32> = if names { full } else { vec![CHIP_H + 8.0; pages.len()] };
    let mut x = r.right() - widths.iter().sum::<f32>() - gaps;
    let y = r.center().y - CHIP_H / 2.0;
    let mut flip = None;
    for (i, (&p, w)) in pages.iter().zip(widths).enumerate() {
        let c = Rect::new(x, y, w, CHIP_H);
        x += w + CHIP_GAP;
        let on = !st.tab_hidden(p);
        let resp = ui.button(wid_n("settings.tab", i as u64), c);
        if resp.clicked {
            flip = Some(p);
        }
        // The fill eases between off, on and hovered; the strike draws across as a tab goes.
        let to = match (on, resp.pressed, resp.hovered) {
            (_, true, _) => 0.22,
            (true, _, true) => 0.20,
            (true, _, false) => 0.16,
            (false, _, true) => 0.12,
            (false, _, false) => palette::SURFACE.a,
        };
        let fill = super::entrance::glide_k(ui, wid_n("settings.tab.fill", i as u64), to);
        scaled(ui, c.center(), e.pop(0.26 + 0.035 * i as f32), |ui| ui.c.fill_rrect(c, CHIP_H / 2.0, Color::white(fill)));
        let color = if on { palette::TEXT } else { palette::TEXT_DIM };
        let ix = if names { c.x + CHIP_PAD } else { c.center().x - CHIP_ICON / 2.0 };
        let ir = Rect::new(ix, c.center().y - CHIP_ICON / 2.0, CHIP_ICON, CHIP_ICON);
        ui.c.icon(p.icon(), ir, color);
        let strike = super::entrance::glide_k(ui, wid_n("settings.tab.strike", i as u64), if on { 0.0 } else { 1.0 });
        if strike > 0.01 {
            let end = Point::new(ir.x + ir.w * strike, ir.bottom() - ir.h * strike);
            ui.c.line(Point::new(ir.x, ir.bottom()), end, color, 1.5);
        }
        if names {
            let tx = ix + CHIP_ICON + CHIP_ICON_GAP;
            ui.c.text(p.title(), Rect::new(tx, c.y, (c.right() - tx).max(0.0), c.h), &chip_st.color(color));
        }
    }
    if let Some(p) = flip {
        let hidden = &mut st.settings.hidden_tabs;
        match hidden.iter().position(|k| k == p.key()) {
            Some(i) => {
                hidden.remove(i);
            }
            None => hidden.push(p.key().to_string()),
        }
        st.cmd(Command::SaveSettings);
    }
}

/// Where Check now goes in the version's row, at its right end: while this
/// copy looks for new versions itself and none is offered (then the last
/// row has Update). Words with a wash on hover, not a pill.
pub(crate) fn check_slot(ui: &mut Ui, st: &AppState, row: Rect) -> Option<Rect> {
    if !st.update.looks || st.update.offer.is_some() {
        return None;
    }
    let (text, _) = check_look(st.update.said, st.accent);
    // Checking… and Up to date are words only: no room for a wash, so they
    // take less of the label's, ending where Check now's words end.
    let pad = if answered(st.update.said) { 0.0 } else { CHECK_PAD };
    let w = (ui.c.measure(text, &check_text(), 300.0).0 + 2.0 * pad).ceil();
    let right = row.right() - (CHECK_PAD - pad);
    Some(Rect::new(right - w, row.center().y - CHECK_H / 2.0, w, CHECK_H))
}

/// Check now said something that isn't a button: checking, or up to date.
fn answered(said: Option<Said>) -> bool {
    matches!(said, Some(Said::Checking | Said::UpToDate))
}

/// Check now, or what it found: checking, up to date, or (it couldn't
/// look) Try again, which looks again.
pub(crate) fn draw_check(ui: &mut Ui, st: &mut AppState, b: Rect) {
    let said = st.update.said;
    let (text, color) = check_look(said, st.accent);
    if answered(said) {
        ui.c.text(text, b, &check_text().color(color).right());
        return;
    }
    let resp = ui.button(wid("settings.check"), b);
    if resp.hovered || resp.pressed {
        ui.c.fill_rrect(b, b.h / 2.0, Color::white(if resp.pressed { 0.14 } else { 0.08 }));
    }
    ui.c.text(text, b, &check_text().color(color).center());
    if resp.clicked {
        st.update.said = Some(Said::Checking);
        st.cmd(Command::CheckForUpdates);
    }
}

/// What Update says in the version's row: "Update to 0.2.5", or "Update"
/// where it and the version don't both fit (a narrow island).
fn update_label(ui: &mut Ui, row: Rect, version: &str) -> String {
    let long = format!("Update to {version}");
    let need = text_with_dim_width(ui, "Version", VERSION, &TextStyle::body()) + 10.0 + ui.pill_width(&long, false, true);
    if need <= row.w {
        long
    } else {
        "Update".to_string()
    }
}

/// Check now's words and colour for what it has said so far.
fn check_look(said: Option<Said>, accent: Color) -> (&'static str, Color) {
    match said {
        None => ("Check now", accent),
        Some(Said::Checking) => ("Checking…", palette::TEXT_DIM),
        Some(Said::UpToDate) => ("Up to date", palette::GREEN),
        Some(Said::Failed) => ("Try again", palette::ORANGE),
    }
}

fn check_text() -> TextStyle {
    TextStyle::footnote().weight(Weight::Semibold)
}

// ---------------------------------------------------------------- the Update sheet

/// The Update sheet: a disc, "Update available 0.2.5" over what the
/// download is, Not now; a line; the release's headline under What's new;
/// a card that gets it; and its notes. Once Windows has the Setup it reads
/// "Update ready to install", with Install now and Install on next start,
/// as Screen Studio's does. Shorter than the rows it replaces.
const SHEET_CAPTION_Y: f32 = 66.0;
const SHEET_HEADLINE_Y: f32 = 82.0;
const CARDS_Y: f32 = 114.0;
const CARD_H: f32 = 58.0;
const CARD_GAP: f32 = 10.0;
const CARD_DISC: f32 = 30.0;
const NOTES_Y: f32 = CARDS_Y + CARD_H + 12.0;
const SHEET_H: f32 = NOTES_Y + PILL_SMALL;
/// The About sheets (What's New, About Halo Island): title head, then up to
/// ten wrapped lines and room under them. Taller than the rows it replaces.
const ABOUT_LINES: f32 = 10.0;
const ABOUT_H: f32 = RULE_Y + 24.0 + ABOUT_LINES * 17.0 + 26.0;

/// What a card of the sheet does when clicked.
#[derive(Clone, Copy)]
enum Get {
    /// The release page (Windows, until the Setup is in) or the DMG (Mac).
    Download,
    /// Run the downloaded Setup now (Windows).
    InstallNow,
    /// Run it before the app opens next time (Windows).
    NextStart,
}

fn draw_sheet(ui: &mut Ui, st: &mut AppState, area: Rect, rel: &Release) {
    let head = Rect::new(area.x, area.y, area.w, ACCOUNT_H);
    let cy = head.center().y;
    let accent = st.accent;
    // Opened with the page: the disc pops, the line draws, the cards rise
    // in one after another with a light across each (`pages::entrance`).
    let e = Entrance::of(ui, st, PageKind::Settings);
    sheet_disc(ui, Point::new(head.x + ICON / 2.0, cy), Icon::Download, accent, e.pop(0.0));
    let later_w = ui.pill_width("Not now", false, true);
    let later = Rect::new(head.right() - later_w, cy - PILL_SMALL / 2.0, later_w, PILL_SMALL);
    if ui.pill(wid("update.later"), later, "Not now", None, PillStyle::Utility).clicked {
        st.cmd(Command::Collapse);
    }
    let x = head.x + TEXT_X;
    let w = (later.x - 16.0 - x).max(0.0);
    let ready = st.update.ready;
    let title = if ready { "Update ready to install" } else { "Update available" };
    text_with_dim(ui, title, &rel.version, Rect::new(x, cy - 19.0, w, 20.0), TextStyle::headline());
    let size = rel.download(cfg!(target_os = "macos")).map(|d| fmt_bytes(d.size)).unwrap_or_default();
    let line = if ready {
        format!("A new version of {} is ready to be installed.", crate::version::APP_NAME)
    } else {
        format!("A new version of {} is ready to download ({size}).", crate::version::APP_NAME)
    };
    ui.c.text(&line, Rect::new(x, cy + 1.0, w, 17.0), &TextStyle::footnote().color(palette::TEXT_DIM));

    rule(ui, Rect::new(area.x, area.y + RULE_Y, area.w, 0.0), e.draw(0.06, 0.6));
    let label_st = TextStyle::caption().weight(Weight::Semibold).color(palette::TEXT_FAINT);
    ui.c.text("WHAT'S NEW", Rect::new(area.x, area.y + SHEET_CAPTION_Y, area.w, 14.0), &label_st);
    ui.c.text(&rel.headline, Rect::new(area.x, area.y + SHEET_HEADLINE_Y, area.w, 20.0), &TextStyle::body());

    // Windows with the Setup in: now or next start. Otherwise the DMG on a
    // Mac, and the release page on Windows (the Setup couldn't download).
    let cards: Vec<(Get, Icon, String, &str)> = if ready {
        let next = if st.update.next_start {
            (Get::NextStart, Icon::Check, "Installs on next start".to_string(), "Set: before it next opens")
        } else {
            (Get::NextStart, Icon::Reset, "Install on next start".to_string(), "Before it next opens")
        };
        vec![(Get::InstallNow, Icon::Download, "Install now".to_string(), "Closes, updates and opens again"), next]
    } else if cfg!(target_os = "macos") {
        vec![(Get::Download, Icon::Download, format!("Download {}", rel.version), "Downloads the DMG: open it and drag Halo Island to Applications.")]
    } else {
        vec![(Get::Download, Icon::Download, format!("Download {}", rel.version), "Opens its release page: run the Setup there, your settings stay.")]
    };
    let n = cards.len() as f32;
    let card_w = ((area.w - (n - 1.0) * CARD_GAP) / n).max(0.0);
    for (i, (get, icon, title, line)) in cards.iter().enumerate() {
        let r = Rect::new(area.x + i as f32 * (card_w + CARD_GAP), area.y + CARDS_Y, card_w, CARD_H);
        if card(ui, wid_n("update.card", i as u64), r, *icon, title, line, accent, (e, 0.12 + 0.07 * i as f32)) {
            match get {
                Get::Download | Get::InstallNow => st.cmd(Command::Update),
                Get::NextStart => st.cmd(Command::InstallOnNextStart),
            }
        }
    }

    let notes = format!("See what's new in {} {}", crate::version::APP_NAME, rel.version);
    let nw = ui.pill_width(&notes, true, true).min(area.w);
    let nr = Rect::new(area.x, area.y + NOTES_Y, nw, PILL_SMALL);
    if ui.pill(wid("update.notes"), nr, &notes, Some(Icon::Open), PillStyle::Utility).clicked {
        st.cmd(Command::OpenUrl(rel.notes.clone()));
    }
}

/// The sheet the Settings page shows in place of its rows: the Update
/// sheet, What's New or About Halo Island.
#[derive(Clone, Debug, PartialEq)]
pub enum Sheet {
    /// The version's own sheet (`st.update.sheet` drives it).
    Update,
    /// What this version brings (`whats_new`).
    WhatsNew,
    /// About Halo Island (`about_body`).
    About,
}

/// One of the sheet's choices: a card with an icon, what it does in bold
/// and how under it. True when clicked. It rises in `delay` s into the
/// entrance `e`, a light crossing it; under the pointer its face brightens
/// and an accent outline fades in, pressed it dips.
#[allow(clippy::too_many_arguments)]
fn card(ui: &mut Ui, id: u64, r: Rect, icon: Icon, title: &str, line: &str, accent: Color, (e, delay): (Entrance, f32)) -> bool {
    let resp = ui.button(id, r);
    let to = if resp.pressed {
        0.14
    } else if resp.hovered {
        0.10
    } else {
        0.06
    };
    let fill = super::entrance::glide_k(ui, wid_n("settings.card", id), to);
    let lit = ((fill - 0.06) / 0.04).clamp(0.0, 1.0);
    let dip = if resp.pressed { 0.985 } else { 1.0 };
    scaled(ui, r.center(), dip, |ui| {
        super::entrance::rise(ui, e.pop(delay), |ui| {
            ui.c.fill_rrect(r, 12.0, Color::white(fill));
            if lit > 0.0 {
                ui.c.stroke_rrect(r, 12.0, accent.with_alpha(0.3 * lit), 1.0);
            }
        });
    });
    super::entrance::shine(ui, e, r, 12.0, delay + 0.2);
    let c = Point::new(r.x + 14.0 + CARD_DISC / 2.0, r.center().y);
    scaled(ui, c, e.pop(delay + 0.08), |ui| {
        ui.c.fill_circle(c, CARD_DISC / 2.0, accent.with_alpha(0.22));
        ui.c.icon(icon, Rect::from_center(c, 16.0, 16.0), accent);
    });
    let x = c.x + CARD_DISC / 2.0 + 12.0;
    let w = (r.right() - 14.0 - x).max(0.0);
    let cy = r.center().y;
    ui.c.text(title, Rect::new(x, cy - 18.0, w, 20.0), &TextStyle::body().weight(Weight::Semibold));
    ui.c.text(line, Rect::new(x, cy + 1.0, w, 16.0), &TextStyle::footnote().color(palette::TEXT_DIM));
    resp.clicked
}

/// A choice's label with its picker where the other rows have their
/// switch. Returns the choice clicked, if any.
fn choice_row(ui: &mut Ui, r: Rect, label: &str, id: &str, names: &[&str], sel: usize) -> Option<usize> {
    let x = r.right() - picker_width(ui, names);
    ui.c.text(label, Rect::new(r.x, r.y, (x - 10.0 - r.x).max(0.0), r.h), &TextStyle::body());
    picker(ui, id, x, r.center().y - ROW_PICKER_H / 2.0, ROW_PICKER_H, names, sel)
}

/// Where a switch reads from. Start with Windows is read off the UI thread
/// when the page opens; until then it shows off, dimmed.
fn switch_on(st: &AppState, sw: Switch) -> Option<bool> {
    let s = &st.settings;
    match sw {
        Switch::Lyrics => Some(s.lyrics),
        Switch::Pronunciation => Some(s.lyrics_pronunciation),
        Switch::Sounds => Some(s.sounds),
        Switch::Autostart => st.ui.autostart,
    }
}

fn flip(st: &mut AppState, sw: Switch, on: Option<bool>) {
    let s = &mut st.settings;
    match sw {
        Switch::Lyrics => s.lyrics = !s.lyrics,
        Switch::Pronunciation => s.lyrics_pronunciation = !s.lyrics_pronunciation,
        Switch::Sounds => s.sounds = !s.sounds,
        Switch::Autostart => {
            if let Some(on) = on {
                st.cmd(Command::SetAutostart(!on));
            }
            return;
        }
    }
    st.cmd(Command::SaveSettings);
}

// ---------------------------------------------------------------- head

/// The app's icon, then its name over its tagline.
/// The mascot pops in as the page opens (`k`, `pages::entrance`).
fn draw_head(ui: &mut Ui, r: Rect, k: f32) {
    let cy = r.center().y;
    let c = Point::new(r.x + ICON / 2.0, cy);
    scaled(ui, c, k, |ui| crate::settings_window::halo_mascot(ui.c, c, ICON));
    let x = r.x + TEXT_X;
    let w = (r.right() - x).max(0.0);
    ui.c.text(crate::version::APP_NAME, Rect::new(x, cy - 19.0, w, 20.0), &TextStyle::headline());
    ui.c.text(crate::version::TAGLINE, Rect::new(x, cy + 1.0, w, 17.0), &TextStyle::footnote().color(palette::TEXT_DIM));
}

// ---------------------------------------------------------------- widgets

/// The widest padding (up to SEG_PAD) that fits a picker of `names` into `w`.
fn pad_to_fit(ui: &mut Ui, names: &[&str], w: f32) -> f32 {
    let n = names.len().max(1) as f32;
    let text: f32 = names.iter().map(|s| ui.c.measure(s, &picker_text(), 300.0).0).sum();
    // Each choice's width is rounded up: up to a DIP each.
    ((w - 2.0 * SEG_INSET - text - n) / (2.0 * n)).min(SEG_PAD)
}

/// Choices side by side in a track `h` tall, the chosen one lifted (the
/// Focus page's picker, a size smaller). Returns the choice clicked, if any.
pub(crate) fn picker(ui: &mut Ui, id: &str, x: f32, y: f32, h: f32, names: &[&str], sel: usize) -> Option<usize> {
    picker_padded(ui, id, x, y, h, names, sel, SEG_PAD, 1.0)
}

/// [`picker`] with `pad` around each choice's name; `pop`, the page's
/// entrance for the lift (1 at rest).
#[allow(clippy::too_many_arguments)]
fn picker_padded(ui: &mut Ui, id: &str, x: f32, y: f32, h: f32, names: &[&str], sel: usize, pad: f32, pop: f32) -> Option<usize> {
    let st = picker_text();
    let inner_h = h - 2.0 * SEG_INSET;
    let mut cx = x + SEG_INSET;
    let cells: Vec<Rect> = names
        .iter()
        .map(|n| {
            let w = choice_width(ui, n, pad);
            let cell = Rect::new(cx, y + SEG_INSET, w, inner_h);
            cx += w;
            cell
        })
        .collect();
    ui.c.fill_rrect(Rect::new(x, y, cx + SEG_INSET - x, h), h / 2.0, palette::SURFACE);
    // The lift glides to the choice picked (`entrance::glide`).
    if let Some(cell) = cells.get(sel) {
        let lift = super::entrance::glide(ui, wid(id), *cell);
        scaled(ui, lift.center(), pop, |ui| ui.c.fill_rrect(lift, inner_h / 2.0, Color::white(0.16)));
    }
    let mut picked = None;
    for (i, (name, cell)) in names.iter().zip(&cells).enumerate() {
        let color = if i == sel {
            palette::TEXT
        } else {
            let resp = ui.button(wid_n(id, i as u64), Rect::new(cell.x, y, cell.w, h));
            if resp.clicked {
                picked = Some(i);
            }
            if resp.pressed || resp.hovered {
                ui.c.fill_rrect(*cell, inner_h / 2.0, Color::white(if resp.pressed { 0.10 } else { 0.06 }));
                palette::TEXT
            } else {
                palette::TEXT_DIM
            }
        };
        ui.c.text(name, *cell, &st.color(color).center());
    }
    picked
}

fn picker_text() -> TextStyle {
    TextStyle::footnote().weight(Weight::Semibold)
}

/// One choice in a picker: its name and the padding around it.
fn choice_width(ui: &mut Ui, name: &str, pad: f32) -> f32 {
    (2.0 * pad + ui.c.measure(name, &picker_text(), 300.0).0).ceil()
}

/// A whole picker: its choices and the track's inset.
pub(crate) fn picker_width(ui: &mut Ui, names: &[&str]) -> f32 {
    2.0 * SEG_INSET + names.iter().map(|n| choice_width(ui, n, SEG_PAD)).sum::<f32>()
}

/// A label with a switch at the row's right end; the whole row toggles.
/// `None` = not known yet: drawn off and dimmed, and it doesn't click.
/// Returns true when clicked.
pub(crate) fn switch_row(ui: &mut Ui, id: u64, r: Rect, label: &str, on: Option<bool>, accent: Color) -> bool {
    switch_row_on(ui, id, r, label, on, accent, None, 1.0)
}

/// [`switch_row`] on the open card (`card` from `card::pill_card`): in
/// Pill, a bottom row's hover wash follows the card's rounder corners.
/// `pop`: the page's entrance for the switch (1 at rest).
#[allow(clippy::too_many_arguments)]
fn switch_row_on(ui: &mut Ui, id: u64, r: Rect, label: &str, on: Option<bool>, accent: Color, card: Option<(Rect, f32)>, pop: f32) -> bool {
    let hit = Rect::new(r.x - ROW_BLEED, r.y, r.w + 2.0 * ROW_BLEED, r.h);
    let resp = if on.is_some() { ui.button(id, hit) } else { Default::default() };
    row_wash(ui, id, card, hit.inset(0.0, 1.0), 8.0, resp.hovered, resp.pressed);
    let sw = Rect::new(r.right() - SWITCH_W, r.center().y - SWITCH_H / 2.0, SWITCH_W, SWITCH_H);
    ui.c.text(label, Rect::new(r.x, r.y, (sw.x - 10.0 - r.x).max(0.0), r.h), &TextStyle::body());
    let k = super::entrance::glide_k(ui, id, if on == Some(true) { 1.0 } else { 0.0 });
    let alpha = if on.is_some() { 1.0 } else { 0.5 };
    scaled(ui, sw.center(), pop, |ui| ui.c.with_alpha(alpha, |c| draw_switch_k(c, sw, k, accent)));
    resp.clicked
}

/// A row's hover wash (`id`: the row's), fading in and out
/// (`entrance::glide`) rather than blinking on (also the Add-ons page's rows).
pub(crate) fn row_wash(ui: &mut Ui, id: u64, card: Option<(Rect, f32)>, r: Rect, radius: f32, hovered: bool, pressed: bool) {
    let to = if pressed { 0.10 } else if hovered { 0.06 } else { 0.0 };
    let a = super::entrance::glide_k(ui, wid_n("settings.wash", id), to);
    if a > 0.002 {
        super::card::fill_box(ui, card, r, radius, Color::white(a));
    }
}

/// A switch's track and knob (also the Add-ons and AI pages'): the knob
/// slides across and the track takes the accent as it's switched
/// (`entrance::glide`, keyed by `id`).
pub(crate) fn draw_switch(ui: &mut Ui, id: u64, r: Rect, on: bool, accent: Color) {
    let k = super::entrance::glide_k(ui, id, if on { 1.0 } else { 0.0 });
    draw_switch_k(ui.c, r, k, accent);
}

/// A switch `k` of the way on (0 off, 1 on), as the Settings window draws its own.
fn draw_switch_k(c: &mut crate::gfx::Canvas, r: Rect, k: f32, accent: Color) {
    let k = k.clamp(0.0, 1.0);
    c.fill_rrect(r, r.h / 2.0, palette::TRACK.mul_alpha(1.0 - k));
    if k > 0.0 {
        c.fill_rrect(r, r.h / 2.0, accent.mul_alpha(k));
    }
    let d = r.h - 2.0 * KNOB_INSET;
    let x0 = r.x + KNOB_INSET + d / 2.0;
    let x1 = r.right() - KNOB_INSET - d / 2.0;
    c.fill_circle(Point::new(x0 + (x1 - x0) * k, r.center().y), d / 2.0, palette::ON_ACCENT);
}

// ---------------------------------------------------------------- the About sheet

/// What this version brings (What's New): the sheet's lines, emoji and all.
/// The five a new person feels first, then, after a blank line, the rest in
/// a compact block.
pub fn whats_new() -> &'static str {
    "\u{1F3AE} FPS, GPU and CPU over your games, right on the island\n\
     \u{1F3E1} Diorama: a little pixel house whose sky follows your day\n\
     \u{1F4F2} Drop files from your paired phone, from any network\n\
     \u{2728} Glass and Pill: frosted glass, or a capsule that floats\n\
     \u{2B07}\u{FE0F} Downloader: save the video or sound of any link\n\
     \n\
     \u{1F324}\u{FE0F} Weather follows you, offline too \u{b7} Stocks: Bursa and the world\n\
     \u{1F511} Your full Mireld balance \u{b7} Halo Pro shows your license and its time\n\
     \u{1F54C} New adzan voices, Subuh's own \u{b7} AI usage \u{b7} Today \u{b7} Script"
}

/// About Halo Island: the sheet's lines (the version first).
pub fn about_body() -> String {
    format!(
        "{} \u{2014} Version {}\n{}\nby {}\n\n{}",
        crate::version::APP_NAME,
        crate::version::VERSION,
        crate::version::TAGLINE,
        crate::version::AUTHOR,
        crate::version::TAGLINE_PRO
    )
}

/// The About sheet: the title over its lines, wrapped, a Done pill under
/// them (the Update sheet's "Not now" spot).
fn draw_about_sheet(ui: &mut Ui, st: &mut AppState, area: Rect, title: &str, body: String) {
    let head = Rect::new(area.x, area.y, area.w, ACCOUNT_H);
    let cy = head.center().y;
    let accent = st.accent;
    // Opened with the page: the disc pops, the line draws, each line's emoji
    // pops down the list (`pages::entrance`); the words show at once.
    let e = Entrance::of(ui, st, PageKind::Settings);
    sheet_disc(ui, Point::new(head.x + ICON / 2.0, cy), Icon::Ai, accent, e.pop(0.0));
    let done_w = ui.pill_width("Done", false, true);
    let done = Rect::new(head.right() - done_w, cy - PILL_SMALL / 2.0, done_w, PILL_SMALL);
    if ui.pill(wid("about.done"), done, "Done", None, PillStyle::Utility).clicked {
        st.cmd(Command::Collapse);
    }
    let x = head.x + TEXT_X;
    let w = (done.x - 16.0 - x).max(0.0);
    text_with_dim(ui, title, crate::version::VERSION, Rect::new(x, cy - 12.0, w, 24.0), TextStyle::headline());

    rule(ui, Rect::new(area.x, area.y + RULE_Y, area.w, 0.0), e.draw(0.06, 0.6));
    // Each line's emoji in a column of its own, the words lined up after it.
    let body_st = TextStyle::footnote().color(palette::TEXT).wrap().top();
    let w = (area.right() - x).max(0.0);
    let tw = (w - EMOJI_W).max(0.0);
    let line_h = ui.c.measure("Ag", &body_st, w).1.max(16.0);
    let mut y = area.y + RULE_Y + 12.0;
    for (i, line) in body.lines().enumerate() {
        let (lx, lw, words) = match lead_emoji(line) {
            Some((emoji, rest)) => {
                let er = Rect::new(x, y, EMOJI_W, line_h + 1.0);
                let ec = Point::new(x + 8.0, y + line_h / 2.0);
                scaled(ui, ec, e.pop(0.12 + 0.04 * i.min(10) as f32), |ui| ui.c.text(emoji, er, &body_st));
                (x + EMOJI_W, tw, rest)
            }
            None => (x, w, line),
        };
        let h = ui.c.measure(words, &body_st, lw).1.max(line_h);
        ui.c.text(words, Rect::new(lx, y, lw, h + 1.0), &body_st);
        y += h + if line.is_empty() { 0.0 } else { 5.0 };
    }
}

/// A sheet's disc and icon at `c`, popping by `k`.
fn sheet_disc(ui: &mut Ui, c: Point, icon: Icon, accent: Color, k: f32) {
    scaled(ui, c, k, |ui| {
        ui.c.fill_circle(c, ICON / 2.0, accent.with_alpha(0.22));
        ui.c.icon(icon, Rect::from_center(c, 20.0, 20.0), accent);
    });
}

/// Room for a line's leading emoji on the About sheets.
const EMOJI_W: f32 = 24.0;

/// A line's leading emoji and the words after it, when it starts with one.
fn lead_emoji(line: &str) -> Option<(&str, &str)> {
    let (e, rest) = line.split_once(' ')?;
    e.chars().next().filter(|c| !c.is_ascii() && !c.is_alphanumeric()).map(|_| (e, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a theme comes in the picker. No `_` arm: a theme added to the
    /// enum stops this compiling until it has a place, and then the test
    /// below asks the picker for it.
    fn place(t: NotchTheme) -> usize {
        match t {
            NotchTheme::Classic => 0,
            NotchTheme::Halo => 1,
            NotchTheme::Glass => 2,
            NotchTheme::Diorama => 3,
        }
    }

    #[test]
    fn whats_new_lines_each_lead_with_an_emoji() {
        // Every line but the one blank line between the two blocks.
        for line in whats_new().lines().filter(|l| !l.is_empty()) {
            assert!(lead_emoji(line).is_some(), "{line}");
        }
        assert_eq!(whats_new().lines().filter(|l| l.is_empty()).count(), 1, "two blocks");
        // Only what this version really has: no add-on that left the app.
        for gone in ["IELTS", "Meeting Notes", "Health", "Gmail", "6 widget"] {
            assert!(!whats_new().contains(gone), "{gone}");
        }
        // Five headline lines, a blank and a compact block: 9 lines, inside the
        // sheet's ten (`ABOUT_LINES`), so it never scrolls. Was 7 before the
        // second block; more than the sheet holds would need scrolling.
        assert!(whats_new().lines().count() <= ABOUT_LINES as usize - 1, "fits the sheet");
        assert_eq!(whats_new().lines().take_while(|l| !l.is_empty()).count(), 5, "five first");
        assert_eq!(lead_emoji("Halo Island \u{2014} Version 1"), None);
    }

    #[test]
    fn the_theme_picker_has_every_theme_by_its_name() {
        assert_eq!(NOTCH_TYPES.map(|t| t.1), ["Notch", "Pill"]);
        assert_eq!(THEMES.map(|t| t.1), ["Classic", "Halo", "Glass", "Diorama"]);
        for (i, (theme, name)) in THEMES.iter().enumerate() {
            assert_eq!(place(*theme), i, "{name}");
        }
    }

    #[test]
    fn the_idle_look_picker_names_each_themes_own_looks() {
        for theme in [NotchTheme::Classic, NotchTheme::Glass, NotchTheme::Diorama] {
            assert_eq!(idle_names(NotchType::Notch, theme), ["Clock", "Lumina", "Neko", "Hidden"], "{theme:?}");
        }
        assert_eq!(idle_names(NotchType::Pill, NotchTheme::Diorama), ["Clock", "Minimal", "Hidden"]);
        assert_eq!(idle_names(NotchType::Notch, NotchTheme::Halo), ["Clock", "Halo", "Neko", "Hidden"]);
        assert_eq!(idle_names(NotchType::Pill, NotchTheme::Classic), ["Clock", "Lumina", "Neko", "Hidden", "Status"]);
        for (ty, _) in NOTCH_TYPES {
            for (theme, _) in THEMES {
                assert_eq!(idle_names(ty, theme).len(), status::looks(ty, theme).len(), "{ty:?} x {theme:?}");
            }
        }
    }
}
