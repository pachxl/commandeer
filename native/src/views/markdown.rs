//! Minimal dependency-free Markdown parser mirroring `src/lib/markdown.ts` and
//! a GPUI renderer matching the Default `.md-body` CSS.

use gpui::{
    AnyElement, FontStyle, FontWeight, HighlightStyle, Rgba, SharedString, StyledText, div,
    prelude::*, px, rgba,
};

use crate::theme::{FONT_FAMILY, FONT_FAMILY_MONO, PaletteTheme};

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct InlineSpan {
    pub text: String,
    pub code: bool,
    pub bold: bool,
    pub italic: bool,
    pub link: Option<String>,
}

impl InlineSpan {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph(Vec<InlineSpan>),
    CodeBlock(String),
    Quote(Vec<InlineSpan>),
    List {
        ordered: bool,
        items: Vec<Vec<InlineSpan>>,
    },
    Rule,
}

impl MarkdownBlock {
    pub fn plain_text(&self) -> String {
        let spans_text = |spans: &[InlineSpan]| {
            spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        };
        match self {
            Self::Heading { spans, .. } | Self::Paragraph(spans) | Self::Quote(spans) => {
                spans_text(spans)
            }
            Self::CodeBlock(code) => code.clone(),
            Self::List { items, .. } => items
                .iter()
                .map(|item| spans_text(item))
                .collect::<Vec<_>>()
                .join(" "),
            Self::Rule => String::new(),
        }
    }
}

fn safe_href(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("mailto:")
        || lower.starts_with("file:")
        || trimmed.starts_with('/')
        || trimmed.starts_with('#')
}

const CODE_OPEN: char = '\u{e000}';
const CODE_CLOSE: char = '\u{e001}';

fn extract_code_spans(text: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut code_spans = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let ch = text[index..].chars().next().unwrap();
        if ch == '`' {
            let after = index + 1;
            if after < bytes.len()
                && bytes[after] != b'`'
                && let Some(offset) = text[after..].find('`')
            {
                let close = after + offset;
                if close > after {
                    let code = &text[after..close];
                    code_spans.push(code.to_owned());
                    out.push(CODE_OPEN);
                    out.push_str(&(code_spans.len() - 1).to_string());
                    out.push(CODE_CLOSE);
                    index = close + 1;
                    continue;
                }
            }
        }
        out.push(ch);
        index += ch.len_utf8();
    }
    (out, code_spans)
}

fn push_span(target: &mut Vec<InlineSpan>, span: InlineSpan) {
    if span.text.is_empty() {
        return;
    }
    if let Some(last) = target.last_mut()
        && last.code == span.code
        && last.bold == span.bold
        && last.italic == span.italic
        && last.link == span.link
    {
        last.text.push_str(&span.text);
        return;
    }
    target.push(span);
}

fn with_flag(
    target: &mut Vec<InlineSpan>,
    spans: Vec<InlineSpan>,
    bold: bool,
    italic: bool,
    link: Option<&str>,
) {
    for mut span in spans {
        if bold {
            span.bold = true;
        }
        if italic {
            span.italic = true;
        }
        if let Some(url) = link
            && span.link.is_none()
        {
            span.link = Some(url.to_owned());
        }
        push_span(target, span);
    }
}

