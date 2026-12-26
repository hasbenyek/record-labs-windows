//! Record Labs KMP Dark Glass & Liquid Color Palette + Container/Button/Slider Styles.
//!
//! Ported from `Main.kt` (`SurfaceColor`, `ElevatedColor`, `MiniPlayerColor`) and `GlassUi.kt`.

use std::sync::atomic::{AtomicU32, Ordering};

use iced::border::Radius;
use iced::gradient;
use iced::widget::{Space, button, container, progress_bar, row, scrollable, slider, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Radians, Shadow, Vector};

// ---------------------------------------------------------------------------
// Core KMP Color Tokens (`Main.kt:326-354` + `Main.kt:7563-7640`)
// ---------------------------------------------------------------------------

pub const APP_BG: Color = Color::BLACK; // #000000
pub const RAIL_BG: Color = Color::BLACK; // #000000
pub const SURFACE: Color = Color::from_rgb(0.102, 0.110, 0.125); // #1A1C20
pub const SURFACE_ALT: Color = Color::from_rgb(0.078, 0.086, 0.102); // #14161A
pub const ELEVATED: Color = Color::from_rgb(0.145, 0.157, 0.196); // #252832
pub const HEADER_GLASS: Color = Color::from_rgba(0.110, 0.114, 0.138, 0.56);
pub const HEADER_GLASS_BORDER: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.18);
pub const MINI_PLAYER_BG: Color = Color::from_rgba(0.102, 0.110, 0.125, 0.88);
pub const GLASS_DIALOG_TOP: Color = Color::from_rgba(0.188, 0.192, 0.216, 0.92); // 0xEB303137
pub const GLASS_DIALOG_BOTTOM: Color = Color::from_rgba(0.110, 0.114, 0.133, 0.95); // 0xF21C1D22
pub const DIALOG_BG: Color = GLASS_DIALOG_BOTTOM;
pub const HEADER_SCRIM_TOP: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.56);
pub const CIRCLE_BTN_BG: Color = Color::from_rgba(0.28, 0.28, 0.28, 0.43);
pub const GLASS_TINT: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.10);
pub const GLASS_BORDER: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.16);
pub const SUBTLE_BORDER: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.06);

pub const ACCENT: Color = Color::WHITE;
pub const FLAT_ACCENT: Color = Color::from_rgb(0.902, 0.902, 0.902); // #E6E6E6
pub const LIKE_RED: Color = Color::from_rgb(1.0, 0.231, 0.361); // #FF3B5C
pub const UPDATE_RED: Color = Color::from_rgb(1.0, 0.231, 0.188); // #FF3B30
pub const BLUE_ACCENT: Color = Color::from_rgb(0.231, 0.510, 0.965); // #3B82F6
pub const SUCCESS_GREEN: Color = Color::from_rgb(0.204, 0.780, 0.349); // #34C759
pub const WARNING_AMBER: Color = Color::from_rgb(1.0, 0.624, 0.039); // #FF9F0A

pub const TEXT_PRIMARY: Color = Color::WHITE;
pub const TEXT_SECONDARY: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.68);
pub const TEXT_TERTIARY: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.45);
pub const TEXT_MUTED: Color = TEXT_SECONDARY;

// Packed 0 = default Pitch Black (`#000000`), else `0xFF_RRGGBB`.
static CUSTOM_APP_BG_ARGB: AtomicU32 = AtomicU32::new(0);

fn pack_rgb_u32(c: Color) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

pub fn set_custom_app_bg(color: Option<Color>) {
    let packed = color.map_or(0, pack_rgb_u32);
    CUSTOM_APP_BG_ARGB.store(packed, Ordering::Release);
}

pub fn derive_surface_palette(bg: Option<Color>) -> (Color, Color, Color, Color) {
    match bg {
        None => (APP_BG, RAIL_BG, SURFACE, SURFACE_ALT),
        Some(base) => {
            let rail = Color::from_rgb(base.r * 0.80, base.g * 0.80, base.b * 0.80);
            let surface = mix_colors(base, Color::WHITE, 0.085);
            let surface_alt = mix_colors(base, Color::WHITE, 0.050);
            (base, rail, surface, surface_alt)
        }
    }
}

pub fn current_app_bg() -> Color {
    let packed = CUSTOM_APP_BG_ARGB.load(Ordering::Acquire);
    if packed == 0 {
        APP_BG
    } else {
        color_from_argb(packed)
    }
}

pub fn current_rail_bg() -> Color {
    let packed = CUSTOM_APP_BG_ARGB.load(Ordering::Acquire);
    if packed == 0 {
        RAIL_BG
    } else {
        derive_surface_palette(Some(color_from_argb(packed))).1
    }
}

pub fn current_surface() -> Color {
    let packed = CUSTOM_APP_BG_ARGB.load(Ordering::Acquire);
    if packed == 0 {
        SURFACE
    } else {
        derive_surface_palette(Some(color_from_argb(packed))).2
    }
}

pub fn current_surface_alt() -> Color {
    let packed = CUSTOM_APP_BG_ARGB.load(Ordering::Acquire);
    if packed == 0 {
        SURFACE_ALT
    } else {
        derive_surface_palette(Some(color_from_argb(packed))).3
    }
}

pub fn current_elevated() -> Color {
    let packed = CUSTOM_APP_BG_ARGB.load(Ordering::Acquire);
    if packed == 0 {
        ELEVATED
    } else {
        mix_colors(color_from_argb(packed), Color::WHITE, 0.140)
    }
}

