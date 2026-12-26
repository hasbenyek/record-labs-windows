//! Cross-platform OS capability detection, Linux `/etc/os-release` family parsing,
//! Linux PiP ADR-010 stability contract resolution, and macOS LightVisuals heuristics.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DistroFamily {
    Debian,
    RedHat,
    Arch,
    OpenSuse,
    Other,
    NotLinux,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PipSurfaceMode {
    WaylandLayerShell,
    X11Transparent,
    X11CosmicOpaque,
    NativeWindow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsReleaseInfo {
    pub id: String,
    pub id_like: Vec<String>,
    pub pretty_name: String,
    pub family: DistroFamily,
    pub is_red_hat_family: bool,
    pub is_debian_family: bool,
    #[serde(default)]
    pub is_suse_family: bool,
}

/// Parses Linux `/etc/os-release` content into normalized distro family metadata.
pub fn parse_os_release(content: &str) -> OsReleaseInfo {
    let mut id = String::new();
    let mut id_like = Vec::new();
    let mut pretty_name = String::new();

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let clean = v.trim().trim_matches('"').trim_matches('\'');
        match k.trim() {
            "ID" => id = clean.to_ascii_lowercase(),
            "ID_LIKE" => {
                id_like = clean
                    .split_whitespace()
                    .map(str::to_ascii_lowercase)
                    .collect();
            }
            "PRETTY_NAME" => pretty_name = clean.to_string(),
            _ => {}
        }
    }

    let has_token = |tokens: &[&str]| -> bool {
        tokens
            .iter()
            .any(|tok| id == *tok || id_like.iter().any(|like| like == tok))
    };

    let is_red_hat_family = has_token(&[
        "fedora",
        "rhel",
        "centos",
        "rocky",
        "almalinux",
        "nobara",
        "bazzite",
    ]);
    let is_debian_family = has_token(&[
        "debian",
        "ubuntu",
        "pop",
        "linuxmint",
        "elementary",
        "zorin",
    ]);
    let is_arch = has_token(&["arch", "manjaro", "endeavouros", "cachyos"]);
    let is_suse_family = has_token(&[
        "opensuse",
        "opensuse-tumbleweed",
        "opensuse-leap",
        "suse",
        "sles",
    ]);

    let family = if is_red_hat_family {
        DistroFamily::RedHat
    } else if is_debian_family {
        DistroFamily::Debian
    } else if is_arch {
        DistroFamily::Arch
    } else if is_suse_family {
        DistroFamily::OpenSuse
    } else {
        DistroFamily::Other
    };

    OsReleaseInfo {
        id,
        id_like,
        pretty_name,
        family,
        is_red_hat_family,
        is_debian_family,
        is_suse_family,
    }
}

/// Resolves Linux updater package type (`"deb"`, `"rpm"`, `"aur"`, or `"appimage"`)
/// from `APPIMAGE`, installed `package-type` marker, and `/etc/os-release` fallback.
pub fn detect_linux_package_type(
    marker_value: Option<&str>,
    appimage_env: Option<&str>,
    os_release: &OsReleaseInfo,
) -> &'static str {
    if appimage_env.is_some_and(|v| !v.trim().is_empty()) {
        return "appimage";
    }
    if let Some(marker) = marker_value {
        match marker.trim().to_ascii_lowercase().as_str() {
            "deb" => return "deb",
            "rpm" => return "rpm",
            "aur" => return "aur",
            "appimage" => return "appimage",
            _ => {}
        }
    }
    match os_release.family {
        DistroFamily::Debian => "deb",
        DistroFamily::RedHat | DistroFamily::OpenSuse => "rpm",
        DistroFamily::Arch => "aur",
        DistroFamily::Other | DistroFamily::NotLinux => "appimage",
    }
}

/// Detects the package type of the running Linux installation.
pub fn detect_current_linux_package_type() -> &'static str {
    let appimage_env = std::env::var("APPIMAGE").ok();
    let mut marker_candidates: Vec<std::path::PathBuf> = vec![
        std::path::PathBuf::from("/usr/share/record-labs/package-type"),
        std::path::PathBuf::from("/opt/record-labs/package-type"),
    ];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        marker_candidates.push(dir.join("../share/record-labs/package-type"));
        marker_candidates.push(dir.join("package-type"));
    }
    let marker_value = marker_candidates
        .into_iter()
        .find_map(|p| std::fs::read_to_string(p).ok());
    let release_text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let os_release = parse_os_release(&release_text);
    detect_linux_package_type(
        marker_value.as_deref(),
        appimage_env.as_deref(),
        &os_release,
    )
}

/// Floating Lyrics PiP contract on Linux preserving ADR-010 parity across Debian/COSMIC/Fedora/RHEL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinuxPipContract {
    pub surface_mode: PipSurfaceMode,
    pub layer_namespace: String,
    pub layer_top: bool,
    pub keyboard_interactivity: u32,
    pub fallback_opaque_rgb: Option<[u8; 3]>,
    pub use_net_wm_moveresize: bool,
    pub minimize_main_surface_when_iconified: bool,
    pub minimize_hide_delay_ms: u64,
    pub minimize_tick_ms: u64,
    pub red_hat_lite_guard: bool,
}

