//! Background services. Each one reports to the UI thread through an
//! [`EventSink`]; a failing service is logged and skipped, never fatal.

pub mod addons;
pub mod adzan;
pub mod applemusic;
pub mod applemusic_ui;
pub mod audio;
pub mod backdrop;
pub mod bluetooth;
pub mod clipboard;
pub mod cleaner;
pub mod dock_apps;
#[cfg(windows)]
pub mod tray_host;
pub mod email;
pub mod translate;
pub mod frames;
pub mod fullscreen;
pub mod cities;
pub mod downloader;
#[cfg(test)]
mod downloader_live;
pub mod http;
pub mod imaging;
pub mod location;
pub mod license;
pub mod lyrics;
pub mod media;
pub mod net;
pub mod network;
pub mod news;
pub mod halo_account;
pub mod pairdrop;
pub mod phonedrop;
#[cfg(windows)]
pub mod lan_beam;
pub mod power;
#[cfg(windows)]
pub mod privacy;
pub mod psu;
#[cfg(windows)]
pub mod usb;
pub mod recorder;
pub mod romanize;
#[cfg(test)]
mod romanize_compare;
pub mod secret;
pub mod sound;
pub mod notifications;
pub mod stocks;
pub mod sysmon;
pub mod system_pickers;
pub mod update;
pub mod usage;
pub mod weather;

use crate::commands::{MediaCmd, HaloCmd, UsageCmd};
use crate::events::EventSink;
use crate::state::MediaSession;
use halo_core::geom::Color;
use halo_core::settings::Settings;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};

pub struct Services {
    media: Option<media::MediaService>,
    lyrics: Option<lyrics::LyricsService>,
    audio: Option<audio::AudioService>,
    _bluetooth: Option<bluetooth::BluetoothService>,
    _network: Option<network::NetworkWatcher>,
    #[cfg(windows)]
    _privacy: Option<privacy::PrivacyWatcher>,
    fullscreen: Option<fullscreen::FullscreenWatcher>,
    halo_account: Option<halo_account::HaloAccountService>,
    pairdrop: Option<pairdrop::PairDropService>,
    addons: Option<addons::AddonService>,
    /// Started the first time the Stocks page opens ([`Services::stocks_watch`]).
    stocks: std::cell::OnceCell<Option<stocks::StocksService>>,
    /// Started at the first download ([`Services::download`]).
    downloader: std::cell::OnceCell<Option<downloader::DownloaderService>>,
    /// Started the first time the AI tab opens or its notices are on
    /// ([`Services::usage_watch`]).
    usage: std::cell::OnceCell<Option<usage::UsageService>>,
    sink: EventSink,
}

fn started<T, E: std::fmt::Display>(name: &str, r: Result<T, E>) -> Option<T> {
    match r {
        Ok(v) => {
            crate::pinfo!("service {name}: started");
            Some(v)
        }
        Err(e) => {
            crate::pwarn!("service {name}: unavailable ({e})");
            None
        }
    }
}

