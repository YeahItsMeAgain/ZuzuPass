//! Tauri shell for ZuzuPass.
//!
//! Backend browser login (auth/login -> authUrl in the system browser
//! -> deep-link callback -> auth/token), token refresh on 401, saved
//! bus profiles, and the two ride calls (getJourneyAccessPoint
//! approval + createRide) under the soldier's own account.
//! Tokens/profiles persist as JSON in the app-local data dir (0600
//! where the OS supports it); migrating tokens to Android Keystore is
//! tracked before any wider release.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{Emitter, Manager, State};
use zuzu_core::{
    ActiveRideTicket, BusProfile, BusRoute, BusStop, CreateRideArgs, Gps, JourneyApproval,
    Operator, Ticket, ValidatedPair, base36_encode_str, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_operators,
    parse_route_list, parse_route_stops, parse_ticket, parse_validated, search_params,
    stops_params, suggest_params, validate_scan as core_validate_scan, validated_body,
};

const API_BASE: &str = "https://zuzu.prat.idf.il/api/";
const FRONTEND_URL: &str = "zuzupass://auth-callback";
// The official app sends its native version (BuildConfig 1.4.0).
// Keep this in sync with the version you last verified in ZUZU.
const APP_VERSION: &str = "1.4.0";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    pending_ticket: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct DiagEntry {
    ts: i64,
    kind: String,
    message: String,
}

const DIAG_CAP: usize = 600;
const DIAG_TEXT_MAX_CHARS: usize = 8000;

#[derive(Default)]
struct AppState {
    tokens: Mutex<Option<Tokens>>,
    client: reqwest::Client,
    diag: Mutex<Vec<DiagEntry>>,
    trio_flags: Mutex<Option<(bool, bool)>>,
    csrf_token: Mutex<Option<String>>,
}

fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let p1 = lat1.to_radians();
    let p2 = lat2.to_radians();
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * R * a.clamp(0.0, 1.0).sqrt().asin()
}

fn epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Recursively replace values of any key containing "token"
/// (case-insensitive) with "***". Applied to every journaled body/response.
fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if k.to_ascii_lowercase().contains("token") {
                    out.insert(k.clone(), Value::String("***".to_string()));
                } else {
                    out.insert(k.clone(), redact_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        other => other.clone(),
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// JSON text is redacted via `redact_value`; non-JSON text is passed through
/// (stored-token scrubbing in `diag_log` covers echoed secrets).
fn redacted_text(text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(v) => serde_json::to_string(&redact_value(&v)).unwrap_or_else(|_| text.to_string()),
        Err(_) => text.to_string(),
    }
}

/// Diagnostics exports keep ONE zip in Downloads (fixed name,
/// overwritten per export). Remove every previously exported
/// timestamped zip there and any app-data copies.
fn purge_old_diag_zips(app: &tauri::AppHandle) {
    let mut dirs = vec![std::path::PathBuf::from("/storage/emulated/0/Download")];
    if let Ok(d) = data_dir(app) {
        dirs.push(d.join("diagnostics"));
    }
    for dir in dirs {
        let in_app_diag_dir = dir.ends_with("diagnostics");
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.ends_with(".zip") {
                    continue;
                }
                let is_old_timestamped = name.starts_with("ZuzuPass-diagnostics-");
                let is_app_copy = in_app_diag_dir && name.starts_with("ZuzuPass-diagnostics");
                if is_old_timestamped || is_app_copy {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
}

fn diag_log(state: &AppState, kind: &str, message: String) {
    // Scrub any currently stored token values if they somehow appear in text.
    let secrets: Vec<String> = match state.tokens.lock() {
        Ok(guard) => guard
            .as_ref()
            .map(|t| vec![t.access_token.clone(), t.refresh_token.clone()])
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let mut message = message;
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        message = message.replace(secret.as_str(), "***");
    }
    if let Ok(mut journal) = state.diag.lock() {
        journal.push(DiagEntry {
            ts: epoch_secs(),
            kind: kind.to_string(),
            message,
        });
        if journal.len() > DIAG_CAP {
            let drop = journal.len() - DIAG_CAP;
            journal.drain(..drop);
        }
    }
}

fn data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map_err(|e| format!("app data dir: {e}"))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json<T: Serialize>(path: &std::path::Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn tokens_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("tokens.json"))
}

fn profiles_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("profiles.json"))
}

fn active_ticket_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("active_ticket.json"))
}

fn load_tokens(app: &tauri::AppHandle, state: &AppState) -> Option<Tokens> {
    if let Some(t) = state.tokens.lock().unwrap().clone() {
        return Some(t);
    }
    let t: Option<Tokens> = tokens_path(app).ok().and_then(|p| read_json(&p));
    if let Some(ref v) = t {
        *state.tokens.lock().unwrap() = Some(v.clone());
    }
    t
}

fn store_tokens(app: &tauri::AppHandle, state: &AppState, t: &Tokens) -> Result<(), String> {
    *state.tokens.lock().unwrap() = Some(t.clone());
    write_json(&tokens_path(app)?, t)
}

fn operation_id() -> &'static str {
    // Official: App Insights W3C trace id — hyphen-less 32-hex,
    // generated once per app session (generateW3CId, disasm fn10189),
    // stable across requests. Mirror that shape exactly: a hyphenated
    // per-request UUID was the last proven wire diff vs fn18336.
    static OPERATION_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    OPERATION_ID.get_or_init(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut x = now ^ (std::process::id() as u128) << 64;
        let mut rng = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let a = rng();
        let b = rng();
        format!("{:016x}{:016x}", (a >> 64) as u64, b as u64)
    })
}

fn headers(access: Option<&str>, uuid: Option<&str>) -> reqwest::header::HeaderMap {
    let mut h = reqwest::header::HeaderMap::new();
    if let Some(t) = access {
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {t}")) {
            h.insert("Authorization", v);
        }
    }
    if let Some(u) = uuid {
        if let Ok(v) = reqwest::header::HeaderValue::from_str(u) {
            h.insert("auth-uuid", v);
        }
    }
    h.insert("native-app", "true".parse().unwrap());
    h.insert("app-version", APP_VERSION.parse().unwrap());
    h.insert("operation-Id", operation_id().parse().unwrap());
    // axios RN default Accept (fn13286) — match the official stack.
    h.insert(
        "Accept",
        "application/json, text/plain, */*".parse().unwrap(),
    );
    h
}

/// Capture the server-issued `csrf-token` cookie from any response
/// (web client echoes it as a header on approval+createRide -
/// WEBCOMPARE D1). Only presence/length is journaled, never the value.
fn capture_csrf(state: &AppState, headers: &reqwest::header::HeaderMap) {
    for value in headers.get_all(reqwest::header::SET_COOKIE).iter() {
        let Ok(text) = value.to_str() else { continue };
        for part in text.split(';') {
            let part = part.trim().trim_matches('"');
            if let Some(v) = part.strip_prefix("csrf-token=") {
                let v = v.trim().trim_matches('"');
                if v.is_empty() {
                    continue;
                }
                let v = v.to_string();
                let changed = match state.csrf_token.lock() {
                    Ok(mut guard) => {
                        let changed = guard.as_deref() != Some(v.as_str());
                        *guard = Some(v.clone());
                        changed
                    }
                    Err(_) => false,
                };
                if changed {
                    diag_log(
                        state,
                        "http",
                        format!("csrf-token cookie captured (len {})", v.len()),
                    );
                }
            }
        }
    }
}

fn csrf_header_value(state: &AppState) -> Option<String> {
    state.csrf_token.lock().ok().and_then(|g| g.clone())
}