/// Resolves the ADR-010 Linux Floating Lyrics PiP contract from session environment signals.
pub fn detect_linux_pip_contract(
    os_release: &OsReleaseInfo,
    xdg_current_desktop: Option<&str>,
    wayland_display: Option<&str>,
    has_zwlr_layer_shell: bool,
    keep_main_layer_env: bool,
) -> LinuxPipContract {
    let desktop_lower = xdg_current_desktop.unwrap_or_default().to_ascii_lowercase();
    let is_wayland = !wayland_display.unwrap_or_default().trim().is_empty();
    let is_cosmic = desktop_lower.contains("cosmic");

    let surface_mode = if is_wayland && has_zwlr_layer_shell {
        PipSurfaceMode::WaylandLayerShell
    } else if is_cosmic {
        PipSurfaceMode::X11CosmicOpaque
    } else {
        PipSurfaceMode::X11Transparent
    };

    let fallback_opaque_rgb = match surface_mode {
        PipSurfaceMode::X11CosmicOpaque => Some([0x12, 0x12, 0x14]),
        _ => None,
    };

    let use_net_wm_moveresize = matches!(
        surface_mode,
        PipSurfaceMode::X11Transparent | PipSurfaceMode::X11CosmicOpaque
    );

    LinuxPipContract {
        surface_mode,
        layer_namespace: "record-labs-lyrics".to_string(),
        layer_top: true,
        keyboard_interactivity: 0,
        fallback_opaque_rgb,
        use_net_wm_moveresize,
        minimize_main_surface_when_iconified: !keep_main_layer_env,
        minimize_hide_delay_ms: 400,
        minimize_tick_ms: 250,
        red_hat_lite_guard: os_release.is_red_hat_family,
    }
}

/// Returns KMP's `localOs` protocol string (`"windows"`, `"linux"`, `"mac"`, or `"android"`).
pub fn connect_os_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "mac",
        "android" => "android",
        "ios" => "ios",
        _ => "windows",
    }
}

