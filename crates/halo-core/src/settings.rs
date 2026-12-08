//! User settings, stored as JSON next to the data store.

use crate::pomodoro::PomodoroConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleStyle {
    /// Small pill with a clock and battery ring.
    Clock,
    /// Small blank pill (like a MacBook notch).
    Minimal,
    /// A friendly pair of blinking eyes.
    Eyes,
    /// Nothing visible until the cursor reaches the top edge.
    Hidden,
    /// A wider pill like a status bar: the date and time, the volume and
    /// the battery (the Pill theme; the other themes show the clock).
    Status,
}

/// How the island looks. Pages and live activities work the same in every theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// The plain black island.
    #[default]
    Classic,
    /// Halo, the Halo cat, lives in the island: he peeks over its edge
    /// while it rests, bobs to the music and takes Halo's orange as accent.
    Halo,
    /// Liquid glass: the island bends, frosts and tints what's under it.
    Glass,
    /// Pill: the island floats a little below the top edge as a black
    /// capsule, with its own layouts: the time and battery at rest, the song
    /// while music plays, a rounded card when it opens.
    Pill,
    /// Diorama: the Pill theme's floating island, and at rest a small
    /// window onto a pixel-art place that keeps the day's hours: a house, a
    /// tree, the sun and the moon on their way across, and a glass ball
    /// that rolls from the house to the tree when night falls
    /// (`crates/studio-diorama`). Everything else is Pill's.
    Diorama,
}

impl Theme {
    /// The theme picked free: Classic and Halo. Glass, Pill and Diorama are
    /// Halo Pro's (`Settings::theme_free`, the gate at every picker).
    pub fn free(self) -> bool {
        matches!(self, Theme::Classic | Theme::Halo)
    }

    /// Split a legacy coupled theme into independent shape (`NotchType`) and style (`NotchTheme`).
    pub fn split(self) -> (NotchType, NotchTheme) {
        match self {
            Theme::Classic => (NotchType::Notch, NotchTheme::Classic),
            Theme::Halo => (NotchType::Notch, NotchTheme::Halo),
            Theme::Glass => (NotchType::Notch, NotchTheme::Glass),
            Theme::Pill => (NotchType::Pill, NotchTheme::Classic),
            Theme::Diorama => (NotchType::Pill, NotchTheme::Diorama),
        }
    }
}

/// The island's shape/placement: attached to the top edge or floating as a capsule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotchType {
    /// Hangs from the top edge with concave shoulders.
    #[default]
    Notch,
    /// Floats below the top edge as a rounded capsule / card.
    Pill,
}

impl NotchType {
    pub fn free(self) -> bool {
        matches!(self, NotchType::Notch)
    }
}

