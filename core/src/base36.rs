//! Base36 encoding of stop names (F-007).
//!
//! The official app encodes `address`, `boardingPoint` and
//! `manualBoardingPoint` with the npm `base-x` factory over the
//! `BASE36` alphabet applied to the UTF-8 bytes of the input — it is
//! **not** base64. This is that algorithm: leading zero bytes become
//! leading `'0'` characters, the rest is a base-256 → base-36 digit
//! conversion. Decode is the exact inverse and rejects any character
//! outside the alphabet.

/// The `BASE36` alphabet (F-007).
pub const BASE36_ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn digit_value(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some(u32::from(byte - b'0')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 10),
        _ => None,
    }
}

/// Encode raw bytes with the base-x algorithm over [`BASE36_ALPHABET`].
pub fn base36_encode(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let leading_zeros = data.iter().take_while(|&&b| b == 0).count();

    // Base-256 -> base-36, little-endian digits (base-x `encode`).
    let mut digits: Vec<u32> = vec![0];
    for &byte in data {
        let mut carry = u32::from(byte);
        for digit in &mut digits {
            carry += *digit << 8;
            *digit = carry % 36;
            carry /= 36;
        }
        while carry > 0 {
            digits.push(carry % 36);
            carry /= 36;
        }
    }

    let converted: String = digits
        .iter()
        .rev()
        .map(|&d| BASE36_ALPHABET[d as usize] as char)
        .collect();
    let body = converted.trim_start_matches('0');
    let mut out = "0".repeat(leading_zeros);
    out.push_str(body);
    out
}

/// Encode a string's UTF-8 bytes (the `Buffer.from(text, "utf8")` step).
pub fn base36_encode_str(text: &str) -> String {
    base36_encode(text.as_bytes())
}

/// Decode a base36 string back to raw bytes. Returns `None` on any
/// character outside [`BASE36_ALPHABET`] (including uppercase).
pub fn base36_decode(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() {
        return Some(Vec::new());
    }
    let mut values = Vec::with_capacity(s.len());
    for byte in s.bytes() {
        values.push(digit_value(byte)?);
    }
    let leading_zeros = values.iter().take_while(|&&v| v == 0).count();

    // Base-36 -> base-256, little-endian bytes.
    let mut bytes: Vec<u32> = vec![0];
    for value in values {
        let mut carry = value;
        for byte in &mut bytes {
            carry += *byte * 36;
            *byte = carry % 256;
            carry /= 256;
        }
        while carry > 0 {
            bytes.push(carry % 256);
            carry /= 256;
        }
    }

    let body: Vec<u8> = bytes
        .iter()
        .rev()
        .skip_while(|&&b| b == 0)
        .map(|&b| b as u8)
        .collect();
    let mut out = vec![0u8; leading_zeros];
    out.extend_from_slice(&body);
    Some(out)
}

/// Decode a base36 string that must hold UTF-8 text. `None` on
/// out-of-alphabet input or invalid UTF-8 in the decoded bytes.
pub fn base36_decode_str(s: &str) -> Option<String> {
    String::from_utf8(base36_decode(s)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // F-007 / docs/07 golden vector: base-x over the UTF-8 bytes.
    const GOLDEN_TEXT: &str = "שכונה ירוקה";
    const GOLDEN_ENCODED: &str = "4z54ik8ej714184jorajmk6oo7h9q2opg";

    #[test]
    fn golden_vector_encodes() {
        assert_eq!(base36_encode_str(GOLDEN_TEXT), GOLDEN_ENCODED);
        assert_eq!(base36_encode(GOLDEN_TEXT.as_bytes()), GOLDEN_ENCODED);
    }

    #[test]
    fn golden_vector_decodes() {
        assert_eq!(
            base36_decode(GOLDEN_ENCODED).unwrap(),
            GOLDEN_TEXT.as_bytes()
        );
        assert_eq!(base36_decode_str(GOLDEN_ENCODED).unwrap(), GOLDEN_TEXT);
    }

    #[test]
    fn empty_round_trips() {
        assert_eq!(base36_encode(b""), "");
        assert_eq!(base36_decode(""), Some(Vec::new()));
        assert_eq!(base36_encode_str(""), "");
        assert_eq!(base36_decode_str(""), Some(String::new()));
    }

    #[test]
    fn nul_bytes_round_trip() {
        // Leading zero bytes survive as leading '0' chars (base-x rule).
        for data in [&[0u8][..], &[0, 0][..], &[0, 0, 1][..], &[0, 255, 0, 1][..]] {
            assert_eq!(base36_decode(&base36_encode(data)).unwrap(), data);
        }
        assert_eq!(base36_encode(&[0]), "0");
        assert_eq!(base36_encode(&[0, 0]), "00");
        assert_eq!(base36_decode("0"), Some(vec![0]));
        assert_eq!(base36_decode("00"), Some(vec![0, 0]));
    }

    #[test]
    fn all_byte_values_round_trip() {
        let all: Vec<u8> = (0u16..=255).map(|v| v as u8).collect();
        assert_eq!(base36_decode(&base36_encode(&all)).unwrap(), all);
        // And with leading zeros in front.
        let mut padded = vec![0u8, 0, 0];
        padded.extend_from_slice(&all);
        assert_eq!(base36_decode(&base36_encode(&padded)).unwrap(), padded);
    }

    #[test]
    fn text_round_trips() {
        for text in ["a", "hello", "תחנה מרכזית", "ZUZU 123!", "  spaces  "] {
            assert_eq!(base36_decode_str(&base36_encode_str(text)).unwrap(), text);
        }
    }

    #[test]
    fn out_of_alphabet_decode_is_none() {
        assert_eq!(base36_decode("ABC"), None); // uppercase not in alphabet
        assert_eq!(base36_decode("4z54!"), None);
        assert_eq!(base36_decode("-1"), None);
        assert_eq!(base36_decode("café"), None);
    }
}
