//! JourneyAccessPoint approval + createRide body assembly (F-005, F-007).
//!
//! Pure builders/parsers so the whole flow is testable
//! on the host with golden vectors. All network calls live in the
//! Tauri shell; this module only shapes JSON.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::base36_encode_str;
use crate::routes::BusStop;
use crate::scan::get_code_operator_number;

/// GPS fix sent as `srcGPS` to both ride endpoints (F-005).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Gps {
    pub lat: f64,
    pub lon: f64,
}

/// Request body for `POST rides/getJourneyAccessPoint` — the wire
/// object the GetJourneyAccessPoint thunk builds (fn 8693): only
/// these three fields go on the wire (F-005).
pub fn journey_access_point_body(scanned_payload: &str, gps: Gps) -> Value {
    json!({
        "JourneyAccessPointNumber": scanned_payload,
        "srcGPS": { "lat": gps.lat, "lon": gps.lon },
        "StationNumber": 0,
    })
}

/// Server approval returned by getJourneyAccessPoint (F-005).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JourneyApproval {
    pub reply_id: String,
    pub message_id: String,
    /// Server-canonical access-point number (may differ from the scan).
    pub journey_access_point_number: String,
    #[serde(default)]
    pub another_request_is_needed: bool,
}

fn find_string(v: &Value, key: &str) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(Value::String(s)) = map.get(key) {
                return Some(s.clone());
            }
            for child in map.values() {
                if let Some(s) = find_string(child, key) {
                    return Some(s);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|c| find_string(c, key)),
        _ => None,
    }
}

/// Like `find_string`, but also accepts JSON numbers (rendered via
/// `to_string()`). The official client forwards approval IDs verbatim
/// with no type coercion; `messageId` has no length/slice gate there,
/// so its wire type is not statically proven — accept both shapes
/// rather than collapsing a numeric ID to "".
fn find_id_string(v: &Value, key: &str) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(x) = map.get(key) {
                match x {
                    Value::String(s) => return Some(s.clone()),
                    Value::Number(n) => return Some(n.to_string()),
                    _ => {}
                }
            }
            map.values().find_map(|c| find_id_string(c, key))
        }
        Value::Array(items) => items.iter().find_map(|c| find_id_string(c, key)),
        _ => None,
    }
}

/// Parse an approval payload. Accepts the direct thunk return
/// (`response.data`) and wrapped/dispatch-shaped variants.
pub fn parse_approval(v: &Value) -> Result<JourneyApproval, String> {
    let reply_id = find_id_string(v, "replyId").unwrap_or_default();
    let message_id = find_id_string(v, "messageId").unwrap_or_default();
    let jap = find_string(v, "journeyAccessPointNumber")
        .or_else(|| find_string(v, "JourneyAccessPointNumber"))
        .unwrap_or_default();
    let another = find_string(v, "anotherRequestIsNeeded").is_some()
        || v.to_string().contains("anotherRequestIsNeeded\":true");
    // Official gates on replyId + JAP lengths > 1 in both fn17703
    // (normal path, disasm:1067439-1067456) and fn18332 (DIAGNOSIS2 §7;
    // round-1 D7 misstated fn17703, corrected 2026-12-14).
    if reply_id.len() <= 1 || jap.len() <= 1 {
        return Err(format!(
            "approval missing replyId/JAP (replyId={reply_id:?} messageId={message_id:?} jap={jap:?}); raw={v}"
        ));
    }
    Ok(JourneyApproval {
        reply_id,
        message_id,
        journey_access_point_number: jap,
        another_request_is_needed: another,
    })
}

/// A saved daily bus: one scanned payload plus the route/stop labels
/// the summary screen needs (F-006/F-007). Persisted as JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusProfile {
    pub id: String,
    /// Free label, e.g. "Morning — line 14 to Green Neighborhood".
    pub label: String,
    /// The scanned on-bus payload (static per validator, F-013/F-015).
    pub payload: String,
    /// Boarding-point description (base36-encoded on the wire).
    pub boarding_point_name: String,
    /// Destination description (sent as `address`, base36-encoded).
    pub destination_name: String,
    pub destination_lat: f64,
    pub destination_lon: f64,
    // Picker-bound ids stay raw Values: the server sends numbers
    // (routeId 29095, stop id 44420) while older saved profiles hold
    // JSON strings — both parse as Value and are forwarded verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub departure_stop_id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_stop_id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_short_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_catalog_number: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_direction: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub departure_stop_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boarding_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boarding_lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_boarding_point: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_src_gps: Option<Gps>,
}

