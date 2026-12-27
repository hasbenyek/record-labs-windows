//! GPU-accelerated 60 FPS Word-by-Word Karaoke `LyricsCanvas`.
//!
//! Ported from `Main.kt` (`LyricsLines`, `floatingWordFrames`, `LyricsTiming`) and
//! `LyricsWaitIndicators.kt` (`LyricsWaitNote`, `LyricsWaitRing`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

static LAST_LYRICS_CANVAS_WIDTH_BITS: AtomicU32 = AtomicU32::new(0);

use iced::font::Family;
use iced::mouse;
use iced::widget::canvas::{self, Action, Canvas, Event, Frame, Geometry, Path, Stroke, Text};
use iced::widget::image::{FilterMethod, Handle as ImageHandle};
use iced::{Color, Element, Font, Length, Point, Rectangle, Size, Vector};
use rl_lyrics::RichLyricLine;

use super::state::{Message, RecordLabsApp};
use crate::icons::{FONT_BOLD, FONT_MEDIUM, INTER_BOLD_BYTES, LYRICS_DISPLAY_BOLD};

const LETTER_LIFT_EM: f32 = 0.06;
const LETTER_LIFT_MS: f32 = 600.0;
const LETTER_MAGNIFY: f32 = 0.12;
const LETTER_SPREAD: f32 = 0.72;
const LETTER_SPREAD_OUT_EM: f32 = 0.11;
const WAIT_GAP_THRESHOLD_MS: i64 = 4_000;
const HORIZ_PAD: f32 = 12.0;
const PORTRAIT_HORIZ_PAD: f32 = 24.0;
const LINE_SPACING: f32 = 34.0;
const WRAP_LINE_GAP: f32 = 1.24;

fn inter_line_gap(base_font_size: f32) -> f32 {
    (22.0 + base_font_size * 0.34).clamp(28.0, 44.0)
}

fn lyrics_sub_metrics_with_opts(base_font_size: f32, is_portrait: bool) -> (f32, f32) {
    let sub_font = (base_font_size * 0.50).clamp(12.0, 22.0);
    let sub_h = if is_portrait {
        (base_font_size * 0.66).max(16.0)
    } else {
        sub_font * 1.24
    };
    (sub_font, sub_h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineAlign {
    Left,
    Center,
    Right,
}

fn is_rtl_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{0590}'..='\u{05FF}'
            | '\u{0600}'..='\u{06FF}'
            | '\u{0700}'..='\u{074F}'
            | '\u{0750}'..='\u{077F}'
            | '\u{0780}'..='\u{07BF}'
            | '\u{07C0}'..='\u{07FF}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

fn is_rtl_text(text: &str) -> bool {
    text.chars().any(is_rtl_char)
}

fn line_align_for(agent: Option<&str>, is_background: bool, is_rtl: bool) -> LineAlign {
    if is_background {
        LineAlign::Center
    } else if agent == Some("v2") {
        if is_rtl {
            LineAlign::Left
        } else {
            LineAlign::Right
        }
    } else if is_rtl {
        LineAlign::Right
    } else {
        LineAlign::Left
    }
}

fn align_offset_x(align: LineAlign, wrap_width: f32, row_width: f32) -> f32 {
    match align {
        LineAlign::Left => 0.0,
        LineAlign::Center => ((wrap_width - row_width) * 0.5).max(0.0),
        LineAlign::Right => (wrap_width - row_width).max(0.0),
    }
}

#[derive(Debug, Clone)]
pub struct DisplayLyricRow {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub words: Vec<rl_lyrics::TimedLyricWord>,
    pub agent: Option<String>,
    pub is_background: bool,
    pub romanized: Option<String>,
    pub roman_words: Option<Vec<rl_lyrics::RomanWord>>,
    pub translated: Option<String>,
}

#[derive(Debug, Clone)]
struct WordPlacement {
    text: String,
    start_ms: i64,
    end_ms: i64,
    x: f32,
    y: f32,
    is_rtl: bool,
    group_id: usize,
    char_widths: Vec<f32>,
}

#[derive(Debug, Clone)]
struct PlainSegmentPlacement {
    text: String,
    x: f32,
    y_rel: f32,
}

#[derive(Debug, Clone)]
struct RomanTokenPlacement {
    latin: String,
    x_offset: f32,
    y_offset: f32,
    font_size: f32,
}

#[derive(Debug, Clone)]
struct RenderedLineBox {
    row_index: usize,
    start_ms: i64,
    box_top: f32,
    y_top: f32,
    main_height: f32,
    height: f32,
    wrapped_plain_lines: Vec<String>,
    plain_segments: Vec<PlainSegmentPlacement>,
    words: Vec<WordPlacement>,
    roman_tokens: Vec<RomanTokenPlacement>,
    romanized_lines: Vec<String>,
    translated_lines: Vec<String>,
    roman_y: f32,
    trans_y: f32,
    #[allow(dead_code)]
    wrap_width: f32,
    pane_width: f32,
    align: LineAlign,
    font_size: f32,
    has_roman_tokens: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaitGap {
    pub before_idx: usize,
    pub start_ms: i64,
    pub end_ms: i64,
    pub y_center: f32,
}

#[derive(Clone)]
struct CanvasLayout {
    lines: Arc<Vec<RenderedLineBox>>,
    wait_gap: Option<WaitGap>,
    active_index: usize,
    provider_label: Option<String>,
    base_font_size: f32,
}

/// Returns `(note_box_size, wait_slot_height)` in portrait mode so the progressive
/// wait indicator scales directly with the user's selected portrait lyrics font size.
pub(crate) fn portrait_wait_metrics(font_size: f32) -> (f32, f32) {
    let clamped_font = font_size.clamp(16.0, 68.0);
    let note_box = (clamped_font * 1.38).clamp(26.0, 88.0);
    let slot_h = (note_box + 37.36).clamp(62.0, 124.0);
    (note_box, slot_h)
}

/// Horizontal origin for the portrait `"note"` wait indicator so the note head
/// (at `x = 0.25 * box_size`) aligns flush with left-aligned lyrics at `horiz_pad`
/// while keeping the `1.28x` glow halo inside the canvas bounds.
pub(crate) fn portrait_wait_note_box_x(horiz_pad: f32, box_size: f32) -> f32 {
    horiz_pad - 0.18 * box_size
}

#[derive(Debug, Clone)]
pub struct LyricLineMotion {
    pub scroll_y: f32,
    pub vel: f32,
    pub delay_s: f32,
    pub emphasis: f32,
    pub active_growth: f32,
    pub depth_alpha: f32,
    pub depth_blur: f32,
    pub was_active: bool,
    pub growth_from: f32,
    pub growth_to: f32,
    pub growth_elapsed_s: f32,
    pub growth_delay_s: f32,
    pub emp_from: f32,
    pub emp_to: f32,
    pub emp_elapsed_s: f32,
    pub emp_delay_s: f32,
    pub alpha_from: f32,
    pub alpha_to: f32,
    pub alpha_elapsed_s: f32,
    pub alpha_delay_s: f32,
    pub solo_alpha: f32,
    pub past_alpha: f32,
}

#[derive(Debug, Clone, Default)]
pub struct LyricsMotionState {
    pub lines: Vec<LyricLineMotion>,
    pub target_center_y: f32,
    pub manual_offset_anim: f32,
    pub manual_offset_vel: f32,
    pub last_active_idx: Option<usize>,
    pub last_wait_before: Option<usize>,
    pub wait_alpha: f32,
    pub wait_progress_anim: f32,
    pub wait_progress_vel: f32,
    pub active_wait: Option<WaitGap>,
    pub last_track_id: String,
    pub last_layout_width: f32,
    pub last_font_size: f32,
    pub last_trans_expand: f32,
    pub last_is_portrait: bool,
    pub settled: bool,
    pub is_animating: bool,
}

#[derive(Debug, Default)]
pub struct LyricsCanvasState {
    hovered_row: Option<usize>,
    last_track_id: Option<String>,
    drag_start_y: Option<f32>,
    last_drag_y: Option<f32>,
    drag_moved: bool,
}

pub struct LyricsCanvasProgram {
    pub track_id: String,
    pub rows: Arc<Vec<DisplayLyricRow>>,
    pub pos_ms: f64,
    pub clock_secs: f32,
    pub is_playing: bool,
    pub is_portrait: bool,
    pub controls_hidden_portrait: bool,
    pub font_size: f32,
    pub font: Font,
    pub wait_style: String,
    pub accent: Color,
    pub manual_offset: f32,
    pub provider_label: Option<String>,
    pub songwriters: Vec<String>,
    pub motion: LyricsMotionState,
    pub trans_expand: f32,
    pub trans_alpha: f32,
    pub alpha_mul: f32,
    pub appear_offset_y: f32,
}

pub fn lyrics_font_for(app: &RecordLabsApp) -> Font {
    if app.lyrics_font_style.eq_ignore_ascii_case("classic") {
        FONT_BOLD
    } else if app.lyrics_font_style.eq_ignore_ascii_case("serif") {
        Font {
            family: Family::Serif,
            weight: iced::font::Weight::Bold,
            ..LYRICS_DISPLAY_BOLD
        }
    } else if app.lyrics_font_style.eq_ignore_ascii_case("mono") {
        Font::MONOSPACE
    } else {
        LYRICS_DISPLAY_BOLD
    }
}

pub fn lyrics_provider_label(app: &RecordLabsApp) -> Option<String> {
    app.lyrics_result.as_ref().map(|r| {
        if rl_jvm::is_blank(&r.provider) || r.provider.eq_ignore_ascii_case("Custom") {
            "Lyrics".to_string()
        } else if r.provider.eq_ignore_ascii_case("YouTube Music") {
            "Lyrics from the music service".to_string()
        } else {
            format!("Lyrics from {}", r.provider)
        }
    })
}

pub(crate) fn compute_provider_label_y(
    center_y: f32,
    line0_height: f32,
    m0_scroll_y: f32,
    line0_active_scroll_y: f32,
    manual_offset: f32,
) -> f32 {
    let scroll_past_line0 = (m0_scroll_y - line0_active_scroll_y).max(0.0);
    let label_base_y = (center_y - line0_height * 0.5 - 44.0).min(center_y - 70.0);
    label_base_y - scroll_past_line0 + manual_offset
}

pub fn estimated_lyrics_pane_width(
    window_width: f32,
    queue_anim: f32,
    queue_panel_width: f32,
    lyrics_video_gap: f32,
    trailing_weight: f32,
) -> f32 {
    let observed = f32::from_bits(LAST_LYRICS_CANVAS_WIDTH_BITS.load(Ordering::Relaxed));
    if observed.is_finite() && observed > 100.0 {
        return observed;
    }
    if window_width < 700.0 {
        return window_width.max(260.0);
    }
    let page_w = window_width.max(700.0);
    let q_width = queue_panel_width.clamp(260.0, 368.0) * ease_out_cubic(queue_anim);
    let avail = (page_w - q_width - 68.0 - 32.0).max(200.0);
    let portion = (0.50 - trailing_weight).clamp(0.10, 0.50);
    (avail * portion - lyrics_video_gap).max(180.0)
}

pub fn build_lyrics_rows_uncached(app: &RecordLabsApp) -> Vec<DisplayLyricRow> {
    let trans_slice = if !app.shown_translated_lines.is_empty() {
        &app.shown_translated_lines
    } else {
        &app.lyrics_translated_lines
    };
    let has_trans = trans_slice.iter().any(|s| !rl_jvm::is_blank(s));
    let show_trans = has_trans
        && (app.lyrics_translate_anim.expand > 0.001
            || app.lyrics_translate_anim.alpha > 0.001
            || app.lyrics_translate_enabled);

    let mut rows = Vec::new();
    if !app.rich_lyrics.is_empty() {
        for (idx, line) in app.rich_lyrics.iter().enumerate() {
            let next_start = app
                .rich_lyrics
                .get(idx + 1)
                .map(|n| n.start_ms)
                .unwrap_or(line.start_ms + 5_000);
            let end_ms = line.end_ms.unwrap_or(next_start).max(line.start_ms + 400);
            rows.push(DisplayLyricRow {
                start_ms: line.start_ms,
                end_ms,
                text: line.text.clone(),
                words: line.words.clone(),
                agent: line.agent.clone(),
                is_background: line.is_background,
                romanized: if app.romanize_enabled {
                    app.romanized_lines
                        .get(idx)
                        .filter(|s| !rl_jvm::is_blank(s))
                        .cloned()
                } else {
                    None
                },
                roman_words: if app.romanize_enabled {
                    app.romanized_word_spans.get(idx).and_then(|o| o.clone())
                } else {
                    None
                },
                translated: if show_trans {
                    trans_slice
                        .get(idx)
                        .filter(|s| !rl_jvm::is_blank(s))
                        .cloned()
                } else {
                    None
                },
            });
        }
    } else if !app.plain_lyrics.is_empty() {
        for (idx, line) in app.plain_lyrics.iter().enumerate() {
            let next_start = app
                .plain_lyrics
                .get(idx + 1)
                .map(|n| n.start_ms)
                .unwrap_or(line.start_ms + 5_000);
            rows.push(DisplayLyricRow {
                start_ms: line.start_ms,
                end_ms: next_start.max(line.start_ms + 500),
                text: line.text.clone(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: if app.romanize_enabled {
                    app.romanized_lines
                        .get(idx)
                        .filter(|s| !rl_jvm::is_blank(s))
                        .cloned()
                } else {
                    None
                },
                roman_words: if app.romanize_enabled {
                    app.romanized_word_spans.get(idx).and_then(|o| o.clone())
                } else {
                    None
                },
                translated: if show_trans {
                    trans_slice
                        .get(idx)
                        .filter(|s| !rl_jvm::is_blank(s))
                        .cloned()
                } else {
                    None
                },
            });
        }
    }
    rows
}

pub fn build_lyrics_rows(app: &RecordLabsApp) -> Arc<Vec<DisplayLyricRow>> {
    app.lyrics_rows_cached()
}

pub fn view_lyrics_canvas<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    view_lyrics_canvas_with_alpha(app, 1.0)
}

#[derive(Default)]
struct PortraitPreviewState {
    press_pos: Option<Point>,
    press_win_y: f32,
    moved: bool,
    drag_started: bool,
    cache: canvas::Cache,
    last_key: std::cell::Cell<u64>,
}

struct PortraitLyricsPreviewProgram {
    rows: Arc<Vec<DisplayLyricRow>>,
    pos_ms: f64,
    clock_secs: f32,
    wide_video: bool,
    font: Font,
    wait_style: String,
    motion: LyricsMotionState,
    alpha_mul: f32,
}

impl canvas::Program<Message> for PortraitLyricsPreviewProgram {
    type State = PortraitPreviewState;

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
                    let win_y = cursor.position().map_or(bounds.y + pos.y, |p| p.y);
                    state.press_pos = Some(pos);
                    state.press_win_y = win_y;
                    state.moved = false;
                    state.drag_started = false;
                    return Some(Action::capture());
                }
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(start) = state.press_pos
                    && let Some(pos) = cursor.position()
                {
                    let dy = (pos.y - bounds.y) - start.y;
                    let dx = (pos.x - bounds.x) - start.x;
                    if !state.drag_started && dy >= 8.0 && dy > dx.abs() * 1.1 {
                        state.moved = true;
                        state.drag_started = true;
                        return Some(
                            Action::publish(Message::OverlayDragBegin {
                                start_y: state.press_win_y,
                                from_pill: false,
                            })
                            .and_capture(),
                        );
                    } else if dx.hypot(dy) >= 6.0 {
                        state.moved = true;
                    }
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_tap = state.press_pos.is_some()
                    && !state.moved
                    && !state.drag_started
                    && cursor.is_over(bounds);
                state.press_pos = None;
                state.moved = false;
                state.drag_started = false;
                if was_tap {
                    return Some(
                        Action::publish(Message::OpenOverlay(super::state::Overlay::Lyrics))
                            .and_capture(),
                    );
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    state.press_pos = Some(iced::Point::new(
                        position.x - bounds.x,
                        position.y - bounds.y,
                    ));
                    state.press_win_y = position.y;
                    state.moved = false;
                    state.drag_started = false;
                    return Some(Action::capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                if let Some(start) = state.press_pos {
                    let dy = (position.y - bounds.y) - start.y;
                    let dx = (position.x - bounds.x) - start.x;
                    if !state.drag_started && dy >= 8.0 && dy > dx.abs() * 1.1 {
                        state.moved = true;
                        state.drag_started = true;
                        return Some(
                            Action::publish(Message::OverlayDragBegin {
                                start_y: state.press_win_y,
                                from_pill: false,
                            })
                            .and_capture(),
                        );
                    } else if dx.hypot(dy) >= 6.0 {
                        state.moved = true;
                    }
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. }) => {
                let was_tap = state.press_pos.is_some()
                    && !state.moved
                    && !state.drag_started
                    && bounds.contains(*position);
                state.press_pos = None;
                state.moved = false;
                state.drag_started = false;
                if was_tap {
                    return Some(
                        Action::publish(Message::OpenOverlay(super::state::Overlay::Lyrics))
                            .and_capture(),
                    );
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                state.press_pos = None;
                state.moved = false;
                state.drag_started = false;
                None
            }
            _ => None,
        }
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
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
        let global_alpha = self.alpha_mul.clamp(0.0, 1.0);
        if global_alpha <= 0.01 || self.rows.is_empty() {
            let frame = Frame::new(renderer, bounds.size());
            return vec![frame.into_geometry()];
        }
        let base_font_size = 22.0_f32;
        let layout = build_layout_with_opts(
            &self.rows,
            self.pos_ms,
            bounds.width,
            base_font_size,
            None,
            0.0,
            true,
        );

        let motion_matches = self.motion.settled
            && self.motion.lines.len() == layout.lines.len()
            && (self.motion.last_font_size - base_font_size).abs() < 0.5
            && (self.motion.last_layout_width <= 1.0
                || (self.motion.last_layout_width - bounds.width).abs() < 4.0)
            && self.motion.last_is_portrait;
        let live_anchor_y = layout_anchor_y(&layout, true);
        let wait_vis_alpha = if motion_matches {
            self.motion.wait_alpha
        } else if layout.wait_gap.is_some() {
            1.0
        } else {
            0.0
        };
        let draw_wait = self
            .motion
            .active_wait
            .as_ref()
            .filter(|_| motion_matches)
            .or(layout.wait_gap.as_ref());
        let top_inset = if self.wide_video { 14.0 } else { 12.0 };
        let _ = self.clock_secs;

        let active_idx = layout.active_index;
        let line_indices: Vec<usize> = if !self.wide_video {
            let start = active_idx.saturating_sub(2);
            let end = (active_idx + 2).min(layout.lines.len().saturating_sub(1));
            (start..=end).collect()
        } else {
            let start = active_idx.saturating_sub(2);
            (start..layout.lines.len()).take(8).collect()
        };

        let is_settled = motion_matches && !self.motion.is_animating;
        let has_active_word_sync = self
            .rows
            .get(active_idx)
            .is_some_and(|r| !r.words.is_empty());
        let pos_q = if has_active_word_sync {
            (self.pos_ms / 8.0).round() as i64
        } else {
            active_idx as i64
        };
        let cache_key = {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            self.rows.len().hash(&mut hasher);
            if let Some(ar) = self.rows.get(active_idx) {
                ar.start_ms.hash(&mut hasher);
                ar.end_ms.hash(&mut hasher);
                ar.text.hash(&mut hasher);
            }
            pos_q.hash(&mut hasher);
            bounds.width.round().to_bits().hash(&mut hasher);
            bounds.height.round().to_bits().hash(&mut hasher);
            (global_alpha * 200.0).round().to_bits().hash(&mut hasher);
            self.wide_video.hash(&mut hasher);
            self.wait_style.hash(&mut hasher);
            (self.font == LYRICS_DISPLAY_BOLD).hash(&mut hasher);
            motion_matches.hash(&mut hasher);
            is_settled.hash(&mut hasher);
            active_idx.hash(&mut hasher);
            (wait_vis_alpha * 100.0).round().to_bits().hash(&mut hasher);
            if let Some(w) = draw_wait {
                w.before_idx.hash(&mut hasher);
                w.start_ms.hash(&mut hasher);
                w.end_ms.hash(&mut hasher);
                let progress = if motion_matches {
                    self.motion.wait_progress_anim
                } else {
                    let gap = (w.end_ms - w.start_ms).max(1) as f64;
                    ((self.pos_ms - w.start_ms as f64) / gap).clamp(0.0, 1.0) as f32
                };
                (progress * 200.0).round().to_bits().hash(&mut hasher);
            }
            for &idx in &line_indices {
                if let Some(line) = layout.lines.get(idx)
                    && let Some(m) = self
                        .motion
                        .lines
                        .get(line.row_index)
                        .filter(|_| motion_matches)
                {
                    (m.scroll_y * 2.0).round().to_bits().hash(&mut hasher);
                    (m.solo_alpha * 100.0).round().to_bits().hash(&mut hasher);
                    (m.past_alpha * 100.0).round().to_bits().hash(&mut hasher);
                    (m.emphasis * 100.0).round().to_bits().hash(&mut hasher);
                    (m.active_growth * 100.0)
                        .round()
                        .to_bits()
                        .hash(&mut hasher);
                    (m.depth_alpha * 100.0).round().to_bits().hash(&mut hasher);
                    (m.depth_blur * 10.0).round().to_bits().hash(&mut hasher);
                }
            }
            hasher.finish()
        };
        if state.last_key.get() != cache_key {
            state.cache.clear();
            state.last_key.set(cache_key);
        }

        let geom = state.cache.draw(renderer, bounds.size(), |frame| {
            if wait_vis_alpha > 0.005
                && let Some(wait) = draw_wait
            {
                let progress = if motion_matches {
                    self.motion.wait_progress_anim
                } else {
                    let gap = (wait.end_ms - wait.start_ms).max(1) as f64;
                    ((self.pos_ms - wait.start_ms as f64) / gap).clamp(0.0, 1.0) as f32
                };
                let wait_y = 36.0 + top_inset * 0.5;
                let wait_edge = preview_edge_fade(wait_y, bounds.height, self.wide_video);
                draw_wait_indicator(
                    frame,
                    bounds.width,
                    wait_y,
                    wait,
                    progress,
                    0.95,
                    &self.wait_style,
                    global_alpha * wait_vis_alpha * wait_edge,
                    true,
                    PORTRAIT_HORIZ_PAD,
                    base_font_size,
                );
            }

            for &idx in &line_indices {
                let Some(line) = layout.lines.get(idx) else {
                    continue;
                };
                let m_opt = if motion_matches {
                    self.motion.lines.get(line.row_index)
                } else {
                    None
                };
                let raw_scroll_y = m_opt.map_or(live_anchor_y, |m| m.scroll_y);
                let scroll_y = if is_settled && (raw_scroll_y - live_anchor_y).abs() < 1.0 {
                    live_anchor_y
                } else {
                    raw_scroll_y
                };
                let screen_top = line.y_top - scroll_y + top_inset;
                if screen_top + line.main_height < -24.0 || screen_top > bounds.height + 16.0 {
                    continue;
                }
                let solo_a = if !self.wide_video {
                    m_opt.map_or(if idx == active_idx { 1.0 } else { 0.0 }, |m| m.solo_alpha)
                } else {
                    1.0
                };
                let past_mul = m_opt.map_or(1.0, |m| m.past_alpha);
                let ef = if !self.wide_video {
                    global_alpha * solo_a
                } else {
                    global_alpha * past_mul
                };
                if ef <= 0.01 {
                    continue;
                }

                let is_active = is_line_active_in_layout(
                    &self.rows,
                    idx,
                    self.pos_ms,
                    active_idx,
                    layout.wait_gap.is_some(),
                );
                let mut raw_emphasis =
                    m_opt.map_or(if is_active { 1.0 } else { 0.0 }, |m| m.emphasis);
                if is_settled {
                    if raw_emphasis >= 0.995 {
                        raw_emphasis = 1.0;
                    } else if raw_emphasis <= 0.005 {
                        raw_emphasis = 0.0;
                    }
                }
                let emphasis = if is_active {
                    raw_emphasis.max(1.0)
                } else {
                    raw_emphasis
                };
                let fallback_below = if layout.wait_gap.as_ref().is_some_and(|w| w.before_idx == 0)
                {
                    idx as f32 + 1.0
                } else {
                    (idx as isize - active_idx as isize).max(0) as f32
                };
                let fallback_depth_alpha = (1.0 - fallback_below * 0.13).clamp(0.12, 1.0);
                let fallback_blur = ((fallback_below - 1.0).max(0.0) * 1.35).min(9.0);
                let dist_alpha = if !self.wide_video || is_active {
                    1.0
                } else {
                    m_opt.map_or(fallback_depth_alpha, |m| m.depth_alpha)
                };
                let blur_r = if !self.wide_video || is_active {
                    0.0
                } else {
                    m_opt
                        .map_or(fallback_blur, |m| m.depth_blur)
                        .clamp(0.0, 9.0)
                };
                let mut active_growth =
                    m_opt.map_or(if is_active { 1.0 } else { 0.0 }, |m| m.active_growth);
                if is_settled {
                    if active_growth >= 0.995 {
                        active_growth = 1.0;
                    } else if active_growth <= 0.005 {
                        active_growth = 0.0;
                    }
                }
                let line_scale = 1.0 + 0.08 * active_growth;
                let bg_scale = if self.rows[line.row_index].is_background {
                    0.82
                } else {
                    1.0
                };
                let pivot_y = screen_top + line.main_height * 0.5;
                let preview_horiz_pad = PORTRAIT_HORIZ_PAD;
                let raw_anchor_x = match line.align {
                    LineAlign::Left => preview_horiz_pad,
                    LineAlign::Center => preview_horiz_pad + line.pane_width * 0.5,
                    LineAlign::Right => preview_horiz_pad + line.pane_width,
                };

                if !line.words.is_empty() {
                    let mut wi = 0_usize;
                    while wi < line.words.len() {
                        let gid = line.words[wi].group_id;
                        let wy_raw = line.words[wi].y;
                        let mut wend = wi + 1;
                        while wend < line.words.len()
                            && line.words[wend].group_id == gid
                            && (line.words[wend].y - wy_raw).abs() < 1.0
                        {
                            wend += 1;
                        }
                        let base_wy = screen_top + (wy_raw - line.y_top);
                        let raw_wy = pivot_y + (base_wy - pivot_y) * line_scale;
                        let wy = if is_settled { raw_wy.round() } else { raw_wy };
                        let w_font_size = line.font_size * line_scale;
                        let scaled_group: Vec<WordPlacement> = line.words[wi..wend]
                            .iter()
                            .map(|word| WordPlacement {
                                text: word.text.clone(),
                                start_ms: word.start_ms,
                                end_ms: word.end_ms,
                                x: (word.x - raw_anchor_x) * line_scale + raw_anchor_x,
                                y: word.y,
                                is_rtl: word.is_rtl,
                                group_id: word.group_id,
                                char_widths: word
                                    .char_widths
                                    .iter()
                                    .map(|w| w * line_scale)
                                    .collect(),
                            })
                            .collect();
                        let row_top = wy;
                        let row_bot = wy + w_font_size * 1.15;
                        let row_edge = preview_row_edge(
                            is_active,
                            row_top,
                            row_bot,
                            bounds.height,
                            self.wide_video,
                        );
                        let row_alpha = ef * bg_scale * row_edge;
                        if row_alpha <= 0.005 {
                            wi = wend;
                            continue;
                        }
                        if emphasis > 0.005 {
                            draw_floating_word_group(
                                frame,
                                &scaled_group,
                                wy,
                                self.pos_ms,
                                emphasis,
                                dist_alpha,
                                false,
                                w_font_size,
                                row_alpha,
                                self.font,
                            );
                        } else {
                            for sw in &scaled_group {
                                draw_vector_word_inactive(
                                    frame,
                                    sw,
                                    wy,
                                    w_font_size,
                                    (0.40 * dist_alpha * row_alpha).clamp(0.0, 1.0),
                                    blur_r,
                                    self.font,
                                );
                            }
                        }
                        wi = wend;
                    }
                } else {
                    let inactive_a = 0.40 * dist_alpha;
                    let base_line_alpha =
                        (inactive_a + (1.0 - inactive_a) * emphasis) * ef * bg_scale;
                    let unscaled_lh = line.font_size * 1.42;
                    for (li, text_row) in line.wrapped_plain_lines.iter().enumerate() {
                        let base_w = estimate_text_width(text_row, line.font_size);
                        let x_unscaled =
                            preview_horiz_pad + align_offset_x(line.align, line.pane_width, base_w);
                        let x = raw_anchor_x + (x_unscaled - raw_anchor_x) * line_scale;
                        let raw_sy = pivot_y
                            + (screen_top + (li as f32) * unscaled_lh - pivot_y) * line_scale;
                        let sy = if is_settled { raw_sy.round() } else { raw_sy };
                        let row_top = sy;
                        let row_bot = sy + line.font_size * line_scale * 1.15;
                        let row_edge = preview_row_edge(
                            is_active,
                            row_top,
                            row_bot,
                            bounds.height,
                            self.wide_video,
                        );
                        let line_alpha = (base_line_alpha * row_edge).clamp(0.0, 1.0);
                        if line_alpha <= 0.005 {
                            continue;
                        }
                        draw_depth_text(
                            frame,
                            text_row,
                            Point::new(x, sy),
                            Color::from_rgba(1.0, 1.0, 1.0, line_alpha),
                            line.font_size * line_scale,
                            self.font,
                            blur_r,
                        );
                    }
                }
            }
        });

        vec![geom]
    }
}

fn preview_edge_fade(y_center: f32, bounds_h: f32, wide_video: bool) -> f32 {
    let h = bounds_h.max(64.0);
    let smooth = |edge0: f32, edge1: f32, x: f32| -> f32 {
        let span = (edge1 - edge0).max(1.0);
        let t = ((x - edge0) / span).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let top_fade_h = if wide_video {
        (h * 0.12).clamp(14.0, 22.0)
    } else {
        (h * 0.18).clamp(14.0, 21.0)
    };
    let bot_fade_h = if wide_video {
        (h * 0.24).clamp(24.0, 52.0)
    } else {
        (h * 0.28).clamp(22.0, 34.0)
    };
    let top_f = smooth(-6.0, top_fade_h, y_center);
    let bot_f = 1.0 - smooth(h - bot_fade_h, h + 4.0, y_center);
    (top_f * bot_f).clamp(0.0, 1.0)
}

/// Computes edge fade alpha for a single preview row, preserving full opacity
/// for active lines resting comfortably inside the preview viewport.
pub(crate) fn preview_row_edge(
    is_active: bool,
    row_top: f32,
    row_bot: f32,
    bounds_h: f32,
    wide_video: bool,
) -> f32 {
    if is_active {
        if row_top >= 2.0 && row_bot <= bounds_h - 2.0 {
            return 1.0;
        }
        let smooth = |edge0: f32, edge1: f32, x: f32| -> f32 {
            let span = (edge1 - edge0).max(0.5);
            let t = ((x - edge0) / span).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let top_f = smooth(-4.0, 2.0, row_top);
        let bot_f = 1.0 - smooth(bounds_h - 2.0, bounds_h + 6.0, row_bot);
        return (top_f * bot_f).clamp(0.0, 1.0);
    }
    preview_edge_fade_span(row_top, row_bot, bounds_h, wide_video)
}

pub(crate) fn preview_edge_fade_span(
    row_top: f32,
    row_bot: f32,
    bounds_h: f32,
    wide_video: bool,
) -> f32 {
    let h = bounds_h.max(64.0);
    let smooth = |edge0: f32, edge1: f32, x: f32| -> f32 {
        let span = (edge1 - edge0).max(1.0);
        let t = ((x - edge0) / span).clamp(0.0, 1.0);
        let s = t * t * (3.0 - 2.0 * t);
        s.powf(1.35)
    };
    let top_clear = 4.0;
    let bot_clear = h - 6.0;
    if row_top <= top_clear || row_bot >= bot_clear {
        return 0.0;
    }
    let top_fade_end = 10.0;
    let bot_fade_start = h - if wide_video {
        (h * 0.28).clamp(24.0, 50.0)
    } else {
        (h * 0.26).clamp(22.0, 36.0)
    };
    let top_f = smooth(top_clear, top_fade_end, row_top);
    let bot_f = 1.0 - smooth(bot_fade_start, bot_clear, row_bot);
    (top_f * bot_f).clamp(0.0, 1.0)
}

pub fn view_portrait_lyrics_preview_canvas<'a>(
    app: &'a RecordLabsApp,
    wide_video: bool,
    alpha_mul: f32,
) -> Element<'a, Message> {
    let font = lyrics_font_for(app);
    let rows = build_lyrics_rows(app);
    Canvas::new(PortraitLyricsPreviewProgram {
        rows,
        pos_ms: app.smooth_lyrics_position_ms(),
        clock_secs: app.ambient_time_secs,
        wide_video,
        font,
        wait_style: app.lyrics_wait_style.clone(),
        motion: app.lyrics_motion.clone(),
        alpha_mul: alpha_mul.clamp(0.0, 1.0),
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

pub fn view_lyrics_canvas_with_alpha<'a>(
    app: &'a RecordLabsApp,
    alpha_mul: f32,
) -> Element<'a, Message> {
    view_lyrics_canvas_with_alpha_offset(app, alpha_mul, 0.0)
}

pub fn view_lyrics_canvas_with_alpha_offset<'a>(
    app: &'a RecordLabsApp,
    alpha_mul: f32,
    appear_offset_y: f32,
) -> Element<'a, Message> {
    let font_size = app.effective_lyrics_font_size();
    let font = lyrics_font_for(app);
    let rows = build_lyrics_rows(app);
    let track_id = app
        .current_track
        .as_ref()
        .map(|t| t.id.clone())
        .unwrap_or_default();

    Canvas::new(LyricsCanvasProgram {
        track_id,
        rows,
        pos_ms: app.smooth_lyrics_position_ms(),
        clock_secs: app.ambient_time_secs,
        is_playing: app.playback.is_playing && !app.playback_loading,
        is_portrait: app.is_compact_layout(),
        controls_hidden_portrait: app.is_compact_layout() && !app.lyrics_controls_visible,
        font_size,
        font,
        wait_style: app.lyrics_wait_style.clone(),
        accent: app.effective_accent(),
        manual_offset: app.lyrics_manual_offset,
        provider_label: lyrics_provider_label(app),
        songwriters: app.lyrics_songwriters.clone(),
        motion: app.lyrics_motion.clone(),
        trans_expand: app.lyrics_translate_anim.expand,
        trans_alpha: app.lyrics_translate_anim.alpha,
        alpha_mul: alpha_mul.clamp(0.0, 1.0),
        appear_offset_y,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

pub fn fast_out_slow_in(t: f32) -> f32 {
    cubic_bezier_easing(0.4, 0.0, 0.2, 1.0, t)
}

fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let mut t = x;
    for _ in 0..6 {
        let u = 1.0 - t;
        let bx = 3.0 * u * u * t * x1 + 3.0 * u * t * t * x2 + t * t * t;
        let dx = 3.0 * u * u * x1 + 6.0 * u * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2);
        if dx.abs() < 1e-5 {
            break;
        }
        t = (t - (bx - x) / dx).clamp(0.0, 1.0);
    }
    let u = 1.0 - t;
    (3.0 * u * u * t * y1 + 3.0 * u * t * t * y2 + t * t * t).clamp(0.0, 1.0)
}

pub fn letter_magnify_envelope(since_lit_ms: f32, linger_ms: f32) -> f32 {
    if since_lit_ms <= 0.0 {
        return 0.0;
    }
    let grow_ms = (linger_ms * 1.4).clamp(200.0, 750.0);
    let hold_ms = linger_ms.clamp(0.0, 450.0);
    let shrink_ms = (linger_ms * 2.0).clamp(300.0, 850.0);
    if since_lit_ms < grow_ms {
        cubic_bezier(0.25, 0.1, 0.25, 1.0, since_lit_ms / grow_ms)
    } else if since_lit_ms < grow_ms + hold_ms {
        1.0
    } else if since_lit_ms < grow_ms + hold_ms + shrink_ms {
        1.0 - cubic_bezier(
            0.42,
            0.0,
            0.58,
            1.0,
            (since_lit_ms - grow_ms - hold_ms) / shrink_ms,
        )
    } else {
        0.0
    }
}

pub(crate) fn slow_highlight_factor(
    group_ms_per_em: f32,
    char_ms_per_em: f32,
    group_dur_ms: f32,
) -> f32 {
    let group_slow = smoothstep01((group_ms_per_em - 320.0) / 260.0);
    let char_slow = smoothstep01((char_ms_per_em - 320.0) / 260.0);
    let min_dur_gate = smoothstep01((group_dur_ms - 360.0) / 260.0);
    (group_slow.max(char_slow * 0.65) * min_dur_gate).clamp(0.0, 1.0)
}

pub(crate) fn slow_wave_char_magnify(
    since_lit_ms: f32,
    eff_linger_ms: f32,
    group_dur_ms: f32,
    rem_word_ms: f32,
) -> f32 {
    if since_lit_ms <= 0.0 {
        return 0.0;
    }
    let linger = eff_linger_ms.max(40.0);
    let group_dur = group_dur_ms.max(linger);
    let rem = rem_word_ms.max(linger);
    let extra_word = (group_dur - 450.0).max(0.0);

    let grow_ms = (linger * 1.30 + extra_word * 0.16).clamp(220.0, 820.0);
    let mut hold_ms = (linger * 0.45 + (rem - linger).max(0.0) * 0.28).clamp(60.0, 520.0);
    let mut shrink_ms = (linger * 1.45 + extra_word * 0.14).clamp(280.0, 680.0);

    // Keep total decay cleanly within the existing 750ms post-word animation window.
    let max_tail_after_end = (group_dur * 0.34).clamp(280.0, 720.0);
    let max_total = (rem + max_tail_after_end).max(grow_ms + 180.0);
    let total = grow_ms + hold_ms + shrink_ms;
    if total > max_total {
        let excess = total - max_total;
        let trim_hold = excess.min((hold_ms - 40.0).max(0.0));
        hold_ms -= trim_hold;
        let rem_excess = excess - trim_hold;
        if rem_excess > 0.0 {
            shrink_ms = (shrink_ms - rem_excess).max(180.0);
        }
    }

    if since_lit_ms < grow_ms {
        cubic_bezier(0.22, 0.61, 0.36, 1.0, since_lit_ms / grow_ms)
    } else if since_lit_ms < grow_ms + hold_ms {
        1.0
    } else if since_lit_ms < grow_ms + hold_ms + shrink_ms {
        1.0 - cubic_bezier(
            0.37,
            0.0,
            0.63,
            1.0,
            (since_lit_ms - grow_ms - hold_ms) / shrink_ms,
        )
    } else {
        0.0
    }
}

pub(crate) fn smooth_magnify_wave_em(raw: &[f32], centers_em: &[f32]) -> Vec<f32> {
    let n = raw.len();
    if n < 2 || raw.iter().all(|&v| v <= 0.0001) {
        return raw.to_vec();
    }
    const SIGMA_EM: f32 = 0.78;
    let inv_2s2 = 1.0 / (2.0 * SIGMA_EM * SIGMA_EM);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let ci = centers_em[i];
        let mut w_sum = 0.0_f32;
        let mut acc = 0.0_f32;
        for j in 0..n {
            let dx = (centers_em[j] - ci).abs();
            if dx <= 2.5 {
                let w = (-dx * dx * inv_2s2).exp();
                w_sum += w;
                acc += w * raw[j];
            }
        }
        let gauss = if w_sum > 0.0 { acc / w_sum } else { raw[i] };
        out.push((0.18 * raw[i] + 0.82 * gauss).clamp(0.0, 1.0));
    }
    out
}

fn is_hangul_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7AF}'
    )
}

fn is_kana_char(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}')
}

fn is_han_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}'
    )
}

struct LoadedFontFace {
    font: skrifa::FontRef<'static>,
    location: skrifa::instance::Location,
    upem: f32,
    ascender: i16,
    descender: i16,
    family_lower: String,
    is_mono: bool,
}

impl LoadedFontFace {
    fn from_font_ref(font: skrifa::FontRef<'static>) -> Self {
        use skrifa::MetadataProvider as _;
        use skrifa::raw::TableProvider as _;

        let upem = font
            .head()
            .ok()
            .map_or(1000.0, |h| f32::from(h.units_per_em().max(1)));
        let (ascender, descender) = font.hhea().ok().map_or((900, -250), |hhea| {
            (hhea.ascender().to_i16(), hhea.descender().to_i16())
        });
        let axes = font.axes();
        let location = if axes.is_empty() {
            skrifa::instance::Location::default()
        } else {
            axes.location([("wght", 700.0)])
        };
        let family_lower = font
            .localized_strings(skrifa::string::StringId::FAMILY_NAME)
            .english_or_first()
            .map(|s| s.to_string().to_lowercase())
            .unwrap_or_default();
        let is_mono = family_lower.contains("mono");

        Self {
            font,
            location,
            upem,
            ascender,
            descender,
            family_lower,
            is_mono,
        }
    }

    fn glyph_index(&self, ch: char) -> Option<skrifa::GlyphId> {
        use skrifa::MetadataProvider as _;

        let gid = self.font.charmap().map(ch)?;
        if gid == skrifa::GlyphId::NOTDEF {
            return None;
        }
        if !ch.is_whitespace() && self.font.outline_glyphs().get(gid).is_none() {
            return None;
        }
        Some(gid)
    }

    fn hor_advance(&self, gid: skrifa::GlyphId) -> Option<f32> {
        use skrifa::MetadataProvider as _;

        self.font
            .glyph_metrics(skrifa::instance::Size::unscaled(), &self.location)
            .advance_width(gid)
    }

    fn outline_em(&self, gid: skrifa::GlyphId) -> Option<Vec<OutlineCmd>> {
        use skrifa::MetadataProvider as _;

        let glyph = self.font.outline_glyphs().get(gid)?;
        let mut collector = EmOutlineCollector {
            inv_upem: 1.0 / self.upem,
            cmds: Vec::with_capacity(32),
            in_contour: false,
        };
        let settings = skrifa::outline::DrawSettings::unhinted(
            skrifa::instance::Size::unscaled(),
            &self.location,
        );
        glyph.draw(settings, &mut collector).ok()?;
        if collector.in_contour {
            collector.cmds.push(OutlineCmd::Close);
        }
        if collector.cmds.is_empty() {
            return None;
        }
        Some(collector.cmds)
    }
}

fn inter_bold_face() -> Option<&'static LoadedFontFace> {
    static FACE: OnceLock<Option<LoadedFontFace>> = OnceLock::new();
    FACE.get_or_init(|| {
        skrifa::FontRef::from_index(INTER_BOLD_BYTES, 0)
            .ok()
            .map(LoadedFontFace::from_font_ref)
    })
    .as_ref()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StoryCardFont {
    Serif,
    SerifItalic,
    Body,
    BodyBold,
    Mono,
}

fn story_card_face(font: StoryCardFont) -> Option<&'static LoadedFontFace> {
    match font {
        StoryCardFont::Serif => {
            static FACE: OnceLock<Option<LoadedFontFace>> = OnceLock::new();
            FACE.get_or_init(|| {
                skrifa::FontRef::from_index(crate::icons::CORMORANT_SEMIBOLD_BYTES, 0)
                    .ok()
                    .map(LoadedFontFace::from_font_ref)
            })
            .as_ref()
        }
        StoryCardFont::SerifItalic => {
            static FACE: OnceLock<Option<LoadedFontFace>> = OnceLock::new();
            FACE.get_or_init(|| {
                skrifa::FontRef::from_index(crate::icons::CORMORANT_SEMIBOLD_ITALIC_BYTES, 0)
                    .ok()
                    .map(LoadedFontFace::from_font_ref)
            })
            .as_ref()
        }
        StoryCardFont::Body => {
            static FACE: OnceLock<Option<LoadedFontFace>> = OnceLock::new();
            FACE.get_or_init(|| {
                skrifa::FontRef::from_index(crate::icons::PT_SANS_REGULAR_BYTES, 0)
                    .ok()
                    .map(LoadedFontFace::from_font_ref)
            })
            .as_ref()
        }
        StoryCardFont::BodyBold => {
            static FACE: OnceLock<Option<LoadedFontFace>> = OnceLock::new();
            FACE.get_or_init(|| {
                skrifa::FontRef::from_index(crate::icons::PT_SANS_BOLD_BYTES, 0)
                    .ok()
                    .map(LoadedFontFace::from_font_ref)
            })
            .as_ref()
        }
        StoryCardFont::Mono => {
            static FACE: OnceLock<Option<LoadedFontFace>> = OnceLock::new();
            FACE.get_or_init(|| {
                skrifa::FontRef::from_index(crate::icons::PT_MONO_REGULAR_BYTES, 0)
                    .ok()
                    .map(LoadedFontFace::from_font_ref)
            })
            .as_ref()
        }
    }
}

pub(crate) fn story_font_baseline_ratio(font: StoryCardFont) -> f32 {
    story_card_face(font)
        .map(|face| {
            let ascent = f32::from(face.ascender) / face.upem;
            let descent = f32::from(-face.descender) / face.upem;
            let total = (ascent + descent).max(0.01);
            (ascent / total).clamp(0.55, 0.90)
        })
        .unwrap_or_else(inter_baseline_ratio)
}

pub(crate) fn measure_story_font_char(font: StoryCardFont, ch: char, font_size: f32) -> f32 {
    if let Some(face) = story_card_face(font)
        && let Some(gid) = face.glyph_index(ch)
        && let Some(adv) = face.hor_advance(gid)
    {
        let tracking = if matches!(font, StoryCardFont::Mono) {
            0.02 * font_size
        } else if ch.is_whitespace() {
            0.005 * font_size
        } else {
            0.008 * font_size
        };
        return ((adv / face.upem) * font_size + tracking).max(1.0);
    }
    estimate_char_width(ch, font_size)
}

pub(crate) fn rasterize_story_font_glyph(
    font: StoryCardFont,
    ch: char,
    em_px: f32,
) -> Option<(u32, u32, f32, f32, Vec<u8>)> {
    let em = em_px.clamp(6.0, 128.0);
    let (face, gid) = if let Some(sf) = story_card_face(font)
        && let Some(g) = sf.glyph_index(ch)
    {
        (sf, g)
    } else {
        glyph_face_for(ch)?
    };
    let cmds = face.outline_em(gid)?;
    let adv_em = face
        .hor_advance(gid)
        .map_or(0.65, |a| (a / face.upem).max(0.20));
    let pad = 4usize;
    let w = ((adv_em * em).ceil() as usize + pad * 2).clamp(12, 200);
    let h = (em * 1.45).ceil() as usize + pad * 2;
    let ox = pad as f32;
    let oy = pad as f32 + em * story_font_baseline_ratio(font);
    let edges = flatten_em_outline(&cmds, em, ox, oy);
    let alpha_f = rasterize_edges_aa(&edges, w, h);
    let alpha_u8: Vec<u8> = alpha_f
        .into_iter()
        .map(|a| (a.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    Some((w as u32, h as u32, ox, oy, alpha_u8))
}

#[cfg(windows)]
fn fallback_font_candidates(ch: char) -> &'static [&'static str] {
    match ch {
        '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7AF}' => &[
            r"C:\Windows\Fonts\malgunbd.ttf",
            r"C:\Windows\Fonts\YuGothB.ttc",
            r"C:\Windows\Fonts\segoeuib.ttf",
        ],
        '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' => &[
            r"C:\Windows\Fonts\YuGothB.ttc",
            r"C:\Windows\Fonts\meiryob.ttc",
            r"C:\Windows\Fonts\msgothic.ttc",
        ],
        '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}' => &[
            r"C:\Windows\Fonts\YuGothB.ttc",
            r"C:\Windows\Fonts\msyhbd.ttc",
            r"C:\Windows\Fonts\msjhbd.ttc",
            r"C:\Windows\Fonts\mingliub.ttc",
        ],
        '\u{0900}'..='\u{0EFF}' => &[
            r"C:\Windows\Fonts\LeelaUIb.ttf",
            r"C:\Windows\Fonts\NirmalaB.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
        ],
        _ => &[
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\arialbd.ttf",
            r"C:\Windows\Fonts\YuGothB.ttc",
            r"C:\Windows\Fonts\malgunbd.ttf",
            r"C:\Windows\Fonts\msyhbd.ttc",
        ],
    }
}

#[cfg(target_os = "macos")]
fn fallback_font_candidates(_ch: char) -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/Supplemental/AppleSDGothicNeo.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ]
}

#[cfg(target_os = "android")]
fn fallback_font_candidates(ch: char) -> &'static [&'static str] {
    if is_hangul_char(ch) {
        &[
            "/system/fonts/NotoSansKR-Regular.otf",
            "/system/fonts/NotoSansCJK-Regular.ttc",
            "/product/fonts/NotoSansCJK-Regular.ttc",
            "/system/fonts/DroidSansFallback.ttf",
        ]
    } else if is_kana_char(ch) || is_han_char(ch) {
        &[
            "/system/fonts/NotoSansCJK-Regular.ttc",
            "/product/fonts/NotoSansCJK-Regular.ttc",
            "/system/fonts/NotoSansJP-Regular.otf",
            "/system/fonts/NotoSansSC-Regular.otf",
            "/system/fonts/DroidSansFallback.ttf",
        ]
    } else {
        &[
            "/system/fonts/Roboto-Bold.ttf",
            "/system/fonts/Roboto-Regular.ttf",
            "/system/fonts/NotoSans-Bold.ttf",
            "/system/fonts/NotoSans-Regular.ttf",
            "/system/fonts/NotoNaskhArabic-Regular.ttf",
            "/system/fonts/NotoSansThai-Regular.ttf",
            "/system/fonts/NotoSansDevanagari-Regular.ttf",
            "/system/fonts/NotoSansCJK-Regular.ttc",
            "/product/fonts/NotoSansCJK-Regular.ttc",
            "/system/fonts/DroidSansFallback.ttf",
        ]
    }
}

#[cfg(target_os = "ios")]
fn fallback_font_candidates(_ch: char) -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/Core/Helvetica.ttc",
        "/System/Library/Fonts/Core/PingFang.ttc",
        "/System/Library/Fonts/Core/AppleSDGothicNeo.ttc",
        "/System/Library/Fonts/Core/HiraginoSans-W6.ttc",
        "/System/Library/Fonts/Core/HiraginoSans-W3.ttc",
    ]
}

#[cfg(not(any(windows, target_os = "macos", target_os = "android", target_os = "ios")))]
fn fallback_font_candidates(ch: char) -> &'static [&'static str] {
    if is_hangul_char(ch) {
        &[
            "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-ttc-fonts/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/google-noto-sans-kr-fonts/NotoSansKR-Bold.otf",
            "/usr/share/fonts/google-noto-sans-kr-fonts/NotoSansKR-VF.ttf",
            "/usr/share/fonts/naver-nanum-gothic-fonts/NanumGothicBold.ttf",
            "/usr/share/fonts/truetype/nanum/NanumGothicBold.ttf",
            "/usr/share/fonts/baekmuk-ttf-gulim-fonts/gulim.ttf",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ]
    } else if is_kana_char(ch) || is_han_char(ch) {
        &[
            "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-ttc-fonts/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/liberation-sans/LiberationSans-Bold.ttf",
            "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Bold.ttf",
            "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-VF.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ]
    }
}

#[cfg(target_os = "linux")]
fn query_fontconfig_file(pattern: &str) -> Option<String> {
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{file}\n", pattern])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() || !std::path::Path::new(&path).is_file() {
        return None;
    }
    Some(path)
}

#[cfg(target_os = "linux")]
fn fontconfig_fallback_path(ch: char) -> Option<&'static str> {
    static HANGUL: OnceLock<Option<String>> = OnceLock::new();
    static KANA: OnceLock<Option<String>> = OnceLock::new();
    static HAN: OnceLock<Option<String>> = OnceLock::new();
    static OTHER: OnceLock<Option<String>> = OnceLock::new();

    if is_hangul_char(ch) {
        HANGUL
            .get_or_init(|| query_fontconfig_file(":lang=ko:charset=d55c:weight=bold"))
            .as_deref()
    } else if is_kana_char(ch) {
        KANA.get_or_init(|| query_fontconfig_file(":lang=ja:charset=3042:weight=bold"))
            .as_deref()
    } else if is_han_char(ch) {
        HAN.get_or_init(|| query_fontconfig_file(":lang=zh-cn:charset=4e00:weight=bold"))
            .as_deref()
    } else {
        OTHER
            .get_or_init(|| query_fontconfig_file("sans-serif:weight=bold"))
            .as_deref()
    }
}

fn prefer_collection_face_score(ch: char, family_lower: &str, is_mono: bool) -> u8 {
    let mut score = if is_mono { 0 } else { 10 };
    if is_hangul_char(ch) {
        if family_lower.contains("kr")
            || family_lower.contains("korean")
            || family_lower.contains("hangul")
            || family_lower.contains("malgun")
            || family_lower.contains("nanum")
        {
            score += 4;
        }
    } else if is_kana_char(ch) {
        if family_lower.contains("jp")
            || family_lower.contains("japanese")
            || family_lower.contains("gothic")
            || family_lower.contains("meiryo")
            || family_lower.contains("hiragino")
        {
            score += 4;
        }
    } else if is_han_char(ch)
        && (family_lower.contains("sc")
            || family_lower.contains("tc")
            || family_lower.contains("hk")
            || family_lower.contains("jp")
            || family_lower.contains("yahei")
            || family_lower.contains("pingfang"))
    {
        score += 4;
    }
    score
}

fn load_fallback_font_faces(path: &str) -> &'static [LoadedFontFace] {
    static LOADED: OnceLock<Mutex<HashMap<String, &'static [LoadedFontFace]>>> = OnceLock::new();
    let cache = LOADED.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(&faces) = guard.get(path)
    {
        return faces;
    }

    let built: &'static [LoadedFontFace] = match std::fs::read(path) {
        Ok(bytes) => {
            let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
            let mut faces = Vec::new();
            if let Ok(file) = skrifa::raw::FileRef::new(leaked) {
                for font in file.fonts().take(16).flatten() {
                    faces.push(LoadedFontFace::from_font_ref(font));
                }
            }
            Box::leak(faces.into_boxed_slice())
        }
        Err(_) => &[],
    };

    if let Ok(mut guard) = cache.lock() {
        return guard.entry(path.to_string()).or_insert(built);
    }
    built
}

fn best_face_in_file(
    ch: char,
    faces: &'static [LoadedFontFace],
) -> Option<(&'static LoadedFontFace, skrifa::GlyphId)> {
    let mut best: Option<(u8, &'static LoadedFontFace, skrifa::GlyphId)> = None;
    for face in faces {
        if let Some(gid) = face.glyph_index(ch) {
            let score = prefer_collection_face_score(ch, &face.family_lower, face.is_mono);
            if best.is_none_or(|(best_score, _, _)| score > best_score) {
                best = Some((score, face, gid));
            }
        }
    }
    best.map(|(_, face, gid)| (face, gid))
}

fn glyph_face_for(ch: char) -> Option<(&'static LoadedFontFace, skrifa::GlyphId)> {
    if let Some(face) = inter_bold_face()
        && let Some(gid) = face.glyph_index(ch)
    {
        return Some((face, gid));
    }
    let candidates = fallback_font_candidates(ch);
    for &path in candidates {
        if let Some(found) = best_face_in_file(ch, load_fallback_font_faces(path)) {
            return Some(found);
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(fc_path) = fontconfig_fallback_path(ch)
        && !candidates.contains(&fc_path)
        && let Some(found) = best_face_in_file(ch, load_fallback_font_faces(fc_path))
    {
        return Some(found);
    }
    None
}

fn is_drawn_per_letter(word: &str) -> bool {
    !word.chars().any(|ch| {
        is_rtl_char(ch)
            || matches!(
                ch,
                '\u{0900}'..='\u{0DFF}' // Indic (Devanagari..Sinhala)
                    | '\u{0E00}'..='\u{0EFF}' // Thai & Lao
                    | '\u{1000}'..='\u{109F}' // Myanmar
                    | '\u{1780}'..='\u{17FF}' // Khmer
                    | '\u{0300}'..='\u{036F}' // Combining marks
                    | '\u{1AB0}'..='\u{1AFF}'
                    | '\u{1DC0}'..='\u{1DFF}'
                    | '\u{20D0}'..='\u{20FF}'
                    | '\u{FE00}'..='\u{FE0F}' // Variation selectors
                    | '\u{FE20}'..='\u{FE2F}'
                    | '\u{200D}' // ZWJ
            )
            || ch >= '\u{1F000}' // Supplementary emoji
    })
}

pub(crate) fn inter_baseline_ratio() -> f32 {
    static RATIO: OnceLock<f32> = OnceLock::new();
    *RATIO.get_or_init(|| {
        inter_bold_face()
            .map(|face| {
                let ascent = f32::from(face.ascender) / face.upem;
                let descent = f32::from(-face.descender) / face.upem;
                let glyph_h = ascent + descent;
                let centering = (1.3 - glyph_h) * 0.5;
                centering + ascent
            })
            .unwrap_or(0.95)
    })
}

#[derive(Debug, Clone, Copy)]
enum OutlineCmd {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CurveTo(f32, f32, f32, f32, f32, f32),
    Close,
}

struct EmOutlineCollector {
    inv_upem: f32,
    cmds: Vec<OutlineCmd>,
    in_contour: bool,
}

impl skrifa::outline::OutlinePen for EmOutlineCollector {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.in_contour {
            self.cmds.push(OutlineCmd::Close);
        }
        self.in_contour = true;
        self.cmds
            .push(OutlineCmd::MoveTo(x * self.inv_upem, -y * self.inv_upem));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.cmds
            .push(OutlineCmd::LineTo(x * self.inv_upem, -y * self.inv_upem));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.cmds.push(OutlineCmd::QuadTo(
            cx0 * self.inv_upem,
            -cy0 * self.inv_upem,
            x * self.inv_upem,
            -y * self.inv_upem,
        ));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.cmds.push(OutlineCmd::CurveTo(
            cx0 * self.inv_upem,
            -cy0 * self.inv_upem,
            cx1 * self.inv_upem,
            -cy1 * self.inv_upem,
            x * self.inv_upem,
            -y * self.inv_upem,
        ));
    }

    fn close(&mut self) {
        self.in_contour = false;
        self.cmds.push(OutlineCmd::Close);
    }
}

fn build_inter_glyph_path(ch: char) -> Option<Path> {
    let (face, gid) = glyph_face_for(ch)?;
    let cmds = face.outline_em(gid)?;
    Some(Path::new(|b| {
        for &cmd in &cmds {
            match cmd {
                OutlineCmd::MoveTo(x, y) => b.move_to(Point::new(x, y)),
                OutlineCmd::LineTo(x, y) => b.line_to(Point::new(x, y)),
                OutlineCmd::QuadTo(x1, y1, x, y) => {
                    b.quadratic_curve_to(Point::new(x1, y1), Point::new(x, y));
                }
                OutlineCmd::CurveTo(x1, y1, x2, y2, x, y) => {
                    b.bezier_curve_to(Point::new(x1, y1), Point::new(x2, y2), Point::new(x, y));
                }
                OutlineCmd::Close => b.close(),
            }
        }
    }))
}

static OUTLINE_CACHE: OnceLock<Mutex<BoundedGlyphSpriteCache<Path>>> = OnceLock::new();

fn inter_glyph_outline(ch: char) -> Option<Path> {
    const MAX_OUTLINE_CACHE: usize = 256;
    GLYPH_CACHES_POPULATED.store(true, std::sync::atomic::Ordering::Release);
    let cache = OUTLINE_CACHE.get_or_init(|| Mutex::new(BoundedGlyphSpriteCache::new()));
    if let Ok(mut guard) = cache.lock() {
        return guard.get_or_insert_with_cap(ch, MAX_OUTLINE_CACHE, build_inter_glyph_path);
    }
    build_inter_glyph_path(ch)
}

#[derive(Clone)]
pub(crate) struct CroppedAlphaSprite {
    pub(crate) image: ImageHandle,
    pub(crate) alpha_u8: Arc<Vec<u8>>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) origin_x_em: f32,
    pub(crate) baseline_offset_em: f32,
}

#[derive(Clone)]
pub(crate) struct GlyphBlurSprite {
    pub(crate) tier1: CroppedAlphaSprite,
    pub(crate) tier2: CroppedAlphaSprite,
    pub(crate) tier3: CroppedAlphaSprite,
}

#[derive(Clone)]
pub(crate) struct GlyphGlowSprites {
    pub(crate) glow: CroppedAlphaSprite,
    pub(crate) wide_glow: CroppedAlphaSprite,
}

#[derive(Clone)]
pub(crate) struct GlyphSharpSprite {
    pub(crate) image: ImageHandle,
    pub(crate) alpha_u8: Arc<Vec<u8>>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) origin_x_em: f32,
    pub(crate) baseline_offset_em: f32,
}

const GLOW_EM_PX: f32 = 44.0;
const BLUR_PAD_PX: usize = 18;
const GLOW_SPRITE_EM_PX: f32 = 20.0;
const GLOW_SPRITE_PAD_PX: usize = 16;
const SHARP_SPRITE_EM_PX: f32 = 72.0;
const SHARP_SPRITE_PAD_PX: usize = 2;
const MAX_GLYPH_SPRITE_CACHE: usize = if cfg!(target_os = "android") { 96 } else { 128 };
const MAX_SHARP_SPRITE_CACHE: usize = 160;

struct BoundedGlyphSpriteCache<T> {
    map: HashMap<char, Option<T>>,
    order: VecDeque<char>,
}

impl<T: Clone> BoundedGlyphSpriteCache<T> {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    fn get_or_insert_with(&mut self, ch: char, build: impl FnOnce(char) -> Option<T>) -> Option<T> {
        self.get_or_insert_with_cap(ch, MAX_GLYPH_SPRITE_CACHE, build)
    }

    fn get_or_insert_with_cap(
        &mut self,
        ch: char,
        cap: usize,
        build: impl FnOnce(char) -> Option<T>,
    ) -> Option<T> {
        if let Some(existing) = self.map.get(&ch) {
            if let Some(pos) = self.order.iter().position(|&k| k == ch) {
                self.order.remove(pos);
                self.order.push_back(ch);
            }
            return existing.clone();
        }
        let built = build(ch);
        let max_entries = cap.max(1);
        if self.map.len() >= max_entries {
            while self.order.len() >= max_entries {
                if let Some(evict) = self.order.pop_front() {
                    self.map.remove(&evict);
                }
            }
        }
        self.order.push_back(ch);
        self.map.insert(ch, built.clone());
        built
    }
}

fn flatten_em_outline(cmds: &[OutlineCmd], em: f32, ox: f32, oy: f32) -> Vec<(f32, f32, f32, f32)> {
    let mut edges = Vec::with_capacity(96);
    let mut cur = (0.0_f32, 0.0_f32);
    let mut start = (0.0_f32, 0.0_f32);
    let to_px = |x: f32, y: f32| -> (f32, f32) { (ox + x * em, oy + y * em) };

    for &cmd in cmds {
        match cmd {
            OutlineCmd::MoveTo(x, y) => {
                cur = to_px(x, y);
                start = cur;
            }
            OutlineCmd::LineTo(x, y) => {
                let nxt = to_px(x, y);
                if (nxt.1 - cur.1).abs() > 1e-4 {
                    edges.push((cur.0, cur.1, nxt.0, nxt.1));
                }
                cur = nxt;
            }
            OutlineCmd::QuadTo(x1, y1, x, y) => {
                let c1 = to_px(x1, y1);
                let p2 = to_px(x, y);
                let p0 = cur;
                const SEGS: usize = 6;
                let mut prev = p0;
                for i in 1..=SEGS {
                    let t = i as f32 / SEGS as f32;
                    let inv = 1.0 - t;
                    let qx = inv * inv * p0.0 + 2.0 * inv * t * c1.0 + t * t * p2.0;
                    let qy = inv * inv * p0.1 + 2.0 * inv * t * c1.1 + t * t * p2.1;
                    if (qy - prev.1).abs() > 1e-4 {
                        edges.push((prev.0, prev.1, qx, qy));
                    }
                    prev = (qx, qy);
                }
                cur = p2;
            }
            OutlineCmd::CurveTo(x1, y1, x2, y2, x, y) => {
                let c1 = to_px(x1, y1);
                let c2 = to_px(x2, y2);
                let p3 = to_px(x, y);
                let p0 = cur;
                const SEGS: usize = 8;
                let mut prev = p0;
                for i in 1..=SEGS {
                    let t = i as f32 / SEGS as f32;
                    let inv = 1.0 - t;
                    let bx = inv * inv * inv * p0.0
                        + 3.0 * inv * inv * t * c1.0
                        + 3.0 * inv * t * t * c2.0
                        + t * t * t * p3.0;
                    let by = inv * inv * inv * p0.1
                        + 3.0 * inv * inv * t * c1.1
                        + 3.0 * inv * t * t * c2.1
                        + t * t * t * p3.1;
                    if (by - prev.1).abs() > 1e-4 {
                        edges.push((prev.0, prev.1, bx, by));
                    }
                    prev = (bx, by);
                }
                cur = p3;
            }
            OutlineCmd::Close => {
                if (start.1 - cur.1).abs() > 1e-4 {
                    edges.push((cur.0, cur.1, start.0, start.1));
                }
                cur = start;
            }
        }
    }
    edges
}

fn rasterize_edges_aa(edges: &[(f32, f32, f32, f32)], w: usize, h: usize) -> Vec<f32> {
    let mut alpha = vec![0.0_f32; w * h];
    let mut xs: Vec<(f32, i32)> = Vec::with_capacity(24);
    for py in 0..h {
        let mut row_cov = vec![0u8; w];
        for sy in 0..4 {
            let y = py as f32 + (sy as f32 + 0.125) * 0.25;
            xs.clear();
            for &(x0, y0, x1, y1) in edges {
                if y0 <= y && y < y1 {
                    let t = (y - y0) / (y1 - y0);
                    xs.push((x0 + t * (x1 - x0), 1));
                } else if y1 <= y && y < y0 {
                    let t = (y - y1) / (y0 - y1);
                    xs.push((x1 + t * (x0 - x1), -1));
                }
            }
            if xs.len() < 2 {
                continue;
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (px, cov) in row_cov.iter_mut().enumerate() {
                for sx in 0..4 {
                    let x = px as f32 + (sx as f32 + 0.125) * 0.25;
                    let mut winding = 0i32;
                    for &(ix, dir) in &xs {
                        if ix <= x {
                            winding += dir;
                        } else {
                            break;
                        }
                    }
                    if winding != 0 {
                        *cov = cov.saturating_add(1);
                    }
                }
            }
        }
        for px in 0..w {
            alpha[py * w + px] = f32::from(row_cov[px]) / 16.0;
        }
    }
    alpha
}

fn gaussian_blur_alpha_passes(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    let mut cur = src.to_vec();
    let mut tmp = vec![0.0_f32; w * h];
    let r = radius.max(1) as isize;
    let inv = 1.0 / (2 * r + 1) as f32;
    for _ in 0..3 {
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0.0_f32;
                for d in -r..=r {
                    let xx = (x as isize + d).clamp(0, w as isize - 1) as usize;
                    sum += cur[y * w + xx];
                }
                tmp[y * w + x] = sum * inv;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0.0_f32;
                for d in -r..=r {
                    let yy = (y as isize + d).clamp(0, h as isize - 1) as usize;
                    sum += tmp[yy * w + x];
                }
                cur[y * w + x] = sum * inv;
            }
        }
    }
    cur
}

fn tight_crop_alpha_sprite(
    alpha: &[f32],
    w: usize,
    h: usize,
    ox: f32,
    oy: f32,
    em_px: f32,
) -> CroppedAlphaSprite {
    let mut min_x = w;
    let mut max_x = 0_usize;
    let mut min_y = h;
    let mut max_y = 0_usize;
    for py in 0..h {
        let row = py * w;
        for px in 0..w {
            let a = (alpha[row + px].clamp(0.0, 1.0) * 255.0).round() as u8;
            if a > 0 {
                min_x = min_x.min(px);
                max_x = max_x.max(px);
                min_y = min_y.min(py);
                max_y = max_y.max(py);
            }
        }
    }
    let (x0, y0, x1, y1) = if min_x <= max_x && min_y <= max_y {
        (
            min_x.saturating_sub(1),
            min_y.saturating_sub(1),
            (max_x + 2).min(w),
            (max_y + 2).min(h),
        )
    } else {
        (0, 0, w.min(1), h.min(1))
    };
    let cw = (x1 - x0).max(1);
    let ch = (y1 - y0).max(1);
    let mut alpha_u8 = Vec::with_capacity(cw * ch);
    let mut rgba = Vec::with_capacity(cw * ch * 4);
    for py in y0..(y0 + ch) {
        for px in x0..(x0 + cw) {
            let a = (alpha[py * w + px].clamp(0.0, 1.0) * 255.0).round() as u8;
            alpha_u8.push(a);
            rgba.extend_from_slice(&[255, 255, 255, a]);
        }
    }
    CroppedAlphaSprite {
        image: ImageHandle::from_rgba(cw as u32, ch as u32, rgba),
        alpha_u8: Arc::new(alpha_u8),
        width: cw as u32,
        height: ch as u32,
        origin_x_em: (ox - x0 as f32) / em_px,
        baseline_offset_em: (oy - y0 as f32) / em_px,
    }
}

fn build_glyph_blur_sprite(ch: char) -> Option<GlyphBlurSprite> {
    let (face, gid) = glyph_face_for(ch)?;
    let cmds = face.outline_em(gid)?;
    let adv_em = face
        .hor_advance(gid)
        .map_or(0.65, |a| (a / face.upem).max(0.25));
    let w = ((adv_em * GLOW_EM_PX).ceil() as usize + BLUR_PAD_PX * 2).clamp(64, 224);
    let h = (GLOW_EM_PX * 1.35).ceil() as usize + BLUR_PAD_PX * 2;
    let ox = BLUR_PAD_PX as f32;
    let oy = BLUR_PAD_PX as f32 + GLOW_EM_PX * inter_baseline_ratio();

    let edges = flatten_em_outline(&cmds, GLOW_EM_PX, ox, oy);
    let base_alpha = rasterize_edges_aa(&edges, w, h);
    let tier1_a = gaussian_blur_alpha_passes(&base_alpha, w, h, 1);
    let tier2_a = gaussian_blur_alpha_passes(&base_alpha, w, h, 3);
    let tier3_a = gaussian_blur_alpha_passes(&base_alpha, w, h, 6);

    Some(GlyphBlurSprite {
        tier1: tight_crop_alpha_sprite(&tier1_a, w, h, ox, oy, GLOW_EM_PX),
        tier2: tight_crop_alpha_sprite(&tier2_a, w, h, ox, oy, GLOW_EM_PX),
        tier3: tight_crop_alpha_sprite(&tier3_a, w, h, ox, oy, GLOW_EM_PX),
    })
}

#[derive(PartialEq, Eq, Clone)]
struct InactiveLayerKey {
    track_id: String,
    bounds_w_q: i32,
    bounds_h_q: i32,
    font_size_q: i32,
    active_index: usize,
    wait_active: bool,
    trans_alpha_q: i32,
    trans_expand_active: bool,
    rows_len: usize,
    rows_fingerprint: u64,
    motion_sig: u64,
}

#[derive(Clone)]
struct CachedInactiveLayer {
    key: InactiveLayerKey,
    image: Option<ImageHandle>,
    baked_rows: HashSet<usize>,
}

static INACTIVE_LYRICS_LAYER_CACHE: OnceLock<Mutex<Option<CachedInactiveLayer>>> = OnceLock::new();

const MAX_INACTIVE_LINE_SPRITE_CACHE: usize = 28;

#[derive(PartialEq, Eq, Hash, Clone)]
struct InactiveLineSpriteKey {
    track_id: String,
    row_index: usize,
    is_portrait: bool,
    pane_w_q: i32,
    horiz_pad_q: i32,
    font_size_q: i32,
    blur_step_q: i32,
    has_trans: bool,
    dist_alpha_q: i32,
    trans_alpha_q: i32,
    row_fingerprint: u64,
}

#[derive(Clone)]
struct CachedInactiveLineSprite {
    image: Option<ImageHandle>,
    alpha_u8: Option<Arc<Vec<u8>>>,
    buf_w: usize,
    buf_h: usize,
    x_origin: f32,
    pad_top: f32,
    logical_w: f32,
    logical_h: f32,
}

#[derive(PartialEq, Eq, Hash, Clone)]
struct InactiveEdgeSpriteKey {
    line_key: InactiveLineSpriteKey,
    y_origin_q: i32,
    bounds_h_q: i32,
    is_portrait: bool,
    global_alpha_q: i32,
}

const MAX_INACTIVE_EDGE_SPRITE_CACHE: usize = 12;

struct InactiveEdgeSpriteCache {
    map: HashMap<InactiveEdgeSpriteKey, Option<ImageHandle>>,
    order: VecDeque<InactiveEdgeSpriteKey>,
}

impl InactiveEdgeSpriteCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }

    fn get_or_insert_with(
        &mut self,
        key: InactiveEdgeSpriteKey,
        build: impl FnOnce() -> Option<ImageHandle>,
    ) -> Option<ImageHandle> {
        if let Some(existing) = self.map.get(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
                self.order.push_back(key);
            }
            return existing.clone();
        }
        let built = build();
        while self.order.len() >= MAX_INACTIVE_EDGE_SPRITE_CACHE {
            if let Some(evict) = self.order.pop_front() {
                self.map.remove(&evict);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, built.clone());
        built
    }
}

static INACTIVE_EDGE_SPRITE_CACHE: OnceLock<Mutex<InactiveEdgeSpriteCache>> = OnceLock::new();

struct InactiveLineSpriteCache {
    map: HashMap<InactiveLineSpriteKey, CachedInactiveLineSprite>,
    order: VecDeque<InactiveLineSpriteKey>,
}

impl InactiveLineSpriteCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }

    fn get_or_insert_with(
        &mut self,
        key: InactiveLineSpriteKey,
        build: impl FnOnce() -> CachedInactiveLineSprite,
    ) -> CachedInactiveLineSprite {
        if let Some(existing) = self.map.get(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
                self.order.push_back(key);
            }
            return existing.clone();
        }
        let built = build();
        while self.order.len() >= MAX_INACTIVE_LINE_SPRITE_CACHE {
            if let Some(evict) = self.order.pop_front() {
                self.map.remove(&evict);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, built.clone());
        built
    }
}

static INACTIVE_LINE_SPRITE_CACHE: OnceLock<Mutex<InactiveLineSpriteCache>> = OnceLock::new();

static GLYPH_BLUR_CACHE: OnceLock<Mutex<BoundedGlyphSpriteCache<GlyphBlurSprite>>> =
    OnceLock::new();
static GLYPH_GLOW_CACHE: OnceLock<Mutex<BoundedGlyphSpriteCache<GlyphGlowSprites>>> =
    OnceLock::new();
static GLYPH_SHARP_CACHE: OnceLock<Mutex<BoundedGlyphSpriteCache<GlyphSharpSprite>>> =
    OnceLock::new();
#[derive(PartialEq, Eq)]
struct LayoutGeomKey {
    rows_len: usize,
    fingerprint: u64,
    width_q: i32,
    font_size_q: i32,
    trans_expand_q: i32,
    is_portrait: bool,
    has_provider: bool,
}
static LAYOUT_GEOM_CACHE: OnceLock<Mutex<Option<(LayoutGeomKey, Arc<Vec<RenderedLineBox>>)>>> =
    OnceLock::new();
static GLYPH_CACHES_POPULATED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn clear_glyph_effect_caches() {
    if let Some(c) = INACTIVE_LYRICS_LAYER_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        *guard = None;
    }
    if let Some(c) = INACTIVE_LINE_SPRITE_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        guard.clear();
    }
    if let Some(c) = INACTIVE_EDGE_SPRITE_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        guard.clear();
    }
    if !GLYPH_CACHES_POPULATED.swap(false, std::sync::atomic::Ordering::AcqRel) {
        if let Some(c) = LAYOUT_GEOM_CACHE.get()
            && let Ok(mut guard) = c.lock()
        {
            *guard = None;
        }
        return;
    }
    if let Some(c) = GLYPH_BLUR_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        guard.clear();
    }
    if let Some(c) = GLYPH_GLOW_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        guard.clear();
    }
    if let Some(c) = GLYPH_SHARP_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        guard.clear();
    }
    if let Some(c) = OUTLINE_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        guard.clear();
    }
    if let Some(c) = LAYOUT_GEOM_CACHE.get()
        && let Ok(mut guard) = c.lock()
    {
        *guard = None;
    }
}

fn build_glyph_sharp_sprite(ch: char) -> Option<GlyphSharpSprite> {
    let (face, gid) = glyph_face_for(ch)?;
    let cmds = face.outline_em(gid)?;
    let adv_em = face
        .hor_advance(gid)
        .map_or(0.65, |a| (a / face.upem).max(0.25));
    let w =
        ((adv_em * SHARP_SPRITE_EM_PX).ceil() as usize + SHARP_SPRITE_PAD_PX * 2).clamp(16, 192);
    let h = (SHARP_SPRITE_EM_PX * 1.35).ceil() as usize + SHARP_SPRITE_PAD_PX * 2;
    let ox = SHARP_SPRITE_PAD_PX as f32;
    let oy = SHARP_SPRITE_PAD_PX as f32 + SHARP_SPRITE_EM_PX * inter_baseline_ratio();

    let edges = flatten_em_outline(&cmds, SHARP_SPRITE_EM_PX, ox, oy);
    let base_alpha = rasterize_edges_aa(&edges, w, h);
    let mut alpha_u8 = Vec::with_capacity(w * h);
    let mut rgba = vec![255u8; w * h * 4];
    for (i, a) in base_alpha.into_iter().enumerate() {
        let u = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        alpha_u8.push(u);
        rgba[i * 4 + 3] = u;
    }

    Some(GlyphSharpSprite {
        image: ImageHandle::from_rgba(w as u32, h as u32, rgba),
        alpha_u8: Arc::new(alpha_u8),
        width: w as u32,
        height: h as u32,
        origin_x_em: ox / SHARP_SPRITE_EM_PX,
        baseline_offset_em: oy / SHARP_SPRITE_EM_PX,
    })
}

fn inter_glyph_sharp_sprite(ch: char) -> Option<GlyphSharpSprite> {
    GLYPH_CACHES_POPULATED.store(true, std::sync::atomic::Ordering::Release);
    let cache = GLYPH_SHARP_CACHE.get_or_init(|| Mutex::new(BoundedGlyphSpriteCache::new()));
    if let Ok(mut guard) = cache.lock() {
        return guard.get_or_insert_with_cap(ch, MAX_SHARP_SPRITE_CACHE, build_glyph_sharp_sprite);
    }
    build_glyph_sharp_sprite(ch)
}

fn draw_sharp_glyph_sprite(
    frame: &mut Frame,
    sprite: &GlyphSharpSprite,
    glyph_x: f32,
    baseline_y: f32,
    em_scale: f32,
    alpha: f32,
) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.004 {
        return;
    }
    let sx = glyph_x - sprite.origin_x_em * em_scale;
    let sy = baseline_y - sprite.baseline_offset_em * em_scale;
    let sw = (sprite.width as f32 / SHARP_SPRITE_EM_PX) * em_scale;
    let sh = (sprite.height as f32 / SHARP_SPRITE_EM_PX) * em_scale;
    frame.draw_image(
        Rectangle::new(Point::new(sx, sy), Size::new(sw, sh)),
        canvas::Image::new(sprite.image.clone())
            .filter_method(FilterMethod::Linear)
            .opacity(a),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_sharp_glyph_wipe(
    frame: &mut Frame,
    sprite: &GlyphSharpSprite,
    glyph_x: f32,
    baseline_y: f32,
    em_scale: f32,
    sweep: WordSweepWindow,
    lit_alpha: f32,
    mid_alpha: f32,
    soft_alpha: f32,
    dim_alpha: f32,
) {
    let sx = glyph_x - sprite.origin_x_em * em_scale;
    let sy = baseline_y - sprite.baseline_offset_em * em_scale;
    let sw = (sprite.width as f32 / SHARP_SPRITE_EM_PX) * em_scale;
    let sh = (sprite.height as f32 / SHARP_SPRITE_EM_PX) * em_scale;
    let clip_x0 = sx;
    let clip_x1 = sx + sw;
    let g0 = sweep.grad_left.clamp(clip_x0, clip_x1);
    let g1 = sweep.grad_tail.clamp(g0, clip_x1);

    if g0 - clip_x0 > 0.25 && lit_alpha > 0.004 {
        frame.with_clip(
            Rectangle::new(Point::new(clip_x0, sy), Size::new(g0 - clip_x0, sh)),
            |cf| draw_sharp_glyph_sprite(cf, sprite, glyph_x, baseline_y, em_scale, lit_alpha),
        );
    }

    let grad_w = g1 - g0;
    if grad_w > 0.25 {
        let slices = ((grad_w / 3.0).ceil() as usize).clamp(2, 4);
        let step_w = grad_w / slices as f32;
        for s in 0..slices {
            let x_a = g0 + (s as f32) * step_w;
            let x_b = if s + 1 == slices { g1 } else { x_a + step_w };
            let mid_x = (x_a + x_b) * 0.5;
            let a = if mid_x <= sweep.sweep_x {
                let t = ((mid_x - sweep.grad_left) / (sweep.sweep_x - sweep.grad_left).max(0.5))
                    .clamp(0.0, 1.0);
                lit_alpha + (mid_alpha - lit_alpha) * t
            } else if mid_x <= sweep.grad_lead {
                let t = ((mid_x - sweep.sweep_x) / (sweep.grad_lead - sweep.sweep_x).max(0.5))
                    .clamp(0.0, 1.0);
                mid_alpha + (soft_alpha - mid_alpha) * t
            } else {
                let t = ((mid_x - sweep.grad_lead) / (sweep.grad_tail - sweep.grad_lead).max(0.5))
                    .clamp(0.0, 1.0);
                soft_alpha + (dim_alpha - soft_alpha) * t
            };
            if a > 0.004 {
                frame.with_clip(
                    Rectangle::new(Point::new(x_a, sy), Size::new(x_b - x_a, sh)),
                    |cf| draw_sharp_glyph_sprite(cf, sprite, glyph_x, baseline_y, em_scale, a),
                );
            }
        }
    }

    if clip_x1 - g1 > 0.25 && dim_alpha > 0.004 {
        frame.with_clip(
            Rectangle::new(Point::new(g1, sy), Size::new(clip_x1 - g1, sh)),
            |cf| draw_sharp_glyph_sprite(cf, sprite, glyph_x, baseline_y, em_scale, dim_alpha),
        );
    }
}

fn inter_glyph_blur_sprite(ch: char) -> Option<GlyphBlurSprite> {
    GLYPH_CACHES_POPULATED.store(true, std::sync::atomic::Ordering::Release);
    let cache = GLYPH_BLUR_CACHE.get_or_init(|| Mutex::new(BoundedGlyphSpriteCache::new()));
    if let Ok(mut guard) = cache.lock() {
        return guard.get_or_insert_with(ch, build_glyph_blur_sprite);
    }
    build_glyph_blur_sprite(ch)
}

fn build_glyph_glow_sprites(ch: char) -> Option<GlyphGlowSprites> {
    let (face, gid) = glyph_face_for(ch)?;
    let cmds = face.outline_em(gid)?;
    let adv_em = face
        .hor_advance(gid)
        .map_or(0.65, |a| (a / face.upem).max(0.25));
    let w = ((adv_em * GLOW_SPRITE_EM_PX).ceil() as usize + GLOW_SPRITE_PAD_PX * 2).clamp(64, 144);
    let h = (GLOW_SPRITE_EM_PX * 1.35).ceil() as usize + GLOW_SPRITE_PAD_PX * 2;
    let ox = GLOW_SPRITE_PAD_PX as f32;
    let oy = GLOW_SPRITE_PAD_PX as f32 + GLOW_SPRITE_EM_PX * inter_baseline_ratio();

    let edges = flatten_em_outline(&cmds, GLOW_SPRITE_EM_PX, ox, oy);
    let base_alpha = rasterize_edges_aa(&edges, w, h);
    let glow_a = gaussian_blur_alpha_passes(&base_alpha, w, h, 4);
    let wide_a = gaussian_blur_alpha_passes(&base_alpha, w, h, 6);

    Some(GlyphGlowSprites {
        glow: tight_crop_alpha_sprite(&glow_a, w, h, ox, oy, GLOW_SPRITE_EM_PX),
        wide_glow: tight_crop_alpha_sprite(&wide_a, w, h, ox, oy, GLOW_SPRITE_EM_PX),
    })
}

pub(crate) fn rasterize_glyph_alpha_bitmap(
    ch: char,
    em_px: f32,
) -> Option<(u32, u32, f32, f32, Vec<u8>)> {
    let em = em_px.clamp(6.0, 96.0);
    let (face, gid) = glyph_face_for(ch)?;
    let cmds = face.outline_em(gid)?;
    let adv_em = face
        .hor_advance(gid)
        .map_or(0.65, |a| (a / face.upem).max(0.25));
    let pad = 4usize;
    let w = ((adv_em * em).ceil() as usize + pad * 2).clamp(12, 160);
    let h = (em * 1.4).ceil() as usize + pad * 2;
    let ox = pad as f32;
    let oy = pad as f32 + em * inter_baseline_ratio();
    let edges = flatten_em_outline(&cmds, em, ox, oy);
    let alpha_f = rasterize_edges_aa(&edges, w, h);
    let alpha_u8: Vec<u8> = alpha_f
        .into_iter()
        .map(|a| (a.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    Some((w as u32, h as u32, ox, oy, alpha_u8))
}

pub(crate) fn inter_glyph_glow_sprites(ch: char) -> Option<GlyphGlowSprites> {
    GLYPH_CACHES_POPULATED.store(true, std::sync::atomic::Ordering::Release);
    let cache = GLYPH_GLOW_CACHE.get_or_init(|| Mutex::new(BoundedGlyphSpriteCache::new()));
    if let Ok(mut guard) = cache.lock() {
        return guard.get_or_insert_with(ch, build_glyph_glow_sprites);
    }
    build_glyph_glow_sprites(ch)
}

fn fallback_soft_glow_handle() -> ImageHandle {
    static BLOB: OnceLock<ImageHandle> = OnceLock::new();
    BLOB.get_or_init(|| {
        let size = 64usize;
        let center = (size as f32 - 1.0) * 0.5;
        let sigma = size as f32 * 0.19;
        let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
        let mut rgba = vec![255u8; size * size * 4];
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 - center;
                let dy = y as f32 - center;
                let a = (-(dx * dx + dy * dy) * inv_2s2).exp().clamp(0.0, 1.0);
                rgba[(y * size + x) * 4 + 3] = (a * 255.0).round() as u8;
            }
        }
        ImageHandle::from_rgba(size as u32, size as u32, rgba)
    })
    .clone()
}

/// Measures character advance width at `font_size` using parsed `InterDisplay-Bold.ttf` glyph
/// metrics with subtle breathing tracking so adjacent individually-drawn glyphs never collide.
pub fn estimate_char_width(ch: char, font_size: f32) -> f32 {
    if let Some((face, gid)) = glyph_face_for(ch)
        && let Some(adv) = face.hor_advance(gid)
    {
        let tracking = if ch.is_whitespace() {
            0.008 * font_size
        } else {
            0.014 * font_size
        };
        return ((adv / face.upem) * font_size + tracking).max(1.0);
    }

    let factor = if ch.is_ascii() {
        match ch {
            ' ' => 0.29,
            'i' | 'l' | 'I' | '!' | '.' | ',' | ':' | ';' | '\'' | '|' => 0.31,
            'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' | '-' => 0.41,
            'm' | 'w' | 'M' | 'W' => 0.94,
            'O' | 'Q' | 'G' | 'D' | 'C' | 'H' | 'N' | 'U' => 0.78,
            'A'..='Z' => 0.70,
            _ => 0.58,
        }
    } else if ch >= '\u{2E80}' {
        1.02
    } else {
        0.62
    };
    (factor * font_size).max(1.0)
}

pub fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|c| estimate_char_width(c, font_size))
        .sum()
}

fn wrap_plain_text(text: &str, max_width: f32, font_size: f32) -> Vec<String> {
    if rl_jvm::is_blank(text) {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0.0_f32;
    let space_w = estimate_char_width(' ', font_size);

    for word in text.split_whitespace() {
        let word_w = estimate_text_width(word, font_size);
        let needed = if current.is_empty() {
            word_w
        } else {
            current_w + space_w + word_w
        };
        if !current.is_empty() && needed > max_width {
            lines.push(current);
            current = word.to_string();
            current_w = word_w;
        } else {
            if !current.is_empty() {
                current.push(' ');
                current_w += space_w;
            }
            current.push_str(word);
            current_w += word_w;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Computes continuous character sweep progress (`0.0..=1.0`) inside a timed word.
pub fn char_sweep_progress(
    pos_ms: f64,
    word_start_ms: i64,
    word_end_ms: i64,
    char_idx: usize,
    total_chars: usize,
) -> f32 {
    let total = total_chars.max(1);
    let dur = (word_end_ms - word_start_ms).max(40) as f64;
    let word_p = ((pos_ms - word_start_ms as f64) / dur).clamp(0.0, 1.0);
    let slice = 1.0 / (total as f64);
    let char_start = (char_idx as f64) * slice * 0.85;
    let char_span = (slice * 1.35).max(0.22);
    (((word_p - char_start) / char_span) as f32).clamp(0.0, 1.0)
}

fn is_unspaced_script(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E00}'..='\u{0E7F}' // Thai
            | '\u{3040}'..='\u{30FF}' // Hiragana & Katakana
            | '\u{3400}'..='\u{4DBF}' // CJK Ext A
            | '\u{4E00}'..='\u{9FFF}' // CJK Unified
            | '\u{AC00}'..='\u{D7AF}' // Hangul
            | '\u{F900}'..='\u{FAFF}' // CJK Compat
    )
}

/// Evaluates whether row `idx` is currently active using its own start/end bounds (`Main.kt:12986-13018`).
/// Multiple overlapping rows (e.g. main + background / stacked lines) can be active simultaneously.
pub fn is_line_active(rows: &[DisplayLyricRow], idx: usize, pos_ms: f64) -> bool {
    let Some(row) = rows.get(idx) else {
        return false;
    };
    if !row.words.is_empty() {
        let end = row
            .words
            .iter()
            .map(|w| w.end_ms)
            .max()
            .unwrap_or(row.end_ms)
            .max(row.start_ms);
        return pos_ms >= row.start_ms as f64 && pos_ms <= end as f64;
    }
    let next_start = rows.get(idx + 1).map(|n| n.start_ms);
    let max_end = next_start
        .map_or(row.start_ms + 8_000, |ns| ns.min(row.start_ms + 8_000))
        .max(row.start_ms + 300);
    let end = if row.end_ms > row.start_ms {
        row.end_ms.min(row.start_ms + 8_000)
    } else {
        max_end
    };
    pos_ms >= row.start_ms as f64 && pos_ms <= end as f64
}

/// Keeps the auto-scroll focused lyric line active until auto-scroll advances to a newer line or a wait gap,
/// while preserving timestamp gating on line entry, overlapping lines, and the final line.
fn is_line_active_in_layout(
    rows: &[DisplayLyricRow],
    idx: usize,
    pos_ms: f64,
    active_idx: usize,
    wait_active: bool,
) -> bool {
    if wait_active {
        return false;
    }
    if is_line_active(rows, idx, pos_ms) {
        return true;
    }
    if idx == active_idx
        && let Some(row) = rows.get(idx)
    {
        let has_next_main = rows.iter().skip(idx + 1).any(|r| !r.is_background);
        if has_next_main && pos_ms >= row.start_ms as f64 {
            return true;
        }
    }
    false
}

/// Determines active focus line index and whether playback sits inside an instrumental wait gap (`Main.kt:12771-12821`).
pub fn compute_active_and_wait(
    rows: &[DisplayLyricRow],
    pos_ms: f64,
) -> (usize, Option<(usize, i64, i64)>) {
    compute_active_and_wait_with_opts(rows, pos_ms, false)
}

/// Variant of `compute_active_and_wait` supporting portrait `holdOverlappingLines` (`Main.kt:12806-12821`).
pub fn compute_active_and_wait_with_opts(
    rows: &[DisplayLyricRow],
    pos_ms: f64,
    hold_overlapping: bool,
) -> (usize, Option<(usize, i64, i64)>) {
    if rows.is_empty() {
        return (0, None);
    }
    if let Some(first_vocal_start) = rows.iter().find(|r| !r.is_background).map(|r| r.start_ms)
        && first_vocal_start > WAIT_GAP_THRESHOLD_MS
        && pos_ms >= 0.0
        && pos_ms < (first_vocal_start as f64)
    {
        return (0, Some((0, 0, first_vocal_start)));
    }
    if pos_ms < rows[0].start_ms as f64 {
        return (0, None);
    }
    let active = rows
        .iter()
        .enumerate()
        .rev()
        .find(|(_, r)| !r.is_background && (r.start_ms as f64) <= pos_ms)
        .map(|(i, _)| i)
        .or_else(|| rows.iter().rposition(|r| (r.start_ms as f64) <= pos_ms))
        .unwrap_or(0);

    for idx in 0..rows.len().saturating_sub(1) {
        let curr = &rows[idx];
        let next = &rows[idx + 1];
        let vocal_end = if !curr.words.is_empty() {
            curr.words
                .iter()
                .map(|w| w.end_ms)
                .max()
                .unwrap_or(curr.end_ms)
        } else if curr.end_ms > curr.start_ms {
            curr.end_ms
        } else {
            curr.start_ms + (next.start_ms - curr.start_ms).min(8_000)
        };
        if next.start_ms - vocal_end > WAIT_GAP_THRESHOLD_MS
            && pos_ms >= (vocal_end as f64)
            && pos_ms < (next.start_ms as f64)
        {
            return (idx + 1, Some((idx + 1, vocal_end, next.start_ms)));
        }
    }

    if hold_overlapping && active > 0 {
        for (idx, r) in rows.iter().take(active).enumerate() {
            let end = if !r.words.is_empty() {
                r.words.iter().map(|w| w.end_ms).max().unwrap_or(r.end_ms)
            } else if r.end_ms > r.start_ms {
                r.end_ms
            } else {
                continue;
            };
            if pos_ms >= (r.start_ms as f64) && pos_ms <= (end as f64) {
                return (idx, None);
            }
        }
    }
    (active, None)
}

#[cfg(test)]
fn build_layout(
    rows: &[DisplayLyricRow],
    pos_ms: f64,
    width: f32,
    base_font_size: f32,
    provider_label: Option<String>,
) -> CanvasLayout {
    build_layout_with_opts(
        rows,
        pos_ms,
        width,
        base_font_size,
        provider_label,
        1.0,
        false,
    )
}

fn map_words_u16_spans(
    row_text: &str,
    words: &[rl_lyrics::TimedLyricWord],
) -> Vec<Vec<(usize, usize)>> {
    let mut byte_pos = 0usize;
    let mut u16_pos = 0usize;
    let mut out = Vec::with_capacity(words.len());
    for w in words {
        let mut spans = Vec::new();
        if !w.text.is_empty()
            && let Some(rel) = row_text.get(byte_pos..).and_then(|s| s.find(&w.text))
        {
            let gap_u16 = row_text[byte_pos..byte_pos + rel].encode_utf16().count();
            u16_pos += gap_u16;
            byte_pos += rel + w.text.len();
            for ch in w.text.chars() {
                let len = ch.len_utf16();
                spans.push((u16_pos, u16_pos + len));
                u16_pos += len;
            }
        } else {
            for ch in w.text.chars() {
                let len = ch.len_utf16();
                spans.push((u16_pos, u16_pos + len));
                u16_pos += len;
            }
            if w.trailing_space {
                u16_pos += 1;
            }
        }
        out.push(spans);
    }
    out
}

fn text_u16_spans(text: &str) -> (Vec<char>, Vec<(usize, usize)>) {
    let mut chars = Vec::new();
    let mut spans = Vec::new();
    let mut u16_pos = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        chars.push(ch);
        spans.push((u16_pos, u16_pos + len));
        u16_pos += len;
    }
    (chars, spans)
}

#[cfg(test)]
fn build_layout_with_trans(
    rows: &[DisplayLyricRow],
    pos_ms: f64,
    width: f32,
    base_font_size: f32,
    provider_label: Option<String>,
    trans_expand: f32,
) -> CanvasLayout {
    build_layout_with_opts(
        rows,
        pos_ms,
        width,
        base_font_size,
        provider_label,
        trans_expand,
        false,
    )
}

fn rows_geometry_fingerprint(rows: &[DisplayLyricRow]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    rows.len().hash(&mut hasher);
    for r in rows {
        r.start_ms.hash(&mut hasher);
        r.end_ms.hash(&mut hasher);
        r.is_background.hash(&mut hasher);
        r.text.hash(&mut hasher);
        r.words.len().hash(&mut hasher);
        for w in &r.words {
            w.text.hash(&mut hasher);
            w.trailing_space.hash(&mut hasher);
        }
        r.agent.hash(&mut hasher);
        r.romanized.hash(&mut hasher);
        r.translated.hash(&mut hasher);
        r.roman_words
            .as_ref()
            .map_or(0, |rw| rw.len())
            .hash(&mut hasher);
    }
    hasher.finish()
}

fn build_layout_with_opts(
    rows: &[DisplayLyricRow],
    pos_ms: f64,
    width: f32,
    base_font_size: f32,
    provider_label: Option<String>,
    trans_expand: f32,
    is_portrait: bool,
) -> CanvasLayout {
    let horiz_pad = if is_portrait {
        PORTRAIT_HORIZ_PAD
    } else {
        HORIZ_PAD
    };
    let wrap_width = (width - horiz_pad * 2.0).max(200.0);
    let (active_index, wait_info) = compute_active_and_wait_with_opts(rows, pos_ms, is_portrait);

    let line_gap = if is_portrait {
        (16.0 + base_font_size * 0.24).clamp(20.0, 26.0)
    } else {
        inter_line_gap(base_font_size)
    };

    let geom_key = LayoutGeomKey {
        rows_len: rows.len(),
        fingerprint: rows_geometry_fingerprint(rows),
        width_q: (width * 2.0).round() as i32,
        font_size_q: (base_font_size * 2.0).round() as i32,
        trans_expand_q: (trans_expand.clamp(0.0, 1.0) * 100.0).round() as i32,
        is_portrait,
        has_provider: provider_label.is_some(),
    };
    let geom_cache = LAYOUT_GEOM_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = geom_cache.lock()
        && let Some((ref cached_key, ref cached_lines)) = *guard
        && *cached_key == geom_key
    {
        let wait_gap = wait_info.and_then(|(before_idx, w_start, w_end)| {
            cached_lines.get(before_idx).map(|line| WaitGap {
                before_idx,
                start_ms: w_start,
                end_ms: w_end,
                y_center: line.box_top - line_gap * 0.5,
            })
        });
        return CanvasLayout {
            lines: Arc::clone(cached_lines),
            wait_gap,
            active_index,
            provider_label,
            base_font_size,
        };
    }

    let mut y = 32.0_f32;
    if provider_label.is_some() {
        y += 42.0;
    }

    let mut wait_gap: Option<WaitGap> = None;
    let mut rendered = Vec::with_capacity(rows.len());

    // Keep line geometry strictly invariant when wait_gap enters or leaves (`Main.kt:12800-12842`),
    // so lines glide apart around the wait indicator instead of teleporting +56px.
    for (idx, row) in rows.iter().enumerate() {
        if let Some((before_idx, w_start, w_end)) = wait_info
            && before_idx == idx
        {
            wait_gap = Some(WaitGap {
                before_idx,
                start_ms: w_start,
                end_ms: w_end,
                y_center: y - line_gap * 0.5,
            });
        }

        let font_size = if row.is_background {
            (base_font_size * 0.92).max(16.0)
        } else {
            base_font_size
        };
        let row_is_rtl = is_rtl_text(&row.text);
        let align = line_align_for(row.agent.as_deref(), row.is_background, row_is_rtl);
        let layout_ratio = 1.10 + 4.0 / font_size.max(16.0);
        let row_wrap_w = (wrap_width / layout_ratio).max(150.0);
        let line_h = if is_portrait {
            font_size * 1.42
        } else {
            font_size * WRAP_LINE_GAP
        };
        let roman_font = (font_size * 0.42).clamp(11.0, 18.0);
        let roman_gap = (roman_font * 0.35).max(4.0);
        let line_top = y;

        let mut words_out = Vec::new();
        let mut plain_lines = Vec::new();
        let mut plain_segments = Vec::new();
        let mut roman_tokens = Vec::new();
        let mut has_roman_tokens = false;

        if !row.words.is_empty() {
            let word_spans = map_words_u16_spans(&row.text, &row.words);
            let mut word_char_widths: Vec<Vec<f32>> = row
                .words
                .iter()
                .map(|w| {
                    w.text
                        .chars()
                        .map(|ch| estimate_char_width(ch, font_size))
                        .collect()
                })
                .collect();

            let mut matched_tokens: Vec<(String, Vec<(usize, usize)>)> = Vec::new();
            if let Some(rwords) = row.roman_words.as_deref().filter(|r| !r.is_empty())
                && !row_is_rtl
            {
                let mut flat_chars: Vec<(usize, usize, usize, usize)> = Vec::new();
                for (wi, spans) in word_spans.iter().enumerate() {
                    for (ci, &(u16_s, u16_e)) in spans.iter().enumerate() {
                        flat_chars.push((wi, ci, u16_s, u16_e));
                    }
                }
                for rw in rwords {
                    let matched: Vec<(usize, usize)> = flat_chars
                        .iter()
                        .filter(|(_, _, s, e)| !(*e <= rw.start || *s >= rw.end))
                        .map(|&(wi, ci, _, _)| (wi, ci))
                        .collect();
                    if matched.is_empty() {
                        continue;
                    }
                    let orig_w: f32 = matched
                        .iter()
                        .map(|&(wi, ci)| word_char_widths[wi][ci])
                        .sum();
                    let latin_w = estimate_text_width(&rw.latin, roman_font);
                    let needed = latin_w + roman_gap;
                    if needed > orig_w {
                        let extra_each = (needed - orig_w) / (matched.len() as f32);
                        for &(wi, ci) in &matched {
                            word_char_widths[wi][ci] += extra_each;
                        }
                    }
                    matched_tokens.push((rw.latin.clone(), matched));
                }
            }
            has_roman_tokens = !matched_tokens.is_empty();
            let vis_row_h = if has_roman_tokens {
                line_h + roman_font * 1.25
            } else {
                line_h
            };

            struct WrappedWord {
                word_idx: usize,
                placement: WordPlacement,
                width: f32,
                has_space: bool,
            }
            // Group adjacent syllables (`trailing_space == false`) into atomic wrap units (`Main.kt:14190`)
            let mut groups: Vec<Vec<(usize, &rl_lyrics::TimedLyricWord, f32)>> = Vec::new();
            let mut current_group: Vec<(usize, &rl_lyrics::TimedLyricWord, f32)> = Vec::new();
            for (wi, w) in row.words.iter().enumerate() {
                let w_width: f32 = word_char_widths[wi].iter().sum();
                current_group.push((wi, w, w_width));
                let next_w = row.words.get(wi + 1);
                let last_ch = w.text.chars().last();
                let next_ch = next_w.and_then(|nw| nw.text.chars().next());
                let joins_next = !w.trailing_space
                    && last_ch.is_some_and(|c| !c.is_whitespace() && !is_unspaced_script(c))
                    && next_ch.is_some_and(|c| !c.is_whitespace() && !is_unspaced_script(c));
                if !joins_next {
                    groups.push(std::mem::take(&mut current_group));
                }
            }
            if !current_group.is_empty() {
                groups.push(current_group);
            }

            let mut cur_x = 0.0_f32;
            let mut cur_y = y;
            let space_w = estimate_char_width(' ', font_size);
            let mut visual_rows: Vec<(f32, Vec<WrappedWord>)> = Vec::new();
            let mut current_row: Vec<WrappedWord> = Vec::new();
            let mut current_row_width = 0.0_f32;

            for (gid, group) in groups.into_iter().enumerate() {
                let group_width: f32 = group.iter().map(|(_, _, width)| *width).sum();
                if cur_x > 0.0 && (cur_x + group_width) > row_wrap_w {
                    visual_rows.push((current_row_width, std::mem::take(&mut current_row)));
                    cur_x = 0.0;
                    cur_y += vis_row_h;
                }
                let mut g_x = cur_x;
                let mut prev_start = 0_i64;
                for (wi, w, w_width) in group {
                    let norm_start = w.start_ms.max(prev_start);
                    let norm_end = w.end_ms.max(norm_start + 40);
                    prev_start = norm_start;
                    current_row.push(WrappedWord {
                        word_idx: wi,
                        placement: WordPlacement {
                            text: w.text.clone(),
                            start_ms: norm_start,
                            end_ms: norm_end,
                            x: horiz_pad + g_x,
                            y: cur_y,
                            is_rtl: row_is_rtl,
                            group_id: gid,
                            char_widths: word_char_widths[wi].clone(),
                        },
                        width: w_width,
                        has_space: w.trailing_space,
                    });
                    current_row_width = g_x + w_width;
                    g_x += w_width;
                    if w.trailing_space {
                        g_x += space_w;
                    }
                }
                cur_x = g_x;
            }
            if !current_row.is_empty() {
                visual_rows.push((current_row_width, current_row));
            }

            let mut placed_word_info: Vec<Option<(f32, f32)>> = vec![None; row.words.len()];
            for (row_w, row_words) in visual_rows {
                let shift = align_offset_x(align, wrap_width, row_w);
                if row_is_rtl {
                    let mut cursor_right = horiz_pad + shift + row_w;
                    for item in row_words {
                        cursor_right -= item.width;
                        let mut wp = item.placement;
                        wp.x = cursor_right;
                        placed_word_info[item.word_idx] = Some((wp.x, wp.y));
                        if item.has_space {
                            cursor_right -= space_w;
                        }
                        words_out.push(wp);
                    }
                } else {
                    for item in row_words {
                        let mut wp = item.placement;
                        wp.x += shift;
                        placed_word_info[item.word_idx] = Some((wp.x, wp.y));
                        words_out.push(wp);
                    }
                }
            }

            if has_roman_tokens {
                let mut char_boxes: HashMap<(usize, usize), (f32, f32, f32)> = HashMap::new();
                for (wi, pos_opt) in placed_word_info.iter().enumerate() {
                    if let Some((wx, wy)) = *pos_opt {
                        let mut cx = wx;
                        for (ci, &cw) in word_char_widths[wi].iter().enumerate() {
                            char_boxes.insert((wi, ci), (cx, cx + cw, wy));
                            cx += cw;
                        }
                    }
                }
                let mut prev_row_right: Option<(f32, f32)> = None;
                for (latin, matched) in matched_tokens {
                    let Some(&(_, _, target_y)) = char_boxes.get(&matched[0]) else {
                        continue;
                    };
                    let mut span_left = f32::MAX;
                    let mut span_right = f32::MIN;
                    for &(wi, ci) in &matched {
                        if let Some(&(x0, x1, cy)) = char_boxes.get(&(wi, ci))
                            && (cy - target_y).abs() < 1.0
                        {
                            span_left = span_left.min(x0);
                            span_right = span_right.max(x1);
                        }
                    }
                    if span_left >= span_right {
                        continue;
                    }
                    let latin_w = estimate_text_width(&latin, roman_font);
                    let mut tok_x = (span_left + span_right) * 0.5 - latin_w * 0.5;
                    if let Some((py, pr)) = prev_row_right
                        && (py - target_y).abs() < 1.0
                    {
                        tok_x = tok_x.max(pr + 2.0);
                    }
                    prev_row_right = Some((target_y, tok_x + latin_w));
                    let tok_y = target_y + font_size * 1.12;
                    roman_tokens.push(RomanTokenPlacement {
                        latin,
                        x_offset: tok_x,
                        y_offset: tok_y - line_top,
                        font_size: roman_font,
                    });
                }
                if roman_tokens.is_empty() {
                    has_roman_tokens = false;
                }
            }
            y = cur_y + vis_row_h;
        } else if let Some(rwords) = row.roman_words.as_deref().filter(|r| !r.is_empty())
            && !row_is_rtl
        {
            let (chars, spans) = text_u16_spans(&row.text);
            let mut char_widths: Vec<f32> = chars
                .iter()
                .map(|&ch| estimate_char_width(ch, font_size))
                .collect();
            let mut char_rw_group: Vec<Option<usize>> = vec![None; chars.len()];
            let mut rw_info: Vec<(usize, String, Vec<usize>)> = Vec::new();
            for (gi, rw) in rwords.iter().enumerate() {
                let matched: Vec<usize> = spans
                    .iter()
                    .enumerate()
                    .filter(|&(_, &(s, e))| !(e <= rw.start || s >= rw.end))
                    .map(|(ci, _)| ci)
                    .collect();
                if matched.is_empty() {
                    continue;
                }
                let orig_w: f32 = matched.iter().map(|&ci| char_widths[ci]).sum();
                let latin_w = estimate_text_width(&rw.latin, roman_font);
                let needed = latin_w + roman_gap;
                if needed > orig_w {
                    let extra_each = (needed - orig_w) / (matched.len() as f32);
                    for &ci in &matched {
                        char_widths[ci] += extra_each;
                    }
                }
                for &ci in &matched {
                    char_rw_group[ci] = Some(gi);
                }
                rw_info.push((gi, rw.latin.clone(), matched));
            }

            if !rw_info.is_empty() {
                has_roman_tokens = true;
                let vis_row_h = line_h + roman_font * 1.25;
                struct PlainUnit {
                    text: String,
                    char_indices: Vec<usize>,
                    width: f32,
                    is_whitespace: bool,
                    rw_group: Option<usize>,
                }
                let mut units = Vec::new();
                let mut i = 0usize;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch.is_whitespace() {
                        let start = i;
                        let mut w = 0.0_f32;
                        let mut text = String::new();
                        while i < chars.len() && chars[i].is_whitespace() {
                            w += char_widths[i];
                            text.push(chars[i]);
                            i += 1;
                        }
                        units.push(PlainUnit {
                            text,
                            char_indices: (start..i).collect(),
                            width: w,
                            is_whitespace: true,
                            rw_group: None,
                        });
                    } else if let Some(gi) = char_rw_group[i] {
                        let start = i;
                        let mut w = 0.0_f32;
                        let mut text = String::new();
                        while i < chars.len() && char_rw_group[i] == Some(gi) {
                            w += char_widths[i];
                            text.push(chars[i]);
                            i += 1;
                        }
                        units.push(PlainUnit {
                            text,
                            char_indices: (start..i).collect(),
                            width: w,
                            is_whitespace: false,
                            rw_group: Some(gi),
                        });
                    } else {
                        let start = i;
                        let mut w = 0.0_f32;
                        let mut text = String::new();
                        while i < chars.len()
                            && !chars[i].is_whitespace()
                            && char_rw_group[i].is_none()
                            && !is_unspaced_script(chars[i])
                        {
                            w += char_widths[i];
                            text.push(chars[i]);
                            i += 1;
                        }
                        if i == start {
                            w += char_widths[i];
                            text.push(chars[i]);
                            i += 1;
                        }
                        units.push(PlainUnit {
                            text,
                            char_indices: (start..i).collect(),
                            width: w,
                            is_whitespace: false,
                            rw_group: None,
                        });
                    }
                }

                struct PlacedUnit {
                    unit: PlainUnit,
                    x_rel: f32,
                    y_abs: f32,
                }
                let mut cur_x = 0.0_f32;
                let mut cur_y = y;
                let mut visual_rows: Vec<(f32, Vec<PlacedUnit>)> = Vec::new();
                let mut current_row: Vec<PlacedUnit> = Vec::new();
                let mut current_row_w = 0.0_f32;

                for unit in units {
                    if unit.is_whitespace {
                        if !current_row.is_empty() {
                            let x_rel = cur_x;
                            cur_x += unit.width;
                            current_row.push(PlacedUnit {
                                unit,
                                x_rel,
                                y_abs: cur_y,
                            });
                        }
                        continue;
                    }
                    if cur_x > 0.0 && (cur_x + unit.width) > row_wrap_w {
                        visual_rows.push((current_row_w, std::mem::take(&mut current_row)));
                        cur_x = 0.0;
                        cur_y += vis_row_h;
                    }
                    let x_rel = cur_x;
                    current_row_w = cur_x + unit.width;
                    cur_x = current_row_w;
                    current_row.push(PlacedUnit {
                        unit,
                        x_rel,
                        y_abs: cur_y,
                    });
                }
                if !current_row.is_empty() {
                    visual_rows.push((current_row_w, current_row));
                }

                let mut char_boxes: HashMap<usize, (f32, f32, f32)> = HashMap::new();
                for (row_w, row_units) in visual_rows {
                    let shift = align_offset_x(align, wrap_width, row_w);
                    let mut pending_plain: Option<(String, f32, f32)> = None;
                    for pu in row_units {
                        let abs_x = horiz_pad + shift + pu.x_rel;
                        let mut cx = abs_x;
                        for &ci in &pu.unit.char_indices {
                            char_boxes.insert(ci, (cx, cx + char_widths[ci], pu.y_abs));
                            cx += char_widths[ci];
                        }
                        if pu.unit.is_whitespace {
                            if let Some((ref mut txt, _, _)) = pending_plain {
                                txt.push_str(&pu.unit.text);
                            }
                            continue;
                        }
                        if pu.unit.rw_group.is_some() {
                            if let Some((txt, px, py_rel)) = pending_plain.take() {
                                let trimmed = txt.trim_end();
                                if !trimmed.is_empty() {
                                    plain_segments.push(PlainSegmentPlacement {
                                        text: trimmed.to_string(),
                                        x: px,
                                        y_rel: py_rel,
                                    });
                                }
                            }
                            plain_segments.push(PlainSegmentPlacement {
                                text: pu.unit.text,
                                x: abs_x,
                                y_rel: pu.y_abs - line_top,
                            });
                        } else if let Some((ref mut txt, _, _)) = pending_plain {
                            txt.push_str(&pu.unit.text);
                        } else {
                            pending_plain = Some((pu.unit.text, abs_x, pu.y_abs - line_top));
                        }
                    }
                    if let Some((txt, px, py_rel)) = pending_plain.take() {
                        let trimmed = txt.trim_end();
                        if !trimmed.is_empty() {
                            plain_segments.push(PlainSegmentPlacement {
                                text: trimmed.to_string(),
                                x: px,
                                y_rel: py_rel,
                            });
                        }
                    }
                }

                let mut prev_row_right: Option<(f32, f32)> = None;
                for (_gi, latin, matched) in rw_info {
                    let Some(&(_, _, target_y)) = char_boxes.get(&matched[0]) else {
                        continue;
                    };
                    let mut span_left = f32::MAX;
                    let mut span_right = f32::MIN;
                    for &ci in &matched {
                        if let Some(&(x0, x1, cy)) = char_boxes.get(&ci)
                            && (cy - target_y).abs() < 1.0
                        {
                            span_left = span_left.min(x0);
                            span_right = span_right.max(x1);
                        }
                    }
                    if span_left >= span_right {
                        continue;
                    }
                    let latin_w = estimate_text_width(&latin, roman_font);
                    let mut tok_x = (span_left + span_right) * 0.5 - latin_w * 0.5;
                    if let Some((py, pr)) = prev_row_right
                        && (py - target_y).abs() < 1.0
                    {
                        tok_x = tok_x.max(pr + 2.0);
                    }
                    prev_row_right = Some((target_y, tok_x + latin_w));
                    let tok_y = target_y + font_size * 1.12;
                    roman_tokens.push(RomanTokenPlacement {
                        latin,
                        x_offset: tok_x,
                        y_offset: tok_y - line_top,
                        font_size: roman_font,
                    });
                }
                if plain_segments.is_empty() || roman_tokens.is_empty() {
                    has_roman_tokens = false;
                    plain_segments.clear();
                    roman_tokens.clear();
                    plain_lines = wrap_plain_text(&row.text, row_wrap_w, font_size);
                    if plain_lines.is_empty() {
                        plain_lines.push(row.text.clone());
                    }
                    y += (plain_lines.len() as f32) * line_h;
                } else {
                    y = cur_y + vis_row_h;
                }
            } else {
                plain_lines = wrap_plain_text(&row.text, row_wrap_w, font_size);
                if plain_lines.is_empty() {
                    plain_lines.push(row.text.clone());
                }
                y += (plain_lines.len() as f32) * line_h;
            }
        } else {
            plain_lines = wrap_plain_text(&row.text, row_wrap_w, font_size);
            if plain_lines.is_empty() {
                plain_lines.push(row.text.clone());
            }
            y += (plain_lines.len() as f32) * line_h;
        }

        let (sub_font, sub_h) = lyrics_sub_metrics_with_opts(base_font_size, is_portrait);
        let roman_y = y + 3.0;
        let romanized_lines = if has_roman_tokens {
            Vec::new()
        } else {
            row.romanized
                .as_deref()
                .map(|r| wrap_plain_text(r, row_wrap_w, sub_font))
                .unwrap_or_default()
        };
        if !romanized_lines.is_empty() {
            y += 3.0 + (romanized_lines.len() as f32) * sub_h;
        }

        let main_height = (y - line_top).max(line_h);
        let trans_gap = if is_portrait { 2.0 } else { 4.0 };
        let trans_y = y + trans_gap;
        let translated_lines = row
            .translated
            .as_deref()
            .map(|t| wrap_plain_text(t, row_wrap_w, sub_font))
            .unwrap_or_default();
        if !translated_lines.is_empty() {
            let full_trans_h = trans_gap + (translated_lines.len() as f32) * sub_h;
            y += full_trans_h * trans_expand.clamp(0.0, 1.0);
        }

        let height = (y - line_top).max(line_h);
        let box_top = line_top;
        let box_top_pad = if is_portrait {
            ((height * layout_ratio) - height) * 0.5
        } else {
            0.0
        };
        if box_top_pad > 0.0 {
            for w in &mut words_out {
                w.y += box_top_pad;
            }
        }
        let shifted_y_top = line_top + box_top_pad;
        let shifted_roman_y = roman_y + box_top_pad;
        let shifted_trans_y = trans_y + box_top_pad;
        rendered.push(RenderedLineBox {
            row_index: idx,
            start_ms: row.start_ms,
            box_top,
            y_top: shifted_y_top,
            main_height,
            height,
            wrapped_plain_lines: plain_lines,
            plain_segments,
            words: words_out,
            roman_tokens,
            romanized_lines,
            translated_lines,
            roman_y: shifted_roman_y,
            trans_y: shifted_trans_y,
            wrap_width: row_wrap_w,
            pane_width: wrap_width,
            align,
            font_size,
            has_roman_tokens,
        });

        if is_portrait {
            let box_h = height * layout_ratio;
            y = box_top + box_h + 4.0;
        } else {
            y += line_gap;
        }
    }

    let rendered_arc = Arc::new(rendered);
    if let Ok(mut guard) = geom_cache.lock() {
        *guard = Some((geom_key, Arc::clone(&rendered_arc)));
    }

    CanvasLayout {
        lines: rendered_arc,
        wait_gap,
        active_index,
        provider_label,
        base_font_size,
    }
}

fn layout_anchor_y(layout: &CanvasLayout, is_portrait: bool) -> f32 {
    if let Some(wait) = &layout.wait_gap {
        if is_portrait {
            let (_, slot_h) = portrait_wait_metrics(layout.base_font_size);
            layout
                .lines
                .get(wait.before_idx)
                .map_or(wait.y_center - slot_h * 0.4737, |l| l.box_top - slot_h)
        } else {
            wait.y_center
        }
    } else if let Some(line) = layout.lines.get(layout.active_index) {
        if is_portrait {
            line.box_top
        } else {
            line.y_top + line.main_height * 0.5
        }
    } else {
        0.0
    }
}

pub fn step_spring(
    pos: &mut f32,
    vel: &mut f32,
    target: f32,
    stiffness: f32,
    damping_ratio: f32,
    dt: f32,
) {
    let damping = 2.0 * damping_ratio * stiffness.sqrt();
    let sub_dt = (dt * 0.5).clamp(0.0005, 0.025);
    for _ in 0..2 {
        let accel = stiffness * (target - *pos) - damping * (*vel);
        *vel += accel * sub_dt;
        *pos += *vel * sub_dt;
    }
    if (*pos - target).abs() < 0.08 && vel.abs() < 0.25 {
        *pos = target;
        *vel = 0.0;
    }
}

/// High-precision normalized spring (0..=1 scale, KMP `visibilityThreshold = 0.001`).
pub fn step_spring_unit(
    pos: &mut f32,
    vel: &mut f32,
    target: f32,
    stiffness: f32,
    damping_ratio: f32,
    dt: f32,
) {
    let damping = 2.0 * damping_ratio * stiffness.sqrt();
    let sub_dt = (dt * 0.25).clamp(0.0005, 0.015);
    for _ in 0..4 {
        let accel = stiffness * (target - *pos) - damping * (*vel);
        *vel += accel * sub_dt;
        *pos += *vel * sub_dt;
    }
    if (*pos - target).abs() < 0.0008 && vel.abs() < 0.008 {
        *pos = target;
        *vel = 0.0;
    }
}

fn eval_cubic(c1: f32, c2: f32, u: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * c1 + 3.0 * inv * u * u * c2 + u * u * u
}

pub fn cubic_bezier_easing(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    for _ in 0..18 {
        let mid = (lo + hi) * 0.5;
        if eval_cubic(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    eval_cubic(y1, y2, (lo + hi) * 0.5)
}

#[cfg(test)]
fn target_depth_for_line(
    idx: usize,
    active_index: usize,
    line_active: bool,
    manual_browsing: bool,
) -> (f32, f32) {
    target_depth_for_line_with_wait(idx, active_index, line_active, manual_browsing, false)
}

fn target_depth_for_line_with_wait(
    idx: usize,
    active_index: usize,
    line_active: bool,
    manual_browsing: bool,
    intro_wait: bool,
) -> (f32, f32) {
    if manual_browsing || line_active {
        return (1.0, 0.0);
    }
    let (below, behind) = if intro_wait {
        // Intro instrumental wait (`Main.kt` `activeGroupIndex == -1`): line 0 has below==1 (sharp), line 1+ blurs progressively.
        (idx as isize + 1, 0_isize)
    } else {
        (
            (idx as isize - active_index as isize).max(0),
            (active_index as isize - idx as isize).max(0),
        )
    };
    let ahead_alpha = (1.0 - (below as f32) * 0.13).clamp(0.12, 1.0);
    let behind_alpha = match behind {
        0 => 1.0,
        1 => 0.68,
        2 => 0.34,
        _ => 0.0,
    };
    let alpha = ahead_alpha.min(behind_alpha);
    // Exact KMP parity (`Main.kt:13235-13245`): below==1 stays sharp (0.0), then +1.35/line up to 9.0.
    let ahead_blur = ((below - 1).max(0) as f32 * 1.35).min(9.0);
    let behind_blur = match behind {
        0 => 0.0,
        1 => 1.5,
        2 => 4.0,
        _ => 10.0,
    };
    (alpha, ahead_blur.max(behind_blur))
}

fn target_scroll_for_line(layout: &CanvasLayout, idx: usize, is_portrait: bool) -> f32 {
    if let Some(wait) = &layout.wait_gap {
        if is_portrait {
            let (_, slot_h) = portrait_wait_metrics(layout.base_font_size);
            if let Some(next) = layout.lines.get(wait.before_idx) {
                return next.box_top - slot_h;
            }
            return layout_anchor_y(layout, true);
        }
        let half_ind = 36.0 + LINE_SPACING;
        if idx < wait.before_idx {
            if wait.before_idx > 0
                && let Some(prev) = layout.lines.get(wait.before_idx - 1)
            {
                return prev.y_top + prev.height + half_ind;
            }
        } else if let Some(next) = layout.lines.get(wait.before_idx) {
            return next.y_top - half_ind;
        }
    }
    layout_anchor_y(layout, is_portrait)
}

#[allow(clippy::too_many_arguments)]
pub fn step_lyrics_motion(
    motion: &mut LyricsMotionState,
    track_id: &str,
    rows: &[DisplayLyricRow],
    pos_ms: f64,
    manual_offset_target: f32,
    pane_width: f32,
    base_font_size: f32,
    provider_label: Option<&str>,
    is_playing: bool,
    dt: f32,
) {
    step_lyrics_motion_with_trans(
        motion,
        track_id,
        rows,
        pos_ms,
        manual_offset_target,
        pane_width,
        base_font_size,
        provider_label,
        is_playing,
        1.0,
        dt,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn step_lyrics_motion_with_trans(
    motion: &mut LyricsMotionState,
    track_id: &str,
    rows: &[DisplayLyricRow],
    pos_ms: f64,
    manual_offset_target: f32,
    pane_width: f32,
    base_font_size: f32,
    provider_label: Option<&str>,
    is_playing: bool,
    trans_expand: f32,
    dt: f32,
) {
    step_lyrics_motion_with_opts(
        motion,
        track_id,
        rows,
        pos_ms,
        manual_offset_target,
        pane_width,
        base_font_size,
        provider_label,
        is_playing,
        trans_expand,
        false,
        dt,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn step_lyrics_motion_with_opts(
    motion: &mut LyricsMotionState,
    track_id: &str,
    rows: &[DisplayLyricRow],
    pos_ms: f64,
    manual_offset_target: f32,
    pane_width: f32,
    base_font_size: f32,
    provider_label: Option<&str>,
    is_playing: bool,
    trans_expand: f32,
    is_portrait: bool,
    dt: f32,
) {
    let layout = build_layout_with_opts(
        rows,
        pos_ms,
        pane_width,
        base_font_size,
        provider_label.map(str::to_string),
        trans_expand,
        is_portrait,
    );
    let target_y = layout_anchor_y(&layout, is_portrait);
    let active_idx = layout.active_index;
    let manual_browsing = manual_offset_target.abs() > 24.0;
    let wait_active = layout.wait_gap.is_some();
    let cur_wait_before = layout.wait_gap.as_ref().map(|w| w.before_idx);

    let reset = motion.last_track_id != track_id
        || motion.lines.len() != layout.lines.len()
        || !motion.settled;
    let width_changed = (motion.last_layout_width > 1.0
        && (pane_width - motion.last_layout_width).abs() > 2.0)
        || (motion.last_font_size > 1.0 && (base_font_size - motion.last_font_size).abs() > 0.5)
        || motion.last_is_portrait != is_portrait;
    let intro_wait = layout.wait_gap.as_ref().is_some_and(|w| w.before_idx == 0);

    if reset {
        motion.lines = (0..layout.lines.len())
            .map(|idx| {
                let line_active =
                    is_line_active_in_layout(rows, idx, pos_ms, active_idx, wait_active);
                let (alpha, blur) = target_depth_for_line_with_wait(
                    idx,
                    active_idx,
                    line_active,
                    manual_browsing,
                    intro_wait,
                );
                let init_emp = if line_active { 1.0 } else { 0.0 };
                let init_past = if is_portrait && !manual_browsing && idx < active_idx {
                    0.0
                } else {
                    1.0
                };
                LyricLineMotion {
                    scroll_y: target_scroll_for_line(&layout, idx, is_portrait),
                    vel: 0.0,
                    delay_s: 0.0,
                    emphasis: init_emp,
                    active_growth: init_emp,
                    depth_alpha: alpha,
                    depth_blur: blur,
                    was_active: line_active,
                    growth_from: init_emp,
                    growth_to: init_emp,
                    growth_elapsed_s: 0.45,
                    growth_delay_s: 0.0,
                    emp_from: init_emp,
                    emp_to: init_emp,
                    emp_elapsed_s: 0.55,
                    emp_delay_s: 0.0,
                    alpha_from: alpha,
                    alpha_to: alpha,
                    alpha_elapsed_s: 0.55,
                    alpha_delay_s: 0.0,
                    solo_alpha: if idx == active_idx { 1.0 } else { 0.0 },
                    past_alpha: init_past,
                }
            })
            .collect();
        motion.target_center_y = target_y;
        motion.manual_offset_anim = manual_offset_target;
        motion.manual_offset_vel = 0.0;
        motion.last_active_idx = Some(active_idx);
        motion.last_wait_before = cur_wait_before;
        if let Some(wait) = &layout.wait_gap {
            let gap = (wait.end_ms - wait.start_ms).max(1) as f64;
            let raw_p = ((pos_ms - wait.start_ms as f64) / gap).clamp(0.0, 1.0) as f32;
            motion.wait_alpha = 1.0;
            motion.wait_progress_anim = raw_p;
            motion.wait_progress_vel = 0.0;
            motion.active_wait = Some(wait.clone());
        } else {
            motion.wait_alpha = 0.0;
            motion.wait_progress_anim = 0.0;
            motion.wait_progress_vel = 0.0;
            motion.active_wait = None;
        }
        motion.last_track_id = track_id.to_string();
        motion.last_layout_width = pane_width;
        motion.last_font_size = base_font_size;
        motion.last_trans_expand = trans_expand;
        motion.last_is_portrait = is_portrait;
        motion.settled = !layout.lines.is_empty();
        motion.is_animating = false;
        return;
    }

    let same_anchor =
        motion.last_active_idx == Some(active_idx) && motion.last_wait_before == cur_wait_before;
    let anchor_delta = target_y - motion.target_center_y;
    let trans_changed = (trans_expand - motion.last_trans_expand).abs() > 0.0005;

    if width_changed {
        for (idx, line) in motion.lines.iter_mut().enumerate() {
            line.scroll_y = target_scroll_for_line(&layout, idx, is_portrait);
            line.vel = 0.0;
            line.delay_s = 0.0;
        }
    } else {
        if (same_anchor || trans_changed) && anchor_delta.abs() > 0.01 {
            // Keep active line viewport position pinned even if active line advances mid-toggle.
            for line in &mut motion.lines {
                line.scroll_y += anchor_delta;
            }
        }
        if !same_anchor {
            for (idx, line) in motion.lines.iter_mut().enumerate() {
                let dist = idx.abs_diff(active_idx);
                line.delay_s = if dist <= 14 {
                    let follow = (idx as isize - active_idx as isize + 1).max(0) as f32;
                    (follow * 0.042).min(0.320)
                } else {
                    ((dist as f32) * 0.018).min(0.110)
                };
            }
        }
    }

    motion.last_active_idx = Some(active_idx);
    motion.last_wait_before = cur_wait_before;
    motion.target_center_y = target_y;
    motion.last_layout_width = pane_width;
    motion.last_font_size = base_font_size;
    motion.last_trans_expand = trans_expand;
    motion.last_is_portrait = is_portrait;

    if let Some(wait) = &layout.wait_gap {
        motion.wait_alpha = (motion.wait_alpha + dt / 0.36).min(1.0);
        let gap = (wait.end_ms - wait.start_ms).max(1) as f64;
        let raw_p = ((pos_ms - wait.start_ms as f64) / gap).clamp(0.0, 1.0) as f32;
        let is_new_gap = motion
            .active_wait
            .as_ref()
            .map(|w| (w.start_ms, w.before_idx))
            != Some((wait.start_ms, wait.before_idx));
        motion.active_wait = Some(wait.clone());
        if is_new_gap {
            motion.wait_progress_anim = raw_p;
            motion.wait_progress_vel = 0.0;
        } else if is_playing {
            step_spring(
                &mut motion.wait_progress_anim,
                &mut motion.wait_progress_vel,
                raw_p,
                200.0,
                1.0,
                dt,
            );
            motion.wait_progress_anim = motion.wait_progress_anim.clamp(0.0, 1.0);
        }
    } else {
        motion.wait_alpha = (motion.wait_alpha - dt / 0.30).max(0.0);
        if motion.wait_alpha <= 0.005 {
            motion.active_wait = None;
            motion.wait_progress_vel = 0.0;
        } else if is_playing && let Some(prev_wait) = &motion.active_wait {
            let gap = (prev_wait.end_ms - prev_wait.start_ms).max(1) as f64;
            let raw_p = ((pos_ms - prev_wait.start_ms as f64) / gap).clamp(0.0, 1.0) as f32;
            step_spring(
                &mut motion.wait_progress_anim,
                &mut motion.wait_progress_vel,
                raw_p,
                200.0,
                1.0,
                dt,
            );
        }
    }

    step_spring(
        &mut motion.manual_offset_anim,
        &mut motion.manual_offset_vel,
        manual_offset_target,
        320.0,
        1.0,
        dt,
    );

    for (idx, line) in motion.lines.iter_mut().enumerate() {
        let line_target_y = target_scroll_for_line(&layout, idx, is_portrait);
        if line.delay_s > 0.0 {
            line.delay_s = (line.delay_s - dt).max(0.0);
        } else {
            step_spring(
                &mut line.scroll_y,
                &mut line.vel,
                line_target_y,
                150.0,
                0.86,
                dt,
            );
        }

        let line_active = is_line_active_in_layout(rows, idx, pos_ms, active_idx, wait_active);
        let emp_target = if line_active { 1.0 } else { 0.0 };
        let trans_delay_s = if line_active {
            let dist = idx.abs_diff(active_idx) as f32;
            ((dist * 18.0 + 110.0).min(180.0)) / 1000.0
        } else {
            0.0
        };
        if line_active != line.was_active {
            line.was_active = line_active;
            line.emp_from = line.emphasis;
            line.emp_to = emp_target;
            line.emp_elapsed_s = 0.0;
            line.emp_delay_s = trans_delay_s;

            line.growth_from = line.active_growth;
            line.growth_to = emp_target;
            line.growth_elapsed_s = 0.0;
            line.growth_delay_s = trans_delay_s;
        }

        let emp_dur = if line.emp_to > 0.5 { 0.35 } else { 0.55 };
        if line.emp_delay_s > 0.0 {
            let consume = dt.min(line.emp_delay_s);
            line.emp_delay_s = (line.emp_delay_s - consume).max(0.0);
            let rem_dt = dt - consume;
            if rem_dt > 0.0 {
                line.emp_elapsed_s = (line.emp_elapsed_s + rem_dt).min(emp_dur);
            }
        } else {
            line.emp_elapsed_s = (line.emp_elapsed_s + dt).min(emp_dur);
        }
        let emp_t = cubic_bezier_easing(0.16, 1.0, 0.3, 1.0, line.emp_elapsed_s / emp_dur);
        line.emphasis = line.emp_from + (line.emp_to - line.emp_from) * emp_t;

        if line.growth_delay_s > 0.0 {
            let consume = dt.min(line.growth_delay_s);
            line.growth_delay_s = (line.growth_delay_s - consume).max(0.0);
            let rem_dt = dt - consume;
            if rem_dt > 0.0 {
                line.growth_elapsed_s = (line.growth_elapsed_s + rem_dt).min(0.45);
            }
        } else {
            line.growth_elapsed_s = (line.growth_elapsed_s + dt).min(0.45);
        }
        let growth_t = cubic_bezier_easing(0.16, 1.0, 0.3, 1.0, line.growth_elapsed_s / 0.45);
        line.active_growth = line.growth_from + (line.growth_to - line.growth_from) * growth_t;

        let (t_alpha, t_blur) = target_depth_for_line_with_wait(
            idx,
            active_idx,
            line_active,
            manual_browsing,
            intro_wait,
        );
        if (t_alpha - line.alpha_to).abs() > 0.001 {
            line.alpha_from = line.depth_alpha;
            line.alpha_to = t_alpha;
            line.alpha_elapsed_s = 0.0;
            line.alpha_delay_s = trans_delay_s;
        }
        if line.alpha_delay_s > 0.0 {
            let consume = dt.min(line.alpha_delay_s);
            line.alpha_delay_s = (line.alpha_delay_s - consume).max(0.0);
            let rem_dt = dt - consume;
            if rem_dt > 0.0 {
                line.alpha_elapsed_s = (line.alpha_elapsed_s + rem_dt).min(0.55);
            }
        } else {
            line.alpha_elapsed_s = (line.alpha_elapsed_s + dt).min(0.55);
        }
        let alpha_t = cubic_bezier_easing(0.16, 1.0, 0.3, 1.0, line.alpha_elapsed_s / 0.55);
        line.depth_alpha = line.alpha_from + (line.alpha_to - line.alpha_from) * alpha_t;
        let depth_blend = (dt / 0.55).clamp(0.0, 1.0);
        line.depth_blur += (t_blur - line.depth_blur) * depth_blend;

        // Portrait Player single-line fade (`soloAlpha`, `Main.kt:13154-13158`: 380ms)
        let solo_target = if idx == active_idx { 1.0 } else { 0.0 };
        let solo_step = dt / 0.38;
        if line.solo_alpha < solo_target {
            line.solo_alpha = (line.solo_alpha + solo_step).min(solo_target);
        } else if line.solo_alpha > solo_target {
            line.solo_alpha = (line.solo_alpha - solo_step).max(solo_target);
        }

        // Portrait Lyrics past-line fade (`pastAlpha`, `Main.kt:13162-13170`: 700ms hide / 260ms restore)
        let past_target = if is_portrait && !manual_browsing && idx < active_idx {
            0.0
        } else {
            1.0
        };
        if line.past_alpha > past_target {
            line.past_alpha = (line.past_alpha - dt / 0.70).max(0.0);
        } else if line.past_alpha < past_target {
            line.past_alpha = (line.past_alpha + dt / 0.26).min(1.0);
        }
    }

    let mut animating = (motion.wait_alpha > 0.005 && motion.wait_alpha < 0.995)
        || (motion.active_wait.is_some() && is_playing)
        || (motion.manual_offset_anim - manual_offset_target).abs() > 0.35
        || motion.manual_offset_vel.abs() > 1.5;
    if !animating {
        for (idx, line) in motion.lines.iter().enumerate() {
            if idx.abs_diff(active_idx) > 12 {
                continue;
            }
            let line_target_y = target_scroll_for_line(&layout, idx, is_portrait);
            let emp_dur = if line.emp_to > 0.5 { 0.35 } else { 0.55 };
            let line_active = is_line_active_in_layout(rows, idx, pos_ms, active_idx, wait_active);
            let (_, t_blur) = target_depth_for_line_with_wait(
                idx,
                active_idx,
                line_active,
                manual_browsing,
                intro_wait,
            );
            let solo_target = if idx == active_idx { 1.0 } else { 0.0 };
            let past_target = if is_portrait && !manual_browsing && idx < active_idx {
                0.0
            } else {
                1.0
            };
            if (line.scroll_y - line_target_y).abs() > 0.35
                || line.vel.abs() > 1.5
                || line.delay_s > 0.0
                || line.emp_delay_s > 0.0
                || line.emp_elapsed_s < emp_dur
                || line.growth_delay_s > 0.0
                || line.growth_elapsed_s < 0.45
                || line.alpha_delay_s > 0.0
                || line.alpha_elapsed_s < 0.55
                || (line.depth_blur - t_blur).abs() > 0.08
                || (line.solo_alpha - solo_target).abs() > 0.005
                || (line.past_alpha - past_target).abs() > 0.005
            {
                animating = true;
                break;
            }
        }
    }
    motion.is_animating = animating;
}

fn portrait_provider_and_anchor(
    height: f32,
    has_provider: bool,
    intro_wait: bool,
    line0_y: f32,
    m0_scroll: f32,
) -> (f32, f32) {
    let base_anchor_y = height * 0.02;
    let raw_provider_y = if intro_wait {
        base_anchor_y - 38.0
    } else {
        line0_y + (base_anchor_y - m0_scroll) - 38.0
    };
    let start_shift = if has_provider {
        let need = (4.0 - raw_provider_y).max(0.0);
        if intro_wait {
            need
        } else {
            let fade = (1.0 - ((m0_scroll - line0_y).max(0.0) / 38.0)).clamp(0.0, 1.0);
            need * fade
        }
    } else {
        0.0
    };
    let center_y = base_anchor_y + start_shift;
    let base_label_y = raw_provider_y + start_shift;
    (center_y, base_label_y)
}

impl canvas::Program<Message> for LyricsCanvasProgram {
    type State = LyricsCanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        if state.last_track_id.as_deref() != Some(self.track_id.as_str()) {
            state.last_track_id = Some(self.track_id.clone());
            state.hovered_row = None;
            state.drag_start_y = None;
            state.last_drag_y = None;
            state.drag_moved = false;
        }

        let layout = build_layout_with_opts(
            &self.rows,
            self.pos_ms,
            bounds.width,
            self.font_size,
            self.provider_label.clone(),
            self.trans_expand,
            self.is_portrait,
        );
        let live_center_y = layout_anchor_y(&layout, self.is_portrait);
        let manual_offset = self.motion.manual_offset_anim;
        let intro_wait = layout.wait_gap.as_ref().is_some_and(|w| w.before_idx == 0);
        let center_y = if self.is_portrait {
            let line0_y = layout.lines.first().map_or(0.0, |l| l.box_top);
            let m0_scroll = self
                .motion
                .lines
                .first()
                .map_or(live_center_y, |m| m.scroll_y);
            portrait_provider_and_anchor(
                bounds.height,
                self.provider_label.is_some(),
                intro_wait,
                line0_y,
                m0_scroll,
            )
            .0
        } else {
            bounds.height * 0.39
        };

        let line_offset_for = |idx: usize| -> f32 {
            let scroll_y = self
                .motion
                .lines
                .get(idx)
                .map_or(live_center_y, |m| m.scroll_y);
            center_y - scroll_y + manual_offset
        };

        match event {
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if cursor.is_over(bounds) {
                    let dy = match delta {
                        mouse::ScrollDelta::Lines { y, .. } => y * 56.0,
                        mouse::ScrollDelta::Pixels { y, .. } => *y,
                    };
                    return Some(Action::publish(Message::LyricsWheelScroll(dy)).and_capture());
                }
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(start_y) = state.drag_start_y
                    && let Some(pos) = cursor.position_in(bounds)
                {
                    if !state.drag_moved && (pos.y - start_y).abs() > 6.0 {
                        state.drag_moved = true;
                    }
                    if state.drag_moved {
                        let prev = state.last_drag_y.unwrap_or(start_y);
                        let step_dy = pos.y - prev;
                        state.last_drag_y = Some(pos.y);
                        if step_dy.abs() > 0.1 {
                            return Some(
                                Action::publish(Message::LyricsDragScroll(step_dy)).and_capture(),
                            );
                        }
                        return Some(Action::capture());
                    }
                }
                let mut next_hover = None;
                if let Some(pos) = cursor.position_in(bounds) {
                    for line in layout.lines.iter() {
                        let screen_top = line.y_top + line_offset_for(line.row_index);
                        if pos.y >= (screen_top - 8.0) && pos.y <= (screen_top + line.height + 8.0)
                        {
                            next_hover = Some(line.row_index);
                            break;
                        }
                    }
                }
                if next_hover != state.hovered_row {
                    state.hovered_row = next_hover;
                    return Some(Action::request_redraw().and_capture());
                }
                if cursor.is_over(bounds) {
                    return Some(Action::capture());
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.drag_start_y = Some(pos.y);
                    state.last_drag_y = Some(pos.y);
                    state.drag_moved = false;
                    return Some(Action::request_redraw().and_capture());
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_moved = state.drag_moved;
                let was_pressed = state.drag_start_y.is_some();
                state.drag_start_y = None;
                state.last_drag_y = None;
                state.drag_moved = false;
                if was_pressed
                    && !was_moved
                    && let Some(pos) = cursor.position_in(bounds)
                {
                    if self.controls_hidden_portrait && pos.y >= bounds.height - 220.0 {
                        return Some(Action::publish(Message::LyricsBottomRevealTap).and_capture());
                    }
                    for line in layout.lines.iter() {
                        let screen_top = line.y_top + line_offset_for(line.row_index);
                        if pos.y >= (screen_top - 8.0) && pos.y <= (screen_top + line.height + 8.0)
                        {
                            return Some(
                                Action::publish(Message::SeekToLyric(line.start_ms)).and_capture(),
                            );
                        }
                    }
                }
                if was_pressed {
                    return Some(Action::capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    let local_y = position.y - bounds.y;
                    state.drag_start_y = Some(local_y);
                    state.last_drag_y = Some(local_y);
                    state.drag_moved = false;
                    return Some(Action::request_redraw().and_capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                if let Some(start_y) = state.drag_start_y {
                    let local_y = position.y - bounds.y;
                    if !state.drag_moved && (local_y - start_y).abs() > 6.0 {
                        state.drag_moved = true;
                    }
                    if state.drag_moved {
                        let prev = state.last_drag_y.unwrap_or(start_y);
                        let step_dy = local_y - prev;
                        state.last_drag_y = Some(local_y);
                        if step_dy.abs() > 0.1 {
                            return Some(
                                Action::publish(Message::LyricsDragScroll(step_dy)).and_capture(),
                            );
                        }
                    }
                    return Some(Action::capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. }) => {
                let was_moved = state.drag_moved;
                let was_pressed = state.drag_start_y.is_some();
                state.drag_start_y = None;
                state.last_drag_y = None;
                state.drag_moved = false;
                if was_pressed && !was_moved && bounds.contains(*position) {
                    let local_y = position.y - bounds.y;
                    if self.controls_hidden_portrait && local_y >= bounds.height - 220.0 {
                        return Some(Action::publish(Message::LyricsBottomRevealTap).and_capture());
                    }
                    for line in layout.lines.iter() {
                        let screen_top = line.y_top + line_offset_for(line.row_index);
                        if local_y >= (screen_top - 8.0)
                            && local_y <= (screen_top + line.height + 8.0)
                        {
                            return Some(
                                Action::publish(Message::SeekToLyric(line.start_ms)).and_capture(),
                            );
                        }
                    }
                }
                if was_pressed {
                    return Some(Action::capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                let was_pressed = state.drag_start_y.is_some();
                state.drag_start_y = None;
                state.last_drag_y = None;
                state.drag_moved = false;
                was_pressed.then(Action::capture)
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

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) && state.hovered_row.is_some() {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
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
        LAST_LYRICS_CANVAS_WIDTH_BITS.store(bounds.width.to_bits(), Ordering::Relaxed);
        let mut frame = Frame::new(renderer, bounds.size());
        let layout = build_layout_with_opts(
            &self.rows,
            self.pos_ms,
            bounds.width,
            self.font_size,
            self.provider_label.clone(),
            self.trans_expand,
            self.is_portrait,
        );
        let horiz_pad = if self.is_portrait {
            PORTRAIT_HORIZ_PAD
        } else {
            HORIZ_PAD
        };
        let live_center_y = layout_anchor_y(&layout, self.is_portrait);
        let width_changed = self.motion.last_layout_width > 1.0
            && (bounds.width - self.motion.last_layout_width).abs() > 2.0;
        let trans_changed = (self.trans_expand - self.motion.last_trans_expand).abs() > 0.0005;
        let resize_comp =
            if layout.lines.len() == self.motion.lines.len() && (width_changed || trans_changed) {
                live_center_y - self.motion.target_center_y
            } else {
                0.0
            };
        let manual_offset = if self.motion.settled {
            self.motion.manual_offset_anim
        } else {
            self.manual_offset
        } + self.appear_offset_y;

        let global_alpha = self.alpha_mul.clamp(0.0, 1.0);
        let edge_fade = |y_screen: f32| -> f32 {
            lyrics_canvas_edge_fade(y_screen, bounds.height, self.is_portrait, global_alpha)
        };
        let span_edge_fade = |top_y: f32, bot_y: f32| -> f32 {
            edge_fade(top_y)
                .min(edge_fade(bot_y))
                .min(edge_fade((top_y + bot_y) * 0.5))
        };
        let span_edge_fade_for_emphasis = |top_y: f32, bot_y: f32, emp: f32| -> f32 {
            lyrics_canvas_active_edge_fade(
                top_y,
                bounds.height,
                self.is_portrait,
                global_alpha,
                emp,
            )
            .min(lyrics_canvas_active_edge_fade(
                bot_y,
                bounds.height,
                self.is_portrait,
                global_alpha,
                emp,
            ))
            .min(lyrics_canvas_active_edge_fade(
                (top_y + bot_y) * 0.5,
                bounds.height,
                self.is_portrait,
                global_alpha,
                emp,
            ))
        };

        let draw_wait = self
            .motion
            .active_wait
            .as_ref()
            .or(layout.wait_gap.as_ref());
        let wait_vis_alpha = if self.motion.settled {
            self.motion.wait_alpha
        } else if layout.wait_gap.is_some() {
            1.0
        } else {
            0.0
        };
        let intro_wait_active =
            draw_wait.is_some_and(|w| w.before_idx == 0) && wait_vis_alpha > 0.05;
        let line0_y = layout.lines.first().map_or(0.0, |l| l.box_top);
        let m0_scroll = self
            .motion
            .lines
            .first()
            .map_or(live_center_y, |m| m.scroll_y + resize_comp);
        let (center_y, base_label_y) = if self.is_portrait {
            portrait_provider_and_anchor(
                bounds.height,
                self.provider_label.is_some(),
                intro_wait_active,
                line0_y,
                m0_scroll,
            )
        } else {
            let c_y = bounds.height * 0.39;
            (c_y, 0.0)
        };

        if let Some(label) = &layout.provider_label {
            let label_y = if self.is_portrait {
                base_label_y + manual_offset
            } else {
                let line0_active_scroll_y = layout
                    .lines
                    .first()
                    .map_or(live_center_y, |l| l.y_top + l.height * 0.5);
                let line0_height = layout.lines.first().map_or(56.0, |l| l.height);
                compute_provider_label_y(
                    center_y,
                    line0_height,
                    m0_scroll,
                    line0_active_scroll_y,
                    manual_offset,
                )
            };
            let ef = edge_fade(label_y);
            if ef > 0.01 && label_y > -30.0 && label_y < bounds.height + 20.0 {
                frame.fill_text(Text {
                    content: label.clone(),
                    position: Point::new(bounds.width * 0.5, label_y),
                    align_x: iced::alignment::Horizontal::Center.into(),
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.52 * ef),
                    size: iced::Pixels(15.0),
                    font: FONT_MEDIUM,
                    ..Text::default()
                });
            }
        }

        // Wait Indicator (`note` or `ring`, `LyricsWaitIndicators.kt` / `Main.kt:12889-12910`)
        if wait_vis_alpha > 0.005
            && let Some(wait) = draw_wait
        {
            let (_, slot_h) = portrait_wait_metrics(self.font_size);
            let wy = if self.is_portrait {
                center_y + slot_h * 0.4737 + manual_offset
            } else {
                center_y + manual_offset
            };
            let ef = edge_fade(wy) * wait_vis_alpha;
            if ef > 0.01 && wy > -72.0 && wy < bounds.height + 72.0 {
                let landscape_scale = if !self.is_portrait && bounds.width > 420.0 {
                    1.3
                } else {
                    1.0
                };
                let progress = if self.motion.settled {
                    self.motion.wait_progress_anim
                } else {
                    let gap = (wait.end_ms - wait.start_ms).max(1) as f64;
                    ((self.pos_ms - wait.start_ms as f64) / gap).clamp(0.0, 1.0) as f32
                };
                draw_wait_indicator(
                    &mut frame,
                    bounds.width,
                    wy,
                    wait,
                    progress,
                    landscape_scale,
                    &self.wait_style,
                    ef,
                    self.is_portrait,
                    horiz_pad,
                    self.font_size,
                );
            }
        }

        let (sub_size, sub_h) = lyrics_sub_metrics_with_opts(self.font_size, self.is_portrait);

        let can_use_inactive_cache = !self.is_portrait
            && self.motion.settled
            && !self.motion.is_animating
            && self.manual_offset.abs() <= 0.5
            && state.hovered_row.is_none()
            && (self.trans_expand <= 0.001 || self.trans_expand >= 0.999)
            && self.alpha_mul >= 0.999
            && self.font == LYRICS_DISPLAY_BOLD
            && bounds.width >= 320.0
            && bounds.height >= 240.0;
        let (cached_inactive_img, baked_rows) = if can_use_inactive_cache {
            let key = build_inactive_layer_key(
                &self.track_id,
                bounds,
                self.font_size,
                &layout,
                &self.rows,
                &self.motion,
                draw_wait.is_some() && wait_vis_alpha > 0.05,
                self.trans_alpha,
                self.trans_expand >= 0.999,
                resize_comp,
                manual_offset,
                center_y,
                live_center_y,
            );
            get_or_compose_inactive_blurred_layer(
                key,
                bounds,
                &layout,
                &self.rows,
                &self.motion,
                self.font,
                self.trans_alpha,
                self.trans_expand,
                sub_size,
                sub_h,
                horiz_pad,
                center_y,
                live_center_y,
                resize_comp,
                manual_offset,
                intro_wait_active,
                &edge_fade,
            )
        } else {
            (None, HashSet::new())
        };
        if let Some(ref img) = cached_inactive_img {
            frame.draw_image(
                Rectangle::new(Point::ORIGIN, bounds.size()),
                canvas::Image::new(img.clone())
                    .filter_method(FilterMethod::Linear)
                    .opacity(1.0_f32),
            );
        }

        let safe_top_zone = bounds.height * if self.is_portrait { 0.02 } else { 0.20 };
        let safe_bot_zone = bounds.height * if self.is_portrait { 0.82 } else { 0.80 };
        for line in layout.lines.iter() {
            if baked_rows.contains(&line.row_index) {
                continue;
            }
            let m_opt = self.motion.lines.get(line.row_index);
            let scroll_y = m_opt.map_or(live_center_y, |m| m.scroll_y + resize_comp);
            let line_offset_y = center_y - scroll_y + manual_offset;
            let screen_top = line.y_top + line_offset_y;
            if screen_top + line.height < -24.0 || screen_top > bounds.height + 24.0 {
                continue;
            }
            let past_mul = if self.is_portrait {
                m_opt.map_or(1.0, |m| m.past_alpha)
            } else {
                1.0
            };
            if past_mul <= 0.01 {
                continue;
            }
            let ef = span_edge_fade(screen_top, screen_top + line.height) * past_mul;

            let line_active = is_line_active_in_layout(
                &self.rows,
                line.row_index,
                self.pos_ms,
                layout.active_index,
                layout.wait_gap.is_some(),
            );
            let is_hovered = state.hovered_row == Some(line.row_index);
            let manual_browsing = self.manual_offset.abs() > 24.0;

            let (fallback_alpha, fallback_blur) = target_depth_for_line_with_wait(
                line.row_index,
                layout.active_index,
                line_active,
                manual_browsing,
                intro_wait_active,
            );
            let emphasis = m_opt.map_or(if line_active { 1.0 } else { 0.0 }, |m| m.emphasis);
            let active_growth =
                m_opt.map_or(if line_active { 1.0 } else { 0.0 }, |m| m.active_growth);
            let dist_alpha = m_opt.map_or(fallback_alpha, |m| m.depth_alpha);
            let raw_blur = if is_hovered || line_active || manual_browsing {
                0.0
            } else {
                m_opt.map_or(fallback_blur, |m| m.depth_blur)
            };
            let blur_r = raw_blur.clamp(0.0, 10.0);
            if dist_alpha <= 0.01 && emphasis <= 0.01 {
                continue;
            }

            if is_hovered {
                frame.fill_rectangle(
                    Point::new(horiz_pad - 12.0, screen_top - 6.0),
                    Size::new(
                        (bounds.width - horiz_pad * 2.0 + 24.0).max(40.0),
                        line.height + 10.0,
                    ),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.07 * ef),
                );
            }

            let bg_scale: f32 = if self.rows[line.row_index].is_background {
                0.78
            } else {
                1.0
            };
            let line_scale = 1.0 + 0.10 * active_growth;
            let pivot_y = screen_top + line.main_height * 0.5;
            let anchor_x = match line.align {
                LineAlign::Left => horiz_pad,
                LineAlign::Center => horiz_pad + line.pane_width * 0.5,
                LineAlign::Right => horiz_pad + line.pane_width,
            };
            let base_inactive_alpha = if is_hovered && !line_active {
                0.62
            } else {
                0.40 * dist_alpha
            };

            let in_edge_fade_zone = (screen_top - 18.0) < safe_top_zone
                || (screen_top + line.height + 22.0) > safe_bot_zone;
            let can_use_line_sprite = !line_active
                && !is_hovered
                && emphasis <= 0.005
                && blur_r > 0.15
                && active_growth.abs() <= 0.01
                && (self.trans_expand <= 0.001 || self.trans_expand >= 0.999)
                && global_alpha > 0.01
                && self.font == LYRICS_DISPLAY_BOLD
                && bounds.width >= 200.0
                && bounds.height >= 160.0
                && can_bake_line_optical(line, self.font, self.trans_alpha, self.trans_expand);
            if can_use_line_sprite {
                let has_trans = !line.translated_lines.is_empty()
                    && self.trans_alpha > 0.001
                    && self.trans_expand >= 0.999;
                let blur_step_q = (blur_r * 2.0).round() as i32;
                let eff_blur_r = (blur_step_q as f32 * 0.5).clamp(0.15, 10.0);
                let dist_alpha_q = if has_trans {
                    (dist_alpha.clamp(0.0, 1.0) * 100.0).round() as i32
                } else {
                    100
                };
                let key = InactiveLineSpriteKey {
                    track_id: self.track_id.clone(),
                    row_index: line.row_index,
                    is_portrait: self.is_portrait,
                    pane_w_q: (line.pane_width * 2.0).round() as i32,
                    horiz_pad_q: (horiz_pad * 2.0).round() as i32,
                    font_size_q: (line.font_size * 10.0).round() as i32,
                    blur_step_q,
                    has_trans,
                    dist_alpha_q,
                    trans_alpha_q: if has_trans {
                        (self.trans_alpha * 100.0).round() as i32
                    } else {
                        0
                    },
                    row_fingerprint: single_row_geometry_fingerprint(
                        line,
                        self.rows.get(line.row_index),
                    ),
                };
                let sprite = get_or_compose_inactive_line_sprite(
                    key.clone(),
                    line,
                    bounds.width,
                    horiz_pad,
                    sub_size,
                    sub_h,
                    eff_blur_r,
                    has_trans,
                    self.trans_alpha,
                    dist_alpha_q as f32 / 100.0,
                );
                let (draw_img, draw_op) = if in_edge_fade_zone {
                    let faded_img = get_or_compose_edge_faded_line_sprite(
                        key,
                        &sprite,
                        screen_top,
                        bounds.height,
                        self.is_portrait,
                        1.0,
                    );
                    let op = if has_trans {
                        (bg_scale * global_alpha * past_mul).clamp(0.0, 1.0)
                    } else {
                        (dist_alpha * bg_scale * global_alpha * past_mul).clamp(0.0, 1.0)
                    };
                    (faded_img, op)
                } else {
                    let op = if has_trans {
                        (bg_scale * ef).clamp(0.0, 1.0)
                    } else {
                        (dist_alpha * bg_scale * ef).clamp(0.0, 1.0)
                    };
                    (sprite.image, op)
                };
                if let Some(ref line_img) = draw_img
                    && draw_op > 0.004
                {
                    frame.draw_image(
                        Rectangle::new(
                            Point::new(sprite.x_origin, screen_top - sprite.pad_top),
                            Size::new(sprite.logical_w, sprite.logical_h),
                        ),
                        canvas::Image::new(line_img.clone())
                            .filter_method(FilterMethod::Linear)
                            .opacity(draw_op),
                    );
                }
                continue;
            }

            if !line.words.is_empty() {
                let mut wi = 0_usize;
                while wi < line.words.len() {
                    let gid = line.words[wi].group_id;
                    let wy_raw = line.words[wi].y;
                    let mut wend = wi + 1;
                    while wend < line.words.len()
                        && line.words[wend].group_id == gid
                        && (line.words[wend].y - wy_raw).abs() < 1.0
                    {
                        wend += 1;
                    }
                    let base_wy = screen_top + (wy_raw - line.y_top);
                    let wy = pivot_y + (base_wy - pivot_y) * line_scale;
                    let w_font_size = line.font_size * line_scale;
                    let w_ef = span_edge_fade_for_emphasis(wy, wy + w_font_size, emphasis)
                        * past_mul
                        * bg_scale;
                    if w_ef <= 0.005 {
                        wi = wend;
                        continue;
                    }
                    let scaled_group: Vec<WordPlacement> = line.words[wi..wend]
                        .iter()
                        .map(|word| WordPlacement {
                            text: word.text.clone(),
                            start_ms: word.start_ms,
                            end_ms: word.end_ms,
                            x: anchor_x + (word.x - anchor_x) * line_scale,
                            y: word.y,
                            is_rtl: word.is_rtl,
                            group_id: word.group_id,
                            char_widths: word.char_widths.iter().map(|w| w * line_scale).collect(),
                        })
                        .collect();
                    if emphasis <= 0.005 {
                        for scaled_word in &scaled_group {
                            draw_vector_word_inactive(
                                &mut frame,
                                scaled_word,
                                wy,
                                w_font_size,
                                (base_inactive_alpha * w_ef).clamp(0.0, 1.0),
                                blur_r,
                                self.font,
                            );
                        }
                    } else {
                        draw_floating_word_group(
                            &mut frame,
                            &scaled_group,
                            wy,
                            self.pos_ms,
                            emphasis,
                            dist_alpha,
                            is_hovered && !line_active,
                            w_font_size,
                            w_ef,
                            self.font,
                        );
                    }
                    wi = wend;
                }
            } else if !line.plain_segments.is_empty() {
                let seg_base_a = (base_inactive_alpha + (1.0 - base_inactive_alpha) * emphasis)
                    .clamp(0.0, 1.0)
                    * past_mul
                    * bg_scale;
                for seg in &line.plain_segments {
                    let x = anchor_x + (seg.x - anchor_x) * line_scale;
                    let sy = pivot_y + (screen_top + seg.y_rel - pivot_y) * line_scale;
                    let fs = line.font_size * line_scale;
                    let a = seg_base_a * span_edge_fade_for_emphasis(sy, sy + fs, emphasis);
                    if a <= 0.005 {
                        continue;
                    }
                    draw_depth_text(
                        &mut frame,
                        &seg.text,
                        Point::new(x, sy),
                        Color::from_rgba(1.0, 1.0, 1.0, a),
                        fs,
                        self.font,
                        blur_r,
                    );
                }
            } else {
                // Plain LRC fallback with smooth KMP active/inactive alpha & alignment
                let plain_base_a = (base_inactive_alpha + (1.0 - base_inactive_alpha) * emphasis)
                    .clamp(0.0, 1.0)
                    * past_mul
                    * bg_scale;
                let unscaled_lh = if self.is_portrait {
                    line.font_size * 1.42
                } else {
                    line.font_size * WRAP_LINE_GAP
                };
                for (li, text_row) in line.wrapped_plain_lines.iter().enumerate() {
                    let base_w = estimate_text_width(text_row, line.font_size);
                    let x_unscaled =
                        horiz_pad + align_offset_x(line.align, line.pane_width, base_w);
                    let x = anchor_x + (x_unscaled - anchor_x) * line_scale;
                    let sy =
                        pivot_y + (screen_top + (li as f32) * unscaled_lh - pivot_y) * line_scale;
                    let fs = line.font_size * line_scale;
                    let a = plain_base_a * span_edge_fade_for_emphasis(sy, sy + fs, emphasis);
                    if a <= 0.005 {
                        continue;
                    }
                    draw_depth_text(
                        &mut frame,
                        text_row,
                        Point::new(x, sy),
                        Color::from_rgba(1.0, 1.0, 1.0, a),
                        fs,
                        self.font,
                        blur_r,
                    );
                }
            }

            // Pronunciation / romanized & translated sublines
            let sub_base_alpha =
                (0.72 * emphasis + base_inactive_alpha * (1.0 - emphasis)) * past_mul * bg_scale;
            if line.has_roman_tokens && !line.roman_tokens.is_empty() {
                for tok in &line.roman_tokens {
                    let x = anchor_x + (tok.x_offset - anchor_x) * line_scale;
                    let base_ty = screen_top + tok.y_offset;
                    let sy = pivot_y + (base_ty - pivot_y) * line_scale;
                    let fs = tok.font_size * line_scale;
                    let sub_alpha =
                        sub_base_alpha * span_edge_fade_for_emphasis(sy, sy + fs, emphasis);
                    if sub_alpha <= 0.005 {
                        continue;
                    }
                    draw_depth_text(
                        &mut frame,
                        &tok.latin,
                        Point::new(x, sy),
                        Color::from_rgba(1.0, 1.0, 1.0, sub_alpha),
                        fs,
                        self.font,
                        blur_r,
                    );
                }
            } else {
                for (ri, rline) in line.romanized_lines.iter().enumerate() {
                    let row_w = estimate_text_width(rline, sub_size);
                    let base_x = horiz_pad + align_offset_x(line.align, line.pane_width, row_w);
                    let x = anchor_x + (base_x - anchor_x) * line_scale;
                    let base_sy = (line.roman_y + line_offset_y) + (ri as f32) * sub_h;
                    let sy = pivot_y + (base_sy - pivot_y) * line_scale;
                    let fs = sub_size * line_scale;
                    let sub_alpha =
                        sub_base_alpha * span_edge_fade_for_emphasis(sy, sy + fs, emphasis);
                    if sub_alpha <= 0.005 {
                        continue;
                    }
                    draw_depth_text(
                        &mut frame,
                        rline,
                        Point::new(x, sy),
                        Color::from_rgba(1.0, 1.0, 1.0, sub_alpha),
                        fs,
                        self.font,
                        blur_r,
                    );
                }
            }

            if !line.translated_lines.is_empty()
                && self.trans_alpha > 0.001
                && self.trans_expand > 0.001
            {
                let trans_base_alpha =
                    (0.32 + 0.40 * emphasis) * past_mul * bg_scale * self.trans_alpha;
                let base_clip_top = line.trans_y + line_offset_y - 2.0;
                let clip_top = pivot_y + (base_clip_top - pivot_y) * line_scale;
                let reveal_h = (((line.translated_lines.len() as f32) * sub_h + 6.0)
                    * self.trans_expand.clamp(0.0, 1.0))
                    * line_scale;
                if clip_top + reveal_h > 0.0 && clip_top < bounds.height {
                    let draw_trans_rows = |target_frame: &mut Frame| {
                        for (ti, tline) in line.translated_lines.iter().enumerate() {
                            let row_w = estimate_text_width(tline, sub_size);
                            let base_x =
                                horiz_pad + align_offset_x(line.align, line.pane_width, row_w);
                            let x = anchor_x + (base_x - anchor_x) * line_scale;
                            let base_sy = (line.trans_y + line_offset_y) + (ti as f32) * sub_h;
                            let sy = pivot_y + (base_sy - pivot_y) * line_scale;
                            let fs = sub_size * line_scale;
                            let trans_alpha = trans_base_alpha
                                * span_edge_fade_for_emphasis(sy, sy + fs, emphasis);
                            if trans_alpha <= 0.005 {
                                continue;
                            }
                            draw_depth_text(
                                target_frame,
                                tline,
                                Point::new(x, sy),
                                Color::from_rgba(1.0, 1.0, 1.0, trans_alpha),
                                fs,
                                self.font,
                                blur_r,
                            );
                        }
                    };
                    if self.trans_expand >= 0.999 {
                        draw_trans_rows(&mut frame);
                    } else {
                        frame.with_clip(
                            Rectangle::new(
                                Point::new(0.0, clip_top),
                                Size::new(bounds.width, reveal_h.max(1.0)),
                            ),
                            draw_trans_rows,
                        );
                    }
                }
            }
        }

        if !self.songwriters.is_empty()
            && let Some(last_line) = layout.lines.last()
        {
            let m_last = self.motion.lines.get(last_line.row_index);
            let scroll_y = m_last.map_or(live_center_y, |m| m.scroll_y + resize_comp);
            let last_offset_y = center_y - scroll_y + manual_offset;
            let footer_y = last_line.y_top + last_line.height + last_offset_y + 24.0;
            let ef = edge_fade(footer_y + 18.0);
            if ef > 0.01 && footer_y > -60.0 && footer_y < bounds.height + 40.0 {
                frame.stroke(
                    &Path::line(
                        Point::new(horiz_pad, footer_y),
                        Point::new((bounds.width - horiz_pad).max(horiz_pad + 40.0), footer_y),
                    ),
                    Stroke::default()
                        .with_width(1.0)
                        .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.24 * ef)),
                );
                let written_text = format!("Written By: {}", self.songwriters.join(", "));
                let footer_wrap_w = (bounds.width - horiz_pad * 2.0).max(160.0);
                let wrapped = wrap_plain_text(&written_text, footer_wrap_w, 15.0);
                for (fi, wline) in wrapped.into_iter().enumerate() {
                    let ly = footer_y + 14.0 + (fi as f32) * 20.0;
                    let l_ef = edge_fade(ly);
                    if l_ef > 0.01 && ly > -30.0 && ly < bounds.height + 20.0 {
                        frame.fill_text(Text {
                            content: wline,
                            position: Point::new(horiz_pad, ly),
                            align_x: iced::alignment::Horizontal::Left.into(),
                            color: Color::from_rgba(1.0, 1.0, 1.0, 0.52 * l_ef),
                            size: iced::Pixels(15.0),
                            font: FONT_MEDIUM,
                            ..Text::default()
                        });
                    }
                }
            }
        }

        vec![frame.into_geometry()]
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_cropped_blur_tier(
    frame: &mut Frame,
    x: f32,
    baseline_y: f32,
    em_scale: f32,
    sp: &CroppedAlphaSprite,
    alpha: f32,
    weight: f32,
) {
    let op = (alpha * weight).clamp(0.0, 1.0);
    if op > 0.004 {
        let sx = x - sp.origin_x_em * em_scale;
        let sy = baseline_y - sp.baseline_offset_em * em_scale;
        let sw = (sp.width as f32 / GLOW_EM_PX) * em_scale;
        let sh = (sp.height as f32 / GLOW_EM_PX) * em_scale;
        frame.draw_image(
            Rectangle::new(Point::new(sx, sy), Size::new(sw, sh)),
            canvas::Image::new(sp.image.clone())
                .filter_method(FilterMethod::Linear)
                .opacity(op),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_optical_blurred_char(
    frame: &mut Frame,
    ch: char,
    x: f32,
    baseline_y: f32,
    em_scale: f32,
    alpha: f32,
    blur_r: f32,
) -> bool {
    let Some(sprite) = inter_glyph_blur_sprite(ch) else {
        return false;
    };
    // Scale logical pixel blur at the canonical 28px baseline so higher-resolution 44px
    // glyph sprites stay crisp and smoothly defocused instead of over-blurring.
    let eff_blur = (blur_r * (28.0 / em_scale.max(10.0))).clamp(0.0, 14.0);
    let atten = if eff_blur > 9.0 {
        1.0 - ((eff_blur - 9.0) / 14.0).clamp(0.0, 0.35)
    } else {
        1.0
    };
    let eff_alpha = (alpha * atten).clamp(0.0, 1.0);

    if eff_blur < 2.0 {
        let t = ((eff_blur - 0.15) / 1.85).clamp(0.0, 1.0);
        if t < 0.98
            && let Some(sharp) = inter_glyph_sharp_sprite(ch)
        {
            let sharp_op = (eff_alpha * (1.0 - t)).clamp(0.0, 1.0);
            if sharp_op > 0.004 {
                draw_sharp_glyph_sprite(frame, &sharp, x, baseline_y, em_scale, sharp_op);
            }
        }
        draw_cropped_blur_tier(frame, x, baseline_y, em_scale, &sprite.tier1, eff_alpha, t);
    } else if eff_blur < 5.0 {
        let t = ((eff_blur - 2.0) / 3.0).clamp(0.0, 1.0);
        draw_cropped_blur_tier(
            frame,
            x,
            baseline_y,
            em_scale,
            &sprite.tier1,
            eff_alpha,
            1.0 - t,
        );
        draw_cropped_blur_tier(frame, x, baseline_y, em_scale, &sprite.tier2, eff_alpha, t);
    } else {
        let t = ((eff_blur - 5.0) / 4.0).clamp(0.0, 1.0);
        draw_cropped_blur_tier(
            frame,
            x,
            baseline_y,
            em_scale,
            &sprite.tier2,
            eff_alpha,
            1.0 - t,
        );
        draw_cropped_blur_tier(frame, x, baseline_y, em_scale, &sprite.tier3, eff_alpha, t);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn blend_alpha_sprite(
    acc_a: &mut [f32],
    buf_w: usize,
    buf_h: usize,
    sx: f32,
    sy: f32,
    alpha_u8: &[u8],
    sp_w: u32,
    sp_h: u32,
    origin_x_em: f32,
    baseline_offset_em: f32,
    em_px_const: f32,
    x: f32,
    baseline_y: f32,
    em_scale: f32,
    op: f32,
) {
    let opacity = op.clamp(0.0, 1.0);
    if opacity <= 0.004 || sp_w == 0 || sp_h == 0 {
        return;
    }
    let dx = x - origin_x_em * em_scale;
    let dy = baseline_y - baseline_offset_em * em_scale;
    let dw = (sp_w as f32 / em_px_const) * em_scale;
    let dh = (sp_h as f32 / em_px_const) * em_scale;
    if dw <= 0.5 || dh <= 0.5 {
        return;
    }
    let bx0 = (dx * sx).floor().max(0.0) as usize;
    let by0 = (dy * sy).floor().max(0.0) as usize;
    let bx1 = ((dx + dw) * sx).ceil().min(buf_w as f32).max(0.0) as usize;
    let by1 = ((dy + dh) * sy).ceil().min(buf_h as f32).max(0.0) as usize;
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }
    let sw_i = sp_w as isize;
    let sh_i = sp_h as isize;
    let sw_usize = sp_w as usize;
    let inv_dw_sw = sp_w as f32 / dw;
    let inv_dh_sh = sp_h as f32 / dh;
    let sample_at = |ix: isize, iy: isize| -> f32 {
        if ix < 0 || iy < 0 || ix >= sw_i || iy >= sh_i {
            0.0
        } else {
            f32::from(alpha_u8[iy as usize * sw_usize + ix as usize]) * (1.0 / 255.0)
        }
    };
    for py in by0..by1 {
        let fy = ((py as f32 + 0.5) / sy - dy) * inv_dh_sh - 0.5;
        let iy0 = fy.floor() as isize;
        let wy = fy - iy0 as f32;
        let row_out = py * buf_w;
        for px in bx0..bx1 {
            let fx = ((px as f32 + 0.5) / sx - dx) * inv_dw_sw - 0.5;
            let ix0 = fx.floor() as isize;
            let wx = fx - ix0 as f32;
            let a00 = sample_at(ix0, iy0);
            let a10 = sample_at(ix0 + 1, iy0);
            let a01 = sample_at(ix0, iy0 + 1);
            let a11 = sample_at(ix0 + 1, iy0 + 1);
            let a0 = a00 + (a10 - a00) * wx;
            let a1 = a01 + (a11 - a01) * wx;
            let src_a = ((a0 + (a1 - a0) * wy) * opacity).clamp(0.0, 1.0);
            if src_a > 0.001 {
                let dst = &mut acc_a[row_out + px];
                *dst += src_a * (1.0 - *dst);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn composite_optical_blurred_char(
    acc_a: &mut [f32],
    buf_w: usize,
    buf_h: usize,
    sx: f32,
    sy: f32,
    ch: char,
    x: f32,
    baseline_y: f32,
    em_scale: f32,
    alpha: f32,
    blur_r: f32,
) {
    let Some(sprite) = inter_glyph_blur_sprite(ch) else {
        return;
    };
    let eff_blur = (blur_r * (28.0 / em_scale.max(10.0))).clamp(0.0, 14.0);
    let atten = if eff_blur > 9.0 {
        1.0 - ((eff_blur - 9.0) / 14.0).clamp(0.0, 0.35)
    } else {
        1.0
    };
    let eff_alpha = (alpha * atten).clamp(0.0, 1.0);
    let draw_tier = |acc: &mut [f32], sp: &CroppedAlphaSprite, w: f32| {
        blend_alpha_sprite(
            acc,
            buf_w,
            buf_h,
            sx,
            sy,
            &sp.alpha_u8,
            sp.width,
            sp.height,
            sp.origin_x_em,
            sp.baseline_offset_em,
            GLOW_EM_PX,
            x,
            baseline_y,
            em_scale,
            eff_alpha * w,
        );
    };
    if eff_blur < 2.0 {
        let t = ((eff_blur - 0.15) / 1.85).clamp(0.0, 1.0);
        if t < 0.98
            && let Some(sharp) = inter_glyph_sharp_sprite(ch)
        {
            blend_alpha_sprite(
                acc_a,
                buf_w,
                buf_h,
                sx,
                sy,
                &sharp.alpha_u8,
                sharp.width,
                sharp.height,
                sharp.origin_x_em,
                sharp.baseline_offset_em,
                SHARP_SPRITE_EM_PX,
                x,
                baseline_y,
                em_scale,
                eff_alpha * (1.0 - t),
            );
        }
        draw_tier(acc_a, &sprite.tier1, t);
    } else if eff_blur < 5.0 {
        let t = ((eff_blur - 2.0) / 3.0).clamp(0.0, 1.0);
        draw_tier(acc_a, &sprite.tier1, 1.0 - t);
        draw_tier(acc_a, &sprite.tier2, t);
    } else {
        let t = ((eff_blur - 5.0) / 4.0).clamp(0.0, 1.0);
        draw_tier(acc_a, &sprite.tier2, 1.0 - t);
        draw_tier(acc_a, &sprite.tier3, t);
    }
}

fn can_bake_optical_str(s: &str, font: Font) -> bool {
    let allow_linux_hangul = cfg!(target_os = "linux") && s.chars().any(is_hangul_char);
    (font == LYRICS_DISPLAY_BOLD || allow_linux_hangul)
        && is_drawn_per_letter(s)
        && !s.chars().any(is_rtl_char)
        && s.chars()
            .all(|c| c.is_whitespace() || inter_glyph_blur_sprite(c).is_some())
}

#[allow(clippy::too_many_arguments)]
fn build_inactive_layer_key(
    track_id: &str,
    bounds: Rectangle,
    font_size: f32,
    layout: &CanvasLayout,
    rows: &[DisplayLyricRow],
    motion: &LyricsMotionState,
    wait_active: bool,
    trans_alpha: f32,
    trans_expand_active: bool,
    resize_comp: f32,
    manual_offset: f32,
    center_y: f32,
    live_center_y: f32,
) -> InactiveLayerKey {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix((resize_comp * 10.0).round() as i32 as u64);
    mix((manual_offset * 10.0).round() as i32 as u64);
    mix((center_y * 10.0).round() as i32 as u64);
    mix((live_center_y * 10.0).round() as i32 as u64);
    for line in layout.lines.iter() {
        if let Some(m) = motion.lines.get(line.row_index) {
            mix(line.row_index as u64);
            mix((m.scroll_y * 10.0).round() as i32 as u64);
            mix((m.emphasis * 100.0).round() as i32 as u64);
            mix((m.depth_alpha * 100.0).round() as i32 as u64);
            mix((m.depth_blur * 100.0).round() as i32 as u64);
            mix((m.active_growth * 100.0).round() as i32 as u64);
        }
    }
    InactiveLayerKey {
        track_id: track_id.to_string(),
        bounds_w_q: (bounds.width * 2.0).round() as i32,
        bounds_h_q: (bounds.height * 2.0).round() as i32,
        font_size_q: (font_size * 10.0).round() as i32,
        active_index: layout.active_index,
        wait_active,
        trans_alpha_q: (trans_alpha * 100.0).round() as i32,
        trans_expand_active,
        rows_len: rows.len(),
        rows_fingerprint: rows_geometry_fingerprint(rows),
        motion_sig: h,
    }
}

pub(crate) fn lyrics_canvas_edge_fade(
    y_screen: f32,
    bounds_h: f32,
    is_portrait: bool,
    global_alpha: f32,
) -> f32 {
    let h = bounds_h.max(120.0);
    let frac = (y_screen / h).clamp(0.0, 1.0);
    let smooth = |edge0: f32, edge1: f32, x: f32| -> f32 {
        let span = (edge1 - edge0).max(1e-4);
        let t = ((x - edge0) / span).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    if is_portrait {
        let bot_margin = (14.0 / h).clamp(0.015, 0.06);
        smooth(0.0, 0.008, frac) * smooth(bot_margin, 0.18, 1.0 - frac) * global_alpha
    } else {
        let margin_frac = (18.0 / h).clamp(0.015, 0.06);
        smooth(margin_frac, 0.20, frac) * smooth(margin_frac, 0.20, 1.0 - frac) * global_alpha
    }
}

pub(crate) fn lyrics_canvas_active_edge_fade(
    y_screen: f32,
    bounds_h: f32,
    is_portrait: bool,
    global_alpha: f32,
    emphasis: f32,
) -> f32 {
    let normal = lyrics_canvas_edge_fade(y_screen, bounds_h, is_portrait, global_alpha);
    let e = emphasis.clamp(0.0, 1.0);
    if e <= 0.001 {
        return normal;
    }
    let h = bounds_h.max(120.0);
    let frac = (y_screen / h).clamp(0.0, 1.0);
    let smooth = |edge0: f32, edge1: f32, x: f32| -> f32 {
        let span = (edge1 - edge0).max(1e-4);
        let t = ((x - edge0) / span).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let active_ef = if is_portrait {
        let bot_margin = (10.0 / h).clamp(0.01, 0.04);
        let bot_ramp = (28.0 / h).clamp(bot_margin + 0.015, 0.08);
        smooth(0.0, 0.008, frac) * smooth(bot_margin, bot_ramp, 1.0 - frac) * global_alpha
    } else {
        let edge_margin = (8.0 / h).clamp(0.006, 0.025);
        let edge_ramp = (34.0 / h).clamp(edge_margin + 0.02, 0.06);
        smooth(edge_margin, edge_ramp, frac)
            * smooth(edge_margin, edge_ramp, 1.0 - frac)
            * global_alpha
    };
    normal + (active_ef - normal) * e
}

#[allow(clippy::too_many_arguments)]
fn compose_inactive_blurred_layer(
    bounds: Rectangle,
    layout: &CanvasLayout,
    rows: &[DisplayLyricRow],
    motion: &LyricsMotionState,
    font: Font,
    trans_alpha_global: f32,
    trans_expand: f32,
    sub_size: f32,
    sub_h: f32,
    horiz_pad: f32,
    center_y: f32,
    live_center_y: f32,
    resize_comp: f32,
    manual_offset: f32,
    intro_wait_active: bool,
    edge_fade: &impl Fn(f32) -> f32,
) -> (Option<ImageHandle>, HashSet<usize>) {
    let buf_w = bounds.width.round().clamp(160.0, 1280.0) as usize;
    let buf_h = bounds.height.round().clamp(120.0, 1280.0) as usize;
    let sx = buf_w as f32 / bounds.width.max(1.0);
    let sy = buf_h as f32 / bounds.height.max(1.0);
    let mut acc_a = vec![0.0_f32; buf_w * buf_h];
    let mut baked_rows = HashSet::new();

    for line in layout.lines.iter() {
        let m_opt = motion.lines.get(line.row_index);
        let scroll_y = m_opt.map_or(live_center_y, |m| m.scroll_y + resize_comp);
        let line_offset_y = center_y - scroll_y + manual_offset;
        let screen_top = line.y_top + line_offset_y;
        if screen_top + line.height < -24.0 || screen_top > bounds.height + 24.0 {
            continue;
        }
        let line_active = layout.active_index == line.row_index && !intro_wait_active;
        if line_active {
            continue;
        }
        let (fallback_alpha, fallback_blur) = target_depth_for_line_with_wait(
            line.row_index,
            layout.active_index,
            false,
            false,
            intro_wait_active,
        );
        let emphasis = m_opt.map_or(0.0, |m| m.emphasis);
        let active_growth = m_opt.map_or(0.0, |m| m.active_growth);
        let dist_alpha = m_opt.map_or(fallback_alpha, |m| m.depth_alpha);
        let raw_blur_r = m_opt
            .map_or(fallback_blur, |m| m.depth_blur)
            .clamp(0.0, 10.0);
        let blur_r = ((raw_blur_r * 2.0).round() * 0.5).clamp(0.15, 10.0);
        if emphasis > 0.005 || raw_blur_r <= 0.15 || dist_alpha <= 0.01 {
            continue;
        }

        // Verify 100% of runs on this inactive blurred row use optical glyph sprites so no
        // emoji or RTL character is ever skipped or double-drawn.
        let main_ok = if !line.words.is_empty() {
            line.words
                .iter()
                .all(|w| !w.is_rtl && can_bake_optical_str(&w.text, font))
        } else if !line.plain_segments.is_empty() {
            line.plain_segments
                .iter()
                .all(|s| can_bake_optical_str(&s.text, font))
        } else {
            line.wrapped_plain_lines
                .iter()
                .all(|s| can_bake_optical_str(s, font))
        };
        if !main_ok {
            continue;
        }
        let roman_ok = if line.has_roman_tokens && !line.roman_tokens.is_empty() {
            line.roman_tokens
                .iter()
                .all(|t| can_bake_optical_str(&t.latin, font))
        } else {
            line.romanized_lines
                .iter()
                .all(|s| can_bake_optical_str(s, font))
        };
        if !roman_ok {
            continue;
        }
        let has_trans = !line.translated_lines.is_empty()
            && trans_alpha_global > 0.001
            && trans_expand >= 0.999;
        if has_trans
            && !line
                .translated_lines
                .iter()
                .all(|s| can_bake_optical_str(s, font))
        {
            continue;
        }

        let bg_scale = if rows[line.row_index].is_background {
            0.78
        } else {
            1.0
        };
        let line_scale = 1.0 + 0.10 * active_growth;
        let pivot_y = screen_top + line.main_height * 0.5;
        let anchor_x = match line.align {
            LineAlign::Left => horiz_pad,
            LineAlign::Center => horiz_pad + line.pane_width * 0.5,
            LineAlign::Right => horiz_pad + line.pane_width,
        };
        let base_inactive_alpha = 0.40 * dist_alpha;

        let comp_depth_str = |acc: &mut [f32], s: &str, x0: f32, y0: f32, size: f32, alpha: f32| {
            let baseline_y = y0 + size * inter_baseline_ratio();
            let em_scale = size.max(1.0);
            let mut cx = x0;
            for ch in s.chars() {
                let cw = estimate_char_width(ch, size);
                if !ch.is_whitespace() {
                    composite_optical_blurred_char(
                        acc, buf_w, buf_h, sx, sy, ch, cx, baseline_y, em_scale, alpha, blur_r,
                    );
                }
                cx += cw;
            }
        };

        if !line.words.is_empty() {
            for word in &line.words {
                let base_wy = screen_top + (word.y - line.y_top);
                let wy = pivot_y + (base_wy - pivot_y) * line_scale;
                let w_font_size = line.font_size * line_scale;
                let alpha = (base_inactive_alpha * bg_scale).clamp(0.0, 1.0);
                if alpha <= 0.005 {
                    continue;
                }
                let wx = anchor_x + (word.x - anchor_x) * line_scale;
                let baseline_y = wy + w_font_size * inter_baseline_ratio();
                let em_scale = w_font_size.max(1.0);
                let mut cx = wx;
                for (ci, ch) in word.text.chars().enumerate() {
                    let natural_w = estimate_char_width(ch, w_font_size);
                    let ch_w = word
                        .char_widths
                        .get(ci)
                        .map_or(natural_w, |&w| w * line_scale);
                    let cell_pad = ((ch_w - natural_w) * 0.5).max(0.0);
                    if !ch.is_whitespace() {
                        composite_optical_blurred_char(
                            &mut acc_a,
                            buf_w,
                            buf_h,
                            sx,
                            sy,
                            ch,
                            cx + cell_pad,
                            baseline_y,
                            em_scale,
                            alpha,
                            blur_r,
                        );
                    }
                    cx += ch_w;
                }
            }
        } else if !line.plain_segments.is_empty() {
            let a = base_inactive_alpha.clamp(0.0, 1.0) * bg_scale;
            for seg in &line.plain_segments {
                let x = anchor_x + (seg.x - anchor_x) * line_scale;
                let sy_p = pivot_y + (screen_top + seg.y_rel - pivot_y) * line_scale;
                comp_depth_str(
                    &mut acc_a,
                    &seg.text,
                    x,
                    sy_p,
                    line.font_size * line_scale,
                    a,
                );
            }
        } else {
            let a = base_inactive_alpha.clamp(0.0, 1.0) * bg_scale;
            let unscaled_lh = line.font_size * WRAP_LINE_GAP;
            for (li, text_row) in line.wrapped_plain_lines.iter().enumerate() {
                let base_w = estimate_text_width(text_row, line.font_size);
                let x_unscaled = horiz_pad + align_offset_x(line.align, line.pane_width, base_w);
                let x = anchor_x + (x_unscaled - anchor_x) * line_scale;
                let sy_p =
                    pivot_y + (screen_top + (li as f32) * unscaled_lh - pivot_y) * line_scale;
                comp_depth_str(
                    &mut acc_a,
                    text_row,
                    x,
                    sy_p,
                    line.font_size * line_scale,
                    a,
                );
            }
        }

        let sub_alpha = base_inactive_alpha * bg_scale;
        if line.has_roman_tokens && !line.roman_tokens.is_empty() {
            for tok in &line.roman_tokens {
                let x = anchor_x + (tok.x_offset - anchor_x) * line_scale;
                let base_ty = screen_top + tok.y_offset;
                let sy_p = pivot_y + (base_ty - pivot_y) * line_scale;
                comp_depth_str(
                    &mut acc_a,
                    &tok.latin,
                    x,
                    sy_p,
                    tok.font_size * line_scale,
                    sub_alpha,
                );
            }
        } else {
            for (ri, rline) in line.romanized_lines.iter().enumerate() {
                let row_w = estimate_text_width(rline, sub_size);
                let base_x = horiz_pad + align_offset_x(line.align, line.pane_width, row_w);
                let x = anchor_x + (base_x - anchor_x) * line_scale;
                let base_sy = (line.roman_y + line_offset_y) + (ri as f32) * sub_h;
                let sy_p = pivot_y + (base_sy - pivot_y) * line_scale;
                comp_depth_str(&mut acc_a, rline, x, sy_p, sub_size * line_scale, sub_alpha);
            }
        }

        if has_trans {
            let trans_alpha = 0.32 * bg_scale * trans_alpha_global;
            for (ti, tline) in line.translated_lines.iter().enumerate() {
                let row_w = estimate_text_width(tline, sub_size);
                let base_x = horiz_pad + align_offset_x(line.align, line.pane_width, row_w);
                let x = anchor_x + (base_x - anchor_x) * line_scale;
                let base_sy = (line.trans_y + line_offset_y) + (ti as f32) * sub_h;
                let sy_p = pivot_y + (base_sy - pivot_y) * line_scale;
                comp_depth_str(
                    &mut acc_a,
                    tline,
                    x,
                    sy_p,
                    sub_size * line_scale,
                    trans_alpha,
                );
            }
        }

        baked_rows.insert(line.row_index);
    }

    if baked_rows.is_empty() || !acc_a.iter().any(|&a| a > 0.002) {
        return (None, baked_rows);
    }
    let mut any_visible = false;
    let mut rgba = vec![255u8; buf_w * buf_h * 4];
    for py in 0..buf_h {
        let row_ef = edge_fade((py as f32 + 0.5) / sy).clamp(0.0, 1.0);
        let row_off = py * buf_w;
        if row_ef <= 0.002 {
            for px in 0..buf_w {
                rgba[(row_off + px) * 4 + 3] = 0;
            }
            continue;
        }
        for px in 0..buf_w {
            let scaled = (acc_a[row_off + px] * row_ef).clamp(0.0, 1.0);
            let a_u8 = (scaled * 255.0).round() as u8;
            if a_u8 > 0 {
                any_visible = true;
            }
            rgba[(row_off + px) * 4 + 3] = a_u8;
        }
    }
    if !any_visible {
        return (None, baked_rows);
    }
    (
        Some(ImageHandle::from_rgba(buf_w as u32, buf_h as u32, rgba)),
        baked_rows,
    )
}

fn can_bake_line_optical(
    line: &RenderedLineBox,
    font: Font,
    trans_alpha_global: f32,
    trans_expand: f32,
) -> bool {
    let main_ok = if !line.words.is_empty() {
        line.words
            .iter()
            .all(|w| !w.is_rtl && can_bake_optical_str(&w.text, font))
    } else if !line.plain_segments.is_empty() {
        line.plain_segments
            .iter()
            .all(|s| can_bake_optical_str(&s.text, font))
    } else {
        line.wrapped_plain_lines
            .iter()
            .all(|s| can_bake_optical_str(s, font))
    };
    if !main_ok {
        return false;
    }
    let roman_ok = if line.has_roman_tokens && !line.roman_tokens.is_empty() {
        line.roman_tokens
            .iter()
            .all(|t| can_bake_optical_str(&t.latin, font))
    } else {
        line.romanized_lines
            .iter()
            .all(|s| can_bake_optical_str(s, font))
    };
    if !roman_ok {
        return false;
    }
    let has_trans =
        !line.translated_lines.is_empty() && trans_alpha_global > 0.001 && trans_expand >= 0.999;
    if has_trans
        && !line
            .translated_lines
            .iter()
            .all(|s| can_bake_optical_str(s, font))
    {
        return false;
    }
    true
}

fn single_row_geometry_fingerprint(
    line: &RenderedLineBox,
    row_opt: Option<&DisplayLyricRow>,
) -> u64 {
    if let Some(row) = row_opt {
        return rows_geometry_fingerprint(std::slice::from_ref(row));
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    line.row_index.hash(&mut h);
    line.height.to_bits().hash(&mut h);
    line.words.len().hash(&mut h);
    for w in &line.words {
        w.text.hash(&mut h);
    }
    h.finish()
}

#[allow(clippy::too_many_arguments)]
fn get_or_compose_inactive_line_sprite(
    key: InactiveLineSpriteKey,
    line: &RenderedLineBox,
    bounds_width: f32,
    horiz_pad: f32,
    sub_size: f32,
    sub_h: f32,
    blur_r: f32,
    has_trans: bool,
    trans_alpha_global: f32,
    dist_alpha_baked: f32,
) -> CachedInactiveLineSprite {
    let cache =
        INACTIVE_LINE_SPRITE_CACHE.get_or_init(|| Mutex::new(InactiveLineSpriteCache::new()));
    if let Ok(mut guard) = cache.lock()
        && let Some(existing) = guard.map.get(&key).cloned()
    {
        if let Some(pos) = guard.order.iter().position(|k| k == &key) {
            guard.order.remove(pos);
            guard.order.push_back(key);
        }
        return existing;
    }

    let x_origin = (horiz_pad - 24.0).max(0.0);
    let logical_w =
        (line.pane_width + horiz_pad - x_origin + 28.0).clamp(80.0, bounds_width.max(80.0));
    let pad_top = 18.0_f32;
    let pad_bottom = 22.0_f32;
    let logical_h = (line.height + pad_top + pad_bottom).clamp(40.0, 520.0);
    let sprite_scale = if cfg!(target_os = "android") {
        if blur_r <= 2.5 { 1.15 } else { 0.85 }
    } else if blur_r <= 2.5 {
        1.25
    } else {
        0.95
    };
    let buf_w = (logical_w * sprite_scale).round().clamp(80.0, 1280.0) as usize;
    let buf_h = (logical_h * sprite_scale).round().clamp(32.0, 440.0) as usize;
    let sx = buf_w as f32 / logical_w.max(1.0);
    let sy = buf_h as f32 / logical_h.max(1.0);
    let mut acc_a = vec![0.0_f32; buf_w * buf_h];

    let comp_depth_str = |acc: &mut [f32], s: &str, x0: f32, y0: f32, size: f32, alpha: f32| {
        let baseline_y = y0 + size * inter_baseline_ratio();
        let em_scale = size.max(1.0);
        let mut cx = x0;
        for ch in s.chars() {
            let cw = estimate_char_width(ch, size);
            if !ch.is_whitespace() {
                composite_optical_blurred_char(
                    acc, buf_w, buf_h, sx, sy, ch, cx, baseline_y, em_scale, alpha, blur_r,
                );
            }
            cx += cw;
        }
    };

    let main_alpha = if has_trans {
        0.40 * dist_alpha_baked.clamp(0.0, 1.0)
    } else {
        0.40
    };

    if !line.words.is_empty() {
        for word in &line.words {
            let wy = pad_top + (word.y - line.y_top);
            let wx = word.x - x_origin;
            let baseline_y = wy + line.font_size * inter_baseline_ratio();
            let em_scale = line.font_size.max(1.0);
            let mut cx = wx;
            for (ci, ch) in word.text.chars().enumerate() {
                let natural_w = estimate_char_width(ch, line.font_size);
                let ch_w = word.char_widths.get(ci).copied().unwrap_or(natural_w);
                let cell_pad = ((ch_w - natural_w) * 0.5).max(0.0);
                if !ch.is_whitespace() {
                    composite_optical_blurred_char(
                        &mut acc_a,
                        buf_w,
                        buf_h,
                        sx,
                        sy,
                        ch,
                        cx + cell_pad,
                        baseline_y,
                        em_scale,
                        main_alpha,
                        blur_r,
                    );
                }
                cx += ch_w;
            }
        }
    } else if !line.plain_segments.is_empty() {
        for seg in &line.plain_segments {
            comp_depth_str(
                &mut acc_a,
                &seg.text,
                seg.x - x_origin,
                pad_top + seg.y_rel,
                line.font_size,
                main_alpha,
            );
        }
    } else {
        let unscaled_lh = if key.is_portrait {
            line.font_size * 1.42
        } else {
            line.font_size * WRAP_LINE_GAP
        };
        for (li, text_row) in line.wrapped_plain_lines.iter().enumerate() {
            let base_w = estimate_text_width(text_row, line.font_size);
            let x = horiz_pad + align_offset_x(line.align, line.pane_width, base_w) - x_origin;
            let y = pad_top + (li as f32) * unscaled_lh;
            comp_depth_str(&mut acc_a, text_row, x, y, line.font_size, main_alpha);
        }
    }

    if line.has_roman_tokens && !line.roman_tokens.is_empty() {
        for tok in &line.roman_tokens {
            comp_depth_str(
                &mut acc_a,
                &tok.latin,
                tok.x_offset - x_origin,
                pad_top + tok.y_offset,
                tok.font_size,
                main_alpha,
            );
        }
    } else {
        for (ri, rline) in line.romanized_lines.iter().enumerate() {
            let row_w = estimate_text_width(rline, sub_size);
            let x = horiz_pad + align_offset_x(line.align, line.pane_width, row_w) - x_origin;
            let y = pad_top + (line.roman_y - line.y_top) + (ri as f32) * sub_h;
            comp_depth_str(&mut acc_a, rline, x, y, sub_size, main_alpha);
        }
    }

    if has_trans {
        let trans_alpha = 0.32 * trans_alpha_global;
        for (ti, tline) in line.translated_lines.iter().enumerate() {
            let row_w = estimate_text_width(tline, sub_size);
            let x = horiz_pad + align_offset_x(line.align, line.pane_width, row_w) - x_origin;
            let y = pad_top + (line.trans_y - line.y_top) + (ti as f32) * sub_h;
            comp_depth_str(&mut acc_a, tline, x, y, sub_size, trans_alpha);
        }
    }

    let built = if acc_a.iter().any(|&a| a > 0.002) {
        let mut alpha_raw = vec![0u8; buf_w * buf_h];
        let mut rgba = vec![255u8; buf_w * buf_h * 4];
        for (i, a) in acc_a.into_iter().enumerate() {
            let a_u8 = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
            alpha_raw[i] = a_u8;
            rgba[i * 4 + 3] = a_u8;
        }
        CachedInactiveLineSprite {
            image: Some(ImageHandle::from_rgba(buf_w as u32, buf_h as u32, rgba)),
            alpha_u8: Some(Arc::new(alpha_raw)),
            buf_w,
            buf_h,
            x_origin,
            pad_top,
            logical_w,
            logical_h,
        }
    } else {
        CachedInactiveLineSprite {
            image: None,
            alpha_u8: None,
            buf_w,
            buf_h,
            x_origin,
            pad_top,
            logical_w,
            logical_h,
        }
    };

    if let Ok(mut guard) = cache.lock() {
        guard.get_or_insert_with(key, || built)
    } else {
        built
    }
}

fn get_or_compose_edge_faded_line_sprite(
    line_key: InactiveLineSpriteKey,
    sprite: &CachedInactiveLineSprite,
    screen_top: f32,
    bounds_h: f32,
    is_portrait: bool,
    global_alpha: f32,
) -> Option<ImageHandle> {
    let alpha_u8 = sprite.alpha_u8.as_ref()?;
    if sprite.buf_w == 0 || sprite.buf_h == 0 {
        return None;
    }
    let y_origin = screen_top - sprite.pad_top;
    let cache_key = InactiveEdgeSpriteKey {
        line_key,
        y_origin_q: (y_origin * 2.0).round() as i32,
        bounds_h_q: (bounds_h * 2.0).round() as i32,
        is_portrait,
        global_alpha_q: (global_alpha.clamp(0.0, 1.0) * 100.0).round() as i32,
    };
    let cache =
        INACTIVE_EDGE_SPRITE_CACHE.get_or_init(|| Mutex::new(InactiveEdgeSpriteCache::new()));
    let build = || {
        let buf_w = sprite.buf_w;
        let buf_h = sprite.buf_h;
        let sy = buf_h as f32 / sprite.logical_h.max(1.0);
        let mut any_visible = false;
        let mut rgba = vec![255u8; buf_w * buf_h * 4];
        for py in 0..buf_h {
            let y_screen = y_origin + (py as f32 + 0.5) / sy;
            let row_ef = lyrics_canvas_edge_fade(y_screen, bounds_h, is_portrait, global_alpha)
                .clamp(0.0, 1.0);
            let row_off = py * buf_w;
            if row_ef <= 0.002 {
                for px in 0..buf_w {
                    rgba[(row_off + px) * 4 + 3] = 0;
                }
                continue;
            }
            for px in 0..buf_w {
                let a_u8 =
                    ((f32::from(alpha_u8[row_off + px]) * row_ef).round()).clamp(0.0, 255.0) as u8;
                if a_u8 > 0 {
                    any_visible = true;
                }
                rgba[(row_off + px) * 4 + 3] = a_u8;
            }
        }
        any_visible.then(|| ImageHandle::from_rgba(buf_w as u32, buf_h as u32, rgba))
    };
    if let Ok(mut guard) = cache.lock() {
        guard.get_or_insert_with(cache_key, build)
    } else {
        build()
    }
}

#[allow(clippy::too_many_arguments)]
fn get_or_compose_inactive_blurred_layer(
    key: InactiveLayerKey,
    bounds: Rectangle,
    layout: &CanvasLayout,
    rows: &[DisplayLyricRow],
    motion: &LyricsMotionState,
    font: Font,
    trans_alpha_global: f32,
    trans_expand: f32,
    sub_size: f32,
    sub_h: f32,
    horiz_pad: f32,
    center_y: f32,
    live_center_y: f32,
    resize_comp: f32,
    manual_offset: f32,
    intro_wait_active: bool,
    edge_fade: &impl Fn(f32) -> f32,
) -> (Option<ImageHandle>, HashSet<usize>) {
    let cache = INACTIVE_LYRICS_LAYER_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some(entry) = guard.as_ref()
        && entry.key == key
    {
        return (entry.image.clone(), entry.baked_rows.clone());
    }
    let (image, baked_rows) = compose_inactive_blurred_layer(
        bounds,
        layout,
        rows,
        motion,
        font,
        trans_alpha_global,
        trans_expand,
        sub_size,
        sub_h,
        horiz_pad,
        center_y,
        live_center_y,
        resize_comp,
        manual_offset,
        intro_wait_active,
        edge_fade,
    );
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(CachedInactiveLayer {
            key,
            image: image.clone(),
            baked_rows: baked_rows.clone(),
        });
    }
    (image, baked_rows)
}

#[allow(clippy::too_many_arguments)]
fn draw_vector_word_inactive(
    frame: &mut Frame,
    word: &WordPlacement,
    wy: f32,
    font_size: f32,
    alpha: f32,
    blur_r: f32,
    font: Font,
) {
    if alpha <= 0.005 {
        return;
    }
    if font != LYRICS_DISPLAY_BOLD || word.is_rtl || !is_drawn_per_letter(&word.text) {
        draw_depth_text(
            frame,
            &word.text,
            Point::new(word.x, wy),
            Color::from_rgba(1.0, 1.0, 1.0, alpha),
            font_size,
            font,
            blur_r,
        );
        return;
    }

    let baseline_y = wy + font_size * inter_baseline_ratio();
    let mut cx = word.x;
    for (ci, ch) in word.text.chars().enumerate() {
        let natural_w = estimate_char_width(ch, font_size);
        let ch_w = word.char_widths.get(ci).copied().unwrap_or(natural_w);
        let cell_pad = ((ch_w - natural_w) * 0.5).max(0.0);
        if ch.is_whitespace() {
            cx += ch_w;
            continue;
        }
        if blur_r > 0.15
            && draw_optical_blurred_char(
                frame,
                ch,
                cx + cell_pad,
                baseline_y,
                font_size.max(1.0),
                alpha,
                blur_r,
            )
        {
            cx += ch_w;
            continue;
        }
        if let Some(sprite) = inter_glyph_sharp_sprite(ch) {
            let em_scale = font_size.max(1.0);
            draw_sharp_glyph_sprite(frame, &sprite, cx + cell_pad, baseline_y, em_scale, alpha);
        } else if let Some(path) = inter_glyph_outline(ch) {
            let em_scale = font_size.max(1.0);
            let col = Color::from_rgba(1.0, 1.0, 1.0, alpha);
            frame.with_save(|f| {
                f.translate(Vector::new(cx + cell_pad, baseline_y));
                f.scale(em_scale);
                f.fill(&path, col);
            });
        } else {
            draw_depth_text(
                frame,
                &ch.to_string(),
                Point::new(cx + cell_pad, wy),
                Color::from_rgba(1.0, 1.0, 1.0, alpha),
                font_size,
                font,
                blur_r,
            );
        }
        cx += ch_w;
    }
}

#[inline]
fn smoothstep01(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

#[derive(Debug, Clone, Copy)]
struct WordSweepWindow {
    sweep_x: f32,
    grad_left: f32,
    grad_lead: f32,
    grad_tail: f32,
    tail_blend: f32,
}

#[allow(clippy::too_many_arguments)]
fn compute_word_sweep_window(
    now: f32,
    group_start: i64,
    group_end: i64,
    group_x: f32,
    total_w: f32,
    wipe_fade_px: f32,
    slowness: f32,
    hovered_inactive: bool,
    syl_spans: &[(f32, f32, f32, f32)],
) -> WordSweepWindow {
    let lead_feather = wipe_fade_px * 0.55;
    let finish_ms = 90.0 + 180.0 * slowness;
    let raw_sx = if now <= group_start as f32 {
        group_x
    } else if now >= group_end as f32 {
        let finish_t = ((now - group_end as f32) / finish_ms).clamp(0.0, 1.0);
        group_x + total_w + wipe_fade_px * 0.85 * finish_t
    } else {
        let mut sx = group_x;
        for (idx, &(sx0, sx1, st0, st1)) in syl_spans.iter().enumerate() {
            if now <= st0 {
                sx = sx0;
                break;
            } else if now <= st1 {
                let t = ((now - st0) / (st1 - st0).max(1.0)).clamp(0.0, 1.0);
                sx = sx0 + (sx1 - sx0) * t;
                break;
            } else {
                sx = sx1;
                if let Some(&(_, _, next_st0, _)) = syl_spans.get(idx + 1)
                    && now < next_st0
                {
                    break;
                }
            }
        }
        sx
    };

    let word_dur_ms = ((group_end - group_start).max(20)) as f32;
    let entry_dur = (90.0 + 70.0 * slowness).min(word_dur_ms * 0.55).max(16.0);
    let start_blend = if now <= group_start as f32 {
        0.0
    } else {
        smoothstep01(((now - group_start as f32) / entry_dur).clamp(0.0, 1.0))
    };
    let sweep_x = (group_x - lead_feather) * (1.0 - start_blend) + raw_sx * start_blend;

    let tail_dur = 150.0 + 220.0 * slowness;
    let tail_blend = if now <= group_start as f32 || hovered_inactive {
        0.0
    } else {
        smoothstep01(((now - group_start as f32) / tail_dur).clamp(0.0, 1.0))
    };
    let soft_tail_extra = wipe_fade_px * (0.85 + 1.15 * slowness) * tail_blend;
    let grad_left = sweep_x - wipe_fade_px * 0.60;
    let grad_lead = sweep_x + lead_feather;
    let grad_tail = grad_lead + soft_tail_extra;

    WordSweepWindow {
        sweep_x,
        grad_left,
        grad_lead,
        grad_tail,
        tail_blend,
    }
}

pub(crate) fn active_word_dim_mult(emphasis: f32, dist_alpha: f32, hovered_inactive: bool) -> f32 {
    if hovered_inactive {
        0.62
    } else {
        (0.40 - 0.08 * emphasis).clamp(0.32, 0.40) * dist_alpha
    }
}

fn word_glow_decay(after_pass_ms: f32, slowness: f32) -> f32 {
    let t_decay = (after_pass_ms.max(0.0) / (260.0 + 360.0 * slowness)).clamp(0.0, 1.0);
    1.0 - t_decay * t_decay * (3.0 - 2.0 * t_decay)
}

fn compute_word_glow_strength(char_sweep: f32, emphasis: f32, active_front: f32, wide: f32) -> f32 {
    (char_sweep * emphasis * active_front.max(wide)).clamp(0.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_floating_word_group(
    frame: &mut Frame,
    words: &[WordPlacement],
    wy: f32,
    pos_ms: f64,
    emphasis: f32,
    dist_alpha: f32,
    hovered_inactive: bool,
    font_size: f32,
    word_ef: f32,
    font: Font,
) {
    if words.is_empty() {
        return;
    }

    struct GroupChar {
        ch: char,
        width: f32,
        x: f32,
        lit_ms: f32,
        passed_ms: f32,
    }

    let is_rtl = words[0].is_rtl;
    let group_start = words.iter().map(|w| w.start_ms).min().unwrap_or(0);
    let group_end = words
        .iter()
        .map(|w| w.end_ms)
        .max()
        .unwrap_or(group_start + 40);
    let group_dur = (group_end - group_start).max(40) as f32;
    let slowness = ((group_dur - 300.0) / 1_200.0).clamp(0.0, 1.0);
    let fade_ms = 55.0 + 180.0 * slowness;
    let now = pos_ms as f32;

    let all_per_letter = !is_rtl && words.iter().all(|w| is_drawn_per_letter(&w.text));
    if !all_per_letter {
        for word in words {
            let chars: Vec<char> = word.text.chars().collect();
            if chars.is_empty() {
                continue;
            }
            let widths: Vec<f32> = chars
                .iter()
                .enumerate()
                .map(|(i, &ch)| {
                    word.char_widths
                        .get(i)
                        .copied()
                        .unwrap_or_else(|| estimate_char_width(ch, font_size))
                })
                .collect();
            let word_w: f32 = widths.iter().sum();
            let avg_letter = (word_w / chars.len() as f32).max(1.0);
            let word_w_em = (word_w / font_size.max(1.0)).max(0.2);
            let word_start_f = word.start_ms as f32;
            let word_end_f = word.end_ms.max(word.start_ms + 40) as f32;
            let word_dur = (word_end_f - word_start_f).max(40.0);
            let group_ms_per_em = group_dur / word_w_em;
            let avg_char_linger = word_dur / chars.len().max(1) as f32;

            let mut sum_scale = 0.0_f32;
            let mut sum_mag = 0.0_f32;
            let mut sum_rise = 0.0_f32;
            let mut sum_lit = 0.0_f32;
            let mut sum_front = 0.0_f32;
            let mut rel_x = 0.0_f32;
            for &ch_w in &widths {
                let frac0 = rel_x / word_w.max(1.0);
                let frac1 = (rel_x + ch_w) / word_w.max(1.0);
                let lit_ms = word_start_f + frac0 * word_dur;
                let passed_ms = word_start_f + frac1 * word_dur;
                let linger_ms = (passed_ms - lit_ms).max(1.0);
                let char_em = (ch_w.max(avg_letter) / font_size.max(1.0)).max(0.2);
                let slow = slow_highlight_factor(group_ms_per_em, linger_ms / char_em, word_dur);
                let eff_linger = 0.35 * linger_ms + 0.65 * avg_char_linger;
                let rem_word_ms = (word_end_f - lit_ms).max(eff_linger);
                let magnify = if slow > 0.0001 {
                    slow * slow_wave_char_magnify(now - lit_ms, eff_linger, word_dur, rem_word_ms)
                } else {
                    0.0
                };
                let rise = ease_out_cubic(((now - lit_ms + 60.0) / LETTER_LIFT_MS).clamp(0.0, 1.0));
                let lit_ramp = smoothstep01((now - lit_ms) / (linger_ms + fade_ms));
                let after_pass = (now - passed_ms).max(0.0);
                let td = (after_pass / (260.0 + 360.0 * slowness)).clamp(0.0, 1.0);
                let front = 1.0 - td * td * (3.0 - 2.0 * td);
                sum_scale += 1.0 + LETTER_MAGNIFY * magnify * emphasis;
                sum_mag += magnify;
                sum_rise += rise;
                sum_lit += lit_ramp;
                sum_front += front.max(magnify);
                rel_x += ch_w;
            }
            let count = chars.len() as f32;
            let avg_scale = sum_scale / count;
            let avg_mag = sum_mag / count;
            let avg_rise = sum_rise / count;
            let avg_lit = sum_lit / count;
            let avg_front = sum_front / count;
            let lift_px = font_size * LETTER_LIFT_EM * avg_rise * emphasis;
            let baseline_ratio = inter_baseline_ratio();
            let draw_x = word.x - (avg_scale - 1.0) * 0.5 * word_w;
            let draw_y = wy - lift_px - (avg_scale - 1.0) * (baseline_ratio - 0.05) * font_size;
            let size_px = iced::Pixels(font_size * avg_scale);
            let line_height = iced::widget::text::LineHeight::Absolute(iced::Pixels(
                font_size * avg_scale * 1.24,
            ));

            let raw_sweep = ((now - word.start_ms as f32) / word_dur).clamp(0.0, 1.0);
            let wipe_fade_px = (font_size * (0.45 + 0.55 * slowness)).max(16.0);
            let lead_px = 2.0_f32;
            let wipe_edge_x = if word.is_rtl {
                word.x + word_w + lead_px - raw_sweep * (word_w + wipe_fade_px + lead_px)
            } else {
                word.x - lead_px + raw_sweep * (word_w + wipe_fade_px + lead_px)
            };
            let dim_mult = active_word_dim_mult(emphasis, dist_alpha, hovered_inactive);
            let lit_mult = if hovered_inactive {
                0.62 + (1.0 - 0.62) * emphasis
            } else {
                (0.40 + 0.60 * emphasis).clamp(0.40, 1.0) * dist_alpha
            };
            let dim_alpha = (dim_mult * word_ef).clamp(0.0, 1.0);
            let lit_alpha = (lit_mult * word_ef).clamp(0.0, 1.0);
            let dim_color = Color::from_rgba(1.0, 1.0, 1.0, dim_alpha);
            let lit_color = Color::from_rgba(1.0, 1.0, 1.0, lit_alpha);

            let glow_env = avg_lit * emphasis * (0.28 + 0.72 * avg_front);
            if glow_env > 0.02 && raw_sweep > 0.0 {
                let wide = avg_mag.clamp(0.0, 1.0);
                let glow_alpha = (0.45 * (1.0 - wide) + 0.75 * wide) * glow_env * word_ef;
                let blob = fallback_soft_glow_handle();
                let blob_rect = Rectangle::new(
                    Point::new(draw_x - font_size * 0.45, draw_y - font_size * 0.35),
                    Size::new(
                        word_w * avg_scale + font_size * 0.90,
                        font_size * avg_scale + font_size * 0.70,
                    ),
                );
                frame.draw_image(
                    blob_rect,
                    canvas::Image::new(blob)
                        .filter_method(FilterMethod::Linear)
                        .opacity(glow_alpha.clamp(0.0, 1.0)),
                );
            }

            let clip_top = draw_y - font_size * 0.3;
            let clip_h = font_size * 1.8;
            let left_bound = word.x - font_size * 0.5;
            let right_bound = word.x + word_w + font_size * 0.5;
            let bands = if word.is_rtl {
                let t0 = wipe_edge_x.clamp(left_bound, right_bound);
                let t1 = (wipe_edge_x + wipe_fade_px * 0.5).clamp(t0, right_bound);
                let t2 = (wipe_edge_x + wipe_fade_px).clamp(t1, right_bound);
                [
                    (left_bound, t0, dim_color),
                    (
                        t0,
                        t1,
                        Color::from_rgba(1.0, 1.0, 1.0, dim_alpha + (lit_alpha - dim_alpha) * 0.35),
                    ),
                    (
                        t1,
                        t2,
                        Color::from_rgba(1.0, 1.0, 1.0, dim_alpha + (lit_alpha - dim_alpha) * 0.72),
                    ),
                    (t2, right_bound, lit_color),
                ]
            } else {
                let t0 = (wipe_edge_x - wipe_fade_px).clamp(left_bound, right_bound);
                let t1 = (wipe_edge_x - wipe_fade_px * 0.5).clamp(t0, right_bound);
                let t2 = wipe_edge_x.clamp(t1, right_bound);
                [
                    (left_bound, t0, lit_color),
                    (
                        t0,
                        t1,
                        Color::from_rgba(1.0, 1.0, 1.0, dim_alpha + (lit_alpha - dim_alpha) * 0.72),
                    ),
                    (
                        t1,
                        t2,
                        Color::from_rgba(1.0, 1.0, 1.0, dim_alpha + (lit_alpha - dim_alpha) * 0.35),
                    ),
                    (t2, right_bound, dim_color),
                ]
            };
            for (bx0, bx1, bcol) in bands {
                let bw = bx1 - bx0;
                if bw > 0.25 {
                    frame.with_clip(
                        Rectangle::new(Point::new(bx0, clip_top), Size::new(bw, clip_h)),
                        |cf| {
                            cf.fill_text(Text {
                                content: word.text.clone(),
                                position: Point::new(draw_x, draw_y),
                                color: bcol,
                                size: size_px,
                                line_height,
                                font,
                                ..Text::default()
                            });
                        },
                    );
                }
            }
        }
        return;
    }

    // Joined LTR word across syllables (e.g. `"re"` + `"peat"` -> `"repeat"`):
    // continuous sweep gradient, fluid neighbor-smoothed float/magnify wave, and unclipped
    // Apple-Music active-front glow with zero razor-sharp vertical seams between syllables.
    let mut g_chars: Vec<GroupChar> = Vec::new();
    let mut syl_spans: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(words.len());
    for word in words {
        let chars: Vec<char> = word.text.chars().collect();
        if chars.is_empty() {
            continue;
        }
        let widths: Vec<f32> = chars
            .iter()
            .enumerate()
            .map(|(i, &ch)| {
                word.char_widths
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| estimate_char_width(ch, font_size))
            })
            .collect();
        let syl_w: f32 = widths.iter().sum();
        let syl_dur = (word.end_ms - word.start_ms).max(40) as f32;
        syl_spans.push((
            word.x,
            word.x + syl_w,
            word.start_ms as f32,
            word.end_ms.max(word.start_ms + 40) as f32,
        ));
        let mut rel = 0.0_f32;
        for (i, ch) in chars.into_iter().enumerate() {
            let cw = widths[i];
            let frac0 = rel / syl_w.max(1.0);
            let frac1 = (rel + cw) / syl_w.max(1.0);
            let lit_ms = word.start_ms as f32 + frac0 * syl_dur;
            let passed_ms = word.start_ms as f32 + frac1 * syl_dur;
            g_chars.push(GroupChar {
                ch,
                width: cw,
                x: word.x + rel,
                lit_ms,
                passed_ms,
            });
            rel += cw;
        }
    }
    if g_chars.is_empty() {
        return;
    }

    let group_x = g_chars[0].x;
    let last_gc = &g_chars[g_chars.len() - 1];
    let total_w = (last_gc.x + last_gc.width - group_x).max(1.0);
    let avg_letter = (total_w / g_chars.len() as f32).max(1.0);
    let group_w_em = (total_w / font_size.max(1.0)).max(0.2);
    let group_ms_per_em = group_dur / group_w_em;
    let avg_char_linger = group_dur / g_chars.len().max(1) as f32;

    let mut raw_magnifies = Vec::with_capacity(g_chars.len());
    let mut centers_em = Vec::with_capacity(g_chars.len());
    let mut rises = Vec::with_capacity(g_chars.len());
    for gc in &g_chars {
        let linger_ms = (gc.passed_ms - gc.lit_ms).max(1.0);
        let char_em = (gc.width.max(avg_letter) / font_size.max(1.0)).max(0.2);
        let slow = slow_highlight_factor(group_ms_per_em, linger_ms / char_em, group_dur);
        let eff_linger = 0.35 * linger_ms + 0.65 * avg_char_linger;
        let rem_word_ms = (group_end as f32 - gc.lit_ms).max(eff_linger);
        let raw_mag = if slow > 0.0001 {
            slow * slow_wave_char_magnify(now - gc.lit_ms, eff_linger, group_dur, rem_word_ms)
        } else {
            0.0
        };
        raw_magnifies.push(raw_mag);
        centers_em.push((gc.x + gc.width * 0.5 - group_x) / font_size.max(1.0));
        rises.push(ease_out_cubic(
            ((now - gc.lit_ms + 60.0) / LETTER_LIFT_MS).clamp(0.0, 1.0),
        ));
    }

    if g_chars.len() >= 3 {
        let raw_r = rises.clone();
        for i in 1..g_chars.len() - 1 {
            rises[i] = 0.84 * raw_r[i] + 0.08 * raw_r[i - 1] + 0.08 * raw_r[i + 1];
        }
    }
    let magnifies = smooth_magnify_wave_em(&raw_magnifies, &centers_em);
    let scales: Vec<f32> = magnifies
        .iter()
        .map(|&m| 1.0 + LETTER_MAGNIFY * m * emphasis)
        .collect();

    // Soft continuous piecewise wipe position across all syllables of the joined word
    let wipe_fade_px = (font_size * (0.45 + 0.55 * slowness)).max(16.0);
    let sweep = compute_word_sweep_window(
        now,
        group_start,
        group_end,
        group_x,
        total_w,
        wipe_fade_px,
        slowness,
        hovered_inactive,
        &syl_spans,
    );
    let sweep_x = sweep.sweep_x;

    let dim_mult = active_word_dim_mult(emphasis, dist_alpha, hovered_inactive);
    let lit_mult = if hovered_inactive {
        0.62 + (1.0 - 0.62) * emphasis
    } else {
        (0.40 + 0.60 * emphasis).clamp(0.40, 1.0) * dist_alpha
    };
    let dim_alpha = (dim_mult * word_ef).clamp(0.0, 1.0);
    let lit_alpha = (lit_mult * word_ef).clamp(0.0, 1.0);
    let alpha_delta = (lit_alpha - dim_alpha).max(0.0);
    let soft_a = (dim_alpha + alpha_delta * (0.16 * (0.45 + 0.55 * slowness) * sweep.tail_blend))
        .clamp(dim_alpha, lit_alpha);
    let mid_a = (dim_alpha + alpha_delta * 0.62)
        .max(soft_a)
        .clamp(dim_alpha, lit_alpha);
    let dim_color = Color::from_rgba(1.0, 1.0, 1.0, dim_alpha);
    let soft_color = Color::from_rgba(1.0, 1.0, 1.0, soft_a);
    let lit_color = Color::from_rgba(1.0, 1.0, 1.0, lit_alpha);

    // Horizontal spread across the whole joined word so adjacent syllables never collide
    let mut shifts = vec![0.0_f32; g_chars.len()];
    let extras: Vec<f32> = g_chars
        .iter()
        .zip(scales.iter())
        .map(|(gc, &s)| gc.width * (s - 1.0))
        .collect();
    let total_extra: f32 = extras.iter().sum();
    if total_extra > 0.0 {
        let max_out = font_size * LETTER_SPREAD_OUT_EM;
        let spread_for = |edge_extra: f32| -> f32 {
            let rest = total_extra * 0.5 - edge_extra * 0.5;
            if rest <= 0.0001 {
                LETTER_SPREAD
            } else {
                ((max_out - edge_extra * 0.5) / rest).clamp(0.0, LETTER_SPREAD)
            }
        };
        let first_extra = extras.first().copied().unwrap_or(0.0);
        let last_extra = extras.last().copied().unwrap_or(0.0);
        let spread = spread_for(first_extra).min(spread_for(last_extra));
        let mut before = 0.0_f32;
        for i in 0..g_chars.len() {
            shifts[i] = spread * (before + extras[i] * 0.5 - total_extra * 0.5);
            before += extras[i];
        }
    }

    let baseline_y = wy + font_size * inter_baseline_ratio();
    let use_inter_vectors = font == LYRICS_DISPLAY_BOLD;

    for (i, gc) in g_chars.iter().enumerate() {
        let ch = gc.ch;
        let ch_w = gc.width;
        if ch.is_whitespace() {
            continue;
        }
        let scale = scales[i];
        let magnify = magnifies[i];
        let lift_px = font_size * LETTER_LIFT_EM * rises[i] * emphasis;
        let wide = magnify.clamp(0.0, 1.0);

        // Smooth spatial onset + active-front decay (no glow on untouched or already-sung
        // letters once the highlight advances past them).
        let char_sweep =
            ((sweep_x - (gc.x + ch_w * 0.20)) / wipe_fade_px.max(ch_w)).clamp(0.0, 1.0);
        let after_pass_ms = (now - gc.passed_ms).max(0.0);
        let active_front = word_glow_decay(after_pass_ms, slowness);
        let glow_strength = compute_word_glow_strength(char_sweep, emphasis, active_front, wide);

        let prefer_vector_outline =
            use_inter_vectors || (cfg!(target_os = "linux") && is_hangul_char(ch));
        if prefer_vector_outline && let Some(sharp_sprite) = inter_glyph_sharp_sprite(ch) {
            let natural_w = estimate_char_width(ch, font_size);
            let half_em = (natural_w / font_size.max(1.0)) * 0.5;
            let pivot_x = gc.x + ch_w * 0.5 + shifts[i];
            let pivot_y = baseline_y - lift_px - font_size * 0.05;
            let em_scale = (font_size * scale).max(1.0);

            if glow_strength > 0.015
                && let Some(sprites) = inter_glyph_glow_sprites(ch)
            {
                let g_base = (0.28 * (1.0 - wide) * glow_strength * word_ef).clamp(0.0, 1.0);
                let g_wide = (0.50 * wide * glow_strength * word_ef).clamp(0.0, 1.0);
                let glyph_x = pivot_x - half_em * em_scale;
                let glyph_baseline_y = pivot_y + 0.05 * em_scale;
                if g_base > 0.01 {
                    let gx = glyph_x - sprites.glow.origin_x_em * em_scale;
                    let gy = glyph_baseline_y - sprites.glow.baseline_offset_em * em_scale;
                    let gw = (sprites.glow.width as f32 / GLOW_SPRITE_EM_PX) * em_scale;
                    let gh = (sprites.glow.height as f32 / GLOW_SPRITE_EM_PX) * em_scale;
                    frame.draw_image(
                        Rectangle::new(Point::new(gx, gy), Size::new(gw, gh)),
                        canvas::Image::new(sprites.glow.image.clone())
                            .filter_method(FilterMethod::Linear)
                            .opacity(g_base),
                    );
                }
                if g_wide > 0.01 {
                    let gx = glyph_x - sprites.wide_glow.origin_x_em * em_scale;
                    let gy = glyph_baseline_y - sprites.wide_glow.baseline_offset_em * em_scale;
                    let gw = (sprites.wide_glow.width as f32 / GLOW_SPRITE_EM_PX) * em_scale;
                    let gh = (sprites.wide_glow.height as f32 / GLOW_SPRITE_EM_PX) * em_scale;
                    frame.draw_image(
                        Rectangle::new(Point::new(gx, gy), Size::new(gw, gh)),
                        canvas::Image::new(sprites.wide_glow.image.clone())
                            .filter_method(FilterMethod::Linear)
                            .opacity(g_wide),
                    );
                }
            }

            let glyph_x = pivot_x - half_em * em_scale;
            let glyph_baseline_y = pivot_y + 0.05 * em_scale;
            let char_left = glyph_x;
            let char_right = glyph_x + (natural_w / font_size.max(1.0)) * em_scale;

            if sweep.grad_tail <= char_left {
                draw_sharp_glyph_sprite(
                    frame,
                    &sharp_sprite,
                    glyph_x,
                    glyph_baseline_y,
                    em_scale,
                    dim_alpha,
                );
            } else if sweep.grad_left >= char_right {
                draw_sharp_glyph_sprite(
                    frame,
                    &sharp_sprite,
                    glyph_x,
                    glyph_baseline_y,
                    em_scale,
                    lit_alpha,
                );
            } else {
                draw_sharp_glyph_wipe(
                    frame,
                    &sharp_sprite,
                    glyph_x,
                    glyph_baseline_y,
                    em_scale,
                    sweep,
                    lit_alpha,
                    mid_a,
                    soft_a,
                    dim_alpha,
                );
            }
        } else {
            let baseline_ratio = inter_baseline_ratio();
            let draw_x = gc.x + shifts[i] - (scale - 1.0) * 0.5 * ch_w;
            let draw_y = wy - lift_px - (scale - 1.0) * (baseline_ratio - 0.05) * font_size;
            let ch_str = ch.to_string();
            let size_px = iced::Pixels(font_size * scale);
            let line_height =
                iced::widget::text::LineHeight::Absolute(iced::Pixels(font_size * scale * 1.24));

            if glow_strength > 0.02 {
                let glow_alpha = (0.28 * (1.0 - wide) + 0.50 * wide) * glow_strength * word_ef;
                let blob = fallback_soft_glow_handle();
                let bx = draw_x - font_size * 0.42;
                let by = draw_y - font_size * 0.35;
                let bw = ch_w * scale + font_size * 0.84;
                let bh = font_size * scale + font_size * 0.70;
                frame.draw_image(
                    Rectangle::new(Point::new(bx, by), Size::new(bw, bh)),
                    canvas::Image::new(blob)
                        .filter_method(FilterMethod::Linear)
                        .opacity(glow_alpha.clamp(0.0, 1.0)),
                );
            }

            let left_bound = draw_x - font_size * 0.25;
            let right_bound = draw_x + ch_w * scale + font_size * 0.25;
            let clip_top = draw_y - font_size * 0.25;
            let clip_h = font_size * 1.65;
            let t0 = sweep.grad_left.clamp(left_bound, right_bound);
            let t1 = sweep.sweep_x.clamp(t0, right_bound);
            let t2 = sweep.grad_lead.clamp(t1, right_bound);
            let t3 = sweep.grad_tail.clamp(t2, right_bound);

            let bands = [
                (left_bound, t0, lit_color),
                (
                    t0,
                    t1,
                    Color::from_rgba(1.0, 1.0, 1.0, dim_alpha + alpha_delta * 0.72),
                ),
                (
                    t1,
                    t2,
                    Color::from_rgba(1.0, 1.0, 1.0, dim_alpha + alpha_delta * 0.34),
                ),
                (t2, t3, soft_color),
                (t3, right_bound, dim_color),
            ];
            for (bx0, bx1, bcol) in bands {
                let bw = bx1 - bx0;
                if bw > 0.25 {
                    frame.with_clip(
                        Rectangle::new(Point::new(bx0, clip_top), Size::new(bw, clip_h)),
                        |cf| {
                            cf.fill_text(Text {
                                content: ch_str.clone(),
                                position: Point::new(draw_x, draw_y),
                                color: bcol,
                                size: size_px,
                                line_height,
                                font,
                                ..Text::default()
                            });
                        },
                    );
                }
            }
        }
    }
}

fn draw_depth_text(
    frame: &mut Frame,
    content: &str,
    pos: Point,
    color: Color,
    size: f32,
    font: Font,
    blur_r: f32,
) {
    let line_height = iced::widget::text::LineHeight::Absolute(iced::Pixels(size * 1.24));

    let allow_linux_hangul_vectors =
        cfg!(target_os = "linux") && content.chars().any(is_hangul_char);
    if (font == LYRICS_DISPLAY_BOLD || allow_linux_hangul_vectors)
        && is_drawn_per_letter(content)
        && !content.chars().any(is_rtl_char)
    {
        let baseline_y = pos.y + size * inter_baseline_ratio();
        let em_scale = size.max(1.0);
        if blur_r <= 0.15 {
            let mut glyphs: Vec<(f32, Option<GlyphSharpSprite>)> =
                Vec::with_capacity(content.len());
            let mut cx = pos.x;
            let mut all_ok = true;
            for ch in content.chars() {
                let cw = estimate_char_width(ch, size);
                if ch.is_whitespace() {
                    glyphs.push((cx, None));
                    cx += cw;
                    continue;
                }
                if let Some(sprite) = inter_glyph_sharp_sprite(ch) {
                    glyphs.push((cx, Some(sprite)));
                } else {
                    all_ok = false;
                    break;
                }
                cx += cw;
            }
            if all_ok {
                for (gx, sprite_opt) in glyphs {
                    if let Some(sprite) = sprite_opt {
                        draw_sharp_glyph_sprite(frame, &sprite, gx, baseline_y, em_scale, color.a);
                    }
                }
                return;
            }
        } else {
            let mut cx = pos.x;
            let mut all_ok = true;
            for ch in content.chars() {
                let cw = estimate_char_width(ch, size);
                if ch.is_whitespace() {
                    cx += cw;
                    continue;
                }
                if !draw_optical_blurred_char(frame, ch, cx, baseline_y, em_scale, color.a, blur_r)
                {
                    all_ok = false;
                    break;
                }
                cx += cw;
            }
            if all_ok {
                return;
            }
        }
    }

    if blur_r <= 0.15 {
        frame.fill_text(Text {
            content: content.to_string(),
            position: pos,
            color,
            size: iced::Pixels(size),
            line_height,
            font,
            ..Text::default()
        });
        return;
    }

    let r = (blur_r * 0.45).clamp(0.6, 4.2);
    let halo_col = Color::from_rgba(color.r, color.g, color.b, (color.a * 0.14).clamp(0.0, 1.0));
    let diag = r * 0.707;
    for (dx, dy) in [
        (-r, 0.0),
        (r, 0.0),
        (0.0, -r),
        (0.0, r),
        (-diag, -diag),
        (diag, -diag),
        (-diag, diag),
        (diag, diag),
    ] {
        frame.fill_text(Text {
            content: content.to_string(),
            position: Point::new(pos.x + dx, pos.y + dy),
            color: halo_col,
            size: iced::Pixels(size),
            line_height,
            font,
            ..Text::default()
        });
    }
    if blur_r < 1.3 {
        frame.fill_text(Text {
            content: content.to_string(),
            position: pos,
            color: Color::from_rgba(
                color.r,
                color.g,
                color.b,
                (color.a * (1.0 - (blur_r / 1.3)) * 0.5).clamp(0.0, 1.0),
            ),
            size: iced::Pixels(size),
            line_height,
            font,
            ..Text::default()
        });
    }
}

fn smooth_step(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Builds the closed Material `Icons.Default.MusicNote` 24x24 silhouette mapped into
/// `(box_x, box_y, box_size)` with optional center spread scale (for halos) and outer
/// `TransformOrigin(0.3, 0.65)` breath scale (`LyricsWaitIndicators.kt:126-165`).
pub fn music_note_path(box_x: f32, box_y: f32, box_size: f32, spread: f32, scale: f32) -> Path {
    let map_pt = |x24: f32, y24: f32| -> Point {
        let nx = 0.5 + (x24 / 24.0 - 0.5) * spread;
        let ny = 0.5 + (y24 / 24.0 - 0.5) * spread;
        let sx = 0.3 + (nx - 0.3) * scale;
        let sy = 0.65 + (ny - 0.65) * scale;
        Point::new(box_x + sx * box_size, box_y + sy * box_size)
    };
    Path::new(|b| {
        b.move_to(map_pt(12.0, 3.0));
        let start_ang = -std::f32::consts::FRAC_PI_3;
        let end_ang = -std::f32::consts::TAU;
        let arc_segs = 24usize;
        for i in 0..=arc_segs {
            let t = i as f32 / arc_segs as f32;
            let a = start_ang + (end_ang - start_ang) * t;
            b.line_to(map_pt(10.0 + 4.0 * a.cos(), 17.0 + 4.0 * a.sin()));
        }
        b.line_to(map_pt(14.0, 7.0));
        b.line_to(map_pt(18.0, 7.0));
        b.line_to(map_pt(18.0, 3.0));
        b.close();
    })
}

fn music_note_bounds_at_x(x24: f32) -> (f32, f32) {
    if x24 < 12.0 {
        let dx = x24 - 10.0;
        let dy = (16.0 - dx * dx).max(0.0).sqrt();
        (17.0 - dy, 17.0 + dy)
    } else if x24 <= 14.0 {
        let dx = x24 - 10.0;
        let dy = (16.0 - dx * dx).max(0.0).sqrt();
        (3.0, 17.0 + dy)
    } else {
        (3.0, 7.0)
    }
}

/// Builds a single closed vector contour of the `24x24` Material `MusicNote` clipped smoothly
/// below the wavy horizontal water surface (`LyricsWaitIndicators.kt:62-88`) — zero clip strips.
#[allow(clippy::too_many_arguments)]
pub fn water_clipped_note_path(
    box_x: f32,
    box_y: f32,
    box_size: f32,
    spread: f32,
    outer_scale: f32,
    progress: f32,
    phase: f32,
    amplitude: f32,
    lift: f32,
) -> Option<Path> {
    let p = progress.clamp(0.0, 1.0);
    if p <= 0.001 {
        return None;
    }
    let calm = (4.0 * p * (1.0 - p)).clamp(0.0, 1.0);
    let amp24 = 24.0 * (1.5 / 50.0) * amplitude * (0.35 + 0.65 * calm);
    let low = 21.0 + amp24;
    let high = 3.0 - amp24;
    let level = low + (high - low) * p - 18.0 * lift * (1.0 - p);
    let wavelength24 = 24.0 * 0.62;
    let wave_y = |x24: f32| -> f32 {
        level + amp24 * (std::f32::consts::TAU * x24 / wavelength24 + phase).sin()
    };

    let map_pt = |x24: f32, y24: f32| -> Point {
        let nx = 0.5 + (x24 / 24.0 - 0.5) * spread;
        let ny = 0.5 + (y24 / 24.0 - 0.5) * spread;
        let sx = 0.3 + (nx - 0.3) * outer_scale;
        let sy = 0.65 + (ny - 0.65) * outer_scale;
        Point::new(box_x + sx * box_size, box_y + sy * box_size)
    };

    // Sample x strictly left-to-right across head circle [6..12], stem [12..14], and flag [14..18].
    let mut xs: Vec<f32> = Vec::with_capacity(72);
    for i in 0..=40 {
        xs.push(6.0 + 6.0 * (i as f32 / 40.0));
    }
    for i in 1..=12 {
        xs.push(12.0 + 2.0 * (i as f32 / 12.0));
    }
    for i in 1..=16 {
        xs.push(14.0 + 4.0 * (i as f32 / 16.0));
    }

    type WetContourRun = (Vec<(f32, f32)>, Vec<(f32, f32)>);
    let mut runs: Vec<WetContourRun> = Vec::new();
    let mut cur_top: Vec<(f32, f32)> = Vec::new();
    let mut cur_bot: Vec<(f32, f32)> = Vec::new();

    for (idx, &x) in xs.iter().enumerate() {
        let (top, bot) = music_note_bounds_at_x(x);
        let wy = wave_y(x);
        let wet = bot > wy + 0.02;

        if wet {
            if cur_top.is_empty() && idx > 0 {
                let prev_x = xs[idx - 1];
                let (_, prev_bot) = music_note_bounds_at_x(prev_x);
                let prev_wy = wave_y(prev_x);
                let prev_diff = prev_bot - prev_wy;
                let cur_diff = bot - wy;
                if prev_diff <= 0.02 && (cur_diff - prev_diff).abs() > 1e-4 {
                    let t = ((0.0 - prev_diff) / (cur_diff - prev_diff)).clamp(0.0, 1.0);
                    let xc = prev_x + (x - prev_x) * t;
                    let yc = wave_y(xc);
                    cur_top.push((xc, yc));
                    cur_bot.push((xc, yc));
                }
            }
            if (x - 12.0).abs() < 1e-4 {
                let c_top = 17.0 - (16.0_f32 - 4.0).sqrt();
                cur_top.push((x, c_top.max(wy)));
            }
            cur_top.push((x, top.max(wy)));
            if (x - 14.0).abs() < 1e-4 {
                cur_bot.push((x, 17.0));
            }
            cur_bot.push((x, bot));
        } else if !cur_top.is_empty() {
            let prev_x = xs[idx - 1];
            let (_, prev_bot) = music_note_bounds_at_x(prev_x);
            let prev_diff = prev_bot - wave_y(prev_x);
            let cur_diff = bot - wy;
            if prev_diff > 0.02 && (prev_diff - cur_diff).abs() > 1e-4 && (x - 14.0).abs() > 0.01 {
                let t = (prev_diff / (prev_diff - cur_diff)).clamp(0.0, 1.0);
                let xc = prev_x + (x - prev_x) * t;
                let yc = wave_y(xc);
                cur_top.push((xc, yc));
                cur_bot.push((xc, yc));
            }
            runs.push((std::mem::take(&mut cur_top), std::mem::take(&mut cur_bot)));
        }
    }
    if !cur_top.is_empty() {
        runs.push((cur_top, cur_bot));
    }
    if runs.is_empty() {
        return None;
    }

    Some(Path::new(|b| {
        for (top_pts, bot_pts) in &runs {
            if top_pts.len() < 2 {
                continue;
            }
            b.move_to(map_pt(top_pts[0].0, top_pts[0].1));
            for &(x, y) in &top_pts[1..] {
                b.line_to(map_pt(x, y));
            }
            for &(x, y) in bot_pts.iter().rev() {
                b.line_to(map_pt(x, y));
            }
            b.close();
        }
    }))
}

#[allow(clippy::too_many_arguments)]
fn draw_wait_indicator(
    frame: &mut Frame,
    pane_width: f32,
    center_y: f32,
    wait: &WaitGap,
    raw_progress: f32,
    ui_scale: f32,
    style: &str,
    visibility_alpha: f32,
    is_portrait: bool,
    horiz_pad: f32,
    font_size: f32,
) {
    let progress = raw_progress.clamp(0.0, 1.0);
    let vis = visibility_alpha.clamp(0.0, 1.0);
    if vis <= 0.005 {
        return;
    }

    if style == "ring" {
        let (box_size, ring_scale, center_x) = if is_portrait {
            let bs = (font_size.clamp(16.0, 68.0) * 1.05).clamp(22.0, 68.0);
            (bs, bs / 36.0, horiz_pad + bs * 0.5)
        } else {
            (36.0 * ui_scale, ui_scale, pane_width * 0.5)
        };
        let r = (box_size - 4.0 * ring_scale) * 0.5;
        let center = Point::new(center_x, center_y);

        frame.stroke(
            &Path::circle(center, r),
            Stroke::default()
                .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.20 * vis))
                .with_width(4.0 * ring_scale),
        );

        let sweep = progress * std::f32::consts::TAU;
        let stroke_arc = |start_deg: f32, sweep_deg: f32| -> Path {
            Path::new(|b| {
                let segs = 32usize;
                for i in 0..=segs {
                    let a = (start_deg + sweep_deg * (i as f32 / segs as f32)).to_radians();
                    let pt = Point::new(center.x + r * a.cos(), center.y + r * a.sin());
                    if i == 0 {
                        b.move_to(pt);
                    } else {
                        b.line_to(pt);
                    }
                }
            })
        };

        if sweep > 0.001 {
            let sweep_deg = progress * 360.0;
            let main_arc = stroke_arc(-90.0, sweep_deg);
            frame.stroke(
                &main_arc,
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.18 * vis))
                    .with_width(8.0 * ring_scale)
                    .with_line_cap(canvas::LineCap::Round),
            );
            frame.stroke(
                &main_arc,
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.90 * vis))
                    .with_width(4.0 * ring_scale)
                    .with_line_cap(canvas::LineCap::Round),
            );
            if progress > 0.001 && progress < 0.999 {
                let head = -90.0 + sweep_deg;
                for (span, width, alpha) in [
                    (18.0_f32, 10.0 * ring_scale, 0.12 * vis),
                    (11.0_f32, 8.0 * ring_scale, 0.24 * vis),
                    (5.0_f32, 6.0 * ring_scale, 0.42 * vis),
                ] {
                    frame.stroke(
                        &stroke_arc(head - span, span),
                        Stroke::default()
                            .with_color(Color::from_rgba(1.0, 1.0, 1.0, alpha))
                            .with_width(width)
                            .with_line_cap(canvas::LineCap::Round),
                    );
                }
            }
        }
        return;
    }

    // Default `"note"` (`LyricsWaitNote`): in portrait scales with the user's selected
    // lyrics font size and aligns flush with the left edge of the lyrics.
    let (box_size, box_x) = if is_portrait {
        let (nb, _) = portrait_wait_metrics(font_size);
        (nb, portrait_wait_note_box_x(horiz_pad, nb))
    } else {
        (
            50.0 * ui_scale,
            if ui_scale <= 1.01 { 0.0 } else { HORIZ_PAD },
        )
    };
    let box_y = center_y - box_size * 0.5;
    let duration_ms = (wait.end_ms - wait.start_ms).max(1) as f32;
    let elapsed_ms = duration_ms * progress;
    let phase = std::f32::consts::TAU * elapsed_ms / 1_900.0;
    let breaths = (duration_ms as f64 / 2_200.0).round().max(1.0) as f32;
    let breath = 0.5 - 0.5 * (std::f32::consts::TAU * breaths * progress).cos();
    let glow = 0.6 + 0.4 * breath;
    let nearly_full = smooth_step((progress - 0.8) / 0.2);
    let glow_in = smooth_step(progress / 0.12);
    let resting = 0.8 + (0.9 - 0.8) * breath;
    let outer_scale = resting + (1.0 - resting) * nearly_full;

    // 1. Empty note silhouette
    let base_note = music_note_path(box_x, box_y, box_size, 1.0, outer_scale);
    frame.fill(&base_note, Color::from_rgba(1.0, 1.0, 1.0, 0.22 * vis));

    // 2. Back wave drifting oppositely (`amplitude = 1.25`, `lift = 0.07`)
    if let Some(back_path) = water_clipped_note_path(
        box_x,
        box_y,
        box_size,
        1.0,
        outer_scale,
        progress,
        -phase + 2.2,
        1.25,
        0.07,
    ) {
        frame.fill(
            &back_path,
            Color::from_rgba(1.0, 1.0, 1.0, 0.30 * glow_in * vis),
        );
    }

    // 3. Smooth multi-ring analytic vector glow halos (zero vertical clip seams)
    for (spread, strength) in [
        (1.28_f32, 0.035_f32),
        (1.22, 0.050),
        (1.17, 0.070),
        (1.12, 0.095),
        (1.08, 0.120),
        (1.04, 0.150),
    ] {
        let halo_alpha = strength * glow * glow_in * (0.75 + 0.25 * nearly_full) * vis;
        if halo_alpha > 0.002
            && let Some(halo_path) = water_clipped_note_path(
                box_x,
                box_y,
                box_size,
                spread,
                outer_scale,
                progress,
                phase,
                1.0,
                0.0,
            )
        {
            frame.fill(&halo_path, Color::from_rgba(1.0, 1.0, 1.0, halo_alpha));
        }
    }

    // 4. Crisp front water-filled note
    if let Some(front_path) = water_clipped_note_path(
        box_x,
        box_y,
        box_size,
        1.0,
        outer_scale,
        progress,
        phase,
        1.0,
        0.0,
    ) {
        frame.fill(&front_path, Color::from_rgba(1.0, 1.0, 1.0, vis));
    }
}

pub fn build_rich_row_sample_for_tests(start_ms: i64, text: &str) -> RichLyricLine {
    RichLyricLine {
        start_ms,
        text: text.into(),
        words: Vec::new(),
        agent: None,
        is_background: false,
        end_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rl_lyrics::TimedLyricWord;

    #[test]
    fn char_sweep_progress_advances_monotonically_across_word() {
        let p0 = char_sweep_progress(1_000.0, 1_000, 2_000, 0, 5);
        let p_mid = char_sweep_progress(1_500.0, 1_000, 2_000, 2, 5);
        let p_end = char_sweep_progress(2_200.0, 1_000, 2_000, 4, 5);
        assert!(p0 < p_mid);
        assert_eq!(p_end, 1.0);
    }

    #[test]
    fn layout_wraps_long_word_timed_lines_and_preserves_wait_gap() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 6_000,
                end_ms: 8_000,
                text: "One two three four five six seven".into(),
                words: vec![
                    TimedLyricWord {
                        text: "Supercalifragilistic".into(),
                        start_ms: 6_000,
                        end_ms: 6_800,
                        trailing_space: true,
                    },
                    TimedLyricWord {
                        text: "expialidocious".into(),
                        start_ms: 6_800,
                        end_ms: 7_600,
                        trailing_space: false,
                    },
                ],
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some("Terjemahan".into()),
            },
            DisplayLyricRow {
                start_ms: 15_000,
                end_ms: 18_000,
                text: "After instrumental break".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];

        let intro_layout = build_layout(&rows, 2_000.0, 340.0, 34.0, Some("LRCLIB".into()));
        assert!(intro_layout.wait_gap.is_some());
        assert_eq!(intro_layout.lines.len(), 2);
        assert!(intro_layout.lines[0].words[1].y > intro_layout.lines[0].words[0].y);

        let gap_layout = build_layout(&rows, 10_000.0, 340.0, 34.0, None);
        assert!(gap_layout.wait_gap.is_some());
        assert_eq!(gap_layout.active_index, 1);

        let sample = build_rich_row_sample_for_tests(0, "ok");
        assert_eq!(sample.text, "ok");
    }

    #[test]
    fn glyph_metrics_distinguish_wide_and_narrow_inter_chars() {
        let w_width = estimate_char_width('W', 40.0);
        let o_width = estimate_char_width('O', 40.0);
        let i_width = estimate_char_width('I', 40.0);
        assert!(w_width > o_width);
        assert!(o_width > i_width * 1.6);
        assert!(estimate_text_width("AROUND", 40.0) > estimate_text_width("IIIII", 40.0));
    }

    #[test]
    fn letter_magnify_envelope_grows_holds_and_shrinks() {
        assert_eq!(letter_magnify_envelope(-10.0, 400.0), 0.0);
        let mid = letter_magnify_envelope(600.0, 400.0);
        assert!(mid > 0.95);
        let later = letter_magnify_envelope(3_000.0, 400.0);
        assert_eq!(later, 0.0);
    }

    #[test]
    fn step_lyrics_motion_centers_active_line_and_staggers_neighbors() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 2_000,
                text: "First line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 2_000,
                end_ms: 5_000,
                text: "Second active line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 5_000,
                end_ms: 8_000,
                text: "Third follow line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];
        let mut motion = LyricsMotionState::default();
        step_lyrics_motion(
            &mut motion,
            "t1",
            &rows,
            500.0,
            0.0,
            480.0,
            36.0,
            None,
            true,
            0.016,
        );
        assert_eq!(motion.last_active_idx, Some(0));
        let first_center = motion.target_center_y;

        step_lyrics_motion(
            &mut motion,
            "t1",
            &rows,
            2_500.0,
            0.0,
            480.0,
            36.0,
            None,
            true,
            0.016,
        );
        assert_eq!(motion.last_active_idx, Some(1));
        assert!(motion.target_center_y > first_center);
        assert!(motion.lines[2].delay_s > motion.lines[0].delay_s);

        for _ in 0..120 {
            step_lyrics_motion(
                &mut motion,
                "t1",
                &rows,
                2_600.0,
                0.0,
                480.0,
                36.0,
                None,
                true,
                0.016,
            );
        }
        assert!((motion.lines[1].scroll_y - motion.target_center_y).abs() < 0.5);
    }

    #[test]
    fn rtl_detection_handles_arabic_hebrew_and_latin() {
        assert!(is_rtl_text("سلام"));
        assert!(is_rtl_text("שלום"));
        assert!(!is_rtl_text("Hello world"));
        assert_eq!(line_align_for(None, false, true), LineAlign::Right);
        assert_eq!(line_align_for(Some("v2"), false, true), LineAlign::Left);
        assert_eq!(line_align_for(None, true, true), LineAlign::Center);
    }

    #[test]
    fn ttf_glyph_outline_builds_for_inter_bold_letters() {
        assert!(inter_glyph_outline('A').is_some());
        assert!(inter_glyph_outline('U').is_some());
        assert!(inter_glyph_outline(' ').is_none());
        let ratio = inter_baseline_ratio();
        assert!((0.80..=1.15).contains(&ratio));
    }

    #[test]
    fn rtl_layout_orders_words_right_to_left() {
        let rows = vec![DisplayLyricRow {
            start_ms: 0,
            end_ms: 4_000,
            text: "مرحبا بالعالم".into(),
            words: vec![
                TimedLyricWord {
                    text: "مرحبا".into(),
                    start_ms: 0,
                    end_ms: 1_800,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "بالعالم".into(),
                    start_ms: 1_800,
                    end_ms: 3_600,
                    trailing_space: false,
                },
            ],
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: None,
            translated: None,
        }];
        let layout = build_layout(&rows, 500.0, 500.0, 36.0, None);
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(layout.lines[0].align, LineAlign::Right);
        assert_eq!(layout.lines[0].words.len(), 2);
        assert!(layout.lines[0].words[0].is_rtl);
        assert!(layout.lines[0].words[0].x > layout.lines[0].words[1].x);
    }

    #[test]
    fn overlapping_lines_remain_simultaneously_active_and_inactive_is_muted() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 1_000,
                end_ms: 5_000,
                text: "First overlapping line".into(),
                words: Vec::new(),
                agent: Some("v1".into()),
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 2_000,
                end_ms: 5_200,
                text: "Second overlapping line".into(),
                words: Vec::new(),
                agent: Some("v2".into()),
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 2_500,
                end_ms: 4_800,
                text: "(Background overlap)".into(),
                words: Vec::new(),
                agent: None,
                is_background: true,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 6_000,
                end_ms: 9_000,
                text: "Upcoming inactive line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];

        assert!(is_line_active(&rows, 0, 3_000.0));
        assert!(is_line_active(&rows, 1, 3_000.0));
        assert!(is_line_active(&rows, 2, 3_000.0));
        assert!(!is_line_active(&rows, 3, 3_000.0));

        let (depth, _blur) = target_depth_for_line(3, 1, false, false);
        assert!(0.40 * depth <= 0.40);
    }

    #[test]
    fn syllable_tokens_without_trailing_space_wrap_atomically() {
        let rows = vec![DisplayLyricRow {
            start_ms: 0,
            end_ms: 4_000,
            text: "Now what's happenin'?".into(),
            words: vec![
                TimedLyricWord {
                    text: "Now".into(),
                    start_ms: 0,
                    end_ms: 600,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "what's".into(),
                    start_ms: 600,
                    end_ms: 1_200,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "hap".into(),
                    start_ms: 1_200,
                    end_ms: 1_800,
                    trailing_space: false,
                },
                TimedLyricWord {
                    text: "penin'?".into(),
                    start_ms: 1_800,
                    end_ms: 2_600,
                    trailing_space: false,
                },
            ],
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: None,
            translated: None,
        }];
        // Width chosen so "Now what's " fits on line 1, forcing "happenin'?" to wrap together
        let layout = build_layout(&rows, 500.0, 290.0, 34.0, None);
        let words = &layout.lines[0].words;
        assert_eq!(words.len(), 4);
        assert_eq!(words[2].y, words[3].y);
    }

    #[test]
    fn per_line_active_growth_uses_staggered_bezier_tween_and_reserves_110_percent_width() {
        assert!(cubic_bezier_easing(0.16, 1.0, 0.3, 1.0, 0.25) > 0.65);
        assert!((cubic_bezier_easing(0.16, 1.0, 0.3, 1.0, 1.0) - 1.0).abs() < 1e-4);

        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 2_000,
                text: "First line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 2_000,
                end_ms: 5_000,
                text: "Second line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];
        let layout = build_layout(&rows, 500.0, 620.0, 36.0, None);
        let expected_wrap = ((620.0 - HORIZ_PAD * 2.0) / (1.10 + 4.0 / 36.0)).max(150.0);
        assert!((layout.lines[0].wrap_width - expected_wrap).abs() < 0.01);

        let mut motion = LyricsMotionState::default();
        step_lyrics_motion(
            &mut motion,
            "t_scale",
            &rows,
            500.0,
            0.0,
            620.0,
            36.0,
            None,
            true,
            0.016,
        );
        assert!((motion.lines[0].active_growth - 1.0).abs() < 0.01);
        assert!((motion.lines[1].active_growth - 0.0).abs() < 0.01);

        // Transition to line 1: entry has >= 110ms stagger delay, then fast-out growth
        step_lyrics_motion(
            &mut motion,
            "t_scale",
            &rows,
            2_200.0,
            0.0,
            620.0,
            36.0,
            None,
            true,
            0.016,
        );
        assert!(motion.lines[1].growth_delay_s > 0.08);
        assert!(motion.lines[0].active_growth < 1.0);

        for _ in 0..40 {
            step_lyrics_motion(
                &mut motion,
                "t_scale",
                &rows,
                2_500.0,
                0.0,
                620.0,
                36.0,
                None,
                true,
                0.016,
            );
        }
        assert!(motion.lines[1].active_growth >= 0.99);
        assert!(motion.lines[0].active_growth <= 0.01);
    }

    #[test]
    fn wait_gap_keeps_line_y_invariant_fades_smoothly_and_builds_note_path() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 2_000,
                text: "First vocal line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 9_000,
                end_ms: 12_000,
                text: "After long instrumental break".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];

        let active_layout = build_layout(&rows, 500.0, 620.0, 36.0, None);
        assert!(active_layout.wait_gap.is_none());
        let wait_layout = build_layout(&rows, 5_000.0, 620.0, 36.0, None);
        assert!(wait_layout.wait_gap.is_some());
        assert_eq!(active_layout.lines[0].y_top, wait_layout.lines[0].y_top);
        assert_eq!(active_layout.lines[1].y_top, wait_layout.lines[1].y_top);

        let mut motion = LyricsMotionState::default();
        step_lyrics_motion(
            &mut motion,
            "t_wait",
            &rows,
            500.0,
            0.0,
            620.0,
            36.0,
            None,
            true,
            0.016,
        );
        assert_eq!(motion.wait_alpha, 0.0);

        // Enter mid-song wait gap: wait_alpha fades in over ~360ms and lines separate smoothly
        for _ in 0..10 {
            step_lyrics_motion(
                &mut motion,
                "t_wait",
                &rows,
                5_000.0,
                0.0,
                620.0,
                36.0,
                None,
                true,
                0.016,
            );
        }
        assert!(motion.wait_alpha > 0.25 && motion.wait_alpha < 0.75);
        assert!(motion.lines[1].scroll_y < wait_layout.lines[1].y_top);

        for _ in 0..25 {
            step_lyrics_motion(
                &mut motion,
                "t_wait",
                &rows,
                6_000.0,
                0.0,
                620.0,
                36.0,
                None,
                true,
                0.016,
            );
        }
        assert!((motion.wait_alpha - 1.0).abs() < 0.01);

        // Exit wait gap at next vocal line: wait_alpha fades out over ~300ms instead of snapping
        step_lyrics_motion(
            &mut motion,
            "t_wait",
            &rows,
            9_200.0,
            0.0,
            620.0,
            36.0,
            None,
            true,
            0.10,
        );
        assert!(motion.wait_alpha > 0.4 && motion.wait_alpha < 0.9);
        assert!(motion.active_wait.is_some());

        for _ in 0..25 {
            step_lyrics_motion(
                &mut motion,
                "t_wait",
                &rows,
                9_500.0,
                0.0,
                620.0,
                36.0,
                None,
                true,
                0.016,
            );
        }
        assert_eq!(motion.wait_alpha, 0.0);
        assert!(motion.active_wait.is_none());

        let _note = music_note_path(40.0, 100.0, 65.0, 1.0, 0.9);
        assert!(water_clipped_note_path(40.0, 100.0, 65.0, 1.0, 0.9, 0.0, 0.0, 1.0, 0.0).is_none());
        assert!(water_clipped_note_path(40.0, 100.0, 65.0, 1.0, 0.9, 0.5, 1.2, 1.0, 0.0).is_some());
        assert!(water_clipped_note_path(40.0, 100.0, 65.0, 1.0, 1.0, 1.0, 2.4, 1.0, 0.0).is_some());
    }

    #[test]
    fn right_aligned_active_line_scales_within_canvas_without_left_clipping() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 3_000,
                text: "Left short line".into(),
                words: vec![
                    TimedLyricWord {
                        text: "Left".into(),
                        start_ms: 0,
                        end_ms: 1_000,
                        trailing_space: true,
                    },
                    TimedLyricWord {
                        text: "short".into(),
                        start_ms: 1_000,
                        end_ms: 2_000,
                        trailing_space: false,
                    },
                ],
                agent: Some("v1".into()),
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 3_000,
                end_ms: 7_000,
                text: "You're wasting your tongue".into(),
                words: vec![
                    TimedLyricWord {
                        text: "You're".into(),
                        start_ms: 3_000,
                        end_ms: 4_000,
                        trailing_space: true,
                    },
                    TimedLyricWord {
                        text: "wasting".into(),
                        start_ms: 4_000,
                        end_ms: 5_000,
                        trailing_space: true,
                    },
                    TimedLyricWord {
                        text: "your".into(),
                        start_ms: 5_000,
                        end_ms: 6_000,
                        trailing_space: true,
                    },
                    TimedLyricWord {
                        text: "tongue".into(),
                        start_ms: 6_000,
                        end_ms: 7_000,
                        trailing_space: false,
                    },
                ],
                agent: Some("v2".into()),
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];

        let pane_w = 640.0;
        let font_size = 56.0;
        let layout = build_layout(&rows, 3_500.0, pane_w, font_size, None);
        let left_line = &layout.lines[0];
        let right_line = &layout.lines[1];
        assert_eq!(left_line.align, LineAlign::Left);
        assert_eq!(right_line.align, LineAlign::Right);

        let line_scale = 1.10_f32;
        let anchor_x = HORIZ_PAD + right_line.pane_width;
        for w in &right_line.words {
            let scaled_x = anchor_x + (w.x - anchor_x) * line_scale;
            let scaled_right = scaled_x + estimate_text_width(&w.text, font_size * line_scale);
            assert!(
                scaled_x >= HORIZ_PAD - 1.0,
                "right-aligned word `{}` clipped left edge: scaled_x={scaled_x}",
                w.text
            );
            assert!(
                scaled_right <= HORIZ_PAD + right_line.pane_width + 2.0,
                "right-aligned word `{}` exceeded right edge: scaled_right={scaled_right}",
                w.text
            );
        }
        // Verify clear horizontal separation between v1 (left) and v2 (right)
        let right_tail_x = right_line.words.last().map_or(0.0, |w| w.x);
        assert!(right_tail_x > left_line.words[0].x + 120.0);
    }

    #[test]
    fn lyrics_pronunciation_stays_anchored_when_line_activates() {
        let rows = vec![DisplayLyricRow {
            start_ms: 1_000,
            end_ms: 4_000,
            text: "Glimpse of Us".into(),
            words: vec![
                TimedLyricWord {
                    text: "Glimpse".into(),
                    start_ms: 1_000,
                    end_ms: 2_000,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "of".into(),
                    start_ms: 2_000,
                    end_ms: 2_800,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "Us".into(),
                    start_ms: 2_800,
                    end_ms: 4_000,
                    trailing_space: false,
                },
            ],
            agent: None,
            is_background: false,
            romanized: Some("glimpse of us".into()),
            roman_words: None,
            translated: Some("sekilas tentang kita".into()),
        }];

        let inactive = build_layout(&rows, 0.0, 640.0, 42.0, None);
        let active = build_layout(&rows, 2_200.0, 640.0, 42.0, None);
        let line_in = &inactive.lines[0];
        let line_act = &active.lines[0];

        // Pronunciation & translation offsets relative to line top do not shift on activation
        assert_eq!(
            line_act.roman_y - line_act.y_top,
            line_in.roman_y - line_in.y_top
        );
        assert_eq!(
            line_act.trans_y - line_act.y_top,
            line_in.trans_y - line_in.y_top
        );

        // Scaling around `main_height * 0.5` expands main lyrics symmetrically while keeping
        // romanized/translated sublines proportionally separated without overlapping.
        let screen_top = 200.0_f32;
        let pivot_y = screen_top + line_act.main_height * 0.5;
        let line_scale = 1.10_f32;
        let base_roman_y = screen_top + (line_act.roman_y - line_act.y_top);
        let scaled_roman_y = pivot_y + (base_roman_y - pivot_y) * line_scale;
        let base_trans_y = screen_top + (line_act.trans_y - line_act.y_top);
        let scaled_trans_y = pivot_y + (base_trans_y - pivot_y) * line_scale;
        for w in &line_act.words {
            let word_y = screen_top + (w.y - line_act.y_top);
            let scaled_y = pivot_y + (word_y - pivot_y) * line_scale;
            assert!(
                scaled_roman_y > scaled_y + 42.0 * 0.5,
                "active scale should preserve vertical separation above romanized subline"
            );
        }
        assert!(scaled_trans_y > scaled_roman_y);
    }

    #[test]
    fn active_emphasis_and_growth_share_kmp_110ms_entry_delay() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 1_000,
                end_ms: 3_000,
                text: "First line".into(),
                words: vec![],
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 3_000,
                end_ms: 6_000,
                text: "Second line".into(),
                words: vec![],
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];
        let mut motion = LyricsMotionState::default();
        // Start on line 0 at 1500ms.
        step_lyrics_motion(
            &mut motion,
            "tr-kmp-delay",
            &rows,
            1_500.0,
            0.0,
            640.0,
            42.0,
            None,
            true,
            0.016,
        );
        assert!(motion.lines[1].active_growth < 0.01);
        assert!(motion.lines[1].emphasis < 0.01);

        // Advance past 3000ms for 90ms: still within KMP 110ms entry delay, so neither emphasis nor growth starts yet.
        for _ in 0..5 {
            step_lyrics_motion(
                &mut motion,
                "tr-kmp-delay",
                &rows,
                3_100.0,
                0.0,
                640.0,
                42.0,
                None,
                true,
                0.018,
            );
        }
        assert!(
            motion.lines[1].active_growth < 0.01 && motion.lines[1].emphasis < 0.01,
            "entry should honor 110ms delay for both growth ({}) and emphasis ({})",
            motion.lines[1].active_growth,
            motion.lines[1].emphasis
        );
        // Line 0 exits immediately with 0ms delay.
        assert!(motion.lines[0].active_growth < 0.85 && motion.lines[0].emphasis < 0.85);

        // Advance another 80ms (past 110ms delay): both growth and emphasis rise together.
        for _ in 0..4 {
            step_lyrics_motion(
                &mut motion,
                "tr-kmp-delay",
                &rows,
                3_250.0,
                0.0,
                640.0,
                42.0,
                None,
                true,
                0.020,
            );
        }
        assert!(motion.lines[1].active_growth > 0.15);
        assert!(motion.lines[1].emphasis > 0.15);
    }

    #[test]
    fn translate_expand_scales_line_height_smoothly_from_zero_to_full() {
        let rows = vec![DisplayLyricRow {
            start_ms: 1_000,
            end_ms: 4_000,
            text: "Hello world".into(),
            words: vec![
                TimedLyricWord {
                    text: "Hello".into(),
                    start_ms: 1_000,
                    end_ms: 2_500,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "world".into(),
                    start_ms: 2_500,
                    end_ms: 4_000,
                    trailing_space: false,
                },
            ],
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: None,
            translated: Some("Halo dunia".into()),
        }];

        let collapsed = build_layout_with_trans(&rows, 2_000.0, 640.0, 42.0, None, 0.0);
        let half = build_layout_with_trans(&rows, 2_000.0, 640.0, 42.0, None, 0.5);
        let full = build_layout_with_trans(&rows, 2_000.0, 640.0, 42.0, None, 1.0);

        let h0 = collapsed.lines[0].height;
        let h_half = half.lines[0].height;
        let h1 = full.lines[0].height;
        assert!(h0 < h_half && h_half < h1);
        assert!((h_half - 0.5 * (h0 + h1)).abs() < 0.01);
        assert_eq!(collapsed.lines[0].translated_lines.len(), 1);
        assert!(full.lines[0].trans_y > full.lines[0].y_top);
    }

    #[test]
    fn lyrics_layout_uses_kmp_40_percent_column_and_wider_inter_line_gap() {
        let pane_closed = estimated_lyrics_pane_width(1920.0, 0.0, 368.0, 8.0, 0.10);
        let pane_open = estimated_lyrics_pane_width(1920.0, 1.0, 368.0, 8.0, 0.10);
        let pane_video = estimated_lyrics_pane_width(1920.0, 0.0, 368.0, 120.0, 0.001);
        assert!((pane_closed - 720.0).abs() < 2.0);
        assert!((pane_open - 572.8).abs() < 2.0);
        assert!(pane_video > pane_closed);

        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 2_000,
                text: "First line".into(),
                words: vec![],
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 2_000,
                end_ms: 4_000,
                text: "Second line".into(),
                words: vec![],
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];
        let layout = build_layout(&rows, 500.0, pane_open, 42.0, None);
        let gap = layout.lines[1].y_top - (layout.lines[0].y_top + layout.lines[0].height);
        assert!(
            (34.0..=44.0).contains(&gap),
            "expected KMP line gap, got {gap}"
        );
    }

    #[test]
    fn glyph_glow_sprites_produce_smooth_gaussian_falloff() {
        let sprites = build_glyph_glow_sprites('O').expect("glyph O glow");
        assert!(sprites.glow.width >= 24);
        assert!(sprites.glow.height >= 24);
        assert!(sprites.glow.baseline_offset_em > sprites.glow.origin_x_em);

        let w = 48usize;
        let h = 48usize;
        let mut src = vec![0.0_f32; w * h];
        for y in 20..28 {
            for x in 20..28 {
                src[y * w + x] = 1.0;
            }
        }
        let blurred = gaussian_blur_alpha_passes(&src, w, h, 5);
        let center_a = (blurred[24 * w + 24] * 255.0).round() as u8;
        let mid_a = (blurred[24 * w + 18] * 255.0).round() as u8;
        let outer_a = (blurred[24 * w + 12] * 255.0).round() as u8;
        let corner_a = (blurred[0] * 255.0).round() as u8;
        assert!(center_a > mid_a && mid_a > outer_a && outer_a > 0);
        assert_eq!(corner_a, 0);
    }

    #[test]
    fn compute_provider_label_y_stays_anchored_until_line_1() {
        let center_y = 300.0;
        let line0_h = 56.0;
        let line0_active_y = 92.0;
        // Intro wait (m0_scroll_y < line0_active_y) and line 0 active (m0_scroll_y == line0_active_y)
        let y_wait = compute_provider_label_y(center_y, line0_h, 48.0, line0_active_y, 0.0);
        let y_line0 =
            compute_provider_label_y(center_y, line0_h, line0_active_y, line0_active_y, 0.0);
        assert!((y_wait - y_line0).abs() < 0.001);

        // Once line 1 activates and m0_scroll_y scrolls upward by 80px, label shifts up by 80px.
        let y_line1 = compute_provider_label_y(
            center_y,
            line0_h,
            line0_active_y + 80.0,
            line0_active_y,
            0.0,
        );
        assert!((y_line0 - y_line1 - 80.0).abs() < 0.001);
    }

    #[test]
    fn provider_label_redacts_youtube_music() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.lyrics_result = Some(rl_lyrics::providers::LyricsResult {
            provider: "YouTube Music".into(),
            lyrics: String::new(),
            manually_selected: false,
            songwriters: vec![],
        });
        assert_eq!(
            lyrics_provider_label(&app).as_deref(),
            Some("Lyrics from the music service")
        );
        app.lyrics_result = Some(rl_lyrics::providers::LyricsResult {
            provider: "Apple Music".into(),
            lyrics: String::new(),
            manually_selected: false,
            songwriters: vec![],
        });
        assert_eq!(
            lyrics_provider_label(&app).as_deref(),
            Some("Lyrics from Apple Music")
        );
        app.lyrics_result = Some(rl_lyrics::providers::LyricsResult {
            provider: "Custom".into(),
            lyrics: String::new(),
            manually_selected: true,
            songwriters: vec![],
        });
        assert_eq!(lyrics_provider_label(&app).as_deref(), Some("Lyrics"));
    }

    #[test]
    fn split_roman_tokens_align_only_beneath_non_latin_chars() {
        let text = "I love 君のこと";
        let rwords = rl_lyrics::romanize_words(text).expect("mixed line roman_words");
        let rows = vec![DisplayLyricRow {
            start_ms: 0,
            end_ms: 4_000,
            text: text.into(),
            words: vec![
                TimedLyricWord {
                    text: "I".into(),
                    start_ms: 0,
                    end_ms: 400,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "love".into(),
                    start_ms: 400,
                    end_ms: 1_200,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "君".into(),
                    start_ms: 1_200,
                    end_ms: 2_000,
                    trailing_space: false,
                },
                TimedLyricWord {
                    text: "の".into(),
                    start_ms: 2_000,
                    end_ms: 2_600,
                    trailing_space: false,
                },
                TimedLyricWord {
                    text: "こと".into(),
                    start_ms: 2_600,
                    end_ms: 3_800,
                    trailing_space: false,
                },
            ],
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: Some(rwords.clone()),
            translated: None,
        }];
        let layout = build_layout(&rows, 1_500.0, 760.0, 40.0, None);
        let line = &layout.lines[0];
        assert!(line.has_roman_tokens);
        assert_eq!(line.roman_tokens.len(), rwords.len());
        let non_latin_start_x = line.words[2].x;
        for tok in &line.roman_tokens {
            assert!(
                tok.x_offset >= non_latin_start_x - 20.0,
                "token `{}` placed under English prefix: tok_x={}, non_latin_start_x={non_latin_start_x}",
                tok.latin,
                tok.x_offset
            );
        }
        for pair in line.roman_tokens.windows(2) {
            let prev_end =
                pair[0].x_offset + estimate_text_width(&pair[0].latin, pair[0].font_size);
            assert!(
                pair[1].x_offset >= prev_end + 1.0,
                "adjacent roman tokens overlapped: `{}` ends at {prev_end}, `{}` starts at {}",
                pair[0].latin,
                pair[1].latin,
                pair[1].x_offset
            );
        }

        // Plain-text split romanization also aligns tokens beneath non-Latin characters.
        let plain_rows = vec![DisplayLyricRow {
            start_ms: 0,
            end_ms: 4_000,
            text: text.into(),
            words: Vec::new(),
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: Some(rwords),
            translated: None,
        }];
        let plain_layout = build_layout(&plain_rows, 1_500.0, 760.0, 40.0, None);
        assert!(plain_layout.lines[0].has_roman_tokens);
        assert!(!plain_layout.lines[0].plain_segments.is_empty());
        assert!(!plain_layout.lines[0].roman_tokens.is_empty());
    }

    #[test]
    fn non_alphabet_vector_classification_and_fallback_glyph_lookup() {
        assert!(is_drawn_per_letter("Hello"));
        assert!(is_drawn_per_letter("君のこと"));
        assert!(is_drawn_per_letter("사랑해"));
        assert!(is_drawn_per_letter("Привет"));
        assert!(!is_drawn_per_letter("مرحبا"));
        assert!(!is_drawn_per_letter("สวัสดี"));
        assert!(!is_drawn_per_letter("नमस्ते"));
        assert!(!is_drawn_per_letter("🔥"));

        #[cfg(windows)]
        if fallback_font_candidates('君')
            .iter()
            .any(|p| std::path::Path::new(p).is_file())
        {
            assert!(inter_glyph_outline('君').is_some());
        }
    }

    #[test]
    fn inactive_lyrics_depth_blur_increases_with_distance_and_glow_tiers_exist() {
        let (a_active, b_active) = target_depth_for_line(2, 2, true, false);
        assert!((a_active - 1.0).abs() < 0.001);
        assert_eq!(b_active, 0.0);

        let (_, b_near_below) = target_depth_for_line(3, 2, false, false);
        let (_, b_mid_below) = target_depth_for_line(4, 2, false, false);
        let (_, b_far_below) = target_depth_for_line(7, 2, false, false);
        let (_, b_near_above) = target_depth_for_line(1, 2, false, false);
        assert_eq!(b_near_below, 0.0);
        assert!(b_mid_below >= 1.3);
        assert!(b_far_below > b_mid_below);
        assert!(b_near_above >= 1.5);

        let blur_sprite = inter_glyph_blur_sprite('A').expect("cached 3-tier blur for 'A'");
        assert!(blur_sprite.tier1.width > 0 && blur_sprite.tier3.height > 0);
        let sprites = inter_glyph_glow_sprites('A').expect("cached glow tiers for 'A'");
        assert!(sprites.glow.width > 0 && sprites.wide_glow.height > 0);
    }

    #[test]
    fn translate_toggle_preserves_active_line_viewport_position() {
        let rows: Vec<DisplayLyricRow> = (0..12)
            .map(|i| DisplayLyricRow {
                start_ms: i * 5_000,
                end_ms: (i + 1) * 5_000,
                text: format!("Line number {i} with enough words to fill space"),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some(format!("Terjemahan baris ke {i} yang panjang")),
            })
            .collect();

        let mut motion = LyricsMotionState::default();
        let active_idx = 6;
        let pos_ms = 32_000.0;
        let pane_w = 560.0;
        let font_sz = 34.0;

        step_lyrics_motion_with_trans(
            &mut motion,
            "tr-trans-pin",
            &rows,
            pos_ms,
            0.0,
            pane_w,
            font_sz,
            None,
            true,
            0.0,
            0.016,
        );

        let base_layout = build_layout_with_trans(&rows, pos_ms, pane_w, font_sz, None, 0.0);
        let initial_rel_y = base_layout.lines[active_idx].y_top - motion.lines[active_idx].scroll_y;

        // Animate translation expanding 0.0 -> 1.0 and collapsing 1.0 -> 0.0.
        for step in 1..=20 {
            let expand = step as f32 / 20.0;
            step_lyrics_motion_with_trans(
                &mut motion,
                "tr-trans-pin",
                &rows,
                pos_ms,
                0.0,
                pane_w,
                font_sz,
                None,
                true,
                expand,
                0.016,
            );
            let cur_layout = build_layout_with_trans(&rows, pos_ms, pane_w, font_sz, None, expand);
            let rel_y = cur_layout.lines[active_idx].y_top - motion.lines[active_idx].scroll_y;
            assert!(
                (rel_y - initial_rel_y).abs() < 1.0,
                "expand={expand} drifted rel_y={rel_y} vs initial={initial_rel_y}"
            );
            let active_center_err = (cur_layout.lines[active_idx].y_top
                + cur_layout.lines[active_idx].main_height * 0.5)
                - motion.lines[active_idx].scroll_y;
            assert!(
                active_center_err.abs() < 1.0,
                "active line center shifted on expand={expand}: err={active_center_err}"
            );
        }

        for step in (0..20).rev() {
            let expand = step as f32 / 20.0;
            step_lyrics_motion_with_trans(
                &mut motion,
                "tr-trans-pin",
                &rows,
                pos_ms,
                0.0,
                pane_w,
                font_sz,
                None,
                true,
                expand,
                0.016,
            );
            let cur_layout = build_layout_with_trans(&rows, pos_ms, pane_w, font_sz, None, expand);
            let active_center_err = (cur_layout.lines[active_idx].y_top
                + cur_layout.lines[active_idx].main_height * 0.5)
                - motion.lines[active_idx].scroll_y;
            assert!(
                active_center_err.abs() < 1.0,
                "active line center shifted on collapse={expand}: err={active_center_err}"
            );
        }
    }

    #[test]
    fn joined_syllables_share_group_id_and_smooth_magnify_shrink() {
        let rows = vec![DisplayLyricRow {
            start_ms: 1_000,
            end_ms: 3_500,
            text: "repeat history".into(),
            words: vec![
                TimedLyricWord {
                    text: "re".into(),
                    start_ms: 1_000,
                    end_ms: 1_250,
                    trailing_space: false,
                },
                TimedLyricWord {
                    text: "peat".into(),
                    start_ms: 1_250,
                    end_ms: 2_100,
                    trailing_space: true,
                },
                TimedLyricWord {
                    text: "history".into(),
                    start_ms: 2_100,
                    end_ms: 3_500,
                    trailing_space: false,
                },
            ],
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: None,
            translated: None,
        }];

        let layout = build_layout(&rows, 1_300.0, 640.0, 40.0, None);
        let words = &layout.lines[0].words;
        assert_eq!(words.len(), 3);
        assert_eq!(words[0].group_id, words[1].group_id);
        assert_ne!(words[1].group_id, words[2].group_id);

        // KMP `letterMagnifyEnvelope` uses `shrinkMs = (lingerMs * 2).coerceIn(300, 850)`:
        // for linger = 400ms (grow = 560, hold = 400, shrink = 800), at t = 1560ms it is still settling.
        let tail = letter_magnify_envelope(1_560.0, 400.0);
        assert!(
            tail > 0.05 && tail < 0.50,
            "magnify shrink should still ease smoothly at 1560ms, got {tail}"
        );
        assert_eq!(letter_magnify_envelope(1_800.0, 400.0), 0.0);
    }

    #[test]
    fn slow_highlight_wave_flows_smoothly_per_letter_and_scales_with_duration() {
        let centers_em = [0.42_f32, 0.96, 1.38, 1.85];
        let eval_wave = |now_ms: f32, group_start: f32, group_dur: f32| -> Vec<f32> {
            let group_w_em = 2.35_f32;
            let group_ms_per_em = group_dur / group_w_em;
            let avg_linger = group_dur / 4.0;
            let group_end = group_start + group_dur;
            let raw: Vec<f32> = (0..4)
                .map(|i| {
                    let lit_ms = group_start + i as f32 * avg_linger;
                    let char_em = group_w_em / 4.0;
                    let slow =
                        slow_highlight_factor(group_ms_per_em, avg_linger / char_em, group_dur);
                    let rem = (group_end - lit_ms).max(avg_linger);
                    slow * slow_wave_char_magnify(now_ms - lit_ms, avg_linger, group_dur, rem)
                })
                .collect();
            smooth_magnify_wave_em(&raw, &centers_em)
        };

        // Long slow highlight ("more", 2100ms): does not pre-fire before start.
        let before = eval_wave(980.0, 1_000.0, 2_100.0);
        assert!(before.iter().all(|&m| m == 0.0));

        // Early wave: leading letter swells first without sharp neighbor jumps.
        let early = eval_wave(1_350.0, 1_000.0, 2_100.0);
        assert!(early[0] > early[3] && early[0] > 0.2);
        for pair in early.windows(2) {
            assert!((pair[0] - pair[1]).abs() * LETTER_MAGNIFY <= 0.035);
        }

        // Late in word: crest has moved toward trailing letters while leading 'm' has already eased down.
        let late = eval_wave(2_950.0, 1_000.0, 2_100.0);
        assert!(
            late[3] > late[0] && late[0] < 0.55 && (late[3] - late[0]) > 0.30,
            "slow wave should travel per-letter rather than locking as a static block: {:?}",
            late
        );
        for pair in late.windows(2) {
            assert!((pair[0] - pair[1]).abs() * LETTER_MAGNIFY <= 0.035);
        }

        // Trailing letter settles cleanly within the 750ms post-word active window.
        let settled_long = eval_wave(3_850.0, 1_000.0, 2_100.0);
        assert!(settled_long.iter().all(|&m| m == 0.0));

        // Shorter slow word (1050ms) settles much sooner than 2100ms.
        let short_peak = eval_wave(1_450.0, 1_000.0, 1_050.0);
        assert!(short_peak.iter().any(|&m| m > 0.08));
        let short_settled = eval_wave(2_650.0, 1_000.0, 1_050.0);
        assert!(short_settled.iter().all(|&m| m == 0.0));
    }

    #[test]
    fn normal_and_fast_highlights_do_not_magnify() {
        // Fast word ("me", 320ms, 1.45 em)
        assert_eq!(
            slow_highlight_factor(320.0 / 1.45, 160.0 / 0.72, 320.0),
            0.0
        );
        // Fast long word ("everything", 900ms, 5.5 em -> 163 ms/em)
        assert_eq!(slow_highlight_factor(900.0 / 5.5, 90.0 / 0.55, 900.0), 0.0);
        // Tiny fast word ("I", 200ms, 0.30 em)
        assert_eq!(
            slow_highlight_factor(200.0 / 0.30, 200.0 / 0.30, 200.0),
            0.0
        );
    }

    #[test]
    fn word_sweep_window_swipes_left_to_right_without_whole_word_pop() {
        let group_start = 2_000_i64;
        let group_end = 2_650_i64;
        let group_x = 120.0_f32;
        let total_w = 180.0_f32;
        let wipe_fade_px = 36.0_f32;
        let slowness = 0.5_f32;
        let syl_spans = [(
            group_x,
            group_x + total_w,
            group_start as f32,
            group_end as f32,
        )];

        // Right at onset (`now == group_start`), nothing ahead of `group_x` is lit yet.
        let at_start = compute_word_sweep_window(
            group_start as f32,
            group_start,
            group_end,
            group_x,
            total_w,
            wipe_fade_px,
            slowness,
            false,
            &syl_spans,
        );
        assert!(
            at_start.grad_tail <= group_x + 0.01,
            "untouched word must start unlit at group_x, got {}",
            at_start.grad_tail
        );
        assert_eq!(at_start.tail_blend, 0.0);

        // Shortly after the first letter starts (`+35ms`), the soft leading wave stays on the
        // left side and never flashes the entire trailing word brighter all at once.
        let early = compute_word_sweep_window(
            group_start as f32 + 35.0,
            group_start,
            group_end,
            group_x,
            total_w,
            wipe_fade_px,
            slowness,
            false,
            &syl_spans,
        );
        assert!(
            early.grad_tail > group_x && early.grad_tail < group_x + total_w * 0.55,
            "early soft light should only reach left part of word, got grad_tail={} (word {}..{})",
            early.grad_tail,
            group_x,
            group_x + total_w
        );

        // Monotonic, jump-free left-to-right sweep until the entire word finishes cleanly.
        let mut prev = at_start;
        for step_ms in (10..=900).step_by(15) {
            let cur = compute_word_sweep_window(
                group_start as f32 + step_ms as f32,
                group_start,
                group_end,
                group_x,
                total_w,
                wipe_fade_px,
                slowness,
                false,
                &syl_spans,
            );
            assert!(
                cur.sweep_x >= prev.sweep_x - 0.001,
                "sweep_x moved backwards at +{step_ms}ms: {} -> {}",
                prev.sweep_x,
                cur.sweep_x
            );
            assert!(
                cur.grad_tail >= prev.grad_tail - 0.001,
                "grad_tail moved backwards at +{step_ms}ms: {} -> {}",
                prev.grad_tail,
                cur.grad_tail
            );
            prev = cur;
        }
        assert!(
            prev.grad_left >= group_x + total_w,
            "word should be completely lit after finish_ms, got grad_left={}",
            prev.grad_left
        );
    }

    #[test]
    fn line_stays_active_until_auto_scroll_then_deactivates() {
        let make_row = |start_ms: i64, end_ms: i64, text: &str| DisplayLyricRow {
            start_ms,
            end_ms,
            text: text.into(),
            words: vec![TimedLyricWord {
                text: text.into(),
                start_ms,
                end_ms,
                trailing_space: false,
            }],
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: None,
            translated: None,
        };
        let rows = vec![
            make_row(1_000, 3_000, "First"),
            make_row(5_500, 7_500, "Second"),
            make_row(13_000, 15_000, "Final"),
        ];

        let mut motion = LyricsMotionState::default();
        // Before line 0 starts (`500ms`), nothing is active.
        step_lyrics_motion(
            &mut motion,
            "tr-active-scroll",
            &rows,
            500.0,
            0.0,
            640.0,
            40.0,
            None,
            true,
            0.016,
        );
        assert!(motion.lines[0].emphasis < 0.01);
        assert!(motion.lines[0].active_growth < 0.01);

        // Inside line 0 (`2_000ms`): line 0 settles into full active state.
        for _ in 0..45 {
            step_lyrics_motion(
                &mut motion,
                "tr-active-scroll",
                &rows,
                2_000.0,
                0.0,
                640.0,
                40.0,
                None,
                true,
                0.016,
            );
        }
        assert!(motion.lines[0].emphasis >= 0.99);
        assert!(motion.lines[0].active_growth >= 0.99);

        // Past line 0's end (`3_000ms`), still before auto-scroll to line 1 (`5_500ms`): stays active.
        for _ in 0..10 {
            step_lyrics_motion(
                &mut motion,
                "tr-active-scroll",
                &rows,
                4_500.0,
                0.0,
                640.0,
                40.0,
                None,
                true,
                0.016,
            );
        }
        assert!(
            motion.lines[0].emphasis >= 0.99 && motion.lines[0].active_growth >= 0.99,
            "line 0 should remain active before auto-scroll at 5500ms (emp={}, growth={})",
            motion.lines[0].emphasis,
            motion.lines[0].active_growth
        );
        assert!(!motion.lines[1].was_active);

        // Auto-scroll moves to line 1 (`5_600ms`): line 0 now deactivates.
        for _ in 0..10 {
            step_lyrics_motion(
                &mut motion,
                "tr-active-scroll",
                &rows,
                5_600.0,
                0.0,
                640.0,
                40.0,
                None,
                true,
                0.016,
            );
        }
        assert!(!motion.lines[0].was_active);
        assert!(motion.lines[0].emphasis < 0.95 && motion.lines[0].active_growth < 0.95);
        assert!(motion.lines[1].was_active);

        // Settle line 1 active, then enter wait gap at `7_600ms` (5.5s gap > WAIT_GAP_THRESHOLD_MS).
        for _ in 0..40 {
            step_lyrics_motion(
                &mut motion,
                "tr-active-scroll",
                &rows,
                7_000.0,
                0.0,
                640.0,
                40.0,
                None,
                true,
                0.016,
            );
        }
        assert!(motion.lines[1].emphasis >= 0.99);
        step_lyrics_motion(
            &mut motion,
            "tr-active-scroll",
            &rows,
            7_600.0,
            0.0,
            640.0,
            40.0,
            None,
            true,
            0.016,
        );
        assert!(!motion.lines[1].was_active);
        assert!(motion.active_wait.is_some());

        // Final line (`13_000..15_000`): has no next main line, so it deactivates past `15_000ms`.
        for _ in 0..40 {
            step_lyrics_motion(
                &mut motion,
                "tr-active-scroll",
                &rows,
                14_000.0,
                0.0,
                640.0,
                40.0,
                None,
                true,
                0.016,
            );
        }
        assert!(motion.lines[2].was_active);
        step_lyrics_motion(
            &mut motion,
            "tr-active-scroll",
            &rows,
            16_000.0,
            0.0,
            640.0,
            40.0,
            None,
            true,
            0.016,
        );
        assert!(!motion.lines[2].was_active);
    }

    #[cfg(windows)]
    #[test]
    fn fallback_font_candidates_prioritize_lightweight_per_script_fonts() {
        assert!(
            fallback_font_candidates('“')[0].ends_with("segoeuib.ttf"),
            "Latin/punctuation fallback must prefer small segoeuib.ttf over CJK fonts"
        );
        assert!(
            fallback_font_candidates('あ')[0].ends_with("YuGothB.ttc"),
            "Kana fallback must prioritize YuGothB.ttc"
        );
        assert!(
            fallback_font_candidates('한')[0].ends_with("malgunbd.ttf"),
            "Hangul fallback must prioritize malgunbd.ttf"
        );
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "android", target_os = "ios")))]
    #[test]
    fn linux_hangul_font_candidates_include_fedora_vf_and_ubuntu_static() {
        let candidates = fallback_font_candidates('한');
        assert!(
            candidates[0].ends_with("google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc"),
            "Fedora NotoSansCJK-VF.ttc must be prioritized first for Hangul"
        );
        assert!(
            candidates
                .iter()
                .any(|p| p.ends_with("opentype/noto/NotoSansCJK-Bold.ttc")),
            "Ubuntu static NotoSansCJK-Bold.ttc must be in Hangul candidates"
        );
        if candidates.iter().any(|p| std::path::Path::new(p).is_file()) {
            assert!(
                inter_glyph_outline('가').is_some(),
                "Hangul '가' vector outline must succeed when any Linux fallback font is installed"
            );
        }
        let has_full_hangul = candidates.iter().any(|p| {
            !p.ends_with("DroidSansFallbackFull.ttf") && std::path::Path::new(p).is_file()
        }) || fontconfig_fallback_path('한').is_some_and(|p| {
            !p.ends_with("DroidSansFallbackFull.ttf")
                && best_face_in_file('한', load_fallback_font_faces(p)).is_some()
        });
        if has_full_hangul {
            assert!(
                inter_glyph_outline('한').is_some(),
                "Hangul '한' vector outline must succeed when a full Linux Hangul font is installed"
            );
        }
    }

    #[test]
    fn skrifa_inter_metrics_and_hangul_collection_scoring() {
        assert!(inter_bold_face().is_some());
        let ratio = inter_baseline_ratio();
        assert!(
            (0.75..=1.10).contains(&ratio),
            "unexpected baseline ratio {ratio}"
        );
        assert!(inter_glyph_outline('A').is_some());
        assert!(estimate_char_width('A', 40.0) > 10.0);

        let kr_prop = prefer_collection_face_score('한', "noto sans cjk kr", false);
        let jp_prop = prefer_collection_face_score('한', "noto sans cjk jp", false);
        let kr_mono = prefer_collection_face_score('한', "noto sans mono cjk kr", true);
        assert!(
            kr_prop > jp_prop,
            "KR face should outrank JP face for Hangul"
        );
        assert!(kr_prop > kr_mono, "Proportional KR should outrank Mono KR");
    }

    #[test]
    fn portrait_inter_line_pitch_is_tighter_than_landscape() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 3_000,
                text: "Alone again".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some("Sendirian lagi".into()),
            },
            DisplayLyricRow {
                start_ms: 3_000,
                end_ms: 6_000,
                text: "No use looking out".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some("Tak ada gunanya melihat keluar".into()),
            },
        ];
        let portrait = build_layout_with_opts(&rows, 1_000.0, 380.0, 28.0, None, 1.0, true);
        let landscape = build_layout_with_opts(&rows, 1_000.0, 640.0, 28.0, None, 1.0, false);
        let portrait_pitch = portrait.lines[1].y_top - portrait.lines[0].y_top;
        let landscape_pitch = landscape.lines[1].y_top - landscape.lines[0].y_top;
        assert!(
            portrait_pitch < landscape_pitch,
            "portrait pitch ({portrait_pitch}) should be tighter than landscape ({landscape_pitch})"
        );
        assert!(
            portrait_pitch <= 82.0,
            "portrait translated pitch ({portrait_pitch}) should remain compact like KMP"
        );
    }

    #[test]
    fn intro_wait_gap_blurs_second_line_and_keeps_first_line_sharp() {
        let (_, blur_0) = target_depth_for_line_with_wait(0, 0, false, false, true);
        let (_, blur_1) = target_depth_for_line_with_wait(1, 0, false, false, true);
        let (_, blur_2) = target_depth_for_line_with_wait(2, 0, false, false, true);
        assert_eq!(blur_0, 0.0);
        assert!(blur_1 >= 1.3 && blur_2 > blur_1);
    }

    #[test]
    fn font_size_switch_between_lyrics_and_player_preview_snaps_scroll() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 4_000,
                text: "First line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some("Baris pertama".into()),
            },
            DisplayLyricRow {
                start_ms: 4_000,
                end_ms: 8_000,
                text: "Dancing ourselves clean".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some("Menari".into()),
            },
        ];
        let mut motion = LyricsMotionState::default();
        step_lyrics_motion_with_opts(
            &mut motion,
            "tr-preview",
            &rows,
            5_000.0,
            0.0,
            372.0,
            28.0,
            Some("Lyrics from Paxsenix"),
            true,
            1.0,
            true,
            0.016,
        );
        step_lyrics_motion_with_opts(
            &mut motion,
            "tr-preview",
            &rows,
            5_000.0,
            0.0,
            372.0,
            22.0,
            None,
            true,
            0.0,
            true,
            0.016,
        );
        assert!((motion.last_font_size - 22.0).abs() < 0.01);
        assert!((motion.lines[1].scroll_y - motion.target_center_y).abs() < 0.5);
    }

    #[test]
    fn portrait_holds_scroll_on_earlier_overlapping_line_until_it_ends() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 1_000,
                end_ms: 5_000,
                text: "Hold this earlier phrase".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 3_500,
                end_ms: 7_000,
                text: "Overlapping next phrase".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];

        let (portrait_during_overlap, _) = compute_active_and_wait_with_opts(&rows, 4_000.0, true);
        let (landscape_during_overlap, _) =
            compute_active_and_wait_with_opts(&rows, 4_000.0, false);
        assert_eq!(portrait_during_overlap, 0);
        assert_eq!(landscape_during_overlap, 1);

        let (portrait_after_end, _) = compute_active_and_wait_with_opts(&rows, 5_100.0, true);
        assert_eq!(portrait_after_end, 1);
    }

    #[test]
    fn portrait_multiline_translated_pitch_matches_kmp() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 4_000,
                text: "Just give her, you got no hope, not no sliver".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some(
                    "Berikan saja padanya, kamu tak punya harapan, tak ada sepotong pun".into(),
                ),
            },
            DisplayLyricRow {
                start_ms: 4_000,
                end_ms: 8_000,
                text: "All day, I keep on singing straight into the night".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: Some("Sepanjang hari, aku terus bernyanyi sepanjang malam".into()),
            },
            DisplayLyricRow {
                start_ms: 8_000,
                end_ms: 12_000,
                text: "Next phrase".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];
        let layout = build_layout_with_opts(
            &rows,
            1_000.0,
            368.0 + PORTRAIT_HORIZ_PAD * 2.0,
            28.0,
            None,
            1.0,
            true,
        );
        let top_pad_0 = layout.lines[0].y_top - layout.lines[0].box_top;
        assert!(
            (12.0..=17.0).contains(&top_pad_0),
            "box_top_pad ({top_pad_0}) should center layout_ratio room matching KMP (~14px)"
        );
        let pitch_0 = layout.lines[1].box_top - layout.lines[0].box_top;
        let pitch_1 = layout.lines[2].box_top - layout.lines[1].box_top;
        assert!(
            (pitch_0 - 151.25).abs() < 4.0,
            "2+2 portrait pitch ({pitch_0}) should match KMP (~151px)"
        );
        assert!(
            (pitch_1 - 200.7).abs() < 4.0,
            "3+2 portrait pitch ({pitch_1}) should match KMP (~201px)"
        );
    }

    #[test]
    fn step_spring_unit_glides_smoothly_without_early_snap() {
        let mut pos = 0.0_f32;
        let mut vel = 0.0_f32;
        let mut saw_high_glide = false;
        for _ in 0..80 {
            step_spring_unit(&mut pos, &mut vel, 1.0, 240.0, 1.0, 0.016);
            if pos > 0.94 && pos < 0.998 {
                saw_high_glide = true;
            }
        }
        assert!(
            saw_high_glide,
            "step_spring_unit must glide smoothly through 0.94..0.998 instead of snapping at 0.92"
        );
        assert!(pos > 0.995);
    }

    #[test]
    fn portrait_wait_anchor_places_next_line_at_76px_for_intro_and_mid_song() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 8_000,
                end_ms: 11_000,
                text: "First line after intro".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 22_000,
                end_ms: 26_000,
                text: "Second line after mid-song wait".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];

        // Intro wait (before_idx == 0)
        let intro_layout = build_layout_with_opts(&rows, 2_000.0, 368.0, 28.0, None, 1.0, true);
        let intro_wait = intro_layout
            .wait_gap
            .as_ref()
            .expect("intro wait should be active at 2s");
        assert_eq!(intro_wait.before_idx, 0);
        let intro_anchor = layout_anchor_y(&intro_layout, true);
        assert!(
            ((intro_layout.lines[0].box_top - intro_anchor) - 76.0).abs() < 0.5,
            "intro next line gap should be 76px, got {}",
            intro_layout.lines[0].box_top - intro_anchor
        );

        // Mid-song wait (before_idx == 1)
        let mid_layout = build_layout_with_opts(&rows, 14_000.0, 368.0, 28.0, None, 1.0, true);
        let mid_wait = mid_layout
            .wait_gap
            .as_ref()
            .expect("mid-song wait should be active at 14s");
        assert_eq!(mid_wait.before_idx, 1);
        let mid_anchor = layout_anchor_y(&mid_layout, true);
        assert!(
            ((mid_layout.lines[1].box_top - mid_anchor) - 76.0).abs() < 0.5,
            "mid-song next line gap should be 76px, got {}",
            mid_layout.lines[1].box_top - mid_anchor
        );

        let intro_motion = target_scroll_for_line(&intro_layout, 0, true);
        assert!(
            ((intro_layout.lines[0].box_top - intro_motion) - 76.0).abs() < 0.5,
            "preview motion intro scroll must align next line at 76px"
        );
        let mid_motion = target_scroll_for_line(&mid_layout, 1, true);
        assert!(
            ((mid_layout.lines[1].box_top - mid_motion) - 76.0).abs() < 0.5,
            "preview motion mid-song scroll must align next line at 76px"
        );
    }

    #[test]
    fn lyrics_canvas_ignores_left_release_without_prior_press_inside_canvas() {
        let rows = vec![DisplayLyricRow {
            start_ms: 1_000,
            end_ms: 5_000,
            text: "Test lyric line".into(),
            words: Vec::new(),
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: None,
            translated: None,
        }];
        use iced::widget::canvas::Program as _;
        let prog = LyricsCanvasProgram {
            track_id: "t1".into(),
            rows: Arc::new(rows),
            pos_ms: 1_500.0,
            clock_secs: 1.5,
            is_playing: true,
            font_size: 28.0,
            provider_label: None,
            songwriters: Vec::new(),
            manual_offset: 0.0,
            motion: LyricsMotionState::default(),
            wait_style: "note".into(),
            accent: Color::WHITE,
            font: FONT_BOLD,
            is_portrait: true,
            controls_hidden_portrait: false,
            alpha_mul: 1.0,
            appear_offset_y: 0.0,
            trans_expand: 0.0,
            trans_alpha: 1.0,
        };
        let mut state = LyricsCanvasState::default();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(360.0, 500.0));
        let cursor = mouse::Cursor::Available(Point::new(100.0, 20.0));
        let ev = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let action = prog.update(&mut state, &ev, bounds, cursor);
        assert!(
            action.is_none(),
            "releasing a header drag over the lyrics canvas must not seek to a line"
        );
    }

    #[test]
    fn portrait_wait_indicator_scales_with_font_size_and_aligns_left() {
        let (small_box, small_slot) = portrait_wait_metrics(20.0);
        let (med_box, med_slot) = portrait_wait_metrics(28.0);
        let (large_box, large_slot) = portrait_wait_metrics(44.0);
        assert!(small_box < med_box && med_box < large_box);
        assert!(small_slot < med_slot && med_slot < large_slot);
        assert!((med_slot - 76.0).abs() < 0.5);
        // Visible glyph height (18/24 = 0.75 * box_size) should closely match user font_size.
        assert!((small_box * 0.75 - 20.0).abs() < 2.0);
        assert!((large_box * 0.75 - 44.0).abs() < 3.0);

        let box_x = portrait_wait_note_box_x(0.0, med_box);
        let note_head_x = box_x + 0.25 * med_box;
        assert!(
            (0.0..=4.0).contains(&note_head_x),
            "note head left edge should align flush with portrait horiz_pad=0, got {note_head_x}"
        );
        // With PORTRAIT_HORIZ_PAD=24, the entire wait note box stays safely inside canvas bounds.
        assert!(
            portrait_wait_note_box_x(PORTRAIT_HORIZ_PAD, med_box) >= 0.0,
            "portrait wait note box must stay inside canvas left bound"
        );
    }

    #[test]
    fn portrait_lyrics_left_pad_keeps_active_scaled_line_inside_canvas() {
        let rows = vec![DisplayLyricRow {
            start_ms: 0,
            end_ms: 4_000,
            text: "Aquamarine".into(),
            words: vec![rl_lyrics::TimedLyricWord {
                text: "Aquamarine".into(),
                start_ms: 0,
                end_ms: 4_000,
                trailing_space: false,
            }],
            agent: None,
            is_background: false,
            romanized: None,
            roman_words: None,
            translated: None,
        }];
        let layout = build_layout_with_opts(&rows, 500.0, 390.0, 28.0, None, 0.0, true);
        let line = &layout.lines[0];
        let anchor_x = PORTRAIT_HORIZ_PAD;
        let line_scale = 1.08_f32;
        assert!(!line.words.is_empty());
        let min_x = line
            .words
            .iter()
            .map(|w| (w.x - anchor_x) * line_scale + anchor_x)
            .fold(f32::INFINITY, f32::min);
        assert!(
            min_x >= PORTRAIT_HORIZ_PAD - 1.0,
            "active left-aligned portrait word must not clip past canvas left edge, got x={min_x}"
        );
        assert!(
            (line.pane_width - (390.0 - PORTRAIT_HORIZ_PAD * 2.0)).abs() < 0.5,
            "portrait wrap width should subtract 2 * PORTRAIT_HORIZ_PAD, got {}",
            line.pane_width
        );
    }

    #[test]
    fn portrait_lyrics_preview_edge_fade_dissolves_top_and_bottom() {
        // Audio mode preview (~104px tall)
        assert!(preview_edge_fade(-2.0, 104.0, false) < 0.10);
        assert!((preview_edge_fade(24.0, 104.0, false) - 1.0).abs() < 0.01);
        assert!(preview_edge_fade(96.0, 104.0, false) < 0.35);
        assert!(preview_edge_fade(101.0, 104.0, false) < 0.12);
        assert_eq!(preview_edge_fade(108.0, 104.0, false), 0.0);

        // Wide video preview (~260px tall)
        assert!(preview_edge_fade(-2.0, 260.0, true) < 0.10);
        assert!((preview_edge_fade(24.0, 260.0, true) - 1.0).abs() < 0.01);
        assert!((preview_edge_fade(120.0, 260.0, true) - 1.0).abs() < 0.01);
        assert!(preview_edge_fade(250.0, 260.0, true) < 0.25);
        assert_eq!(preview_edge_fade(264.0, 260.0, true), 0.0);
    }

    #[test]
    fn portrait_lyrics_preview_edge_fade_span_clips_zero_at_edges() {
        assert_eq!(preview_edge_fade_span(2.0, 18.0, 120.0, false), 0.0);
        assert_eq!(preview_edge_fade_span(98.0, 114.5, 120.0, false), 0.0);
        let mid = preview_edge_fade_span(42.0, 62.0, 120.0, false);
        assert!(mid > 0.9, "center preview row should be crisp, got {mid}");
        let fading = preview_edge_fade_span(76.0, 96.0, 120.0, false);
        assert!(
            (0.05..0.95).contains(&fading),
            "bottom approach row should fade progressively, got {fading}"
        );
    }

    #[test]
    fn portrait_lyrics_preview_active_line_stays_full_white_at_resting_inset() {
        // Resting active row top at 12..14px inside 104px audio or 260px video preview
        // must remain crisp full-white instead of getting dimmed by top edge fade.
        assert_eq!(preview_edge_fade_span(12.0, 36.0, 104.0, false), 1.0);
        assert_eq!(preview_edge_fade_span(14.0, 38.0, 260.0, true), 1.0);
        assert_eq!(preview_row_edge(true, 6.0, 30.0, 104.0, false), 1.0);
        assert_eq!(preview_row_edge(true, 8.0, 32.0, 260.0, true), 1.0);
    }

    #[test]
    fn preview_row_edge_smoothly_fades_active_rows_without_cliff() {
        assert_eq!(preview_row_edge(true, 10.0, 34.0, 104.0, false), 1.0);
        let near_top = preview_row_edge(true, 0.0, 24.0, 104.0, false);
        assert!(
            (0.20..0.95).contains(&near_top),
            "top active boundary must ramp smoothly instead of jumping 1->0, got {near_top}"
        );
        let above_top = preview_row_edge(true, -5.0, 19.0, 104.0, false);
        assert_eq!(above_top, 0.0);

        let near_bot = preview_row_edge(true, 80.0, 104.0, 104.0, false);
        assert!(
            (0.20..0.95).contains(&near_bot),
            "bottom active boundary must ramp smoothly, got {near_bot}"
        );
        let below_bot = preview_row_edge(true, 87.0, 111.0, 104.0, false);
        assert_eq!(below_bot, 0.0);
    }

    #[test]
    fn glyph_glow_sprites_are_luminous_with_transparent_edges() {
        let sprites = build_glyph_glow_sprites('A').expect("glow sprites for A");
        let w = sprites.glow.width as usize;
        let h = sprites.glow.height as usize;
        let ImageHandle::Rgba { pixels, .. } = sprites.glow.image else {
            panic!("expected RGBA glow sprite");
        };
        let mut max_a = 0u8;
        for y in 0..h {
            for x in 0..w {
                let a = pixels[(y * w + x) * 4 + 3];
                max_a = max_a.max(a);
                if x == 0 || y == 0 || x + 1 == w || y + 1 == h {
                    assert!(
                        a <= 2,
                        "glow sprite edge ({x},{y}) must stay transparent, got alpha={a}"
                    );
                }
            }
        }
        assert!(
            (40..=210).contains(&max_a),
            "glow sprite peak alpha should match subtle Windows halo, got {max_a}"
        );
    }

    #[test]
    fn word_glow_fades_completely_after_pass() {
        let slowness = 0.5_f32;
        let active_decay = word_glow_decay(40.0, slowness);
        let active_strength = compute_word_glow_strength(1.0, 1.0, active_decay, 0.4);
        assert!(
            active_strength > 0.35,
            "active word should have visible glow, got {active_strength}"
        );

        let mid_decay = word_glow_decay(220.0, slowness);
        assert!(
            mid_decay > 0.0 && mid_decay < active_decay,
            "glow decay should decrease smoothly after pass, got {mid_decay}"
        );

        let full_window = 260.0 + 360.0 * slowness;
        let expired_decay = word_glow_decay(full_window, slowness);
        let expired_strength = compute_word_glow_strength(1.0, 1.0, expired_decay, 0.0);
        assert_eq!(
            expired_strength, 0.0,
            "already-sung word glow must vanish completely once highlight advances"
        );
    }

    #[test]
    fn active_unlit_dim_mult_remains_legible_and_harmonious() {
        let d = active_word_dim_mult(1.0, 1.0, false);
        assert!(
            (0.30..=0.40).contains(&d),
            "active unlit dim_mult should stay harmonious with inactive lines, got {d}"
        );
    }

    #[test]
    fn sharp_glyph_sprite_rasterizes_and_clears() {
        clear_glyph_effect_caches();
        let sprite = inter_glyph_sharp_sprite('A').expect("sharp glyph sprite for A");
        assert!(sprite.width >= 16 && sprite.height >= 48);
        let ImageHandle::Rgba { pixels, .. } = sprite.image else {
            panic!("expected RGBA sharp sprite");
        };
        let max_a = pixels.iter().skip(3).step_by(4).copied().max().unwrap_or(0);
        assert!(max_a >= 220, "sharp sprite ink must be opaque, got {max_a}");
        clear_glyph_effect_caches();
    }

    #[test]
    fn plain_lyrics_motion_animates_on_line_change_then_settles() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 0,
                end_ms: 2_000,
                text: "First plain line".into(),
                words: vec![],
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 2_000,
                end_ms: 5_000,
                text: "Second plain line".into(),
                words: vec![],
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];
        let mut motion = LyricsMotionState::default();
        step_lyrics_motion(
            &mut motion,
            "plain-track",
            &rows,
            500.0,
            0.0,
            520.0,
            34.0,
            None,
            true,
            1.0 / 60.0,
        );
        assert!(motion.settled);
        assert!(!motion.is_animating);

        // Advance onto line 2 -> spring/emphasis must report `is_animating == true` for smooth 60 FPS scroll.
        step_lyrics_motion(
            &mut motion,
            "plain-track",
            &rows,
            2_150.0,
            0.0,
            520.0,
            34.0,
            None,
            true,
            1.0 / 60.0,
        );
        assert!(motion.is_animating);

        for _ in 0..120 {
            step_lyrics_motion(
                &mut motion,
                "plain-track",
                &rows,
                2_300.0,
                0.0,
                520.0,
                34.0,
                None,
                true,
                1.0 / 60.0,
            );
        }
        assert!(
            !motion.is_animating,
            "plain lyrics motion must settle back below 60 FPS once transitions finish"
        );
    }

    #[test]
    fn tight_crop_alpha_sprite_shrinks_padding_preserving_anchor() {
        let mut alpha = vec![0.0_f32; 40 * 40];
        for y in 15..25 {
            for x in 18..24 {
                alpha[y * 40 + x] = 0.8;
            }
        }
        let cropped = tight_crop_alpha_sprite(&alpha, 40, 40, 14.0, 26.0, 28.0);
        assert!(cropped.width < 40 && cropped.height < 40);
        // x0 = 18 - 1 = 17 -> origin_x_em = (14 - 17) / 28
        assert!((cropped.origin_x_em - ((14.0 - 17.0) / 28.0)).abs() < 1e-4);
        // y0 = 15 - 1 = 14 -> baseline_offset_em = (26 - 14) / 28
        assert!((cropped.baseline_offset_em - ((26.0 - 14.0) / 28.0)).abs() < 1e-4);
    }

    #[test]
    fn bounded_glyph_cache_lru_retains_hot_entries_past_cap() {
        let mut cache: BoundedGlyphSpriteCache<u32> = BoundedGlyphSpriteCache::new();
        for ch in 'A'..='Z' {
            let _ = cache.get_or_insert_with_cap(ch, 26, |c| Some(c as u32));
        }
        // Promote 'A' on cache hit before inserting '[' so 'B' (LRU) is evicted, not 'A'.
        assert_eq!(
            cache.get_or_insert_with_cap('A', 26, |_| None),
            Some('A' as u32)
        );
        let _ = cache.get_or_insert_with_cap('[', 26, |c| Some(c as u32));
        assert!(cache.map.contains_key(&'A'));
        assert!(!cache.map.contains_key(&'B'));
    }

    #[test]
    fn inactive_blurred_layer_composites_settled_lines_and_clears() {
        let rows: Vec<DisplayLyricRow> = (0..8)
            .map(|i| DisplayLyricRow {
                start_ms: i * 4_000,
                end_ms: (i + 1) * 4_000,
                text: format!("Line {i} words"),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            })
            .collect();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(640.0, 800.0));
        let layout = build_layout_with_opts(&rows, 1_000.0, bounds.width, 36.0, None, 0.0, false);
        let mut motion = LyricsMotionState::default();
        step_lyrics_motion_with_trans(
            &mut motion,
            "tr-cache",
            &rows,
            1_000.0,
            0.0,
            bounds.width,
            36.0,
            None,
            false,
            0.0,
            1.0 / 60.0,
        );
        let center_y = bounds.height * 0.39;
        let live_center_y = layout_anchor_y(&layout, false);
        let edge_fade = |y: f32| {
            let f = (y / bounds.height).clamp(0.0, 1.0);
            if f > 0.01 && f < 0.99 { 1.0 } else { 0.0 }
        };
        let key = build_inactive_layer_key(
            "tr-cache",
            bounds,
            36.0,
            &layout,
            &rows,
            &motion,
            false,
            1.0,
            false,
            0.0,
            0.0,
            center_y,
            live_center_y,
        );
        let (img, baked) = get_or_compose_inactive_blurred_layer(
            key,
            bounds,
            &layout,
            &rows,
            &motion,
            LYRICS_DISPLAY_BOLD,
            1.0,
            0.0,
            18.0,
            22.0,
            HORIZ_PAD,
            center_y,
            live_center_y,
            0.0,
            0.0,
            false,
            &edge_fade,
        );
        assert!(img.is_some());
        assert!(!baked.is_empty());

        clear_glyph_effect_caches();
        let cleared = INACTIVE_LYRICS_LAYER_CACHE
            .get()
            .and_then(|c| c.lock().ok())
            .is_some_and(|g| g.is_none());
        assert!(cleared);
    }

    #[test]
    fn inactive_line_sprite_cache_hits_bounds_at_28_and_clears() {
        clear_glyph_effect_caches();
        let rows: Vec<DisplayLyricRow> = (0..32)
            .map(|i| DisplayLyricRow {
                start_ms: (i as i64) * 3_000,
                end_ms: ((i as i64) + 1) * 3_000,
                text: format!("Inactive line number {i} for scroll cache"),
                words: Vec::new(),
                is_background: false,
                agent: None,
                romanized: None,
                translated: None,
                roman_words: None,
            })
            .collect();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(1120.0, 1180.0));
        let layout = build_layout(&rows, 500.0, bounds.width, 36.0, None);
        let (sub_size, sub_h) = lyrics_sub_metrics_with_opts(36.0, false);

        for idx in 0..32_usize {
            let line = &layout.lines[idx];
            let key = InactiveLineSpriteKey {
                track_id: "track-line-cache".to_string(),
                row_index: line.row_index,
                is_portrait: false,
                pane_w_q: (line.pane_width * 2.0).round() as i32,
                horiz_pad_q: (HORIZ_PAD * 2.0).round() as i32,
                font_size_q: (line.font_size * 10.0).round() as i32,
                blur_step_q: 2,
                has_trans: false,
                dist_alpha_q: 20,
                trans_alpha_q: 0,
                row_fingerprint: single_row_geometry_fingerprint(line, rows.get(line.row_index)),
            };
            let first = get_or_compose_inactive_line_sprite(
                key.clone(),
                line,
                bounds.width,
                HORIZ_PAD,
                sub_size,
                sub_h,
                3.0,
                false,
                0.0,
                1.0,
            );
            assert!(first.image.is_some());
            let hit = get_or_compose_inactive_line_sprite(
                key,
                line,
                bounds.width,
                HORIZ_PAD,
                sub_size,
                sub_h,
                3.0,
                false,
                0.0,
                1.0,
            );
            assert!(hit.image.is_some());
        }

        let len = INACTIVE_LINE_SPRITE_CACHE
            .get()
            .and_then(|c| c.lock().ok())
            .map_or(0, |g| g.len());
        assert_eq!(len, MAX_INACTIVE_LINE_SPRITE_CACHE);

        clear_glyph_effect_caches();
        let len_after = INACTIVE_LINE_SPRITE_CACHE
            .get()
            .and_then(|c| c.lock().ok())
            .map_or(99, |g| g.len());
        assert_eq!(len_after, 0);
    }

    #[test]
    fn edge_fade_dissolves_to_zero_before_top_and_bottom_clip() {
        let h = 900.0;
        for y in [0.0_f32, 6.0, 14.0, 886.0, 895.0, 900.0] {
            assert_eq!(
                lyrics_canvas_edge_fade(y, h, false, 1.0),
                0.0,
                "expected landscape margin y={y} to fade completely to zero"
            );
        }
        assert!(lyrics_canvas_edge_fade(80.0, h, false, 1.0) > 0.15);
        assert!((lyrics_canvas_edge_fade(450.0, h, false, 1.0) - 1.0).abs() < 1e-4);
        assert_eq!(lyrics_canvas_edge_fade(892.0, h, true, 1.0), 0.0);
    }

    #[test]
    fn overlapping_active_upper_line_stays_full_brightness_in_landscape_top_zone() {
        let h = 900.0;
        let inactive = lyrics_canvas_active_edge_fade(90.0, h, false, 1.0, 0.0);
        let normal = lyrics_canvas_edge_fade(90.0, h, false, 1.0);
        assert!((inactive - normal).abs() < 1e-6);
        assert!(
            inactive < 0.55,
            "inactive line at y=90 should still fade in landscape top zone, got {inactive}"
        );
        let active = lyrics_canvas_active_edge_fade(90.0, h, false, 1.0, 1.0);
        assert!(
            active >= 0.99,
            "active overlapping upper line at y=90 must remain full brightness, got {active}"
        );
        assert_eq!(lyrics_canvas_active_edge_fade(4.0, h, false, 1.0, 1.0), 0.0);
    }

    #[test]
    fn edge_faded_line_sprite_matches_inactive_layer_cache_without_flicker() {
        clear_glyph_effect_caches();
        let rows = vec![DisplayLyricRow {
            start_ms: 0,
            end_ms: 4_000,
            text: "Oh ya top edge line".into(),
            words: Vec::new(),
            is_background: false,
            agent: None,
            romanized: None,
            translated: None,
            roman_words: None,
        }];
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(900.0, 900.0));
        let layout = build_layout(&rows, 500.0, bounds.width, 36.0, None);
        let (sub_size, sub_h) = lyrics_sub_metrics_with_opts(36.0, false);
        let line = &layout.lines[0];
        let key = InactiveLineSpriteKey {
            track_id: "track-edge-flicker".to_string(),
            row_index: line.row_index,
            is_portrait: false,
            pane_w_q: (line.pane_width * 2.0).round() as i32,
            horiz_pad_q: (HORIZ_PAD * 2.0).round() as i32,
            font_size_q: (line.font_size * 10.0).round() as i32,
            blur_step_q: 4,
            has_trans: false,
            dist_alpha_q: 100,
            trans_alpha_q: 0,
            row_fingerprint: single_row_geometry_fingerprint(line, rows.get(line.row_index)),
        };
        let sprite = get_or_compose_inactive_line_sprite(
            key.clone(),
            line,
            bounds.width,
            HORIZ_PAD,
            sub_size,
            sub_h,
            2.0,
            false,
            0.0,
            1.0,
        );
        assert!(sprite.alpha_u8.is_some());
        assert!(sprite.buf_w >= (sprite.logical_w * 0.80) as usize);

        // Positioned partly into top fade zone (y=28px) -> produces a non-empty per-pixel faded handle.
        let faded = get_or_compose_edge_faded_line_sprite(
            key.clone(),
            &sprite,
            28.0,
            bounds.height,
            false,
            1.0,
        );
        assert!(faded.is_some());

        // Positioned above top margin -> fades completely to 0 across all rows.
        let off_top =
            get_or_compose_edge_faded_line_sprite(key, &sprite, -90.0, bounds.height, false, 1.0);
        assert!(off_top.is_none());

        let len = INACTIVE_EDGE_SPRITE_CACHE
            .get()
            .and_then(|c| c.lock().ok())
            .map_or(0, |g| g.len());
        assert_eq!(len, 2);

        clear_glyph_effect_caches();
        let len_after = INACTIVE_EDGE_SPRITE_CACHE
            .get()
            .and_then(|c| c.lock().ok())
            .map_or(99, |g| g.len());
        assert_eq!(len_after, 0);
    }

    #[test]
    fn solo_alpha_settles_at_one_without_oscillating() {
        let rows = vec![
            DisplayLyricRow {
                text: "First line".into(),
                start_ms: 0,
                end_ms: 4_000,
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                text: "Second line".into(),
                start_ms: 4_000,
                end_ms: 8_000,
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];
        let mut motion = LyricsMotionState::default();
        for _ in 0..80 {
            step_lyrics_motion_with_opts(
                &mut motion,
                "trk_solo",
                &rows,
                500.0,
                0.0,
                340.0,
                22.0,
                None,
                true,
                0.0,
                true,
                1.0 / 60.0,
            );
        }
        assert_eq!(motion.lines[0].solo_alpha, 1.0);
        assert_eq!(motion.lines[1].solo_alpha, 0.0);
        // Stepping 20 more frames must stay rock-solid at 1.0 (no 1.0 <-> 0.95 flicker).
        for _ in 0..20 {
            step_lyrics_motion_with_opts(
                &mut motion,
                "trk_solo",
                &rows,
                500.0,
                0.0,
                340.0,
                22.0,
                None,
                true,
                0.0,
                true,
                1.0 / 60.0,
            );
            assert_eq!(motion.lines[0].solo_alpha, 1.0);
            assert_eq!(motion.lines[1].solo_alpha, 0.0);
        }
        assert!(!motion.is_animating);
    }

    #[test]
    fn line_synced_scroll_and_active_scale_trigger_together() {
        let rows = vec![
            DisplayLyricRow {
                start_ms: 1_000,
                end_ms: 4_000,
                text: "First synced line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
            DisplayLyricRow {
                start_ms: 5_000,
                end_ms: 8_000,
                text: "Second synced line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
                romanized: None,
                roman_words: None,
                translated: None,
            },
        ];

        // 150 ms before line 2: neither scroll active_idx nor line active state should jump early.
        let (idx_before, wait_before) = compute_active_and_wait_with_opts(&rows, 4_850.0, false);
        assert_eq!(idx_before, 0);
        assert!(!is_line_active_in_layout(
            &rows,
            1,
            4_850.0,
            idx_before,
            wait_before.is_some()
        ));

        // Exactly at line 2 start_ms: both scroll focus and active scale/emphasis engage together.
        let (idx_at, wait_at) = compute_active_and_wait_with_opts(&rows, 5_000.0, false);
        assert_eq!(idx_at, 1);
        assert!(is_line_active_in_layout(
            &rows,
            1,
            5_000.0,
            idx_at,
            wait_at.is_some()
        ));
    }
}
