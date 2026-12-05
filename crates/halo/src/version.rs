//! Which build this is, for the menu's About line and the tray tooltip:
//! the version, plus where the build came from (build.rs fills these in).

/// The name people see (Halo Island, kolijijani's fork).
/// Internal names stay: `halo.exe`, its folders, `HALO_*` (AGENTS.md, Names that stay).
pub const APP_NAME: &str = "Halo Island";
/// The author's GitHub name, shown under the version on the Settings version card.
pub const AUTHOR: &str = "kolijijani";
/// The taglines (Settings › About).
pub const TAGLINE: &str = "A living notch for Windows: by kolijijani";
pub const TAGLINE_PRO: &str = "Free is whole — Pro for power users.";

const REPO: &str = "https://github.com/kolijijani/halo-island";
/// Tally feedback & bug report form (13 hidden fields populated from AppState).
pub const FEEDBACK_URL: &str = "https://tally.so/r/peBlZV";
pub const VERSION: &str = if matches!(env!("CARGO_PKG_VERSION").as_bytes(), b"0.3.0") {
    "0.3.00"
} else {
    env!("CARGO_PKG_VERSION")
};
/// "release" (a release tag's CI build), "test" (any other CI build) or "local".
const KIND: &str = env!("HALO_BUILD_KIND");
/// The commit a CI build was made from, 7 characters; empty for a local build.
const COMMIT: &str = env!("HALO_BUILD_COMMIT");
/// The UTC day a CI build was made, "25 Oct 2026"; empty for a local build.
const DAY: &str = env!("HALO_BUILD_DAY");

/// "About Halo Island 0.2.3 (25 Oct 2026)"; a test build adds its commit.
pub fn about_label() -> String {
    label(VERSION, KIND, COMMIT, DAY)
}

/// The page the About line opens: this release's notes, a test build's commit.
pub fn notes_url() -> String {
    url(VERSION, KIND, COMMIT)
}

fn label(version: &str, kind: &str, commit: &str, day: &str) -> String {
    let detail = match kind {
        "release" => day.to_string(),
        "test" if day.is_empty() => format!("test build {commit}"),
        "test" => format!("test build {commit}, {day}"),
        _ => "local build".to_string(),
    };
    if detail.is_empty() { format!("About {APP_NAME} {version}") } else { format!("About {APP_NAME} {version} ({detail})") }
}

fn url(version: &str, kind: &str, commit: &str) -> String {
    match kind {
        "release" => format!("{REPO}/releases/tag/v{version}"),
        "test" if !commit.is_empty() => format!("{REPO}/commit/{commit}"),
        _ => format!("{REPO}/releases"),
    }
}

/// Build the Tally feedback URL with all 13 non-PII diagnostic hidden fields.
#[cfg(windows)]
pub fn feedback_url(s: &halo_core::settings::Settings, app_light: bool) -> String {
    let os = match crate::window::windows_build() {
        Some(b) if b >= 22000 => format!("Windows 11 ({b})"),
        Some(b) => format!("Windows 10 ({b})"),
        None => "Windows".into(),
    };
    let mon = crate::window::pick_monitor(s.monitor);
    let dpi = format!("{}% {}x{}", (mon.scale() * 100.0).round() as u32, mon.rect.right - mon.rect.left, mon.rect.bottom - mon.rect.top);
    let monitors = crate::window::monitors().len().max(1);
    let install = detect_install_kind();
    build_feedback_url(s, app_light, &os, &dpi, monitors, install, "app")
}

#[cfg(not(windows))]
pub fn feedback_url(s: &halo_core::settings::Settings, app_light: bool) -> String {
    build_feedback_url(s, app_light, "macOS", "100%", 1, "dmg", "app")
}

#[cfg(windows)]
fn detect_install_kind() -> &'static str {
    let Ok(exe) = std::env::current_exe() else { return "portable" };
    let lower = exe.to_string_lossy().to_ascii_lowercase();
    if lower.contains("windowsapps") {
        return "msix";
    }
    if let Some(dir) = exe.parent() {
        if dir.join("unins000.exe").exists() || dir.join("Uninstall.exe").exists() || lower.contains("\\program files") || lower.contains("\\local\\programs\\") {
            return "setup";
        }
    }
    "portable"
}

