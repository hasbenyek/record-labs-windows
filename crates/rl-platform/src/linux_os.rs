//! Linux MPRIS2 D-Bus contract and X11/Wayland Floating Lyrics PiP geometry helpers
//! matching `LinuxMpris.kt` and `LinuxX11Window.kt`.

use serde::{Deserialize, Serialize};

pub use crate::windows_os::next_backdrop_light_mode;

/// Computes normalized BT.709 relative luminance `[0.0, 1.0]` across X11 24/32-bpp BGRX bytes.
/// Returns `None` when the sample is empty or strictly all-zero `[0, 0, 0]` (e.g. XWayland
/// isolating Wayland-native windows behind an X11 overlay as black root pixels).
pub fn mean_bgrx_luma(bytes: &[u8]) -> Option<f32> {
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    let mut has_nonzero_rgb = false;
    for px in bytes.as_chunks::<4>().0 {
        let b = px[0];
        let g = px[1];
        let r = px[2];
        if (r | g | b) != 0 {
            has_nonzero_rgb = true;
        }
        sum += (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0;
        count += 1;
    }
    if count == 0 || !has_nonzero_rgb {
        return None;
    }
    Some((sum / count as f64) as f32)
}

/// Computes normalized BT.709 relative luminance `[0.0, 1.0]` from a binary PPM (`P6`) image buffer
/// produced by wlroots `grim -t ppm -`.
pub fn mean_ppm_p6_luma(bytes: &[u8]) -> Option<f32> {
    let mut pos = 0usize;
    let mut tokens: [usize; 3] = [0; 3];
    let mut tok_idx = 0usize;
    let mut saw_magic = false;
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        if bytes[pos] == b'#' {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        let start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let tok = std::str::from_utf8(&bytes[start..pos]).ok()?;
        if !saw_magic {
            if tok != "P6" {
                return None;
            }
            saw_magic = true;
        } else {
            tokens[tok_idx] = tok.parse::<usize>().ok()?;
            tok_idx += 1;
            if tok_idx == 3 {
                break;
            }
        }
    }
    if !saw_magic || tok_idx < 3 || tokens[2] == 0 || tokens[2] > 255 {
        return None;
    }
    // Skip the single whitespace byte separating the PPM header from binary RGB payload.
    if pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let expected_pixels = tokens[0].checked_mul(tokens[1])?;
    let payload = bytes.get(pos..)?;
    let maxval = tokens[2] as f64;
    let mut sum = 0.0_f64;
    let mut count = 0usize;
    for rgb in payload.as_chunks::<3>().0.iter().take(expected_pixels) {
        let r = f64::from(rgb[0]) / maxval;
        let g = f64::from(rgb[1]) / maxval;
        let b = f64::from(rgb[2]) / maxval;
        sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    Some((sum / count as f64) as f32)
}

/// Maps FreeDesktop portal `color-scheme` (`1` = dark, `2` = light, `0` = no preference) and
/// GTK theme name to a light-backdrop fallback boolean when direct pixel capture is unavailable.
pub fn infer_linux_desktop_light_from_theme(
    portal_color_scheme: Option<u32>,
    gtk_theme: Option<&str>,
) -> Option<bool> {
    match portal_color_scheme {
        Some(1) => return Some(false),
        Some(2) => return Some(true),
        _ => {}
    }
    let theme = gtk_theme?.trim();
    if theme.is_empty() {
        return None;
    }
    let lower = theme.to_ascii_lowercase();
    if lower.contains("-dark") || lower.ends_with(":dark") || lower == "dark" {
        Some(false)
    } else {
        Some(true)
    }
}

#[cfg(target_os = "linux")]
pub fn enforce_x11_pip_always_on_top(xid: u32) -> bool {
    if xid == 0 {
        return false;
    }
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, PropMode,
        StackMode,
    };

    let Ok((conn, screen_num)) = x11rb::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let intern = |name: &[u8]| -> Option<u32> {
        conn.intern_atom(false, name)
            .ok()?
            .reply()
            .ok()
            .map(|r| r.atom)
    };
    let Some(wm_state) = intern(b"_NET_WM_STATE") else {
        return false;
    };
    let Some(above) = intern(b"_NET_WM_STATE_ABOVE") else {
        return false;
    };
    let sticky = intern(b"_NET_WM_STATE_STICKY").unwrap_or(0);
    let skip_taskbar = intern(b"_NET_WM_STATE_SKIP_TASKBAR").unwrap_or(0);
    let skip_pager = intern(b"_NET_WM_STATE_SKIP_PAGER").unwrap_or(0);

    let mut prop_atoms = vec![above];
    for atom in [sticky, skip_taskbar, skip_pager] {
        if atom != 0 {
            prop_atoms.push(atom);
        }
    }
    let prop_bytes: Vec<u8> = prop_atoms.iter().flat_map(|a| a.to_ne_bytes()).collect();
    let _ = conn.change_property(
        PropMode::REPLACE,
        xid,
        wm_state,
        AtomEnum::ATOM,
        32,
        prop_atoms.len() as u32,
        &prop_bytes,
    );

    let send_state = |a: u32, b: u32| {
        if a == 0 && b == 0 {
            return;
        }
        let ev = ClientMessageEvent::new(32, xid, wm_state, [1, a, b, 2, 0]);
        let _ = conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ev,
        );
    };
    send_state(above, sticky);
    send_state(skip_taskbar, skip_pager);
    let _ = conn.configure_window(xid, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    conn.flush().is_ok()
}

/// Queries an X11 window's root-relative physical pixel rectangle `(x, y, width, height)`.
#[cfg(target_os = "linux")]
pub fn query_x11_window_rect_px(xid: u32) -> Option<(i32, i32, i32, i32)> {
    if xid == 0 {
        return None;
    }
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;

    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(screen_num)?;
    let geom = conn.get_geometry(xid).ok()?.reply().ok()?;
    let coords = conn
        .translate_coordinates(xid, screen.root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    Some((
        i32::from(coords.dst_x),
        i32::from(coords.dst_y),
        i32::from(geom.width),
        i32::from(geom.height),
    ))
}

#[cfg(target_os = "linux")]
fn query_portal_color_scheme() -> Option<u32> {
    let conn = zbus::blocking::Connection::session().ok()?;
    let reply = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            "Read",
            &("org.freedesktop.appearance", "color-scheme"),
        )
        .ok()?;
    let outer = reply
        .body()
        .deserialize::<zbus::zvariant::OwnedValue>()
        .ok()?;
    if let Ok(inner) = outer.downcast_ref::<zbus::zvariant::Value<'_>>()
        && let Ok(v) = inner.downcast_ref::<u32>()
    {
        return Some(v);
    }
    outer.downcast_ref::<u32>().ok()
}

#[cfg(target_os = "linux")]
fn command_in_path(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(name).is_file())
}

#[cfg(target_os = "linux")]
fn has_grim() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| command_in_path("grim"))
}

#[cfg(target_os = "linux")]
fn has_gsettings() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| command_in_path("gsettings"))
}

#[cfg(target_os = "linux")]
fn query_gsettings_key(key: &str) -> Option<String> {
    if !has_gsettings() {
        return None;
    }
    let out = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout)
        .trim()
        .trim_matches('\'')
        .to_string();
    (!val.is_empty()).then_some(val)
}

#[cfg(target_os = "linux")]
fn sample_grim_strip_luma(x: i32, y: i32, w: i32, h: i32) -> Option<f32> {
    if !has_grim() {
        return None;
    }
    let orig_wd = std::env::var_os("RECORDLABS_ORIG_WAYLAND_DISPLAY").filter(|v| !v.is_empty())?;
    let mut cmd = std::process::Command::new("grim");
    cmd.env("WAYLAND_DISPLAY", orig_wd);
    cmd.args(["-g", &format!("{x},{y} {w}x{h}"), "-t", "ppm", "-"]);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    mean_ppm_p6_luma(&out.stdout)
}

