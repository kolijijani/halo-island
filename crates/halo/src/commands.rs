//! Side effects requested by pages; executed by the app after each frame.

use crate::pages::PageKind;
use studio_usage::ProviderId;

#[derive(Clone, Debug, PartialEq)]
pub enum MediaCmd {
    PlayPause,
    Next,
    Prev,
    /// Seek to absolute position in seconds.
    Seek(f64),
    /// The pointer reached the progress bar or the back button: get ready
    /// (Apple Music's own controls are looked up before the press, not during it).
    Prepare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// Gentle chime (timer finished, reminder).
    Chime,
    /// Short tick (button feedback) — currently unused.
    #[allow(dead_code)]
    Tick,
}

/// Phone drop (the Shelf's phone panel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhoneCmd {
    /// Start it (or try again after an error).
    Open,
    /// Stop it; files still coming in are dropped.
    Close,
    /// Answer the phone's question.
    Answer { id: u64, accept: bool },
}

/// PC-to-PC LAN Beam (the Shelf's Beam panel; `services::lan_beam`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BeamCmd {
    Open,
    Close,
    SendClipboard { ip: String, port: u16, peer_name: String },
    SendShelf { ip: String, port: u16, peer_name: String },
    Answer { id: u64, accept: bool },
}

/// Paired phones (also in the Shelf's phone panel; `services::pairdrop`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairCmd {
    /// Show a pairing QR code in the panel.
    Begin,
    /// Back to the same-Wi-Fi code (a pairing code stops working).
    Back,
    /// Show the paired phones.
    List,
    /// Forget a paired phone (by its room on the meeting server).
    Remove(String),
}

/// Requests for the Halo worker (`services::halo`).
#[derive(Clone, Debug, PartialEq)]
pub enum HaloCmd {
    /// Ask for a sign-in code to show. No page offers it since Today
    /// became the news (0.2.31); a copy signed in before keeps its link.
    #[allow(dead_code)]
    SignIn,
    /// A Pro add-on's page, or Add-ons, opened: whether the account has
    /// Studio Pro, now (unless just asked).
    CheckPro,
}

/// Requests for Notifications (`services::notifications`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyCmd {
    /// Ask Windows to let the island read notifications (its question).
    Ask,
    /// Look again at what Windows allows: the page opened, and the person
    /// may have changed it in Windows' settings meanwhile.
    Check,
    /// Open Windows' settings for which apps may read notifications.
    OpenWindowsSettings,
}

