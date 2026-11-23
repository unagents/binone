//! API keys. The plaintext exists only in the value returned to the caller of
//! issuance; storage keeps a SHA-256 hash. Neither `Debug` nor `Display`
//! prints the value.

use sha2::{Digest, Sha256};

/// A plaintext API key. Use [`ApiKey::expose`] only where the value must be
/// handed to the client or compared.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Wrap a value presented by a client (e.g. from the Authorization header).
    pub fn from_presented(value: impl Into<String>) -> Self {
        ApiKey(value.into())
    }

    /// Generate a fresh random key (256 bits from the OS RNG via UUID v4).
    pub fn generate() -> Self {
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        ApiKey(format!("bk_{}{}", a.simple(), b.simple()))
    }

    /// The plaintext. Do not log it, and do not put it in tool results.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn hash(&self) -> KeyHash {
        let digest = Sha256::digest(self.0.as_bytes());
        KeyHash(hex::encode(digest))
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl std::fmt::Display for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Hex SHA-256 of a key; this is what the store persists.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct KeyHash(String);

impl KeyHash {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for KeyHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyHash(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_never_show_the_value() {
        let k = ApiKey::generate();
        let shown = format!("{k:?} {k} {:?}", k.hash());
        assert!(!shown.contains(k.expose()));
        assert!(!shown.contains(k.hash().as_str()));
    }

    #[test]
    fn keys_are_unique_and_hash_is_stable() {
        let a = ApiKey::generate();
        let b = ApiKey::generate();
        assert_ne!(a, b);
        assert_eq!(a.hash(), ApiKey::from_presented(a.expose()).hash());
    }
}
