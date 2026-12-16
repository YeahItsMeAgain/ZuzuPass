//! Diagnostics text hygiene: credential redaction, truncation, and
//! purge of previously exported diagnostics ZIPs.
//!
//! Two layers, both fail-closed for credential-shaped keys:
//! - `redact_value`/`redacted_text` sanitize server JSON before it is
//!   journaled (token keys, ticket QR payloads, the one-time login
//!   ticket, CSRF values, uuid, authorization).
//! - `scrub_secrets_text` scrubs those same keys inside free-form
//!   text (journal messages embedding JSON fragments, error strings).
//!   It is applied again at export time so entries journaled by older
//!   builds (before a key was covered) cannot leak through a shared
//!   diagnostics ZIP or clipboard copy.

use serde_json::Value;

use crate::storage::data_dir;

/// Keys whose values must never reach the journal or an export.
const SENSITIVE_KEYS: [&str; 8] = [
    "journeyQr",
    "passengerReference",
    "accessToken",
    "refreshToken",
    "ticket",
    "uuid",
    "csrf-token",
    "authorization",
];

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("token")
        || SENSITIVE_KEYS
            .iter()
            .any(|k| lower.contains(&k.to_ascii_lowercase()))
        || lower == "uuid"
}

/// Recursively replace values of sensitive keys with "***".
/// Applied to every journaled body/response.
pub(crate) fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(k) {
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

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// JSON text is redacted via `redact_value`; non-JSON text goes
/// through `scrub_secrets_text` (never passed through verbatim).
pub(crate) fn redacted_text(text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(v) => {
            serde_json::to_string(&redact_value(&v)).unwrap_or_else(|_| scrub_secrets_text(text))
        }
        Err(_) => scrub_secrets_text(text),
    }
}

/// Replace values of sensitive keys inside free-form text, e.g.
/// `"journeyQr":"<value>"` embedded in a journal message or an
/// error string. Handles string and bare scalar values.
pub(crate) fn scrub_secrets_text(text: &str) -> String {
    let mut out = text.to_string();
    for key in SENSITIVE_KEYS {
        out = scrub_key(&out, key);
        // Also catch token-ish keys not in the fixed list.
        if key == "accessToken" {
            out = scrub_key_like(&out);
        }
    }
    out
}

fn scrub_key(text: &str, key: &str) -> String {
    let needle = format!("\"{key}\"");
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(&needle) {
        let (before, from_key) = rest.split_at(idx);
        result.push_str(before);
        result.push_str(&needle);
        let after = &from_key[needle.len()..];
        match scrub_value_after_key(after) {
            Some((scrubbed, remainder)) => {
                result.push_str(&scrubbed);
                rest = remainder;
            }
            None => {
                rest = after;
            }
        }
    }
    result.push_str(rest);
    result
}

/// Catch `"*Token*"` keys beyond the fixed list (e.g. `csrfToken`).
fn scrub_key_like(text: &str) -> String {
    // Find quoted keys containing "token" (case-insensitive) whose
    // exact spelling is not already handled by scrub_key.
    let mut out = text.to_string();
    let mut search_from = 0;
    while let Some(open) = out[search_from..].find('"').map(|i| i + search_from) {
        let Some(close_rel) = out[open + 1..].find('"') else {
            break;
        };
        let close = open + 1 + close_rel;
        let key = &out[open + 1..close];
        if SENSITIVE_KEYS.iter().any(|k| key.eq_ignore_ascii_case(k)) {
            search_from = close + 1;
            continue;
        }
        if key.to_ascii_lowercase().contains("token") {
            if let Some((scrubbed, remainder)) = scrub_value_after_key(&out[close + 1..]) {
                let key_part = out[..=close].to_string();
                out = format!("{key_part}{scrubbed}{remainder}");
                search_from = key_part.len() + scrubbed.len();
                continue;
            }
        }
        search_from = close + 1;
    }
    out
}

/// Given the text right after a `"key"`, if it is `: <value>` return
/// the replacement (`: "***"` or `: ***`) plus the unprocessed rest.
fn scrub_value_after_key(after: &str) -> Option<(String, &str)> {
    let colon = after.find(':')?;
    let between = &after[..colon];
    if !between.trim().is_empty() {
        return None;
    }
    let val = &after[colon + 1..];
    let trimmed = val.trim_start();
    let ws = &val[..val.len() - trimmed.len()];
    if let Some(stripped) = trimmed.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some((format!("{between}:{ws}\"***\""), &stripped[end + 1..]))
    } else {
        let end = trimmed.find([',', '}', ']']).unwrap_or(trimmed.len());
        Some((format!("{between}:{ws}***"), &trimmed[end..]))
    }
}

/// Diagnostics exports keep ONE zip in Downloads (fixed name,
/// overwritten per export). Remove every previously exported
/// timestamped zip there and any app-data copies.
pub(crate) fn purge_old_diag_zips(app: &tauri::AppHandle) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redact_value_masks_ticket_material() {
        let v = json!({
            "journeyQr": "1234567890",
            "passengerReference": "1234567890",
            "ticket": "one-time",
            "uuid": "abc-uuid",
            "nested": {"accessToken": "tok", "line": "575", "csrfToken": "c"}
        });
        let r = redact_value(&v);
        assert_eq!(r["journeyQr"], "***");
        assert_eq!(r["passengerReference"], "***");
        assert_eq!(r["ticket"], "***");
        assert_eq!(r["uuid"], "***");
        assert_eq!(r["nested"]["accessToken"], "***");
        assert_eq!(r["nested"]["csrfToken"], "***");
        assert_eq!(r["nested"]["line"], "575");
    }

    #[test]
    fn scrub_text_masks_embedded_values() {
        let text = r#"POST rides/createRide -> 200 OK: {"journeyQr":"SECRET123","TimeLeftForActiveInMs":28800000} tail"#;
        let out = scrub_secrets_text(text);
        assert!(!out.contains("SECRET123"), "{out}");
        assert!(out.contains("28800000"), "{out}");
        let bare = scrub_secrets_text(r#"{"uuid": 42}"#);
        assert!(!bare.contains("42"), "{bare}");
    }
}