fn parse_inline_inner(text: &str) -> Vec<InlineSpan> {
    let mut spans: Vec<InlineSpan> = Vec::new();
    let mut plain = String::new();
    let mut index = 0usize;
    let bytes = text.as_bytes();
    while index < bytes.len() {
        let ch = text[index..].chars().next().unwrap();
        match ch {
            '[' => {
                if let Some(end_bracket) = text[index + 1..].find(']') {
                    let label_start = index + 1;
                    let label_end = index + 1 + end_bracket;
                    if label_end > label_start && bytes.get(label_end + 1) == Some(&b'(') {
                        let url_start = label_end + 2;
                        let mut cursor = url_start;
                        let mut url_end = None;
                        while cursor < bytes.len() {
                            let c = text[cursor..].chars().next().unwrap();
                            if c == ')' {
                                url_end = Some(cursor);
                                break;
                            }
                            if c.is_whitespace() {
                                break;
                            }
                            cursor += c.len_utf8();
                        }
                        if let Some(url_end) = url_end
                            && url_end > url_start
                        {
                            if !plain.is_empty() {
                                push_span(
                                    &mut spans,
                                    InlineSpan::plain(std::mem::take(&mut plain)),
                                );
                            }
                            let label = &text[label_start..label_end];
                            let url = &text[url_start..url_end];
                            let parsed = parse_inline_inner(label);
                            if safe_href(url) {
                                with_flag(&mut spans, parsed, false, false, Some(url.trim()));
                            } else {
                                with_flag(&mut spans, parsed, false, false, None);
                            }
                            index = url_end + 1;
                            continue;
                        }
                    }
                }
                plain.push(ch);
                index += ch.len_utf8();
            }
            '*' => {
                if text[index..].starts_with("**") {
                    let inner_start = index + 2;
                    let rest = &text[inner_start..];
                    if let Some(close_offset) = rest.find("**") {
                        let inner = &rest[..close_offset];
                        if !inner.is_empty() && !inner.contains('*') {
                            if !plain.is_empty() {
                                push_span(
                                    &mut spans,
                                    InlineSpan::plain(std::mem::take(&mut plain)),
                                );
                            }
                            let parsed = parse_inline_inner(inner);
                            with_flag(&mut spans, parsed, true, false, None);
                            index = inner_start + close_offset + 2;
                            continue;
                        }
                    }
                    plain.push_str("**");
                    index += 2;
                    continue;
                }
                let preceded_by_star = index > 0 && bytes[index - 1] == b'*';
                if !preceded_by_star {
                    let mut cursor = index + 1;
                    let mut close = None;
                    while cursor < bytes.len() {
                        match bytes[cursor] {
                            b'*' => {
                                if cursor + 1 < bytes.len() && bytes[cursor + 1] == b'*' {
                                    cursor += 2;
                                    continue;
                                }
                                close = Some(cursor);
                                break;
                            }
                            b'\n' => break,
                            _ => {
                                let c = text[cursor..].chars().next().unwrap();
                                cursor += c.len_utf8();
                            }
                        }
                    }
                    if let Some(close) = close {
                        let inner = &text[index + 1..close];
                        if !inner.is_empty() {
                            if !plain.is_empty() {
                                push_span(
                                    &mut spans,
                                    InlineSpan::plain(std::mem::take(&mut plain)),
                                );
                            }
                            let parsed = parse_inline_inner(inner);
                            with_flag(&mut spans, parsed, false, true, None);
                            index = close + 1;
                            continue;
                        }
                    }
                }
                plain.push(ch);
                index += ch.len_utf8();
            }
            '_' => {
                let preceded_by_underscore = index > 0 && bytes[index - 1] == b'_';
                if !preceded_by_underscore && let Some(close_offset) = text[index + 1..].find('_') {
                    let inner = &text[index + 1..index + 1 + close_offset];
                    if !inner.is_empty() && !inner.contains('\n') {
                        if !plain.is_empty() {
                            push_span(&mut spans, InlineSpan::plain(std::mem::take(&mut plain)));
                        }
                        let parsed = parse_inline_inner(inner);
                        with_flag(&mut spans, parsed, false, true, None);
                        index = index + 1 + close_offset + 1;
                        continue;
                    }
                }
                plain.push(ch);
                index += ch.len_utf8();
            }
            _ => {
                plain.push(ch);
                index += ch.len_utf8();
            }
        }
    }
    if !plain.is_empty() {
        push_span(&mut spans, InlineSpan::plain(plain));
    }
    spans
}