pub fn hsv_to_color(h_deg: f32, s: f32, v: f32) -> Color {
    let h = h_deg.rem_euclid(360.0);
    let sat = s.clamp(0.0, 1.0);
    let val = v.clamp(0.0, 1.0);
    let c = val * sat;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = val - c;
    let (rp, gp, bp) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Color::from_rgb(
        (rp + m).clamp(0.0, 1.0),
        (gp + m).clamp(0.0, 1.0),
        (bp + m).clamp(0.0, 1.0),
    )
}

pub fn color_to_hsv(c: Color) -> (f32, f32, f32) {
    let r = c.r.clamp(0.0, 1.0);
    let g = c.g.clamp(0.0, 1.0);
    let b = c.b.clamp(0.0, 1.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.rem_euclid(360.0), s, max)
}

pub fn color_to_hex(c: Color) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub fn parse_hex_color(s: &str) -> Option<Color> {
    let clean = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if clean.len() != 6 || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some(Color::from_rgb(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
    ))
}

pub const fn pad4(top: f32, right: f32, bottom: f32, left: f32) -> iced::Padding {
    iced::Padding {
        top,
        right,
        bottom,
        left,
    }
}

pub fn glass_card_style(theme: &iced::Theme) -> container::Style {
    card_style(theme)
}

pub fn glass_pill_style(theme: &iced::Theme) -> container::Style {
    search_pill_style(theme)
}

pub fn accent_button_style(
    accent: Color,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let boost = match status {
            button::Status::Hovered => 1.12,
            button::Status::Pressed => 0.90,
            _ => 1.0,
        };
        let bg = Color::from_rgb(
            (accent.r * boost).clamp(0.15, 1.0),
            (accent.g * boost).clamp(0.15, 1.0),
            (accent.b * boost).clamp(0.15, 1.0),
        );
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.20),
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        }
    }
}

pub fn nav_button_style(active: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| rail_btn_style(active, status)
}

// 7 Library Hub Tile colors (`Main.kt:7563-7640`)
pub const HUB_LIKED: Color = Color::from_rgb(0.890, 0.420, 0.486); // #E36B7C
pub const HUB_DOWNLOADED: Color = Color::from_rgb(0.482, 0.576, 0.659); // #7B93A8
pub const HUB_CACHED: Color = Color::from_rgb(0.400, 0.451, 0.498); // #66737F
pub const HUB_TOP50: Color = Color::from_rgb(0.325, 0.404, 0.475); // #536779
pub const HUB_MONTHLY: Color = Color::from_rgb(0.231, 0.298, 0.353); // #3B4C5A
pub const HUB_WEEKLY: Color = Color::from_rgb(0.149, 0.196, 0.220); // #263238
pub const HUB_LOCAL: Color = Color::from_rgb(0.271, 0.353, 0.392); // #455A64

// ---------------------------------------------------------------------------
// Helpers & Formatting
// ---------------------------------------------------------------------------

pub fn format_duration(ms: i64) -> String {
    let total_secs = (ms.max(0) / 1000) as u64;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

pub fn format_remaining(position_ms: i64, duration_ms: i64) -> String {
    let remaining = (duration_ms - position_ms).max(0);
    format!("-{}", format_duration(remaining))
}

pub fn color_from_argb(argb: u32) -> Color {
    let r = f32::from(((argb >> 16) & 0xFF) as u8) / 255.0;
    let g = f32::from(((argb >> 8) & 0xFF) as u8) / 255.0;
    let b = f32::from((argb & 0xFF) as u8) / 255.0;
    Color::from_rgb(r, g, b)
}

pub fn mix_colors(a: Color, b: Color, t: f32) -> Color {
    let k = t.clamp(0.0, 1.0);
    Color::from_rgba(
        a.r + (b.r - a.r) * k,
        a.g + (b.g - a.g) * k,
        a.b + (b.b - a.b) * k,
        a.a + (b.a - a.a) * k,
    )
}

pub fn is_light_color(c: Color) -> bool {
    let lum = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    lum > 0.6
}

/// Port of `Main.kt:390-421` `contrastingAccent`: lifts artwork accent in OKLab to `L >= 0.80`
/// so active icons & sliders stay clearly readable against the drifting ambient shader.
pub fn contrasting_accent(color: Color) -> Color {
    fn to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    fn to_srgb(c: f32) -> f32 {
        let clamped = c.clamp(0.0, 1.0);
        if clamped <= 0.0031308 {
            clamped * 12.92
        } else {
            1.055 * clamped.powf(1.0 / 2.4) - 0.055
        }
    }

    let r = to_linear(color.r);
    let g = to_linear(color.g);
    let b = to_linear(color.b);
    let l = (0.41222147_f32 * r + 0.53633254 * g + 0.05144599 * b).cbrt();
    let m = (0.2119035_f32 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246_f32 * r + 0.28171884 * g + 0.6299787 * b).cbrt();
    let lightness = 0.21045426 * l + 0.7936178 * m - 0.00407205 * s;
    let a_ok = 1.9779985 * l - 2.4285922 * m + 0.4505937 * s;
    let b_ok = 0.02590404 * l + 0.78277177 * m - 0.80867577 * s;

    let min_lightness = 0.80_f32;
    let target = lightness.max(min_lightness);
    if (target - lightness).abs() < 1e-4 {
        return color;
    }
    let mut chroma = 1.15_f32;
    while chroma > 0.0 {
        let l2 = target + 0.39633778 * a_ok * chroma + 0.21580376 * b_ok * chroma;
        let m2 = target - 0.10556135 * a_ok * chroma - 0.06385417 * b_ok * chroma;
        let s2 = target - 0.08948418 * a_ok * chroma - 1.2914855 * b_ok * chroma;
        let lc = l2 * l2 * l2;
        let mc = m2 * m2 * m2;
        let sc = s2 * s2 * s2;
        let rr = 4.0767417 * lc - 3.3077116 * mc + 0.23096993 * sc;
        let gg = -1.268438 * lc + 2.6097574 * mc - 0.3413194 * sc;
        let bl = -0.00419609 * lc - 0.7034186 * mc + 1.7076147 * sc;
        if (-0.001..=1.001).contains(&rr)
            && (-0.001..=1.001).contains(&gg)
            && (-0.001..=1.001).contains(&bl)
        {
            return Color::from_rgba(to_srgb(rr), to_srgb(gg), to_srgb(bl), color.a);
        }
        chroma -= 0.05;
    }
    let g_val = to_srgb(target * target * target);
    Color::from_rgba(g_val, g_val, g_val, color.a)
}

// ---------------------------------------------------------------------------
// Container Styles
// ---------------------------------------------------------------------------

pub fn root_canvas_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(current_app_bg())),
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn rail_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(current_rail_bg())),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.06),
            width: 0.0,
            radius: Radius::default(),
        },
        ..Default::default()
    }
}

