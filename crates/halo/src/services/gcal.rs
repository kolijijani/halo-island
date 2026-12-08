//! Google Calendar (read-only OAuth2 PKCE) background service.
//!
//! Zero idle threads: spawns a short-lived thread only when the user clicks
//! Connect or when Today / the Dock calendar widget needs a fresh snapshot.
//! Tokens are sealed locally via DPAPI (`paths::gcal_token_path`) and never
//! written to `settings.json`.

use crate::events::{AppEvent, EventSink};
use crate::services::http::{Client, MtaGuard};
use halo_core::datetime::days_from_civil;
use halo_core::gcal::{
    self, build_auth_url, build_events_url, build_refresh_body, build_token_exchange_body, format_rfc3339_utc,
    parse_callback_query, parse_events_json, parse_token_json, pkce_challenge, pkce_verifier_from_bytes,
    GcalCalendar, GcalSettings, TOKEN_ENDPOINT,
};
use halo_core::net::Failure;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const USER_AGENT: &str = concat!("HaloIsland/", env!("CARGO_PKG_VERSION"), " (+https://github.com/kolijijani/halo-island)");
const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const AUTH_WAIT: Duration = Duration::from_secs(180);
/// Fetch events from local midnight today through +30 days.
const WINDOW_DAYS: i64 = 30;

