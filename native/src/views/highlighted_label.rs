//! Reference `HighlightedLabel.tsx`: literal/fuzzy match ranges are rendered
//! with semi-bold weight and (when unselected) the accent colour.

use std::ops::Range;

use crate::views::layout::scaled_px as px;
use commandeer_core::ranking::{HighlightSegment, get_highlight_positions, highlight_segments};
use gpui::{
    AnyElement, FontWeight, HighlightStyle, Rgba, SharedString, StyledText, div, prelude::*,
};

/// Precomputed highlight styling for one row label. Built once per row set from
/// the view model's highlight segments; painting only clones shared text and
/// reuses the byte ranges.
#[derive(Clone, Debug)]
pub struct HighlightSpan {
    pub text: SharedString,
    pub ranges: Vec<Range<usize>>,
}

impl HighlightSpan {
    pub fn plain(text: &str) -> Self {
        Self {
            text: SharedString::from(text.to_owned()),
            ranges: Vec::new(),
        }
    }

    pub fn from_segments(label: &str, segments: &[HighlightSegment]) -> Self {
        if segments.is_empty() {
            return Self::plain(label);
        }
        let mut text = String::new();
        let mut ranges = Vec::new();
        for segment in segments {
            let start = text.len();
            text.push_str(&segment.text);
            if segment.matched {
                ranges.push(start..text.len());
            }
        }
        Self {
            text: SharedString::from(text),
            ranges,
        }
    }

    pub fn styled(&self, selected: bool, base_color: Rgba, accent: Rgba) -> StyledText {
        let text = self.text.clone();
        if self.ranges.is_empty() {
            return StyledText::new(text);
        }
        let color = if selected { base_color } else { accent };
        StyledText::new(text).with_highlights(self.ranges.iter().cloned().map(|range| {
            (
                range,
                HighlightStyle {
                    color: Some(color.into()),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            )
        }))
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightRun {
    pub text: String,
    pub matched: bool,
}

/// Split `text` into alternating plain/matched runs using the exact ranking
/// helper the reference `HighlightedLabel` calls.
#[allow(dead_code)]
pub fn highlight_runs(text: &str, query: Option<&str>) -> Vec<HighlightRun> {
    let Some(query) = query.filter(|query| !query.is_empty()) else {
        return vec![HighlightRun {
            text: text.to_owned(),
            matched: false,
        }];
    };
    let positions = get_highlight_positions(query, text);
    highlight_segments(text, &positions)
        .into_iter()
        .map(|segment| HighlightRun {
            text: segment.text,
            matched: segment.matched,
        })
        .collect()
}

/// Highlight byte ranges over the concatenated run text, suitable for GPUI's
/// `StyledText::with_highlights`.
#[allow(dead_code)]
pub fn highlight_ranges(text: &str, query: Option<&str>) -> (String, Vec<Range<usize>>) {
    let runs = highlight_runs(text, query);
    let mut full = String::new();
    let mut ranges = Vec::new();
    for run in runs {
        let start = full.len();
        full.push_str(&run.text);
        if run.matched {
            ranges.push(start..full.len());
        }
    }
    (full, ranges)
}

/// Styled text with the reference highlight styling. Callers own the
/// surrounding text style (family, size, line height, truncation/clamping).
#[allow(dead_code)]
pub fn highlighted_text(
    text: &str,
    query: Option<&str>,
    selected: bool,
    base_color: Rgba,
    accent: Rgba,
) -> StyledText {
    let (full, ranges) = highlight_ranges(text, query);
    if ranges.is_empty() {
        return StyledText::new(SharedString::from(full));
    }
    let color = if selected { base_color } else { accent };
    StyledText::new(SharedString::from(full)).with_highlights(ranges.into_iter().map(|range| {
        (
            range,
            HighlightStyle {
                color: Some(color.into()),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            },
        )
    }))
}

/// Single-line, ellipsized highlighted label (ResultRow).
pub fn highlighted_label(
    span: &HighlightSpan,
    selected: bool,
    base_color: Rgba,
    accent: Rgba,
    font_size: f32,
    line_height: f32,
    font_family: &'static str,
) -> AnyElement {
    div()
        .min_w(px(0.))
        .font_family(font_family)
        .text_size(px(font_size))
        .line_height(px(line_height))
        .font_weight(FontWeight::NORMAL)
        .text_color(base_color)
        .truncate()
        .child(span.styled(selected, base_color, accent))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_query_is_one_plain_run() {
        assert_eq!(
            highlight_runs("Visual Studio Code", None),
            vec![HighlightRun {
                text: "Visual Studio Code".into(),
                matched: false
            }]
        );
        assert_eq!(
            highlight_runs("Visual Studio Code", Some("")),
            vec![HighlightRun {
                text: "Visual Studio Code".into(),
                matched: false
            }]
        );
    }

    #[test]
    fn literal_matches_highlight_each_character_like_reference() {
        assert_eq!(
            highlight_runs("Visual Studio Code", Some("vsc")),
            vec![
                HighlightRun {
                    text: "V".into(),
                    matched: true
                },
                HighlightRun {
                    text: "isual ".into(),
                    matched: false
                },
                HighlightRun {
                    text: "S".into(),
                    matched: true
                },
                HighlightRun {
                    text: "tudio ".into(),
                    matched: false
                },
                HighlightRun {
                    text: "C".into(),
                    matched: true
                },
                HighlightRun {
                    text: "ode".into(),
                    matched: false
                },
            ]
        );
    }

    #[test]
    fn all_literal_occurrences_are_matched_and_case_is_ignored() {
        let runs = highlight_runs("aa AA a", Some("aa"));
        assert_eq!(
            runs,
            vec![
                HighlightRun {
                    text: "aa".into(),
                    matched: true
                },
                HighlightRun {
                    text: " ".into(),
                    matched: false
                },
                HighlightRun {
                    text: "AA".into(),
                    matched: true
                },
                HighlightRun {
                    text: " a".into(),
                    matched: false
                },
            ]
        );
    }

    #[test]
    fn fuzzy_fallback_highlights_matching_characters() {
        let runs = highlight_runs("Visual Studio Code", Some("code"));
        let matched: String = runs
            .iter()
            .filter(|run| run.matched)
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(matched.to_lowercase(), "code");
        let (_, ranges) = highlight_ranges("Visual Studio Code", Some("code"));
        assert_eq!(ranges.len(), 1);
        assert_eq!(&"Visual Studio Code"[ranges[0].clone()], "Code");
    }

    #[test]
    fn highlight_ranges_are_valid_byte_offsets_separated_by_plain_text() {
        let (text, ranges) = highlight_ranges("Visual Studio Code", Some("vsc"));
        assert_eq!(text, "Visual Studio Code");
        assert_eq!(ranges.len(), 3);
        for range in &ranges {
            assert!(text.is_char_boundary(range.start));
            assert!(text.is_char_boundary(range.end));
        }
        assert_eq!(&text[ranges[0].clone()], "V");
        assert_eq!(&text[ranges[1].clone()], "S");
        assert_eq!(&text[ranges[2].clone()], "C");
    }
}
