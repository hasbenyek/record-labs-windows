//! Record Labs Recap Dashboard, 8-Slide Interactive Story Overlay,
//! Profile/Home Entry Banners, and Pure-Rust Share Card PNG Renderer.

use std::collections::HashMap;
use std::ops::{Add as _, Sub as _};
use std::sync::{Mutex, OnceLock};

use iced::border::Radius;
use iced::font::Weight;
use iced::gradient;
use iced::mouse;
use iced::widget::canvas::{
    self, Action, Canvas, Event, Frame, Geometry, Path, Stroke, Text, gradient as canvas_gradient,
};
use iced::widget::{
    Column, Row, Space, button, column, container, opaque, row, scrollable, shader, stack, text,
};
use iced::{
    Alignment, Background, Border, Color, Element, Font, Length, Point, Radians, Rectangle, Size,
};
use image::ImageEncoder as _;
use image::codecs::png::PngEncoder;
use rl_core::color::mix_ambient_palettes;
use rl_store::recap::{
    RecapPeriod, RecapSourceFilter, RecapSummary, month_short_name, weekday_full_name,
    weekday_short_name,
};

use super::chrome::{artwork_box, artwork_box_alpha, clickable_artist_text, translate_xy};
use super::lyrics_canvas::{
    StoryCardFont, estimate_char_width, inter_baseline_ratio, measure_story_font_char,
    rasterize_glyph_alpha_bitmap, rasterize_story_font_glyph, story_font_baseline_ratio,
};
use super::state::{Message, RecordLabsApp};
use crate::icons::{
    BRAND_STORY_BADGE_PNG_BYTES, BRAND_WORDMARK_LIGHT_PNG_BYTES, FONT_BOLD, FONT_MEDIUM,
    FONT_REGULAR, FONT_SEMIBOLD, Icon, STORY_BODY_BOLD, STORY_BODY_REGULAR, STORY_MONO,
    STORY_MONO_BOLD, STORY_SERIF_ITALIC, STORY_SERIF_SEMIBOLD, brand_badge_icon, icon_svg, inter,
    story_brand_badge_icon, story_brand_lockup,
};
use crate::shaders::{
    AmbientBackground, CosmicStoryBackdrop, CosmicStorySlideParams, LiquidGlassMode, liquid_glass,
};
use crate::theme::{self, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_TERTIARY};

const DISPLAY_BOLD: Font = inter(Weight::Bold);
pub(crate) const CARD_THEME_NAMES: [&str; 4] = [
    "Cosmic Prism",
    "Prismatic Vortex",
    "Solar Eclipse",
    "Emerald Nebula",
];

pub const RECAP_STORY_SLIDE_COUNT: usize = 13;
pub const RECAP_STORY_SLIDE_SECS: f32 = 8.5;

pub const STORY_SLIDE_NAMES: [&str; RECAP_STORY_SLIDE_COUNT] = [
    "Your Music Recap",
    "Listening Time",
    "Top Songs",
    "Top Artists",
    "Top Albums",
    "Genre Breakdown",
    "Listening Activity",
    "Your Music MBTI",
    "Mood Breakdown",
    "Listening Trends",
    "Your Vibe",
    "Listening Facts",
    "Outro",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecapExportTarget {
    CompleteSummary,
    StorySlide(usize),
}

impl RecapExportTarget {
    pub fn slug(self) -> String {
        match self {
            Self::CompleteSummary => "summary".to_string(),
            Self::StorySlide(idx) => {
                let page = idx.min(RECAP_STORY_SLIDE_COUNT - 1) + 1;
                format!("page-{page:02}")
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CompleteSummary => "Complete Recap Poster",
            Self::StorySlide(idx) => STORY_SLIDE_NAMES[idx.min(RECAP_STORY_SLIDE_COUNT - 1)],
        }
    }
}

pub(crate) struct RecapCardImage {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
pub(crate) struct RecapExportAssets {
    pub song_covers: Vec<Option<RecapCardImage>>,
    pub artist_photos: Vec<Option<RecapCardImage>>,
    pub album_covers: Vec<Option<RecapCardImage>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecapCardFormat {
    Story9x16,
    Square1x1,
}

impl RecapCardFormat {
    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Story9x16 => (1080, 1920),
            Self::Square1x1 => (1080, 1080),
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Self::Story9x16 => "story",
            Self::Square1x1 => "square",
        }
    }
}

struct RecapCardPalette {
    bg_top: [f32; 3],
    bg_bot: [f32; 3],
    blob_a: [f32; 3],
    #[allow(dead_code)]
    blob_b: [f32; 3],
    accent: [f32; 3],
}

const CARD_THEMES: [RecapCardPalette; 4] = [
    RecapCardPalette {
        bg_top: [0.043, 0.051, 0.071],
        bg_bot: [0.086, 0.133, 0.243],
        blob_a: [0.984, 0.443, 0.522],
        blob_b: [0.220, 0.741, 0.973],
        accent: [0.984, 0.443, 0.522], // #FB7185 Cosmic Prism
    },
    RecapCardPalette {
        bg_top: [0.043, 0.051, 0.071],
        bg_bot: [0.086, 0.098, 0.165],
        blob_a: [0.769, 0.710, 0.992],
        blob_b: [0.992, 0.729, 0.455],
        accent: [0.576, 0.773, 0.992], // #93C5FD Prismatic Vortex
    },
    RecapCardPalette {
        bg_top: [0.043, 0.051, 0.071],
        bg_bot: [0.118, 0.227, 0.373],
        blob_a: [0.984, 0.573, 0.235],
        blob_b: [0.376, 0.647, 0.980],
        accent: [0.984, 0.573, 0.235], // #FB923C Solar Eclipse
    },
    RecapCardPalette {
        bg_top: [0.043, 0.051, 0.071],
        bg_bot: [0.063, 0.157, 0.173],
        blob_a: [0.271, 0.875, 0.643],
        blob_b: [0.490, 0.827, 0.988],
        accent: [0.271, 0.875, 0.643], // #45DFA4 Emerald Nebula
    },
];

pub fn recap_theme_preview_color(idx: usize) -> Color {
    let t = &CARD_THEMES[idx % CARD_THEMES.len()];
    Color::from_rgb(t.accent[0], t.accent[1], t.accent[2])
}

pub(crate) fn card_theme_dot(idx: usize) -> Color {
    recap_theme_preview_color(idx)
}

#[inline]
fn ca_color(c: Color, alpha: f32) -> Color {
    Color::from_rgba(c.r, c.g, c.b, (c.a * alpha).clamp(0.0, 1.0))
}

fn story_editorial_icon_tile<'a>(
    icon: Icon,
    icon_sz: f32,
    tile_sz: f32,
    tint: Color,
    alpha: f32,
) -> Element<'a, Message> {
    let a = alpha.clamp(0.0, 1.0);
    container(icon_svg(icon, icon_sz, ca_color(tint, a)))
        .width(Length::Fixed(tile_sz))
        .height(Length::Fixed(tile_sz))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                1.0,
                1.0,
                1.0,
                0.045 * a,
            ))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.12 * a),
                width: 1.0,
                radius: Radius::from(10.0),
            },
            ..Default::default()
        })
        .into()
}

fn story_smoked_glass_style(radius: f32, alpha: f32) -> container::Style {
    let a = alpha.clamp(0.0, 1.0);
    container::Style {
        background: Some(Background::Color(Color::from_rgba(
            0.078,
            0.090,
            0.125,
            0.72 * a, // #141720 exact Stitch smoked-glass
        ))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.13 * a),
            width: 1.0,
            radius: Radius::from(radius),
        },
        ..Default::default()
    }
}

fn story_pill_btn_style(status: button::Status, alpha: f32) -> button::Style {
    let a = alpha.clamp(0.0, 1.0);
    let hover = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let bg_a = if hover { 0.88 } else { 0.72 };
    let bd_a = if hover { 0.28 } else { 0.14 };
    button::Style {
        background: Some(Background::Color(Color::from_rgba(
            0.078,
            0.090,
            0.125,
            bg_a * a,
        ))),
        text_color: Color::from_rgba(1.0, 1.0, 1.0, a),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, bd_a * a),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        ..Default::default()
    }
}

fn story_glass_panel_alpha<'a>(
    content: impl Into<Element<'a, Message>>,
    radius: f32,
    pad: [u16; 2],
    alpha: f32,
) -> Element<'a, Message> {
    container(content)
        .padding(pad)
        .width(Length::Fill)
        .style(move |_| story_smoked_glass_style(radius, alpha))
        .into()
}

fn story_hairline_divider<'a>(alpha: f32) -> Element<'a, Message> {
    let a = alpha.clamp(0.0, 1.0);
    container(Space::new().width(Length::Fill).height(1.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08 * a))),
            ..Default::default()
        })
        .into()
}

pub fn format_minutes_human(ms: i64) -> String {
    let mins = (ms.max(0) + 30_000) / 60_000;
    if mins >= 60 {
        let hrs = mins / 60;
        let rem = mins % 60;
        if rem == 0 {
            format!("{hrs} hr")
        } else {
            format!("{hrs} hr {rem} min")
        }
    } else {
        format!("{mins} min")
    }
}

pub fn format_minutes_only(ms: i64) -> String {
    let mins = ms.max(0) / 60_000;
    if mins >= 1_000 {
        let k = mins / 1_000;
        let r = mins % 1_000;
        format!("{k},{r:03} min")
    } else {
        format!("{mins} min")
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

#[inline]
fn ease_out_quint(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(5)
}

#[inline]
fn lerpf(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
fn stagger_reveal(elapsed: f32, delay: f32, dur: f32) -> f32 {
    ease_out_cubic(((elapsed - delay) / dur.max(0.01)).clamp(0.0, 1.0))
}

#[inline]
fn stagger_smooth(elapsed: f32, delay: f32, dur: f32) -> f32 {
    ease_out_quint(((elapsed - delay) / dur.max(0.01)).clamp(0.0, 1.0))
}

/// Applies smooth vertical rise-and-settle motion synchronized with slide reveal timing.
fn story_reveal_motion<'a>(
    elapsed: f32,
    delay: f32,
    dur: f32,
    lift_px: f32,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let r = stagger_smooth(elapsed, delay, dur);
    let dy = (1.0 - r) * lift_px;
    translate_xy(0.0, dy, content.into())
}

fn mbti_personality_palette(code: &str) -> (Color, Color, Color) {
    match code {
        "INFP" | "INFJ" => (
            Color::from_rgb(0.52, 0.78, 0.10), // Chartreuse
            Color::from_rgb(0.80, 0.97, 0.27), // Acid Lime (#CCF844)
            Color::from_rgb(0.02, 0.03, 0.02),
        ),
        "INTJ" => (
            Color::from_rgb(0.36, 0.44, 1.0),
            Color::from_rgb(0.28, 0.84, 1.0),
            Color::from_rgb(0.02, 0.03, 0.06),
        ),
        "INTP" => (
            Color::from_rgb(0.18, 0.72, 0.96),
            Color::from_rgb(0.62, 0.46, 1.0),
            Color::from_rgb(0.02, 0.03, 0.06),
        ),
        "ENFP" => (
            Color::from_rgb(0.48, 0.20, 1.0),
            Color::from_rgb(0.98, 0.22, 0.62),
            Color::from_rgb(0.03, 0.02, 0.05),
        ),
        "ENFJ" => (
            Color::from_rgb(0.96, 0.30, 0.68),
            Color::from_rgb(1.0, 0.68, 0.34),
            Color::from_rgb(0.05, 0.02, 0.04),
        ),
        "ISTP" => (
            Color::from_rgb(0.08, 0.82, 0.94),
            Color::from_rgb(0.76, 0.98, 0.28),
            Color::from_rgb(0.02, 0.03, 0.04),
        ),
        "ISTJ" => (
            Color::from_rgb(0.26, 0.62, 0.94),
            Color::from_rgb(0.56, 0.82, 1.0),
            Color::from_rgb(0.02, 0.03, 0.05),
        ),
        "ISFJ" => (
            Color::from_rgb(0.94, 0.56, 0.22),
            Color::from_rgb(1.0, 0.80, 0.44),
            Color::from_rgb(0.04, 0.03, 0.02),
        ),
        "ISFP" => (
            Color::from_rgb(0.62, 0.26, 0.98),
            Color::from_rgb(1.0, 0.42, 0.58),
            Color::from_rgb(0.04, 0.02, 0.04),
        ),
        "ENTJ" | "ESTP" => (
            Color::from_rgb(0.98, 0.34, 0.16),
            Color::from_rgb(1.0, 0.78, 0.22),
            Color::from_rgb(0.04, 0.02, 0.02),
        ),
        "ESTJ" => (
            Color::from_rgb(0.92, 0.24, 0.28),
            Color::from_rgb(1.0, 0.62, 0.24),
            Color::from_rgb(0.05, 0.02, 0.02),
        ),
        "ENTP" => (
            Color::from_rgb(0.54, 0.82, 0.14),
            Color::from_rgb(0.80, 0.97, 0.27),
            Color::from_rgb(0.02, 0.03, 0.02),
        ),
        "ESFJ" | "ESFP" => (
            Color::from_rgb(0.98, 0.24, 0.56),
            Color::from_rgb(1.0, 0.68, 0.32),
            Color::from_rgb(0.05, 0.02, 0.04),
        ),
        _ => (
            Color::from_rgb(0.56, 0.22, 1.0),
            Color::from_rgb(1.0, 0.28, 0.56),
            Color::from_rgb(0.04, 0.02, 0.05),
        ),
    }
}

fn format_days_hours_sub(ms: i64) -> String {
    let mins = (ms.max(0) + 30_000) / 60_000;
    let hrs = mins as f32 / 60.0;
    if mins >= 1_440 {
        let days = hrs / 24.0;
        format!("{:.0} hours • {:.1} full days of music", hrs, days)
    } else if mins >= 60 {
        format!("{:.1} hours of non-stop soundtrack", hrs)
    } else {
        format!("{mins} focused minutes of listening")
    }
}

fn format_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[inline]
pub(crate) fn story_morph_ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn slide_gradient_pair_for(slide: usize, mbti_code: &str) -> (Color, Color, Color) {
    match slide {
        // 01 Cover: Electric Violet + Coral Pink
        0 => (
            Color::from_rgb(0.43, 0.17, 1.0), // #6E2BFF
            Color::from_rgb(1.0, 0.23, 0.49), // #FF3A7D
            Color::from_rgb(0.02, 0.015, 0.035),
        ),
        // 02 Listening Time: Deep Electric Indigo + Orchid Violet
        1 => (
            Color::from_rgb(0.24, 0.16, 1.0), // #3E28FF
            Color::from_rgb(0.64, 0.30, 1.0), // #A24CFF
            Color::from_rgb(0.015, 0.015, 0.045),
        ),
        // 03 Top Songs: Hot Magenta + Warm Coral-Rose
        2 => (
            Color::from_rgb(0.93, 0.16, 0.61), // #EE2A9C
            Color::from_rgb(1.0, 0.36, 0.42),  // #FF5C6C
            Color::from_rgb(0.035, 0.015, 0.030),
        ),
        // 04 Top Artists: Royal Violet + Neon Fuchsia
        3 => (
            Color::from_rgb(0.56, 0.17, 1.0), // #8E2BFF
            Color::from_rgb(1.0, 0.21, 0.72), // #FF36B8
            Color::from_rgb(0.025, 0.015, 0.042),
        ),
        // 05 Top Albums: Deep Ultramarine-Plum + Sunset Crimson-Pink
        4 => (
            Color::from_rgb(0.33, 0.15, 0.90), // #5526E6
            Color::from_rgb(1.0, 0.31, 0.48),  // #FF4E7A
            Color::from_rgb(0.025, 0.015, 0.038),
        ),
        // 06 Genre Breakdown: Golden Peach + Electric Indigo
        5 => (
            Color::from_rgb(0.97, 0.65, 0.32), // #F7A652
            Color::from_rgb(0.42, 0.22, 1.0),  // #6C38FF
            Color::from_rgb(0.025, 0.018, 0.035),
        ),
        // 07 Listening Activity: Ultraviolet + Hot Orchid
        6 => (
            Color::from_rgb(0.48, 0.20, 1.0),  // #7A32FF
            Color::from_rgb(0.94, 0.22, 0.66), // #F038A8
            Color::from_rgb(0.025, 0.015, 0.040),
        ),
        // 08 Music MBTI: Personality Acid-Lime (by MBTI code)
        7 => mbti_personality_palette(mbti_code),
        // 09 Mood Breakdown: Electric Emerald + Acid Chartreuse
        8 => (
            Color::from_rgb(0.11, 0.88, 0.60), // #1BE09A
            Color::from_rgb(0.72, 0.97, 0.22), // #B8F838
            Color::from_rgb(0.015, 0.032, 0.022),
        ),
        // 10 Listening Trends: Solar Chartreuse + Warm Amber-Gold
        9 => (
            Color::from_rgb(0.83, 0.94, 0.18), // #D4F02E
            Color::from_rgb(0.96, 0.72, 0.18), // #F5B82E
            Color::from_rgb(0.030, 0.028, 0.014),
        ),
        // 11 Your Vibe: Luminous Lavender + Royal Violet
        10 => (
            Color::from_rgb(0.56, 0.27, 1.0), // #8E44FF
            Color::from_rgb(0.81, 0.53, 1.0), // #CE88FF
            Color::from_rgb(0.024, 0.015, 0.042),
        ),
        // 12 Listening Facts: Vibrant Coral + Deep Ruby
        11 => (
            Color::from_rgb(0.78, 0.12, 0.35), // #C81E5A
            Color::from_rgb(1.0, 0.28, 0.41),  // #FF4769
            Color::from_rgb(0.034, 0.014, 0.022),
        ),
        // 13 Outro: Neon Rose + Electric Violet
        _ => (
            Color::from_rgb(0.42, 0.17, 1.0),  // #6B2BFF
            Color::from_rgb(0.94, 0.18, 0.58), // #F02E94
            Color::from_rgb(0.022, 0.015, 0.035),
        ),
    }
}

fn slide_mood_color_for(slide: usize, mbti_code: &str, fallback_accent: Color) -> Color {
    if slide >= RECAP_STORY_SLIDE_COUNT {
        return fallback_accent;
    }
    slide_gradient_pair_for(slide, mbti_code).1
}

fn editorial_card_style(tint: Color, border_alpha: f32, radius: f32) -> container::Style {
    let top_col = Color::from_rgba(
        tint.r * 0.18 + 0.055,
        tint.g * 0.18 + 0.060,
        tint.b * 0.18 + 0.090,
        0.90,
    );
    let bot_col = Color::from_rgba(0.045, 0.050, 0.072, 0.94);
    tinted_surface_style(
        top_col,
        bot_col,
        Color::from_rgba(1.0, 1.0, 1.0, border_alpha),
        radius,
    )
}

fn tinted_surface_style(
    top_col: Color,
    bot_col: Color,
    border_col: Color,
    radius: f32,
) -> container::Style {
    container::Style {
        background: Some(Background::Gradient(
            gradient::Linear::new(Radians(2.55))
                .add_stop(0.0, top_col)
                .add_stop(1.0, bot_col)
                .into(),
        )),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: Radius::from(radius),
        },
        ..Default::default()
    }
}

fn pill_badge<'a>(
    label: String,
    bg: Color,
    border_col: Color,
    txt_col: Color,
) -> Element<'a, Message> {
    container(text(label).font(FONT_BOLD).size(11).color(txt_col))
        .padding([4, 10])
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border_col,
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        })
        .into()
}

fn collect_mosaic_urls(s: &RecapSummary) -> Vec<Option<String>> {
    let mut urls: Vec<Option<String>> = Vec::with_capacity(4);
    for st in &s.top_tracks {
        if urls.len() >= 4 {
            break;
        }
        if let Some(ref u) = st.track.artwork_url
            && !urls
                .iter()
                .any(|existing| existing.as_deref() == Some(u.as_str()))
        {
            urls.push(Some(u.clone()));
        }
    }
    for alb in &s.top_albums {
        if urls.len() >= 4 {
            break;
        }
        if let Some(ref u) = alb.artwork_url
            && !urls
                .iter()
                .any(|existing| existing.as_deref() == Some(u.as_str()))
        {
            urls.push(Some(u.clone()));
        }
    }
    for art in &s.top_artists {
        if urls.len() >= 4 {
            break;
        }
        if let Some(ref u) = art.artwork_url
            && !urls
                .iter()
                .any(|existing| existing.as_deref() == Some(u.as_str()))
        {
            urls.push(Some(u.clone()));
        }
    }
    while urls.len() < 4 {
        urls.push(None);
    }
    urls
}

fn artwork_mosaic_2x2<'a>(
    app: &'a RecordLabsApp,
    urls: &[Option<String>],
    tile_size: f32,
    gap: f32,
    radius: f32,
) -> Element<'a, Message> {
    let slot = |idx: usize, fallback: Icon| -> Element<'a, Message> {
        let url = urls.get(idx).and_then(|o| o.as_deref());
        artwork_box(app, url, tile_size, radius, fallback)
    };
    container(
        column![
            row![slot(0, Icon::MusicNote), slot(1, Icon::Album)].spacing(gap),
            row![slot(2, Icon::Person), slot(3, Icon::Sparkles)].spacing(gap),
        ]
        .spacing(gap),
    )
    .padding(8)
    .style(move |_| container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            width: 1.0,
            radius: Radius::from(radius + 8.0),
        },
        ..Default::default()
    })
    .into()
}

// ---------------------------------------------------------------------------
// Canvas Data Visualizations (GPU Vector Charts, Halos & Equalizer)
// ---------------------------------------------------------------------------

fn hourly_rhythm_canvas<'a>(
    hourly_minutes: [u64; 24],
    peak_hour: u32,
    accent: Color,
    reveal: f32,
    height: f32,
) -> Element<'a, Message> {
    struct HourlyProgram {
        hourly: [u64; 24],
        peak_hour: u32,
        accent: Color,
        reveal: f32,
    }

    impl canvas::Program<Message> for HourlyProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            if bounds.width <= 4.0 || bounds.height <= 4.0 {
                return vec![frame.into_geometry()];
            }
            let max_val = self.hourly.iter().copied().max().unwrap_or(1).max(1) as f32;
            let count = 24usize;
            let step = bounds.width / count as f32;
            let bar_w = (step * 0.58).clamp(3.0, 16.0);
            let pad_top = 10.0_f32;
            let pad_bot = 6.0_f32;
            let usable_h = (bounds.height - pad_top - pad_bot).max(12.0);
            let baseline_y = bounds.height - pad_bot;

            frame.stroke(
                &Path::line(
                    Point::new(0.0, baseline_y),
                    Point::new(bounds.width, baseline_y),
                ),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.12))
                    .with_width(1.0),
            );

            for (hr, &mins) in self.hourly.iter().enumerate() {
                let ratio = (mins as f32 / max_val).clamp(0.0, 1.0) * self.reveal.clamp(0.0, 1.0);
                let bh = if mins == 0 {
                    4.0
                } else {
                    (usable_h * ratio).max(8.0)
                };
                let x = hr as f32 * step + (step - bar_w) * 0.5;
                let y = (baseline_y - bh).max(pad_top);
                let is_peak = hr as u32 == self.peak_hour && mins > 0;
                if is_peak {
                    frame.fill(
                        &Path::rounded_rectangle(
                            Point::new(x - 3.0, pad_top - 4.0),
                            Size::new(bar_w + 6.0, usable_h + 6.0),
                            ((bar_w + 6.0) * 0.5).into(),
                        ),
                        Color::from_rgba(self.accent.r, self.accent.g, self.accent.b, 0.16),
                    );
                }
                let col = if mins == 0 {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.10)
                } else if is_peak {
                    Color::WHITE
                } else {
                    let intensity = 0.38 + 0.54 * (mins as f32 / max_val);
                    Color::from_rgba(self.accent.r, self.accent.g, self.accent.b, intensity)
                };
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(x, y),
                        Size::new(bar_w, bh),
                        (bar_w * 0.5).into(),
                    ),
                    col,
                );
                if is_peak {
                    frame.fill(
                        &Path::circle(Point::new(x + bar_w * 0.5, (y - 6.0).max(4.0)), 3.2),
                        self.accent,
                    );
                }
            }
            vec![frame.into_geometry()]
        }
    }

    Canvas::new(HourlyProgram {
        hourly: hourly_minutes,
        peak_hour,
        accent,
        reveal,
    })
    .width(Length::Fill)
    .height(Length::Fixed(height))
    .into()
}

fn story_progress_segment<'a>(fill: f32, is_current: bool, accent: Color) -> Element<'a, Message> {
    let clamped = fill.clamp(0.0, 1.0);
    let fill_col = if is_current { accent } else { Color::WHITE };
    let fill_units = (clamped * 1000.0).round() as u16;

    let inner: Element<'a, Message> = if fill_units == 0 {
        Space::new()
            .width(Length::Fill)
            .height(Length::Fixed(4.0))
            .into()
    } else if fill_units >= 1000 {
        container(Space::new().width(Length::Fill).height(Length::Fixed(4.0)))
            .width(Length::Fill)
            .height(Length::Fixed(4.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(fill_col)),
                border: Border {
                    radius: Radius::from(999.0),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
    } else {
        let rest_units = (1000 - fill_units).max(1);
        row![
            container(Space::new().width(Length::Fill).height(Length::Fixed(4.0)))
                .width(Length::FillPortion(fill_units))
                .height(Length::Fixed(4.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(fill_col)),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            Space::new()
                .width(Length::FillPortion(rest_units))
                .height(Length::Fixed(4.0)),
        ]
        .width(Length::Fill)
        .height(Length::Fixed(4.0))
        .into()
    };

    container(inner)
        .width(Length::Fill)
        .height(Length::Fixed(4.0))
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.22))),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

fn spotlight_halo_canvas<'a>(
    accent: Color,
    share_pct: Option<u32>,
    time_secs: f32,
    size: f32,
    is_vinyl: bool,
    alpha: f32,
) -> Element<'a, Message> {
    struct HaloProgram {
        accent: Color,
        share_pct: Option<u32>,
        time_secs: f32,
        is_vinyl: bool,
        alpha: f32,
    }

    impl canvas::Program<Message> for HaloProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let a = self.alpha.clamp(0.0, 1.0);
            if a <= 0.01 {
                return vec![frame.into_geometry()];
            }
            let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
            let max_r = (bounds.width.min(bounds.height) * 0.5 - 4.0).max(16.0);
            let pulse = 0.85 + 0.15 * (self.time_secs * 1.9).sin();

            // Soft concentric glow rings
            frame.fill(
                &Path::circle(center, max_r),
                Color::from_rgba(
                    self.accent.r,
                    self.accent.g,
                    self.accent.b,
                    0.08 * pulse * a,
                ),
            );
            frame.stroke(
                &Path::circle(center, max_r * 0.92),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.10 * a))
                    .with_width(1.2),
            );

            if self.is_vinyl {
                for factor in [0.85_f32, 0.78, 0.71] {
                    frame.stroke(
                        &Path::circle(center, max_r * factor),
                        Stroke::default()
                            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.06 * a))
                            .with_width(1.0),
                    );
                }
            }

            if let Some(pct) = self.share_pct {
                let ring_r = max_r * 0.90;
                frame.stroke(
                    &Path::circle(center, ring_r),
                    Stroke::default()
                        .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.14 * a))
                        .with_width(5.0),
                );
                let sweep = ((pct.clamp(4, 100) as f32) / 100.0) * std::f32::consts::TAU;
                let start = -std::f32::consts::FRAC_PI_2;
                let arc = Path::new(|b| {
                    b.arc(canvas::path::Arc {
                        center,
                        radius: ring_r,
                        start_angle: Radians(start),
                        end_angle: Radians(start + sweep),
                    });
                });
                frame.stroke(
                    &arc,
                    Stroke::default()
                        .with_color(ca_color(self.accent, a))
                        .with_width(5.0)
                        .with_line_cap(canvas::LineCap::Round),
                );
            }
            vec![frame.into_geometry()]
        }
    }

    Canvas::new(HaloProgram {
        accent,
        share_pct,
        time_secs,
        is_vinyl,
        alpha,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

#[allow(dead_code)]
fn audio_eq_canvas<'a>(
    accent: Color,
    time_secs: f32,
    active: bool,
    width: f32,
    height: f32,
) -> Element<'a, Message> {
    audio_eq_canvas_colors([accent, accent, accent], time_secs, active, width, height)
}

fn audio_eq_canvas_colors<'a>(
    colors: [Color; 3],
    time_secs: f32,
    active: bool,
    width: f32,
    height: f32,
) -> Element<'a, Message> {
    struct EqProgram {
        colors: [Color; 3],
        time_secs: f32,
        active: bool,
    }

    impl canvas::Program<Message> for EqProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let bars = 6usize;
            let step = bounds.width / bars as f32;
            let bw = (step * 0.54).clamp(2.0, 3.0);
            for i in 0..bars {
                let phase = self.time_secs * (4.2 + (i as f32) * 0.48) + (i as f32) * 1.15;
                let level = if self.active {
                    0.30 + 0.68 * (0.5 + 0.5 * phase.sin())
                } else {
                    0.28
                };
                let bh = (bounds.height * level).max(3.5);
                let x = i as f32 * step + (step - bw) * 0.5;
                let y = bounds.height - bh;
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(x, y),
                        Size::new(bw, bh),
                        (bw * 0.5).into(),
                    ),
                    self.colors[i % 3],
                );
            }
            vec![frame.into_geometry()]
        }
    }

    Canvas::new(EqProgram {
        colors,
        time_secs,
        active,
    })
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .into()
}

// ---------------------------------------------------------------------------
// 1. Entry Point Banners (Profile + Home)
// ---------------------------------------------------------------------------

pub(crate) fn view_profile_recap_card<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let s = &app.recap_summary;
    let headline = if s.total_plays > 0 {
        format!("Your {} Recap is ready to unwrap", s.period.label())
    } else {
        "Unlock Your Record Labs Recap".to_string()
    };
    let sub = if s.total_plays > 0 {
        "Your secret #1s, listening persona, music MBTI & top rotation are sealed inside — no spoilers yet.".to_string()
    } else {
        "Interactive 13-chapter Story, Music MBTI & Shareable Posters".to_string()
    };

    let thumb: Element<'a, Message> = container(brand_badge_icon(34.0))
        .width(Length::Fixed(56.0))
        .height(Length::Fixed(56.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                gradient::Linear::new(Radians(2.4))
                    .add_stop(0.0, Color::from_rgba(accent.r, accent.g, accent.b, 0.32))
                    .add_stop(1.0, Color::from_rgba(0.10, 0.08, 0.18, 0.95))
                    .into(),
            )),
            border: Border {
                color: Color::from_rgba(accent.r, accent.g, accent.b, 0.48),
                width: 1.0,
                radius: Radius::from(14.0),
            },
            ..Default::default()
        })
        .into();

    let header_block = column![
        row![
            text("RECORD LABS RECAP")
                .font(DISPLAY_BOLD)
                .size(11)
                .color(accent),
            pill_badge(
                s.period.label(),
                Color::from_rgba(accent.r, accent.g, accent.b, 0.16),
                Color::from_rgba(accent.r, accent.g, accent.b, 0.32),
                accent,
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(headline)
            .font(DISPLAY_BOLD)
            .size(16.5)
            .color(TEXT_PRIMARY),
        text(sub)
            .font(FONT_REGULAR)
            .size(12.5)
            .color(TEXT_SECONDARY),
    ]
    .spacing(3)
    .width(Length::Fill);

    let action_btns = row![
        button(
            row![
                icon_svg(Icon::Play, 14.0, Color::from_rgb(0.06, 0.06, 0.07)),
                text("Play Story")
                    .font(FONT_BOLD)
                    .size(12.5)
                    .color(Color::from_rgb(0.06, 0.06, 0.07)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([10, 16])
        .style(|_, st| theme::dialog_pill_btn(true, st))
        .on_press(Message::OpenRecapStory),
        button(
            text("Open Recap")
                .font(FONT_SEMIBOLD)
                .size(12.5)
                .color(TEXT_PRIMARY),
        )
        .padding([10, 15])
        .style(|_, st| theme::glass_pill_btn(false, None, st))
        .on_press(Message::OpenRecap),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let card_body: Element<'a, Message> = if app.is_compact_layout() {
        column![
            row![thumb, header_block]
                .spacing(14)
                .align_y(Alignment::Start),
            action_btns,
        ]
        .spacing(12)
        .width(Length::Fill)
        .into()
    } else {
        row![thumb, header_block, action_btns]
            .spacing(16)
            .align_y(Alignment::Center)
            .into()
    };

    container(card_body)
        .padding([16, 18])
        .width(Length::Fill)
        .style(move |_| editorial_card_style(accent, 0.18, 22.0))
        .into()
}

/// Returns `true` during Recap unwrap season (December and January).
/// Hides the home Recap banner automatically once February begins.
pub(crate) fn is_recap_banner_season(now_ms: i64) -> bool {
    let secs = now_ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    // Howard Hinnant civil-from-days algorithm (UTC)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    month == 12 || month == 1
}

pub(crate) fn view_home_recap_banner<'a>(app: &'a RecordLabsApp) -> Option<Element<'a, Message>> {
    if app.recap_home_dismissed || !is_recap_banner_season(super::state::now_ms()) {
        return None;
    }
    let s = &app.recap_summary;
    if s.total_plays == 0 && !app.account_signed_in {
        return None;
    }
    let compact = app.is_compact_layout();
    let accent = app.effective_accent();
    let headline = if s.total_plays > 0 {
        format!("Your {} Recap is ready to unwrap", s.period.label())
    } else {
        "Unlock Your Record Labs Recap".to_string()
    };
    let sub = if s.total_plays > 0 {
        "Mystery edition: tap Play Story to reveal your #1 tracks, music persona & MBTI vibe."
            .to_string()
    } else {
        "Listen across your devices or sync YouTube Music to build your interactive year in sound"
            .to_string()
    };

    let art_el: Element<'a, Message> = container(brand_badge_icon(34.0))
        .width(Length::Fixed(56.0))
        .height(Length::Fixed(56.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                gradient::Linear::new(Radians(2.4))
                    .add_stop(0.0, Color::from_rgba(accent.r, accent.g, accent.b, 0.34))
                    .add_stop(1.0, Color::from_rgba(0.10, 0.08, 0.20, 0.95))
                    .into(),
            )),
            border: Border {
                color: Color::from_rgba(accent.r, accent.g, accent.b, 0.50),
                width: 1.0,
                radius: Radius::from(14.0),
            },
            ..Default::default()
        })
        .into();

    let play_btn: Element<'a, Message> = button(
        row![
            icon_svg(Icon::Play, 13.0, Color::from_rgb(0.06, 0.06, 0.07)),
            text("Play Story")
                .font(FONT_BOLD)
                .size(12.5)
                .color(Color::from_rgb(0.06, 0.06, 0.07)),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding([8, 15])
    .style(|_, st| theme::dialog_pill_btn(true, st))
    .on_press(Message::OpenRecapStory)
    .into();

    let explore_btn = button(
        text("Explore")
            .font(FONT_SEMIBOLD)
            .size(12.5)
            .color(TEXT_PRIMARY),
    )
    .padding([8, 15])
    .style(|_, st| theme::glass_pill_btn(false, None, st))
    .on_press(Message::OpenRecap);

    let close_btn = button(icon_svg(Icon::Close, 16.0, TEXT_SECONDARY))
        .padding(6)
        .style(|_, st| theme::icon_btn_style(st))
        .on_press(Message::DismissHomeRecapBanner);

    let banner = if compact {
        let small_art: Element<'a, Message> = container(brand_badge_icon(28.0))
            .width(Length::Fixed(48.0))
            .height(Length::Fixed(48.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    gradient::Linear::new(Radians(2.4))
                        .add_stop(0.0, Color::from_rgba(accent.r, accent.g, accent.b, 0.34))
                        .add_stop(1.0, Color::from_rgba(0.10, 0.08, 0.20, 0.95))
                        .into(),
                )),
                border: Border {
                    color: Color::from_rgba(accent.r, accent.g, accent.b, 0.50),
                    width: 1.0,
                    radius: Radius::from(13.0),
                },
                ..Default::default()
            })
            .into();

        container(
            column![
                row![
                    small_art,
                    column![
                        text(format!(
                            "{} RECAP • SEALED",
                            s.period.label().to_uppercase()
                        ))
                        .font(DISPLAY_BOLD)
                        .size(10.5)
                        .color(accent),
                        text(headline)
                            .font(DISPLAY_BOLD)
                            .size(15.5)
                            .color(TEXT_PRIMARY),
                    ]
                    .spacing(3)
                    .width(Length::Fill),
                    close_btn,
                ]
                .spacing(12)
                .align_y(Alignment::Start),
                text(sub)
                    .font(FONT_REGULAR)
                    .size(12.5)
                    .line_height(1.35)
                    .color(TEXT_SECONDARY),
                row![play_btn, explore_btn]
                    .spacing(8)
                    .align_y(Alignment::Center),
            ]
            .spacing(10)
            .width(Length::Fill),
        )
        .padding([14, 16])
        .width(Length::Fill)
        .style(move |_| editorial_card_style(accent, 0.16, 20.0))
    } else {
        container(
            row![
                art_el,
                column![
                    text(format!(
                        "{} RECAP • SEALED",
                        s.period.label().to_uppercase()
                    ))
                    .font(DISPLAY_BOLD)
                    .size(10.5)
                    .color(accent),
                    text(headline)
                        .font(DISPLAY_BOLD)
                        .size(16.5)
                        .color(TEXT_PRIMARY),
                    text(sub)
                        .font(FONT_REGULAR)
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
                row![play_btn, explore_btn, close_btn]
                    .spacing(8)
                    .align_y(Alignment::Center),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding([14, 18])
        .width(Length::Fill)
        .style(move |_| editorial_card_style(accent, 0.16, 20.0))
    };

    Some(
        container(banner)
            .padding(theme::pad4(
                0.0,
                if compact { 2.0 } else { 14.0 },
                0.0,
                if compact { 2.0 } else { 14.0 },
            ))
            .width(Length::Fill)
            .into(),
    )
}

// ---------------------------------------------------------------------------
// 2. Full Recap Dashboard Page (`Route::Recap`)
// ---------------------------------------------------------------------------

pub(crate) fn view_recap_dashboard<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let portrait = app.is_compact_layout();
    let compact = portrait || app.window_size.width < 860.0;
    let accent = app.effective_accent();
    let s = &app.recap_summary;

    // 1. Full-Bleed Editorial Hero Stage
    let hero_stage = view_hero_stage(app, s, accent, compact);

    // 2. Clean Inline Period + Source Filter Strip (no heavy gray box wrapper)
    let mut period_pills = Row::new().spacing(8).align_y(Alignment::Center);
    let all_active = s.period == RecapPeriod::AllTime;
    period_pills = period_pills.push(
        button(
            text("All-Time")
                .font(FONT_SEMIBOLD)
                .size(12.5)
                .color(if all_active {
                    Color::from_rgb(0.06, 0.06, 0.07)
                } else {
                    TEXT_PRIMARY
                }),
        )
        .padding([7, 15])
        .style(move |_, st| theme::chip_btn_style(all_active, st))
        .on_press(Message::SetRecapPeriod(RecapPeriod::AllTime)),
    );

    let mut years = s.available_years.clone();
    if let RecapPeriod::Year(y) | RecapPeriod::Month { year: y, .. } = s.period
        && !years.contains(&y)
    {
        years.insert(0, y);
    }
    if years.is_empty() {
        let (_, cur_y) = current_ym_fallback();
        years.push(cur_y);
    }
    for yr in years {
        let yr_active = matches!(s.period, RecapPeriod::Year(y) | RecapPeriod::Month { year: y, .. } if y == yr);
        period_pills = period_pills.push(
            button(
                text(yr.to_string())
                    .font(FONT_SEMIBOLD)
                    .size(12.5)
                    .color(if yr_active {
                        Color::from_rgb(0.06, 0.06, 0.07)
                    } else {
                        TEXT_PRIMARY
                    }),
            )
            .padding([7, 15])
            .style(move |_, st| theme::chip_btn_style(yr_active, st))
            .on_press(Message::SetRecapPeriod(RecapPeriod::Year(yr))),
        );
    }

    let mut source_row = Row::new().spacing(8).align_y(Alignment::Center);
    for src in [
        RecapSourceFilter::Combined,
        RecapSourceFilter::RecordLabsOnly,
        RecapSourceFilter::YouTubeMusicOnly,
    ] {
        let active = s.source_filter == src;
        source_row = source_row.push(
            button(
                text(src.label())
                    .font(FONT_SEMIBOLD)
                    .size(12)
                    .color(if active {
                        Color::from_rgb(0.06, 0.06, 0.07)
                    } else {
                        TEXT_SECONDARY
                    }),
            )
            .padding([6, 13])
            .style(move |_, st| theme::chip_btn_style(active, st))
            .on_press(Message::SetRecapSource(src)),
        );
    }

    let filter_bar: Element<'a, Message> = if compact {
        column![
            super::views_browse::horizontal_drag_scrollable(period_pills),
            super::views_browse::horizontal_drag_scrollable(source_row),
        ]
        .spacing(10)
        .into()
    } else {
        row![
            super::views_browse::horizontal_drag_scrollable(period_pills),
            Space::new().width(Length::Fill),
            source_row,
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    };

    let mut page_col = Column::new().spacing(20).width(Length::Fill);
    if portrait && !app.back_stack.is_empty() {
        page_col = page_col.push(
            row![
                button(
                    container(icon_svg(Icon::ArrowBack, 20.0, TEXT_PRIMARY))
                        .width(Length::Fixed(38.0))
                        .height(Length::Fixed(38.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(|_, s| theme::circle_glass_btn(false, s))
                .on_press(Message::NavigateBack),
                text("Music Recap")
                    .font(FONT_BOLD)
                    .size(22)
                    .color(TEXT_PRIMARY),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
    }
    page_col = page_col.push(hero_stage).push(filter_bar);

    if let RecapPeriod::Year(sel_year) | RecapPeriod::Month { year: sel_year, .. } = s.period {
        let mut month_row = Row::new().spacing(6).align_y(Alignment::Center);
        let full_yr_active = s.period == RecapPeriod::Year(sel_year);
        month_row = month_row.push(
            button(
                text(format!("Full {sel_year}"))
                    .font(FONT_MEDIUM)
                    .size(11.5)
                    .color(if full_yr_active {
                        Color::from_rgb(0.06, 0.06, 0.07)
                    } else {
                        TEXT_SECONDARY
                    }),
            )
            .padding([5, 12])
            .style(move |_, st| theme::chip_btn_style(full_yr_active, st))
            .on_press(Message::SetRecapPeriod(RecapPeriod::Year(sel_year))),
        );
        for m in 1..=12_u32 {
            let m_active = s.period
                == RecapPeriod::Month {
                    year: sel_year,
                    month: m,
                };
            month_row = month_row.push(
                button(
                    text(month_short_name(m))
                        .font(FONT_MEDIUM)
                        .size(11.5)
                        .color(if m_active {
                            Color::from_rgb(0.06, 0.06, 0.07)
                        } else {
                            TEXT_SECONDARY
                        }),
                )
                .padding([5, 10])
                .style(move |_, st| theme::chip_btn_style(m_active, st))
                .on_press(Message::SetRecapPeriod(RecapPeriod::Month {
                    year: sel_year,
                    month: m,
                })),
            );
        }
        page_col = page_col.push(
            row![super::views_browse::horizontal_drag_scrollable(month_row),]
                .align_y(Alignment::Center),
        );
    }

    if s.total_plays == 0 {
        page_col = page_col.push(view_empty_state_card(s, accent));
    } else {
        // 3. Asymmetric Bento Row 1: #1 Spotlight Duo + Persona & Streak Poster
        page_col = page_col.push(view_bento_top_row(app, s, accent, compact));

        // 4. Bento Row 2: 24-Hour Listening Rhythm + Monthly Skyline
        let hourly_card = view_hourly_rhythm_card(s, accent);
        let monthly_el = view_monthly_timeline(s, accent);
        let charts_row: Element<'a, Message> = if compact {
            column![hourly_card, monthly_el].spacing(16).into()
        } else {
            row![
                container(hourly_card).width(Length::FillPortion(5)),
                container(monthly_el).width(Length::FillPortion(5)),
            ]
            .spacing(16)
            .into()
        };
        page_col = page_col.push(charts_row);

        // 5. Top Artists Spotlight + Top Albums Visual Cover Grid
        let artists_card = view_top_artists_card(app, s, accent);
        let albums_card = view_top_albums_card(app, s, accent);
        let mid_section: Element<'a, Message> = if compact {
            column![artists_card, albums_card].spacing(16).into()
        } else {
            row![
                container(artists_card).width(Length::FillPortion(5)),
                container(albums_card).width(Length::FillPortion(5)),
            ]
            .spacing(16)
            .into()
        };
        page_col = page_col.push(mid_section);

        // 6. Top Songs Heavy Rotation Showcase (#1-#3 Podium + #4-#50 Ranked Strip)
        page_col = page_col.push(view_top_songs_card(app, s, compact));

        // 7. Live Share Card Poster Studio
        page_col = page_col.push(view_share_studio_card(app, s, accent, compact));
    }

    // 8. Quiet History & Sync Tools Strip
    page_col = page_col.push(view_sync_tools_footer(app, s, accent));

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let body = container(container(page_col).width(Length::Fill).max_width(1180.0))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(theme::pad4(
            84.0 + safe_top,
            (if compact { 16.0 } else { 28.0 }) + safe_right,
            (if portrait { 172.0 } else { 122.0 }) + safe_bar_bottom,
            (if compact { 16.0 } else { 28.0 }) + safe_left,
        ));

    let scroller = scrollable(body)
        .id(super::views_browse::home_scroll_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(theme::page_scrollbar_direction())
        .style(theme::page_scrollbar_style)
        .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y));
    super::views_browse::vertical_drag_scrollable(scroller, None)
}

fn view_hero_stage<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
    compact: bool,
) -> Element<'a, Message> {
    let hero_art_url = s
        .top_tracks
        .first()
        .and_then(|t| t.track.artwork_url.as_deref())
        .or_else(|| {
            s.top_artists
                .first()
                .and_then(|a| app.recap_artist_avatar_url(&a.name, a.artwork_url.as_deref()))
        });
    let palette = hero_art_url
        .and_then(|u| app.artwork_cache.get(u))
        .map(|c| c.palette)
        .unwrap_or_else(|| {
            mix_ambient_palettes(&app.palette_from, &app.palette_to, app.palette_blend)
        });

    let hero_title = match s.period {
        RecapPeriod::AllTime => "All-Time in Sound".to_string(),
        RecapPeriod::Year(y) => format!("{y} in Sound"),
        RecapPeriod::Month { .. } => format!("{} Recap", s.period.label()),
    };

    let sync_status = if app.account_signed_in || !app.connect_devices.is_empty() {
        if !app.connect_devices.is_empty() {
            format!("Auto-sync • {} devices", app.connect_devices.len())
        } else {
            "Auto-sync Active".to_string()
        }
    } else {
        s.source_filter.label().to_string()
    };

    let eyebrow = row![
        pill_badge(
            "RECORD LABS RECAP".to_string(),
            Color::from_rgba(accent.r, accent.g, accent.b, 0.20),
            Color::from_rgba(accent.r, accent.g, accent.b, 0.42),
            accent,
        ),
        pill_badge(
            sync_status,
            Color::from_rgba(1.0, 1.0, 1.0, 0.08),
            Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            TEXT_SECONDARY,
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mins_val = format_commas((s.total_play_time_ms.max(0) / 60_000) as u64);
    let stat_strip: Element<'a, Message> = if s.total_plays > 0 {
        row![
            column![
                text(mins_val)
                    .font(DISPLAY_BOLD)
                    .size(if compact { 26 } else { 32 })
                    .color(Color::WHITE),
                text("MINUTES LISTENED")
                    .font(FONT_BOLD)
                    .size(10)
                    .color(TEXT_TERTIARY),
            ]
            .spacing(2),
            column![
                text(format_commas(s.total_plays as u64))
                    .font(DISPLAY_BOLD)
                    .size(if compact { 26 } else { 32 })
                    .color(Color::WHITE),
                text("TOTAL PLAYS")
                    .font(FONT_BOLD)
                    .size(10)
                    .color(TEXT_TERTIARY),
            ]
            .spacing(2),
            column![
                text(format!("{} / {}", s.unique_tracks, s.unique_artists))
                    .font(DISPLAY_BOLD)
                    .size(if compact { 26 } else { 32 })
                    .color(Color::WHITE),
                text("SONGS / ARTISTS")
                    .font(FONT_BOLD)
                    .size(10)
                    .color(TEXT_TERTIARY),
            ]
            .spacing(2),
        ]
        .spacing(if compact { 20 } else { 32 })
        .wrap()
        .into()
    } else {
        text("Your unified cross-device music retrospective")
            .font(FONT_REGULAR)
            .size(14.5)
            .color(TEXT_SECONDARY)
            .into()
    };

    let cta_row = row![
        liquid_glass(
            button(
                row![
                    icon_svg(Icon::Play, 15.0, Color::from_rgb(0.06, 0.06, 0.07)),
                    text("Play Your Story")
                        .font(FONT_BOLD)
                        .size(13.5)
                        .color(Color::from_rgb(0.06, 0.06, 0.07)),
                ]
                .spacing(7)
                .align_y(Alignment::Center),
            )
            .padding([11, 20])
            .style(|_, st| theme::dialog_pill_btn(true, st))
            .on_press(Message::OpenRecapStory),
            LiquidGlassMode::Clear,
            24.0,
        ),
        button(
            row![
                icon_svg(Icon::PlaylistAdd, 15.0, TEXT_PRIMARY),
                text("Save Top 50 Playlist")
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(TEXT_PRIMARY),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
        )
        .padding([11, 18])
        .style(|_, st| theme::glass_pill_btn(false, None, st))
        .on_press(Message::SaveRecapPlaylist),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .wrap();

    let left_col = column![
        eyebrow,
        text(hero_title)
            .font(DISPLAY_BOLD)
            .size(if compact { 34 } else { 46 })
            .color(Color::WHITE),
        stat_strip,
        cta_row,
    ]
    .spacing(14)
    .width(Length::Fill);

    let mosaic_urls = collect_mosaic_urls(s);
    let inner: Element<'a, Message> = if compact {
        left_col.into()
    } else {
        row![
            left_col,
            artwork_mosaic_2x2(app, &mosaic_urls, 86.0, 9.0, 14.0),
        ]
        .spacing(28)
        .align_y(Alignment::Center)
        .into()
    };

    let bg = shader(AmbientBackground {
        time_secs: app.ambient_time_secs,
        spread: 0.10,
        dim: 0.30,
        corner_radius: 0.0,
        alpha: 1.0,
        palette,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    let scrim = container(Space::new().width(Length::Fill).height(Length::Fill)).style(|_| {
        tinted_surface_style(
            Color::from_rgba(0.03, 0.04, 0.07, 0.56),
            Color::from_rgba(0.04, 0.04, 0.06, 0.86),
            Color::TRANSPARENT,
            26.0,
        )
    });

    container(stack![
        bg,
        scrim,
        container(inner)
            .padding(if compact { 20 } else { 28 })
            .width(Length::Fill),
    ])
    .width(Length::Fill)
    .clip(true)
    .style(|_| container::Style {
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            width: 1.0,
            radius: Radius::from(26.0),
        },
        ..Default::default()
    })
    .into()
}

fn view_empty_state_card<'a>(s: &RecapSummary, accent: Color) -> Element<'a, Message> {
    container(
        column![
            icon_svg(Icon::Sparkles, 38.0, accent),
            text(format!(
                "No listening activity found for {} ({})",
                s.period.label(),
                s.source_filter.label()
            ))
            .font(DISPLAY_BOLD)
            .size(19)
            .color(TEXT_PRIMARY),
            text("Plays longer than 30 seconds are recorded automatically across devices. You can also sync YouTube Music history, merge a KMP backup, or import Google Takeout below.")
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        ]
        .spacing(10)
        .align_x(Alignment::Center),
    )
    .padding(36)
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .style(move |_| editorial_card_style(accent, 0.12, 22.0))
    .into()
}

fn view_bento_top_row<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
    compact: bool,
) -> Element<'a, Message> {
    let tracks_queue: Vec<_> = s.top_tracks.iter().map(|st| st.track.clone()).collect();

    let song_spotlight: Element<'a, Message> = if let Some(top_song) = s.top_tracks.first() {
        let q = tracks_queue.clone();
        button(
            row![
                artwork_box(
                    app,
                    top_song.track.artwork_url.as_deref(),
                    72.0,
                    14.0,
                    Icon::MusicNote
                ),
                column![
                    text("#1 TOP SONG")
                        .font(DISPLAY_BOLD)
                        .size(10.5)
                        .color(accent),
                    text(truncate_chars(&top_song.track.title, 28))
                        .font(DISPLAY_BOLD)
                        .size(16.5)
                        .color(TEXT_PRIMARY),
                    clickable_artist_text(
                        truncate_chars(&top_song.track.artist, 28),
                        Some(top_song.track.clone()),
                        12.5,
                        TEXT_SECONDARY,
                    ),
                    text(format!(
                        "{} plays • {}",
                        top_song.play_count,
                        format_minutes_only(top_song.play_time_ms)
                    ))
                    .font(FONT_SEMIBOLD)
                    .size(11.5)
                    .color(accent),
                ]
                .spacing(3)
                .width(Length::Fill),
                icon_svg(Icon::Play, 18.0, Color::WHITE),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([10, 12])
        .width(Length::Fill)
        .style(|_, st| theme::row_btn_style(false, st))
        .on_press(Message::PlayQueueList(q, 0))
        .into()
    } else {
        text("No top song yet")
            .font(FONT_REGULAR)
            .size(13)
            .color(TEXT_SECONDARY)
            .into()
    };

    let artist_spotlight: Element<'a, Message> = if let Some(top_art) = s.top_artists.first() {
        container(
            row![
                artwork_box(
                    app,
                    app.recap_artist_avatar_url(&top_art.name, top_art.artwork_url.as_deref()),
                    72.0,
                    999.0,
                    Icon::Person
                ),
                column![
                    text("#1 TOP ARTIST")
                        .font(DISPLAY_BOLD)
                        .size(10.5)
                        .color(accent),
                    text(truncate_chars(&top_art.name, 26))
                        .font(DISPLAY_BOLD)
                        .size(16.5)
                        .color(TEXT_PRIMARY),
                    text(format!("{}% share of listening", top_art.share_pct))
                        .font(FONT_MEDIUM)
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                    text(format!(
                        "{} • {} plays",
                        format_minutes_only(top_art.play_time_ms),
                        top_art.play_count
                    ))
                    .font(FONT_SEMIBOLD)
                    .size(11.5)
                    .color(accent),
                ]
                .spacing(3)
                .width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([10, 12])
        .width(Length::Fill)
        .into()
    } else {
        text("No top artist yet")
            .font(FONT_REGULAR)
            .size(13)
            .color(TEXT_SECONDARY)
            .into()
    };

    let duo_card = container(
        column![
            row![
                text("Heavy Rotation Spotlight")
                    .font(DISPLAY_BOLD)
                    .size(15)
                    .color(TEXT_PRIMARY)
                    .width(Length::Fill),
                text(format_days_hours_sub(s.total_play_time_ms))
                    .font(FONT_REGULAR)
                    .size(11.5)
                    .color(TEXT_TERTIARY),
            ]
            .align_y(Alignment::Center),
            if compact {
                Element::from(column![song_spotlight, artist_spotlight].spacing(10))
            } else {
                Element::from(row![song_spotlight, artist_spotlight].spacing(12))
            },
        ]
        .spacing(12),
    )
    .padding([18, 20])
    .width(Length::Fill)
    .style(move |_| editorial_card_style(accent, 0.14, 22.0));

    let persona_card = container(
        column![
            row![
                pill_badge(
                    s.persona.badge.clone(),
                    Color::from_rgba(accent.r, accent.g, accent.b, 0.20),
                    Color::from_rgba(accent.r, accent.g, accent.b, 0.40),
                    accent,
                ),
                pill_badge(
                    format!("MBTI {}", s.music_mbti.code),
                    Color::from_rgba(0.60, 0.42, 1.0, 0.24),
                    Color::from_rgba(0.60, 0.42, 1.0, 0.48),
                    Color::WHITE,
                ),
                Space::new().width(Length::Fill),
                icon_svg(Icon::Sparkles, 18.0, accent),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text(s.persona.title.clone())
                .font(DISPLAY_BOLD)
                .size(25)
                .color(Color::WHITE),
            text(s.persona.description.clone())
                .font(FONT_REGULAR)
                .size(13.5)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.88)),
            text(s.persona.why_reason.clone())
                .font(FONT_MEDIUM)
                .size(12.5)
                .color(accent),
            row![
                pill_badge(
                    format!("{}d streak", s.longest_streak_days),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.08),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                    TEXT_PRIMARY,
                ),
                pill_badge(
                    format!("Genre: {}", s.music_mbti.top_genre),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.08),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                    TEXT_PRIMARY,
                ),
            ]
            .spacing(8)
            .wrap(),
        ]
        .spacing(10),
    )
    .padding([18, 20])
    .width(Length::Fill)
    .style(move |_| {
        let p_tint = Color::from_rgb(0.68, 0.36, 0.96);
        editorial_card_style(p_tint, 0.14, 22.0)
    });

    if compact {
        column![duo_card, persona_card].spacing(16).into()
    } else {
        row![
            container(duo_card).width(Length::FillPortion(6)),
            container(persona_card).width(Length::FillPortion(4)),
        ]
        .spacing(16)
        .into()
    }
}

fn view_hourly_rhythm_card<'a>(s: &RecapSummary, accent: Color) -> Element<'a, Message> {
    let rhythm_tint = Color::from_rgb(0.28, 0.56, 0.98);
    container(
        column![
            row![
                column![
                    text("24-Hour Listening Rhythm")
                        .font(DISPLAY_BOLD)
                        .size(16)
                        .color(TEXT_PRIMARY),
                    text(format!("Most active around {:02}:00", s.peak_hour))
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(2)
                .width(Length::Fill),
                pill_badge(
                    s.peak_window_label.clone(),
                    Color::from_rgba(accent.r, accent.g, accent.b, 0.18),
                    Color::from_rgba(accent.r, accent.g, accent.b, 0.34),
                    accent,
                ),
            ]
            .align_y(Alignment::Center),
            hourly_rhythm_canvas(s.hourly_minutes, s.peak_hour, accent, 1.0, 112.0),
            row![
                text("12a")
                    .font(FONT_MEDIUM)
                    .size(10.5)
                    .color(TEXT_TERTIARY),
                Space::new().width(Length::Fill),
                text("6a").font(FONT_MEDIUM).size(10.5).color(TEXT_TERTIARY),
                Space::new().width(Length::Fill),
                text("12p")
                    .font(FONT_MEDIUM)
                    .size(10.5)
                    .color(TEXT_TERTIARY),
                Space::new().width(Length::Fill),
                text("6p").font(FONT_MEDIUM).size(10.5).color(TEXT_TERTIARY),
                Space::new().width(Length::Fill),
                text("11p")
                    .font(FONT_MEDIUM)
                    .size(10.5)
                    .color(TEXT_TERTIARY),
            ]
            .width(Length::Fill),
        ]
        .spacing(12),
    )
    .padding([18, 20])
    .width(Length::Fill)
    .style(move |_| editorial_card_style(rhythm_tint, 0.12, 22.0))
    .into()
}

fn view_monthly_timeline<'a>(s: &RecapSummary, accent: Color) -> Element<'a, Message> {
    if s.monthly_buckets.is_empty() {
        return container(
            column![
                text("Monthly Listening Skyline")
                    .font(DISPLAY_BOLD)
                    .size(16)
                    .color(TEXT_PRIMARY),
                text(
                    "Monthly breakdown appears once dated listening history spans multiple months."
                )
                .font(FONT_REGULAR)
                .size(12.5)
                .color(TEXT_SECONDARY),
            ]
            .spacing(8),
        )
        .padding([18, 20])
        .width(Length::Fill)
        .style(move |_| editorial_card_style(accent, 0.12, 22.0))
        .into();
    }

    let max_ms = s
        .monthly_buckets
        .iter()
        .map(|b| b.play_time_ms)
        .max()
        .unwrap_or(1)
        .max(1);
    let best_month = s
        .monthly_buckets
        .iter()
        .max_by_key(|b| b.play_time_ms)
        .filter(|b| b.play_time_ms > 0);

    let mut bars = Row::new().spacing(8).align_y(Alignment::End);
    for b in &s.monthly_buckets {
        let ratio = (b.play_time_ms as f32 / max_ms as f32).clamp(0.0, 1.0);
        let bar_h = if b.play_time_ms > 0 {
            (86.0 * ratio).max(10.0)
        } else {
            5.0
        };
        let mins = b.play_time_ms / 60_000;
        let is_peak = best_month.is_some_and(|bm| bm.year == b.year && bm.month == b.month);
        let fill_col = if b.play_time_ms == 0 {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        } else if is_peak {
            accent
        } else {
            Color::from_rgba(accent.r, accent.g, accent.b, 0.56)
        };
        bars = bars.push(
            button(
                column![
                    text(if mins > 0 {
                        format!("{mins}m")
                    } else {
                        String::new()
                    })
                    .font(FONT_MEDIUM)
                    .size(10)
                    .color(if is_peak { Color::WHITE } else { TEXT_TERTIARY }),
                    container(
                        Space::new()
                            .width(Length::Fill)
                            .height(Length::Fixed(bar_h))
                    )
                    .width(Length::Fixed(26.0))
                    .style(move |_| container::Style {
                        background: Some(Background::Color(fill_col)),
                        border: Border {
                            color: if is_peak {
                                Color::from_rgba(1.0, 1.0, 1.0, 0.45)
                            } else {
                                Color::TRANSPARENT
                            },
                            width: if is_peak { 1.0 } else { 0.0 },
                            radius: Radius::from(8.0),
                        },
                        ..Default::default()
                    }),
                    text(b.label.clone())
                        .font(FONT_SEMIBOLD)
                        .size(11)
                        .color(if is_peak {
                            Color::WHITE
                        } else {
                            TEXT_SECONDARY
                        }),
                ]
                .spacing(4)
                .align_x(Alignment::Center),
            )
            .padding([4, 2])
            .style(|_, st| theme::row_btn_style(false, st))
            .on_press(Message::SetRecapPeriod(RecapPeriod::Month {
                year: b.year,
                month: b.month,
            })),
        );
    }

    let heading_extra = best_month
        .map(|bm| {
            format!(
                "Peak: {} ({})",
                bm.label,
                format_minutes_only(bm.play_time_ms)
            )
        })
        .unwrap_or_else(|| "Click a month".to_string());

    container(
        column![
            row![
                text("Monthly Listening Skyline")
                    .font(DISPLAY_BOLD)
                    .size(16)
                    .color(TEXT_PRIMARY)
                    .width(Length::Fill),
                pill_badge(
                    heading_extra,
                    Color::from_rgba(accent.r, accent.g, accent.b, 0.16),
                    Color::from_rgba(accent.r, accent.g, accent.b, 0.30),
                    accent,
                ),
            ]
            .align_y(Alignment::Center),
            super::views_browse::horizontal_drag_scrollable(bars),
        ]
        .spacing(12),
    )
    .padding([18, 20])
    .width(Length::Fill)
    .style(move |_| editorial_card_style(accent, 0.12, 22.0))
    .into()
}

fn view_top_artists_card<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
) -> Element<'a, Message> {
    let mut list = Column::new().spacing(10).push(
        row![
            text("Top Artists")
                .font(DISPLAY_BOLD)
                .size(17)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
            text(format!("{} artists", s.unique_artists))
                .font(FONT_MEDIUM)
                .size(12)
                .color(TEXT_TERTIARY),
        ]
        .align_y(Alignment::Center),
    );
    if s.top_artists.is_empty() {
        list = list.push(
            text("No artists in this period yet.")
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        );
    } else {
        if let Some(hero) = s.top_artists.first() {
            let bar_w = ((hero.share_pct as f32).clamp(10.0, 100.0) / 100.0 * 160.0).max(24.0);
            list = list.push(
                container(
                    row![
                        artwork_box(
                            app,
                            app.recap_artist_avatar_url(&hero.name, hero.artwork_url.as_deref()),
                            54.0,
                            999.0,
                            Icon::Person
                        ),
                        column![
                            row![
                                text("#1 ARTIST").font(DISPLAY_BOLD).size(10).color(accent),
                                Space::new().width(Length::Fill),
                                text(format!("{}% share", hero.share_pct))
                                    .font(FONT_BOLD)
                                    .size(11.5)
                                    .color(accent),
                            ]
                            .width(Length::Fill),
                            text(hero.name.clone())
                                .font(DISPLAY_BOLD)
                                .size(16)
                                .color(Color::WHITE),
                            text(format!(
                                "{} • {} plays",
                                format_minutes_only(hero.play_time_ms),
                                hero.play_count
                            ))
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                            container(
                                container(Space::new().width(Length::Fixed(bar_w)).height(5.0))
                                    .style(move |_| container::Style {
                                        background: Some(Background::Color(accent)),
                                        border: Border {
                                            radius: Radius::from(999.0),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                            )
                            .width(Length::Fill)
                            .height(5.0)
                            .style(|_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(
                                    1.0, 1.0, 1.0, 0.10,
                                ))),
                                border: Border {
                                    radius: Radius::from(999.0),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([12, 14])
                .width(Length::Fill)
                .style(move |_| {
                    tinted_surface_style(
                        Color::from_rgba(accent.r, accent.g, accent.b, 0.18),
                        Color::from_rgba(1.0, 1.0, 1.0, 0.04),
                        Color::from_rgba(accent.r, accent.g, accent.b, 0.28),
                        16.0,
                    )
                }),
            );
        }

        for (idx, art) in s.top_artists.iter().enumerate().skip(1).take(7) {
            let pct_w = ((art.share_pct as f32).max(5.0) / 100.0 * 92.0).min(92.0);
            list = list.push(
                row![
                    text(format!("{}", idx + 1))
                        .font(DISPLAY_BOLD)
                        .size(13)
                        .color(TEXT_TERTIARY)
                        .width(Length::Fixed(22.0)),
                    artwork_box(
                        app,
                        app.recap_artist_avatar_url(&art.name, art.artwork_url.as_deref()),
                        38.0,
                        999.0,
                        Icon::Person
                    ),
                    column![
                        text(art.name.clone())
                            .font(FONT_SEMIBOLD)
                            .size(13.5)
                            .color(TEXT_PRIMARY),
                        text(format!(
                            "{} • {} plays",
                            format_minutes_only(art.play_time_ms),
                            art.play_count
                        ))
                        .font(FONT_REGULAR)
                        .size(11.5)
                        .color(TEXT_SECONDARY),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    column![
                        text(format!("{}%", art.share_pct))
                            .font(FONT_SEMIBOLD)
                            .size(11)
                            .color(TEXT_SECONDARY),
                        container(Space::new().width(Length::Fixed(pct_w)).height(5.0)).style(
                            move |_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(
                                    accent.r, accent.g, accent.b, 0.80,
                                ))),
                                border: Border {
                                    radius: Radius::from(999.0),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        ),
                    ]
                    .spacing(3)
                    .align_x(Alignment::End),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }
    }
    container(list)
        .padding([18, 20])
        .width(Length::Fill)
        .style(move |_| editorial_card_style(accent, 0.12, 22.0))
        .into()
}

fn view_top_albums_card<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
) -> Element<'a, Message> {
    let mut col = Column::new().spacing(12).push(
        row![
            text("Top 5 Albums & Heavy Rotation")
                .font(DISPLAY_BOLD)
                .size(17)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
            text("Matched to your queue")
                .font(FONT_MEDIUM)
                .size(12)
                .color(TEXT_TERTIARY),
        ]
        .align_y(Alignment::Center),
    );
    if s.top_albums.is_empty() {
        col = col.push(
            text("Album artwork gallery fills automatically as you listen to album tracks.")
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        );
    } else {
        for (rank_i, alb) in s.top_albums.iter().take(5).enumerate() {
            let is_top = rank_i == 0;
            col = col.push(
                container(
                    row![
                        pill_badge(
                            format!("#{}", rank_i + 1),
                            if is_top {
                                accent
                            } else {
                                Color::from_rgba(1.0, 1.0, 1.0, 0.10)
                            },
                            Color::from_rgba(1.0, 1.0, 1.0, 0.16),
                            if is_top {
                                Color::from_rgb(0.05, 0.05, 0.08)
                            } else {
                                Color::WHITE
                            },
                        ),
                        artwork_box(
                            app,
                            alb.artwork_url.as_deref(),
                            if is_top { 62.0 } else { 48.0 },
                            11.0,
                            Icon::Album
                        ),
                        column![
                            text(truncate_chars(&alb.title, 28))
                                .font(if is_top { DISPLAY_BOLD } else { FONT_SEMIBOLD })
                                .size(if is_top { 15.0 } else { 13.5 })
                                .color(TEXT_PRIMARY),
                            clickable_artist_text(
                                truncate_chars(&alb.artist, 26),
                                None,
                                12.0,
                                TEXT_SECONDARY,
                            ),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        column![
                            text(format_minutes_only(alb.play_time_ms))
                                .font(FONT_SEMIBOLD)
                                .size(12)
                                .color(accent),
                            text(format!(
                                "{} {} • {} plays",
                                alb.unique_tracks,
                                if alb.unique_tracks == 1 {
                                    "track"
                                } else {
                                    "tracks"
                                },
                                alb.play_count
                            ))
                            .font(FONT_REGULAR)
                            .size(11)
                            .color(TEXT_TERTIARY),
                        ]
                        .spacing(2)
                        .align_x(Alignment::End),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([9, 12])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(if is_top {
                        Color::from_rgba(accent.r, accent.g, accent.b, 0.14)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.05)
                    })),
                    border: Border {
                        color: if is_top {
                            Color::from_rgba(accent.r, accent.g, accent.b, 0.36)
                        } else {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
                        },
                        width: 1.0,
                        radius: Radius::from(14.0),
                    },
                    ..Default::default()
                }),
            );
        }
    }
    let alb_tint = Color::from_rgb(0.18, 0.72, 0.86);
    container(col)
        .padding([18, 20])
        .width(Length::Fill)
        .style(move |_| editorial_card_style(alb_tint, 0.12, 22.0))
        .into()
}

fn view_top_songs_card<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    compact: bool,
) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let tracks_queue: Vec<_> = s.top_tracks.iter().map(|st| st.track.clone()).collect();
    let max_plays = s
        .top_tracks
        .first()
        .map(|t| t.play_count)
        .unwrap_or(1)
        .max(1) as f32;

    let mut col = Column::new().spacing(14).push(
        row![
            column![
                text(format!("Top Songs ({})", s.top_tracks.len()))
                    .font(DISPLAY_BOLD)
                    .size(18)
                    .color(TEXT_PRIMARY),
                text("Tap any track to jump straight back into that moment")
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(2)
            .width(Length::Fill),
            button(
                row![
                    icon_svg(Icon::Play, 13.0, Color::from_rgb(0.06, 0.06, 0.07)),
                    text("Play Top 50")
                        .font(FONT_BOLD)
                        .size(12.5)
                        .color(Color::from_rgb(0.06, 0.06, 0.07)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([8, 16])
            .style(|_, st| theme::dialog_pill_btn(true, st))
            .on_press(Message::PlayQueueList(tracks_queue.clone(), 0)),
        ]
        .align_y(Alignment::Center),
    );

    // Top 3 Podium Cards
    let podium_count = s.top_tracks.len().min(3);
    if podium_count > 0 {
        let mut podium_row = Row::new().spacing(12).width(Length::Fill);
        let mut podium_col = Column::new().spacing(10).width(Length::Fill);
        for (idx, item) in s.top_tracks.iter().take(3).enumerate() {
            let q_ctx = tracks_queue.clone();
            let is_first = idx == 0;
            let card_btn = button(
                row![
                    artwork_box(
                        app,
                        item.track.artwork_url.as_deref(),
                        62.0,
                        12.0,
                        Icon::MusicNote
                    ),
                    column![
                        text(format!("#{}", idx + 1))
                            .font(DISPLAY_BOLD)
                            .size(12)
                            .color(if is_first { accent } else { TEXT_SECONDARY }),
                        text(truncate_chars(&item.track.title, 22))
                            .font(FONT_BOLD)
                            .size(14.5)
                            .color(TEXT_PRIMARY),
                        clickable_artist_text(
                            truncate_chars(&item.track.artist, 22),
                            Some(item.track.clone()),
                            12.0,
                            TEXT_SECONDARY,
                        ),
                        text(format!(
                            "{}× • {}",
                            item.play_count,
                            format_minutes_only(item.play_time_ms)
                        ))
                        .font(FONT_SEMIBOLD)
                        .size(11.5)
                        .color(accent),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([12, 14])
            .width(Length::Fill)
            .style(move |_, st| {
                let mut b = theme::row_btn_style(is_first, st);
                b.border = Border {
                    color: if is_first {
                        Color::from_rgba(accent.r, accent.g, accent.b, 0.42)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.10)
                    },
                    width: 1.0,
                    radius: Radius::from(16.0),
                };
                b
            })
            .on_press(Message::PlayQueueList(q_ctx, idx));

            if compact {
                podium_col = podium_col.push(card_btn);
            } else {
                podium_row = podium_row.push(container(card_btn).width(Length::FillPortion(1)));
            }
        }
        col = col.push(if compact {
            Element::from(podium_col)
        } else {
            Element::from(podium_row)
        });
    }

    // Ranked #4..#50 Rows with proportional play bars
    let mut rows_col = Column::new().spacing(4);
    for (idx, item) in s.top_tracks.iter().enumerate().skip(3) {
        let is_cur = app
            .current_track
            .as_ref()
            .is_some_and(|ct| ct.id == item.track.id);
        let q_ctx = tracks_queue.clone();
        let bar_w = ((item.play_count as f32 / max_plays) * 86.0).clamp(8.0, 86.0);
        rows_col = rows_col.push(
            button(
                row![
                    text(format!("{}", idx + 1))
                        .font(DISPLAY_BOLD)
                        .size(13)
                        .color(TEXT_TERTIARY)
                        .width(Length::Fixed(28.0)),
                    artwork_box(
                        app,
                        item.track.artwork_url.as_deref(),
                        40.0,
                        8.0,
                        Icon::MusicNote
                    ),
                    column![
                        text(item.track.title.clone())
                            .font(FONT_SEMIBOLD)
                            .size(13.5)
                            .color(if is_cur { accent } else { TEXT_PRIMARY }),
                        clickable_artist_text(
                            item.track.artist.clone(),
                            Some(item.track.clone()),
                            12.0,
                            TEXT_SECONDARY,
                        ),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    column![
                        text(format!(
                            "{}× • {}",
                            item.play_count,
                            format_minutes_only(item.play_time_ms)
                        ))
                        .font(FONT_MEDIUM)
                        .size(11.5)
                        .color(TEXT_SECONDARY),
                        container(Space::new().width(Length::Fixed(bar_w)).height(4.0)).style(
                            move |_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(
                                    accent.r, accent.g, accent.b, 0.72,
                                ))),
                                border: Border {
                                    radius: Radius::from(999.0),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        ),
                    ]
                    .spacing(4)
                    .align_x(Alignment::End),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(move |_, st| theme::row_btn_style(is_cur, st))
            .on_press(Message::PlayQueueList(q_ctx, idx)),
        );
    }
    if s.top_tracks.len() > 3 {
        col = col.push(rows_col);
    }

    container(col)
        .padding([18, 20])
        .width(Length::Fill)
        .style(move |_| editorial_card_style(accent, 0.12, 22.0))
        .into()
}

fn view_share_studio_card<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
    compact: bool,
) -> Element<'a, Message> {
    let theme_params = CosmicStorySlideParams::for_card_theme(app.recap_card_theme);
    let pal_acc = theme_params.accent_color();
    let cover_url = s
        .top_tracks
        .first()
        .and_then(|t| t.track.artwork_url.as_deref())
        .or_else(|| {
            s.top_artists
                .first()
                .and_then(|a| app.recap_artist_avatar_url(&a.name, a.artwork_url.as_deref()))
        });

    let mut top_songs_preview = Column::new().spacing(4);
    for (idx, st) in s.top_tracks.iter().take(3).enumerate() {
        top_songs_preview = top_songs_preview.push(
            text(format!(
                "{}. {}",
                idx + 1,
                truncate_chars(&st.track.title, 26)
            ))
            .font(STORY_BODY_BOLD)
            .size(12.5)
            .color(Color::WHITE),
        );
    }

    let poster_fg = container(
        column![
            row![
                text("RECORD LABS RECAP")
                    .font(STORY_MONO_BOLD)
                    .size(10)
                    .color(pal_acc)
                    .width(Length::Fill),
                text(s.period.label().to_uppercase())
                    .font(STORY_MONO)
                    .size(10)
                    .color(Color::from_rgba(0.86, 0.89, 0.94, 0.82)),
            ],
            row![
                artwork_box(app, cover_url, 60.0, 10.0, Icon::VinylDisc),
                column![
                    text(format_minutes_only(s.total_play_time_ms))
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(26)
                        .color(Color::WHITE),
                    text(format!(
                        "{} plays • {}d streak",
                        s.total_plays, s.longest_streak_days
                    ))
                    .font(STORY_BODY_REGULAR)
                    .size(11.5)
                    .color(Color::from_rgba(0.86, 0.89, 0.94, 0.82)),
                ]
                .spacing(2),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            container(top_songs_preview)
                .padding([8, 11])
                .width(Length::Fill)
                .style(|_| story_smoked_glass_style(12.0, 0.82)),
            row![
                container(
                    text(format!("{} • {}", s.persona.title, s.music_mbti.code))
                        .font(STORY_MONO)
                        .size(10.5)
                        .color(pal_acc),
                )
                .padding([4, 10])
                .style(move |_| story_smoked_glass_style(999.0, 0.88)),
                Space::new().width(Length::Fill),
                story_brand_lockup(18.0, Color::WHITE),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(12),
    )
    .padding(16)
    .width(Length::Fill);

    let mini_poster = container(
        stack![
            shader(CosmicStoryBackdrop {
                params: theme_params,
                time_secs: app.ambient_time_secs,
                alpha: 1.0,
            })
            .width(Length::Fill)
            .height(Length::Fill),
            poster_fg,
        ]
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .clip(true)
    .style(move |_| container::Style {
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            width: 1.0,
            radius: Radius::from(18.0),
        },
        ..Default::default()
    });

    let mut theme_row = Row::new().spacing(8);
    for (idx, theme_pal) in CARD_THEMES.iter().enumerate() {
        let active = app.recap_card_theme % CARD_THEMES.len() == idx;
        let dot = Color::from_rgb(
            theme_pal.accent[0],
            theme_pal.accent[1],
            theme_pal.accent[2],
        );
        theme_row = theme_row.push(
            button(
                row![
                    container(Space::new().width(10).height(10)).style(move |_| container::Style {
                        background: Some(Background::Color(dot)),
                        border: Border {
                            radius: Radius::from(999.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    text(CARD_THEME_NAMES[idx])
                        .font(FONT_SEMIBOLD)
                        .size(11.5)
                        .color(if active { Color::WHITE } else { TEXT_SECONDARY }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 11])
            .style(move |_, st| {
                let mut b = theme::glass_pill_btn(active, Some(dot), st);
                if active {
                    b.border = Border {
                        color: dot,
                        width: 1.4,
                        radius: Radius::from(999.0),
                    };
                }
                b
            })
            .on_press(Message::SetRecapCardTheme(idx)),
        );
    }
    let theme_row = theme_row.wrap();

    let controls_col = column![
        text("SHAREABLE POSTER STUDIO")
            .font(DISPLAY_BOLD)
            .size(11)
            .color(accent),
        text("Pick a color mood & export crisp 1080p cards")
            .font(DISPLAY_BOLD)
            .size(18)
            .color(TEXT_PRIMARY),
        theme_row,
        row![
            button(
                row![
                    icon_svg(Icon::Share, 14.0, Color::from_rgb(0.06, 0.06, 0.07)),
                    text("Export Story PNG (9:16)")
                        .font(FONT_BOLD)
                        .size(12.5)
                        .color(Color::from_rgb(0.06, 0.06, 0.07)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([10, 16])
            .style(|_, st| theme::dialog_pill_btn(true, st))
            .on_press(Message::OpenRecapExportPicker {
                format: RecapCardFormat::Story9x16,
                default_target: RecapExportTarget::CompleteSummary,
            }),
            button(
                text("Export Square PNG (1:1)")
                    .font(FONT_SEMIBOLD)
                    .size(12.5)
                    .color(TEXT_PRIMARY),
            )
            .padding([10, 15])
            .style(|_, st| theme::glass_pill_btn(false, None, st))
            .on_press(Message::OpenRecapExportPicker {
                format: RecapCardFormat::Square1x1,
                default_target: RecapExportTarget::CompleteSummary,
            }),
        ]
        .spacing(10)
        .wrap(),
    ]
    .spacing(12)
    .width(Length::Fill);

    container(if compact {
        Element::from(column![mini_poster, controls_col].spacing(16))
    } else {
        Element::from(
            row![
                container(mini_poster).width(Length::FillPortion(4)),
                container(controls_col).width(Length::FillPortion(6)),
            ]
            .spacing(22)
            .align_y(Alignment::Center),
        )
    })
    .padding([18, 20])
    .width(Length::Fill)
    .style(move |_| editorial_card_style(pal_acc, 0.14, 22.0))
    .into()
}

fn view_sync_tools_footer<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
) -> Element<'a, Message> {
    let note = if s.has_estimated_ytm {
        format!(
            "{} Record Labs + {} YouTube Music plays (includes estimated YTM durations)",
            s.record_labs_events, s.ytm_events
        )
    } else {
        format!(
            "{} Record Labs + {} YouTube Music plays synced automatically",
            s.record_labs_events, s.ytm_events
        )
    };
    container(
        row![
            column![
                text("Data Sources & Cross-Device Sync")
                    .font(FONT_SEMIBOLD)
                    .size(13.5)
                    .color(TEXT_PRIMARY),
                text(note).font(FONT_REGULAR).size(12).color(TEXT_SECONDARY),
            ]
            .spacing(2)
            .width(Length::Fill),
            row![
                button(
                    row![
                        icon_svg(Icon::Sync, 14.0, TEXT_PRIMARY),
                        text(if app.recap_syncing_ytm {
                            "Syncing YTM…"
                        } else {
                            "Sync YTM History"
                        })
                        .font(FONT_MEDIUM)
                        .size(12)
                        .color(TEXT_PRIMARY),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .padding([8, 12])
                .style(|_, st| theme::glass_pill_btn(false, None, st))
                .on_press(Message::SyncRecapYtmHistory),
                button(
                    row![
                        icon_svg(Icon::Folder, 14.0, TEXT_PRIMARY),
                        text("Merge KMP Backup (.zip)")
                            .font(FONT_MEDIUM)
                            .size(12)
                            .color(TEXT_PRIMARY),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .padding([8, 12])
                .style(|_, st| theme::glass_pill_btn(false, None, st))
                .on_press(Message::PickAndMergeKmpBackup),
                button(
                    text("Import Takeout (.json)")
                        .font(FONT_MEDIUM)
                        .size(12)
                        .color(TEXT_PRIMARY),
                )
                .padding([8, 12])
                .style(|_, st| theme::glass_pill_btn(false, None, st))
                .on_press(Message::PickAndImportTakeout),
            ]
            .spacing(8)
            .wrap(),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .wrap(),
    )
    .padding([14, 18])
    .width(Length::Fill)
    .style(move |_| editorial_card_style(accent, 0.08, 18.0))
    .into()
}

// ---------------------------------------------------------------------------
// 3. Full-Screen 13-Page Morphing Editorial Story Overlay
// ---------------------------------------------------------------------------

const DONUT_PALETTE: [Color; 5] = [
    Color::from_rgb(0.220, 0.741, 0.973), // #38BDF8 Sky Prism
    Color::from_rgb(0.984, 0.573, 0.235), // #FB923C Ember Coral
    Color::from_rgb(0.204, 0.827, 0.600), // #34D399 Emerald
    Color::from_rgb(0.769, 0.710, 0.992), // #C4B5FD Lavender
    Color::from_rgb(0.984, 0.749, 0.141), // #FBBF24 Amber
];

fn dark_glass_style_alpha(
    _tint: Color,
    border_alpha: f32,
    radius: f32,
    alpha: f32,
) -> container::Style {
    let a = alpha.clamp(0.0, 1.0);
    container::Style {
        background: Some(Background::Color(Color::from_rgba(
            0.078,
            0.090,
            0.125,
            0.72 * a, // #141720 exact Stitch smoked-glass
        ))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, border_alpha.min(0.14) * a),
            width: 1.0,
            radius: Radius::from(radius),
        },
        ..Default::default()
    }
}

#[derive(Clone, Copy)]
struct StageCurves {
    top_spine: [[f32; 2]; 4],
    top_w: [f32; 2],
    top_bulge: f32,
    bot_spine: [[f32; 2]; 4],
    bot_w: [f32; 2],
    bot_bulge: f32,
    glow_a: [f32; 2],
    glow_b: [f32; 2],
}

fn curves_for_slide(slide: usize) -> StageCurves {
    match slide {
        // 01 Cover: sweeping right S-ribbon + lush bottom magenta sweep
        0 => StageCurves {
            top_spine: [[0.54, -0.10], [0.64, 0.34], [0.98, 0.30], [0.96, 0.78]],
            top_w: [54.0, 74.0],
            top_bulge: 26.0,
            bot_spine: [[-0.08, 0.90], [0.28, 0.68], [0.66, 1.06], [1.08, 0.84]],
            bot_w: [56.0, 78.0],
            bot_bulge: 22.0,
            glow_a: [0.88, 0.16],
            glow_b: [0.16, 0.88],
        },
        // 02 Listening Time: sweeping overhead arc cradling the clock
        1 => StageCurves {
            top_spine: [[0.18, -0.10], [0.58, 0.08], [0.94, 0.24], [1.08, 0.56]],
            top_w: [48.0, 68.0],
            top_bulge: 24.0,
            bot_spine: [[0.42, 1.12], [0.66, 0.90], [0.88, 0.96], [1.10, 0.68]],
            bot_w: [44.0, 62.0],
            bot_bulge: 18.0,
            glow_a: [0.76, 0.28],
            glow_b: [0.30, 0.82],
        },
        // 03 Top Songs: rising magenta diagonal + bottom-left wave
        2 => StageCurves {
            top_spine: [[0.62, -0.08], [0.84, 0.16], [0.74, 0.48], [1.08, 0.62]],
            top_w: [58.0, 82.0],
            top_bulge: 30.0,
            bot_spine: [[-0.08, 0.76], [0.22, 0.94], [0.58, 0.82], [0.96, 1.12]],
            bot_w: [46.0, 64.0],
            bot_bulge: 22.0,
            glow_a: [0.84, 0.42],
            glow_b: [0.18, 0.72],
        },
        // 04 Top Artists: orbital left crest + right stage halo ribbon
        3 => StageCurves {
            top_spine: [[-0.08, 0.18], [0.22, -0.06], [0.62, 0.12], [1.06, -0.04]],
            top_w: [52.0, 66.0],
            top_bulge: 24.0,
            bot_spine: [[0.54, 1.12], [0.84, 0.84], [0.78, 0.44], [1.10, 0.28]],
            bot_w: [54.0, 76.0],
            bot_bulge: 28.0,
            glow_a: [0.22, 0.36],
            glow_b: [0.86, 0.64],
        },
        // 05 Top Albums: inverted deep showcase ribbon across bottom + top-right notch
        4 => StageCurves {
            top_spine: [[0.72, -0.10], [0.96, 0.10], [0.92, 0.36], [1.10, 0.48]],
            top_w: [44.0, 60.0],
            top_bulge: 20.0,
            bot_spine: [[-0.08, 0.96], [0.30, 1.06], [0.72, 0.76], [1.08, 0.92]],
            bot_w: [62.0, 84.0],
            bot_bulge: 30.0,
            glow_a: [0.26, 0.76],
            glow_b: [0.88, 0.22],
        },
        // 06 Genre Breakdown: warm amber-peach top-right crest + magenta bottom-right fold
        5 => StageCurves {
            top_spine: [[0.58, -0.08], [0.76, 0.24], [0.98, 0.26], [1.08, 0.12]],
            top_w: [56.0, 78.0],
            top_bulge: 32.0,
            bot_spine: [[0.62, 1.12], [0.84, 0.90], [0.96, 0.70], [1.10, 0.54]],
            bot_w: [50.0, 64.0],
            bot_bulge: 24.0,
            glow_a: [0.86, 0.20],
            glow_b: [0.28, 0.54],
        },
        // 07 Listening Activity: right-side magenta bottom wave (plus starburst)
        6 => StageCurves {
            top_spine: [[0.76, -0.06], [0.94, 0.12], [1.02, 0.28], [1.08, 0.46]],
            top_w: [42.0, 58.0],
            top_bulge: 20.0,
            bot_spine: [[0.46, 1.10], [0.72, 0.88], [0.92, 0.98], [1.10, 0.76]],
            bot_w: [52.0, 72.0],
            bot_bulge: 26.0,
            glow_a: [0.90, 0.14],
            glow_b: [0.76, 0.86],
        },
        // 08 MBTI: bold top-right to mid-right acid-lime crest + bottom fold
        7 => StageCurves {
            top_spine: [[0.62, -0.10], [0.82, 0.20], [1.02, 0.34], [1.08, 0.62]],
            top_w: [60.0, 86.0],
            top_bulge: 32.0,
            bot_spine: [[0.34, 1.12], [0.66, 0.92], [0.88, 0.78], [1.08, 0.92]],
            bot_w: [48.0, 66.0],
            bot_bulge: 24.0,
            glow_a: [0.84, 0.24],
            glow_b: [0.22, 0.80],
        },
        // 09 Mood Breakdown: wide emerald-lime ribbon sweeping diagonally left->right
        8 => StageCurves {
            top_spine: [[-0.08, 0.14], [0.26, -0.06], [0.64, 0.20], [1.08, 0.08]],
            top_w: [50.0, 72.0],
            top_bulge: 26.0,
            bot_spine: [[0.52, 1.12], [0.74, 0.82], [0.98, 0.62], [1.10, 0.38]],
            bot_w: [56.0, 76.0],
            bot_bulge: 28.0,
            glow_a: [0.24, 0.44],
            glow_b: [0.88, 0.72],
        },
        // 10 Listening Trends: soaring chart-crest wave across upper-right & bottom-left
        9 => StageCurves {
            top_spine: [[0.42, -0.08], [0.68, 0.14], [0.92, 0.08], [1.08, 0.30]],
            top_w: [46.0, 68.0],
            top_bulge: 24.0,
            bot_spine: [[-0.08, 0.88], [0.24, 1.06], [0.62, 0.84], [1.08, 1.04]],
            bot_w: [58.0, 80.0],
            bot_bulge: 28.0,
            glow_a: [0.66, 0.18],
            glow_b: [0.20, 0.86],
        },
        // 11 Your Vibe: symmetrical luminous lavender-violet sweeps framing centered word
        10 => StageCurves {
            top_spine: [[0.56, -0.08], [0.78, 0.22], [1.00, 0.18], [1.08, 0.42]],
            top_w: [56.0, 76.0],
            top_bulge: 26.0,
            bot_spine: [[-0.06, 0.94], [0.34, 0.78], [0.74, 1.04], [1.08, 0.82]],
            bot_w: [54.0, 74.0],
            bot_bulge: 26.0,
            glow_a: [0.82, 0.22],
            glow_b: [0.50, 0.76],
        },
        // 12 Listening Facts: bold coral-pink shapes flanking right cards
        11 => StageCurves {
            top_spine: [[0.68, -0.08], [0.92, 0.16], [0.84, 0.38], [1.08, 0.30]],
            top_w: [62.0, 84.0],
            top_bulge: 34.0,
            bot_spine: [[0.58, 1.12], [0.84, 0.94], [0.96, 0.70], [1.08, 0.62]],
            bot_w: [54.0, 72.0],
            bot_bulge: 28.0,
            glow_a: [0.88, 0.26],
            glow_b: [0.18, 0.42],
        },
        // 13 Outro: poetic multi-ribbon magenta-violet closing waves
        _ => StageCurves {
            top_spine: [[0.44, -0.08], [0.72, 0.24], [0.96, 0.14], [1.08, 0.40]],
            top_w: [54.0, 74.0],
            top_bulge: 26.0,
            bot_spine: [[-0.08, 0.94], [0.34, 0.70], [0.68, 1.04], [1.08, 0.74]],
            bot_w: [56.0, 78.0],
            bot_bulge: 24.0,
            glow_a: [0.78, 0.18],
            glow_b: [0.28, 0.84],
        },
    }
}

fn draw_four_point_star(frame: &mut Frame, center: Point, outer_r: f32, color: Color) {
    let inner_r = outer_r * 0.26;
    let p = Path::new(|b| {
        for idx in 0..8 {
            let angle = (idx as f32) * std::f32::consts::FRAC_PI_4 - std::f32::consts::FRAC_PI_2;
            let rad = if idx % 2 == 0 { outer_r } else { inner_r };
            let pt = Point::new(center.x + rad * angle.cos(), center.y + rad * angle.sin());
            if idx == 0 {
                b.move_to(pt);
            } else {
                b.line_to(pt);
            }
        }
        b.close();
    });
    frame.fill(&p, color);
}

fn draw_soft_radial_glow(
    frame: &mut Frame,
    center: Point,
    max_r: f32,
    col: Color,
    peak_alpha: f32,
) {
    let steps = 7usize;
    for i in 0..steps {
        let frac = 1.0 - (i as f32 / steps as f32);
        let rad = max_r * frac;
        let alpha = (peak_alpha / steps as f32) * (1.25 - frac * 0.45);
        frame.fill(
            &Path::circle(center, rad),
            Color::from_rgba(col.r, col.g, col.b, alpha.clamp(0.0, 1.0)),
        );
    }
}

#[inline]
fn cubic_pt(pts: [Point; 4], t: f32) -> Point {
    let u = 1.0 - t;
    let b0 = u * u * u;
    let b1 = 3.0 * u * u * t;
    let b2 = 3.0 * u * t * t;
    let b3 = t * t * t;
    Point::new(
        b0 * pts[0].x + b1 * pts[1].x + b2 * pts[2].x + b3 * pts[3].x,
        b0 * pts[0].y + b1 * pts[1].y + b2 * pts[2].y + b3 * pts[3].y,
    )
}

#[inline]
fn cubic_normal(pts: [Point; 4], t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let dx = 3.0 * u * u * (pts[1].x - pts[0].x)
        + 6.0 * u * t * (pts[2].x - pts[1].x)
        + 3.0 * t * t * (pts[3].x - pts[2].x);
    let dy = 3.0 * u * u * (pts[1].y - pts[0].y)
        + 6.0 * u * t * (pts[2].y - pts[1].y)
        + 3.0 * t * t * (pts[3].y - pts[2].y);
    let len = dx.hypot(dy).max(0.001);
    (-dy / len, dx / len)
}

#[allow(clippy::too_many_arguments)]
fn draw_filled_liquid_ribbon(
    frame: &mut Frame,
    spine: [Point; 4],
    widths: [f32; 2],
    bulge: f32,
    col_start: Color,
    col_mid: Color,
    col_end: Color,
    opacity: f32,
) {
    const STEPS: usize = 28;
    let mut left_pts = [Point::ORIGIN; STEPS + 1];
    let mut right_pts = [Point::ORIGIN; STEPS + 1];

    for i in 0..=STEPS {
        let u = i as f32 / STEPS as f32;
        let pt = cubic_pt(spine, u);
        let (nx, ny) = cubic_normal(spine, u);
        let hw =
            (lerpf(widths[0], widths[1], u) + bulge * (u * std::f32::consts::PI).sin()).max(6.0);
        left_pts[i] = Point::new(pt.x + nx * hw, pt.y + ny * hw);
        right_pts[i] = Point::new(pt.x - nx * hw, pt.y - ny * hw);
    }

    let poly = Path::new(|b| {
        b.move_to(left_pts[0]);
        for pt in left_pts.iter().skip(1) {
            b.line_to(*pt);
        }
        for pt in right_pts.iter().rev() {
            b.line_to(*pt);
        }
        b.close();
    });

    // Subtle soft bloom halo under ribbon body
    let bloom = Path::new(|b| {
        b.move_to(spine[0]);
        b.bezier_curve_to(spine[1], spine[2], spine[3]);
    });
    frame.stroke(
        &bloom,
        Stroke::default()
            .with_color(Color::from_rgba(
                col_mid.r,
                col_mid.g,
                col_mid.b,
                0.15 * opacity,
            ))
            .with_width((widths[0].max(widths[1]) * 2.2 + bulge).max(40.0))
            .with_line_cap(canvas::LineCap::Round),
    );

    let grad = canvas_gradient::Linear::new(spine[0], spine[3])
        .add_stop(
            0.0,
            Color::from_rgba(col_start.r, col_start.g, col_start.b, opacity),
        )
        .add_stop(
            0.52,
            Color::from_rgba(col_mid.r, col_mid.g, col_mid.b, opacity),
        )
        .add_stop(
            1.0,
            Color::from_rgba(col_end.r, col_end.g, col_end.b, opacity),
        );
    frame.fill(&poly, grad);

    // Glossy specular glass highlight along upper edge
    let rim = Path::new(|b| {
        b.move_to(left_pts[0]);
        for pt in left_pts.iter().skip(1) {
            b.line_to(*pt);
        }
    });
    frame.stroke(
        &rim,
        Stroke::default()
            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.24 * opacity))
            .with_width(2.0)
            .with_line_cap(canvas::LineCap::Round),
    );
}

#[allow(dead_code)]
fn story_stage_liquid_canvas<'a>(
    prev_slide: usize,
    slide: usize,
    transition: f32,
    time_secs: f32,
    mbti_code: &str,
) -> Element<'a, Message> {
    #[derive(Default)]
    struct SwipeState {
        drag_start: Option<Point>,
        drag_current: Option<Point>,
    }

    struct StageLiquidProgram {
        prev_slide: usize,
        slide: usize,
        transition: f32,
        time_secs: f32,
        mbti_code: String,
    }

    #[allow(clippy::too_many_arguments)]
    fn mix_spine(
        a: [[f32; 2]; 4],
        b: [[f32; 2]; 4],
        t: f32,
        w: f32,
        h: f32,
        time: f32,
        phase: f32,
    ) -> [Point; 4] {
        let amp = w.min(h) * 0.032;
        let pt = |i: usize, sx: f32, sy: f32| {
            let fi = i as f32;
            let ox = (time * (0.58 + fi * 0.11) + phase + fi * 1.35).sin() * amp * sx;
            let oy = (time * (0.46 + fi * 0.09) + phase * 1.3 + fi * 1.10).cos() * amp * sy;
            Point::new(
                lerpf(a[i][0], b[i][0], t) * w + ox,
                lerpf(a[i][1], b[i][1], t) * h + oy,
            )
        };
        [
            pt(0, 0.55, 0.55),
            pt(1, 1.0, -0.95),
            pt(2, -1.0, 0.95),
            pt(3, 0.55, -0.55),
        ]
    }

    fn draw_morph_bridge(
        frame: &mut Frame,
        bounds: Rectangle,
        from: usize,
        to: usize,
        t: f32,
        prim: Color,
        pop: Color,
    ) {
        let bell = (t * std::f32::consts::PI).sin().clamp(0.0, 1.0).powf(1.25);
        if bell <= 0.03 {
            return;
        }
        let w = bounds.width;
        let h = bounds.height;
        let portrait = h > w * 1.05;
        let sc = (w.min(h) / 720.0).clamp(0.48, 1.25);
        let pair = (from.min(to), from.max(to));
        let alpha = bell * 0.42;

        match pair {
            (0, 1) => {
                let cx = if portrait {
                    w * 0.50
                } else {
                    lerpf(w * 0.78, w * 0.72, t)
                };
                let cy = if portrait {
                    lerpf(h * 0.34, h * 0.62, t)
                } else {
                    h * 0.50
                };
                let r = lerpf(164.0, 128.0, t) * sc;
                frame.stroke(
                    &Path::circle(Point::new(cx, cy), r),
                    Stroke::default()
                        .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha))
                        .with_width(lerpf(10.0, 3.5, t) * sc),
                );
            }
            (1, 2) => {
                for idx in 0..5 {
                    let fi = idx as f32;
                    let bw = if portrait {
                        lerpf(140.0 * sc, w * 0.76, t)
                    } else {
                        lerpf(160.0 * sc, w * 0.38, t)
                    };
                    let bh = 32.0 * sc;
                    let y = if portrait {
                        lerpf(h * 0.56, h * (0.38 + fi * 0.075), t)
                    } else {
                        lerpf(h * 0.50, h * (0.24 + fi * 0.13), t)
                    };
                    let x = if portrait {
                        w * 0.50 - bw * 0.5
                    } else {
                        lerpf(w * 0.62, w * 0.50, t)
                    };
                    frame.stroke(
                        &Path::rounded_rectangle(
                            Point::new(x, y - bh * 0.5),
                            Size::new(bw, bh),
                            (10.0 * sc).into(),
                        ),
                        Stroke::default()
                            .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha * 0.7))
                            .with_width(2.0 * sc),
                    );
                }
            }
            (2, 3) => {
                for idx in 0..5 {
                    let fi = idx as f32;
                    let sz = 44.0 * sc;
                    let rad = lerpf(10.0 * sc, sz * 0.5, t);
                    let x = if portrait {
                        w * 0.20
                    } else {
                        lerpf(w * 0.50, w * 0.52, t)
                    };
                    let y = if portrait {
                        h * (0.38 + fi * 0.075) - sz * 0.5
                    } else {
                        h * (0.24 + fi * 0.13) - sz * 0.5
                    };
                    frame.stroke(
                        &Path::rounded_rectangle(Point::new(x, y), Size::new(sz, sz), rad.into()),
                        Stroke::default()
                            .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha))
                            .with_width(2.2 * sc),
                    );
                }
            }
            (3, 4) => {
                // Artist portrait circles morph into stacked vinyl/album squares
                for idx in 0..3 {
                    let fi = idx as f32;
                    let sz = lerpf(46.0, 88.0 - fi * 14.0, t) * sc;
                    let rad = lerpf(sz * 0.5, 14.0 * sc, t);
                    let x = if portrait {
                        lerpf(w * 0.50, w * (0.30 + fi * 0.20), t)
                    } else {
                        lerpf(w * 0.56, w * (0.20 + fi * 0.12), t)
                    };
                    let y = if portrait {
                        lerpf(h * (0.36 + fi * 0.12), h * 0.42, t)
                    } else {
                        lerpf(h * (0.26 + fi * 0.18), h * 0.44, t)
                    };
                    frame.stroke(
                        &Path::rounded_rectangle(
                            Point::new(x - sz * 0.5, y - sz * 0.5),
                            Size::new(sz, sz),
                            rad.into(),
                        ),
                        Stroke::default()
                            .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha))
                            .with_width(2.4 * sc),
                    );
                }
            }
            (4, 5) => {
                let cx = if portrait {
                    w * 0.50
                } else {
                    lerpf(w * 0.26, w * 0.28, t)
                };
                let cy = if portrait {
                    lerpf(h * 0.42, h * 0.44, t)
                } else {
                    h * 0.50
                };
                let r = lerpf(86.0, 114.0, t) * sc;
                for i in 0..4 {
                    let col = DONUT_PALETTE[i % DONUT_PALETTE.len()];
                    let a0 =
                        -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU * 0.25);
                    let a1 = a0 + std::f32::consts::TAU * 0.22;
                    let arc = Path::new(|b| {
                        b.arc(canvas::path::Arc {
                            center: Point::new(cx, cy),
                            radius: r,
                            start_angle: Radians(a0),
                            end_angle: Radians(a1),
                        });
                    });
                    frame.stroke(
                        &arc,
                        Stroke::default()
                            .with_color(Color::from_rgba(col.r, col.g, col.b, alpha))
                            .with_width(lerpf(8.0, 26.0, t) * sc),
                    );
                }
            }
            (5, 6) => {
                // Genre donut arcs unroll into 7 activity frequency bars
                for idx in 0..7 {
                    let fi = idx as f32;
                    let x = if portrait {
                        lerpf(w * 0.50, w * (0.20 + fi * 0.095), t)
                    } else {
                        lerpf(w * 0.28, w * (0.52 + fi * 0.055), t)
                    };
                    let bar_h = (34.0 + ((fi * 1.7).sin().abs()) * 84.0) * sc;
                    let y = if portrait {
                        lerpf(h * 0.44 - bar_h * 0.5, h * 0.56 - bar_h, t)
                    } else {
                        lerpf(h * 0.50 - bar_h * 0.5, h * 0.60 - bar_h, t)
                    };
                    frame.stroke(
                        &Path::rounded_rectangle(
                            Point::new(x, y),
                            Size::new(14.0 * sc, bar_h),
                            (7.0 * sc).into(),
                        ),
                        Stroke::default()
                            .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha))
                            .with_width(2.2 * sc),
                    );
                }
            }
            (6, 7) => {
                let cx = if portrait { w * 0.50 } else { w * 0.72 };
                let cy = if portrait {
                    lerpf(h * 0.54, h * 0.42, t)
                } else {
                    h * 0.50
                };
                for i in 0..4 {
                    let r = lerpf(40.0 + (i as f32) * 16.0, 56.0 + (i as f32) * 28.0, t) * sc;
                    let col = if i % 2 == 0 { pop } else { prim };
                    frame.stroke(
                        &Path::circle(Point::new(cx, cy), r),
                        Stroke::default()
                            .with_color(Color::from_rgba(col.r, col.g, col.b, alpha))
                            .with_width(2.5 * sc),
                    );
                }
            }
            (7, 8) => {
                let cx = if portrait {
                    w * 0.50
                } else {
                    lerpf(w * 0.72, w * 0.29, t)
                };
                let cy = if portrait {
                    lerpf(h * 0.42, h * 0.48, t)
                } else {
                    h * 0.52
                };
                let r = 110.0 * sc;
                let morph = Path::new(|b| {
                    let steps = 40usize;
                    for i in 0..=steps {
                        let frac = i as f32 / steps as f32;
                        let ang = frac * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                        let sec = std::f32::consts::TAU / 5.0;
                        let local = ((frac * 5.0).fract() - 0.5) * sec;
                        let pent_r = (sec * 0.5).cos() / local.cos().max(0.4);
                        let rad = r * lerpf(1.0, pent_r, t);
                        let pt = Point::new(cx + rad * ang.cos(), cy + rad * ang.sin());
                        if i == 0 {
                            b.move_to(pt);
                        } else {
                            b.line_to(pt);
                        }
                    }
                    b.close();
                });
                frame.stroke(
                    &morph,
                    Stroke::default()
                        .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha))
                        .with_width(2.8 * sc),
                );
            }
            (8, 9) => {
                // Mood radar vertices unfold into an upward listening trend polyline
                let wave = Path::new(|b| {
                    for i in 0..=24 {
                        let u = i as f32 / 24.0;
                        let x = if portrait {
                            lerpf(w * 0.22 + u * w * 0.56, w * 0.14 + u * w * 0.72, t)
                        } else {
                            lerpf(w * 0.22 + u * w * 0.18, w * 0.12 + u * w * 0.44, t)
                        };
                        let y = h * 0.52
                            - (u * std::f32::consts::PI * 2.2).sin() * 44.0 * sc * (0.4 + 0.6 * t);
                        let pt = Point::new(x, y);
                        if i == 0 {
                            b.move_to(pt);
                        } else {
                            b.line_to(pt);
                        }
                    }
                });
                frame.stroke(
                    &wave,
                    Stroke::default()
                        .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha))
                        .with_width(2.8 * sc),
                );
            }
            (9, 10) => {
                // Trend peak crest converges into the centered radiant Vibe 4-point star
                let cx = if portrait {
                    w * 0.50
                } else {
                    lerpf(w * 0.38, w * 0.50, t)
                };
                let cy = if portrait {
                    lerpf(h * 0.44, h * 0.52, t)
                } else {
                    lerpf(h * 0.44, h * 0.56, t)
                };
                draw_four_point_star(
                    frame,
                    Point::new(cx, cy),
                    lerpf(22.0, 56.0, t) * sc,
                    Color::from_rgba(pop.r, pop.g, pop.b, alpha),
                );
            }
            (10, 11) => {
                // Radiant Vibe star splits into 3 floating coral fact capsules
                for idx in 0..3 {
                    let fi = idx as f32;
                    let bw = if portrait {
                        lerpf(56.0 * sc, w * 0.74, t)
                    } else {
                        lerpf(64.0 * sc, w * 0.30, t)
                    };
                    let bh = 36.0 * sc;
                    let x = if portrait {
                        w * 0.50 - bw * 0.5
                    } else {
                        lerpf(w * 0.50 - 90.0 * sc, w * 0.54, t)
                    };
                    let y = if portrait {
                        lerpf(h * 0.50, h * (0.38 + fi * 0.13), t)
                    } else {
                        lerpf(h * 0.54, h * (0.34 + fi * 0.16), t)
                    };
                    frame.stroke(
                        &Path::rounded_rectangle(
                            Point::new(x, y - bh * 0.5),
                            Size::new(bw, bh),
                            (14.0 * sc).into(),
                        ),
                        Stroke::default()
                            .with_color(Color::from_rgba(pop.r, pop.g, pop.b, alpha))
                            .with_width(2.2 * sc),
                    );
                }
            }
            (11, 12) => {
                for idx in 0..3 {
                    let fi = idx as f32;
                    let drift = t * (40.0 + fi * 14.0) * sc;
                    let bx = if portrait {
                        w * (0.30 + fi * 0.20)
                    } else {
                        w * 0.62 + drift
                    };
                    let by = h * (0.34 + fi * 0.16) - drift * 0.35;
                    draw_four_point_star(
                        frame,
                        Point::new(bx, by),
                        16.0 * sc * (1.0 - t * 0.35),
                        Color::from_rgba(pop.r, pop.g, pop.b, alpha),
                    );
                }
            }
            _ => {}
        }
    }

    impl canvas::Program<Message> for StageLiquidProgram {
        type State = SwipeState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                    if let Some(pos) = cursor.position_in(bounds) {
                        state.drag_start = Some(pos);
                        state.drag_current = Some(pos);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if state.drag_start.is_some()
                        && let Some(pos) = cursor.position_in(bounds)
                    {
                        state.drag_current = Some(pos);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    let start = state.drag_start.take()?;
                    let end = state
                        .drag_current
                        .take()
                        .or_else(|| cursor.position_in(bounds))
                        .unwrap_or(start);
                    let dx = end.x - start.x;
                    let dy = end.y - start.y;
                    if dx <= -56.0 && dx.abs() > dy.abs() {
                        if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx >= 56.0 && dx.abs() > dy.abs() {
                        if self.slide > 0 {
                            return Some(Action::publish(Message::RecapStoryPrev).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx.hypot(dy) < 10.0 {
                        if end.x < bounds.width * 0.28 {
                            if self.slide > 0 {
                                return Some(
                                    Action::publish(Message::RecapStoryPrev).and_capture(),
                                );
                            }
                        } else if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                    }
                    Some(Action::request_redraw().and_capture())
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                    if bounds.contains(*position) {
                        let pos = iced::Point::new(position.x - bounds.x, position.y - bounds.y);
                        state.drag_start = Some(pos);
                        state.drag_current = Some(pos);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    if state.drag_start.is_some() && bounds.contains(*position) {
                        state.drag_current = Some(iced::Point::new(
                            position.x - bounds.x,
                            position.y - bounds.y,
                        ));
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerLifted { position, .. }) => {
                    let start = state.drag_start.take()?;
                    let end = state
                        .drag_current
                        .take()
                        .or_else(|| {
                            bounds.contains(*position).then(|| {
                                iced::Point::new(position.x - bounds.x, position.y - bounds.y)
                            })
                        })
                        .unwrap_or(start);
                    let dx = end.x - start.x;
                    let dy = end.y - start.y;
                    if dx <= -56.0 && dx.abs() > dy.abs() {
                        if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx >= 56.0 && dx.abs() > dy.abs() {
                        if self.slide > 0 {
                            return Some(Action::publish(Message::RecapStoryPrev).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx.hypot(dy) < 10.0 {
                        if end.x < bounds.width * 0.28 {
                            if self.slide > 0 {
                                return Some(
                                    Action::publish(Message::RecapStoryPrev).and_capture(),
                                );
                            }
                        } else if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                    }
                    Some(Action::request_redraw().and_capture())
                }
                Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                    state.drag_start = None;
                    state.drag_current = None;
                    None
                }
                Event::Mouse(_) => {
                    if cursor.is_over(bounds) {
                        return Some(Action::capture());
                    }
                    None
                }
                _ => None,
            }
        }

        fn draw(
            &self,
            state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            if bounds.width <= 10.0 || bounds.height <= 10.0 {
                return vec![frame.into_geometry()];
            }
            let w = bounds.width;
            let h = bounds.height;
            let t_e = self.transition.clamp(0.0, 1.0);
            let time = self.time_secs;

            let (prev_p, prev_pop, prev_d) =
                slide_gradient_pair_for(self.prev_slide, &self.mbti_code);
            let (cur_p, cur_pop, cur_d) = slide_gradient_pair_for(self.slide, &self.mbti_code);
            let prim = theme::mix_colors(prev_p, cur_p, t_e);
            let pop = theme::mix_colors(prev_pop, cur_pop, t_e);
            let deep = theme::mix_colors(prev_d, cur_d, t_e);
            let mid = theme::mix_colors(prim, pop, 0.5);

            // Fullscreen pitch-dark ambient base unique per slide
            frame.fill(
                &Path::rectangle(Point::ORIGIN, bounds.size()),
                Color::from_rgb(deep.r, deep.g, deep.b),
            );

            let prev_c = curves_for_slide(self.prev_slide);
            let cur_c = curves_for_slide(self.slide);
            let ribbon_scale = (w.min(h) / 760.0).clamp(0.42, 1.35);

            let glow_ax =
                lerpf(prev_c.glow_a[0], cur_c.glow_a[0], t_e) * w + (time * 0.38).sin() * w * 0.065;
            let glow_ay =
                lerpf(prev_c.glow_a[1], cur_c.glow_a[1], t_e) * h + (time * 0.29).cos() * h * 0.055;
            let glow_bx = lerpf(prev_c.glow_b[0], cur_c.glow_b[0], t_e) * w
                - (time * 0.33 + 1.1).sin() * w * 0.060;
            let glow_by = lerpf(prev_c.glow_b[1], cur_c.glow_b[1], t_e) * h
                - (time * 0.26 + 0.7).cos() * h * 0.050;

            draw_soft_radial_glow(
                &mut frame,
                Point::new(glow_ax, glow_ay),
                w.max(h) * 0.36 * (1.0 + 0.08 * (time * 0.55).sin()),
                prim,
                0.28,
            );
            draw_soft_radial_glow(
                &mut frame,
                Point::new(glow_bx, glow_by),
                w.max(h) * 0.30 * (1.0 + 0.08 * (time * 0.48 + 1.7).cos()),
                pop,
                0.20,
            );

            let top_breath = ribbon_scale * (1.0 + 0.06 * (time * 0.85).sin());
            let bot_breath = ribbon_scale * (1.0 + 0.06 * (time * 0.72 + 1.4).cos());

            let top_spine = mix_spine(prev_c.top_spine, cur_c.top_spine, t_e, w, h, time, 0.0);
            let top_w = [
                lerpf(prev_c.top_w[0], cur_c.top_w[0], t_e) * top_breath,
                lerpf(prev_c.top_w[1], cur_c.top_w[1], t_e) * top_breath,
            ];
            let top_bulge = lerpf(prev_c.top_bulge, cur_c.top_bulge, t_e) * top_breath;
            draw_filled_liquid_ribbon(
                &mut frame, top_spine, top_w, top_bulge, prim, mid, pop, 0.92,
            );

            let bot_spine = mix_spine(prev_c.bot_spine, cur_c.bot_spine, t_e, w, h, time, 2.1);
            let bot_w = [
                lerpf(prev_c.bot_w[0], cur_c.bot_w[0], t_e) * bot_breath,
                lerpf(prev_c.bot_w[1], cur_c.bot_w[1], t_e) * bot_breath,
            ];
            let bot_bulge = lerpf(prev_c.bot_bulge, cur_c.bot_bulge, t_e) * bot_breath;
            draw_filled_liquid_ribbon(
                &mut frame, bot_spine, bot_w, bot_bulge, mid, pop, prim, 0.90,
            );

            // Slide 6 (Listening Activity): electric spiky starburst fading smoothly during morph
            let burst_alpha = if self.slide == 6 {
                if self.prev_slide == 6 { 1.0 } else { t_e }
            } else if self.prev_slide == 6 {
                1.0 - t_e
            } else {
                0.0
            };
            if burst_alpha > 0.02 {
                let burst_c = Point::new(w * 0.92, h * 0.14);
                let rays = 14usize;
                let star = Path::new(|b| {
                    for i in 0..(rays * 2) {
                        let ang =
                            (i as f32 / (rays * 2) as f32) * std::f32::consts::TAU + time * 0.15;
                        let rad =
                            (if i % 2 == 0 { 118.0 } else { 40.0 }) * (0.75 + 0.25 * burst_alpha);
                        let pt =
                            Point::new(burst_c.x + rad * ang.cos(), burst_c.y + rad * ang.sin());
                        if i == 0 {
                            b.move_to(pt);
                        } else {
                            b.line_to(pt);
                        }
                    }
                    b.close();
                });
                frame.fill(
                    &star,
                    Color::from_rgba(prim.r, prim.g, prim.b, 0.85 * burst_alpha),
                );
            }

            // Editorial corner 4-point sparkles
            let star_col = if (7..=9).contains(&self.slide) {
                pop
            } else {
                Color::from_rgb(0.84, 0.72, 1.0)
            };
            let pulse_a = 0.48 + 0.30 * (time * 1.8).sin();
            draw_four_point_star(
                &mut frame,
                Point::new(w * 0.92, h * 0.16),
                12.0,
                Color::from_rgba(star_col.r, star_col.g, star_col.b, pulse_a),
            );
            draw_four_point_star(
                &mut frame,
                Point::new(w * 0.07, h * 0.20),
                11.0,
                Color::from_rgba(star_col.r, star_col.g, star_col.b, pulse_a * 0.8),
            );
            draw_four_point_star(
                &mut frame,
                Point::new(w * 0.89, h * 0.85),
                10.0,
                Color::from_rgba(pop.r, pop.g, pop.b, pulse_a),
            );

            if self.prev_slide != self.slide && t_e < 0.995 {
                draw_morph_bridge(
                    &mut frame,
                    bounds,
                    self.prev_slide,
                    self.slide,
                    t_e,
                    prim,
                    pop,
                );
            }

            if let (Some(start), Some(cur)) = (state.drag_start, state.drag_current) {
                let drag_dx = cur.x - start.x;
                if drag_dx.abs() > 14.0 {
                    let frac = (drag_dx.abs() / 110.0).clamp(0.0, 1.0);
                    let edge_x = if drag_dx < 0.0 {
                        bounds.width - 20.0
                    } else {
                        20.0
                    };
                    frame.fill(
                        &Path::rounded_rectangle(
                            Point::new(edge_x - 3.0, bounds.height * 0.42),
                            Size::new(6.0, bounds.height * 0.16),
                            3.0.into(),
                        ),
                        Color::from_rgba(pop.r, pop.g, pop.b, 0.4 + 0.5 * frac),
                    );
                }
            }

            vec![frame.into_geometry()]
        }
    }

    Canvas::new(StageLiquidProgram {
        prev_slide,
        slide,
        transition,
        time_secs,
        mbti_code: mbti_code.to_string(),
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn listening_clock_canvas<'a>(
    prim: Color,
    pop: Color,
    time_secs: f32,
    reveal: f32,
    size: f32,
    alpha: f32,
) -> Element<'a, Message> {
    struct ClockProgram {
        prim: Color,
        #[allow(dead_code)]
        pop: Color,
        time_secs: f32,
        reveal: f32,
        alpha: f32,
    }

    impl canvas::Program<Message> for ClockProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let ca = self.alpha.clamp(0.0, 1.0);
            if ca <= 0.01 {
                return vec![frame.into_geometry()];
            }
            let c = Point::new(bounds.width * 0.5, bounds.height * 0.5);
            let r = (bounds.width.min(bounds.height) * 0.44).max(32.0);
            let pulse = 0.88 + 0.12 * (self.time_secs * 1.6).sin();

            draw_soft_radial_glow(&mut frame, c, r * 1.15, self.prim, 0.34 * pulse * ca);
            frame.fill(
                &Path::circle(c, r * 0.92),
                Color::from_rgba(0.03, 0.02, 0.05, 0.92 * ca),
            );

            // Subtle fine full orbital clock ring
            frame.stroke(
                &Path::circle(c, r * 0.92),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.14 * ca))
                    .with_width(1.2),
            );
            frame.stroke(
                &Path::circle(c, r * 0.56),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.08 * ca))
                    .with_width(1.0),
            );

            // Luminous orbital listening arc (#93C5FD ice-blue -> #FDBA74 peach dot)
            let arc = Path::new(|b| {
                b.arc(canvas::path::Arc {
                    center: c,
                    radius: r * 0.92,
                    start_angle: Radians(-std::f32::consts::FRAC_PI_2 - 2.05),
                    end_angle: Radians(
                        -std::f32::consts::FRAC_PI_2 - 2.05
                            + std::f32::consts::PI * 0.76 * self.reveal.max(0.45),
                    ),
                });
            });
            frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(Color::from_rgba(0.576, 0.773, 0.992, 0.34 * ca))
                    .with_width(9.0)
                    .with_line_cap(canvas::LineCap::Round),
            );
            frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(Color::from_rgba(0.576, 0.773, 0.992, 0.92 * ca))
                    .with_width(3.2)
                    .with_line_cap(canvas::LineCap::Round),
            );
            // Warm peach beacon at peak tip of the orbital arc
            let tip_ang = -std::f32::consts::FRAC_PI_2 - 2.05
                + std::f32::consts::PI * 0.76 * self.reveal.max(0.45);
            let tip_pt = Point::new(
                c.x + r * 0.92 * tip_ang.cos(),
                c.y + r * 0.92 * tip_ang.sin(),
            );
            frame.fill(
                &Path::circle(tip_pt, 4.5),
                Color::from_rgba(0.992, 0.729, 0.455, ca),
            );

            // 12 crisp fine tick marks + 00 / 06 / 12 / 18 mono labels
            for i in 0..12 {
                let ang = (i as f32 / 12.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                let inner = r * if i % 3 == 0 { 0.80 } else { 0.86 };
                let outer = r * 0.92;
                frame.stroke(
                    &Path::line(
                        Point::new(c.x + inner * ang.cos(), c.y + inner * ang.sin()),
                        Point::new(c.x + outer * ang.cos(), c.y + outer * ang.sin()),
                    ),
                    Stroke::default()
                        .with_color(Color::from_rgba(
                            1.0,
                            1.0,
                            1.0,
                            (if i % 3 == 0 { 0.42 } else { 0.16 }) * ca,
                        ))
                        .with_width(1.1)
                        .with_line_cap(canvas::LineCap::Round),
                );
            }
            for (ang, lbl) in [
                (-std::f32::consts::FRAC_PI_2, "00"),
                (0.0, "06"),
                (std::f32::consts::FRAC_PI_2, "12"),
                (std::f32::consts::PI, "18"),
            ] {
                let lr = r * 1.07;
                frame.fill_text(Text {
                    content: lbl.to_string(),
                    position: Point::new(c.x + lr * ang.cos(), c.y + lr * ang.sin()),
                    color: Color::from_rgba(0.75, 0.79, 0.86, 0.85 * ca),
                    size: iced::Pixels(11.0),
                    font: STORY_MONO,
                    align_x: iced::alignment::Horizontal::Center.into(),
                    align_y: iced::alignment::Vertical::Center,
                    ..Text::default()
                });
            }

            // Sleek fine clock hands (white + warm peach)
            let min_ang = -std::f32::consts::FRAC_PI_2 + (self.time_secs * 0.10).sin() * 0.04;
            let hr_ang = std::f32::consts::PI - 0.58 * self.reveal;
            frame.stroke(
                &Path::line(
                    c,
                    Point::new(c.x + r * 0.48 * hr_ang.cos(), c.y + r * 0.48 * hr_ang.sin()),
                ),
                Stroke::default()
                    .with_color(Color::from_rgba(0.992, 0.729, 0.455, 0.92 * ca))
                    .with_width(2.0)
                    .with_line_cap(canvas::LineCap::Round),
            );
            frame.stroke(
                &Path::line(
                    c,
                    Point::new(
                        c.x + r * 0.66 * min_ang.cos(),
                        c.y + r * 0.66 * min_ang.sin(),
                    ),
                ),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.95 * ca))
                    .with_width(2.0)
                    .with_line_cap(canvas::LineCap::Round),
            );
            frame.fill(&Path::circle(c, 4.5), Color::from_rgba(1.0, 1.0, 1.0, ca));

            vec![frame.into_geometry()]
        }
    }

    Canvas::new(ClockProgram {
        prim,
        pop,
        time_secs,
        reveal,
        alpha,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

fn genre_donut_canvas<'a>(
    slices: Vec<u32>,
    reveal: f32,
    time_secs: f32,
    size: f32,
    alpha: f32,
) -> Element<'a, Message> {
    struct DonutProgram {
        slices: Vec<u32>,
        reveal: f32,
        time_secs: f32,
        alpha: f32,
    }

    impl canvas::Program<Message> for DonutProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let ca = self.alpha.clamp(0.0, 1.0);
            if ca <= 0.01 {
                return vec![frame.into_geometry()];
            }
            let c = Point::new(bounds.width * 0.5, bounds.height * 0.5);
            let outer_r = (bounds.width.min(bounds.height) * 0.45).max(32.0);
            let stroke_w = (outer_r * 0.44).clamp(24.0, 52.0);
            let ring_r = outer_r - stroke_w * 0.5;
            let pulse = 0.90 + 0.10 * (self.time_secs * 1.4).sin();

            draw_soft_radial_glow(
                &mut frame,
                c,
                outer_r * 1.12,
                DONUT_PALETTE[1],
                0.22 * pulse * ca,
            );

            let total: u32 = self.slices.iter().sum::<u32>().max(1);
            let max_sweep = std::f32::consts::TAU * self.reveal.clamp(0.15, 1.0);
            let mut cursor_ang = -std::f32::consts::FRAC_PI_2;
            let mut swept = 0.0_f32;

            for (idx, &pct) in self.slices.iter().enumerate() {
                if swept >= max_sweep {
                    break;
                }
                let raw_span = (pct as f32 / total as f32) * std::f32::consts::TAU;
                let visible_span = raw_span.min((max_sweep - swept).max(0.0));
                if visible_span > 0.01 {
                    let col = ca_color(DONUT_PALETTE[idx % DONUT_PALETTE.len()], ca);
                    let arc = Path::new(|b| {
                        b.arc(canvas::path::Arc {
                            center: c,
                            radius: ring_r,
                            start_angle: Radians(cursor_ang),
                            end_angle: Radians(cursor_ang + visible_span),
                        });
                    });
                    frame.stroke(&arc, Stroke::default().with_color(col).with_width(stroke_w));
                }
                cursor_ang += raw_span;
                swept += raw_span;
            }

            frame.fill(
                &Path::circle(c, (ring_r - stroke_w * 0.52).max(18.0)),
                Color::from_rgba(0.02, 0.02, 0.03, ca),
            );
            vec![frame.into_geometry()]
        }
    }

    Canvas::new(DonutProgram {
        slices,
        reveal,
        time_secs,
        alpha,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

fn weekly_activity_canvas<'a>(
    dow_minutes: [u64; 7],
    peak_idx: usize,
    prim: Color,
    pop: Color,
    reveal: f32,
    height: f32,
    alpha: f32,
) -> Element<'a, Message> {
    struct ActivityProgram {
        dow: [u64; 7],
        peak_idx: usize,
        prim: Color,
        pop: Color,
        reveal: f32,
        alpha: f32,
    }

    impl canvas::Program<Message> for ActivityProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let ca = self.alpha.clamp(0.0, 1.0);
            if bounds.width <= 10.0 || bounds.height <= 10.0 || ca <= 0.01 {
                return vec![frame.into_geometry()];
            }
            let max_v = self.dow.iter().copied().max().unwrap_or(1).max(1) as f32;
            let step = bounds.width / 7.0;
            let bw = (step * 0.44).clamp(16.0, 32.0);
            let pad_top = 12.0_f32;
            let base_y = bounds.height - 6.0;
            let usable_h = (base_y - pad_top).max(18.0);

            for (idx, &val) in self.dow.iter().enumerate() {
                let local_rev = ((self.reveal * 1.2) - (idx as f32) * 0.04).clamp(0.15, 1.0);
                let ratio = (val as f32 / max_v).clamp(0.0, 1.0) * ease_out_cubic(local_rev);
                let bh = if val == 0 {
                    12.0
                } else {
                    (usable_h * ratio).max(20.0)
                };
                let x = idx as f32 * step + (step - bw) * 0.5;
                let y = (base_y - bh).max(pad_top);
                let is_peak = idx == self.peak_idx && val > 0;
                let bar_path =
                    Path::rounded_rectangle(Point::new(x, y), Size::new(bw, bh), (bw * 0.5).into());
                if val == 0 {
                    frame.fill(&bar_path, Color::from_rgba(1.0, 1.0, 1.0, 0.14 * ca));
                } else {
                    let top_col = ca_color(
                        if is_peak {
                            self.pop
                        } else {
                            theme::mix_colors(self.prim, self.pop, 0.72)
                        },
                        ca,
                    );
                    let bot_col = ca_color(self.prim, ca);
                    let bar_grad =
                        canvas_gradient::Linear::new(Point::new(x, y), Point::new(x, base_y))
                            .add_stop(0.0, top_col)
                            .add_stop(1.0, bot_col);
                    frame.fill(&bar_path, bar_grad);
                }
            }
            vec![frame.into_geometry()]
        }
    }

    Canvas::new(ActivityProgram {
        dow: dow_minutes,
        peak_idx,
        prim,
        pop,
        reveal,
        alpha,
    })
    .width(Length::Fill)
    .height(Length::Fixed(height))
    .into()
}

fn mbti_emblem_canvas<'a>(
    motif: &str,
    prim: Color,
    pop: Color,
    time_secs: f32,
    reveal: f32,
    size: f32,
    alpha: f32,
) -> Element<'a, Message> {
    struct MbtiEmblemProgram {
        motif: String,
        prim: Color,
        pop: Color,
        time_secs: f32,
        reveal: f32,
        alpha: f32,
    }

    impl canvas::Program<Message> for MbtiEmblemProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let ca = self.alpha.clamp(0.0, 1.0);
            if ca <= 0.01 {
                return vec![frame.into_geometry()];
            }
            let c = Point::new(bounds.width * 0.5, bounds.height * 0.5);
            let max_r =
                (bounds.width.min(bounds.height) * 0.44).max(28.0) * (0.72 + 0.28 * self.reveal);
            let t = self.time_secs;

            draw_soft_radial_glow(&mut frame, c, max_r * 1.12, self.pop, 0.22 * ca);

            match self.motif.as_str() {
                "dreamer_rings" | "velvet_halo" | "warm_amber_halo" => {
                    for ring in 0..5 {
                        let fr = ring as f32;
                        let rad = max_r * (1.0 - fr * 0.16);
                        let lobes = if self.motif == "dreamer_rings" {
                            3.0
                        } else {
                            4.0
                        };
                        let p = Path::new(|b| {
                            let steps = 48usize;
                            for i in 0..=steps {
                                let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
                                let r_mod =
                                    rad * (1.0 + 0.15 * (a * lobes + t * 0.85 + fr * 0.8).sin());
                                let pt = Point::new(c.x + r_mod * a.cos(), c.y + r_mod * a.sin());
                                if i == 0 {
                                    b.move_to(pt);
                                } else {
                                    b.line_to(pt);
                                }
                            }
                            b.close();
                        });
                        let col = if ring % 2 == 0 { self.pop } else { self.prim };
                        frame.stroke(
                            &p,
                            Stroke::default()
                                .with_color(Color::from_rgba(col.r, col.g, col.b, 0.24 * ca))
                                .with_width(10.0),
                        );
                        frame.stroke(
                            &p,
                            Stroke::default()
                                .with_color(Color::from_rgba(
                                    col.r * 0.6 + 0.4,
                                    col.g * 0.6 + 0.4,
                                    col.b * 0.6 + 0.4,
                                    0.80 * ca,
                                ))
                                .with_width(2.2),
                        );
                    }
                }
                "strategist_prism" | "signal_lattice" | "vinyl_monolith" => {
                    for layer in 0..4 {
                        let fl = layer as f32;
                        let rad = max_r * (1.0 - fl * 0.20);
                        let rot = t * (0.25 + fl * 0.08) * if layer % 2 == 0 { 1.0 } else { -1.0 };
                        let poly = Path::new(|b| {
                            for side in 0..6 {
                                let a = rot + (side as f32 / 6.0) * std::f32::consts::TAU;
                                let pt = Point::new(c.x + rad * a.cos(), c.y + rad * a.sin());
                                if side == 0 {
                                    b.move_to(pt);
                                } else {
                                    b.line_to(pt);
                                }
                            }
                            b.close();
                        });
                        let col = ca_color(if layer % 2 == 0 { self.pop } else { self.prim }, ca);
                        frame.stroke(&poly, Stroke::default().with_color(col).with_width(2.6));
                    }
                    draw_four_point_star(&mut frame, c, max_r * 0.26, ca_color(self.pop, ca));
                }
                "voltage_burst" | "spotlight_star" => {
                    for layer in 0..4 {
                        let rad = max_r * (1.0 - layer as f32 * 0.21);
                        let col = if layer % 2 == 0 { self.pop } else { self.prim };
                        frame.stroke(
                            &Path::circle(c, rad),
                            Stroke::default()
                                .with_color(Color::from_rgba(col.r, col.g, col.b, 0.55 * ca))
                                .with_width(if layer == 0 { 4.0 } else { 2.0 }),
                        );
                    }
                    draw_four_point_star(&mut frame, c, max_r * 0.56, ca_color(self.pop, ca));
                    draw_four_point_star(
                        &mut frame,
                        c,
                        max_r * 0.28,
                        Color::from_rgba(1.0, 1.0, 1.0, ca),
                    );
                }
                _ => {
                    for ring in 0..4 {
                        let fr = ring as f32;
                        let rad = max_r * (0.96 - fr * 0.18);
                        let col = ca_color(if ring % 2 == 0 { self.pop } else { self.prim }, ca);
                        let p = Path::new(|b| {
                            let steps = 48usize;
                            for i in 0..=steps {
                                let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
                                let wave = 1.0 + 0.10 * (a * 5.0 - t * 1.4 + fr).sin();
                                let pt = Point::new(
                                    c.x + rad * wave * a.cos(),
                                    c.y + rad * wave * a.sin(),
                                );
                                if i == 0 {
                                    b.move_to(pt);
                                } else {
                                    b.line_to(pt);
                                }
                            }
                            b.close();
                        });
                        frame.stroke(&p, Stroke::default().with_color(col).with_width(2.6));
                    }
                }
            }

            vec![frame.into_geometry()]
        }
    }

    Canvas::new(MbtiEmblemProgram {
        motif: motif.to_string(),
        prim,
        pop,
        time_secs,
        reveal,
        alpha,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

fn mood_radar_canvas<'a>(
    scores: [u32; 5],
    accent: Color,
    reveal: f32,
    time_secs: f32,
    size: f32,
    alpha: f32,
) -> Element<'a, Message> {
    struct RadarProgram {
        scores: [u32; 5],
        #[allow(dead_code)]
        accent: Color,
        reveal: f32,
        time_secs: f32,
        alpha: f32,
    }

    impl canvas::Program<Message> for RadarProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let ca = self.alpha.clamp(0.0, 1.0);
            if ca <= 0.01 {
                return vec![frame.into_geometry()];
            }
            let c = Point::new(bounds.width * 0.5, bounds.height * 0.52);
            let max_r = (bounds.width.min(bounds.height) * 0.33).max(36.0);
            let labels = ["Happy", "Chill", "Sad", "Energetic", "Calm"];
            let label_cols = [
                Color::from_rgb(0.984, 0.749, 0.141), // Happy #FBBF24
                Color::from_rgb(0.220, 0.741, 0.973), // Chill #38BDF8
                Color::from_rgb(0.769, 0.710, 0.992), // Sad #C4B5FD
                Color::from_rgb(0.984, 0.443, 0.522), // Energetic #FB7185
                Color::from_rgb(0.204, 0.827, 0.600), // Calm #34D399
            ];

            for factor in [0.35_f32, 0.68, 1.0] {
                let grid = Path::new(|b| {
                    for i in 0..5 {
                        let ang =
                            -std::f32::consts::FRAC_PI_2 + (i as f32 / 5.0) * std::f32::consts::TAU;
                        let pt = Point::new(
                            c.x + max_r * factor * ang.cos(),
                            c.y + max_r * factor * ang.sin(),
                        );
                        if i == 0 {
                            b.move_to(pt);
                        } else {
                            b.line_to(pt);
                        }
                    }
                    b.close();
                });
                frame.stroke(
                    &grid,
                    Stroke::default()
                        .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.18 * ca))
                        .with_width(1.2),
                );
            }

            let mut poly_pts = [Point::ORIGIN; 5];
            for (i, &score) in self.scores.iter().enumerate() {
                let ang = -std::f32::consts::FRAC_PI_2 + (i as f32 / 5.0) * std::f32::consts::TAU;
                let tip = Point::new(c.x + max_r * ang.cos(), c.y + max_r * ang.sin());
                frame.stroke(
                    &Path::line(c, tip),
                    Stroke::default()
                        .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.16 * ca))
                        .with_width(1.1),
                );
                let ratio =
                    ((score as f32) / 100.0).clamp(0.22, 1.0) * self.reveal.clamp(0.20, 1.0);
                poly_pts[i] = Point::new(
                    c.x + max_r * ratio * ang.cos(),
                    c.y + max_r * ratio * ang.sin(),
                );

                let lbl_r = max_r + 24.0;
                frame.fill_text(Text {
                    content: labels[i].to_string(),
                    position: Point::new(c.x + lbl_r * ang.cos(), c.y + lbl_r * ang.sin()),
                    color: ca_color(label_cols[i], ca),
                    size: iced::Pixels(12.5),
                    font: STORY_MONO,
                    align_x: iced::alignment::Horizontal::Center.into(),
                    align_y: iced::alignment::Vertical::Center,
                    ..Text::default()
                });
            }

            let data_poly = Path::new(|b| {
                for (i, pt) in poly_pts.iter().enumerate() {
                    if i == 0 {
                        b.move_to(*pt);
                    } else {
                        b.line_to(*pt);
                    }
                }
                b.close();
            });
            let pulse = 0.24 + 0.05 * (self.time_secs * 1.6).sin();
            let radar_grad = canvas_gradient::Linear::new(
                Point::new(c.x - max_r, c.y - max_r),
                Point::new(c.x + max_r, c.y + max_r),
            )
            .add_stop(
                0.0,
                Color::from_rgba(0.204, 0.827, 0.600, (pulse + 0.14) * ca),
            )
            .add_stop(
                0.5,
                Color::from_rgba(0.220, 0.741, 0.973, (pulse + 0.08) * ca),
            )
            .add_stop(1.0, Color::from_rgba(0.984, 0.443, 0.522, pulse * ca));
            frame.fill(&data_poly, radar_grad);
            frame.stroke(
                &data_poly,
                Stroke::default()
                    .with_color(Color::from_rgba(0.77, 0.88, 1.0, 0.78 * ca))
                    .with_width(1.8)
                    .with_line_join(canvas::LineJoin::Round),
            );
            for (i, pt) in poly_pts.iter().enumerate() {
                frame.fill(&Path::circle(*pt, 4.2), ca_color(label_cols[i], ca));
                frame.fill(&Path::circle(*pt, 1.8), Color::from_rgba(1.0, 1.0, 1.0, ca));
            }

            vec![frame.into_geometry()]
        }
    }

    Canvas::new(RadarProgram {
        scores,
        accent,
        reveal,
        time_secs,
        alpha,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

fn trends_area_canvas<'a>(
    values: Vec<u64>,
    peak_idx: usize,
    peak_tag: String,
    accent: Color,
    reveal: f32,
    height: f32,
    alpha: f32,
) -> Element<'a, Message> {
    struct TrendsProgram {
        values: Vec<u64>,
        peak_idx: usize,
        peak_tag: String,
        #[allow(dead_code)]
        accent: Color,
        reveal: f32,
        alpha: f32,
    }

    impl canvas::Program<Message> for TrendsProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let ca = self.alpha.clamp(0.0, 1.0);
            if self.values.is_empty() || bounds.width <= 16.0 || bounds.height <= 16.0 || ca <= 0.01
            {
                return vec![frame.into_geometry()];
            }
            let pad_x = 16.0_f32;
            let pad_top = 42.0_f32;
            let base_y = bounds.height - 10.0;
            let usable_w = (bounds.width - pad_x * 2.0).max(20.0);
            let usable_h = (base_y - pad_top).max(20.0);
            let max_v = self.values.iter().copied().max().unwrap_or(1).max(1) as f32;
            let count = self.values.len();

            // Subtle horizontal dashed-style gridlines matching Stitch Trends chart
            for f in [0.0_f32, 0.33, 0.66, 1.0] {
                let gy = base_y - usable_h * f;
                frame.stroke(
                    &Path::line(Point::new(pad_x, gy), Point::new(bounds.width - pad_x, gy)),
                    Stroke::default()
                        .with_color(Color::from_rgba(
                            1.0,
                            1.0,
                            1.0,
                            if f == 0.0 { 0.14 } else { 0.06 } * ca,
                        ))
                        .with_width(1.0),
                );
            }

            let pt_at = |i: usize| -> Point {
                let x = if count == 1 {
                    bounds.width * 0.5
                } else {
                    pad_x + (i as f32 / (count - 1) as f32) * usable_w
                };
                let ratio =
                    (self.values[i] as f32 / max_v).clamp(0.0, 1.0) * self.reveal.clamp(0.2, 1.0);
                let y = base_y - usable_h * ratio;
                Point::new(x, y)
            };

            let area_path = Path::new(|b| {
                let first = pt_at(0);
                b.move_to(Point::new(first.x, base_y));
                b.line_to(first);
                for i in 0..count.saturating_sub(1) {
                    let p0 = pt_at(i);
                    let p1 = pt_at(i + 1);
                    let mid_x = (p0.x + p1.x) * 0.5;
                    b.bezier_curve_to(Point::new(mid_x, p0.y), Point::new(mid_x, p1.y), p1);
                }
                let last = pt_at(count - 1);
                b.line_to(Point::new(last.x, base_y));
                b.close();
            });
            let area_grad =
                canvas_gradient::Linear::new(Point::new(0.0, pad_top), Point::new(0.0, base_y))
                    .add_stop(
                        0.0,
                        Color::from_rgba(0.769, 0.710, 0.992, 0.28 * ca), // lavender mist
                    )
                    .add_stop(
                        0.6,
                        Color::from_rgba(0.576, 0.773, 0.992, 0.12 * ca), // ice-blue
                    )
                    .add_stop(1.0, Color::from_rgba(0.043, 0.051, 0.071, 0.0));
            frame.fill(&area_path, area_grad);

            let line_path = Path::new(|b| {
                let first = pt_at(0);
                b.move_to(first);
                for i in 0..count.saturating_sub(1) {
                    let p0 = pt_at(i);
                    let p1 = pt_at(i + 1);
                    let mid_x = (p0.x + p1.x) * 0.5;
                    b.bezier_curve_to(Point::new(mid_x, p0.y), Point::new(mid_x, p1.y), p1);
                }
            });
            let line_grad = canvas_gradient::Linear::new(
                Point::new(pad_x, 0.0),
                Point::new(bounds.width - pad_x, 0.0),
            )
            .add_stop(0.0, Color::from_rgba(0.576, 0.773, 0.992, ca)) // #93C5FD ice-blue
            .add_stop(0.5, Color::from_rgba(0.769, 0.710, 0.992, ca)) // #C4B5FD lavender
            .add_stop(0.82, Color::from_rgba(0.992, 0.729, 0.455, ca)) // #FDBA74 peach-amber
            .add_stop(1.0, Color::from_rgba(0.576, 0.773, 0.992, ca));
            frame.stroke(
                &line_path,
                Stroke {
                    style: canvas::Gradient::Linear(line_grad).into(),
                    width: 2.4,
                    line_cap: canvas::LineCap::Round,
                    ..Stroke::default()
                },
            );

            // Peak vertical drop + glowing beacon
            let pk = self.peak_idx.min(count - 1);
            let peak_pt = pt_at(pk);
            frame.stroke(
                &Path::line(
                    Point::new(peak_pt.x, peak_pt.y),
                    Point::new(peak_pt.x, base_y),
                ),
                Stroke::default()
                    .with_color(Color::from_rgba(0.992, 0.729, 0.455, 0.24 * ca))
                    .with_width(1.0),
            );
            frame.fill(
                &Path::circle(peak_pt, 9.5),
                Color::from_rgba(0.992, 0.729, 0.455, 0.30 * ca),
            );
            frame.fill(
                &Path::circle(peak_pt, 4.2),
                Color::from_rgba(1.0, 0.99, 0.96, ca),
            );

            if !self.peak_tag.is_empty() {
                let single_line = self.peak_tag.replace('\n', " / ");
                let pill_w = (single_line.len() as f32 * 7.4 + 26.0).clamp(72.0, 140.0);
                let px = (peak_pt.x - pill_w * 0.5).clamp(4.0, bounds.width - pill_w - 4.0);
                let py = (peak_pt.y - 34.0).max(4.0);
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(px, py),
                        Size::new(pill_w, 24.0),
                        12.0.into(),
                    ),
                    Color::from_rgba(0.078, 0.090, 0.125, 0.88 * ca),
                );
                frame.stroke(
                    &Path::rounded_rectangle(
                        Point::new(px, py),
                        Size::new(pill_w, 24.0),
                        12.0.into(),
                    ),
                    Stroke::default()
                        .with_color(Color::from_rgba(0.992, 0.729, 0.455, 0.42 * ca))
                        .with_width(1.0),
                );
                frame.fill_text(Text {
                    content: single_line,
                    position: Point::new(px + pill_w * 0.5, py + 12.0),
                    color: Color::from_rgba(0.992, 0.729, 0.455, ca),
                    size: iced::Pixels(11.0),
                    font: STORY_MONO_BOLD,
                    align_x: iced::alignment::Horizontal::Center.into(),
                    align_y: iced::alignment::Vertical::Center,
                    ..Text::default()
                });
            }

            vec![frame.into_geometry()]
        }
    }

    Canvas::new(TrendsProgram {
        values,
        peak_idx,
        peak_tag,
        accent,
        reveal,
        alpha,
    })
    .width(Length::Fill)
    .height(Length::Fixed(height))
    .into()
}

fn vibe_eclipse_ring_canvas<'a>(
    prim: Color,
    pop: Color,
    time_secs: f32,
    reveal: f32,
    size: f32,
    alpha: f32,
) -> Element<'a, Message> {
    struct EclipseRingProgram {
        prim: Color,
        pop: Color,
        time_secs: f32,
        reveal: f32,
        alpha: f32,
    }

    impl canvas::Program<Message> for EclipseRingProgram {
        type State = ();

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let ca = self.alpha.clamp(0.0, 1.0);
            if ca <= 0.01 {
                return vec![frame.into_geometry()];
            }
            let c = Point::new(bounds.width * 0.5, bounds.height * 0.5);
            let r =
                (bounds.width.min(bounds.height) * 0.44).max(20.0) * (0.86 + 0.14 * self.reveal);
            let pulse = 0.92 + 0.08 * (self.time_secs * 1.4).sin();

            // Soft optical corona glow behind dark acoustic core
            draw_soft_radial_glow(&mut frame, c, r * 1.18 * pulse, self.prim, 0.30 * ca);
            draw_soft_radial_glow(&mut frame, c, r * 0.86, self.pop, 0.16 * ca);

            // Subtle dark eclipse center disc
            frame.fill(
                &Path::circle(c, r * 0.58),
                Color::from_rgba(0.025, 0.028, 0.044, 0.82 * ca),
            );

            // Concentric fine hairline orbital acoustic rings
            for (frac, w, a_mul, col) in [
                (0.96_f32, 1.0_f32, 0.24_f32, Color::WHITE),
                (0.84, 1.4, 0.52, self.pop),
                (0.71, 1.8, 0.72, self.prim),
                (0.58, 1.1, 0.34, Color::WHITE),
            ] {
                frame.stroke(
                    &Path::circle(c, r * frac),
                    Stroke::default()
                        .with_color(ca_color(col, a_mul * ca))
                        .with_width(w),
                );
            }

            // Sweeping luminous orbital arc
            let rot = self.time_secs * 0.28;
            let arc = Path::new(|b| {
                b.arc(canvas::path::Arc {
                    center: c,
                    radius: r * 0.84,
                    start_angle: Radians(rot - 1.15),
                    end_angle: Radians(rot + 0.95),
                });
            });
            frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(ca_color(self.pop, 0.85 * ca))
                    .with_width(2.4)
                    .with_line_cap(canvas::LineCap::Round),
            );

            // Three minimal orbiting pinpoint nodes
            for (orbit_f, speed, phase, dot_r, col) in [
                (0.84_f32, 0.36_f32, -1.57_f32, 3.6_f32, Color::WHITE),
                (0.71, -0.28, 0.65, 3.0, self.pop),
                (0.96, 0.20, 2.75, 2.6, self.prim),
            ] {
                let ang = self.time_secs * speed + phase;
                let pt = Point::new(c.x + r * orbit_f * ang.cos(), c.y + r * orbit_f * ang.sin());
                frame.fill(&Path::circle(pt, dot_r * 2.0), ca_color(col, 0.22 * ca));
                frame.fill(&Path::circle(pt, dot_r), ca_color(col, 0.95 * ca));
            }

            vec![frame.into_geometry()]
        }
    }

    Canvas::new(EclipseRingProgram {
        prim,
        pop,
        time_secs,
        reveal,
        alpha,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

#[allow(clippy::too_many_arguments)]
fn build_story_slide_body<'a>(
    app: &'a RecordLabsApp,
    s: &'a RecapSummary,
    target_slide: usize,
    prev_slide: usize,
    t_morph: f32,
    prim: Color,
    accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    match target_slide {
        0 => story_p01_cover(s, accent, elapsed, compact, ca),
        1 => story_p02_listening_time(s, prim, accent, elapsed, app.ambient_time_secs, compact, ca),
        2 => story_p03_top_songs(app, s, accent, elapsed, compact, ca),
        3 => story_p04_top_artists(
            app,
            s,
            accent,
            prev_slide == 2,
            t_morph,
            elapsed,
            compact,
            ca,
        ),
        4 => story_p05_top_albums(app, s, accent, elapsed, compact, ca),
        5 => story_p06_genre_breakdown(s, accent, elapsed, app.ambient_time_secs, compact, ca),
        6 => story_p07_listening_activity(s, prim, accent, elapsed, compact, ca),
        7 => story_p08_music_mbti(s, prim, accent, elapsed, app.ambient_time_secs, compact, ca),
        8 => story_p09_mood_breakdown(s, accent, elapsed, app.ambient_time_secs, compact, ca),
        9 => story_p10_listening_trends(s, accent, elapsed, compact, ca),
        10 => story_p11_your_vibe(s, prim, accent, elapsed, app.ambient_time_secs, compact, ca),
        11 => story_p12_listening_facts(s, accent, elapsed, compact, ca),
        _ => story_p13_outro(app, s, accent, elapsed, compact, ca),
    }
}

fn story_gesture_canvas<'a>(slide: usize, accent: Color) -> Element<'a, Message> {
    #[derive(Default)]
    struct SwipeState {
        drag_start: Option<Point>,
        drag_current: Option<Point>,
    }

    struct GestureProgram {
        slide: usize,
        accent: Color,
    }

    impl canvas::Program<Message> for GestureProgram {
        type State = SwipeState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                    if let Some(pos) = cursor.position_in(bounds) {
                        state.drag_start = Some(pos);
                        state.drag_current = Some(pos);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if state.drag_start.is_some()
                        && let Some(pos) = cursor.position_in(bounds)
                    {
                        state.drag_current = Some(pos);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    let start = state.drag_start.take()?;
                    let end = state
                        .drag_current
                        .take()
                        .or_else(|| cursor.position_in(bounds))
                        .unwrap_or(start);
                    let dx = end.x - start.x;
                    let dy = end.y - start.y;
                    if dx <= -56.0 && dx.abs() > dy.abs() {
                        if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx >= 56.0 && dx.abs() > dy.abs() {
                        if self.slide > 0 {
                            return Some(Action::publish(Message::RecapStoryPrev).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx.hypot(dy) < 10.0 {
                        if end.x < bounds.width * 0.28 {
                            if self.slide > 0 {
                                return Some(
                                    Action::publish(Message::RecapStoryPrev).and_capture(),
                                );
                            }
                        } else if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                    }
                    Some(Action::request_redraw().and_capture())
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                    if bounds.contains(*position) {
                        let pos = iced::Point::new(position.x - bounds.x, position.y - bounds.y);
                        state.drag_start = Some(pos);
                        state.drag_current = Some(pos);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    if state.drag_start.is_some() && bounds.contains(*position) {
                        state.drag_current = Some(iced::Point::new(
                            position.x - bounds.x,
                            position.y - bounds.y,
                        ));
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerLifted { position, .. }) => {
                    let start = state.drag_start.take()?;
                    let end = state
                        .drag_current
                        .take()
                        .or_else(|| {
                            bounds.contains(*position).then(|| {
                                iced::Point::new(position.x - bounds.x, position.y - bounds.y)
                            })
                        })
                        .unwrap_or(start);
                    let dx = end.x - start.x;
                    let dy = end.y - start.y;
                    if dx <= -56.0 && dx.abs() > dy.abs() {
                        if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx >= 56.0 && dx.abs() > dy.abs() {
                        if self.slide > 0 {
                            return Some(Action::publish(Message::RecapStoryPrev).and_capture());
                        }
                        return Some(Action::request_redraw().and_capture());
                    }
                    if dx.hypot(dy) < 10.0 {
                        if end.x < bounds.width * 0.28 {
                            if self.slide > 0 {
                                return Some(
                                    Action::publish(Message::RecapStoryPrev).and_capture(),
                                );
                            }
                        } else if self.slide + 1 < RECAP_STORY_SLIDE_COUNT {
                            return Some(Action::publish(Message::RecapStoryNext).and_capture());
                        }
                    }
                    Some(Action::request_redraw().and_capture())
                }
                Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                    state.drag_start = None;
                    state.drag_current = None;
                    None
                }
                Event::Mouse(_) => {
                    if cursor.is_over(bounds) {
                        return Some(Action::capture());
                    }
                    None
                }
                _ => None,
            }
        }

        fn draw(
            &self,
            state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            if let (Some(start), Some(cur)) = (state.drag_start, state.drag_current) {
                let drag_dx = cur.x - start.x;
                if drag_dx.abs() > 14.0 {
                    let frac = (drag_dx.abs() / 110.0).clamp(0.0, 1.0);
                    let edge_x = if drag_dx < 0.0 {
                        bounds.width - 20.0
                    } else {
                        20.0
                    };
                    frame.fill(
                        &Path::rounded_rectangle(
                            Point::new(edge_x - 3.0, bounds.height * 0.42),
                            Size::new(6.0, bounds.height * 0.16),
                            3.0.into(),
                        ),
                        Color::from_rgba(
                            self.accent.r,
                            self.accent.g,
                            self.accent.b,
                            0.35 + 0.50 * frac,
                        ),
                    );
                }
            }
            vec![frame.into_geometry()]
        }
    }

    Canvas::new(GestureProgram { slide, accent })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

pub(crate) fn view_recap_story_overlay<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let s = &app.recap_summary;
    let slide = app
        .recap_story_slide
        .min(RECAP_STORY_SLIDE_COUNT.saturating_sub(1));
    let prev_slide = app
        .recap_story_prev_slide
        .min(RECAP_STORY_SLIDE_COUNT.saturating_sub(1));
    let raw_t = app.recap_story_transition.clamp(0.0, 1.0);
    let t_morph = story_morph_ease(raw_t);
    let overlay_a = ease_out_cubic(app.recap_story_overlay_anim.clamp(0.0, 1.0));
    let compact = app.is_compact_layout();
    let frac = (app.recap_story_elapsed / RECAP_STORY_SLIDE_SECS).clamp(0.0, 1.0);
    let mbti_code = s.music_mbti.code.as_str();

    // Continuously morph cosmic background from the live mid-flight origin state to current slide
    let cur_bg = CosmicStorySlideParams::for_slide(slide, mbti_code);
    let bg_params = CosmicStorySlideParams::mix(app.recap_story_bg_from, cur_bg, t_morph);
    let prim = bg_params.primary_color();
    let accent = bg_params.accent_color();

    let cosmic_backdrop = shader(CosmicStoryBackdrop {
        params: bg_params,
        time_secs: app.ambient_time_secs,
        alpha: overlay_a,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    let gesture_layer = story_gesture_canvas(slide, accent);

    // Top 13-segment progress bar (fades smoothly with overlay_a)
    let mut segs = Row::new().spacing(5).width(Length::Fill);
    for i in 0..RECAP_STORY_SLIDE_COUNT {
        let fill = if i < slide {
            1.0
        } else if i == slide {
            frac
        } else {
            0.0
        };
        let seg_accent = ca_color(accent, overlay_a);
        segs = segs.push(
            button(story_progress_segment(fill, i == slide, seg_accent))
                .padding([6, 0])
                .width(Length::Fill)
                .style(|_, st| theme::row_btn_style(false, st))
                .on_press(Message::RecapStoryGoto(i)),
        );
    }

    let eq_active = (app.runtime.story_player_is_playing() || app.recap_story_preview_loading)
        && !app.recap_story_muted
        && !app.recap_story_paused;
    let now_playing_chip: Element<'a, Message> = if let Some(ref ct) = app.recap_story_preview_track
    {
        if compact {
            Space::new().width(0).height(0).into()
        } else {
            container(
                row![
                    icon_svg(Icon::MusicNote, 12.0, ca_color(accent, overlay_a)),
                    text(truncate_chars(&format!("{} — {}", ct.title, ct.artist), 34))
                        .font(STORY_BODY_REGULAR)
                        .size(12.0)
                        .color(Color::from_rgba(0.89, 0.90, 0.93, overlay_a)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([5, 12])
            .style(move |_| story_smoked_glass_style(999.0, overlay_a))
            .into()
        }
    } else {
        Space::new().width(0).height(0).into()
    };

    let white_a = Color::from_rgba(1.0, 1.0, 1.0, overlay_a);
    let eq_colors = [prim, accent, bg_params.primary_color()];
    let pause_btn: Element<'a, Message> = if compact {
        button(icon_svg(
            if app.recap_story_paused {
                Icon::Play
            } else {
                Icon::Pause
            },
            15.0,
            white_a,
        ))
        .padding(9)
        .style(move |_, st| story_pill_btn_style(st, overlay_a))
        .on_press(Message::ToggleRecapStoryPause)
        .into()
    } else {
        button(
            row![
                icon_svg(
                    if app.recap_story_paused {
                        Icon::Play
                    } else {
                        Icon::Pause
                    },
                    13.0,
                    white_a
                ),
                text(if app.recap_story_paused {
                    "Resume"
                } else {
                    "Pause"
                })
                .font(STORY_BODY_BOLD)
                .size(12)
                .color(white_a),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 14])
        .style(move |_, st| story_pill_btn_style(st, overlay_a))
        .on_press(Message::ToggleRecapStoryPause)
        .into()
    };

    let top_controls = row![
        row![
            audio_eq_canvas_colors(
                [
                    ca_color(eq_colors[0], overlay_a),
                    ca_color(eq_colors[1], overlay_a),
                    ca_color(
                        Color::from_rgb(
                            bg_params.corona[0],
                            bg_params.corona[1],
                            bg_params.corona[2]
                        ),
                        overlay_a
                    ),
                ],
                app.ambient_time_secs,
                eq_active,
                if compact { 20.0 } else { 24.0 },
                if compact { 12.0 } else { 14.0 }
            ),
            story_brand_lockup(if compact { 19.0 } else { 22.0 }, white_a),
            container(
                text(s.period.label().to_uppercase())
                    .font(STORY_MONO)
                    .size(if compact { 11.0 } else { 11.5 })
                    .wrapping(text::Wrapping::None)
                    .color(white_a),
            )
            .width(Length::Shrink)
            .padding(if compact { [4, 10] } else { [4, 11] })
            .style(move |_| story_smoked_glass_style(999.0, overlay_a)),
            now_playing_chip,
        ]
        .spacing(if compact { 6 } else { 10 })
        .align_y(Alignment::Center)
        .width(Length::Fill),
        pause_btn,
        button(icon_svg(
            if app.recap_story_muted {
                Icon::VolumeOff
            } else {
                Icon::VolumeUp
            },
            if compact { 15.0 } else { 16.0 },
            white_a,
        ))
        .padding(9)
        .style(move |_, st| story_pill_btn_style(st, overlay_a))
        .on_press(Message::ToggleRecapStoryMute),
        button(icon_svg(
            Icon::Close,
            if compact { 15.0 } else { 16.0 },
            white_a,
        ))
        .padding(9)
        .style(move |_, st| story_pill_btn_style(st, overlay_a))
        .on_press(Message::CloseRecapStory),
    ]
    .spacing(if compact { 6 } else { 8 })
    .align_y(Alignment::Center);

    let frame_slide = |el: Element<'a, Message>| -> Element<'a, Message> {
        if compact {
            container(el)
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .into()
        } else {
            container(el)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        }
    };

    let slide_layer: Element<'a, Message> = if raw_t < 0.999 && prev_slide != slide {
        let dir = if app.recap_story_direction < 0 {
            -1.0_f32
        } else {
            1.0_f32
        };
        let p_out = ease_out_cubic((raw_t / 0.46).clamp(0.0, 1.0));
        let out_alpha = (1.0 - p_out).clamp(0.0, 1.0) * overlay_a;
        let out_dx = -dir * 42.0 * p_out;
        let out_dy = -8.0 * p_out;

        let p_in = story_morph_ease(((raw_t - 0.08) / 0.84).clamp(0.0, 1.0));
        let in_alpha = ease_out_cubic(((raw_t - 0.08) / 0.58).clamp(0.0, 1.0)) * overlay_a;
        let in_dx = dir * 22.0 * (1.0 - p_in);
        let in_elapsed = ((raw_t - 0.08) / 0.92).clamp(0.0, 1.0) * 0.95;

        let prev_params = CosmicStorySlideParams::for_slide(prev_slide, mbti_code);
        let cur_params = CosmicStorySlideParams::for_slide(slide, mbti_code);

        let incoming_el = translate_xy(
            in_dx,
            0.0,
            frame_slide(build_story_slide_body(
                app,
                s,
                slide,
                prev_slide,
                t_morph,
                cur_params.primary_color(),
                cur_params.accent_color(),
                in_elapsed,
                compact,
                in_alpha,
            )),
        );
        if out_alpha > 0.015 {
            let outgoing_el = translate_xy(
                out_dx,
                out_dy,
                frame_slide(build_story_slide_body(
                    app,
                    s,
                    prev_slide,
                    prev_slide,
                    1.0,
                    prev_params.primary_color(),
                    prev_params.accent_color(),
                    1.0,
                    compact,
                    out_alpha,
                )),
            );
            stack![outgoing_el, incoming_el]
                .width(Length::Fill)
                .height(if compact {
                    Length::Shrink
                } else {
                    Length::Fill
                })
                .into()
        } else {
            incoming_el
        }
    } else if raw_t < 0.999 {
        let p_open = ease_out_cubic(raw_t);
        let enter_elapsed = app.recap_story_elapsed.max(p_open * 0.95);
        translate_xy(
            0.0,
            (1.0 - p_open) * 18.0,
            frame_slide(build_story_slide_body(
                app,
                s,
                slide,
                prev_slide,
                t_morph,
                prim,
                accent,
                enter_elapsed,
                compact,
                p_open * overlay_a,
            )),
        )
    } else {
        let close_dy = if app.recap_story_open {
            0.0
        } else {
            (1.0 - overlay_a) * 14.0
        };
        let anim_elapsed = app.recap_story_elapsed.max(0.95);
        translate_xy(
            0.0,
            close_dy,
            frame_slide(build_story_slide_body(
                app,
                s,
                slide,
                prev_slide,
                t_morph,
                prim,
                accent,
                anim_elapsed,
                compact,
                overlay_a,
            )),
        )
    };

    let center_stage: Element<'a, Message> = if compact {
        container(super::views_browse::vertical_drag_scrollable_ex(
            scrollable(
                container(slide_layer)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .padding([4, 2]),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .direction(theme::page_scrollbar_direction())
            .style(theme::page_scrollbar_style),
            None,
            0.0,
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .into()
    } else {
        container(
            container(slide_layer)
                .width(Length::Fill)
                .height(Length::Fill)
                .max_width(1220.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .padding([12, 24])
        .into()
    };

    let header_lift = translate_xy(
        0.0,
        (1.0 - overlay_a) * -12.0,
        container(column![segs, top_controls].spacing(10))
            .width(Length::Fill)
            .into(),
    );

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let foreground = container(
        column![header_lift, center_stage]
            .spacing(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .padding(theme::pad4(
        (if compact { 12.0 } else { 18.0 }) + safe_top,
        (if compact { 16.0 } else { 32.0 }) + safe_right,
        (if compact { 12.0 } else { 18.0 }) + safe_bar_bottom,
        (if compact { 16.0 } else { 32.0 }) + safe_left,
    ));

    opaque(
        stack![cosmic_backdrop, gesture_layer, foreground]
            .width(Length::Fill)
            .height(Length::Fill),
    )
}

fn story_stage_two_col<'a>(
    left: Element<'a, Message>,
    right: Element<'a, Message>,
    compact: bool,
    left_portion: u16,
    right_portion: u16,
    spacing: f32,
) -> Element<'a, Message> {
    if compact {
        column![left, right]
            .spacing(10.0)
            .width(Length::Fill)
            .height(Length::Shrink)
            .align_x(Alignment::Center)
            .into()
    } else {
        row![
            container(left)
                .width(Length::FillPortion(left_portion))
                .height(Length::Fill)
                .align_x(Alignment::Start)
                .align_y(Alignment::Center),
            container(right)
                .width(Length::FillPortion(right_portion))
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .spacing(spacing)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .into()
    }
}

fn story_footer_note<'a>(
    icon: Icon,
    caption: String,
    accent: Color,
    reveal: f32,
    ca: f32,
) -> Element<'a, Message> {
    let alpha = ((0.65 + 0.35 * reveal) * ca).clamp(0.0, 1.0);
    row![
        icon_svg(
            icon,
            15.0,
            Color::from_rgba(accent.r, accent.g, accent.b, alpha)
        ),
        text(caption)
            .font(STORY_BODY_REGULAR)
            .size(13.0)
            .color(Color::from_rgba(0.89, 0.90, 0.93, alpha)),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn story_footer_pill<'a>(
    icon: Icon,
    caption: String,
    accent: Color,
    reveal: f32,
    ca: f32,
) -> Element<'a, Message> {
    container(story_footer_note(icon, caption, accent, reveal, ca))
        .padding([6, 13])
        .style(move |_| story_smoked_glass_style(999.0, ca))
        .into()
}

fn story_tag_pill<'a>(
    label: String,
    bg: Color,
    txt: Color,
    border_col: Color,
) -> Element<'a, Message> {
    container(text(label).font(STORY_MONO).size(11.5).color(txt))
        .padding([5, 12])
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border_col,
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        })
        .into()
}

#[allow(clippy::too_many_arguments)]
fn story_ranked_row<'a>(
    app: &'a RecordLabsApp,
    idx: usize,
    artwork_url: Option<&str>,
    art_radius: f32,
    art_fallback: Icon,
    primary_text: String,
    secondary_text: String,
    stat_text: String,
    accent: Color,
    ca: f32,
    compact: bool,
) -> Element<'a, Message> {
    let is_first = idx == 0;
    container(
        row![
            text(format!("{}", idx + 1))
                .font(STORY_MONO_BOLD)
                .size(if compact { 12.0 } else { 13.5 })
                .color(if is_first {
                    ca_color(accent, ca)
                } else {
                    Color::from_rgba(0.76, 0.79, 0.85, 0.82 * ca)
                })
                .width(Length::Fixed(if compact { 16.0 } else { 20.0 })),
            artwork_box_alpha(
                app,
                artwork_url,
                if compact { 34.0 } else { 46.0 },
                art_radius,
                art_fallback,
                ca
            ),
            column![
                text(truncate_chars(&primary_text, if compact { 24 } else { 28 }))
                    .font(STORY_BODY_BOLD)
                    .size(if compact { 13.5 } else { 15.0 })
                    .color(Color::from_rgba(0.95, 0.96, 0.98, ca)),
                text(truncate_chars(
                    &secondary_text,
                    if compact { 26 } else { 32 }
                ))
                .font(STORY_BODY_REGULAR)
                .size(if compact { 11.5 } else { 12.5 })
                .color(Color::from_rgba(0.75, 0.78, 0.82, 0.86 * ca)),
            ]
            .spacing(if compact { 1 } else { 2 })
            .width(Length::Fill),
            text(stat_text)
                .font(STORY_MONO)
                .size(if compact { 11.0 } else { 12.0 })
                .color(Color::from_rgba(0.86, 0.88, 0.92, 0.88 * ca)),
        ]
        .spacing(if compact { 10 } else { 14 })
        .align_y(Alignment::Center),
    )
    .padding(if compact { [5, 10] } else { [9, 12] })
    .width(Length::Fill)
    .style(move |_| {
        if is_first {
            container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    1.0,
                    1.0,
                    1.0,
                    0.045 * ca,
                ))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.12 * ca),
                    width: 1.0,
                    radius: Radius::from(14.0),
                },
                ..Default::default()
            }
        } else {
            container::Style::default()
        }
    })
    .into()
}

fn format_peak_window_range(peak_hour: u32) -> String {
    let fmt_hr = |h: u32| -> String {
        let h24 = h % 24;
        if h24 == 0 {
            "12 AM".to_string()
        } else if h24 < 12 {
            format!("{h24} AM")
        } else if h24 == 12 {
            "12 PM".to_string()
        } else {
            format!("{} PM", h24 - 12)
        }
    };
    format!("{} – {}", fmt_hr(peak_hour), fmt_hr(peak_hour + 2))
}

// --- Page 01: Your Music Recap (Exact Stitch Cover) ---
fn story_p01_cover<'a>(
    s: &RecapSummary,
    _accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_pill = stagger_smooth(elapsed, 0.00, 0.42);
    let r_title = stagger_smooth(elapsed, 0.06, 0.52);
    let r_copy = stagger_smooth(elapsed, 0.14, 0.48);
    let r_cta = stagger_smooth(elapsed, 0.22, 0.46);
    let r_foot = stagger_smooth(elapsed, 0.28, 0.42);

    let a_pill = ca * r_pill;
    let a_title = ca * r_title;
    let a_copy = ca * r_copy;
    let a_cta = ca * r_cta;
    let a_foot = ca * r_foot;

    let period_display = match s.period {
        RecapPeriod::AllTime => "All-Time".to_string(),
        RecapPeriod::Year(y) => y.to_string(),
        RecapPeriod::Month { .. } => s.period.label(),
    };
    let amber = Color::from_rgb(0.984, 0.749, 0.141); // #FBBF24
    let ice_recap = Color::from_rgb(0.729, 0.902, 0.992); // #BAE6FD

    let year_pill = container(
        text(period_display.to_uppercase())
            .font(STORY_MONO_BOLD)
            .size(12.0)
            .color(ca_color(amber, a_pill)),
    )
    .padding([5, 13])
    .style(move |_| story_smoked_glass_style(999.0, a_pill));

    let hero_copy = text(if s.total_plays > 0 {
        format!(
            "A year of music, wrapped just for you — {} tracks across {} artists.",
            format_commas(s.unique_tracks as u64),
            format_commas(s.unique_artists as u64),
        )
    } else {
        "Press play or sync your listening history to unwrap your music story.".to_string()
    })
    .font(STORY_BODY_REGULAR)
    .size(if compact { 14.5 } else { 16.5 })
    .line_height(1.45)
    .color(Color::from_rgba(0.88, 0.90, 0.93, 0.92 * a_copy));

    let cta_btn = container(
        button(
            row![
                text("Swipe to start")
                    .font(STORY_BODY_BOLD)
                    .size(if compact { 14.5 } else { 15.5 })
                    .color(Color::from_rgba(1.0, 1.0, 1.0, a_cta)),
                icon_svg(
                    Icon::ArrowForward,
                    15.0,
                    Color::from_rgba(1.0, 1.0, 1.0, a_cta)
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding([12, 26])
        .style(move |_, st| story_pill_btn_style(st, a_cta))
        .on_press(Message::RecapStoryNext),
    )
    .width(Length::Fill)
    .align_x(Alignment::Start);

    let foot = story_footer_note(
        Icon::VinylDisc,
        format!(
            "{} total streams ready to explore.",
            format_commas(s.total_plays as u64)
        ),
        amber,
        r_foot,
        a_foot,
    );

    if compact {
        let compact_col = column![
            Space::new().height(32),
            story_reveal_motion(elapsed, 0.00, 0.42, 8.0, year_pill),
            story_reveal_motion(
                elapsed,
                0.06,
                0.52,
                12.0,
                column![
                    text("Your\nMusic")
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(44)
                        .line_height(0.98)
                        .color(Color::from_rgba(1.0, 1.0, 1.0, a_title)),
                    text("Recap")
                        .font(STORY_SERIF_ITALIC)
                        .size(44)
                        .line_height(0.98)
                        .color(ca_color(ice_recap, a_title)),
                ]
                .spacing(2),
            ),
            story_reveal_motion(elapsed, 0.14, 0.48, 10.0, hero_copy),
            Space::new().height(6),
            story_reveal_motion(elapsed, 0.22, 0.46, 10.0, cta_btn),
            story_reveal_motion(elapsed, 0.28, 0.42, 8.0, foot),
        ]
        .spacing(10)
        .width(Length::Fill)
        .height(Length::Shrink);
        return container(compact_col)
            .width(Length::Fill)
            .padding([8, 6])
            .into();
    }

    let main_col = column![
        story_reveal_motion(elapsed, 0.00, 0.42, 8.0, year_pill),
        story_reveal_motion(
            elapsed,
            0.06,
            0.52,
            12.0,
            column![
                text("Your\nMusic")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(74)
                    .line_height(0.96)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, a_title)),
                text("Recap")
                    .font(STORY_SERIF_ITALIC)
                    .size(74)
                    .line_height(0.96)
                    .color(ca_color(ice_recap, a_title)),
            ]
            .spacing(2),
        ),
        story_reveal_motion(elapsed, 0.14, 0.48, 10.0, hero_copy),
        Space::new().height(12),
        story_reveal_motion(elapsed, 0.22, 0.46, 10.0, cta_btn),
        story_reveal_motion(elapsed, 0.28, 0.42, 8.0, foot),
    ]
    .spacing(14)
    .max_width(520.0)
    .width(Length::Fill)
    .height(Length::Shrink);

    row![main_col, Space::new().width(Length::FillPortion(2))]
        .width(Length::Fill)
        .height(Length::Shrink)
        .align_y(Alignment::Center)
        .into()
}

// --- Page 02: Listening Time (Zero YoY Comparison!) ---
fn story_p02_listening_time<'a>(
    s: &RecapSummary,
    prim: Color,
    accent: Color,
    elapsed: f32,
    time_secs: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_stat = stagger_reveal(elapsed, 0.04, 0.56);
    let r_hero = stagger_reveal(elapsed, 0.08, 0.52);
    let r_foot = stagger_reveal(elapsed, 0.24, 0.36);

    let total_mins_u64 = (s.total_play_time_ms.max(0) / 60_000) as u64;
    let disp_mins = ((total_mins_u64 as f32) * r_stat.max(0.25)).round() as u64;
    let hrs_exact = total_mins_u64 as f32 / 60.0;
    let hrs_label = if total_mins_u64 >= 6_000 {
        format!(
            "That's about {} hours!",
            format_commas(hrs_exact.round() as u64)
        )
    } else if total_mins_u64 >= 60 {
        format!("That's about {:.1} hours!", hrs_exact)
    } else {
        format!("{total_mins_u64} focused minutes so far!")
    };
    let active_days = s.active_days_count.max(1) as u64;
    let daily_avg = (total_mins_u64 / active_days).max(u64::from(total_mins_u64 > 0));
    let ice_col = Color::from_rgb(0.576, 0.773, 0.992); // #93C5FD
    let lav_col = Color::from_rgb(0.769, 0.710, 0.992); // #C4B5FD
    let peach_col = Color::from_rgb(0.992, 0.729, 0.455); // #FDBA74

    let left = column![
        text("You listened for")
            .font(STORY_BODY_REGULAR)
            .size(if compact { 14 } else { 18 })
            .color(ca_color(ice_col, ca)),
        column![
            text(format_commas(disp_mins))
                .font(STORY_SERIF_SEMIBOLD)
                .size(if compact { 42 } else { 82 })
                .line_height(0.92)
                .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
            text("minutes")
                .font(STORY_SERIF_ITALIC)
                .size(if compact { 28 } else { 48 })
                .line_height(1.0)
                .color(ca_color(lav_col, ca)),
        ]
        .spacing(2),
        container(
            row![
                container(icon_svg(
                    Icon::Timer,
                    if compact { 16.0 } else { 18.0 },
                    ca_color(peach_col, ca)
                ))
                .width(Length::Fixed(if compact { 32.0 } else { 38.0 }))
                .height(Length::Fixed(if compact { 32.0 } else { 38.0 }))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        peach_col.r,
                        peach_col.g,
                        peach_col.b,
                        0.14 * ca
                    ))),
                    border: Border {
                        color: Color::from_rgba(
                            peach_col.r,
                            peach_col.g,
                            peach_col.b,
                            0.30 * ca
                        ),
                        width: 1.0,
                        radius: Radius::from(999.0),
                    },
                    ..Default::default()
                }),
                text(hrs_label)
                    .font(STORY_BODY_BOLD)
                    .size(if compact { 15 } else { 21 })
                    .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .padding(if compact { [10, 14] } else { [14, 20] })
        .style(move |_| story_smoked_glass_style(16.0, ca)),
        story_footer_pill(
            Icon::MusicNote,
            format!(
                "{} active days • ~{} min per active day",
                active_days, daily_avg
            ),
            peach_col,
            r_foot,
            ca,
        ),
    ]
    .spacing(if compact { 8 } else { 16 })
    .width(Length::Fill);

    let clock_sz = if compact { 148.0 } else { 300.0 };
    let right = story_reveal_motion(
        elapsed,
        0.10,
        0.50,
        16.0,
        listening_clock_canvas(prim, accent, time_secs, r_hero.max(0.35), clock_sz, ca),
    );

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 14.0, left),
        right,
        compact,
        6,
        4,
        28.0,
    )
}

// --- Page 03: Top Songs (Borderless clean stack matching Image 1 Slide 3) ---
fn story_p03_top_songs<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_foot = stagger_reveal(elapsed, 0.24, 0.36);

    let left: Element<'a, Message> = if let Some(hero) = s.top_tracks.first() {
        story_glass_panel_alpha(
            column![
                row![
                    text("Your top songs")
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 22 } else { 32 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca))
                        .width(Length::Fill),
                    text("#1 TRACK")
                        .font(STORY_MONO_BOLD)
                        .size(10.5)
                        .color(ca_color(accent, ca)),
                ]
                .align_y(Alignment::Center),
                container(artwork_box_alpha(
                    app,
                    hero.track.artwork_url.as_deref(),
                    if compact { 82.0 } else { 196.0 },
                    if compact { 14.0 } else { 18.0 },
                    Icon::MusicNote,
                    ca,
                ))
                .width(Length::Fill)
                .align_x(Alignment::Center),
                column![
                    text(truncate_chars(&hero.track.title, 26))
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 20 } else { 32 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca))
                        .align_x(iced::alignment::Horizontal::Center),
                    text(format!(
                        "{} • {} plays",
                        truncate_chars(&hero.track.artist, 22),
                        hero.play_count
                    ))
                    .font(STORY_BODY_REGULAR)
                    .size(if compact { 12.5 } else { 13.5 })
                    .color(Color::from_rgba(0.84, 0.86, 0.90, 0.90 * ca))
                    .align_x(iced::alignment::Horizontal::Center),
                ]
                .spacing(2)
                .width(Length::Fill)
                .align_x(Alignment::Center),
                story_hairline_divider(ca),
                container(story_footer_note(
                    Icon::Repeat,
                    "You played these on repeat!".to_string(),
                    accent,
                    r_foot,
                    ca,
                ))
                .width(Length::Fill)
                .align_x(Alignment::Center),
            ]
            .spacing(if compact { 6 } else { 16 })
            .width(Length::Fill),
            if compact { 18.0 } else { 22.0 },
            if compact { [10, 14] } else { [22, 22] },
            ca,
        )
    } else {
        story_glass_panel_alpha(
            column![
                text("Your top songs")
                    .font(DISPLAY_BOLD)
                    .size(34)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                text("Listen to more tracks to unlock your top 5 anthem countdown.")
                    .font(FONT_MEDIUM)
                    .size(14.5)
                    .color(ca_color(TEXT_SECONDARY, ca)),
            ]
            .spacing(10),
            22.0,
            [16, 16],
            ca,
        )
    };

    let mut rows = Column::new()
        .spacing(if compact { 4 } else { 8 })
        .width(Length::Fill);
    for (idx, item) in s.top_tracks.iter().take(5).enumerate() {
        rows = rows.push(story_ranked_row(
            app,
            idx,
            item.track.artwork_url.as_deref(),
            10.0,
            Icon::MusicNote,
            item.track.title.clone(),
            item.track.artist.clone(),
            format!("{} plays", item.play_count),
            accent,
            ca,
            compact,
        ));
    }

    let right_glass = story_glass_panel_alpha(
        rows,
        if compact { 18.0 } else { 22.0 },
        if compact { [8, 10] } else { [12, 12] },
        ca,
    );
    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 14.0, left),
        story_reveal_motion(elapsed, 0.10, 0.46, 18.0, right_glass),
        compact,
        4,
        6,
        32.0,
    )
}

// --- Page 04: Top Artists (Morphs Square Covers -> Circular Portraits) ---
#[allow(clippy::too_many_arguments)]
fn story_p04_top_artists<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
    morph_from_songs: bool,
    t_ease: f32,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_hero = stagger_reveal(elapsed, 0.08, 0.44);
    let r_foot = stagger_reveal(elapsed, 0.24, 0.36);
    let art_sz = if compact { 82.0 } else { 176.0 };
    let portrait_radius = if morph_from_songs {
        lerpf(14.0, art_sz * 0.5, t_ease)
    } else {
        999.0
    };
    let row_radius = if morph_from_songs {
        lerpf(10.0, 24.0, t_ease)
    } else {
        999.0
    };

    let left: Element<'a, Message> = if let Some(top) = s.top_artists.first() {
        let halo_sz = art_sz + if compact { 20.0 } else { 38.0 };
        let share = ((top.share_pct as f32) * r_hero.max(0.5)).round().max(1.0) as u32;
        story_glass_panel_alpha(
            column![
                row![
                    text("Your top artists")
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 22 } else { 32 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca))
                        .width(Length::Fill),
                    text("#1 ARTIST")
                        .font(STORY_MONO_BOLD)
                        .size(10.5)
                        .color(ca_color(accent, ca)),
                ]
                .align_y(Alignment::Center),
                container(stack![
                    spotlight_halo_canvas(
                        accent,
                        Some(share.min(100)),
                        app.ambient_time_secs,
                        halo_sz,
                        false,
                        ca,
                    ),
                    container(artwork_box_alpha(
                        app,
                        app.recap_artist_avatar_url(&top.name, top.artwork_url.as_deref()),
                        art_sz,
                        portrait_radius,
                        Icon::Person,
                        ca,
                    ))
                    .width(Length::Fixed(halo_sz))
                    .height(Length::Fixed(halo_sz))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                ])
                .width(Length::Fill)
                .align_x(Alignment::Center),
                column![
                    text(truncate_chars(&top.name, 26))
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 20 } else { 30 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca))
                        .align_x(iced::alignment::Horizontal::Center),
                    text(format!("{}% of your listens", top.share_pct.max(1)))
                        .font(STORY_BODY_REGULAR)
                        .size(if compact { 12.5 } else { 13.5 })
                        .color(ca_color(accent, ca))
                        .align_x(iced::alignment::Horizontal::Center),
                ]
                .spacing(2)
                .width(Length::Fill)
                .align_x(Alignment::Center),
                story_hairline_divider(ca),
                container(story_footer_note(
                    Icon::FavoriteFilled,
                    "You really love these artists!".to_string(),
                    accent,
                    r_foot,
                    ca,
                ))
                .width(Length::Fill)
                .align_x(Alignment::Center),
            ]
            .spacing(if compact { 6 } else { 14 })
            .width(Length::Fill),
            if compact { 18.0 } else { 22.0 },
            if compact { [10, 14] } else { [20, 20] },
            ca,
        )
    } else {
        story_glass_panel_alpha(
            column![
                text("Your top artists")
                    .font(DISPLAY_BOLD)
                    .size(34)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                text("Keep exploring to crown your favorite artists.")
                    .font(FONT_MEDIUM)
                    .size(14.5)
                    .color(ca_color(TEXT_SECONDARY, ca)),
            ]
            .spacing(10),
            22.0,
            [14, 14],
            ca,
        )
    };

    let mut rows = Column::new()
        .spacing(if compact { 4 } else { 8 })
        .width(Length::Fill);
    for (idx, art) in s.top_artists.iter().take(5).enumerate() {
        rows = rows.push(story_ranked_row(
            app,
            idx,
            app.recap_artist_avatar_url(&art.name, art.artwork_url.as_deref()),
            row_radius,
            Icon::Person,
            art.name.clone(),
            format!("{}% of your listens", art.share_pct.max(1)),
            format_minutes_only(art.play_time_ms),
            accent,
            ca,
            compact,
        ));
    }

    let right_glass = story_glass_panel_alpha(
        rows,
        if compact { 18.0 } else { 22.0 },
        if compact { [8, 10] } else { [12, 12] },
        ca,
    );
    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 14.0, left),
        story_reveal_motion(elapsed, 0.10, 0.46, 18.0, right_glass),
        compact,
        4,
        6,
        32.0,
    )
}

// --- Page 05: Top Albums (Clean editorial grid matching Image 1 Slide 5) ---
fn story_p05_top_albums<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_foot = stagger_reveal(elapsed, 0.24, 0.36);

    let headline = text("Your top albums")
        .font(STORY_SERIF_SEMIBOLD)
        .size(if compact { 26 } else { 32 })
        .color(Color::from_rgba(1.0, 1.0, 1.0, ca));

    if s.top_albums.is_empty() {
        return column![
            headline,
            text("Play full albums to see your #1 records shine here.")
                .font(FONT_MEDIUM)
                .size(15.0)
                .color(ca_color(TEXT_SECONDARY, ca)),
            story_footer_note(
                Icon::VinylDisc,
                "A perfect mix of vibes.".to_string(),
                accent,
                r_foot,
                ca,
            ),
        ]
        .spacing(14)
        .align_x(Alignment::Center)
        .into();
    }

    let hero = &s.top_albums[0];
    let hero_sz = if compact { 96.0 } else { 216.0 };
    let tile_sz = if compact { 64.0 } else { 142.0 };
    let hero_sub = if hero.unique_tracks > 1 {
        format!(
            "{} • {} tracks • {} plays",
            truncate_chars(&hero.artist, 20),
            hero.unique_tracks,
            hero.play_count
        )
    } else {
        format!(
            "{} • {} plays",
            truncate_chars(&hero.artist, 22),
            hero.play_count
        )
    };
    let left_panel = story_glass_panel_alpha(
        column![
            row![
                headline.width(Length::Fill),
                text("#1 ALBUM")
                    .font(STORY_MONO_BOLD)
                    .size(10.5)
                    .color(ca_color(accent, ca)),
            ]
            .align_y(Alignment::Center),
            container(artwork_box_alpha(
                app,
                hero.artwork_url.as_deref(),
                hero_sz,
                if compact { 14.0 } else { 16.0 },
                Icon::Album,
                ca,
            ))
            .width(Length::Fill)
            .align_x(Alignment::Center),
            column![
                row![
                    text("1")
                        .font(STORY_MONO_BOLD)
                        .size(if compact { 14 } else { 16 })
                        .color(ca_color(accent, ca)),
                    text(truncate_chars(&hero.title, 26))
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 19 } else { 28 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text(hero_sub)
                    .font(STORY_BODY_REGULAR)
                    .size(if compact { 12.0 } else { 13.0 })
                    .color(Color::from_rgba(0.82, 0.85, 0.90, 0.86 * ca)),
            ]
            .spacing(2)
            .width(Length::Fill)
            .align_x(Alignment::Center),
            story_hairline_divider(ca),
            container(story_footer_note(
                Icon::VinylDisc,
                "A perfect mix of vibes.".to_string(),
                accent,
                r_foot,
                ca,
            ))
            .width(Length::Fill)
            .align_x(Alignment::Center),
        ]
        .spacing(if compact { 6 } else { 14 })
        .width(Length::Fill),
        if compact { 18.0 } else { 22.0 },
        if compact { [10, 14] } else { [20, 20] },
        ca,
    );

    let tile_cell = |idx: usize| -> Element<'a, Message> {
        if let Some(alb) = s.top_albums.get(idx) {
            let sub_text = if alb.unique_tracks > 1 {
                format!(
                    "{} • {} trk • {}p",
                    truncate_chars(&alb.artist, 12),
                    alb.unique_tracks,
                    alb.play_count
                )
            } else {
                format!(
                    "{} • {} plays",
                    truncate_chars(&alb.artist, 14),
                    alb.play_count
                )
            };
            let rank_col = match idx {
                1 => Color::from_rgb(0.576, 0.773, 0.992),
                2 => Color::from_rgb(0.769, 0.710, 0.992),
                3 => Color::from_rgb(0.992, 0.729, 0.455),
                _ => Color::from_rgb(0.490, 0.827, 0.988),
            };
            container(
                column![
                    row![
                        artwork_box_alpha(
                            app,
                            alb.artwork_url.as_deref(),
                            if compact { 36.0 } else { tile_sz * 0.56 },
                            if compact { 8.0 } else { 10.0 },
                            Icon::Album,
                            ca,
                        ),
                        Space::new().width(Length::Fill),
                        text(format!("{}", idx + 1))
                            .font(STORY_MONO_BOLD)
                            .size(if compact { 12.0 } else { 13.5 })
                            .color(ca_color(rank_col, ca)),
                    ]
                    .align_y(Alignment::Start)
                    .width(Length::Fill),
                    text(truncate_chars(&alb.title, 20))
                        .font(STORY_BODY_BOLD)
                        .size(if compact { 12.5 } else { 14.0 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                    text(sub_text)
                        .font(STORY_BODY_REGULAR)
                        .size(if compact { 11.0 } else { 12.0 })
                        .color(Color::from_rgba(0.78, 0.81, 0.86, 0.82 * ca)),
                ]
                .spacing(if compact { 4 } else { 8 })
                .width(Length::Fill),
            )
            .padding(if compact { [8, 12] } else { [14, 14] })
            .width(Length::Fill)
            .style(move |_| story_smoked_glass_style(if compact { 14.0 } else { 16.0 }, ca))
            .into()
        } else {
            Space::new().width(Length::Fill).height(1).into()
        }
    };

    let grid_gap = if compact { 6.0 } else { 14.0 };
    let right: Element<'a, Message> = if s.top_albums.len() > 1 {
        column![
            row![tile_cell(1), tile_cell(2)]
                .spacing(grid_gap)
                .width(Length::Fill),
            row![tile_cell(3), tile_cell(4)]
                .spacing(grid_gap)
                .width(Length::Fill),
        ]
        .spacing(grid_gap)
        .width(Length::Fill)
        .into()
    } else {
        Space::new().width(0).height(0).into()
    };

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 14.0, left_panel),
        story_reveal_motion(elapsed, 0.12, 0.46, 18.0, right),
        compact,
        5,
        5,
        28.0,
    )
}

// --- Page 06: Genre Breakdown (Thick Luminous Donut matching Image 1 Slide 6) ---
fn story_p06_genre_breakdown<'a>(
    s: &RecapSummary,
    accent: Color,
    elapsed: f32,
    time_secs: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_chart = stagger_reveal(elapsed, 0.06, 0.56);
    let r_foot = stagger_reveal(elapsed, 0.24, 0.36);

    let slices: Vec<u32> = if s.genre_breakdown.is_empty() {
        vec![35, 25, 20, 20]
    } else {
        s.genre_breakdown.iter().map(|g| g.share_pct).collect()
    };
    let donut_sz = if compact { 152.0 } else { 276.0 };

    let chart_stage = stack![
        genre_donut_canvas(slices, r_chart.max(0.25), time_secs, donut_sz, ca),
        container(icon_svg(
            Icon::MusicNote,
            if compact { 24.0 } else { 30.0 },
            Color::from_rgba(1.0, 1.0, 1.0, ca)
        ))
        .width(Length::Fixed(donut_sz))
        .height(Length::Fixed(donut_sz))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    ];

    let mut legend = Column::new()
        .spacing(if compact { 6 } else { 14 })
        .width(Length::Fill);
    for (idx, g) in s.genre_breakdown.iter().take(5).enumerate() {
        let dot_col = ca_color(DONUT_PALETTE[idx % DONUT_PALETTE.len()], ca);
        legend = legend.push(
            row![
                container(Space::new().width(10).height(10)).style(move |_| container::Style {
                    background: Some(Background::Color(dot_col)),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                text(g.name.clone())
                    .font(STORY_BODY_BOLD)
                    .size(if compact { 13.5 } else { 15.5 })
                    .color(Color::from_rgba(0.95, 0.96, 0.98, ca))
                    .width(Length::Fill),
                text(format!("{}%", g.share_pct))
                    .font(STORY_MONO)
                    .size(if compact { 13.0 } else { 14.5 })
                    .color(Color::from_rgba(0.90, 0.92, 0.96, ca)),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        );
    }

    let ice_genre = Color::from_rgb(0.729, 0.902, 0.992); // #BAE6FD
    let right = column![
        column![
            text("Your music")
                .font(STORY_SERIF_SEMIBOLD)
                .size(if compact { 26 } else { 44 })
                .line_height(1.0)
                .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
            text("by genre")
                .font(STORY_SERIF_ITALIC)
                .size(if compact { 26 } else { 44 })
                .line_height(1.0)
                .color(ca_color(ice_genre, ca)),
        ]
        .spacing(2),
        legend,
        story_footer_pill(
            Icon::Tune,
            "A little bit of everything!".to_string(),
            accent,
            r_foot,
            ca,
        ),
    ]
    .spacing(if compact { 8 } else { 18 })
    .width(Length::Fill);

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.46, 16.0, chart_stage),
        story_reveal_motion(elapsed, 0.10, 0.44, 14.0, right),
        compact,
        4,
        6,
        32.0,
    )
}

// --- Page 07: Listening Activity (Violet-Magenta Gradient Bars + Unified Card) ---
fn story_p07_listening_activity<'a>(
    s: &RecapSummary,
    prim: Color,
    accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_bars = stagger_reveal(elapsed, 0.06, 0.56);
    let r_foot = stagger_reveal(elapsed, 0.24, 0.36);

    let peak_day_name = weekday_full_name(s.peak_weekday_index);
    let peak_day_mins = s.day_of_week_minutes[s.peak_weekday_index.min(6)];
    let mut day_labels = Row::new().spacing(4).width(Length::Fill);
    for idx in 0..7 {
        let is_peak = idx == s.peak_weekday_index && s.day_of_week_minutes[idx] > 0;
        day_labels = day_labels.push(
            container(
                text(weekday_short_name(idx))
                    .font(if is_peak { STORY_MONO_BOLD } else { STORY_MONO })
                    .size(11.5)
                    .color(if is_peak {
                        ca_color(accent, ca)
                    } else {
                        Color::from_rgba(0.80, 0.83, 0.88, 0.78 * ca)
                    }),
            )
            .width(Length::Fill)
            .align_x(Alignment::Center),
        );
    }

    let left = column![
        column![
            text("When you")
                .font(STORY_SERIF_SEMIBOLD)
                .size(if compact { 26 } else { 42 })
                .line_height(1.0)
                .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
            text("listen the most")
                .font(STORY_SERIF_ITALIC)
                .size(if compact { 26 } else { 42 })
                .line_height(1.0)
                .color(Color::from_rgba(0.992, 0.729, 0.455, ca)),
        ]
        .spacing(2),
        weekly_activity_canvas(
            s.day_of_week_minutes,
            s.peak_weekday_index,
            prim,
            accent,
            r_bars.max(0.30),
            if compact { 116.0 } else { 226.0 },
            ca,
        ),
        day_labels,
    ]
    .spacing(if compact { 8 } else { 12 })
    .width(Length::Fill);

    let peach_col = Color::from_rgb(0.992, 0.729, 0.455); // #FDBA74
    let ice_col = Color::from_rgb(0.576, 0.773, 0.992); // #93C5FD
    let is_night = s.peak_hour >= 19 || s.peak_hour < 5;
    let peak_window_range = format_peak_window_range(s.peak_hour);

    let unified_card = container(
        column![
            row![
                story_editorial_icon_tile(
                    Icon::Calendar,
                    16.0,
                    if compact { 32.0 } else { 38.0 },
                    peach_col,
                    ca
                ),
                column![
                    text("PEAK DAY")
                        .font(STORY_MONO)
                        .size(10.0)
                        .color(Color::from_rgba(0.76, 0.80, 0.86, 0.74 * ca)),
                    text(peak_day_name)
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 20 } else { 24 })
                        .line_height(1.05)
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                    text(format!("{} minutes listened", format_commas(peak_day_mins)))
                        .font(STORY_BODY_REGULAR)
                        .size(if compact { 11.5 } else { 12.5 })
                        .color(ca_color(peach_col, ca)),
                ]
                .spacing(1)
                .width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            story_hairline_divider(ca),
            row![
                story_editorial_icon_tile(
                    if is_night {
                        Icon::CrescentMoon
                    } else {
                        Icon::ClockOutline
                    },
                    16.0,
                    if compact { 32.0 } else { 38.0 },
                    ice_col,
                    ca,
                ),
                column![
                    text("PEAK TIME")
                        .font(STORY_MONO)
                        .size(10.0)
                        .color(Color::from_rgba(0.76, 0.80, 0.86, 0.74 * ca)),
                    text(peak_window_range)
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 20 } else { 24 })
                        .line_height(1.05)
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                    text(s.peak_window_label.clone())
                        .font(STORY_BODY_REGULAR)
                        .size(if compact { 11.5 } else { 12.5 })
                        .color(ca_color(ice_col, ca)),
                ]
                .spacing(1)
                .width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(if compact { 8 } else { 16 }),
    )
    .padding(if compact { [10, 14] } else { [20, 22] })
    .width(Length::Fill)
    .style(move |_| story_smoked_glass_style(16.0, ca));

    let right = column![
        unified_card,
        story_footer_note(
            Icon::Waveform,
            "Your soundtrack has a rhythm!".to_string(),
            accent,
            r_foot,
            ca,
        ),
    ]
    .spacing(if compact { 8 } else { 16 })
    .width(Length::Fill);

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 14.0, left),
        story_reveal_motion(elapsed, 0.10, 0.46, 18.0, right),
        compact,
        6,
        4,
        28.0,
    )
}

// --- Page 08: Your Music MBTI (Full Personality Reveal — Image 1 Slide 8) ---
fn story_p08_music_mbti<'a>(
    s: &RecapSummary,
    prim: Color,
    accent: Color,
    elapsed: f32,
    time_secs: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_hero = stagger_reveal(elapsed, 0.10, 0.48);
    let r_foot = stagger_reveal(elapsed, 0.34, 0.36);
    let mbti = &s.music_mbti;

    let mut style_chips = Row::new().spacing(8);
    for (idx, tag) in mbti.style_tags.iter().take(4).enumerate() {
        let is_first = idx == 0;
        style_chips = style_chips.push(story_tag_pill(
            tag.clone(),
            if is_first {
                Color::from_rgba(accent.r, accent.g, accent.b, 0.22 * ca)
            } else {
                Color::from_rgba(0.14, 0.15, 0.09, 0.88 * ca)
            },
            if is_first {
                ca_color(accent, ca)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, ca)
            },
            if is_first {
                Color::from_rgba(accent.r, accent.g, accent.b, 0.56 * ca)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.22 * ca)
            },
        ));
    }

    let left = column![
        text("Your music MBTI is...")
            .font(STORY_BODY_REGULAR)
            .size(if compact { 12.5 } else { 15.0 })
            .color(Color::from_rgba(0.490, 0.827, 0.988, ca)),
        row![
            text(mbti.code.clone())
                .font(STORY_SERIF_SEMIBOLD)
                .size(if compact { 38 } else { 72 })
                .line_height(0.95)
                .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
            text(mbti.archetype.clone())
                .font(STORY_SERIF_ITALIC)
                .size(if compact { 18 } else { 28 })
                .color(ca_color(accent, ca)),
        ]
        .spacing(12)
        .align_y(iced::alignment::Vertical::Bottom),
        text(mbti.roast_line.clone())
            .font(STORY_BODY_REGULAR)
            .size(if compact { 12.5 } else { 15.0 })
            .line_height(if compact { 1.28 } else { 1.4 })
            .color(Color::from_rgba(0.89, 0.91, 0.94, 0.92 * ca)),
        container(
            column![
                text("Your listening style:")
                    .font(STORY_MONO)
                    .size(if compact { 11.0 } else { 12.0 })
                    .color(Color::from_rgba(0.76, 0.80, 0.85, 0.88 * ca)),
                style_chips.wrap(),
            ]
            .spacing(if compact { 6 } else { 10 }),
        )
        .padding(if compact { [8, 12] } else { [16, 18] })
        .width(Length::Fill)
        .style(move |_| story_smoked_glass_style(if compact { 14.0 } else { 16.0 }, ca)),
        story_footer_note(
            Icon::Headphones,
            format!("{} • Music for a vivid mind.", mbti.top_genre),
            accent,
            r_foot.max(0.45),
            ca,
        ),
    ]
    .spacing(if compact { 6 } else { 14 })
    .width(Length::Fill);

    let mut letter_rows = Column::new()
        .spacing(if compact { 4 } else { 8 })
        .width(Length::Fill);
    let letter_cols = [
        Color::from_rgb(0.271, 0.875, 0.643), // #45DFA4
        Color::from_rgb(0.490, 0.827, 0.988), // #7DD3FC
        Color::from_rgb(0.271, 0.875, 0.643),
        Color::from_rgb(0.490, 0.827, 0.988),
    ];
    for (idx, (letter, meaning)) in mbti.letter_breakdown.iter().enumerate() {
        let chip_col = ca_color(letter_cols[idx % letter_cols.len()], ca);
        letter_rows = letter_rows.push(
            container(
                row![
                    container(
                        text(letter.clone())
                            .font(STORY_MONO_BOLD)
                            .size(if compact { 12.0 } else { 13.5 })
                            .color(chip_col)
                    )
                    .width(Length::Fixed(if compact { 24.0 } else { 28.0 }))
                    .height(Length::Fixed(if compact { 24.0 } else { 28.0 }))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(
                            chip_col.r,
                            chip_col.g,
                            chip_col.b,
                            0.12 * ca
                        ))),
                        border: Border {
                            color: Color::from_rgba(chip_col.r, chip_col.g, chip_col.b, 0.30 * ca),
                            width: 1.0,
                            radius: Radius::from(7.0),
                        },
                        ..Default::default()
                    }),
                    text(meaning.clone())
                        .font(STORY_BODY_REGULAR)
                        .size(if compact { 12.0 } else { 13.5 })
                        .color(Color::from_rgba(0.92, 0.94, 0.96, ca))
                        .width(Length::Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(if compact { [5, 10] } else { [10, 14] })
            .width(Length::Fill)
            .style(move |_| story_smoked_glass_style(if compact { 10.0 } else { 12.0 }, ca)),
        );
    }

    let emblem_sz = if compact { 88.0 } else { 196.0 };
    let right = column![
        mbti_emblem_canvas(
            &mbti.visual_motif,
            prim,
            accent,
            time_secs,
            r_hero.max(0.40),
            emblem_sz,
            ca,
        ),
        letter_rows,
    ]
    .spacing(if compact { 6 } else { 10 })
    .width(Length::Fill)
    .align_x(Alignment::Center);

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 14.0, left),
        story_reveal_motion(elapsed, 0.12, 0.48, 18.0, right),
        compact,
        5,
        5,
        26.0,
    )
}

// --- Page 09: Mood Breakdown (5-Axis Radar Chart — Image 1 Slide 9) ---
fn story_p09_mood_breakdown<'a>(
    s: &RecapSummary,
    accent: Color,
    elapsed: f32,
    time_secs: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_radar = stagger_reveal(elapsed, 0.10, 0.54);
    let r_bars = stagger_reveal(elapsed, 0.18, 0.44);
    let r_foot = stagger_reveal(elapsed, 0.34, 0.36);
    let m = &s.mood_scores;
    let radar_scores = [m.happy, m.chill, m.sad, m.energetic, m.calm];
    let radar_sz = if compact { 152.0 } else { 312.0 };

    let left = container(mood_radar_canvas(
        radar_scores,
        accent,
        r_radar.max(0.40),
        time_secs,
        radar_sz,
        ca,
    ))
    .padding(if compact { 2 } else { 6 })
    .align_x(Alignment::Center);

    let mood_items = [
        ("Happy", m.happy, Color::from_rgb(0.984, 0.749, 0.141)),
        ("Chill", m.chill, Color::from_rgb(0.220, 0.741, 0.973)),
        ("Sad", m.sad, Color::from_rgb(0.769, 0.710, 0.992)),
        (
            "Energetic",
            m.energetic,
            Color::from_rgb(0.984, 0.443, 0.522),
        ),
        ("Calm", m.calm, Color::from_rgb(0.204, 0.827, 0.600)),
    ];
    let mut meters = Column::new()
        .spacing(if compact { 6 } else { 11 })
        .width(Length::Fill);
    for (idx, (lbl, val, col)) in mood_items.iter().enumerate() {
        let local = stagger_reveal(elapsed, 0.14 + (idx as f32) * 0.05, 0.36).max(0.35);
        let fill_w = (if compact { 128.0 } else { 280.0 })
            * ((*val as f32) / 100.0).clamp(0.10, 1.0)
            * local
            * r_bars.max(0.45);
        let bar_col = ca_color(*col, ca);
        meters = meters.push(
            column![
                row![
                    text(*lbl)
                        .font(STORY_BODY_BOLD)
                        .size(13.0)
                        .color(Color::from_rgba(0.92, 0.94, 0.96, ca))
                        .width(Length::Fill),
                    text(format!("{val}%"))
                        .font(STORY_MONO_BOLD)
                        .size(12.0)
                        .color(bar_col),
                ]
                .align_y(Alignment::Center),
                container(
                    container(Space::new().width(Length::Fixed(fill_w)).height(6.0)).style(
                        move |_| container::Style {
                            background: Some(Background::Color(bar_col)),
                            border: Border {
                                radius: Radius::from(999.0),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    ),
                )
                .width(Length::Fill)
                .height(6.0)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        1.0,
                        1.0,
                        1.0,
                        0.08 * ca
                    ))),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            ]
            .spacing(5),
        );
    }

    let ice_mood = Color::from_rgb(0.729, 0.902, 0.992); // #BAE6FD
    let sky_tag = Color::from_rgb(0.220, 0.741, 0.973); // #38BDF8
    let right = column![
        column![
            text("Your moods")
                .font(STORY_SERIF_SEMIBOLD)
                .size(if compact { 24 } else { 44 })
                .line_height(1.0)
                .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
            text("in music")
                .font(STORY_SERIF_ITALIC)
                .size(if compact { 24 } else { 44 })
                .line_height(1.0)
                .color(ca_color(ice_mood, ca)),
        ]
        .spacing(2),
        story_tag_pill(
            m.dominant_mood.to_uppercase(),
            Color::from_rgba(sky_tag.r, sky_tag.g, sky_tag.b, 0.14 * ca),
            ca_color(sky_tag, ca),
            Color::from_rgba(sky_tag.r, sky_tag.g, sky_tag.b, 0.36 * ca),
        ),
        text(m.summary.clone())
            .font(STORY_BODY_REGULAR)
            .size(if compact { 12.5 } else { 13.5 })
            .color(Color::from_rgba(0.84, 0.86, 0.90, 0.88 * ca)),
        container(meters)
            .padding(if compact { [10, 14] } else { [16, 18] })
            .width(Length::Fill)
            .style(move |_| story_smoked_glass_style(16.0, ca)),
        story_footer_pill(
            Icon::GraphicEq,
            "A rollercoaster of emotions!".to_string(),
            sky_tag,
            r_foot.max(0.45),
            ca,
        ),
    ]
    .spacing(if compact { 6 } else { 11 })
    .width(Length::Fill);

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.46, 16.0, left),
        story_reveal_motion(elapsed, 0.10, 0.46, 16.0, right),
        compact,
        4,
        6,
        26.0,
    )
}

// --- Page 10: Listening Trends (Image 1 Slide 10, Zero YoY Comparison) ---
fn story_p10_listening_trends<'a>(
    s: &RecapSummary,
    accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_curve = stagger_reveal(elapsed, 0.10, 0.56);
    let r_foot = stagger_reveal(elapsed, 0.34, 0.36);

    let buckets = if s.monthly_buckets.is_empty() {
        vec![0_u64; 6]
    } else {
        s.monthly_buckets
            .iter()
            .map(|b| (b.play_time_ms.max(0) / 60_000) as u64)
            .collect()
    };
    let (peak_idx, peak_val) = buckets
        .iter()
        .enumerate()
        .max_by_key(|(_, v)| **v)
        .map_or((0, 0), |(i, v)| (i, *v));

    let peak_month_name = s
        .monthly_buckets
        .get(peak_idx)
        .map(|b| b.label.clone())
        .unwrap_or_else(|| "this season".to_string());
    let peak_month_short: String = peak_month_name.chars().take(3).collect();
    let peak_hours = peak_val as f32 / 60.0;
    let peak_tag = if peak_hours >= 1.0 {
        format!("{peak_month_short}\n{:.0}h", peak_hours)
    } else if peak_val > 0 {
        format!("{peak_month_short}\n{}m", peak_val)
    } else {
        String::new()
    };

    let active_months: Vec<u64> = buckets.iter().copied().filter(|&v| v > 0).collect();
    let avg_active = if active_months.is_empty() {
        0.0
    } else {
        active_months.iter().sum::<u64>() as f32 / active_months.len() as f32
    };
    let insight_sub = if active_months.len() > 1 && avg_active > 0.0 {
        let pct_above = (((peak_val as f32 - avg_active) / avg_active) * 100.0)
            .round()
            .max(0.0) as u64;
        format!(
            "+{pct_above}% above your monthly average • {:.1}h total",
            peak_hours
        )
    } else if peak_val > 0 {
        format!("{:.1} hours listened in {peak_month_name}", peak_hours)
    } else {
        "Keep listening each month to chart your momentum.".to_string()
    };

    let mut month_labels = Row::new().spacing(4).width(Length::Fill);
    if s.monthly_buckets.is_empty() {
        for lbl in ["Jan", "Mar", "May", "Jul", "Sep", "Nov"] {
            month_labels = month_labels.push(
                container(
                    text(lbl)
                        .font(FONT_MEDIUM)
                        .size(11)
                        .color(ca_color(TEXT_TERTIARY, ca)),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }
    } else {
        let stride = if s.monthly_buckets.len() > 8 && compact {
            2
        } else {
            1
        };
        for (i, b) in s.monthly_buckets.iter().enumerate() {
            if i % stride != 0 && i != peak_idx {
                continue;
            }
            let is_p = i == peak_idx && b.play_time_ms > 0;
            month_labels = month_labels.push(
                container(
                    text(b.label.clone())
                        .font(if is_p { FONT_BOLD } else { FONT_MEDIUM })
                        .size(11)
                        .color(if is_p {
                            ca_color(accent, ca)
                        } else {
                            ca_color(TEXT_TERTIARY, ca)
                        }),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }
    }

    let left = story_glass_panel_alpha(
        column![
            row![
                text("Your listening trends")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(if compact { 21 } else { 34 })
                    .color(Color::from_rgba(1.0, 1.0, 1.0, ca))
                    .width(Length::Fill),
                if !peak_tag.is_empty() {
                    Element::from(story_tag_pill(
                        format!("● {}", peak_tag.replace('\n', " / ")),
                        Color::from_rgba(0.078, 0.090, 0.125, 0.85 * ca),
                        Color::from_rgba(0.992, 0.729, 0.455, ca),
                        Color::from_rgba(0.992, 0.729, 0.455, 0.36 * ca),
                    ))
                } else {
                    Space::new().width(0).height(0).into()
                },
            ]
            .align_y(Alignment::Center),
            trends_area_canvas(
                buckets,
                peak_idx,
                peak_tag,
                accent,
                r_curve.max(0.40),
                if compact { 124.0 } else { 228.0 },
                ca,
            ),
            month_labels,
        ]
        .spacing(if compact { 8 } else { 12 })
        .width(Length::Fill),
        if compact { 18.0 } else { 20.0 },
        if compact { [10, 14] } else { [20, 22] },
        ca,
    );

    let peak_track_note = s
        .monthly_buckets
        .get(peak_idx)
        .and_then(|b| b.top_track.as_ref())
        .map(|tr| format!("Soundtracked by \"{}\" — {}", tr.title, tr.artist))
        .unwrap_or_else(|| "Your heaviest listening surge of the chapter.".to_string());

    let peach = Color::from_rgb(0.992, 0.729, 0.455); // #FDBA74
    let ice = Color::from_rgb(0.576, 0.773, 0.992); // #93C5FD
    let right = column![
        container(
            column![
                row![
                    icon_svg(Icon::ArrowForward, 15.0, ca_color(peach, ca)),
                    text(format!("You listened more in {peak_month_name}!"))
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 18 } else { 24 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text(insight_sub)
                    .font(STORY_BODY_BOLD)
                    .size(if compact { 12.5 } else { 13.5 })
                    .color(ca_color(peach, ca)),
                text(peak_track_note)
                    .font(STORY_BODY_REGULAR)
                    .size(if compact { 12.0 } else { 13.0 })
                    .color(Color::from_rgba(0.82, 0.85, 0.90, 0.86 * ca)),
            ]
            .spacing(if compact { 5 } else { 8 }),
        )
        .padding(if compact { [10, 14] } else { [20, 22] })
        .width(Length::Fill)
        .style(move |_| story_smoked_glass_style(16.0, ca)),
        container(
            row![
                column![
                    text(format!("{} DAYS", s.longest_streak_days))
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(if compact { 22 } else { 28 })
                        .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
                    text("Longest streak")
                        .font(STORY_BODY_REGULAR)
                        .size(if compact { 11.5 } else { 12.5 })
                        .color(Color::from_rgba(0.76, 0.79, 0.85, 0.84 * ca)),
                ]
                .spacing(2)
                .width(Length::Fill),
                container(Space::new().width(1.0).height(if compact {
                    34.0
                } else {
                    44.0
                }))
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        1.0,
                        1.0,
                        1.0,
                        0.12 * ca
                    ))),
                    ..Default::default()
                }),
                column![
                    text(format!(
                        "{} HOURS",
                        (s.total_play_time_ms.max(0) / 3_600_000)
                    ))
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(if compact { 22 } else { 28 })
                    .color(ca_color(ice, ca)),
                    text("Total momentum")
                        .font(STORY_BODY_REGULAR)
                        .size(if compact { 11.5 } else { 12.5 })
                        .color(Color::from_rgba(0.76, 0.79, 0.85, 0.84 * ca)),
                ]
                .spacing(2)
                .width(Length::Fill),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding(if compact { [10, 14] } else { [18, 22] })
        .width(Length::Fill)
        .style(move |_| story_smoked_glass_style(16.0, ca)),
        story_footer_note(
            Icon::GraphicEq,
            "Music keeps you going.".to_string(),
            Color::from_rgb(0.769, 0.710, 0.992),
            r_foot.max(0.45),
            ca,
        ),
    ]
    .spacing(if compact { 8 } else { 14 })
    .width(Length::Fill);

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 16.0, left),
        story_reveal_motion(elapsed, 0.12, 0.46, 16.0, right),
        compact,
        6,
        4,
        26.0,
    )
}

// --- Page 11: Your Vibe (Single Monumental Word — Image 1 Slide 11) ---
fn story_p11_your_vibe<'a>(
    s: &RecapSummary,
    prim: Color,
    accent: Color,
    elapsed: f32,
    time_secs: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_eyebrow = stagger_smooth(elapsed, 0.00, 0.42);
    let r_ring = stagger_smooth(elapsed, 0.06, 0.56);
    let r_word = stagger_smooth(elapsed, 0.14, 0.54);
    let r_desc = stagger_smooth(elapsed, 0.22, 0.50);
    let r_pill = stagger_smooth(elapsed, 0.30, 0.46);

    let a_eyebrow = ca * r_eyebrow;
    let a_ring = ca * r_ring;
    let a_word = ca * r_word;
    let a_desc = ca * r_desc;
    let a_pill = ca * r_pill;

    column![
        story_reveal_motion(
            elapsed,
            0.00,
            0.42,
            8.0,
            text("YOUR VIBE IN ONE WORD")
                .font(STORY_MONO_BOLD)
                .size(if compact { 11.5 } else { 12.5 })
                .color(Color::from_rgba(0.984, 0.573, 0.235, a_eyebrow))
                .align_x(iced::alignment::Horizontal::Center),
        ),
        story_reveal_motion(
            elapsed,
            0.06,
            0.56,
            10.0,
            vibe_eclipse_ring_canvas(
                prim,
                accent,
                time_secs,
                r_ring,
                if compact { 124.0 } else { 200.0 },
                a_ring,
            ),
        ),
        story_reveal_motion(
            elapsed,
            0.14,
            0.54,
            12.0,
            text(s.vibe.word.clone())
                .font(STORY_SERIF_ITALIC)
                .size(if compact { 48 } else { 88 })
                .line_height(0.98)
                .color(Color::from_rgba(1.0, 1.0, 1.0, a_word))
                .align_x(iced::alignment::Horizontal::Center),
        ),
        story_reveal_motion(
            elapsed,
            0.22,
            0.50,
            10.0,
            container(
                text(s.vibe.description.clone())
                    .font(STORY_BODY_REGULAR)
                    .size(if compact { 14.0 } else { 16.5 })
                    .color(Color::from_rgba(0.84, 0.87, 0.91, 0.90 * a_desc))
                    .align_x(iced::alignment::Horizontal::Center),
            )
            .max_width(540.0),
        ),
        story_reveal_motion(
            elapsed,
            0.30,
            0.46,
            8.0,
            story_footer_pill(
                Icon::VinylDisc,
                s.vibe.subtitle.clone(),
                accent,
                r_pill,
                a_pill,
            ),
        ),
    ]
    .spacing(if compact { 8 } else { 14 })
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .into()
}

// --- Page 12: Listening Facts (Image 1 Slide 12 Dark Wine Cards) ---
fn story_p12_listening_facts<'a>(
    s: &RecapSummary,
    accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let r_foot = stagger_reveal(elapsed, 0.34, 0.36);
    let saved_total = s.library_saved_count.max(s.unique_tracks);
    let liked_total = s.library_liked_count.max(s.total_plays);

    let fact_card = |idx: usize, icon: Icon, copy: String| -> Element<'a, Message> {
        let row_rev = stagger_smooth(elapsed, 0.10 + (idx as f32) * 0.08, 0.44).max(0.55);
        let icon_col = match idx {
            0 => Color::from_rgb(0.490, 0.827, 0.988), // sky mist
            1 => Color::from_rgb(0.271, 0.875, 0.643), // emerald
            _ => Color::from_rgb(0.95, 0.96, 0.98),    // crisp silver
        };
        container(
            row![
                story_editorial_icon_tile(icon, 17.0, 38.0, icon_col, ca),
                text(copy)
                    .font(STORY_BODY_REGULAR)
                    .size(if compact { 14.5 } else { 16.0 })
                    .color(Color::from_rgba(
                        0.94,
                        0.95,
                        0.98,
                        (0.45 + 0.55 * row_rev) * ca
                    ))
                    .width(Length::Fill),
                text(format!("0{}", idx + 1))
                    .font(STORY_MONO)
                    .size(11.0)
                    .color(Color::from_rgba(0.65, 0.70, 0.78, 0.55 * ca)),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .padding(if compact { [10, 14] } else { [16, 20] })
        .width(Length::Fill)
        .style(move |_| story_smoked_glass_style(16.0, ca))
        .into()
    };

    let left = column![
        column![
            text("Some fun")
                .font(STORY_SERIF_SEMIBOLD)
                .size(if compact { 28 } else { 50 })
                .line_height(1.0)
                .color(Color::from_rgba(1.0, 1.0, 1.0, ca)),
            text("facts!")
                .font(STORY_SERIF_ITALIC)
                .size(if compact { 28 } else { 50 })
                .line_height(1.0)
                .color(ca_color(accent, ca)),
        ]
        .spacing(2),
        text(format!(
            "Spread across {} active days with a {} day longest streak.",
            s.active_days_count.max(1),
            s.longest_streak_days
        ))
        .font(STORY_BODY_REGULAR)
        .size(if compact { 13.0 } else { 14.5 })
        .color(Color::from_rgba(0.84, 0.87, 0.90, 0.88 * ca)),
        story_footer_pill(
            Icon::VinylDisc,
            "Every stream leaves a trace.".to_string(),
            accent,
            r_foot.max(0.45),
            ca,
        ),
    ]
    .spacing(if compact { 8 } else { 14 })
    .width(Length::Fill);

    let right = column![
        fact_card(
            0,
            Icon::Headphones,
            format!(
                "You listened to {} different artists.",
                format_commas(s.unique_artists as u64)
            ),
        ),
        fact_card(
            1,
            Icon::RecordSleeve,
            format!(
                "You collected {} tracks in your rotation & library.",
                format_commas(saved_total as u64)
            ),
        ),
        fact_card(
            2,
            if s.library_liked_count > 0 {
                Icon::Favorite
            } else {
                Icon::Waveform
            },
            if s.library_liked_count > 0 {
                format!(
                    "You liked {} songs across {} total plays.",
                    format_commas(s.library_liked_count as u64),
                    format_commas(s.total_plays as u64)
                )
            } else {
                format!(
                    "You pressed play {} times!",
                    format_commas(liked_total as u64)
                )
            },
        ),
    ]
    .spacing(if compact { 8 } else { 12 })
    .width(Length::Fill);

    story_stage_two_col(
        story_reveal_motion(elapsed, 0.00, 0.44, 14.0, left),
        story_reveal_motion(elapsed, 0.12, 0.46, 18.0, right),
        compact,
        4,
        6,
        26.0,
    )
}

// --- Page 13: Outro (Serene Poetic Closing + Clean Editorial Hierarchy) ---
fn story_p13_outro<'a>(
    app: &'a RecordLabsApp,
    s: &RecapSummary,
    accent: Color,
    elapsed: f32,
    compact: bool,
    ca: f32,
) -> Element<'a, Message> {
    let _ = app;
    let r_badge = stagger_smooth(elapsed, 0.00, 0.44);
    let r_title = stagger_smooth(elapsed, 0.08, 0.54);
    let r_sub = stagger_smooth(elapsed, 0.18, 0.48);
    let r_card = stagger_smooth(elapsed, 0.26, 0.52);

    let a_badge = ca * r_badge;
    let a_title = ca * r_title;
    let a_sub = ca * r_sub;
    let a_card = ca * r_card;

    let ink = Color::from_rgba(0.05, 0.05, 0.07, a_card);

    let primary_share = button(
        container(
            row![
                icon_svg(Icon::Share, 15.0, ink),
                text("Share & Export Recap")
                    .font(STORY_BODY_BOLD)
                    .size(13.5)
                    .color(ink),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    )
    .padding([13, 20])
    .width(Length::Fill)
    .style(move |_, st| {
        let hover = matches!(st, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(Color::from_rgba(
                if hover { 0.94 } else { 1.0 },
                if hover { 0.93 } else { 0.992 },
                if hover { 0.90 } else { 0.969 }, // #FFFDF7 exact Stitch
                a_card,
            ))),
            text_color: ink,
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        }
    })
    .on_press(Message::OpenRecapExportPicker {
        format: RecapCardFormat::Story9x16,
        default_target: RecapExportTarget::CompleteSummary,
    });

    let _ = accent;
    let btn_icon_col = Color::from_rgba(0.92, 0.94, 0.97, 0.88 * a_card);
    let save_pl_btn = button(
        container(
            row![
                icon_svg(Icon::PlaylistAdd, 14.0, btn_icon_col),
                text(format!("Save {} Playlist", s.period.label()))
                    .font(STORY_BODY_BOLD)
                    .size(12.5)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, a_card)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    )
    .padding([10, 12])
    .width(Length::FillPortion(1))
    .style(move |_, st| story_pill_btn_style(st, a_card))
    .on_press(Message::SaveRecapPlaylist);

    let replay_btn = button(
        container(
            row![
                icon_svg(Icon::Refresh, 14.0, btn_icon_col),
                text("Replay")
                    .font(STORY_BODY_BOLD)
                    .size(12.5)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, a_card)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center),
    )
    .padding([10, 12])
    .width(Length::FillPortion(1))
    .style(move |_, st| story_pill_btn_style(st, a_card))
    .on_press(Message::RecapStoryGoto(0));

    let action_card = container(story_glass_panel_alpha(
        column![
            primary_share,
            row![save_pl_btn, replay_btn]
                .spacing(10)
                .width(Length::Fill)
                .align_y(Alignment::Center),
        ]
        .spacing(if compact { 8 } else { 10 })
        .width(Length::Fill),
        if compact { 18.0 } else { 22.0 },
        if compact { [12, 14] } else { [14, 14] },
        a_card,
    ))
    .max_width(if compact { 360.0 } else { 420.0 })
    .width(Length::Fill);

    let brand_emblem = container(story_brand_badge_icon(38.0, a_badge))
        .width(Length::Fixed(54.0))
        .height(Length::Fixed(54.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| story_smoked_glass_style(15.0, a_badge));

    let ice_outro = Color::from_rgb(0.576, 0.773, 0.992); // #93C5FD
    if compact {
        return column![
            Space::new().height(26),
            story_reveal_motion(elapsed, 0.00, 0.44, 8.0, brand_emblem),
            story_reveal_motion(
                elapsed,
                0.08,
                0.54,
                12.0,
                column![
                    text("Thanks for being\npart of our")
                        .font(STORY_SERIF_SEMIBOLD)
                        .size(36)
                        .line_height(1.02)
                        .color(Color::from_rgba(1.0, 1.0, 1.0, a_title))
                        .align_x(iced::alignment::Horizontal::Center),
                    text("music journey.")
                        .font(STORY_SERIF_ITALIC)
                        .size(36)
                        .line_height(1.02)
                        .color(ca_color(ice_outro, a_title))
                        .align_x(iced::alignment::Horizontal::Center),
                ]
                .spacing(2)
                .align_x(Alignment::Center),
            ),
            story_reveal_motion(
                elapsed,
                0.18,
                0.48,
                10.0,
                text("Keep spinning what moves you.")
                    .font(STORY_BODY_REGULAR)
                    .size(14.5)
                    .color(Color::from_rgba(0.84, 0.87, 0.91, 0.85 * a_sub))
                    .align_x(iced::alignment::Horizontal::Center),
            ),
            Space::new().height(20),
            story_reveal_motion(elapsed, 0.26, 0.52, 12.0, action_card),
        ]
        .spacing(14)
        .width(Length::Fill)
        .height(Length::Shrink)
        .align_x(Alignment::Center)
        .into();
    }

    column![
        story_reveal_motion(elapsed, 0.00, 0.44, 8.0, brand_emblem),
        story_reveal_motion(
            elapsed,
            0.08,
            0.54,
            12.0,
            column![
                text("Thanks for being\npart of our")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(56)
                    .line_height(1.02)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, a_title))
                    .align_x(iced::alignment::Horizontal::Center),
                text("music journey.")
                    .font(STORY_SERIF_ITALIC)
                    .size(56)
                    .line_height(1.02)
                    .color(ca_color(ice_outro, a_title))
                    .align_x(iced::alignment::Horizontal::Center),
            ]
            .spacing(2)
            .align_x(Alignment::Center),
        ),
        story_reveal_motion(
            elapsed,
            0.18,
            0.48,
            10.0,
            text("Keep spinning what moves you.")
                .font(STORY_BODY_REGULAR)
                .size(16.5)
                .color(Color::from_rgba(0.84, 0.87, 0.91, 0.85 * a_sub))
                .align_x(iced::alignment::Horizontal::Center),
        ),
        Space::new().height(22),
        story_reveal_motion(elapsed, 0.26, 0.52, 12.0, action_card),
    ]
    .spacing(14)
    .width(Length::Fill)
    .height(Length::Shrink)
    .align_x(Alignment::Center)
    .into()
}

fn current_ym_fallback() -> (u32, i32) {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let (y, m, _, _, _, _) = rl_store::recap::unix_ms_to_ymd_hms(ms, 0);
    (m, y)
}

pub(crate) fn view_recap_export_preview_card<'a>(
    app: &'a RecordLabsApp,
    target: RecapExportTarget,
    selected: bool,
    is_square: bool,
    theme_idx: usize,
) -> Element<'a, Message> {
    let s = &app.recap_summary;
    let card_w = if is_square { 226.0 } else { 184.0 };
    let card_h = if is_square { 226.0 } else { 292.0 };
    let slide_idx = match target {
        RecapExportTarget::CompleteSummary => None,
        RecapExportTarget::StorySlide(i) => Some(i.min(RECAP_STORY_SLIDE_COUNT - 1)),
    };
    let bg_params = match slide_idx {
        Some(i) => CosmicStorySlideParams::for_slide(i, &s.music_mbti.code),
        None => CosmicStorySlideParams::for_card_theme(theme_idx),
    };
    let acc = bg_params.accent_color();

    let badge_text = match slide_idx {
        Some(i) => format!("PAGE {:02}", i + 1),
        None => "ALL-IN-ONE".to_string(),
    };

    let preview_body: Element<'a, Message> = match slide_idx {
        None => {
            let cover_url = s
                .top_tracks
                .first()
                .and_then(|t| t.track.artwork_url.as_deref());
            column![
                row![
                    artwork_box(app, cover_url, 46.0, 9.0, Icon::VinylDisc),
                    column![
                        text(s.period.label().to_uppercase())
                            .font(STORY_MONO_BOLD)
                            .size(11.5)
                            .color(Color::WHITE),
                        text(format!(
                            "{} • {}",
                            format_minutes_only(s.total_play_time_ms),
                            s.music_mbti.code
                        ))
                        .font(STORY_BODY_REGULAR)
                        .size(10.5)
                        .color(acc),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                container(
                    column![
                        text("TOP PICKS & VIBE")
                            .font(STORY_MONO_BOLD)
                            .size(9.0)
                            .color(acc),
                        text(s.top_tracks.first().map_or(
                            "No tracks yet".to_string(),
                            |t| format!("#1 {}", truncate_chars(&t.track.title, 18))
                        ))
                        .font(STORY_BODY_BOLD)
                        .size(11.0)
                        .color(Color::WHITE),
                        text(
                            s.top_artists
                                .first()
                                .map_or("Artist".to_string(), |a| format!(
                                    "Artist: {}",
                                    truncate_chars(&a.name, 16)
                                ))
                        )
                        .font(STORY_BODY_REGULAR)
                        .size(10.0)
                        .color(Color::from_rgba(0.88, 0.90, 0.96, 0.84)),
                    ]
                    .spacing(4),
                )
                .padding([8, 10])
                .width(Length::Fill)
                .style(|_| story_smoked_glass_style(10.0, 0.92)),
            ]
            .spacing(10)
            .into()
        }
        Some(0) => {
            let period_lbl = match s.period {
                RecapPeriod::AllTime => "All-Time".to_string(),
                RecapPeriod::Year(y) => y.to_string(),
                RecapPeriod::Month { .. } => s.period.label(),
            };
            column![
                text("Your\nMusic")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(24)
                    .line_height(0.98)
                    .color(Color::WHITE),
                text("Recap")
                    .font(STORY_SERIF_ITALIC)
                    .size(24)
                    .line_height(0.98)
                    .color(Color::from_rgb(0.729, 0.902, 0.992)),
                text(period_lbl.to_uppercase())
                    .font(STORY_MONO_BOLD)
                    .size(13)
                    .color(Color::from_rgb(0.984, 0.749, 0.141)),
                text(format!("{} streams", format_commas(s.total_plays as u64)))
                    .font(STORY_BODY_REGULAR)
                    .size(10.5)
                    .color(Color::from_rgba(0.92, 0.93, 0.96, 0.84)),
            ]
            .spacing(5)
            .into()
        }
        Some(1) => column![
            text("You listened for")
                .font(STORY_BODY_REGULAR)
                .size(11.0)
                .color(Color::from_rgb(0.576, 0.773, 0.992)),
            text(format_minutes_only(s.total_play_time_ms))
                .font(STORY_SERIF_SEMIBOLD)
                .size(26)
                .color(Color::WHITE),
            text(format_minutes_human(s.total_play_time_ms))
                .font(STORY_SERIF_ITALIC)
                .size(14.0)
                .color(Color::from_rgb(0.769, 0.710, 0.992)),
        ]
        .spacing(5)
        .into(),
        Some(2) => {
            let mut rows = Column::new().spacing(5).width(Length::Fill);
            for (i, t) in s.top_tracks.iter().take(3).enumerate() {
                rows = rows.push(
                    row![
                        text(format!("{}", i + 1))
                            .font(STORY_MONO_BOLD)
                            .size(10.5)
                            .color(acc),
                        artwork_box(
                            app,
                            t.track.artwork_url.as_deref(),
                            24.0,
                            5.0,
                            Icon::MusicNote
                        ),
                        text(truncate_chars(&t.track.title, 15))
                            .font(STORY_BODY_BOLD)
                            .size(10.5)
                            .color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                );
            }
            column![
                text("Your top songs")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(18)
                    .color(Color::WHITE),
                rows,
            ]
            .spacing(8)
            .into()
        }
        Some(3) => {
            let mut rows = Column::new().spacing(5).width(Length::Fill);
            for (i, ar) in s.top_artists.iter().take(3).enumerate() {
                rows = rows.push(
                    row![
                        text(format!("{}", i + 1))
                            .font(STORY_MONO_BOLD)
                            .size(10.5)
                            .color(acc),
                        artwork_box(
                            app,
                            app.recap_artist_avatar_url(&ar.name, ar.artwork_url.as_deref()),
                            24.0,
                            12.0,
                            Icon::Person,
                        ),
                        text(truncate_chars(&ar.name, 15))
                            .font(STORY_BODY_BOLD)
                            .size(10.5)
                            .color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                );
            }
            column![
                text("Your top artists")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(18)
                    .color(Color::WHITE),
                rows,
            ]
            .spacing(8)
            .into()
        }
        Some(4) => {
            let top = s.top_albums.first();
            column![
                text("Your top albums")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(18)
                    .color(Color::WHITE),
                artwork_box(
                    app,
                    top.and_then(|a| a.artwork_url.as_deref()),
                    64.0,
                    10.0,
                    Icon::Album,
                ),
                text(top.map_or("Top Album".to_string(), |a| truncate_chars(&a.title, 18)))
                    .font(STORY_BODY_BOLD)
                    .size(11.5)
                    .color(Color::WHITE),
            ]
            .spacing(7)
            .into()
        }
        Some(5) => {
            let slices: Vec<u32> = if s.genre_breakdown.is_empty() {
                vec![40, 30, 30]
            } else {
                s.genre_breakdown.iter().map(|g| g.share_pct).collect()
            };
            column![
                text("Music by genre")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(18)
                    .color(Color::WHITE),
                container(genre_donut_canvas(slices, 1.0, 0.0, 82.0, 1.0))
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
                text(
                    s.genre_breakdown
                        .first()
                        .map_or("Eclectic".to_string(), |g| format!(
                            "#1 {} ({}%)",
                            g.name, g.share_pct
                        ))
                )
                .font(STORY_MONO)
                .size(10.5)
                .color(acc),
            ]
            .spacing(6)
            .into()
        }
        Some(6) => column![
            text("Listening activity")
                .font(STORY_SERIF_SEMIBOLD)
                .size(17.5)
                .color(Color::WHITE),
            weekly_activity_canvas(
                s.day_of_week_minutes,
                s.peak_weekday_index,
                acc,
                acc,
                1.0,
                56.0,
                1.0,
            ),
            text(format!(
                "{} • {}",
                weekday_full_name(s.peak_weekday_index),
                format_peak_window_range(s.peak_hour)
            ))
            .font(STORY_MONO)
            .size(10.0)
            .color(acc),
        ]
        .spacing(6)
        .into(),
        Some(7) => column![
            text("Music MBTI")
                .font(STORY_MONO)
                .size(10.0)
                .color(Color::from_rgb(0.490, 0.827, 0.988)),
            text(s.music_mbti.code.clone())
                .font(STORY_SERIF_SEMIBOLD)
                .size(34)
                .color(Color::WHITE),
            text(s.music_mbti.archetype.clone())
                .font(STORY_SERIF_ITALIC)
                .size(15.0)
                .color(acc),
        ]
        .spacing(4)
        .into(),
        Some(8) => {
            let m = &s.mood_scores;
            column![
                text("Mood breakdown")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(17.5)
                    .color(Color::WHITE),
                container(mood_radar_canvas(
                    [m.happy, m.chill, m.sad, m.energetic, m.calm],
                    acc,
                    1.0,
                    0.0,
                    92.0,
                    1.0,
                ))
                .width(Length::Fill)
                .align_x(Alignment::Center),
                text(m.dominant_mood.clone())
                    .font(STORY_MONO_BOLD)
                    .size(10.5)
                    .color(acc),
            ]
            .spacing(4)
            .into()
        }
        Some(9) => {
            let vals: Vec<u64> = if s.monthly_buckets.is_empty() {
                vec![1, 2, 4, 3, 5, 4]
            } else {
                s.monthly_buckets
                    .iter()
                    .map(|b| (b.play_time_ms.max(0) / 60_000) as u64)
                    .collect()
            };
            let pk = vals
                .iter()
                .enumerate()
                .max_by_key(|(_, v)| **v)
                .map_or(0, |(i, _)| i);
            column![
                text("Listening trends")
                    .font(STORY_SERIF_SEMIBOLD)
                    .size(17.5)
                    .color(Color::WHITE),
                trends_area_canvas(vals, pk, String::new(), acc, 1.0, 74.0, 1.0),
                text(format!("{} day streak", s.longest_streak_days))
                    .font(STORY_MONO)
                    .size(10.5)
                    .color(acc),
            ]
            .spacing(6)
            .into()
        }
        Some(10) => column![
            text("YOUR VIBE")
                .font(STORY_MONO)
                .size(9.5)
                .color(Color::from_rgb(0.984, 0.573, 0.235)),
            text(s.vibe.word.clone())
                .font(STORY_SERIF_ITALIC)
                .size(28)
                .color(Color::WHITE),
            container(vibe_eclipse_ring_canvas(
                bg_params.primary_color(),
                acc,
                0.0,
                1.0,
                58.0,
                1.0
            ))
            .width(Length::Fill)
            .align_x(Alignment::Center),
        ]
        .spacing(5)
        .into(),
        Some(11) => column![
            text("Listening facts")
                .font(STORY_SERIF_SEMIBOLD)
                .size(18)
                .color(Color::WHITE),
            text(format!(
                "{} artists",
                format_commas(s.unique_artists as u64)
            ))
            .font(STORY_BODY_BOLD)
            .size(12.0)
            .color(acc),
            text(format!("{} streams", format_commas(s.total_plays as u64)))
                .font(STORY_MONO)
                .size(10.5)
                .color(Color::from_rgba(0.90, 0.92, 0.95, 0.85)),
        ]
        .spacing(6)
        .into(),
        _ => column![
            story_brand_badge_icon(24.0, 1.0),
            text("Thanks for\nspinning with us.")
                .font(STORY_SERIF_SEMIBOLD)
                .size(18.5)
                .line_height(1.04)
                .color(Color::WHITE),
            text(s.period.label().to_uppercase())
                .font(STORY_MONO)
                .size(10.0)
                .color(Color::from_rgb(0.576, 0.773, 0.992)),
        ]
        .spacing(8)
        .into(),
    };

    let card_fg = container(
        column![
            row![
                container(
                    text(badge_text)
                        .font(STORY_MONO_BOLD)
                        .size(9.5)
                        .color(if selected { acc } else { Color::WHITE }),
                )
                .padding([3, 8])
                .style(|_| story_smoked_glass_style(999.0, 0.92)),
                Space::new().width(Length::Fill),
                if selected {
                    Element::from(icon_svg(Icon::CheckCircle, 16.0, acc))
                } else {
                    Element::from(Space::new().width(0).height(0))
                },
            ]
            .align_y(Alignment::Center),
            Space::new().height(6),
            container(preview_body).height(Length::Fill),
            row![
                story_brand_badge_icon(14.0, 1.0),
                text(target.label())
                    .font(STORY_BODY_BOLD)
                    .size(10.5)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.88)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(12)
    .width(Length::Fixed(card_w))
    .height(Length::Fixed(card_h));

    let visual_card = container(
        stack![
            shader(CosmicStoryBackdrop {
                params: bg_params,
                time_secs: app.ambient_time_secs,
                alpha: 1.0,
            })
            .width(Length::Fixed(card_w))
            .height(Length::Fixed(card_h)),
            card_fg,
        ]
        .width(Length::Fixed(card_w))
        .height(Length::Fixed(card_h)),
    )
    .clip(true)
    .style(move |_| container::Style {
        border: Border {
            color: if selected {
                acc
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.16)
            },
            width: if selected { 2.2 } else { 1.0 },
            radius: Radius::from(18.0),
        },
        ..Default::default()
    });

    button(visual_card)
        .padding(0)
        .style(|_, st| theme::row_btn_style(false, st))
        .on_press(Message::SetRecapExportTarget(target))
        .into()
}

// ---------------------------------------------------------------------------
// 4. Pure-Rust Share Card PNG Renderer (`Story 9:16` & `Square 1:1`)
// ---------------------------------------------------------------------------

type CardGlyphBmp = Option<(u32, u32, f32, f32, Vec<u8>)>;
static CARD_GLYPH_CACHE: OnceLock<Mutex<HashMap<(char, u16), CardGlyphBmp>>> = OnceLock::new();
static CARD_STORY_GLYPH_CACHE: OnceLock<Mutex<HashMap<(StoryCardFont, char, u16), CardGlyphBmp>>> =
    OnceLock::new();

fn cached_card_glyph(ch: char, em_px: f32) -> CardGlyphBmp {
    let key_em = (em_px * 2.0).round().clamp(16.0, 220.0) as u16;
    let q_em = f32::from(key_em) * 0.5;
    let cache = CARD_GLYPH_CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(512)));
    if let Ok(mut guard) = cache.lock() {
        if let Some(hit) = guard.get(&(ch, key_em)) {
            return hit.clone();
        }
        let bmp = rasterize_glyph_alpha_bitmap(ch, q_em);
        if guard.len() > 4096 {
            guard.clear();
        }
        guard.insert((ch, key_em), bmp.clone());
        return bmp;
    }
    rasterize_glyph_alpha_bitmap(ch, q_em)
}

fn cached_story_card_glyph(font: StoryCardFont, ch: char, em_px: f32) -> CardGlyphBmp {
    let key_em = (em_px * 2.0).round().clamp(16.0, 256.0) as u16;
    let q_em = f32::from(key_em) * 0.5;
    let cache = CARD_STORY_GLYPH_CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(1024)));
    if let Ok(mut guard) = cache.lock() {
        if let Some(hit) = guard.get(&(font, ch, key_em)) {
            return hit.clone();
        }
        let bmp = rasterize_story_font_glyph(font, ch, q_em);
        if guard.len() > 6144 {
            guard.clear();
        }
        guard.insert((font, ch, key_em), bmp.clone());
        return bmp;
    }
    rasterize_story_font_glyph(font, ch, q_em)
}

#[inline]
fn blend_rgba_pixel(data: &mut [u8], idx: usize, sr: f32, sg: f32, sb: f32, sa: f32) {
    let a = sa.clamp(0.0, 1.0);
    if a <= 0.002 {
        return;
    }
    let off = idx * 4;
    let inv = 1.0 - a;
    data[off] = ((sr * 255.0 * a) + f32::from(data[off]) * inv)
        .clamp(0.0, 255.0)
        .round() as u8;
    data[off + 1] = ((sg * 255.0 * a) + f32::from(data[off + 1]) * inv)
        .clamp(0.0, 255.0)
        .round() as u8;
    data[off + 2] = ((sb * 255.0 * a) + f32::from(data[off + 2]) * inv)
        .clamp(0.0, 255.0)
        .round() as u8;
    data[off + 3] = 255;
}

#[inline]
fn sd_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, rad: f32) -> f32 {
    let r = rad.min(hw).min(hh);
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

struct CardCanvas<'a> {
    data: &'a mut [u8],
    bw: u32,
    bh: u32,
}

impl<'a> CardCanvas<'a> {
    fn fill_rect(&mut self, rect: [f32; 4], rad: f32, fill: [f32; 4], border: Option<[f32; 4]>) {
        let [x, y, w, h] = rect;
        let x0 = x.floor().max(0.0) as i32;
        let x1 = (x + w).ceil().min(self.bw as f32) as i32;
        let y0 = y.floor().max(0.0) as i32;
        let y1 = (y + h).ceil().min(self.bh as f32) as i32;
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hw = w * 0.5;
        let hh = h * 0.5;
        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            let row_off = py as usize * self.bw as usize;
            for px in x0..x1 {
                let d = sd_box(px as f32 + 0.5, fy, cx, cy, hw, hh, rad);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_rgba_pixel(
                        self.data,
                        row_off + px as usize,
                        fill[0],
                        fill[1],
                        fill[2],
                        fill[3] * cov,
                    );
                }
                if let Some(bc) = border {
                    let ring_d = (d + 0.75).abs() - 0.75;
                    let bcov = (0.5 - ring_d).clamp(0.0, 1.0) * cov;
                    if bcov > 0.0 {
                        blend_rgba_pixel(
                            self.data,
                            row_off + px as usize,
                            bc[0],
                            bc[1],
                            bc[2],
                            bc[3] * bcov,
                        );
                    }
                }
            }
        }
    }

    fn draw_cover(&mut self, cover: (&[u8], u32, u32), dx: f32, dy: f32, size: f32, rad: f32) {
        let (src, sw, sh) = cover;
        if sw == 0 || sh == 0 || src.len() < (sw as usize * sh as usize * 4) {
            return;
        }
        let x0 = dx.floor().max(0.0) as i32;
        let x1 = (dx + size).ceil().min(self.bw as f32) as i32;
        let y0 = dy.floor().max(0.0) as i32;
        let y1 = (dy + size).ceil().min(self.bh as f32) as i32;
        let cx = dx + size * 0.5;
        let cy = dy + size * 0.5;
        let half = size * 0.5;

        for py in y0..y1 {
            let v = ((py as f32 - dy) / size).clamp(0.0, 0.9999);
            let sy = (v * sh as f32) as usize;
            let fy = py as f32 + 0.5;
            let row_off = py as usize * self.bw as usize;
            for px in x0..x1 {
                let d = sd_box(px as f32 + 0.5, fy, cx, cy, half, half, rad);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let u = ((px as f32 - dx) / size).clamp(0.0, 0.9999);
                let sx = (u * sw as f32) as usize;
                let soff = (sy * sw as usize + sx) * 4;
                blend_rgba_pixel(
                    self.data,
                    row_off + px as usize,
                    f32::from(src[soff]) / 255.0,
                    f32::from(src[soff + 1]) / 255.0,
                    f32::from(src[soff + 2]) / 255.0,
                    cov,
                );
            }
        }
    }

    fn draw_cover_circle(&mut self, cover: (&[u8], u32, u32), dx: f32, dy: f32, size: f32) {
        self.draw_cover(cover, dx, dy, size, size * 0.5);
    }

    fn draw_circle(&mut self, cx: f32, cy: f32, radius: f32, fill: [f32; 4]) {
        if radius <= 0.1 || fill[3] <= 0.002 {
            return;
        }
        let x0 = (cx - radius - 1.0).floor().max(0.0) as i32;
        let x1 = (cx + radius + 1.0).ceil().min(self.bw as f32) as i32;
        let y0 = (cy - radius - 1.0).floor().max(0.0) as i32;
        let y1 = (cy + radius + 1.0).ceil().min(self.bh as f32) as i32;
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            let row_off = py as usize * self.bw as usize;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let dist = dx.hypot(dy) - radius;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_rgba_pixel(
                        self.data,
                        row_off + px as usize,
                        fill[0],
                        fill[1],
                        fill[2],
                        fill[3] * cov,
                    );
                }
            }
        }
    }

    fn draw_radial_glow(&mut self, cx: f32, cy: f32, radius: f32, col: [f32; 3], peak_alpha: f32) {
        if radius <= 1.0 || peak_alpha <= 0.002 {
            return;
        }
        let x0 = (cx - radius).floor().max(0.0) as i32;
        let x1 = (cx + radius).ceil().min(self.bw as f32) as i32;
        let y0 = (cy - radius).floor().max(0.0) as i32;
        let y1 = (cy + radius).ceil().min(self.bh as f32) as i32;
        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy) / radius;
            let row_off = py as usize * self.bw as usize;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx) / radius;
                let r2 = dx * dx + dy * dy;
                if r2 < 1.0 {
                    let w = (1.0 - r2).powi(2) * peak_alpha;
                    blend_rgba_pixel(self.data, row_off + px as usize, col[0], col[1], col[2], w);
                }
            }
        }
    }

    fn draw_line(&mut self, x0f: f32, y0f: f32, x1f: f32, y1f: f32, width: f32, col: [f32; 4]) {
        let hw = (width * 0.5).max(0.5);
        let pad = hw + 1.5;
        let x0 = x0f.min(x1f).sub(pad).floor().max(0.0) as i32;
        let x1 = x0f.max(x1f).add(pad).ceil().min(self.bw as f32) as i32;
        let y0 = y0f.min(y1f).sub(pad).floor().max(0.0) as i32;
        let y1 = y0f.max(y1f).add(pad).ceil().min(self.bh as f32) as i32;
        let vx = x1f - x0f;
        let vy = y1f - y0f;
        let len2 = (vx * vx + vy * vy).max(0.0001);
        for py in y0..y1 {
            let ppy = py as f32 + 0.5;
            let row_off = py as usize * self.bw as usize;
            for px in x0..x1 {
                let ppx = px as f32 + 0.5;
                let t = (((ppx - x0f) * vx + (ppy - y0f) * vy) / len2).clamp(0.0, 1.0);
                let dist = (ppx - (x0f + vx * t)).hypot(ppy - (y0f + vy * t)) - hw;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_rgba_pixel(
                        self.data,
                        row_off + px as usize,
                        col[0],
                        col[1],
                        col[2],
                        col[3] * cov,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ring_arc(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        start_ang: f32,
        end_ang: f32,
        col: [f32; 4],
    ) {
        let outer = radius + thickness * 0.5 + 1.5;
        let x0 = (cx - outer).floor().max(0.0) as i32;
        let x1 = (cx + outer).ceil().min(self.bw as f32) as i32;
        let y0 = (cy - outer).floor().max(0.0) as i32;
        let y1 = (cy + outer).ceil().min(self.bh as f32) as i32;
        let half_t = thickness * 0.5;
        let span = (end_ang - start_ang).max(0.0);
        let full_circle = span >= std::f32::consts::TAU - 0.002;
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            let row_off = py as usize * self.bw as usize;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let d_ring = (dx.hypot(dy) - radius).abs() - half_t;
                let cov = (0.5 - d_ring).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                if !full_circle {
                    let mut ang = dy.atan2(dx);
                    while ang < start_ang {
                        ang += std::f32::consts::TAU;
                    }
                    while ang > start_ang + std::f32::consts::TAU {
                        ang -= std::f32::consts::TAU;
                    }
                    if ang > start_ang + span {
                        continue;
                    }
                }
                blend_rgba_pixel(
                    self.data,
                    row_off + px as usize,
                    col[0],
                    col[1],
                    col[2],
                    col[3] * cov,
                );
            }
        }
    }

    fn draw_filled_polygon(&mut self, pts: &[(f32, f32)], fill: [f32; 4]) {
        if pts.len() < 3 || fill[3] <= 0.002 {
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &(x, y) in pts {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        let y0 = min_y.floor().max(0.0) as i32;
        let y1 = max_y.ceil().min(self.bh as f32) as i32;
        let x0 = min_x.floor().max(0.0) as i32;
        let x1 = max_x.ceil().min(self.bw as f32) as i32;
        let mut nodes: Vec<f32> = Vec::with_capacity(16);
        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            nodes.clear();
            let mut j = pts.len() - 1;
            for i in 0..pts.len() {
                let (xi, yi) = pts[i];
                let (xj, yj) = pts[j];
                if (yi < fy && yj >= fy) || (yj < fy && yi >= fy) {
                    nodes.push(xi + (fy - yi) / (yj - yi) * (xj - xi));
                }
                j = i;
            }
            nodes.sort_by(|a, b| a.total_cmp(b));
            let row_off = py as usize * self.bw as usize;
            for pair in nodes.as_chunks::<2>().0 {
                let px0 = (pair[0].floor() as i32).max(x0);
                let px1 = (pair[1].ceil() as i32).min(x1);
                for px in px0..px1 {
                    blend_rgba_pixel(
                        self.data,
                        row_off + px as usize,
                        fill[0],
                        fill[1],
                        fill[2],
                        fill[3],
                    );
                }
            }
        }
    }

    fn draw_four_point_star_cpu(&mut self, cx: f32, cy: f32, outer_r: f32, col: [f32; 4]) {
        let inner_r = outer_r * 0.26;
        let mut pts = Vec::with_capacity(8);
        for idx in 0..8 {
            let angle = (idx as f32) * std::f32::consts::FRAC_PI_4 - std::f32::consts::FRAC_PI_2;
            let rad = if idx % 2 == 0 { outer_r } else { inner_r };
            pts.push((cx + rad * angle.cos(), cy + rad * angle.sin()));
        }
        self.draw_filled_polygon(&pts, col);
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    fn draw_filled_liquid_ribbon_cpu(
        &mut self,
        spine_norm: [[f32; 2]; 4],
        wf: f32,
        hf: f32,
        widths: [f32; 2],
        bulge: f32,
        col_start: [f32; 3],
        col_mid: [f32; 3],
        col_end: [f32; 3],
        opacity: f32,
    ) {
        let spine = [
            Point::new(spine_norm[0][0] * wf, spine_norm[0][1] * hf),
            Point::new(spine_norm[1][0] * wf, spine_norm[1][1] * hf),
            Point::new(spine_norm[2][0] * wf, spine_norm[2][1] * hf),
            Point::new(spine_norm[3][0] * wf, spine_norm[3][1] * hf),
        ];
        const STEPS: usize = 36;
        let mut prev_l = Point::ORIGIN;
        let mut prev_r = Point::ORIGIN;
        let mut prev_c = Point::ORIGIN;
        for i in 0..=STEPS {
            let u = i as f32 / STEPS as f32;
            let pt = cubic_pt(spine, u);
            let (nx, ny) = cubic_normal(spine, u);
            let hw = (lerpf(widths[0], widths[1], u) + bulge * (u * std::f32::consts::PI).sin())
                .max(12.0);
            let lpt = Point::new(pt.x + nx * hw, pt.y + ny * hw);
            let rpt = Point::new(pt.x - nx * hw, pt.y - ny * hw);
            if i > 0 {
                let uc = (u - 0.5 / STEPS as f32).clamp(0.0, 1.0);
                let col = if uc < 0.5 {
                    let k = uc * 2.0;
                    [
                        lerpf(col_start[0], col_mid[0], k),
                        lerpf(col_start[1], col_mid[1], k),
                        lerpf(col_start[2], col_mid[2], k),
                        opacity,
                    ]
                } else {
                    let k = (uc - 0.5) * 2.0;
                    [
                        lerpf(col_mid[0], col_end[0], k),
                        lerpf(col_mid[1], col_end[1], k),
                        lerpf(col_mid[2], col_end[2], k),
                        opacity,
                    ]
                };
                self.draw_radial_glow(pt.x, pt.y, hw * 2.1, col_mid, 0.05 * opacity);
                self.draw_filled_polygon(
                    &[
                        (prev_l.x, prev_l.y),
                        (lpt.x, lpt.y),
                        (rpt.x, rpt.y),
                        (prev_r.x, prev_r.y),
                    ],
                    col,
                );
                self.draw_line(
                    prev_l.x,
                    prev_l.y,
                    lpt.x,
                    lpt.y,
                    3.0,
                    [1.0, 1.0, 1.0, 0.22 * opacity],
                );
                let _ = prev_c;
            }
            prev_l = lpt;
            prev_r = rpt;
            prev_c = pt;
        }
    }

    fn measure_text(&self, txt: &str, font_size: f32) -> f32 {
        txt.chars()
            .map(|ch| estimate_char_width(ch, font_size))
            .sum()
    }

    fn measure_text_styled(&self, font: StoryCardFont, txt: &str, font_size: f32) -> f32 {
        txt.chars()
            .map(|ch| measure_story_font_char(font, ch, font_size))
            .sum()
    }

    fn draw_text_styled(
        &mut self,
        font: StoryCardFont,
        text: &str,
        x: f32,
        y_top: f32,
        font_size: f32,
        color: [f32; 4],
    ) {
        if text.is_empty() || color[3] <= 0.002 {
            return;
        }
        let baseline = y_top + font_size * story_font_baseline_ratio(font);
        let mut pen_x = x;
        for ch in text.chars() {
            let adv = measure_story_font_char(font, ch, font_size);
            if !ch.is_whitespace()
                && let Some((gw, gh, ox, oy, bits)) = cached_story_card_glyph(font, ch, font_size)
            {
                let gx0 = (pen_x - ox).round() as i32;
                let gy0 = (baseline - oy).round() as i32;
                let x_start = gx0.max(0);
                let x_end = (gx0 + gw as i32).min(self.bw as i32);
                let y_start = gy0.max(0);
                let y_end = (gy0 + gh as i32).min(self.bh as i32);
                for py in y_start..y_end {
                    let g_row = (py - gy0) as usize * gw as usize;
                    let b_row = py as usize * self.bw as usize;
                    for px in x_start..x_end {
                        let ga = bits[g_row + (px - gx0) as usize];
                        if ga == 0 {
                            continue;
                        }
                        let a = (f32::from(ga) / 255.0) * color[3];
                        blend_rgba_pixel(
                            self.data,
                            b_row + px as usize,
                            color[0],
                            color[1],
                            color[2],
                            a,
                        );
                    }
                }
            }
            pen_x += adv;
        }
    }

    fn draw_text_right_styled(
        &mut self,
        font: StoryCardFont,
        txt: &str,
        x_right: f32,
        y_top: f32,
        font_size: f32,
        color: [f32; 4],
    ) {
        let w = self.measure_text_styled(font, txt, font_size);
        self.draw_text_styled(font, txt, (x_right - w).max(0.0), y_top, font_size, color);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_wrapped_text_styled(
        &mut self,
        font: StoryCardFont,
        txt: &str,
        x: f32,
        y_top: f32,
        max_w: f32,
        font_size: f32,
        line_h: f32,
        max_lines: usize,
        color: [f32; 4],
    ) -> f32 {
        let mut lines: Vec<String> = Vec::new();
        let mut current = String::new();
        for word in txt.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if self.measure_text_styled(font, &candidate, font_size) <= max_w || current.is_empty()
            {
                current = candidate;
            } else {
                lines.push(current);
                current = word.to_string();
                if lines.len() >= max_lines {
                    break;
                }
            }
        }
        if !current.is_empty() && lines.len() < max_lines {
            lines.push(current);
        }
        let mut y = y_top;
        for line in &lines {
            self.draw_text_styled(font, line, x, y, font_size, color);
            y += line_h;
        }
        y
    }

    fn draw_text_right(
        &mut self,
        txt: &str,
        x_right: f32,
        y_top: f32,
        font_size: f32,
        color: [f32; 4],
    ) {
        let w = self.measure_text(txt, font_size);
        self.draw_text(txt, (x_right - w).max(0.0), y_top, font_size, color);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_wrapped_text(
        &mut self,
        txt: &str,
        x: f32,
        y_top: f32,
        max_w: f32,
        font_size: f32,
        line_h: f32,
        max_lines: usize,
        color: [f32; 4],
    ) -> f32 {
        let mut lines: Vec<String> = Vec::new();
        let mut current = String::new();
        for word in txt.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if self.measure_text(&candidate, font_size) <= max_w || current.is_empty() {
                current = candidate;
            } else {
                lines.push(current);
                current = word.to_string();
                if lines.len() >= max_lines {
                    break;
                }
            }
        }
        if !current.is_empty() && lines.len() < max_lines {
            lines.push(current);
        }
        let mut y = y_top;
        for line in &lines {
            self.draw_text(line, x, y, font_size, color);
            y += line_h;
        }
        y
    }

    fn draw_bar(&mut self, x: f32, y: f32, w: f32, h: f32, frac: f32, fill: [f32; 4]) {
        let rad = h * 0.5;
        self.fill_rect([x, y, w, h], rad, [1.0, 1.0, 1.0, 0.10], None);
        let fw = (w * frac.clamp(0.04, 1.0)).max(h);
        self.fill_rect([x, y, fw, h], rad, fill, None);
    }

    fn draw_rgba_scaled(&mut self, rgba: (&[u8], u32, u32), dst: [f32; 4], tint: Option<[f32; 4]>) {
        let (src, sw, sh) = rgba;
        let [dx, dy, dw, dh] = dst;
        if sw == 0
            || sh == 0
            || dw <= 0.0
            || dh <= 0.0
            || src.len() < (sw as usize * sh as usize * 4)
        {
            return;
        }
        let x0 = dx.floor().max(0.0) as i32;
        let x1 = (dx + dw).ceil().min(self.bw as f32) as i32;
        let y0 = dy.floor().max(0.0) as i32;
        let y1 = (dy + dh).ceil().min(self.bh as f32) as i32;
        for py in y0..y1 {
            let v = ((py as f32 - dy) / dh).clamp(0.0, 0.9999);
            let sy = (v * sh as f32) as usize;
            let row_off = py as usize * self.bw as usize;
            for px in x0..x1 {
                let u = ((px as f32 - dx) / dw).clamp(0.0, 0.9999);
                let sx = (u * sw as f32) as usize;
                let soff = (sy * sw as usize + sx) * 4;
                let sa = f32::from(src[soff + 3]) / 255.0;
                if sa <= 0.002 {
                    continue;
                }
                let (sr, sg, sb, fa) = if let Some(t) = tint {
                    (t[0], t[1], t[2], sa * t[3])
                } else {
                    (
                        f32::from(src[soff]) / 255.0,
                        f32::from(src[soff + 1]) / 255.0,
                        f32::from(src[soff + 2]) / 255.0,
                        sa,
                    )
                };
                blend_rgba_pixel(self.data, row_off + px as usize, sr, sg, sb, fa);
            }
        }
    }

    fn draw_text(&mut self, text: &str, x: f32, y_top: f32, font_size: f32, color: [f32; 4]) {
        if text.is_empty() || color[3] <= 0.002 {
            return;
        }
        let baseline = y_top + font_size * inter_baseline_ratio();
        let mut pen_x = x;
        for ch in text.chars() {
            let adv = estimate_char_width(ch, font_size);
            if !ch.is_whitespace()
                && let Some((gw, gh, ox, oy, bits)) = cached_card_glyph(ch, font_size)
            {
                let gx0 = (pen_x - ox).round() as i32;
                let gy0 = (baseline - oy).round() as i32;
                let x_start = gx0.max(0);
                let x_end = (gx0 + gw as i32).min(self.bw as i32);
                let y_start = gy0.max(0);
                let y_end = (gy0 + gh as i32).min(self.bh as i32);
                for py in y_start..y_end {
                    let g_row = (py - gy0) as usize * gw as usize;
                    let b_row = py as usize * self.bw as usize;
                    for px in x_start..x_end {
                        let ga = bits[g_row + (px - gx0) as usize];
                        if ga == 0 {
                            continue;
                        }
                        let a = (f32::from(ga) / 255.0) * color[3];
                        blend_rgba_pixel(
                            self.data,
                            b_row + px as usize,
                            color[0],
                            color[1],
                            color[2],
                            a,
                        );
                    }
                }
            }
            pen_x += adv;
        }
    }
}

#[inline]
fn story_badge_rgba_cached() -> Option<&'static (Vec<u8>, u32, u32)> {
    static BADGE: OnceLock<Option<(Vec<u8>, u32, u32)>> = OnceLock::new();
    BADGE
        .get_or_init(|| {
            let img = ::image::load_from_memory(BRAND_STORY_BADGE_PNG_BYTES)
                .ok()?
                .into_rgba8();
            let (bw, bh) = img.dimensions();
            Some((img.into_raw(), bw, bh))
        })
        .as_ref()
}

#[inline]
fn story_wordmark_rgba_cached() -> Option<&'static (Vec<u8>, u32, u32)> {
    static WM: OnceLock<Option<(Vec<u8>, u32, u32)>> = OnceLock::new();
    WM.get_or_init(|| {
        let img = ::image::load_from_memory(BRAND_WORDMARK_LIGHT_PNG_BYTES)
            .ok()?
            .into_rgba8();
        let (ww, wh) = img.dimensions();
        Some((img.into_raw(), ww, wh))
    })
    .as_ref()
}

#[inline]
fn cosmic_smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn cosmic_hash21(px: f32, py: f32) -> f32 {
    let mut x = (px * 123.34).fract();
    let mut y = (py * 456.21).fract();
    if x < 0.0 {
        x += 1.0;
    }
    if y < 0.0 {
        y += 1.0;
    }
    let d = x * (x + 45.32) + y * (y + 45.32);
    x += d;
    y += d;
    let r = (x * y).fract();
    if r < 0.0 { r + 1.0 } else { r }
}

#[inline]
fn cosmic_ellipse_r(ux: f32, uy: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    ((ux - cx) / rx.max(0.01)).hypot((uy - cy) / ry.max(0.01))
}

#[inline]
fn cosmic_starburst(px: f32, py: f32, cx: f32, cy: f32, sz: f32, intensity: f32) -> f32 {
    if intensity <= 0.005 || sz <= 0.001 {
        return 0.0;
    }
    let dx = px - cx;
    let dy = py - cy;
    let dist2 = dx * dx + dy * dy;
    let sz2 = sz * sz;
    let halo = 0.42 * (-dist2 / (sz2 * 0.42)).exp();
    let core = (-dist2 / (sz2 * 0.025)).exp();
    let ax = dx.abs() / sz;
    let ay = dy.abs() / sz;
    let spike_v = cosmic_smoothstep(0.11 * (1.0 - ay * 0.92).max(0.0), 0.0, ax)
        * cosmic_smoothstep(1.05, 0.0, ay);
    let spike_h = cosmic_smoothstep(0.11 * (1.0 - ax * 0.92).max(0.0), 0.0, ay)
        * cosmic_smoothstep(1.05, 0.0, ax);
    (halo + core * 0.85 + spike_h.max(spike_v) * 0.95).clamp(0.0, 1.8) * intensity
}

/// Exact CPU port of `recap_cosmic.wgsl` rendered at half-res (bilinear upsample) + full-res
/// stardust & analog film grain so exported PNGs match the live Cosmic Story theme 1:1.
fn render_cosmic_backdrop_cpu(canvas: &mut CardCanvas<'_>, params: &CosmicStorySlideParams) {
    let bw = canvas.bw.max(1);
    let bh = canvas.bh.max(1);
    let hw = (bw / 2).max(1) as usize;
    let hh = (bh / 2).max(1) as usize;
    let wf = bw as f32;
    let hf = bh as f32;
    let min_dim = wf.min(hf).max(1.0);
    let ns_x = wf / min_dim;
    let ns_y = hf / min_dim;

    let sky_tint = params.bg_top;
    let obs = params.bg_bot;
    let rim = params.rim;
    let corona = params.corona;
    let accent = params.accent;
    let hw_w = params.horizon_weight.clamp(0.0, 1.5);
    let vw = params.vortex_weight.clamp(0.0, 1.5);
    let nw = params.nebula_weight.clamp(0.0, 1.5);
    let pw = params.prism_rainbow_weight.clamp(0.0, 1.5);
    let grain_amp = params.grain_strength.clamp(0.0, 0.14);

    let mut half_rgb = vec![[0.0_f32; 3]; hw * hh];
    let inv_hw = 1.0 / (hw as f32);
    let inv_hh = 1.0 / (hh as f32);

    for hy in 0..hh {
        let uv_y = (hy as f32 + 0.5) * inv_hh;
        let py_norm = (uv_y - 0.5) * ns_y;
        let row_off = hy * hw;
        for hx in 0..hw {
            let uv_x = (hx as f32 + 0.5) * inv_hw;
            let px_norm = (uv_x - 0.5) * ns_x;

            let sky_r = cosmic_ellipse_r(uv_x, uv_y, 0.54, 0.08, 0.96, 0.72);
            let sky_wash = (1.0 - cosmic_smoothstep(0.0, 0.85, sky_r)) * 0.74;
            let mut r_c = lerpf(obs[0], sky_tint[0], sky_wash);
            let mut g_c = lerpf(obs[1], sky_tint[1], sky_wash);
            let mut b_c = lerpf(obs[2], sky_tint[2], sky_wash);

            if hw_w > 0.002 {
                let hc_x = params.horizon_geom[0];
                let hc_y = params.horizon_geom[1];
                let hr_x = params.horizon_geom[2].max(0.25);
                let hr_y = params.horizon_geom[3].max(0.20);
                let r = cosmic_ellipse_r(uv_x, uv_y, hc_x, hc_y, hr_x, hr_y);

                if pw > 0.002 {
                    let glow_w = pw * hw_w;
                    let sil = (1.0 - cosmic_smoothstep(0.455, 0.492, r)) * glow_w.clamp(0.0, 1.0);
                    r_c = lerpf(r_c, 0.027, sil);
                    g_c = lerpf(g_c, 0.031, sil);
                    b_c = lerpf(b_c, 0.047, sil);

                    let g_coral = (-((r - 0.505) / 0.028).powi(2)).exp();
                    let g_amber = (-((r - 0.532) / 0.030).powi(2)).exp();
                    let g_em = (-((r - 0.560) / 0.034).powi(2)).exp();
                    let g_sky = (-((r - 0.595) / 0.044).powi(2)).exp();
                    let g_ind = (-((r - 0.660) / 0.072).powi(2)).exp();
                    let mut pg_r = 0.984 * g_coral * 0.72
                        + 0.984 * g_amber * 0.68
                        + 0.204 * g_em * 0.56
                        + 0.220 * g_sky * 0.48
                        + 0.118 * g_ind * 0.26;
                    let mut pg_g = 0.443 * g_coral * 0.72
                        + 0.749 * g_amber * 0.68
                        + 0.827 * g_em * 0.56
                        + 0.741 * g_sky * 0.48
                        + 0.227 * g_ind * 0.26;
                    let mut pg_b = 0.522 * g_coral * 0.72
                        + 0.141 * g_amber * 0.68
                        + 0.600 * g_em * 0.56
                        + 0.973 * g_sky * 0.48
                        + 0.541 * g_ind * 0.26;
                    pg_r = lerpf(pg_r, pg_r * (0.76 + 0.42 * rim[0]), 0.16);
                    pg_g = lerpf(pg_g, pg_g * (0.76 + 0.42 * rim[1]), 0.16);
                    pg_b = lerpf(pg_b, pg_b * (0.76 + 0.42 * rim[2]), 0.16);
                    r_c += pg_r * glow_w;
                    g_c += pg_g * glow_w;
                    b_c += pg_b * glow_w;

                    let crisp_w = params.nebula_geom[3].clamp(0.0, 1.5);
                    if crisp_w > 0.002 {
                        let c_w = (-((r - 0.493) / 0.009).powi(2)).exp();
                        let c_co = (-((r - 0.508) / 0.011).powi(2)).exp();
                        let c_am = (-((r - 0.524) / 0.012).powi(2)).exp();
                        let c_em = (-((r - 0.544) / 0.014).powi(2)).exp();
                        let c_sk = (-((r - 0.570) / 0.018).powi(2)).exp();
                        let mul = glow_w * crisp_w;
                        r_c += (1.000 * c_w * 0.78
                            + 0.984 * c_co * 0.46
                            + 0.984 * c_am * 0.38
                            + 0.204 * c_em * 0.28
                            + 0.220 * c_sk * 0.20)
                            * mul;
                        g_c += (0.961 * c_w * 0.78
                            + 0.443 * c_co * 0.46
                            + 0.749 * c_am * 0.38
                            + 0.827 * c_em * 0.28
                            + 0.741 * c_sk * 0.20)
                            * mul;
                        b_c += (0.933 * c_w * 0.78
                            + 0.522 * c_co * 0.46
                            + 0.141 * c_am * 0.38
                            + 0.600 * c_em * 0.28
                            + 0.973 * c_sk * 0.20)
                            * mul;
                    }
                }

                let ec_w = (hw_w * (1.0 - pw.min(1.0))).clamp(0.0, 1.0);
                if ec_w > 0.002 {
                    let sil = (1.0 - cosmic_smoothstep(0.440, 0.474, r)) * ec_w;
                    r_c = lerpf(r_c, 0.027, sil);
                    g_c = lerpf(g_c, 0.031, sil);
                    b_c = lerpf(b_c, 0.043, sil);

                    let g_em = (-((r - 0.486) / 0.024).powi(2)).exp();
                    let g_am = (-((r - 0.514) / 0.034).powi(2)).exp();
                    let g_co = (-((r - 0.578) / 0.068).powi(2)).exp();
                    let g_dp = (-((r - 0.675) / 0.095).powi(2)).exp();
                    r_c += (rim[0] * g_em * 0.78
                        + accent[0] * g_am * 0.52
                        + corona[0] * g_co * 0.40
                        + 0.118 * g_dp * 0.22)
                        * ec_w;
                    g_c += (rim[1] * g_em * 0.78
                        + accent[1] * g_am * 0.52
                        + corona[1] * g_co * 0.40
                        + 0.227 * g_dp * 0.22)
                        * ec_w;
                    b_c += (rim[2] * g_em * 0.78
                        + accent[2] * g_am * 0.52
                        + corona[2] * g_co * 0.40
                        + 0.541 * g_dp * 0.22)
                        * ec_w;

                    let c_wh = (-((r - 0.475) / 0.007).powi(2)).exp();
                    let c_em = (-((r - 0.490) / 0.011).powi(2)).exp();
                    r_c += (1.000 * c_wh * 0.88 + rim[0] * c_em * 0.54) * ec_w;
                    g_c += (0.929 * c_wh * 0.88 + rim[1] * c_em * 0.54) * ec_w;
                    b_c += (0.835 * c_wh * 0.88 + rim[2] * c_em * 0.54) * ec_w;

                    let crest_w = params.nebula_geom[3].clamp(0.0, 1.5);
                    if crest_w > 0.002 {
                        let cp_x = (hc_x - 0.5) * ns_x;
                        let cp_y = (hc_y - hr_y * 0.482 - 0.5) * ns_y;
                        let fv = cosmic_starburst(
                            px_norm,
                            py_norm,
                            cp_x,
                            cp_y,
                            0.068,
                            0.90 * crest_w * ec_w,
                        );
                        r_c += lerpf(1.0, rim[0], 0.22) * fv;
                        g_c += lerpf(0.99, rim[1], 0.22) * fv;
                        b_c += lerpf(0.97, rim[2], 0.22) * fv;
                    }
                }

                let bot_fade = cosmic_smoothstep(0.84, 1.0, uv_y) * 0.58 * hw_w;
                r_c = lerpf(r_c, obs[0], bot_fade);
                g_c = lerpf(g_c, obs[1], bot_fade);
                b_c = lerpf(b_c, obs[2], bot_fade);
            }

            if vw > 0.002 {
                let ice_w =
                    (-(cosmic_ellipse_r(uv_x, uv_y, 0.85, 0.15, 0.78, 0.62)).powf(1.7)).exp();
                let peach_w =
                    (-(cosmic_ellipse_r(uv_x, uv_y, 0.15, 0.85, 0.78, 0.62)).powf(1.7)).exp();
                let lav_w =
                    (-(cosmic_ellipse_r(uv_x, uv_y, 0.50, 0.50, 0.72, 0.54)).powf(1.8)).exp();
                r_c +=
                    (corona[0] * ice_w * 0.22 + accent[0] * peach_w * 0.20 + rim[0] * lav_w * 0.15)
                        * vw;
                g_c +=
                    (corona[1] * ice_w * 0.22 + accent[1] * peach_w * 0.20 + rim[1] * lav_w * 0.15)
                        * vw;
                b_c +=
                    (corona[2] * ice_w * 0.22 + accent[2] * peach_w * 0.20 + rim[2] * lav_w * 0.15)
                        * vw;

                let dv_x = uv_x - 0.50;
                let dv_y = uv_y - 0.50;
                let ang = params.vortex_geom[2];
                let ca = (-ang).cos();
                let sa = (-ang).sin();
                let rv_x = dv_x * ca - dv_y * sa;
                let rv_y = dv_x * sa + dv_y * ca;
                let s_y =
                    rv_y - params.vortex_geom[3] * (rv_x * 2.8).sin() * (-rv_x * rv_x * 1.4).exp();
                let ribbon = (-((s_y / 0.145).powi(2))).exp() * 0.72
                    + (-((s_y / 0.055).powi(2))).exp() * 0.28;
                let gm = (0.5 + rv_x * 1.10).clamp(0.0, 1.0);
                let s1 = cosmic_smoothstep(0.0, 0.52, gm);
                let s2 = cosmic_smoothstep(0.46, 1.0, gm);
                let rc = lerpf(lerpf(accent[0], rim[0], s1), corona[0], s2);
                let gc = lerpf(lerpf(accent[1], rim[1], s1), corona[1], s2);
                let bc = lerpf(lerpf(accent[2], rim[2], s1), corona[2], s2);
                r_c += rc * ribbon * 0.42 * vw;
                g_c += gc * ribbon * 0.42 * vw;
                b_c += bc * ribbon * 0.42 * vw;

                let vc_x = (params.vortex_geom[0] - 0.5) * ns_x;
                let vc_y = (params.vortex_geom[1] - 0.5) * ns_y;
                let cd = (px_norm - vc_x).hypot(py_norm - vc_y) / 0.22;
                let bloom = (-cd * cd * 2.2).exp() * 0.38 + (-cd * cd * 10.0).exp() * 0.44;
                r_c += lerpf(1.0, accent[0], 0.34) * bloom * vw;
                g_c += lerpf(0.985, accent[1], 0.34) * bloom * vw;
                b_c += lerpf(0.945, accent[2], 0.34) * bloom * vw;
            }

            if nw > 0.002 {
                let shift = params.nebula_geom[0];
                let h_sc = params.nebula_geom[1].max(0.55);
                let l_r = cosmic_ellipse_r(uv_x, uv_y, 0.22 + shift, 0.92, 0.56, 0.34 * h_sc);
                let l_glow = (-l_r * l_r * 1.85).exp() * 0.44 * nw;
                let l_mix = (-l_r * l_r * 3.8).exp();
                r_c += lerpf(rim[0] * 0.26, rim[0] * 0.96, l_mix) * l_glow;
                g_c += lerpf(rim[1] * 0.26, rim[1] * 0.96, l_mix) * l_glow;
                b_c += lerpf(rim[2] * 0.26, rim[2] * 0.96, l_mix) * l_glow;

                let r_r =
                    cosmic_ellipse_r(uv_x, uv_y, 0.78 - shift * 0.85, 0.94, 0.62, 0.38 * h_sc);
                let r_glow = (-r_r * r_r * 1.75).exp() * 0.42 * nw;
                let r_mix = (-r_r * r_r * 3.6).exp();
                r_c += lerpf(corona[0] * 0.28, corona[0] * 0.94, r_mix) * r_glow;
                g_c += lerpf(corona[1] * 0.28, corona[1] * 0.94, r_mix) * r_glow;
                b_c += lerpf(corona[2] * 0.28, corona[2] * 0.94, r_mix) * r_glow;

                let c_r = cosmic_ellipse_r(uv_x, uv_y, 0.50, 1.03, 0.84, 0.29 * h_sc);
                let c_glow = (-c_r * c_r * 1.9).exp() * 0.46 * nw;
                r_c += rim[0] * c_glow;
                g_c += rim[1] * c_glow;
                b_c += rim[2] * c_glow;
            }

            let s1 = cosmic_starburst(
                px_norm,
                py_norm,
                (params.star1[0] - 0.5) * ns_x,
                (params.star1[1] - 0.5) * ns_y,
                params.star1[2],
                params.star1[3],
            );
            let s2 = cosmic_starburst(
                px_norm,
                py_norm,
                (params.star2[0] - 0.5) * ns_x,
                (params.star2[1] - 0.5) * ns_y,
                params.star2[2],
                params.star2[3],
            );
            r_c += lerpf(1.0, corona[0], 0.16) * s1 + lerpf(1.0, accent[0], 0.22) * s2;
            g_c += lerpf(0.992, corona[1], 0.16) * s1 + lerpf(0.992, accent[1], 0.22) * s2;
            b_c += lerpf(0.969, corona[2], 0.16) * s1 + lerpf(0.969, accent[2], 0.22) * s2;

            half_rgb[row_off + hx] = [r_c, g_c, b_c];
        }
    }

    // Bilinear upsample + full-res delicate stardust + analog film grain
    let bw_us = bw as usize;
    let bh_us = bh as usize;
    let scale_x = hw as f32 / wf;
    let scale_y = hh as f32 / hf;
    for py in 0..bh_us {
        let uv_y = (py as f32 + 0.5) / hf;
        let gy = ((py as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (hh - 1) as f32);
        let y0 = gy.floor() as usize;
        let y1 = (y0 + 1).min(hh - 1);
        let fy = gy - y0 as f32;
        let dst_row = py * bw_us;
        let sr0 = y0 * hw;
        let sr1 = y1 * hw;
        let dy_cell = uv_y * 86.0;
        let dc_y = dy_cell.floor();
        let df_y = dy_cell - dc_y - 0.5;
        for px in 0..bw_us {
            let uv_x = (px as f32 + 0.5) / wf;
            let gx = ((px as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (hw - 1) as f32);
            let x0 = gx.floor() as usize;
            let x1 = (x0 + 1).min(hw - 1);
            let fx = gx - x0 as f32;
            let c00 = half_rgb[sr0 + x0];
            let c10 = half_rgb[sr0 + x1];
            let c01 = half_rgb[sr1 + x0];
            let c11 = half_rgb[sr1 + x1];
            let mut r_c = lerpf(lerpf(c00[0], c10[0], fx), lerpf(c01[0], c11[0], fx), fy);
            let mut g_c = lerpf(lerpf(c00[1], c10[1], fx), lerpf(c01[1], c11[1], fx), fy);
            let mut b_c = lerpf(lerpf(c00[2], c10[2], fx), lerpf(c01[2], c11[2], fx), fy);

            let dx_cell = uv_x * 86.0;
            let dc_x = dx_cell.floor();
            let dust_rnd = cosmic_hash21(dc_x, dc_y);
            if dust_rnd > 0.994 {
                let df_x = dx_cell - dc_x - 0.5;
                let pt = cosmic_smoothstep(0.18, 0.02, df_x.hypot(df_y)) * 0.28;
                r_c += pt;
                g_c += pt * 0.992;
                b_c += pt * 0.969;
            }

            let grain = (cosmic_hash21(px as f32, py as f32) - 0.5) * grain_amp;
            let off = (dst_row + px) * 4;
            canvas.data[off] = ((r_c + grain).clamp(0.0, 1.0) * 255.0).round() as u8;
            canvas.data[off + 1] = ((g_c + grain).clamp(0.0, 1.0) * 255.0).round() as u8;
            canvas.data[off + 2] = ((b_c + grain).clamp(0.0, 1.0) * 255.0).round() as u8;
            canvas.data[off + 3] = 255;
        }
    }
}

fn draw_complete_summary_png(
    canvas: &mut CardCanvas<'_>,
    summary: &RecapSummary,
    format: RecapCardFormat,
    params: &CosmicStorySlideParams,
    assets: &RecapExportAssets,
    wf: f32,
    hf: f32,
) {
    let acc_c = params.accent_color();
    let acc = [acc_c.r, acc_c.g, acc_c.b, 1.0];
    let white = [1.0, 1.0, 1.0, 1.0];
    let muted = [0.84, 0.87, 0.91, 0.82];
    let card_bg = [0.078, 0.090, 0.125, 0.74]; // #141720 smoked glass
    let card_border = Some([1.0, 1.0, 1.0, 0.14]);
    let pad = if format == RecapCardFormat::Story9x16 {
        64.0_f32
    } else {
        56.0_f32
    };
    let inner_w = wf - pad * 2.0;
    let is_story = format == RecapCardFormat::Story9x16;

    // Header
    canvas.draw_text_styled(
        StoryCardFont::Mono,
        "RECORD LABS RECAP",
        pad,
        if is_story { 56.0 } else { 42.0 },
        18.0,
        acc,
    );
    canvas.draw_text_styled(
        StoryCardFont::Serif,
        &summary.period.label(),
        pad,
        if is_story { 82.0 } else { 66.0 },
        if is_story { 62.0 } else { 48.0 },
        white,
    );
    canvas.fill_rect(
        [
            wf - pad - 236.0,
            if is_story { 72.0 } else { 54.0 },
            236.0,
            40.0,
        ],
        20.0,
        card_bg,
        card_border,
    );
    canvas.draw_text_styled(
        StoryCardFont::Mono,
        "ALL-IN-ONE POSTER",
        wf - pad - 210.0,
        if is_story { 82.0 } else { 64.0 },
        16.0,
        acc,
    );

    // 3-Pillar Highlight Band: Listening Duration | Music MBTI | Your Vibe & Persona
    let band_y = if is_story { 166.0 } else { 130.0 };
    let band_h = if is_story { 184.0 } else { 142.0 };
    let gap3 = 16.0;
    let w3 = (inner_w - gap3 * 2.0) / 3.0;

    // Card 1: Listening Duration
    canvas.fill_rect([pad, band_y, w3, band_h], 20.0, card_bg, card_border);
    canvas.draw_text_styled(
        StoryCardFont::Mono,
        "LISTENING TIME",
        pad + 20.0,
        band_y + 18.0,
        14.5,
        acc,
    );
    canvas.draw_text_styled(
        StoryCardFont::Serif,
        &truncate_chars(&format_minutes_only(summary.total_play_time_ms), 14),
        pad + 20.0,
        band_y + if is_story { 52.0 } else { 44.0 },
        if is_story { 44.0 } else { 36.0 },
        white,
    );
    canvas.draw_text_styled(
        StoryCardFont::Body,
        &format!(
            "{} • {} plays",
            format_minutes_human(summary.total_play_time_ms),
            summary.total_plays
        ),
        pad + 20.0,
        band_y + band_h - 40.0,
        17.0,
        muted,
    );

    // Card 2: Music MBTI
    let c2x = pad + w3 + gap3;
    canvas.fill_rect([c2x, band_y, w3, band_h], 20.0, card_bg, card_border);
    canvas.draw_text_styled(
        StoryCardFont::Mono,
        "MUSIC MBTI",
        c2x + 20.0,
        band_y + 18.0,
        14.5,
        acc,
    );
    canvas.draw_text_styled(
        StoryCardFont::Serif,
        &summary.music_mbti.code,
        c2x + 20.0,
        band_y + if is_story { 50.0 } else { 42.0 },
        if is_story { 52.0 } else { 42.0 },
        white,
    );
    canvas.draw_text_styled(
        StoryCardFont::Body,
        &truncate_chars(&summary.music_mbti.archetype, 22),
        c2x + 20.0,
        band_y + band_h - 40.0,
        17.5,
        muted,
    );

    // Card 3: Your Vibe & Persona
    let c3x = c2x + w3 + gap3;
    canvas.fill_rect([c3x, band_y, w3, band_h], 20.0, card_bg, card_border);
    canvas.draw_text_styled(
        StoryCardFont::Mono,
        "VIBE & PERSONA",
        c3x + 20.0,
        band_y + 18.0,
        14.5,
        acc,
    );
    canvas.draw_text_styled(
        StoryCardFont::SerifItalic,
        &truncate_chars(&summary.vibe.word, 14),
        c3x + 20.0,
        band_y + if is_story { 52.0 } else { 44.0 },
        if is_story { 44.0 } else { 36.0 },
        white,
    );
    canvas.draw_text_styled(
        StoryCardFont::Body,
        &truncate_chars(&summary.persona.title, 22),
        c3x + 20.0,
        band_y + band_h - 40.0,
        17.5,
        muted,
    );

    if is_story {
        let songs_y = 376.0;
        let songs_h = 418.0;
        canvas.fill_rect([pad, songs_y, inner_w, songs_h], 22.0, card_bg, card_border);
        canvas.draw_text_styled(
            StoryCardFont::Mono,
            "TOP SONGS",
            pad + 26.0,
            songs_y + 22.0,
            16.5,
            acc,
        );
        for (i, st) in summary.top_tracks.iter().take(5).enumerate() {
            let ry = songs_y + 66.0 + (i as f32) * 68.0;
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!("{}", i + 1),
                pad + 26.0,
                ry + 16.0,
                19.0,
                acc,
            );
            let ax = pad + 64.0;
            if let Some(Some(img)) = assets.song_covers.get(i) {
                canvas.draw_cover((&img.rgba, img.width, img.height), ax, ry, 54.0, 10.0);
            } else {
                canvas.fill_rect(
                    [ax, ry, 54.0, 54.0],
                    10.0,
                    [1.0, 1.0, 1.0, 0.08],
                    card_border,
                );
            }
            canvas.draw_text_styled(
                StoryCardFont::BodyBold,
                &truncate_chars(&st.track.title, 28),
                ax + 72.0,
                ry + 4.0,
                22.0,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Body,
                &truncate_chars(&st.track.artist, 30),
                ax + 72.0,
                ry + 31.0,
                17.5,
                muted,
            );
            canvas.draw_text_right_styled(
                StoryCardFont::Mono,
                &format!("{} plays", st.play_count),
                wf - pad - 26.0,
                ry + 17.0,
                16.0,
                muted,
            );
        }

        let art_y = 816.0;
        let art_h = 418.0;
        canvas.fill_rect([pad, art_y, inner_w, art_h], 22.0, card_bg, card_border);
        canvas.draw_text_styled(
            StoryCardFont::Mono,
            "TOP ARTISTS",
            pad + 26.0,
            art_y + 22.0,
            16.5,
            acc,
        );
        for (i, ar) in summary.top_artists.iter().take(5).enumerate() {
            let ry = art_y + 66.0 + (i as f32) * 68.0;
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!("{}", i + 1),
                pad + 26.0,
                ry + 16.0,
                19.0,
                acc,
            );
            let ax = pad + 64.0;
            if let Some(Some(img)) = assets.artist_photos.get(i) {
                canvas.draw_cover_circle((&img.rgba, img.width, img.height), ax, ry, 54.0);
            } else {
                canvas.fill_rect(
                    [ax, ry, 54.0, 54.0],
                    27.0,
                    [1.0, 1.0, 1.0, 0.10],
                    card_border,
                );
            }
            canvas.draw_text_styled(
                StoryCardFont::BodyBold,
                &truncate_chars(&ar.name, 28),
                ax + 72.0,
                ry + 4.0,
                22.0,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Body,
                &format!("{}% of listens", ar.share_pct.max(1)),
                ax + 72.0,
                ry + 31.0,
                17.5,
                muted,
            );
            canvas.draw_text_right_styled(
                StoryCardFont::Mono,
                &format_minutes_only(ar.play_time_ms),
                wf - pad - 26.0,
                ry + 17.0,
                16.0,
                muted,
            );
        }

        let alb_y = 1256.0;
        let alb_h = 468.0;
        canvas.fill_rect([pad, alb_y, inner_w, alb_h], 22.0, card_bg, card_border);
        canvas.draw_text_styled(
            StoryCardFont::Mono,
            "TOP ALBUMS",
            pad + 26.0,
            alb_y + 22.0,
            16.5,
            acc,
        );
        for (i, alb) in summary.top_albums.iter().take(5).enumerate() {
            let ry = alb_y + 66.0 + (i as f32) * 78.0;
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!("{}", i + 1),
                pad + 26.0,
                ry + 19.0,
                19.0,
                acc,
            );
            let ax = pad + 64.0;
            if let Some(Some(img)) = assets.album_covers.get(i) {
                canvas.draw_cover((&img.rgba, img.width, img.height), ax, ry, 60.0, 12.0);
            } else {
                canvas.fill_rect(
                    [ax, ry, 60.0, 60.0],
                    12.0,
                    [1.0, 1.0, 1.0, 0.08],
                    card_border,
                );
            }
            canvas.draw_text_styled(
                StoryCardFont::BodyBold,
                &truncate_chars(&alb.title, 28),
                ax + 78.0,
                ry + 6.0,
                22.0,
                white,
            );
            let sub = if alb.unique_tracks > 1 {
                format!(
                    "{} • {} tracks",
                    truncate_chars(&alb.artist, 22),
                    alb.unique_tracks
                )
            } else {
                truncate_chars(&alb.artist, 28)
            };
            canvas.draw_text_styled(StoryCardFont::Body, &sub, ax + 78.0, ry + 34.0, 17.5, muted);
            canvas.draw_text_right_styled(
                StoryCardFont::Mono,
                &format!("{} plays", alb.play_count),
                wf - pad - 26.0,
                ry + 20.0,
                16.0,
                muted,
            );
        }
    } else {
        let mid_y = 290.0;
        let mid_h = 352.0;
        let col_w = (inner_w - 18.0) * 0.5;
        let right_x = pad + col_w + 18.0;
        canvas.fill_rect([pad, mid_y, col_w, mid_h], 20.0, card_bg, card_border);
        canvas.fill_rect([right_x, mid_y, col_w, mid_h], 20.0, card_bg, card_border);

        canvas.draw_text_styled(
            StoryCardFont::Mono,
            "TOP SONGS",
            pad + 22.0,
            mid_y + 18.0,
            15.0,
            acc,
        );
        for (i, st) in summary.top_tracks.iter().take(5).enumerate() {
            let ry = mid_y + 54.0 + (i as f32) * 56.0;
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!("{}", i + 1),
                pad + 22.0,
                ry + 12.0,
                16.0,
                acc,
            );
            let ax = pad + 48.0;
            if let Some(Some(img)) = assets.song_covers.get(i) {
                canvas.draw_cover((&img.rgba, img.width, img.height), ax, ry, 42.0, 8.0);
            } else {
                canvas.fill_rect(
                    [ax, ry, 42.0, 42.0],
                    8.0,
                    [1.0, 1.0, 1.0, 0.08],
                    card_border,
                );
            }
            canvas.draw_text_styled(
                StoryCardFont::BodyBold,
                &truncate_chars(&st.track.title, 20),
                ax + 54.0,
                ry + 2.0,
                18.5,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Body,
                &truncate_chars(&st.track.artist, 22),
                ax + 54.0,
                ry + 24.0,
                15.0,
                muted,
            );
        }

        canvas.draw_text_styled(
            StoryCardFont::Mono,
            "TOP ARTISTS",
            right_x + 22.0,
            mid_y + 18.0,
            15.0,
            acc,
        );
        for (i, ar) in summary.top_artists.iter().take(5).enumerate() {
            let ry = mid_y + 54.0 + (i as f32) * 56.0;
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!("{}", i + 1),
                right_x + 22.0,
                ry + 12.0,
                16.0,
                acc,
            );
            let ax = right_x + 48.0;
            if let Some(Some(img)) = assets.artist_photos.get(i) {
                canvas.draw_cover_circle((&img.rgba, img.width, img.height), ax, ry, 42.0);
            } else {
                canvas.fill_rect(
                    [ax, ry, 42.0, 42.0],
                    21.0,
                    [1.0, 1.0, 1.0, 0.10],
                    card_border,
                );
            }
            canvas.draw_text_styled(
                StoryCardFont::BodyBold,
                &truncate_chars(&ar.name, 18),
                ax + 54.0,
                ry + 2.0,
                18.5,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Body,
                &format!(
                    "{}% • {}",
                    ar.share_pct.max(1),
                    format_minutes_only(ar.play_time_ms)
                ),
                ax + 54.0,
                ry + 24.0,
                15.0,
                muted,
            );
        }

        let alb_y = 660.0;
        let alb_h = 264.0;
        canvas.fill_rect([pad, alb_y, inner_w, alb_h], 20.0, card_bg, card_border);
        canvas.draw_text_styled(
            StoryCardFont::Mono,
            "TOP ALBUMS",
            pad + 22.0,
            alb_y + 18.0,
            15.0,
            acc,
        );
        let tile_gap = 14.0;
        let tile_w = (inner_w - 44.0 - tile_gap * 2.0) / 3.0;
        for (i, alb) in summary.top_albums.iter().take(3).enumerate() {
            let tx = pad + 22.0 + (i as f32) * (tile_w + tile_gap);
            let ty = alb_y + 56.0;
            canvas.fill_rect(
                [tx, ty, tile_w, 184.0],
                14.0,
                [1.0, 1.0, 1.0, 0.04],
                card_border,
            );
            if let Some(Some(img)) = assets.album_covers.get(i) {
                canvas.draw_cover(
                    (&img.rgba, img.width, img.height),
                    tx + 14.0,
                    ty + 14.0,
                    92.0,
                    10.0,
                );
            } else {
                canvas.fill_rect(
                    [tx + 14.0, ty + 14.0, 92.0, 92.0],
                    10.0,
                    [1.0, 1.0, 1.0, 0.08],
                    card_border,
                );
            }
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!("#{}", i + 1),
                tx + 118.0,
                ty + 20.0,
                19.0,
                acc,
            );
            canvas.draw_text_styled(
                StoryCardFont::Body,
                &format!("{} plays", alb.play_count),
                tx + 118.0,
                ty + 52.0,
                16.0,
                muted,
            );
            canvas.draw_text_styled(
                StoryCardFont::BodyBold,
                &truncate_chars(&alb.title, 20),
                tx + 14.0,
                ty + 118.0,
                18.5,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Body,
                &truncate_chars(&alb.artist, 22),
                tx + 14.0,
                ty + 146.0,
                15.5,
                muted,
            );
        }
    }
    let _ = hf;
}

#[allow(dead_code)]
fn draw_story_backdrop_cpu(
    canvas: &mut CardCanvas<'_>,
    wf: f32,
    hf: f32,
    slide_idx: Option<usize>,
    pal: &RecapCardPalette,
    mbti_code: &str,
) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let (prim, pop, deep) = match slide_idx {
        Some(idx) => {
            let (p, pp, d) = slide_gradient_pair_for(idx, mbti_code);
            ([p.r, p.g, p.b], [pp.r, pp.g, pp.b], [d.r, d.g, d.b])
        }
        None => (pal.blob_a, pal.accent, pal.bg_top),
    };
    let mid = [
        (prim[0] + pop[0]) * 0.5,
        (prim[1] + pop[1]) * 0.5,
        (prim[2] + pop[2]) * 0.5,
    ];
    let c = curves_for_slide(slide_idx.unwrap_or(0));
    let scale = (wf.min(hf) / 760.0).clamp(0.85, 1.45);

    // Base fill
    let bot_deep = match slide_idx {
        Some(_) => deep,
        None => pal.bg_bot,
    };
    for py in 0..canvas.bh {
        let ty = py as f32 / hf.max(1.0);
        let row_off = py as usize * canvas.bw as usize;
        let rr = (lerpf(deep[0], bot_deep[0], ty) * 255.0).clamp(0.0, 255.0) as u8;
        let gg = (lerpf(deep[1], bot_deep[1], ty) * 255.0).clamp(0.0, 255.0) as u8;
        let bb = (lerpf(deep[2], bot_deep[2], ty) * 255.0).clamp(0.0, 255.0) as u8;
        for px in 0..canvas.bw {
            let off = (row_off + px as usize) * 4;
            canvas.data[off] = rr;
            canvas.data[off + 1] = gg;
            canvas.data[off + 2] = bb;
            canvas.data[off + 3] = 255;
        }
    }

    canvas.draw_radial_glow(
        c.glow_a[0] * wf,
        c.glow_a[1] * hf,
        wf.max(hf) * 0.42,
        prim,
        0.34,
    );
    canvas.draw_radial_glow(
        c.glow_b[0] * wf,
        c.glow_b[1] * hf,
        wf.max(hf) * 0.36,
        pop,
        0.26,
    );

    canvas.draw_filled_liquid_ribbon_cpu(
        c.top_spine,
        wf,
        hf,
        [c.top_w[0] * scale, c.top_w[1] * scale],
        c.top_bulge * scale,
        prim,
        mid,
        pop,
        0.92,
    );
    canvas.draw_filled_liquid_ribbon_cpu(
        c.bot_spine,
        wf,
        hf,
        [c.bot_w[0] * scale, c.bot_w[1] * scale],
        c.bot_bulge * scale,
        mid,
        pop,
        prim,
        0.90,
    );

    if slide_idx == Some(6) {
        let burst_cx = wf * 0.90;
        let burst_cy = hf * 0.14;
        let rays = 14usize;
        let mut pts = Vec::with_capacity(rays * 2);
        for i in 0..(rays * 2) {
            let ang = (i as f32 / (rays * 2) as f32) * std::f32::consts::TAU;
            let rad = if i % 2 == 0 { 150.0 } else { 52.0 };
            pts.push((burst_cx + rad * ang.cos(), burst_cy + rad * ang.sin()));
        }
        canvas.draw_filled_polygon(&pts, [prim[0], prim[1], prim[2], 0.85]);
    }

    let star_col = if slide_idx.is_some_and(|i| (7..=9).contains(&i)) {
        [pop[0], pop[1], pop[2], 0.78]
    } else {
        [0.84, 0.72, 1.0, 0.76]
    };
    canvas.draw_four_point_star_cpu(wf * 0.92, hf * 0.16, 18.0, star_col);
    canvas.draw_four_point_star_cpu(
        wf * 0.08,
        hf * 0.20,
        15.0,
        [star_col[0], star_col[1], star_col[2], 0.65],
    );
    canvas.draw_four_point_star_cpu(wf * 0.89, hf * 0.84, 14.0, [pop[0], pop[1], pop[2], 0.76]);

    (prim, pop, deep)
}

#[allow(clippy::too_many_arguments)]
fn draw_story_slide_png(
    canvas: &mut CardCanvas<'_>,
    summary: &RecapSummary,
    slide_idx: usize,
    format: RecapCardFormat,
    prim: [f32; 3],
    pop: [f32; 3],
    assets: &RecapExportAssets,
    wf: f32,
    hf: f32,
) {
    let acc = [pop[0], pop[1], pop[2], 1.0];
    let prim4 = [prim[0], prim[1], prim[2], 1.0];
    let white = [1.0, 1.0, 1.0, 1.0];
    let muted = [0.84, 0.87, 0.91, 0.82];
    let card_bg = [0.078, 0.090, 0.125, 0.74]; // #141720 smoked glass
    let card_border = Some([1.0, 1.0, 1.0, 0.14]);
    let pad = 72.0_f32;
    let inner_w = wf - pad * 2.0;
    let is_story = format == RecapCardFormat::Story9x16;
    let footer_top = hf - 140.0;
    let idx = slide_idx.min(RECAP_STORY_SLIDE_COUNT - 1);

    canvas.draw_text_styled(
        StoryCardFont::Mono,
        &format!("RECORD LABS RECAP • PAGE {:02}/13", idx + 1),
        pad,
        56.0,
        17.5,
        acc,
    );

    match idx {
        // 01: Your Music Recap Cover
        0 => {
            let period_display = match summary.period {
                RecapPeriod::AllTime => "All-Time".to_string(),
                RecapPeriod::Year(y) => y.to_string(),
                RecapPeriod::Month { .. } => summary.period.label(),
            };
            let y0 = if is_story { 310.0 } else { 160.0 };
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "Your Music",
                pad,
                y0,
                if is_story { 98.0 } else { 76.0 },
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::SerifItalic,
                "Recap",
                pad,
                y0 + if is_story { 96.0 } else { 74.0 },
                if is_story { 104.0 } else { 80.0 },
                [0.729, 0.902, 0.992, 1.0],
            );
            canvas.fill_rect([pad, y0 - 62.0, 168.0, 40.0], 20.0, card_bg, card_border);
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &period_display.to_uppercase(),
                pad + 24.0,
                y0 - 52.0,
                19.0,
                [0.984, 0.749, 0.141, 1.0],
            );
            canvas.draw_wrapped_text_styled(
                StoryCardFont::Body,
                &format!(
                    "A year of music, wrapped just for you — {} tracks across {} artists and {} total streams.",
                    format_commas(summary.unique_tracks as u64),
                    format_commas(summary.unique_artists as u64),
                    format_commas(summary.total_plays as u64)
                ),
                pad,
                y0 + if is_story { 236.0 } else { 184.0 },
                inner_w,
                27.0,
                38.0,
                3,
                muted,
            );
            if let Some(Some(img)) = assets.song_covers.first() {
                let sz = if is_story { 340.0 } else { 220.0 };
                let cy = if is_story { 780.0 } else { 580.0 };
                canvas.draw_cover((&img.rgba, img.width, img.height), pad, cy, sz, 24.0);
            }
        }
        // 02: Listening Time + Smoked Glass Clock Dial
        1 => {
            let ice = [0.576, 0.773, 0.992, 1.0];
            let lav = [0.769, 0.710, 0.992, 1.0];
            let peach = [0.992, 0.729, 0.455, 1.0];
            let y0 = if is_story { 150.0 } else { 118.0 };
            canvas.draw_text_styled(StoryCardFont::Body, "You listened for", pad, y0, 32.0, ice);
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                &format_commas((summary.total_play_time_ms.max(0) / 60_000) as u64),
                pad,
                y0 + 48.0,
                if is_story { 112.0 } else { 88.0 },
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::SerifItalic,
                "minutes",
                pad,
                y0 + if is_story { 154.0 } else { 126.0 },
                if is_story { 60.0 } else { 48.0 },
                lav,
            );
            let box_y = y0 + if is_story { 246.0 } else { 196.0 };
            let box_h = if is_story { 192.0 } else { 166.0 };
            canvas.fill_rect([pad, box_y, inner_w, box_h], 22.0, card_bg, card_border);
            canvas.draw_text_styled(
                StoryCardFont::BodyBold,
                &format!(
                    "That's about {}",
                    format_minutes_human(summary.total_play_time_ms)
                ),
                pad + 32.0,
                box_y + 34.0,
                32.0,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Body,
                &format_days_hours_sub(summary.total_play_time_ms),
                pad + 32.0,
                box_y + 88.0,
                23.0,
                muted,
            );
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!(
                    "{} active days • {} total plays",
                    summary.active_days_count.max(1),
                    format_commas(summary.total_plays as u64)
                ),
                pad + 32.0,
                box_y + box_h - 48.0,
                19.0,
                peach,
            );

            let cx = wf * 0.5;
            let cy = if is_story { 1020.0 } else { 690.0 };
            let r = if is_story { 240.0 } else { 152.0 };
            canvas.draw_radial_glow(cx, cy, r * 1.32, prim, 0.30);
            canvas.draw_circle(cx, cy, r * 0.92, [0.05, 0.06, 0.09, 0.88]);
            canvas.draw_ring_arc(
                cx,
                cy,
                r * 0.92,
                3.0,
                0.0,
                std::f32::consts::TAU,
                [1.0, 1.0, 1.0, 0.16],
            );
            canvas.draw_ring_arc(
                cx,
                cy,
                r * 0.92,
                10.0,
                -std::f32::consts::FRAC_PI_2 - 0.45,
                -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * 0.95,
                lav,
            );
            for i in 0..12 {
                let ang = (i as f32 / 12.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                let inner = r * 0.77;
                let outer = r * 0.86;
                canvas.draw_line(
                    cx + inner * ang.cos(),
                    cy + inner * ang.sin(),
                    cx + outer * ang.cos(),
                    cy + outer * ang.sin(),
                    if i % 3 == 0 { 4.0 } else { 2.0 },
                    [0.86, 0.89, 0.95, if i % 3 == 0 { 0.72 } else { 0.32 }],
                );
            }
            let hr_ang = -std::f32::consts::FRAC_PI_2 - 1.35;
            let min_ang = -std::f32::consts::FRAC_PI_2 + 0.75;
            canvas.draw_line(
                cx,
                cy,
                cx + r * 0.44 * hr_ang.cos(),
                cy + r * 0.44 * hr_ang.sin(),
                9.0,
                ice,
            );
            canvas.draw_line(
                cx,
                cy,
                cx + r * 0.68 * min_ang.cos(),
                cy + r * 0.68 * min_ang.sin(),
                6.5,
                white,
            );
            canvas.draw_circle(cx, cy, 12.0, white);
            canvas.draw_circle(cx, cy, 6.0, peach);
        }
        // 03: Top Songs
        2 => {
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "Your top songs",
                pad,
                102.0,
                62.0,
                white,
            );
            let card_y = 196.0;
            let row_h = if is_story { 142.0 } else { 116.0 };
            let card_h = (footer_top - card_y - 36.0)
                .min(summary.top_tracks.len().clamp(1, 5) as f32 * row_h + 44.0);
            canvas.fill_rect([pad, card_y, inner_w, card_h], 22.0, card_bg, card_border);
            for (i, st) in summary.top_tracks.iter().take(5).enumerate() {
                let ry = card_y + 26.0 + (i as f32) * row_h;
                let cov_sz = if is_story { 96.0 } else { 76.0 };
                canvas.draw_text_styled(
                    StoryCardFont::Mono,
                    &format!("{}", i + 1),
                    pad + 26.0,
                    ry + cov_sz * 0.32,
                    26.0,
                    if i == 0 { acc } else { muted },
                );
                if let Some(Some(img)) = assets.song_covers.get(i) {
                    canvas.draw_cover(
                        (&img.rgba, img.width, img.height),
                        pad + 78.0,
                        ry,
                        cov_sz,
                        12.0,
                    );
                } else {
                    canvas.fill_rect(
                        [pad + 78.0, ry, cov_sz, cov_sz],
                        12.0,
                        [1.0, 1.0, 1.0, 0.08],
                        card_border,
                    );
                }
                canvas.draw_text_styled(
                    StoryCardFont::BodyBold,
                    &truncate_chars(&st.track.title, 26),
                    pad + 98.0 + cov_sz,
                    ry + 12.0,
                    29.0,
                    white,
                );
                canvas.draw_text_styled(
                    StoryCardFont::Body,
                    &truncate_chars(&st.track.artist, 28),
                    pad + 98.0 + cov_sz,
                    ry + 50.0,
                    22.0,
                    muted,
                );
                canvas.draw_text_right_styled(
                    StoryCardFont::Mono,
                    &format!("{} plays", st.play_count),
                    wf - pad - 26.0,
                    ry + 28.0,
                    18.5,
                    acc,
                );
            }
        }
        // 04: Top Artists
        3 => {
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "Your top artists",
                pad,
                102.0,
                62.0,
                white,
            );
            let card_y = 196.0;
            let row_h = if is_story { 142.0 } else { 116.0 };
            let card_h = (footer_top - card_y - 36.0)
                .min(summary.top_artists.len().clamp(1, 5) as f32 * row_h + 44.0);
            canvas.fill_rect([pad, card_y, inner_w, card_h], 22.0, card_bg, card_border);
            for (i, ar) in summary.top_artists.iter().take(5).enumerate() {
                let ry = card_y + 26.0 + (i as f32) * row_h;
                let cov_sz = if is_story { 96.0 } else { 76.0 };
                canvas.draw_text_styled(
                    StoryCardFont::Mono,
                    &format!("{}", i + 1),
                    pad + 26.0,
                    ry + cov_sz * 0.32,
                    26.0,
                    if i == 0 { acc } else { muted },
                );
                if let Some(Some(img)) = assets.artist_photos.get(i) {
                    canvas.draw_cover_circle(
                        (&img.rgba, img.width, img.height),
                        pad + 78.0,
                        ry,
                        cov_sz,
                    );
                } else {
                    canvas.fill_rect(
                        [pad + 78.0, ry, cov_sz, cov_sz],
                        cov_sz * 0.5,
                        [1.0, 1.0, 1.0, 0.10],
                        card_border,
                    );
                }
                canvas.draw_text_styled(
                    StoryCardFont::BodyBold,
                    &truncate_chars(&ar.name, 24),
                    pad + 98.0 + cov_sz,
                    ry + 12.0,
                    29.0,
                    white,
                );
                canvas.draw_text_styled(
                    StoryCardFont::Body,
                    &format!(
                        "{}% of your listens • {} plays",
                        ar.share_pct.max(1),
                        ar.play_count
                    ),
                    pad + 98.0 + cov_sz,
                    ry + 50.0,
                    21.0,
                    muted,
                );
                canvas.draw_text_right_styled(
                    StoryCardFont::Mono,
                    &format_minutes_only(ar.play_time_ms),
                    wf - pad - 26.0,
                    ry + 28.0,
                    18.5,
                    acc,
                );
            }
        }
        // 05: Top Albums
        4 => {
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "Your top albums",
                pad,
                102.0,
                62.0,
                white,
            );
            let card_y = 196.0;
            let row_h = if is_story { 148.0 } else { 122.0 };
            let card_h = (footer_top - card_y - 36.0)
                .min(summary.top_albums.len().clamp(1, 5) as f32 * row_h + 44.0);
            canvas.fill_rect([pad, card_y, inner_w, card_h], 22.0, card_bg, card_border);
            for (i, alb) in summary.top_albums.iter().take(5).enumerate() {
                let ry = card_y + 26.0 + (i as f32) * row_h;
                let cov_sz = if is_story { 104.0 } else { 84.0 };
                canvas.draw_text_styled(
                    StoryCardFont::Mono,
                    &format!("{}", i + 1),
                    pad + 26.0,
                    ry + cov_sz * 0.34,
                    26.0,
                    if i == 0 { acc } else { muted },
                );
                if let Some(Some(img)) = assets.album_covers.get(i) {
                    canvas.draw_cover(
                        (&img.rgba, img.width, img.height),
                        pad + 78.0,
                        ry,
                        cov_sz,
                        14.0,
                    );
                } else {
                    canvas.fill_rect(
                        [pad + 78.0, ry, cov_sz, cov_sz],
                        14.0,
                        [1.0, 1.0, 1.0, 0.08],
                        card_border,
                    );
                }
                canvas.draw_text_styled(
                    StoryCardFont::BodyBold,
                    &truncate_chars(&alb.title, 25),
                    pad + 100.0 + cov_sz,
                    ry + 14.0,
                    29.0,
                    white,
                );
                let sub = if alb.unique_tracks > 1 {
                    format!(
                        "{} • {} tracks",
                        truncate_chars(&alb.artist, 22),
                        alb.unique_tracks
                    )
                } else {
                    truncate_chars(&alb.artist, 26)
                };
                canvas.draw_text_styled(
                    StoryCardFont::Body,
                    &sub,
                    pad + 100.0 + cov_sz,
                    ry + 54.0,
                    21.5,
                    muted,
                );
                canvas.draw_text_right_styled(
                    StoryCardFont::Mono,
                    &format!("{} plays", alb.play_count),
                    wf - pad - 26.0,
                    ry + 32.0,
                    18.5,
                    acc,
                );
            }
        }
        // 06: Genre Breakdown + Donut Chart
        5 => {
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "Your music by genre",
                pad,
                102.0,
                60.0,
                white,
            );
            let donut_cx = wf * 0.5;
            let donut_cy = if is_story { 420.0 } else { 320.0 };
            let outer_r = if is_story { 196.0 } else { 136.0 };
            let ring_w = if is_story { 72.0 } else { 52.0 };
            let ring_r = outer_r - ring_w * 0.5;
            canvas.draw_radial_glow(
                donut_cx,
                donut_cy,
                outer_r * 1.25,
                [DONUT_PALETTE[1].r, DONUT_PALETTE[1].g, DONUT_PALETTE[1].b],
                0.24,
            );
            let slices: Vec<u32> = if summary.genre_breakdown.is_empty() {
                vec![40, 30, 30]
            } else {
                summary
                    .genre_breakdown
                    .iter()
                    .take(5)
                    .map(|g| g.share_pct)
                    .collect()
            };
            let total: u32 = slices.iter().sum::<u32>().max(1);
            let mut cur_ang = -std::f32::consts::FRAC_PI_2;
            for (i, &pct) in slices.iter().enumerate() {
                let span = (pct as f32 / total as f32) * std::f32::consts::TAU;
                let c = DONUT_PALETTE[i % DONUT_PALETTE.len()];
                canvas.draw_ring_arc(
                    donut_cx,
                    donut_cy,
                    ring_r,
                    ring_w,
                    cur_ang,
                    cur_ang + span,
                    [c.r, c.g, c.b, 1.0],
                );
                cur_ang += span;
            }
            canvas.draw_circle(
                donut_cx,
                donut_cy,
                (ring_r - ring_w * 0.52).max(20.0),
                [0.043, 0.051, 0.071, 0.96],
            );

            let card_y = if is_story { 672.0 } else { 494.0 };
            let row_h = if is_story { 104.0 } else { 78.0 };
            let card_h = (footer_top - card_y - 28.0)
                .min(summary.genre_breakdown.len().clamp(1, 5) as f32 * row_h + 36.0);
            canvas.fill_rect([pad, card_y, inner_w, card_h], 22.0, card_bg, card_border);
            for (i, g) in summary.genre_breakdown.iter().take(5).enumerate() {
                let ry = card_y + 24.0 + (i as f32) * row_h;
                let col = DONUT_PALETTE[i % DONUT_PALETTE.len()];
                canvas.draw_circle(pad + 40.0, ry + 16.0, 9.0, [col.r, col.g, col.b, 1.0]);
                canvas.draw_text_styled(
                    StoryCardFont::BodyBold,
                    &g.name,
                    pad + 68.0,
                    ry,
                    27.0,
                    white,
                );
                canvas.draw_text_right_styled(
                    StoryCardFont::Mono,
                    &format!("{}%", g.share_pct),
                    wf - pad - 32.0,
                    ry + 4.0,
                    22.0,
                    acc,
                );
                canvas.draw_bar(
                    pad + 68.0,
                    ry + 40.0,
                    inner_w - 104.0,
                    12.0,
                    g.share_pct as f32 / 100.0,
                    [col.r, col.g, col.b, 1.0],
                );
            }
        }
        // 07: Listening Activity
        6 => {
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "When you listen",
                pad,
                102.0,
                58.0,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::SerifItalic,
                "the most",
                pad,
                160.0,
                58.0,
                [0.992, 0.729, 0.455, 1.0],
            );
            let card_y = 240.0;
            let chart_h = if is_story { 480.0 } else { 340.0 };
            canvas.fill_rect([pad, card_y, inner_w, chart_h], 22.0, card_bg, card_border);
            let max_m = summary
                .day_of_week_minutes
                .iter()
                .copied()
                .max()
                .unwrap_or(1)
                .max(1) as f32;
            let col_w = (inner_w - 96.0) / 7.0;
            for d in 0..7 {
                let bx = pad + 48.0 + (d as f32) * col_w + col_w * 0.18;
                let bw = col_w * 0.64;
                let frac = (summary.day_of_week_minutes[d] as f32 / max_m).clamp(0.08, 1.0);
                let max_bh = chart_h - 130.0;
                let bh = max_bh * frac;
                let by = card_y + 44.0 + (max_bh - bh);
                let is_peak = d == summary.peak_weekday_index && summary.day_of_week_minutes[d] > 0;
                let fill = if is_peak { acc } else { prim4 };
                canvas.fill_rect([bx, by, bw, bh], bw * 0.5, fill, None);
                canvas.draw_text_styled(
                    StoryCardFont::Mono,
                    weekday_short_name(d),
                    bx + bw * 0.14,
                    card_y + chart_h - 52.0,
                    19.0,
                    if is_peak { acc } else { muted },
                );
            }
            let info_y = card_y + chart_h + 28.0;
            canvas.fill_rect([pad, info_y, inner_w, 196.0], 22.0, card_bg, card_border);
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                "PEAK DAY",
                pad + 32.0,
                info_y + 32.0,
                16.5,
                [0.992, 0.729, 0.455, 1.0],
            );
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                weekday_full_name(summary.peak_weekday_index),
                pad + 32.0,
                info_y + 66.0,
                44.0,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                "PEAK TIME",
                wf * 0.52,
                info_y + 32.0,
                16.5,
                [0.576, 0.773, 0.992, 1.0],
            );
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                &format_peak_window_range(summary.peak_hour),
                wf * 0.52,
                info_y + 66.0,
                42.0,
                white,
            );
        }
        // 08: Your Music MBTI
        7 => {
            canvas.draw_text_styled(
                StoryCardFont::Body,
                "Your music MBTI is...",
                pad,
                108.0,
                30.0,
                [0.490, 0.827, 0.988, 1.0],
            );
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                &summary.music_mbti.code,
                pad,
                154.0,
                108.0,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::SerifItalic,
                &summary.music_mbti.archetype,
                pad,
                272.0,
                46.0,
                acc,
            );
            let em_cx = wf - pad - 110.0;
            let em_cy = 228.0;
            canvas.draw_radial_glow(em_cx, em_cy, 130.0, pop, 0.24);
            for ring in 0..3 {
                let rr = 88.0 - (ring as f32) * 24.0;
                let col = if ring % 2 == 0 { acc } else { prim4 };
                canvas.draw_ring_arc(
                    em_cx,
                    em_cy,
                    rr,
                    3.5,
                    0.0,
                    std::f32::consts::TAU,
                    [col[0], col[1], col[2], 0.68],
                );
            }
            canvas.draw_circle(em_cx, em_cy, 10.0, acc);

            let next_y = canvas.draw_wrapped_text_styled(
                StoryCardFont::Body,
                &summary.music_mbti.roast_line,
                pad,
                348.0,
                inner_w,
                26.0,
                35.0,
                3,
                muted,
            );
            let cards_y = (next_y + 24.0).max(460.0);
            let letter_row_h = if is_story { 108.0 } else { 72.0 };
            for (li, (letter, meaning)) in summary.music_mbti.letter_breakdown.iter().enumerate() {
                let ly = cards_y + (li as f32) * (letter_row_h + 12.0);
                if ly + letter_row_h > footer_top - 120.0 {
                    break;
                }
                canvas.fill_rect([pad, ly, inner_w, letter_row_h], 18.0, card_bg, card_border);
                let badge_col = if li % 2 == 0 {
                    acc
                } else {
                    [0.490, 0.827, 0.988, 1.0]
                };
                canvas.fill_rect(
                    [pad + 20.0, ly + (letter_row_h - 48.0) * 0.5, 48.0, 48.0],
                    10.0,
                    [badge_col[0], badge_col[1], badge_col[2], 0.14],
                    Some([badge_col[0], badge_col[1], badge_col[2], 0.36]),
                );
                canvas.draw_text_styled(
                    StoryCardFont::Mono,
                    letter,
                    pad + 36.0,
                    ly + (letter_row_h - 24.0) * 0.5,
                    24.0,
                    badge_col,
                );
                canvas.draw_wrapped_text_styled(
                    StoryCardFont::Body,
                    meaning,
                    pad + 86.0,
                    ly + 24.0,
                    inner_w - 112.0,
                    22.5,
                    30.0,
                    2,
                    white,
                );
            }
            let style_y = footer_top - 104.0;
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &format!("Style: {}", summary.music_mbti.style_tags.join(" • ")),
                pad,
                style_y,
                19.0,
                acc,
            );
        }
        // 09: Mood Breakdown + 5-Axis Radar Polygon
        8 => {
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "Your moods in music",
                pad,
                102.0,
                60.0,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &summary.mood_scores.dominant_mood.to_uppercase(),
                pad,
                174.0,
                22.0,
                acc,
            );

            let m = &summary.mood_scores;
            let radar_cx = wf * 0.5;
            let radar_cy = if is_story { 476.0 } else { 370.0 };
            let max_r = if is_story { 216.0 } else { 150.0 };
            let scores = [m.happy, m.chill, m.sad, m.energetic, m.calm];
            let labels = ["Happy", "Chill", "Sad", "Energetic", "Calm"];
            for factor in [0.35_f32, 0.68, 1.0] {
                for i in 0..5 {
                    let a0 =
                        -std::f32::consts::FRAC_PI_2 + (i as f32 / 5.0) * std::f32::consts::TAU;
                    let a1 = -std::f32::consts::FRAC_PI_2
                        + (((i + 1) % 5) as f32 / 5.0) * std::f32::consts::TAU;
                    canvas.draw_line(
                        radar_cx + max_r * factor * a0.cos(),
                        radar_cy + max_r * factor * a0.sin(),
                        radar_cx + max_r * factor * a1.cos(),
                        radar_cy + max_r * factor * a1.sin(),
                        1.8,
                        [1.0, 1.0, 1.0, 0.16],
                    );
                }
            }
            let mut poly_pts = Vec::with_capacity(5);
            for (i, &sc) in scores.iter().enumerate() {
                let ang = -std::f32::consts::FRAC_PI_2 + (i as f32 / 5.0) * std::f32::consts::TAU;
                canvas.draw_line(
                    radar_cx,
                    radar_cy,
                    radar_cx + max_r * ang.cos(),
                    radar_cy + max_r * ang.sin(),
                    1.4,
                    [1.0, 1.0, 1.0, 0.12],
                );
                let ratio = (sc as f32 / 100.0).clamp(0.22, 1.0);
                poly_pts.push((
                    radar_cx + max_r * ratio * ang.cos(),
                    radar_cy + max_r * ratio * ang.sin(),
                ));
                let lx = radar_cx + (max_r + 32.0) * ang.cos() - 28.0;
                let ly = radar_cy + (max_r + 32.0) * ang.sin() - 10.0;
                canvas.draw_text_styled(StoryCardFont::Mono, labels[i], lx, ly, 18.0, white);
            }
            canvas.draw_filled_polygon(&poly_pts, [pop[0], pop[1], pop[2], 0.30]);
            for i in 0..5 {
                let (x0, y0) = poly_pts[i];
                let (x1, y1) = poly_pts[(i + 1) % 5];
                canvas.draw_line(x0, y0, x1, y1, 4.0, acc);
                canvas.draw_circle(x0, y0, 7.0, acc);
                canvas.draw_circle(x0, y0, 3.0, white);
            }

            let card_y = if is_story { 770.0 } else { 570.0 };
            let row_h = if is_story { 96.0 } else { 68.0 };
            let card_h = (footer_top - card_y - 24.0).min(5.0 * row_h + 44.0);
            canvas.fill_rect([pad, card_y, inner_w, card_h], 22.0, card_bg, card_border);
            for (i, (lbl, val)) in labels.iter().zip(scores).enumerate() {
                let ry = card_y + 26.0 + (i as f32) * row_h;
                canvas.draw_text_styled(StoryCardFont::BodyBold, lbl, pad + 32.0, ry, 24.0, white);
                canvas.draw_text_right_styled(
                    StoryCardFont::Mono,
                    &format!("{val}%"),
                    wf - pad - 32.0,
                    ry + 4.0,
                    20.0,
                    acc,
                );
                canvas.draw_bar(
                    pad + 32.0,
                    ry + 36.0,
                    inner_w - 64.0,
                    12.0,
                    val as f32 / 100.0,
                    acc,
                );
            }
        }
        // 10: Listening Trends
        9 => {
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                "Your listening trends",
                pad,
                102.0,
                60.0,
                white,
            );
            let card_y = 200.0;
            let chart_h = if is_story { 520.0 } else { 400.0 };
            canvas.fill_rect([pad, card_y, inner_w, chart_h], 22.0, card_bg, card_border);
            let buckets: Vec<(String, u64)> = if summary.monthly_buckets.is_empty() {
                vec![("Season".to_string(), 1)]
            } else {
                summary
                    .monthly_buckets
                    .iter()
                    .take(12)
                    .map(|b| (b.label.clone(), (b.play_time_ms.max(0) / 60_000) as u64))
                    .collect()
            };
            let max_v = buckets.iter().map(|(_, v)| *v).max().unwrap_or(1).max(1) as f32;
            let (peak_i, peak_v) = buckets
                .iter()
                .enumerate()
                .max_by_key(|(_, (_, v))| *v)
                .map_or((0, 0), |(i, (_, v))| (i, *v));

            let base_y = card_y + chart_h - 80.0;
            let usable_w = inner_w - 96.0;
            let usable_h = chart_h - 140.0;
            let n = buckets.len().max(1);
            let pt_at = |i: usize| -> (f32, f32) {
                let x = if n == 1 {
                    pad + inner_w * 0.5
                } else {
                    pad + 48.0 + (i as f32 / (n - 1) as f32) * usable_w
                };
                let frac = (buckets[i].1 as f32 / max_v).clamp(0.06, 1.0);
                (x, base_y - usable_h * frac)
            };
            let mut area_pts = Vec::with_capacity(n + 2);
            area_pts.push((pt_at(0).0, base_y));
            for i in 0..n {
                area_pts.push(pt_at(i));
            }
            area_pts.push((pt_at(n - 1).0, base_y));
            canvas.draw_filled_polygon(&area_pts, [0.769, 0.710, 0.992, 0.24]);
            for i in 0..n.saturating_sub(1) {
                let (x0, y0) = pt_at(i);
                let (x1, y1) = pt_at(i + 1);
                canvas.draw_line(x0, y0, x1, y1, 5.0, [0.576, 0.773, 0.992, 1.0]);
            }
            for (i, (lbl, _)) in buckets.iter().enumerate() {
                let (px, _) = pt_at(i);
                canvas.draw_text_styled(
                    StoryCardFont::Mono,
                    &truncate_chars(lbl, 3),
                    px - 14.0,
                    card_y + chart_h - 48.0,
                    16.0,
                    if i == peak_i { acc } else { muted },
                );
            }
            let (pkx, pky) = pt_at(peak_i);
            canvas.draw_line(pkx, pky, pkx, base_y, 2.0, [1.0, 1.0, 1.0, 0.28]);
            canvas.draw_circle(pkx, pky, 12.0, [0.992, 0.729, 0.455, 0.36]);
            canvas.draw_circle(pkx, pky, 6.5, white);

            let peak_lbl = buckets.get(peak_i).map_or("Peak", |(l, _)| l.as_str());
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                &format!("Peak month: {peak_lbl} ({peak_v} min)"),
                pad + 20.0,
                card_y + chart_h + 34.0,
                40.0,
                white,
            );
        }
        // 11: Your Vibe + Solar Eclipse Orbital Ring (no giant 4-pt AI star)
        10 => {
            let cx = wf * 0.5;
            let ring_cy = if is_story { 520.0 } else { 360.0 };
            let ring_r = if is_story { 160.0 } else { 112.0 };

            let eyebrow = "YOUR VIBE IN ONE WORD";
            let ew = canvas.measure_text_styled(StoryCardFont::Mono, eyebrow, 19.0);
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                eyebrow,
                cx - ew * 0.5,
                ring_cy - ring_r - 86.0,
                19.0,
                [0.984, 0.573, 0.235, 1.0],
            );

            canvas.draw_radial_glow(cx, ring_cy, ring_r * 1.24, prim, 0.28);
            canvas.draw_radial_glow(cx, ring_cy, ring_r * 0.88, pop, 0.14);
            canvas.draw_circle(cx, ring_cy, ring_r * 0.58, [0.025, 0.028, 0.044, 0.86]);
            for (frac, w, a_mul, col) in [
                (0.96_f32, 1.6_f32, 0.24_f32, white),
                (0.84, 2.2, 0.52, acc),
                (0.71, 2.8, 0.72, prim4),
                (0.58, 1.8, 0.34, white),
            ] {
                canvas.draw_ring_arc(
                    cx,
                    ring_cy,
                    ring_r * frac,
                    w,
                    0.0,
                    std::f32::consts::TAU,
                    [col[0], col[1], col[2], a_mul],
                );
            }
            canvas.draw_ring_arc(
                cx,
                ring_cy,
                ring_r * 0.84,
                4.0,
                -1.15,
                0.95,
                [acc[0], acc[1], acc[2], 0.88],
            );
            for (orbit_f, ang, dot_r, col) in [
                (0.84_f32, -1.57_f32, 5.5_f32, white),
                (0.71, 0.65, 4.5, acc),
                (0.96, 2.75, 4.0, prim4),
            ] {
                let px = cx + ring_r * orbit_f * ang.cos();
                let py = ring_cy + ring_r * orbit_f * ang.sin();
                canvas.draw_circle(px, py, dot_r * 2.0, [col[0], col[1], col[2], 0.22]);
                canvas.draw_circle(px, py, dot_r, col);
            }

            let word_sz = if is_story { 112.0 } else { 88.0 };
            let ww =
                canvas.measure_text_styled(StoryCardFont::SerifItalic, &summary.vibe.word, word_sz);
            let word_y = ring_cy + ring_r + 36.0;
            canvas.draw_text_styled(
                StoryCardFont::SerifItalic,
                &summary.vibe.word,
                (cx - ww * 0.5).max(pad),
                word_y,
                word_sz,
                white,
            );

            canvas.draw_wrapped_text_styled(
                StoryCardFont::Body,
                &summary.vibe.description,
                pad + 24.0,
                word_y + word_sz + 18.0,
                inner_w - 48.0,
                28.0,
                40.0,
                4,
                muted,
            );
            let sw = canvas.measure_text_styled(StoryCardFont::Mono, &summary.vibe.subtitle, 19.0);
            let px = (cx - (sw + 52.0) * 0.5).max(pad);
            let py = footer_top - 86.0;
            canvas.fill_rect([px, py, sw + 52.0, 46.0], 23.0, card_bg, card_border);
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &summary.vibe.subtitle,
                px + 26.0,
                py + 13.0,
                19.0,
                acc,
            );
        }
        // 12: Listening Facts (Smoked Hairline Index Tiles — no neon circles)
        11 => {
            canvas.draw_text_styled(StoryCardFont::Serif, "Some fun", pad, 102.0, 62.0, white);
            canvas.draw_text_styled(StoryCardFont::SerifItalic, "facts!", pad, 162.0, 62.0, acc);
            let saved_total = summary.library_saved_count.max(summary.unique_tracks);
            let liked_total = summary.library_liked_count.max(summary.total_plays);
            let facts = [
                format!(
                    "You listened to {} different artists.",
                    format_commas(summary.unique_artists as u64)
                ),
                format!(
                    "You collected {} tracks in your rotation & library.",
                    format_commas(saved_total as u64)
                ),
                if summary.library_liked_count > 0 {
                    format!(
                        "You liked {} songs across {} total plays.",
                        format_commas(summary.library_liked_count as u64),
                        format_commas(summary.total_plays as u64)
                    )
                } else {
                    format!(
                        "You pressed play {} times!",
                        format_commas(liked_total as u64)
                    )
                },
            ];
            let tints = [
                [0.490, 0.827, 0.988, 1.0],
                [0.271, 0.875, 0.643, 1.0],
                [0.950, 0.960, 0.980, 1.0],
            ];
            let card_h = if is_story { 196.0 } else { 156.0 };
            for (i, line) in facts.iter().enumerate() {
                let fy = 264.0 + (i as f32) * (card_h + 24.0);
                canvas.fill_rect([pad, fy, inner_w, card_h], 20.0, card_bg, card_border);
                let tile_sz = 58.0;
                let tx = pad + 30.0;
                let ty = fy + (card_h - tile_sz) * 0.5;
                canvas.fill_rect(
                    [tx, ty, tile_sz, tile_sz],
                    14.0,
                    [1.0, 1.0, 1.0, 0.045],
                    Some([1.0, 1.0, 1.0, 0.14]),
                );
                canvas.draw_text_styled(
                    StoryCardFont::Mono,
                    &format!("0{}", i + 1),
                    tx + 15.0,
                    ty + 17.0,
                    22.0,
                    tints[i],
                );
                canvas.draw_wrapped_text_styled(
                    StoryCardFont::Body,
                    line,
                    tx + tile_sz + 26.0,
                    fy + (card_h - 42.0) * 0.5 - 12.0,
                    inner_w - (tile_sz + 112.0),
                    29.0,
                    40.0,
                    3,
                    white,
                );
            }
        }
        // 13: Outro (Record Labs Emblem + Poetic Serif Closing)
        _ => {
            let cx = wf * 0.5;
            let y0 = if is_story { 350.0 } else { 170.0 };
            let tile_sz = 84.0;
            canvas.fill_rect(
                [cx - tile_sz * 0.5, y0, tile_sz, tile_sz],
                22.0,
                card_bg,
                card_border,
            );
            if let Some((b_bytes, bw, bh)) = story_badge_rgba_cached() {
                let bs = 58.0;
                canvas.draw_rgba_scaled(
                    (b_bytes, *bw, *bh),
                    [cx - bs * 0.5, y0 + (tile_sz - bs) * 0.5, bs, bs],
                    None,
                );
            }

            let t1 = "Thanks for being";
            let t2 = "part of our";
            let t3 = "music journey.";
            let tsz = if is_story { 78.0 } else { 62.0 };
            let w1 = canvas.measure_text_styled(StoryCardFont::Serif, t1, tsz);
            let w2 = canvas.measure_text_styled(StoryCardFont::Serif, t2, tsz);
            let w3 = canvas.measure_text_styled(StoryCardFont::SerifItalic, t3, tsz);
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                t1,
                cx - w1 * 0.5,
                y0 + tile_sz + 40.0,
                tsz,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::Serif,
                t2,
                cx - w2 * 0.5,
                y0 + tile_sz + 40.0 + tsz * 1.02,
                tsz,
                white,
            );
            canvas.draw_text_styled(
                StoryCardFont::SerifItalic,
                t3,
                cx - w3 * 0.5,
                y0 + tile_sz + 40.0 + tsz * 2.04,
                tsz,
                [0.576, 0.773, 0.992, 1.0],
            );

            let sub = "Keep spinning what moves you.";
            let sw = canvas.measure_text_styled(StoryCardFont::Body, sub, 28.0);
            canvas.draw_text_styled(
                StoryCardFont::Body,
                sub,
                cx - sw * 0.5,
                y0 + tile_sz + 76.0 + tsz * 3.04,
                28.0,
                muted,
            );

            let card_y = y0 + tile_sz + 148.0 + tsz * 3.04;
            let pill_txt = format!(
                "{} • {} • {}",
                format_minutes_only(summary.total_play_time_ms),
                summary.music_mbti.code,
                summary.vibe.word
            );
            let pw = canvas.measure_text_styled(StoryCardFont::Mono, &pill_txt, 22.0);
            let box_w = (pw + 72.0).min(inner_w);
            canvas.fill_rect(
                [cx - box_w * 0.5, card_y, box_w, 72.0],
                36.0,
                card_bg,
                card_border,
            );
            canvas.draw_text_styled(
                StoryCardFont::Mono,
                &pill_txt,
                cx - pw * 0.5,
                card_y + 24.0,
                22.0,
                white,
            );
        }
    }
}

/// Renders a high-resolution Story (`1080x1920`) or Square (`1080x1080`) shareable PNG Recap card
/// for either the Complete All-in-One Summary Poster or any individual Story page (`0..13`),
/// using the exact Stitch Cosmic Analog Prism & Film-Grain backdrop and bundled typography.
pub(crate) fn render_recap_card_png(
    summary: &RecapSummary,
    target: RecapExportTarget,
    format: RecapCardFormat,
    theme_idx: usize,
    assets: &RecapExportAssets,
) -> Result<Vec<u8>, String> {
    let (w, h) = format.dimensions();
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    let wf = w as f32;
    let hf = h as f32;

    let pad = if format == RecapCardFormat::Story9x16 {
        64.0_f32
    } else {
        56.0_f32
    };
    let white = [1.0, 1.0, 1.0, 1.0];
    let muted = [0.84, 0.87, 0.91, 0.78];

    let mut canvas = CardCanvas {
        data: &mut rgba,
        bw: w,
        bh: h,
    };

    let bg_params = match target {
        RecapExportTarget::CompleteSummary => CosmicStorySlideParams::for_card_theme(theme_idx),
        RecapExportTarget::StorySlide(i) => CosmicStorySlideParams::for_slide(
            i.min(RECAP_STORY_SLIDE_COUNT - 1),
            &summary.music_mbti.code,
        ),
    };
    render_cosmic_backdrop_cpu(&mut canvas, &bg_params);

    match target {
        RecapExportTarget::CompleteSummary => {
            draw_complete_summary_png(&mut canvas, summary, format, &bg_params, assets, wf, hf);
        }
        RecapExportTarget::StorySlide(s_idx) => {
            draw_story_slide_png(
                &mut canvas,
                summary,
                s_idx,
                format,
                bg_params.rim,
                bg_params.accent,
                assets,
                wf,
                hf,
            );
        }
    }

    // Footer: Official Record Labs Story Badge + White Wordmark
    if let Some((b_bytes, bw, bh)) = story_badge_rgba_cached() {
        canvas.draw_rgba_scaled((b_bytes, *bw, *bh), [pad, hf - 104.0, 56.0, 56.0], None);
    }
    if let Some((w_bytes, ww, wh)) = story_wordmark_rgba_cached() {
        let wm_h = 34.0;
        let wm_w = wm_h * (1028.0 / 145.0);
        canvas.draw_rgba_scaled(
            (w_bytes, *ww, *wh),
            [pad + 74.0, hf - 93.0, wm_w, wm_h],
            Some(white),
        );
    }
    canvas.draw_text_right_styled(
        StoryCardFont::Mono,
        summary.source_filter.label(),
        wf - pad,
        hf - 84.0,
        18.0,
        muted,
    );

    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new(&mut png_bytes);
    encoder
        .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("Failed to encode PNG: {e}"))?;
    Ok(png_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rl_core::models::Track;
    use rl_store::library::{WindowsLibrarySnapshot, WindowsListenEvent};
    use rl_store::recap::{compute_recap, ymd_to_unix_ms};

    #[test]
    fn render_recap_card_png_outputs_valid_png_for_story_and_square() {
        let t = Track {
            id: "r1".into(),
            title: "Run Away With Me".into(),
            artist: "Carly Rae Jepsen".into(),
            album: "Emotion".into(),
            duration_ms: 251_000,
            ..Track::default()
        };
        let snap = WindowsLibrarySnapshot {
            liked: vec![t],
            listen_events: vec![WindowsListenEvent {
                track_id: "r1".into(),
                at_ms: ymd_to_unix_ms(2026, 5, 1) + 21 * 3_600 * 1_000,
                play_time_ms: 250_000,
                source: "record_labs".into(),
                estimated: false,
            }],
            ..Default::default()
        };
        let summary = compute_recap(
            &snap,
            RecapPeriod::Year(2026),
            RecapSourceFilter::Combined,
            0,
        );
        let dummy = RecapCardImage {
            rgba: vec![180u8; 32 * 32 * 4],
            width: 32,
            height: 32,
        };
        let assets = RecapExportAssets {
            song_covers: vec![Some(dummy)],
            artist_photos: vec![Some(RecapCardImage {
                rgba: vec![200u8; 32 * 32 * 4],
                width: 32,
                height: 32,
            })],
            album_covers: vec![Some(RecapCardImage {
                rgba: vec![220u8; 32 * 32 * 4],
                width: 32,
                height: 32,
            })],
        };

        let story = render_recap_card_png(
            &summary,
            RecapExportTarget::CompleteSummary,
            RecapCardFormat::Story9x16,
            0,
            &assets,
        )
        .expect("complete summary story png");
        assert!(story.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));

        let square = render_recap_card_png(
            &summary,
            RecapExportTarget::CompleteSummary,
            RecapCardFormat::Square1x1,
            2,
            &RecapExportAssets::default(),
        )
        .expect("complete summary square png");
        assert!(square.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));

        for slide in 0..RECAP_STORY_SLIDE_COUNT {
            let png = render_recap_card_png(
                &summary,
                RecapExportTarget::StorySlide(slide),
                RecapCardFormat::Story9x16,
                slide % CARD_THEME_NAMES.len(),
                &assets,
            )
            .expect("story slide png");
            assert!(png.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));
        }
    }

    #[test]
    fn recap_banner_season_hides_starting_february() {
        // UTC midnight timestamps for exact calendar dates
        let ms = |y: i64, m: i64, d: i64| -> i64 {
            let y_adj = y - i64::from(m <= 2);
            let era = y_adj.div_euclid(400);
            let yoe = y_adj - era * 400;
            let mp = if m > 2 { m - 3 } else { m + 9 };
            let doy = (153 * mp + 2) / 5 + d - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            (era * 146_097 + doe - 719_468) * 86_400_000
        };
        assert!(is_recap_banner_season(ms(2026, 12, 1)));
        assert!(is_recap_banner_season(ms(2026, 12, 26)));
        assert!(is_recap_banner_season(ms(2027, 1, 1)));
        assert!(is_recap_banner_season(ms(2027, 1, 31) + 86_399_000));
        assert!(!is_recap_banner_season(ms(2027, 2, 1)));
        assert!(!is_recap_banner_season(ms(2026, 8, 15)));
        assert!(!is_recap_banner_season(ms(2026, 11, 30)));
    }
}