/// Monotonic generation so a new `connect()` supersedes any previous pending
/// browser sign-in without leaking its loopback listener.
static AUTH_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub enum GcalEvent {
    /// Interactive OAuth2 sign-in completed and fetched initial events.
    Connected(GcalCalendar),
    /// Interactive sign-in failed or was cancelled.
    AuthFailed(String),
    /// Periodic or on-demand event refresh result.
    Fetched(Result<GcalCalendar, Failure>),
    /// Stored refresh token was revoked/invalid; user needs to reconnect.
    Disconnected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredToken {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
}

/// Fast existence check (no DPAPI decrypt on startup).
pub fn has_token() -> bool {
    crate::paths::gcal_token_path().exists()
}

/// Delete the sealed Google Calendar token from this PC.
pub fn disconnect() {
    AUTH_GEN.fetch_add(1, Ordering::SeqCst);
    if let Err(e) = crate::services::secret::delete(&crate::paths::gcal_token_path()) {
        crate::pwarn!("gcal: failed to delete token ({e})");
    }
}

/// Resolve OAuth `(client_id, client_secret)` from settings → runtime env →
/// compile-time env.
pub fn resolve_client(settings: &GcalSettings) -> (String, String) {
    let id = if !settings.client_id.trim().is_empty() {
        settings.client_id.trim().to_string()
    } else if let Ok(v) = std::env::var("HALO_GCAL_CLIENT_ID") {
        v.trim().to_string()
    } else {
        option_env!("HALO_GCAL_CLIENT_ID").unwrap_or("").trim().to_string()
    };

    let secret = if !settings.client_secret.trim().is_empty() {
        settings.client_secret.trim().to_string()
    } else if let Ok(v) = std::env::var("HALO_GCAL_CLIENT_SECRET") {
        v.trim().to_string()
    } else {
        option_env!("HALO_GCAL_CLIENT_SECRET").unwrap_or("").trim().to_string()
    };

    (id, secret)
}

/// Start interactive Google OAuth2 PKCE sign-in in the default browser on a
/// short-lived thread.
pub fn connect(settings: GcalSettings, sink: EventSink) {
    let gen = AUTH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let s = sink.clone();
    let spawned = std::thread::Builder::new().name("halo-gcal-auth".into()).spawn(move || {
        let _com = MtaGuard::new();
        match run_connect(&settings, gen) {
            Ok(cal) => s.send(AppEvent::Gcal(GcalEvent::Connected(cal))),
            Err(msg) => {
                if AUTH_GEN.load(Ordering::SeqCst) == gen {
                    crate::pwarn!("gcal: connect failed ({msg})");
                    s.send(AppEvent::Gcal(GcalEvent::AuthFailed(msg)));
                }
            }
        }
    });
    if spawned.is_err() {
        sink.send(AppEvent::Gcal(GcalEvent::AuthFailed("Could not start sign-in.".into())));
    }
}

/// Refresh upcoming events on a short-lived thread.
pub fn fetch(settings: GcalSettings, sink: EventSink) {
    let s = sink.clone();
    let spawned = std::thread::Builder::new().name("halo-gcal-fetch".into()).spawn(move || {
        let _com = MtaGuard::new();
        match run_fetch(&settings) {
            FetchOutcome::Ok(cal) => s.send(AppEvent::Gcal(GcalEvent::Fetched(Ok(cal)))),
            FetchOutcome::Err(f) => {
                crate::pwarn!("gcal: fetch failed ({f:?})");
                s.send(AppEvent::Gcal(GcalEvent::Fetched(Err(f))));
            }
            FetchOutcome::Revoked => {
                crate::pwarn!("gcal: token revoked; disconnecting");
                disconnect();
                s.send(AppEvent::Gcal(GcalEvent::Disconnected));
            }
        }
    });
    if spawned.is_err() {
        sink.send(AppEvent::Gcal(GcalEvent::Fetched(Err(Failure::Unreachable))));
    }
}

enum FetchOutcome {
    Ok(GcalCalendar),
    Err(Failure),
    Revoked,
}

fn run_connect(settings: &GcalSettings, gen: u64) -> Result<GcalCalendar, String> {
    let (client_id, client_secret) = resolve_client(settings);
    if client_id.is_empty() {
        return Err("Google Client ID not configured.".into());
    }

    let verifier_bytes = random_bytes::<32>().ok_or_else(|| "System RNG unavailable.".to_string())?;
    let state_bytes = random_bytes::<16>().ok_or_else(|| "System RNG unavailable.".to_string())?;
    let verifier = pkce_verifier_from_bytes(&verifier_bytes);
    let challenge = pkce_challenge(&verifier);
    let state = gcal::base64url_encode(&state_bytes);

    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Could not open local callback ({e})."))?;
    let port = listener.local_addr().map_err(|e| format!("No local port ({e})."))?.port();
    listener.set_nonblocking(true).map_err(|e| format!("Callback setup failed ({e})."))?;

    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let auth_url = build_auth_url(&client_id, &redirect_uri, &challenge, &state);
    crate::shell::open(&auth_url);

    let code = wait_for_callback(&listener, &state, gen)?;

    let client = Client::private(USER_AGENT).map_err(|e| format!("HTTP unavailable ({e})."))?;
    let body = build_token_exchange_body(&client_id, &client_secret, &code, &redirect_uri, &verifier);
    let resp = client.post_form(TOKEN_ENDPOINT, &body, HTTP_TIMEOUT).map_err(|e| format!("Token exchange failed ({e})."))?;
    if !(200..300).contains(&resp.status) {
        return Err(format!("Google rejected sign-in (HTTP {}).", resp.status));
    }
    let tok = parse_token_json(resp.body.as_bytes()).map_err(|()| "Invalid token response.".to_string())?;
    let now = crate::clock::unix_now();
    let stored = StoredToken {
        access_token: tok.access_token,
        refresh_token: tok.refresh_token.unwrap_or_default(),
        expires_at: now + tok.expires_in,
    };
    save_token(&stored).map_err(|e| format!("Could not save token ({e})."))?;

    match fetch_events_with_client(&client, &stored.access_token) {
        Ok(cal) => Ok(cal),
        Err(EventsErr::Unauthorized) => Err("Calendar access denied.".into()),
        Err(EventsErr::Other(f)) => Err(format!("Signed in, but could not load events ({f:?}).")),
    }
}

fn run_fetch(settings: &GcalSettings) -> FetchOutcome {
    let Some(mut stored) = load_token() else {
        return FetchOutcome::Err(Failure::NotConfigured);
    };
    let (client_id, client_secret) = resolve_client(settings);
    let Ok(client) = Client::private(USER_AGENT) else {
        return FetchOutcome::Err(Failure::Unreachable);
    };

    let now = crate::clock::unix_now();
    let mut refreshed = false;
    if stored.expires_at <= now + 60 {
        match refresh_token(&client, &client_id, &client_secret, &mut stored) {
            Ok(()) => refreshed = true,
            Err(RefreshErr::Revoked) => return FetchOutcome::Revoked,
            Err(RefreshErr::Other(f)) => return FetchOutcome::Err(f),
        }
    }

    match fetch_events_with_client(&client, &stored.access_token) {
        Ok(cal) => FetchOutcome::Ok(cal),
        Err(EventsErr::Unauthorized) if !refreshed => {
            match refresh_token(&client, &client_id, &client_secret, &mut stored) {
                Ok(()) => match fetch_events_with_client(&client, &stored.access_token) {
                    Ok(cal) => FetchOutcome::Ok(cal),
                    Err(EventsErr::Unauthorized) => FetchOutcome::Revoked,
                    Err(EventsErr::Other(f)) => FetchOutcome::Err(f),
                },
                Err(RefreshErr::Revoked) => FetchOutcome::Revoked,
                Err(RefreshErr::Other(f)) => FetchOutcome::Err(f),
            }
        }
        Err(EventsErr::Unauthorized) => FetchOutcome::Revoked,
        Err(EventsErr::Other(f)) => FetchOutcome::Err(f),
    }
}

enum RefreshErr {
    Revoked,
    Other(Failure),
}

fn refresh_token(client: &Client, client_id: &str, client_secret: &str, stored: &mut StoredToken) -> Result<(), RefreshErr> {
    if client_id.is_empty() || stored.refresh_token.is_empty() {
        return Err(RefreshErr::Revoked);
    }
    let body = build_refresh_body(client_id, client_secret, &stored.refresh_token);
    let resp = client
        .post_form(TOKEN_ENDPOINT, &body, HTTP_TIMEOUT)
        .map_err(|e| RefreshErr::Other(crate::services::net::failure(&e)))?;
    if resp.status == 400 || resp.status == 401 {
        return Err(RefreshErr::Revoked);
    }
    if !(200..300).contains(&resp.status) {
        return Err(RefreshErr::Other(Failure::Unreachable));
    }
    let tok = parse_token_json(resp.body.as_bytes()).map_err(|()| RefreshErr::Other(Failure::Malformed))?;
    stored.access_token = tok.access_token;
    if let Some(rt) = tok.refresh_token {
        stored.refresh_token = rt;
    }
    stored.expires_at = crate::clock::unix_now() + tok.expires_in;
    let _ = save_token(stored);
    Ok(())
}

enum EventsErr {
    Unauthorized,
    Other(Failure),
}

fn fetch_events_with_client(client: &Client, access_token: &str) -> Result<GcalCalendar, EventsErr> {
    let local = crate::clock::local_now();
    let unix = crate::clock::unix_now();
    let start_of_day = crate::clock::day_start_unix(&local, unix);
    let time_min = format_rfc3339_utc(start_of_day);
    let time_max = format_rfc3339_utc(start_of_day + WINDOW_DAYS * 86_400);
    let url = build_events_url(&time_min, &time_max);
    let auth = format!("Bearer {access_token}");

    let resp = client
        .get_with_headers(&url, &[("Authorization", &auth)], HTTP_TIMEOUT)
        .map_err(|e| EventsErr::Other(crate::services::net::failure(&e)))?;

    if resp.status == 401 {
        return Err(EventsErr::Unauthorized);
    }
    halo_core::net::answered(resp.status).map_err(EventsErr::Other)?;

    let tz_offset_s = local_utc_offset_s(&local, unix);
    parse_events_json(resp.body.as_bytes(), tz_offset_s).map_err(|()| EventsErr::Other(Failure::Malformed))
}

/// Compute local UTC offset in seconds (rounded to nearest minute) from
/// `local_now()` and `unix_now()`.
fn local_utc_offset_s(local: &halo_core::datetime::LocalDateTime, unix: i64) -> i64 {
    let local_as_utc = days_from_civil(local.year, local.month, local.day) * 86_400
        + local.hour as i64 * 3600
        + local.minute as i64 * 60
        + local.second as i64;
    let raw = local_as_utc - unix;
    ((raw + 30) / 60) * 60
}

fn wait_for_callback(listener: &TcpListener, expected_state: &str, gen: u64) -> Result<String, String> {
    let deadline = Instant::now() + AUTH_WAIT;
    while Instant::now() < deadline {
        if AUTH_GEN.load(Ordering::SeqCst) != gen {
            return Err("Sign-in cancelled.".into());
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("");
                if !path.starts_with("/callback") {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
                match parse_callback_query(query, expected_state) {
                    Ok(code) => {
                        write_callback_html(&mut stream, true, "Google Calendar connected. You can close this tab and return to Halo Island.");
                        return Ok(code);
                    }
                    Err(e) => {
                        write_callback_html(&mut stream, false, "Google Calendar sign-in did not complete. You can close this tab.");
                        return Err(format!("Sign-in failed ({e})."));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // Only runs during the interactive browser sign-in window (max 180s).
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("Callback error ({e}).")),
        }
    }
    Err("Sign-in timed out.".into())
}

fn write_callback_html(stream: &mut std::net::TcpStream, ok: bool, message: &str) {
    let title = if ok { "Connected — Halo Island" } else { "Sign-in cancelled — Halo Island" };
    let body = format!(
        "<!doctype html><html><head><meta charset='utf-8'><title>{title}</title>\
        <style>body{{margin:0;height:100vh;display:flex;align-items:center;justify-content:center;\
        background:#0b0c10;color:#eef1f6;font:500 15px/1.5 -apple-system,Segoe UI,sans-serif;}}\
        .card{{padding:28px 34px;border-radius:18px;background:#151821;border:1px solid rgba(255,255,255,.1);\
        max-width:400px;text-align:center;}}h1{{font-size:18px;margin:0 0 8px;}}p{{margin:0;opacity:.78;}}</style>\
        </head><body><div class='card'><h1>{title}</h1><p>{message}</p></div></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn save_token(token: &StoredToken) -> std::io::Result<()> {
    let json = serde_json::to_string(token).map_err(std::io::Error::other)?;
    crate::services::secret::save(&crate::paths::gcal_token_path(), &json)
}

fn load_token() -> Option<StoredToken> {
    let json = crate::services::secret::load(&crate::paths::gcal_token_path())?;
    serde_json::from_str(&json).ok()
}

fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut buf = [0u8; N];
    unsafe { BCryptGenRandom(BCRYPT_ALG_HANDLE::default(), &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().ok()?;
    Some(buf)
}
