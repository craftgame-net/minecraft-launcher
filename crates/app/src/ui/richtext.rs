//! Tiny renderer for the HTML subset found in lang strings:
//! `<br>`, `<strong>`/`<b>`, `<em>`/`<i>`, `<a href>`; any other tag is dropped
//! and its text kept. Text is never interpreted as markup beyond that.

use std::ops::Range;

use gpui::{
    AnyElement, App, FontStyle, FontWeight, HighlightStyle, InteractiveText, IntoElement,
    StyledText, UnderlineStyle, Window, px,
};

use super::theme;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Segment {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RichText {
    pub segments: Vec<Segment>,
}

impl RichText {
    /// Plain text without any markup.
    pub fn plain(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect()
    }
}

/// Parses `html` into styled segments.
pub fn parse(html: &str) -> RichText {
    let mut segments: Vec<Segment> = Vec::new();
    let mut bold = 0u32;
    let mut italic = 0u32;
    let mut link: Option<String> = None;
    let mut text = String::new();

    let flush = |text: &mut String,
                 segments: &mut Vec<Segment>,
                 bold: u32,
                 italic: u32,
                 link: &Option<String>| {
        if !text.is_empty() {
            segments.push(Segment {
                text: std::mem::take(text),
                bold: bold > 0,
                italic: italic > 0,
                link: link.clone(),
            });
        }
    };

    let mut rest = html;
    while let Some(start) = rest.find('<') {
        text.push_str(&decode_entities(&rest[..start]));
        let after = &rest[start + 1..];
        let Some(end) = after.find('>') else {
            // Not a tag: keep the rest verbatim.
            text.push_str(&decode_entities(&rest[start..]));
            rest = "";
            break;
        };
        let tag = after[..end].trim();
        rest = &after[end + 1..];

        let closing = tag.starts_with('/');
        let body = tag.trim_start_matches('/').trim_end_matches('/').trim();
        let name = body
            .split(|c: char| c.is_whitespace())
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();

        match (name.as_str(), closing) {
            ("br", _) => text.push('\n'),
            ("strong" | "b", false) => {
                flush(&mut text, &mut segments, bold, italic, &link);
                bold += 1;
            }
            ("strong" | "b", true) => {
                flush(&mut text, &mut segments, bold, italic, &link);
                bold = bold.saturating_sub(1);
            }
            ("em" | "i", false) => {
                flush(&mut text, &mut segments, bold, italic, &link);
                italic += 1;
            }
            ("em" | "i", true) => {
                flush(&mut text, &mut segments, bold, italic, &link);
                italic = italic.saturating_sub(1);
            }
            ("a", false) => {
                flush(&mut text, &mut segments, bold, italic, &link);
                link = attribute(body, "href");
            }
            ("a", true) => {
                flush(&mut text, &mut segments, bold, italic, &link);
                link = None;
            }
            _ => {}
        }
    }
    text.push_str(&decode_entities(rest));
    flush(&mut text, &mut segments, bold, italic, &link);
    RichText { segments }
}

/// Plain text of a lang string.
pub fn strip(html: &str) -> String {
    parse(html).plain()
}

fn attribute(tag_body: &str, name: &str) -> Option<String> {
    let lower = tag_body.to_ascii_lowercase();
    let at = lower.find(&format!("{name}="))? + name.len() + 1;
    let value = &tag_body[at..];
    let mut chars = value.chars();
    let quote = chars.next()?;
    if quote == '"' || quote == '\'' {
        let inner = &value[1..];
        let end = inner.find(quote)?;
        Some(decode_entities(&inner[..end]))
    } else {
        let end = value.find(char::is_whitespace).unwrap_or(value.len());
        Some(decode_entities(&value[..end]))
    }
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    text.replace("&nbsp;", "\u{a0}")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// Renders rich text. Links open in the system browser. Inherits colour,
/// size and alignment from the parent.
pub fn render(id: impl Into<gpui::ElementId>, rich: &RichText) -> AnyElement {
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut link_ranges: Vec<Range<usize>> = Vec::new();
    let mut link_urls: Vec<String> = Vec::new();

    for segment in &rich.segments {
        let range = text.len()..text.len() + segment.text.len();
        text.push_str(&segment.text);
        let mut style = HighlightStyle::default();
        let mut styled = false;
        if segment.bold {
            style.font_weight = Some(FontWeight::BOLD);
            styled = true;
        }
        if segment.italic {
            style.font_style = Some(FontStyle::Italic);
            styled = true;
        }
        if let Some(url) = &segment.link {
            style.color = Some(theme::link());
            style.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(theme::link()),
                wavy: false,
            });
            styled = true;
            link_ranges.push(range.clone());
            link_urls.push(url.clone());
        }
        if styled {
            highlights.push((range, style));
        }
    }

    let styled = StyledText::new(text).with_highlights(highlights);
    if link_ranges.is_empty() {
        return styled.into_any_element();
    }
    InteractiveText::new(id, styled)
        .on_click(
            link_ranges,
            move |index, _window: &mut Window, cx: &mut App| {
                if let Some(url) = link_urls.get(index) {
                    cx.open_url(url);
                }
            },
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn br_and_strong() {
        let rich = parse("Для <strong>bin/java</strong>.<br><br>Далее");
        assert_eq!(rich.plain(), "Для bin/java.\n\nДалее");
        assert!(rich.segments.iter().any(|s| s.bold && s.text == "bin/java"));
    }

    #[test]
    fn link_and_em() {
        let rich = parse(r#"см. <a href="https://x.y/a?b=1&amp;c=2">гайд</a> и <em>-Xmx</em>"#);
        let link = rich.segments.iter().find(|s| s.link.is_some()).unwrap();
        assert_eq!(link.text, "гайд");
        assert_eq!(link.link.as_deref(), Some("https://x.y/a?b=1&c=2"));
        assert!(rich.segments.iter().any(|s| s.italic && s.text == "-Xmx"));
    }

    #[test]
    fn unknown_tags_dropped_and_stray_lt_kept() {
        assert_eq!(strip(r#"A<span style="x">B</span>"#), "AB");
        assert_eq!(strip("1 < 2"), "1 < 2");
    }
}
