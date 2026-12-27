//! Rich (word-timed) LRC parsing: `WindowsRichLyrics.parse` from
//! `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsRichLyrics.kt`.
//!
//! The structure follows the Kotlin original line by line; regexes spell out the JVM's
//! ASCII-only `\d`/`\s`, its line-terminator-free `.` and Kotlin's `IGNORE_CASE`
//! (see `jvm.rs`).

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::jvm;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimedLyricWord {
    pub text: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub trailing_space: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RichLyricLine {
    pub start_ms: i64,
    pub text: String,
    pub words: Vec<TimedLyricWord>,
    pub agent: Option<String>,
    pub is_background: bool,
    pub end_ms: Option<i64>,
}

impl RichLyricLine {
    fn plain(start_ms: i64, text: String) -> Self {
        Self {
            start_ms,
            text,
            words: Vec::new(),
            agent: None,
            is_background: false,
            end_ms: None,
        }
    }
}

/// Java `.`: any char but a line terminator.
const DOT: &str = r"[^\n\r\x{85}\x{2028}\x{2029}]";
/// Java `\s` (ASCII only).
const SPACE: &str = r"[\t\n\x0B\x0C\r ]";

fn regex(pattern: &str) -> Regex {
    // INFALLIBLE: every pattern is a constant of this file, covered by the tests below.
    Regex::new(pattern).expect("constant regex")
}

static LINE_TIME: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"^\[([0-9]{{1,3}}):([0-9]{{2}})[.:]([0-9]{{2,3}})\]({DOT}*)$"
    ))
});
static INLINE_WORD: LazyLock<Regex> =
    LazyLock::new(|| regex(r"<([0-9]{1,3}):([0-9]{2})[.:]([0-9]{2,3})>([^<]*)"));
static METADATA: LazyLock<Regex> = LazyLock::new(|| {
    let keys = ["ar", "ti", "al", "by", "offset", "length"]
        .map(jvm::ignore_case)
        .join("|");
    regex(&format!(r"^\[(?:{keys}):"))
});
static AGENT_MARKER: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!(r"\{{{}:([^}}]+)\}}", jvm::ignore_case("agent"))));
static BACKGROUND_MARKER: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!(r"\{{{}\}}", jvm::ignore_case("bg"))));
static PAX_AGENT: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"^({}[0-9]+):{SPACE}*({DOT}*)$",
        jvm::ignore_case("v")
    ))
});
static PAX_BACKGROUND: LazyLock<Regex> = LazyLock::new(|| {
    regex(&format!(
        r"^\[{}:{SPACE}*({DOT}*)\]$",
        jvm::ignore_case("bg")
    ))
});
static WHITESPACE_RUN: LazyLock<Regex> = LazyLock::new(|| regex(&format!("{SPACE}+")));
static BRACKET_ONLY_LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\[[^\]]*\]$"));