pub fn header_scrim_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Gradient(
            gradient::Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, Color::from_rgba(0.0, 0.0, 0.0, 0.72))
                .add_stop(0.62, Color::from_rgba(0.0, 0.0, 0.0, 0.18))
                .add_stop(1.0, Color::TRANSPARENT)
                .into(),
        )),
        ..Default::default()
    }
}

pub fn search_pill_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.16, 0.17, 0.20, 0.62))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.36),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..Default::default()
    }
}

pub fn search_dropdown_panel_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Gradient(
            gradient::Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, Color::from_rgba(1.0, 1.0, 1.0, 0.06))
                .add_stop(0.35, Color::TRANSPARENT)
                .into(),
        )),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            width: 0.8,
            radius: Radius::from(22.0),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn search_glass_card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.11))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.15),
            width: 1.0,
            radius: Radius::from(14.0),
        },
        ..Default::default()
    }
}

pub fn search_glass_row_style(status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.08),
        button::Status::Pressed => Color::from_rgba(1.0, 1.0, 1.0, 0.13),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(12.0),
        },
        ..Default::default()
    }
}

pub fn slim_scrollable_style(theme: &iced::Theme, status: scrollable::Status) -> scrollable::Style {
    let mut base = scrollable::default(theme, status);
    let scroller_alpha = match status {
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        }
        | scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => 0.34,
        _ => 0.16,
    };
    base.vertical_rail = scrollable::Rail {
        background: None,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(999.0),
        },
        scroller: scrollable::Scroller {
            background: Background::Color(Color::from_rgba(1.0, 1.0, 1.0, scroller_alpha)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: Radius::from(999.0),
            },
        },
    };
    base
}

pub fn menu_gap_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))),
        ..Default::default()
    }
}

pub fn settings_group_style_kmp(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(current_surface())),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.05),
            width: 1.0,
            radius: Radius::from(18.0),
        },
        ..Default::default()
    }
}

pub fn home_section_card_style(_theme: &iced::Theme) -> container::Style {
    let packed = CUSTOM_APP_BG_ARGB.load(Ordering::Acquire);
    if packed == 0 {
        container::Style {
            background: Some(Background::Color(Color::from_rgb(0.075, 0.081, 0.096))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.075),
                width: 1.0,
                radius: Radius::from(20.0),
            },
            shadow: Shadow::default(),
            ..Default::default()
        }
    } else {
        let base = color_from_argb(packed);
        container::Style {
            background: Some(Background::Color(Color::from_rgba(
                (0.05 + base.r * 0.22).clamp(0.0, 1.0),
                (0.05 + base.g * 0.22).clamp(0.0, 1.0),
                (0.06 + base.b * 0.22).clamp(0.0, 1.0),
                0.72,
            ))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                width: 1.0,
                radius: Radius::from(20.0),
            },
            shadow: Shadow::default(),
            ..Default::default()
        }
    }
}

pub fn card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(current_surface())),
        border: Border {
            color: SUBTLE_BORDER,
            width: 1.0,
            radius: Radius::from(14.0),
        },
        ..Default::default()
    }
}

pub fn settings_group_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(current_surface())),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.07),
            width: 1.0,
            radius: Radius::from(18.0),
        },
        ..Default::default()
    }
}

pub fn elevated_card_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(current_elevated())),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.09),
            width: 1.0,
            radius: Radius::from(16.0),
        },
        ..Default::default()
    }
}

pub fn mini_player_style(pill: bool) -> container::Style {
    container::Style {
        background: Some(Background::Color(MINI_PLAYER_BG)),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
            width: 1.0,
            radius: Radius::from(if pill { 999.0 } else { 16.0 }),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.55),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 22.0,
        },
        ..Default::default()
    }
}

pub fn glass_dialog_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(GLASS_DIALOG_BOTTOM)),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            width: 1.0,
            radius: Radius::from(30.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.72),
            offset: Vector::new(0.0, 16.0),
            blur_radius: 40.0,
        },
        ..Default::default()
    }
}

pub fn modal_scrim_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.62))),
        ..Default::default()
    }
}

pub fn queue_drawer_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(
            0.094, 0.102, 0.133, 0.94,
        ))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
            width: 1.0,
            radius: Radius::from(24.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.65),
            offset: Vector::new(0.0, 12.0),
            blur_radius: 32.0,
        },
        ..Default::default()
    }
}

pub fn divider_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.09))),
        ..Default::default()
    }
}

pub fn hub_tile_style(bg: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: Radius::from(14.0),
        },
        ..Default::default()
    }
}