/// Arguments for the createRide body builder (F-007).
#[derive(Debug, Clone)]
pub struct CreateRideArgs<'a> {
    pub approval: &'a JourneyApproval,
    pub src_gps: Gps,
    pub destination_name: &'a str,
    pub boarding_point_name: &'a str,
    pub destination: Gps,
    pub manual_boarding_point: Option<&'a str>,
    pub manual_src_gps: Option<Gps>,
    pub route_id: Option<&'a Value>,
    pub departure_stop_id: Option<&'a Value>,
    pub destination_stop_id: Option<&'a Value>,
    /// Per-ride destination picked at create-confirm: when present,
    /// `address`, `destination` and `destinationStopId` for this ride
    /// come from it (the saved profile is untouched).
    pub destination_override: Option<&'a BusStop>,
    /// Per-ride departure re-derived at create time (official copies
    /// selectedBusRoute.nearestStop at destination-pick, fn18266):
    /// when present, boardingPoint/departureStopId come from it.
    pub departure_override: Option<&'a BusStop>,
    pub related_ride_id: &'a str,
    pub reply_id_override: Option<&'a str>,
}

fn trio_value_present(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Official forwards picker ids (JSON numbers from the stops API). Legacy
/// pre-picker profiles stored numeric strings; normalize those to numbers
/// so the trio never emits the untested string-id shape (DIAGNOSIS D14).
fn normalize_trio_id(v: &Value) -> Value {
    match v {
        Value::String(s) => match s.trim().parse::<i64>() {
            Ok(n) => json!(n),
            Err(_) => v.clone(),
        },
        _ => v.clone(),
    }
}

/// Official `RIDE_TYPE` enum values, decoded from the Hermes object
/// literal behind `NewObjectWithBuffer` at fn 8023 (key buffer 5326,
/// value buffer 11948):
/// `BUS:1, TRAIN:2, CARMELIT:3, CABLE_CAR:4, LIGHT_RAIL:5`.
/// The web bundle independently has `bus.rideType = 1`, so the wire
/// value is numeric — not the member name `"BUS"`.
const RIDE_TYPE_BUS: i64 = 1;

/// Build the wire `bodyCreateRide` exactly as the CreateRideThunk
/// payload creator does (F-007, fn 8697): base36-encoded stop
/// names, `PassengersNumber: 1`, `codeOperator` derived from the
/// JourneyAccessPoint number via `getCodeOperator` + `Number(...)`.
pub fn create_ride_body(args: CreateRideArgs<'_>) -> Value {
    // Per-ride destination override (create-confirm stop picker):
    // address/destination/destinationStopId come from it; the profile
    // routing fields (boarding, routeId, departureStopId) are untouched.
    let (destination_name, destination, destination_stop_id) = match args.destination_override {
        Some(stop) => (
            stop.description.as_str(),
            Gps {
                lat: stop.lat,
                lon: stop.lon,
            },
            Some(&stop.id),
        ),
        None => (
            args.destination_name,
            args.destination,
            args.destination_stop_id,
        ),
    };
    let (boarding_point_name, departure_stop_id) = match args.departure_override {
        Some(stop) => (stop.description.as_str(), Some(&stop.id)),
        None => (args.boarding_point_name, args.departure_stop_id),
    };
    let encoded_address = base36_encode_str(destination_name);
    let encoded_boarding = base36_encode_str(boarding_point_name);
    let code_operator =
        get_code_operator_number(&args.approval.journey_access_point_number, &encoded_address);

    let mut body = json!({
        "replyId": args.reply_id_override.unwrap_or(&args.approval.reply_id),
        "messageId": args.approval.message_id,
        "JourneyAccessPointNumber": args.approval.journey_access_point_number,
        "PassengersNumber": 1,
        "srcGPS": { "lat": args.src_gps.lat, "lon": args.src_gps.lon },
        "address": encoded_address,
        "rideType": RIDE_TYPE_BUS,
        "codeOperator": code_operator,
        "boardingPoint": encoded_boarding,
        "inOrOutTrain": "",
        "destination": { "lon": destination.lon, "lat": destination.lat },
        "relatedRideId": args.related_ride_id,
    });
    let obj = body.as_object_mut().expect("object literal");
    // Manual fallback pair is both-or-none (official client sends
    // manualBoardingPoint + manualSrcGPS together only).
    if let (Some(manual), Some(gps)) = (args.manual_boarding_point, args.manual_src_gps) {
        obj.insert(
            "manualBoardingPoint".into(),
            Value::String(base36_encode_str(manual)),
        );
        obj.insert(
            "manualSrcGPS".into(),
            json!({ "lat": gps.lat, "lon": gps.lon }),
        );
    }
    // The official client sends departureStopId + destinationStopId +
    // routeId atomically (all three or none, fn 18332/18336). A lone
    // routeId is a combination it cannot produce, and the server
    // rejected it with a generic 400 in the live test (2026-12-13).
    // Ids are cloned raw Values: picker ids are JSON numbers, legacy
    // profile strings stay strings.
    if let (Some(dep), Some(dest), Some(route)) =
        (departure_stop_id, destination_stop_id, args.route_id)
        && trio_value_present(dep)
        && trio_value_present(dest)
        && trio_value_present(route)
    {
        obj.insert("departureStopId".into(), normalize_trio_id(dep));
        obj.insert("destinationStopId".into(), normalize_trio_id(dest));
        obj.insert("routeId".into(), normalize_trio_id(route));
    }
    body
}

/// Ticket fields parsed from a createRide response (F-008).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ticket {
    pub journey_qr: String,
    /// Raw `TimeLeftForActiveRide` (unit is server-defined; the
    /// official client feeds it straight to setTimeout, F-008 log).
    pub time_left_for_active_ride: Option<Value>,
    pub date: Option<String>,
}

