//! Halo Island's own parts, the pure half (the Windows half is in the app):
//! what is Free and what is Pro, the Widgets tab's slots, the clipboard's
//! list, the day's glasses of water, the moon's phase, world clocks, the
//! theme builder's colours, and which copy of a synced file wins.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------- Free / Pro

/// Clipboard items kept: 5 free, many more with Pro (in memory only).
/// ponytail: Pro's "unlimited" is 500 in memory, gone at quit; a file in the
/// data folder when people want it across restarts.
pub const CLIPS_FREE: usize = 5;
pub const CLIPS_PRO: usize = 500;

pub fn clip_cap(pro: bool) -> usize {
    if pro {
        CLIPS_PRO
    } else {
        CLIPS_FREE
    }
}

/// Widgets tab slots: 2 free; with Pro one for every widget there is
/// ([`Widget::ALL`], 5), since a slot never repeats a widget. A new widget
/// adds a Pro slot by itself.
pub fn widget_slots(pro: bool) -> usize {
    if pro {
        Widget::ALL.len()
    } else {
        2
    }
}

// ---------------------------------------------------------------- widgets

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Widget {
    Weather,
    Calendar,
    /// Pro: London, New York, Tokyo beside the local time.
    WorldClock,
    /// Pro: tonight's moon.
    Moon,
    /// Pro: days to `Settings::countdown_day`.
    Countdown,
}

impl Widget {
    pub const ALL: [Widget; 5] = [Widget::Weather, Widget::Calendar, Widget::WorldClock, Widget::Moon, Widget::Countdown];

    pub fn pro(self) -> bool {
        matches!(self, Widget::WorldClock | Widget::Moon | Widget::Countdown)
    }

    pub fn title(self) -> &'static str {
        match self {
            Widget::Weather => "Weather",
            Widget::Calendar => "Calendar",
            Widget::WorldClock => "World clock",
            Widget::Moon => "Moon",
            Widget::Countdown => "Countdown",
        }
    }
}

// ---------------------------------------------------------------- weather

/// The Weather widget's reading, from Open-Meteo (no key, no account).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Weather {
    pub temp_c: f32,
    /// WMO weather code.
    pub code: u16,
    #[serde(default)]
    pub feels_like: Option<f32>,
    #[serde(default)]
    pub wind_kmh: Option<f32>,
    #[serde(default)]
    pub humidity: Option<u8>,
}

/// Readings older than this are read again when the Widgets tab opens.
pub const WEATHER_FRESH_S: i64 = 30 * 60;

pub fn weather_url(lat: f64, lng: f64) -> String {
    format!("https://api.open-meteo.com/v1/forecast?latitude={lat:.2}&longitude={lng:.2}&current=temperature_2m,apparent_temperature,relative_humidity_2m,wind_speed_10m,weather_code")
}

pub fn parse_weather(body: &str) -> Option<Weather> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let c = v.get("current")?;
    let temp = c.get("temperature_2m")?.as_f64().filter(|t| t.is_finite() && (-90.0..=60.0).contains(t))?;
    let feels_like = c.get("apparent_temperature").and_then(|x| x.as_f64()).filter(|t| t.is_finite() && (-90.0..=70.0).contains(t)).map(|t| t as f32);
    let wind_kmh = c.get("wind_speed_10m").and_then(|x| x.as_f64()).filter(|w| w.is_finite() && (0.0..=400.0).contains(w)).map(|w| w as f32);
    let humidity = c.get("relative_humidity_2m").and_then(|x| x.as_u64()).and_then(|h| u8::try_from(h.min(100)).ok());
    Some(Weather {
        temp_c: temp as f32,
        code: u16::try_from(c.get("weather_code")?.as_u64()?).ok()?,
        feels_like,
        wind_kmh,
        humidity,
    })
}

/// A place the Weather widget reads for: a city picked by hand (Settings
/// keep it), or where the internet address says the PC is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WeatherCity {
    pub name: String,
    pub lat: f64,
    pub lng: f64,
}

/// Where the PC is by its internet address, when Windows' location is off
/// or can't tell (ipwho.is: https, no key). Only the city comes back.
pub const IP_PLACE_URL: &str = "https://ipwho.is/?fields=success,city,country,latitude,longitude";

