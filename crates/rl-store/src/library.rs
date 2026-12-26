//! Library snapshot persistence, `mostPlayed`, `importLegacy`, and `mergeRemote`,
//! ported from `WindowsLibraryStore.kt` and `SearchHistoryStore.kt`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rl_core::models::{Track, UNKNOWN_ARTIST, is_placeholder_artist};
use serde::{Deserialize, Serialize};

use crate::storage::atomic_write;

pub const MIN_LISTEN_MS: i64 = 30_000;
pub const EVENT_RETENTION_MS: i64 = 1825 * 24 * 60 * 60 * 1000;
pub const MAX_EVENTS: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsPlaylist {
    pub name: String,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub browse_id: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_privacy")]
    pub privacy: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub collaborative: bool,
    #[serde(default)]
    pub remote_count: Option<i32>,
    #[serde(default)]
    pub linked_at_ms: i64,
    #[serde(default)]
    pub seen_on_account: bool,
    #[serde(default)]
    pub keep_local: bool,
    #[serde(default)]
    pub last_added_artwork: Option<String>,
    #[serde(default)]
    pub custom_cover: bool,
}

fn default_privacy() -> String {
    "PRIVATE".to_string()
}

impl WindowsPlaylist {
    pub fn sidebar_artwork(&self) -> Option<&str> {
        if self.custom_cover
            && let Some(url) = self.cover_url.as_deref()
        {
            return Some(url);
        }
        if let Some(url) = self.last_added_artwork.as_deref() {
            return Some(url);
        }
        if let Some(url) = self
            .tracks
            .iter()
            .rev()
            .find_map(|t| t.artwork_url.as_deref().filter(|u| !rl_jvm::is_blank(u)))
        {
            return Some(url);
        }
        self.cover_url.as_deref()
    }

    pub fn song_total(&self) -> usize {
        if self.browse_id.is_some() && self.tracks.is_empty() {
            self.remote_count.unwrap_or(0).max(0) as usize
        } else {
            self.tracks.len()
        }
    }

