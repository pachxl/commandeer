//! Bounded local wire format for forwarded activation intents.
//!
//! Wire messages carry only [`ActivationIntent`] values. There is no hotkey,
//! command-action, path, shell or arbitrary-deserialization variant. Framing
//! is explicit and every length is validated against fixed limits.

use crate::intent::{ActivationIntent, IntentError, MAX_COMMAND_ID_BYTES};

pub const IPC_MAGIC: [u8; 4] = *b"CMD1";
/// 4-byte magic + 2-byte big-endian payload length.
pub const IPC_HEADER_BYTES: usize = 6;
/// Largest legal payload: kind byte + 2-byte id length + maximum command id.
pub const MAX_IPC_PAYLOAD_BYTES: usize = 3 + MAX_COMMAND_ID_BYTES;
/// Largest legal complete frame.
pub const MAX_IPC_FRAME_BYTES: usize = IPC_HEADER_BYTES + MAX_IPC_PAYLOAD_BYTES;

const KIND_TOGGLE_PALETTE: u8 = 1;
const KIND_OPEN_PALETTE: u8 = 2;
const KIND_NAVIGATE_COMMAND: u8 = 3;
const KIND_START_SCREENSHOT: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    Truncated,
    BadMagic,
    PayloadTooLarge { len: usize, max: usize },
    TrailingBytes,
    MissingKind,
    UnknownKind(u8),
    Malformed,
    InvalidUtf8,
    InvalidIntent(IntentError),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(formatter, "IPC frame is truncated"),
            Self::BadMagic => write!(formatter, "IPC frame has bad magic"),
            Self::PayloadTooLarge { len, max } => {
                write!(
                    formatter,
                    "IPC payload is {len} bytes, exceeding the {max}-byte limit"
                )
            }
            Self::TrailingBytes => write!(formatter, "IPC frame has trailing bytes"),
            Self::MissingKind => write!(formatter, "IPC frame is missing its intent kind"),
            Self::UnknownKind(kind) => {
                write!(formatter, "IPC frame has unknown intent kind {kind}")
            }
            Self::Malformed => write!(formatter, "IPC frame is malformed"),
            Self::InvalidUtf8 => write!(formatter, "IPC command id is not valid UTF-8"),
            Self::InvalidIntent(error) => write!(formatter, "IPC intent is invalid: {error}"),
        }
    }
}

impl std::error::Error for WireError {}

