//! Audio disk prefetch cache, cache eviction, and 1 MB ranged offline downloader,
//! ported from `WindowsAudioCache.kt` and `OfflineDownloads.kt`.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rl_core::models::Track;
use ureq::Agent;

use crate::artwork_cache::OfflineArtworkCache;
use crate::range::{OFFLINE_CHUNK_SIZE, extract_clen, parse_content_range_total, safe_token};

#[derive(Debug, Clone)]
pub struct AudioCache {
    cache_dir: PathBuf,
    offline_dir: PathBuf,
    downloads_index: PathBuf,
    artwork: OfflineArtworkCache,
}

impl AudioCache {
    pub fn new(storage_dir: &Path) -> Self {
        Self {
            cache_dir: storage_dir.join("cache"),
            offline_dir: storage_dir.join("offline").join("audio"),
            downloads_index: storage_dir.join("offline").join("downloads.json"),
            artwork: OfflineArtworkCache::new(storage_dir),
        }
    }

    pub fn cache_file_for(&self, token: &str) -> PathBuf {
        self.cache_dir.join(format!("{}.m4a", safe_token(token)))
    }

    pub fn offline_file_for(&self, token: &str) -> PathBuf {
        self.offline_dir.join(format!("{}.m4a", safe_token(token)))
    }

    pub fn playable_local_file(&self, token: &str) -> Option<PathBuf> {
        let offline = self.offline_file_for(token);
        if offline.is_file() && fs::metadata(&offline).is_ok_and(|m| m.len() > 0) {
            return Some(offline);
        }
        None
    }

    pub fn is_downloaded(&self, token: &str) -> bool {
        let safe = safe_token(token);
        if rl_jvm::is_blank(&safe) {
            return false;
        }
        let offline = self.offline_file_for(&safe);
        offline.is_file() && fs::metadata(offline).is_ok_and(|m| m.len() > 0)
    }

    /// Cached on disk (> 256 KB to reject interrupted starts) and not already saved offline.
    pub fn is_cached_on_disk(&self, token: &str) -> bool {
        let safe = safe_token(token);
        if rl_jvm::is_blank(&safe) || self.is_downloaded(&safe) {
            return false;
        }
        let cache = self.cache_file_for(&safe);
        cache.is_file() && fs::metadata(cache).is_ok_and(|m| m.len() > 256 * 1024)
    }

    pub fn cache_bytes(&self) -> u64 {
        dir_file_bytes(&self.cache_dir)
    }

    pub fn download_bytes(&self) -> u64 {
        dir_file_bytes(&self.offline_dir)
    }

    pub fn offline_artwork_bytes(&self) -> u64 {
        let art_dir = self
            .downloads_index
            .parent()
            .map(|p| p.join("artwork"))
            .unwrap_or_else(|| self.offline_dir.join("artwork"));
        dir_file_bytes(&art_dir)
    }

    pub fn promote_cached_to_offline(&self, track: &Track) -> Option<PathBuf> {
        if rl_jvm::is_blank(&track.id) || track.local_path.is_some() {
            return None;
        }
        let target = self.offline_file_for(&track.id);
        if target.is_file() && fs::metadata(&target).is_ok_and(|m| m.len() > 0) {
            let _ = self.remember_offline_track(track);
            let _ = self
                .artwork
                .download(&track.id, track.artwork_url.as_deref());
            return Some(target);
        }
        if !self.is_cached_on_disk(&track.id) {
            return None;
        }
        let cached = self.cache_file_for(&track.id);
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::copy(&cached, &target).is_ok() {
            let _ = self.remember_offline_track(track);
            let _ = self
                .artwork
                .download(&track.id, track.artwork_url.as_deref());
            return Some(target);
        }
        None
    }

    pub fn download_offline_artwork(&self, track: &Track) {
        let _ = self
            .artwork
            .download_force_upgrade(&track.id, track.artwork_url.as_deref());
    }