impl Services {
    pub fn start(sink: &EventSink, _island: HWND, helper: HWND, settings: &Settings, activity: halo_account::Activity) -> Self {
        let media = started("media", media::MediaService::start(sink.clone()));
        let lyrics = started("lyrics", lyrics::LyricsService::start(sink.clone()));
        let audio = started("audio", audio::AudioService::start(sink.clone(), settings.hud_mic));
        let bluetooth = started("bluetooth", bluetooth::BluetoothService::start(sink.clone()));
        // Wi-Fi's pop-up: Windows' own network event wakes it, nothing polls.
        let network = started("network", network::NetworkWatcher::start(sink.clone()));
        #[cfg(windows)]
        let privacy = started("privacy", privacy::PrivacyWatcher::start(sink.clone()));
        let fullscreen = started("fullscreen", fullscreen::FullscreenWatcher::start(helper, sink.clone()));
        // Idle (no calls) until the person signs in to Halo from the tray.
        let halo = started("halo", halo_account::HaloAccountService::start(sink.clone(), activity));
        // Phone pairing removed from Island UI; do not start PairDropService.
        let pairdrop = None;
        // Asleep unless an add-on is on; then it only checks the files it has.
        // The Microsoft Store build has no Downloader, whatever settings.json says.
        // A Studio Pro add-on's files wait for Pro (`set_pro`): a filter here
        // would delete the Downloader's tools at every start, before the
        // server's answer, and fetch them again after it.
        let store = crate::autostart::packaged();
        let on = halo_core::addons::FETCHED
            .iter()
            .filter(|a| settings.fetch_on(a.id) && !(store && a.id == halo_core::addons::DOWNLOADER.id))
            .map(|a| a.id)
            .collect();
        let addons = started("add-ons", addons::AddonService::start(sink.clone(), on));
        Self { media, lyrics, audio, _bluetooth: bluetooth, _network: network, #[cfg(windows)] _privacy: privacy, fullscreen, halo_account: halo, pairdrop, addons, stocks: std::cell::OnceCell::new(), usage: std::cell::OnceCell::new(), downloader: std::cell::OnceCell::new(), sink: sink.clone() }
    }

    pub fn adjust_volume(&self, delta: f32) {
        if let Some(a) = &self.audio {
            a.adjust_volume(delta);
        }
    }

    pub fn set_mic_watch(&self, on: bool) {
        if let Some(a) = &self.audio {
            a.set_mic_watch(on);
        }
    }

    pub fn stop(self, _helper: HWND) {
        if let Some(f) = self.fullscreen {
            f.stop();
        }
    }

    /// Run a one-off download on the add-on thread (the update file).
    /// False when that thread couldn't start.
    pub fn run_job(&self, job: addons::Job) -> bool {
        self.addons.as_ref().map(|a| a.run(job)).is_some()
    }

    /// What the Stocks page wants (`pages::stocks::watch`). Its thread starts
    /// the first time the page opens and sleeps whenever it is closed.
    pub fn stocks_watch(&self, w: stocks::Watch) {
        if !w.open && self.stocks.get().is_none() {
            return;
        }
        if let Some(s) = self.stocks.get_or_init(|| started("stocks", stocks::StocksService::start(self.sink.clone()))) {
            s.set_watch(w);
        }
    }

    /// Run yt-dlp for `req` (the Downloader add-on's tools are in place).
    pub fn download(&self, req: halo_core::ytdlp::Request) {
        if let Some(d) = self.downloader.get_or_init(|| started("downloader", downloader::DownloaderService::start(self.sink.clone()))) {
            d.run(req);
        }
    }

    /// Stop download `id` (its yt-dlp and whatever yt-dlp started).
    pub fn stop_download(&self, id: u64) {
        if let Some(Some(d)) = self.downloader.get() {
            d.stop(id);
        }
    }

    /// An add-on was switched on (download its files) or off (delete them).
    /// A Studio Pro add-on's files come only with Pro (`set_pro`).
    pub fn set_addon(&self, id: &'static str, on: bool) {
        if let Some(a) = &self.addons {
            a.set(id, on);
        }
    }

    /// Whether the account has Studio Pro: the Pro add-ons' files come with
    /// it, and stay as they are without it.
    pub fn set_pro(&self, pro: bool) {
        if let Some(a) = &self.addons {
            a.set_pro(pro);
        }
    }

    /// Step aside on (the band along the top edge of the island's monitor,
    /// screen pixels) or off: the full-screen watcher reports what reaches it.
    pub fn watch_top(&self, band: Option<RECT>) {
        if let Some(f) = &self.fullscreen {
            f.watch_top(band);
        }
    }

    /// Explorer restarted: AppBar registrations are lost and must be redone.
    pub fn on_taskbar_created(&self) {
        if let Some(f) = &self.fullscreen {
            f.on_taskbar_created();
        }
    }

    pub fn media_cmd(&self, c: MediaCmd) {
        if let Some(m) = &self.media {
            m.send(c);
        }
    }

    pub fn request_lyrics(&self, s: &MediaSession) {
        if let Some(l) = &self.lyrics {
            l.request(s);
        }
    }

    pub fn halo_account(&self, c: HaloCmd) {
        if let Some(o) = &self.halo_account {
            o.send(c);
        }
    }

    /// The PC's use or power changed (the Halo worker paces itself by it).
    pub fn halo_account_activity(&self, a: halo_account::Activity) {
        if let Some(o) = &self.halo_account {
            o.set_activity(a);
        }
    }

    /// What the AI tab and its heads-up notices want (`App::set_usage_watch`).
    /// The worker's thread starts the first time either wants it and sleeps
    /// whenever neither does.
    pub fn usage_watch(&self, w: usage::Watch) {
        if !(w.open || w.notices) && self.usage.get().is_none() {
            return;
        }
        if let Some(s) = self.usage.get_or_init(|| started("usage", usage::UsageService::start(self.sink.clone()))) {
            s.set_watch(w);
        }
    }

    /// Something the AI tab asked its worker for (a key, a refresh): it starts the thread if need be.
    pub fn usage_cmd(&self, c: UsageCmd) {
        if let Some(s) = self.usage.get_or_init(|| started("usage", usage::UsageService::start(self.sink.clone()))) {
            s.command(c);
        }
    }

    /// Show a pairing QR code: the link, or a sentence for the panel.
    pub fn pair_begin(&self) -> Result<String, String> {
        match &self.pairdrop {
            Some(p) => p.begin_pairing(),
            None => Err("Pairing couldn't start on this PC.".into()),
        }
    }

    pub fn pair_cancel(&self) {
        if let Some(p) = &self.pairdrop {
            p.cancel_pairing();
        }
    }

    pub fn pair_remove(&self, room: &str) {
        if let Some(p) = &self.pairdrop {
            p.remove(room);
        }
    }

    /// The Shelf's files, which connected paired phones may save.
    pub fn pair_shelf(&self, paths: Vec<std::path::PathBuf>) {
        if let Some(p) = &self.pairdrop {
            p.set_shelf(paths);
        }
    }

    pub fn pairs(&self) -> Vec<halo_core::pairdrop::Pair> {
        self.pairdrop.as_ref().map(|p| p.pairs()).unwrap_or_default()
    }

    /// Handle the AppBar callback message; `Some(true)` when a full-screen
    /// app covers the island's monitor.
    pub fn on_appbar_message(&self, wp: WPARAM, lp: LPARAM, monitor: isize) -> Option<bool> {
        self.fullscreen.as_ref().and_then(|f| f.on_appbar_message(wp, lp, monitor))
    }
}

/// Windows apps are set to light mode (Settings › Personalization › Colors).
pub fn apps_use_light_theme() -> bool {
    use windows::UI::ViewManagement::{UIColorType, UISettings};
    // The system background is white in light mode and black in dark mode.
    UISettings::new().and_then(|s| s.GetColorValue(UIColorType::Background)).map(|c| c.R as u32 + c.G as u32 + c.B as u32 > 382).unwrap_or(true)
}

/// The Windows accent colour as it is: the Glass theme's text and fills sit
/// on light and dark glass alike, so it isn't lightened for black.
pub fn system_accent_base() -> Option<Color> {
    use windows::UI::ViewManagement::{UIColorType, UISettings};
    let s = UISettings::new().ok()?;
    let c = s.GetColorValue(UIColorType::Accent).ok()?;
    Some(Color::rgba(c.R as f32 / 255.0, c.G as f32 / 255.0, c.B as f32 / 255.0, 1.0))
}

/// The Windows accent colour, lightened for use on the black island.
pub fn system_accent() -> Option<Color> {
    use windows::UI::ViewManagement::{UIColorType, UISettings};
    let s = UISettings::new().ok()?;
    let c = s.GetColorValue(UIColorType::AccentLight2).ok()?;
    Some(Color::rgba(c.R as f32 / 255.0, c.G as f32 / 255.0, c.B as f32 / 255.0, 1.0).for_island_accent())
}
