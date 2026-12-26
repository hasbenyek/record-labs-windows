//! Plain `[mm:ss.xx]` LRC parser, ported from `WindowsMusicRepository.parseLrc`
//! (`shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsMusicRepository.kt`).

use serde::Serialize;

use crate::jvm;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub start_ms: i64,
    pub text: String,
}

/// Parses plain LRC lines (`[mm:ss.xx]text`) identically to Kotlin's `parseLrc`.
pub fn parse_plain_lrc(raw: &str) -> Vec<LyricLine> {
    jvm::lines(raw)
        .into_iter()
        .filter_map(|line| {
            let after_open = line.split_once('[').map_or("", |(_, rest)| rest);
            let timestamp = after_open.split_once(']').map_or("", |(ts, _)| ts);
            let after_close = line.split_once(']').map_or("", |(_, rest)| rest);
            let text = jvm::trim(after_close);
            if jvm::is_blank(timestamp) || jvm::is_blank(text) {
                return None;
            }
            let (min_part, sec_part) = match timestamp.split_once(':') {
                Some((m, s)) => (m, s),
                None => (timestamp, timestamp),
            };
            let minutes = min_part.parse::<i64>().unwrap_or(0);
            let seconds = jvm::to_double_or_null(sec_part).unwrap_or(0.0);
            let start_ms = ((minutes.wrapping_mul(60_000) as f64) + seconds * 1000.0) as i64;
            Some(LyricLine {
                start_ms,
                text: text.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_edge_lrc() {
        let lines = parse_plain_lrc("[ar:Artist]\n[01:02.50]Hello\n[00:00.25]  World  \n[bad]\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            LyricLine {
                start_ms: 62_500,
                text: "Hello".into()
            }
        );
        assert_eq!(
            lines[1],
            LyricLine {
                start_ms: 250,
                text: "World".into()
            }
        );
    }
}