pub fn artwork_box_style(radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(current_elevated())),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
            width: 1.0,
            radius: Radius::from(radius),
        },
        ..Default::default()
    }
}

pub fn status_pill_style(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(
            color.r, color.g, color.b, 0.16,
        ))),
        border: Border {
            color: Color::from_rgba(color.r, color.g, color.b, 0.42),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Button Styles
// ---------------------------------------------------------------------------

pub fn circle_glass_btn(active: bool, status: button::Status) -> button::Style {
    glass_circle_btn(active, None, status)
}

pub fn rail_btn_style(active: bool, status: button::Status) -> button::Style {
    let bg = match (active, status) {
        (true, _) => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
        (false, button::Status::Hovered) => Color::from_rgba(1.0, 1.0, 1.0, 0.08),
        (false, button::Status::Pressed) => Color::from_rgba(1.0, 1.0, 1.0, 0.16),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(14.0),
        },
        ..Default::default()
    }
}

pub fn chip_btn_style(active: bool, status: button::Status) -> button::Style {
    let bg = match (active, status) {
        (true, button::Status::Hovered) => Color::from_rgb(0.92, 0.92, 0.94),
        (true, _) => Color::WHITE,
        (false, button::Status::Hovered) => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
        (false, button::Status::Pressed) => Color::from_rgba(1.0, 1.0, 1.0, 0.22),
        (false, _) => HEADER_GLASS,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: if active { Color::BLACK } else { TEXT_PRIMARY },
        border: Border {
            color: if active {
                Color::WHITE
            } else {
                HEADER_GLASS_BORDER
            },
            width: 0.9,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

pub fn icon_btn_style(status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.10),
        button::Status::Pressed => Color::from_rgba(1.0, 1.0, 1.0, 0.18),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

pub fn link_btn_style(status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.07),
        button::Status::Pressed => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(6.0),
        },
        ..Default::default()
    }
}

pub fn white_pill_btn_style(status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgb(0.92, 0.92, 0.94),
        button::Status::Pressed => Color::from_rgb(0.84, 0.84, 0.88),
        _ => Color::WHITE,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::BLACK,
        border: Border {
            color: Color::WHITE,
            width: 0.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

pub fn accent_btn_style(status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgb(1.0, 0.25, 0.40),
        button::Status::Pressed => Color::from_rgb(0.88, 0.14, 0.28),
        _ => ACCENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

pub fn row_btn_style(selected: bool, status: button::Status) -> button::Style {
    let bg = match (selected, status) {
        (true, _) => Color::from_rgba(1.0, 1.0, 1.0, 0.11),
        (false, button::Status::Hovered) => Color::from_rgba(1.0, 1.0, 1.0, 0.06),
        (false, button::Status::Pressed) => Color::from_rgba(1.0, 1.0, 1.0, 0.12),
        (false, _) => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(10.0),
        },
        ..Default::default()
    }
}

pub fn shelf_card_btn_style(status: button::Status) -> button::Style {
    let bg = match status {
        button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.06),
        button::Status::Pressed => Color::from_rgba(1.0, 1.0, 1.0, 0.10),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(12.0),
        },
        ..Default::default()
    }
}

pub fn hub_tile_btn_style(bg: Color, status: button::Status) -> button::Style {
    let mult = match status {
        button::Status::Hovered => 1.08,
        button::Status::Pressed => 0.92,
        _ => 1.0,
    };
    let adjusted = Color::from_rgb(
        (bg.r * mult).min(1.0),
        (bg.g * mult).min(1.0),
        (bg.b * mult).min(1.0),
    );
    button::Style {
        background: Some(Background::Color(adjusted)),
        text_color: Color::WHITE,
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: Radius::from(14.0),
        },
        ..Default::default()
    }
}

pub fn toggle_btn_style(on: bool, status: button::Status) -> button::Style {
    let bg = match (on, status) {
        (true, button::Status::Hovered) => Color::from_rgb(0.24, 0.84, 0.39),
        (true, _) => SUCCESS_GREEN,
        (false, button::Status::Hovered) => Color::from_rgba(1.0, 1.0, 1.0, 0.22),
        (false, _) => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

pub fn fab_btn_style(primary: bool, status: button::Status) -> button::Style {
    let bg = if primary {
        match status {
            button::Status::Hovered => Color::from_rgb(0.92, 0.92, 0.95),
            button::Status::Pressed => Color::from_rgb(0.84, 0.84, 0.88),
            _ => Color::WHITE,
        }
    } else {
        match status {
            button::Status::Hovered => Color::from_rgb(0.20, 0.22, 0.27),
            button::Status::Pressed => Color::from_rgb(0.26, 0.28, 0.34),
            _ => Color::from_rgb(0.145, 0.157, 0.196),
        }
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: if primary { Color::BLACK } else { Color::WHITE },
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, if primary { 0.9 } else { 0.16 }),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 16.0,
        },
        ..Default::default()
    }
}

pub fn header_pill_input_style(
    _theme: &iced::Theme,
    _status: text_input::Status,
) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::default(),
        },
        icon: TEXT_SECONDARY,
        placeholder: TEXT_TERTIARY,
        value: TEXT_PRIMARY,
        selection: Color::from_rgba(1.0, 0.176, 0.333, 0.35),
    }
}

pub fn glass_input_style(_theme: &iced::Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => Color::from_rgba(1.0, 1.0, 1.0, 0.40),
        _ => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
    };
    text_input::Style {
        background: Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: Radius::from(14.0),
        },
        icon: TEXT_SECONDARY,
        placeholder: TEXT_TERTIARY,
        value: TEXT_PRIMARY,
        selection: Color::from_rgba(1.0, 0.176, 0.333, 0.35),
    }
}

