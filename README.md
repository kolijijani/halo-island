<p align="center"><img src="docs/brand/art/halo-peek.webp" width="580" alt="Halo the grey cat plush peeking over the Halo Island notch"></p>

<h1 align="center">Halo Island</h1>

<h3 align="center">A living notch, Liquid Glass Dock, and desktop widgets for Windows</h3>

<p align="center">Like the Dynamic Island on a phone — rebuilt natively in Rust for your PC. A sleek island hangs from the top of your screen, shows live music lyrics, system HUDs, game FPS, countdowns, and opens into quick pages when you point at it.</p>

<p align="center">
  <a href="https://github.com/kolijijani/halo-island/releases/latest/download/Halo-Island-Setup.exe"><img src="https://img.shields.io/badge/Download_for_Windows-0078D4?style=for-the-badge&logo=data:image/svg%2Bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0iI2ZmZiI%2BPHBhdGggZD0iTTIgMmg5LjJ2OS4ySDJ6bTEwLjggMEgyMnY5LjJoLTkuMnpNMiAxMi44aDkuMlYyMkgyem0xMC44IDBIMjJWMjJoLTkuMnoiLz48L3N2Zz4=" height="36" alt="Download for Windows"></a>
  &nbsp;
  <a href="https://kolijijani.github.io/halo-island/"><img src="https://img.shields.io/badge/Live_Interactive_Preview-F0892E?style=for-the-badge" height="36" alt="Live Interactive Preview"></a>
</p>

<p align="center">
  <a href="#new-in-v032">New in v0.3.2</a>
  &nbsp;·&nbsp;
  <a href="#live-app-tour">App Tour</a>
  &nbsp;·&nbsp;
  <a href="#native-settings-window">Settings</a>
  &nbsp;·&nbsp;
  <a href="#modular-add-ons">Add-ons</a>
  &nbsp;·&nbsp;
  <a href="#install">Install</a>
  &nbsp;·&nbsp;
  <a href="#guides">Guides</a>
  &nbsp;·&nbsp;
  <a href="#faq">FAQ</a>
  &nbsp;·&nbsp;
  <a href="#development">Development</a>
</p>

<p align="center">
  <a href="https://github.com/kolijijani/halo-island/releases/latest"><img src="https://img.shields.io/github/v/release/kolijijani/halo-island?label=latest&color=F0892E" height="20" alt="Latest release"></a>
  <a href="https://github.com/kolijijani/halo-island/blob/metrics/README.md"><img src="https://raw.githubusercontent.com/kolijijani/halo-island/metrics/badge.svg" height="20" alt="Downloads so far"></a>
  <img src="https://img.shields.io/badge/Windows-10_%26_11-F0892E" height="20" alt="Windows 10 and 11">
  <img src="https://img.shields.io/badge/telemetry-zero-F0892E" height="20" alt="Zero telemetry">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-555555" height="20" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/built_with-Rust-555555?logo=rust" height="20" alt="Built with Rust">
</p>

<p align="center"><img src="docs/brand/readme/halo/hero.webp" width="900" alt="Halo Island hanging from the top of the screen, open on the Music page with synced lyrics, and Halo the cat peeking over a playing island"></p>

<p align="center"><sub>Free &amp; open source &nbsp;·&nbsp; Windows 10 &amp; 11 &nbsp;·&nbsp; No admin rights &nbsp;·&nbsp; No account needed</sub></p>

---

## Light by design, private by default

<table>
<tr>
<td align="center" width="25%"><h3>3.7 MB</h3>installer on Windows</td>
<td align="center" width="25%"><h3>Native Rust</h3>Direct2D + Win32, no Electron or WebView</td>
<td align="center" width="25%"><h3>60–240 Hz</h3>GPU-rendered, 0% CPU while idle</td>
<td align="center" width="25%"><h3>0 Tracking</h3>no accounts, no ads, no analytics</td>
</tr>
</table>