/// The island's visual style/material, independent of [`NotchType`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotchTheme {
    #[default]
    Classic,
    Halo,
    Glass,
    Diorama,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockThemeMode {
    #[default]
    FollowIsland,
    LiquidGlass,
    Classic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockLiteMode {
    /// Automatically activate Lite Mode on Battery Saver / reduced motion.
    #[default]
    Auto,
    /// Always use Lite Mode (disables backdrop blur, heavy shadows, and spring magnification).
    On,
    /// Always keep full visual effects.
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockBadgeMode {
    /// Full macOS-style red count pill (or 99+).
    #[default]
    Count,
    /// Subtle macOS minimalist red notification dot without numbers.
    Dot,
    /// Hide notification badges completely.
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockGlassMaterial {
    /// Adaptive blur and specular response matching system / wallpaper.
    #[default]
    Dynamic,
    /// Deep dark-smoked obsidian glass (higher contrast on bright backgrounds).
    SmokedDark,
    /// Luminous frosted crystal glass (clean crisp bright refraction).
    CrystalLight,
    /// Ultra-frosted high-diffuse matte finish.
    FrostedMatte,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockIconSize {
    Compact,
    #[default]
    Default,
    Large,
}

impl NotchTheme {
    pub fn free(self) -> bool {
        matches!(self, NotchTheme::Classic | NotchTheme::Halo)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorChoice {
    Primary,
    /// The monitor under the cursor when Halo starts.
    Cursor,
    /// The first monitor that isn't the main one (the main one while there's
    /// only one).
    Secondary,
    /// Every monitor in turn: the island moves to the one the active window
    /// is on, when Windows says the active window changed (no poll).
    /// ponytail: one island at a time; an island on each monitor at once
    /// needs a window per monitor.
    All,
}

/// Bumped when defaults change in a way existing files should pick up.
pub const SETTINGS_VERSION: u32 = 9;

/// The Games page's refresh rates (`Settings::game_hz`), 0 = Auto.
pub const GAME_HZ: [u16; 8] = [0, 60, 75, 120, 144, 165, 240, 360];

fn version_zero() -> u32 {
    0
}

pub fn default_dock_pinned() -> Vec<String> {
    Vec::new()
}

pub fn default_dock_widget_items() -> Vec<String> {
    vec!["clock".into(), "date".into(), "battery".into(), "system".into()]
}

pub fn default_dock_widget_position() -> String {
    "top-right".into()
}

/// Maximum number of independent desktop widgets allowed on screen at once.
pub const MAX_DESKTOP_WIDGETS: usize = 10;

/// Size category for an independent desktop widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopWidgetSize {
    #[serde(rename = "2x2")]
    Small2x2,
    #[serde(rename = "4x2", alias = "4x1")]
    Wide4x2,
}

impl DesktopWidgetSize {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Small2x2 => "2×2",
            Self::Wide4x2 => "4×2",
        }
    }
}

/// A single independently placed desktop widget with its own screen position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopWidgetItem {
    pub id: u32,
    pub kind: String,
    pub size: DesktopWidgetSize,
    pub x: i32,
    pub y: i32,
}

fn bool_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Missing in files written before versioning (treated as 0).
    #[serde(default = "version_zero")]
    pub settings_version: u32,
    /// App version (`CARGO_PKG_VERSION`) that last played the Welcome startup animation.
    /// Empty on first install, or older right after an update.
    #[serde(default)]
    pub last_welcome_version: String,
    pub theme: Theme,
    pub notch_type: NotchType,
    pub notch_theme: NotchTheme,
    pub idle_style: IdleStyle,
    pub use_24h: bool,
    /// Halo Mascot: the idle clock gives way to Halo's eyes while nothing
    /// else shows (`crate::mascot`). Halo's theme keeps Halo.
    pub mascot: bool,
    /// Delay before hover expands the island.
    pub hover_delay_ms: u32,
    /// Grace period after the cursor leaves before collapsing (0 = the
    /// island starts closing on the next frame).
    pub collapse_delay_ms: u32,
    /// Width of the expanded island in DIPs (bigger = roomier pages).
    pub expanded_width: f32,
    pub hide_in_fullscreen: bool,
    /// Over maximized windows: while an app window reaches the top of the
    /// screen under it, the resting island shrinks to Halo's mini handle at
    /// the top edge (34 x 8), which still opens it. Upstream turned this
    /// off for good in 0.2.6 (an invisible strip read as the island
    /// vanishing); Halo's handle stays visible, so it's back and on.
    pub step_aside: bool,
    /// Floating bottom dock shelf (Windows only; off by default so idle cost is zero).
    pub dock_enabled: bool,
    #[serde(default)]
    pub dock_lite_mode: DockLiteMode,
    pub dock_theme: DockThemeMode,
    #[serde(default)]
    pub dock_glass_material: DockGlassMaterial,
    #[serde(default)]
    pub dock_badge_mode: DockBadgeMode,
    pub dock_icon_size: DockIconSize,
    /// Parabolic hover magnification on dock icons.
    #[serde(default = "bool_true")]
    pub dock_magnification: bool,
    /// Hide the Windows system taskbar while the bottom dock is active, restoring it on disable/exit.
    #[serde(default = "bool_true")]
    pub dock_hide_taskbar: bool,
    /// Anchor the dock flush to the physical bottom edge of the monitor.
    #[serde(default = "bool_true")]
    pub dock_bottom_most: bool,
    /// Show running/minimized Windows apps in the dock.
    #[serde(default = "bool_true")]
    pub dock_show_apps: bool,
    /// Show the Downloads stack fan-out popover slot in the dock.
    #[serde(default = "bool_true")]
    pub dock_show_downloads: bool,
    /// Show the System Tray & Control Center capsule on the right side of the dock.
    #[serde(default = "bool_true")]
    pub dock_show_tray: bool,
    /// Pinned app specs (`shell:AppsFolder\...`, `.lnk`, or `.exe`) shown in the dock even when not running.
    #[serde(default = "default_dock_pinned")]
    pub dock_pinned: Vec<String>,
    /// Up to 3 recently run unpinned app specs shown after the pinned section.
    #[serde(default)]
    pub dock_recent: Vec<String>,
    /// Desktop widgets enabled on wallpaper (2x2 Liquid Glass tiles).
    pub dock_widgets: bool,
    /// Desktop widgets items in 4 slots: "clock", "digital_clock", "date", "battery", "system", "none".
    #[serde(default = "default_dock_widget_items")]
    pub dock_widget_items: Vec<String>,
    /// Desktop widgets anchor position: "top-right", "top-left", "bottom-right", "bottom-left", "custom".
    #[serde(default = "default_dock_widget_position")]
    pub dock_widget_position: String,
    /// Custom widget offset (X, Y) in screen coordinates when dragged freely.
    #[serde(default)]
    pub dock_widget_offset: Option<(i32, i32)>,
    /// Independent free-placement desktop widgets (max `MAX_DESKTOP_WIDGETS` = 10).
    #[serde(default)]
    pub desktop_widgets: Vec<DesktopWidgetItem>,
    pub monitor: MonitorChoice,
    /// Where the island sits along the top edge once dragged there: its
    /// centre as a share of the monitor's width (0 the left edge, 1 the
    /// right), kept on screen ([`crate::spot`]). None: the middle.
    pub island_x: Option<f32>,
    pub show_media_activity: bool,
    pub lyrics: bool,
    /// Romanized "pronunciation" line under Japanese, Korean and Chinese lyrics.
    pub lyrics_pronunciation: bool,
    /// Shift synced lyrics: positive shows each line earlier (ms).
    pub lyrics_offset_ms: i32,
    pub hud_volume: bool,
    pub hud_power: bool,
    pub hud_bluetooth: bool,
    /// Caps Lock turned on or off: a pop-up (Windows reads the one key,
    /// nothing else is kept).
    pub hud_caps: bool,
    /// Wi-Fi joined, left or another network: a pop-up.
    pub hud_wifi: bool,
    /// Screen brightness changed: a pop-up (Windows power-setting notification).
    pub hud_brightness: bool,
    /// Microphone muted or unmuted: a pop-up (Core Audio capture endpoint callback).
    pub hud_mic: bool,
    /// Audio output device switched: a pop-up.
    pub hud_audio_output: bool,
    /// Night Light toggled on or off: a pop-up.
    pub hud_night_light: bool,
    /// Power mode / Battery Saver changed: a pop-up.
    pub hud_power_mode: bool,
    /// Do Not Disturb toggled on or off: a pop-up.
    pub hud_dnd: bool,
    pub sounds: bool,
    /// Page shown first when expanding ("media", "widgets", "today", "shelf", "tasks", "focus", "ai").
    pub start_page: String,
    /// Remember the last page instead of `start_page`.
    pub remember_page: bool,
    /// Tabs taken off the header's row in Settings, by page key: Music,
    /// Today, Shelf, Tasks and Focus can go, and Notifications, which is off
    /// while its key is here. Keys this version doesn't know are kept, so a
    /// newer Studio's choices survive a save.
    pub hidden_tabs: Vec<String>,
    /// Custom tab order in the header's row, by page key (e.g. `["media", "prayer", ...]`).
    /// Empty = default order. Any visible tab not listed keeps its default order after these.
    pub tab_order: Vec<String>,
    pub pomodoro: PomodoroConfig,
    /// Halo (once signed in): show sums and senders on the island straight
    /// away. Off: they wait for a click on Show, so a shared screen shows none.
    pub halo_show_amounts: bool,
    /// Keep the System page's charts going while it's closed (a light reading
    /// of the kernel counters once a second), so they're full when it opens.
    /// Only while the System add-on is on ([`Settings::system_history_on`]).
    pub system_history: bool,
    /// Add-ons switched on, by id (`halo_core::addons`). Ids this version
    /// doesn't know are kept, so a newer Halo's choices survive a save.
    pub addons: BTreeMap<String, bool>,
    /// The Prayer times add-on's choices.
    pub prayer: PrayerSettings,
    /// The Caffeine add-on's choices: bedtime, half-life, the limits, the reminder.
    pub caffeine: crate::caffeine::Prefs,
    /// Show over games: while a full-screen app is in front, the island
    /// shows its frame rate, the GPU's load and temperature and the CPU's
    /// load. Turning it on also keeps the island on top of full-screen apps.
    pub game_stats: bool,
    /// Show over games, readout only for a few seconds (when the game comes
    /// to the front, when the frame rate drops sharply, on Alt+Shift+F),
    /// then the island hides and Windows sends the game's frames straight to
    /// the screen. Off (the default), the readout stays while the game is in
    /// front. Its own name: the corner test build wrote `game_readout`
    /// ("peek" as its default) into the files of the people who tried it.
    pub game_peek: bool,
    /// What the readout over games shows beside the GPU's load (the Games
    /// page's switches): the frame rate, the GPU's temperature, the CPU's
    /// load and the CPU's temperature. All on by default.
    pub game_fps: bool,
    pub game_temp: bool,
    pub game_cpu: bool,
    pub game_cpu_temp: bool,
    /// The game screen's refresh rate in Hz, one of [`GAME_HZ`]: the top of
    /// the Games page's frame-rate chart and ring. 0 = Auto, the nearest
    /// common rate above the minute's peak.
    pub game_hz: u16,
    /// The AI tab's choices (its readers are the `studio-usage` crate).
    pub usage: UsageSettings,
    /// The Record page's choices (Halo Island Recorder).
    pub record: RecordSettings,
    /// Notifications' choices: which apps the island shows, and
    /// whether who it's from and the message show at once.
    pub notifications: crate::notifications::NotificationSettings,
    /// The Halo Pro key as typed (`crate::license`). Only a key that checks
    /// out turns Pro on; the file can't turn it on by itself.
    pub pro_key: String,
    /// The key checked out (`sanitized`, Settings › Halo Pro). Not saved.
    #[serde(skip)]
    pub pro: bool,
    /// A license from the license server checked out on this install (the
    /// app sets it from its sealed token, `services::license`). Not saved:
    /// a hand-edited file can't turn Pro on.
    #[serde(skip)]
    pub licensed: bool,
    /// Clipboard: keep what was copied (text, in memory only), 5 items
    /// free, more with Pro (`crate::halo::clip_cap`). Off until switched on:
    /// copied passwords stay out of it unless the person wants a history.
    pub clips: bool,
    /// Drink water: a gentle notice every `water_every_min` (0 = never),
    /// and the day's glasses against `water_goal`.
    pub water_every_min: u32,
    pub water_goal: u8,
    /// The Widgets tab's slots, in order (`crate::halo::Widget`): 2 free,
    /// with Pro one per widget (`crate::halo::widget_slots`).
    pub widgets: Vec<crate::halo::Widget>,
    /// The Today page's news: a preset's name (`crate::news::PRESETS`), or
    /// an http(s) feed address typed into this file. Empty: the first preset.
    pub news_feed: String,
    /// The Countdown widget's day ("2027-01-01") and what it counts to.
    pub countdown_day: String,
    pub countdown_label: String,
    /// The Weather widget's city, picked by hand (None: where the PC is).
    pub weather_city: Option<crate::halo::WeatherCity>,
    /// Halo Pro's theme builder: the Classic island in these colours.
    pub custom_look: Option<crate::halo::CustomLook>,
    /// Halo Pro: settings and the store copied to a folder a sync app
    /// carries between PCs (OneDrive), and read from it at start when newer.
    pub cloud_sync: bool,
    /// Google Calendar (read-only OAuth2) non-secret state (account label, optional client ID).
    #[serde(default)]
    pub gcal: crate::gcal::GcalSettings,
    /// Optional custom folder path watched lazily when the Shelf page opens.
    /// Empty uses the default `Downloads\Halo Island` folder.
    #[serde(default)]
    pub shelf_folder: String,
}

/// What the AI tab shows and whether it gives heads-up notices.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageSettings {
    /// Services the person hid, by key (`studio_usage::ProviderId::key`). Keys this
    /// version doesn't know are kept, so a newer Studio's choices survive a save.
    pub hidden: Vec<String>,
    /// Services shown even when nothing of them is on this computer (the
    /// ones that take a typed key), by key.
    pub added: Vec<String>,
    /// Heads-up notices: a limit getting close, running out or coming back.
    /// Off (the default), the tab reads only while it is open.
    pub notices: bool,
    /// The notice for a limit getting close comes once this much of it is used (percent).
    pub near_pct: u8,
}