    pub fn is_liked_music(&self) -> bool {
        matches!(self.browse_id.as_deref(), Some("VLLM" | "LM"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsListenEvent {
    pub track_id: String,
    pub at_ms: i64,
    pub play_time_ms: i64,
    #[serde(default = "default_listen_source")]
    pub source: String,
    #[serde(default)]
    pub estimated: bool,
}

fn default_listen_source() -> String {
    "record_labs".to_string()
}

fn source_priority(source: &str) -> u8 {
    match source {
        "record_labs" => 3,
        "takeout" => 2,
        "ytm_history" => 1,
        _ => 0,
    }
}

fn looks_like_ytm_bucket_timestamp(at_ms: i64) -> bool {
    at_ms > 0 && at_ms % 60_000 == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsListenedTrack {
    pub track: Track,
    #[serde(default)]
    pub total_play_time_ms: i64,
    #[serde(default)]
    pub last_listened_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsSavedCollection {
    pub title: String,
    pub kind: String,
    pub browse_id: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub saved_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecognitionEntry {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    pub recognized_at_ms: i64,
    #[serde(default)]
    pub track: Option<Track>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsLibrarySnapshot {
    #[serde(default)]
    pub liked: Vec<Track>,
    #[serde(default)]
    pub history: Vec<Track>,
    #[serde(default)]
    pub playlists: Vec<WindowsPlaylist>,
    #[serde(default)]
    pub pinned: Vec<Track>,
    #[serde(default)]
    pub listened_tracks: Vec<WindowsListenedTrack>,
    #[serde(default)]
    pub listen_events: Vec<WindowsListenEvent>,
    #[serde(default)]
    pub saved_collections: Vec<WindowsSavedCollection>,
    #[serde(default)]
    pub recognitions: Vec<RecognitionEntry>,
}

impl WindowsLibrarySnapshot {
    /// Ranked most-played tracks (`WindowsLibraryStore.kt:123-147`).
    pub fn most_played(&self, limit: usize, since_ms: Option<i64>) -> Vec<Track> {
        let Some(cutoff) = since_ms else {
            let mut items: Vec<&WindowsListenedTrack> = self
                .listened_tracks
                .iter()
                .filter(|item| item.total_play_time_ms > 0)
                .collect();
            items.sort_by(|a, b| {
                b.total_play_time_ms
                    .cmp(&a.total_play_time_ms)
                    .then_with(|| b.last_listened_ms.cmp(&a.last_listened_ms))
            });
            return items
                .into_iter()
                .take(limit)
                .map(|item| item.track.clone())
                .collect();
        };

        let tracks: HashMap<&str, &Track> = self
            .listened_tracks
            .iter()
            .map(|lt| (lt.track.id.as_str(), &lt.track))
            .collect();

        let mut windows: Vec<(&str, i64, i64)> = Vec::new();
        let mut index_by_id: HashMap<&str, usize> = HashMap::new();
        for event in &self.listen_events {
            if event.at_ms <= cutoff {
                continue;
            }
            if let Some(&idx) = index_by_id.get(event.track_id.as_str()) {
                windows[idx].1 += event.play_time_ms;
                windows[idx].2 = windows[idx].2.max(event.at_ms);
            } else {
                index_by_id.insert(event.track_id.as_str(), windows.len());
                windows.push((event.track_id.as_str(), event.play_time_ms, event.at_ms));
            }
        }

        let mut matched: Vec<(&Track, i64, i64)> = windows
            .into_iter()
            .filter_map(|(id, play_time, last_ms)| {
                tracks.get(id).map(|&track| (track, play_time, last_ms))
            })
            .collect();
        matched.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
        matched
            .into_iter()
            .take(limit)
            .map(|(track, _, _)| track.clone())
            .collect()
    }

    pub fn with_artist_placeholder_renamed(mut self) -> Self {
        fn rename_track(t: &mut Track) {
            if is_placeholder_artist(&t.artist) && t.artist != UNKNOWN_ARTIST {
                t.artist = UNKNOWN_ARTIST.to_string();
            }
        }
        for t in &mut self.liked {
            rename_track(t);
        }
        for t in &mut self.history {
            rename_track(t);
        }
        for t in &mut self.pinned {
            rename_track(t);
        }
        for p in &mut self.playlists {
            for t in &mut p.tracks {
                rename_track(t);
            }
        }
        for lt in &mut self.listened_tracks {
            rename_track(&mut lt.track);
        }
        self
    }

    /// Merges remote YouTube Music liked tracks and playlists without discarding local-only data
    /// (`WindowsLibraryStore.kt:406-452`).
    pub fn merge_remote_at(
        &self,
        liked: &[Track],
        playlists: &[WindowsPlaylist],
        complete: bool,
        now_ms: i64,
    ) -> Self {
        let merged_liked = distinct_tracks_by_id(liked.iter().chain(self.liked.iter()).cloned());
        let account_playlists: Vec<&WindowsPlaylist> =
            playlists.iter().filter(|p| !p.is_liked_music()).collect();
        let remote_ids: HashSet<&str> = account_playlists
            .iter()
            .filter_map(|p| p.browse_id.as_deref())
            .collect();

        let mut local_only = Vec::new();
        for playlist in &self.playlists {
            if playlist.is_liked_music() {
                continue;
            }
            let Some(bid) = playlist.browse_id.as_deref() else {
                local_only.push(playlist.clone());
                continue;
            };
            if remote_ids.contains(bid) {
                continue;
            }
            if !complete {
                local_only.push(playlist.clone());
                continue;
            }
            if playlist.keep_local {
                if !playlist.tracks.is_empty() {
                    let mut copy = playlist.clone();
                    copy.browse_id = None;
                    copy.keep_local = false;
                    local_only.push(copy);
                }
                continue;
            }
            if !playlist.seen_on_account && now_ms - playlist.linked_at_ms < 10 * 60_000 {
                local_only.push(playlist.clone());
            }
        }

        let mut merged_remote = Vec::with_capacity(account_playlists.len());
        for remote in account_playlists {
            let existing = self
                .playlists
                .iter()
                .find(|p| p.browse_id == remote.browse_id);
            let tracks = distinct_tracks_by_id(
                remote
                    .tracks
                    .iter()
                    .chain(existing.into_iter().flat_map(|e| e.tracks.iter()))
                    .cloned(),
            );
            merged_remote.push(WindowsPlaylist {
                name: remote.name.clone(),
                tracks,
                browse_id: remote.browse_id.clone(),
                description: existing
                    .map(|e| e.description.clone())
                    .unwrap_or_else(|| remote.description.clone()),
                privacy: existing
                    .map(|e| e.privacy.clone())
                    .unwrap_or_else(|| remote.privacy.clone()),
                pinned: existing.is_some_and(|e| e.pinned),
                cover_url: remote
                    .cover_url
                    .clone()
                    .or_else(|| existing.and_then(|e| e.cover_url.clone())),
                collaborative: existing.is_some_and(|e| e.collaborative),
                remote_count: remote
                    .remote_count
                    .or_else(|| existing.and_then(|e| e.remote_count)),
                linked_at_ms: existing.map_or(0, |e| e.linked_at_ms),
                seen_on_account: true,
                keep_local: existing.is_some_and(|e| e.keep_local),
                last_added_artwork: existing.and_then(|e| e.last_added_artwork.clone()),
                custom_cover: existing.is_some_and(|e| e.custom_cover),
            });
        }

        let mut combined_playlists = local_only;
        combined_playlists.extend(merged_remote);
        Self {
            liked: merged_liked,
            history: self.history.clone(),
            playlists: combined_playlists,
            pinned: self.pinned.clone(),
            listened_tracks: self.listened_tracks.clone(),
            listen_events: self.listen_events.clone(),
            saved_collections: self.saved_collections.clone(),
            recognitions: self.recognitions.clone(),
        }
    }

    /// Merges streaming data (`liked`, `history`, `pinned`, `listened_tracks`,
    /// `listen_events`, `saved_collections`, `recognitions`, and local playlists)
    /// from a KMP or sibling Record Labs `library_snapshot.json` idempotently.
    pub fn merge_from_snapshot(&mut self, other: &WindowsLibrarySnapshot) -> bool {
        fn has_better_meta(candidate: &Track, current: &Track) -> bool {
            let cand_real = !is_placeholder_artist(&candidate.artist);
            let cur_real = !is_placeholder_artist(&current.artist);
            if cand_real != cur_real {
                return cand_real;
            }
            let cand_art = candidate
                .artwork_url
                .as_deref()
                .is_some_and(|u| !rl_jvm::is_blank(u));
            let cur_art = current
                .artwork_url
                .as_deref()
                .is_some_and(|u| !rl_jvm::is_blank(u));
            if cand_art != cur_art {
                return cand_art;
            }
            candidate.duration_ms > 0 && current.duration_ms <= 0
        }

        let before = self.clone();

        self.liked = distinct_tracks_by_id(self.liked.iter().chain(other.liked.iter()).cloned());
        self.history =
            distinct_tracks_by_id(self.history.iter().chain(other.history.iter()).cloned());
        if self.history.len() > 200 {
            self.history.truncate(200);
        }
        self.pinned = distinct_tracks_by_id(self.pinned.iter().chain(other.pinned.iter()).cloned());

        let mut seen_col: HashSet<String> = self
            .saved_collections
            .iter()
            .map(|c| c.browse_id.clone())
            .collect();
        for col in &other.saved_collections {
            if !rl_jvm::is_blank(&col.browse_id) && seen_col.insert(col.browse_id.clone()) {
                self.saved_collections.push(col.clone());
            }
        }

        let mut seen_rec: HashSet<String> =
            self.recognitions.iter().map(|r| r.id.clone()).collect();
        for rec in &other.recognitions {
            if seen_rec.insert(rec.id.clone()) {
                self.recognitions.push(rec.clone());
            }
        }
        self.recognitions
            .sort_by_key(|a| std::cmp::Reverse(a.recognized_at_ms));
        if self.recognitions.len() > 200 {
            self.recognitions.truncate(200);
        }

        fn norm_playlist_id(id: Option<&str>) -> Option<&str> {
            let raw = id.map(rl_jvm::trim).filter(|s| !rl_jvm::is_blank(s))?;
            Some(raw.strip_prefix("VL").unwrap_or(raw))
        }
        for pl in &other.playlists {
            if pl.is_liked_music() {
                continue;
            }
            let pl_bid = norm_playlist_id(pl.browse_id.as_deref());
            if let Some(cur) = self.playlists.iter_mut().find(|cur| {
                let cur_bid = norm_playlist_id(cur.browse_id.as_deref());
                (pl_bid.is_some() && cur_bid == pl_bid) || cur.name.eq_ignore_ascii_case(&pl.name)
            }) {
                cur.tracks =
                    distinct_tracks_by_id(cur.tracks.iter().chain(pl.tracks.iter()).cloned());
                if norm_playlist_id(cur.browse_id.as_deref()).is_none()
                    && norm_playlist_id(pl.browse_id.as_deref()).is_some()
                {
                    cur.browse_id = pl.browse_id.clone();
                }
                if rl_jvm::is_blank(&cur.description) && !rl_jvm::is_blank(&pl.description) {
                    cur.description = pl.description.clone();
                }
                if cur.cover_url.is_none() {
                    cur.cover_url = pl.cover_url.clone();
                }
                if cur.remote_count.is_none() {
                    cur.remote_count = pl.remote_count;
                }
                if cur.last_added_artwork.is_none() {
                    cur.last_added_artwork = pl.last_added_artwork.clone();
                }
                cur.pinned |= pl.pinned;
                cur.collaborative |= pl.collaborative;
                cur.seen_on_account |= pl.seen_on_account;
                cur.keep_local |= pl.keep_local;
                cur.custom_cover |= pl.custom_cover;
                cur.linked_at_ms = cur.linked_at_ms.max(pl.linked_at_ms);
            } else {
                self.playlists.push(pl.clone());
            }
        }

        // Deduplicate raw listening events by `(track_id, at_ms)`, preferring exact Record Labs/Takeout sources
        // while protecting minute-aligned `ytm_history` buckets from legacy snapshots lacking explicit source metadata.
        let mut event_map: HashMap<(String, i64), WindowsListenEvent> = HashMap::new();
        for ev in self.listen_events.iter().chain(other.listen_events.iter()) {
            let key = (ev.track_id.clone(), ev.at_ms);
            match event_map.get_mut(&key) {
                Some(existing) => {
                    existing.play_time_ms = existing.play_time_ms.max(ev.play_time_ms);
                    let bucket_ts = looks_like_ytm_bucket_timestamp(ev.at_ms);
                    if existing.source == "ytm_history"
                        && ev.source == "record_labs"
                        && (ev.estimated || bucket_ts)
                    {
                        // Preserve `ytm_history` attribution against legacy snapshots.
                    } else if existing.source == "record_labs"
                        && bucket_ts
                        && ev.source == "ytm_history"
                    {
                        existing.source = "ytm_history".to_string();
                        existing.estimated = true;
                    } else if source_priority(&ev.source) > source_priority(&existing.source) {
                        existing.source = ev.source.clone();
                        existing.estimated = ev.estimated;
                    }
                }
                None => {
                    event_map.insert(key, ev.clone());
                }
            }
        }
        let mut merged_events: Vec<WindowsListenEvent> = event_map.into_values().collect();
        merged_events.sort_by_key(|e| e.at_ms);
        if merged_events.len() > MAX_EVENTS {
            let drain = merged_events.len() - MAX_EVENTS;
            merged_events.drain(..drain);
        }
        let mut event_sums: HashMap<String, i64> = HashMap::new();
        for ev in &merged_events {
            *event_sums.entry(ev.track_id.clone()).or_insert(0) += ev.play_time_ms.max(0);
        }
        self.listen_events = merged_events;

        let mut listened_map: HashMap<String, WindowsListenedTrack> = HashMap::new();
        for item in self
            .listened_tracks
            .iter()
            .chain(other.listened_tracks.iter())
        {
            if rl_jvm::is_blank(&item.track.id) {
                continue;
            }
            match listened_map.get_mut(&item.track.id) {
                Some(cur) => {
                    if has_better_meta(&item.track, &cur.track) {
                        cur.track = item.track.clone();
                    }
                    cur.total_play_time_ms = cur.total_play_time_ms.max(item.total_play_time_ms);
                    cur.last_listened_ms = cur.last_listened_ms.max(item.last_listened_ms);
                }
                None => {
                    listened_map.insert(item.track.id.clone(), item.clone());
                }
            }
        }
        for (tid, item) in &mut listened_map {
            if let Some(&sum_ms) = event_sums.get(tid) {
                item.total_play_time_ms = item.total_play_time_ms.max(sum_ms);
            }
        }
        let mut merged_listened: Vec<WindowsListenedTrack> = listened_map.into_values().collect();
        merged_listened.sort_by_key(|a| std::cmp::Reverse(a.last_listened_ms));
        self.listened_tracks = merged_listened;

        before != *self
    }
}

fn distinct_tracks_by_id(iter: impl IntoIterator<Item = Track>) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for track in iter {
        if seen.insert(track.id.clone()) {
            out.push(track);
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct LibraryStore {
    file: PathBuf,
    state: WindowsLibrarySnapshot,
}

impl LibraryStore {
    pub fn load(storage_dir: &Path) -> Self {
        let file = storage_dir.join("library_snapshot.json");
        let mut state = fs::read_to_string(&file)
            .ok()
            .and_then(|raw| serde_json::from_str::<WindowsLibrarySnapshot>(&raw).ok())
            .map(WindowsLibrarySnapshot::with_artist_placeholder_renamed)
            .unwrap_or_default();
        // Ensure KMP/legacy VLLM ("Liked Music") stub playlists do not duplicate the Liked library view
        // while preserving any locally cached tracks in `state.liked`.
        let mut extra_liked = Vec::new();
        state.playlists.retain(|pl| {
            if pl.is_liked_music() {
                extra_liked.extend(pl.tracks.iter().cloned());
                false
            } else {
                true
            }
        });
        if !extra_liked.is_empty() {
            state.liked = distinct_tracks_by_id(state.liked.into_iter().chain(extra_liked));
        }
        Self { file, state }
    }

    pub fn snapshot(&self) -> &WindowsLibrarySnapshot {
        &self.state
    }

    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&self.state)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        atomic_write(&self.file, &bytes)
    }

    pub fn replace_with(&mut self, snapshot: WindowsLibrarySnapshot) {
        self.state = snapshot.with_artist_placeholder_renamed();
        let _ = self.save();
    }

    /// Settings > Privacy > Clear listening history: recently played and the
    /// listening stats (likes and playlists stay), like `WindowsLibraryStore.kt`.
    pub fn clear_listen_history(&mut self) {
        self.state.history.clear();
        self.state.listened_tracks.clear();
        self.state.listen_events.clear();
        let _ = self.save();
    }

    /// Queue > History Clear (`WindowsLibraryStore.clearRecentlyPlayed`).
    pub fn clear_recently_played(&mut self) {
        self.state.history.clear();
        let _ = self.save();
    }

    pub fn add_to_history(&mut self, track: Track, paused: bool) {
        if paused {
            return;
        }
        let mut next = Vec::with_capacity(100);
        next.push(track.clone());
        next.extend(
            self.state
                .history
                .iter()
                .filter(|t| t.id != track.id)
                .take(99)
                .cloned(),
        );
        self.state.history = next;
        let _ = self.save();
    }

    pub fn record_listen(
        &mut self,
        track: Track,
        play_time_ms: i64,
        at_ms: i64,
        min_listen_ms: i64,
        paused: bool,
    ) -> bool {
        if paused || play_time_ms < min_listen_ms || rl_jvm::is_blank(&track.id) {
            return false;
        }
        let prev_total = self
            .state
            .listened_tracks
            .iter()
            .find(|lt| lt.track.id == track.id)
            .map_or(0, |lt| lt.total_play_time_ms);
        let updated = WindowsListenedTrack {
            track: track.clone(),
            total_play_time_ms: prev_total + play_time_ms,
            last_listened_ms: at_ms,
        };
        let mut next_listened = Vec::with_capacity(self.state.listened_tracks.len() + 1);
        next_listened.push(updated);
        next_listened.extend(
            self.state
                .listened_tracks
                .iter()
                .filter(|lt| lt.track.id != track.id)
                .cloned(),
        );
        self.state.listened_tracks = next_listened;

        self.state.listen_events.push(WindowsListenEvent {
            track_id: track.id,
            at_ms,
            play_time_ms,
            source: "record_labs".to_string(),
            estimated: false,
        });
        let cutoff = at_ms - EVENT_RETENTION_MS;
        self.state
            .listen_events
            .retain(|e| e.at_ms > cutoff || e.source != "record_labs");
        if self.state.listen_events.len() > MAX_EVENTS {
            let drain = self.state.listen_events.len() - MAX_EVENTS;
            self.state.listen_events.drain(..drain);
        }
        let _ = self.save();
        true
    }

    pub fn toggle_liked(&mut self, track: Track) -> bool {
        let was_liked = self.state.liked.iter().any(|t| t.id == track.id);
        if was_liked {
            self.state.liked.retain(|t| t.id != track.id);
        } else {
            self.state.liked.insert(0, track);
        }
        let _ = self.save();
        !was_liked
    }

    pub fn toggle_pinned(&mut self, track: Track) -> bool {
        let was_pinned = self.state.pinned.iter().any(|t| t.id == track.id);
        if was_pinned {
            self.state.pinned.retain(|t| t.id != track.id);
        } else {
            self.state.pinned.insert(0, track);
        }
        let _ = self.save();
        !was_pinned
    }

    /// Merges pinned tracks received from another synced Record Labs device without
    /// duplicating existing pins, returning the count of newly inserted tracks.
    pub fn merge_pinned_tracks(&mut self, incoming: &[Track]) -> usize {
        if incoming.is_empty() {
            return 0;
        }
        let mut existing: HashSet<String> =
            self.state.pinned.iter().map(|t| t.id.clone()).collect();
        let mut added = 0_usize;
        for track in incoming {
            if !rl_jvm::is_blank(&track.id) && existing.insert(track.id.clone()) {
                self.state.pinned.push(track.clone());
                added += 1;
            }
        }
        if added > 0 {
            let _ = self.save();
        }
        added
    }

    pub fn is_saved_collection(&self, browse_id: &str) -> bool {
        self.state
            .saved_collections
            .iter()
            .any(|c| c.browse_id == browse_id)
    }

    pub fn toggle_saved_collection(&mut self, item: WindowsSavedCollection) -> bool {
        let was_saved = self.is_saved_collection(&item.browse_id);
        if was_saved {
            self.state
                .saved_collections
                .retain(|c| c.browse_id != item.browse_id);
        } else {
            self.state.saved_collections.insert(0, item);
        }
        let _ = self.save();
        !was_saved
    }

    pub fn unique_playlist_name(&self, base: &str) -> String {
        let trimmed = rl_jvm::trim(base);
        let stem = if rl_jvm::is_blank(trimmed) {
            "Imported playlist"
        } else {
            trimmed
        };
        if !self
            .state
            .playlists
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(stem))
        {
            return stem.to_string();
        }
        for n in 2..1000_usize {
            let candidate = format!("{stem} ({n})");
            if !self
                .state
                .playlists
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&candidate))
            {
                return candidate;
            }
        }
        format!("{stem} (copy)")
    }

    pub fn local_only_playlists(&self) -> Vec<WindowsPlaylist> {
        self.state
            .playlists
            .iter()
            .filter(|p| p.browse_id.is_none() && !p.is_liked_music())
            .cloned()
            .collect()
    }

    pub fn create_imported_playlist(&mut self, requested_name: &str, tracks: Vec<Track>) -> String {
        let final_name = self.unique_playlist_name(requested_name);
        self.state.playlists.push(WindowsPlaylist {
            name: final_name.clone(),
            tracks,
            browse_id: None,
            description: String::new(),
            privacy: "PRIVATE".into(),
            pinned: false,
            cover_url: None,
            collaborative: false,
            remote_count: None,
            linked_at_ms: 0,
            seen_on_account: false,
            keep_local: false,
            last_added_artwork: None,
            custom_cover: false,
        });
        let _ = self.save();
        final_name
    }

    pub fn update_playlist_meta(
        &mut self,
        original_name: &str,
        new_name: &str,
        description: &str,
        privacy: &str,
    ) -> Result<(), String> {
        let clean = rl_jvm::trim(new_name);
        if rl_jvm::is_blank(clean) {
            return Err("Enter a playlist title.".into());
        }
        if !original_name.eq_ignore_ascii_case(clean)
            && self
                .state
                .playlists
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(clean))
        {
            return Err(format!("There is already a playlist named \"{clean}\"."));
        }
        let Some(pl) = self
            .state
            .playlists
            .iter_mut()
            .find(|p| p.name == original_name)
        else {
            return Err("Playlist not found.".into());
        };
        pl.name = clean.to_string();
        pl.description = rl_jvm::trim(description).to_string();
        pl.privacy = privacy.to_string();
        let _ = self.save();
        Ok(())
    }

    pub fn toggle_playlist_pin(&mut self, name: &str) -> bool {
        let Some(pl) = self.state.playlists.iter_mut().find(|p| p.name == name) else {
            return false;
        };
        pl.pinned = !pl.pinned;
        let pinned = pl.pinned;
        let _ = self.save();
        pinned
    }

    pub fn delete_playlist(&mut self, name: &str) -> Option<WindowsPlaylist> {
        let idx = self.state.playlists.iter().position(|p| p.name == name)?;
        let removed = self.state.playlists.remove(idx);
        let _ = self.save();
        Some(removed)
    }

    pub fn link_playlist(&mut self, name: &str, browse_id: String, now_ms: i64) {
        if let Some(pl) = self
            .state
            .playlists
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(name) && p.browse_id.is_none())
        {
            pl.browse_id = Some(browse_id);
            pl.linked_at_ms = now_ms;
            pl.seen_on_account = false;
            pl.remote_count = Some(pl.tracks.len() as i32);
            let _ = self.save();
        }
    }

    pub fn release_playlist_tracks(&mut self, browse_id: &str) {
        if let Some(pl) = self
            .state
            .playlists
            .iter_mut()
            .find(|p| p.browse_id.as_deref() == Some(browse_id) && !p.keep_local)
        {
            if let Some(art) = pl.tracks.iter().rev().find_map(|t| t.artwork_url.clone())
                && pl.last_added_artwork.is_none()
            {
                pl.last_added_artwork = Some(art);
            }
            pl.remote_count = pl.remote_count.or(Some(pl.tracks.len() as i32));
            pl.tracks.clear();
            let _ = self.save();
        }
    }

    pub fn update_remote_playlist_meta(
        &mut self,
        browse_id: &str,
        remote_count: Option<i32>,
        cover_url: Option<&str>,
    ) {
        fn norm(id: &str) -> &str {
            id.strip_prefix("VL").unwrap_or(id)
        }
        let target = norm(rl_jvm::trim(browse_id));
        if target.is_empty() {
            return;
        }
        if let Some(pl) = self.state.playlists.iter_mut().find(|p| {
            p.browse_id
                .as_deref()
                .map(|b| norm(rl_jvm::trim(b)))
                .is_some_and(|b| b == target)
        }) {
            let mut changed = false;
            if let Some(cnt) = remote_count
                && cnt > 0
                && pl.remote_count != Some(cnt)
            {
                pl.remote_count = Some(cnt);
                changed = true;
            }
            if pl.cover_url.is_none()
                && let Some(url) = cover_url.filter(|u| !rl_jvm::is_blank(u))
            {
                pl.cover_url = Some(url.to_string());
                changed = true;
            }
            if changed {
                let _ = self.save();
            }
        }
    }

    pub fn set_playlist_cover(&mut self, name: &str, cover_url: Option<String>, custom: bool) {
        if let Some(pl) = self.state.playlists.iter_mut().find(|p| p.name == name) {
            pl.cover_url = cover_url;
            pl.custom_cover = custom;
            let _ = self.save();
        }
    }

    pub fn set_playlist_collaborative(
        &mut self,
        name: &str,
        collaborative: bool,
        force_unlisted: bool,
    ) {
        if let Some(pl) = self.state.playlists.iter_mut().find(|p| p.name == name) {
            pl.collaborative = collaborative;
            if force_unlisted && pl.privacy == "PRIVATE" {
                pl.privacy = "UNLISTED".into();
            }
            let _ = self.save();
        }
    }

    pub fn add_track_to_playlist(&mut self, playlist_name: &str, track: Track) -> bool {
        let Some(pl) = self
            .state
            .playlists
            .iter_mut()
            .find(|p| p.name == playlist_name)
        else {
            return false;
        };
        let remote_backed = pl.browse_id.is_some() && pl.tracks.is_empty();
        if remote_backed {
            pl.remote_count = Some(pl.remote_count.unwrap_or(0) + 1);
            if let Some(ref art) = track.artwork_url {
                pl.last_added_artwork = Some(art.clone());
            }
            let _ = self.save();
            return true;
        }
        if pl.tracks.iter().any(|t| t.id == track.id) {
            return false;
        }
        if let Some(ref art) = track.artwork_url {
            pl.last_added_artwork = Some(art.clone());
        }
        pl.tracks.push(track);
        let _ = self.save();
        true
    }

    pub fn remove_track_from_playlist(&mut self, playlist_name: &str, idx: usize) -> Option<Track> {
        let pl = self
            .state
            .playlists
            .iter_mut()
            .find(|p| p.name == playlist_name)?;
        if idx >= pl.tracks.len() {
            return None;
        }
        let removed = pl.tracks.remove(idx);
        let _ = self.save();
        Some(removed)
    }

    pub fn create_playlist(&mut self, name: &str, description: &str, privacy: &str) -> bool {
        let clean = rl_jvm::trim(name);
        if rl_jvm::is_blank(clean)
            || self
                .state
                .playlists
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(clean))
        {
            return false;
        }
        self.state.playlists.push(WindowsPlaylist {
            name: clean.to_string(),
            tracks: Vec::new(),
            browse_id: None,
            description: rl_jvm::trim(description).to_string(),
            privacy: privacy.to_string(),
            pinned: false,
            cover_url: None,
            collaborative: false,
            remote_count: None,
            linked_at_ms: 0,
            seen_on_account: false,
            keep_local: false,
            last_added_artwork: None,
            custom_cover: false,
        });
        let _ = self.save();
        true
    }

    pub fn merge_remote(
        &mut self,
        liked: &[Track],
        playlists: &[WindowsPlaylist],
        complete: bool,
        now_ms: i64,
    ) {
        self.state = self
            .state
            .merge_remote_at(liked, playlists, complete, now_ms);
        let _ = self.save();
    }

    /// Imports listening stats, likes, playlists, and recognitions from sibling KMP/desktop
    /// `library_snapshot.json` files across legacy storage roots without overwriting newer local data.
    pub fn merge_sibling_kmp_snapshots(
        &mut self,
        current_dir: &Path,
        legacy_roots: &[PathBuf],
    ) -> usize {
        let mut candidate_files: Vec<PathBuf> = Vec::new();
        for root in legacy_roots {
            if root != current_dir {
                candidate_files.push(root.join("library_snapshot.json"));
            }
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    let sub = entry.path();
                    if sub.is_dir() && sub != current_dir {
                        candidate_files.push(sub.join("library_snapshot.json"));
                    }
                }
            }
        }

        let mut merged_count = 0usize;
        let mut changed = false;
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        for file_path in candidate_files {
            if file_path == self.file || !seen_paths.insert(file_path.clone()) {
                continue;
            }
            let Ok(meta) = fs::metadata(&file_path) else {
                continue;
            };
            if !meta.is_file() || meta.len() <= 100 {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&file_path) else {
                continue;
            };
            let Ok(other) = serde_json::from_str::<WindowsLibrarySnapshot>(&raw)
                .map(WindowsLibrarySnapshot::with_artist_placeholder_renamed)
            else {
                continue;
            };
            if self.state.merge_from_snapshot(&other) {
                changed = true;
            }
            merged_count += 1;
        }
        if changed {
            let _ = self.save();
        }
        merged_count
    }