- **Zero waste at rest:** Draws nothing while nothing moves, pauses animations when locked, display off, or on battery saver, and never runs features you haven't switched on.
- **Your files stay yours:** Tasks, Shelf, focus history, and Caffeine logs stay in your user folder. Phone drop uses your local Wi-Fi or end-to-end encrypted WebRTC. Every network request is documented in [PRIVACY.md](PRIVACY.md).

### How Halo Island compares

| | Halo Island | Typical Electron / WebView Apps |
|---|---|---|
| **Installer size** | **3.7 MB** | 80–150+ MB |
| **Runtime** | **Native Rust** (Win32 + Direct2D) | Bundled Chromium + Node.js |
| **Idle CPU** | **0%** (redraws only on motion) | 1–5% background polling |
| **All-in-one** | **Island + Liquid Glass Dock + Widgets + Phone Drop** | Single-purpose or paid add-ons |
| **Privacy** | **0 accounts, 0 analytics, local-first** | Account/cloud required |

---

## New in v0.3.2

Everything below ships today in **v0.3.2** ([full release notes](docs/release-notes/v0.3.2.md)):

- **Azan Audio & Prayer Alerts:** Built-in Azan MP3 playback with volume control and improved prayer countdowns & alerts.
- **Built-in Translator & Email Helper:** Dedicated **Translate** and **Email** add-on tabs right inside the island without switching apps.
- **Capsule Track Tab Bar & Focus Ring Bento:** Grouped capsule navigation with `⋯` overflow, utility capsule (Pin, Power, Settings), and a 3-panel Focus bento layout with live ring, `until HH:MM`, `-5m`/`+5m` nudges, and daily stats.
- **Startup Greeting & System Cleaner:** Cursive write-on *Welcome* / *hello* island greeting on launch plus a built-in System Cleaner utility.
- **Dock, GPU Genie & Independent Desktop Widgets:** Refined GPU Genie animations, folder/Spaces stacks, free-placement desktop widgets, and automatic Cloudflare D1 edge license sync.

<p align="center"><img src="docs/brand/readme/halo/v031-tour.webp" width="880" alt="Halo Island animated tour: Liquid Glass Dock, Desktop Widgets, Malaysian & World News, and Weather"></p>

### Liquid Glass Dock & Genie Flyouts
Fluid **GPU Genie transitions** and outside-click dismissal for Dock flyouts, plus scrollable **Wi-Fi, Bluetooth (with unpaired scan), and Audio pickers**.

<p align="center"><img src="docs/brand/readme/halo/dock.webp" width="880" alt="Halo Island Liquid Glass Dock & Settings"></p>

### Flexible Desktop Widgets & Live Karaoke Lyrics
Place independent **2×2 (Compact)** and **4×2 (Wide)** desktop widgets anywhere — including **Live Glowing Karaoke Lyrics**, Clock, Weather, Battery, Network, and System tiles.

<p align="center"><img src="docs/brand/readme/halo/widgets.webp" width="880" alt="Halo Island Desktop Widgets and Weather tile"></p>

### Live Malaysian & World News on Today
**Astro Awani** as first-run default, plus verified presets (**Bernama**, **Malay Mail**, **Free Malaysia Today**, **Sinar Harian**, **BBC World**, **CNA**, **Al Jazeera**).

<p align="center"><img src="docs/brand/readme/halo/news.webp" width="880" alt="News on Today with Malaysian & World feeds"></p>

Also included:
- **1-Minute Quick Setup Wizard:** 4-step first-run onboarding with 1-click desktop profiles (*Minimal*, *Pro Setup*, *Full Dock*).
- **Instant Screenshot Pop-up:** Event-driven floating preview straight from your clipboard (copy, save, or pin to Shelf) while suppressing the Windows snipping toast.
- **Full Keyboard Editing & Multi-Device Licensing:** `Ctrl+A / C / X / V` text selection across every input field, plus an in-app 2-way license conflict alert (`Keep Other` / `Use Here`).

