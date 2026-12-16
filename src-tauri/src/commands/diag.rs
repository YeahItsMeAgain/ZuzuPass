use serde_json::{Value, json};
use tauri::State;

use crate::diag::{purge_old_diag_zips, redact_value, scrub_secrets_text, truncate_chars};
use crate::http::{DIAG_TEXT_MAX_CHARS, axios_query_encode};
use crate::state::{AppState, DiagEntry};
use crate::storage::data_dir;
use crate::storage::{load_profiles, profiles_path};
use crate::util::epoch_secs;
#[allow(unused_imports)]
use zuzu_core::{
    ActiveRideTicket, BusProfile, BusRoute, BusStop, CreateRideArgs, Gps, JourneyApproval,
    Operator, Ticket, ValidatedPair, base36_encode_str, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_operators,
    parse_route_list, parse_route_stops, parse_ticket, parse_validated, search_params,
    stops_params, suggest_params, validate_scan as core_validate_scan, validated_body,
};

#[tauri::command]
pub fn diag_journal(state: State<'_, AppState>) -> Vec<DiagEntry> {
    state.diag.snapshot()
}

#[tauri::command]
pub fn diag_note(state: State<'_, AppState>, kind: String, message: String) {
    state.log(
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
    state.log(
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
    let ops = state.authed_get(&app, "PublicTransportOperator").await;
    if let Ok(v) = &ops {
        let text = serde_json::to_string(&redact_value(v)).unwrap_or_default();
        state.log(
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
    let ff = state.authed_post(&app, "featureflag", &ff_body).await;
    match &ff {
        Ok(v) => {
            let text = serde_json::to_string(&redact_value(v)).unwrap_or_default();
            state.log(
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
            ],
        ),
    ] {
        let body = serde_json::json!({ "featureFlagKeys": keys });
        let res = state.authed_post(&app, "featureflag", &body).await;
        match &res {
            Ok(v) => {
                let text = serde_json::to_string(&redact_value(v)).unwrap_or_default();
                state.log(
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
            let result = state
                .authed_post(&app, "rides/getJourneyAccessPoint", &body)
                .await;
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
                    .map(|(k, v)| format!("{}={}", axios_query_encode(k), axios_query_encode(v)))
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
                outcomes
                    .push("routes/bus/stops/validated: skipped (no candidate route)".to_string());
            } else {
                let mut all_candidates: Vec<Value> = Vec::new();

                // 1) suggest FIRST (official mount/active path, fn23560):
                //    {srcGPS:{lat,lon}, agencyId:<number>, languageCode}
                let mut suggest_pairs = gps_pairs(lat, lon);
                suggest_pairs.push(("agencyId", agency_num.to_string()));
                suggest_pairs.push(("languageCode", LANG.to_string()));
                let suggest_path = format!("routes/bus/suggest?{}", qs(&suggest_pairs));
                let suggest = state.authed_get(&app, &suggest_path).await;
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
                //    fn15234): stored routeId text, then the first
                //    suggest/near candidate's routeShortName. (No empty-text
                //    variant: the official client never sends one.)
                let mut variants: Vec<(&str, String)> = Vec::new();
                if let Some(rid) = profile
                    .route_id
                    .as_ref()
                    .map(val_to_query)
                    .filter(|s| !s.is_empty())
                {
                    variants.push(("routeId", rid));
                }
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
                    let search = state.authed_get(&app, &search_path).await;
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
                        cand_has_stops_fields(c) && c.get("routeId").is_some_and(|x| !x.is_null())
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
                        let stops = state.authed_get(&app, &stops_path).await;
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
                                let validated = state.authed_post(&app, "routes/bus/stops/validated",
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
                        state.log("probe",
                            "routes/bus/stops: skipped (no candidate with routeShortName+lineCatalogNumber)"
                                .to_string(),
                        );
                        outcomes.push(
                            "routes/bus/stops: skipped (no candidate with routeShortName+lineCatalogNumber)"
                                .to_string(),
                        );
                        outcomes.push(
                            "routes/bus/stops/validated: skipped (no candidate route)".to_string(),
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
    state.log("probe", format!("probes done: {summary}"));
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
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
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
    let journal = state.diag.snapshot();
    // Scrub again at export: entries journaled by older builds may
    // still contain ticket QRs / login tickets in message text.
    let diagnostics_json =
        scrub_secrets_text(&serde_json::to_string_pretty(&journal).map_err(|e| e.to_string())?);
    // Release tag taken from BUILD_STAMP (the git tag itself,
    // e.g. "v1.0.14"; legacy "... release#NN" stamps still parse)
    // so meta + filename prove which app release made the zip.
    let release_tag = build_stamp
        .split_whitespace()
        .map(|t| {
            t.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-' && c != '_')
        })
        .find(|t| {
            t.len() > 2 && t.starts_with('v') && t.as_bytes()[1].is_ascii_digit() && t.contains('.')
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
            serde_json::to_string_pretty(&load_profiles(&app)).unwrap_or_else(|_| "[]".to_string())
        });
    // Single diagnostics zip per release: versioned fixed name
    // overwritten per export; previous exports purged first.
    purge_old_diag_zips(&app);

    let download_path = std::path::PathBuf::from("/storage/emulated/0/Download").join(&filename);
    let first = write_diag_zip(
        &download_path,
        &diagnostics_json,
        &meta_json,
        &profiles_json,
    );
    if first.is_ok() {
        let out = download_path.display().to_string();
        state.log("export", format!("diagnostics zip written: {out}"));
        return Ok(out);
    }

    let app_path = data_dir(&app)?.join("diagnostics").join(&filename);
    let second = write_diag_zip(&app_path, &diagnostics_json, &meta_json, &profiles_json);
    match second {
        Ok(()) => {
            let out = app_path.display().to_string();
            state.log("export", format!("diagnostics zip written: {out}"));
            Ok(out)
        }
        Err(e2) => Err(format!(
            "could not write diagnostics zip: download: {}; app data: {e2}",
            first.unwrap_err()
        )),
    }
}