/// What the AI tab asks for. Hide and Show change `settings.usage`; the rest
/// go to its worker (`services::usage`).
#[derive(Clone, PartialEq)]
pub enum UsageCmd {
    /// Read every service now.
    Refresh,
    /// Keep a key typed for a service, sealed (DPAPI / the keychain), under
    /// its secret name (`usage::KeyAsk::secret`).
    SetKey { secret: &'static str, key: String },
    /// Forget a typed key.
    ClearKey(&'static str),
    /// Start a service's own sign-in on this computer (Claude Code's
    /// `claude auth login`, or the Claude app): `studio_usage::claude::sign_in`.
    SignIn(ProviderId),
    /// Take a service's card off the tab.
    Hide(ProviderId),
    /// Put it back, even when nothing of it is on this computer (a service
    /// that takes a typed key).
    Show(ProviderId),
}

/// Never shows a typed key (a command may end up in the log).
impl std::fmt::Debug for UsageCmd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UsageCmd::Refresh => f.write_str("Refresh"),
            UsageCmd::SetKey { secret, .. } => write!(f, "SetKey({secret})"),
            UsageCmd::ClearKey(secret) => write!(f, "ClearKey({secret})"),
            UsageCmd::SignIn(id) => write!(f, "SignIn({})", id.key()),
            UsageCmd::Hide(id) => write!(f, "Hide({})", id.key()),
            UsageCmd::Show(id) => write!(f, "Show({})", id.key()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Redeem a Halo Pro code with the license server (`services::license`).
    RedeemLicense(String),
    /// Forget this install's license (Deactivate).
    ForgetLicense,
    Media(MediaCmd),
    /// Open a file/folder with its default handler.
    OpenPath(String),
    /// Show a file in Explorer.
    RevealPath(String),
    /// Begin an OLE drag of these paths out of the island.
    DragOut(Vec<String>),
    /// Lazily scan the Shelf folder (`settings.shelf_folder` or `Downloads\Halo Island`)
    /// for files added from the PC.
    ScanShelfFolder,
    /// Open a folder picker to change the Shelf folder path.
    PickShelfFolder,
    /// Request a thumbnail for a shelf item (async; arrives as `AppEvent::ShelfThumb`).
    LoadThumb(String),
    /// Give the island keyboard focus for a text field.
    #[allow(dead_code)]
    FocusText,
    /// The Script page's Paste: the clipboard's text, line breaks kept,
    /// becomes the script.
    ScriptPaste,
    /// The Script page's Record: Halo Island Recorder records the screen
    /// the island is on (`services::recorder`).
    RecordScreen,
    /// The Record page's Record: a recording of `settings.record`'s target
    /// with its camera, microphone and system sound (`services::recorder`).
    Record,
    /// Pause, resume or stop the recording under way (the Record page).
    RecordPause,
    RecordResume,
    RecordStop,
    /// Drop keyboard focus.
    BlurText,
    /// Persist `AppState::store` soon.
    SaveStore,
    /// Persist `AppState::settings` now (after a page toggled a setting).
    SaveSettings,
    /// Open the Settings window, or bring it forward (the gear, Windows).
    OpenSettings,
    /// Open the island on its What's New sheet (Settings window's button).
    ShowWhatsNew,
    SetPage(PageKind),
    /// Keep the island open even when the cursor leaves.
    SetPinned(bool),
    Collapse,
    Play(Sound),
    /// Open a URL in the default browser.
    OpenUrl(String),
    /// Update to the version the update file offers: install it (Windows,
    /// once its Setup is downloaded), or its release page or DMG.
    Update,
    /// Install it the next time the app starts (Windows).
    InstallOnNextStart,
    /// Settings' Check now: read the update file now, as the menu's Check
    /// for updates… does (`AppState::update.said` takes the answer).
    CheckForUpdates,
    /// Start with Windows on or off (the Settings page's switch).
    SetAutostart(bool),
    /// Request an app's icon for the System page (arrives in `AppState::app_icons`).
    LoadAppIcon(String),
    /// Show over games: find out whether Windows lets Halo read frames
    /// (the answer lands in `AppState::game.access`).
    CheckFps,
    /// Show over games: ask Windows once for the right to read frames.
    AllowFps,
    /// One-click download & silent install of signed PawnIO CPU temp driver + module.
    InstallPawnIo,
    /// Open the in-app bug/crash report dialog (Windows).
    OpenBugReport,
    Phone(PhoneCmd),
    Pair(PairCmd),
    /// Get one of Prayer times' online city files ("ed", "near/55_-5"; the
    /// answer: `AppEvent::Cities`).
    GetCities(String),
    /// "…" at the end of a crowded tab row: these tabs, in a menu.
    #[allow(dead_code)]
    TabMenu(Vec<PageKind>),
    /// User's choice on the in-app license conflict modal.
    LicenseConflictChoice { take_over: bool, code: Option<String> },
    /// "Use my location" pressed: ask Windows (or macOS) where the PC is now,
    /// whatever the last answer was (`AppEvent::Located`).
    Locate,
    /// Notifications.
    Notify(NotifyCmd),
    /// PC-to-PC LAN Beam (`services::lan_beam`).
    Beam(BeamCmd),
    Usage(UsageCmd),
    /// The Downloads page (`pages::downloads`).
    Download(DownloadCmd),
    /// Halo's clipboard list: put this item back on the clipboard.
    ClipBack(String),
    /// Prayer times' Sound: play the picked voice now, once, on the adzan's
    /// own one-at-a-time player; again stops it.
    PreviewAdzan,
    /// Settings › Pop-ups: show a live preview of this pop-up on the island.
    PreviewHud(crate::state::HudKind),
    /// Notch power menu: run a system power action via `services::power`.
    Power(PowerAction),
    /// Switch active Windows power plan (Saver / Balanced / High Performance).
    SetPowerPlan(PowerPlan),
    /// 1-Click Device Cleaner (`services::cleaner`).
    CleanDevice,
    /// Live Google Translate request (`services::translate`).
    Translate { req_id: u64, text: String, sl: String, tl: String },
    /// On-demand Email Rephrase/Generate request (`services::email`).
    EmailRun { req_id: u64, mode: crate::state::EmailMode, tone: crate::state::EmailTone, text: String },
    /// Connect Google Calendar via loopback OAuth2 PKCE (`services::gcal`).
    GcalConnect,
    /// Disconnect Google Calendar and delete the local DPAPI token.
    GcalDisconnect,
    /// Force-refresh Google Calendar events now.
    GcalRefresh,
}

/// Standard Windows power plans selectable from the power popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerPlan {
    Saver,
    Balanced,
    High,
}

impl PowerPlan {
    pub const fn short_label(self) -> &'static str {
        match self {
            PowerPlan::Saver => "Saver",
            PowerPlan::Balanced => "Balanced",
            PowerPlan::High => "High",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            PowerPlan::Saver => "Power Saver",
            PowerPlan::Balanced => "Balanced",
            PowerPlan::High => "High Performance",
        }
    }
}

/// System power actions offered by the notch power menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    Shutdown,
    Restart,
    Sleep,
    Lock,
}

impl PowerAction {
    /// Destructive actions ask for confirmation before running.
    pub const fn needs_confirm(self) -> bool {
        matches!(self, PowerAction::Shutdown | PowerAction::Restart)
    }

    pub const fn label(self) -> &'static str {
        match self {
            PowerAction::Shutdown => "Shut down",
            PowerAction::Restart => "Restart",
            PowerAction::Sleep => "Sleep",
            PowerAction::Lock => "Lock",
        }
    }

    pub const fn confirm_prompt(self) -> &'static str {
        match self {
            PowerAction::Shutdown => "Shut down this PC?",
            PowerAction::Restart => "Restart this PC?",
            PowerAction::Sleep => "Put this PC to sleep?",
            PowerAction::Lock => "Lock this PC?",
        }
    }
}

/// What the Downloads page asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum DownloadCmd {
    /// Download `url`'s video or sound.
    Start { url: String, mode: halo_core::ytdlp::Mode },
    /// Stop a download; one still waiting its turn leaves the list (Cancel).
    Stop(u64),
    /// Take a finished, failed or stopped job off the list.
    Remove(u64),
    ClearDone,
    /// Open the finished file, or show it in its folder.
    Open(u64),
    Reveal(u64),
    /// Put the clipboard's link in the page's link field.
    PasteLink,
}