---

## Live App Tour

See what Halo Island actually looks like on your desktop before you install.

### Music, word by word
Controls for Spotify, Apple Music, YouTube in your browser, or any Windows media player. Synced lyrics scroll in time with pronunciation underneath for Korean, Japanese, and Chinese songs — and the current line shows right on the closed island.

<p align="center"><img src="docs/brand/readme/halo/music.webp" width="880" alt="The open island on the Music page with controls and synced Korean lyrics with pronunciation"></p>

Lyrics come free from [LRCLIB](https://lrclib.net), or from Apple Music with [your Apple Music token](#apple-music-lyrics).

### At-a-glance HUDs & Pop-ups
While resting, the island shows what's happening and gets out of the way: album art and live lyrics, focus timer, volume, charging, Bluetooth battery, Caps Lock, Wi-Fi changes, and prayer countdowns.

<p align="center"><img src="docs/brand/readme/halo/glance.webp" width="880" alt="Six resting islands: music, focus timer, volume, headphones, resting clock, and prayer countdown"></p>

<table>
<tr>
<td align="center" width="25%"><img src="site/assets/live/halo/volume-hud.webp" alt="Volume HUD"><br><sub>Volume HUD</sub></td>
<td align="center" width="25%"><img src="site/assets/live/halo/bluetooth-hud.webp" alt="Bluetooth HUD"><br><sub>Bluetooth Battery</sub></td>
<td align="center" width="25%"><img src="site/assets/live/halo/wifi-hud.webp" alt="Wi-Fi HUD"><br><sub>Wi-Fi Status</sub></td>
<td align="center" width="25%"><img src="site/assets/live/halo/caps-hud.webp" alt="Caps Lock HUD"><br><sub>Caps Lock</sub></td>
</tr>
</table>

<details>
<summary><b>How pop-ups work on Windows</b></summary>
<br>

Pop-ups take turns (at most 3 queued), never steal keyboard focus, respect Windows' reduced-motion setting, and each can be toggled under **Settings › Pop-ups**.
- **Caps Lock:** Raw keyboard input for Caps Lock alone (no other key is read or stored).
- **Wi-Fi:** Native Windows network-change events, zero polling (shows SSID when Windows allows desktop app location; reports no-internet states).
- **Bluetooth:** Paired headphones, earbuds, and speakers with battery level where Windows reports it.

</details>

### Phone Drop — Phone to PC, no app needed
Open the Shelf, scan the QR code with your iPhone or Android camera, pick photos or files, and tap **Send**. Works over local Wi-Fi, or pair once to send from any network via end-to-end encrypted WebRTC.

<p align="center"><img src="docs/brand/readme/halo/phone.webp" width="880" alt="Shelf with Phone drop request from an iPhone showing Decline and Accept"></p>

See [Phone drop & Paired phones](#phone-drop) in Guides.

### Gaming Overlay — FPS, GPU & CPU over your games
Switch on **Show over games** for a clean live readout (FPS, GPU load/temp, CPU load) over borderless full-screen games. Reads Windows' own frame log (like PresentMon / Xbox Game Bar), so nothing is ever injected into your game.

<p align="center"><img src="docs/brand/readme/halo/games.webp" width="880" alt="Live FPS, GPU and CPU readout over a game and the System Games view"></p>

See [Show over games](#show-over-games) in Guides.

### Whole-PC System Monitor & Power Draw
CPU, GPU, memory, drives, network, battery, and desktop **Power** draw (real USB telemetry for supported Corsair/MSI PSUs, or smart estimation for any PC) — read straight from Windows' counters with no drivers or admin rights.

<p align="center"><img src="docs/brand/readme/halo/system.webp" width="880" alt="System page showing CPU rings, core loads, usage history and top processes"></p>

### Everyday Pages, One Hover Away
**Today** (calendar + live news), **Shelf** (drag-and-drop file tray), **Tasks** (quick to-do list), and **Focus** (Pomodoro timer that keeps counting on the closed island). Scroll over the top of the island to switch pages, or hide tabs you don't use.

<p align="center"><img src="docs/brand/readme/halo/pages.webp" width="880" alt="Today, Shelf, Tasks and Focus pages in Halo Island"></p>

### Five Distinct Themes
Pick **Classic** (sleek black), **Halo** (warm cream with Halo the cat peeking, watching your cursor, and sleeping 12 AM–5 AM), **Glass** (real-time Apple-style Liquid Glass refraction), **Pill** (floating capsule & status bar), or **Diorama** (pixel-art living sky that follows your clock from dawn to night).

<p align="center"><img src="docs/brand/readme/halo/themes.webp" width="880" alt="Classic, Halo, Glass, Pill and Diorama themes"></p>

See [Themes](#themes) in Guides for details on each look.

---

## Native Settings Window

Every option lives in a fast, native Windows Settings window that follows your system's **Dark** and **Light** mode automatically *(preview below adapts to your GitHub theme)*.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="site/assets/live/settings/settings-window-appearance.webp">
    <source media="(prefers-color-scheme: light)" srcset="site/assets/live/settings/settings-window-appearance-light.webp">
    <img src="site/assets/live/settings/settings-window-appearance.webp" width="760" alt="Halo Island Settings Window (adapts to Dark and Light mode)">
  </picture>
</p>

<details>
<summary><b>View more Settings screens (General, Island, Music, Pop-ups, Tabs, Add-ons)</b></summary>
<br>

| General | Island & Full-Screen |
| :---: | :---: |
| <picture><source media="(prefers-color-scheme: dark)" srcset="site/assets/live/settings/settings-window-general.webp"><source media="(prefers-color-scheme: light)" srcset="site/assets/live/settings/settings-window-general-light.webp"><img src="site/assets/live/settings/settings-window-general.webp" width="420" alt="General Settings"></picture> | <img src="site/assets/live/settings/settings-window-island.webp" width="420" alt="Island Settings"> |
| **Music & Lyrics** | **Pop-ups** |
| <img src="site/assets/live/settings/settings-window-music.webp" width="420" alt="Music Settings"> | <img src="site/assets/live/settings/settings-window-popups.webp" width="420" alt="Pop-ups Settings"> |
| **Tabs** | **Add-ons** |
| <img src="site/assets/live/settings/settings-window-tabs.webp" width="420" alt="Tabs Settings"> | <img src="site/assets/live/settings/settings-window-addons.webp" width="420" alt="Add-ons Settings"> |

</details>

---

## Modular Add-ons

Click **+** at the end of the tabs to switch on optional features. Downloadable add-ons are fetched on demand, verified against built-in SHA-256 hashes, and deleted when switched off.

| Prayer Times | Stocks (Bursa & Global) |
| :---: | :---: |
| <img src="site/assets/shots/halo/page-prayer.webp" width="430" alt="Prayer Times add-on"> | <img src="site/assets/shots/halo/page-stocks.webp" width="430" alt="Stocks add-on"> |
| **Caffeine Tracker** | **AI Coding Plans (Studio Pro)** |
| <img src="site/assets/shots/halo/page-caffeine.webp" width="430" alt="Caffeine Tracker add-on"> | <img src="site/assets/shots/halo/page-ai.webp" width="430" alt="AI Usage Tracker"> |
| **Teleprompter (Script Reader)** | **Add-ons Store** |
| <img src="site/assets/shots/halo/page-script-reading.webp" width="430" alt="Script Reader add-on"> | <img src="site/assets/shots/halo/page-addons.webp" width="430" alt="Add-ons Manager"> |

| Add-on | Size | What it adds |
|---|---|---|
| **Prayer times** | 4.2 MB | JAKIM / Kemenag RI / 33,000+ global cities, 10-min countdown, Azan audio & qibla |
| **Japanese readings** | 3.8 MB | Romaji under kanji in Japanese lyrics when Windows lacks Japanese data |
| **Translate** | Built-in | Instant text translation directly inside the island |
| **Email** | Built-in | Quick email drafting and updates right from the island |
| **System** | Built-in | CPU, GPU, memory, drives, network, battery & desktop power draw |
| **Stocks** | Built-in | Bursa Malaysia (FTSE KLCI) & global stocks with 1D–1Y charts via Yahoo Finance |
| **Caffeine** | Built-in | Hour-by-hour caffeine half-life curve, bedtime last-call & 400 mg warning |
| **IELTS** | Built-in | GoPrep-style IELTS Speaking examiner (Part 1–3) with Halo |
| **Meeting notes** | Built-in | Record mic + PC audio & generate Markdown notes + full transcript |
| **Script reader** | Built-in | Teleprompter under your webcam (`Alt+Shift+S`, hidden from screen shares) |
| **Screen recorder** | Built-in | Integrates with Halo Island Recorder (`Record` tab, stays out of video) |

<details>
<summary><b>Full details for every add-on</b></summary>
<br>

- **Prayer times (959 KB):** Today's times for 517 Kemenag RI places in Indonesia (98.2% exact-minute match against Kemenag 2026, max 1 min diff) or 33,000+ cities worldwide using local calculation methods (JAKIM/MUIS/Brunei, Umm al-Qura, Moonsighting Committee, Diyanet, Egyptian, Karachi, MWL). Includes 10-minute countdown, qibla, and optional adzan voices (Aaqib Azeez or Masjid al-Haram). Details in [addons/sholat](addons/sholat/README.md).
- **Japanese readings (3.8 MB):** Auto-enables the first time Japanese kanji lyrics can't be read by Windows. Kana, Korean, and Chinese work out of the box. Details in [addons/ja](addons/ja/README.md).
- **System (built-in):** Adds the **System** tab; nothing reads counters while switched off.
- **Stocks (built-in):** Bursa Malaysia FTSE KLCI + up to 10 stocks with 1D/1M/6M/1Y charts. Polls only while open (1 min when trading, 10 min when closed).
- **Caffeine (built-in):** Tracks drinks locally for 2 weeks, warns past 400 mg/day, and reminds 30 min before bedtime last-call (35 mg threshold). Science notes in [docs/caffeine.md](docs/caffeine.md).
- **AI Plans (Studio Pro):** Tracks Codex, Claude Code, OpenCode Go, and more directly from local sign-ins ([docs/ai-usage.md](docs/ai-usage.md)).
- **IELTS (built-in):** Sign in to Halo for Part 1–3 speaking practice in **Sopan**, **Gaul**, or **Ngegas** tone with band scores, notes, a roast, and three tips. *Not official IELTS® material.*
- **Meeting notes (built-in, Windows):** Records mic + system audio (Meet, Zoom, Teams, WhatsApp) up to 3 hours and saves Markdown notes + transcript to `Documents\Halo Island\Notes`.
- **Script reader (built-in):** 60–300 wpm teleprompter under your webcam, excluded from Windows screen shares/recordings.
- **Screen recorder (built-in):** Turns the island into the face of Halo Island Recorder (Screen, Window, or Area capture).

</details>

---

## Install

<img src="docs/brand/art/halo-peek.webp" width="220" align="right" alt="Halo peeking over the island while it plays music">

### Windows 10 & 11

1. **[Download Halo-Island-Setup.exe](https://github.com/kolijijani/halo-island/releases/latest/download/Halo-Island-Setup.exe)** and run it (installs per-user, no admin rights required). Portable `.zip` builds and older versions are on [Releases](https://github.com/kolijijani/halo-island/releases).
2. **SmartScreen note:** Builds aren't code-signed yet, so Windows may show *"Windows protected your PC"*. Click **More info → Run anyway**.
3. **Data & uninstall:** Your settings and data live in `%APPDATA%\Halo\`, and cache/logs in `%LOCALAPPDATA%\Halo\`. Uninstalling keeps your data intact.

---

## Guides

<details>
<summary><b>Settings and quick controls</b></summary>
<br>

Click the gear icon at the top right of the open island for quick settings, or open **Advanced settings** for the full native window. Right-click the island or tray icon for instant toggles:
- **Theme:** Classic, Halo, Glass, Pill, or Diorama
- **Idle look:** clock, eyes (Halo theme), minimal, hidden until hover, or status bar (Pill)
- **Full-screen apps:** hide, stay on top of borderless games/videos, or show FPS/GPU/CPU over games
- **Startup & updates:** start with Windows, **Check now**, **About Halo Island**, and quit

</details>

<details id="themes">
<summary><b>Themes: Halo, Glass, Pill and Diorama</b></summary>
<br>

- **Halo:** Warm cream with dark brown ink, orange accents, Outfit font, and vector-drawn Halo the cat (sharp at any DPI, 0% CPU at rest, sleeps midnight to 5 AM).
- **Glass:** Real-time Liquid Glass refraction and frosting. Copies the area behind the island only when it changes (skipped while hidden, full-screen, or locked) and stays out of screenshots. Falls back to smoked glass on Windows 10 < 2004, software rendering, or RDP.
- **Pill:** Floating capsule at rest (with optional **Status bar** idle look) and rounded card when open.
- **Diorama:** Pill with a pixel-art landscape that tracks your clock (or Prayer times sunrise/sunset) from pink dawn to starry night, complete with a draggable glass ball that scrubs day into night. Repaints once per minute.

</details>

<details id="show-over-games">
<summary><b>Show over games (FPS, GPU &amp; CPU)</b></summary>
<br>

Switch on **Show over games** (System › Games, or Advanced settings › Island) for a live readout over borderless full-screen games. Press **Alt+Shift+F** to toggle it, or choose **Readout › Peeks** so it appears only briefly on game focus, FPS drops, or shortcut press.

Reads Windows' frame log (DX9–12 Present calls; Vulkan/OpenGL kernel log) with zero game injection. First-time setup prompts once to add your account to **Performance Log Users** (undo with `net localgroup "Performance Log Users" <your user name> /delete`). Exclusive full-screen games still cover the island.

</details>

<details id="apple-music-lyrics">
<summary><b>Apple Music lyrics</b></summary>
<br>

With an Apple Music subscription, use Apple's synced lyrics across any player (LRCLIB stays as backup):
1. Sign in to [music.apple.com](https://music.apple.com) in Chrome or Edge.
2. Press `F12` → **Application** → **Cookies** → `https://music.apple.com` → copy `media-user-token`.
3. Right-click the island (or tray icon) → **Apple Music lyrics** → **Use token from clipboard**.

Stored encrypted in `%LOCALAPPDATA%\Halo\apple-music-token.bin` and cleared from the clipboard.

</details>

<details id="phone-drop">
<summary><b>Phone drop &amp; Paired phones</b></summary>
<br>

### Local Wi-Fi Phone drop
Open the Shelf → **Phone** → scan the QR code with your phone → pick photos/files → **Send**. Accepted files land in `Downloads\Halo Island` and on the Shelf. Needs the same private Wi-Fi network; each session link expires on **Done** or after 10 min idle.

| Classic Theme | Halo Theme |
| :---: | :---: |
| <img src="site/assets/shots/classic/page-shelf-phone-ask.webp" width="400" alt="Phone drop request in Classic theme"> | <img src="site/assets/shots/halo/page-shelf-phone-ask.webp" width="400" alt="Phone drop request in Halo theme"> |

### Paired phones (any network)
Click **Pair a phone**, scan the QR code (`drop.halo.com`), and Add to Home Screen (iOS) or Install (Android share sheet). Files transfer end-to-end encrypted over WebRTC; the signalling server (`server/`) never sees your files or secrets. Details: [docs/paired-drop.md](docs/paired-drop.md).

| Pairing QR Code | Paired Devices |
| :---: | :---: |
| <img src="site/assets/shots/halo/page-shelf-pairing.webp" width="400" alt="Pairing QR code"> | <img src="docs/brand/readme/halo/paired-phones.png" width="400" alt="Paired phones list"> |

</details>

<details id="news-on-today">
<summary><b>News on Today</b></summary>
<br>

**Today** shows up to 4 stories from the last 36 hours from your chosen source under **Settings › General › News on Today** (**Astro Awani**, **Bernama**, **Malay Mail**, **Free Malaysia Today**, **Sinar Harian**, **BBC World**, **CNA**, **Al Jazeera**, or any custom RSS/Atom URL via `news_feed` in `settings.json`). Fetches only while Today is open when the last read is over 15 minutes old.

</details>

<details>
<summary><b>Halo sign-in (optional), Auto-updates &amp; Windows Notifications</b></summary>
<br>

- **Halo sign-in:** Optional TV-style 8-letter code at `halo.app/connect` for Studio Pro features. Stored encrypted in `%LOCALAPPDATA%\Halo\halo-link.bin`.
- **Auto-updates:** Checks a small signed feed (`kolijijani.github.io/halo-island`) at most once a day (never while locked/display off/battery saver), verifies the download, and lets you **Install now** or **Install on next start** ([docs/updates.md](docs/updates.md)).
- **Windows Notifications (every build):** Shows live Windows toast notifications from any app on the island for 8 seconds in both GitHub installer/portable and Microsoft Store builds — event-driven at 0% idle CPU, with an **All apps** master switch, per-app switches, and **Who it's from** / **Message text** privacy toggles on the **Notifications** tab.

</details>

---

## FAQ

<details>
<summary><b>Is it free?</b></summary>
<br>

Yes. Halo Island is free to download and use, and its code is open source under the [MIT license](LICENSE). Halo sign-in is optional.

</details>

<details>
<summary><b>Will it slow my computer down?</b></summary>
<br>

No. It's native Rust with no web view, draws nothing while nothing moves, and keeps unused features asleep. See [Light by design](#light-by-design-private-by-default).

</details>

<details>
<summary><b>Why does Windows say "Windows protected your PC"?</b></summary>
<br>

The Windows builds aren't code-signed yet, so Windows SmartScreen doesn't recognize them yet. Click **More info → Run anyway**.

</details>

<details>
<summary><b>Does it work on Windows 10?</b></summary>
<br>

Yes, Windows 10 and 11. Liquid Glass refraction needs Windows 10 version 2004 or later; older builds draw smoked glass.

</details>

<details>
<summary><b>Can it hide during games and videos?</b></summary>
<br>

Yes: right-click the island › **Advanced settings…** › Island › **In full-screen apps** › **Hide**. Or pick **Stay on top** / [Show over games](#show-over-games).

</details>

<details>
<summary><b>Does it cover my browser tabs?</b></summary>
<br>

Press and drag the closed island left or right along the top edge — it remembers its spot across restarts. Right-click › **Move island to the centre** snaps it back, or pick **Idle look › Hidden until hover** to keep the top edge completely clear.

</details>

<details>
<summary><b>Where are my files and settings?</b></summary>
<br>

In `%APPDATA%\Halo\` (cache and log in `%LOCALAPPDATA%\Halo\`). Uninstalling keeps your data.

</details>

---

## Development

Halo Island is a Cargo workspace:

| Crate | What |
|---|---|
| `crates/halo-core` | Pure logic (springs, lyrics parsing, Pomodoro, tasks, settings…), local Phone drop server, and paired WebRTC drop. Unit-tested on any OS. |
| `crates/studio-usage` | AI tab readers for local AI coding plans. Unit-tested on any OS. |
| `crates/studio-diorama` | Pure-Rust pixel-art Diorama renderer with zero dependencies. Unit-tested on any OS. |
| `server` | Signalling server & phone page for paired phones (`drop.halo.com`); Node, zero dependencies. |
| `crates/halo` | The Windows app: Win32 + Direct2D + WinRT via [windows-rs](https://github.com/microsoft/windows-rs). |

### Build (Windows MSVC)

```powershell
cargo test -p halo-core -p studio-usage -p studio-diorama
cargo build -p halo --release        # target\release\halo-island.exe
```

Cross-build from macOS/Linux (`mingw-w64` + `rustup target add x86_64-pc-windows-gnu`):

```bash
cargo wcheck
cargo wbuild
NSIS_HOST=user@linux-box tools/package.sh   # exe + portable zip + installer in dist/
```

### Automated Self-Test

`halo-island.exe --selftest <dir>` runs a scripted tour of every UI state with fake data, saving screenshots and `report.json` with layout/timing checks. Also runs under Wine (`tools/run-selftest-wine.sh`).

| Variable | Effect |
|---|---|
| `HALO_SELFTEST_DPI=144` | Render at 150% scaling (also `120` and `192`) |
| `HALO_SELFTEST_ANIM=1` | Record transitions frame by frame (`anim-<name>.json`) |
| `HALO_RENDERER=software` | Software rendering fallback (also works outside self-test) |

![The expand animation, frame by frame](docs/brand/readme/halo/expand-motion.png)

See [ARCHITECTURE.md](ARCHITECTURE.md) for threads, rendering model, page/service contracts, and data files.

### Website & Download Stats

- **Website:** `site/index.html`, published to GitHub Pages via `.github/workflows/pages.yml`. Preview locally with `tools/build_site.sh && python3 -m http.server -d _site 8000`. See [AGENTS.md](AGENTS.md#every-release-updates-the-website) for the release checklist.
- **Download stats:** [The stats page](https://github.com/kolijijani/halo-island/blob/metrics/README.md) tracks downloads per release/day on the `metrics` branch via `.github/workflows/metrics.yml` (CI downloads excluded; the app itself counts nothing).

---

## Status

In daily use on Windows 11. Issues and pull requests are welcome — please attach `%LOCALAPPDATA%\Halo\halo.log` when reporting bugs.

## Contributions

- **Antigravity** — development work for **v0.3.1–v0.3.2**, including features, bug fixes, testing and release preparation.

## Credits

- Synced lyrics: [LRCLIB](https://lrclib.net) and optional [Apple Music](https://music.apple.com).
- Phone drop & QR: inspired by [Windfall](https://github.com/UvejsGj/Windfall) (MIT) and [PairDrop](https://github.com/schlagmichdoch/PairDrop); QR via [qrcodegen](https://github.com/nayuki/QR-Code-generator) (MIT); WebRTC via [str0m](https://github.com/algesten/str0m) (MIT/Apache-2.0).
- Japanese romaji: Windows reading analyzer or [mecab-ipadic](https://taku910.github.io/mecab/) with [vibrato](https://github.com/daac-tools/vibrato) (MIT/Apache-2.0).
- Prayer times: [Adhan](https://github.com/batoulapps/adhan-js) (MIT), Kemenag RI rules, [GeoNames](https://www.geonames.org) (CC BY 4.0), IANA time zones, and adzan by Atcovi / Aaqib Azeez ([Wikimedia Commons](https://commons.wikimedia.org/wiki/File:The_Adhan_-_Muslim_Call_to_Prayer_-_Aaqib_Azeez.mp3), CC BY-SA 4.0).
- AI usage readers: inspired by [CodexBar](https://github.com/steipete/CodexBar) (MIT).
- Built with [windows-rs](https://github.com/microsoft/windows-rs) and [serde](https://serde.rs).

## License

The code is [MIT](LICENSE). The Halo Island name, logo, and Halo character (`docs/brand`, `installer/art`, app icon) are not covered by MIT — please don't reuse them in other projects. Third-party licenses are listed in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).