/// ipwho.is's answer: `{"success":true,"city":"Hulu Langat","latitude":3.11,…}`.
pub fn parse_ip_place(body: &str) -> Option<WeatherCity> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    if v.get("success")?.as_bool() != Some(true) {
        return None;
    }
    let lat = v.get("latitude")?.as_f64().filter(|x| x.is_finite() && (-90.0..=90.0).contains(x))?;
    let lng = v.get("longitude")?.as_f64().filter(|x| x.is_finite() && (-180.0..=180.0).contains(x))?;
    let city = v.get("city").and_then(|x| x.as_str()).map(str::trim).unwrap_or("");
    let country = v.get("country").and_then(|x| x.as_str()).map(str::trim).unwrap_or("");
    let in_my = country.eq_ignore_ascii_case("Malaysia") || crate::prayer::is_in_malaysia(lat, lng);
    let name = if in_my {
        if city.is_empty() {
            "Malaysia".to_string()
        } else if city.to_ascii_lowercase().contains("malaysia") {
            city.to_string()
        } else {
            format!("{city}, Malaysia")
        }
    } else if !city.is_empty() {
        city.to_string()
    } else {
        country.to_string()
    };
    Some(WeatherCity { name, lat, lng })
}

/// A failed reading is tried again after 30 s, doubling to 10 minutes,
/// and only while the Widgets tab is open.
pub const WEATHER_RETRY_FIRST_S: u64 = 30;
pub const WEATHER_RETRY_LAST_S: u64 = 600;

/// The Weather widget's reading, ask and trouble ([`crate::net::Fetched`]).
pub type WeatherState = crate::net::Fetched<Weather>;

/// What the Weather tile shows: the value (or a dash) and the line under it.
/// `locating`: still asking Windows where the PC is.
pub fn weather_tile(s: &WeatherState, now: i64, locating: bool) -> (String, String) {
    match (&s.last, &s.trouble) {
        // A reading that is no longer fresh says how old it is when the next one failed.
        (Some((w, at)), Some(f)) => (format!("{:.0}°C", w.temp_c), format!("{} · {}", f.short(), crate::net::age(now, *at))),
        // Kept from before (the last run, or a while ago): its age.
        (Some((w, at)), None) if now - at >= WEATHER_FRESH_S => (format!("{:.0}°C", w.temp_c), format!("{} · {}", weather_words(w.code), crate::net::age(now, *at))),
        (Some((w, _)), None) => (format!("{:.0}°C", w.temp_c), weather_words(w.code).to_string()),
        (None, Some(f)) => ("—".into(), f.short()),
        (None, None) if s.asking || locating => ("—".into(), "Reading…".into()),
        (None, None) => ("—".into(), "Opens with the tab".into()),
    }
}

/// WMO code in a word or two.
pub fn weather_words(code: u16) -> &'static str {
    match code {
        0 => "Clear",
        1..=3 => "Cloudy",
        45 | 48 => "Fog",
        51..=67 | 80..=82 => "Rain",
        71..=77 | 85 | 86 => "Snow",
        95..=99 => "Thunder",
        _ => "—",
    }
}

// ---------------------------------------------------------------- clipboard

/// What was copied, newest first, without repeats, plus pinned entries that
/// stay at the top even as new copies roll through `items`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clips {
    pub items: Vec<String>,
    pub pinned: Vec<String>,
}

impl Clips {
    /// Largest item kept, in chars: a copied book stays out.
    pub const MAX_CHARS: usize = 4000;
    /// Maximum number of pinned clipboard entries.
    pub const MAX_PINNED: usize = 5;

    /// Keep `text` first; returns whether the list changed.
    pub fn push(&mut self, text: &str, cap: usize) -> bool {
        let t = text.trim();
        if t.is_empty() || self.items.first().is_some_and(|f| f == t) {
            return false;
        }
        let t: String = t.chars().take(Self::MAX_CHARS).collect();
        self.items.retain(|i| *i != t);
        self.items.insert(0, t);
        self.items.truncate(cap.max(1));
        true
    }

    pub fn is_pinned(&self, text: &str) -> bool {
        self.pinned.iter().any(|p| p == text)
    }

    /// Pin or unpin `text`. Returns `true` when `text` is now pinned.
    pub fn toggle_pin(&mut self, text: &str) -> bool {
        if let Some(i) = self.pinned.iter().position(|p| p == text) {
            self.pinned.remove(i);
            return false;
        }
        let t: String = text.trim().chars().take(Self::MAX_CHARS).collect();
        if t.is_empty() {
            return false;
        }
        self.pinned.insert(0, t);
        self.pinned.truncate(Self::MAX_PINNED);
        true
    }

