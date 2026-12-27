//! TTML (Apple Music style lyrics) to enhanced LRC conversion, ported from
//! `shared/src/jvmSharedMain/kotlin/com/recordlabs/desktop/data/TtmlLyrics.jvm.kt`
//! and `WindowsRichLyrics.kt`.

use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;
use roxmltree::{Document, Node};

use crate::TimedLyricWord;
use crate::jvm;

const TTM_NAMESPACE: &str = "http://www.w3.org/ns/ttml#metadata";

static WHITESPACE_RUN: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: constant ASCII whitespace pattern matching Java's `\s+`.
    Regex::new(r"[\t\n\x0B\x0C\r ]+").expect("constant regex")
});

/// Converts Apple Music TTML XML into enhanced LRC format (`ttmlToEnhancedLrc`).
/// Returns an empty string on malformed XML, matching Kotlin's `runCatching { ... }.getOrDefault("")`.
pub fn ttml_to_enhanced_lrc(ttml: &str) -> String {
    let Ok(doc) = Document::parse(ttml) else {
        return String::new();
    };
    let mut out = String::new();
    for paragraph in doc
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "p")
    {
        let paragraph_role = ttml_attribute(paragraph, "role");
        let paragraph_start = parse_time(&ttml_attribute(paragraph, "begin"));
        let agent_value = ttml_attribute(paragraph, "agent");

        if paragraph_role == "x-bg" {
            let mut background_words = Vec::new();
            collect_timed_spans(paragraph, &mut background_words, true);
            let background_text = timed_text(&node_text_content(paragraph), &background_words);
            let background_start = background_words
                .iter()
                .map(|w| w.start_ms)
                .min()
                .or_else(|| (paragraph_start > 0).then_some(paragraph_start));
            if let Some(start) = background_start
                && !jvm::is_blank(&background_text)
            {
                append_enhanced_line(&mut out, start, "{bg}", &background_text, &background_words);
            }
            continue;
        }

        let mut main_words = Vec::new();
        collect_timed_spans(paragraph, &mut main_words, false);
        let main_source_raw = text_excluding_background(paragraph);
        let main_source_text = jvm::trim(&main_source_raw);
        let main_text = timed_text(main_source_text, &main_words);
        let main_start = (paragraph_start > 0)
            .then_some(paragraph_start)
            .or_else(|| main_words.iter().map(|w| w.start_ms).min());
        if let Some(start) = main_start
            && !jvm::is_blank(&main_text)
        {
            let marker = if !jvm::is_blank(&agent_value) {
                let id = agent_value
                    .rsplit_once('#')
                    .map_or(agent_value.as_str(), |(_, after)| after);
                format!("{{agent:{id}}}")
            } else {
                String::new()
            };
            append_enhanced_line(&mut out, start, &marker, &main_text, &main_words);
        }

        let mut background_elements = Vec::new();
        collect_background_elements(paragraph, &mut background_elements);
        for background in background_elements {
            let mut background_words = Vec::new();
            collect_timed_spans(background, &mut background_words, true);
            let background_text = timed_text(&node_text_content(background), &background_words);
            let background_start = background_words
                .iter()
                .map(|w| w.start_ms)
                .min()
                .or_else(|| {
                    let t = parse_time(&ttml_attribute(background, "begin"));
                    (t > 0).then_some(t)
                })
                .or(main_start);
            if let Some(start) = background_start
                && !jvm::is_blank(&background_text)
            {
                append_enhanced_line(&mut out, start, "{bg}", &background_text, &background_words);
            }
        }
    }
    out
}

