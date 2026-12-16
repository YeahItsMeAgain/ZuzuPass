//! Diagnostics text hygiene: token redaction, truncation, and purge of
//! previously exported diagnostics ZIPs.

use serde_json::Value;

use crate::storage::data_dir;

/// Recursively replace values of any key containing "token"
/// (case-insensitive) with "***". Applied to every journaled body/response.
pub(crate) fn redact_value(value: &Value) -> Value {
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

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// JSON text is redacted via `redact_value`; non-JSON text is passed through
/// (stored-token scrubbing in `diag_log` covers echoed secrets).
pub(crate) fn redacted_text(text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(v) => serde_json::to_string(&redact_value(&v)).unwrap_or_else(|_| text.to_string()),
        Err(_) => text.to_string(),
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