    /// Merges a restored/backup `WindowsLibrarySnapshot` non-destructively into the library and persists changes.
    pub fn merge_backup_snapshot(&mut self, other: &WindowsLibrarySnapshot) -> bool {
        let changed = self.state.merge_from_snapshot(other);
        if changed {
            let _ = self.save();
        }
        changed
    }

    /// Merges YouTube Music account `FEmusic_history` tracks (including plays from Android/other KMP devices)
    /// into local `history` and seeds unseen `listened_tracks` entries for personalized Home/Recap stats.
    pub fn merge_remote_history(&mut self, remote_history: &[Track], now_ms: i64) {
        if remote_history.is_empty() {
            return;
        }
        let mut next_history = distinct_tracks_by_id(
            self.state
                .history
                .iter()
                .chain(remote_history.iter())
                .cloned(),
        );
        if next_history.len() > 200 {
            next_history.truncate(200);
        }
        let mut known_listened: HashSet<String> = self
            .state
            .listened_tracks
            .iter()
            .map(|lt| lt.track.id.clone())
            .collect();
        let mut changed = next_history != self.state.history;
        self.state.history = next_history;

        for (idx, tr) in remote_history.iter().enumerate() {
            if rl_jvm::is_blank(&tr.id) || !known_listened.insert(tr.id.clone()) {
                continue;
            }
            let est_ms = tr.duration_ms.clamp(MIN_LISTEN_MS, 240_000);
            self.state.listened_tracks.push(WindowsListenedTrack {
                track: tr.clone(),
                total_play_time_ms: est_ms,
                last_listened_ms: (now_ms - (idx as i64) * 1_000).max(0),
            });
            changed = true;
        }
        if changed {
            let _ = self.save();
        }
    }

