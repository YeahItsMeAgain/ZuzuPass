//! On-device persistence: app-data paths, atomic JSON read/write
//! (0600 where supported), token storage, and saved bus profiles.

use std::path::PathBuf;

use serde::Serialize;

use tauri::Manager;

use crate::state::{AppState, Tokens};
#[allow(unused_imports)]
use zuzu_core::{
    ActiveRideTicket, BusProfile, BusRoute, BusStop, CreateRideArgs, Gps, JourneyApproval,
    Operator, Ticket, ValidatedPair, base36_encode_str, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_operators,
    parse_route_list, parse_route_stops, parse_ticket, parse_validated, search_params,
    stops_params, suggest_params, validate_scan as core_validate_scan, validated_body,
};

pub(crate) fn data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map_err(|e| format!("app data dir: {e}"))
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub(crate) fn write_json<T: Serialize>(path: &std::path::Path, value: &T) -> Result<(), String> {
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

pub(crate) fn tokens_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("tokens.json"))
}

pub(crate) fn profiles_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("profiles.json"))
}

pub(crate) fn active_ticket_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("active_ticket.json"))
}

pub(crate) fn load_profiles(app: &tauri::AppHandle) -> Vec<BusProfile> {
    profiles_path(app)
        .ok()
        .and_then(|p| read_json::<Vec<BusProfile>>(&p))
        .unwrap_or_default()
}

impl AppState {
    /// In-memory tokens first, then the on-disk copy (cached on read).
    pub(crate) fn load_tokens(&self, app: &tauri::AppHandle) -> Option<Tokens> {
        if let Some(t) = self
            .tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Some(t);
        }
        let t: Option<Tokens> = tokens_path(app).ok().and_then(|p| read_json(&p));
        if let Some(ref v) = t {
            *self.tokens.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone());
        }
        t
    }

    pub(crate) fn store_tokens(&self, app: &tauri::AppHandle, t: &Tokens) -> Result<(), String> {
        *self.tokens.lock().unwrap_or_else(|e| e.into_inner()) = Some(t.clone());
        write_json(&tokens_path(app)?, t)
    }

    pub(crate) fn clear_tokens(&self) {
        *self.tokens.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
