//! Google Calendar (read-only OAuth2 PKCE) models, URL/PKCE builders, and
//! JSON parsers. Pure Rust (no OS calls) so unit tests run anywhere.

use crate::datetime::{civil_from_days, days_from_civil};
use crate::sha256::Sha256;
use crate::urlenc;
use serde::{Deserialize, Serialize};

pub const AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
pub const EVENTS_ENDPOINT: &str = "https://www.googleapis.com/calendar/v3/calendars/primary/events";
pub const SCOPE: &str = "https://www.googleapis.com/auth/calendar.readonly";

/// Refresh interval when Today or the Dock calendar widget is visible.
pub const FRESH_S: i64 = 15 * 60;
/// Backoff bounds after a network/server error while visible.
pub const RETRY_FIRST_S: u64 = 30;
pub const RETRY_LAST_S: u64 = 600;
/// Cap how many upcoming events we keep from one response.
pub const MAX_EVENTS: usize = 30;

/// Non-secret Google Calendar settings stored in `settings.json`.
/// OAuth tokens are never stored here (they live in local DPAPI storage).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GcalSettings {
    /// Connected Google account label (e.g. Gmail address); empty if disconnected.
    pub account: String,
    /// Optional OAuth Desktop Client ID override; empty uses the app default.
    pub client_id: String,
    /// Optional OAuth Desktop Client Secret override; empty uses the app default.
    pub client_secret: String,
}

/// One event from the user's primary Google Calendar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarEvent {
    pub id: String,
    pub summary: String,
    /// Local calendar date `(year, month, day)` when the event starts.
    pub start_day: (i32, u8, u8),
    /// Inclusive local calendar end date `(year, month, day)`.
    pub end_day: (i32, u8, u8),
    /// Local start `(hour, minute)` for timed events; `None` for all-day events.
    pub start_hm: Option<(u8, u8)>,
    /// Local end `(hour, minute)` for timed events; `None` for all-day events.
    pub end_hm: Option<(u8, u8)>,
    /// UTC unix timestamp of start (timed events), for sorting and live status.
    pub start_unix: Option<i64>,
    /// UTC unix timestamp of end (timed events).
    pub end_unix: Option<i64>,
    pub all_day: bool,
    pub location: Option<String>,
    /// Opened on click; `https://` only.
    pub html_link: Option<String>,
}

impl CalendarEvent {
    /// True if this event spans `(year, month, day)`.
    pub fn occurs_on(&self, year: i32, month: u8, day: u8) -> bool {
        let d = (year, month, day);
        d >= self.start_day && d <= self.end_day
    }

    /// True if a timed event is happening right now.
    pub fn is_ongoing(&self, now_unix: i64) -> bool {
        match (self.start_unix, self.end_unix) {
            (Some(s), Some(e)) => now_unix >= s && now_unix < e,
            _ => false,
        }
    }

    /// True if the event has already ended relative to `(now_unix, today)`.
    pub fn is_past(&self, now_unix: i64, today: (i32, u8, u8)) -> bool {
        if self.all_day {
            self.end_day < today
        } else if let Some(end) = self.end_unix {
            end <= now_unix
        } else if let Some(start) = self.start_unix {
            start + 3600 <= now_unix
        } else {
            self.end_day < today
        }
    }

    /// Short time string: `"All day"` or `"09:30–10:30"` / `"09:30"`.
    pub fn time_label(&self, use_24h: bool) -> String {
        if self.all_day {
            return "All day".into();
        }
        match (self.start_hm, self.end_hm) {
            (Some(s), Some(e)) if s != e => format!("{}–{}", fmt_hm(s, use_24h), fmt_hm(e, use_24h)),
            (Some(s), _) => fmt_hm(s, use_24h),
            _ => "All day".into(),
        }
    }
}

fn fmt_hm((h, m): (u8, u8), use_24h: bool) -> String {
    if use_24h {
        format!("{h:02}:{m:02}")
    } else {
        let (h12, ampm) = match h {
            0 => (12, "AM"),
            1..=11 => (h, "AM"),
            12 => (12, "PM"),
            _ => (h - 12, "PM"),
        };
        if m == 0 {
            format!("{h12} {ampm}")
        } else {
            format!("{h12}:{m:02} {ampm}")
        }
    }
}

/// Parsed snapshot of the user's primary Google Calendar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcalCalendar {
    /// Primary calendar summary (normally the user's Gmail address).
    pub account: String,
    pub events: Vec<CalendarEvent>,
}