#[cfg(target_os = "linux")]
pub fn sample_linux_pip_backdrop_light(
    xid: Option<u32>,
    fallback_rect: (i32, i32, i32, i32),
    current_light: bool,
) -> bool {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

    let (x, y, width, height) = xid
        .and_then(query_x11_window_rect_px)
        .unwrap_or(fallback_rect);

    if let Ok((conn, screen_num)) = x11rb::connect(None)
        && let Some(screen) = conn.setup().roots.get(screen_num)
    {
        let root = screen.root;
        let root_w = i32::from(screen.width_in_pixels);
        let root_h = i32::from(screen.height_in_pixels);
        let w = width.max(16);
        let h = height.max(16);
        // Sample 4 thin 2px strips right outside the PiP perimeter so the PiP window itself
        // does not pollute backdrop luminance measurements.
        let strips = [
            (x, y - 3, w, 2),
            (x, y + h + 1, w, 2),
            (x - 3, y, 2, h),
            (x + w + 1, y, 2, h),
        ];
        let mut luma_sum = 0.0_f32;
        let mut luma_count = 0usize;
        for (sx, sy, sw, sh) in strips {
            let cx0 = sx.clamp(0, root_w);
            let cy0 = sy.clamp(0, root_h);
            let cx1 = (sx + sw).clamp(0, root_w);
            let cy1 = (sy + sh).clamp(0, root_h);
            let cw = cx1 - cx0;
            let ch = cy1 - cy0;
            if cw <= 0 || ch <= 0 {
                continue;
            }
            if let Ok(cookie) = conn.get_image(
                ImageFormat::Z_PIXMAP,
                root,
                cx0 as i16,
                cy0 as i16,
                cw as u16,
                ch as u16,
                !0,
            ) && let Ok(reply) = cookie.reply()
                && reply.depth >= 24
                && let Some(luma) = mean_bgrx_luma(&reply.data)
            {
                luma_sum += luma;
                luma_count += 1;
            }
        }
        if luma_count > 0 {
            return next_backdrop_light_mode(current_light, luma_sum / luma_count as f32);
        }
    }

    // wlroots Wayland compositors (Sway/Hyprland) with `grim` allow silent region capture
    // when XWayland root `get_image` returns all-zero isolated pixels.
    let strip_y = (y - 4).max(0);
    if let Some(luma) = sample_grim_strip_luma(x.max(0), strip_y, width.clamp(16, 480), 2) {
        return next_backdrop_light_mode(current_light, luma);
    }

    let portal = query_portal_color_scheme().or_else(|| {
        query_gsettings_key("color-scheme").map(|s| {
            let lower = s.to_ascii_lowercase();
            if lower.contains("dark") {
                1
            } else if lower.contains("light") {
                2
            } else {
                0
            }
        })
    });
    let gtk_theme = query_gsettings_key("gtk-theme");
    infer_linux_desktop_light_from_theme(portal, gtk_theme.as_deref()).unwrap_or(current_light)
}

use crate::{MediaCommand, MediaMetadata};

pub const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.recordlabs";
pub const MPRIS_OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
pub const MPRIS_ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
pub const MPRIS_PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
pub const MPRIS_IDENTITY: &str = crate::APP_DISPLAY_NAME;
pub const MPRIS_DESKTOP_ENTRY: &str = crate::APP_DESKTOP_ENTRY;

/// `_NET_WM_MOVERESIZE` constants matching `LinuxX11Window.kt`.
pub const NET_WM_SIZE_TOP_LEFT: i64 = 0;
pub const NET_WM_SIZE_TOP: i64 = 1;
pub const NET_WM_SIZE_TOP_RIGHT: i64 = 2;
pub const NET_WM_SIZE_RIGHT: i64 = 3;
pub const NET_WM_SIZE_BOTTOM_RIGHT: i64 = 4;
pub const NET_WM_SIZE_BOTTOM: i64 = 5;
pub const NET_WM_SIZE_BOTTOM_LEFT: i64 = 6;
pub const NET_WM_SIZE_LEFT: i64 = 7;
pub const NET_WM_MOVE: i64 = 8;

/// Hit-test action (in logical DIP coordinates) for the borderless X11 Floating Lyrics window,
/// matching `LinuxX11Window.kt` and `FloatingLyrics.kt` (`PipAllResizeBorders` + `PipDragArea`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11PipHitAction {
    Move,
    Resize(i64),
    Client,
}

pub fn x11_pip_hit_action(x_dip: f32, y_dip: f32, w_dip: f32, h_dip: f32) -> X11PipHitAction {
    if w_dip < 40.0
        || h_dip < 40.0
        || x_dip < 0.0
        || y_dip < 0.0
        || x_dip >= w_dip
        || y_dip >= h_dip
    {
        return X11PipHitAction::Client;
    }
    if x_dip >= w_dip - 24.0 && y_dip >= h_dip - 24.0 {
        return X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM_RIGHT);
    }
    let edge = 7.0_f32;
    let corner = 14.0_f32;
    let left_c = x_dip < corner;
    let right_c = x_dip >= w_dip - corner;
    let top_c = y_dip < corner;
    let bottom_c = y_dip >= h_dip - corner;
    if top_c && left_c {
        return X11PipHitAction::Resize(NET_WM_SIZE_TOP_LEFT);
    }
    if top_c && right_c {
        return X11PipHitAction::Resize(NET_WM_SIZE_TOP_RIGHT);
    }
    if bottom_c && left_c {
        return X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM_LEFT);
    }
    if bottom_c && right_c {
        return X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM_RIGHT);
    }
    if x_dip < edge {
        return X11PipHitAction::Resize(NET_WM_SIZE_LEFT);
    }
    if x_dip >= w_dip - edge {
        return X11PipHitAction::Resize(NET_WM_SIZE_RIGHT);
    }
    if y_dip < edge {
        return X11PipHitAction::Resize(NET_WM_SIZE_TOP);
    }
    if y_dip >= h_dip - edge {
        return X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM);
    }
    if y_dip <= 34.0 && x_dip < (w_dip - 156.0).max(0.0) {
        return X11PipHitAction::Move;
    }
    X11PipHitAction::Client
}

/// Builds 18-word ICCCM `WM_NORMAL_HINTS` (`XSizeHints`) specifying explicit user/program
/// window coordinates (`USPosition | PPosition | PMinSize | PWinGravity`) with `StaticGravity (10)`.
pub fn build_wm_normal_hints_words(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    min_w: u32,
    min_h: u32,
) -> [u32; 18] {
    let mut hints = [0u32; 18];
    hints[0] = 1 | 4 | 16 | 512; // USPosition | PPosition | PMinSize | PWinGravity
    hints[1] = x as u32;
    hints[2] = y as u32;
    hints[3] = w.max(1);
    hints[4] = h.max(1);
    hints[5] = min_w.max(260);
    hints[6] = min_h.max(100);
    hints[17] = 10; // StaticGravity
    hints
}