/// Parse the ticket from a createRide response. Handles the shapes
/// the traced client reads (`response.data.journeyQr` and the
/// dispatch-action variant).
pub fn parse_ticket(v: &Value) -> Result<Ticket, String> {
    let journey_qr = find_string(v, "journeyQr")
        .ok_or_else(|| format!("createRide response has no journeyQr: {v}"))?;
    // Live server field is TimeLeftForActiveInMs (milliseconds,
    // diag17: 28800000 = 8h); older fixtures used TimeLeftForActiveRide.
    let time_left =
        find_number(v, "TimeLeftForActiveInMs").or_else(|| find_number(v, "TimeLeftForActiveRide"));
    let date = find_string(v, "date");
    Ok(Ticket {
        journey_qr,
        time_left_for_active_ride: time_left,
        date,
    })
}

/// Active-ride fields recovered from `rides/lastActiveRide` (see
/// parse_active_ride). Raw values stay loose (numbers or strings).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRideTicket {
    pub journey_qr: String,
    pub time_left_for_active_ride: Option<Value>,
    pub date: Option<String>,
    pub boarding_point_name: String,
    pub boarding_lat: Option<f64>,
    pub boarding_lon: Option<f64>,
    pub destination_name: String,
    pub destination_lat: Option<f64>,
    pub destination_lon: Option<f64>,
    pub route_short_name: Option<String>,
}

fn find_object_with_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if map.contains_key(key) {
                return Some(v);
            }
            map.values().find_map(|c| find_object_with_key(c, key))
        }
        Value::Array(items) => items.iter().find_map(|c| find_object_with_key(c, key)),
        _ => None,
    }
}