fn build_feedback_url(s: &halo_core::settings::Settings, app_light: bool, os: &str, dpi: &str, monitors: usize, install: &str, source: &str) -> String {
    use halo_core::settings::{IdleStyle, NotchTheme, NotchType};
    let theme = match s.notch_theme {
        NotchTheme::Classic => "Classic",
        NotchTheme::Glass => "Glass",
        NotchTheme::Halo => "Halo",
        NotchTheme::Diorama => "Diorama",
    };
    let shape = match s.notch_type {
        NotchType::Notch => "Notch",
        NotchType::Pill => "Pill",
    };
    let idle = match s.idle_style {
        IdleStyle::Eyes if s.notch_theme == NotchTheme::Halo => "Halo",
        IdleStyle::Eyes => "Lumina",
        IdleStyle::Minimal if s.notch_type == NotchType::Pill && s.notch_theme == NotchTheme::Diorama => "Minimal",
        IdleStyle::Minimal => "Neko",
        IdleStyle::Clock => "Clock",
        IdleStyle::Hidden => "Hidden",
        IdleStyle::Status => "Status",
    };
    let win_theme = if app_light { "light" } else { "dark" };
    let dock = if s.dock_enabled { "on" } else { "off" };
    let active_addons: Vec<&str> = s.addons.iter().filter(|(_, on)| **on).map(|(k, _)| k.as_str()).collect();
    let addons = if active_addons.is_empty() { "none".to_string() } else { active_addons.join(",") };
    let mon_s = monitors.to_string();
    let pairs = [
        ("version", VERSION),
        ("os", os),
        ("theme", theme),
        ("shape", shape),
        ("idle", idle),
        ("dpi", dpi),
        ("monitors", mon_s.as_str()),
        ("win_theme", win_theme),
        ("dock", dock),
        ("addons", addons.as_str()),
        ("lang", "en"),
        ("install", install),
        ("source", source),
    ];
    let mut out = String::from(FEEDBACK_URL);
    for (i, (k, v)) in pairs.iter().enumerate() {
        out.push(if i == 0 { '?' } else { '&' });
        out.push_str(k);
        out.push('=');
        url_encode_into(v, &mut out);
    }
    out
}

fn url_encode_into(s: &str, out: &mut String) {
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_about_line_says_which_build_this_is() {
        assert_eq!(label("0.2.3", "release", "c7d77c8", "25 Oct 2026"), "About Halo Island 0.2.3 (25 Oct 2026)");
        assert_eq!(label("0.2.3", "test", "c7d77c8", "25 Oct 2026"), "About Halo Island 0.2.3 (test build c7d77c8, 25 Oct 2026)");
        assert_eq!(label("0.2.3", "local", "", ""), "About Halo Island 0.2.3 (local build)");
        assert!(about_label().starts_with(&format!("About Halo Island {VERSION}")));
    }

    #[test]
    fn feedback_url_carries_all_hidden_fields() {
        let mut s = halo_core::settings::Settings::default();
        s.addons.insert("sholat".into(), true);
        let u = build_feedback_url(&s, true, "Windows 11 (26100)", "150% 2560x1440", 2, "setup", "app");
        assert!(u.starts_with("https://tally.so/r/peBlZV?"));
        for key in ["version=", "os=Windows%2011%20%2826100%29", "theme=Classic", "shape=Notch", "idle=Lumina", "dpi=150%25%202560x1440", "monitors=2", "win_theme=light", "dock=off", "addons=sholat", "lang=en", "install=setup", "source=app"] {
            assert!(u.contains(key), "missing {key} in {u}");
        }
    }

    #[test]
    fn a_release_opens_its_notes_and_a_test_build_its_commit() {
        assert_eq!(url("0.2.3", "release", "c7d77c8"), "https://github.com/kolijijani/halo-island/releases/tag/v0.2.3");
        assert_eq!(url("0.2.3", "test", "c7d77c8"), "https://github.com/kolijijani/halo-island/commit/c7d77c8");
        assert_eq!(url("0.2.3", "local", ""), "https://github.com/kolijijani/halo-island/releases");
    }
}