pub fn seek_slider_style(_theme: &iced::Theme, _status: slider::Status) -> slider::Style {
    slider::Style {
        rail: slider::Rail {
            backgrounds: (
                Background::Color(Color::WHITE),
                Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.22)),
            ),
            width: 3.5,
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 6.0 },
            background: Background::Color(Color::WHITE),
            border_width: 0.0,
            border_color: Color::WHITE,
        },
    }
}

pub fn mini_progress_style(_theme: &iced::Theme) -> progress_bar::Style {
    mini_progress_tinted_style(Color::WHITE)(_theme)
}

pub fn mini_progress_tinted_style(accent: Color) -> impl Fn(&iced::Theme) -> progress_bar::Style {
    move |_theme| progress_bar::Style {
        background: Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14)),
        bar: Background::Color(accent),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
    }
}

pub fn mini_player_tinted_style(pill: bool, tint: Option<Color>) -> container::Style {
    let base = match tint {
        Some(t) => mix_colors(MINI_PLAYER_BG, Color::from_rgba(t.r, t.g, t.b, 0.90), 0.24),
        None => MINI_PLAYER_BG,
    };
    container::Style {
        background: Some(Background::Color(base)),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.18),
            width: 1.0,
            radius: Radius::from(if pill { 999.0 } else { 18.0 }),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.55),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 22.0,
        },
        ..Default::default()
    }
}

pub fn queue_drawer_tinted_style(tint: Option<Color>) -> container::Style {
    let packed = CUSTOM_APP_BG_ARGB.load(Ordering::Acquire);
    let dark = if packed == 0 {
        Color::from_rgba(0.04, 0.04, 0.05, 0.88)
    } else {
        let base = mix_colors(color_from_argb(packed), current_surface(), 0.35);
        Color::from_rgba(base.r, base.g, base.b, 0.90)
    };
    let bg = match tint {
        Some(t) => mix_colors(dark, Color::from_rgba(t.r, t.g, t.b, 0.90), 0.18),
        None => dark,
    };
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
            width: 0.9,
            radius: Radius::from(24.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.65),
            offset: Vector::new(0.0, 12.0),
            blur_radius: 32.0,
        },
        ..Default::default()
    }
}

/// Downsamples RGBA8 artwork and applies a 3-pass separable box blur approximating a `84dp` KMP
/// Queue background Gaussian blur (`Main.kt:10905-10914`).
pub fn blur_rgba_box3(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    radius: usize,
) -> Vec<u8> {
    let dw = dst_w.max(1) as usize;
    let dh = dst_h.max(1) as usize;
    let sw = src_w.max(1) as usize;
    let sh = src_h.max(1) as usize;
    if src.len() < sw * sh * 4 {
        return vec![0; dw * dh * 4];
    }

    let mut cur = vec![0.0_f32; dw * dh * 4];
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh - 1);
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw - 1);
            let si = (sy * sw + sx) * 4;
            let di = (y * dw + x) * 4;
            cur[di] = f32::from(src[si]);
            cur[di + 1] = f32::from(src[si + 1]);
            cur[di + 2] = f32::from(src[si + 2]);
            cur[di + 3] = f32::from(src[si + 3]);
        }
    }

    let r = radius.max(1) as isize;
    let inv_k = 1.0 / (2 * r + 1) as f32;
    let mut tmp = vec![0.0_f32; dw * dh * 4];

    for _ in 0..3 {
        // Horizontal
        for y in 0..dh {
            for x in 0..dw {
                let mut acc = [0.0_f32; 4];
                for d in -r..=r {
                    let xx = (x as isize + d).clamp(0, dw as isize - 1) as usize;
                    let idx = (y * dw + xx) * 4;
                    acc[0] += cur[idx];
                    acc[1] += cur[idx + 1];
                    acc[2] += cur[idx + 2];
                    acc[3] += cur[idx + 3];
                }
                let out = (y * dw + x) * 4;
                tmp[out] = acc[0] * inv_k;
                tmp[out + 1] = acc[1] * inv_k;
                tmp[out + 2] = acc[2] * inv_k;
                tmp[out + 3] = acc[3] * inv_k;
            }
        }
        // Vertical
        for y in 0..dh {
            for x in 0..dw {
                let mut acc = [0.0_f32; 4];
                for d in -r..=r {
                    let yy = (y as isize + d).clamp(0, dh as isize - 1) as usize;
                    let idx = (yy * dw + x) * 4;
                    acc[0] += tmp[idx];
                    acc[1] += tmp[idx + 1];
                    acc[2] += tmp[idx + 2];
                    acc[3] += tmp[idx + 3];
                }
                let out = (y * dw + x) * 4;
                cur[out] = acc[0] * inv_k;
                cur[out + 1] = acc[1] * inv_k;
                cur[out + 2] = acc[2] * inv_k;
                cur[out + 3] = acc[3] * inv_k;
            }
        }
    }

    cur.into_iter()
        .map(|v| v.round().clamp(0.0, 255.0) as u8)
        .collect()
}

/// KMP Queue side drawer outer dark backing (`Main.kt:10895-10902`): `Color.Black.copy(0.90)`
/// with crisp `1dp` `White 0.14` border and `24dp` corner radius.
pub fn queue_drawer_glass_style(_theme: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.90))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: Radius::from(24.0),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

/// KMP Queue side drawer (`Main.kt:10895-10914`): `Color.Black.copy(0.90)` layered over blurred track palette.
pub fn queue_drawer_ambient_style(palette: &[f32; 64], flat: bool) -> container::Style {
    queue_drawer_ambient_style_blended(palette, if flat { 1.0 } else { 0.0 })
}