fn restore_code_spans(spans: Vec<InlineSpan>, code_spans: &[String]) -> Vec<InlineSpan> {
    let mut result = Vec::new();
    for span in spans {
        let base = span.clone();
        let text = span.text;
        let mut plain = String::new();
        let mut index = 0usize;
        while index < text.len() {
            let ch = text[index..].chars().next().unwrap();
            if ch == CODE_OPEN
                && let Some(close_offset) = text[index + ch.len_utf8()..].find(CODE_CLOSE)
            {
                let after_open = index + ch.len_utf8();
                let digits = &text[after_open..after_open + close_offset];
                if let Ok(code_index) = digits.parse::<usize>()
                    && let Some(code) = code_spans.get(code_index)
                {
                    if !plain.is_empty() {
                        push_span(
                            &mut result,
                            InlineSpan {
                                text: std::mem::take(&mut plain),
                                ..base.clone()
                            },
                        );
                    }
                    push_span(
                        &mut result,
                        InlineSpan {
                            text: code.clone(),
                            code: true,
                            ..base.clone()
                        },
                    );
                    index = after_open + close_offset + CODE_CLOSE.len_utf8();
                    continue;
                }
            }
            plain.push(ch);
            index += ch.len_utf8();
        }
        if !plain.is_empty() {
            push_span(
                &mut result,
                InlineSpan {
                    text: plain,
                    ..base
                },
            );
        }
    }
    result
}

pub fn parse_inline(text: &str) -> Vec<InlineSpan> {
    let (without_code, code_spans) = extract_code_spans(text);
    let spans = parse_inline_inner(&without_code);
    restore_code_spans(spans, &code_spans)
}

fn is_rule(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed == "---" || trimmed == "***" || trimmed == "___"
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &line[hashes..];
    let first = rest.chars().next()?;
    if !first.is_whitespace() {
        return None;
    }
    Some((hashes as u8, rest.trim_start_matches(char::is_whitespace)))
}

fn fence(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("```")
}

fn quote(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix('>')?;
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    Some(rest)
}

