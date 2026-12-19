//! Secret wrapper that never exposes its contents through formatting.

use std::fmt;

/// A credential, token or account identifier.
///
/// `Debug` and `Display` are redacted so accidental logging cannot leak it.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Explicit access for the HTTP/header boundary only.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretString(<redacted>)")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("<redacted>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_never_exposes_the_secret() {
        let secret = SecretString::new("synthetic-token-value");
        assert!(!format!("{secret:?}").contains("synthetic-token-value"));
        assert!(!format!("{secret}").contains("synthetic-token-value"));
        assert_eq!(secret.expose(), "synthetic-token-value");
    }
}
