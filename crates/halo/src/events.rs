//! Messages from service threads to the UI thread.
//!
//! Services hold an [`EventSink`]. `send` pushes onto an mpsc channel and posts
//! `WM_APP_EVENT` to the island window; the UI thread drains the channel.

use crate::gfx::Image;
use crate::state::{MediaSession, PowerState};
use halo_core::lrc::Lyrics;
use halo_core::halo_account::{Activity, Arrival, Bill};
use halo_core::romanize::Ruby;
use halo_core::timeline::Timeline;
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_EVENT: u32 = WM_APP + 1;
pub const WM_APP_FRAME: u32 = WM_APP + 2;
pub const WM_APP_TRAY: u32 = WM_APP + 3;
pub const WM_APP_APPBAR: u32 = WM_APP + 4;
pub const WM_APP_DOCK_CLICK: u32 = WM_APP + 5;
pub const WM_APP_DOCK_WIN_KEY: u32 = WM_APP + 6;

/// An HWND that can cross threads (only used for PostMessage).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SendHwnd(pub isize);
unsafe impl Send for SendHwnd {}
unsafe impl Sync for SendHwnd {}

impl SendHwnd {
    pub fn new(h: HWND) -> Self {
        Self(h.0 as isize)
    }
    pub fn hwnd(self) -> HWND {
        HWND(self.0 as *mut core::ffi::c_void)
    }
}

#[derive(Clone)]
pub struct EventSink {
    tx: Sender<AppEvent>,
    hwnd: SendHwnd,
}

impl EventSink {
    pub fn new(tx: Sender<AppEvent>, hwnd: SendHwnd) -> Self {
        Self { tx, hwnd }
    }

