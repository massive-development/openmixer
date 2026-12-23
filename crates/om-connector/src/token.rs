//! The access token: how it is made and how it is checked.

use crate::ConnectorError;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use std::hint::black_box;

const TOKEN_BYTES: usize = 32;

/// 32 random bytes as unpadded base64url (43 characters).
pub fn generate_token() -> Result<String, ConnectorError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| ConnectorError::Random(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Takes the same time wherever the first difference is, so it cannot be guessed byte by byte.
pub(crate) fn matches(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let difference = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    black_box(difference) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_url_safe_and_distinct() {
        let (a, b) = (generate_token().unwrap(), generate_token().unwrap());
        assert_eq!(a.len(), 43);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(a, b);
    }

    #[test]
    fn only_the_exact_token_matches() {
        assert!(matches("secret", "secret"));
        for wrong in ["", "secre", "secrets", "Secret"] {
            assert!(!matches("secret", wrong), "{wrong}");
        }
    }
}