/// Parses `PRETTY_HOSTNAME=...` from Linux `/etc/machine-info`.
pub fn parse_machine_info_pretty_hostname(content: &str) -> Option<String> {
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() == "PRETTY_HOSTNAME" {
            let clean = v.trim().trim_matches('"').trim_matches('\'').trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Returns a human-readable device name matching KMP `Platform.deviceName`.
pub fn device_name() -> String {
    #[cfg(target_os = "ios")]
    {
        if let Some(ios_name) = crate::ios_os::device_name()
            && !ios_name.trim().is_empty()
        {
            return ios_name;
        }
    }
    #[cfg(target_os = "android")]
    {
        let android_name = crate::android_os::device_name();
        if !android_name.trim().is_empty() {
            return android_name;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = std::fs::read_to_string("/etc/machine-info")
            && let Some(pretty) = parse_machine_info_pretty_hostname(&raw)
        {
            return pretty;
        }
    }
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim().trim_end_matches(".localdomain").trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim().trim_end_matches(".localdomain").trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(out) = std::process::Command::new("hostname").output()
        && out.status.success()
        && let Ok(text) = String::from_utf8(out.stdout)
    {
        let trimmed = text.trim().trim_end_matches(".localdomain").trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if cfg!(target_os = "android") {
        "Record Labs Android".to_string()
    } else if cfg!(target_os = "ios") {
        "iPhone".to_string()
    } else {
        "Record Labs Desktop".to_string()
    }
}

/// Matches `MacDesktop.kt`: Intel Macs with <= 4 CPU threads default to lighter visuals.
pub fn recommend_mac_light_visuals(is_apple_silicon: bool, cpu_threads: usize) -> bool {
    !is_apple_silicon && cpu_threads <= 4
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCapabilities {
    pub os: String,
    pub arch: String,
    pub distro: Option<OsReleaseInfo>,
    pub linux_pip: Option<LinuxPipContract>,
    pub mac_light_visuals: bool,
    pub cpu_threads: usize,
}

/// Inspects the running OS environment and returns resolved platform capabilities.
pub fn detect_current_platform() -> PlatformCapabilities {
    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();
    let cpu_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    if os == "linux" {
        let release_text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let os_release = parse_os_release(&release_text);
        let xdg_desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        let wayland_display = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .or_else(|| std::env::var("WAYLAND_SOCKET").ok());
        let has_layer_shell = wayland_display
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && xdg_desktop.as_deref().is_some_and(|d| {
                let low = d.to_ascii_lowercase();
                low.contains("cosmic")
                    || low.contains("kde")
                    || low.contains("sway")
                    || low.contains("hyprland")
            });
        let keep_main = std::env::var("RECORDLABS_KEEP_MAIN_LAYER")
            .map(|v| v == "1")
            .unwrap_or(false);
        let pip = detect_linux_pip_contract(
            &os_release,
            xdg_desktop.as_deref(),
            wayland_display.as_deref(),
            has_layer_shell,
            keep_main,
        );
        return PlatformCapabilities {
            os,
            arch,
            distro: Some(os_release),
            linux_pip: Some(pip),
            mac_light_visuals: false,
            cpu_threads,
        };
    }

    let is_apple_silicon = os == "macos" && arch == "aarch64";
    let mac_light_visuals =
        os == "macos" && recommend_mac_light_visuals(is_apple_silicon, cpu_threads);

    PlatformCapabilities {
        os,
        arch,
        distro: None,
        linux_pip: None,
        mac_light_visuals,
        cpu_threads,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fedora_redhat_and_applies_pip_guard() {
        let info =
            parse_os_release("ID=fedora\nID_LIKE=\"rhel\"\nPRETTY_NAME=\"Fedora Linux 41\"\n");
        assert!(info.is_red_hat_family);
        assert!(!info.is_debian_family);
        assert_eq!(info.family, DistroFamily::RedHat);

        let pip = detect_linux_pip_contract(&info, Some("GNOME"), None, false, false);
        assert_eq!(pip.surface_mode, PipSurfaceMode::X11Transparent);
        assert!(pip.red_hat_lite_guard);
        assert!(pip.use_net_wm_moveresize);
        assert!(pip.minimize_main_surface_when_iconified);
        assert_eq!(pip.minimize_hide_delay_ms, 400);
        assert_eq!(pip.minimize_tick_ms, 250);
    }

    #[test]
    fn resolves_cosmic_wayland_and_xwayland_opaque_fallback() {
        let info = parse_os_release("ID=pop\nID_LIKE=\"ubuntu debian\"\n");
        assert!(info.is_debian_family);
        assert_eq!(info.family, DistroFamily::Debian);

        let wayland_pip =
            detect_linux_pip_contract(&info, Some("COSMIC"), Some("wayland-0"), true, false);
        assert_eq!(wayland_pip.surface_mode, PipSurfaceMode::WaylandLayerShell);
        assert_eq!(wayland_pip.layer_namespace, "record-labs-lyrics");
        assert!(wayland_pip.layer_top);
        assert_eq!(wayland_pip.keyboard_interactivity, 0);
        assert_eq!(wayland_pip.fallback_opaque_rgb, None);

        let xwayland_pip =
            detect_linux_pip_contract(&info, Some("COSMIC"), Some("wayland-0"), false, true);
        assert_eq!(xwayland_pip.surface_mode, PipSurfaceMode::X11CosmicOpaque);
        assert_eq!(xwayland_pip.fallback_opaque_rgb, Some([0x12, 0x12, 0x14]));
        assert!(!xwayland_pip.minimize_main_surface_when_iconified);
    }

    #[test]
    fn recommends_light_visuals_for_quad_core_intel_macs_only() {
        assert!(recommend_mac_light_visuals(false, 4));
        assert!(!recommend_mac_light_visuals(false, 8));
        assert!(!recommend_mac_light_visuals(true, 4));
    }

    #[test]
    fn parses_opensuse_and_resolves_linux_package_type_priority() {
        let tw = parse_os_release("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n");
        assert!(tw.is_suse_family);
        assert_eq!(tw.family, DistroFamily::OpenSuse);
        assert_eq!(detect_linux_package_type(None, None, &tw), "rpm");

        let leap = parse_os_release("ID=\"opensuse-leap\"\nID_LIKE=\"suse opensuse\"\n");
        assert!(leap.is_suse_family);
        assert_eq!(leap.family, DistroFamily::OpenSuse);
        assert_eq!(detect_linux_package_type(None, None, &leap), "rpm");

        let arch = parse_os_release("ID=arch\nPRETTY_NAME=\"Arch Linux\"\n");
        assert_eq!(arch.family, DistroFamily::Arch);
        assert_eq!(detect_linux_package_type(None, None, &arch), "aur");

        let debian = parse_os_release("ID=ubuntu\nID_LIKE=debian\n");
        assert_eq!(detect_linux_package_type(None, None, &debian), "deb");

        let fedora = parse_os_release("ID=fedora\nID_LIKE=\"rhel\"\n");
        assert_eq!(detect_linux_package_type(None, None, &fedora), "rpm");

        // Marker overrides distro fallback, and APPIMAGE overrides everything.
        assert_eq!(detect_linux_package_type(Some("deb\n"), None, &arch), "deb");
        assert_eq!(
            detect_linux_package_type(Some("rpm"), Some("/tmp/RecordLabs.AppImage"), &fedora),
            "appimage"
        );
    }

    #[test]
    fn parses_linux_pretty_hostname_from_machine_info() {
        assert_eq!(
            parse_machine_info_pretty_hostname(
                "# comment\nICON_NAME=computer-laptop\nPRETTY_HOSTNAME=\"Hasbiyek Fedora\"\n"
            ),
            Some("Hasbiyek Fedora".to_string())
        );
        assert_eq!(
            parse_machine_info_pretty_hostname("PRETTY_HOSTNAME=\"\"\n"),
            None
        );
    }
}
