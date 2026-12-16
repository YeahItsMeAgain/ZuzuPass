//! ZUZU backend HTTP: the `ApiClient` (reqwest client + CSRF-cookie
//! jar) and authenticated request helpers as `AppState` methods
//! (one 401 -> refresh -> retry, journaling via `AppState::log`).

use std::sync::Mutex;

use serde_json::{Value, json};

use crate::diag::{redact_value, redacted_text, truncate_chars};
use crate::state::{AppState, Tokens};

pub(crate) const API_BASE: &str = "https://zuzu.prat.idf.il/api/";
pub(crate) const FRONTEND_URL: &str = "zuzupass://auth-callback";
// The official app sends its native version (BuildConfig 1.4.0).
// Keep this in sync with the version you last verified in ZUZU.
pub(crate) const APP_VERSION: &str = "1.4.0";

pub(crate) const DIAG_TEXT_MAX_CHARS: usize = 8000;

/// Owns the shared HTTP client and the server-issued CSRF cookie
/// (captured from response headers, echoed on the ride calls).
pub(crate) struct ApiClient {
    pub(crate) client: reqwest::Client,
    csrf_token: Mutex<Option<String>>,
}

impl ApiClient {
    pub(crate) fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            csrf_token: Mutex::new(None),
        }
    }

    /// Capture the `csrf-token` cookie from response headers.
    /// Returns `Some(len)` when a new/changed value was stored.
    /// Only presence/length is journaled by callers, never the value.
    pub(crate) fn capture_csrf(&self, headers: &reqwest::header::HeaderMap) -> Option<usize> {
        let mut captured = None;
        for value in headers.get_all(reqwest::header::SET_COOKIE).iter() {
            let Ok(text) = value.to_str() else {
                continue;
            };
            for part in text.split(';') {
                let part = part.trim().trim_matches('"');
                if let Some(v) = part.strip_prefix("csrf-token=") {
                    let v = v.trim().trim_matches('"');
                    if v.is_empty() {
                        continue;
                    }
                    let v = v.to_string();
                    let changed = match self.csrf_token.lock() {
                        Ok(mut guard) => {
                            let changed = guard.as_deref() != Some(v.as_str());
                            *guard = Some(v.clone());
                            changed
                        }
                        Err(_) => false,
                    };
                    if changed {
                        // Keep scanning: later cookies in the same
                        // response win, matching the original loop.
                        captured = Some(v.len());
                    }
                }
            }
        }
        captured
    }

    pub(crate) fn csrf_value(&self) -> Option<String> {
        self.csrf_token.lock().ok().and_then(|g| g.clone())
    }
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

