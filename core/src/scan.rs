//! On-bus scan validation and operator derivation (F-004, F-007).
//!
//! The official app's `_checkQr` predicate is
//! `/^\d+$/ && qr.length <= 101 && getOperatorByCode(agency) !== undefined`.
//! The operator lookup hits the server-fetched operator list, so it is
//! deliberately **not** part of [`validate_scan`]: an unknown agency
//! code is a lookup-layer failure, not a scan-shape failure. This
//! module proves only the local, offline shape rules.

use std::fmt;

/// Maximum payload length accepted by the official app (`F-004`).
pub const MAX_SCAN_LEN: usize = 101;

/// A scanned payload that passed the local shape checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanInfo {
    /// The payload exactly as scanned (first decoded value only).
    pub payload: String,
    /// `Number(payload.slice(-3))` — the last three digits as a number,
    /// so `"015"` becomes `15` (F-004).
    pub agency_code: u32,
    /// Payload length in bytes (== digits, because validation passed).
    pub length: usize,
}

/// Why a scan was rejected. Mirrors the official app's single `BAD_QR`
/// stop, split out so callers/tests can tell the rules apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    /// Empty string (fails `/^\d+$/`).
    Empty,
    /// First non-digit character (fails `/^\d+$/`).
    NonDigit { index: usize, ch: char },
    /// Longer than [`MAX_SCAN_LEN`] characters.
    TooLong { length: usize },
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::Empty => write!(f, "empty scan"),
            ScanError::NonDigit { index, ch } => {
                write!(f, "non-digit character {ch:?} at index {index}")
            }
            ScanError::TooLong { length } => {
                write!(f, "scan length {length} exceeds {MAX_SCAN_LEN}")
            }
        }
    }
}

impl std::error::Error for ScanError {}

/// `Number(s.slice(-3))` for digit strings (F-004): the last three
/// characters parsed as a decimal number, so leading zeros collapse
/// (`"015"` → 15, `"000"` → 0). Shorter strings are taken whole, as
/// JS `slice(-3)` does. For a non-digit tail JS would produce `NaN`;
/// this port returns 0 instead, and callers that care should run
/// [`validate_scan`] first (which rejects non-digits).
pub fn extract_agency_code(s: &str) -> u32 {
    if s.is_empty() {
        return 0;
    }
    let tail: String = s
        .chars()
        .rev()
        .take(3)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if !tail.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    tail.parse::<u32>().unwrap_or(0)
}

/// Validate a scanned payload with the official app's local rules
/// (F-004): digits only (`/^\d+$/`), length 1..=101. The known-operator
/// check needs the fetched operator list and stays at the lookup layer.
pub fn validate_scan(s: &str) -> Result<ScanInfo, ScanError> {
    if s.is_empty() {
        return Err(ScanError::Empty);
    }
    for (index, ch) in s.chars().enumerate() {
        if !ch.is_ascii_digit() {
            return Err(ScanError::NonDigit { index, ch });
        }
    }
    let length = s.len();
    if length > MAX_SCAN_LEN {
        return Err(ScanError::TooLong { length });
    }
    Ok(ScanInfo {
        payload: s.to_owned(),
        agency_code: extract_agency_code(s),
        length,
    })
}

/// `getCodeOperator(source, encodedAddress)` (F-007): when the
/// JourneyAccessPoint number is not the manual sentinel `"0"`, the
/// operator string is its last three characters; for the manual
/// fallback it is `"2"` when the encoded address is empty, else `"20"`.
/// (The official thunk wraps this in `Number(...)`;
/// [`get_code_operator_number`] is that numeric form.)
pub fn get_code_operator(source: &str, encoded_address: &str) -> String {
    if source != "0" {
        return source
            .chars()
            .rev()
            .take(3)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
    }
    if encoded_address.is_empty() {
        "2".to_owned()
    } else {
        "20".to_owned()
    }
}

/// Numeric form of [`get_code_operator`], matching the thunk's
/// `Number(getCodeOperator(...))` (F-007). Non-numeric tails become 0.
pub fn get_code_operator_number(source: &str, encoded_address: &str) -> u32 {
    get_code_operator(source, encoded_address)
        .parse::<u32>()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden payloads: F-010 (validator screen) and F-015 (Dan sticker B).
    const SCREEN: &str = "10106952600300000002015";
    const DAN_STICKER_B: &str = "00000107201015";

    #[test]
    fn golden_screen_payload_agency_is_15() {
        let info = validate_scan(SCREEN).expect("golden payload must validate");
        assert_eq!(info.agency_code, 15);
        assert_eq!(info.payload, SCREEN);
        assert_eq!(info.length, 23);
    }

    #[test]
    fn golden_dan_sticker_agency_is_15() {
        let info = validate_scan(DAN_STICKER_B).expect("golden payload must validate");
        assert_eq!(info.agency_code, 15);
        assert_eq!(info.length, 14);
    }

    #[test]
    fn other_f015_payloads_agency_is_15() {
        for payload in ["00000143401015", "10000000000001149001015"] {
            assert_eq!(validate_scan(payload).unwrap().agency_code, 15, "{payload}");
        }
    }

    #[test]
    fn empty_scan_is_rejected() {
        assert_eq!(validate_scan(""), Err(ScanError::Empty));
    }

    #[test]
    fn non_digit_scan_is_rejected() {
        assert_eq!(
            validate_scan("12A015"),
            Err(ScanError::NonDigit { index: 2, ch: 'A' })
        );
    }

    #[test]
    fn overlong_scan_is_rejected() {
        let too_long = "1".repeat(MAX_SCAN_LEN + 1);
        assert_eq!(
            validate_scan(&too_long),
            Err(ScanError::TooLong { length: 102 })
        );
        // Boundary: exactly 101 digits still passes.
        let at_limit = "1".repeat(MAX_SCAN_LEN);
        assert!(validate_scan(&at_limit).is_ok());
    }

    #[test]
    fn unknown_agency_still_validates_locally() {
        // Operator-known-ness is a lookup-layer check (F-004), so a
        // well-shaped scan with an unlisted suffix passes here.
        let info = validate_scan("999").expect("shape is valid");
        assert_eq!(info.agency_code, 999);
    }

    #[test]
    fn extract_agency_code_matches_js_number_slice() {
        assert_eq!(extract_agency_code(SCREEN), 15);
        assert_eq!(extract_agency_code(DAN_STICKER_B), 15);
        assert_eq!(extract_agency_code("015"), 15);
        assert_eq!(extract_agency_code("000"), 0);
        assert_eq!(extract_agency_code("1234"), 234);
        // JS slice(-3) on short strings takes the whole string.
        assert_eq!(extract_agency_code("15"), 15);
        assert_eq!(extract_agency_code("5"), 5);
        assert_eq!(extract_agency_code(""), 0);
    }

    #[test]
    fn code_operator_from_scan_source_is_last_three() {
        assert_eq!(get_code_operator(SCREEN, ""), "015");
        assert_eq!(get_code_operator(SCREEN, "anything"), "015");
        assert_eq!(get_code_operator_number(SCREEN, ""), 15);
    }

    #[test]
    fn code_operator_manual_fallback() {
        // F-007: source "0" + empty encoded address -> 2, else 20.
        assert_eq!(get_code_operator("0", ""), "2");
        assert_eq!(
            get_code_operator("0", "4z54ik8ej714184jorajmk6oo7h9q2opg"),
            "20"
        );
        assert_eq!(get_code_operator_number("0", ""), 2);
        assert_eq!(get_code_operator_number("0", "x"), 20);
    }
}