/// Smoothly blended variant of `queue_drawer_ambient_style` (`flat_t` in `0.0..=1.0`).
pub fn queue_drawer_ambient_style_blended(palette: &[f32; 64], flat_t: f32) -> container::Style {
    let t = flat_t.clamp(0.0, 1.0);
    let flat_bg = Color::from_rgba(0.05, 0.05, 0.06, 0.92);
    let dark = Color::from_rgba(0.025, 0.025, 0.035, 0.85);
    let background = if t >= 0.999 {
        Background::Color(flat_bg)
    } else {
        let stop_color = |idx: usize| {
            let base = idx * 4;
            let tint = Color::from_rgba(
                palette[base].clamp(0.0, 1.0),
                palette[base + 1].clamp(0.0, 1.0),
                palette[base + 2].clamp(0.0, 1.0),
                0.86,
            );
            let accent_stop = mix_colors(dark, tint, 0.36);
            mix_colors(accent_stop, flat_bg, t)
        };
        Background::Gradient(
            gradient::Linear::new(Radians(2.45))
                .add_stop(0.0, stop_color(0))
                .add_stop(0.50, stop_color(1))
                .add_stop(1.0, stop_color(2))
                .into(),
        )
    };
    container::Style {
        background: Some(background),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            width: 1.0,
            radius: Radius::from(24.0),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

/// KMP `PageScrollbar` (`PageScrollbar.kt:103-189`) direction: floating `5dp` overlay thumb with `1dp` edge margin so full-bleed hero artwork reaches the right edge.
pub fn page_scrollbar_direction() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(5)
            .scroller_width(5)
            .margin(1),
    )
}

/// KMP `PageScrollbar` (`PageScrollbar.kt:103-189`): trackless transparent rail + white full-pill thumb (`0.20 / 0.42 / 0.55`).
pub fn page_scrollbar_style(theme: &iced::Theme, status: scrollable::Status) -> scrollable::Style {
    let mut base = scrollable::default(theme, status);
    let scroller_alpha = match status {
        scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        } => 0.55,
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } => 0.42,
        _ => 0.20,
    };
    let transparent_rail = scrollable::Rail {
        background: None,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(999.0),
        },
        scroller: scrollable::Scroller {
            background: Background::Color(Color::TRANSPARENT),
            border: Border::default(),
        },
    };
    base.vertical_rail = scrollable::Rail {
        background: None,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(999.0),
        },
        scroller: scrollable::Scroller {
            background: Background::Color(Color::from_rgba(1.0, 1.0, 1.0, scroller_alpha)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: Radius::from(999.0),
            },
        },
    };
    base.horizontal_rail = transparent_rail;
    base
}

/// KMP `PageScrollbar` (`PageScrollbar.kt:103-189`): thumb-only capsule, zero track bar.
pub fn queue_scrollbar_style(theme: &iced::Theme, status: scrollable::Status) -> scrollable::Style {
    page_scrollbar_style(theme, status)
}

/// KMP `GlassButton` (`Main.kt:13797-13864`): translucent frosted glass pill with specular top rim.
pub fn glass_pill_btn(
    prominent: bool,
    tint: Option<Color>,
    status: button::Status,
) -> button::Style {
    let base_bg = match tint {
        Some(t) => Color::from_rgba(t.r, t.g, t.b, if prominent { 0.36 } else { 0.24 }),
        None if prominent => Color::from_rgba(1.0, 1.0, 1.0, 0.20),
        None => HEADER_GLASS,
    };
    let bg = match status {
        button::Status::Hovered => Color::from_rgba(
            (base_bg.r * 1.15).min(1.0),
            (base_bg.g * 1.15).min(1.0),
            (base_bg.b * 1.15).min(1.0),
            (base_bg.a + 0.08).min(0.95),
        ),
        button::Status::Pressed => Color::from_rgba(
            base_bg.r,
            base_bg.g,
            base_bg.b,
            (base_bg.a + 0.14).min(0.98),
        ),
        _ => base_bg,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, if prominent { 0.26 } else { 0.16 }),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

/// KMP `GlassCircleButton`: round frosted glass icon backing (`White 0.12`, border `White 0.14`).
pub fn glass_circle_btn(
    active: bool,
    tint: Option<Color>,
    status: button::Status,
) -> button::Style {
    let base_bg = match (active, tint) {
        (true, Some(t)) => Color::from_rgba(t.r, t.g, t.b, 0.28),
        (true, None) => Color::from_rgba(1.0, 1.0, 1.0, 0.22),
        (false, _) => Color::from_rgba(1.0, 1.0, 1.0, 0.12),
    };
    let bg = match status {
        button::Status::Hovered => {
            Color::from_rgba(base_bg.r, base_bg.g, base_bg.b, (base_bg.a + 0.08).min(0.9))
        }
        button::Status::Pressed => Color::from_rgba(
            base_bg.r,
            base_bg.g,
            base_bg.b,
            (base_bg.a + 0.16).min(0.95),
        ),
        _ => base_bg,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, if active { 0.28 } else { 0.14 }),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

/// Transparent inner button style for widgets wrapped inside `shaders::liquid_glass`
/// so only the deformed glass shader draws the rim and hover/press lighting.
pub fn liquid_glass_btn_style(_border_alpha: f32, _status: button::Status) -> button::Style {
    button::Style {
        background: None,
        text_color: Color::WHITE,
        border: Border::default(),
        ..Default::default()
    }
}

/// Inner style for Mood / Search / Library chips (`Main.kt:7192-7206`).
/// Uses a lightweight translucent Liquid Glass gradient + crisp specular rim on Iced's quad pipeline.
pub fn liquid_glass_chip_style(
    selected: bool,
    radius: f32,
    status: button::Status,
) -> button::Style {
    if !selected {
        let (top_a, mid_a, bot_a, border_a) = match status {
            button::Status::Pressed => (0.28, 0.56, 0.44, 0.46),
            button::Status::Hovered => (0.22, 0.48, 0.38, 0.38),
            _ => (0.15, 0.38, 0.28, 0.26),
        };
        return button::Style {
            background: Some(Background::Gradient(
                gradient::Linear::new(Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::from_rgba(1.0, 1.0, 1.0, top_a))
                    .add_stop(0.35, Color::from_rgba(0.08, 0.09, 0.12, mid_a))
                    .add_stop(1.0, Color::from_rgba(0.14, 0.16, 0.20, bot_a))
                    .into(),
            )),
            text_color: TEXT_PRIMARY,
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, border_a),
                width: 1.0,
                radius: Radius::from(radius),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.20),
                offset: Vector::new(0.0, 2.0),
                blur_radius: 8.0,
            },
            ..Default::default()
        };
    }
    let bg = match status {
        button::Status::Hovered => Color::from_rgb(0.92, 0.92, 0.94),
        _ => Color::WHITE,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::BLACK,
        border: Border {
            color: Color::WHITE,
            width: 1.0,
            radius: Radius::from(radius),
        },
        ..Default::default()
    }
}