    /// Merges paginated `FEmusic_history` items with coarse date buckets (`Today`, `November 2026`, etc.)
    /// into `listen_events`, deduplicating against exact Record Labs / Takeout events within ±18 hours.
    pub fn merge_dated_ytm_history(&mut self, items: &[(Track, i64)], now_ms: i64) -> usize {
        if items.is_empty() {
            return 0;
        }
        const DEDUP_WINDOW_MS: i64 = 18 * 60 * 60 * 1000;
        let mut next_history = distinct_tracks_by_id(
            self.state
                .history
                .iter()
                .cloned()
                .chain(items.iter().map(|(t, _)| t.clone())),
        );
        if next_history.len() > 200 {
            next_history.truncate(200);
        }
        let history_changed = next_history != self.state.history;
        self.state.history = next_history;

        let mut added = 0usize;
        let existing_len = self.state.listen_events.len();
        let mut touched_tracks: Vec<(Track, i64)> = Vec::new();
        for (tr, approx_at_ms) in items {
            if rl_jvm::is_blank(&tr.id) {
                continue;
            }
            let ts = (*approx_at_ms).max(0);
            // Self-heal legacy minute-aligned buckets that older builds saved with default `record_labs` source.
            if looks_like_ytm_bucket_timestamp(ts)
                && let Some(legacy_idx) = self.state.listen_events.iter().position(|ev| {
                    ev.track_id == tr.id && ev.at_ms == ts && ev.source == "record_labs"
                })
            {
                let ev = &mut self.state.listen_events[legacy_idx];
                ev.source = "ytm_history".to_string();
                ev.estimated = true;
                touched_tracks.push((tr.clone(), ts.min(now_ms)));
                added += 1;
                continue;
            }
            let dup = self
                .state
                .listen_events
                .iter()
                .enumerate()
                .any(|(idx, ev)| {
                    ev.track_id == tr.id
                        && (ev.at_ms == ts
                            || (idx < existing_len && (ev.at_ms - ts).abs() <= DEDUP_WINDOW_MS))
                });
            if dup {
                continue;
            }
            let est_ms = if tr.duration_ms > 0 {
                tr.duration_ms.clamp(MIN_LISTEN_MS, 600_000)
            } else {
                180_000
            };
            self.state.listen_events.push(WindowsListenEvent {
                track_id: tr.id.clone(),
                at_ms: ts,
                play_time_ms: est_ms,
                source: "ytm_history".to_string(),
                estimated: true,
            });
            touched_tracks.push((tr.clone(), ts.min(now_ms)));
            added += 1;
        }

        if added > 0 || history_changed {
            self.finalize_imported_events(&touched_tracks);
            let _ = self.save();
        }
        added
    }

