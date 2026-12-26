//! Accent-stripped word-based search ranking and deduplication, ported from
//! `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/SearchRanking.kt`.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization as _;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
}

static MARKS: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: constant Unicode mark regex.
    Regex::new(r"\p{M}+").expect("constant regex")
});

static NON_WORD: LazyLock<Regex> = LazyLock::new(|| {
    // INFALLIBLE: constant Unicode non-letter/non-digit separator regex.
    Regex::new(r"[^\p{L}\p{N}]+").expect("constant regex")
});

/// Lower-case words of `text` without accents or punctuation (`"10:36"` -> `["10", "36"]`).
pub fn search_words(text: &str) -> Vec<String> {
    let nfd: String = text.nfd().collect();
    let stripped = MARKS.replace_all(&nfd, "");
    let lower = stripped.to_lowercase();
    NON_WORD
        .split(&lower)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn contains_all(haystack: &[String], needles: &[String]) -> bool {
    needles.iter().all(|n| haystack.contains(n))
}

/// Match score matching `songMatchScore` (`3`, `2`, `1`, or `0`).
pub fn song_match_score(query: &str, title: &str, artist: &str) -> i32 {
    let typed = search_words(query);
    if typed.is_empty() {
        return 0;
    }
    let title_words = search_words(title);
    let artist_words = search_words(artist);
    let typed_joined = typed.join(" ");
    let title_joined = title_words.join(" ");

    let mut title_then_artist = title_words.clone();
    title_then_artist.extend(artist_words.iter().cloned());

    let mut artist_then_title = artist_words;
    artist_then_title.extend(title_words.iter().cloned());

    if title_joined == typed_joined
        || typed_joined == title_then_artist.join(" ")
        || typed_joined == artist_then_title.join(" ")
        || (!title_words.is_empty()
            && contains_all(&title_then_artist, &typed)
            && contains_all(&typed, &title_words))
    {
        3
    } else if contains_all(&title_then_artist, &typed) {
        2
    } else if title_joined.starts_with(&typed_joined) {
        1
    } else {
        0
    }
}

/// Deduplicates by `id` then `(search_words(title), search_words(artist))`, and stably sorts
/// descending by [`song_match_score`].
pub fn rank_songs_for_query(query: &str, tracks: Vec<RankTrack>) -> Vec<RankTrack> {
    let mut seen_ids = HashSet::new();
    let mut seen_names: HashSet<(Vec<String>, Vec<String>)> = HashSet::new();
    let mut deduped = Vec::with_capacity(tracks.len());
    for track in tracks {
        if !seen_ids.insert(track.id.clone()) {
            continue;
        }
        let key = (search_words(&track.title), search_words(&track.artist));
        if !seen_names.insert(key) {
            continue;
        }
        deduped.push(track);
    }
    deduped.sort_by(|a, b| {
        let sa = song_match_score(query, &a.title, &a.artist);
        let sb = song_match_score(query, &b.title, &b.artist);
        sb.cmp(&sa)
    });
    deduped
}

pub fn search_name_matches(query: &str, name: &str) -> bool {
    let typed = search_words(query);
    !typed.is_empty() && typed == search_words(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_accents_and_ranks_exact_first() {
        let ranked = rank_songs_for_query(
            "cafe",
            vec![
                RankTrack {
                    id: "1".into(),
                    title: "Cafeteria".into(),
                    artist: "A".into(),
                },
                RankTrack {
                    id: "2".into(),
                    title: "Café".into(),
                    artist: "B".into(),
                },
                RankTrack {
                    id: "3".into(),
                    title: "Cafe".into(),
                    artist: "B".into(),
                },
            ],
        );
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].id, "2");
        assert_eq!(ranked[1].id, "1");
    }
}
