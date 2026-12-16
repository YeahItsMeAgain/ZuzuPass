use crate::storage::{active_ticket_path, load_profiles, profiles_path, write_json};
#[allow(unused_imports)]
use zuzu_core::{
    ActiveRideTicket, BusProfile, BusRoute, BusStop, CreateRideArgs, Gps, JourneyApproval,
    Operator, Ticket, ValidatedPair, base36_encode_str, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_operators,
    parse_route_list, parse_route_stops, parse_ticket, parse_validated, search_params,
    stops_params, suggest_params, validate_scan as core_validate_scan, validated_body,
};

#[tauri::command]
pub fn list_profiles(app: tauri::AppHandle) -> Vec<BusProfile> {
    load_profiles(&app)
}

#[tauri::command]
pub fn save_profile(app: tauri::AppHandle, profile: BusProfile) -> Result<Vec<BusProfile>, String> {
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
pub fn save_active_ticket(app: tauri::AppHandle, ticket: serde_json::Value) -> Result<(), String> {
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
