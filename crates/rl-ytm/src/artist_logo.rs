//! Apple Music artist logo lookups, name keys, PNG scaling, and index cache,
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsArtistLogoRepository.kt`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

pub const FOUND_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
pub const MISSING_TTL_MS: i64 = 3 * 24 * 60 * 60 * 1_000;
pub const LOGO_WIDTH: i32 = 1200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ArtistLogoEntry {
    #[serde(default)]
    pub artist_id: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub checked_at: i64,
}

fn non_alnum_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"[^\p{L}\p{N}]+").expect("INFALLIBLE: static regex")
    })
}

fn image_ext_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"bb\.(jpg|jpeg|webp)$").expect("INFALLIBLE: static regex")
    })
}

/// Port of `WindowsArtistLogoRepository.nameKey`.
pub fn name_key(artist_name: &str) -> String {
    let nfkc: String = artist_name.nfkc().collect();
    let lowered = nfkc.to_lowercase().replace('&', "and");
    non_alnum_regex().replace_all(&lowered, "").into_owned()
}

/// Matches the exact artist inside an Apple Music `/v1/catalog/us/search` payload.
pub fn find_matching_artist_id(search_json: &str, artist_name: &str) -> Option<String> {
    let key = name_key(artist_name);
    if key.is_empty() {
        return None;
    }
    let root: serde_json::Value = serde_json::from_str(search_json).ok()?;
    let artists = root
        .get("results")?
        .get("artists")?
        .get("data")?
        .as_array()?;

    for item in artists {
        let obj = item.as_object()?;
        let name = obj
            .get("attributes")
            .and_then(|a| a.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("");
        let id = obj.get("id").and_then(|v| v.as_str());
        if let Some(artist_id) = id
            && name_key(name) == key
        {
            return Some(artist_id.to_string());
        }
    }
    None
}

/// Extracts and scales `musicContentColorLogoTrimmed` to a transparent PNG URL.
pub fn extract_logo_url(details_json: &str) -> Option<String> {
    let root: serde_json::Value = serde_json::from_str(details_json).ok()?;
    let logo = root
        .get("data")?
        .as_array()?
        .first()?
        .get("attributes")?
        .get("editorialArtwork")?
        .get("musicContentColorLogoTrimmed")?
        .as_object()?;
    let template = logo.get("url")?.as_str()?;
    let width = logo.get("width")?.as_i64().filter(|&w| w > 0)? as i32;
    let height = logo.get("height")?.as_i64().filter(|&h| h > 0)? as i32;

    let target_width = LOGO_WIDTH.min(width);
    let target_height = (i64::from(target_width) * i64::from(height) / i64::from(width)).max(1);
    let sized = template
        .replace("{w}", &target_width.to_string())
        .replace("{h}", &target_height.to_string());
    Some(image_ext_regex().replace(&sized, "bb.png").into_owned())
}

pub fn load_index(index_path: &Path) -> HashMap<String, ArtistLogoEntry> {
    if !index_path.is_file() {
        return HashMap::new();
    }
    fs::read_to_string(index_path)
        .ok()
        .and_then(|txt| serde_json::from_str(&txt).ok())
        .unwrap_or_default()
}

pub fn save_index(
    directory: &Path,
    entries: &HashMap<String, ArtistLogoEntry>,
) -> std::io::Result<()> {
    fs::create_dir_all(directory)?;
    let temp = directory.join("index.json.tmp");
    let target = directory.join("index.json");
    let json = serde_json::to_string(entries).map_err(std::io::Error::other)?;
    fs::write(&temp, &json)?;
    if fs::rename(&temp, &target).is_err() {
        fs::write(&target, json)?;
        let _ = fs::remove_file(&temp);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_key_normalizes_nfkc_ampersand_and_punctuation() {
        assert_eq!(name_key("Simon & Garfunkel"), "simonandgarfunkel");
        assert_eq!(name_key("ＡＢＣ－１２３!"), "abc123");
    }

    #[test]
    fn find_artist_and_extract_logo_url() {
        let search = r#"{"results":{"artists":{"data":[{"id":"111","attributes":{"name":"Other"}},{"id":"222","attributes":{"name":"Simon & Garfunkel"}}]}}}"#;
        assert_eq!(
            find_matching_artist_id(search, "Simon and Garfunkel"),
            Some("222".to_string())
        );

        let details = r#"{"data":[{"attributes":{"editorialArtwork":{"musicContentColorLogoTrimmed":{"url":"https://is1-ssl.mzstatic.com/image/thumb/{w}x{h}bb.jpg","width":2400,"height":600}}}}]}"#;
        assert_eq!(
            extract_logo_url(details),
            Some("https://is1-ssl.mzstatic.com/image/thumb/1200x300bb.png".to_string())
        );
    }
}
