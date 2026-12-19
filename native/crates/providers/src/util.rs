//! Small JavaScript-compatible helpers shared by the provider modules.

use commandeer_core::palette::{ItemPayload, PaletteItem};

/// JavaScript `Math.round` for finite numbers (ties round toward +infinity).
pub(crate) fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// JavaScript `String.prototype.slice(0, max_units)` by UTF-16 code units.
/// A split surrogate pair becomes U+FFFD because Rust strings require valid
/// Unicode; ordinary text (including non-BMP emoji that fit) matches exactly.
pub(crate) fn utf16_slice_lossy(value: &str, max_units: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&units)
}

/// Read the string payload placed in a step item by these providers.
pub(crate) fn item_text_data(item: &PaletteItem) -> Option<&str> {
    match &item.data {
        ItemPayload::Text(value) => Some(value.as_str()),
        ItemPayload::AtPrefix(value) => Some(value.as_str()),
        ItemPayload::WebQuery(value) => Some(value.as_str()),
        ItemPayload::Fallback { query, .. } => Some(query.as_str()),
        ItemPayload::None => None,
    }
}

/// Reference fallback for `configValue || DEFAULT`: `None` and `Some("")` use
/// the default; other strings are returned unchanged.
pub(crate) fn non_empty_or<'a>(value: Option<&'a str>, default: &'a str) -> &'a str {
    match value {
        Some(value) if !value.is_empty() => value,
        _ => default,
    }
}

/// Short alias for [`item_text_data`] used by the provider step handlers.
pub(crate) fn item_string(item: &PaletteItem) -> Option<&str> {
    item_text_data(item)
}
