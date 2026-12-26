//! Desktop Google Login browser discovery (Chromium CDP + Linux Firefox profile),
//! `.desktop` Exec parser matching `LinuxLoginBrowser.kt`, and YouTube SAPISID cookie extraction.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tungstenite::Message;

const CHROMIUM_KEYWORDS: &[&str] = &[
    "chrome", "chromium", "brave", "edge", "vivaldi", "opera", "thorium",
];
const FIREFOX_KEYWORDS: &[&str] = &[
    "firefox",
    "librewolf",
    "waterfox",
    "floorp",
    "zen-browser",
    "zen_browser",
    "mullvad-browser",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserEngine {
    Chromium,
    Firefox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrowserSandbox {
    Native,
    Snap,
    Flatpak,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedBrowser {
    pub name: String,
    pub command: Vec<String>,
    pub engine: BrowserEngine,
    pub sandbox: BrowserSandbox,
    pub sandbox_id: Option<String>,
    pub is_default: bool,
}

impl DetectedBrowser {
    /// Returns the persistent login profile directory for this browser.
    /// Sandboxed Snap and Flatpak browsers on Linux cannot write to arbitrary XDG/app data
    /// folders, so they use their sandbox-writable paths (matching `LinuxLoginBrowser.kt`).
    pub fn login_profile_dir(&self, data_dir: &Path) -> PathBuf {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if let Some(ref id) = self.sandbox_id
                && let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
            {
                match self.sandbox {
                    BrowserSandbox::Snap => {
                        return home
                            .join("snap")
                            .join(id)
                            .join("common")
                            .join("record-labs-login");
                    }
                    BrowserSandbox::Flatpak => {
                        return home
                            .join(".var")
                            .join("app")
                            .join(id)
                            .join("cache")
                            .join("record-labs-login");
                    }
                    BrowserSandbox::Native => {}
                }
            }
        }
        persistent_login_profile_dir_for_name(data_dir, &self.name)
    }
}

/// Computes `<data_dir>/login-profiles/<slug>` for native browsers.
pub fn persistent_login_profile_dir_for_name(data_dir: &Path, browser_name: &str) -> PathBuf {
    let mut slug = String::with_capacity(browser_name.len());
    let mut prev_dash = false;
    for ch in browser_name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let dir_name = if trimmed.is_empty() {
        "default"
    } else {
        trimmed
    };
    data_dir.join("login-profiles").join(dir_name)
}

/// Tokenizes a Freedesktop `.desktop` `Exec=` line respecting double quotes and backslash escapes.
pub fn split_desktop_exec(exec: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = exec.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if c == '"' {
            quoted = !quoted;
        } else if c.is_whitespace() && !quoted {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Parses a `.desktop` file entry into a [`DetectedBrowser`] when it describes a supported browser.
pub fn parse_desktop_entry(content: &str, desktop_id: &str) -> Option<DetectedBrowser> {
    let mut in_entry = false;
    let mut exec: Option<String> = None;
    let mut name: Option<String> = None;

    for raw in content.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if exec.is_none()
            && let Some(val) = line.strip_prefix("Exec=")
        {
            exec = Some(val.to_string());
        }
        if name.is_none()
            && let Some(val) = line.strip_prefix("Name=")
        {
            name = Some(val.to_string());
        }
    }

    let words: Vec<String> = split_desktop_exec(&exec?)
        .into_iter()
        .filter(|w| !w.starts_with('%'))
        .collect();
    if words.is_empty() {
        return None;
    }

    let label = name.unwrap_or_else(|| {
        desktop_id
            .strip_suffix(".desktop")
            .unwrap_or(desktop_id)
            .to_string()
    });
    let haystack = format!("{} {}", desktop_id, words.join(" ")).to_ascii_lowercase();
    let engine = if FIREFOX_KEYWORDS.iter().any(|k| haystack.contains(k)) {
        BrowserEngine::Firefox
    } else if CHROMIUM_KEYWORDS.iter().any(|k| haystack.contains(k)) {
        BrowserEngine::Chromium
    } else {
        return None;
    };

    let exe_name = Path::new(&words[0])
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&words[0]);
    if exe_name == "flatpak"
        && let Some(run_idx) = words.iter().position(|w| w == "run")
    {
        let tail = &words[run_idx + 1..];
        let app_idx = tail.iter().position(|w| !w.starts_with('-'))?;
        let app_id = tail[app_idx].clone();
        let mut command = vec![words[0].clone(), "run".to_string()];
        for opt in &tail[..app_idx] {
            if opt.starts_with("--branch") || opt.starts_with("--arch") {
                command.push(opt.clone());
            }
        }
        command.push(app_id.clone());
        return Some(DetectedBrowser {
            name: label,
            command,
            engine,
            sandbox: BrowserSandbox::Flatpak,
            sandbox_id: Some(app_id),
            is_default: false,
        });
    }

    let program = words
        .iter()
        .find(|w| !w.starts_with("env") && !w.contains('='))?
        .clone();

    let snap_from_path = program
        .strip_prefix("/snap/bin/")
        .map(|s| s.split('.').next().unwrap_or(s).to_string());
    let snap_from_id = desktop_id
        .split_once('_')
        .map(|(prefix, _)| prefix.to_string())
        .filter(|_| program.contains("/snap/"));
    let snap_name = snap_from_path.or(snap_from_id);

    let sandbox = if snap_name.is_some() || program.starts_with("/snap/") {
        BrowserSandbox::Snap
    } else {
        BrowserSandbox::Native
    };

    Some(DetectedBrowser {
        name: label,
        command: vec![program],
        engine,
        sandbox,
        sandbox_id: snap_name,
        is_default: false,
    })
}

/// Maps a Windows `ProgId`, executable name, or desktop entry string to a canonical browser keyword.
pub fn match_browser_keyword(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("msedge") || lower.contains("edge") {
        Some("edge")
    } else if lower.contains("brave") {
        Some("brave")
    } else if lower.contains("vivaldi") {
        Some("vivaldi")
    } else if lower.contains("opera") {
        Some("opera")
    } else if lower.contains("arc") {
        Some("arc")
    } else if lower.contains("chrome") {
        Some("chrome")
    } else if lower.contains("chromium") {
        Some("chromium")
    } else if lower.contains("firefox")
        || lower.contains("librewolf")
        || lower.contains("waterfox")
        || lower.contains("floorp")
        || lower.contains("zen")
    {
        Some("firefox")
    } else {
        None
    }
}

fn browser_matches_keyword(browser: &DetectedBrowser, kw: &str) -> bool {
    let name_l = browser.name.to_ascii_lowercase();
    let cmd_l = browser
        .command
        .first()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let sb_l = browser
        .sandbox_id
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match kw {
        "edge" => name_l.contains("edge") || cmd_l.contains("msedge") || sb_l.contains("edge"),
        "chrome" => {
            (name_l.contains("chrome") && !name_l.contains("chromium"))
                || cmd_l.contains("chrome.exe")
                || cmd_l.contains("google-chrome")
                || sb_l.contains("chrome")
        }
        "chromium" => name_l.contains("chromium") || cmd_l.contains("chromium"),
        "brave" => name_l.contains("brave") || cmd_l.contains("brave") || sb_l.contains("brave"),
        "vivaldi" => {
            name_l.contains("vivaldi") || cmd_l.contains("vivaldi") || sb_l.contains("vivaldi")
        }
        "opera" => name_l.contains("opera") || cmd_l.contains("opera") || sb_l.contains("opera"),
        "arc" => name_l == "arc" || name_l.starts_with("arc ") || cmd_l.contains("arc"),
        "firefox" => {
            matches!(browser.engine, BrowserEngine::Firefox)
                || name_l.contains("firefox")
                || cmd_l.contains("firefox")
        }
        _ => false,
    }
}

#[cfg(target_os = "windows")]
fn detect_active_window_browser_keyword() -> Option<&'static str> {
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    };
    use windows::core::{BOOL, PWSTR};

    struct EnumState {
        found: Option<&'static str>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut EnumState) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut pid: u32 = 0;
        let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return BOOL(1);
        }
        let Ok(proc_handle) =
            (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return BOOL(1);
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                proc_handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok();
        let _ = unsafe { CloseHandle(proc_handle) };
        if ok && len > 0 {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            let exe = Path::new(&full)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&full);
            if let Some(kw) = match_browser_keyword(exe) {
                state.found = Some(kw);
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut state = EnumState { found: None };
    let _ = unsafe {
        EnumWindows(
            Some(enum_proc),
            LPARAM((&mut state as *mut EnumState) as isize),
        )
    };
    state.found
}

#[cfg(not(target_os = "windows"))]
fn detect_active_window_browser_keyword() -> Option<&'static str> {
    None
}

fn detect_os_default_browser_keyword() -> Option<&'static str> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
                "/v",
                "ProgId",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some((_, rhs)) = line.split_once("REG_SZ")
                    && let Some(kw) = match_browser_keyword(rhs.trim())
                {
                    return Some(kw);
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("defaults")
            .args([
                "read",
                "com.apple.LaunchServices/com.apple.launchservices.secure",
                "LSHandlers",
            ])
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if line.contains("LSHandlerRoleAll")
                    && let Some(kw) = match_browser_keyword(line)
                {
                    return Some(kw);
                }
            }
        }
        None
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(desktop_id) = query_linux_default_browser_desktop_id()
            && let Some(kw) = match_browser_keyword(&desktop_id)
        {
            return Some(kw);
        }
        None
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn query_linux_default_browser_desktop_id() -> Option<String> {
    for (prog, args) in [
        ("xdg-settings", ["get", "default-web-browser"].as_slice()),
        (
            "xdg-mime",
            ["query", "default", "x-scheme-handler/https"].as_slice(),
        ),
    ] {
        if let Ok(out) = std::process::Command::new(prog).args(args).output()
            && out.status.success()
        {
            let line = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if !line.is_empty() {
                return Some(line);
            }
        }
    }
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_desktop_application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(xdg_home) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(xdg_home).join("applications"));
    } else if let Some(ref h) = home {
        dirs.push(h.join(".local/share/applications"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    if let Some(ref h) = home {
        dirs.push(h.join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    if let Ok(xdg_dirs) = std::env::var("XDG_DATA_DIRS") {
        for base in xdg_dirs.split(':').filter(|s| !s.is_empty()) {
            let p = PathBuf::from(base).join("applications");
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    for sys in ["/usr/local/share/applications", "/usr/share/applications"] {
        let p = PathBuf::from(sys);
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_linux_command_exists(cmd: &[String]) -> bool {
    let Some(first) = cmd.first() else {
        return false;
    };
    if first.contains('/') {
        Path::new(first).is_file()
    } else {
        find_on_path(first).is_some()
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn push_unique_linux_browser(out: &mut Vec<DetectedBrowser>, candidate: DetectedBrowser) {
    let target_key = candidate
        .sandbox_id
        .clone()
        .or_else(|| {
            candidate.command.first().map(|c| {
                fs::canonicalize(c)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| c.clone())
            })
        })
        .unwrap_or_else(|| candidate.name.to_ascii_lowercase());
    let dup = out.iter().any(|existing| {
        let existing_key = existing
            .sandbox_id
            .clone()
            .or_else(|| {
                existing.command.first().map(|c| {
                    fs::canonicalize(c)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| c.clone())
                })
            })
            .unwrap_or_else(|| existing.name.to_ascii_lowercase());
        existing_key == target_key
            || (existing.name.eq_ignore_ascii_case(&candidate.name)
                && existing.sandbox == candidate.sandbox)
    });
    if !dup {
        out.push(candidate);
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn discover_linux_browsers(out: &mut Vec<DetectedBrowser>) {
    // 1. OS default `.desktop` browser (handles Debian `firefox-esr.desktop`, Fedora `org.mozilla.firefox.desktop`, Flatpak/Snap `.desktop`, etc.)
    if let Some(desktop_id) = query_linux_default_browser_desktop_id() {
        for dir in linux_desktop_application_dirs() {
            let desktop_path = dir.join(&desktop_id);
            if desktop_path.is_file()
                && let Ok(content) = fs::read_to_string(&desktop_path)
                && let Some(parsed) = parse_desktop_entry(&content, &desktop_id)
                && resolve_linux_command_exists(&parsed.command)
            {
                push_unique_linux_browser(out, parsed);
                break;
            }
        }
    }

    // 2. Native Linux binaries (including Debian `firefox-esr`, Chrome, Brave, Edge, Vivaldi, Chromium, LibreWolf)
    let native_candidates: [(&str, BrowserEngine, &[&str]); 7] = [
        (
            "Google Chrome",
            BrowserEngine::Chromium,
            &[
                "google-chrome",
                "google-chrome-stable",
                "/opt/google/chrome/google-chrome",
            ],
        ),
        (
            "Brave",
            BrowserEngine::Chromium,
            &[
                "brave-browser",
                "brave",
                "/opt/brave.com/brave/brave-browser",
            ],
        ),
        (
            "Microsoft Edge",
            BrowserEngine::Chromium,
            &["microsoft-edge", "microsoft-edge-stable"],
        ),
        (
            "Vivaldi",
            BrowserEngine::Chromium,
            &["vivaldi", "vivaldi-stable"],
        ),
        (
            "Chromium",
            BrowserEngine::Chromium,
            &[
                "chromium",
                "chromium-browser",
                "/usr/lib/chromium/chromium",
                "/usr/lib/chromium-browser/chromium-browser",
            ],
        ),
        (
            "Firefox",
            BrowserEngine::Firefox,
            &[
                "firefox",
                "firefox-esr",
                "/usr/lib/firefox/firefox",
                "/usr/lib/firefox-esr/firefox-esr",
                "/usr/lib64/firefox/firefox",
            ],
        ),
        (
            "LibreWolf",
            BrowserEngine::Firefox,
            &["librewolf", "/usr/lib/librewolf/librewolf"],
        ),
    ];

    for (name, engine, bins) in native_candidates {
        let resolved = bins.iter().find_map(|bin| {
            if bin.contains('/') {
                Path::new(bin).is_file().then(|| PathBuf::from(bin))
            } else {
                find_on_path(bin)
            }
        });
        if let Some(path) = resolved {
            push_unique_linux_browser(
                out,
                DetectedBrowser {
                    name: name.to_string(),
                    command: vec![path.to_string_lossy().into_owned()],
                    engine,
                    sandbox: BrowserSandbox::Native,
                    sandbox_id: None,
                    is_default: false,
                },
            );
        }
    }

    // 3. Flatpak exports (`/var/lib/flatpak/exports/bin` and `~/.local/share/flatpak/exports/bin`)
    let flatpak_cli = find_on_path("flatpak").map(|p| p.to_string_lossy().into_owned());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let flatpak_apps = [
        (
            "Google Chrome (Flatpak)",
            "com.google.Chrome",
            BrowserEngine::Chromium,
        ),
        (
            "Brave (Flatpak)",
            "com.brave.Browser",
            BrowserEngine::Chromium,
        ),
        (
            "Microsoft Edge (Flatpak)",
            "com.microsoft.Edge",
            BrowserEngine::Chromium,
        ),
        (
            "Chromium (Flatpak)",
            "org.chromium.Chromium",
            BrowserEngine::Chromium,
        ),
        (
            "Firefox (Flatpak)",
            "org.mozilla.firefox",
            BrowserEngine::Firefox,
        ),
        (
            "LibreWolf (Flatpak)",
            "io.gitlab.librewolf-community",
            BrowserEngine::Firefox,
        ),
    ];
    for (name, app_id, engine) in flatpak_apps {
        let sys_export = PathBuf::from("/var/lib/flatpak/exports/bin").join(app_id);
        let user_export = home
            .as_ref()
            .map(|h| h.join(".local/share/flatpak/exports/bin").join(app_id));
        let export_path = if sys_export.is_file() {
            Some(sys_export)
        } else {
            user_export.filter(|p| p.is_file())
        };
        if let Some(export) = export_path {
            let cmd = if let Some(ref fp) = flatpak_cli {
                vec![fp.clone(), "run".to_string(), app_id.to_string()]
            } else {
                vec![export.to_string_lossy().into_owned()]
            };
            push_unique_linux_browser(
                out,
                DetectedBrowser {
                    name: name.to_string(),
                    command: cmd,
                    engine,
                    sandbox: BrowserSandbox::Flatpak,
                    sandbox_id: Some(app_id.to_string()),
                    is_default: false,
                },
            );
        }
    }

    // 4. Snap packages (`/snap/bin/<pkg>`)
    let snap_apps = [
        (
            "Chromium (Snap)",
            "chromium",
            "/snap/bin/chromium",
            BrowserEngine::Chromium,
        ),
        (
            "Firefox (Snap)",
            "firefox",
            "/snap/bin/firefox",
            BrowserEngine::Firefox,
        ),
        (
            "Brave (Snap)",
            "brave",
            "/snap/bin/brave",
            BrowserEngine::Chromium,
        ),
        (
            "Vivaldi (Snap)",
            "vivaldi",
            "/snap/bin/vivaldi",
            BrowserEngine::Chromium,
        ),
    ];
    for (name, snap_id, bin, engine) in snap_apps {
        if Path::new(bin).is_file() {
            push_unique_linux_browser(
                out,
                DetectedBrowser {
                    name: name.to_string(),
                    command: vec![bin.to_string()],
                    engine,
                    sandbox: BrowserSandbox::Snap,
                    sandbox_id: Some(snap_id.to_string()),
                    is_default: false,
                },
            );
        }
    }
}

/// Returns the preferred browser index inside `browsers`, prioritizing:
/// 1) the topmost currently active visible browser window,
/// 2) the OS default HTTPS browser (`UserChoice` / `xdg-settings` / LaunchServices),
/// 3) index `0` if non-empty.
pub fn detect_preferred_browser_index(browsers: &[DetectedBrowser]) -> Option<usize> {
    if browsers.is_empty() {
        return None;
    }
    if let Some(active_kw) = detect_active_window_browser_keyword()
        && let Some(idx) = browsers
            .iter()
            .position(|b| browser_matches_keyword(b, active_kw))
    {
        return Some(idx);
    }
    if let Some(default_kw) = detect_os_default_browser_keyword()
        && let Some(idx) = browsers
            .iter()
            .position(|b| browser_matches_keyword(b, default_kw))
    {
        return Some(idx);
    }
    Some(0)
}

/// Discovers installed Chromium/Firefox browsers on Windows, macOS, or Linux.
/// Promotes the active / OS-default browser to index `0` with `is_default = true`.
pub fn discover_browsers() -> Vec<DetectedBrowser> {
    let mut out = Vec::new();
    if cfg!(target_os = "windows") {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
        let pf86 = std::env::var("ProgramFiles(x86)")
            .unwrap_or_else(|_| r"C:\Program Files (x86)".to_string());
        let candidates = [
            (
                "Microsoft Edge",
                format!(r"{pf86}\Microsoft\Edge\Application\msedge.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Microsoft Edge",
                format!(r"{pf}\Microsoft\Edge\Application\msedge.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Google Chrome",
                format!(r"{pf}\Google\Chrome\Application\chrome.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Google Chrome",
                format!(r"{local}\Google\Chrome\Application\chrome.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Brave",
                format!(r"{pf}\BraveSoftware\Brave-Browser\Application\brave.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Brave",
                format!(r"{local}\BraveSoftware\Brave-Browser\Application\brave.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Vivaldi",
                format!(r"{local}\Vivaldi\Application\vivaldi.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Opera",
                format!(r"{local}\Programs\Opera\opera.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Opera GX",
                format!(r"{local}\Programs\Opera GX\opera.exe"),
                BrowserEngine::Chromium,
            ),
            (
                "Arc",
                format!(r"{local}\Arc\Application\arc.exe"),
                BrowserEngine::Chromium,
            ),
        ];
        for (name, path, engine) in candidates {
            if Path::new(&path).is_file()
                && !out
                    .iter()
                    .any(|b: &DetectedBrowser| b.command == [path.as_str()])
            {
                out.push(DetectedBrowser {
                    name: name.to_string(),
                    command: vec![path],
                    engine,
                    sandbox: BrowserSandbox::Native,
                    sandbox_id: None,
                    is_default: false,
                });
            }
        }
    } else if cfg!(target_os = "macos") {
        let candidates = [
            (
                "Google Chrome",
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                BrowserEngine::Chromium,
            ),
            (
                "Microsoft Edge",
                "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                BrowserEngine::Chromium,
            ),
            (
                "Brave Browser",
                "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
                BrowserEngine::Chromium,
            ),
            (
                "Arc",
                "/Applications/Arc.app/Contents/MacOS/Arc",
                BrowserEngine::Chromium,
            ),
        ];
        for (name, path, engine) in candidates {
            if Path::new(path).is_file() {
                out.push(DetectedBrowser {
                    name: name.to_string(),
                    command: vec![path.to_string()],
                    engine,
                    sandbox: BrowserSandbox::Native,
                    sandbox_id: None,
                    is_default: false,
                });
            }
        }
    } else {
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            discover_linux_browsers(&mut out);
        }
    }
    if let Some(winner) = detect_preferred_browser_index(&out)
        && winner > 0
    {
        out.swap(0, winner);
    }
    for (idx, b) in out.iter_mut().enumerate() {
        b.is_default = idx == 0;
    }
    out
}

#[cfg(all(unix, not(target_os = "macos")))]
fn find_on_path(exe: &str) -> Option<PathBuf> {
    let path_var = std::env::var("PATH").ok()?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Builds Chromium launch arguments for isolated CDP login (`GoogleLoginView.kt` parity).
pub fn build_chromium_login_args(
    browser_cmd: &[String],
    profile_dir: &Path,
    debug_port: u16,
    start_url: &str,
) -> Vec<String> {
    let mut args = browser_cmd.to_vec();
    args.extend([
        format!("--user-data-dir={}", profile_dir.display()),
        format!("--remote-debugging-port={debug_port}"),
        "--remote-debugging-address=127.0.0.1".to_string(),
        "--remote-allow-origins=*".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--new-window".to_string(),
        start_url.to_string(),
    ]);
    args
}

/// Builds Firefox launch arguments for profile-isolated SQLite login (`LinuxFirefoxLogin.kt` parity).
pub fn build_firefox_login_args(
    browser_cmd: &[String],
    profile_dir: &Path,
    start_url: &str,
) -> Vec<String> {
    let mut args = browser_cmd.to_vec();
    args.extend([
        "--new-instance".to_string(),
        "--no-remote".to_string(),
        "--profile".to_string(),
        profile_dir.to_string_lossy().into_owned(),
        start_url.to_string(),
    ]);
    args
}

/// Google sign-in URL that signs out any stale primary multi-login session while preserving
/// `accounts.google.com`'s `ACCOUNT_CHOOSER` list of remembered accounts, then shows the
/// "Choose an account / Use another account" picker and routes through YouTube's sign-in
/// handoff to `https://music.youtube.com/`.
pub const GOOGLE_ACCOUNT_CHOOSER_LOGIN_URL: &str = "https://accounts.google.com/Logout?service=youtube&continue=https%3A%2F%2Faccounts.google.com%2FAccountChooser%3Fservice%3Dyoutube%26continue%3Dhttps%253A%252F%252Fwww.youtube.com%252Fsignin%253Faction_handle_signin%253Dtrue%2526app%253Ddesktop%2526next%253Dhttps%25253A%25252F%25252Fmusic.youtube.com%25252F";

/// Collects `(name, domain, path)` tuples for `.youtube.com` cookies from CDP `Storage.getCookies`
/// so YouTube's active session can be cleared before login without erasing `accounts.google.com`'s
/// `ACCOUNT_CHOOSER` list of previously signed-in Google accounts.
pub fn extract_youtube_cookie_delete_targets(cdp_result: &Value) -> Vec<(String, String, String)> {
    let Some(cookies) = cdp_result.get("cookies").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut targets: Vec<(String, String, String)> = Vec::new();
    for cookie in cookies {
        let Some(raw_domain) = cookie.get("domain").and_then(Value::as_str) else {
            continue;
        };
        let norm_domain = raw_domain.trim_start_matches('.').to_ascii_lowercase();
        if norm_domain != "youtube.com" && !norm_domain.ends_with(".youtube.com") {
            continue;
        }
        let Some(name) = cookie.get("name").and_then(Value::as_str) else {
            continue;
        };
        if name.trim().is_empty() {
            continue;
        }
        let path = cookie
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .unwrap_or("/")
            .to_string();
        let entry = (name.to_string(), raw_domain.to_string(), path);
        if !targets.contains(&entry) {
            targets.push(entry);
        }
    }
    targets
}

/// Returns `true` only when `url` is an actual `music.youtube.com` page origin (not `about:blank`
/// and not an `accounts.google.com/...continue=https://music.youtube.com/` URL).
pub fn is_music_youtube_origin_url(url: &str) -> bool {
    let trimmed = url.trim().to_ascii_lowercase();
    let rest = if let Some(after) = trimmed.strip_prefix("https://music.youtube.com") {
        after
    } else if let Some(after) = trimmed.strip_prefix("http://music.youtube.com") {
        after
    } else {
        return false;
    };
    rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#')
}

/// Filters Chrome DevTools Protocol `Storage.getCookies` / `Network.getAllCookies` `result` JSON
/// for `.youtube.com` cookies and requires `SAPISID` before returning a `Cookie` header string.
pub fn extract_youtube_cookies_from_cdp(cdp_result: &Value) -> Option<String> {
    let cookies = cdp_result.get("cookies")?.as_array()?;
    let mut pairs: Vec<String> = Vec::new();
    let mut has_sapisid = false;

    for cookie in cookies {
        let domain = cookie
            .get("domain")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if domain != "youtube.com" && !domain.ends_with(".youtube.com") {
            continue;
        }
        let Some(name) = cookie.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(value) = cookie.get("value").and_then(Value::as_str) else {
            continue;
        };
        if name.trim().is_empty() {
            continue;
        }
        if name == "SAPISID" {
            has_sapisid = true;
        }
        let pair = format!("{name}={value}");
        if !pairs.contains(&pair) {
            pairs.push(pair);
        }
    }

    if !has_sapisid || pairs.is_empty() {
        return None;
    }
    Some(pairs.join("; "))
}

/// Synchronous Chromium DevTools Protocol client over localhost HTTP + WebSocket.
pub struct CdpClient {
    agent: ureq::Agent,
}

impl Default for CdpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl CdpClient {
    pub fn new() -> Self {
        let config = ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// Reads `http://127.0.0.1:<port>/json/version` and returns `webSocketDebuggerUrl`.
    pub fn browser_ws_url(&self, port: u16) -> Result<String, String> {
        let url = format!("http://127.0.0.1:{port}/json/version");
        let resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| format!("CDP version fetch failed: {e}"))?;
        let text = resp
            .into_body()
            .read_to_string()
            .map_err(|e| format!("CDP body read failed: {e}"))?;
        let parsed: Value =
            serde_json::from_str(&text).map_err(|e| format!("CDP invalid JSON: {e}"))?;
        parsed
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| "missing webSocketDebuggerUrl".to_string())
    }

    /// Reads `http://127.0.0.1:<port>/json/list` and returns `(page_url, webSocketDebuggerUrl)` targets.
    pub fn page_targets(&self, port: u16) -> Result<Vec<(String, String)>, String> {
        let url = format!("http://127.0.0.1:{port}/json/list");
        let resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| format!("CDP targets fetch failed: {e}"))?;
        let text = resp
            .into_body()
            .read_to_string()
            .map_err(|e| format!("CDP targets read failed: {e}"))?;
        let parsed: Value =
            serde_json::from_str(&text).map_err(|e| format!("CDP targets invalid JSON: {e}"))?;
        let Some(arr) = parsed.as_array() else {
            return Ok(Vec::new());
        };
        Ok(arr
            .iter()
            .filter_map(|item| {
                let target_url = item.get("url").and_then(Value::as_str)?.to_string();
                let ws_url = item
                    .get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)?
                    .to_string();
                Some((target_url, ws_url))
            })
            .collect())
    }

    /// Sends a single CDP JSON-RPC method call over WebSocket and returns its `result` object.
    pub fn call_method(&self, ws_url: &str, method: &str, params: Value) -> Result<Value, String> {
        let (mut socket, _) =
            tungstenite::connect(ws_url).map_err(|e| format!("CDP WS connect failed: {e}"))?;
        let req_id = 1_u64;
        let payload = json!({
            "id": req_id,
            "method": method,
            "params": params,
        });
        socket
            .send(Message::Text(payload.to_string().into()))
            .map_err(|e| format!("CDP WS send failed: {e}"))?;

        for _ in 0..32 {
            let msg = socket
                .read()
                .map_err(|e| format!("CDP WS read failed: {e}"))?;
            if let Message::Text(text) = msg
                && let Ok(val) = serde_json::from_str::<Value>(text.as_str())
                && val.get("id").and_then(Value::as_u64) == Some(req_id)
            {
                let _ = socket.close(None);
                return Ok(val.get("result").cloned().unwrap_or(Value::Null));
            }
        }
        Err(format!("timed out waiting for CDP response to {method}"))
    }
}

static FF_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Writes quiet Firefox preferences (`user.js`) into `profile_dir` before spawning
/// Firefox for YouTube Music login (matching `LinuxFirefoxLogin.kt`).
pub fn write_firefox_login_prefs(profile_dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(profile_dir)?;
    let prefs = concat!(
        "user_pref(\"browser.aboutwelcome.enabled\", false);\n",
        "user_pref(\"browser.startup.firstrunSkipsHomepage\", true);\n",
        "user_pref(\"browser.shell.checkDefaultBrowser\", false);\n",
        "user_pref(\"datareporting.policy.firstRunURL\", \"\");\n",
        "user_pref(\"toolkit.telemetry.reportingpolicy.firstRun\", false);\n",
        "user_pref(\"browser.startup.homepage_override.mstone\", \"ignore\");\n",
        "user_pref(\"signon.rememberSignons\", false);\n",
        "user_pref(\"browser.sessionstore.resume_from_crash\", false);\n",
        "user_pref(\"browser.tabs.warnOnClose\", false);\n",
    );
    fs::write(profile_dir.join("user.js"), prefs)
}

/// Removes stale YouTube session cookies from `profile_dir/cookies.sqlite` before launching
/// Firefox so account switching shows the chooser fresh while keeping `accounts.google.com`
/// remembered accounts intact.
pub fn clear_firefox_youtube_cookies(profile_dir: &Path) {
    let db_path = profile_dir.join("cookies.sqlite");
    if !db_path.is_file() {
        return;
    }
    if let Ok(conn) = Connection::open(&db_path) {
        let _ = conn.busy_timeout(Duration::from_millis(750));
        let _ = conn.execute(
            "DELETE FROM moz_cookies WHERE host = 'youtube.com' OR host LIKE '%.youtube.com'",
            [],
        );
    }
}

/// Reads `.youtube.com` cookies from Firefox's `cookies.sqlite` (+ WAL/SHM snapshot in a temp dir
/// so live Firefox locks never block reads) and returns a formatted `Cookie` header when `SAPISID`
/// is present.
pub fn read_firefox_youtube_cookies(profile_dir: &Path) -> Option<String> {
    let cookies_db = profile_dir.join("cookies.sqlite");
    let meta = fs::metadata(&cookies_db).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }

    let id = FF_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = std::env::temp_dir().join(format!("rl-ff-cookies-{}-{id}", std::process::id()));
    if fs::create_dir_all(&tmp_dir).is_err() {
        return None;
    }

    struct TempCleanup(PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TempCleanup(tmp_dir.clone());

    let tmp_db = tmp_dir.join("cookies.sqlite");
    fs::copy(&cookies_db, &tmp_db).ok()?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = profile_dir.join(format!("cookies.sqlite{suffix}"));
        if sidecar.is_file() {
            let _ = fs::copy(&sidecar, tmp_dir.join(format!("cookies.sqlite{suffix}")));
        }
    }

    let conn = Connection::open_with_flags(
        &tmp_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let mut stmt = conn
        .prepare(
            "SELECT name, value FROM moz_cookies \
             WHERE (host = 'youtube.com' OR host LIKE '%.youtube.com') \
               AND originAttributes NOT LIKE '%partitionKey%' \
             ORDER BY CASE WHEN host = '.youtube.com' THEN 0 ELSE 1 END, lastAccessed DESC",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .ok()?;

    let mut seen: HashMap<String, String> = HashMap::new();
    let mut ordered_names: Vec<String> = Vec::new();
    for row in rows.flatten() {
        let (name, value) = row;
        if name.trim().is_empty() || value.trim().is_empty() {
            continue;
        }
        if !seen.contains_key(&name) {
            seen.insert(name.clone(), value);
            ordered_names.push(name);
        }
    }

    let sapisid = seen.get("SAPISID").map(|s| s.trim()).unwrap_or("");
    if sapisid.is_empty() {
        return None;
    }

    let header = ordered_names
        .into_iter()
        .filter_map(|n| seen.get(&n).map(|v| format!("{n}={v}")))
        .collect::<Vec<_>>()
        .join("; ");
    Some(header)
}

fn extract_ytcfg_json_string(html: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut offset = 0;
    while let Some(pos) = html[offset..].find(&needle) {
        let after_key = &html[offset + pos + needle.len()..];
        let trimmed = after_key.trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            let val_start = after_colon.trim_start();
            if let Some(after_quote) = val_start.strip_prefix('"')
                && let Some(end_quote) = after_quote.find('"')
            {
                let value = &after_quote[..end_quote];
                return Some(value.to_string());
            }
        }
        offset += pos + needle.len();
    }
    None
}

fn extract_ytcfg_json_bool(html: &str, key: &str) -> bool {
    let needle = format!("\"{key}\"");
    let mut offset = 0;
    while let Some(pos) = html[offset..].find(&needle) {
        let after_key = &html[offset + pos + needle.len()..];
        let trimmed = after_key.trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            let val_start = after_colon.trim_start();
            if val_start.starts_with("true") {
                return true;
            }
            if val_start.starts_with("false") {
                return false;
            }
        }
        offset += pos + needle.len();
    }
    false
}

/// Parses `(visitor_data, data_sync_id, logged_in)` from YouTube Music HTML `ytcfg`.
pub fn parse_ytm_page_session_config(html: &str) -> (String, String, bool) {
    let logged_in = extract_ytcfg_json_bool(html, "LOGGED_IN");
    let visitor_data = extract_ytcfg_json_string(html, "VISITOR_DATA")
        .unwrap_or_default()
        .trim()
        .to_string();
    let raw_ds = extract_ytcfg_json_string(html, "DATASYNC_ID").unwrap_or_default();
    let data_sync_id = if logged_in {
        raw_ds.split("||").next().unwrap_or("").trim().to_string()
    } else {
        String::new()
    };
    (visitor_data, data_sync_id, logged_in)
}

/// Fetches `https://music.youtube.com/` using the captured Firefox `Cookie` header and extracts
/// `(visitor_data, data_sync_id, logged_in)`.
pub fn fetch_ytm_page_session_config(cookie_header: &str) -> (String, String, bool) {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let Ok(resp) = agent
        .get("https://music.youtube.com/")
        .header(
            "User-Agent",
            "Mozilla/5.0 (X11; Linux x86_64; rv:132.0) Gecko/20100101 Firefox/132.0",
        )
        .header("Accept", "text/html,application/xhtml+xml")
        .header("Cookie", cookie_header)
        .header("Origin", "https://music.youtube.com")
        .header("Referer", "https://music.youtube.com/")
        .call()
    else {
        return (String::new(), String::new(), false);
    };
    let Ok(html) = resp.into_body().read_to_string() else {
        return (String::new(), String::new(), false);
    };
    parse_ytm_page_session_config(&html)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn find_linux_firefox_profile_pids(profile_dir: &Path) -> Vec<u32> {
    let target = profile_dir.to_string_lossy();
    if target.is_empty() {
        return Vec::new();
    }
    let self_pid = std::process::id();
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let Ok(bytes) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let cmdline = String::from_utf8_lossy(&bytes);
        if cmdline.split('\0').any(|arg| arg == target.as_ref()) {
            pids.push(pid);
        }
    }
    pids
}

/// Returns `true` when any Firefox process bound to `profile_dir` is still running
/// (needed for Flatpak/Snap wrappers whose launcher PID exits immediately after handoff).
pub fn has_firefox_profile_process_running(profile_dir: &Path) -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        !find_linux_firefox_profile_pids(profile_dir).is_empty()
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = profile_dir;
        false
    }
}

/// Terminates the spawned Firefox login window and any child processes bound to `profile_dir`.
pub fn terminate_firefox_profile_processes(profile_dir: &Path, child: &mut std::process::Child) {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for pid in find_linux_firefox_profile_pids(profile_dir) {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if !has_firefox_profile_process_running(profile_dir) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let _ = profile_dir;
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_native_flatpak_and_snap_desktop_entries() {
        let native = "[Desktop Entry]\nName=Firefox\nExec=\"/usr/lib/firefox/firefox\" %u\n";
        let b1 = parse_desktop_entry(native, "firefox.desktop").unwrap();
        assert_eq!(b1.engine, BrowserEngine::Firefox);
        assert_eq!(b1.sandbox, BrowserSandbox::Native);
        assert_eq!(b1.command, vec!["/usr/lib/firefox/firefox"]);

        let flatpak = "[Desktop Entry]\nName=Brave\nExec=/usr/bin/flatpak run --branch=stable --arch=x86_64 com.brave.Browser @@u %U @@\n";
        let b2 = parse_desktop_entry(flatpak, "com.brave.Browser.desktop").unwrap();
        assert_eq!(b2.engine, BrowserEngine::Chromium);
        assert_eq!(b2.sandbox, BrowserSandbox::Flatpak);
        assert_eq!(b2.sandbox_id.as_deref(), Some("com.brave.Browser"));
        assert_eq!(
            b2.command,
            vec![
                "/usr/bin/flatpak",
                "run",
                "--branch=stable",
                "--arch=x86_64",
                "com.brave.Browser"
            ]
        );

        let snap = "[Desktop Entry]\nName=Chromium\nExec=/snap/bin/chromium %U\n";
        let b3 = parse_desktop_entry(snap, "chromium_chromium.desktop").unwrap();
        assert_eq!(b3.sandbox, BrowserSandbox::Snap);
        assert_eq!(b3.sandbox_id.as_deref(), Some("chromium"));
    }

    #[test]
    fn filters_youtube_cookies_and_requires_sapisid() {
        let no_sapisid = json!({
            "cookies": [
                {"domain": ".youtube.com", "name": "VISITOR_INFO1_LIVE", "value": "abc"},
                {"domain": "accounts.google.com", "name": "SAPISID", "value": "wrong-domain"}
            ]
        });
        assert_eq!(extract_youtube_cookies_from_cdp(&no_sapisid), None);

        let valid = json!({
            "cookies": [
                {"domain": ".youtube.com", "name": "SAPISID", "value": "sapi-123"},
                {"domain": "music.youtube.com", "name": "LOGIN_INFO", "value": "log-456"},
                {"domain": ".youtube.com", "name": "SAPISID", "value": "sapi-123"},
                {"domain": "google.com", "name": "NID", "value": "ignore"}
            ]
        });
        assert_eq!(
            extract_youtube_cookies_from_cdp(&valid).as_deref(),
            Some("SAPISID=sapi-123; LOGIN_INFO=log-456")
        );
    }

    #[test]
    fn matches_prog_ids_and_active_browser_keywords() {
        assert_eq!(match_browser_keyword("ChromeHTML"), Some("chrome"));
        assert_eq!(match_browser_keyword("MSEdgeHTM"), Some("edge"));
        assert_eq!(match_browser_keyword("BraveHTML"), Some("brave"));
        assert_eq!(match_browser_keyword("OperaStable"), Some("opera"));
        assert_eq!(
            match_browser_keyword("firefox-esr.desktop"),
            Some("firefox")
        );

        let edge = DetectedBrowser {
            name: "Microsoft Edge".into(),
            command: vec![r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".into()],
            engine: BrowserEngine::Chromium,
            sandbox: BrowserSandbox::Native,
            sandbox_id: None,
            is_default: false,
        };
        let chrome = DetectedBrowser {
            name: "Google Chrome".into(),
            command: vec![r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()],
            engine: BrowserEngine::Chromium,
            sandbox: BrowserSandbox::Native,
            sandbox_id: None,
            is_default: false,
        };
        assert!(browser_matches_keyword(&chrome, "chrome"));
        assert!(!browser_matches_keyword(&edge, "chrome"));
        assert!(browser_matches_keyword(&edge, "edge"));
    }

    #[test]
    fn extract_youtube_cookie_delete_targets_keeps_google_account_chooser_cookies() {
        let cookies = json!({
            "cookies": [
                {"domain": ".youtube.com", "name": "SAPISID", "value": "old-sapi", "path": "/"},
                {"domain": "music.youtube.com", "name": "LOGIN_INFO", "value": "old-log", "path": ""},
                {"domain": ".youtube.com", "name": "SAPISID", "value": "dup", "path": "/"},
                {"domain": "accounts.google.com", "name": "ACCOUNT_CHOOSER", "value": "keep-me", "path": "/"},
                {"domain": ".google.com", "name": "SID", "value": "keep-google", "path": "/"}
            ]
        });
        assert_eq!(
            extract_youtube_cookie_delete_targets(&cookies),
            vec![
                (
                    "SAPISID".to_string(),
                    ".youtube.com".to_string(),
                    "/".to_string()
                ),
                (
                    "LOGIN_INFO".to_string(),
                    "music.youtube.com".to_string(),
                    "/".to_string()
                ),
            ]
        );
    }

    #[test]
    fn is_music_youtube_origin_url_rejects_accounts_google_continue_param() {
        assert!(is_music_youtube_origin_url("https://music.youtube.com/"));
        assert!(is_music_youtube_origin_url(
            "https://music.youtube.com/library"
        ));
        assert!(is_music_youtube_origin_url(
            "https://music.youtube.com?authuser=0"
        ));
        assert!(!is_music_youtube_origin_url("about:blank"));
        assert!(!is_music_youtube_origin_url(
            "https://accounts.google.com/AccountChooser?continue=https://music.youtube.com/"
        ));
        assert!(!is_music_youtube_origin_url(
            "https://music.youtube.com.evil.test/"
        ));
    }

    #[test]
    fn login_profile_dir_respects_native_flatpak_and_snap_sandboxes() {
        let data_dir = PathBuf::from("/tmp/rl-test-data");
        let native = DetectedBrowser {
            name: "Firefox ESR".into(),
            command: vec!["firefox-esr".into()],
            engine: BrowserEngine::Firefox,
            sandbox: BrowserSandbox::Native,
            sandbox_id: None,
            is_default: true,
        };
        assert_eq!(
            native.login_profile_dir(&data_dir),
            data_dir.join("login-profiles").join("firefox-esr")
        );

        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let flatpak = DetectedBrowser {
                name: "Firefox (Flatpak)".into(),
                command: vec!["flatpak".into(), "run".into(), "org.mozilla.firefox".into()],
                engine: BrowserEngine::Firefox,
                sandbox: BrowserSandbox::Flatpak,
                sandbox_id: Some("org.mozilla.firefox".into()),
                is_default: false,
            };
            assert_eq!(
                flatpak.login_profile_dir(&data_dir),
                home.join(".var/app/org.mozilla.firefox/cache/record-labs-login")
            );

            let snap = DetectedBrowser {
                name: "Firefox (Snap)".into(),
                command: vec!["/snap/bin/firefox".into()],
                engine: BrowserEngine::Firefox,
                sandbox: BrowserSandbox::Snap,
                sandbox_id: Some("firefox".into()),
                is_default: false,
            };
            assert_eq!(
                snap.login_profile_dir(&data_dir),
                home.join("snap/firefox/common/record-labs-login")
            );
        }
    }

    #[test]
    fn firefox_sqlite_cookie_lifecycle_preserves_google_chooser_and_reads_sapisid() {
        let id = FF_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rl-ff-test-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        write_firefox_login_prefs(&dir).unwrap();
        let prefs = fs::read_to_string(dir.join("user.js")).unwrap();
        assert!(prefs.contains("browser.aboutwelcome.enabled"));

        let db_path = dir.join("cookies.sqlite");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE moz_cookies (
                    id INTEGER PRIMARY KEY,
                    originAttributes TEXT NOT NULL DEFAULT '',
                    name TEXT,
                    value TEXT,
                    host TEXT,
                    path TEXT,
                    expiry INTEGER,
                    lastAccessed INTEGER
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO moz_cookies (originAttributes, name, value, host, lastAccessed) VALUES
                 ('', 'SAPISID', 'old-sapi', '.youtube.com', 10),
                 ('', 'LOGIN_INFO', 'old-login', 'music.youtube.com', 10),
                 ('', 'ACCOUNT_CHOOSER', 'keep-chooser', 'accounts.google.com', 10),
                 ('^partitionKey=(https,google.com)', 'SAPISID', 'partitioned-ignore', '.youtube.com', 99);",
                [],
            )
            .unwrap();
        }

        // Clearing stale YouTube cookies must remove `.youtube.com` but preserve `accounts.google.com`.
        clear_firefox_youtube_cookies(&dir);
        assert_eq!(read_firefox_youtube_cookies(&dir), None);
        {
            let conn = Connection::open(&db_path).unwrap();
            let google_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM moz_cookies WHERE host = 'accounts.google.com'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(google_count, 1);

            // Simulate user finishing sign-in on music.youtube.com (with WAL mode enabled!).
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute(
                "INSERT INTO moz_cookies (originAttributes, name, value, host, lastAccessed) VALUES
                 ('', 'SAPISID', 'new-sapi-root', '.youtube.com', 50),
                 ('', 'SAPISID', 'older-sub', 'music.youtube.com', 90),
                 ('', '__Secure-3PAPISID', 'sec-3p', '.youtube.com', 60),
                 ('^partitionKey=(https,example.com)', 'SID', 'ignore-me', '.youtube.com', 100);",
                [],
            )
            .unwrap();
        }

        let cookie = read_firefox_youtube_cookies(&dir).expect("should read SAPISID cookie");
        assert!(cookie.contains("SAPISID=new-sapi-root"));
        assert!(cookie.contains("__Secure-3PAPISID=sec-3p"));
        assert!(!cookie.contains("older-sub"));
        assert!(!cookie.contains("ignore-me"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_ytm_page_session_config_extracts_logged_in_tokens() {
        let html = r#"<script>ytcfg.set({"LOGGED_IN":true,"VISITOR_DATA":"Cgt2aXNpdG9y","DATASYNC_ID":"123456||789"});</script>"#;
        assert_eq!(
            parse_ytm_page_session_config(html),
            ("Cgt2aXNpdG9y".into(), "123456".into(), true)
        );

        let logged_out = r#"<script>ytcfg.set({"LOGGED_IN":false,"VISITOR_DATA":"Cgt2aXNpdG9y","DATASYNC_ID":"123456||789"});</script>"#;
        assert_eq!(
            parse_ytm_page_session_config(logged_out),
            ("Cgt2aXNpdG9y".into(), "".into(), false)
        );
    }
}
