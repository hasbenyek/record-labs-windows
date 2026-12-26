//! App data directory resolution, `installId` hashing, atomic file writes,
//! and cross-install `library_snapshot.json` sync (`WindowsStorage.kt` & `Platform.kt`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

static ANDROID_STORAGE_DIRS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();

/// Registers the Android app's private `filesDir` and `cacheDir` before [`StoragePaths::resolve`].
pub fn set_android_storage_dirs(data_dir: PathBuf, cache_dir: PathBuf) {
    let _ = ANDROID_STORAGE_DIRS.set((data_dir, cache_dir));
}

/// Resolved application directories for the current OS.
#[derive(Debug, Clone)]
pub struct StoragePaths {
    pub install_id: String,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub legacy_dirs: Vec<PathBuf>,
}

/// Computes `installId` identically to `WindowsStorage.kt:16`
/// (`root.absolutePath.hashCode().toUInt().toString(16)`).
pub fn install_id_for_root(root_path: &str) -> String {
    let hash = rl_jvm::java_string_hash_code(root_path) as u32;
    format!("{hash:x}")
}

/// Atomically replaces `path` via a sibling `.tmp` file (falling back to direct write).
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.json");
    let tmp = path.with_file_name(format!("{file_name}.tmp"));
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    fs::write(path, bytes)
}

/// Syncs the newest sibling `library_snapshot.json` (> 200 bytes) into `target_dir` if
/// missing or strictly newer AND larger (`WindowsStorage.kt:31-42`).
pub fn sync_newest_library_snapshot(parent_dir: &Path, target_dir: &Path) {
    let target_lib = target_dir.join("library_snapshot.json");
    let Ok(entries) = fs::read_dir(parent_dir) else {
        return;
    };
    let mut best: Option<(SystemTime, u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() || dir == target_dir {
            continue;
        }
        let candidate = dir.join("library_snapshot.json");
        let Ok(meta) = fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() || meta.len() <= 200 {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if best
            .as_ref()
            .is_none_or(|(b_time, _, _)| modified > *b_time)
        {
            best = Some((modified, meta.len(), candidate));
        }
    }
    let Some((best_time, best_len, best_path)) = best else {
        return;
    };
    let should_copy = match fs::metadata(&target_lib) {
        Ok(target_meta) => {
            let target_time = target_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            best_time > target_time && best_len > target_meta.len()
        }
        Err(_) => true,
    };
    if should_copy {
        let _ = fs::create_dir_all(target_dir);
        let _ = fs::copy(&best_path, &target_lib);
    }
}

/// Non-destructively copies missing companion data files (search history, music tokens,
/// radio history, recap artist avatars) from the newest sibling install folder in `parent_dir`
/// into `target_dir` so an in-app KMP -> Rust update preserves every companion cache/setting.
pub fn sync_missing_companion_files(parent_dir: &Path, target_dir: &Path) {
    const COMPANION_FILES: &[&str] = &[
        "search_history.json",
        "musixmatch-token.txt",
        "apple-music-token.txt",
        "radio_history.json",
        "recap_artist_avatars.json",
    ];
    let Ok(entries) = fs::read_dir(parent_dir) else {
        return;
    };
    let siblings: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p != target_dir)
        .collect();
    if siblings.is_empty() {
        return;
    }
    for name in COMPANION_FILES {
        let dst = target_dir.join(name);
        if fs::metadata(&dst).is_ok_and(|m| m.is_file() && m.len() > 0) {
            continue;
        }
        let mut best: Option<(SystemTime, PathBuf)> = None;
        for dir in &siblings {
            let src = dir.join(name);
            let Ok(meta) = fs::metadata(&src) else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| modified > *t) {
                best = Some((modified, src));
            }
        }
        if let Some((_, src)) = best {
            let _ = fs::create_dir_all(target_dir);
            let _ = fs::copy(src, dst);
        }
    }
}