pub fn parse(raw: &str) -> Vec<RichLyricLine> {
    if jvm::is_blank(raw) {
        return Vec::new();
    }
    let source: Vec<&str> = jvm::lines(raw)
        .into_iter()
        .map(jvm::trim)
        .filter(|line| !jvm::is_blank(line))
        .collect();
    let mut result: Vec<RichLyricLine> = Vec::new();
    let mut last_non_background_agent: Option<String> = None;
    // BetterLyrics emits {bg} only on the first row of a consecutive background-vocal run.
    // Following rows remain background lyrics until an explicit agent row starts the next
    // main-vocal run.
    let mut background_run_active = false;
    let mut index = 0;
    while index < source.len() {
        let line = source[index];
        if METADATA.is_match(line) {
            index += 1;
            continue;
        }
        // Paxsenix multi-person eLRC: a standalone [bg: <time>text...] row.
        if let Some(background) = PAX_BACKGROUND.captures(line) {
            let bg_content = &background[1];
            let mut bg_words = parse_inline_words(bg_content);
            let bg_text = if !bg_words.is_empty() {
                bg_words = apply_source_spacing(bg_words, &inline_text(bg_content));
                jvm::trim(&joined_text(&bg_words)).to_string()
            } else {
                jvm::trim(&INLINE_WORD.replace_all(bg_content, "")).to_string()
            };
            let bg_words = strip_background_parentheses(bg_words);
            let bg_text = jvm::trim(jvm::remove_surrounding(&bg_text, "(", ")")).to_string();
            let bg_start = bg_words.iter().map(|w| w.start_ms).min().unwrap_or(0);
            if !jvm::is_blank(&bg_text) && bg_start > 0 {
                let end_ms = bg_words.iter().map(|w| w.end_ms).max();
                let agent = last_non_background_agent
                    .clone()
                    .unwrap_or_else(|| "v1".to_string());
                result.push(RichLyricLine {
                    start_ms: bg_start,
                    text: bg_text,
                    words: bg_words,
                    agent: Some(agent),
                    is_background: true,
                    end_ms,
                });
            }
            background_run_active = true;
            index += 1;
            continue;
        }
        let Some(time) = LINE_TIME.captures(line) else {
            index += 1;
            continue;
        };
        let start = timestamp_ms(&time[1], &time[2], &time[3]);
        let mut content = jvm::trim(time.get(4).map_or("", |m| m.as_str())).to_string();
        let raw_content = content.clone();
        // Providers may emit both markers in a row: parse their roles independently so
        // {bg} can never be mistaken for v1/v2 text.
        let inline_background = BACKGROUND_MARKER
            .find(&content)
            .map(|m| (m.start(), m.len()));
        let background_marker_index = inline_background.map(|(at, _)| at);
        let main_before_background = match background_marker_index {
            Some(at) if at > 0 => {
                jvm::trim(&AGENT_MARKER.replace_all(&content[..at], "")).to_string()
            }
            _ => String::new(),
        };
        // {agent:v2}main words {bg}(backing words) in one LRC record: two render rows.
        let has_inline_background = !jvm::is_blank(&main_before_background);
        let mut agent: Option<String> = AGENT_MARKER.captures(&content).map(|c| c[1].to_string());
        content = {
            let without_agent = AGENT_MARKER.replace_all(&content, "");
            jvm::trim(&BACKGROUND_MARKER.replace_all(&without_agent, "")).to_string()
        };
        // elrcMultiPerson has the equivalent metadata as v1:/v2:.
        if let Some(pax) = PAX_AGENT.captures(&content) {
            agent = Some(pax[1].to_ascii_lowercase());
            content = pax[2].to_string();
        }
        let has_explicit_agent = agent.as_deref().is_some_and(|a| !jvm::is_blank(a));
        let is_background = if has_inline_background {
            false
        } else if inline_background.is_some() {
            true
        } else if has_explicit_agent {
            false
        } else {
            background_run_active
        };
        let mut words = parse_inline_words(&content);
        if !words.is_empty() {
            words = apply_source_spacing(words, &inline_text(&content));
            content = jvm::trim(&joined_text(&words)).to_string();
        } else if index + 1 < source.len()
            && source[index + 1].starts_with('<')
            && source[index + 1].ends_with('>')
        {
            index += 1;
            words = apply_source_spacing(parse_serialized_words(source[index]), &content);
        }
        if is_background {
            words = strip_background_parentheses(words);
            content = jvm::trim(jvm::remove_surrounding(&content, "(", ")")).to_string();
        }
        if !is_background && has_explicit_agent {
            last_non_background_agent.clone_from(&agent);
        }
        let line_end_ms = words.iter().map(|w| w.end_ms).max();
        if words.len() <= 1 {
            words = Vec::new();
        }
        if !jvm::is_blank(&content) {
            // {bg} is the only source of a background/sub-lyric. Parentheses are ordinary
            // v1/v2 text and must wrap inside their own row.
            let resolved_agent = agent.clone().or_else(|| last_non_background_agent.clone());
            match inline_background {
                Some((marker_at, marker_len)) if has_inline_background => {
                    let raw_background = {
                        let after = &raw_content[marker_at + marker_len..];
                        let without_agent = AGENT_MARKER.replace_all(after, "");
                        jvm::trim(&BACKGROUND_MARKER.replace_all(&without_agent, "")).to_string()
                    };
                    let main_token_count = WHITESPACE_RUN
                        .split(&main_before_background)
                        .filter(|token| !jvm::is_blank(token))
                        .count();
                    let take = main_token_count.min(words.len());
                    let main_words = words[..take].to_vec();
                    let background_words = strip_background_parentheses(words[take..].to_vec());
                    let background_text =
                        jvm::trim(jvm::remove_surrounding(&raw_background, "(", ")")).to_string();
                    if !jvm::is_blank(&main_before_background) {
                        result.push(RichLyricLine {
                            start_ms: start,
                            text: main_before_background.clone(),
                            words: main_words,
                            agent: resolved_agent.clone(),
                            is_background: false,
                            end_ms: line_end_ms,
                        });
                    }
                    if !jvm::is_blank(&background_text) {
                        let bg_start = background_words
                            .iter()
                            .map(|w| w.start_ms)
                            .min()
                            .unwrap_or(start);
                        let end_ms = background_words.iter().map(|w| w.end_ms).max();
                        result.push(RichLyricLine {
                            start_ms: bg_start,
                            text: background_text,
                            words: background_words,
                            agent: resolved_agent,
                            is_background: true,
                            end_ms,
                        });
                    }
                }
                _ => result.push(RichLyricLine {
                    start_ms: start,
                    text: content,
                    words,
                    agent: resolved_agent,
                    is_background,
                    end_ms: line_end_ms,
                }),
            }
        }
        background_run_active = if has_inline_background || is_background {
            true
        } else if has_explicit_agent {
            false
        } else {
            background_run_active
        };
        index += 1;
    }
    if !result.is_empty() {
        result.sort_by_key(|line| line.start_ms);
        return result;
    }
    source
        .into_iter()
        .filter(|line| !METADATA.is_match(line) && !BRACKET_ONLY_LINE.is_match(line))
        .enumerate()
        .map(|(plain_index, text)| {
            RichLyricLine::plain(plain_index as i64 * 3_000, text.to_string())
        })
        .collect()
}