/// KMP `GlassCircleButton` (`PortraitPlayer.kt:122-136`): `White 0.16` fill, zero border.
pub fn kmp_action_circle_btn(status: button::Status) -> button::Style {
    let alpha = match status {
        button::Status::Hovered => 0.24,
        button::Status::Pressed => 0.30,
        _ => 0.16,
    };
    button::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, alpha))),
        text_color: Color::WHITE,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

/// KMP `LandscapePageCorners` circle buttons: crisp translucent pill (`White 0.09`, border `White 0.16`).
pub fn kmp_corner_circle_btn(
    active: bool,
    accent: Option<Color>,
    status: button::Status,
) -> button::Style {
    let base_bg = match (active, accent) {
        (true, Some(t)) => Color::from_rgba(t.r, t.g, t.b, 0.22),
        (true, None) => Color::from_rgba(1.0, 1.0, 1.0, 0.18),
        (false, _) => Color::from_rgba(1.0, 1.0, 1.0, 0.09),
    };
    let bg = match status {
        button::Status::Hovered => {
            Color::from_rgba(base_bg.r, base_bg.g, base_bg.b, (base_bg.a + 0.07).min(0.9))
        }
        button::Status::Pressed => Color::from_rgba(
            base_bg.r,
            base_bg.g,
            base_bg.b,
            (base_bg.a + 0.13).min(0.95),
        ),
        _ => base_bg,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, if active { 0.28 } else { 0.16 }),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

/// KMP `DialogPill` (`GlassUi.kt:213-236`): bottom dialog action pills (`prominent` = white pill with `#111114` text).
pub fn dialog_pill_btn(prominent: bool, status: button::Status) -> button::Style {
    let base_bg = if prominent {
        Color::from_rgba(1.0, 1.0, 1.0, 0.94)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    };
    let bg = match (prominent, status) {
        (true, button::Status::Hovered) => Color::WHITE,
        (true, button::Status::Pressed) => Color::from_rgba(0.86, 0.86, 0.89, 1.0),
        (false, button::Status::Hovered) => Color::from_rgba(1.0, 1.0, 1.0, 0.18),
        (false, button::Status::Pressed) => Color::from_rgba(1.0, 1.0, 1.0, 0.25),
        _ => base_bg,
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: if prominent {
            Color::from_rgb(0.067, 0.067, 0.078)
        } else {
            Color::WHITE
        },
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, if prominent { 0.0 } else { 0.12 }),
            width: if prominent { 0.0 } else { 0.8 },
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

/// KMP `PortraitSlider` ("modern"): thin rounded track (`7dp` -> `11dp` on hover/drag) with zero circular knob (`PortraitPlayer.kt:211-265`).
pub fn modern_slider_style(
    active: Color,
) -> impl Fn(&iced::Theme, slider::Status) -> slider::Style {
    move |_theme, status| {
        let thickness = match status {
            slider::Status::Hovered | slider::Status::Dragged => 11.0,
            _ => 7.0,
        };
        slider::Style {
            rail: slider::Rail {
                backgrounds: (
                    Background::Color(active),
                    Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.22)),
                ),
                width: thickness,
                border: Border {
                    radius: Radius::from(999.0),
                    ..Default::default()
                },
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Circle { radius: 0.0 },
                background: Background::Color(Color::TRANSPARENT),
                border_width: 0.0,
                border_color: Color::TRANSPARENT,
            },
        }
    }
}

/// KMP Classic slider: thin rail (`2.5px`) + crisp `13px` (`radius = 6.5`) white circular thumb (`PortraitPlayer.kt:338-344`).
pub fn classic_slider_style(
    active: Color,
) -> impl Fn(&iced::Theme, slider::Status) -> slider::Style {
    move |_theme, _status| slider::Style {
        rail: slider::Rail {
            backgrounds: (
                Background::Color(active),
                Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.25)),
            ),
            width: 2.5,
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 6.5 },
            background: Background::Color(Color::WHITE),
            border_width: 0.0,
            border_color: Color::WHITE,
        },
    }
}