impl StoragePaths {
    /// Resolves data and cache roots for Windows, Linux, or macOS, including any legacy
    /// KMP directories (`%LOCALAPPDATA%\RecordLabs` or `$HOME/AppData/Local/RecordLabs`).
    pub fn resolve(install_root: Option<&Path>) -> Self {
        let install_id = install_root
            .and_then(|p| p.to_str())
            .map_or_else(|| "development".to_string(), install_id_for_root);
        #[cfg_attr(target_os = "android", allow(unused_variables))]
        let home = env_path("USERPROFILE")
            .or_else(|| env_path("HOME"))
            .unwrap_or_else(|| PathBuf::from("."));

        #[cfg(target_os = "windows")]
        let (data_dir, cache_dir, legacy_dirs) = {
            let local = env_path("LOCALAPPDATA")
                .or_else(|| env_path("APPDATA"))
                .unwrap_or_else(|| home.join("AppData").join("Local"));
            let parent = local.join("RecordLabs");
            let target = resolve_windows_target_dir(&parent, &install_id);
            sync_newest_library_snapshot(&parent, &target);
            sync_missing_companion_files(&parent, &target);
            (target.clone(), target, vec![parent])
        };

        #[cfg(target_os = "linux")]
        let (data_dir, cache_dir, legacy_dirs) = {
            let data_home = env_path("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
            let cache_home = env_path("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
            let data = data_home.join("record-labs");
            let cache = cache_home.join("record-labs");
            // Legacy WindowsStorage.kt bug wrote Linux data under $HOME/AppData/Local/RecordLabs/<id>.
            let legacy_parent = home.join("AppData/Local/RecordLabs");
            sync_newest_library_snapshot(&legacy_parent, &data);
            sync_missing_companion_files(&legacy_parent, &data);
            (data, cache, vec![legacy_parent])
        };

        #[cfg(target_os = "macos")]
        let (data_dir, cache_dir, legacy_dirs) = {
            let app_support = home.join("Library/Application Support/RecordLabs");
            let caches = home.join("Library/Caches/RecordLabs");
            let legacy_parent = home.join("AppData/Local/RecordLabs");
            sync_newest_library_snapshot(&legacy_parent, &app_support);
            sync_missing_companion_files(&legacy_parent, &app_support);
            (app_support, caches, vec![legacy_parent])
        };

        #[cfg(target_os = "android")]
        let (data_dir, cache_dir, legacy_dirs) = {
            let (data, cache) = ANDROID_STORAGE_DIRS.get().cloned().unwrap_or_else(|| {
                let fallback = PathBuf::from("/data/local/tmp/record-labs");
                (fallback.clone(), fallback.join("cache"))
            });
            (data, cache, Vec::new())
        };

        #[cfg(target_os = "ios")]
        let (data_dir, cache_dir, legacy_dirs) = {
            let data = home.join("Documents/RecordLabs");
            let cache = home.join("Library/Caches/RecordLabs");
            (data, cache, Vec::new())
        };

        #[cfg(not(any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos",
            target_os = "android",
            target_os = "ios"
        )))]
        let (data_dir, cache_dir, legacy_dirs) = {
            let dir = home.join(".record-labs");
            (dir.clone(), dir, Vec::new())
        };

        Self {
            install_id,
            data_dir,
            cache_dir,
            legacy_dirs,
        }
    }
}

#[cfg(target_os = "windows")]
fn resolve_windows_target_dir(parent: &Path, install_id: &str) -> PathBuf {
    let direct = parent.join(install_id);
    if direct.exists() {
        return direct;
    }
    let prefix = format!("{install_id}-");
    if let Ok(entries) = fs::read_dir(parent) {
        let mut best: Option<(SystemTime, PathBuf)> = None;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&prefix))
            {
                let mod_t = fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                if best.as_ref().is_none_or(|(t, _)| mod_t > *t) {
                    best = Some((mod_t, p));
                }
            }
        }
        if let Some((_, found)) = best {
            return found;
        }
    }
    direct
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_id_matches_java_hash_code_hex() {
        assert_eq!(install_id_for_root("abc"), format!("{:x}", 96354_u32));
        let neg = rl_jvm::java_string_hash_code("C:\\Program Files\\Record Labs") as u32;
        assert_eq!(
            install_id_for_root("C:\\Program Files\\Record Labs"),
            format!("{neg:x}")
        );
    }

    #[test]
    fn atomic_write_replaces_file() {
        let dir = std::env::temp_dir().join(format!("rl-store-test-{}", uuid::Uuid::new_v4()));
        let file = dir.join("test.json");
        atomic_write(&file, b"{\"ok\":true}").expect("write");
        assert_eq!(fs::read_to_string(&file).expect("read"), "{\"ok\":true}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_missing_companion_files_copies_missing_without_overwriting() {
        let parent =
            std::env::temp_dir().join(format!("rl-companion-test-{}", uuid::Uuid::new_v4()));
        let sibling = parent.join("33eeeaef");
        let target = parent.join("target");
        fs::create_dir_all(&sibling).expect("sibling");
        fs::create_dir_all(&target).expect("target");
        fs::write(sibling.join("search_history.json"), b"[\"hindia\"]").expect("write sibling");
        fs::write(sibling.join("musixmatch-token.txt"), b"tok-old").expect("write tok");
        fs::write(target.join("musixmatch-token.txt"), b"tok-new").expect("write target tok");

        sync_missing_companion_files(&parent, &target);

        assert_eq!(
            fs::read_to_string(target.join("search_history.json")).expect("copied"),
            "[\"hindia\"]"
        );
        assert_eq!(
            fs::read_to_string(target.join("musixmatch-token.txt")).expect("preserved"),
            "tok-new"
        );
        let _ = fs::remove_dir_all(&parent);
    }
}