    pub fn offline_artwork_file(&self, token: &str) -> Option<PathBuf> {
        let target = self.artwork.file(token);
        if target.is_file() && fs::metadata(&target).is_ok_and(|m| m.len() > 64) {
            Some(target)
        } else {
            None
        }
    }

    pub fn seed_artwork_url_cache(&self, track_id: &str, url_hash_key: &str) {
        if rl_jvm::is_blank(url_hash_key) {
            return;
        }
        let Some(src) = self.offline_artwork_file(track_id) else {
            return;
        };
        let dst = self.artwork.file(url_hash_key);
        let src_len = fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
        let dst_len = fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        if dst_len > 0 && src_len <= dst_len {
            return;
        }
        if let Ok(bytes) = fs::read(&src)
            && bytes.len() > 64
        {
            let _ = rl_store::storage::atomic_write(&dst, &bytes);
        }
    }

    pub fn download_count(&self) -> usize {
        let Ok(entries) = fs::read_dir(&self.offline_dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| e.metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
            .count()
    }

    /// Evicts oldest cache files until total size <= `max_bytes`, keeping `keep` and `pending`.
    pub fn trim_cache(
        &self,
        max_bytes: u64,
        keep: &HashSet<String>,
        pending: &HashSet<String>,
    ) -> u64 {
        let kept: HashSet<String> = keep.iter().map(|s| safe_token(s)).collect();
        let Ok(entries) = fs::read_dir(&self.cache_dir) else {
            return 0;
        };
        let mut files: Vec<(PathBuf, u64, SystemTime)> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let meta = e.metadata().ok()?;
                if !meta.is_file() {
                    return None;
                }
                let modified = meta.modified().unwrap_or(UNIX_EPOCH);
                Some((path, meta.len(), modified))
            })
            .collect();
        files.sort_by_key(|(_, _, modified)| *modified);