    /// Items containing `q` (any case), pinned first, deduplicated; everything for an empty `q`.
    pub fn find(&self, q: &str) -> Vec<&str> {
        let q = q.trim().to_lowercase();
        let matches = |s: &str| q.is_empty() || s.to_lowercase().contains(&q);
        let mut out: Vec<&str> = self.pinned.iter().map(String::as_str).filter(|s| matches(s)).collect();
        for item in &self.items {
            if matches(item) && !self.pinned.iter().any(|p| p == item) {
                out.push(item.as_str());
            }
        }
        out
    }
}

// ---------------------------------------------------------------- water

/// Glasses drunk, by day key ("2026-11-11"); the last 14 days are kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Water {
    pub days: BTreeMap<String, u8>,
}

impl Water {
    pub fn today(&self, day: &str) -> u8 {
        self.days.get(day).copied().unwrap_or(0)
    }

    pub fn add(&mut self, day: &str, delta: i8) {
        let n = self.days.entry(day.to_string()).or_insert(0);
        *n = (*n as i16 + delta as i16).clamp(0, 99) as u8;
        while self.days.len() > 14 {
            let first = self.days.keys().next().cloned();
            first.map(|k| self.days.remove(&k));
        }
    }
}

/// "5/8 glasses".
pub fn fmt_glasses(n: u8, goal: u8) -> String {
    format!("{n}/{goal} glasses")
}

// ---------------------------------------------------------------- moon

/// Days in a synodic month.
const SYNODIC: f64 = 29.530588861;
/// A new moon: 6 Jan 2000 18:14 UTC (Meeus).
const NEW_MOON_UNIX: f64 = 947_182_440.0;

/// 0..1 through the lunation at `unix` (0 new, 0.5 full). Mean phase: within
/// about a day of the true one, enough for a widget.
pub fn moon_age(unix: i64) -> f64 {
    ((unix as f64 - NEW_MOON_UNIX) / 86_400.0 / SYNODIC).rem_euclid(1.0)
}

/// How much of the moon is lit, 0..1.
pub fn moon_lit(age: f64) -> f64 {
    (1.0 - (age * std::f64::consts::TAU).cos()) / 2.0
}

pub fn moon_name(age: f64) -> &'static str {
    const NAMES: [&str; 8] = ["New moon", "Waxing crescent", "First quarter", "Waxing gibbous", "Full moon", "Waning gibbous", "Last quarter", "Waning crescent"];
    NAMES[((age * 8.0 + 0.5).floor() as usize) % 8]
}

// ---------------------------------------------------------------- world clock

/// The world clock's cities and their standard UTC offsets in minutes.
/// ponytail: fixed offsets, no daylight saving; read Windows' time zones
/// (`GetDynamicTimeZoneInformation`) when the cities become a choice.
pub const CITIES: [(&str, i32); 3] = [("London", 0), ("New York", -300), ("Tokyo", 540)];

/// "HH:MM" at `offset_min` from UTC.
pub fn clock_at(unix: i64, offset_min: i32) -> String {
    let m = (unix.div_euclid(60) + offset_min as i64).rem_euclid(24 * 60);
    format!("{:02}:{:02}", m / 60, m % 60)
}

// ---------------------------------------------------------------- countdown

/// Days from `today` to `day` (both "YYYY-MM-DD"); negative once past.
pub fn days_until(today: &str, day: &str) -> Option<i64> {
    let parse = |s: &str| {
        let mut p = s.trim().splitn(3, '-');
        let y = p.next()?.parse().ok()?;
        let m: u8 = p.next()?.parse().ok()?;
        let d: u8 = p.next()?.parse().ok()?;
        ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| crate::datetime::days_from_civil(y, m, d))
    };
    Some(parse(day)? - parse(today)?)
}

// ---------------------------------------------------------------- theme builder

/// Halo Pro's theme builder: the island's ground and ink, its corner
/// radius at rest, and how see-through its ground is (0 solid, 1 the
/// most glass the builder allows).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomLook {
    pub ground: u32,
    pub ink: u32,
    pub radius: f32,
    pub glass: f32,
}

impl Default for CustomLook {
    fn default() -> Self {
        CustomLook { ground: 0x0B0D12, ink: 0xF2F5FA, radius: 14.0, glass: 0.0 }
    }
}

/// The builder's swatches, ground and ink each.
pub const SWATCHES: [(u32, u32); 6] = [(0x0B0D12, 0xF2F5FA), (0xF3F5F9, 0x141821), (0x10213A, 0xE6F0FF), (0x1E1430, 0xF4E9FF), (0x0F2A22, 0xE3FFF4), (0x2A1410, 0xFFEDE3)];