/// The texts of every inline word match, joined (`inlineWord.findAll(..).joinToString("")`).
fn inline_text(content: &str) -> String {
    INLINE_WORD
        .captures_iter(content)
        .map(|c| c.get(4).map_or("", |m| m.as_str()).to_string())
        .collect()
}

/// `words.joinToString("") { it.text + if (it.trailingSpace) " " else "" }`.
fn joined_text(words: &[TimedLyricWord]) -> String {
    words
        .iter()
        .map(|w| {
            if w.trailing_space {
                format!("{} ", w.text)
            } else {
                w.text.clone()
            }
        })
        .collect()
}

fn parse_inline_words(content: &str) -> Vec<TimedLyricWord> {
    let matches: Vec<_> = INLINE_WORD.captures_iter(content).collect();
    let starts: Vec<i64> = matches
        .iter()
        .map(|m| timestamp_ms(&m[1], &m[2], &m[3]))
        .collect();
    matches
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let text = m.get(4).map_or("", |g| g.as_str());
            let start = starts[index];
            let next_start = starts
                .get(index + 1)
                .copied()
                .unwrap_or(start.wrapping_add(800));
            TimedLyricWord {
                text: jvm::trim(text).to_string(),
                start_ms: start,
                end_ms: next_start.max(start.wrapping_add(40)),
                trailing_space: text.chars().last().is_some_and(jvm::is_whitespace),
            }
        })
        .filter(|word| !jvm::is_blank(&word.text))
        .collect()
}

fn strip_background_parentheses(words: Vec<TimedLyricWord>) -> Vec<TimedLyricWord> {
    let last = words.len().saturating_sub(1);
    words
        .into_iter()
        .enumerate()
        .map(|(index, mut word)| {
            let mut text = word.text.as_str();
            if index == 0 {
                text = text.strip_prefix('(').unwrap_or(text);
            }
            if index == last {
                text = text.strip_suffix(')').unwrap_or(text);
            }
            word.text = jvm::trim(text).to_string();
            word
        })
        .filter(|word| !jvm::is_blank(&word.text))
        .collect()
}

/// `<text:start:end|text:start:end|...>`, times in seconds.
fn parse_serialized_words(value: &str) -> Vec<TimedLyricWord> {
    let value = value.strip_prefix('<').unwrap_or(value);
    let value = value.strip_suffix('>').unwrap_or(value);
    value
        .split('|')
        .filter_map(|encoded| {
            let last_colon = encoded.rfind(':')?;
            let previous_colon = encoded[..last_colon].rfind(':')?;
            if last_colon == 0 || previous_colon == 0 {
                return None;
            }
            let raw_text = &encoded[..previous_colon];
            let start = seconds_to_ms(jvm::to_double_or_null(
                &encoded[previous_colon + 1..last_colon],
            )?);
            let end = jvm::to_double_or_null(&encoded[last_colon + 1..])
                .map(seconds_to_ms)
                .unwrap_or(start.wrapping_add(500));
            Some(TimedLyricWord {
                text: jvm::trim(raw_text).to_string(),
                start_ms: start,
                end_ms: end.max(start.wrapping_add(40)),
                trailing_space: raw_text.chars().last().is_some_and(jvm::is_whitespace),
            })
        })
        .collect()
}

/// Kotlin `(seconds * 1000).toLong()`: saturating, NaN to 0 (as Rust's `as`).
fn seconds_to_ms(seconds: f64) -> i64 {
    (seconds * 1000.0) as i64
}