fn bullet(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let mut chars = trimmed.chars();
    let marker = chars.next()?;
    if !matches!(marker, '-' | '*' | '+') {
        return None;
    }
    let rest = &trimmed[marker.len_utf8()..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    Some(rest.trim_start())
}

fn ordered(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let digits = trimmed
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let rest = &trimmed[digits..];
    let mut chars = rest.chars();
    if chars.next()? != '.' {
        return None;
    }
    let after_dot = &rest[1..];
    if !after_dot.starts_with(char::is_whitespace) {
        return None;
    }
    Some(after_dot.trim_start())
}

fn starts_special(line: &str) -> bool {
    let trimmed = line.trim_start();
    heading(line).is_some()
        || trimmed.starts_with('>')
        || fence(line)
        || is_rule(line)
        || bullet(line).is_some()
        || ordered(line).is_some()
}

pub fn parse_markdown(md: &str) -> Vec<MarkdownBlock> {
    let normalized = md.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut list_tag: Option<(bool, Vec<Vec<InlineSpan>>)> = None;
    let mut index = 0usize;

    let close_list = |list_tag: &mut Option<(bool, Vec<Vec<InlineSpan>>)>,
                      blocks: &mut Vec<MarkdownBlock>| {
        if let Some((ordered, items)) = list_tag.take() {
            blocks.push(MarkdownBlock::List { ordered, items });
        }
    };

    while index < lines.len() {
        let line = lines[index];
        if fence(line) {
            close_list(&mut list_tag, &mut blocks);
            let mut body = Vec::new();
            index += 1;
            while index < lines.len() && !fence(lines[index]) {
                body.push(lines[index]);
                index += 1;
            }
            index += 1;
            blocks.push(MarkdownBlock::CodeBlock(body.join("\n")));
            continue;
        }
        if line.trim().is_empty() {
            close_list(&mut list_tag, &mut blocks);
            index += 1;
            continue;
        }
        if is_rule(line) {
            close_list(&mut list_tag, &mut blocks);
            blocks.push(MarkdownBlock::Rule);
            index += 1;
            continue;
        }
        if let Some((level, content)) = heading(line) {
            close_list(&mut list_tag, &mut blocks);
            blocks.push(MarkdownBlock::Heading {
                level,
                spans: parse_inline(content),
            });
            index += 1;
            continue;
        }
        if let Some(content) = quote(line) {
            close_list(&mut list_tag, &mut blocks);
            blocks.push(MarkdownBlock::Quote(parse_inline(content)));
            index += 1;
            continue;
        }
        if let Some(content) = bullet(line) {
            let want_ordered = false;
            match list_tag.as_mut() {
                Some((ordered, items)) if *ordered == want_ordered => {
                    items.push(parse_inline(content));
                }
                _ => {
                    close_list(&mut list_tag, &mut blocks);
                    list_tag = Some((want_ordered, vec![parse_inline(content)]));
                }
            }
            index += 1;
            continue;
        }
        if let Some(content) = ordered(line) {
            let want_ordered = true;
            match list_tag.as_mut() {
                Some((ordered, items)) if *ordered == want_ordered => {
                    items.push(parse_inline(content));
                }
                _ => {
                    close_list(&mut list_tag, &mut blocks);
                    list_tag = Some((want_ordered, vec![parse_inline(content)]));
                }
            }
            index += 1;
            continue;
        }
        close_list(&mut list_tag, &mut blocks);
        let mut paragraph = vec![line];
        index += 1;
        while index < lines.len()
            && !lines[index].trim().is_empty()
            && !starts_special(lines[index])
        {
            paragraph.push(lines[index]);
            index += 1;
        }
        blocks.push(MarkdownBlock::Paragraph(parse_inline(&paragraph.join(" "))));
    }
    close_list(&mut list_tag, &mut blocks);
    blocks
}

fn inline_styled_text(spans: &[InlineSpan], theme: &PaletteTheme) -> StyledText {
    let mut full = String::new();
    let mut highlights = Vec::new();
    let mut font_overrides = Vec::new();
    let code_background: gpui::Hsla = rgba(0x7f7f7f29).into();
    let accent: gpui::Hsla = theme.accent.into();
    for span in spans {
        let start = full.len();
        full.push_str(&span.text);
        let end = full.len();
        if start == end {
            continue;
        }
        if span.code {
            font_overrides.push((start..end, SharedString::from(FONT_FAMILY_MONO)));
        }
        let style = HighlightStyle {
            color: if span.link.is_some() {
                Some(accent)
            } else {
                None
            },
            font_weight: if span.bold {
                Some(FontWeight::SEMIBOLD)
            } else {
                None
            },
            font_style: if span.italic {
                Some(FontStyle::Italic)
            } else {
                None
            },
            background_color: if span.code {
                Some(code_background)
            } else {
                None
            },
            ..Default::default()
        };
        if style != HighlightStyle::default() {
            highlights.push((start..end, style));
        }
    }
    let mut text = StyledText::new(SharedString::from(full));
    if !highlights.is_empty() {
        text = text.with_highlights(highlights);
    }
    if !font_overrides.is_empty() {
        text = text.with_font_family_overrides(font_overrides);
    }
    text
}

fn inline_block(
    spans: &[InlineSpan],
    theme: &PaletteTheme,
    font_family: &'static str,
    font_size: f32,
    line_height: f32,
    color: Rgba,
) -> AnyElement {
    div()
        .w_full()
        .font_family(font_family)
        .text_size(px(font_size))
        .line_height(px(line_height))
        .text_color(color)
        .child(inline_styled_text(spans, theme))
        .into_any_element()
}

pub fn markdown_body(source: &str, theme: &PaletteTheme) -> AnyElement {
    let blocks = parse_markdown(source);
    let mut container = div()
        .flex()
        .flex_col()
        .w_full()
        .font_family(FONT_FAMILY_MONO)
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(theme.foreground);
    for block in blocks {
        match block {
            MarkdownBlock::Heading { level, spans } => {
                let size = match level {
                    1 => 16.0,
                    2 => 14.0,
                    _ => 12.0,
                };
                container = container.child(
                    div()
                        .w_full()
                        .mt(px(8.))
                        .mb(px(4.))
                        .font_family(FONT_FAMILY)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(size))
                        .line_height(px(size * 1.3))
                        .text_color(theme.foreground)
                        .child(inline_styled_text(&spans, theme)),
                );
            }
            MarkdownBlock::Paragraph(spans) => {
                container = container.child(div().mt(px(4.)).mb(px(4.)).child(inline_block(
                    &spans,
                    theme,
                    FONT_FAMILY_MONO,
                    12.,
                    18.,
                    theme.foreground,
                )));
            }
            MarkdownBlock::Quote(spans) => {
                container = container.child(
                    div()
                        .mt(px(6.))
                        .mb(px(6.))
                        .py(px(2.))
                        .px(px(10.))
                        .border_l(px(3.))
                        .border_color(theme.border)
                        .child(inline_block(
                            &spans,
                            theme,
                            FONT_FAMILY_MONO,
                            12.,
                            18.,
                            theme.muted,
                        )),
                );
            }
            MarkdownBlock::CodeBlock(code) => {
                container = container.child(
                    div()
                        .mt(px(6.))
                        .mb(px(6.))
                        .p(px(8.))
                        .rounded(px(4.))
                        .bg(rgba(0x7f7f7f1a))
                        .border_1()
                        .border_color(theme.divider)
                        .overflow_hidden()
                        .font_family(FONT_FAMILY_MONO)
                        .text_size(px(11.))
                        .line_height(px(12.88))
                        .text_color(theme.foreground)
                        .child(SharedString::from(code)),
                );
            }
            MarkdownBlock::List { ordered, items } => {
                let mut list = div().flex().flex_col().w_full().mt(px(4.)).mb(px(4.));
                for (item_index, item) in items.into_iter().enumerate() {
                    let marker = if ordered {
                        format!("{}.", item_index + 1)
                    } else {
                        "•".to_owned()
                    };
                    list = list.child(
                        div()
                            .relative()
                            .w_full()
                            .pl(px(18.))
                            .my(px(2.))
                            .child(
                                div()
                                    .absolute()
                                    .left(px(4.))
                                    .font_family(FONT_FAMILY_MONO)
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(theme.foreground)
                                    .child(marker),
                            )
                            .child(inline_block(
                                &item,
                                theme,
                                FONT_FAMILY_MONO,
                                12.,
                                18.,
                                theme.foreground,
                            )),
                    );
                }
                container = container.child(list);
            }
            MarkdownBlock::Rule => {
                container = container.child(div().my(px(8.)).w_full().h(px(1.)).bg(theme.divider));
            }
        }
    }
    container.into_any_element()
}

