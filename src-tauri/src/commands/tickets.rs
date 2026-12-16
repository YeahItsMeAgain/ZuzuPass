use serde::Serialize;
use serde_json::Value;
use tauri::State;

use crate::diag::truncate_chars;
use crate::http::qs;
use crate::state::AppState;
use crate::storage::load_profiles;
use crate::util::haversine_m;
use serde::Deserialize;
#[allow(unused_imports)]
use zuzu_core::{
    ActiveRideTicket, BusProfile, BusRoute, BusStop, CreateRideArgs, Gps, JourneyApproval,
    Operator, Ticket, ValidatedPair, base36_encode_str, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_operators,
    parse_route_list, parse_route_stops, parse_ticket, parse_validated, search_params,
    stops_params, suggest_params, validate_scan as core_validate_scan, validated_body,
};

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
    let v = state
        .authed_get(&app, "rides/lastActiveRide?languageCode=he")
        .await?;
    if let Some(t) = parse_active_ride(&v) {
        state.log(
            "ticket",
            "fetch_active_ride: recovered via lastActiveRide".to_string(),
        );
        return Ok(Some(t));
    }
    state.log(
        "ticket",
        "fetch_active_ride: no QR in lastActiveRide, trying lastBusRide".to_string(),
    );
    let v2 = state.authed_get(&app, "rides/lastBusRide").await?;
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
    match state.authed_post(app, "featureflag", &body).await {
        Ok(v) => {
            let flags = v
                .get("featureFlags")
                .or_else(|| v.get("data").and_then(|d| d.get("featureFlags")))
                .or_else(|| v.get("data"))
                .or_else(|| Some(&v));
            let getb = |k: &str| matches!(flags.and_then(|f| f.get(k)), Some(Value::Bool(true)));
            let pair = (getb("USE_GTFS_TABLES"), getb("BUS_SELECT_ROUTE"));
            state.log("ticket",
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
            state.log(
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
    let (short_name, catalog) = match (&profile.route_short_name, &profile.line_catalog_number) {
        (Some(s), Some(c)) => (s.as_str(), c.clone()),
        _ => {
            state.log("ticket",
                    "departure re-derivation skipped (no routeShortName/lineCatalogNumber) -> saved dep".to_string(),
                );
            return None;
        }
    };
    let path = format!(
        "routes/bus/stops?{}",
        qs(&stops_params(short_name, &catalog, approval_gps, "he"))
    );
    let v = match state.authed_get(app, &path).await {
        Ok(v) => v,
        Err(e) => {
            state.log(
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
            state.log(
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
            state.log(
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
            state.log(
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
    let approval_raw = state
        .authed_post(&app, "rides/getJourneyAccessPoint", &jap_body)
        .await?;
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

    let create_raw = state
        .authed_post(&app, "rides/createRide", &body)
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