    /// Merges Google Takeout (`watch-history.json`) YouTube Music plays, deduplicating ±10 minutes
    /// against exact Record Labs / Takeout events and replacing coarse `ytm_history` buckets (±35 days).
    pub fn merge_takeout_events(&mut self, events: &[(Track, i64, i64)]) -> usize {
        if events.is_empty() {
            return 0;
        }
        const EXACT_DEDUP_MS: i64 = 10 * 60 * 1000;
        const BUCKET_REPLACE_MS: i64 = 35 * 24 * 60 * 60 * 1000;

        let mut added = 0usize;
        let mut touched_tracks: Vec<(Track, i64)> = Vec::new();
        for (tr, at_ms, play_time_ms) in events {
            if rl_jvm::is_blank(&tr.id) || *at_ms <= 0 {
                continue;
            }
            let dup = self.state.listen_events.iter().any(|ev| {
                ev.track_id == tr.id
                    && ev.source != "ytm_history"
                    && (ev.at_ms - *at_ms).abs() <= EXACT_DEDUP_MS
            });
            if dup {
                continue;
            }
            // Replace coarse estimated FEmusic_history bucket entries in the same month window.
            self.state.listen_events.retain(|ev| {
                !(ev.track_id == tr.id
                    && ev.source == "ytm_history"
                    && (ev.at_ms - *at_ms).abs() <= BUCKET_REPLACE_MS)
            });
            let clean_play_ms = (*play_time_ms).max(MIN_LISTEN_MS);
            self.state.listen_events.push(WindowsListenEvent {
                track_id: tr.id.clone(),
                at_ms: *at_ms,
                play_time_ms: clean_play_ms,
                source: "takeout".to_string(),
                estimated: false,
            });
            touched_tracks.push((tr.clone(), *at_ms));
            added += 1;
        }

        if added > 0 {
            let mut next_history = distinct_tracks_by_id(
                self.state
                    .history
                    .iter()
                    .cloned()
                    .chain(touched_tracks.iter().take(50).map(|(t, _)| t.clone())),
            );
            if next_history.len() > 200 {
                next_history.truncate(200);
            }
            self.state.history = next_history;
            self.finalize_imported_events(&touched_tracks);
            let _ = self.save();
        }
        added
    }

