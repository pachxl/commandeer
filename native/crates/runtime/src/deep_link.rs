//! Exact replay of the existing `commandeer://` deep-link routing syntax.
//!
//! Supported forms match `src-tauri/src/commands/deeplink.rs`:
//!
//! - `commandeer://command/<id>` navigates to a command (never executes it).
//! - `commandeer://run/<id>` is the legacy navigation spelling.
//! - `commandeer://screenshot` starts the region screenshot flow.
//! - `commandeer://open`, a bare URI and unknown routes surface the palette.
//!
//! The `<id>` is percent-decoded with the reference's minimal RFC 3986 decoder:
//! valid `%HH` escapes become bytes, invalid/incomplete escapes stay verbatim,
//! and decoded bytes are converted with UTF-8 lossy replacement. All trailing
//! slashes are trimmed before splitting `action/argument`. The historical
//! single-colon `commandeer:` prefix is accepted too, because existing Windows
//! launches and the reference parser both accept it.

use crate::intent::{ActivationIntent, IntentError, MAX_DEEP_LINK_BYTES};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkError {
    UrlTooLong { len: usize, max: usize },
    EmptyCommandId,
    CommandIdTooLong { len: usize, max: usize },
}

impl std::fmt::Display for DeepLinkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UrlTooLong { len, max } => {
                write!(
                    formatter,
                    "deep link is {len} bytes, exceeding the {max}-byte limit"
                )
            }
            Self::EmptyCommandId => write!(formatter, "a command deep link needs a non-empty id"),
            Self::CommandIdTooLong { len, max } => write!(
                formatter,
                "decoded command id is {len} bytes, exceeding the {max}-byte limit"
            ),
        }
    }
}

impl std::error::Error for DeepLinkError {}

impl From<IntentError> for DeepLinkError {
    fn from(error: IntentError) -> Self {
        match error {
            IntentError::EmptyCommandId => Self::EmptyCommandId,
            IntentError::CommandIdTooLong { len, max } => Self::CommandIdTooLong { len, max },
        }
    }
}

/// Parse one candidate URL/argument.
///
/// Returns `Ok(None)` when the string is not one of our `commandeer:` inputs.
/// Returns `Ok(Some(intent))` for every recognized `commandeer:` input,
/// including unknown routes (which safely map to [`ActivationIntent::OpenPalette`]).
/// Overlong input or decoded command IDs return a typed error.
pub fn parse_deep_link(url: &str) -> Result<Option<ActivationIntent>, DeepLinkError> {
    if !url.starts_with("commandeer:") {
        return Ok(None);
    }
    if url.len() > MAX_DEEP_LINK_BYTES {
        return Err(DeepLinkError::UrlTooLong {
            len: url.len(),
            max: MAX_DEEP_LINK_BYTES,
        });
    }

    let rest = url
        .strip_prefix("commandeer://")
        .or_else(|| url.strip_prefix("commandeer:"))
        .expect("prefix checked above");
    let rest = rest.trim_end_matches('/');
    let (action, argument) = match rest.split_once('/') {
        Some((action, argument)) => (action, argument),
        None => (rest, ""),
    };

    let intent = match action {
        "command" | "run" if !argument.is_empty() => {
            let command_id = percent_decode(argument);
            ActivationIntent::navigate(command_id).map_err(DeepLinkError::from)?
        }
        "screenshot" => ActivationIntent::StartScreenshot,
        // "open", a bare URI, and unknown actions all surface the palette.
        _ => ActivationIntent::OpenPalette,
    };
    Ok(Some(intent))
}

/// Scan process arguments for the first `commandeer:` argument.
///
/// This mirrors the reference single-instance callback: a launch carrying a
/// deep link forwards only that route instead of toggling; a plain launch
/// toggles. Arguments that do not start with `commandeer:` are ignored.
pub fn activation_from_launch_args<I, S>(args: I) -> Result<ActivationIntent, DeepLinkError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for argument in args {
        let argument = argument.as_ref();
        if argument.starts_with("commandeer:")
            && let Some(intent) = parse_deep_link(argument)?
        {
            return Ok(intent);
        }
    }
    Ok(ActivationIntent::TogglePalette)
}

