//! Tauri shell for ZuzuPass.
//!
//! Backend browser login (auth/login -> authUrl in the system browser
//! -> deep-link callback -> auth/token), token refresh on 401, saved
//! bus profiles, and the two ride calls (getJourneyAccessPoint
//! approval + createRide) under the soldier's own account.
//! Tokens/profiles persist as JSON in the app-local data dir (0600
//! where the OS supports it); migrating tokens to Android Keystore is
//! tracked before any wider release.
//!
//! Layout: `state` (AppState + diagnostics journal), `http` (backend
//! client), `storage` (on-device JSON persistence), `diag`
//! (redaction/purge helpers), `util`, and `commands` (the Tauri
//! command surface, grouped by area).

mod commands;
mod diag;
mod http;
mod state;
mod storage;
mod util;

use state::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_barcode_scanner::init())
        .plugin(tauri_plugin_geolocation::init())
        .plugin(tauri_plugin_deep_link::init())
        .setup(|app| {
            // Purge previously exported timestamped diagnostics zips
            // (the single fixed-name Downloads zip remains).
            diag::purge_old_diag_zips(app.handle());
            use tauri::Emitter;
            use tauri_plugin_deep_link::DeepLinkExt;
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    // Exact callback only (a prefix match would accept
                    // zuzupass://auth-callbackXYZ from any app/page).
                    let url_str = url.as_str();
                    let is_callback = url_str == http::FRONTEND_URL
                        || url_str
                            .strip_prefix(http::FRONTEND_URL)
                            .is_some_and(|rest| rest.starts_with(['/', '?', '#']));
                    if is_callback {
                        let _ = handle.emit("auth-callback", url.to_string());
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::auth::validate_scan,
            commands::auth::base36_encode,
            commands::auth::auth_status,
            commands::auth::login_start,
            commands::auth::login_exchange,
            commands::auth::logout,
            commands::profiles::list_profiles,
            commands::profiles::save_profile,
            commands::profiles::delete_profile,
            commands::tickets::run_profile,
            commands::profiles::save_active_ticket,
            commands::profiles::load_active_ticket,
            commands::profiles::clear_active_ticket,
            commands::tickets::fetch_active_ride,
            commands::routes::list_operators,
            commands::routes::suggest_bus_routes,
            commands::routes::search_bus_routes,
            commands::routes::get_route_stops,
            commands::routes::validate_route_stops,
            commands::diag::diag_journal,
            commands::diag::diag_note,
            commands::diag::diag_run_probes,
            commands::diag::diag_export_zip
        ])
        .run(tauri::generate_context!())
        .expect("error while running ZuzuPass");
}