impl Default for UsageSettings {
    fn default() -> Self {
        Self { hidden: Vec::new(), added: Vec::new(), notices: false, near_pct: 80 }
    }
}

/// What the Record page records next: its last picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordSettings {
    pub target: crate::recorder::Target,
    pub camera: bool,
    pub microphone: bool,
    pub system_audio: bool,
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self { target: crate::recorder::Target::Screen, camera: false, microphone: true, system_audio: false }
    }
}

impl RecordSettings {
    pub fn inputs(&self) -> crate::recorder::Inputs {
        crate::recorder::Inputs { camera: self.camera, microphone: self.microphone, system_audio: self.system_audio }
    }
}

/// What plays when a prayer's time comes. Saved by name ("adzan", "tone",
/// "silent", "makkah"); a name this version doesn't know (a voice a later
/// one has, or one taken away) loads as the tone, never as an error.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrayerSound {
    /// The add-on's own adzan, Aaqib Azeez's (`addon-sholat-3`).
    Adzan,
    /// The Maghrib adzan at Masjid al-Haram, Makkah (`addons::ADZAN_MAKKAH`,
    /// downloaded when picked).
    Makkah,
    Silent,
    /// A short system tone. Last, so it can be the one any unknown name
    /// loads as (`serde(other)` goes on the last variant).
    #[default]
    #[serde(other)]
    Tone,
}

impl PrayerSound {
    /// An adzan plays (a voice, not the tone or nothing).
    pub fn adzan(self) -> bool {
        matches!(self, PrayerSound::Adzan | PrayerSound::Makkah)
    }

    /// The voice add-on it needs downloaded, if any.
    pub fn voice(self) -> Option<&'static crate::addons::Addon> {
        match self {
            PrayerSound::Makkah => Some(&crate::addons::ADZAN_MAKKAH),
            _ => None,
        }
    }
}

/// Whose prayer times and Hijri dates the add-on follows (Halo Island:
/// places in Malaysia get JAKIM's times; the names keep their ids).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrayerFollow {
    /// Jabatan Kemajuan Islam Malaysia (JAKIM). Settings saved before keep
    /// "kemenag" or "muhammadiyah" here and load as this.
    #[default]
    #[serde(rename = "jakim", alias = "kemenag", alias = "muhammadiyah")]
    Jakim,
}

