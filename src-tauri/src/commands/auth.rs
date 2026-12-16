use serde::Serialize;
use serde_json::json;
use tauri::State;

use crate::http::FRONTEND_URL;
use crate::state::{AppState, Tokens};
use crate::storage::tokens_path;
#[allow(unused_imports)]
use zuzu_core::{
    ActiveRideTicket, BusProfile, BusRoute, BusStop, CreateRideArgs, Gps, JourneyApproval,
    Operator, Ticket, ValidatedPair, base36_encode_str, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_operators,
    parse_route_list, parse_route_stops, parse_ticket, parse_validated, search_params,
    stops_params, suggest_params, validate_scan as core_validate_scan, validated_body,
};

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
    match state.load_tokens(&app) {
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
    let v = state
        .raw_post(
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
    let mut t = state.load_tokens(&app).unwrap_or(Tokens {
        access_token: String::new(),
        refresh_token: String::new(),
        uuid: String::new(),
        pending_ticket: None,
    });
    t.pending_ticket = Some(ticket.to_owned());
    state.store_tokens(&app, &t)?;
    Ok(auth_url)
}

/// Step 2 of login: exchange the stored ticket, then checkAuth for uuid.
#[tauri::command]
pub async fn login_exchange(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<AuthStatusDto, String> {
    let mut t = state
        .load_tokens(&app)
        .ok_or("no pending login: tap Login first")?;
    let ticket = t
        .pending_ticket
        .take()
        .ok_or("no pending ticket: tap Login first")?;
    let v = state
        .raw_post("auth/token", &json!({ "ticket": ticket }), None, None)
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
    state.store_tokens(&app, &t)?;
    // Best-effort uuid fetch (passengers/checkAuth). Failure is
    // non-fatal here: the UI can retry via auth_status/refresh.
    match state
        .raw_get("passengers/checkAuth", Some(&t.access_token), Some(&t.uuid))
        .await
    {
        Ok(cv) => {
            let cdata = cv.get("data").unwrap_or(&cv);
            if let Some(u) = cdata.get("uuid").and_then(|x| x.as_str()) {
                t.uuid = u.to_owned();
                let _ = state.store_tokens(&app, &t);
            }
        }
        Err(e) => state.log(
            "auth",
            format!("checkAuth after login failed (continuing): {e}"),
        ),
    }
    Ok(AuthStatusDto {
        logged_in: !t.access_token.is_empty(),
        uuid: t.uuid.clone(),
        has_pending_ticket: false,
    })
}

#[tauri::command]
pub fn logout(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    state.clear_tokens();
    if let Ok(p) = tokens_path(&app) {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}