        let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
        let mut freed = 0_u64;
        for (path, len, _) in files {
            if total <= max_bytes {
                break;
            }
            let token = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if kept.contains(token) || pending.contains(token) {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
                freed += len;
            }
        }
        freed
    }

    /// Removes one saved offline track by id, its paired offline artwork, and updates `downloads.json`.
    pub fn delete_download(&self, token: &str) -> bool {
        let safe = safe_token(token);
        if rl_jvm::is_blank(&safe) {
            return false;
        }
        let offline = self.offline_file_for(&safe);
        let removed_file = offline.is_file() && fs::remove_file(&offline).is_ok();
        let _ = self.artwork.remove(&safe);
        let prev = self.load_offline_tracks();
        let prev_len = prev.len();
        let remaining: Vec<Track> = prev
            .into_iter()
            .filter(|t| t.id != token && safe_token(&t.id) != safe)
            .collect();
        let removed_index = remaining.len() < prev_len;
        if removed_index && let Ok(encoded) = serde_json::to_vec(&remaining) {
            let _ = rl_store::storage::atomic_write(&self.downloads_index, &encoded);
        }
        removed_file || removed_index
    }

    /// Removes every saved download except `keep` tokens, plus paired offline artwork.
    pub fn delete_all_downloads(&self, keep: &HashSet<String>) -> usize {
        let kept: HashSet<String> = keep.iter().map(|s| safe_token(s)).collect();
        let Ok(entries) = fs::read_dir(&self.offline_dir) else {
            return 0;
        };
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            let token = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if kept.contains(&token) {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                removed += 1;
                let _ = self.artwork.remove(&token);
            }
        }
        let remaining: Vec<Track> = self
            .load_offline_tracks()
            .into_iter()
            .filter(|t| kept.contains(&safe_token(&t.id)))
            .collect();
        if let Ok(encoded) = serde_json::to_vec(&remaining) {
            let _ = rl_store::storage::atomic_write(&self.downloads_index, &encoded);
        }
        removed
    }

    pub fn clear_old_cache(&self, now_unix_secs: u64) {
        let cutoff = now_unix_secs.saturating_sub(3 * 86_400);
        let Ok(entries) = fs::read_dir(&self.cache_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            if modified < cutoff {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    pub fn load_offline_tracks(&self) -> Vec<Track> {
        let Ok(raw) = fs::read_to_string(&self.downloads_index) else {
            return Vec::new();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn remember_offline_track(&self, track: &Track) -> io::Result<()> {
        let mut list = vec![track.clone()];
        for existing in self.load_offline_tracks() {
            if existing.id != track.id {
                list.push(existing);
            }
        }
        let encoded = serde_json::to_vec(&list).map_err(io::Error::other)?;
        rl_store::storage::atomic_write(&self.downloads_index, &encoded)
    }

    /// Blocks to download `remote_url` in 1 MB chunks, matching `OfflineDownloads.download`.
    pub fn download_offline(
        &self,
        track: &Track,
        remote_url: &str,
        user_agent: Option<&str>,
        target: &Path,
    ) -> io::Result<()> {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let part_name = format!(
            "{}.part",
            target
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("audio")
        );
        let part = target.with_file_name(part_name);
        let _ = fs::remove_file(&part);

        let config = Agent::config_builder()
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_body(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build();
        let agent: Agent = config.into();

        {
            let mut out = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&part)?;
            let mut position = 0_u64;
            let mut total: i64 = extract_clen(remote_url).unwrap_or(-1);
            let mut failures = 0_u32;

            while total < 0 || (position as i64) < total {
                let end = position + OFFLINE_CHUNK_SIZE - 1;
                let range = format!("bytes={position}-{end}");
                let mut req = agent.get(remote_url).header("Range", &range);
                if let Some(ua) = user_agent {
                    req = req.header("User-Agent", ua);
                }

                let attempt: io::Result<bool> = (|| {
                    let mut resp = req.call().map_err(io::Error::other)?;
                    let status = resp.status().as_u16();
                    if status == 416 && total < 0 {
                        total = position as i64;
                        return Ok(true);
                    }
                    if !(200..300).contains(&status) {
                        return Err(io::Error::other(format!("HTTP {status}")));
                    }
                    if total < 0 {
                        total = resp
                            .headers()
                            .get("content-range")
                            .and_then(|h| h.to_str().ok())
                            .and_then(parse_content_range_total)
                            .or_else(|| {
                                if status == 200 {
                                    resp.headers()
                                        .get("content-length")
                                        .and_then(|h| h.to_str().ok())
                                        .and_then(|s| s.parse::<i64>().ok())
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(-1);
                    }
                    let mut reader = resp.body_mut().as_reader();
                    let mut read_total = 0_u64;
                    let mut buf = [0_u8; 64 * 1024];
                    loop {
                        let n = reader.read(&mut buf)?;
                        if n == 0 {
                            break;
                        }
                        out.seek(SeekFrom::Start(position + read_total))?;
                        out.write_all(&buf[..n])?;
                        read_total += n as u64;
                    }
                    if read_total == 0 {
                        if total < 0 {
                            total = position as i64;
                        }
                    } else {
                        position += read_total;
                        if status == 200 {
                            total = position as i64;
                        }
                    }
                    Ok(true)
                })();

                match attempt {
                    Ok(_) => failures = 0,
                    Err(err) => {
                        failures += 1;
                        if failures >= 4 {
                            return Err(err);
                        }
                        thread::sleep(Duration::from_millis(600 * u64::from(failures)));
                    }
                }
            }
            out.flush()?;
        }

        if fs::metadata(&part)?.len() == 0 {
            return Err(io::Error::other("Nothing was downloaded"));
        }
        if target.exists() {
            let _ = fs::remove_file(target);
        }
        if fs::rename(&part, target).is_err() {
            fs::copy(&part, target)?;
            let _ = fs::remove_file(&part);
        }
        self.remember_offline_track(track)?;
        Ok(())
    }
}

fn dir_file_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: &str) -> Track {
        Track {
            id: id.into(),
            title: format!("Title {id}"),
            artist: "Artist".into(),
            album: String::new(),
            streams: String::new(),
            artwork_url: None,
            duration_ms: 180_000,
            explicit: false,
            music_video_type: None,
            is_official: true,
            local_path: None,
        }
    }

    #[test]
    fn offline_tracks_deduplicate_and_prepend() {
        let dir = std::env::temp_dir().join(format!("rl_cache_test_{}", uuid::Uuid::new_v4()));
        let cache = AudioCache::new(&dir);
        cache.remember_offline_track(&sample_track("a")).expect("a");
        cache.remember_offline_track(&sample_track("b")).expect("b");
        cache
            .remember_offline_track(&sample_track("a"))
            .expect("a2");
        let list = cache.load_offline_tracks();
        assert_eq!(
            list.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn trim_cache_and_delete_all_downloads_respect_keep() {
        let dir = std::env::temp_dir().join(format!("rl_trim_test_{}", uuid::Uuid::new_v4()));
        let cache = AudioCache::new(&dir);
        fs::create_dir_all(&cache.cache_dir).expect("cache");
        fs::create_dir_all(&cache.offline_dir).expect("off");
        fs::create_dir_all(cache.artwork.file("x").parent().expect("art")).expect("artdir");

        fs::write(cache.cache_file_for("old"), vec![1_u8; 600]).expect("old");
        thread::sleep(Duration::from_millis(20));
        fs::write(cache.cache_file_for("keep"), vec![2_u8; 600]).expect("keep");

        let keep: HashSet<String> = ["keep".to_string()].into_iter().collect();
        let freed = cache.trim_cache(700, &keep, &HashSet::new());
        assert_eq!(freed, 600);
        assert!(!cache.cache_file_for("old").exists());
        assert!(cache.cache_file_for("keep").exists());

        fs::write(cache.offline_file_for("del"), vec![3_u8; 100]).expect("del");
        fs::write(cache.artwork.file("del"), vec![4_u8; 100]).expect("art_del");
        let removed = cache.delete_all_downloads(&keep);
        assert_eq!(removed, 1);
        assert!(!cache.offline_file_for("del").exists());
        assert!(!cache.artwork.file("del").exists());

        cache
            .remember_offline_track(&sample_track("one"))
            .expect("one");
        cache
            .remember_offline_track(&sample_track("two"))
            .expect("two");
        fs::write(cache.offline_file_for("one"), vec![5_u8; 100]).expect("off_one");
        fs::write(cache.offline_file_for("two"), vec![6_u8; 100]).expect("off_two");
        fs::write(cache.artwork.file("one"), vec![7_u8; 50]).expect("art_one");
        assert!(cache.delete_download("one"));
        assert!(!cache.offline_file_for("one").exists());
        assert!(!cache.artwork.file("one").exists());
        assert!(cache.offline_file_for("two").exists());
        assert_eq!(
            cache
                .load_offline_tracks()
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec!["two"]
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn seed_artwork_url_cache_upgrades_smaller_cached_thumbnail() {
        let dir = std::env::temp_dir().join(format!("rl_seed_art_{}", uuid::Uuid::new_v4()));
        let cache = AudioCache::new(&dir);
        let art_dir = cache.artwork.file("x").parent().expect("art").to_path_buf();
        fs::create_dir_all(&art_dir).expect("artdir");

        let small_thumb = vec![1_u8; 400];
        let full_res = vec![2_u8; 25_000];
        fs::write(cache.artwork.file("urlhash1"), &small_thumb).expect("small");
        fs::write(cache.artwork.file("trk1"), &full_res).expect("full");

        cache.seed_artwork_url_cache("trk1", "urlhash1");
        assert_eq!(
            fs::read(cache.artwork.file("urlhash1")).expect("read dst"),
            full_res
        );

        // Smaller source must not downgrade a larger destination.
        let tiny = vec![3_u8; 200];
        fs::write(cache.artwork.file("trk_tiny"), &tiny).expect("tiny");
        cache.seed_artwork_url_cache("trk_tiny", "urlhash1");
        assert_eq!(
            fs::read(cache.artwork.file("urlhash1"))
                .expect("read dst")
                .len(),
            full_res.len()
        );

        let _ = fs::remove_dir_all(dir);
    }
}
