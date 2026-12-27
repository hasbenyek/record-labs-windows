//! Music video timed-text cue parser (`json3`, `srv3`, legacy XML),
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/MusicVideoCaptions.kt`.

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicVideoCaptionCue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

fn compile_regex(pattern: &str) -> Regex {
    // INFALLIBLE: constant regexes compiled once and covered by tests.
    Regex::new(pattern).expect("constant regex")
}

static SRV3_PARAGRAPH: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"(?s)<p\b([^>]*)>(.*?)</p>"));
static LEGACY_TEXT: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"(?s)<text\b([^>]*)>(.*?)</text>"));
static TAG: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"</?[A-Za-z][^>]*>"));
static BREAK: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"(?i)<br[\t\n\x0B\f\r ]*/?>"));
static NUMERIC_ENTITY: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"&#(x?)([0-9a-fA-F]+);"));

fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let pattern = format!(r#"\b{name}[\t\n\x0B\f\r ]*=[\t\n\x0B\f\r ]*"([^"]*)""#);
    let re = Regex::new(&pattern).ok()?;
    re.captures(attributes)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str())
}

fn code_point_text(code: u32) -> Option<String> {
    if code > 0x10_FFFF || (0xD800..=0xDFFF).contains(&code) {
        None
    } else {
        char::from_u32(code).map(|c| c.to_string())
    }
}

fn decode_entities(text: &str) -> String {
    let numeric_decoded = NUMERIC_ENTITY.replace_all(text, |caps: &Captures<'_>| {
        let hex = caps.get(1).is_some_and(|m| !m.as_str().is_empty());
        let digits = caps.get(2).map_or("", |m| m.as_str());
        let radix = if hex { 16 } else { 10 };
        i32::from_str_radix(digits, radix)
            .ok()
            .and_then(|v| {
                if v < 0 {
                    None
                } else {
                    code_point_text(v as u32)
                }
            })
            .unwrap_or_else(|| caps.get(0).map_or("", |m| m.as_str()).to_string())
    });
    numeric_decoded
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

fn clean_caption_text(raw: &str) -> String {
    let with_breaks = BREAK.replace_all(raw, "\n");
    let without_tags = TAG.replace_all(&with_breaks, "");
    let decoded = decode_entities(&without_tags);
    rl_jvm::lines(&decoded)
        .into_iter()
        .map(rl_jvm::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn json_primitive_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => Some("null".to_string()),
        _ => None,
    }
}

/// Parses YouTube timed text (`json3`, `srv3`, and legacy XML `<text>`), returning
/// non-blank positive-duration cues sorted by `start_ms`.
pub fn parse_caption_cues(body: &str) -> Vec<MusicVideoCaptionCue> {
    let trimmed = body.trim_start_matches(rl_jvm::is_whitespace);
    let mut cues: Vec<MusicVideoCaptionCue> = if trimmed.starts_with('{') {
        let mut parsed = Vec::new();
        if let Ok(Value::Object(root)) = serde_json::from_str::<Value>(trimmed)
            && let Some(Value::Array(events)) = root.get("events")
        {
            for event in events {
                let Some(obj) = event.as_object() else {
                    continue;
                };
                let Some(start) = obj
                    .get("tStartMs")
                    .and_then(json_primitive_text)
                    .and_then(|s| s.parse::<i64>().ok())
                else {
                    continue;
                };
                let duration = obj
                    .get("dDurationMs")
                    .and_then(json_primitive_text)
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                let Some(Value::Array(segs)) = obj.get("segs") else {
                    continue;
                };
                let mut text = String::new();
                for seg in segs {
                    if let Some(s) = seg
                        .as_object()
                        .and_then(|o| o.get("utf8"))
                        .and_then(json_primitive_text)
                    {
                        text.push_str(&s);
                    }
                }
                parsed.push(MusicVideoCaptionCue {
                    start_ms: start,
                    end_ms: start.wrapping_add(duration),
                    text: clean_caption_text(&text),
                });
            }
        }
        parsed
    } else if SRV3_PARAGRAPH.is_match(body) {
        SRV3_PARAGRAPH
            .captures_iter(body)
            .filter_map(|caps| {
                let attrs = caps.get(1)?.as_str();
                let start = attribute(attrs, "t")?.parse::<i64>().ok()?;
                let duration = attribute(attrs, "d")
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(0);
                let inner = caps.get(2)?.as_str();
                Some(MusicVideoCaptionCue {
                    start_ms: start,
                    end_ms: start.wrapping_add(duration),
                    text: clean_caption_text(inner),
                })
            })
            .collect()
    } else {
        LEGACY_TEXT
            .captures_iter(body)
            .filter_map(|caps| {
                let attrs = caps.get(1)?.as_str();
                let start = rl_jvm::to_double_or_null(attribute(attrs, "start")?)?;
                let duration = attribute(attrs, "dur")
                    .and_then(rl_jvm::to_double_or_null)
                    .unwrap_or(0.0);
                let inner = caps.get(2)?.as_str();
                let once = decode_entities(inner);
                Some(MusicVideoCaptionCue {
                    start_ms: (start * 1000.0) as i64,
                    end_ms: ((start + duration) * 1000.0) as i64,
                    text: clean_caption_text(&once),
                })
            })
            .collect()
    };

    cues.retain(|cue| !rl_jvm::is_blank(&cue.text) && cue.end_ms > cue.start_ms);
    cues.sort_by_key(|cue| cue.start_ms);
    cues
}

/// Returns the active caption text at `position_ms` (joining up to 4 overlapping cues),
/// or `None` if nothing is active.
pub fn text_at(cues: &[MusicVideoCaptionCue], position_ms: i64) -> Option<String> {
    if cues.is_empty() {
        return None;
    }
    let mut low = 0_usize;
    let mut high = cues.len() - 1;
    let mut found: Option<usize> = None;
    while low <= high {
        let mid = (low + high) >> 1;
        if cues[mid].start_ms <= position_ms {
            found = Some(mid);
            low = mid + 1;
        } else {
            let Some(next_high) = mid.checked_sub(1) else {
                break;
            };
            high = next_high;
        }
    }
    let found = found?;
    let mut showing = Vec::with_capacity(2);
    let mut idx = found;
    loop {
        if found - idx >= 4 {
            break;
        }
        let cue = &cues[idx];
        if position_ms < cue.end_ms {
            showing.insert(0, cue.text.as_str());
        }
        let Some(prev) = idx.checked_sub(1) else {
            break;
        };
        idx = prev;
    }
    if showing.is_empty() {
        None
    } else {
        Some(showing.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_double_escaped_and_preserves_heart() {
        let xml = r#"<transcript><text start="1.5" dur="2.0">&amp;lt;font&amp;gt;I &amp;lt;3 music&lt;br/&gt;line 2</text></transcript>"#;
        let cues = parse_caption_cues(xml);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].start_ms, 1500);
        assert_eq!(cues[0].end_ms, 3500);
        assert_eq!(cues[0].text, "<font>I <3 music\nline 2");
    }

    #[test]
    fn text_at_joins_overlapping() {
        let cues = vec![
            MusicVideoCaptionCue {
                start_ms: 1000,
                end_ms: 4000,
                text: "first".into(),
            },
            MusicVideoCaptionCue {
                start_ms: 2000,
                end_ms: 5000,
                text: "second".into(),
            },
        ];
        assert_eq!(text_at(&cues, 2500).as_deref(), Some("first\nsecond"));
    }
}
