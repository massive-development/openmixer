//! Base64 as DJ programs store it inside audio tags: line feeds in the middle, usually no padding,
//! sometimes one character too many.

const BITS_PER_CHAR: u32 = 6;

/// Decodes up to the first padding or NUL byte; `None` when another character is not base64.
pub fn decode_base64(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 3);
    let (mut bits, mut held) = (0u32, 0u32);
    let body = text.iter().take_while(|b| !matches!(b, b'=' | 0));
    for byte in body.filter(|b| !b.is_ascii_whitespace()) {
        bits = (bits << BITS_PER_CHAR) | sextet(*byte)?;
        held += BITS_PER_CHAR;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    // A lone last character is completed as if an `A` (zero bits) followed it.
    if held == BITS_PER_CHAR {
        out.push((bits << 2) as u8);
    }
    Some(out)
}

fn sextet(byte: u8) -> Option<u32> {
    let value = match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    };
    Some(u32::from(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_with_and_without_padding_and_across_lines() {
        for text in ["TWl4ZXI=", "TWl4ZXI", "TWl4\nZXI", "TWl4ZXI\0\0junk!"] {
            assert_eq!(decode_base64(text.as_bytes()).unwrap(), b"Mixer", "{text}");
        }
        assert_eq!(decode_base64(b"").unwrap(), b"");
        assert_eq!(decode_base64(b"TW*4"), None);
    }

    #[test]
    fn a_surplus_character_is_completed_with_zero_bits() {
        assert_eq!(decode_base64(b"TWl4Q").unwrap(), b"Mix\x40");
    }
}
