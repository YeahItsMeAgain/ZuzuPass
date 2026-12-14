//! Official bus-route picker endpoints (F-004/F-005/F-006/F-007).
//!
//! Pure param builders + parsers for the PublicTransportOperator,
//! routes/bus/suggest, routes/bus/search, routes/bus/stops and
//! routes/bus/stops/validated wire shapes proven live 2026-12-13
//! (diag4 entries 12, 16, 20, 21). Id-like fields stay raw
//! `serde_json::Value` because the server mixes numbers and strings
//! (`routeId: 29095`, `lineCatalogNumber: "73008"`, stop `lat` as a
//! string); the shell forwards them verbatim. The stops endpoint's
//! `shapes` polylines (~96 KB) are parsed and dropped here — they
//! never reach the frontend.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::base36_encode_str;
use crate::journey::Gps;

/// One stop as returned inside route objects / validated pairs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusStop {
    pub id: Value,
    #[serde(default)]
    pub description: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_code: Option<Value>,
}

/// One bus route (suggest/search list entry, or a stops-endpoint
/// route with its ordered stops). `shapes` are never represented.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusRoute {
    pub route_id: Value,
    #[serde(default)]
    pub route_short_name: String,
    pub line_catalog_number: Value,
    pub line_direction: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agency_id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub departure_station: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_station: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearest_stop: Option<BusStop>,
    #[serde(default)]
    pub stops: Vec<BusStop>,
}

/// `GET PublicTransportOperator` entry (bare array of these).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Operator {
    pub code: Value,
    #[serde(default)]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One entry of `POST routes/bus/stops/validated` (201 bare array).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidatedPair {
    pub departure_station: BusStop,
    pub destination_station: BusStop,
    pub route: BusRoute,
}

/// String form of a raw wire value for query-string use (axios
/// stringifies query values): strings verbatim, numbers via
/// `to_string()`, anything else empty.
pub fn value_to_query_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn gps_pairs(gps: Gps) -> Vec<(String, String)> {
    vec![
        ("srcGPS[lat]".into(), gps.lat.to_string()),
        ("srcGPS[lon]".into(), gps.lon.to_string()),
    ]
}

/// `routes/bus/suggest` params, probe order: srcGPS, agencyId,
/// languageCode (official mount path, fn23560).
pub fn suggest_params(agency_id: u32, language: &str, gps: Gps) -> Vec<(String, String)> {
    let mut pairs = gps_pairs(gps);
    pairs.push(("agencyId".into(), agency_id.to_string()));
    pairs.push(("languageCode".into(), language.to_owned()));
    pairs
}

/// `routes/bus/search` params, probe order: search, agencyId,
/// languageCode, srcGPS. The wire search text is
/// base36(utf8(text)) (thunk fn15234).
pub fn search_params(
    text: &str,
    agency_id: u32,
    language: &str,
    gps: Gps,
) -> Vec<(String, String)> {
    let mut pairs = vec![
        ("search".into(), base36_encode_str(text)),
        ("agencyId".into(), agency_id.to_string()),
        ("languageCode".into(), language.to_owned()),
    ];
    pairs.extend(gps_pairs(gps));
    pairs
}

/// `routes/bus/stops` params, probe order: routeShortName,
/// lineCatalogNumber, srcGPS, languageCode.
pub fn stops_params(
    route_short_name: &str,
    line_catalog_number: &Value,
    gps: Gps,
    language: &str,
) -> Vec<(String, String)> {
    let mut pairs = vec![
        ("routeShortName".into(), route_short_name.to_owned()),
        (
            "lineCatalogNumber".into(),
            value_to_query_string(line_catalog_number),
        ),
    ];
    pairs.extend(gps_pairs(gps));
    pairs.push(("languageCode".into(), language.to_owned()));
    pairs
}

/// `routes/bus/stops/validated` body: `{routes:[{routeId,
/// stopIds:[dep,dest]}], languageCode, agencyId}` with raw values.
pub fn validated_body(pairs: &[(Value, Value, Value)], language: &str, agency_id: u32) -> Value {
    json!({
        "routes": pairs
            .iter()
            .map(|(route_id, dep, dest)| json!({
                "routeId": route_id,
                "stopIds": [dep, dest],
            }))
            .collect::<Vec<_>>(),
        "languageCode": language,
        "agencyId": agency_id,
    })
}

fn coord(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn opt_string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|s| s.to_owned())
}