    /// Idempotently merges Recap listen events received over encrypted Connect P2P/Relay
    /// (`record_labs` exact plays and/or `ytm_history` estimates) across all user devices.
    pub fn merge_recap_sync_events(
        &mut self,
        tracks: &[Track],
        events: &[WindowsListenEvent],
    ) -> usize {
        if events.is_empty() {
            return 0;
        }
        const EXACT_DEDUP_MS: i64 = 30 * 1_000;
        const EST_DEDUP_MS: i64 = 18 * 60 * 60 * 1_000;
        const BUCKET_REPLACE_MS: i64 = 35 * 24 * 60 * 60 * 1_000;

        let track_map: HashMap<&str, &Track> = tracks
            .iter()
            .filter(|t| !rl_jvm::is_blank(&t.id))
            .map(|t| (t.id.as_str(), t))
            .collect();

        let mut changed_meta = false;
        // Refresh metadata for existing tracks if incoming metadata is richer
        for lt in &mut self.state.listened_tracks {
            if let Some(&incoming) = track_map.get(lt.track.id.as_str()) {
                if is_placeholder_artist(&lt.track.artist)
                    && !is_placeholder_artist(&incoming.artist)
                {
                    lt.track = incoming.clone();
                    changed_meta = true;
                } else {
                    if rl_jvm::is_blank(lt.track.artwork_url.as_deref().unwrap_or(""))
                        && incoming
                            .artwork_url
                            .as_deref()
                            .is_some_and(|u| !rl_jvm::is_blank(u))
                    {
                        lt.track.artwork_url = incoming.artwork_url.clone();
                        changed_meta = true;
                    }
                    if rl_jvm::is_blank(&lt.track.album) && !rl_jvm::is_blank(&incoming.album) {
                        lt.track.album = incoming.album.clone();
                        changed_meta = true;
                    }
                    if lt.track.duration_ms <= 0 && incoming.duration_ms > 0 {
                        lt.track.duration_ms = incoming.duration_ms;
                        changed_meta = true;
                    }
                }
            }
        }

        let mut added = 0usize;
        let mut touched_tracks: Vec<(Track, i64)> = Vec::new();
        for ev in events {
            if rl_jvm::is_blank(&ev.track_id) || ev.play_time_ms <= 0 || ev.at_ms <= 0 {
                continue;
            }
            if let Some(&tr) = track_map.get(ev.track_id.as_str()) {
                touched_tracks.push((tr.clone(), ev.at_ms));
            } else if let Some(existing) = self
                .state
                .listened_tracks
                .iter()
                .find(|lt| lt.track.id == ev.track_id)
            {
                touched_tracks.push((existing.track.clone(), ev.at_ms));
            } else {
                touched_tracks.push((
                    Track {
                        id: ev.track_id.clone(),
                        title: ev.track_id.clone(),
                        artist: UNKNOWN_ARTIST.to_string(),
                        ..Track::default()
                    },
                    ev.at_ms,
                ));
            }

            if ev.estimated {
                let exists = self.state.listen_events.iter().any(|cur| {
                    cur.track_id == ev.track_id && (cur.at_ms - ev.at_ms).abs() <= EST_DEDUP_MS
                });
                if exists {
                    continue;
                }
            } else {
                let legacy_ytm_collision = self.state.listen_events.iter().any(|cur| {
                    cur.track_id == ev.track_id
                        && cur.at_ms == ev.at_ms
                        && cur.source == "ytm_history"
                        && (rl_jvm::is_blank(&ev.source)
                            || (ev.source == "record_labs"
                                && looks_like_ytm_bucket_timestamp(ev.at_ms)))
                });
                if legacy_ytm_collision {
                    continue;
                }
                let exact_dup = self.state.listen_events.iter().any(|cur| {
                    cur.track_id == ev.track_id
                        && !cur.estimated
                        && (cur.at_ms - ev.at_ms).abs() <= EXACT_DEDUP_MS
                });
                if exact_dup {
                    continue;
                }
                if !rl_jvm::is_blank(&ev.source)
                    && let Some(pos) = self.state.listen_events.iter().position(|cur| {
                        cur.track_id == ev.track_id
                            && cur.estimated
                            && (cur.at_ms - ev.at_ms).abs() <= BUCKET_REPLACE_MS
                    })
                {
                    self.state.listen_events.swap_remove(pos);
                }
            }

            self.state.listen_events.push(WindowsListenEvent {
                track_id: ev.track_id.clone(),
                at_ms: ev.at_ms,
                play_time_ms: ev.play_time_ms,
                source: if rl_jvm::is_blank(&ev.source) {
                    if ev.estimated {
                        "ytm_history".to_string()
                    } else {
                        default_listen_source()
                    }
                } else {
                    ev.source.clone()
                },
                estimated: ev.estimated,
            });
            added += 1;
        }

        if added > 0 || changed_meta {
            if !touched_tracks.is_empty() {
                let mut sorted_recent = touched_tracks.clone();
                sorted_recent.sort_by_key(|(_, ts)| std::cmp::Reverse(*ts));
                let mut next_history = distinct_tracks_by_id(
                    sorted_recent
                        .iter()
                        .take(50)
                        .map(|(t, _)| t.clone())
                        .chain(self.state.history.iter().cloned()),
                );
                if next_history.len() > 200 {
                    next_history.truncate(200);
                }
                self.state.history = next_history;
            }
            self.finalize_imported_events(&touched_tracks);
            let _ = self.save();
        }
        added
    }

    fn finalize_imported_events(&mut self, touched_tracks: &[(Track, i64)]) {
        self.state.listen_events.sort_by_key(|e| e.at_ms);
        if self.state.listen_events.len() > MAX_EVENTS {
            let drain = self.state.listen_events.len() - MAX_EVENTS;
            self.state.listen_events.drain(..drain);
        }
        let mut sums: HashMap<String, (i64, i64)> = HashMap::new();
        for ev in &self.state.listen_events {
            let entry = sums.entry(ev.track_id.clone()).or_insert((0, 0));
            entry.0 += ev.play_time_ms.max(0);
            entry.1 = entry.1.max(ev.at_ms);
        }
        let mut track_meta: HashMap<String, (Track, i64)> = HashMap::new();
        for (tr, ts) in touched_tracks {
            match track_meta.get_mut(&tr.id) {
                Some((cur_t, cur_ts)) => {
                    *cur_ts = (*cur_ts).max(*ts);
                    if is_placeholder_artist(&cur_t.artist) && !is_placeholder_artist(&tr.artist) {
                        *cur_t = tr.clone();
                    }
                }
                None => {
                    track_meta.insert(tr.id.clone(), (tr.clone(), *ts));
                }
            }
        }
        for lt in &mut self.state.listened_tracks {
            if let Some((sum_ms, max_at)) = sums.get(&lt.track.id) {
                lt.total_play_time_ms = lt.total_play_time_ms.max(*sum_ms);
                lt.last_listened_ms = lt.last_listened_ms.max(*max_at);
            }
            track_meta.remove(&lt.track.id);
        }
        for (tid, (tr, ts)) in track_meta {
            let (sum_ms, max_at) = sums.get(&tid).copied().unwrap_or((MIN_LISTEN_MS, ts));
            self.state.listened_tracks.push(WindowsListenedTrack {
                track: tr,
                total_play_time_ms: sum_ms,
                last_listened_ms: max_at.max(ts),
            });
        }
        self.state
            .listened_tracks
            .sort_by_key(|a| std::cmp::Reverse(a.last_listened_ms));
    }
}