/// Halo's own palette: the pill and the eyes, dark and light
pub const PILL_DARK: u32 = 0x0B0D12;
pub const EYES_DARK: u32 = 0xF2F5FA;
pub const PILL_LIGHT: u32 = 0xF3F5F9;
pub const EYES_LIGHT: u32 = 0x141821;

// ---------------------------------------------------------------- cloud sync

/// Which of two copies of a synced file to keep: the newer by its own
/// stamp, the local one on a tie.
pub fn newer_wins(local_ms: u64, synced_ms: u64) -> bool {
    synced_ms > local_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_keep_five_free_newest_first_and_find_any_case() {
        let mut c = Clips::default();
        for t in ["a", "b", "c", "d", "e", "f"] {
            assert!(c.push(t, clip_cap(false)));
        }
        assert_eq!(c.items, ["f", "e", "d", "c", "b"]);
        assert!(!c.push(" f ", 5), "the same again changes nothing");
        assert!(c.push("c", 5));
        assert_eq!(c.items, ["c", "f", "e", "d", "b"], "a repeat moves up");
        assert!(!c.push("  ", 5));
        let mut p = Clips::default();
        p.push("Invoice 42", clip_cap(true));
        p.push("hello", clip_cap(true));
        assert_eq!(p.find("INVOICE"), ["Invoice 42"]);
        assert_eq!(p.find("").len(), 2);
    }

    #[test]
    fn water_counts_the_day_and_keeps_two_weeks() {
        let mut w = Water::default();
        w.add("2026-11-11", 1);
        w.add("2026-11-11", 4);
        assert_eq!(fmt_glasses(w.today("2026-11-11"), 8), "5/8 glasses");
        w.add("2026-11-11", -9);
        assert_eq!(w.today("2026-11-11"), 0);
        for d in 1..=20 {
            w.add(&format!("2026-10-{d:02}"), 1);
        }
        assert_eq!(w.days.len(), 14);
    }

    #[test]
    fn moon_phase_follows_the_lunation() {
        // 2026-01-03 10:03 UTC was a full moon.
        let full = moon_age(1_767_434_580);
        assert!((full - 0.5).abs() < 0.04, "{full}");
        assert_eq!(moon_name(full), "Full moon");
        assert!(moon_lit(full) > 0.98);
        assert_eq!(moon_name(moon_age(NEW_MOON_UNIX as i64)), "New moon");
    }

    #[test]
    fn world_clock_and_countdown() {
        // 2026-11-11 12:30 UTC.
        let t = 1_794_400_200;
        assert_eq!(clock_at(t, 0), "12:30");
        assert_eq!(clock_at(t, 540), "21:30");
        assert_eq!(clock_at(t, -300), "07:30");
        assert_eq!(days_until("2026-11-11", "2027-01-01"), Some(51));
        assert_eq!(days_until("2026-11-11", "2026-11-10"), Some(-1));
        assert_eq!(days_until("2026-11-11", "soon"), None);
    }

    #[test]
    fn weather_reads_open_meteo() {
        let w = parse_weather(r#"{"current":{"time":"2026-11-11T12:00","temperature_2m":31.4,"weather_code":95}}"#).unwrap();
        assert_eq!((w.temp_c, weather_words(w.code)), (31.4, "Thunder"));
        assert!(parse_weather("{}").is_none());
        assert!(weather_url(3.139, 101.687).contains("latitude=3.14&longitude=101.69"));
        // Malformed: not JSON, a string temperature, an impossible one, a huge code.
        for bad in ["<html>", r#"{"current":{"temperature_2m":"31","weather_code":1}}"#, r#"{"current":{"temperature_2m":999,"weather_code":1}}"#, r#"{"current":{"temperature_2m":30,"weather_code":99999999}}"#] {
            assert!(parse_weather(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn where_the_internet_address_says() {
        let c = parse_ip_place(r#"{"success":true,"country":"Malaysia","city":"Hulu Langat","latitude":3.1136967,"longitude":101.8141517}"#).unwrap();
        assert_eq!(c, WeatherCity { name: "Hulu Langat, Malaysia".into(), lat: 3.1136967, lng: 101.8141517 });
        let c = parse_ip_place(r#"{"success":true,"country":"Malaysia","city":"","latitude":3.1,"longitude":101.8}"#).unwrap();
        assert_eq!(c.name, "Malaysia", "no city: the country");
        for bad in ["<html>", r#"{"success":false,"message":"Reserved range"}"#, r#"{"success":true,"latitude":91,"longitude":0}"#, r#"{"success":true,"latitude":"3","longitude":101}"#] {
            assert!(parse_ip_place(bad).is_none(), "{bad}");
        }
        assert!(IP_PLACE_URL.starts_with("https://ipwho.is/"));
    }

    #[test]
    fn a_kept_reading_says_how_old_it_is() {
        let w = Weather { temp_c: 29.6, code: 2, ..Default::default() };
        let s = WeatherState { last: Some((w, 1000)), ..WeatherState::default() };
        assert_eq!(weather_tile(&s, 1000 + 60, false), ("30°C".into(), "Cloudy".into()));
        assert_eq!(weather_tile(&s, 1000 + 3 * 3600, false), ("30°C".into(), "Cloudy · 3 h ago".into()));
        let r: Weather = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
        assert_eq!(r, w, "kept across restarts");
    }

    #[test]
    fn weather_success_timeout_offline_and_malformed() {
        use crate::net::Failure;
        let w = Weather { temp_c: 31.4, code: 95, ..Default::default() };
        let mut s = WeatherState::default();
        assert!(s.due(1000, WEATHER_FRESH_S));
        assert_eq!(weather_tile(&s, 1000, true), ("—".into(), "Reading…".into()));
        s.asked();
        assert!(!s.due(1000, WEATHER_FRESH_S), "one ask at a time");
        // Success: the reading, fresh for 30 minutes.
        s.came(Ok(w), 1000, WEATHER_RETRY_FIRST_S, WEATHER_RETRY_LAST_S);
        assert_eq!(weather_tile(&s, 1000, false), ("31°C".into(), "Thunder".into()));
        assert!(!s.due(1000 + WEATHER_FRESH_S - 1, WEATHER_FRESH_S) && s.due(1000 + WEATHER_FRESH_S, WEATHER_FRESH_S));
        // A timeout later keeps the last reading, says why and how old it is.
        s.asked();
        s.came(Err(Failure::Timeout), 1000 + 3600, WEATHER_RETRY_FIRST_S, WEATHER_RETRY_LAST_S);
        assert_eq!(weather_tile(&s, 1000 + 3600, false), ("31°C".into(), "Timed out · 1 h ago".into()));
        assert_eq!(s.retry_at, Some(1000 + 3600 + 30));
        assert!(!s.due(1000 + 3600 + 29, WEATHER_FRESH_S) && s.due(1000 + 3630, WEATHER_FRESH_S));
        // Offline: no value invented, the backoff doubles.
        let mut s = WeatherState::default();
        s.came(Err(Failure::Offline), 0, WEATHER_RETRY_FIRST_S, WEATHER_RETRY_LAST_S);
        s.came(Err(Failure::Offline), 30, WEATHER_RETRY_FIRST_S, WEATHER_RETRY_LAST_S);
        assert_eq!(weather_tile(&s, 40, false), ("—".into(), "Offline".into()));
        assert_eq!(s.retry_at, Some(30 + 60));
        // Malformed waits the longest, then a good answer clears everything.
        s.came(Err(Failure::Malformed), 100, WEATHER_RETRY_FIRST_S, WEATHER_RETRY_LAST_S);
        assert_eq!((weather_tile(&s, 100, false).1.as_str(), s.retry_at), ("Bad answer", Some(100 + WEATHER_RETRY_LAST_S as i64)));
        s.came(Ok(w), 800, WEATHER_RETRY_FIRST_S, WEATHER_RETRY_LAST_S);
        assert_eq!(s, WeatherState { last: Some((w, 800)), ..WeatherState::default() });
    }

    #[test]
    fn free_and_pro_limits() {
        assert_eq!((widget_slots(false), widget_slots(true)), (2, 5));
        // Every Pro slot can hold a widget of its own: no slot that can't be filled.
        assert_eq!(widget_slots(true), Widget::ALL.len());
        assert!(Widget::ALL.iter().filter(|w| !w.pro()).count() == 2);
        assert!(newer_wins(1, 2) && !newer_wins(2, 2));
    }

    #[test]
    fn clips_pin_stays_first_and_survives_push() {
        let mut c = Clips::default();
        c.push("alpha", 2);
        c.push("beta", 2);
        assert!(c.toggle_pin("alpha"));
        assert!(c.is_pinned("alpha"));
        c.push("gamma", 2);
        c.push("delta", 2);
        assert_eq!(c.find(""), vec!["alpha", "delta", "gamma"]);
        assert_eq!(c.find("AL"), vec!["alpha"]);
        assert!(!c.toggle_pin("alpha"));
        assert_eq!(c.find(""), vec!["delta", "gamma"]);
    }
}
