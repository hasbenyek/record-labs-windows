//! Local music folder management, audio tag scanning via `lofty`,
//! and folder cover lookup (`WindowsLocalMusicLibrary.kt`).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lofty::picture::{MimeType, PictureType};
use lofty::prelude::{Accessor as _, AudioFile as _, TaggedFileExt as _};
use lofty::probe::Probe;
use rl_core::models::Track;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::storage::atomic_write;

pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "m4b", "aac", "wav", "ogg", "oga", "opus", "wma", "aiff", "aif", "alac",
    "ape", "wv",
];

/// Computes `"local:<24-hex-sha256>"` track ID (`WindowsLocalMusicLibrary.kt:71, 658`).
pub fn local_track_id(abs_path: &str) -> String {
    let lower = abs_path.to_lowercase();
    let hash = Sha256::digest(lower.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in &hash[..12] {
        use std::fmt::Write as _;
        // INFALLIBLE: writing hex digits into a preallocated String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    format!("local:{hex}")
}

fn excluded_folders(storage_dir: &Path) -> HashSet<String> {
    let path = storage_dir.join("local-music-excluded.txt");
    fs::read_to_string(path)
        .ok()
        .map(|raw| {
            rl_jvm::lines(&raw)
                .into_iter()
                .map(|l| rl_jvm::trim(l).to_lowercase())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub fn configured_folders(storage_dir: &Path, home_dir: &Path) -> Vec<PathBuf> {
    let saved_path = storage_dir.join("local-music-folders.txt");
    let saved: Vec<PathBuf> = fs::read_to_string(saved_path)
        .ok()
        .map(|raw| {
            rl_jvm::lines(&raw)
                .into_iter()
                .map(rl_jvm::trim)
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();

    let defaults = [home_dir.join("Music"), home_dir.join("OneDrive/Music")];
    let hidden = excluded_folders(storage_dir);
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for candidate in saved.into_iter().chain(defaults) {
        let abs = fs::canonicalize(&candidate).unwrap_or(candidate);
        if !abs.is_dir() {
            continue;
        }
        let key = abs.to_string_lossy().to_lowercase();
        if hidden.contains(&key) || !seen.insert(key) {
            continue;
        }
        out.push(abs);
    }
    out
}

pub fn add_folder(storage_dir: &Path, home_dir: &Path, folder: &Path) -> bool {
    if !folder.is_dir() {
        return false;
    }
    let abs = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let key = abs.to_string_lossy().to_lowercase();
    let hidden = excluded_folders(storage_dir);
    if hidden.contains(&key) {
        let remaining: Vec<String> = hidden.into_iter().filter(|h| h != &key).collect();
        let _ = atomic_write(
            &storage_dir.join("local-music-excluded.txt"),
            remaining.join("\n").as_bytes(),
        );
    }
    let mut updated = configured_folders(storage_dir, home_dir);
    if !updated
        .iter()
        .any(|p| p.to_string_lossy().to_lowercase() == key)
    {
        updated.push(abs);
    }
    let body: Vec<String> = updated
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    atomic_write(
        &storage_dir.join("local-music-folders.txt"),
        body.join("\n").as_bytes(),
    )
    .is_ok()
}

pub fn remove_folder(storage_dir: &Path, folder: &Path) {
    let abs = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let key = abs.to_string_lossy().to_lowercase();
    let saved_path = storage_dir.join("local-music-folders.txt");
    let saved: Vec<String> = fs::read_to_string(&saved_path)
        .ok()
        .map(|raw| {
            rl_jvm::lines(&raw)
                .into_iter()
                .map(rl_jvm::trim)
                .filter(|l| !l.is_empty() && l.to_lowercase() != key)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let _ = atomic_write(&saved_path, saved.join("\n").as_bytes());
    let mut hidden = excluded_folders(storage_dir);
    hidden.insert(key);
    let hidden_list: Vec<String> = hidden.into_iter().collect();
    let _ = atomic_write(
        &storage_dir.join("local-music-excluded.txt"),
        hidden_list.join("\n").as_bytes(),
    );
}

pub fn scan_folders(folders: &[PathBuf]) -> Vec<Track> {
    scan_folders_internal(folders, None)
}

pub fn scan_folders_with_cache(storage_dir: &Path, folders: &[PathBuf]) -> Vec<Track> {
    scan_folders_internal(folders, Some(storage_dir))
}

fn scan_folders_internal(folders: &[PathBuf], storage_dir: Option<&Path>) -> Vec<Track> {
    let supported: HashSet<&str> = SUPPORTED_EXTENSIONS.iter().copied().collect();
    let mut seen_ids = HashSet::new();
    let mut tracks = Vec::new();

    for root in folders {
        let walker = WalkDir::new(root).into_iter().filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            name != ".git" && name != "node_modules"
        });
        for entry in walker.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !supported.contains(ext.to_lowercase().as_str()) {
                continue;
            }
            if let Some(track) = read_local_track_with_cache(path, storage_dir)
                && seen_ids.insert(track.id.clone())
            {
                tracks.push(track);
            }
        }
    }

    tracks.sort_by(|a, b| {
        a.artist
            .to_lowercase()
            .cmp(&b.artist.to_lowercase())
            .then_with(|| a.album.to_lowercase().cmp(&b.album.to_lowercase()))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    tracks
}

pub fn read_local_track(path: &Path) -> Option<Track> {
    read_local_track_with_cache(path, None)
}

fn cache_key_for_file(abs_str: &str, path: &Path) -> String {
    let meta = fs::metadata(path).ok();
    let len = meta.as_ref().map_or(0, |m| m.len());
    let mtime_ms = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    let raw = format!("{}|{}|{}", abs_str.to_lowercase(), len, mtime_ms);
    let hash = Sha256::digest(raw.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in &hash[..12] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|s| format!("//{s}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(ToString::to_string))
        .unwrap_or_else(|| raw.into_owned());
    let forward = stripped.replace('\\', "/");
    let trimmed = forward.trim_start_matches('/');
    format!("file:///{trimmed}")
}

fn picture_ext(mime: Option<&MimeType>, data: &[u8]) -> &'static str {
    match mime {
        Some(MimeType::Png) => "png",
        Some(MimeType::Jpeg) => "jpg",
        Some(MimeType::Gif) => "gif",
        _ if data.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
        _ if data.starts_with(b"GIF8") => "gif",
        _ if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" => "webp",
        _ => "jpg",
    }
}

pub fn read_local_track_with_cache(path: &Path, storage_dir: Option<&Path>) -> Option<Track> {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let abs_str = abs.to_string_lossy().into_owned();
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let (fallback_artist, fallback_title) = match stem.split_once(" - ") {
        Some((a, t)) => (a.to_string(), t.to_string()),
        None => (String::new(), stem),
    };

    let (mut title, mut artist, mut album) = (String::new(), String::new(), String::new());
    let mut duration_ms = 0_i64;
    let mut embedded_art_url: Option<String> = None;

    if let Some(dir) = storage_dir {
        let cache_dir = dir.join("local-artwork");
        let cache_name = cache_key_for_file(&abs_str, path);
        for ext in ["jpg", "png", "webp", "gif"] {
            let p = cache_dir.join(format!("{cache_name}.{ext}"));
            if p.is_file() && fs::metadata(&p).is_ok_and(|m| m.len() > 256) {
                embedded_art_url = Some(path_to_file_uri(&p));
                break;
            }
        }
    }

    if let Ok(probe) = Probe::open(path)
        && let Ok(tagged) = probe.read()
    {
        duration_ms = tagged.properties().duration().as_millis() as i64;
        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            if let Some(t) = tag.title() {
                title = t.into_owned();
            }
            if let Some(a) = tag.artist() {
                artist = a.into_owned();
            }
            if let Some(al) = tag.album() {
                album = al.into_owned();
            }
        } else {
            for tag in tagged.tags() {
                if rl_jvm::is_blank(&title)
                    && let Some(t) = tag.title()
                {
                    title = t.into_owned();
                }
                if rl_jvm::is_blank(&artist)
                    && let Some(a) = tag.artist()
                {
                    artist = a.into_owned();
                }
                if rl_jvm::is_blank(&album)
                    && let Some(al) = tag.album()
                {
                    album = al.into_owned();
                }
            }
        }
        if embedded_art_url.is_none()
            && let Some(dir) = storage_dir
        {
            let primary_pics = tagged
                .primary_tag()
                .or_else(|| tagged.first_tag())
                .map(|t| t.pictures())
                .unwrap_or(&[]);
            let chosen =
                primary_pics
                    .iter()
                    .find(|p| p.pic_type() == PictureType::CoverFront && p.data().len() > 256)
                    .or_else(|| primary_pics.iter().find(|p| p.data().len() > 256))
                    .or_else(|| {
                        tagged.tags().iter().flat_map(|t| t.pictures()).find(|p| {
                            p.pic_type() == PictureType::CoverFront && p.data().len() > 256
                        })
                    })
                    .or_else(|| {
                        tagged
                            .tags()
                            .iter()
                            .flat_map(|t| t.pictures())
                            .find(|p| p.data().len() > 256)
                    });
            if let Some(pic) = chosen {
                let cache_dir = dir.join("local-artwork");
                let cache_name = cache_key_for_file(&abs_str, path);
                let ext = picture_ext(pic.mime_type(), pic.data());
                let dest = cache_dir.join(format!("{cache_name}.{ext}"));
                if atomic_write(&dest, pic.data()).is_ok() {
                    embedded_art_url = Some(path_to_file_uri(&dest));
                }
            }
        }
    }

    if rl_jvm::is_blank(&title) {
        title = fallback_title;
    }
    if rl_jvm::is_blank(&artist) {
        artist = if rl_jvm::is_blank(&fallback_artist) {
            "Local Music".to_string()
        } else {
            fallback_artist
        };
    }
    if rl_jvm::is_blank(&album) {
        album = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
    }

    let artwork_url =
        embedded_art_url.or_else(|| folder_artwork(path).map(|p| path_to_file_uri(&p)));
    Some(Track {
        id: local_track_id(&abs_str),
        title,
        artist,
        album,
        streams: String::new(),
        artwork_url,
        duration_ms,
        explicit: false,
        music_video_type: None,
        is_official: true,
        local_path: Some(abs_str),
    })
}

pub fn folder_artwork(file: &Path) -> Option<PathBuf> {
    let parent = file.parent()?.is_dir().then(|| file.parent())??;
    let pictures: Vec<PathBuf> = fs::read_dir(parent)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    matches!(e.to_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp")
                })
                && fs::metadata(p).is_ok_and(|m| m.len() > 256)
        })
        .collect();
    if pictures.is_empty() {
        return None;
    }
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let find_named = |names: &[&str]| {
        pictures.iter().find(|p| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| names.contains(&s.to_lowercase().as_str()))
        })
    };
    if let Some(p) = find_named(&[stem.as_str()]) {
        return Some(p.clone());
    }
    if let Some(p) = find_named(&["cover", "folder", "front", "album", "albumart", "artwork"]) {
        return Some(p.clone());
    }
    if let Some(p) = pictures
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_lowercase().starts_with("albumart"))
        })
        .max_by_key(|p| fs::metadata(p).map_or(0, |m| m.len()))
    {
        return Some(p.clone());
    }
    if let Some(p) = pictures.iter().find(|p| {
        p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
            let lower = s.to_lowercase();
            lower.contains("cover") || lower.contains("front") || lower.contains("folder")
        })
    }) {
        return Some(p.clone());
    }
    if pictures.len() == 1 {
        Some(pictures[0].clone())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_stable_local_track_id_from_lowercase_path() {
        let id1 = local_track_id("C:\\Music\\Song.mp3");
        let id2 = local_track_id("c:\\music\\song.mp3");
        assert_eq!(id1, id2);
        assert!(id1.starts_with("local:"));
        assert_eq!(id1.len(), 6 + 24);
    }

    #[test]
    fn path_to_file_uri_strips_windows_extended_prefix() {
        let p = Path::new(r"\\?\C:\Users\Test\Music\cover.jpg");
        assert_eq!(path_to_file_uri(p), "file:///C:/Users/Test/Music/cover.jpg");
    }
}