fn coord_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Parse a `rides/lastActiveRide` response (official thunk fn8701 reads
/// data.activeRide + TimeLeftForActiveInMs + date). Returns Some only
/// when the payload actually carries a journeyQr — the server may omit
/// it, in which case the QR is not recoverable server-side.
pub fn parse_active_ride(v: &Value) -> Option<ActiveRideTicket> {
    // The ticket screen renders activeRide.passengerReference as its
    // QR code (createRide stores journeyQr into that state field);
    // the raw active-ride payload carries the QR under either name.
    let journey_qr = find_string(v, "journeyQr")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| find_string(v, "passengerReference").filter(|s| s.trim().len() >= 10))?;
    if journey_qr.trim().is_empty() {
        return None;
    }
    let ar =
        find_object_with_key(v, "boardingPoint").or_else(|| find_object_with_key(v, "journeyQr"));
    let name_of = |key: &str| -> String {
        let from_obj = ar.and_then(|o| o.get(key)).and_then(|x| {
            x.as_str().map(|s| s.to_owned()).or_else(|| {
                x.as_object()
                    .and_then(|m| m.get("description"))
                    .and_then(|d| d.as_str())
                    .map(|s| s.to_owned())
            })
        });
        from_obj.or_else(|| find_string(v, key)).unwrap_or_default()
    };
    let coord = |key: &str| -> Option<f64> {
        ar.and_then(|o| o.get(key))
            .and_then(coord_of)
            .or_else(|| find_number(v, key).and_then(|n| coord_of(&n)))
    };
    Some(ActiveRideTicket {
        journey_qr,
        time_left_for_active_ride: find_number(v, "TimeLeftForActiveInMs")
            .or_else(|| find_number(v, "TimeLeftForActiveRide")),
        date: find_string(v, "date").or_else(|| find_string(v, "rideDate")),
        boarding_point_name: name_of("boardingPoint"),
        // Live field is misspelled in the official client too (fn8701).
        boarding_lat: coord("bordingPointLat").or_else(|| coord("boardingPointLat")),
        boarding_lon: coord("bordingPointLon").or_else(|| coord("boardingPointLon")),
        destination_name: name_of("address"),
        destination_lat: coord("destinationLat"),
        destination_lon: coord("destinationLon"),
        route_short_name: find_string(v, "routeShortName"),
    })
}