fn collect_timed_spans(
    element: Node<'_, '_>,
    target: &mut Vec<TimedLyricWord>,
    include_background: bool,
) {
    for child in element.children() {
        if !child.is_element() {
            continue;
        }
        let name = child.tag_name().name();
        let role = ttml_attribute(child, "role");
        let excluded =
            role == "x-translation" || role == "x-roman" || (role == "x-bg" && !include_background);
        if excluded {
            continue;
        }
        if name == "span" {
            let begin = parse_time(&ttml_attribute(child, "begin"));
            let end = parse_time(&ttml_attribute(child, "end"));
            let text = node_text_content(child);
            if begin > 0 && end > begin && !jvm::is_blank(&text) {
                let spaced = text.chars().last().is_some_and(jvm::is_whitespace)
                    || child.next_sibling().is_some_and(|next| {
                        node_text_content(next)
                            .chars()
                            .next()
                            .is_some_and(jvm::is_whitespace)
                    });
                target.push(TimedLyricWord {
                    text: jvm::trim(&text).to_string(),
                    start_ms: begin,
                    end_ms: end,
                    trailing_space: spaced,
                });
            } else {
                collect_timed_spans(child, target, include_background);
            }
        } else {
            collect_timed_spans(child, target, include_background);
        }
    }
}

fn collect_background_elements<'a, 'input>(
    element: Node<'a, 'input>,
    target: &mut Vec<Node<'a, 'input>>,
) {
    for child in element.children() {
        if !child.is_element() {
            continue;
        }
        if ttml_attribute(child, "role") == "x-bg" {
            target.push(child);
        } else {
            collect_background_elements(child, target);
        }
    }
}

fn text_excluding_background(element: Node<'_, '_>) -> String {
    let mut out = String::new();
    append_text_excluding_background(element, &mut out);
    out
}

fn append_text_excluding_background(element: Node<'_, '_>, out: &mut String) {
    for child in element.children() {
        if child.is_element() {
            let role = ttml_attribute(child, "role");
            if role != "x-bg" && role != "x-translation" && role != "x-roman" {
                append_text_excluding_background(child, out);
            }
        } else if child.is_text()
            && let Some(t) = child.text()
        {
            out.push_str(t);
        }
    }
}

fn node_text_content(node: Node<'_, '_>) -> String {
    if node.is_text() {
        return node.text().unwrap_or_default().to_string();
    }
    let mut out = String::new();
    for desc in node.descendants() {
        if desc.is_text()
            && let Some(t) = desc.text()
        {
            out.push_str(t);
        }
    }
    out
}

/// Extracts Apple Music `<iTunesMetadata><songwriters><songwriter>` credits from TTML XML.
pub fn extract_ttml_songwriters(ttml: &str) -> Vec<String> {
    let Ok(doc) = Document::parse(ttml) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("songwriter"))
    {
        let raw = node_text_content(node);
        let name = jvm::trim(&raw);
        if !jvm::is_blank(name)
            && !out
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(name))
        {
            out.push(name.to_string());
        }
    }
    out
}

fn ttml_attribute(element: Node<'_, '_>, name: &str) -> String {
    if let Some(attr) = element
        .attributes()
        .find(|a| a.namespace().is_none() && a.name() == name && !jvm::is_blank(a.value()))
    {
        return attr.value().to_string();
    }
    if let Some(attr) = element.attributes().find(|a| {
        a.namespace() == Some(TTM_NAMESPACE) && a.name() == name && !jvm::is_blank(a.value())
    }) {
        return attr.value().to_string();
    }
    if let Some(attr) = element
        .attributes()
        .find(|a| a.name() == name && !jvm::is_blank(a.value()))
    {
        return attr.value().to_string();
    }
    String::new()
}

fn append_enhanced_line(
    out: &mut String,
    start_ms: i64,
    marker: &str,
    text: &str,
    words: &[TimedLyricWord],
) {
    out.push_str(&format_lrc_time(start_ms));
    out.push_str(marker);
    out.push_str(jvm::trim(text));
    out.push('\n');
    if !words.is_empty() {
        out.push('<');
        for (index, word) in words.iter().enumerate() {
            if index > 0 {
                out.push('|');
            }
            out.push_str(&word.text);
            out.push(':');
            out.push_str(&jvm::format_java_double(word.start_ms as f64 / 1000.0));
            out.push(':');
            out.push_str(&jvm::format_java_double(word.end_ms as f64 / 1000.0));
        }
        out.push_str(">\n");
    }
}

