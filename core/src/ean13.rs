//! EAN-13 check digit (docs/07 validation reference).
//!
//! Digits at even 0-based indexes are weighted 1, the rest 3; the
//! check digit is `(10 - (sum mod 10)) mod 10` over the first 12 digits.

/// Check digit for a 12-digit EAN-13 prefix. `None` unless the input
/// is exactly 12 ASCII digits.
pub fn ean13_check_digit(first12: &str) -> Option<u8> {
    let bytes = first12.as_bytes();
    if bytes.len() != 12 || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sum: u32 = bytes
        .iter()
        .enumerate()
        .map(|(i, &b)| u32::from(b - b'0') * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    Some(((10 - (sum % 10)) % 10) as u8)
}

/// True when `code` is 13 digits whose last digit is the EAN-13 check
/// digit of the first 12.
pub fn valid_ean13(code: &str) -> bool {
    let bytes = code.as_bytes();
    if bytes.len() != 13 || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match ean13_check_digit(&code[..12]) {
        Some(check) => bytes[12] - b'0' == check,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // docs/07 generated-QR samples: 5901234123457 valid, ...458 invalid.
    #[test]
    fn golden_check_digit() {
        assert_eq!(ean13_check_digit("590123412345"), Some(7));
    }

    #[test]
    fn golden_codes_validate() {
        assert!(valid_ean13("5901234123457"));
        assert!(!valid_ean13("5901234123458"));
    }

    #[test]
    fn malformed_inputs_are_rejected() {
        assert_eq!(ean13_check_digit("59012341234"), None); // 11 digits
        assert_eq!(ean13_check_digit("5901234123456"), None); // 13 digits
        assert_eq!(ean13_check_digit("59012341234A"), None);
        assert_eq!(ean13_check_digit(""), None);
        assert!(!valid_ean13("590123412345")); // 12 digits
        assert!(!valid_ean13("59012341234570")); // 14 digits
        assert!(!valid_ean13("590123412345A"));
        assert!(!valid_ean13(""));
    }
}