#[cfg(target_os = "linux")]
mod x11_overlay {
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ColormapAlloc, ConfigureWindowAux,
        ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, NotifyMode,
        PropMode, StackMode, VisualClass, WindowClass,
    };

    use super::{
        NET_WM_MOVE, NET_WM_SIZE_BOTTOM, NET_WM_SIZE_BOTTOM_LEFT, NET_WM_SIZE_BOTTOM_RIGHT,
        NET_WM_SIZE_LEFT, NET_WM_SIZE_RIGHT, NET_WM_SIZE_TOP, NET_WM_SIZE_TOP_LEFT,
        NET_WM_SIZE_TOP_RIGHT, X11PipHitAction, query_gsettings_key, query_portal_color_scheme,
        sample_grim_strip_luma, x11_pip_hit_action,
    };
    use crate::PipOverlayEvent;

    enum OverlayCmd {
        Show {
            x_dip: Option<i32>,
            y_dip: Option<i32>,
            w_dip: f32,
            h_dip: f32,
        },
        Hide,
        Present {
            width: u32,
            height: u32,
            premul_rgba: Vec<u8>,
        },
        Quit,
    }

    struct CursorSet {
        arrow: u32,
        move_all: u32,
        top_left: u32,
        top_right: u32,
        bottom_left: u32,
        bottom_right: u32,
        h_resize: u32,
        v_resize: u32,
    }

    impl CursorSet {
        fn for_action(&self, action: X11PipHitAction) -> u32 {
            match action {
                X11PipHitAction::Move => self.move_all,
                X11PipHitAction::Resize(dir) => match dir {
                    NET_WM_SIZE_TOP_LEFT => self.top_left,
                    NET_WM_SIZE_TOP_RIGHT => self.top_right,
                    NET_WM_SIZE_BOTTOM_LEFT => self.bottom_left,
                    NET_WM_SIZE_BOTTOM_RIGHT => self.bottom_right,
                    NET_WM_SIZE_LEFT | NET_WM_SIZE_RIGHT => self.h_resize,
                    NET_WM_SIZE_TOP | NET_WM_SIZE_BOTTOM => self.v_resize,
                    _ => self.arrow,
                },
                X11PipHitAction::Client => self.arrow,
            }
        }
    }

    /// Native Linux 32-bit ARGB X11 Floating Lyrics overlay decoupled from `iced_winit`/`wgpu`.
    /// Owns its own X11 connection, non-focusable borderless window, `_NET_WM_MOVERESIZE`
    /// drag/resize handoff, cursor shapes, Always-On-Top maintenance, and per-pixel alpha blitting.
    pub struct LinuxX11LayeredOverlay {
        cmd_tx: Sender<OverlayCmd>,
        scale: f32,
        thread: Option<JoinHandle<()>>,
    }

    impl LinuxX11LayeredOverlay {
        pub fn new(event_tx: Sender<PipOverlayEvent>) -> Result<Self, String> {
            let is_cosmic = [
                "XDG_CURRENT_DESKTOP",
                "XDG_SESSION_DESKTOP",
                "DESKTOP_SESSION",
            ]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .any(|v| v.to_ascii_lowercase().contains("cosmic"));
            if is_cosmic {
                return Err("COSMIC XWayland lacks ARGB alpha transparency".to_string());
            }
            let (ready_tx, ready_rx) = mpsc::channel::<Result<f32, String>>();
            let (cmd_tx, cmd_rx) = mpsc::channel::<OverlayCmd>();
            let handle = thread::Builder::new()
                .name("rl-linux-pip".to_string())
                .spawn(move || run_x11_pip_thread(cmd_rx, event_tx, ready_tx))
                .map_err(|e| format!("Failed to spawn rl-linux-pip thread: {e}"))?;
            let scale = ready_rx
                .recv()
                .map_err(|_| "X11 PiP init channel closed".to_string())??;
            Ok(Self {
                cmd_tx,
                scale,
                thread: Some(handle),
            })
        }

        pub fn scale_factor(&self) -> f32 {
            self.scale
        }

        pub fn show(&self, x_dip: Option<i32>, y_dip: Option<i32>, w_dip: f32, h_dip: f32) {
            let _ = self.cmd_tx.send(OverlayCmd::Show {
                x_dip,
                y_dip,
                w_dip,
                h_dip,
            });
        }

        pub fn hide(&self) {
            let _ = self.cmd_tx.send(OverlayCmd::Hide);
        }

        pub fn present(&self, width: u32, height: u32, premul_rgba: Vec<u8>) {
            let _ = self.cmd_tx.send(OverlayCmd::Present {
                width,
                height,
                premul_rgba,
            });
        }
    }

    impl Drop for LinuxX11LayeredOverlay {
        fn drop(&mut self) {
            let _ = self.cmd_tx.send(OverlayCmd::Quit);
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn detect_x11_scale<C: x11rb::connection::Connection>(conn: &C, root: u32) -> f32 {
        if let Ok(raw) = std::env::var("GDK_SCALE")
            && let Ok(parsed) = raw.trim().parse::<f32>()
            && parsed >= 1.0
        {
            return parsed.clamp(1.0, 2.0);
        }
        if let Ok(cookie) = conn.get_property(
            false,
            root,
            AtomEnum::RESOURCE_MANAGER,
            AtomEnum::STRING,
            0,
            4096,
        ) && let Ok(reply) = cookie.reply()
        {
            let text = String::from_utf8_lossy(&reply.value);
            for line in text.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim() == "Xft.dpi"
                    && let Ok(dpi) = v.trim().parse::<f32>()
                {
                    let ratio = (dpi / 96.0).clamp(1.0, 2.0);
                    if (ratio - 1.0).abs() < 0.08 {
                        return 1.0;
                    }
                    return (ratio * 4.0).round() / 4.0;
                }
            }
        }
        1.0
    }

    fn find_argb32_visual(screen: &x11rb::protocol::xproto::Screen) -> Option<u32> {
        for depth in &screen.allowed_depths {
            if depth.depth == 32 {
                for vis in &depth.visuals {
                    if vis.class == VisualClass::TRUE_COLOR {
                        return Some(vis.visual_id);
                    }
                }
            }
        }
        None
    }

    fn intern_atom<C: x11rb::connection::Connection>(conn: &C, name: &[u8]) -> Option<u32> {
        conn.intern_atom(false, name)
            .ok()?
            .reply()
            .ok()
            .map(|r| r.atom)
    }

    fn create_glyph_cursor<C: x11rb::connection::Connection>(
        conn: &C,
        font_id: u32,
        glyph: u16,
    ) -> u32 {
        let Ok(cid) = conn.generate_id() else {
            return 0;
        };
        if conn
            .create_glyph_cursor(
                cid,
                font_id,
                font_id,
                glyph,
                glyph + 1,
                0,
                0,
                0,
                65535,
                65535,
                65535,
            )
            .is_err()
        {
            return 0;
        }
        cid
    }

    fn write_wm_normal_hints<C: x11rb::connection::Connection>(
        conn: &C,
        win: u32,
        rect: (i32, i32, u32, u32),
        min_size: (u32, u32),
    ) {
        let (x, y, w, h) = rect;
        let (min_w, min_h) = min_size;
        let hints = super::build_wm_normal_hints_words(x, y, w, h, min_w, min_h);
        let bytes: Vec<u8> = hints.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let _ = conn.change_property(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_NORMAL_HINTS,
            AtomEnum::WM_SIZE_HINTS,
            32,
            hints.len() as u32,
            &bytes,
        );
    }

    fn blit_bgra_strips<C: x11rb::connection::Connection>(
        conn: &C,
        win: u32,
        gc: u32,
        w_px: u16,
        h_px: u16,
        bgra: &[u8],
    ) {
        let stride = usize::from(w_px) * 4;
        if stride == 0 || bgra.len() < stride * usize::from(h_px) {
            return;
        }
        let max_req = conn
            .maximum_request_bytes()
            .saturating_sub(64)
            .clamp(4096, 65_536);
        let rows_per_band = (max_req / stride).max(1).min(usize::from(h_px));
        let mut y = 0usize;
        while y < usize::from(h_px) {
            let band_rows = (usize::from(h_px) - y).min(rows_per_band);
            let start = y * stride;
            let end = (y + band_rows) * stride;
            let _ = conn.put_image(
                ImageFormat::Z_PIXMAP,
                win,
                gc,
                w_px,
                band_rows as u16,
                0,
                y as i16,
                0,
                32,
                &bgra[start..end],
            );
            y += band_rows;
        }
        let _ = conn.flush();
    }

    fn sample_backdrop_with_conn<C: x11rb::connection::Connection>(
        conn: &C,
        root: u32,
        root_w: i32,
        root_h: i32,
        rect: (i32, i32, i32, i32),
        current_light: bool,
        last_fallback_probe: &mut Option<Instant>,
    ) -> bool {
        let (x, y, width, height) = rect;
        let w = width.max(16);
        let h = height.max(16);
        let strips = [
            (x, y - 3, w, 2),
            (x, y + h + 1, w, 2),
            (x - 3, y, 2, h),
            (x + w + 1, y, 2, h),
        ];
        let mut luma_sum = 0.0_f32;
        let mut luma_count = 0usize;
        for (sx, sy, sw, sh) in strips {
            let cx0 = sx.clamp(0, root_w);
            let cy0 = sy.clamp(0, root_h);
            let cx1 = (sx + sw).clamp(0, root_w);
            let cy1 = (sy + sh).clamp(0, root_h);
            let cw = cx1 - cx0;
            let ch = cy1 - cy0;
            if cw <= 0 || ch <= 0 {
                continue;
            }
            if let Ok(cookie) = conn.get_image(
                ImageFormat::Z_PIXMAP,
                root,
                cx0 as i16,
                cy0 as i16,
                cw as u16,
                ch as u16,
                !0,
            ) && let Ok(reply) = cookie.reply()
                && reply.depth >= 24
                && let Some(luma) = super::mean_bgrx_luma(&reply.data)
            {
                luma_sum += luma;
                luma_count += 1;
            }
        }
        if luma_count > 0 {
            return super::next_backdrop_light_mode(current_light, luma_sum / luma_count as f32);
        }

        let now = Instant::now();
        if last_fallback_probe
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(5_000))
        {
            return current_light;
        }
        *last_fallback_probe = Some(now);

        let strip_y = (y - 4).max(0);
        if let Some(luma) = sample_grim_strip_luma(x.max(0), strip_y, width.clamp(16, 480), 2) {
            return super::next_backdrop_light_mode(current_light, luma);
        }

        let portal = query_portal_color_scheme().or_else(|| {
            query_gsettings_key("color-scheme").map(|s| {
                let lower = s.to_ascii_lowercase();
                if lower.contains("dark") {
                    1
                } else if lower.contains("light") {
                    2
                } else {
                    0
                }
            })
        });
        let gtk_theme = query_gsettings_key("gtk-theme");
        super::infer_linux_desktop_light_from_theme(portal, gtk_theme.as_deref())
            .unwrap_or(current_light)
    }

    fn run_x11_pip_thread(
        cmd_rx: Receiver<OverlayCmd>,
        event_tx: Sender<PipOverlayEvent>,
        ready_tx: Sender<Result<f32, String>>,
    ) {
        let Ok((conn, screen_num)) = x11rb::connect(None) else {
            let _ = ready_tx.send(Err("Failed to connect to X11 DISPLAY".to_string()));
            return;
        };
        let Some(screen) = conn.setup().roots.get(screen_num).cloned() else {
            let _ = ready_tx.send(Err("No X11 screen available".to_string()));
            return;
        };
        let root = screen.root;
        let root_w = i32::from(screen.width_in_pixels).max(800);
        let root_h = i32::from(screen.height_in_pixels).max(600);
        let Some(visual_id) = find_argb32_visual(&screen) else {
            let _ = ready_tx.send(Err("No 32-bit TrueColor X11 visual found".to_string()));
            return;
        };
        let Ok(colormap) = conn.generate_id() else {
            let _ = ready_tx.send(Err("Failed to allocate X11 colormap id".to_string()));
            return;
        };
        if conn
            .create_colormap(ColormapAlloc::NONE, colormap, root, visual_id)
            .is_err()
        {
            let _ = ready_tx.send(Err("Failed to create 32-bit X11 colormap".to_string()));
            return;
        }
        let Ok(win) = conn.generate_id() else {
            let _ = ready_tx.send(Err("Failed to allocate X11 window id".to_string()));
            return;
        };
        let event_mask = EventMask::EXPOSURE
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::ENTER_WINDOW
            | EventMask::LEAVE_WINDOW
            | EventMask::STRUCTURE_NOTIFY;
        let create_aux = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .colormap(colormap)
            .event_mask(event_mask);
        if conn
            .create_window(
                32,
                win,
                root,
                100,
                100,
                720,
                175,
                0,
                WindowClass::INPUT_OUTPUT,
                visual_id,
                &create_aux,
            )
            .is_err()
        {
            let _ = ready_tx.send(Err("Failed to create 32-bit ARGB X11 window".to_string()));
            return;
        }
        let Ok(gc) = conn.generate_id() else {
            let _ = ready_tx.send(Err("Failed to allocate X11 GC".to_string()));
            return;
        };
        if conn
            .create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))
            .is_err()
        {
            let _ = ready_tx.send(Err("Failed to create X11 GC".to_string()));
            return;
        }

        let scale = detect_x11_scale(&conn, root);

        let wm_state = intern_atom(&conn, b"_NET_WM_STATE").unwrap_or(0);
        let state_above = intern_atom(&conn, b"_NET_WM_STATE_ABOVE").unwrap_or(0);
        let state_sticky = intern_atom(&conn, b"_NET_WM_STATE_STICKY").unwrap_or(0);
        let state_skip_taskbar = intern_atom(&conn, b"_NET_WM_STATE_SKIP_TASKBAR").unwrap_or(0);
        let state_skip_pager = intern_atom(&conn, b"_NET_WM_STATE_SKIP_PAGER").unwrap_or(0);
        let wm_moveresize = intern_atom(&conn, b"_NET_WM_MOVERESIZE").unwrap_or(0);
        let net_moveresize_window = intern_atom(&conn, b"_NET_MOVERESIZE_WINDOW").unwrap_or(0);
        let wm_protocols = intern_atom(&conn, b"WM_PROTOCOLS").unwrap_or(0);
        let wm_delete_window = intern_atom(&conn, b"WM_DELETE_WINDOW").unwrap_or(0);
        let motif_hints_atom = intern_atom(&conn, b"_MOTIF_WM_HINTS").unwrap_or(0);
        let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME").unwrap_or(0);
        let utf8_string = intern_atom(&conn, b"UTF8_STRING").unwrap_or(0);

        if motif_hints_atom != 0 {
            let motif: [u32; 5] = [2, 0, 0, 0, 0];
            let bytes: Vec<u8> = motif.iter().flat_map(|w| w.to_ne_bytes()).collect();
            let _ = conn.change_property(
                PropMode::REPLACE,
                win,
                motif_hints_atom,
                motif_hints_atom,
                32,
                5,
                &bytes,
            );
        }

        let wm_hints: [u32; 9] = [1, 0, 0, 0, 0, 0, 0, 0, 0];
        let wm_hints_bytes: Vec<u8> = wm_hints.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let _ = conn.change_property(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            32,
            wm_hints.len() as u32,
            &wm_hints_bytes,
        );

        write_wm_normal_hints(
            &conn,
            win,
            (100, 100, 720, 175),
            (
                (260.0 * scale).round() as u32,
                (100.0 * scale).round() as u32,
            ),
        );

        let wm_class = b"record-labs-pip\0Record Labs\0";
        let _ = conn.change_property(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            8,
            wm_class.len() as u32,
            wm_class,
        );
        let title = b"Floating Lyrics - Record Labs";
        let _ = conn.change_property(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            8,
            title.len() as u32,
            title,
        );
        if net_wm_name != 0 && utf8_string != 0 {
            let _ = conn.change_property(
                PropMode::REPLACE,
                win,
                net_wm_name,
                utf8_string,
                8,
                title.len() as u32,
                title,
            );
        }
        if wm_protocols != 0 && wm_delete_window != 0 {
            let _ = conn.change_property(
                PropMode::REPLACE,
                win,
                wm_protocols,
                AtomEnum::ATOM,
                32,
                1,
                &wm_delete_window.to_ne_bytes(),
            );
        }

        let cursors = if let Ok(font_id) = conn.generate_id()
            && conn.open_font(font_id, b"cursor").is_ok()
        {
            let set = CursorSet {
                arrow: create_glyph_cursor(&conn, font_id, 68),
                move_all: create_glyph_cursor(&conn, font_id, 52),
                top_left: create_glyph_cursor(&conn, font_id, 134),
                top_right: create_glyph_cursor(&conn, font_id, 136),
                bottom_left: create_glyph_cursor(&conn, font_id, 12),
                bottom_right: create_glyph_cursor(&conn, font_id, 14),
                h_resize: create_glyph_cursor(&conn, font_id, 108),
                v_resize: create_glyph_cursor(&conn, font_id, 116),
            };
            let _ = conn.close_font(font_id);
            Some(set)
        } else {
            None
        };

        let assert_topmost = || {
            if wm_state == 0 || state_above == 0 {
                return;
            }
            let mut prop_atoms = vec![state_above];
            for atom in [state_sticky, state_skip_taskbar, state_skip_pager] {
                if atom != 0 {
                    prop_atoms.push(atom);
                }
            }
            let bytes: Vec<u8> = prop_atoms.iter().flat_map(|a| a.to_ne_bytes()).collect();
            let _ = conn.change_property(
                PropMode::REPLACE,
                win,
                wm_state,
                AtomEnum::ATOM,
                32,
                prop_atoms.len() as u32,
                &bytes,
            );
            let send_state = |a: u32, b: u32| {
                if a == 0 && b == 0 {
                    return;
                }
                let ev = ClientMessageEvent::new(32, win, wm_state, [1, a, b, 2, 0]);
                let _ = conn.send_event(
                    false,
                    root,
                    EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                    ev,
                );
            };
            send_state(state_above, state_sticky);
            send_state(state_skip_taskbar, state_skip_pager);
            let _ =
                conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
            let _ = conn.flush();
        };

        if conn.flush().is_err() {
            let _ = ready_tx.send(Err("Failed to flush X11 overlay setup".to_string()));
            return;
        }
        let _ = ready_tx.send(Ok(scale));

        let move_resize_window_to = |tx: i32, ty: i32, tw: u32, th: u32| {
            let cw = tw.max(1);
            let ch = th.max(1);
            let _ = conn.configure_window(
                win,
                &ConfigureWindowAux::new().x(tx).y(ty).width(cw).height(ch),
            );
            if net_moveresize_window != 0 {
                let flags = 10u32 | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (2 << 12);
                let cm = ClientMessageEvent::new(
                    32,
                    win,
                    net_moveresize_window,
                    [flags, tx as u32, ty as u32, cw, ch],
                );
                let _ = conn.send_event(
                    false,
                    root,
                    EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                    cm,
                );
            }
            let _ = conn.flush();
        };

        let mut visible = false;
        let mut hovered = false;
        let mut dragging_client = false;
        let mut backdrop_light = false;
        let mut win_x = 100i32;
        let mut win_y = 100i32;
        let mut win_w = 720i32;
        let mut win_h = 175i32;
        let mut current_cursor = 0u32;
        let mut last_topmost = Instant::now();
        let mut last_luma_probe = Instant::now();
        let mut last_fallback_probe: Option<Instant> = None;
        let mut last_bgra: Option<(u16, u16, Vec<u8>)> = None;
        let mut suppress_move_save_until: Option<Instant> = None;
        let mut desired_pos: Option<(i32, i32)> = None;

        'main: loop {
            let next_cmd = if visible {
                match cmd_rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => break 'main,
                }
            } else {
                match cmd_rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => break 'main,
                }
            };

            let mut latest_present: Option<(u32, u32, Vec<u8>)> = None;
            let mut process_cmd = |cmd: OverlayCmd| -> bool {
                match cmd {
                    OverlayCmd::Show {
                        x_dip,
                        y_dip,
                        w_dip,
                        h_dip,
                    } => {
                        let w_px = (w_dip.max(260.0) * scale).round() as i32;
                        let h_px = (h_dip.max(100.0) * scale).round() as i32;
                        let default_x = ((root_w - w_px) / 2).max(0);
                        let default_y = (root_h - h_px - (48.0 * scale).round() as i32).max(0);
                        let had_saved_pos =
                            x_dip.is_some_and(|v| v > -4000) && y_dip.is_some_and(|v| v > -4000);
                        let raw_x = x_dip
                            .filter(|&v| v > -4000)
                            .map(|v| (v as f32 * scale).round() as i32)
                            .unwrap_or(default_x);
                        let raw_y = y_dip
                            .filter(|&v| v > -4000)
                            .map(|v| (v as f32 * scale).round() as i32)
                            .unwrap_or(default_y);
                        win_x = raw_x.clamp(0, (root_w - w_px).max(0));
                        win_y = raw_y.clamp(0, (root_h - h_px).max(0));
                        win_w = w_px;
                        win_h = h_px;
                        visible = true;
                        desired_pos = Some((win_x, win_y));
                        suppress_move_save_until =
                            Some(Instant::now() + Duration::from_millis(350));
                        write_wm_normal_hints(
                            &conn,
                            win,
                            (win_x, win_y, win_w.max(1) as u32, win_h.max(1) as u32),
                            (
                                (260.0 * scale).round() as u32,
                                (100.0 * scale).round() as u32,
                            ),
                        );
                        let _ = conn.configure_window(
                            win,
                            &ConfigureWindowAux::new()
                                .x(win_x)
                                .y(win_y)
                                .width(w_px.max(1) as u32)
                                .height(h_px.max(1) as u32),
                        );
                        let _ = conn.map_window(win);
                        move_resize_window_to(
                            win_x,
                            win_y,
                            win_w.max(1) as u32,
                            win_h.max(1) as u32,
                        );
                        assert_topmost();
                        last_topmost = Instant::now();
                        if !had_saved_pos {
                            let _ = event_tx.send(PipOverlayEvent::Moved {
                                x: win_x as f32 / scale,
                                y: win_y as f32 / scale,
                            });
                        }
                        let next_light = sample_backdrop_with_conn(
                            &conn,
                            root,
                            root_w,
                            root_h,
                            (win_x, win_y, win_w, win_h),
                            backdrop_light,
                            &mut last_fallback_probe,
                        );
                        if next_light != backdrop_light {
                            backdrop_light = next_light;
                            let _ =
                                event_tx.send(PipOverlayEvent::BackdropLightChanged(next_light));
                        }
                        last_luma_probe = Instant::now();
                    }
                    OverlayCmd::Hide => {
                        if visible
                            && let Ok(cookie) = conn.translate_coordinates(win, root, 0, 0)
                            && let Ok(coords) = cookie.reply()
                        {
                            let rx = i32::from(coords.dst_x);
                            let ry = i32::from(coords.dst_y);
                            if rx != win_x || ry != win_y {
                                win_x = rx;
                                win_y = ry;
                                let _ = event_tx.send(PipOverlayEvent::Moved {
                                    x: rx as f32 / scale,
                                    y: ry as f32 / scale,
                                });
                            }
                        }
                        visible = false;
                        dragging_client = false;
                        last_bgra = None;
                        backdrop_light = false;
                        suppress_move_save_until = None;
                        desired_pos = None;
                        if hovered {
                            hovered = false;
                            let _ = event_tx.send(PipOverlayEvent::HoverChanged(false));
                        }
                        let _ = conn.unmap_window(win);
                        let _ = conn.flush();
                    }
                    OverlayCmd::Present {
                        width,
                        height,
                        premul_rgba,
                    } => {
                        latest_present = Some((width, height, premul_rgba));
                    }
                    OverlayCmd::Quit => return false,
                }
                true
            };

            if let Some(first) = next_cmd {
                if !process_cmd(first) {
                    break 'main;
                }
                while let Ok(more) = cmd_rx.try_recv() {
                    if !process_cmd(more) {
                        break 'main;
                    }
                }
            }

            if !visible {
                continue;
            }

            let mut handled_event = false;
            while let Ok(Some(ev)) = conn.poll_for_event() {
                handled_event = true;
                match ev {
                    Event::Expose(e) => {
                        if e.count == 0
                            && let Some((bw, bh, ref bytes)) = last_bgra
                        {
                            blit_bgra_strips(&conn, win, gc, bw, bh, bytes);
                        }
                    }
                    Event::EnterNotify(_) => {
                        if !hovered {
                            hovered = true;
                            let _ = event_tx.send(PipOverlayEvent::HoverChanged(true));
                        }
                    }
                    Event::LeaveNotify(e) => {
                        if e.mode == NotifyMode::NORMAL && hovered && !dragging_client {
                            hovered = false;
                            let _ = event_tx.send(PipOverlayEvent::HoverChanged(false));
                        }
                    }
                    Event::MotionNotify(e) => {
                        let lx = f32::from(e.event_x) / scale;
                        let ly = f32::from(e.event_y) / scale;
                        let w_dip = win_w as f32 / scale;
                        let h_dip = win_h as f32 / scale;
                        if !hovered {
                            hovered = true;
                            let _ = event_tx.send(PipOverlayEvent::HoverChanged(true));
                        }
                        if dragging_client {
                            let _ = event_tx.send(PipOverlayEvent::PointerMove { x: lx, y: ly });
                        } else if let Some(ref cset) = cursors {
                            let action = x11_pip_hit_action(lx, ly, w_dip, h_dip);
                            let cid = cset.for_action(action);
                            if cid != 0 && cid != current_cursor {
                                current_cursor = cid;
                                let _ = conn.change_window_attributes(
                                    win,
                                    &ChangeWindowAttributesAux::new().cursor(cid),
                                );
                                let _ = conn.flush();
                            }
                        }
                    }
                    Event::ButtonPress(e) => {
                        let lx = f32::from(e.event_x) / scale;
                        let ly = f32::from(e.event_y) / scale;
                        let w_dip = win_w as f32 / scale;
                        let h_dip = win_h as f32 / scale;
                        match e.detail {
                            1 => {
                                let action = x11_pip_hit_action(lx, ly, w_dip, h_dip);
                                match action {
                                    X11PipHitAction::Move | X11PipHitAction::Resize(_)
                                        if wm_moveresize != 0 =>
                                    {
                                        let dir = match action {
                                            X11PipHitAction::Move => NET_WM_MOVE,
                                            X11PipHitAction::Resize(d) => d,
                                            X11PipHitAction::Client => unreachable!(),
                                        };
                                        let _ = conn.ungrab_pointer(x11rb::CURRENT_TIME);
                                        let _ = conn.flush();
                                        let cm = ClientMessageEvent::new(
                                            32,
                                            win,
                                            wm_moveresize,
                                            [
                                                i32::from(e.root_x) as u32,
                                                i32::from(e.root_y) as u32,
                                                dir as u32,
                                                1,
                                                1,
                                            ],
                                        );
                                        let _ = conn.send_event(
                                            false,
                                            root,
                                            EventMask::SUBSTRUCTURE_REDIRECT
                                                | EventMask::SUBSTRUCTURE_NOTIFY,
                                            cm,
                                        );
                                        let _ = conn.flush();
                                    }
                                    _ => {
                                        dragging_client = true;
                                        let _ = event_tx
                                            .send(PipOverlayEvent::PointerDown { x: lx, y: ly });
                                    }
                                }
                            }
                            4 => {
                                let _ = event_tx.send(PipOverlayEvent::WheelScrolled(45.0));
                            }
                            5 => {
                                let _ = event_tx.send(PipOverlayEvent::WheelScrolled(-45.0));
                            }
                            _ => {}
                        }
                    }
                    Event::ButtonRelease(e) => {
                        if e.detail == 1 && dragging_client {
                            dragging_client = false;
                            let lx = f32::from(e.event_x) / scale;
                            let ly = f32::from(e.event_y) / scale;
                            let _ = event_tx.send(PipOverlayEvent::PointerUp { x: lx, y: ly });
                        }
                    }
                    Event::MapNotify(_) => {
                        if let Some((tx, ty)) = desired_pos
                            && let Ok(cookie) = conn.translate_coordinates(win, root, 0, 0)
                            && let Ok(coords) = cookie.reply()
                        {
                            let rx = i32::from(coords.dst_x);
                            let ry = i32::from(coords.dst_y);
                            if rx != tx || ry != ty {
                                move_resize_window_to(
                                    tx,
                                    ty,
                                    win_w.max(1) as u32,
                                    win_h.max(1) as u32,
                                );
                            }
                        }
                    }
                    Event::ConfigureNotify(e) => {
                        let new_w = i32::from(e.width);
                        let new_h = i32::from(e.height);
                        if new_w != win_w || new_h != win_h {
                            win_w = new_w;
                            win_h = new_h;
                            let _ = event_tx.send(PipOverlayEvent::Resized {
                                width: new_w as f32 / scale,
                                height: new_h as f32 / scale,
                            });
                        }
                        if let Ok(cookie) = conn.translate_coordinates(win, root, 0, 0)
                            && let Ok(coords) = cookie.reply()
                        {
                            let rx = i32::from(coords.dst_x);
                            let ry = i32::from(coords.dst_y);
                            if suppress_move_save_until.is_some_and(|t| Instant::now() < t) {
                                if let Some((tx, ty)) = desired_pos
                                    && (rx != tx || ry != ty)
                                {
                                    move_resize_window_to(
                                        tx,
                                        ty,
                                        win_w.max(1) as u32,
                                        win_h.max(1) as u32,
                                    );
                                }
                            } else {
                                suppress_move_save_until = None;
                                desired_pos = None;
                                if rx != win_x || ry != win_y {
                                    win_x = rx;
                                    win_y = ry;
                                    let _ = event_tx.send(PipOverlayEvent::Moved {
                                        x: rx as f32 / scale,
                                        y: ry as f32 / scale,
                                    });
                                }
                            }
                        }
                    }
                    Event::ClientMessage(e)
                        if e.type_ == wm_protocols && e.data.as_data32()[0] == wm_delete_window =>
                    {
                        visible = false;
                        let _ = conn.unmap_window(win);
                        let _ = conn.flush();
                        let _ = event_tx.send(PipOverlayEvent::Closed);
                    }
                    _ => {}
                }
            }

            if let Some((width, height, mut rgba)) = latest_present {
                let w_u16 = width.min(4096) as u16;
                let h_u16 = height.min(4096) as u16;
                let expected = usize::from(w_u16) * usize::from(h_u16) * 4;
                if expected > 0 && rgba.len() >= expected {
                    rgba.truncate(expected);
                    for px in rgba.as_chunks_mut::<4>().0 {
                        px.swap(0, 2);
                    }
                    blit_bgra_strips(&conn, win, gc, w_u16, h_u16, &rgba);
                    last_bgra = Some((w_u16, h_u16, rgba));
                }
            }

            if !hovered {
                if last_topmost.elapsed() >= Duration::from_millis(4_000) {
                    last_topmost = Instant::now();
                    assert_topmost();
                }
                if last_luma_probe.elapsed() >= Duration::from_millis(1_000) {
                    last_luma_probe = Instant::now();
                    let next_light = sample_backdrop_with_conn(
                        &conn,
                        root,
                        root_w,
                        root_h,
                        (win_x, win_y, win_w, win_h),
                        backdrop_light,
                        &mut last_fallback_probe,
                    );
                    if next_light != backdrop_light {
                        backdrop_light = next_light;
                        let _ = event_tx.send(PipOverlayEvent::BackdropLightChanged(next_light));
                    }
                }
            }

            if !handled_event {
                thread::sleep(Duration::from_millis(if hovered || dragging_client {
                    8
                } else {
                    16
                }));
            }
        }

        let _ = conn.destroy_window(win);
        let _ = conn.free_colormap(colormap);
        let _ = conn.free_gc(gc);
        let _ = conn.flush();
    }
}

