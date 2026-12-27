//! GitHub Releases updater logic, version parsing, SHA-256 verification,
//! and Windows/Linux/macOS installer script generation,
//! ported from `shared/src/jvmSharedMain/kotlin/com/recordlabs/desktop/data/AppUpdater.kt`
//! and `AndroidUpdates.kt` (plus macOS `.dmg` support from `record-labs-macos-latest`).

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DESKTOP_GITHUB_REPO: &str = "hasbenyek/record-labs-windows";
pub const ANDROID_GITHUB_REPO: &str = "hasbenyek/record-labs";
pub const ANDROID_RELEASE_PACKAGE: &str = "com.recordlabs.music.debug";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopRelease {
    pub version: String,
    pub notes: String,
    pub download_url: String,
    pub file_name: String,
    pub size: i64,
    pub sha256: Option<String>,
    pub page_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidRelease {
    pub version: String,
    pub notes: String,
    pub apk_url: String,
    pub size: i64,
    pub page_url: String,
}

fn file_version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)^RecordLabs-([0-9][0-9A-Za-z.\-]*?)\.(msi|exe|deb|rpm|appimage)(\.part|\.sha256)?$")
            .expect("INFALLIBLE: static regex")
    })
}

fn file_version_mac_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)^RecordLabs-([0-9][0-9A-Za-z.\-]*?)\.(msi|exe|deb|rpm|appimage|dmg|apk)(\.part|\.sha256)?$")
            .expect("INFALLIBLE: static regex")
    })
}

/// Extracts version from an installer filename (`RecordLabs-0.1.9.msi`, etc.).
pub fn version_of_file(name: &str) -> Option<String> {
    file_version_regex()
        .captures(name)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string())
}

/// Variant of [`version_of_file`] that also recognizes macOS `.dmg` packages.
pub fn version_of_file_with_dmg(name: &str) -> Option<String> {
    file_version_mac_regex()
        .captures(name)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string())
}

/// Port of `AppUpdater.parseVersion`.
pub fn parse_version(version: &str) -> Vec<i32> {
    let stripped = rl_jvm::trim(version);
    let stripped = stripped.strip_prefix('v').unwrap_or(stripped);
    let stripped = stripped.strip_prefix('V').unwrap_or(stripped);
    let core = stripped
        .split('-')
        .next()
        .unwrap_or("")
        .split('+')
        .next()
        .unwrap_or("");
    let raw_parts: Vec<&str> = core
        .split('.')
        .map(|part| {
            let end = part
                .char_indices()
                .take_while(|(_, c)| c.is_ascii_digit())
                .last()
                .map_or(0, |(idx, ch)| idx + ch.len_utf8());
            &part[..end]
        })
        .collect();
    if raw_parts.is_empty() || raw_parts.iter().any(|p| p.is_empty()) {
        return Vec::new();
    }
    raw_parts
        .into_iter()
        .map(|p| p.parse::<i32>().unwrap_or(0))
        .collect()
}

/// Positive when `a` is newer than `b` (`AppUpdater.compareVersions`).
pub fn compare_versions(a: &str, b: &str) -> i32 {
    let left = parse_version(a);
    let right = parse_version(b);
    let max_len = left.len().max(right.len());
    for index in 0..max_len {
        let diff = left.get(index).copied().unwrap_or(0) - right.get(index).copied().unwrap_or(0);
        if diff != 0 {
            return diff;
        }
    }
    0
}

/// Port of `AndroidUpdates.versionParts` (`"1.9.9.c"` -> `[1, 9, 9]`).
pub fn android_version_parts(version: &str) -> Vec<i32> {
    let core = rl_jvm::trim(version)
        .split('-')
        .next()
        .unwrap_or("")
        .split('+')
        .next()
        .unwrap_or("");
    core.split('.')
        .map(|part| {
            let end = part
                .char_indices()
                .take_while(|(_, c)| c.is_ascii_digit())
                .last()
                .map_or(0, |(idx, ch)| idx + ch.len_utf8());
            &part[..end]
        })
        .take_while(|p| !p.is_empty())
        .map(|p| p.parse::<i32>().unwrap_or(0))
        .collect()
}

