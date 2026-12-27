//! Platform-neutral domain models ported from `RecordLabsContracts.kt`.

use serde::{Deserialize, Serialize};

pub const UNKNOWN_ARTIST: &str = "Unknown artist";

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub streams: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub duration_ms: i64,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub music_video_type: Option<String>,
    #[serde(default)]
    pub is_official: bool,
    #[serde(default)]
    pub local_path: Option<String>,
}

impl Track {
    pub fn plays_as_is(&self) -> bool {
        self.is_official
            || self
                .music_video_type
                .as_deref()
                .is_some_and(|v| !rl_jvm::is_blank(v))
    }

    pub fn has_unknown_artist(&self) -> bool {
        if self.local_path.is_some() {
            return false;
        }
        let name = rl_jvm::trim(&self.artist);
        rl_jvm::is_blank(name)
            || is_placeholder_artist(name)
            || matches!(
                name.to_lowercase().as_str(),
                "song" | "video" | "lagu" | "single" | "episode" | "unknown artist"
            )
    }

    pub fn has_music_video(&self) -> bool {
        self.local_path.is_none()
            && matches!(
                self.music_video_type.as_deref(),
                Some(
                    "MUSIC_VIDEO_TYPE_OMV"
                        | "MUSIC_VIDEO_TYPE_UGC"
                        | "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC"
                )
            )
    }
}

pub fn is_placeholder_artist(artist: &str) -> bool {
    let trimmed = rl_jvm::trim(artist);
    trimmed.eq_ignore_ascii_case(UNKNOWN_ARTIST) || trimmed.eq_ignore_ascii_case("YouTube Music")
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CounterpartSegment {
    pub from_start_ms: i64,
    pub to_start_ms: i64,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackCounterpart {
    pub track: Track,
    #[serde(default)]
    pub segments: Vec<CounterpartSegment>,
}

impl TrackCounterpart {
    pub fn map_position(&self, position_ms: i64) -> i64 {
        if self.segments.is_empty() {
            return position_ms;
        }
        if let Some(inside) = self.segments.iter().find(|s| {
            position_ms >= s.from_start_ms && position_ms < s.from_start_ms + s.duration_ms
        }) {
            return inside.to_start_ms + (position_ms - inside.from_start_ms);
        }
        let mut before: Option<&CounterpartSegment> = None;
        for seg in &self.segments {
            if seg.from_start_ms <= position_ms
                && before.is_none_or(|prev| seg.from_start_ms > prev.from_start_ms)
            {
                before = Some(seg);
            }
        }
        if let Some(seg) = before {
            seg.to_start_ms + seg.duration_ms
        } else {
            self.segments
                .iter()
                .map(|s| s.to_start_ms)
                .min()
                .unwrap_or(position_ms)
        }
    }

    pub fn reversed(&self, current: Track) -> Self {
        Self {
            track: current,
            segments: self
                .segments
                .iter()
                .map(|s| CounterpartSegment {
                    from_start_ms: s.to_start_ms,
                    to_start_ms: s.from_start_ms,
                    duration_ms: s.duration_ms,
                })
                .collect(),
        }
    }
}

pub fn catalog_kind_for<F>(browse_id: Option<&str>, page_type: Option<&str>, fallback: F) -> String
where
    F: FnOnce() -> String,
{
    match page_type {
        Some("MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK") => "Album".to_string(),
        Some("MUSIC_PAGE_TYPE_PLAYLIST") => "Playlist".to_string(),
        Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL") => "Artist".to_string(),
        _ => match browse_id {
            None => fallback(),
            Some(id) if id.starts_with("MPRE") || id.starts_with("OLAK5uy_") => "Album".to_string(),
            Some(id)
                if id.starts_with("VL") || id.starts_with("RDCLAK") || id.starts_with("PL") =>
            {
                "Playlist".to_string()
            }
            Some(id) if id.starts_with("UC") => "Artist".to_string(),
            Some(_) => fallback(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterpart_maps_inside_and_between_segments() {
        let cp = TrackCounterpart {
            track: Track {
                id: "v1".into(),
                title: "Song".into(),
                artist: "Artist".into(),
                album: String::new(),
                streams: String::new(),
                artwork_url: None,
                duration_ms: 0,
                explicit: false,
                music_video_type: None,
                is_official: false,
                local_path: None,
            },
            segments: vec![
                CounterpartSegment {
                    from_start_ms: 5_000,
                    to_start_ms: 10_000,
                    duration_ms: 3_000,
                },
                CounterpartSegment {
                    from_start_ms: 10_000,
                    to_start_ms: 16_000,
                    duration_ms: 4_000,
                },
            ],
        };
        assert_eq!(cp.map_position(1_000), 10_000);
        assert_eq!(cp.map_position(6_500), 11_500);
        assert_eq!(cp.map_position(9_000), 13_000);
    }

    #[test]
    fn has_music_video_accepts_omv_ugc_and_official_source_music() {
        let mut tr = Track {
            id: "v1".into(),
            title: "Vid".into(),
            artist: "Art".into(),
            ..Track::default()
        };
        assert!(!tr.has_music_video());
        for mvt in [
            "MUSIC_VIDEO_TYPE_OMV",
            "MUSIC_VIDEO_TYPE_UGC",
            "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC",
        ] {
            tr.music_video_type = Some(mvt.into());
            assert!(
                tr.has_music_video(),
                "expected {mvt} to count as music video"
            );
        }
        for mvt in ["MUSIC_VIDEO_TYPE_ATV", "MUSIC_VIDEO_TYPE_PODCAST_EPISODE"] {
            tr.music_video_type = Some(mvt.into());
            assert!(
                !tr.has_music_video(),
                "expected {mvt} not to count as music video"
            );
        }
    }
}
