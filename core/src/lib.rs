//! Headless core for ZuzuPass: the on-bus scan rules (F-004),
//! `codeOperator` derivation (F-007), base36 encoding of stop names
//! (F-007) and the EAN-13 check digit. Intentionally free of
//! Tauri/Android/network deps so every rule is host-testable with
//! golden vectors, exactly like PocketLibrary's and KF32FPV's `core/`.
//!
//! Provenance (research notebook findings referenced below):
//! - F-004 `research/findings/F-004.md` — scan predicate + agency code
//! - F-007 `research/findings/F-007.md` — base36 + `getCodeOperator`
//! - F-010 `research/findings/F-010.md` — validator-screen golden payload
//! - F-015 `research/findings/F-015.md` — sticker golden payloads

pub mod base36;
pub mod ean13;
pub mod journey;
pub mod routes;
pub mod scan;

pub use base36::{
    BASE36_ALPHABET, base36_decode, base36_decode_str, base36_encode, base36_encode_str,
};
pub use ean13::{ean13_check_digit, valid_ean13};
pub use journey::{
    ActiveRideTicket, BusProfile, CreateRideArgs, Gps, JourneyApproval, Ticket, create_ride_body,
    journey_access_point_body, parse_active_ride, parse_approval, parse_ticket,
};
pub use routes::{
    BusRoute, BusStop, Operator, ValidatedPair, parse_operators, parse_route_list,
    parse_route_stops, parse_validated, search_params, stops_params, suggest_params,
    validated_body, value_to_query_string,
};
pub use scan::{
    MAX_SCAN_LEN, ScanError, ScanInfo, extract_agency_code, get_code_operator,
    get_code_operator_number, validate_scan,
};