fn parse_stop(v: &Value) -> Option<BusStop> {
    let obj = v.as_object()?;
    let id = obj.get("id").filter(|x| !x.is_null())?.clone();
    Some(BusStop {
        id,
        description: obj
            .get("description")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_owned(),
        lat: obj.get("lat").map(coord).unwrap_or(0.0),
        lon: obj.get("lon").map(coord).unwrap_or(0.0),
        stop_code: obj.get("stopCode").filter(|x| !x.is_null()).cloned(),
    })
}

fn parse_route(v: &Value) -> Option<BusRoute> {
    let obj = v.as_object()?;
    Some(BusRoute {
        route_id: obj
            .get("routeId")
            .filter(|x| !x.is_null())
            .cloned()
            .unwrap_or(Value::Null),
        route_short_name: obj
            .get("routeShortName")
            .map(value_to_query_string)
            .unwrap_or_default(),
        line_catalog_number: obj
            .get("lineCatalogNumber")
            .filter(|x| !x.is_null())
            .cloned()
            .unwrap_or(Value::Null),
        line_direction: obj
            .get("lineDirection")
            .filter(|x| !x.is_null())
            .cloned()
            .unwrap_or(Value::Null),
        agency_id: obj.get("agencyId").filter(|x| !x.is_null()).cloned(),
        departure_station: opt_string(v, "departureStation"),
        destination_station: opt_string(v, "destinationStation"),
        nearest_stop: obj.get("nearestStop").and_then(parse_stop),
        stops: obj
            .get("stops")
            .and_then(|s| s.as_array())
            .map(|a| a.iter().filter_map(parse_stop).collect())
            .unwrap_or_default(),
    })
}

/// Unwrap a bare array or a `{"data": [...]}` wrapper.
fn top_array(v: &Value) -> Option<Vec<Value>> {
    if let Some(a) = v.as_array() {
        return Some(a.clone());
    }
    v.get("data").and_then(|d| d.as_array()).cloned()
}

/// Parse `GET PublicTransportOperator` (bare array).
pub fn parse_operators(v: &Value) -> Result<Vec<Operator>, String> {
    let arr = top_array(v).ok_or_else(|| format!("operators response is not an array: {v}"))?;
    Ok(arr
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            Some(Operator {
                code: obj.get("code").filter(|x| !x.is_null())?.clone(),
                display_name: obj
                    .get("displayName")
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_owned(),
                name: opt_string(item, "name"),
            })
        })
        .collect())
}

/// Parse suggest (bare array) and search
/// (`{searchBusRoutes, nearBusRoutes}` envelope, possibly
/// data-wrapped) route lists. Envelope entries are concatenated
/// (`searchBusRoutes` first, then `nearBusRoutes`).
pub fn parse_route_list(v: &Value) -> Result<Vec<BusRoute>, String> {
    if let Some(arr) = top_array(v) {
        return Ok(arr.iter().filter_map(parse_route).collect());
    }
    let mut out = Vec::new();
    for key in ["searchBusRoutes", "nearBusRoutes"] {
        if let Some(arr) = v.get(key).and_then(|x| x.as_array()).or_else(|| {
            v.get("data")
                .and_then(|d| d.get(key))
                .and_then(|x| x.as_array())
        }) {
            out.extend(arr.iter().filter_map(parse_route));
        }
    }
    if out.is_empty() && v.get("searchBusRoutes").is_none() && v.get("nearBusRoutes").is_none() {
        // Tolerate a data-wrapped envelope handled above; anything
        // else with no routes and no envelope keys is an error only
        // when it also has no array shape at all.
        if v.get("data").is_none() {
            return Err(format!("route list response has unexpected shape: {v}"));
        }
    }
    Ok(out)
}

/// Parse `GET routes/bus/stops` (bare array or data-wrapped).
/// `shapes` polylines are dropped: they are ~96 KB and unneeded.
pub fn parse_route_stops(v: &Value) -> Result<Vec<BusRoute>, String> {
    let arr = top_array(v).ok_or_else(|| format!("route stops response is not an array: {v}"))?;
    Ok(arr.iter().filter_map(parse_route).collect())
}