fn timed_text(source: &str, words: &[TimedLyricWord]) -> String {
    let replaced = WHITESPACE_RUN.replace_all(source, " ");
    let clean_source = jvm::trim(&replaced);
    if words.is_empty() {
        return clean_source.to_string();
    }
    let mut word_text_raw = String::new();
    for word in words {
        word_text_raw.push_str(&word.text);
        if word.trailing_space {
            word_text_raw.push(' ');
        }
    }
    let word_text = jvm::trim(&word_text_raw);
    if WHITESPACE_RUN.replace_all(clean_source, "") == WHITESPACE_RUN.replace_all(word_text, "") {
        clean_source.to_string()
    } else {
        word_text.to_string()
    }
}

fn parse_time(value: &str) -> i64 {
    let clean = jvm::trim(value);
    if jvm::is_blank(clean) {
        return 0;
    }
    if let Some(num) = clean.strip_suffix("ms") {
        return jvm::to_double_or_null(num).map_or(0, |v| v as i64);
    }
    let seconds = if let Some(num) = clean.strip_suffix('s') {
        jvm::to_double_or_null(num)
    } else {
        let colon_count = clean.bytes().filter(|&b| b == b':').count();
        if colon_count == 2 {
            let mut parts = clean.split(':');
            let h = parts.next().and_then(jvm::to_double_or_null).unwrap_or(0.0);
            let m = parts.next().and_then(jvm::to_double_or_null).unwrap_or(0.0);
            let s = parts.next().and_then(jvm::to_double_or_null).unwrap_or(0.0);
            Some(h * 3600.0 + m * 60.0 + s)
        } else if colon_count >= 1 {
            let mut parts = clean.split(':');
            let m = parts.next().and_then(jvm::to_double_or_null).unwrap_or(0.0);
            let s = parts.next().and_then(jvm::to_double_or_null).unwrap_or(0.0);
            Some(m * 60.0 + s)
        } else {
            jvm::to_double_or_null(clean)
        }
    }
    .unwrap_or(0.0);
    (seconds * 1000.0) as i64
}

fn format_lrc_time(time_ms: i64) -> String {
    let mut s = String::new();
    // INFALLIBLE: writing formatted integers to a String cannot fail.
    let _ = write!(
        s,
        "[{:02}:{:02}.{:02}]",
        time_ms / 60_000,
        (time_ms / 1_000) % 60,
        (time_ms % 1_000) / 10
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_apple_ttml_with_agents_and_nested_bg() {
        let ttml = r#"
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body>
            <div>
              <p begin="00:10.00" end="00:12.00" ttm:agent="v1">
                <span begin="00:10.00" end="00:10.50">hello</span> <span begin="00:10.50" end="00:11.20">world</span>
                <span ttm:role="x-bg">
                  <span begin="00:11.20" end="00:11.80">(yeah)</span>
                </span>
              </p>
            </div>
          </body>
        </tt>"#;
        let elrc = ttml_to_enhanced_lrc(ttml);
        assert!(elrc.contains("[00:10.00]{agent:v1}hello world\n"));
        assert!(elrc.contains("<hello:10.0:10.5|world:10.5:11.2>\n"));
        assert!(elrc.contains("[00:11.20]{bg}(yeah)\n"));
        assert!(elrc.contains("<(yeah):11.2:11.8>\n"));
    }

    #[test]
    fn malformed_xml_returns_empty() {
        assert_eq!(ttml_to_enhanced_lrc("<tt><p>unclosed"), "");
    }

    #[test]
    fn extracts_itunes_songwriters_from_ttml_head() {
        let xml = r#"
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal">
          <head>
            <metadata>
              <iTunesMetadata xmlns="http://music.apple.com/lyric-ttml-internal">
                <songwriters>
                  <songwriter>Harry Styles</songwriter>
                  <songwriter>Kid Harpoon</songwriter>
                  <songwriter>Harry Styles</songwriter>
                </songwriters>
              </iTunesMetadata>
            </metadata>
          </head>
          <body><div><p begin="00:01.00">Test</p></div></body>
        </tt>"#;
        assert_eq!(
            extract_ttml_songwriters(xml),
            vec!["Harry Styles".to_string(), "Kid Harpoon".to_string()]
        );
    }
}