impl GcalCalendar {
    /// True if at least one event falls on `(year, month, day)`.
    pub fn day_has_event(&self, year: i32, month: u8, day: u8) -> bool {
        self.events.iter().any(|e| e.occurs_on(year, month, day))
    }

    /// Events occurring on `(year, month, day)`.
    pub fn for_day(&self, year: i32, month: u8, day: u8) -> Vec<&CalendarEvent> {
        self.events.iter().filter(|e| e.occurs_on(year, month, day)).collect()
    }

    /// Non-past events (ongoing + upcoming today + future days), up to `limit`.
    pub fn upcoming(&self, now_unix: i64, today: (i32, u8, u8), limit: usize) -> Vec<&CalendarEvent> {
        self.events.iter().filter(|e| !e.is_past(now_unix, today)).take(limit).collect()
    }
}

/// OAuth2 token endpoint response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: i64,
}

// ------------------------------------------------------------------ PKCE & URLs

/// URL-safe base64 without padding (RFC 7636).
pub fn base64url_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
    }
    out
}

/// Build a 43-char RFC 7636 PKCE `code_verifier` from 32 random bytes.
pub fn pkce_verifier_from_bytes(random32: &[u8; 32]) -> String {
    base64url_encode(random32)
}

/// Compute `BASE64URL(SHA256(verifier))` for `code_challenge_method=S256`.
pub fn pkce_challenge(verifier: &str) -> String {
    let mut h = Sha256::new();
    h.update(verifier.as_bytes());
    base64url_encode(&h.finish())
}

/// Google OAuth2 authorization URL for loopback PKCE sign-in.
pub fn build_auth_url(client_id: &str, redirect_uri: &str, challenge: &str, state: &str) -> String {
    urlenc::with_query(
        AUTH_ENDPOINT,
        &[
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("state", state),
            ("access_type", "offline"),
            ("prompt", "consent"),
        ],
    )
}

/// Form body (`application/x-www-form-urlencoded`) to exchange an auth code.
pub fn build_token_exchange_body(client_id: &str, client_secret: &str, code: &str, redirect_uri: &str, verifier: &str) -> String {
    let mut pairs = vec![
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("grant_type", "authorization_code"),
        ("code_verifier", verifier),
    ];
    if !client_secret.is_empty() {
        pairs.push(("client_secret", client_secret));
    }
    form_body(&pairs)
}

/// Form body to refresh an expired access token.
pub fn build_refresh_body(client_id: &str, client_secret: &str, refresh_token: &str) -> String {
    let mut pairs = vec![
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ];
    if !client_secret.is_empty() {
        pairs.push(("client_secret", client_secret));
    }
    form_body(&pairs)
}

fn form_body(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(&urlenc::encode(v));
    }
    out
}

/// Build the Google Calendar `events.list` URL for `[time_min, time_max]`.
pub fn build_events_url(time_min_rfc3339: &str, time_max_rfc3339: &str) -> String {
    urlenc::with_query(
        EVENTS_ENDPOINT,
        &[
            ("singleEvents", "true"),
            ("orderBy", "startTime"),
            ("maxResults", "30"),
            ("timeMin", time_min_rfc3339),
            ("timeMax", time_max_rfc3339),
        ],
    )
}

/// Format a UTC unix timestamp as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_rfc3339_utc(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let rem = unix.rem_euclid(86_400) as u32;
    let (y, m, d) = civil_from_days(days);
    let h = rem / 3600;
    let min = (rem % 3600) / 60;
    let s = rem % 60;
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z")
}

/// Parse the query part of a loopback callback (`code=...&state=...`).
pub fn parse_callback_query(query: &str, expected_state: &str) -> Result<String, String> {
    let q = query.strip_prefix('?').unwrap_or(query);
    let mut code = None;
    let mut state = None;
    let mut err = None;
    for pair in q.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        let val = percent_decode(v);
        match k {
            "code" => code = Some(val),
            "state" => state = Some(val),
            "error" => err = Some(val),
            _ => {}
        }
    }
    if let Some(e) = err {
        return Err(e);
    }
    if state.as_deref() != Some(expected_state) {
        return Err("state_mismatch".into());
    }
    code.filter(|c| !c.is_empty()).ok_or_else(|| "missing_code".into())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ------------------------------------------------------------------ JSON parsers