/// Positive when `a` is newer than `b` (`AndroidUpdates.compareVersions`).
pub fn compare_android_versions(a: &str, b: &str) -> i32 {
    let left = android_version_parts(a);
    let right = android_version_parts(b);
    let max_len = left.len().max(right.len());
    for index in 0..max_len {
        let diff = left.get(index).copied().unwrap_or(0) - right.get(index).copied().unwrap_or(0);
        if diff != 0 {
            return diff;
        }
    }
    0
}

fn json_flag(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
    match obj.get(key) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s == "true",
        _ => false,
    }
}

fn asset_name(asset: &serde_json::Value) -> &str {
    asset.get("name").and_then(|v| v.as_str()).unwrap_or("")
}

fn ends_with_ci(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len() && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

fn mac_dmg_for<'a>(
    assets: &'a [&'a serde_json::Value],
    is_apple_silicon: bool,
) -> Option<&'a serde_json::Value> {
    let words: &[&str] = if is_apple_silicon {
        &["arm64", "aarch64", "apple-silicon"]
    } else {
        &["x64", "x86_64", "intel"]
    };
    let dmgs: Vec<&'a serde_json::Value> = assets
        .iter()
        .copied()
        .filter(|asset| ends_with_ci(asset_name(asset), ".dmg"))
        .collect();
    if let Some(exact) = dmgs.iter().copied().find(|asset| {
        let lower = asset_name(asset).to_lowercase();
        let base = lower.strip_suffix(".dmg").unwrap_or(&lower);
        words
            .iter()
            .any(|w| base.ends_with(&format!("-{w}")) || base.ends_with(&format!("_{w}")))
    }) {
        return Some(exact);
    }
    if let Some(univ) = dmgs
        .iter()
        .copied()
        .find(|asset| asset_name(asset).to_lowercase().contains("universal"))
    {
        return Some(univ);
    }
    if dmgs.len() == 1 {
        return dmgs.first().copied();
    }
    None
}

fn apk_for<'a>(
    assets: &'a [&'a serde_json::Value],
    is_arm64: bool,
) -> Option<&'a serde_json::Value> {
    let apks: Vec<&'a serde_json::Value> = assets
        .iter()
        .copied()
        .filter(|asset| ends_with_ci(asset_name(asset), ".apk"))
        .collect();
    let preferred: &[&str] = if is_arm64 {
        &["arm64-v8a", "arm64", "aarch64"]
    } else {
        &["x86_64", "x64"]
    };
    let opposite: &[&str] = if is_arm64 {
        &["x86_64", "x64", "armeabi"]
    } else {
        &["arm64", "aarch64", "armeabi"]
    };
    if let Some(exact) = apks.iter().copied().find(|asset| {
        let lower = asset_name(asset).to_lowercase();
        preferred.iter().any(|w| lower.contains(w))
    }) {
        return Some(exact);
    }
    if let Some(neutral) = apks.iter().copied().find(|asset| {
        let lower = asset_name(asset).to_lowercase();
        !opposite.iter().any(|w| lower.contains(w))
    }) {
        return Some(neutral);
    }
    apks.first().copied()
}