    pub fn send(&self, ev: AppEvent) {
        if self.tx.send(ev).is_ok() {
            unsafe {
                let _ = PostMessageW(self.hwnd.hwnd(), WM_APP_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }

    #[allow(dead_code)]
    pub fn hwnd(&self) -> SendHwnd {
        self.hwnd
    }
}

/// What Apple Music said about the user's token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppleMusicStatus {
    /// The token works; Apple's synced lyrics come first from now on.
    Accepted,
    /// Apple refuses the token (expired, signed out, copied wrong).
    Rejected,
    /// Apple couldn't be reached to check; lookups will try again.
    Unreachable,
    /// The token works, but the account gets no lyrics (no subscription?).
    NoAccess,
}

#[derive(Clone, Debug)]
pub enum LyricsResult {
    /// `ruby`: each line's pieces with their readings (empty = none needed).
    /// `wants_ja_readings`: kanji went unread for want of the Japanese
    /// readings add-on (`services::romanize::Pronounced`).
    Found { lyrics: Lyrics, source: String, ruby: Vec<Vec<Ruby>>, wants_ja_readings: bool },
    /// The song is marked instrumental (no words to show).
    Instrumental,
    NotFound,
    Error(String),
}

/// What the Halo worker reports (`services::halo`).
#[derive(Clone, Debug)]
pub enum HaloEvent {
    /// The sign-in saved on this PC was found at start (no notice).
    Restored { account: String },
    /// A sign-in code to show, the halo.app address that takes it, and how long it lasts.
    Connecting { code: String, url: String, expires_in_s: u64 },
    Connected { account: String },
    /// Signing in stopped without a key: `expired`, `denied`, `offline` or `other`.
    ConnectFailed(String),
    /// Money that just arrived or went out by itself (oldest first).
    Money { arrived: Vec<Arrival> },
    /// The last 7 days of transactions, for the Halo page (while it's open).
    Activity(Activity),
    /// Asked again while the page is open: nothing changed.
    ActivityChecked,
    /// Bills due in the next 30 days, and the server's today (YYYY-MM-DD).
    Bills { today: String, bills: Vec<Bill> },
    /// Whether the account has Studio Pro (a server from before Pro: no).
    Pro(bool),
    /// Signed out by the server (disconnected in halo.app).
    Disconnected { by_server: bool },
}

pub enum AppEvent {
    /// The current media session changed (None = nothing playing / no session).
    Media(Option<MediaSession>),
    /// Only the timeline/playback state of the current track changed.
    MediaTimeline { track_key: String, timeline: Timeline },
    /// Album art finished decoding for a track.
    MediaArt { track_key: String, art: Option<Image> },
    Lyrics { track_key: String, result: LyricsResult },
    /// The outcome of checking or using the user's Apple Music token.
    AppleMusic(AppleMusicStatus),
    /// Master volume changed (0..=1).
    Volume { level: f32, muted: bool },
    /// Default microphone mute state changed (`services::audio`).
    Mic { muted: bool },
    /// Screen brightness changed (0..=1; `services::power`).
    Brightness { level: f32 },
    Power(PowerState),
    Bluetooth { name: String, connected: bool, battery: Option<u8>, audio: bool },
    /// Initial already-connected Bluetooth audio device discovered silently at startup.
    BluetoothSeed { name: String, battery: Option<u8> },
    /// Snapshot of all connected Bluetooth devices reporting a battery level `(name, percent, kind)`.
    BluetoothBatteries(Vec<(String, u8, u8)>),
    /// Wi-Fi joined, left or another network (`services::network`).
    Wifi(halo_core::popups::Wifi),
    /// Background USB safe-eject finished (`services::usb`).
    UsbEjected { letter: char, ok: bool, err: Option<String> },
    /// A full-screen app took over (or left) the island's monitor. `true` is
    /// sent again when another window comes to the foreground while the
    /// monitor stays full-screen, so the island can be raised back on top.
    Fullscreen(bool),
    /// Another window came to the foreground on a monitor that isn't
    /// full-screen. It may have made itself topmost and now cover the island.
    Foreground,
    /// Running top-level windows changed (`services::dock_apps`, only active while Bottom Dock is on).
    DockAppsChanged,
    /// A top-level window was minimized natively (e.g. titlebar `_` button or `Win+Down`).
    /// Carries an optional pre-captured `(Image, [left, top, right, bottom])` taken before it went iconic.
    DockWindowMinimizing { hwnd: isize, capture: Option<(Image, [i32; 4])> },
    /// Step aside: the app windows at the top edge of the island's monitor
    /// changed (a browser maximized or restored, a window snapped or dragged
    /// to the top). Screen pixels (left, top, right, bottom), each clipped
    /// to the thin band along the edge.
    TopWindows(Vec<[i32; 4]>),
    /// Files dropped on the island.
    ShelfAdd(Vec<String>),
    /// User chose a new custom Shelf folder from the picker dialog.
    ShelfFolderPicked(String),
    /// Files are being dragged over the island (true) or left (false).
    DragHover(bool),
    ShelfThumb { path: String, image: Option<Image> },
    /// The System page's latest reading and the minute behind it
    /// (`services::sysmon`, each second while the page is open).
    System(Box<halo_core::sysmon::Monitor>),
    /// Show over games: whether Windows lets Halo read frames (a check, or
    /// the one-time OK's outcome).
    FpsAccess(crate::state::FpsAccess),
    /// Outcome of one-click PawnIO CPU temperature sensor setup (`Ok(true)` = reboot needed).
    PawnIoInstalled(Result<bool, String>),
    /// Phone drop's server: a phone opened the page, asked, sent, gave up.
    Phone(halo_core::phonedrop::Event),
    /// PC-to-PC LAN Beam (`services::lan_beam`).
    #[cfg(windows)]
    Beam(crate::services::lan_beam::BeamEvent),
    /// Paired phones: pairing done, the list changed, files from a phone.
    Paired(halo_core::pairdrop::MeetEvent),
    Halo(HaloEvent),
    /// Where an add-on's files stand (`services::addons`).
    Addon { id: &'static str, status: halo_core::addons::Status },
    /// What the update file said (`services::update`).
    Update(crate::services::update::UpdateEvent),
    /// Where Windows says the PC is (`services::location`), for prayer times.
    Located(crate::services::location::Located),
    /// One of prayer times' online city files (`services::cities`).
    Cities { file: String, got: Result<halo_core::prayer::World, halo_core::net::Failure> },
    /// A Halo Pro code redeemed, or why not (`services::license`).
    License(crate::services::license::Redeemed),
    /// The status look: whether the license on `seat` still
    /// holds this install's seat (`services::license::standing_job`).
    LicenseStanding { seat: Option<u32>, standing: halo_core::license::Standing },
    /// User's choice on the license conflict prompt (`services::license::prompt_conflict`).
    LicenseConflictChoice { take_over: bool, code: Option<String> },
    /// The Today page's news (`services::news`).
    News(Result<halo_core::news::News, halo_core::net::Failure>),
    /// Google Calendar OAuth2 & event updates (`services::gcal`).
    Gcal(crate::services::gcal::GcalEvent),
    /// The Weather widget's reading (`services::weather`).
    Weather(Result<halo_core::halo::Weather, halo_core::net::Failure>),
    /// Where the internet address says the PC is, for the Weather widget
    /// (`services::weather::locate_by_ip`).
    WeatherPlace(Result<halo_core::halo::WeatherCity, halo_core::net::Failure>),
    /// The Stocks page's prices, names and years (`services::stocks`).
    Stocks(crate::services::stocks::StocksEvent),
    /// One of yt-dlp's lines for download `id` (`services::downloader`).
    Download { id: u64, line: halo_core::ytdlp::Line },
    /// yt-dlp for download `id` ended (`ok`: it exited with 0).
    DownloadEnded { id: u64, ok: bool },
    /// Notifications: what Windows allows, and new notifications
    /// (`services::notifications`).
    Notify(crate::services::notifications::NotifyEvent),
    /// The AI tab's readings, typed keys and heads-up notices (`services::usage`).
    Usage(crate::services::usage::UsageEvent),
    /// The adzan finished playing, or couldn't play on.
    AdzanEnded,
    /// Start with Windows is on (true) or off, read for the Settings page.
    Autostart(bool),
    /// Free-form log line from a service thread.
    #[allow(dead_code)]
    Log(String),
    /// The Glass theme's screen copy has new pixels (or stopped).
    Backdrop,
    /// Live progress line from 1-Click Device Cleaner.
    CleanerStep(String),
    /// 1-Click Device Cleaner finished with total freed bytes.
    Cleaned(u64),
    /// Background pre-sampled window thumbnail for zero-latency Dock Genie & hover preview.
    DockWindowThumb { hwnd: isize, capture: (Image, [i32; 4]) },
    WidgetOptimizeDone { freed_mb: u64 },
    /// Folder chosen via native folder picker to pin to the Dock (`folder:<path>`).
    DockPinFolder(String),
    /// Live translation result `(translated_text, detected_source_lang)`.
    Translated { req_id: u64, result: Result<(String, Option<String>), String> },
    EmailDone { req_id: u64, result: Result<String, String> },
}