/// Timing payloads commonly omit whitespace because the timestamps are attached to each
/// token. Recover the original word boundaries from the line text: a boundary after "hel"
/// is not a space in "hello", while one after "hello" is a real space in "hello world".
/// Positions are UTF-16 code units, as in Kotlin.
fn apply_source_spacing(words: Vec<TimedLyricWord>, source_text: &str) -> Vec<TimedLyricWord> {
    if words.is_empty() {
        return words;
    }
    let source: Vec<u16> = source_text.encode_utf16().collect();
    let texts: Vec<Vec<u16>> = words
        .iter()
        .map(|w| w.text.encode_utf16().collect())
        .collect();
    let last = words.len() - 1;
    let mut cursor = 0;
    words
        .into_iter()
        .enumerate()
        .map(|(index, mut word)| {
            let word_start = jvm::index_of_u16(&source, &texts[index], cursor).unwrap_or(cursor);
            let word_end = (word_start + texts[index].len()).min(source.len());
            let next_start = texts
                .get(index + 1)
                .and_then(|next| jvm::index_of_u16(&source, next, word_end));
            let has_source_space = next_start.map(|next| {
                source[word_end..next]
                    .iter()
                    .copied()
                    .any(jvm::is_whitespace_u16)
            });
            cursor = word_end;
            word.trailing_space = index < last && has_source_space.unwrap_or(word.trailing_space);
            word
        })
        .collect()
}

fn timestamp_ms(minutes: &str, seconds: &str, fraction: &str) -> i64 {
    let fraction_ms = fraction
        .parse::<i64>()
        .map(|value| {
            if fraction.len() == 2 {
                value * 10
            } else {
                value
            }
        })
        .unwrap_or(0);
    minutes.parse::<i64>().unwrap_or(0) * 60_000
        + seconds.parse::<i64>().unwrap_or(0) * 1_000
        + fraction_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[RichLyricLine]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn regexes_compile() {
        for re in [
            &LINE_TIME,
            &INLINE_WORD,
            &METADATA,
            &AGENT_MARKER,
            &BACKGROUND_MARKER,
            &PAX_AGENT,
            &PAX_BACKGROUND,
            &WHITESPACE_RUN,
            &BRACKET_ONLY_LINE,
        ] {
            assert!(!re.as_str().is_empty());
        }
    }

    #[test]
    fn enhanced_word_timings() {
        let lines = parse("[00:10.00]{agent:v1}hello world\n<hello:10.0:10.5|world:10.5:11.2>");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].start_ms, 10_000);
        assert_eq!(lines[0].text, "hello world");
        assert_eq!(lines[0].words[1].start_ms, 10_500);
        assert_eq!(lines[0].agent.as_deref(), Some("v1"));
    }

    #[test]
    fn background_run_until_agent() {
        let source = "[00:25.59]{agent:v2}Serve a lil' sass\n\
            <Serve:25.59:25.80|a:25.80:25.95|lil':25.95:26.10|sass:26.10:26.30>\n\
            [00:26.49]{bg}(Yes)\n<(Yes):26.49:26.82>\n\
            [00:28.40](Okay! Okay!)\n<(Okay!:28.40:28.90|Okay!):28.90:29.40>\n\
            [00:30.30]{agent:v1}Got the front row";
        let lines = parse(source);
        assert_eq!(
            lines.iter().map(|l| l.is_background).collect::<Vec<_>>(),
            [false, true, true, false]
        );
        assert_eq!(
            texts(&lines),
            [
                "Serve a lil' sass",
                "Yes",
                "Okay! Okay!",
                "Got the front row"
            ]
        );
        assert_eq!(lines[1].agent.as_deref(), Some("v2"));
    }

    #[test]
    fn metadata_matches_like_kotlin_ignore_case() {
        assert!(METADATA.is_match("[t\u{130}:x]"));
        assert!(METADATA.is_match("[t\u{131}:x]"));
        assert!(METADATA.is_match("[off\u{17F}et:x]"));
        assert!(!METADATA.is_match("[tj:x]"));
    }

    #[test]
    fn plain_text_fallback() {
        let lines = parse("one\n[Chorus]\ntwo");
        assert_eq!(texts(&lines), ["one", "two"]);
        assert_eq!(lines[1].start_ms, 3_000);
    }

    #[test]
    fn line_separator_breaks_a_timed_line() {
        assert_eq!(parse("[00:01.00]a\u{2028}b")[0].start_ms, 0);
    }
}