pub(crate) fn encode_frame(intent: &ActivationIntent) -> Result<Vec<u8>, WireError> {
    intent.validate().map_err(WireError::InvalidIntent)?;
    let mut payload = Vec::new();
    match intent {
        ActivationIntent::TogglePalette => payload.push(KIND_TOGGLE_PALETTE),
        ActivationIntent::OpenPalette => payload.push(KIND_OPEN_PALETTE),
        ActivationIntent::StartScreenshot => payload.push(KIND_START_SCREENSHOT),
        ActivationIntent::NavigateCommand { command_id } => {
            let bytes = command_id.as_bytes();
            let length = u16::try_from(bytes.len()).map_err(|_| WireError::PayloadTooLarge {
                len: bytes.len(),
                max: MAX_IPC_PAYLOAD_BYTES,
            })?;
            payload.push(KIND_NAVIGATE_COMMAND);
            payload.extend_from_slice(&length.to_be_bytes());
            payload.extend_from_slice(bytes);
        }
    }
    if payload.len() > MAX_IPC_PAYLOAD_BYTES {
        return Err(WireError::PayloadTooLarge {
            len: payload.len(),
            max: MAX_IPC_PAYLOAD_BYTES,
        });
    }
    let mut frame = Vec::with_capacity(IPC_HEADER_BYTES + payload.len());
    frame.extend_from_slice(&IPC_MAGIC);
    frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub(crate) fn decode_frame(frame: &[u8]) -> Result<ActivationIntent, WireError> {
    if frame.len() < IPC_HEADER_BYTES {
        return Err(WireError::Truncated);
    }
    if frame[..4] != IPC_MAGIC {
        return Err(WireError::BadMagic);
    }
    let payload_len = u16::from_be_bytes([frame[4], frame[5]]) as usize;
    if payload_len > MAX_IPC_PAYLOAD_BYTES {
        return Err(WireError::PayloadTooLarge {
            len: payload_len,
            max: MAX_IPC_PAYLOAD_BYTES,
        });
    }
    let expected = IPC_HEADER_BYTES + payload_len;
    if frame.len() < expected {
        return Err(WireError::Truncated);
    }
    if frame.len() > expected {
        return Err(WireError::TrailingBytes);
    }
    decode_payload(&frame[IPC_HEADER_BYTES..])
}

fn decode_payload(payload: &[u8]) -> Result<ActivationIntent, WireError> {
    let Some((&kind, argument)) = payload.split_first() else {
        return Err(WireError::MissingKind);
    };
    match kind {
        KIND_TOGGLE_PALETTE if argument.is_empty() => Ok(ActivationIntent::TogglePalette),
        KIND_OPEN_PALETTE if argument.is_empty() => Ok(ActivationIntent::OpenPalette),
        KIND_START_SCREENSHOT if argument.is_empty() => Ok(ActivationIntent::StartScreenshot),
        KIND_TOGGLE_PALETTE | KIND_OPEN_PALETTE | KIND_START_SCREENSHOT => {
            Err(WireError::Malformed)
        }
        KIND_NAVIGATE_COMMAND => {
            if argument.len() < 2 {
                return Err(WireError::Truncated);
            }
            let id_len = u16::from_be_bytes([argument[0], argument[1]]) as usize;
            if argument.len() != 2 + id_len {
                return Err(WireError::Malformed);
            }
            if id_len == 0 {
                return Err(WireError::InvalidIntent(IntentError::EmptyCommandId));
            }
            let id = std::str::from_utf8(&argument[2..]).map_err(|_| WireError::InvalidUtf8)?;
            ActivationIntent::navigate(id).map_err(WireError::InvalidIntent)
        }
        unknown => Err(WireError::UnknownKind(unknown)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_activation_intents_round_trip() {
        let intents = [
            ActivationIntent::TogglePalette,
            ActivationIntent::OpenPalette,
            ActivationIntent::StartScreenshot,
            ActivationIntent::NavigateCommand {
                command_id: "settings:open".to_owned(),
            },
            ActivationIntent::NavigateCommand {
                command_id: "café/with:punctuation".to_owned(),
            },
            ActivationIntent::NavigateCommand {
                command_id: "a".repeat(MAX_COMMAND_ID_BYTES),
            },
        ];
        for intent in intents {
            let frame = encode_frame(&intent).unwrap();
            assert!(frame.len() <= MAX_IPC_FRAME_BYTES);
            assert_eq!(decode_frame(&frame), Ok(intent));
        }
    }

    #[test]
    fn frame_is_bounded_and_validated_before_encoding() {
        let too_long = ActivationIntent::NavigateCommand {
            command_id: "a".repeat(MAX_COMMAND_ID_BYTES + 1),
        };
        assert_eq!(
            encode_frame(&too_long),
            Err(WireError::InvalidIntent(IntentError::CommandIdTooLong {
                len: MAX_COMMAND_ID_BYTES + 1,
                max: MAX_COMMAND_ID_BYTES,
            }))
        );
        let empty = ActivationIntent::NavigateCommand {
            command_id: String::new(),
        };
        assert_eq!(
            encode_frame(&empty),
            Err(WireError::InvalidIntent(IntentError::EmptyCommandId))
        );
    }

    #[test]
    fn malformed_frames_are_rejected_without_panicking() {
        assert_eq!(decode_frame(&[]), Err(WireError::Truncated));
        assert_eq!(decode_frame(b"CMD"), Err(WireError::Truncated));
        assert_eq!(decode_frame(b"XXXX\x00\x01\x01"), Err(WireError::BadMagic));
        assert_eq!(decode_frame(b"CMD1\x00\x00"), Err(WireError::MissingKind));
        assert_eq!(
            decode_frame(&[b'C', b'M', b'D', b'1', 0xFF, 0xFF]),
            Err(WireError::PayloadTooLarge {
                len: 0xFFFF,
                max: MAX_IPC_PAYLOAD_BYTES,
            })
        );
        assert_eq!(
            decode_frame(b"CMD1\x00\x00\x00"),
            Err(WireError::TrailingBytes)
        );
        assert_eq!(
            decode_frame(b"CMD1\x00\x01\x7f"),
            Err(WireError::UnknownKind(0x7f))
        );
        assert_eq!(
            decode_frame(b"CMD1\x00\x01\x01\x00"),
            Err(WireError::TrailingBytes)
        );
        assert_eq!(
            decode_frame(b"CMD1\x00\x02\x02\x00"),
            Err(WireError::Malformed)
        );
        // Navigate frame with truncated id-length prefix.
        assert_eq!(
            decode_frame(b"CMD1\x00\x02\x03\x00"),
            Err(WireError::Truncated)
        );
        // Length prefix says one byte but none follow.
        assert_eq!(
            decode_frame(b"CMD1\x00\x03\x03\x00\x01"),
            Err(WireError::Malformed)
        );
        // Zero-length command id.
        assert_eq!(
            decode_frame(b"CMD1\x00\x03\x03\x00\x00"),
            Err(WireError::InvalidIntent(IntentError::EmptyCommandId))
        );
        // Invalid UTF-8 command id.
        assert_eq!(
            decode_frame(b"CMD1\x00\x04\x03\x00\x01\xff"),
            Err(WireError::InvalidUtf8)
        );
    }

    #[test]
    fn wire_has_no_hotkey_or_execution_variant() {
        // Every unknown kind, including legacy/plausible hotkey kinds, is
        // rejected rather than decoded into an action.
        for kind in [0u8, 5, 6, 0xff] {
            let frame = [b'C', b'M', b'D', b'1', 0, 1, kind];
            assert_eq!(decode_frame(&frame), Err(WireError::UnknownKind(kind)));
        }
    }
}