/// Parse `POST routes/bus/stops/validated` (201 bare array of
/// `{departureStation, destinationStation, route}`).
pub fn parse_validated(v: &Value) -> Result<Vec<ValidatedPair>, String> {
    let arr = top_array(v).ok_or_else(|| format!("validated response is not an array: {v}"))?;
    let mut out = Vec::new();
    for item in &arr {
        let (Some(dep), Some(dest), Some(route)) = (
            item.get("departureStation").and_then(parse_stop),
            item.get("destinationStation").and_then(parse_stop),
            item.get("route").and_then(parse_route),
        ) else {
            continue;
        };
        out.push(ValidatedPair {
            departure_station: dep,
            destination_station: dest,
            route,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base36_encode_str;

    const OPERATORS: &str = r#"[{"code":15,"displayName":"אגד","name":"אגד","type":""},{"code":3,"displayName":"דן","name":"דן","type":""}]"#;

    // Live-shaped suggest entry (diag4 entry 16): numeric routeId /
    // stop ids, string lat/lon, string lineCatalogNumber.
    const ROUTE_JSON: &str = r##"{
        "agencyId":15,
        "departureCity":"רמת השרון",
        "departureStation":"סינמה סיטי",
        "destinationCity":"רמת השרון",
        "destinationStation":"מסוף קדמה",
        "isCityBus":true,
        "lineAlternative":"#",
        "lineCatalogNumber":"73008",
        "lineDirection":2,
        "nearestStop":{"description":"צומת גלילות/בסיס צבאי","id":44420,"lat":"32.14308","lon":"34.818637","stopCode":20650},
        "nearestStopDistance":0.13973312320400985,
        "numOfTrips":134,
        "rideType":1,
        "routeId":29095,
        "routeShortName":"8",
        "shapeId":128131,
        "stops":[
            {"description":"סינמה סיטי","id":14594,"lat":"32.146239","lon":"34.808045","stopCode":28626},
            {"description":"צומת גלילות/בסיס צבאי","id":44420,"lat":"32.14308","lon":"34.818637","stopCode":20650},
            {"description":"מסוף קדמה","id":14256,"lat":"32.129639","lon":"34.860132","stopCode":26863}
        ]
    }"##;

    fn gps() -> Gps {
        Gps {
            lat: 32.1436,
            lon: 34.82,
        }
    }

    #[test]
    fn parse_operators_live_shape() {
        let v: Value = serde_json::from_str(OPERATORS).unwrap();
        let ops = parse_operators(&v).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].code, json!(15));
        assert_eq!(ops[0].display_name, "אגד");
        assert_eq!(ops[0].name.as_deref(), Some("אגד"));
        assert_eq!(ops[1].code, json!(3));
    }

    #[test]
    fn parse_suggest_bare_array_raw_types() {
        let v: Value = serde_json::from_str(&format!("[{ROUTE_JSON}]")).unwrap();
        let routes = parse_route_list(&v).unwrap();
        assert_eq!(routes.len(), 1);
        let r = &routes[0];
        // Raw ids preserved with live wire types.
        assert_eq!(r.route_id, json!(29095));
        assert_eq!(r.line_catalog_number, json!("73008"));
        assert_eq!(r.line_direction, json!(2));
        assert_eq!(r.agency_id, Some(json!(15)));
        assert_eq!(r.route_short_name, "8");
        assert_eq!(r.departure_station.as_deref(), Some("סינמה סיטי"));
        assert_eq!(r.destination_station.as_deref(), Some("מסוף קדמה"));
        // String coords parsed to f64.
        let near = r.nearest_stop.as_ref().unwrap();
        assert_eq!(near.id, json!(44420));
        assert_eq!(near.stop_code, Some(json!(20650)));
        assert!((near.lat - 32.14308).abs() < 1e-9);
        assert!((near.lon - 34.818637).abs() < 1e-9);
        assert_eq!(r.stops.len(), 3);
        assert_eq!(r.stops[2].id, json!(14256));
        // Serialized DTO keeps raw numeric/string id types.
        let wire = serde_json::to_value(r).unwrap();
        assert_eq!(wire["routeId"], json!(29095));
        assert_eq!(wire["lineCatalogNumber"], json!("73008"));
        assert_eq!(wire["nearestStop"]["lat"], json!(32.14308));
        assert!(wire.get("shapes").is_none());
    }

    #[test]
    fn parse_route_list_search_envelope() {
        let bare: Value = serde_json::from_str(ROUTE_JSON).unwrap();
        let v = json!({"searchBusRoutes":[bare.clone()], "nearBusRoutes":[bare]});
        let routes = parse_route_list(&v).unwrap();
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].route_id, json!(29095));
        // Empty envelope (non-matching search 200) is an empty list.
        let empty = json!({"searchBusRoutes":[],"nearBusRoutes":[]});
        assert!(parse_route_list(&empty).unwrap().is_empty());
        // Data-wrapped bare array also parses.
        let wrapped = json!({"data":[serde_json::from_str::<Value>(ROUTE_JSON).unwrap()]});
        assert_eq!(parse_route_list(&wrapped).unwrap().len(), 1);
    }

    #[test]
    fn parse_route_stops_drops_shapes() {
        let mut route: Value = serde_json::from_str(ROUTE_JSON).unwrap();
        route["shapes"] =
            json!([{"shapePtLat":"32.146472","shapePtLon":"34.806902","shapePtSequence":1}]);
        let v = json!([route]);
        let routes = parse_route_stops(&v).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].stops.len(), 3);
        let wire = serde_json::to_string(&routes[0]).unwrap();
        assert!(!wire.contains("shapes"), "shapes dropped: {wire}");
        assert!(!wire.contains("shapePtLat"));
        // Data-wrapped variant parses too.
        let wrapped = json!({"data": v});
        assert_eq!(parse_route_stops(&wrapped).unwrap().len(), 1);
    }

    #[test]
    fn parse_validated_live_shape() {
        let v: Value = serde_json::from_str(
            r#"[{"departureStation":{"description":"סינמה סיטי","id":14594,"lat":"32.146239","lon":"34.808045","stopCode":28626},"destinationStation":{"description":"מסוף קדמה","id":14256,"lat":"32.129639","lon":"34.860132","stopCode":26863},"route":{"agencyId":15,"departureStation":"סינמה סיטי","destinationStation":"מסוף קדמה","lineCatalogNumber":"73008","lineDirection":2,"routeId":29095,"routeShortName":"8","stops":[]}}]"#,
        )
        .unwrap();
        let pairs = parse_validated(&v).unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].departure_station.id, json!(14594));
        assert_eq!(pairs[0].destination_station.description, "מסוף קדמה");
        assert_eq!(pairs[0].route.route_id, json!(29095));
        assert_eq!(pairs[0].route.line_catalog_number, json!("73008"));
    }

    #[test]
    fn coord_accepts_number_or_string() {
        let v = json!([{
            "routeId": 1, "routeShortName": "575",
            "lineCatalogNumber": "12345", "lineDirection": 1,
            "stops": [{"description":"x","id":7,"lat":32.1,"lon":"34.2"}]
        }]);
        let routes = parse_route_stops(&v).unwrap();
        assert!((routes[0].stops[0].lat - 32.1).abs() < 1e-9);
        assert!((routes[0].stops[0].lon - 34.2).abs() < 1e-9);
    }

    #[test]
    fn suggest_params_probe_order() {
        let p = suggest_params(15, "he", gps());
        assert_eq!(
            p,
            vec![
                ("srcGPS[lat]".to_string(), "32.1436".to_string()),
                ("srcGPS[lon]".to_string(), "34.82".to_string()),
                ("agencyId".to_string(), "15".to_string()),
                ("languageCode".to_string(), "he".to_string()),
            ]
        );
    }

    #[test]
    fn search_params_base36_and_order() {
        let p = search_params("575", 15, "he", gps());
        let keys: Vec<&str> = p.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "search",
                "agencyId",
                "languageCode",
                "srcGPS[lat]",
                "srcGPS[lon]"
            ]
        );
        // base36("575") via the existing encoder: multi-char, base36 charset.
        let wire = &p[0].1;
        assert_eq!(wire, &base36_encode_str("575"));
        assert!(wire.len() > 3, "base36 expands 3 ascii bytes: {wire}");
        assert!(
            wire.bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
            "base36 charset: {wire}"
        );
        assert_eq!(p[1].1, "15");
        assert_eq!(p[2].1, "he");
    }

    #[test]
    fn stops_params_probe_order_and_catalog_stringification() {
        let p = stops_params("8", &json!("73008"), gps(), "he");
        assert_eq!(
            p,
            vec![
                ("routeShortName".to_string(), "8".to_string()),
                ("lineCatalogNumber".to_string(), "73008".to_string()),
                ("srcGPS[lat]".to_string(), "32.1436".to_string()),
                ("srcGPS[lon]".to_string(), "34.82".to_string()),
                ("languageCode".to_string(), "he".to_string()),
            ]
        );
        // Numeric catalog stringifies the same way axios would.
        let p2 = stops_params("8", &json!(73008), gps(), "he");
        assert_eq!(p2[1].1, "73008");
    }

    #[test]
    fn validated_body_raw_values() {
        let body = validated_body(&[(json!(29095), json!(44420), json!(14256))], "he", 15);
        assert_eq!(body["languageCode"], "he");
        assert_eq!(body["agencyId"], 15);
        assert_eq!(body["routes"][0]["routeId"], json!(29095));
        assert_eq!(body["routes"][0]["stopIds"], json!([44420, 14256]));
        // serde_json without preserve_order sorts object keys; the
        // route entry itself keeps routeId before stopIds values.
        assert_eq!(body["routes"][0]["stopIds"], json!([44420, 14256]));
        assert!(body["routes"][0]["routeId"].is_number());
    }
}