impl PrayerFollow {
    pub fn calendar(self) -> crate::hijri::Calendar {
        match self {
            PrayerFollow::Jakim => crate::hijri::Calendar::Jakim,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrayerSettings {
    /// The place the times are for: its id in the add-on's place list, or
    /// "w:lat,lng" for a city abroad. None until one is found or picked.
    pub place: Option<String>,
    /// That city abroad as its own few lines (`prayer::World::excerpt`): its
    /// name, country, point and clock, so its times need nothing online.
    pub world_place: Option<String>,
    /// Let Windows' location pick the nearest place, and pick again when the
    /// PC moves. Picking a place by hand turns this off.
    pub follow_location: bool,
    pub sound: PrayerSound,
    /// Minutes before each prayer the island counts down (0 = no countdown).
    pub remind_before_min: u32,
    /// Pause music that is playing when the adzan starts (it stays paused).
    pub pause_music: bool,
    /// JAKIM's times and calendar.
    pub follow: PrayerFollow,
    /// Adzan and Tone playback volume (0.0..=1.0).
    pub volume: f32,
}

impl Default for PrayerSettings {
    fn default() -> Self {
        Self {
            place: None,
            world_place: None,
            follow_location: true,
            sound: PrayerSound::Tone,
            remind_before_min: 10,
            pause_music: true,
            follow: PrayerFollow::Jakim,
            volume: 1.0,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            settings_version: SETTINGS_VERSION,
            last_welcome_version: String::new(),
            theme: Theme::Classic,
            notch_type: NotchType::Notch,
            notch_theme: NotchTheme::Classic,
            idle_style: IdleStyle::Clock,
            use_24h: true,
            mascot: true,
            hover_delay_ms: 220,
            collapse_delay_ms: 0,
            expanded_width: 620.0,
            hide_in_fullscreen: true,
            step_aside: true,
            dock_enabled: false,
            dock_lite_mode: DockLiteMode::Auto,
            dock_theme: DockThemeMode::FollowIsland,
            dock_glass_material: DockGlassMaterial::Dynamic,
            dock_badge_mode: DockBadgeMode::Count,
            dock_icon_size: DockIconSize::Default,
            dock_magnification: true,
            dock_hide_taskbar: true,
            dock_bottom_most: true,
            dock_show_apps: true,
            dock_show_downloads: true,
            dock_show_tray: true,
            dock_pinned: default_dock_pinned(),
            dock_recent: Vec::new(),
            dock_widgets: false,
            dock_widget_items: default_dock_widget_items(),
            dock_widget_position: default_dock_widget_position(),
            dock_widget_offset: None,
            desktop_widgets: Vec::new(),
            monitor: MonitorChoice::Primary,
            island_x: None,
            show_media_activity: true,
            lyrics: true,
            lyrics_pronunciation: true,
            lyrics_offset_ms: 0,
            hud_volume: true,
            hud_power: true,
            hud_bluetooth: true,
            hud_caps: true,
            hud_wifi: true,
            hud_brightness: true,
            hud_mic: true,
            hud_audio_output: true,
            hud_night_light: true,
            hud_power_mode: true,
            hud_dnd: true,
            sounds: true,
            start_page: "media".into(),
            remember_page: true,
            hidden_tabs: Vec::new(),
            tab_order: Vec::new(),
            pomodoro: PomodoroConfig::default(),
            halo_show_amounts: false,
            system_history: true,
            addons: BTreeMap::new(),
            prayer: PrayerSettings::default(),
            caffeine: crate::caffeine::Prefs::default(),
            game_stats: false,
            game_peek: false,
            game_fps: true,
            game_temp: true,
            game_cpu: true,
            game_cpu_temp: true,
            game_hz: 0,
            usage: UsageSettings::default(),
            record: RecordSettings::default(),
            notifications: crate::notifications::NotificationSettings::default(),
            pro_key: String::new(),
            licensed: false,
            pro: false,
            clips: false,
            water_every_min: 0,
            water_goal: 8,
            widgets: vec![crate::halo::Widget::Weather, crate::halo::Widget::Calendar],
            news_feed: String::new(),
            countdown_day: String::new(),
            countdown_label: "Countdown".into(),
            weather_city: None,
            custom_look: None,
            cloud_sync: false,
            gcal: crate::gcal::GcalSettings::default(),
            shelf_folder: String::new(),
        }
    }
}

impl Settings {
    /// Show over games needs the island on top of full-screen apps, so the
    /// two follow each other: turning the readout on picks Stay on top, and
    /// picking Hide afterwards turns the readout off. `before` is the state
    /// the change started from.
    pub fn pair_game_stats(&mut self, before: &Settings) {
        if !(self.game_stats && self.hide_in_fullscreen) {
            return;
        }
        if before.game_stats && !before.hide_in_fullscreen {
            self.game_stats = false;
        } else {
            self.hide_in_fullscreen = false;
        }
    }

    /// Is the add-on `id` switched on?
    pub fn addon_on(&self, id: &str) -> bool {
        self.addons.get(id).copied().unwrap_or(false)
    }

    pub fn set_addon(&mut self, id: &str, on: bool) {
        self.addons.insert(id.to_string(), on);
    }

    /// Whether the download worker keeps add-on `id`'s files: an add-on
    /// switched on, or an adzan voice while Prayer times is on and its Sound
    /// picks that voice (Subuh's own while any voice is picked). Picking
    /// another deletes it again.
    pub fn fetch_on(&self, id: &str) -> bool {
        use crate::addons::{ADZAN_SUBUH, PRAYER_TIMES};
        let prayer = self.addon_on(PRAYER_TIMES.id);
        if id == ADZAN_SUBUH.id {
            return prayer && self.prayer.sound.adzan();
        }
        match self.prayer.sound.voice() {
            Some(v) if v.id == id => prayer,
            _ => crate::addons::VOICES.iter().all(|v| v.id != id) && self.addon_on(id),
        }
    }

    /// The System add-on is on: the System tab shows.
    pub fn system_on(&self) -> bool {
        self.addon_on(crate::addons::SYSTEM.id)
    }

    /// The Widgets add-on is on: the Widgets tab, Drink water and the
    /// clipboard list. Off, none of them runs; their choices are kept.
    pub fn widgets_on(&self) -> bool {
        self.addon_on(crate::addons::WIDGETS.id)
    }

    /// The System page's readings go on while it's closed: its history
    /// switch, and only while System itself is on.
    /// The long history is Halo Pro's.
    pub fn system_history_on(&self) -> bool {
        self.system_on() && self.system_history && self.pro
    }

    /// Has the person never switched the add-on `id` on or off? An add-on
    /// that switches itself on when first needed (Japanese readings) does so
    /// only then: one switched off by hand stays off.
    pub fn addon_unset(&self, id: &str) -> bool {
        !self.addons.contains_key(id)
    }

    /// Screen recorder: on once Halo Island Recorder is `installed`, unless
    /// the person switched it off (installing the recorder is the switch).
    pub fn recorder_on(&self, installed: bool) -> bool {
        installed && self.addons.get(crate::addons::SCREEN_RECORDER.id).copied().unwrap_or(true)
    }

    /// AI usage is on for an account with Studio Pro (`pro`): the AI tab shows
    /// and its readers may run. It comes on with Pro, until switched off.
    pub fn ai_usage_on(&self, pro: bool) -> bool {
        pro && self.addons.get(crate::addons::AI_USAGE.id).copied().unwrap_or(true)
    }

    /// Halo Pro's parts stop without Pro (switched on from the tray, or a key
    /// changed in the file). Returns whether one had to stop.
    pub fn pro_gate(&mut self) -> bool {
        let before = (self.game_stats, self.cloud_sync, self.custom_look.is_some(), self.widgets.len());
        if !self.pro {
            self.game_stats = false;
            self.cloud_sync = false;
            self.custom_look = None;
            self.widgets.retain(|w| !w.pro());
        }
        self.widgets.truncate(crate::halo::widget_slots(self.pro));
        before != (self.game_stats, self.cloud_sync, self.custom_look.is_some(), self.widgets.len())
    }

    /// Themes beyond Classic and Halo stay Halo Pro's: switched on from the
    /// tray or a hand-edited file without Pro, the island keeps Classic.
    /// Returns whether one had to stop.
    pub fn theme_gate(&mut self) -> bool {
        let was = (self.theme, self.notch_type, self.notch_theme);
        if !self.pro {
            if !self.theme.free() {
                self.theme = Theme::Classic;
            }
            if !self.notch_type.free() {
                self.notch_type = NotchType::Notch;
            }
            if !self.notch_theme.free() {
                self.notch_theme = NotchTheme::Classic;
            }
        }
        was != (self.theme, self.notch_type, self.notch_theme)
    }

    /// Apply a legacy coupled [`Theme`] to both `notch_type` and `notch_theme`.
    pub fn set_legacy_theme(&mut self, theme: Theme) {
        self.theme = theme;
        (self.notch_type, self.notch_theme) = theme.split();
    }

    /// Clamp values a user may have hand-edited into nonsense.
    pub fn sanitized(mut self) -> Self {
        // Only untouched old defaults move.
        // v2: hover opens after a 220 ms dwell (140 ms caught pointers on
        // their way to browser tabs).
        if self.settings_version < 2 && self.hover_delay_ms == 140 {
            self.hover_delay_ms = 220;
        }
        // v3: the island closes as soon as the pointer leaves it (the old
        // 380 ms grace read as lag; coming back while it closes reopens it).
        if self.settings_version < 3 && self.collapse_delay_ms == 380 {
            self.collapse_delay_ms = 0;
        }
        // v4: Clipboard history became an add-on, off by default (it left the
        // app after 0.2.8, and its old `clipboard_history` key is dropped on
        // the next save). A Clipboard start page opens Music.
        if self.settings_version < 4 && self.start_page == "clipboard" {
            self.start_page = "media".into();
        }
        // v5: Notifications left the add-ons (it's on wherever Windows lets the
        // copy read notifications, and its chip in Settings' tabs row switches
        // it off). One switched off by hand as an add-on stays off, as a hidden
        // tab. Its old key stays in the file, unread, as keys this version
        // doesn't know do.
        if self.settings_version < 5 && self.addons.get("notifications") == Some(&false) && !self.hidden_tabs.iter().any(|k| k == "notifications") {
            self.hidden_tabs.push("notifications".into());
        }
        // v6 (Halo Island): the mini handle over maximized windows is on;
        // upstream had forced Step aside off in every file since 0.2.6.
        if self.settings_version < 6 {
            self.step_aside = true;
        }
        // v7: Widgets became an add-on, off by default. A file whose drink
        // water reminder or clipboard list was on keeps them, Widgets on.
        if self.settings_version < 7 && (self.water_every_min > 0 || self.clips) && self.addon_unset(crate::addons::WIDGETS.id) {
            self.set_addon(crate::addons::WIDGETS.id, true);
        }
        // v8: separate coupled `theme` into independent `notch_type` and `notch_theme`.
        if self.settings_version < 8
            && self.notch_type == NotchType::Notch
            && self.notch_theme == NotchTheme::Classic
            && self.theme != Theme::Classic
        {
            (self.notch_type, self.notch_theme) = self.theme.split();
        }
        // v9 (v0.3.2): Makkah voice left the Prayer pill picker in favour of the new Adzan MP3.
        if self.settings_version < 9 && self.prayer.sound == PrayerSound::Makkah {
            self.prayer.sound = PrayerSound::Adzan;
        }
        self.settings_version = self.settings_version.max(SETTINGS_VERSION);
        // Halo Island brings Step aside back as the mini handle over
        // maximized windows (`step_aside`), on by default; the key keeps
        // the choice of files that turned it off.
        self.pro = self.licensed || crate::license::valid(&self.pro_key);
        self.pro_gate();
        self.theme_gate();
        self.water_goal = self.water_goal.clamp(1, 20);
        self.water_every_min = self.water_every_min.min(240);
        // Show over games needs the island on top of full-screen apps.
        if self.game_stats {
            self.hide_in_fullscreen = false;
        }
        if !GAME_HZ.contains(&self.game_hz) {
            self.game_hz = 0;
        }
        self.hover_delay_ms = self.hover_delay_ms.min(2000);
        self.lyrics_offset_ms = self.lyrics_offset_ms.clamp(-5000, 5000);
        self.collapse_delay_ms = self.collapse_delay_ms.min(5000);
        self.desktop_widgets.retain(|w| w.kind != "hw_strip");
        self.desktop_widgets.truncate(MAX_DESKTOP_WIDGETS);
        if !self.expanded_width.is_finite() {
            self.expanded_width = 620.0;
        }
        self.expanded_width = self.expanded_width.clamp(480.0, 900.0);
        self.island_x = self.island_x.filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0));
        let p = &mut self.pomodoro;
        p.focus_min = p.focus_min.clamp(1, 180);
        p.short_break_min = p.short_break_min.clamp(1, 60);
        p.long_break_min = p.long_break_min.clamp(1, 120);
        p.long_every = p.long_every.min(12);
        self.prayer.remind_before_min = self.prayer.remind_before_min.min(60);
        if !self.prayer.volume.is_finite() {
            self.prayer.volume = 1.0;
        }
        self.prayer.volume = self.prayer.volume.clamp(0.0, 1.0);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_json_fills_defaults() {
        // An old file's "water" block (the page Health replaced) is ignored.
        let s: Settings = serde_json::from_str(r#"{"idle_style":"eyes","water":{"goal_ml":1500}}"#).unwrap();
        assert_eq!(s.idle_style, IdleStyle::Eyes);
        assert_eq!(s.pomodoro.focus_min, 25);
    }

    #[test]
    fn addons_are_off_until_switched_on_and_unknown_ones_survive() {
        let mut s = Settings::default();
        assert!(!s.addon_on("sholat"));
        s.set_addon("sholat", true);
        assert!(s.addon_on("sholat"));
        // A newer Halo's add-on stays in the file when this one saves it.
        let s: Settings = serde_json::from_str(r#"{"addons":{"sholat":true,"future":true}}"#).unwrap();
        assert!(s.addon_on("sholat"));
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(back.addon_on("future"));
        // Files from before add-ons have none on.
        let old: Settings = serde_json::from_str(r#"{"settings_version":3}"#).unwrap();
        assert!(old.addons.is_empty());
    }

    #[test]
    fn an_addon_switched_off_by_hand_is_no_longer_unset() {
        let mut s = Settings::default();
        assert!(s.addon_unset("ja"));
        s.set_addon("ja", true);
        assert!(!s.addon_unset("ja"));
        s.set_addon("ja", false);
        assert!(!s.addon_unset("ja"), "off by hand: the person's word, kept");
        assert!(!s.addon_on("ja"));
        // It survives a save and a load.
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!back.addon_unset("ja"));
    }

    #[test]
    fn prayer_defaults_follow_location_with_a_tone_ten_minutes_before() {
        let p = Settings::default().prayer;
        assert_eq!((p.place, p.follow_location, p.sound, p.remind_before_min, p.pause_music), (None, true, PrayerSound::Tone, 10, true));
        let s: Settings = serde_json::from_str(r#"{"prayer":{"place":"jakarta","sound":"adzan","remind_before_min":600}}"#).unwrap();
        let s = s.sanitized();
        assert_eq!((s.prayer.place.as_deref(), s.prayer.sound, s.prayer.remind_before_min), (Some("jakarta"), PrayerSound::Adzan, 60));
        // Names saved before the voices load as they were; a voice this
        // version doesn't know (or one taken away) is the tone.
        for (name, sound) in [("adzan", PrayerSound::Adzan), ("tone", PrayerSound::Tone), ("silent", PrayerSound::Silent), ("makkah", PrayerSound::Makkah), ("madinah", PrayerSound::Tone)] {
            let s: Settings = serde_json::from_str(&format!(r#"{{"prayer":{{"sound":"{name}"}}}}"#)).unwrap();
            assert_eq!(s.prayer.sound, sound, "{name}");
        }
        assert_eq!(serde_json::to_string(&PrayerSound::Makkah).unwrap(), r#""makkah""#);
        assert!(PrayerSound::Makkah.adzan() && PrayerSound::Makkah.voice().is_some() && PrayerSound::Adzan.voice().is_none());
        // A voice downloads only while it's picked, with Prayer times on;
        // Subuh's own comes with any adzan.
        use crate::addons::{ADZAN_MAKKAH, ADZAN_SUBUH, PRAYER_TIMES};
        let mut s = Settings::default();
        assert!(!s.fetch_on(ADZAN_MAKKAH.id) && !s.fetch_on(ADZAN_SUBUH.id), "the tone needs nothing");
        s.prayer.sound = PrayerSound::Makkah;
        assert!(!s.fetch_on(ADZAN_MAKKAH.id), "Prayer times is off");
        s.set_addon(PRAYER_TIMES.id, true);
        assert!(s.fetch_on(ADZAN_MAKKAH.id) && s.fetch_on(ADZAN_SUBUH.id) && s.fetch_on(PRAYER_TIMES.id));
        s.prayer.sound = PrayerSound::Adzan;
        assert!(!s.fetch_on(ADZAN_MAKKAH.id) && s.fetch_on(ADZAN_SUBUH.id), "another voice: Makkah's file goes");
        // A hand-edited switch for a voice doesn't fetch it.
        s.set_addon(ADZAN_MAKKAH.id, true);
        assert!(!s.fetch_on(ADZAN_MAKKAH.id));
        assert!(s.prayer.follow_location);
        assert_eq!(s.prayer.follow, PrayerFollow::Jakim, "settings from before the choice follow JAKIM");
        for old in ["kemenag", "muhammadiyah"] {
            let m: Settings = serde_json::from_str(&format!(r#"{{"prayer":{{"follow":"{old}"}}}}"#)).unwrap();
            assert_eq!(m.prayer.follow, PrayerFollow::Jakim);
            assert!(serde_json::to_string(&m).unwrap().contains(r#""follow":"jakim""#));
        }
    }

    #[test]
    fn theme_defaults_to_classic() {
        // Files written before themes existed keep the black island.
        let s: Settings = serde_json::from_str(r#"{"idle_style":"eyes"}"#).unwrap();
        assert_eq!(s.theme, Theme::Classic);
        let s: Settings = serde_json::from_str(r#"{"theme":"halo"}"#).unwrap();
        assert_eq!(s.theme, Theme::Halo);
        let s: Settings = serde_json::from_str(r#"{"theme":"glass"}"#).unwrap();
        assert_eq!(s.theme, Theme::Glass);
        let s: Settings = serde_json::from_str(r#"{"theme":"pill"}"#).unwrap();
        assert_eq!(s.theme, Theme::Pill);
        let s: Settings = serde_json::from_str(r#"{"theme":"diorama"}"#).unwrap();
        assert_eq!(s.theme, Theme::Diorama);
    }

    #[test]
    fn every_theme_is_written_by_its_name_and_read_back() {
        // No `_` arm: a theme added to the enum stops this compiling until
        // it has its name here, and then the loop below asks for it.
        let name = |t: Theme| match t {
            Theme::Classic => "classic",
            Theme::Halo => "halo",
            Theme::Glass => "glass",
            Theme::Pill => "pill",
            Theme::Diorama => "diorama",
        };
        for theme in [Theme::Classic, Theme::Halo, Theme::Glass, Theme::Pill, Theme::Diorama] {
            let s = Settings { theme, ..Settings::default() };
            let j = serde_json::to_string(&s).unwrap();
            assert!(j.contains(&format!(r#""theme":"{}""#, name(theme))), "{theme:?}: {j}");
            let back: Settings = serde_json::from_str(&j).unwrap();
            assert_eq!(back, s, "{theme:?}");
            // It survives the clean-up a loaded file goes through. A Pro
            // theme comes back as Classic without Pro (the theme gate); the
            // file itself keeps what it says.
            if theme.free() {
                assert_eq!(back.sanitized().theme, theme);
            } else {
                assert_eq!(back.sanitized().theme, Theme::Classic, "{theme:?} falls back without Pro");
            }
        }
        // A theme this version doesn't know is not read as another one: the
        // file doesn't parse, and `store::load_json` sets it aside for its
        // backup (or the defaults), as it does a damaged file.
        assert!(serde_json::from_str::<Settings>(r#"{"theme":"snowglobe"}"#).is_err());
    }

    #[test]
    fn migrates_legacy_theme_into_independent_type_and_theme() {
        let cases = [
            ("classic", NotchType::Notch, NotchTheme::Classic),
            ("halo", NotchType::Notch, NotchTheme::Halo),
            ("glass", NotchType::Notch, NotchTheme::Glass),
            ("pill", NotchType::Pill, NotchTheme::Classic),
            ("diorama", NotchType::Pill, NotchTheme::Diorama),
        ];
        for (legacy, want_ty, want_th) in cases {
            let mut s: Settings = serde_json::from_str(&format!(r#"{{"settings_version":7,"theme":"{legacy}"}}"#)).unwrap();
            s.licensed = true;
            let s = s.sanitized();
            assert_eq!((s.notch_type, s.notch_theme), (want_ty, want_th), "{legacy}");
            assert_eq!(s.settings_version, SETTINGS_VERSION);
        }
        // Independent type x theme survives round-trip without overwriting each other.
        let mut s: Settings = serde_json::from_str(r#"{"settings_version":8,"notch_type":"pill","notch_theme":"glass"}"#).unwrap();
        s.licensed = true;
        let s = s.sanitized();
        assert_eq!((s.notch_type, s.notch_theme), (NotchType::Pill, NotchTheme::Glass));
    }

    #[test]
    fn sanitize_clamps() {
        let s = Settings { expanded_width: 5000.0, hover_delay_ms: 99999, ..Default::default() }.sanitized();
        assert_eq!(s.expanded_width, 900.0);
        assert_eq!(s.hover_delay_ms, 2000);
    }

    #[test]
    fn migrates_old_hover_default_once() {
        let s: Settings = serde_json::from_str(r#"{"hover_delay_ms":140}"#).unwrap();
        assert_eq!(s.settings_version, 0);
        let s = s.sanitized();
        assert_eq!((s.hover_delay_ms, s.settings_version), (220, SETTINGS_VERSION));
        // A user's own choice is kept, and a current file isn't touched.
        let s: Settings = serde_json::from_str(r#"{"hover_delay_ms":90}"#).unwrap();
        assert_eq!(s.sanitized().hover_delay_ms, 90);
        let s: Settings = serde_json::from_str(r#"{"settings_version":2,"hover_delay_ms":140}"#).unwrap();
        assert_eq!(s.sanitized().hover_delay_ms, 140);
    }

    #[test]
    fn files_with_clipboard_history_still_load_and_drop_it() {
        // Files from 0.2.8 and before hold the key: it's ignored, and gone after a save.
        let s = serde_json::from_str::<Settings>(r#"{"settings_version":4,"clipboard_history":true,"theme":"halo"}"#).unwrap().sanitized();
        assert_eq!(s.theme, Theme::Halo);
        assert!(!serde_json::to_string(&s).unwrap().contains("clipboard"));
        // A Clipboard start page from before 0.2.7 opens Music.
        let s = serde_json::from_str::<Settings>(r#"{"settings_version":3,"start_page":"clipboard"}"#).unwrap().sanitized();
        assert_eq!((s.start_page.as_str(), s.settings_version), ("media", SETTINGS_VERSION));
    }

    #[test]
    fn system_history_counts_only_while_system_is_on() {
        // Off by default, so nothing reads the counters at rest; its history
        // switch keeps its default for when it is switched on.
        let mut s = Settings::default();
        assert!(!s.system_on() && s.system_history && !s.system_history_on());
        s.set_addon(crate::addons::SYSTEM.id, true);
        assert!(s.system_on() && !s.system_history_on(), "the long history is Halo Pro's");
        s.pro = true;
        assert!(s.system_history_on());
        s.system_history = false;
        assert!(!s.system_history_on());
        // Files from before have no System switch: off.
        let old: Settings = serde_json::from_str(r#"{"settings_version":4,"system_history":true}"#).unwrap();
        assert!(!old.sanitized().system_on());
    }

    #[test]
    fn widgets_is_an_add_on_off_until_switched_on() {
        // Default off; on and off by its switch, through a save.
        let mut s = Settings::default();
        assert!(!s.widgets_on());
        s.set_addon(crate::addons::WIDGETS.id, true);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(back.sanitized().widgets_on(), "on survives a restart");
        s.set_addon(crate::addons::WIDGETS.id, false);
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(!back.sanitized().widgets_on(), "off survives a restart");
        // A file from before: on only where the water reminder or clipboard was.
        let old = |j: &str| serde_json::from_str::<Settings>(j).unwrap().sanitized().widgets_on();
        assert!(!old(r#"{"settings_version":6}"#));
        assert!(old(r#"{"settings_version":6,"water_every_min":60}"#));
        assert!(old(r#"{"settings_version":6,"clips":true}"#));
        // Switched off by hand, or a current file: as it is.
        assert!(!old(r#"{"settings_version":6,"clips":true,"addons":{"widgets":false}}"#));
        assert!(!old(r#"{"settings_version":7,"clips":true}"#));
    }

    #[test]
    fn migrates_old_collapse_grace_once() {
        // Files from 0.1.7 and earlier hold the old 380 ms grace.
        let s = serde_json::from_str::<Settings>(r#"{"settings_version":2,"collapse_delay_ms":380}"#).unwrap().sanitized();
        assert_eq!((s.collapse_delay_ms, s.settings_version), (0, SETTINGS_VERSION));
        let s = serde_json::from_str::<Settings>(r#"{"collapse_delay_ms":380,"hover_delay_ms":140}"#).unwrap().sanitized();
        assert_eq!((s.collapse_delay_ms, s.hover_delay_ms), (0, 220));
        // A grace the user chose is kept, a current file isn't touched, and 0 stays 0.
        let s: Settings = serde_json::from_str(r#"{"settings_version":2,"collapse_delay_ms":600}"#).unwrap();
        assert_eq!(s.sanitized().collapse_delay_ms, 600);
        let s: Settings = serde_json::from_str(r#"{"settings_version":3,"collapse_delay_ms":380}"#).unwrap();
        assert_eq!(s.sanitized().collapse_delay_ms, 380);
        assert_eq!(Settings::default().sanitized().collapse_delay_ms, 0);
        // A file from a newer Halo keeps its version.
        let s: Settings = serde_json::from_str(r#"{"settings_version":9}"#).unwrap();
        assert_eq!(s.sanitized().settings_version, 9);
    }

    #[test]
    fn game_stats_and_full_screen_choice_follow_each_other() {
        // The default hides the island over full-screen apps; turning the
        // readout on keeps it on top instead.
        let before = Settings::default();
        let mut s = Settings { game_stats: true, ..before.clone() };
        s.pair_game_stats(&before);
        assert!(s.game_stats && !s.hide_in_fullscreen);
        // Picking Hide afterwards turns the readout off.
        let before = s.clone();
        let mut s = Settings { hide_in_fullscreen: true, ..before.clone() };
        s.pair_game_stats(&before);
        assert!(!s.game_stats && s.hide_in_fullscreen);
        // Stay on top alone, and the readout off, change nothing.
        let before = Settings { hide_in_fullscreen: false, ..Settings::default() };
        let mut s = before.clone();
        s.pair_game_stats(&before);
        assert_eq!(s, before);
        // A hand-edited file with both on keeps the readout, when changed
        // and when loaded.
        let mut s = Settings { game_stats: true, ..Settings::default() };
        s.pair_game_stats(&Settings::default());
        assert!(s.game_stats && !s.hide_in_fullscreen);
        // The readout is Halo Pro's: with the key, as before.
        let s: Settings = serde_json::from_str(r#"{"game_stats":true,"hide_in_fullscreen":true,"pro_key":"HALO-2026-KOLIJI-9F4C-77B1"}"#).unwrap();
        let s = s.sanitized();
        assert!(s.game_stats && !s.hide_in_fullscreen);
    }

    #[test]
    fn the_readout_stays_unless_peeks_are_picked() {
        // Files from 0.2.0 and before, and from the corner test build (its
        // "peek" was its default, not a choice), get the readout that stays.
        for old in [r#"{"game_stats":true}"#, r#"{"game_stats":true,"game_readout":"peek"}"#, r#"{"game_readout":"corner"}"#] {
            let s: Settings = serde_json::from_str(old).unwrap();
            assert!(!s.game_peek, "{old}");
        }
        let s: Settings = serde_json::from_str(r#"{"game_stats":true,"game_peek":true}"#).unwrap();
        assert!(s.game_peek);
        // Older files show all three, on Auto; a rate not offered goes back to Auto.
        assert!(s.game_fps && s.game_temp && s.game_cpu && s.game_cpu_temp && s.game_hz == 0);
        let s: Settings = serde_json::from_str(r#"{"game_hz":144}"#).unwrap();
        assert_eq!(s.sanitized().game_hz, 144);
        let s: Settings = serde_json::from_str(r#"{"game_hz":59}"#).unwrap();
        assert_eq!(s.sanitized().game_hz, 0);
    }

    #[test]
    fn the_island_sits_in_the_middle_until_dragged() {
        assert_eq!(Settings::default().island_x, None);
        // Files from before the drag, and hand-edited ones, stay on screen.
        let old: Settings = serde_json::from_str(r#"{"settings_version":4}"#).unwrap();
        assert_eq!(old.sanitized().island_x, None);
        let far: Settings = serde_json::from_str(r#"{"island_x":3.5}"#).unwrap();
        assert_eq!(far.sanitized().island_x, Some(1.0));
        let moved: Settings = serde_json::from_str(r#"{"island_x":0.8}"#).unwrap();
        assert_eq!(moved.sanitized().island_x, Some(0.8));
    }

    #[test]
    fn the_mini_handle_is_on_and_a_halo_file_keeps_its_choice() {
        assert!(Settings::default().step_aside);
        // Upstream files had it forced off: Halo turns it on once.
        let old: Settings = serde_json::from_str(r#"{"settings_version":5,"step_aside":false}"#).unwrap();
        assert!(old.sanitized().step_aside);
        let off: Settings = serde_json::from_str(r#"{"settings_version":6,"step_aside":false}"#).unwrap();
        assert!(!off.sanitized().step_aside);
    }

    #[test]
    fn pro_comes_only_from_the_key_and_its_parts_stop_without_it() {
        let s: Settings = serde_json::from_str(r#"{"pro":true,"game_stats":true,"cloud_sync":true}"#).unwrap();
        let s = s.sanitized();
        assert!(!s.pro && !s.game_stats && !s.cloud_sync, "the file can't turn Pro on");
        let mut s = Settings { pro_key: "HALO-2026-KOLIJI-9F4C-77B1".into(), game_stats: true, ..Settings::default() };
        s = s.sanitized();
        assert!(s.pro && s.game_stats && !s.hide_in_fullscreen);
        let j = serde_json::to_string(&s).unwrap();
        assert!(!j.contains(r#""pro":"#), "the flag isn't saved, the key is: {j}");
        assert!(serde_json::from_str::<Settings>(&j).unwrap().sanitized().pro, "it persists through the key");
        // Free keeps two widget slots, Pro's own widgets go.
        let w: Settings = serde_json::from_str(r#"{"widgets":["weather","world_clock","calendar","moon"]}"#).unwrap();
        assert_eq!(w.sanitized().widgets, vec![crate::halo::Widget::Weather, crate::halo::Widget::Calendar]);
    }

    #[test]
    fn every_monitor_choice_round_trips() {
        for m in [MonitorChoice::Primary, MonitorChoice::Cursor, MonitorChoice::Secondary, MonitorChoice::All] {
            let s = Settings { monitor: m, ..Settings::default() };
            let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
            assert_eq!(back.monitor, m);
        }
    }

    #[test]
    fn the_ai_tab_hides_nothing_and_keeps_notices_off_until_asked() {
        let u = Settings::default().usage;
        assert_eq!(u, UsageSettings { hidden: vec![], added: vec![], notices: false, near_pct: 80 });
        // Files from before the AI tab, and a hand-written half, fill the rest.
        let old: Settings = serde_json::from_str(r#"{"settings_version":4}"#).unwrap();
        assert_eq!(old.usage, u);
        let s: Settings = serde_json::from_str(r#"{"usage":{"notices":true,"hidden":["codex","future"]}}"#).unwrap();
        assert!(s.usage.notices && s.usage.added.is_empty());
        assert_eq!(s.usage.near_pct, 80);
        // A newer Studio's service stays hidden when this one saves the file.
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.usage.hidden, ["codex", "future"]);
    }

    #[test]
    fn notifications_switched_off_as_an_add_on_stays_off() {
        // Until 0.2.24 Notifications was an add-on, off by default. One switched
        // off by hand stays off, as a hidden tab.
        let s = serde_json::from_str::<Settings>(r#"{"settings_version":4,"addons":{"notifications":false,"sholat":true}}"#).unwrap().sanitized();
        assert_eq!(s.hidden_tabs, ["notifications"]);
        assert!(s.addon_on("sholat"));
        // Switched on, or never touched: on, like everyone's now.
        for file in [r#"{"settings_version":4,"addons":{"notifications":true}}"#, r#"{"settings_version":4}"#] {
            let s = serde_json::from_str::<Settings>(file).unwrap().sanitized();
            assert!(s.hidden_tabs.is_empty(), "{file}");
        }
        // Once only: after that, the tabs row is its switch.
        let s = serde_json::from_str::<Settings>(r#"{"settings_version":5,"addons":{"notifications":false}}"#).unwrap().sanitized();
        assert!(s.hidden_tabs.is_empty());
    }

    #[test]
    fn every_tab_shows_until_hidden() {
        assert!(Settings::default().hidden_tabs.is_empty());
        // Files from before, and a newer Studio's tab, which stays hidden
        // when this one saves the file.
        let old: Settings = serde_json::from_str(r#"{"settings_version":4}"#).unwrap();
        assert!(old.hidden_tabs.is_empty());
        let s: Settings = serde_json::from_str(r#"{"hidden_tabs":["today","future"]}"#).unwrap();
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.hidden_tabs, ["today", "future"]);
    }

    #[test]
    fn halo_mascot_is_on_until_switched_off_and_the_choice_persists() {
        assert!(Settings::default().mascot);
        // Files from before the switch get it on.
        let old: Settings = serde_json::from_str(r#"{"settings_version":5}"#).unwrap();
        assert!(old.sanitized().mascot);
        let off = Settings { mascot: false, ..Settings::default() };
        let j = serde_json::to_string(&off).unwrap();
        assert!(j.contains(r#""mascot":false"#), "{j}");
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert!(!back.sanitized().mascot);
    }

    #[test]
    fn roundtrip() {
        let s = Settings::default();
        let j = serde_json::to_string_pretty(&s).unwrap();
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn record_choices_default_and_round_trip() {
        // Files from before the Record page get its defaults: this screen, the microphone.
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.record, RecordSettings::default());
        assert_eq!(s.record.inputs(), crate::recorder::Inputs { camera: false, microphone: true, system_audio: false });
        let mut s = Settings::default();
        s.record = RecordSettings { target: crate::recorder::Target::Area, camera: true, microphone: false, system_audio: true };
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains(r#""record":{"target":"area","camera":true,"microphone":false,"system_audio":true}"#), "{j}");
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back.record, s.record);
    }

    #[test]
    fn v031_settings_migrate_cleanly_to_v032() {
        let v031_json = r#"{
            "settings_version": 8,
            "notch_type": "pill",
            "notch_theme": "glass",
            "idle_style": "status",
            "use_24h": false,
            "expanded_width": 700.0,
            "dock_enabled": true,
            "dock_pinned": ["notepad.exe"],
            "hidden_tabs": ["today"],
            "prayer": {
                "sound": "makkah",
                "remind_before_min": 10
            }
        }"#;
        let s: Settings = serde_json::from_str::<Settings>(v031_json).unwrap().sanitized();
        assert_eq!(s.settings_version, SETTINGS_VERSION);
        assert!(!s.use_24h);
        assert_eq!(s.expanded_width, 700.0);
        assert_eq!(s.dock_pinned, vec!["notepad.exe"]);
        assert_eq!(s.hidden_tabs, vec!["today"]);
        assert_eq!(s.prayer.sound, PrayerSound::Adzan);
        assert_eq!(s.prayer.remind_before_min, 10);
        assert_eq!(s.prayer.volume, 1.0);
        assert_eq!(s.dock_lite_mode, DockLiteMode::Auto);
        assert!(s.hud_audio_output && s.hud_night_light && s.hud_power_mode && s.hud_dnd);
    }
}
