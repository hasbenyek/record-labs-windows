//! Settings > Backup & restore `.zip` archive (`AppBackup.kt`), keeping the
//! `"Record Labs Windows"` format v1 manifest for full compatibility with KMP 0.1.9+.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::library::WindowsLibrarySnapshot;
use crate::prefs::PreferencesStore;
use crate::storage::atomic_write;

const MANIFEST: &str = "recordlabs-backup.json";
const PREFERENCES: &str = "preferences.json";
const LIBRARY: &str = "library_snapshot.json";
const SEARCHES: &str = "search_history.json";
const FOLDERS: &str = "local-music-folders.txt";
const EXCLUDED_FOLDERS: &str = "local-music-excluded.txt";

const ACCOUNT_KEYS: &[&str] = &[
    "googleCookie",
    "googleVisitorData",
    "googleDataSyncId",
    "googleAccountName",
    "googleAccountEmail",
    "googleAccountChannelHandle",
    "googleAccountPhoto",
    "lastFmSessionKey",
    "lastFmUsername",
    "lastFmApiKey",
    "lastFmSecret",
    "lastFmApiSecret",
];

const LOCAL_KEYS: &[&str] = &[
    "connectDeviceId",
    "preferencesMigrated",
    "googleSignedOut",
    "windowSessionSaved",
    "windowPlacement",
    "windowWidth",
    "windowHeight",
    "floatingLyricsPosSaved",
    "floatingLyricsPosX",
    "floatingLyricsPosY",
    "lastPlayback",
];

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupManifest {
    app: String,
    version: String,
    format: i32,
    created_at: u64,
    includes_accounts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredBackup {
    pub library: Option<WindowsLibrarySnapshot>,
    pub search_history: Option<Vec<String>>,
    pub settings_count: usize,
}

/// Exports preferences, library snapshot, search history, and local music folder lists
/// into `target` `.zip` atomically via `.tmp`.
pub fn export_backup(
    storage_dir: &Path,
    prefs: &PreferencesStore,
    app_version: &str,
    target: &Path,
    include_accounts: bool,
) -> Result<(), String> {
    let local_set: HashSet<&str> = LOCAL_KEYS.iter().copied().collect();
    let account_set: HashSet<&str> = ACCOUNT_KEYS.iter().copied().collect();

    let filtered_prefs: BTreeMap<&str, &str> = prefs
        .all_entries()
        .iter()
        .filter(|(k, _)| {
            let ks = k.as_str();
            !local_set.contains(ks) && (include_accounts || !account_set.contains(ks))
        })
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);

    let manifest = BackupManifest {
        app: "Record Labs Windows".to_string(),
        version: app_version.to_string(),
        format: 1,
        created_at,
        includes_accounts: include_accounts,
    };

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = target.with_file_name(format!(
        "{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("backup.zip")
    ));

    let write_res = (|| -> Result<(), String> {
        let file = File::create(&tmp).map_err(|e| e.to_string())?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        let manifest_json = serde_json::to_string(&manifest).map_err(|e| e.to_string())?;
        zip.start_file(MANIFEST, opts).map_err(|e| e.to_string())?;
        zip.write_all(manifest_json.as_bytes())
            .map_err(|e| e.to_string())?;

        let prefs_json =
            serde_json::to_string_pretty(&filtered_prefs).map_err(|e| e.to_string())?;
        zip.start_file(PREFERENCES, opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(prefs_json.as_bytes())
            .map_err(|e| e.to_string())?;

        for name in [LIBRARY, SEARCHES, FOLDERS, EXCLUDED_FOLDERS] {
            let p = storage_dir.join(name);
            if p.is_file()
                && let Ok(text) = fs::read(&p)
            {
                zip.start_file(name, opts).map_err(|e| e.to_string())?;
                zip.write_all(&text).map_err(|e| e.to_string())?;
            }
        }
        zip.finish().map_err(|e| e.to_string())?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Validates and restores a Record Labs `.zip` backup without mutating anything on failure.
pub fn restore_backup(
    storage_dir: &Path,
    prefs: &mut PreferencesStore,
    source: &Path,
) -> Result<RestoredBackup, String> {
    let file =
        File::open(source).map_err(|_| "This file is not a Record Labs backup".to_string())?;
    let mut zip =
        ZipArchive::new(file).map_err(|_| "This file is not a Record Labs backup".to_string())?;

    let manifest_raw = read_zip_text(&mut zip, MANIFEST)?
        .ok_or_else(|| "This file is not a Record Labs backup".to_string())?;
    let manifest: BackupManifest = serde_json::from_str(&manifest_raw)
        .map_err(|_| "This file is not a Record Labs backup".to_string())?;
    if manifest.app != "Record Labs Windows" {
        return Err("This file is not a Record Labs backup".to_string());
    }

    let local_set: HashSet<&str> = LOCAL_KEYS.iter().copied().collect();
    let restored_prefs: BTreeMap<String, String> = match read_zip_text(&mut zip, PREFERENCES)? {
        Some(raw) => serde_json::from_str::<BTreeMap<String, String>>(&raw)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(k, _)| !local_set.contains(k.as_str()))
            .collect(),
        None => BTreeMap::new(),
    };

    let library = match read_zip_text(&mut zip, LIBRARY)? {
        Some(raw) => {
            Some(serde_json::from_str::<WindowsLibrarySnapshot>(&raw).map_err(|e| e.to_string())?)
        }
        None => None,
    };
    let search_history = match read_zip_text(&mut zip, SEARCHES)? {
        Some(raw) => Some(serde_json::from_str::<Vec<String>>(&raw).map_err(|e| e.to_string())?),
        None => None,
    };
    let folders = read_zip_text(&mut zip, FOLDERS)?;
    let excluded = read_zip_text(&mut zip, EXCLUDED_FOLDERS)?;

    if let Some(f) = folders {
        atomic_write(&storage_dir.join(FOLDERS), f.as_bytes()).map_err(|e| e.to_string())?;
    }
    if let Some(ex) = excluded {
        atomic_write(&storage_dir.join(EXCLUDED_FOLDERS), ex.as_bytes())
            .map_err(|e| e.to_string())?;
    }

    let settings_count = restored_prefs.len();
    prefs.restore_entries(restored_prefs);
    Ok(RestoredBackup {
        library,
        search_history,
        settings_count,
    })
}

/// Reads and validates only the `library_snapshot.json` inside a KMP / Record Labs `.zip` backup
/// without modifying local settings or folders (used for safe "Merge KMP Backup").
pub fn read_backup_library(source: &Path) -> Result<WindowsLibrarySnapshot, String> {
    let file =
        File::open(source).map_err(|_| "This file is not a Record Labs backup".to_string())?;
    let mut zip =
        ZipArchive::new(file).map_err(|_| "This file is not a Record Labs backup".to_string())?;

    let manifest_raw = read_zip_text(&mut zip, MANIFEST)?
        .ok_or_else(|| "This file is not a Record Labs backup".to_string())?;
    let manifest: BackupManifest = serde_json::from_str(&manifest_raw)
        .map_err(|_| "This file is not a Record Labs backup".to_string())?;
    if manifest.app != "Record Labs Windows" {
        return Err("This file is not a Record Labs backup".to_string());
    }
    let raw = read_zip_text(&mut zip, LIBRARY)?
        .ok_or_else(|| "Backup does not contain listening or library data".to_string())?;
    serde_json::from_str::<WindowsLibrarySnapshot>(&raw)
        .map(WindowsLibrarySnapshot::with_artist_placeholder_renamed)
        .map_err(|e| format!("Failed to read backup library: {e}"))
}

fn read_zip_text(zip: &mut ZipArchive<File>, name: &str) -> Result<Option<String>, String> {
    let Ok(mut entry) = zip.by_name(name) else {
        return Ok(None);
    };
    let mut text = String::new();
    entry.read_to_string(&mut text).map_err(|e| e.to_string())?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_backup_filtering_local_and_account_keys() {
        let dir = std::env::temp_dir().join(format!("rl-backup-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("mkdir");
        let zip_path = dir.join("backup.zip");

        let mut prefs = PreferencesStore::in_memory();
        prefs.put_string("themeStyle", "flat");
        prefs.put_string("googleCookie", "SAPISID=secret");
        prefs.put_string("lastFmSecret", "secret-1");
        prefs.put_string("lastFmApiSecret", "secret-2");
        prefs.put_string("connectDeviceId", "local-only-id");

        export_backup(&dir, &prefs, "0.1.9", &zip_path, false).expect("export");

        let mut restored_prefs = PreferencesStore::in_memory();
        let res = restore_backup(&dir, &mut restored_prefs, &zip_path).expect("restore");
        assert_eq!(res.settings_count, 1);
        assert_eq!(restored_prefs.get_string("themeStyle", ""), "flat");
        assert!(restored_prefs.get("googleCookie").is_none());
        assert!(restored_prefs.get("lastFmSecret").is_none());
        assert!(restored_prefs.get("lastFmApiSecret").is_none());
        assert!(restored_prefs.get("connectDeviceId").is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