async fn raw_post_full(
    state: &AppState,
    path: &str,
    body: &Value,
    access: Option<&str>,
    uuid: Option<&str>,
) -> Result<(u16, Value, String), String> {
    // Journal ride request bodies (redacted) so createRide 400s are debuggable.
    // Authorization headers are never logged.
    if path.to_ascii_lowercase().contains("ride") {
        diag_log(
            state,
            "http",
            format!(
                "POST {path} request: {}",
                truncate_chars(
                    &serde_json::to_string(&redact_value(body))
                        .unwrap_or_else(|_| "<unserializable body>".to_string()),
                    DIAG_TEXT_MAX_CHARS
                )
            ),
        );
    }
    let url = format!("{API_BASE}{path}");
    let mut hdrs = headers(access, uuid);
    // Web parity (WEBCOMPARE D1): echo the csrf-token cookie as a
    // header on the two mutating ride calls only.
    if path == "rides/getJourneyAccessPoint" || path == "rides/createRide" {
        if let Some(csrf) = csrf_header_value(state) {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(&csrf) {
                hdrs.insert("csrf-token", v);
            }
        }
    }
    let resp = state
        .client
        .post(&url)
        .headers(hdrs)
        .json(body)
        .send()
        .await
        .map_err(|e| format!("POST {path} network error: {e}"))?;
    capture_csrf(state, resp.headers());
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    diag_log(
        state,
        "http",
        format!(
            "POST {path} -> {status}: {}",
            truncate_chars(&redacted_text(&text), DIAG_TEXT_MAX_CHARS)
        ),
    );
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::String(text.clone()));
    Ok((status.as_u16(), parsed, text))
}

async fn raw_post(
    state: &AppState,
    path: &str,
    body: &Value,
    access: Option<&str>,
    uuid: Option<&str>,
) -> Result<Value, String> {
    let (code, parsed, text) = raw_post_full(state, path, body, access, uuid).await?;
    if (200..300).contains(&code) {
        Ok(parsed)
    } else {
        let status = reqwest::StatusCode::from_u16(code)
            .map(|s| s.to_string())
            .unwrap_or_else(|_| code.to_string());
        Err(format!("POST {path} -> {status}: {text}"))
    }
}

async fn raw_get_full(
    state: &AppState,
    path: &str,
    access: Option<&str>,
    uuid: Option<&str>,
) -> Result<(u16, Value, String), String> {
    let url = format!("{API_BASE}{path}");
    let resp = state
        .client
        .get(&url)
        .headers(headers(access, uuid))
        .send()
        .await
        .map_err(|e| format!("GET {path} network error: {e}"))?;
    capture_csrf(state, resp.headers());
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    diag_log(
        state,
        "http",
        format!(
            "GET {path} -> {status}: {}",
            truncate_chars(&redacted_text(&text), DIAG_TEXT_MAX_CHARS)
        ),
    );
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::String(text.clone()));
    Ok((status.as_u16(), parsed, text))
}

async fn raw_get(
    state: &AppState,
    path: &str,
    access: Option<&str>,
    uuid: Option<&str>,
) -> Result<Value, String> {
    let (code, parsed, text) = raw_get_full(state, path, access, uuid).await?;
    if (200..300).contains(&code) {
        Ok(parsed)
    } else {
        let status = reqwest::StatusCode::from_u16(code)
            .map(|s| s.to_string())
            .unwrap_or_else(|_| code.to_string());
        Err(format!("GET {path} -> {status}: {text}"))
    }
}

async fn refresh_tokens(
    app: &tauri::AppHandle,
    state: &AppState,
    current: &Tokens,
) -> Result<Tokens, String> {
    let v = raw_post(
        state,
        "auth/refresh",
        &json!({ "token": current.refresh_token }),
        None,
        None,
    )
    .await?;
    let data = v.get("data").unwrap_or(&v);
    let access = data
        .get("accessToken")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("refresh response missing accessToken: {v}"))?
        .to_owned();
    let refresh = data
        .get("refreshToken")
        .and_then(|x| x.as_str())
        .map(|s| s.to_owned())
        .unwrap_or_else(|| current.refresh_token.clone());
    let next = Tokens {
        access_token: access,
        refresh_token: refresh,
        uuid: current.uuid.clone(),
        pending_ticket: None,
    };
    store_tokens(app, state, &next)?;
    Ok(next)
}

fn status_text(code: u16) -> String {
    reqwest::StatusCode::from_u16(code)
        .map(|s| s.to_string())
        .unwrap_or_else(|_| code.to_string())
}

/// Authenticated POST with one 401 -> refresh -> retry (F-012).
/// Journaling happens in `raw_post_full` (request body for ride endpoints +
/// `POST <path> -> <status>: <redacted response>` after each attempt).
async fn authed_post(
    app: &tauri::AppHandle,
    state: &AppState,
    path: &str,
    body: &Value,
) -> Result<Value, String> {
    let mut tokens = load_tokens(app, state)
        .filter(|t| !t.access_token.is_empty())
        .ok_or("not logged in: run login first")?;
    let (code, parsed, text) = raw_post_full(
        state,
        path,
        body,
        Some(&tokens.access_token),
        Some(&tokens.uuid),
    )
    .await?;
    if (200..300).contains(&code) {
        return Ok(parsed);
    }
    if code == 401 {
        let original = format!("POST {path} -> {}: {text}", status_text(code));
        tokens = refresh_tokens(app, state, &tokens).await.map_err(|re| {
            format!("session expired and refresh failed ({re}). Log in again. Original: {original}")
        })?;
        let (code, parsed, text) = raw_post_full(
            state,
            path,
            body,
            Some(&tokens.access_token),
            Some(&tokens.uuid),
        )
        .await?;
        if (200..300).contains(&code) {
            return Ok(parsed);
        }
        return Err(format!("POST {path} -> {}: {text}", status_text(code)));
    }
    Err(format!("POST {path} -> {}: {text}", status_text(code)))
}

/// Authenticated GET with one 401 -> refresh -> retry (F-012), mirroring
/// `authed_post`. `path` may already carry a query string. Journaling
/// happens in `raw_get_full`.
async fn authed_get(app: &tauri::AppHandle, state: &AppState, path: &str) -> Result<Value, String> {
    let mut tokens = load_tokens(app, state)
        .filter(|t| !t.access_token.is_empty())
        .ok_or("not logged in: run login first")?;
    let (code, parsed, text) =
        raw_get_full(state, path, Some(&tokens.access_token), Some(&tokens.uuid)).await?;
    if (200..300).contains(&code) {
        return Ok(parsed);
    }
    if code == 401 {
        let original = format!("GET {path} -> {}: {text}", status_text(code));
        tokens = refresh_tokens(app, state, &tokens).await.map_err(|re| {
            format!("session expired and refresh failed ({re}). Log in again. Original: {original}")
        })?;
        let (code, parsed, text) =
            raw_get_full(state, path, Some(&tokens.access_token), Some(&tokens.uuid)).await?;
        if (200..300).contains(&code) {
            return Ok(parsed);
        }
        return Err(format!("GET {path} -> {}: {text}", status_text(code)));
    }
    Err(format!("GET {path} -> {}: {text}", status_text(code)))
}