fn find_number(v: &Value, key: &str) -> Option<Value> {
    match v {
        Value::Object(map) => {
            if let Some(n @ (Value::Number(_) | Value::String(_))) = map.get(key) {
                return Some(n.clone());
            }
            for child in map.values() {
                if let Some(n) = find_number(child, key) {
                    return Some(n);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|c| find_number(c, key)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval() -> JourneyApproval {
        JourneyApproval {
            reply_id: "111".into(),
            message_id: "222".into(),
            journey_access_point_number: "10106952600300000002015".into(),
            another_request_is_needed: false,
        }
    }

    #[test]
    fn jap_body_shape() {
        let b = journey_access_point_body(
            "00000107201015",
            Gps {
                lat: 32.2,
                lon: 34.89,
            },
        );
        assert_eq!(b["JourneyAccessPointNumber"], "00000107201015");
        assert_eq!(b["StationNumber"], 0);
        assert_eq!(b["srcGPS"]["lat"], 32.2);
        assert!(b.get("rideType").is_none(), "wire thunk sends no rideType");
    }

    #[test]
    fn create_ride_body_golden() {
        let a = approval();
        let body = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps {
                lat: 32.18,
                lon: 34.88,
            },
            destination_name: "שכונה ירוקה",
            boarding_point_name: "תחנת מוצא",
            destination: Gps {
                lat: 32.200307,
                lon: 34.891094,
            },
            manual_boarding_point: None,
            manual_src_gps: None,
            route_id: Some(&json!(29095)),
            departure_stop_id: Some(&json!(44420)),
            destination_stop_id: Some(&json!(14256)),
            destination_override: None,
            departure_override: None,
            related_ride_id: "",
            reply_id_override: None,
        });
        assert_eq!(body["PassengersNumber"], 1);
        assert_eq!(body["rideType"], 1);
        assert_eq!(body["codeOperator"], 15);
        assert_eq!(body["address"], "4z54ik8ej714184jorajmk6oo7h9q2opg");
        assert_eq!(body["boardingPoint"], "2ism5nrmtqvmr9khlw3digoe7ww");
        // Picker ids are JSON numbers on the wire, preserved raw.
        assert_eq!(body["routeId"], json!(29095));
        assert_eq!(body["departureStopId"], json!(44420));
        assert_eq!(body["destinationStopId"], json!(14256));
        assert_eq!(body["JourneyAccessPointNumber"], "10106952600300000002015");
        assert!(body.get("manualBoardingPoint").is_none());
    }

    #[test]
    fn route_id_alone_omits_trio() {
        // Live regression (2026-12-13): profile had routeId "20166" but no
        // stop IDs; the server rejected the lone routeId with 400. The
        // official client sends the trio atomically or not at all.
        let a = approval();
        let body = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps {
                lat: 32.18,
                lon: 34.88,
            },
            destination_name: "בסיס",
            boarding_point_name: "תחנה מרכזית כפר סבא",
            destination: Gps {
                lat: 32.200307,
                lon: 34.891094,
            },
            manual_boarding_point: None,
            manual_src_gps: None,
            route_id: Some(&json!(20166)),
            departure_stop_id: None,
            destination_stop_id: None,
            destination_override: None,
            departure_override: None,
            related_ride_id: "",
            reply_id_override: None,
        });
        assert!(
            body.get("routeId").is_none(),
            "lone routeId omitted: {body}"
        );
        assert!(body.get("departureStopId").is_none());
        assert!(body.get("destinationStopId").is_none());
    }

    #[test]
    fn departure_override_changes_only_boarding_fields() {
        let a = approval();
        let dep_override = BusStop {
            id: json!(52257),
            description: "מסוף רעננה/נתיב האבות".into(),
            lat: 32.17488,
            lon: 34.890696,
            stop_code: Some(json!(37119)),
        };
        let body = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps {
                lat: 32.174,
                lon: 34.891,
            },
            destination_name: "ת. רכבת תל אביב - סבידור/הורדה",
            boarding_point_name: "תחנה מרכזית כפ''ס/רציפים",
            destination: Gps {
                lat: 32.082844,
                lon: 34.796637,
            },
            manual_boarding_point: None,
            manual_src_gps: None,
            route_id: Some(&json!(5272)),
            departure_stop_id: Some(&json!(47920)),
            destination_stop_id: Some(&json!(52253)),
            destination_override: None,
            departure_override: Some(&dep_override),
            related_ride_id: "",
            reply_id_override: None,
        });
        assert_eq!(body["departureStopId"], json!(52257));
        assert_eq!(
            body["boardingPoint"],
            base36_encode_str("מסוף רעננה/נתיב האבות")
        );
        assert_eq!(body["routeId"], json!(5272));
        assert_eq!(body["destinationStopId"], json!(52253));
        assert_eq!(
            body["address"],
            base36_encode_str("ת. רכבת תל אביב - סבידור/הורדה")
        );
    }

    #[test]
    fn string_trio_ids_normalize_to_numbers() {
        let a = approval();
        let body = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps {
                lat: 32.17,
                lon: 34.91,
            },
            destination_name: "יעד",
            boarding_point_name: "מוצא",
            destination: Gps {
                lat: 32.08,
                lon: 34.79,
            },
            manual_boarding_point: None,
            manual_src_gps: None,
            route_id: Some(&json!("5272")),
            departure_stop_id: Some(&json!("47920")),
            destination_stop_id: Some(&json!("52253")),
            destination_override: None,
            departure_override: None,
            related_ride_id: "",
            reply_id_override: None,
        });
        assert_eq!(body["routeId"], json!(5272));
        assert_eq!(body["departureStopId"], json!(47920));
        assert_eq!(body["destinationStopId"], json!(52253));
    }

    #[test]
    fn approval_numeric_message_id_and_short_reply_guard() {
        let v = json!({"replyId":"r123","messageId":456,"journeyAccessPointNumber":"123015"});
        let ap = parse_approval(&v).unwrap();
        assert_eq!(ap.message_id, "456");
        // Official gate (fn17703 + fn18332): replyId + JAP lengths > 1.
        let short = json!({"replyId":"r","messageId":"m1","journeyAccessPointNumber":"123015"});
        assert!(parse_approval(&short).is_err());
        let short_jap = json!({"replyId":"r123","messageId":"m1","journeyAccessPointNumber":"0"});
        assert!(parse_approval(&short_jap).is_err());
        let short_msg =
            json!({"replyId":"r123","messageId":"m","journeyAccessPointNumber":"123015"});
        assert!(parse_approval(&short_msg).is_ok());
    }

    #[test]
    fn manual_fallback_body_code_operator_20() {
        let mut a = approval();
        a.journey_access_point_number = "0".into();
        let body = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps { lat: 0.0, lon: 0.0 },
            destination_name: "Dest",
            boarding_point_name: "Origin",
            destination: Gps { lat: 0.0, lon: 0.0 },
            manual_boarding_point: Some("ידני"),
            manual_src_gps: Some(Gps { lat: 1.0, lon: 2.0 }),
            route_id: None,
            departure_stop_id: None,
            destination_stop_id: None,
            destination_override: None,
            departure_override: None,
            related_ride_id: "",
            reply_id_override: None,
        });
        assert_eq!(body["codeOperator"], 20);
        assert!(!body["manualBoardingPoint"].as_str().unwrap().is_empty());
    }

    #[test]
    fn parse_approval_direct_and_wrapped() {
        let direct = json!({"replyId":"r1","messageId":"m1","journeyAccessPointNumber":"123015","anotherRequestIsNeeded":false});
        let ap = parse_approval(&direct).unwrap();
        assert_eq!(ap.reply_id, "r1");
        assert_eq!(ap.message_id, "m1");
        assert_eq!(ap.journey_access_point_number, "123015");
        let wrapped = json!({"payload":{"data": direct.clone()}, "meta": {}});
        assert_eq!(parse_approval(&wrapped).unwrap().reply_id, "r1");
    }

    #[test]
    fn destination_override_changes_only_destination_fields() {
        let a = approval();
        let override_stop = BusStop {
            id: json!(14256),
            description: "מסוף קדמה".into(),
            lat: 32.129639,
            lon: 34.860132,
            stop_code: Some(json!(26863)),
        };
        let body = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps {
                lat: 32.18,
                lon: 34.88,
            },
            destination_name: "שכונה ירוקה",
            boarding_point_name: "תחנת מוצא",
            destination: Gps {
                lat: 32.200307,
                lon: 34.891094,
            },
            manual_boarding_point: None,
            manual_src_gps: None,
            route_id: Some(&json!(29095)),
            departure_stop_id: Some(&json!(44420)),
            destination_stop_id: Some(&json!(99999)),
            destination_override: Some(&override_stop),
            departure_override: None,
            related_ride_id: "",
            reply_id_override: None,
        });
        // address/destination/destinationStopId from the override stop.
        assert_eq!(body["address"], base36_encode_str("מסוף קדמה"));
        assert_eq!(
            body["destination"],
            json!({"lon": 34.860132, "lat": 32.129639})
        );
        assert_eq!(body["destinationStopId"], json!(14256));
        // Everything else unchanged.
        assert_eq!(body["boardingPoint"], "2ism5nrmtqvmr9khlw3digoe7ww");
        assert_eq!(body["routeId"], json!(29095));
        assert_eq!(body["departureStopId"], json!(44420));
        assert_eq!(
            body["codeOperator"],
            get_code_operator_number("10106952600300000002015", &base36_encode_str("מסוף קדמה"))
        );
    }

    #[test]
    fn manual_pair_is_both_or_none() {
        let a = approval();
        let only_point = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps { lat: 1.0, lon: 2.0 },
            destination_name: "Dest",
            boarding_point_name: "Origin",
            destination: Gps { lat: 0.0, lon: 0.0 },
            manual_boarding_point: Some("ידני"),
            manual_src_gps: None,
            route_id: None,
            departure_stop_id: None,
            destination_stop_id: None,
            destination_override: None,
            departure_override: None,
            related_ride_id: "",
            reply_id_override: None,
        });
        assert!(only_point.get("manualBoardingPoint").is_none());
        assert!(only_point.get("manualSrcGPS").is_none());
        let only_gps = create_ride_body(CreateRideArgs {
            approval: &a,
            src_gps: Gps { lat: 1.0, lon: 2.0 },
            destination_name: "Dest",
            boarding_point_name: "Origin",
            destination: Gps { lat: 0.0, lon: 0.0 },
            manual_boarding_point: None,
            manual_src_gps: Some(Gps { lat: 1.0, lon: 2.0 }),
            route_id: None,
            departure_stop_id: None,
            destination_stop_id: None,
            destination_override: None,
            departure_override: None,
            related_ride_id: "",
            reply_id_override: None,
        });
        assert!(only_gps.get("manualBoardingPoint").is_none());
        assert!(only_gps.get("manualSrcGPS").is_none());
    }

    #[test]
    fn legacy_profile_string_ids_parse_as_values() {
        // Pre-picker profiles stored ids as JSON strings; they must
        // still deserialize (as Value::String) after the migration.
        let legacy = r#"{"id":"p1","label":"Morning","payload":"10106952600300000002015","boardingPointName":"תחנה","destinationName":"יעד","destinationLat":32.2,"destinationLon":34.89,"routeId":"20166","departureStopId":"dep1","destinationStopId":"42035"}"#;
        let p: BusProfile = serde_json::from_str(legacy).unwrap();
        assert_eq!(p.route_id, Some(json!("20166")));
        assert_eq!(p.departure_stop_id, Some(json!("dep1")));
        assert_eq!(p.destination_stop_id, Some(json!("42035")));
        assert_eq!(p.route_short_name, None);
        // And a picker profile round-trips numeric ids.
        let picker = r#"{"id":"p2","label":"Picker","payload":"10106952600300000002015","boardingPointName":"צומת גלילות/בסיס צבאי","destinationName":"מסוף קדמה","destinationLat":32.129639,"destinationLon":34.860132,"routeId":29095,"departureStopId":44420,"destinationStopId":14256,"routeShortName":"8","lineCatalogNumber":"73008","lineDirection":2,"departureStopName":"צומת גלילות/בסיס צבאי","boardingLat":32.14308,"boardingLon":34.818637}"#;
        let p2: BusProfile = serde_json::from_str(picker).unwrap();
        assert_eq!(p2.route_id, Some(json!(29095)));
        assert_eq!(p2.line_catalog_number, Some(json!("73008")));
        assert_eq!(p2.route_short_name.as_deref(), Some("8"));
        let wire = serde_json::to_value(&p2).unwrap();
        assert_eq!(wire["routeId"], json!(29095));
        assert_eq!(wire["lineCatalogNumber"], json!("73008"));
        assert_eq!(wire["boardingLat"], json!(32.14308));
    }

    #[test]
    fn parse_ticket_shapes() {
        let t1 = parse_ticket(&json!({"data":{"journeyQr":"ABC123","TimeLeftForActiveRide":3600,"date":"2026-12-13T07:00:00"}})).unwrap();
        // Live shape (diag17): milliseconds under the InMs key.
        let tms = parse_ticket(&json!({"TimeLeftForActiveInMs":28800000,"date":"2026-01-01T00:00:00.000Z","journeyQr":"XYZ","newKm":1.5})).unwrap();
        assert_eq!(tms.time_left_for_active_ride, Some(json!(28800000)));
        assert_eq!(t1.journey_qr, "ABC123");
        assert_eq!(t1.time_left_for_active_ride, Some(json!(3600)));
        let t2 = parse_ticket(&json!({"payload":{"data":{"journeyQr":"XYZ"}}}))
            .expect("dispatch-shaped");
        assert_eq!(t2.journey_qr, "XYZ");
        assert!(parse_ticket(&json!({"data":{}})).is_err());
    }

    #[test]
    fn parse_active_ride_live_shape() {
        // fn8701 response shape: data.{activeRide, TimeLeftForActiveInMs, date}
        let v = json!({"data":{"activeRide":{"boardingPoint":"תחנה מרכזית כפ''ס/רציפים","bordingPointLat":"32.17416","bordingPointLon":34.914979,"address":"ת. רכבת תל אביב - סבידור/הורדה","destinationLat":32.082844,"destinationLon":"34.796637","routeShortName":"575","rideType":1,"journeyQr":"ABC123QR"},"TimeLeftForActiveInMs":28000000,"date":"2026-01-01T00:00:00.000Z"}});
        let t = parse_active_ride(&v).unwrap();
        assert_eq!(t.journey_qr, "ABC123QR");
        assert_eq!(t.time_left_for_active_ride, Some(json!(28000000)));
        assert_eq!(t.boarding_point_name, "תחנה מרכזית כפ''ס/רציפים");
        assert_eq!(t.boarding_lat, Some(32.17416));
        assert_eq!(t.destination_name, "ת. רכבת תל אביב - סבידור/הורדה");
        assert_eq!(t.destination_lat, Some(32.082844));
        assert_eq!(t.route_short_name.as_deref(), Some("575"));
        // No journeyQr anywhere -> not recoverable server-side.
        assert!(parse_active_ride(&json!({"data":{"activeRide":{"boardingPoint":"x"}}})).is_none());
        // Ticket-screen shape: QR carried as passengerReference.
        let v2 = json!({"data":{"activeRide":{"boardingPoint":"תחנה מרכזית כפ''ס/רציפים","address":"סבידור","passengerReference":"1234567890123456789012345678901234567890123250","routeShortName":"575"},"TimeLeftForActiveInMs":20000000,"date":"2026-01-01T00:00:00.000Z"}});
        let t2 = parse_active_ride(&v2).unwrap();
        assert_eq!(
            t2.journey_qr,
            "1234567890123456789012345678901234567890123250"
        );
    }
}
