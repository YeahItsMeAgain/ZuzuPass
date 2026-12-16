use serde_json::Value;
use tauri::State;

use crate::http::qs;
use crate::state::AppState;
#[allow(unused_imports)]
use zuzu_core::{
    ActiveRideTicket, BusProfile, BusRoute, BusStop, CreateRideArgs, Gps, JourneyApproval,
    Operator, Ticket, ValidatedPair, base36_encode_str, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_operators,
    parse_route_list, parse_route_stops, parse_ticket, parse_validated, search_params,
    stops_params, suggest_params, validate_scan as core_validate_scan, validated_body,
};

#[tauri::command]
pub async fn list_operators(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<Operator>, String> {
    let v = state.authed_get(&app, "PublicTransportOperator").await?;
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
    let v = state.authed_get(&app, &path).await?;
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
    let v = state.authed_get(&app, &path).await?;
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
    let v = state.authed_get(&app, &path).await?;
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
    let v = state
        .authed_post(&app, "routes/bus/stops/validated", &body)
        .await?;
    parse_validated(&v)
}
