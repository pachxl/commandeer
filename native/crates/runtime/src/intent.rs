//! Typed, bounded activation intents.
//!
//! External deep links and second-launch arguments are untrusted activation
//! requests. They can only produce one of these intents. Registered command
//! hotkeys are a separate, internal trust path and have no wire representation
//! in this module.

use std::fmt;

/// Maximum byte length accepted for an external `commandeer:` URL.
pub const MAX_DEEP_LINK_BYTES: usize = 2048;
/// Maximum byte length accepted for a command ID after percent-decoding.
/// Matches the native preference store's command-id bound.
pub const MAX_COMMAND_ID_BYTES: usize = 1024;

/// A bounded request from outside the resident process.
///
/// `NavigateCommand` is navigation-only: it asks the palette to open a
/// one-row step for the command. It never runs the command directly, and a
/// leaf action still requires explicit activation by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationIntent {
    /// A normal second launch toggles palette visibility.
    TogglePalette,
    /// `commandeer://open`, a bare URI, or an unknown route.
    OpenPalette,
    /// `commandeer://command/<id>` or legacy `commandeer://run/<id>`.
    NavigateCommand { command_id: String },
    /// `commandeer://screenshot`.
    StartScreenshot,
}

impl ActivationIntent {
    /// Build and validate a navigation intent.
    pub fn navigate(command_id: impl Into<String>) -> Result<Self, IntentError> {
        let command_id = command_id.into();
        let intent = Self::NavigateCommand { command_id };
        intent.validate()?;
        Ok(intent)
    }

    /// Validate that this intent obeys the bounded external-input policy.
    ///
    /// The enum's fields are public for convenient matching in the UI, so
    /// every external boundary calls this before forwarding or decoding.
    pub fn validate(&self) -> Result<(), IntentError> {
        match self {
            Self::NavigateCommand { command_id } => {
                if command_id.is_empty() {
                    return Err(IntentError::EmptyCommandId);
                }
                if command_id.len() > MAX_COMMAND_ID_BYTES {
                    return Err(IntentError::CommandIdTooLong {
                        len: command_id.len(),
                        max: MAX_COMMAND_ID_BYTES,
                    });
                }
                Ok(())
            }
            Self::TogglePalette | Self::OpenPalette | Self::StartScreenshot => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentError {
    EmptyCommandId,
    CommandIdTooLong { len: usize, max: usize },
}

impl fmt::Display for IntentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCommandId => write!(formatter, "a command deep link needs a non-empty id"),
            Self::CommandIdTooLong { len, max } => write!(
                formatter,
                "command id is {len} bytes, exceeding the {max}-byte limit"
            ),
        }
    }
}

impl std::error::Error for IntentError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_requires_a_bounded_non_empty_id() {
        assert_eq!(
            ActivationIntent::navigate(""),
            Err(IntentError::EmptyCommandId)
        );
        assert_eq!(
            ActivationIntent::navigate("a".repeat(MAX_COMMAND_ID_BYTES)),
            Ok(ActivationIntent::NavigateCommand {
                command_id: "a".repeat(MAX_COMMAND_ID_BYTES)
            })
        );
        assert_eq!(
            ActivationIntent::navigate("a".repeat(MAX_COMMAND_ID_BYTES + 1)),
            Err(IntentError::CommandIdTooLong {
                len: MAX_COMMAND_ID_BYTES + 1,
                max: MAX_COMMAND_ID_BYTES,
            })
        );
        assert!(ActivationIntent::TogglePalette.validate().is_ok());
    }
}