pub(crate) fn headers(access: Option<&str>, uuid: Option<&str>) -> reqwest::header::HeaderMap {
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

fn status_text(code: u16) -> String {
    reqwest::StatusCode::from_u16(code)
        .map(|s| s.to_string())
        .unwrap_or_else(|_| code.to_string())
}

/// axios's query `encode` (Hermes fn13160, passed by `buildURL` fn13161
/// to `AxiosURLSearchParams.toString` fn13167): JS `encodeURIComponent`,
/// then `%3A`->`:`, `%24`->`$`, `%2C`->`,`, `%20`->`+`. Brackets stay
/// `%5B`/`%5D`, so a nested `srcGPS` becomes `srcGPS%5Blat%5D=..`.
/// (`encodeURIComponent` leaves `A-Za-z0-9-_.!~*'()` unescaped; the
/// `:`, `$`, `,` restorations of fn13160 make them unescaped too.)
pub(crate) fn axios_query_encode(value: &str) -> String {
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
pub(crate) fn qs(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", axios_query_encode(k), axios_query_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

impl AppState {
    pub(crate) async fn raw_post_full(
        &self,
        path: &str,
        body: &Value,
        access: Option<&str>,
        uuid: Option<&str>,
    ) -> Result<(u16, Value, String), String> {
        // Journal ride request bodies (redacted) so createRide 400s are debuggable.
        // Authorization headers are never logged.
        if path.to_ascii_lowercase().contains("ride") {
            self.log(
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
            if let Some(csrf) = self.api.csrf_value() {
                if let Ok(v) = reqwest::header::HeaderValue::from_str(&csrf) {
                    hdrs.insert("csrf-token", v);
                }
            }
        }
        let resp = self
            .api
            .client
            .post(&url)
            .headers(hdrs)
            .json(body)
            .send()
            .await
            .map_err(|e| format!("POST {path} network error: {e}"))?;
        if let Some(len) = self.api.capture_csrf(resp.headers()) {
            self.log("http", format!("csrf-token cookie captured (len {len})"));
        }
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        self.log(
            "http",
            format!(
                "POST {path} -> {status}: {}",
                truncate_chars(&redacted_text(&text), DIAG_TEXT_MAX_CHARS)
            ),
        );
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::String(text.clone()));
        Ok((status.as_u16(), parsed, text))
    }

    pub(crate) async fn raw_post(
        &self,
        path: &str,
        body: &Value,
        access: Option<&str>,
        uuid: Option<&str>,
    ) -> Result<Value, String> {
        let (code, parsed, text) = self.raw_post_full(path, body, access, uuid).await?;
        if (200..300).contains(&code) {
            Ok(parsed)
        } else {
            let status = reqwest::StatusCode::from_u16(code)
                .map(|s| s.to_string())
                .unwrap_or_else(|_| code.to_string());
            Err(format!("POST {path} -> {status}: {text}"))
        }
    }

    pub(crate) async fn raw_get_full(
        &self,
        path: &str,
        access: Option<&str>,
        uuid: Option<&str>,
    ) -> Result<(u16, Value, String), String> {
        let url = format!("{API_BASE}{path}");
        let resp = self
            .api
            .client
            .get(&url)
            .headers(headers(access, uuid))
            .send()
            .await
            .map_err(|e| format!("GET {path} network error: {e}"))?;
        if let Some(len) = self.api.capture_csrf(resp.headers()) {
            self.log("http", format!("csrf-token cookie captured (len {len})"));
        }
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        self.log(
            "http",
            format!(
                "GET {path} -> {status}: {}",
                truncate_chars(&redacted_text(&text), DIAG_TEXT_MAX_CHARS)
            ),
        );
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::String(text.clone()));
        Ok((status.as_u16(), parsed, text))
    }

    pub(crate) async fn raw_get(
        &self,
        path: &str,
        access: Option<&str>,
        uuid: Option<&str>,
    ) -> Result<Value, String> {
        let (code, parsed, text) = self.raw_get_full(path, access, uuid).await?;
        if (200..300).contains(&code) {
            Ok(parsed)
        } else {
            let status = reqwest::StatusCode::from_u16(code)
                .map(|s| s.to_string())
                .unwrap_or_else(|_| code.to_string());
            Err(format!("GET {path} -> {status}: {text}"))
        }
    }

    pub(crate) async fn refresh_tokens(
        &self,
        app: &tauri::AppHandle,
        current: &Tokens,
    ) -> Result<Tokens, String> {
        let v = self
            .raw_post(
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
        self.store_tokens(app, &next)?;
        Ok(next)
    }

    /// Authenticated POST with one 401 -> refresh -> retry (F-012).
    /// Journaling happens in `raw_post_full` (request body for ride endpoints +
    /// `POST <path> -> <status>: <redacted response>` after each attempt).
    pub(crate) async fn authed_post(
        &self,
        app: &tauri::AppHandle,
        path: &str,
        body: &Value,
    ) -> Result<Value, String> {
        let mut tokens = self
            .load_tokens(app)
            .filter(|t| !t.access_token.is_empty())
            .ok_or("not logged in: run login first")?;
        let (code, parsed, text) = self
            .raw_post_full(path, body, Some(&tokens.access_token), Some(&tokens.uuid))
            .await?;
        if (200..300).contains(&code) {
            return Ok(parsed);
        }
        if code == 401 {
            let original = format!("POST {path} -> {}: {text}", status_text(code));
            tokens = self.refresh_tokens(app, &tokens).await.map_err(|re| {
                format!(
                    "session expired and refresh failed ({re}). Log in again. Original: {original}"
                )
            })?;
            let (code, parsed, text) = self
                .raw_post_full(path, body, Some(&tokens.access_token), Some(&tokens.uuid))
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
    pub(crate) async fn authed_get(
        &self,
        app: &tauri::AppHandle,
        path: &str,
    ) -> Result<Value, String> {
        let mut tokens = self
            .load_tokens(app)
            .filter(|t| !t.access_token.is_empty())
            .ok_or("not logged in: run login first")?;
        let (code, parsed, text) = self
            .raw_get_full(path, Some(&tokens.access_token), Some(&tokens.uuid))
            .await?;
        if (200..300).contains(&code) {
            return Ok(parsed);
        }
        if code == 401 {
            let original = format!("GET {path} -> {}: {text}", status_text(code));
            tokens = self.refresh_tokens(app, &tokens).await.map_err(|re| {
                format!(
                    "session expired and refresh failed ({re}). Log in again. Original: {original}"
                )
            })?;
            let (code, parsed, text) = self
                .raw_get_full(path, Some(&tokens.access_token), Some(&tokens.uuid))
                .await?;
            if (200..300).contains(&code) {
                return Ok(parsed);
            }
            return Err(format!("GET {path} -> {}: {text}", status_text(code)));
        }
        Err(format!("GET {path} -> {}: {text}", status_text(code)))
    }
}