#[derive(Deserialize)]
struct RawToken {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

pub fn parse_token_json(bytes: &[u8]) -> Result<TokenResponse, ()> {
    let raw: RawToken = serde_json::from_slice(bytes).map_err(|_| ())?;
    let access_token = raw.access_token.filter(|s| !s.is_empty()).ok_or(())?;
    Ok(TokenResponse {
        access_token,
        refresh_token: raw.refresh_token.filter(|s| !s.is_empty()),
        expires_in: raw.expires_in.unwrap_or(3600).max(60),
    })
}

#[derive(Deserialize)]
struct RawEventsList {
    summary: Option<String>,
    #[serde(default)]
    items: Vec<RawEvent>,
}

#[derive(Deserialize)]
struct RawEvent {
    id: Option<String>,
    status: Option<String>,
    summary: Option<String>,
    location: Option<String>,
    #[serde(rename = "htmlLink")]
    html_link: Option<String>,
    start: Option<RawEventDate>,
    end: Option<RawEventDate>,
}

#[derive(Deserialize)]
struct RawEventDate {
    date: Option<String>,
    #[serde(rename = "dateTime")]
    date_time: Option<String>,
}

/// Parse Google Calendar API v3 `events.list` JSON.
/// `tz_offset_s` is the machine's local UTC offset in seconds (e.g. `+28800` for UTC+8).
pub fn parse_events_json(bytes: &[u8], tz_offset_s: i64) -> Result<GcalCalendar, ()> {
    let raw: RawEventsList = serde_json::from_slice(bytes).map_err(|_| ())?;
    let account = raw.summary.unwrap_or_default().trim().to_string();
    let mut events = Vec::new();

    for item in raw.items.into_iter().take(MAX_EVENTS * 2) {
        if item.status.as_deref() == Some("cancelled") {
            continue;
        }
        let Some(start) = item.start else { continue };
        let summary = item
            .summary
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "(No title)".into());
        let id = item.id.unwrap_or_default();
        let location = item.location.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let html_link = item
            .html_link
            .map(|s| s.trim().to_string())
            .filter(|u| u.starts_with("https://") && !u.contains(char::is_whitespace));

        if let Some(dt_str) = start.date_time.as_deref() {
            let Some(start_unix) = parse_rfc3339_unix(dt_str) else { continue };
            let (start_day, start_hm) = unix_to_local_parts(start_unix, tz_offset_s);
            let end_unix = item.end.as_ref().and_then(|e| e.date_time.as_deref()).and_then(parse_rfc3339_unix);
            let (end_day, end_hm) = match end_unix {
                Some(eu) => {
                    // An event ending exactly at 00:00 belongs to the previous day for grid dots.
                    let adj = if eu > start_unix { eu - 1 } else { eu };
                    let (ed, _) = unix_to_local_parts(adj, tz_offset_s);
                    let (_, ehm) = unix_to_local_parts(eu, tz_offset_s);
                    (ed, Some(ehm))
                }
                None => (start_day, None),
            };
            events.push(CalendarEvent {
                id,
                summary,
                start_day,
                end_day: end_day.max(start_day),
                start_hm: Some(start_hm),
                end_hm,
                start_unix: Some(start_unix),
                end_unix,
                all_day: false,
                location,
                html_link,
            });
        } else if let Some(d_str) = start.date.as_deref() {
            let Some(start_day) = parse_ymd(d_str) else { continue };
            // Google Calendar all-day `end.date` is exclusive (next day).
            let end_day = item
                .end
                .as_ref()
                .and_then(|e| e.date.as_deref())
                .and_then(parse_ymd)
                .map(|(ey, em, ed)| {
                    let s_days = days_from_civil(start_day.0, start_day.1, start_day.2);
                    let e_days = (days_from_civil(ey, em, ed) - 1).max(s_days);
                    civil_from_days(e_days)
                })
                .unwrap_or(start_day);
            events.push(CalendarEvent {
                id,
                summary,
                start_day,
                end_day,
                start_hm: None,
                end_hm: None,
                start_unix: None,
                end_unix: None,
                all_day: true,
                location,
                html_link,
            });
        }

        if events.len() >= MAX_EVENTS {
            break;
        }
    }

    events.sort_by(|a, b| {
        a.start_day
            .cmp(&b.start_day)
            .then_with(|| b.all_day.cmp(&a.all_day))
            .then_with(|| a.start_unix.cmp(&b.start_unix))
    });

    Ok(GcalCalendar { account, events })
}

fn unix_to_local_parts(unix: i64, tz_offset_s: i64) -> ((i32, u8, u8), (u8, u8)) {
    let local = unix + tz_offset_s;
    let days = local.div_euclid(86_400);
    let rem = local.rem_euclid(86_400) as u32;
    let ymd = civil_from_days(days);
    let h = (rem / 3600) as u8;
    let m = ((rem % 3600) / 60) as u8;
    (ymd, (h, m))
}