/// Persistent recent search list (`search_history.json`, max 20 items).
pub struct SearchHistoryStore;

impl SearchHistoryStore {
    pub fn load(storage_dir: &Path) -> Vec<String> {
        let path = storage_dir.join("search_history.json");
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(storage_dir: &Path, history: &[String]) -> std::io::Result<()> {
        let path = storage_dir.join("search_history.json");
        let start = history.len().saturating_sub(20);
        let bytes = serde_json::to_vec(&history[start..])
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        atomic_write(&path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            artist: "Artist".into(),
            album: String::new(),
            streams: String::new(),
            artwork_url: None,
            duration_ms: 0,
            explicit: false,
            music_video_type: None,
            is_official: false,
            local_path: None,
        }
    }

    #[test]
    fn most_played_ranks_all_time_and_windowed() {
        let snap = WindowsLibrarySnapshot {
            listened_tracks: vec![
                WindowsListenedTrack {
                    track: track("a", "A"),
                    total_play_time_ms: 100,
                    last_listened_ms: 50,
                },
                WindowsListenedTrack {
                    track: track("b", "B"),
                    total_play_time_ms: 200,
                    last_listened_ms: 40,
                },
            ],
            listen_events: vec![
                WindowsListenEvent {
                    track_id: "a".into(),
                    at_ms: 1000,
                    play_time_ms: 80,
                    source: "record_labs".into(),
                    estimated: false,
                },
                WindowsListenEvent {
                    track_id: "b".into(),
                    at_ms: 500,
                    play_time_ms: 200,
                    source: "record_labs".into(),
                    estimated: false,
                },
            ],
            ..Default::default()
        };
        assert_eq!(snap.most_played(10, None)[0].id, "b");
        assert_eq!(snap.most_played(10, Some(600))[0].id, "a");
    }

    #[test]
    fn toggle_pinned_adds_and_removes_track() {
        let dir = std::env::temp_dir().join(format!(
            "rl_pin_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = LibraryStore::load(&dir);
        let t = track("p1", "Pinned Song");
        assert!(store.toggle_pinned(t.clone()));
        assert_eq!(store.snapshot().pinned.len(), 1);
        assert!(!store.toggle_pinned(t.clone()));
        assert!(store.snapshot().pinned.is_empty());

        store.toggle_pinned(t.clone());
        let t2 = track("p2", "Second Pin");
        let added = store.merge_pinned_tracks(&[t, t2]);
        assert_eq!(added, 1);
        assert_eq!(store.snapshot().pinned.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_listen_history_and_saved_collection_preserve_library_items() {
        let dir = std::env::temp_dir().join(format!(
            "rl_clear_hist_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = LibraryStore::load(&dir);
        let t = track("s1", "Liked Track");
        let _ = store.toggle_liked(t.clone());
        store.add_to_history(t.clone(), false);
        assert_eq!(store.snapshot().history.len(), 1);

        let col = WindowsSavedCollection {
            browse_id: "MPREb_test".into(),
            title: "Test Album".into(),
            subtitle: "Artist".into(),
            kind: "Album".into(),
            artwork_url: None,
            saved_at_ms: 100,
        };
        assert!(store.toggle_saved_collection(col.clone()));
        assert!(store.is_saved_collection("MPREb_test"));

        store.clear_listen_history();
        assert!(store.snapshot().history.is_empty());
        assert!(store.snapshot().listened_tracks.is_empty());
        assert!(store.snapshot().listen_events.is_empty());
        assert_eq!(store.snapshot().liked.len(), 1);
        assert!(store.is_saved_collection("MPREb_test"));

        assert!(!store.toggle_saved_collection(col));
        assert!(!store.is_saved_collection("MPREb_test"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_from_snapshot_and_remote_history_are_idempotent() {
        let root = std::env::temp_dir().join(format!(
            "rl_kmp_merge_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let kmp_dir = root.join("legacy-kmp");
        let cur_dir = root.join("rust-cur");
        let _ = std::fs::create_dir_all(&kmp_dir);
        let _ = std::fs::create_dir_all(&cur_dir);

        let kmp_snap = WindowsLibrarySnapshot {
            liked: vec![track("k1", "KMP Liked")],
            history: vec![track("k2", "KMP History")],
            listened_tracks: vec![WindowsListenedTrack {
                track: track("k2", "KMP History"),
                total_play_time_ms: 95_000,
                last_listened_ms: 1_700_000_000_000,
            }],
            listen_events: vec![WindowsListenEvent {
                track_id: "k2".into(),
                at_ms: 1_700_000_000_000,
                play_time_ms: 95_000,
                source: "record_labs".into(),
                estimated: false,
            }],
            ..Default::default()
        };
        let bytes = serde_json::to_vec_pretty(&kmp_snap).expect("serialize kmp snapshot");
        std::fs::write(kmp_dir.join("library_snapshot.json"), bytes).expect("write kmp snapshot");

        let mut store = LibraryStore::load(&cur_dir);
        let merged = store.merge_sibling_kmp_snapshots(&cur_dir, std::slice::from_ref(&root));
        assert_eq!(merged, 1);
        assert_eq!(store.snapshot().liked.len(), 1);
        assert_eq!(
            store.snapshot().listened_tracks[0].total_play_time_ms,
            95_000
        );

        // Merging the same KMP snapshot a second time must never double-count listen time.
        let _ = store.merge_sibling_kmp_snapshots(&cur_dir, std::slice::from_ref(&root));
        assert_eq!(store.snapshot().listened_tracks.len(), 1);
        assert_eq!(
            store.snapshot().listened_tracks[0].total_play_time_ms,
            95_000
        );
        assert_eq!(store.snapshot().listen_events.len(), 1);

        // Remote FEmusic_history sync merges unseen Android/YTM tracks once without inflating counts.
        let remote = vec![track("k2", "KMP History"), track("yt1", "Android Stream")];
        store.merge_remote_history(&remote, 1_700_000_100_000);
        store.merge_remote_history(&remote, 1_700_000_200_000);
        assert_eq!(store.snapshot().history.len(), 2);
        let yt_entry = store
            .snapshot()
            .listened_tracks
            .iter()
            .find(|lt| lt.track.id == "yt1")
            .expect("yt1 added to listened_tracks");
        assert_eq!(yt_entry.total_play_time_ms, MIN_LISTEN_MS);
        let k2_entry = store
            .snapshot()
            .listened_tracks
            .iter()
            .find(|lt| lt.track.id == "k2")
            .expect("k2 kept");
        assert_eq!(k2_entry.total_play_time_ms, 95_000);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn smart_dedup_prevents_double_counting_between_record_labs_ytm_and_takeout() {
        let dir = std::env::temp_dir().join(format!(
            "rl_smart_dedup_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = LibraryStore::load(&dir);

        let t1 = track("song-1", "Run Away With Me");
        let base_ts = 1_760_000_000_000_i64;
        assert!(store.record_listen(t1.clone(), 185_000, base_ts, MIN_LISTEN_MS, false));

        // YTM history bucket within ±18h must be deduplicated against the exact Record Labs play.
        let added_ytm = store
            .merge_dated_ytm_history(&[(t1.clone(), base_ts + 3_600_000)], base_ts + 7_200_000);
        assert_eq!(added_ytm, 0);
        assert_eq!(store.snapshot().listen_events.len(), 1);

        // An unseen track from YTM history in an earlier month adds 1 estimated event.
        let t2 = track("song-2", "Clarity");
        let old_ts = base_ts - 20 * 24 * 60 * 60 * 1000;
        let added_ytm_2 = store.merge_dated_ytm_history(&[(t2.clone(), old_ts)], base_ts);
        assert_eq!(added_ytm_2, 1);
        assert_eq!(store.snapshot().listen_events.len(), 2);

        // Takeout near base_ts (±10 min) dedups against Record Labs; Takeout near old_ts replaces estimated bucket!
        let added_takeout = store.merge_takeout_events(&[
            (t1, base_ts + 120_000, 180_000),
            (t2, old_ts + 86_400_000, 210_000),
        ]);
        assert_eq!(added_takeout, 1);
        assert_eq!(store.snapshot().listen_events.len(), 2);
        let t2_ev = store
            .snapshot()
            .listen_events
            .iter()
            .find(|e| e.track_id == "song-2")
            .expect("t2 event exists");
        assert_eq!(t2_ev.source, "takeout");
        assert!(!t2_ev.estimated);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_recap_sync_events_is_idempotent_and_upgrades_estimated_ytm() {
        let dir = std::env::temp_dir().join(format!(
            "rl_recap_sync_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = LibraryStore::load(&dir);
        let t_ytm = track("sync-1", "Run Away With Me");
        let base_ts = 1_780_000_000_000_i64;

        // First seed an estimated YTM play for sync-1
        assert_eq!(
            store.merge_dated_ytm_history(&[(t_ytm.clone(), base_ts)], base_ts),
            1
        );
        assert!(store.snapshot().listen_events[0].estimated);

        // Now receive exact playback from another Record Labs device within 35d -> upgrades & replaces
        let exact_ev = WindowsListenEvent {
            track_id: "sync-1".into(),
            at_ms: base_ts + 3_600_000,
            play_time_ms: 210_000,
            source: "record_labs".into(),
            estimated: false,
        };
        assert_eq!(
            store.merge_recap_sync_events(
                std::slice::from_ref(&t_ytm),
                std::slice::from_ref(&exact_ev)
            ),
            1
        );
        assert_eq!(store.snapshot().listen_events.len(), 1);
        assert!(!store.snapshot().listen_events[0].estimated);

        // Receiving the same packet a second time is strictly idempotent
        assert_eq!(store.merge_recap_sync_events(&[t_ytm], &[exact_ev]), 0);
        assert_eq!(store.snapshot().listen_events.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_from_snapshot_combines_kmp_playlists_and_filters_vllm() {
        let t1 = track("pl-t1", "Recap Song 1");
        let t2 = track("pl-t2", "Recap Song 2");

        let mut base = WindowsLibrarySnapshot {
            playlists: vec![WindowsPlaylist {
                name: "My 2026 Recap".into(),
                tracks: Vec::new(),
                browse_id: Some("VLPLMj5MPRE9eCk".into()),
                description: String::new(),
                privacy: "PRIVATE".into(),
                pinned: false,
                cover_url: Some("https://example.com/recap.jpg".into()),
                collaborative: false,
                remote_count: Some(50),
                linked_at_ms: 0,
                seen_on_account: true,
                keep_local: false,
                last_added_artwork: None,
                custom_cover: false,
            }],
            ..Default::default()
        };

        let other = WindowsLibrarySnapshot {
            playlists: vec![
                WindowsPlaylist {
                    name: "My 2026 Recap".into(),
                    tracks: vec![t1.clone(), t2.clone()],
                    browse_id: None,
                    description: "Annual recap".into(),
                    privacy: "PRIVATE".into(),
                    pinned: true,
                    cover_url: None,
                    collaborative: false,
                    remote_count: None,
                    linked_at_ms: 123,
                    seen_on_account: false,
                    keep_local: false,
                    last_added_artwork: None,
                    custom_cover: false,
                },
                WindowsPlaylist {
                    name: "Liked Music".into(),
                    tracks: Vec::new(),
                    browse_id: Some("VLLM".into()),
                    description: String::new(),
                    privacy: "PRIVATE".into(),
                    pinned: false,
                    cover_url: None,
                    collaborative: false,
                    remote_count: None,
                    linked_at_ms: 0,
                    seen_on_account: false,
                    keep_local: false,
                    last_added_artwork: None,
                    custom_cover: false,
                },
            ],
            ..Default::default()
        };

        assert!(base.merge_from_snapshot(&other));
        assert_eq!(base.playlists.len(), 1);
        assert_eq!(
            base.playlists[0].browse_id.as_deref(),
            Some("VLPLMj5MPRE9eCk")
        );
        assert_eq!(base.playlists[0].tracks.len(), 2);
        assert_eq!(base.playlists[0].description, "Annual recap");
        assert!(base.playlists[0].pinned);
        assert_eq!(base.playlists[0].linked_at_ms, 123);
    }

    #[test]
    fn merge_from_snapshot_preserves_ytm_history_against_legacy_default_source() {
        let bucket_ts = 1_760_000_040_000_i64; // divisible by 60_000
        let mut base = WindowsLibrarySnapshot {
            listen_events: vec![WindowsListenEvent {
                track_id: "ytm-1".into(),
                at_ms: bucket_ts,
                play_time_ms: 180_000,
                source: "ytm_history".into(),
                estimated: true,
            }],
            ..Default::default()
        };
        let legacy_other = WindowsLibrarySnapshot {
            listen_events: vec![WindowsListenEvent {
                track_id: "ytm-1".into(),
                at_ms: bucket_ts,
                play_time_ms: 180_000,
                source: "record_labs".into(),
                estimated: false,
            }],
            ..Default::default()
        };
        let _ = base.merge_from_snapshot(&legacy_other);
        assert_eq!(base.listen_events.len(), 1);
        assert_eq!(base.listen_events[0].source, "ytm_history");
        assert!(base.listen_events[0].estimated);
    }

    #[test]
    fn record_listen_does_not_prune_old_ytm_history_and_heals_legacy_buckets() {
        let dir = std::env::temp_dir().join(format!(
            "rl_ytm_retain_heal_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = LibraryStore::load(&dir);

        // Seed an old (>5y) YTM event and a legacy minute-aligned `record_labs` bucket,
        // plus a recent exact `record_labs` play.
        let now_ms = 1_796_600_000_000_i64;
        let six_years_ago_ms = now_ms - (EVENT_RETENTION_MS + 365 * 24 * 60 * 60 * 1000);
        let bucket_ts = (now_ms - 10 * 24 * 60 * 60 * 1000) / 60_000 * 60_000;
        let old_track = track("old-ytm", "2021 Classic");
        let bucket_track = track("legacy-bucket", "Moved From Legacy");
        let live_track = track("live-rl", "Live Play");

        assert_eq!(
            store.merge_dated_ytm_history(&[(old_track.clone(), six_years_ago_ms)], now_ms),
            1
        );
        // Simulate an older snapshot that stored a minute-aligned YTM bucket under `record_labs`.
        let legacy_snap = WindowsLibrarySnapshot {
            listen_events: vec![WindowsListenEvent {
                track_id: bucket_track.id.clone(),
                at_ms: bucket_ts,
                play_time_ms: 180_000,
                source: "record_labs".into(),
                estimated: false,
            }],
            ..Default::default()
        };
        let _ = store.state.merge_from_snapshot(&legacy_snap);

        assert!(store.record_listen(live_track, 200_000, now_ms, MIN_LISTEN_MS, false));
        // The >5y `ytm_history` event must survive `record_listen` retention cleanup.
        assert!(
            store
                .snapshot()
                .listen_events
                .iter()
                .any(|e| e.track_id == old_track.id && e.source == "ytm_history")
        );

        // Re-syncing dated YTM history self-heals the mislabeled minute-aligned `record_labs` bucket.
        let merged = store.merge_dated_ytm_history(&[(bucket_track.clone(), bucket_ts)], now_ms);
        assert_eq!(merged, 1);
        let healed = store
            .snapshot()
            .listen_events
            .iter()
            .find(|e| e.track_id == bucket_track.id && e.at_ms == bucket_ts)
            .expect("healed bucket event");
        assert_eq!(healed.source, "ytm_history");
        assert!(healed.estimated);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