/// Selects the matching release from GitHub `/releases` (array) or `/releases/latest` (object).
pub fn select_desktop_release(
    github_json: &str,
    pkg_type: &str,
    is_apple_silicon: bool,
    repository: &str,
) -> Option<DesktopRelease> {
    let value: serde_json::Value = serde_json::from_str(github_json).ok()?;
    let releases: Vec<&serde_json::Map<String, serde_json::Value>> = match &value {
        serde_json::Value::Array(arr) => arr.iter().filter_map(|v| v.as_object()).collect(),
        serde_json::Value::Object(obj) => vec![obj],
        _ => return None,
    };

    let pkg_lower = pkg_type.to_lowercase();

    for obj in releases {
        if json_flag(obj, "draft") || json_flag(obj, "prerelease") {
            continue;
        }
        let Some(tag) = obj.get("tag_name").and_then(|v| v.as_str()) else {
            continue;
        };
        let trimmed_tag = rl_jvm::trim(tag);
        let stripped = trimmed_tag.strip_prefix('v').unwrap_or(trimmed_tag);
        let version = stripped.strip_prefix('V').unwrap_or(stripped).to_string();
        if parse_version(&version).is_empty() {
            continue;
        }

        let assets: Vec<&serde_json::Value> = obj
            .get("assets")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter(|item| item.is_object()).collect())
            .unwrap_or_default();

        let asset = match pkg_lower.as_str() {
            "deb" => assets
                .iter()
                .copied()
                .find(|a| ends_with_ci(asset_name(a), ".deb")),
            "rpm" => assets
                .iter()
                .copied()
                .find(|a| ends_with_ci(asset_name(a), ".rpm")),
            "appimage" => assets
                .iter()
                .copied()
                .find(|a| ends_with_ci(asset_name(a), ".appimage")),
            "dmg" => mac_dmg_for(&assets, is_apple_silicon),
            "apk" => apk_for(&assets, is_apple_silicon),
            _ => assets
                .iter()
                .copied()
                .find(|a| ends_with_ci(asset_name(a), ".msi"))
                .or_else(|| {
                    assets
                        .iter()
                        .copied()
                        .find(|a| ends_with_ci(asset_name(a), ".exe"))
                }),
        };
        let Some(asset) = asset else {
            continue;
        };
        let Some(download_url) = asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
        else {
            continue;
        };
        let original_name = asset_name(asset);
        let extension = if ends_with_ci(original_name, ".AppImage") {
            "AppImage".to_string()
        } else {
            original_name
                .rsplit_once('.')
                .map_or_else(|| pkg_lower.clone(), |(_, ext)| ext.to_lowercase())
        };
        let notes =
            rl_jvm::trim(obj.get("body").and_then(|v| v.as_str()).unwrap_or("")).to_string();
        let size = asset.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
        let sha256 = asset.get("digest").and_then(|v| v.as_str()).and_then(|d| {
            if d.len() >= 7 && d[..7].eq_ignore_ascii_case("sha256:") {
                Some(d[7..].to_string())
            } else {
                None
            }
        });
        let page_url = obj.get("html_url").and_then(|v| v.as_str()).map_or_else(
            || format!("https://github.com/{repository}/releases"),
            ToOwned::to_owned,
        );

        return Some(DesktopRelease {
            version: version.clone(),
            notes,
            download_url,
            file_name: format!("RecordLabs-{version}.{extension}"),
            size,
            sha256,
            page_url,
        });
    }
    None
}

/// Port of `AndroidUpdates.fetchLatest`.
pub fn select_android_release(github_json: &str, repository: &str) -> Option<AndroidRelease> {
    let arr = serde_json::from_str::<serde_json::Value>(github_json)
        .ok()?
        .as_array()?
        .clone();
    for item in &arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if json_flag(obj, "draft") || json_flag(obj, "prerelease") {
            continue;
        }
        let Some(tag) = obj.get("tag_name").and_then(|v| v.as_str()) else {
            continue;
        };
        let lower = rl_jvm::trim(tag).to_lowercase();
        let s = lower.strip_prefix("android-").unwrap_or(&lower);
        let s = s.strip_prefix("android").unwrap_or(s);
        let s = s.strip_prefix('v').unwrap_or(s);
        let version = s.trim_matches(|c| c == '-' || c == '_').to_string();
        if android_version_parts(&version).is_empty() {
            continue;
        }
        let apk = obj
            .get("assets")
            .and_then(|v| v.as_array())
            .and_then(|assets| {
                assets
                    .iter()
                    .find(|a| a.is_object() && ends_with_ci(asset_name(a), ".apk"))
            });
        let Some(apk) = apk else {
            continue;
        };
        let Some(apk_url) = apk
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
        else {
            continue;
        };
        return Some(AndroidRelease {
            version,
            notes: rl_jvm::trim(obj.get("body").and_then(|v| v.as_str()).unwrap_or("")).to_string(),
            apk_url,
            size: apk.get("size").and_then(|v| v.as_i64()).unwrap_or(0),
            page_url: obj.get("html_url").and_then(|v| v.as_str()).map_or_else(
                || format!("https://github.com/{repository}/releases"),
                ToOwned::to_owned,
            ),
        });
    }
    None
}