/// Reference-compatible RFC 3986 percent decoder (invalid escapes unchanged,
/// invalid UTF-8 replaced lossily).
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                out.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::MAX_COMMAND_ID_BYTES;

    fn navigate(id: &str) -> Option<ActivationIntent> {
        Some(ActivationIntent::NavigateCommand {
            command_id: id.to_owned(),
        })
    }

    #[test]
    fn reference_regression_cases_replay_exactly() {
        assert_eq!(
            parse_deep_link("commandeer://command/settings%3Aopen"),
            Ok(navigate("settings:open"))
        );
        assert_eq!(
            parse_deep_link("commandeer://run/system%3Ashutdown/"),
            Ok(navigate("system:shutdown"))
        );
        assert_eq!(
            parse_deep_link("commandeer://screenshot"),
            Ok(Some(ActivationIntent::StartScreenshot))
        );
        assert_eq!(
            parse_deep_link("commandeer://open"),
            Ok(Some(ActivationIntent::OpenPalette))
        );
        assert_eq!(
            parse_deep_link("commandeer://command"),
            Ok(Some(ActivationIntent::OpenPalette))
        );
        assert_eq!(parse_deep_link("https://example.com"), Ok(None));
    }

    #[test]
    fn escaped_and_legacy_command_ids_are_preserved_byte_for_byte() {
        assert_eq!(
            parse_deep_link("commandeer://command/a%2Fb"),
            Ok(navigate("a/b"))
        );
        assert_eq!(
            parse_deep_link("commandeer://run/a%2fb"),
            Ok(navigate("a/b"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/settings%3aopen"),
            Ok(navigate("settings:open"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/foo%20bar"),
            Ok(navigate("foo bar"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/a+b?c=d#e"),
            Ok(navigate("a+b?c=d#e"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/caf%C3%A9"),
            Ok(navigate("café"))
        );
        assert_eq!(
            parse_deep_link("commandeer://run/system%3Ashutdown/"),
            Ok(navigate("system:shutdown"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/a%2F"),
            Ok(navigate("a/"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/foo/bar"),
            Ok(navigate("foo/bar"))
        );
        assert_eq!(
            parse_deep_link("commandeer:command/settings%3Aopen"),
            Ok(navigate("settings:open"))
        );
    }

    #[test]
    fn malformed_escapes_and_invalid_utf8_match_reference_decoder() {
        assert_eq!(
            parse_deep_link("commandeer://command/%ZZ"),
            Ok(navigate("%ZZ"))
        );
        assert_eq!(parse_deep_link("commandeer://command/%"), Ok(navigate("%")));
        assert_eq!(
            parse_deep_link("commandeer://command/%A"),
            Ok(navigate("%A"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/a%2"),
            Ok(navigate("a%2"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/%FF"),
            Ok(navigate("\u{FFFD}"))
        );
        assert_eq!(
            parse_deep_link("commandeer://command/%00"),
            Ok(navigate("\0"))
        );
    }

    #[test]
    fn unknown_empty_and_trailing_slash_routes_open_the_palette_safely() {
        for url in [
            "commandeer://",
            "commandeer:",
            "commandeer:///",
            "commandeer://///",
            "commandeer://open/",
            "commandeer://open/extra/path",
            "commandeer://unknown",
            "commandeer://unknown/command/x",
            "commandeer://command/",
            "commandeer://run/",
            "commandeer://command////",
            "commandeer://command?x=y",
            "commandeer://commandmode/x",
        ] {
            assert_eq!(
                parse_deep_link(url),
                Ok(Some(ActivationIntent::OpenPalette)),
                "url={url}"
            );
        }
    }

    #[test]
    fn screenshot_and_scheme_matching_match_reference_rules() {
        assert_eq!(
            parse_deep_link("commandeer://screenshot/"),
            Ok(Some(ActivationIntent::StartScreenshot))
        );
        assert_eq!(
            parse_deep_link("commandeer://screenshot/ignored"),
            Ok(Some(ActivationIntent::StartScreenshot))
        );
        assert_eq!(
            parse_deep_link("commandeer:screenshot"),
            Ok(Some(ActivationIntent::StartScreenshot))
        );
        assert_eq!(parse_deep_link("COMMANDEER://command/x"), Ok(None));
        assert_eq!(parse_deep_link("commandeer"), Ok(None));
        assert_eq!(
            parse_deep_link("commandeer:/command/x"),
            Ok(Some(ActivationIntent::OpenPalette))
        );
        assert_eq!(parse_deep_link(""), Ok(None));
        assert_eq!(parse_deep_link("notcommandeer://command/x"), Ok(None));
    }

    #[test]
    fn url_and_intent_lengths_are_bounded() {
        let prefix = "commandeer://command/";
        let exact_id = format!("{prefix}{}", "a".repeat(MAX_COMMAND_ID_BYTES));
        assert!(exact_id.len() <= MAX_DEEP_LINK_BYTES);
        assert_eq!(
            parse_deep_link(&exact_id),
            Ok(navigate(&"a".repeat(MAX_COMMAND_ID_BYTES)))
        );
        let long_id = format!("{prefix}{}", "a".repeat(MAX_COMMAND_ID_BYTES + 1));
        assert_eq!(
            parse_deep_link(&long_id),
            Err(DeepLinkError::CommandIdTooLong {
                len: MAX_COMMAND_ID_BYTES + 1,
                max: MAX_COMMAND_ID_BYTES,
            })
        );

        let open_prefix = "commandeer://open/";
        let exact_url = format!(
            "{open_prefix}{}",
            "x".repeat(MAX_DEEP_LINK_BYTES - open_prefix.len())
        );
        assert_eq!(exact_url.len(), MAX_DEEP_LINK_BYTES);
        assert_eq!(
            parse_deep_link(&exact_url),
            Ok(Some(ActivationIntent::OpenPalette))
        );
        let overlong_url = format!("{exact_url}x");
        assert_eq!(
            parse_deep_link(&overlong_url),
            Err(DeepLinkError::UrlTooLong {
                len: MAX_DEEP_LINK_BYTES + 1,
                max: MAX_DEEP_LINK_BYTES,
            })
        );
        // Unrelated overlong URLs are not ours and are ignored, not parsed.
        assert_eq!(
            parse_deep_link(&format!("https://example.com/{}", "x".repeat(5000))),
            Ok(None)
        );
    }

    #[test]
    fn percent_decoding_expands_into_the_utf8_command_id() {
        let decoded = parse_deep_link("commandeer://command/%61%62%63%20%C3%A9").unwrap();
        assert_eq!(
            decoded,
            Some(ActivationIntent::NavigateCommand {
                command_id: "abc é".to_owned()
            })
        );
        // The outer URL bound is checked before decoding; a fully escaped
        // 1024-byte id cannot fit the 2048-byte URL budget.
        let encoded = format!(
            "commandeer://command/{}",
            "%61".repeat(MAX_COMMAND_ID_BYTES)
        );
        assert_eq!(
            parse_deep_link(&encoded),
            Err(DeepLinkError::UrlTooLong {
                len: encoded.len(),
                max: MAX_DEEP_LINK_BYTES,
            })
        );
    }

    #[test]
    fn launch_arguments_forward_the_first_commandeer_route_or_toggle() {
        assert_eq!(
            activation_from_launch_args(["commandeer.exe"]),
            Ok(ActivationIntent::TogglePalette)
        );
        assert_eq!(
            activation_from_launch_args(["commandeer.exe", "--flag", "value"]),
            Ok(ActivationIntent::TogglePalette)
        );
        assert_eq!(
            activation_from_launch_args([
                "commandeer.exe",
                "commandeer://command/settings%3Aopen",
                "commandeer://screenshot",
            ]),
            Ok(ActivationIntent::NavigateCommand {
                command_id: "settings:open".to_owned()
            })
        );
        assert_eq!(
            activation_from_launch_args([
                "commandeer.exe",
                "https://example.com",
                "commandeer://run/system%3Ashutdown/",
            ]),
            Ok(ActivationIntent::NavigateCommand {
                command_id: "system:shutdown".to_owned()
            })
        );
        assert_eq!(
            activation_from_launch_args(["commandeer.exe", "commandeer://unknown"]),
            Ok(ActivationIntent::OpenPalette)
        );
        assert_eq!(
            activation_from_launch_args([
                "commandeer.exe",
                "commandeer://open",
                "commandeer://screenshot",
            ]),
            Ok(ActivationIntent::OpenPalette)
        );
    }

    #[test]
    fn launch_arguments_reject_overlong_commandeer_urls_instead_of_toggling() {
        let too_long = format!("commandeer://command/{}", "a".repeat(MAX_DEEP_LINK_BYTES));
        assert_eq!(
            activation_from_launch_args(["commandeer.exe", &too_long]),
            Err(DeepLinkError::UrlTooLong {
                len: too_long.len(),
                max: MAX_DEEP_LINK_BYTES,
            })
        );
    }
}