fn parse_ymd(s: &str) -> Option<(i32, u8, u8)> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i32 = s.get(0..4)?.parse().ok()?;
    let m: u8 = s.get(5..7)?.parse().ok()?;
    let d: u8 = s.get(8..10)?.parse().ok()?;
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((y, m, d))
}

/// Parse RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS(.fff)?(Z|±HH:MM)`) into UTC unix seconds.
pub fn parse_rfc3339_unix(s: &str) -> Option<i64> {
    let s = s.trim();
    let (y, m, d) = parse_ymd(s)?;
    let sep = *s.as_bytes().get(10)?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let h: i64 = s.get(11..13)?.parse().ok()?;
    if *s.as_bytes().get(13)? != b':' {
        return None;
    }
    let min: i64 = s.get(14..16)?.parse().ok()?;
    if *s.as_bytes().get(16)? != b':' {
        return None;
    }
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let mut rest = s.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        rest = after_dot.get(frac_len..)?;
    }
    let tz_s: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) && rest.as_bytes()[3] == b':' {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let th: i64 = rest.get(1..3)?.parse().ok()?;
        let tm: i64 = rest.get(4..6)?.parse().ok()?;
        sign * (th * 3600 + tm * 60)
    } else {
        return None;
    };
    let days = days_from_civil(y, m, d);
    Some(days * 86_400 + h * 3600 + min * 60 + sec - tz_s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(pkce_challenge(verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn callback_query_validates_state_and_extracts_code() {
        assert_eq!(parse_callback_query("?state=abc&code=4%2F0Axyz", "abc"), Ok("4/0Axyz".into()));
        assert_eq!(parse_callback_query("state=wrong&code=123", "abc"), Err("state_mismatch".into()));
        assert_eq!(parse_callback_query("error=access_denied&state=abc", "abc"), Err("access_denied".into()));
    }

    #[test]
    fn parses_google_events_timed_all_day_and_cancelled() {
        let json = br#"{
            "summary": "ali@gmail.com",
            "items": [
                {
                    "id": "1",
                    "status": "confirmed",
                    "summary": "Design Sync",
                    "location": "Google Meet",
                    "htmlLink": "https://calendar.google.com/event?eid=1",
                    "start": { "dateTime": "2026-12-07T02:00:00Z" },
                    "end": { "dateTime": "2026-12-07T03:00:00Z" }
                },
                {
                    "id": "2",
                    "status": "confirmed",
                    "summary": "Public Holiday",
                    "start": { "date": "2026-12-08" },
                    "end": { "date": "2026-12-09" }
                },
                {
                    "id": "3",
                    "status": "cancelled",
                    "summary": "Cancelled Call",
                    "start": { "dateTime": "2026-12-07T05:00:00Z" }
                }
            ]
        }"#;
        let cal = parse_events_json(json, 8 * 3600).unwrap();
        assert_eq!(cal.account, "ali@gmail.com");
        assert_eq!(cal.events.len(), 2);

        let e0 = &cal.events[0];
        assert_eq!(e0.summary, "Design Sync");
        assert_eq!(e0.start_day, (2026, 12, 7));
        assert_eq!(e0.start_hm, Some((10, 0)));
        assert_eq!(e0.end_hm, Some((11, 0)));
        assert_eq!(e0.time_label(true), "10:00–11:00");
        assert_eq!(e0.time_label(false), "10 AM–11 AM");
        assert!(cal.day_has_event(2026, 12, 7));

        let e1 = &cal.events[1];
        assert!(e1.all_day);
        assert_eq!(e1.start_day, (2026, 12, 8));
        assert_eq!(e1.end_day, (2026, 12, 8));
        assert!(cal.day_has_event(2026, 12, 8));
        assert!(!cal.day_has_event(2026, 12, 9));
    }

    #[test]
    fn rfc3339_round_trip_and_offset() {
        let u = parse_rfc3339_unix("2026-12-07T10:30:00+08:00").unwrap();
        assert_eq!(format_rfc3339_utc(u), "2026-12-07T02:30:00Z");
    }

    #[test]
    fn parses_token_response() {
        let raw = br#"{"access_token":"ya29.abc","refresh_token":"1//def","expires_in":3599}"#;
        let t = parse_token_json(raw).unwrap();
        assert_eq!(t.access_token, "ya29.abc");
        assert_eq!(t.refresh_token.as_deref(), Some("1//def"));
        assert_eq!(t.expires_in, 3599);
    }
}