#[cfg(target_os = "linux")]
pub use x11_overlay::LinuxX11LayeredOverlay;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PipGesture {
    None,
    Move,
    Resize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Default for PipGeometry {
    fn default() -> Self {
        Self {
            x: 100,
            y: 100,
            width: 720,
            height: 175,
        }
    }
}

impl PipGeometry {
    /// Clamps PiP window size and position inside display bounds (`min 280x96`).
    pub fn clamp_to_bounds(self, screen_w: i32, screen_h: i32) -> Self {
        let max_w = screen_w.max(280);
        let max_h = screen_h.max(96);
        let w = self.width.clamp(280, max_w);
        let h = self.height.clamp(96, max_h);
        let x = self.x.clamp(0, screen_w.saturating_sub(w).max(0));
        let y = self.y.clamp(0, screen_h.saturating_sub(h).max(0));
        Self {
            x,
            y,
            width: w,
            height: h,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MprisTrackMetadata {
    pub track_object_path: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub length_us: i64,
    pub art_url: Option<String>,
}

/// Sanitizes a track id identically to `LinuxMpris.kt` (`[^A-Za-z0-9_]` -> `_`).
pub fn sanitize_mpris_track_path(track_id: &str) -> String {
    let clean: String = track_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let suffix = if clean.trim().is_empty() {
        "track"
    } else {
        clean.as_str()
    };
    format!("/com/recordlabs/track/{suffix}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MprisStateSnapshot {
    pub identity: String,
    pub desktop_entry: String,
    pub playback_status: String,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_seek: bool,
    pub metadata: Option<MprisTrackMetadata>,
}

/// Coalescing tracker emitting MPRIS updates only when track, duration, or play state changes.
#[derive(Debug, Default)]
pub struct MprisStateTracker {
    last_track_id: Option<String>,
    last_duration_ms: i64,
    last_playing: bool,
}

impl MprisStateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(
        &mut self,
        track: Option<&MediaMetadata>,
        is_playing: bool,
        duration_ms: i64,
    ) -> Option<MprisStateSnapshot> {
        let track_id = track.map(|t| t.id.clone());
        let changed_track = track_id != self.last_track_id || duration_ms != self.last_duration_ms;
        let changed_state = is_playing != self.last_playing;
        if !changed_track && !changed_state {
            return None;
        }
        self.last_track_id = track_id;
        self.last_duration_ms = duration_ms;
        self.last_playing = is_playing;

        let playback_status = match (track, is_playing) {
            (None, _) => "Stopped",
            (Some(_), true) => "Playing",
            (Some(_), false) => "Paused",
        }
        .to_string();

        let metadata = track.map(|t| {
            let len_ms = if duration_ms > 0 {
                duration_ms
            } else {
                t.duration_ms
            };
            MprisTrackMetadata {
                track_object_path: sanitize_mpris_track_path(&t.id),
                title: t.title.clone(),
                artists: vec![if t.artist.trim().is_empty() {
                    String::new()
                } else {
                    t.artist.clone()
                }],
                album: t.album.clone(),
                length_us: len_ms.max(0).saturating_mul(1_000),
                art_url: t.artwork_url.clone().filter(|u| !u.trim().is_empty()),
            }
        });

        Some(MprisStateSnapshot {
            identity: MPRIS_IDENTITY.to_string(),
            desktop_entry: MPRIS_DESKTOP_ENTRY.to_string(),
            playback_status,
            can_play: track.is_some(),
            can_pause: track.is_some(),
            can_seek: track.is_some(),
            metadata,
        })
    }

    pub fn parse_command(method_name: &str) -> Option<MediaCommand> {
        match method_name {
            "PlayPause" | "play_pause" => Some(MediaCommand::PlayPause),
            "Play" | "play" => Some(MediaCommand::Play),
            "Pause" | "pause" => Some(MediaCommand::Pause),
            "Next" | "next" => Some(MediaCommand::Next),
            "Previous" | "previous" => Some(MediaCommand::Previous),
            "Stop" | "stop" => Some(MediaCommand::Stop),
            _ => None,
        }
    }
}

/// Installs user-local desktop icon and `.desktop` metadata on Linux so MPRIS2
/// media applets (GNOME/KDE/Wayland) display "Record Labs" and its application logo.
#[cfg(target_os = "linux")]
pub fn ensure_linux_desktop_entry(icon_png_bytes: &[u8]) {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(&home).join(".local/share"));

    let icon_dir = data_home.join("icons/hicolor/512x512/apps");
    let _ = std::fs::create_dir_all(&icon_dir);
    let icon_path = icon_dir.join(format!("{}.png", crate::APP_ICON_NAME));
    let write_icon = std::fs::metadata(&icon_path)
        .map(|m| m.len() != u64::try_from(icon_png_bytes.len()).unwrap_or(0))
        .unwrap_or(true);
    if write_icon {
        let _ = std::fs::write(&icon_path, icon_png_bytes);
    }

    let apps_dir = data_home.join("applications");
    let _ = std::fs::create_dir_all(&apps_dir);
    let desktop_path = apps_dir.join(format!("{MPRIS_DESKTOP_ENTRY}.desktop"));
    if !desktop_path.exists() {
        let exec_line = std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| MPRIS_DESKTOP_ENTRY.to_string());
        let body = format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec={}\nIcon={}\nCategories=AudioVideo;Audio;Player;Music;\nStartupWMClass={}\n",
            MPRIS_IDENTITY,
            exec_line,
            crate::APP_ICON_NAME,
            MPRIS_DESKTOP_ENTRY
        );
        let _ = std::fs::write(&desktop_path, body);
    }
}

#[cfg(target_os = "linux")]
mod dbus_bridge {
    use std::collections::HashMap;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use zbus::zvariant::{ObjectPath, OwnedValue, Value};

    use super::{
        MPRIS_BUS_NAME, MPRIS_DESKTOP_ENTRY, MPRIS_IDENTITY, MPRIS_OBJECT_PATH, MprisStateSnapshot,
        MprisStateTracker,
    };
    use crate::{MediaCommand, MediaMetadata};

    struct MprisRootIface;

    #[zbus::interface(name = "org.mpris.MediaPlayer2")]
    impl MprisRootIface {
        #[zbus(property)]
        fn can_quit(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn can_raise(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn has_track_list(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn identity(&self) -> &'static str {
            MPRIS_IDENTITY
        }

        #[zbus(property)]
        fn desktop_entry(&self) -> &'static str {
            MPRIS_DESKTOP_ENTRY
        }

        #[zbus(property)]
        fn supported_uri_schemes(&self) -> Vec<String> {
            Vec::new()
        }

        #[zbus(property)]
        fn supported_mime_types(&self) -> Vec<String> {
            Vec::new()
        }
    }

    struct MprisPlayerIface {
        state: Arc<Mutex<MprisStateSnapshot>>,
        cmd_tx: Sender<MediaCommand>,
    }

    impl MprisPlayerIface {
        fn snapshot(&self) -> MprisStateSnapshot {
            self.state
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| empty_snapshot())
        }
    }

    fn empty_snapshot() -> MprisStateSnapshot {
        MprisStateSnapshot {
            identity: MPRIS_IDENTITY.to_string(),
            desktop_entry: MPRIS_DESKTOP_ENTRY.to_string(),
            playback_status: "Stopped".to_string(),
            can_play: false,
            can_pause: false,
            can_seek: false,
            metadata: None,
        }
    }

    fn build_metadata_map(snap: &MprisStateSnapshot) -> HashMap<String, OwnedValue> {
        let mut map = HashMap::new();
        let Some(ref meta) = snap.metadata else {
            return map;
        };
        if let Ok(path) = ObjectPath::try_from(meta.track_object_path.as_str())
            && let Ok(val) = OwnedValue::try_from(Value::from(path))
        {
            map.insert("mpris:trackid".to_string(), val);
        }
        if let Ok(val) = OwnedValue::try_from(Value::from(meta.title.as_str())) {
            map.insert("xesam:title".to_string(), val);
        }
        let artists: Vec<&str> = meta.artists.iter().map(String::as_str).collect();
        if let Ok(val) = OwnedValue::try_from(Value::from(artists)) {
            map.insert("xesam:artist".to_string(), val);
        }
        if !meta.album.trim().is_empty()
            && let Ok(val) = OwnedValue::try_from(Value::from(meta.album.as_str()))
        {
            map.insert("xesam:album".to_string(), val);
        }
        if meta.length_us > 0
            && let Ok(val) = OwnedValue::try_from(Value::from(meta.length_us))
        {
            map.insert("mpris:length".to_string(), val);
        }
        if let Some(ref art) = meta.art_url
            && let Ok(val) = OwnedValue::try_from(Value::from(art.as_str()))
        {
            map.insert("mpris:artUrl".to_string(), val);
        }
        map
    }

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl MprisPlayerIface {
        fn play_pause(&self) {
            let _ = self.cmd_tx.send(MediaCommand::PlayPause);
        }

        fn play(&self) {
            let _ = self.cmd_tx.send(MediaCommand::Play);
        }

        fn pause(&self) {
            let _ = self.cmd_tx.send(MediaCommand::Pause);
        }

        fn next(&self) {
            let _ = self.cmd_tx.send(MediaCommand::Next);
        }

        fn previous(&self) {
            let _ = self.cmd_tx.send(MediaCommand::Previous);
        }

        fn stop(&self) {
            let _ = self.cmd_tx.send(MediaCommand::Stop);
        }

        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.snapshot().playback_status
        }

        #[zbus(property)]
        fn rate(&self) -> f64 {
            1.0
        }

        #[zbus(property)]
        fn minimum_rate(&self) -> f64 {
            1.0
        }

        #[zbus(property)]
        fn maximum_rate(&self) -> f64 {
            1.0
        }

        #[zbus(property)]
        fn volume(&self) -> f64 {
            1.0
        }

        #[zbus(property)]
        fn position(&self) -> i64 {
            0
        }

        #[zbus(property)]
        fn can_go_next(&self) -> bool {
            let snap = self.snapshot();
            snap.can_play || snap.can_pause || snap.metadata.is_some()
        }

        #[zbus(property)]
        fn can_go_previous(&self) -> bool {
            let snap = self.snapshot();
            snap.can_play || snap.can_pause || snap.metadata.is_some()
        }

        #[zbus(property)]
        fn can_play(&self) -> bool {
            let snap = self.snapshot();
            snap.can_play || snap.metadata.is_some()
        }

        #[zbus(property)]
        fn can_pause(&self) -> bool {
            let snap = self.snapshot();
            snap.can_pause || snap.metadata.is_some()
        }

        #[zbus(property)]
        fn can_seek(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn can_control(&self) -> bool {
            true
        }

        #[zbus(property)]
        fn metadata(&self) -> HashMap<String, OwnedValue> {
            build_metadata_map(&self.snapshot())
        }
    }

    /// Native Linux MPRIS2 D-Bus bridge exposing track metadata and OS media controls.
    pub struct LinuxMprisBridge {
        tx: Sender<MprisStateSnapshot>,
        tracker: Mutex<MprisStateTracker>,
    }

    impl LinuxMprisBridge {
        pub fn start(cmd_tx: Sender<MediaCommand>) -> Result<Self, String> {
            let state = Arc::new(Mutex::new(empty_snapshot()));
            let conn = zbus::blocking::connection::Builder::session()
                .map_err(|e| format!("D-Bus session error: {e}"))?
                .name(MPRIS_BUS_NAME)
                .map_err(|e| format!("D-Bus bus name error: {e}"))?
                .serve_at(MPRIS_OBJECT_PATH, MprisRootIface)
                .map_err(|e| format!("D-Bus root interface error: {e}"))?
                .serve_at(
                    MPRIS_OBJECT_PATH,
                    MprisPlayerIface {
                        state: Arc::clone(&state),
                        cmd_tx,
                    },
                )
                .map_err(|e| format!("D-Bus player interface error: {e}"))?
                .build()
                .map_err(|e| format!("D-Bus connect error: {e}"))?;

            let (tx, rx): (Sender<MprisStateSnapshot>, Receiver<MprisStateSnapshot>) =
                mpsc::channel();
            let _ = thread::Builder::new()
                .name("rl-linux-mpris".into())
                .spawn(move || {
                    while let Ok(next) = rx.recv() {
                        if let Ok(mut guard) = state.lock() {
                            *guard = next;
                        }
                        if let Ok(iface_ref) = conn
                            .object_server()
                            .interface::<_, MprisPlayerIface>(MPRIS_OBJECT_PATH)
                        {
                            let ctxt = iface_ref.signal_emitter();
                            zbus::block_on(async {
                                let iface = iface_ref.get();
                                let _ = iface.playback_status_changed(ctxt).await;
                                let _ = iface.metadata_changed(ctxt).await;
                                let _ = iface.can_play_changed(ctxt).await;
                                let _ = iface.can_pause_changed(ctxt).await;
                                let _ = iface.can_go_next_changed(ctxt).await;
                                let _ = iface.can_go_previous_changed(ctxt).await;
                            });
                        }
                    }
                });

            Ok(Self {
                tx,
                tracker: Mutex::new(MprisStateTracker::new()),
            })
        }

        pub fn publish(&self, track: Option<&MediaMetadata>, is_playing: bool, duration_ms: i64) {
            let Ok(mut tracker) = self.tracker.lock() else {
                return;
            };
            if let Some(snap) = tracker.update(track, is_playing, duration_ms) {
                let _ = self.tx.send(snap);
            }
        }
    }

    /// Inhibits Linux desktop screen saver / suspend while audio is actively playing
    /// via `org.freedesktop.ScreenSaver`. No-ops cleanly if unavailable.
    pub struct LinuxKeepAwake {
        inner: Mutex<KeepAwakeState>,
    }

    #[derive(Default)]
    struct KeepAwakeState {
        cookie: Option<u32>,
        conn: Option<zbus::blocking::Connection>,
    }

    impl LinuxKeepAwake {
        pub fn new() -> Self {
            Self {
                inner: Mutex::new(KeepAwakeState::default()),
            }
        }

        pub fn set_playing(&self, playing: bool) {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            if playing {
                if guard.cookie.is_some() {
                    return;
                }
                let conn = match guard.conn.as_ref() {
                    Some(c) => c,
                    None => {
                        let Ok(c) = zbus::blocking::Connection::session() else {
                            return;
                        };
                        guard.conn = Some(c);
                        guard.conn.as_ref().expect("just inserted")
                    }
                };
                if let Ok(reply) = conn.call_method(
                    Some("org.freedesktop.ScreenSaver"),
                    "/org/freedesktop/ScreenSaver",
                    Some("org.freedesktop.ScreenSaver"),
                    "Inhibit",
                    &("Record Labs", "Playing music"),
                ) && let Ok(cookie) = reply.body().deserialize::<u32>()
                {
                    guard.cookie = Some(cookie);
                }
            } else if let Some(cookie) = guard.cookie.take()
                && let Some(ref conn) = guard.conn
            {
                let _ = conn.call_method(
                    Some("org.freedesktop.ScreenSaver"),
                    "/org/freedesktop/ScreenSaver",
                    Some("org.freedesktop.ScreenSaver"),
                    "UnInhibit",
                    &(cookie,),
                );
            }
        }
    }

    impl Default for LinuxKeepAwake {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(target_os = "linux")]
pub use dbus_bridge::{LinuxKeepAwake, LinuxMprisBridge};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_track_id_and_coalesces_identical_state() {
        assert_eq!(
            sanitize_mpris_track_path("yt:dQw4w9WgXcQ-1"),
            "/com/recordlabs/track/yt_dQw4w9WgXcQ_1"
        );
        let mut tracker = MprisStateTracker::new();
        let meta = MediaMetadata {
            id: "abc-1".to_string(),
            title: "Song".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            duration_ms: 180_000,
            artwork_url: None,
        };
        let first = tracker.update(Some(&meta), true, 180_000).unwrap();
        assert_eq!(first.identity, MPRIS_IDENTITY);
        assert_eq!(first.desktop_entry, MPRIS_DESKTOP_ENTRY);
        assert_eq!(first.playback_status, "Playing");
        assert!(tracker.update(Some(&meta), true, 180_000).is_none());
        let paused = tracker.update(Some(&meta), false, 180_000).unwrap();
        assert_eq!(paused.playback_status, "Paused");
    }

    #[test]
    fn clamps_pip_geometry_within_monitor_bounds() {
        let geom = PipGeometry {
            x: 1800,
            y: 1200,
            width: 800,
            height: 200,
        };
        let clamped = geom.clamp_to_bounds(1920, 1080);
        assert_eq!(clamped.x, 1120);
        assert_eq!(clamped.y, 880);
        assert_eq!(clamped.width, 800);
        assert_eq!(clamped.height, 200);
    }

    #[test]
    fn infers_linux_desktop_light_mode_from_portal_and_gtk_theme() {
        assert_eq!(
            infer_linux_desktop_light_from_theme(Some(2), Some("Adwaita-dark")),
            Some(true)
        );
        assert_eq!(
            infer_linux_desktop_light_from_theme(Some(1), Some("Adwaita")),
            Some(false)
        );
        assert_eq!(
            infer_linux_desktop_light_from_theme(Some(0), Some("Adwaita")),
            Some(true)
        );
        assert_eq!(
            infer_linux_desktop_light_from_theme(Some(0), Some("Adwaita-dark")),
            Some(false)
        );
        assert_eq!(
            infer_linux_desktop_light_from_theme(None, Some("Breeze:dark")),
            Some(false)
        );
        assert_eq!(infer_linux_desktop_light_from_theme(None, None), None);
    }

    #[test]
    fn computes_bgrx_luma_with_xwayland_black_root_guard_and_hysteresis() {
        // Pure [0, 0, 0, 255] strips mean isolated XWayland capture -> None so theme fallback runs.
        let black = vec![0u8, 0, 0, 255, 0, 0, 0, 255];
        assert_eq!(mean_bgrx_luma(&black), None);

        // White BGRX -> ~1.0 -> switches current_light false -> true (> 0.62).
        let white = vec![255u8, 255, 255, 255, 250, 250, 250, 255];
        let wl = mean_bgrx_luma(&white).expect("white luma");
        assert!(wl > 0.95);
        assert!(next_backdrop_light_mode(false, wl));

        // Mid-gray inside hysteresis band [0.50, 0.62] holds previous mode.
        assert!(next_backdrop_light_mode(true, 0.55));
        assert!(!next_backdrop_light_mode(false, 0.55));

        // Dark gray -> switches light true -> false (< 0.50).
        let dark = vec![24u8, 24, 24, 255, 28, 28, 28, 255];
        let dl = mean_bgrx_luma(&dark).expect("dark luma");
        assert!(dl < 0.15);
        assert!(!next_backdrop_light_mode(true, dl));
    }

    #[test]
    fn parses_ppm_p6_luma_for_wlroots_backdrop_sampling() {
        let mut white_ppm = b"P6\n# grim\n2 1\n255\n".to_vec();
        white_ppm.extend_from_slice(&[255, 255, 255, 250, 250, 250]);
        let luma = mean_ppm_p6_luma(&white_ppm).expect("valid P6 PPM");
        assert!(luma > 0.96);

        let mut dark_ppm = b"P6\n2 1\n255\n".to_vec();
        dark_ppm.extend_from_slice(&[18, 18, 20, 18, 18, 20]);
        let dark_luma = mean_ppm_p6_luma(&dark_ppm).expect("dark P6 PPM");
        assert!(dark_luma < 0.10);

        assert_eq!(mean_ppm_p6_luma(b"P3\n1 1\n255\n0 0 0"), None);
    }

    #[test]
    fn x11_pip_hit_action_matches_kmp_edges_corners_drag_strip_and_buttons() {
        assert_eq!(
            x11_pip_hit_action(4.0, 4.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_TOP_LEFT)
        );
        assert_eq!(
            x11_pip_hit_action(496.0, 4.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_TOP_RIGHT)
        );
        assert_eq!(
            x11_pip_hit_action(4.0, 176.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM_LEFT)
        );
        assert_eq!(
            x11_pip_hit_action(496.0, 176.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM_RIGHT)
        );
        // 24x24 bottom-right PipResizeHandle grip
        assert_eq!(
            x11_pip_hit_action(482.0, 160.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM_RIGHT)
        );
        assert_eq!(
            x11_pip_hit_action(250.0, 3.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_TOP)
        );
        assert_eq!(
            x11_pip_hit_action(250.0, 177.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_BOTTOM)
        );
        assert_eq!(
            x11_pip_hit_action(3.0, 90.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_LEFT)
        );
        assert_eq!(
            x11_pip_hit_action(497.0, 90.0, 500.0, 180.0),
            X11PipHitAction::Resize(NET_WM_SIZE_RIGHT)
        );
        // Top title drag bar moves window
        assert_eq!(
            x11_pip_hit_action(120.0, 18.0, 500.0, 180.0),
            X11PipHitAction::Move
        );
        // Right hover buttons must stay clickable
        assert_eq!(
            x11_pip_hit_action(470.0, 18.0, 500.0, 180.0),
            X11PipHitAction::Client
        );
        // Interior lyrics area scrolls/seeks
        assert_eq!(
            x11_pip_hit_action(250.0, 90.0, 500.0, 180.0),
            X11PipHitAction::Client
        );
    }

    #[test]
    fn wm_normal_hints_encodes_explicit_position_min_size_and_static_gravity() {
        let hints = build_wm_normal_hints_words(320, 140, 640, 180, 260, 100);
        assert_eq!(hints[0], 1 | 4 | 16 | 512);
        assert_eq!(hints[1], 320);
        assert_eq!(hints[2], 140);
        assert_eq!(hints[3], 640);
        assert_eq!(hints[4], 180);
        assert_eq!(hints[5], 260);
        assert_eq!(hints[6], 100);
        assert_eq!(hints[17], 10);
    }
}
