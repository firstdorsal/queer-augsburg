//! The ids of the login's rows that a browser sends back, checked once where a request names
//! them: what does not have the shape `generate_id` gives them cannot be one, and never
//! reaches the database (Postgres text cannot hold a U+0000, which would fail the query).

use std::fmt;

/// The id of a passkey (`webauthn_credentials._id`, `generate_id(16)`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PasskeyId(String);

/// The id of a ceremony (`webauthn_ceremonies._id`, `generate_id(32)`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CeremonyId(String);

pub const PASSKEY_ID_LENGTH: usize = 16;
pub const CEREMONY_ID_LENGTH: usize = 32;

/// `generate_id`'s alphabet, `length` characters.
fn has_shape(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

impl PasskeyId {
    /// `None` for anything `generate_id(16)` cannot have made.
    pub fn parse(text: &str) -> Option<Self> {
        has_shape(text, PASSKEY_ID_LENGTH).then(|| Self(text.to_string()))
    }

    /// A fresh id for a new passkey.
    pub fn generate() -> Self {
        Self(crate::utils::generate_id(PASSKEY_ID_LENGTH))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl CeremonyId {
    /// `None` for anything `generate_id(32)` cannot have made.
    pub fn parse(text: &str) -> Option<Self> {
        has_shape(text, CEREMONY_ID_LENGTH).then(|| Self(text.to_string()))
    }

    /// A fresh id for a new ceremony.
    pub fn generate() -> Self {
        Self(crate::utils::generate_id(CEREMONY_ID_LENGTH))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PasskeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for CeremonyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_parse_and_nothing_else_does() {
        for _ in 0..100 {
            let passkey = PasskeyId::generate();
            assert_eq!(PasskeyId::parse(passkey.as_str()), Some(passkey.clone()));
            assert_eq!(CeremonyId::parse(passkey.as_str()), None);
            let ceremony = CeremonyId::generate();
            assert_eq!(CeremonyId::parse(ceremony.as_str()), Some(ceremony.clone()));
            assert_eq!(PasskeyId::parse(ceremony.as_str()), None);
        }
        let valid = "aZ09-_aZ09-_aZ09";
        assert!(PasskeyId::parse(valid).is_some());
        for bad in [
            "",
            "x",
            "aZ09-_aZ09-_aZ0",
            "aZ09-_aZ09-_aZ09a",
            "aZ09-_aZ09-_aZ0\0",
            "aZ09-_aZ09-_aZ0 ",
            "aZ09-_aZ09-_aZ0ä",
            "aZ09-_aZ09-_aZ0+",
            "aZ09-_aZ09-_aZ0/",
        ] {
            assert_eq!(PasskeyId::parse(bad), None, "{bad:?}");
        }
        assert!(CeremonyId::parse(&format!("{valid}{valid}")).is_some());
        assert!(CeremonyId::parse(&format!("{valid}{}\0", &valid[..15])).is_none());
    }
}
