//! The secrets of sessions and magic links: 32 random bytes, handed out as 43 characters of
//! base64url, stored only as their SHA-256. A copy of the database therefore cannot be used
//! to log in or to open a link. And the one keyed hash of the login, [`hmac256`].

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, KeyInit, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};

/// The first field of what [`hmac256`] hashes. Its one use is
/// `magic_link_tokens.requester`: who asked for a link.
const REQUESTER_LABEL: &[u8] = b"qa-login requester";

/// HMAC-SHA256 under `key` of [`REQUESTER_LABEL`] and `parts`. Every field goes in with its
/// length before it, so no two different inputs hash the same message (`["ab", "c"]` and
/// `["a", "bc"]` differ).
pub fn hmac256(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    for field in std::iter::once(REQUESTER_LABEL).chain(parts.iter().copied()) {
        mac.update(&(field.len() as u64).to_be_bytes());
        mac.update(field);
    }
    mac.finalize().into_bytes().into()
}

/// Characters of a token: 32 bytes in base64url without padding.
pub const TOKEN_LENGTH: usize = 43;

/// A new secret: `value` goes to the browser (cookie or link), `hash` to the database.
pub struct Token {
    pub value: String,
    pub hash: [u8; 32],
}

/// 32 bytes from `rand::thread_rng()`, a CSPRNG seeded by the operating system.
pub fn new_token() -> Token {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    Token {
        value: URL_SAFE_NO_PAD.encode(bytes),
        hash: digest(&bytes),
    }
}

/// The hash to look up for a value from a browser, or `None` for anything that no token of
/// [`new_token`] can be: the wrong length, other characters, or trailing bits a canonical
/// encoding leaves zero (so each token has exactly one spelling). `None` never reaches the
/// database.
pub fn parse_token(value: &str) -> Option<[u8; 32]> {
    if value.len() != TOKEN_LENGTH {
        return None;
    }
    let bytes: [u8; 32] = URL_SAFE_NO_PAD.decode(value).ok()?.try_into().ok()?;
    Some(digest(&bytes))
}

fn digest(bytes: &[u8; 32]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_43_url_safe_characters_and_hashes_to_its_hash() {
        let token = new_token();
        assert_eq!(token.value.len(), TOKEN_LENGTH);
        assert!(token
            .value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'));
        assert_eq!(parse_token(&token.value), Some(token.hash));
        let bytes = URL_SAFE_NO_PAD.decode(&token.value).unwrap();
        assert_eq!(token.hash, <[u8; 32]>::from(Sha256::digest(&bytes)));
        assert_ne!(new_token().value, token.value);
    }

    #[test]
    fn keyed_hashes_are_separated_by_key_and_field_borders_and_start_with_the_label() {
        let key = [1u8; 32];
        let a = hmac256(&key, &[b"ab", b"c"]);
        assert_eq!(a, hmac256(&key, &[b"ab", b"c"]));
        assert_ne!(a, hmac256(&key, &[b"a", b"bc"]));
        assert_ne!(a, hmac256(&key, &[b"abc"]));
        assert_ne!(a, hmac256(&[2u8; 32], &[b"ab", b"c"]));
        // The construction itself: length-prefixed fields, the label first.
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
        for field in [&b"qa-login requester"[..], b"ab", b"c"] {
            mac.update(&(field.len() as u64).to_be_bytes());
            mac.update(field);
        }
        assert_eq!(a, <[u8; 32]>::from(mac.finalize().into_bytes()));
    }

    #[test]
    fn values_no_token_can_have_are_refused() {
        let token = new_token().value;
        let mut non_canonical = token.clone();
        // The last character carries 4 bits of the last byte and 2 bits that must be zero.
        let last = non_canonical.pop().unwrap();
        let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let index = alphabet.find(last).unwrap();
        non_canonical.push(alphabet.as_bytes()[index ^ 1] as char);
        for value in [
            String::new(),
            token[..42].to_string(),
            format!("{token}A"),
            format!("{}+", &token[..42]),
            format!("{}/", &token[..42]),
            format!("{}=", &token[..42]),
            format!("{} ", &token[..42]),
            format!("{}ä", &token[..41]),
            non_canonical,
        ] {
            assert_eq!(parse_token(&value), None, "{value:?}");
        }
    }
}