/// Port of `AppUpdater.cleanUp` last-install problem parsing.
pub fn format_install_problem(last_install_txt: &str, current_version: &str) -> Option<String> {
    let trimmed = rl_jvm::trim(last_install_txt);
    if trimmed.is_empty() {
        return None;
    }
    let (target, code_raw) = trimmed.split_once(' ').unwrap_or((trimmed, ""));
    let code = rl_jvm::trim(code_raw).parse::<i32>().ok()?;
    if compare_versions(target, current_version) > 0 && code != 0 && code != 3010 {
        if code == 1602 || code == 1223 {
            Some(format!("The update to {target} was cancelled."))
        } else {
            Some(format!(
                "The update to {target} didn't finish (code {code}). Try again from here."
            ))
        }
    } else {
        None
    }
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

pub fn verify_existing_download(updates_dir: &Path, release: &DesktopRelease) -> Option<PathBuf> {
    let file = updates_dir.join(&release.file_name);
    if !file.is_file() {
        return None;
    }
    let meta = fs::metadata(&file).ok()?;
    if release.size > 0 && meta.len() != release.size as u64 {
        return None;
    }
    if let Some(expected_hash) = &release.sha256 {
        let sidecar = updates_dir.join(format!("{}.sha256", release.file_name));
        let saved = if sidecar.is_file() {
            fs::read_to_string(&sidecar)
                .ok()
                .map(|s| rl_jvm::trim(&s).to_string())
        } else {
            None
        };
        let hash = match saved {
            Some(h) if !h.is_empty() => h,
            _ => sha256_file(&file).ok()?,
        };
        if !hash.eq_ignore_ascii_case(expected_hash) {
            return None;
        }
    }
    Some(file)
}

fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Generates Windows `install-update.ps1` bytes (UTF-8 BOM + CRLF).
pub fn render_windows_install_script(
    pid: u32,
    installer_path: &str,
    exe_path: &str,
    updates_dir: &str,
    version: &str,
    relaunch: bool,
) -> Vec<u8> {
    let install_dir = exe_path
        .rsplit_once(['\\', '/'])
        .map(|(parent, _)| parent)
        .unwrap_or("")
        .trim_end_matches(['\\', '/']);
    let updates_clean = updates_dir.trim_end_matches(['\\', '/']);
    let log = format!("{updates_clean}\\install-{version}.log");
    let result_path = format!("{updates_clean}\\last-install.txt");
    let is_msi = ends_with_ci(installer_path, ".msi");
    let msi_args = format!(
        "/i \"{installer_path}\" /passive /norestart INSTALLDIR=\"{install_dir}\" /l*v \"{log}\""
    );

    let mut lines = vec![
        "$ErrorActionPreference = 'Continue'".to_string(),
        format!(
            "try {{ Wait-Process -Id {pid} -Timeout 120 -ErrorAction SilentlyContinue }} catch {{}}"
        ),
        "Start-Sleep -Milliseconds 700".to_string(),
        "$code = -1".to_string(),
        "try {".to_string(),
        if is_msi {
            format!(
                "  $p = Start-Process -FilePath 'msiexec.exe' -ArgumentList {} -Wait -PassThru",
                ps_quote(&msi_args)
            )
        } else {
            format!(
                "  $p = Start-Process -FilePath {} -Wait -PassThru",
                ps_quote(installer_path)
            )
        },
        "  $code = $p.ExitCode".to_string(),
        "} catch { $code = 1223 }".to_string(),
        format!(
            "Set-Content -Path {} -Value ({} + ' ' + $code)",
            ps_quote(&result_path),
            ps_quote(version)
        ),
    ];
    if relaunch {
        lines.push(format!("Start-Process -FilePath {}", ps_quote(exe_path)));
    }
    let body = format!("{}\r\n", lines.join("\r\n"));
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// Generates Linux `install-update.sh`.
pub fn render_linux_install_script(
    pid: u32,
    pkg_type: &str,
    installer_path: &str,
    exe_path: &str,
    result_path: &str,
    version: &str,
    relaunch: bool,
) -> String {
    let is_appimage = pkg_type == "appimage" || ends_with_ci(installer_path, ".AppImage");
    let is_deb = pkg_type == "deb" || ends_with_ci(installer_path, ".deb");
    let is_rpm = pkg_type == "rpm" || ends_with_ci(installer_path, ".rpm");

    let mut lines = vec![
        "#!/bin/sh".to_string(),
        format!("pid={pid}"),
        "while kill -0 \"$pid\" 2>/dev/null; do sleep 0.1; done".to_string(),
    ];
    if is_appimage {
        lines.push(format!("cp '{installer_path}' '{exe_path}'"));
        lines.push("code=$?".to_string());
        lines.push(format!("chmod +x '{exe_path}'"));
    } else if is_deb {
        lines.push(format!("pkexec sh -c \"dpkg -i '{installer_path}'\""));
        lines.push("code=$?".to_string());
    } else if is_rpm {
        lines.push(format!(
            "pkexec sh -c \"rpm -Uvh --replacepkgs '{installer_path}'\""
        ));
        lines.push("code=$?".to_string());
    } else {
        lines.push("code=1".to_string());
    }
    lines.push(format!("echo '{version}' $code > '{result_path}'"));
    if relaunch {
        lines.push("if [ $code -eq 0 ]; then".to_string());
        lines.push(format!("  '{exe_path}' &"));
        lines.push("fi".to_string());
    }
    format!("{}\n", lines.join("\n"))
}

/// Generates macOS `install-update.sh` (DMG mount -> `ditto` -> `xattr` quarantine removal -> atomic swap).
pub fn render_mac_install_script(
    pid: u32,
    dmg_path: &str,
    app_bundle_path: &str,
    result_path: &str,
    version: &str,
    relaunch: bool,
) -> String {
    let folder = Path::new(app_bundle_path)
        .parent()
        .map_or("", |p| p.to_str().unwrap_or(""));
    let staged = format!("{folder}/.Record Labs.update.app");
    let old = format!("{folder}/.Record Labs.old.app");

    let mut lines = vec![
        "#!/bin/sh".to_string(),
        format!("pid={pid}"),
        "while kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done".to_string(),
        format!("dmg={}", sh_quote(dmg_path)),
        format!("app={}", sh_quote(app_bundle_path)),
        format!("staged={}", sh_quote(&staged)),
        format!("old={}", sh_quote(&old)),
        "mnt=$(mktemp -d /tmp/recordlabs-update.XXXXXX)".to_string(),
        "code=4".to_string(),
        "if hdiutil attach -nobrowse -noautoopen -readonly -mountpoint \"$mnt\" \"$dmg\" >/dev/null 2>&1; then".to_string(),
        "  src=$(find \"$mnt\" -maxdepth 1 -name '*.app' | head -n 1)".to_string(),
        "  code=3".to_string(),
        "  rm -rf \"$staged\"".to_string(),
        "  if [ -n \"$src\" ] && ditto \"$src\" \"$staged\" 2>/dev/null; then".to_string(),
        "    xattr -dr com.apple.quarantine \"$staged\" 2>/dev/null".to_string(),
        "    rm -rf \"$old\"".to_string(),
        "    if mv \"$app\" \"$old\" 2>/dev/null; then".to_string(),
        "      if mv \"$staged\" \"$app\"; then code=0; rm -rf \"$old\"; else mv \"$old\" \"$app\"; code=2; fi".to_string(),
        "    else".to_string(),
        "      code=2".to_string(),
        "    fi".to_string(),
        "  fi".to_string(),
        "  rm -rf \"$staged\"".to_string(),
        "  hdiutil detach \"$mnt\" -quiet 2>/dev/null || hdiutil detach \"$mnt\" -force -quiet 2>/dev/null".to_string(),
        "fi".to_string(),
        "rmdir \"$mnt\" 2>/dev/null".to_string(),
        format!("echo {} $code > {}", sh_quote(version), sh_quote(result_path)),
        "if [ $code -ne 0 ]; then open \"$dmg\"; fi".to_string(),
    ];
    if relaunch {
        lines.push("if [ $code -eq 0 ]; then open \"$app\"; fi".to_string());
    }
    format!("{}\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_android_parts_match_kotlin() {
        assert!(compare_versions("v0.1.10", "0.1.9") > 0);
        assert_eq!(compare_versions("1.2", "1.2.0"), 0);
        assert_eq!(parse_version("0.2.0-rc1+build"), vec![0, 2, 0]);
        assert!(parse_version("bad.version").is_empty());

        assert_eq!(android_version_parts("1.9.9.c"), vec![1, 9, 9]);
        assert_eq!(compare_android_versions("1.9.9.c", "1.9.9"), 0);
        assert!(compare_versions("0.2.6", "0.2.5-rust") > 0);
    }

    #[test]
    fn select_desktop_release_picks_apk_abi_and_universal_dmg() {
        let json = r#"[
          {
            "tag_name": "v0.2.6",
            "draft": false,
            "prerelease": false,
            "body": "Notes",
            "html_url": "https://example.com/r",
            "assets": [
              {"name": "record-labs-android-arm64-release.apk", "browser_download_url": "https://example.com/arm64.apk", "size": 100},
              {"name": "record-labs-android-x86_64-release.apk", "browser_download_url": "https://example.com/x64.apk", "size": 101},
              {"name": "RecordLabs-0.2.6-macos-universal.dmg", "browser_download_url": "https://example.com/univ.dmg", "size": 200}
            ]
          }
        ]"#;
        let arm = select_desktop_release(json, "apk", true, DESKTOP_GITHUB_REPO).unwrap();
        assert_eq!(arm.download_url, "https://example.com/arm64.apk");
        let x64 = select_desktop_release(json, "apk", false, DESKTOP_GITHUB_REPO).unwrap();
        assert_eq!(x64.download_url, "https://example.com/x64.apk");
        let mac = select_desktop_release(json, "dmg", true, DESKTOP_GITHUB_REPO).unwrap();
        assert_eq!(mac.download_url, "https://example.com/univ.dmg");
    }

    #[test]
    fn version_of_file_extracts_all_formats() {
        assert_eq!(
            version_of_file("RecordLabs-0.1.9.msi"),
            Some("0.1.9".to_string())
        );
        assert_eq!(
            version_of_file("RecordLabs-1.0.0-beta.1.AppImage.part"),
            Some("1.0.0-beta.1".to_string())
        );
        assert_eq!(version_of_file("RecordLabs-1.0.0.dmg"), None);
        assert_eq!(
            version_of_file_with_dmg("RecordLabs-1.0.0.dmg"),
            Some("1.0.0".to_string())
        );
    }

    #[test]
    fn select_desktop_and_android_releases_pick_correct_assets() {
        let json = r#"[
            {"tag_name":"v0.2.0-rc1","prerelease":true,"assets":[{"name":"RecordLabs-0.2.0.msi","browser_download_url":"https://x/rc.msi","size":10}]},
            {"tag_name":"v0.1.10","draft":false,"prerelease":false,"body":"Notes","html_url":"https://gh/r","assets":[
                {"name":"RecordLabs-0.1.10.msi","browser_download_url":"https://x/app.msi","size":100,"digest":"sha256:abcd"},
                {"name":"RecordLabs-0.1.10.deb","browser_download_url":"https://x/app.deb","size":90},
                {"name":"RecordLabs-0.1.10.rpm","browser_download_url":"https://x/app.rpm","size":95},
                {"name":"RecordLabs-0.1.10.AppImage","browser_download_url":"https://x/app.AppImage","size":110},
                {"name":"RecordLabs-0.1.10-arm64.dmg","browser_download_url":"https://x/arm.dmg","size":80},
                {"name":"RecordLabs-0.1.10-x64.dmg","browser_download_url":"https://x/x64.dmg","size":81}
            ]}
        ]"#;

        let win = select_desktop_release(json, "msi", false, DESKTOP_GITHUB_REPO).expect("win");
        assert_eq!(win.file_name, "RecordLabs-0.1.10.msi");
        assert_eq!(win.sha256.as_deref(), Some("abcd"));

        let appimg =
            select_desktop_release(json, "appimage", false, DESKTOP_GITHUB_REPO).expect("ai");
        assert_eq!(appimg.file_name, "RecordLabs-0.1.10.AppImage");

        let mac_arm =
            select_desktop_release(json, "dmg", true, DESKTOP_GITHUB_REPO).expect("mac arm");
        assert_eq!(mac_arm.download_url, "https://x/arm.dmg");

        let mac_x64 =
            select_desktop_release(json, "dmg", false, DESKTOP_GITHUB_REPO).expect("mac x64");
        assert_eq!(mac_x64.download_url, "https://x/x64.dmg");

        let android_json = r#"[{"tag_name":"android-v2.1.0","draft":false,"prerelease":false,"assets":[{"name":"app.apk","browser_download_url":"https://x/app.apk","size":50}]}]"#;
        let android = select_android_release(android_json, ANDROID_GITHUB_REPO).expect("android");
        assert_eq!(android.version, "2.1.0");
    }

    #[test]
    fn install_scripts_include_expected_commands_and_bom() {
        let win = render_windows_install_script(
            42,
            r"C:\updates\RecordLabs-0.1.10.msi",
            r"C:\Program Files\Record Labs\Record Labs.exe",
            r"C:\updates",
            "0.1.10",
            true,
        );
        assert!(win.starts_with(&[0xEF, 0xBB, 0xBF]));
        let win_text = String::from_utf8_lossy(&win[3..]);
        assert!(win_text.contains("Wait-Process -Id 42"));
        assert!(win_text.contains("INSTALLDIR=\"C:\\Program Files\\Record Labs\""));
        assert!(
            win_text.contains(
                "Start-Process -FilePath 'C:\\Program Files\\Record Labs\\Record Labs.exe'"
            )
        );

        let linux = render_linux_install_script(
            7,
            "deb",
            "/tmp/a.deb",
            "/usr/bin/rl",
            "/tmp/res",
            "0.1.10",
            false,
        );
        assert!(linux.contains("pkexec sh -c \"dpkg -i '/tmp/a.deb'\""));

        let mac = render_mac_install_script(
            7,
            "/tmp/a.dmg",
            "/Applications/Record Labs.app",
            "/tmp/res",
            "0.1.10",
            true,
        );
        assert!(mac.contains("xattr -dr com.apple.quarantine"));
        assert!(mac.contains("open \"$app\""));
    }
}