pub fn selectable_option_card_style(
    selected: bool,
    accent: Color,
    status: button::Status,
) -> button::Style {
    let bg = if selected {
        Color::from_rgba(accent.r, accent.g, accent.b, 0.16)
    } else {
        match status {
            button::Status::Hovered => Color::from_rgba(1.0, 1.0, 1.0, 0.09),
            button::Status::Pressed => Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            _ => Color::from_rgba(1.0, 1.0, 1.0, 0.04),
        }
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: Color::WHITE,
        border: Border {
            color: if selected {
                accent
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.10)
            },
            width: if selected { 1.5 } else { 1.0 },
            radius: Radius::from(14.0),
        },
        ..Default::default()
    }
}

/// KMP iOS/Settings Switch (`SettingsPages.kt:199-214`): 44x24 capsule track + 18px circular thumb.
pub fn kmp_switch<'a, Message: 'a + Clone>(
    checked: bool,
    accent: Color,
    on_toggle: Message,
) -> Element<'a, Message> {
    let track_color = if checked {
        accent
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    };
    let thumb_color = if checked {
        if is_light_color(accent) {
            Color::from_rgb(0.149, 0.157, 0.180) // #26282E
        } else {
            Color::WHITE
        }
    } else {
        Color::from_rgb(0.812, 0.816, 0.831) // #CFD0D4
    };
    let thumb = container(Space::new().width(18).height(18)).style(move |_| container::Style {
        background: Some(Background::Color(thumb_color)),
        border: Border {
            radius: Radius::from(999.0),
            ..Default::default()
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.30),
            offset: Vector::new(0.0, 1.0),
            blur_radius: 3.0,
        },
        ..Default::default()
    });
    let track_inner = if checked {
        row![Space::new().width(Length::Fill).height(1), thumb]
    } else {
        row![thumb, Space::new().width(Length::Fill).height(1)]
    }
    .align_y(Alignment::Center);

    button(
        container(track_inner)
            .width(Length::Fixed(44.0))
            .height(Length::Fixed(24.0))
            .padding(3)
            .align_y(Alignment::Center)
            .style(move |_| container::Style {
                background: Some(Background::Color(track_color)),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.12),
                    width: 1.0,
                    radius: Radius::from(999.0),
                },
                ..Default::default()
            }),
    )
    .padding(0)
    .style(|_, _| button::Style {
        background: None,
        ..Default::default()
    })
    .on_press(on_toggle)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrasting_accent_lifts_dark_colors_to_readable_brightness() {
        let dark_red = Color::from_rgb(0.35, 0.04, 0.08);
        let lifted = contrasting_accent(dark_red);
        assert!(lifted.r > dark_red.r);
        assert!(lifted.r >= 0.70);
    }

    #[test]
    fn hsv_hex_and_surface_palette_roundtrip_cleanly() {
        let color = hsv_to_color(210.0, 0.65, 0.80);
        let (h, s, v) = color_to_hsv(color);
        assert!((h - 210.0).abs() < 1.0);
        assert!((s - 0.65).abs() < 0.02);
        assert!((v - 0.80).abs() < 0.02);

        let hex = color_to_hex(color);
        let parsed = parse_hex_color(&hex).unwrap();
        assert!((parsed.r - color.r).abs() < 0.01);
        assert!((parsed.g - color.g).abs() < 0.01);
        assert!((parsed.b - color.b).abs() < 0.01);

        let (def_bg, def_rail, def_surf, def_alt) = derive_surface_palette(None);
        assert_eq!(def_bg, APP_BG);
        assert_eq!(def_rail, RAIL_BG);
        assert_eq!(def_surf, SURFACE);
        assert_eq!(def_alt, SURFACE_ALT);

        let midnight = parse_hex_color("#0B132B").unwrap();
        let (bg, rail, surf, alt) = derive_surface_palette(Some(midnight));
        assert_eq!(bg, midnight);
        assert!(rail.b < bg.b);
        assert!(surf.r > alt.r && alt.r > bg.r);
    }

    #[test]
    fn home_section_card_style_adapts_to_pitch_black_and_custom_bg() {
        set_custom_app_bg(None);
        let pitch = home_section_card_style(&iced::Theme::Dark);
        assert!(pitch.background.is_some());
        assert_eq!(pitch.border.radius, Radius::from(20.0));

        let sage = parse_hex_color("#46594B").unwrap();
        set_custom_app_bg(Some(sage));
        let custom = home_section_card_style(&iced::Theme::Dark);
        match custom.background {
            Some(Background::Color(c)) => {
                assert!(c.a > 0.65 && c.a < 0.80);
                assert!(c.g > c.r);
            }
            other => panic!("expected Color card backdrop for custom bg, got {other:?}"),
        }
        set_custom_app_bg(None);
    }

    #[test]
    fn liquid_glass_chip_style_renders_glass_surface_when_unselected() {
        let idle = liquid_glass_chip_style(false, 22.0, button::Status::Active);
        assert!(matches!(idle.background, Some(Background::Gradient(_))));
        assert!(idle.border.width >= 1.0);
        assert!(idle.border.color.a > 0.20);
        assert_eq!(idle.border.radius, Radius::from(22.0));

        let hovered = liquid_glass_chip_style(false, 22.0, button::Status::Hovered);
        assert!(hovered.border.color.a > idle.border.color.a);

        let selected = liquid_glass_chip_style(true, 22.0, button::Status::Active);
        assert_eq!(selected.background, Some(Background::Color(Color::WHITE)));
        assert_eq!(selected.text_color, Color::BLACK);
    }

    #[test]
    fn page_scrollbar_direction_uses_tight_right_margin() {
        match page_scrollbar_direction() {
            scrollable::Direction::Vertical(bar) => {
                assert_eq!(
                    bar,
                    scrollable::Scrollbar::new()
                        .width(5)
                        .scroller_width(5)
                        .margin(1)
                );
            }
            _ => panic!("expected vertical direction"),
        }
    }
}