/// Approximate rendered height for window sizing (GPUI has no DOM measure).
pub fn estimate_markdown_height(source: &str, width: f32) -> f32 {
    let blocks = parse_markdown(source);
    let width = width.max(60.0);
    let estimate_lines = |text: &str, font_size: f32| -> usize {
        let avg_char = font_size * 0.55;
        let units = (text.chars().count() as f32 * avg_char / width).ceil();
        units.max(1.0) as usize
    };
    let mut height = 0.0;
    for block in blocks {
        match block {
            MarkdownBlock::Heading { level, spans } => {
                let size = match level {
                    1 => 16.0,
                    2 => 14.0,
                    _ => 12.0,
                };
                let text = spans.iter().map(|s| s.text.as_str()).collect::<String>();
                height += estimate_lines(&text, size) as f32 * size * 1.3 + 12.0;
            }
            MarkdownBlock::Paragraph(spans) => {
                let text = spans.iter().map(|s| s.text.as_str()).collect::<String>();
                height += estimate_lines(&text, 12.0) as f32 * 18.0 + 8.0;
            }
            MarkdownBlock::Quote(spans) => {
                let text = spans.iter().map(|s| s.text.as_str()).collect::<String>();
                height += estimate_lines(&text, 12.0) as f32 * 18.0 + 4.0 + 12.0;
            }
            MarkdownBlock::List { items, .. } => {
                height += 8.0;
                for item in items {
                    let text = item.iter().map(|s| s.text.as_str()).collect::<String>();
                    height += estimate_lines(&text, 12.0) as f32 * 18.0 + 4.0;
                }
            }
            MarkdownBlock::CodeBlock(code) => {
                let lines = code.split('\n').count().max(1) as f32;
                height += lines * 12.88 + 16.0 + 2.0 + 12.0;
            }
            MarkdownBlock::Rule => height += 17.0,
        }
    }
    height
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[InlineSpan]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn parses_headings_paragraphs_rules_and_code_fences() {
        let blocks = parse_markdown(
            "# Title\n\nHello **world**\ncontinued\n\n---\n\n```rust\nfn main() {}\nline();\n```",
        );
        assert_eq!(blocks.len(), 4);
        assert!(
            matches!(&blocks[0], MarkdownBlock::Heading { level: 1, spans } if text(spans) == "Title")
        );
        assert!(
            matches!(&blocks[1], MarkdownBlock::Paragraph(spans) if text(spans) == "Hello world continued")
        );
        assert_eq!(blocks[2], MarkdownBlock::Rule);
        assert_eq!(
            blocks[3],
            MarkdownBlock::CodeBlock("fn main() {}\nline();".into())
        );
    }

    #[test]
    fn parses_inline_code_links_strong_and_emphasis_with_precedence() {
        let spans =
            parse_inline("Use `a * b` and [docs](https://example.com) **now** _really_ *yes*");
        assert_eq!(text(&spans), "Use a * b and docs now really yes");
        assert!(spans.iter().any(|s| s.code && s.text == "a * b"));
        let link = spans.iter().find(|s| s.text == "docs").unwrap();
        assert_eq!(link.link.as_deref(), Some("https://example.com"));
        assert!(spans.iter().any(|s| s.bold && s.text == "now"));
        assert!(spans.iter().any(|s| s.italic && s.text == "really"));
        assert!(spans.iter().any(|s| s.italic && s.text == "yes"));
    }

    #[test]
    fn unsafe_links_render_as_plain_label_and_markup_stays_text() {
        let spans = parse_inline("[click](javascript:alert(1)) <b>raw</b>");
        assert_eq!(text(&spans), "click) <b>raw</b>");
        assert!(spans.iter().all(|span| span.link.is_none()));
        let safe = parse_inline("[ok](/path) [mail](mailto:a@b.c) [hash](#x)");
        assert!(safe.iter().any(|s| s.link.as_deref() == Some("/path")));
        assert!(
            safe.iter()
                .any(|s| s.link.as_deref() == Some("mailto:a@b.c"))
        );
        assert!(safe.iter().any(|s| s.link.as_deref() == Some("#x")));
    }

    #[test]
    fn parses_grouped_lists_quotes_and_headings() {
        let blocks = parse_markdown(
            "> quoted **text**\n\n- one\n- two\n1. first\n2. second\n\n### Small\n#### H4",
        );
        assert!(matches!(&blocks[0], MarkdownBlock::Quote(spans) if text(spans) == "quoted text"));
        assert!(
            matches!(&blocks[1], MarkdownBlock::List { ordered: false, items } if items.len() == 2 && text(&items[0]) == "one")
        );
        assert!(
            matches!(&blocks[2], MarkdownBlock::List { ordered: true, items } if items.len() == 2 && text(&items[1]) == "second")
        );
        assert!(
            matches!(&blocks[3], MarkdownBlock::Heading { level: 3, spans } if text(spans) == "Small")
        );
        assert!(
            matches!(&blocks[4], MarkdownBlock::Heading { level: 4, spans } if text(spans) == "H4")
        );
    }

    #[test]
    fn unmatched_formatting_and_underscores_in_words_follow_reference() {
        assert_eq!(
            text(&parse_inline("a ** b * c `unclosed")),
            "a ** b * c `unclosed"
        );
        let underscored = parse_inline("foo_bar_baz");
        assert_eq!(text(&underscored), "foobarbaz");
        assert!(
            underscored
                .iter()
                .any(|span| span.italic && span.text == "bar")
        );
        let spans = parse_inline("**bold with `code`**");
        assert!(spans.iter().all(|span| span.bold));
        assert!(spans.iter().any(|span| span.code && span.text == "code"));
        let nested = parse_inline("*a **b** c*");
        assert_eq!(text(&nested), "a b c");
        assert!(nested.iter().all(|span| span.italic));
        assert!(nested.iter().any(|span| span.bold && span.text == "b"));
    }
}