/// axios's query `encode` (Hermes fn13160, passed by `buildURL` fn13161
/// to `AxiosURLSearchParams.toString` fn13167): JS `encodeURIComponent`,
/// then `%3A`->`:`, `%24`->`$`, `%2C`->`,`, `%20`->`+`. Brackets stay
/// `%5B`/`%5D`, so a nested `srcGPS` becomes `srcGPS%5Blat%5D=..`.
/// (`encodeURIComponent` leaves `A-Za-z0-9-_.!~*'()` unescaped; the
/// `:`, `$`, `,` restorations of fn13160 make them unescaped too.)
fn axios_query_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')'
            | b':'
            | b'$'
            | b',' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Join ordered query pairs with axios encoding (keys keep their
/// literal bracket form here; `axios_query_encode` percent-encodes
/// them to `srcGPS%5Blat%5D=..` exactly like the official client).
fn qs(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", axios_query_encode(k), axios_query_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

mod commands {
    use super::*;

    #[derive(Debug, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ScanInfoDto {
        pub payload: String,
        pub agency_code: u32,
        pub length: usize,
    }

    #[tauri::command]
    pub fn validate_scan(payload: String) -> Result<ScanInfoDto, String> {
        let info = core_validate_scan(&payload).map_err(|e| e.to_string())?;
        Ok(ScanInfoDto {
            payload: info.payload,
            agency_code: info.agency_code,
            length: info.length,
        })
    }

    #[tauri::command]
    pub fn base36_encode(text: String) -> Result<String, String> {
        Ok(base36_encode_str(&text))
    }

    #[derive(Debug, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct AuthStatusDto {
        pub logged_in: bool,
        pub uuid: String,
        pub has_pending_ticket: bool,
    }

    #[tauri::command]
    pub fn auth_status(app: tauri::AppHandle, state: State<'_, AppState>) -> AuthStatusDto {
        match load_tokens(&app, &state) {
            Some(t) => AuthStatusDto {
                logged_in: !t.access_token.is_empty(),
                uuid: t.uuid.clone(),
                has_pending_ticket: t.pending_ticket.is_some(),
            },
            None => AuthStatusDto {
                logged_in: false,
                uuid: String::new(),
                has_pending_ticket: false,
            },
        }
    }

    /// Step 1 of login: POST auth/login, remember the server ticket,
    /// return authUrl for the UI to open in the system browser (F-012).
    #[tauri::command]
    pub async fn login_start(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
    ) -> Result<String, String> {
        let v = raw_post(
            &state,
            "auth/login",
            &json!({ "frontendUrl": FRONTEND_URL }),
            None,
            None,
        )
        .await?;
        let data = v.get("data").unwrap_or(&v);
        let auth_url = data
            .get("authUrl")
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("auth/login response missing authUrl: {v}"))?
            .to_owned();
        let ticket = data.get("ticket").and_then(|x| x.as_str()).unwrap_or("");
        let mut t = load_tokens(&app, &state).unwrap_or(Tokens {
            access_token: String::new(),
            refresh_token: String::new(),
            uuid: String::new(),
            pending_ticket: None,
        });
        t.pending_ticket = Some(ticket.to_owned());
        store_tokens(&app, &state, &t)?;
        Ok(auth_url)
    }

    /// Step 2 of login: exchange the stored ticket, then checkAuth for uuid.
    #[tauri::command]
    pub async fn login_exchange(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
    ) -> Result<AuthStatusDto, String> {
        let mut t = load_tokens(&app, &state).ok_or("no pending login: tap Login first")?;
        let ticket = t
            .pending_ticket
            .take()
            .ok_or("no pending ticket: tap Login first")?;
        let v = raw_post(
            &state,
            "auth/token",
            &json!({ "ticket": ticket }),
            None,
            None,
        )
        .await?;
        let data = v.get("data").unwrap_or(&v);
        t.access_token = data
            .get("accessToken")
            .and_then(|x| x.as_str())
            .ok_or_else(|| format!("auth/token response missing accessToken: {v}"))?
            .to_owned();
        t.refresh_token = data
            .get("refreshToken")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_owned();
        store_tokens(&app, &state, &t)?;
        // Best-effort uuid fetch (passengers/checkAuth). Failure is
        // non-fatal here: the UI can retry via auth_status/refresh.
        match raw_get(
            &state,
            "passengers/checkAuth",
            Some(&t.access_token),
            Some(&t.uuid),
        )
        .await
        {
            Ok(cv) => {
                let cdata = cv.get("data").unwrap_or(&cv);
                if let Some(u) = cdata.get("uuid").and_then(|x| x.as_str()) {
                    t.uuid = u.to_owned();
                    let _ = store_tokens(&app, &state, &t);
                }
            }
            Err(e) => eprintln!("checkAuth after login failed (continuing): {e}"),
        }
        Ok(AuthStatusDto {
            logged_in: !t.access_token.is_empty(),
            uuid: t.uuid.clone(),
            has_pending_ticket: false,
        })
    }

    #[tauri::command]
    pub fn logout(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<(), String> {
        *state.tokens.lock().unwrap() = None;
        if let Ok(p) = tokens_path(&app) {
            let _ = std::fs::remove_file(p);
        }
        Ok(())
    }

    fn load_profiles(app: &tauri::AppHandle) -> Vec<BusProfile> {
        profiles_path(app)
            .ok()
            .and_then(|p| read_json::<Vec<BusProfile>>(&p))
            .unwrap_or_default()
    }

    #[tauri::command]
    pub fn list_profiles(app: tauri::AppHandle) -> Vec<BusProfile> {
        load_profiles(&app)
    }

    #[tauri::command]
    pub fn save_profile(
        app: tauri::AppHandle,
        profile: BusProfile,
    ) -> Result<Vec<BusProfile>, String> {
        core_validate_scan(&profile.payload).map_err(|e| format!("invalid payload: {e}"))?;
        let mut profiles = load_profiles(&app);
        profiles.retain(|p| p.id != profile.id);
        profiles.push(profile);
        write_json(&profiles_path(&app)?, &profiles)?;
        Ok(profiles)
    }

    /// Persist the currently active issued ticket ({profile, journeyQr,
    /// timeLeftForActiveRide, date, createdAt}) so the QR survives app
    /// restarts for the ride's whole validity window. Stored as plain
    /// JSON in the app-private dir, same as profiles.
    #[tauri::command]
    pub fn save_active_ticket(
        app: tauri::AppHandle,
        ticket: serde_json::Value,
    ) -> Result<(), String> {
        if ticket
            .get("journeyQr")
            .and_then(|v| v.as_str())
            .map(|s| s.is_empty())
            .unwrap_or(true)
        {
            return Err("active ticket missing journeyQr".to_string());
        }
        write_json(&active_ticket_path(&app)?, &ticket)
    }

    #[tauri::command]
    pub fn load_active_ticket(app: tauri::AppHandle) -> Result<Option<serde_json::Value>, String> {
        let path = active_ticket_path(&app)?;
        if !path.exists() {
            return Ok(None);
        }
        match std::fs::read_to_string(&path) {
            Ok(raw) => Ok(serde_json::from_str(&raw).ok()),
            Err(e) => Err(format!("read active ticket: {e}")),
        }
    }

    #[tauri::command]
    pub fn clear_active_ticket(app: tauri::AppHandle) -> Result<(), String> {
        let path = active_ticket_path(&app)?;
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("clear active ticket: {e}"))?;
        }
        Ok(())
    }

    #[tauri::command]
    pub fn delete_profile(app: tauri::AppHandle, id: String) -> Result<Vec<BusProfile>, String> {
        let mut profiles = load_profiles(&app);
        profiles.retain(|p| p.id != id);
        write_json(&profiles_path(&app)?, &profiles)?;
        Ok(profiles)
    }

    // ---------- Official route picker (F-004/F-005/F-006/F-007) ----------
    // All calls go through authed_get/authed_post, so they journal
    // exactly like the diag probes. Responses are parsed in core;
    // the stops endpoint's shapes polylines never reach the frontend.

    #[tauri::command]
    pub async fn list_operators(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
    ) -> Result<Vec<Operator>, String> {
        let v = authed_get(&app, &state, "PublicTransportOperator").await?;
        parse_operators(&v)
    }

    #[tauri::command]
    pub async fn suggest_bus_routes(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
        agency_id: u32,
        language_code: String,
        lat: f64,
        lon: f64,
    ) -> Result<Vec<BusRoute>, String> {
        let path = format!(
            "routes/bus/suggest?{}",
            qs(&suggest_params(agency_id, &language_code, Gps { lat, lon }))
        );
        let v = authed_get(&app, &state, &path).await?;
        parse_route_list(&v)
    }

    #[tauri::command]
    pub async fn search_bus_routes(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
        text: String,
        agency_id: u32,
        language_code: String,
        lat: f64,
        lon: f64,
    ) -> Result<Vec<BusRoute>, String> {
        // base36(utf8(text)) happens inside the core param builder.
        let path = format!(
            "routes/bus/search?{}",
            qs(&search_params(
                &text,
                agency_id,
                &language_code,
                Gps { lat, lon }
            ))
        );
        let v = authed_get(&app, &state, &path).await?;
        parse_route_list(&v)
    }

    #[tauri::command]
    pub async fn get_route_stops(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
        route_short_name: String,
        line_catalog_number: Value,
        lat: f64,
        lon: f64,
        language_code: String,
    ) -> Result<Vec<BusRoute>, String> {
        let path = format!(
            "routes/bus/stops?{}",
            qs(&stops_params(
                &route_short_name,
                &line_catalog_number,
                Gps { lat, lon },
                &language_code,
            ))
        );
        let v = authed_get(&app, &state, &path).await?;
        parse_route_stops(&v)
    }

    #[tauri::command]
    pub async fn validate_route_stops(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
        pairs: Vec<(Value, Value, Value)>,
        language_code: String,
        agency_id: u32,
    ) -> Result<Vec<ValidatedPair>, String> {
        let body = validated_body(&pairs, &language_code, agency_id);
        let v = authed_post(&app, &state, "routes/bus/stops/validated", &body).await?;
        parse_validated(&v)
    }

    /// Per-ride destination picked at create-confirm (raw stop id).
    #[derive(Debug, Clone, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct DestinationOverrideDto {
        pub id: Value,
        pub description: String,
        pub lat: f64,
        pub lon: f64,
    }

    impl From<&DestinationOverrideDto> for BusStop {
        fn from(d: &DestinationOverrideDto) -> Self {
            BusStop {
                id: d.id.clone(),
                description: d.description.clone(),
                lat: d.lat,
                lon: d.lon,
                stop_code: None,
            }
        }
    }

    // ---------- Diagnostics (on-device only; tokens never journaled/exported) ----------

    #[tauri::command]
    pub fn diag_journal(state: State<'_, AppState>) -> Vec<DiagEntry> {
        state.diag.lock().map(|j| j.clone()).unwrap_or_default()
    }

    #[tauri::command]
    pub fn diag_note(state: State<'_, AppState>, kind: String, message: String) {
        diag_log(
            &state,
            &kind,
            truncate_chars(&message.replace(['\n', '\r'], " "), 2000),
        );
    }

    fn probe_outcome(label: &str, result: &Result<Value, String>) -> String {
        match result {
            Ok(v) => {
                let len = serde_json::to_string(&redact_value(v))
                    .map(|s| s.chars().count())
                    .unwrap_or(0);
                format!("{label}: ok ({len} chars)")
            }
            Err(e) => {
                if e.contains("not logged in") {
                    format!("{label}: failed (not logged in)")
                } else {
                    format!("{label}: failed")
                }
            }
        }
    }

    /// Read-only probes through the same authed helpers (so they journal):
    /// a) GET PublicTransportOperator (operators list), a2) POST featureflag
    /// trio-gate read (fn14721, DIAGNOSIS D2), b) approval (F-005) when GPS+profile,
    /// c) routes/bus/suggest -> search variants -> stops -> stops/validated
    /// chained from the best candidate (F-006, probes v3). Never creates a ride.
    #[tauri::command]
    pub async fn diag_run_probes(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
        lat: f64,
        lon: f64,
    ) -> Result<String, String> {
        let mut outcomes: Vec<String> = Vec::new();
        let profiles = load_profiles(&app);
        let first = profiles.first();
        // agencyCode = last-3 digits of the scanned payload (F-004/F-006).
        let agency: Option<String> = first.map(|p| {
            let payload: Vec<char> = p.payload.chars().collect();
            let start = payload.len().saturating_sub(3);
            payload[start..].iter().collect()
        });
        diag_log(
            &state,
            "probe",
            format!(
                "probes start lat={lat} lon={lon} agency={} profiles={}",
                agency.as_deref().unwrap_or("-"),
                profiles.len()
            ),
        );

        // a) Operators list (no params). Wire endpoint is
        // PublicTransportOperator (fn 8704/14912); "ride/getAllOperators"
        // is only the Redux thunk action name.
        let ops = authed_get(&app, &state, "PublicTransportOperator").await;
        if let Ok(v) = &ops {
            let text = serde_json::to_string(&redact_value(v)).unwrap_or_default();
            diag_log(
                &state,
                "probe",
                format!(
                    "PublicTransportOperator: {} chars: {}",
                    text.chars().count(),
                    truncate_chars(&text, DIAG_TEXT_MAX_CHARS)
                ),
            );
        }
        outcomes.push(probe_outcome("PublicTransportOperator", &ops));

        // a2) Feature flags (fn14721: POST featureflag {featureFlagKeys}).
        // fn18317 trio gate = USE_GTFS_TABLES && BUS_SELECT_ROUTE &&
        // !hasGPSDisturbance; the companion never fetched flags, so this
        // account's official emission shape (trio vs none) is unknown
        // (DIAGNOSIS.md D2). Read-only; raw response journals via
        // authed_post, gate values summarized into outcomes.
        let ff_body = serde_json::json!({
            "featureFlagKeys": ["USE_GTFS_TABLES", "BUS_SELECT_ROUTE", "GPS_DISTURBANCES"]
        });
        let ff = authed_post(&app, &state, "featureflag", &ff_body).await;
        match &ff {
            Ok(v) => {
                let text = serde_json::to_string(&redact_value(v)).unwrap_or_default();
                diag_log(
                    &state,
                    "probe",
                    format!(
                        "featureflag: {}",
                        truncate_chars(&text, DIAG_TEXT_MAX_CHARS)
                    ),
                );
                let flags = v
                    .get("featureFlags")
                    .or_else(|| v.get("data").and_then(|d| d.get("featureFlags")))
                    .or_else(|| v.get("data"))
                    .or_else(|| Some(v));
                let getb = |k: &str| match flags.and_then(|f| f.get(k)) {
                    Some(Value::Bool(b)) => b.to_string(),
                    Some(other) => other.to_string(),
                    None => "?".to_string(),
                };
                outcomes.push(format!(
                    "featureflag: USE_GTFS_TABLES={} BUS_SELECT_ROUTE={} GPS_DISTURBANCES={}",
                    getb("USE_GTFS_TABLES"),
                    getb("BUS_SELECT_ROUTE"),
                    getb("GPS_DISTURBANCES")
                ));
            }
            Err(_) => outcomes.push(probe_outcome("featureflag", &ff)),
        }

        // a3) Featureflag key-name discovery (DIAGNOSIS addendum 4):
        // official passes Object.values(ffNames) (fn15638); the
        // ffNames string values are packed in a bytecode buffer
        // (fn8023 NewObjectWithBuffer) and our identifier-name keys
        // may miss the real names (backend defaults unknown keys to
        // false). Empty-key call may return the full map;
        // candidate-names call (+ one nonsense key) distinguishes
        // echo-anything from known-key filtering and may hit the
        // real names. Read-only.
        for (label, keys) in [
            ("featureflag[empty]", Vec::<&str>::new()),
            (
                "featureflag[candidates]",
                vec![
                    "USE_GTFS_TABLES",
                    "BUS_SELECT_ROUTE",
                    "GPS_DISTURBANCES",
                    "useGtfsTables",
                    "busSelectRoute",
                    "gpsDisturbances",
                    "UseGtfsTables",
                    "BusSelectRoute",
                    "GpsDisturbances",
                    "definitely_not_a_flag_xyz",
                ],
            ),
        ] {
            let body = serde_json::json!({ "featureFlagKeys": keys });
            let res = authed_post(&app, &state, "featureflag", &body).await;
            match &res {
                Ok(v) => {
                    let text = serde_json::to_string(&redact_value(v)).unwrap_or_default();
                    diag_log(
                        &state,
                        "probe",
                        format!("{label}: {}", truncate_chars(&text, DIAG_TEXT_MAX_CHARS)),
                    );
                    outcomes.push(format!("{label}: {}", truncate_chars(&text, 400)));
                }
                Err(_) => outcomes.push(probe_outcome(label, &res)),
            }
        }

        // b) Approval probe (F-005): canonical JAP + anotherRequestIsNeeded
        // in the journaled response is the key diagnostic for createRide 400s.
        let has_gps = lat != 0.0 && lon != 0.0;
        match (first, has_gps) {
            (Some(profile), true) => {
                let body = journey_access_point_body(&profile.payload, Gps { lat, lon });
                let result = authed_post(&app, &state, "rides/getJourneyAccessPoint", &body).await;
                outcomes.push(probe_outcome("getJourneyAccessPoint", &result));
            }
            (Some(_), false) => {
                outcomes.push("getJourneyAccessPoint: skipped (no GPS fix)".to_string());
            }
            (None, _) => {
                outcomes.push("getJourneyAccessPoint: skipped (no saved profile)".to_string());
            }
        }

        // c) Route probes v3 (F-006; exact official construction extracted
        // from the Hermes disassembly, 2026-12-13):
        // - Order: BusSelectRouteScreen (fn23524) AppState onActive ->
        //   fetchBusRoutes (fn23560) sends suggest FIRST on mount
        //   ({srcGPS, agencyId, languageCode}, guarded on truthy
        //   lat/lon/agencyId); search only fires on typed text
        //   (onTextChange fn23542 -> debounced fn23540, which requires
        //   non-empty text + agencyId + lat + lon, so the official client
        //   NEVER sends search with empty text).
        // - API layer (fn15243/15247/15251/15255) forwards params verbatim
        //   to Client._get/_post (fn13034/13038: axios.get(url,{headers,
        //   params})). No custom paramsSerializer exists anywhere (axios
        //   defaults omit the key; the app only sets interceptors), so
        //   buildURL (fn13161) -> AxiosURLSearchParams (fn13165/13167)
        //   serializes nested srcGPS as `srcGPS%5Blat%5D=..` via axios
        //   encode (fn13160, see `axios_query_encode`).
        // - agencyId is a NUMBER: state.ride.agencyCode (selector fn23526)
        //   = Number(qr.slice(len-3)) (extractAgencyCodeFromQr fn8097).
        // - languageCode = state.settings.language (selector fn23527);
        //   DEFAULT_LANGUAGE is "he" (constants fn8023). This companion
        //   has no language setting, so "he" is assumed — uncertainty.
        // - Search text is transformed in SearchBusRoutesThunk (fn15234):
        //   wire search = base36(utf8(text)) (base-x over the BASE36
        //   alphabet, same codec as F-007). v1 sent raw "20166" -> 200
        //   empty lists (server decodes to garbage); v2 sent empty text
        //   (a shape the official guard makes impossible) -> 500 sheder
        //   2103340007. Remaining uncertainty: whether empty text alone
        //   triggers the sheder error — suggest (numeric agency) plus the
        //   non-empty search variants below are the discriminating probes.
        //   Suggest/stops response shapes are handled defensively.
        match (first, agency.as_deref()) {
            (Some(profile), Some(agency_code)) => {
                let agency_num: u32 = agency_code.parse().unwrap_or(0);
                const LANG: &str = "he";

                fn arr_field<'a>(v: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
                    v.get(key).and_then(|x| x.as_array()).or_else(|| {
                        v.get("data")
                            .and_then(|d| d.get(key))
                            .and_then(|x| x.as_array())
                    })
                }
                fn val_to_query(v: &Value) -> String {
                    match v {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    }
                }
                fn collect_candidates(v: &Value, keys: &[&str], out: &mut Vec<Value>) {
                    if let Some(a) = v.as_array() {
                        out.extend(a.iter().cloned());
                        return;
                    }
                    let mut found = false;
                    for key in keys {
                        if let Some(a) = arr_field(v, key) {
                            out.extend(a.iter().cloned());
                            found = true;
                        }
                    }
                    if !found {
                        if let Some(a) = v.get("data").and_then(|d| d.as_array()) {
                            out.extend(a.iter().cloned());
                        }
                    }
                }
                fn cand_query(c: &Value, key: &str) -> String {
                    c.get(key).map(val_to_query).unwrap_or_default()
                }
                fn cand_has_stops_fields(c: &Value) -> bool {
                    !cand_query(c, "routeShortName").is_empty()
                        && !cand_query(c, "lineCatalogNumber").is_empty()
                }
                // Query builder matching axios param order + encoding.
                fn qs(pairs: &[(&str, String)]) -> String {
                    pairs
                        .iter()
                        .map(|(k, v)| {
                            format!("{}={}", axios_query_encode(k), axios_query_encode(v))
                        })
                        .collect::<Vec<_>>()
                        .join("&")
                }
                let gps_pairs = |lat: f64, lon: f64| -> Vec<(&'static str, String)> {
                    vec![
                        ("srcGPS[lat]", lat.to_string()),
                        ("srcGPS[lon]", lon.to_string()),
                    ]
                };

                // Official guards (fn23540/fn23560): truthy agencyId and
                // lat/lon, else the client sends nothing at all.
                if agency_num == 0 || !has_gps {
                    let why = if agency_num == 0 {
                        "no valid agencyId"
                    } else {
                        "no GPS fix"
                    };
                    outcomes.push(format!("routes/bus/suggest: skipped ({why})"));
                    outcomes.push(format!("routes/bus/search: skipped ({why})"));
                    outcomes.push(format!("routes/bus/stops: skipped ({why})"));
                    outcomes.push(
                        "routes/bus/stops/validated: skipped (no candidate route)".to_string(),
                    );
                } else {
                    let mut all_candidates: Vec<Value> = Vec::new();

                    // 1) suggest FIRST (official mount/active path, fn23560):
                    //    {srcGPS:{lat,lon}, agencyId:<number>, languageCode}
                    let mut suggest_pairs = gps_pairs(lat, lon);
                    suggest_pairs.push(("agencyId", agency_num.to_string()));
                    suggest_pairs.push(("languageCode", LANG.to_string()));
                    let suggest_path = format!("routes/bus/suggest?{}", qs(&suggest_pairs));
                    let suggest = authed_get(&app, &state, &suggest_path).await;
                    outcomes.push(probe_outcome("routes/bus/suggest", &suggest));
                    let mut suggest_candidates: Vec<Value> = Vec::new();
                    if let Ok(v) = &suggest {
                        collect_candidates(
                            v,
                            &["routeSuggestions", "suggestions"],
                            &mut suggest_candidates,
                        );
                    }
                    let suggest_short = suggest_candidates
                        .iter()
                        .map(|c| cand_query(c, "routeShortName"))
                        .find(|s| !s.is_empty());
                    all_candidates.extend(suggest_candidates);

                    // 2) search variants (wire text = base36(utf8(text)),
                    //    fn15234): stored routeId text, empty text, then the
                    //    first suggest/near candidate's routeShortName.
                    let mut variants: Vec<(&str, String)> = Vec::new();
                    if let Some(rid) = profile
                        .route_id
                        .as_ref()
                        .map(val_to_query)
                        .filter(|s| !s.is_empty())
                    {
                        variants.push(("routeId", rid));
                    }
                    variants.push(("empty", String::new()));
                    let short_for_search = suggest_short.clone().or_else(|| {
                        all_candidates
                            .iter()
                            .map(|c| cand_query(c, "routeShortName"))
                            .find(|s| !s.is_empty())
                    });
                    let mut short_variant_skipped: Option<String> = None;
                    match &short_for_search {
                        Some(sn) if !variants.iter().any(|(_, t)| t == sn) => {
                            variants.push(("suggestShortName", sn.clone()));
                        }
                        Some(_) => {
                            short_variant_skipped = Some("same as routeId text".to_string());
                        }
                        None => {
                            short_variant_skipped =
                                Some("no suggest/near candidate routeShortName".to_string());
                        }
                    }
                    let mut idx = 0;
                    while idx < variants.len() {
                        let (label, text) = variants[idx].clone();
                        let wire_text = base36_encode_str(&text);
                        let mut pairs: Vec<(&str, String)> = vec![
                            ("search", wire_text),
                            ("agencyId", agency_num.to_string()),
                            ("languageCode", LANG.to_string()),
                        ];
                        pairs.extend(gps_pairs(lat, lon));
                        let search_path = format!("routes/bus/search?{}", qs(&pairs));
                        let search = authed_get(&app, &state, &search_path).await;
                        outcomes.push(probe_outcome(
                            &format!("routes/bus/search[{label}]"),
                            &search,
                        ));
                        if let Ok(v) = &search {
                            if label == "routeId" && suggest_short.is_none() {
                                if let Some(sn) = arr_field(v, "nearBusRoutes")
                                    .and_then(|a| a.first())
                                    .map(|c| cand_query(c, "routeShortName"))
                                    .filter(|s| !s.is_empty())
                                {
                                    if !variants.iter().any(|(_, t)| t == &sn) {
                                        variants.push(("suggestShortName", sn));
                                        short_variant_skipped = None;
                                    }
                                }
                            }
                            collect_candidates(
                                v,
                                &["searchBusRoutes", "nearBusRoutes"],
                                &mut all_candidates,
                            );
                        }
                        idx += 1;
                    }
                    if let Some(why) = short_variant_skipped {
                        outcomes.push(format!(
                            "routes/bus/search[suggestShortName]: skipped ({why})"
                        ));
                    }

                    // 3) stops from the best candidate: first with
                    //    routeShortName + lineCatalogNumber + routeId,
                    //    else first with routeShortName + lineCatalogNumber
                    //    (raw server Values, no type coercion beyond the
                    //    axios stringification of query values).
                    let best = all_candidates
                        .iter()
                        .find(|c| {
                            cand_has_stops_fields(c)
                                && c.get("routeId").is_some_and(|x| !x.is_null())
                        })
                        .or_else(|| all_candidates.iter().find(|c| cand_has_stops_fields(c)))
                        .cloned();
                    match best {
                        Some(cand) => {
                            let short_name = cand_query(&cand, "routeShortName");
                            let catalog = cand_query(&cand, "lineCatalogNumber");
                            let mut pairs: Vec<(&str, String)> = vec![
                                ("routeShortName", short_name),
                                ("lineCatalogNumber", catalog),
                            ];
                            pairs.extend(gps_pairs(lat, lon));
                            pairs.push(("languageCode", LANG.to_string()));
                            let stops_path = format!("routes/bus/stops?{}", qs(&pairs));
                            let stops = authed_get(&app, &state, &stops_path).await;
                            outcomes.push(probe_outcome("routes/bus/stops", &stops));

                            // 4) validated pair: candidate routeId (raw
                            //    Value) + first/last stop ids (raw Values).
                            let route_id = cand.get("routeId").filter(|x| !x.is_null());
                            let stop_ids = stops.as_ref().ok().and_then(|v| {
                                let entries: Vec<Value> = v
                                    .as_array()
                                    .cloned()
                                    .or_else(|| v.get("data").and_then(|d| d.as_array()).cloned())
                                    .unwrap_or_else(|| vec![v.clone()]);
                                let stop_list = entries.iter().find_map(|e| {
                                    e.get("stops")
                                        .and_then(|s| s.as_array())
                                        .filter(|s| !s.is_empty())
                                        .cloned()
                                })?;
                                let id_of = |s: &Value| {
                                    s.get("id")
                                        .filter(|x| !x.is_null())
                                        .or_else(|| s.get("stopId").filter(|x| !x.is_null()))
                                        .cloned()
                                };
                                Some((id_of(stop_list.first()?)?, id_of(stop_list.last()?)?))
                            });
                            match (route_id, stop_ids) {
                                (Some(route_id), Some((first_id, last_id))) => {
                                    let body = json!({
                                        "routes": [{"routeId": route_id, "stopIds": [first_id, last_id]}],
                                        "languageCode": LANG,
                                        "agencyId": agency_num,
                                    });
                                    let validated = authed_post(
                                        &app,
                                        &state,
                                        "routes/bus/stops/validated",
                                        &body,
                                    )
                                    .await;
                                    outcomes.push(probe_outcome(
                                        "routes/bus/stops/validated",
                                        &validated,
                                    ));
                                }
                                _ => outcomes.push(
                                    "routes/bus/stops/validated: skipped (no routeId/stops in responses)"
                                        .to_string(),
                                ),
                            }
                        }
                        None => {
                            diag_log(
                                &state,
                                "probe",
                                "routes/bus/stops: skipped (no candidate with routeShortName+lineCatalogNumber)"
                                    .to_string(),
                            );
                            outcomes.push(
                                "routes/bus/stops: skipped (no candidate with routeShortName+lineCatalogNumber)"
                                    .to_string(),
                            );
                            outcomes.push(
                                "routes/bus/stops/validated: skipped (no candidate route)"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
            _ => {
                outcomes.push("routes/bus/suggest: skipped (no saved profile)".to_string());
                outcomes.push("routes/bus/search: skipped (no saved profile)".to_string());
                outcomes.push("routes/bus/stops: skipped (no saved profile)".to_string());
                outcomes.push("routes/bus/stops/validated: skipped (no saved profile)".to_string());
            }
        }

        let summary = outcomes.join("; ");
        diag_log(&state, "probe", format!("probes done: {summary}"));
        Ok(summary)
    }

    fn write_diag_zip(
        path: &std::path::Path,
        diagnostics_json: &str,
        meta_json: &str,
        profiles_json: &str,
    ) -> Result<(), String> {
        use std::io::Write;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, contents) in [
            ("diagnostics.json", diagnostics_json),
            ("meta.json", meta_json),
            ("profiles.json", profiles_json),
        ] {
            writer
                .start_file(name, options)
                .map_err(|e| e.to_string())?;
            writer
                .write_all(contents.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Exports diagnostics.json + meta.json + profiles.json (exactly as
    /// persisted; bus data only — never tokens) as a Stored ZIP. Tries the
    /// public Download dir first (scoped storage may refuse it), then the
    /// app-local data dir. Returns the path that succeeded.
    #[tauri::command]
    pub fn diag_export_zip(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
        build_stamp: String,
    ) -> Result<String, String> {
        let epoch = epoch_secs();
        let journal = state.diag.lock().map(|j| j.clone()).unwrap_or_default();
        let diagnostics_json = serde_json::to_string_pretty(&journal).map_err(|e| e.to_string())?;
        // Release tag taken from BUILD_STAMP (the git tag itself,
        // e.g. "v1.0.14"; legacy "... release#NN" stamps still parse)
        // so meta + filename prove which app release made the zip.
        let release_tag = build_stamp
            .split_whitespace()
            .map(|t| {
                t.trim_matches(|c: char| {
                    !c.is_ascii_alphanumeric() && c != '.' && c != '-' && c != '_'
                })
            })
            .find(|t| {
                t.len() > 2
                    && t.starts_with('v')
                    && t.as_bytes()[1].is_ascii_digit()
                    && t.contains('.')
            })
            .map(|t| t.to_string())
            .or_else(|| {
                build_stamp
                    .rsplit("release#")
                    .next()
                    .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
                    .map(|s| format!("r{s}"))
            })
            .unwrap_or_else(|| "unknown".to_string());
        let filename = format!("ZuzuPass-diagnostics-{release_tag}.zip");
        let meta = json!({
            "buildStamp": build_stamp,
            "releaseTag": release_tag,
            "exportedAtEpoch": epoch,
            "appVersion": env!("CARGO_PKG_VERSION"),
            "entries": journal.len(),
        });
        let meta_json = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
        // profiles.json: exact persisted bytes when available.
        let profiles_json = profiles_path(&app)
            .ok()
            .and_then(|p| std::fs::read_to_string(&p).ok())
            .filter(|s| serde_json::from_str::<Value>(s).is_ok())
            .unwrap_or_else(|| {
                serde_json::to_string_pretty(&load_profiles(&app))
                    .unwrap_or_else(|_| "[]".to_string())
            });
        // Single diagnostics zip per release: versioned fixed name
        // overwritten per export; previous exports purged first.
        purge_old_diag_zips(&app);

        let download_path =
            std::path::PathBuf::from("/storage/emulated/0/Download").join(&filename);
        let first = write_diag_zip(
            &download_path,
            &diagnostics_json,
            &meta_json,
            &profiles_json,
        );
        if first.is_ok() {
            let out = download_path.display().to_string();
            diag_log(&state, "export", format!("diagnostics zip written: {out}"));
            return Ok(out);
        }

        let app_path = data_dir(&app)?.join("diagnostics").join(&filename);
        let second = write_diag_zip(&app_path, &diagnostics_json, &meta_json, &profiles_json);
        match second {
            Ok(()) => {
                let out = app_path.display().to_string();
                diag_log(&state, "export", format!("diagnostics zip written: {out}"));
                Ok(out)
            }
            Err(e2) => Err(format!(
                "could not write diagnostics zip: download: {}; app data: {e2}",
                first.unwrap_err()
            )),
        }
    }

    #[derive(Debug, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct RunResultDto {
        pub approval: JourneyApproval,
        pub create_ride_request: Value,
        pub ticket: Ticket,
        pub approval_raw: Value,
        pub create_raw: Value,
    }

    /// The full flow for one saved profile:
    /// fresh getJourneyAccessPoint approval -> createRide -> ticket.
    #[tauri::command]
    pub async fn run_profile(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
        profile_id: String,
        lat: f64,
        lon: f64,
        create_lat: f64,
        create_lon: f64,
        destination_override: Option<DestinationOverrideDto>,
    ) -> Result<RunResultDto, String> {
        let profile = load_profiles(&app)
            .into_iter()
            .find(|p| p.id == profile_id)
            .ok_or("profile not found")?;
        run_profile_inner(
            &app,
            &state,
            &profile,
            Gps { lat, lon },
            Gps {
                lat: create_lat,
                lon: create_lon,
            },
            destination_override,
        )
        .await
    }

    /// Recover the server-side active ride (official
    /// GetActiveRideThunk: GET rides/lastActiveRide?languageCode=he,
    /// dispatched at app-data load). Falls back to lastBusRide.
    /// Some only when a payload carries the QR (journeyQr /
    /// passengerReference — the ticket screen renders the latter).
    #[tauri::command]
    pub async fn fetch_active_ride(
        app: tauri::AppHandle,
        state: State<'_, AppState>,
    ) -> Result<Option<ActiveRideTicket>, String> {
        let v = authed_get(&app, &state, "rides/lastActiveRide?languageCode=he").await?;
        if let Some(t) = parse_active_ride(&v) {
            diag_log(
                &state,
                "ticket",
                "fetch_active_ride: recovered via lastActiveRide".to_string(),
            );
            return Ok(Some(t));
        }
        diag_log(
            &state,
            "ticket",
            "fetch_active_ride: no QR in lastActiveRide, trying lastBusRide".to_string(),
        );
        let v2 = authed_get(&app, &state, "rides/lastBusRide").await?;
        Ok(parse_active_ride(&v2))
    }

    /// Official feature flags (fn15638 startup fetch of
    /// Object.values(ffNames); UPPER_SNAKE keys live-proven diag11).
    /// Fetched lazily once per session and cached - official loads
    /// at startup, never between approval and createRide. Returns
    /// (USE_GTFS_TABLES, BUS_SELECT_ROUTE); None on fetch failure
    /// (official null-flags semantics: gate off, and not cached).
    async fn fetch_feature_flags(
        app: &tauri::AppHandle,
        state: &State<'_, AppState>,
    ) -> Option<(bool, bool)> {
        if let Ok(guard) = state.trio_flags.lock() {
            if let Some(cached) = *guard {
                return Some(cached);
            }
        }
        let body = serde_json::json!({
            "featureFlagKeys": ["USE_GTFS_TABLES", "BUS_SELECT_ROUTE", "GPS_DISTURBANCES"]
        });
        match authed_post(app, state, "featureflag", &body).await {
            Ok(v) => {
                let flags = v
                    .get("featureFlags")
                    .or_else(|| v.get("data").and_then(|d| d.get("featureFlags")))
                    .or_else(|| v.get("data"))
                    .or_else(|| Some(&v));
                let getb =
                    |k: &str| matches!(flags.and_then(|f| f.get(k)), Some(Value::Bool(true)));
                let pair = (getb("USE_GTFS_TABLES"), getb("BUS_SELECT_ROUTE"));
                diag_log(
                    state,
                    "ticket",
                    format!(
                        "featureflag USE_GTFS_TABLES={} BUS_SELECT_ROUTE={} GPS_DISTURBANCES={} (cached per session)",
                        pair.0,
                        pair.1,
                        getb("GPS_DISTURBANCES")
                    ),
                );
                if let Ok(mut guard) = state.trio_flags.lock() {
                    *guard = Some(pair);
                }
                Some(pair)
            }
            Err(e) => {
                diag_log(
                    state,
                    "ticket",
                    format!(
                        "featureflag fetch failed ({}) -> trio off (official null-flags semantics)",
                        truncate_chars(&e, 200)
                    ),
                );
                None
            }
        }
    }

    /// F-1 departure re-derivation (fn15212 variant replacement +
    /// fn18266 nearestStop copy): fetch stops with the approval GPS,
    /// pick the matching route variant (routeId, then lineDirection
    /// per fn15213), and take its backend-computed nearestStop as
    /// this ride's departure. None -> caller keeps the saved dep.
    async fn derive_departure_override(
        app: &tauri::AppHandle,
        state: &State<'_, AppState>,
        profile: &BusProfile,
        approval_gps: Gps,
    ) -> Option<BusStop> {
        fn id_key(v: &Value) -> String {
            match v {
                Value::String(s) => s
                    .trim()
                    .parse::<i64>()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|_| s.clone()),
                other => other.to_string(),
            }
        }
        let (short_name, catalog) = match (&profile.route_short_name, &profile.line_catalog_number)
        {
            (Some(s), Some(c)) => (s.as_str(), c.clone()),
            _ => {
                diag_log(
                        state,
                        "ticket",
                        "departure re-derivation skipped (no routeShortName/lineCatalogNumber) -> saved dep".to_string(),
                    );
                return None;
            }
        };
        let path = format!(
            "routes/bus/stops?{}",
            qs(&stops_params(short_name, &catalog, approval_gps, "he"))
        );
        let v = match authed_get(app, state, &path).await {
            Ok(v) => v,
            Err(e) => {
                diag_log(
                    state,
                    "ticket",
                    format!(
                        "departure re-derivation failed ({}) -> saved dep",
                        truncate_chars(&e, 200)
                    ),
                );
                return None;
            }
        };
        let routes = match parse_route_stops(&v) {
            Ok(r) => r,
            Err(e) => {
                diag_log(
                    state,
                    "ticket",
                    format!("departure re-derivation parse failed ({e}) -> saved dep"),
                );
                return None;
            }
        };
        let matched: Vec<usize> = routes
            .iter()
            .enumerate()
            .filter(|(_, r)| match &profile.route_id {
                Some(pid) => id_key(&r.route_id) == id_key(pid),
                None => true,
            })
            .map(|(i, _)| i)
            .collect();
        let variant = profile
            .line_direction
            .as_ref()
            .and_then(|d| {
                matched
                    .iter()
                    .find(|&&i| id_key(&routes[i].line_direction) == id_key(d))
                    .copied()
            })
            .or_else(|| matched.first().copied())
            .or_else(|| if routes.is_empty() { None } else { Some(0) });
        let stop = variant.and_then(|i| routes[i].nearest_stop.clone());
        match stop {
            Some(s) => {
                diag_log(
                    state,
                    "ticket",
                    format!(
                        "departure re-derived: dep {} ({}) source=nearestStop gps->dep {}m",
                        s.id,
                        s.description,
                        haversine_m(approval_gps.lat, approval_gps.lon, s.lat, s.lon) as i64
                    ),
                );
                Some(s)
            }
            None => {
                diag_log(
                    state,
                    "ticket",
                    "departure re-derivation: no nearestStop -> saved dep".to_string(),
                );
                None
            }
        }
    }

    async fn run_profile_inner(
        app: &tauri::AppHandle,
        state: &State<'_, AppState>,
        profile: &BusProfile,
        gps: Gps,
        create_gps: Gps,
        destination_override: Option<DestinationOverrideDto>,
    ) -> Result<RunResultDto, String> {
        core_validate_scan(&profile.payload).map_err(|e| format!("saved payload invalid: {e}"))?;

        // Feature flags load once per session BEFORE approval (official
        // startup fetch fn15638 - never between approval and create).
        let flags_pair = fetch_feature_flags(app, state).await;

        let jap_body = journey_access_point_body(&profile.payload, gps);
        let approval_raw =
            authed_post(&app, &state, "rides/getJourneyAccessPoint", &jap_body).await?;
        let approval = parse_approval(&approval_raw)?;
        // Mirror the official client (fn 18332): when the approval says
        // another request is needed (GPS disturbance), do not call
        // createRide with the GPS-bound flow.
        if approval.another_request_is_needed {
            return Err(
                "server approval says another request is needed (GPS may be disturbed) — \
                 ticket not created; try again from the bus, or create the ride in ZUZU"
                    .to_string(),
            );
        }

        // Env14 gate (fn18317): USE_GTFS_TABLES && BUS_SELECT_ROUTE &&
        // !hasGPSDisturbance. hasGPSDisturbance is the client polygon
        // state (false here; not conflated with anotherRequestIsNeeded,
        // which aborted above).
        let trio_gate = flags_pair.map(|(u, b)| u && b).unwrap_or(false);
        let effective_omit_trio = !trio_gate;

        // F-1: per-ride departure re-derivation (official copies
        // selectedBusRoute.nearestStop at destination-pick, fn18266).
        // Manual-boarding profiles keep the saved dep (fn18324
        // synthetic disturbance-path analogue).
        let departure_override = if profile.manual_boarding_point.is_some() {
            None
        } else {
            derive_departure_override(app, state, profile, gps).await
        };

        let override_stop: Option<BusStop> = destination_override.as_ref().map(BusStop::from);
        let body = create_ride_body(CreateRideArgs {
            approval: &approval,
            src_gps: create_gps,
            destination_name: &profile.destination_name,
            boarding_point_name: &profile.boarding_point_name,
            destination: Gps {
                lat: profile.destination_lat,
                lon: profile.destination_lon,
            },
            manual_boarding_point: profile.manual_boarding_point.as_deref(),
            // Manual src GPS only rides along with a manual boarding
            // point (the core builder enforces both-or-none).
            manual_src_gps: if profile.manual_boarding_point.is_some() {
                profile.manual_src_gps
            } else {
                None
            },
            // Trio follows effective_omit_trio: the cached env14 gate decides (live read
            // diag11: USE_GTFS_TABLES=true BUS_SELECT_ROUTE=true -> on).
            route_id: if effective_omit_trio {
                None
            } else {
                profile.route_id.as_ref()
            },
            departure_stop_id: if effective_omit_trio {
                None
            } else {
                profile.departure_stop_id.as_ref()
            },
            destination_stop_id: if effective_omit_trio {
                None
            } else {
                profile.destination_stop_id.as_ref()
            },
            destination_override: override_stop.as_ref(),
            departure_override: departure_override.as_ref(),
            related_ride_id: "",
            reply_id_override: None,
        });

        let create_raw = authed_post(&app, &state, "rides/createRide", &body)
            .await
            .map_err(|e| format!("{e}; approval={approval_raw}"))?;
        let ticket = parse_ticket(&create_raw)?;
        Ok(RunResultDto {
            approval,
            create_ride_request: body,
            ticket,
            approval_raw,
            create_raw,
        })
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState {
            tokens: Mutex::new(None),
            client: reqwest::Client::new(),
            diag: Mutex::new(Vec::new()),
            trio_flags: Mutex::new(None),
            csrf_token: Mutex::new(None),
        })
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_barcode_scanner::init())
        .plugin(tauri_plugin_geolocation::init())
        .plugin(tauri_plugin_deep_link::init())
        .setup(|app| {
            // Purge previously exported timestamped diagnostics zips
            // (the single fixed-name Downloads zip remains).
            purge_old_diag_zips(app.handle());
            use tauri_plugin_deep_link::DeepLinkExt;
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    if url.as_str().starts_with(FRONTEND_URL) {
                        let _ = handle.emit("auth-callback", url.to_string());
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::validate_scan,
            commands::base36_encode,
            commands::auth_status,
            commands::login_start,
            commands::login_exchange,
            commands::logout,
            commands::list_profiles,
            commands::save_profile,
            commands::delete_profile,
            commands::run_profile,
            commands::save_active_ticket,
            commands::load_active_ticket,
            commands::clear_active_ticket,
            commands::fetch_active_ride,
            commands::list_operators,
            commands::suggest_bus_routes,
            commands::search_bus_routes,
            commands::get_route_stops,
            commands::validate_route_stops,
            commands::diag_journal,
            commands::diag_note,
            commands::diag_run_probes,
            commands::diag_export_zip
        ])
        .run(tauri::generate_context!())
        .expect("error while running ZuzuPass");
}
