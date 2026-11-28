//! The secrets of sessions and magic links: 32 random bytes, handed out as 43 characters of
//! base64url, stored only as their SHA-256. A copy of the database therefore cannot be used
//! to log in or to open a link. And the one keyed hash of the login, [`hmac256`].

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, KeyInit, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};

/// What a keyed hash of the login is for. Each use hashes under its own purpose, so a value of
/// one use is never a value of another, even under the same key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HmacPurpose {
    /// `magic_link_tokens.requester`: who asked for a link.
    Requester,
    /// How many credential ids the decoy of an address has.
    DecoyCount,
    /// How long one of them is.
    DecoyLength,
    /// Their bytes.
    DecoyId,
    /// Whether one of them has the shape of a UUID.
    DecoyShape,
}

impl HmacPurpose {
    fn label(self) -> &'static [u8] {
        match self {
            HmacPurpose::Requester => b"qa-login requester",
            HmacPurpose::DecoyCount => b"qa-login decoy count",
            HmacPurpose::DecoyLength => b"qa-login decoy length",
            HmacPurpose::DecoyId => b"qa-login decoy id",
            HmacPurpose::DecoyShape => b"qa-login decoy shape",
        }
    }
}

/// HMAC-SHA256 under `key` of `purpose` and `parts`. Every field goes in with its length
/// before it, so no two different inputs hash the same message (`["ab", "c"]` and
/// `["a", "bc"]` differ).
pub fn hmac256(key: &[u8; 32], purpose: HmacPurpose, parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    for field in std::iter::once(purpose.label()).chain(parts.iter().copied()) {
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
    fn keyed_hashes_are_separated_by_purpose_key_and_field_borders() {
        let key = [1u8; 32];
        let a = hmac256(&key, HmacPurpose::Requester, &[b"ab", b"c"]);
        assert_eq!(a, hmac256(&key, HmacPurpose::Requester, &[b"ab", b"c"]));
        assert_ne!(a, hmac256(&key, HmacPurpose::Requester, &[b"a", b"bc"]));
        assert_ne!(a, hmac256(&key, HmacPurpose::Requester, &[b"abc"]));
        assert_ne!(a, hmac256(&key, HmacPurpose::DecoyId, &[b"ab", b"c"]));
        assert_ne!(
            a,
            hmac256(&[2u8; 32], HmacPurpose::Requester, &[b"ab", b"c"])
        );
        let purposes = [
            HmacPurpose::Requester,
            HmacPurpose::DecoyCount,
            HmacPurpose::DecoyLength,
            HmacPurpose::DecoyId,
            HmacPurpose::DecoyShape,
        ];
        let hashes: std::collections::HashSet<[u8; 32]> = purposes
            .iter()
            .map(|purpose| hmac256(&key, *purpose, &[b"x"]))
            .collect();
        assert_eq!(hashes.len(), purposes.len());
        // The construction itself: length-prefixed fields, the purpose first.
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
