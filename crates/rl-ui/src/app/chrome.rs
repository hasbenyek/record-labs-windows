//! KMP Shell Chrome: `WideNavigation` 76px rail, floating `LandscapeHeader`,
//! 5-button `MiniPlayer`, Queue drawer, and shared `artwork_box` helper.
//!
//! Ported verbatim from `Main.kt` lines 4682-5002 & 9765-9875.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer as adv_renderer;
use iced::advanced::text::{self as adv_text, Paragraph as _};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::border::Radius;
use iced::mouse;
use iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{
    Column, Row, Space, button, column, container, image, mouse_area, progress_bar, row,
    scrollable, stack, text, text_input,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Event, Length, Point, Rectangle,
    Shadow, Size, Transformation, Vector,
};
use rl_core::models::Track;
use rl_media::player::PlaybackStatus;

use super::state::{
    ActiveModal, LibraryFilter, LibraryTab, Message, Overlay, RecordLabsApp, Route,
    queue_row_key_at,
};
use crate::icons::{FONT_BOLD, FONT_MEDIUM, FONT_REGULAR, FONT_SEMIBOLD, Icon, icon_svg};
use crate::shaders::{LiquidGlassMode, liquid_glass};
use crate::swipe_row::swipe_play_next;
use crate::theme::{
    self, BLUE_ACCENT, LIKE_RED, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_TERTIARY, UPDATE_RED,
};

pub fn loading_spinner<'a>(
    size: f32,
    stroke_width: f32,
    time_secs: f32,
    color: Color,
) -> Element<'a, Message> {
    struct SpinnerProgram {
        stroke_width: f32,
        time_secs: f32,
        color: Color,
    }

    impl canvas::Program<Message> for SpinnerProgram {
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
            let radius = (bounds.width.min(bounds.height) * 0.5 - self.stroke_width).max(2.0);
            let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
            let start = self.time_secs * 5.2;
            let sweep = std::f32::consts::TAU * 0.72;
            let segments = 24usize;
            let arc = Path::new(|b| {
                for i in 0..=segments {
                    let t = (i as f32) / (segments as f32);
                    let ang = start + t * sweep;
                    let pt =
                        Point::new(center.x + radius * ang.cos(), center.y + radius * ang.sin());
                    if i == 0 {
                        b.move_to(pt);
                    } else {
                        b.line_to(pt);
                    }
                }
            });
            frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(self.color)
                    .with_width(self.stroke_width)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
            vec![frame.into_geometry()]
        }
    }

    Canvas::new(SpinnerProgram {
        stroke_width,
        time_secs,
        color,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

pub fn search_input_id() -> iced::widget::Id {
    iced::widget::Id::new("rl-global-search-input")
}

fn pending_visible_artworks_store() -> &'static std::sync::Mutex<Vec<String>> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(Vec::with_capacity(64)))
}

pub(crate) fn queue_visible_artwork(url: &str) {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(mut guard) = pending_visible_artworks_store().lock()
        && guard.len() < 96
        && !guard.iter().any(|u| u == trimmed)
    {
        guard.push(trimmed.to_string());
    }
}

pub(crate) fn drain_visible_artworks(max: usize) -> Vec<String> {
    if let Ok(mut guard) = pending_visible_artworks_store().lock() {
        let take = max.min(guard.len());
        return guard.drain(..take).collect();
    }
    Vec::new()
}

pub fn artwork_box<'a>(
    app: &RecordLabsApp,
    url: Option<&str>,
    size: f32,
    radius: f32,
    fallback: Icon,
) -> Element<'a, Message> {
    artwork_box_inner(app, url, size, radius, fallback, 1.0, true)
}

pub fn artwork_box_alpha<'a>(
    app: &RecordLabsApp,
    url: Option<&str>,
    size: f32,
    radius: f32,
    fallback: Icon,
    alpha: f32,
) -> Element<'a, Message> {
    artwork_box_inner(app, url, size, radius, fallback, alpha, true)
}

pub fn artwork_box_alpha_deferred<'a>(
    app: &RecordLabsApp,
    url: Option<&str>,
    size: f32,
    radius: f32,
    fallback: Icon,
    alpha: f32,
    enqueue_if_missing: bool,
) -> Element<'a, Message> {
    artwork_box_inner(app, url, size, radius, fallback, alpha, enqueue_if_missing)
}

pub fn artwork_box_deferred<'a>(
    app: &RecordLabsApp,
    url: Option<&str>,
    size: f32,
    radius: f32,
    fallback: Icon,
    enqueue_if_missing: bool,
) -> Element<'a, Message> {
    artwork_box_inner(app, url, size, radius, fallback, 1.0, enqueue_if_missing)
}

fn artwork_box_inner<'a>(
    app: &RecordLabsApp,
    url: Option<&str>,
    size: f32,
    radius: f32,
    fallback: Icon,
    alpha: f32,
    enqueue_if_missing: bool,
) -> Element<'a, Message> {
    let a = alpha.clamp(0.0, 1.0);
    if let Some(handle) = app.artwork_handle(url) {
        let mut img = image(handle)
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .content_fit(ContentFit::Cover)
            .border_radius(radius);
        if a < 0.999 {
            img = img.opacity(a);
        }
        container(img)
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .style(move |_| {
                let mut st = theme::artwork_box_style(radius);
                if let Some(Background::Color(ref mut c)) = st.background {
                    c.a *= a;
                }
                st.border.color.a *= a;
                st
            })
            .into()
    } else {
        if enqueue_if_missing && let Some(u) = url.map(str::trim).filter(|u| !u.is_empty()) {
            let sanitized = rl_store::prefs::sanitize_migrated_url(u);
            if !sanitized.is_empty()
                && sanitized != rl_ytm::parse::DEFAULT_ARTWORK_URL
                && !sanitized.contains("avatar_single_500.png")
                && !app.artwork_inflight.contains(&sanitized)
                && !app.artwork_retries.contains_key(&sanitized)
            {
                queue_visible_artwork(&sanitized);
            }
        }
        let icon_col = Color::from_rgba(
            TEXT_TERTIARY.r,
            TEXT_TERTIARY.g,
            TEXT_TERTIARY.b,
            TEXT_TERTIARY.a * a,
        );
        container(icon_svg(
            fallback,
            (size * 0.44).clamp(14.0, 40.0),
            icon_col,
        ))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| {
            let mut st = theme::artwork_box_style(radius);
            if let Some(Background::Color(ref mut c)) = st.background {
                c.a *= a;
            }
            st.border.color.a *= a;
            st
        })
        .into()
    }
}

pub fn explicit_badge<'a>(color: Color) -> Element<'a, Message> {
    let border_col = Color::from_rgba(color.r, color.g, color.b, (color.a * 0.60).clamp(0.0, 1.0));
    let text_col = Color::from_rgba(color.r, color.g, color.b, (color.a * 0.85).clamp(0.0, 1.0));
    container(text("E").font(FONT_BOLD).size(8.5).color(text_col))
        .width(Length::Fixed(15.0))
        .height(Length::Fixed(15.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: None,
            border: Border {
                color: border_col,
                width: 1.6,
                radius: Radius::from(2.5),
            },
            ..Default::default()
        })
        .into()
}

#[inline]
fn char_display_cols(ch: char) -> usize {
    if matches!(
        ch,
        '\u{1100}'..='\u{115F}'
            | '\u{2E80}'..='\u{A4CF}'
            | '\u{AC00}'..='\u{D7A3}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FE10}'..='\u{FE6F}'
            | '\u{FF00}'..='\u{FF60}'
            | '\u{FFE0}'..='\u{FFE6}'
    ) {
        2
    } else {
        1
    }
}

pub fn display_cols(s: &str) -> usize {
    s.chars().map(char_display_cols).sum()
}

pub fn clip_display_cols(raw: &str, max_cols: usize) -> String {
    let mut clean = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() || ch == '\n' || ch == '\r' || ch == '\t' {
            if !clean.is_empty() && !prev_ws {
                clean.push(' ');
                prev_ws = true;
            }
        } else {
            clean.push(ch);
            prev_ws = false;
        }
    }
    let clean = clean.trim_end();
    if max_cols == 0 || clean.is_empty() {
        return String::new();
    }
    if display_cols(clean) <= max_cols {
        return clean.to_string();
    }
    let budget = max_cols.saturating_sub(1);
    let mut out = String::new();
    let mut cols = 0usize;
    for ch in clean.chars() {
        let w = char_display_cols(ch);
        if cols + w > budget {
            break;
        }
        out.push(ch);
        cols += w;
    }
    while out
        .chars()
        .last()
        .is_some_and(|c| c.is_whitespace() || matches!(c, '•' | '·' | ',' | '-' | '/'))
    {
        out.pop();
    }
    out.push('…');
    out
}

pub fn title_with_explicit<'a>(
    track: &Track,
    font_size: f32,
    max_chars: Option<usize>,
) -> Element<'a, Message> {
    let title_str = match max_chars {
        Some(n) => clip_display_cols(&track.title, n),
        None => track.title.clone(),
    };
    let mut title_txt = text(title_str)
        .font(FONT_SEMIBOLD)
        .size(font_size)
        .color(TEXT_PRIMARY);
    if max_chars.is_some() {
        title_txt = title_txt.wrapping(text::Wrapping::None);
    }
    let mut r = row![title_txt].spacing(6).align_y(Alignment::Center);
    if track.explicit {
        r = r.push(explicit_badge(TEXT_SECONDARY));
    }
    r.into()
}

pub(crate) fn marquee_text<'a>(
    content: String,
    font: iced::Font,
    size: f32,
    color: Color,
    height: f32,
) -> Element<'a, Message> {
    struct MarqueeTextState {
        content: String,
        font: iced::Font,
        size_bits: u32,
        started_at: std::time::Instant,
        text_width: f32,
        paragraph: <iced::Renderer as adv_text::Renderer>::Paragraph,
    }

    struct MarqueeTextWidget {
        content: String,
        font: iced::Font,
        size: f32,
        color: Color,
        height: f32,
    }

    impl Widget<Message, iced::Theme, iced::Renderer> for MarqueeTextWidget {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<MarqueeTextState>()
        }

        fn state(&self) -> tree::State {
            tree::State::new(MarqueeTextState {
                content: String::new(),
                font: self.font,
                size_bits: 0,
                started_at: std::time::Instant::now(),
                text_width: 0.0,
                paragraph: <iced::Renderer as adv_text::Renderer>::Paragraph::default(),
            })
        }

        fn size(&self) -> Size<Length> {
            Size {
                width: Length::Shrink,
                height: Length::Fixed(self.height),
            }
        }

        fn layout(
            &mut self,
            tree: &mut Tree,
            _renderer: &iced::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            let st = tree.state.downcast_mut::<MarqueeTextState>();
            let s_bits = self.size.to_bits();
            if st.content != self.content || st.font != self.font || st.size_bits != s_bits {
                if st.content != self.content {
                    st.started_at = std::time::Instant::now();
                }
                st.content = self.content.clone();
                st.font = self.font;
                st.size_bits = s_bits;
                st.paragraph =
                    <iced::Renderer as adv_text::Renderer>::Paragraph::with_text(adv_text::Text {
                        content: &self.content,
                        bounds: Size::new(f32::INFINITY, f32::INFINITY),
                        size: iced::Pixels(self.size),
                        line_height: adv_text::LineHeight::default(),
                        font: self.font,
                        align_x: adv_text::Alignment::Left,
                        align_y: iced::alignment::Vertical::Top,
                        shaping: adv_text::Shaping::Advanced,
                        wrapping: adv_text::Wrapping::None,
                    });
                st.text_width = st.paragraph.min_width();
            }
            let max_w = limits.max().width;
            let resolved_w = if max_w.is_finite() {
                st.text_width.min(max_w).max(1.0)
            } else {
                st.text_width.max(1.0)
            };
            layout::Node::new(Size::new(resolved_w, self.height))
        }

        fn update(
            &mut self,
            tree: &mut Tree,
            event: &Event,
            layout: Layout<'_>,
            _cursor: mouse::Cursor,
            _renderer: &iced::Renderer,
            _clipboard: &mut dyn Clipboard,
            shell: &mut Shell<'_, Message>,
            _viewport: &Rectangle,
        ) {
            let pause_secs: f32 = 1.4;
            let speed_px: f32 = 36.0;
            let gap_px: f32 = 48.0;
            if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
                let st = tree.state.downcast_ref::<MarqueeTextState>();
                if st.text_width > layout.bounds().width + 1.0 {
                    let cycle = st.text_width + gap_px;
                    let period = pause_secs + cycle / speed_px;
                    let t = st.started_at.elapsed().as_secs_f32() % period;
                    if t < pause_secs {
                        let wait = ((pause_secs - t) * 1000.0).ceil().max(32.0) as u64;
                        shell.request_redraw_at(*now + std::time::Duration::from_millis(wait));
                    } else {
                        let step_ms = if cfg!(any(
                            target_os = "linux",
                            target_os = "android",
                            target_os = "ios"
                        )) {
                            33
                        } else {
                            16
                        };
                        shell.request_redraw_at(*now + std::time::Duration::from_millis(step_ms));
                    }
                }
            }
        }

        fn draw(
            &self,
            tree: &Tree,
            renderer: &mut iced::Renderer,
            _theme: &iced::Theme,
            _style: &adv_renderer::Style,
            layout: Layout<'_>,
            _cursor: mouse::Cursor,
            viewport: &Rectangle,
        ) {
            let st = tree.state.downcast_ref::<MarqueeTextState>();
            let bounds = layout.bounds();
            let Some(clip) = bounds.intersection(viewport) else {
                return;
            };
            let y = bounds.y + ((bounds.height - st.paragraph.min_height()) * 0.5).max(0.0);
            let overflow = st.text_width - bounds.width;
            if overflow <= 1.0 {
                let pos = Point::new(bounds.x, y);
                <iced::Renderer as adv_text::Renderer>::fill_paragraph(
                    renderer,
                    &st.paragraph,
                    pos,
                    self.color,
                    clip,
                );
                return;
            }
            const PAUSE_SECS: f32 = 1.4;
            const SPEED_PX: f32 = 36.0;
            const GAP_PX: f32 = 48.0;
            let cycle = st.text_width + GAP_PX;
            let period = PAUSE_SECS + cycle / SPEED_PX;
            let t = st.started_at.elapsed().as_secs_f32() % period;
            let offset_x = if t < PAUSE_SECS {
                0.0
            } else {
                (t - PAUSE_SECS) * SPEED_PX
            };
            <iced::Renderer as adv_text::Renderer>::fill_paragraph(
                renderer,
                &st.paragraph,
                Point::new(bounds.x - offset_x, y),
                self.color,
                clip,
            );
            if offset_x > 0.0 {
                <iced::Renderer as adv_text::Renderer>::fill_paragraph(
                    renderer,
                    &st.paragraph,
                    Point::new(bounds.x - offset_x + cycle, y),
                    self.color,
                    clip,
                );
            }
        }
    }

    Element::new(MarqueeTextWidget {
        content,
        font,
        size,
        color,
        height,
    })
}

// ---------------------------------------------------------------------------
// 1. WideNavigation (`Main.kt:4682-4748`): 76px pure black left rail
// ---------------------------------------------------------------------------

pub fn view_left_rail(app: &RecordLabsApp) -> Element<'_, Message> {
    let in_library_root = matches!(app.route, Route::LibraryRoot) && !app.library_playlists_only;
    let in_liked = matches!(app.route, Route::Library(LibraryTab::Liked));
    let in_downloaded = matches!(app.route, Route::Library(LibraryTab::Downloaded));
    let in_playlists = matches!(app.route, Route::LibraryCategory(LibraryFilter::Playlists))
        && app.library_playlists_only;

    let lib_btn = rail_icon_button(
        Icon::LibraryMusic,
        24.0,
        if in_library_root {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        },
        in_library_root,
        Message::SwitchRootTab(Route::LibraryRoot),
    );

    let liked_btn = rail_icon_button(
        if in_liked {
            Icon::FavoriteFilled
        } else {
            Icon::Favorite
        },
        22.0,
        if in_liked { LIKE_RED } else { TEXT_SECONDARY },
        in_liked,
        Message::Navigate(Route::Library(LibraryTab::Liked)),
    );

    let downloaded_btn = rail_icon_button(
        Icon::Download,
        22.0,
        if in_downloaded {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        },
        in_downloaded,
        Message::Navigate(Route::Library(LibraryTab::Downloaded)),
    );

    let playlists_btn = rail_icon_button(
        Icon::QueueMusic,
        22.0,
        if in_playlists {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        },
        in_playlists,
        Message::OpenLibraryPlaylists,
    );

    let mut shortcut_col = Column::new()
        .spacing(8)
        .align_x(Alignment::Center)
        .push(liked_btn)
        .push(downloaded_btn)
        .push(playlists_btn)
        .push(
            container(Space::new().width(28).height(1))
                .style(theme::divider_style)
                .padding([4, 0]),
        );

    for pl in app
        .sorted_playlists()
        .into_iter()
        .filter(|p| !p.is_liked_music())
    {
        let is_active = matches!(&app.route, Route::PlaylistDetail(n) if n == &pl.name)
            || matches!(&app.route, Route::Catalog { browse_id, .. } if pl.browse_id.as_deref() == Some(browse_id.as_str()));
        let art_url = pl.sidebar_artwork().map(ToString::to_string);
        let tile = artwork_box(app, art_url.as_deref(), 44.0, 10.0, Icon::Album);
        let pl_for_open = pl.clone();
        shortcut_col = shortcut_col.push(
            button(tile)
                .padding(3)
                .style(move |_, s| theme::rail_btn_style(is_active, s))
                .on_press(Message::OpenPlaylistItem(pl_for_open)),
        );
    }

    let (safe_top, _safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    shortcut_col = shortcut_col.push(Space::new().width(1).height(72.0 + safe_bar_bottom));

    container(
        Column::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .spacing(10)
            .padding(theme::pad4(
                14.0 + safe_top,
                0.0,
                14.0 + safe_bar_bottom,
                0.0,
            ))
            .push(lib_btn)
            .push(container(Space::new().width(28).height(1)).style(theme::divider_style))
            .push(super::views_browse::vertical_drag_scrollable_ex(
                scrollable(shortcut_col).height(Length::Fill).direction(
                    scrollable::Direction::Vertical(scrollable::Scrollbar::hidden()),
                ),
                None,
                0.0,
            )),
    )
    .padding(theme::pad4(0.0, 0.0, 0.0, safe_left))
    .width(Length::Fixed(76.0 + safe_left))
    .height(Length::Fill)
    .style(theme::rail_style)
    .into()
}

fn rail_icon_button<'a>(
    icon: Icon,
    icon_size: f32,
    tint: Color,
    active: bool,
    msg: Message,
) -> Element<'a, Message> {
    button(
        container(icon_svg(icon, icon_size, tint))
            .width(Length::Fixed(48.0))
            .height(Length::Fixed(48.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(2)
    .style(move |_, status| theme::rail_btn_style(active, status))
    .on_press(msg)
    .into()
}

// ---------------------------------------------------------------------------
// 2. LandscapeHeader (`Main.kt:4751-5002`): Floating top gradient bar
// ---------------------------------------------------------------------------

pub fn search_pill_width(win_w: f32) -> f32 {
    (win_w.max(900.0) * (725.0 / 2560.0)).clamp(360.0, 900.0)
}

pub fn bouncy_play_pause_button<'a>(
    app: &'a RecordLabsApp,
    box_size: f32,
    icon_size: f32,
    color: Color,
) -> Element<'a, Message> {
    struct PlayPauseProgram {
        is_playing: bool,
        loading: bool,
        scale: f32,
        icon_size: f32,
        time_secs: f32,
        color: Color,
    }

    #[derive(Debug, Default)]
    struct PlayPauseState {
        pressing: bool,
    }

    impl canvas::Program<Message> for PlayPauseProgram {
        type State = PlayPauseState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                    if cursor.is_over(bounds) =>
                {
                    state.pressing = true;
                    rl_platform::haptics::trigger_haptic(
                        rl_platform::haptics::HapticEffect::MediumTap,
                    );
                    Some(Action::publish(Message::PlayButtonPressDown).and_capture())
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    if state.pressing =>
                {
                    state.pressing = false;
                    let msg = if cursor.is_over(bounds) {
                        Message::PlayButtonRelease
                    } else {
                        Message::PlayButtonCancel
                    };
                    Some(Action::publish(msg).and_capture())
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                    if bounds.contains(*position) =>
                {
                    state.pressing = true;
                    rl_platform::haptics::trigger_haptic(
                        rl_platform::haptics::HapticEffect::MediumTap,
                    );
                    Some(Action::publish(Message::PlayButtonPressDown).and_capture())
                }
                Event::Touch(iced::touch::Event::FingerLifted { position, .. })
                    if state.pressing =>
                {
                    state.pressing = false;
                    let msg = if bounds.contains(*position) {
                        Message::PlayButtonRelease
                    } else {
                        Message::PlayButtonCancel
                    };
                    Some(Action::publish(msg).and_capture())
                }
                Event::Touch(iced::touch::Event::FingerLost { .. }) if state.pressing => {
                    state.pressing = false;
                    Some(Action::publish(Message::PlayButtonCancel).and_capture())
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
            if state.pressing || cursor.is_over(bounds) {
                mouse::Interaction::Pointer
            } else {
                mouse::Interaction::default()
            }
        }

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let cx = bounds.width * 0.5;
            let cy = bounds.height * 0.5;

            if self.loading {
                let r = (self.icon_size * 0.38).max(8.0);
                let start_ang = self.time_secs * 5.2;
                let sweep = std::f32::consts::PI * 1.38;
                let arc = Path::new(|b| {
                    b.arc(canvas::path::Arc {
                        center: Point::new(cx, cy),
                        radius: r,
                        start_angle: iced::Radians(start_ang),
                        end_angle: iced::Radians(start_ang + sweep),
                    });
                });
                let stroke_w = if self.icon_size >= 34.0 { 3.0 } else { 2.2 };
                frame.stroke(
                    &arc,
                    Stroke::default()
                        .with_color(self.color)
                        .with_width(stroke_w)
                        .with_line_cap(canvas::LineCap::Round),
                );
                return vec![frame.into_geometry()];
            }

            let hovered = cursor.is_over(bounds);
            let draw_color = if hovered {
                Color::from_rgba(
                    (self.color.r * 1.05).min(1.0),
                    (self.color.g * 1.05).min(1.0),
                    (self.color.b * 1.05).min(1.0),
                    self.color.a,
                )
            } else {
                self.color
            };

            let s = self.scale.clamp(0.70, 1.20);
            let unit = (self.icon_size * s) / 24.0;
            let map = |nx: f32, ny: f32| -> Point {
                Point::new(cx + (nx - 12.0) * unit, cy + (ny - 12.0) * unit)
            };

            if self.is_playing {
                // Heroicons PauseSolid bars inside 24x24 viewBox (full KMP visual weight)
                let bar_w = 4.2 * unit;
                let bar_h = 18.0 * unit;
                let rad = (1.1 * unit).max(1.0);
                let left_x = cx - 6.0 * unit;
                let right_x = cx + 1.8 * unit;
                let top_y = cy - 9.0 * unit;
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(left_x, top_y),
                        Size::new(bar_w, bar_h),
                        rad.into(),
                    ),
                    draw_color,
                );
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(right_x, top_y),
                        Size::new(bar_w, bar_h),
                        rad.into(),
                    ),
                    draw_color,
                );
            } else {
                // Heroicons PlaySolid rounded triangle inside 24x24 viewBox (full KMP visual weight)
                let p_top = map(5.8, 3.0);
                let p_tip = map(20.6, 12.0);
                let p_bot = map(5.8, 21.0);
                let mid_left = Point::new((p_top.x + p_bot.x) * 0.5, (p_top.y + p_bot.y) * 0.5);
                let corner_r = (1.85 * unit).max(1.6);
                let tri = Path::new(|b| {
                    b.move_to(mid_left);
                    b.arc_to(p_top, p_tip, corner_r);
                    b.arc_to(p_tip, p_bot, corner_r);
                    b.arc_to(p_bot, p_top, corner_r);
                    b.close();
                });
                frame.fill(&tri, draw_color);
            }

            vec![frame.into_geometry()]
        }
    }

    struct PlayPauseWidget {
        box_size: f32,
        is_playing: bool,
        scale: f32,
        icon_size: f32,
        color: Color,
    }

    impl PlayPauseWidget {
        fn play_solid_handle() -> &'static iced::widget::svg::Handle {
            static HANDLE: std::sync::OnceLock<iced::widget::svg::Handle> =
                std::sync::OnceLock::new();
            HANDLE.get_or_init(|| {
                iced::widget::svg::Handle::from_memory(
                    br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4.5 5.653c0-1.427 1.529-2.33 2.779-1.643l11.54 6.347c1.295.712 1.295 2.573 0 3.285L7.28 19.99c-1.25.687-2.78-.217-2.78-1.643V5.653Z" fill="#fff"/></svg>"##
                        as &[u8],
                )
            })
        }
    }

    impl Widget<Message, iced::Theme, iced::Renderer> for PlayPauseWidget {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<PlayPauseState>()
        }

        fn state(&self) -> tree::State {
            tree::State::new(PlayPauseState::default())
        }

        fn size(&self) -> Size<Length> {
            Size::new(Length::Fixed(self.box_size), Length::Fixed(self.box_size))
        }

        fn layout(
            &mut self,
            _tree: &mut Tree,
            _renderer: &iced::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            layout::Node::new(limits.resolve(
                Length::Fixed(self.box_size),
                Length::Fixed(self.box_size),
                Size::new(self.box_size, self.box_size),
            ))
        }

        fn update(
            &mut self,
            tree: &mut Tree,
            event: &Event,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            _renderer: &iced::Renderer,
            _clipboard: &mut dyn Clipboard,
            shell: &mut Shell<'_, Message>,
            _viewport: &Rectangle,
        ) {
            let state = tree.state.downcast_mut::<PlayPauseState>();
            let bounds = layout.bounds();
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                    if cursor.is_over(bounds) =>
                {
                    state.pressing = true;
                    rl_platform::haptics::trigger_haptic(
                        rl_platform::haptics::HapticEffect::MediumTap,
                    );
                    shell.publish(Message::PlayButtonPressDown);
                    shell.capture_event();
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    if state.pressing =>
                {
                    state.pressing = false;
                    let msg = if cursor.is_over(bounds) {
                        Message::PlayButtonRelease
                    } else {
                        Message::PlayButtonCancel
                    };
                    shell.publish(msg);
                    shell.capture_event();
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                    if bounds.contains(*position) =>
                {
                    state.pressing = true;
                    rl_platform::haptics::trigger_haptic(
                        rl_platform::haptics::HapticEffect::MediumTap,
                    );
                    shell.publish(Message::PlayButtonPressDown);
                    shell.capture_event();
                }
                Event::Touch(iced::touch::Event::FingerLifted { position, .. })
                    if state.pressing =>
                {
                    state.pressing = false;
                    let msg = if bounds.contains(*position) {
                        Message::PlayButtonRelease
                    } else {
                        Message::PlayButtonCancel
                    };
                    shell.publish(msg);
                    shell.capture_event();
                }
                Event::Touch(iced::touch::Event::FingerLost { .. }) if state.pressing => {
                    state.pressing = false;
                    shell.publish(Message::PlayButtonCancel);
                    shell.capture_event();
                }
                _ => {}
            }
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            _viewport: &Rectangle,
            _renderer: &iced::Renderer,
        ) -> mouse::Interaction {
            let state = tree.state.downcast_ref::<PlayPauseState>();
            if state.pressing || cursor.is_over(layout.bounds()) {
                mouse::Interaction::Pointer
            } else {
                mouse::Interaction::default()
            }
        }

        fn draw(
            &self,
            tree: &Tree,
            renderer: &mut iced::Renderer,
            _theme: &iced::Theme,
            _style: &adv_renderer::Style,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
        ) {
            use iced::advanced::Renderer as _;
            use iced::advanced::svg::Renderer as SvgRenderer;

            let _ = tree;
            let bounds = layout.bounds();
            let hovered = cursor.is_over(bounds);
            let draw_color = if hovered {
                Color::from_rgba(
                    (self.color.r * 1.05).min(1.0),
                    (self.color.g * 1.05).min(1.0),
                    (self.color.b * 1.05).min(1.0),
                    self.color.a,
                )
            } else {
                self.color
            };

            let cx = bounds.x + bounds.width * 0.5;
            let cy = bounds.y + bounds.height * 0.5;
            let s = self.scale.clamp(0.70, 1.20);
            let unit = (self.icon_size * s) / 24.0;

            if self.is_playing {
                let bar_w = 4.2 * unit;
                let bar_h = 18.0 * unit;
                let rad = (1.1 * unit).max(1.0);
                let top_y = cy - 9.0 * unit;
                for bar_x in [cx - 6.0 * unit, cx + 1.8 * unit] {
                    renderer.fill_quad(
                        adv_renderer::Quad {
                            bounds: Rectangle::new(
                                Point::new(bar_x, top_y),
                                Size::new(bar_w, bar_h),
                            ),
                            border: iced::Border {
                                radius: Radius::from(rad),
                                ..Default::default()
                            },
                            shadow: iced::Shadow::default(),
                            snap: true,
                        },
                        Background::Color(draw_color),
                    );
                }
            } else {
                let side = self.icon_size * s;
                let svg_bounds = Rectangle::new(
                    Point::new(cx - side * 0.5, cy - side * 0.5),
                    Size::new(side, side),
                );
                let clip = bounds.intersection(viewport).unwrap_or(bounds);
                SvgRenderer::draw_svg(
                    renderer,
                    iced::advanced::svg::Svg {
                        handle: Self::play_solid_handle().clone(),
                        color: Some(draw_color),
                        rotation: iced::Radians(0.0),
                        opacity: draw_color.a,
                    },
                    svg_bounds,
                    clip,
                );
            }
        }
    }

    let loading = app.playback_loading || app.playback.status == PlaybackStatus::Buffering;
    if loading {
        Canvas::new(PlayPauseProgram {
            is_playing: app.playback.is_playing,
            loading: true,
            scale: app.play_bounce.scale,
            icon_size,
            time_secs: app.ambient_time_secs,
            color,
        })
        .width(Length::Fixed(box_size))
        .height(Length::Fixed(box_size))
        .into()
    } else {
        Element::new(PlayPauseWidget {
            box_size,
            is_playing: app.playback.is_playing,
            scale: app.play_bounce.scale,
            icon_size,
            color,
        })
    }
}

#[derive(Debug, Clone)]
struct BouncyScaleState {
    scale: f32,
    velocity: f32,
    pressing: bool,
    tap_pulse_left: f32,
    last_tick: Option<std::time::Instant>,
}

impl Default for BouncyScaleState {
    fn default() -> Self {
        Self {
            scale: 1.0,
            velocity: 0.0,
            pressing: false,
            tap_pulse_left: 0.0,
            last_tick: None,
        }
    }
}

impl BouncyScaleState {
    fn press(&mut self) {
        self.pressing = true;
        self.tap_pulse_left = 0.0;
        self.last_tick = Some(std::time::Instant::now());
    }

    fn release(&mut self, pressed_scale: f32) {
        self.pressing = false;
        // Match KMP `BouncyIconButton` (`Main.kt:13964`): a quick tap on an icon
        // button still sinks slightly (`70ms` toward `pressed_scale + 0.03`) before
        // springing back with overshoot.
        if pressed_scale <= 0.85 && self.scale > pressed_scale + 0.06 {
            self.tap_pulse_left = 0.070;
        }
        self.last_tick = Some(std::time::Instant::now());
    }

    fn is_animating(&self) -> bool {
        self.pressing
            || self.tap_pulse_left > 0.0
            || (self.scale - 1.0).abs() > 0.001
            || self.velocity.abs() > 0.004
    }

    fn step(&mut self, pressed_scale: f32, dt: f32) {
        let dt = dt.clamp(1.0 / 240.0, 0.05);
        if self.pressing {
            super::lyrics_canvas::step_spring_unit(
                &mut self.scale,
                &mut self.velocity,
                pressed_scale,
                1_400.0,
                1.0,
                dt,
            );
        } else if self.tap_pulse_left > 0.0 {
            self.tap_pulse_left = (self.tap_pulse_left - dt).max(0.0);
            let dip_target = (pressed_scale + 0.03).min(0.96);
            super::lyrics_canvas::step_spring_unit(
                &mut self.scale,
                &mut self.velocity,
                dip_target,
                1_400.0,
                1.0,
                dt,
            );
        } else if (self.scale - 1.0).abs() > 0.001 || self.velocity.abs() > 0.004 {
            super::lyrics_canvas::step_spring_unit(
                &mut self.scale,
                &mut self.velocity,
                1.0,
                520.0,
                0.38,
                dt,
            );
        } else {
            self.scale = 1.0;
            self.velocity = 0.0;
            self.last_tick = None;
        }
        self.scale = self.scale.clamp((pressed_scale - 0.06).max(0.65), 1.22);
    }
}

struct BouncyScaleButton<'a, Message> {
    child: Element<'a, Message>,
    on_press: Message,
    pressed_scale: f32,
    haptic: rl_platform::haptics::HapticEffect,
}

impl<Message: Clone + 'static> Widget<Message, iced::Theme, iced::Renderer>
    for BouncyScaleButton<'_, Message>
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<BouncyScaleState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(BouncyScaleState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        self.child.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.child
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.child
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<BouncyScaleState>();
        let bounds = layout.bounds();

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(bounds) =>
            {
                state.press();
                rl_platform::haptics::trigger_haptic(self.haptic);
                shell.capture_event();
                shell.request_redraw();
                return;
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressing => {
                let inside = cursor.is_over(bounds);
                state.release(self.pressed_scale);
                if inside {
                    shell.publish(self.on_press.clone());
                }
                shell.capture_event();
                shell.request_redraw();
                return;
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                if bounds.contains(*position) =>
            {
                state.press();
                rl_platform::haptics::trigger_haptic(self.haptic);
                shell.capture_event();
                shell.request_redraw();
                return;
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. }) if state.pressing => {
                let inside = bounds.contains(*position);
                state.release(self.pressed_scale);
                if inside {
                    shell.publish(self.on_press.clone());
                }
                shell.capture_event();
                shell.request_redraw();
                return;
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) if state.pressing => {
                state.release(self.pressed_scale);
                shell.request_redraw();
                return;
            }
            Event::Window(iced::window::Event::RedrawRequested(now)) if state.is_animating() => {
                let dt = state
                    .last_tick
                    .map_or(1.0 / 60.0, |prev| prev.elapsed().as_secs_f32());
                state.last_tick = Some(*now);
                state.step(self.pressed_scale, dt);
                if state.is_animating() {
                    shell.request_redraw_at(*now + std::time::Duration::from_millis(16));
                }
            }
            _ => {}
        }

        self.child.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<BouncyScaleState>();
        if state.pressing || cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            self.child.as_widget().mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            )
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let state = tree.state.downcast_ref::<BouncyScaleState>();
        let scale = state.scale;
        if (scale - 1.0).abs() <= 0.0005 {
            self.child.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
            return;
        }
        let center = layout.bounds().center();
        let tr = Transformation::translate(center.x, center.y)
            * Transformation::scale(scale)
            * Transformation::translate(-center.x, -center.y);
        renderer.with_transformation(tr, |r| {
            self.child.as_widget().draw(
                &tree.children[0],
                r,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.child.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

/// Wraps a portrait icon/glyph control with KMP `BouncyIconButton` spring scale
/// feedback (`pressed_scale = 0.80`) plus cross-platform haptic trigger while
/// keeping its hit target full-size and unscaled.
pub(crate) fn bouncy_icon_button<'a, Message: Clone + 'static>(
    child: impl Into<Element<'a, Message>>,
    on_press: Message,
) -> Element<'a, Message> {
    Element::new(BouncyScaleButton {
        child: child.into(),
        on_press,
        pressed_scale: 0.80,
        haptic: rl_platform::haptics::HapticEffect::LightTap,
    })
}

/// Wraps a portrait pill / mode control with KMP `PillPressScale` spring
/// feedback (`pressed_scale = 0.92`) plus cross-platform selection haptic trigger.
pub(crate) fn bouncy_pill_button<'a, Message: Clone + 'static>(
    child: impl Into<Element<'a, Message>>,
    on_press: Message,
) -> Element<'a, Message> {
    Element::new(BouncyScaleButton {
        child: child.into(),
        on_press,
        pressed_scale: 0.92,
        haptic: rl_platform::haptics::HapticEffect::Selection,
    })
}

pub fn dynamic_search_pill_width(app: &RecordLabsApp) -> f32 {
    if app.is_compact_layout() {
        return (app.window_size.width - 24.0).clamp(240.0, 680.0);
    }
    let win_w = app.window_size.width.max(700.0);
    let avail =
        (win_w - app.header_left_queue_inset - app.header_right_queue_inset - 28.0).max(400.0);
    (avail * (725.0 / 2560.0)).clamp(360.0, 900.0)
}

pub(crate) fn header_right_clearance(right_inset: f32) -> f32 {
    let r = right_inset.max(0.0);
    let q_frac = (r / 260.0).clamp(0.0, 1.0);
    18.0 + r + 16.0 * q_frac
}

pub fn view_top_header(app: &RecordLabsApp) -> Element<'_, Message> {
    view_top_header_interactive(app, true)
}

pub fn view_top_header_interactive<'a>(
    app: &'a RecordLabsApp,
    interactive_input: bool,
) -> Element<'a, Message> {
    let can_back = !app.back_stack.is_empty() || app.overlay != Overlay::None;
    let can_fwd = !app.forward_stack.is_empty();
    let overlay_header_layer: u8 = if (app.overlay != super::state::Overlay::None
        || app.closing_overlay.is_some())
        && app.header_slide_anim > 0.01
    {
        3
    } else {
        1
    };

    let back_btn = circle_header_icon_layer(
        Icon::ArrowBack,
        false,
        if can_back {
            TEXT_PRIMARY
        } else {
            TEXT_TERTIARY
        },
        can_back.then_some(Message::NavigateBack),
        overlay_header_layer,
    );
    let fwd_btn = circle_header_icon_layer(
        Icon::ArrowForward,
        false,
        if can_fwd { TEXT_PRIMARY } else { TEXT_TERTIARY },
        can_fwd.then_some(Message::NavigateForward),
        overlay_header_layer,
    );

    let on_home = app.route == Route::Home && app.overlay == Overlay::None;
    let home_icon: Element<'_, Message> = if app.home_refresh_morph <= 0.001 && !app.home_loading {
        icon_svg(Icon::Home, 20.0, TEXT_PRIMARY)
    } else {
        home_refresh_morph_icon(
            20.0,
            app.home_refresh_morph,
            app.home_refresh_spin,
            TEXT_PRIMARY,
        )
    };
    let home_btn = circle_header_content_layer(
        home_icon,
        on_home,
        Some(Message::PressHomeButton),
        overlay_header_layer,
    );

    let search_placeholder = if app.library_search_active {
        if let Some(page) = app.library_page_label() {
            format!("Search {page}")
        } else {
            "What do you want to play?".to_string()
        }
    } else {
        "What do you want to play?".to_string()
    };

    let search_input_widget: Element<'_, Message> = if interactive_input {
        text_input(&search_placeholder, &app.search_query)
            .id(search_input_id())
            .font(FONT_REGULAR)
            .size(14.5)
            .padding([12, 4])
            .width(Length::Fill)
            .style(theme::header_pill_input_style)
            .on_input(Message::SearchQueryChanged)
            .on_submit(Message::SubmitSearch)
            .into()
    } else {
        let label = if app.search_query.is_empty() {
            search_placeholder
        } else {
            app.search_query.clone()
        };
        let label_color = if app.search_query.is_empty() {
            TEXT_TERTIARY
        } else {
            TEXT_PRIMARY
        };
        container(text(label).font(FONT_REGULAR).size(14.5).color(label_color))
            .width(Length::Fill)
            .padding([0, 4])
            .into()
    };

    let clear_inner: Element<'_, Message> = if !app.search_query.is_empty() {
        button(icon_svg(Icon::Close, 17.0, TEXT_SECONDARY))
            .padding(6)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::ClearSearchQuery)
            .into()
    } else {
        Space::new().width(0).height(0).into()
    };
    let clear_slot = container(clear_inner);

    let mut search_inner = Row::new()
        .spacing(10)
        .align_y(Alignment::Center)
        .padding([0, 12])
        .push(
            button(icon_svg(Icon::Search, 19.0, TEXT_SECONDARY))
                .padding(2)
                .style(|_, s| theme::icon_btn_style(s))
                .on_press(Message::OpenSearchDropdown),
        )
        .push(search_input_widget)
        .push(clear_slot);

    let rec_btn = button(
        container(icon_svg(
            Icon::GraphicEq,
            19.0,
            if app.recognizing_busy {
                BLUE_ACCENT
            } else {
                TEXT_PRIMARY
            },
        ))
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .padding(0)
    .style(|_, s| theme::liquid_glass_btn_style(0.20, s))
    .on_press(Message::OpenModal(ActiveModal::SongRecognition));
    let rec_btn_pill = container(rec_btn)
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.20),
                width: 1.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        });
    search_inner = search_inner.push(rec_btn_pill);

    let pill_w = dynamic_search_pill_width(app);
    let search_pill_body = mouse_area(
        container(search_inner)
            .height(Length::Fixed(48.0))
            .width(Length::Fixed(pill_w))
            .align_y(Alignment::Center),
    )
    .interaction(mouse::Interaction::Text);
    let search_pill = liquid_glass(search_pill_body, LiquidGlassMode::Default, -1.0)
        .capture_layer(overlay_header_layer)
        .on_press_peek(Message::SearchBoxClicked)
        .publish_drag_offset(app.search_pill_drag_offset.clone())
        .border_alpha(0.16)
        .fallback_tint(Color::from_rgb(0.11, 0.115, 0.14), 0.36);

    let fullscreen_btn = circle_header_icon_layer(
        if app.is_fullscreen {
            Icon::FullscreenExit
        } else {
            Icon::Fullscreen
        },
        app.is_fullscreen,
        TEXT_PRIMARY,
        Some(Message::ToggleFullscreen),
        overlay_header_layer,
    );

    let listen_active = app.listen_active_room.is_some() || app.route == Route::ListenTogether;
    let listen_btn = circle_header_icon_layer(
        Icon::Group,
        listen_active,
        if app.listen_active_room.is_some() {
            BLUE_ACCENT
        } else {
            TEXT_PRIMARY
        },
        Some(Message::SwitchRootTab(Route::ListenTogether)),
        overlay_header_layer,
    );

    let profile_visual: Element<'_, Message> = if let Some(handle) = app.artwork_handle(
        app.account_profile
            .as_ref()
            .and_then(|p| p.photo_url.as_deref()),
    ) {
        image(handle)
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(34.0))
            .content_fit(ContentFit::Cover)
            .border_radius(999.0)
            .into()
    } else {
        icon_svg(Icon::Person, 20.0, TEXT_PRIMARY)
    };

    let profile_active = matches!(
        app.route,
        Route::Profile
            | Route::GoogleLogin
            | Route::RecognitionHistory
            | Route::Recap
            | Route::ProfileIntegrations
            | Route::DiscordIntegration
            | Route::LastFmIntegration
            | Route::ListenTogetherSettings
            | Route::SettingsMenu
            | Route::Settings(_)
    );
    let profile_btn_base = liquid_glass(
        button(
            container(profile_visual)
                .width(Length::Fixed(44.0))
                .height(Length::Fixed(44.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(move |_, s| {
            theme::liquid_glass_btn_style(if profile_active { 0.30 } else { 0.16 }, s)
        })
        .on_press(Message::Navigate(Route::Profile)),
        LiquidGlassMode::Default,
        -1.0,
    )
    .capture_layer(overlay_header_layer)
    .border_alpha(if profile_active { 0.30 } else { 0.16 });

    let profile_btn: Element<'_, Message> = if app.available_update.is_some() {
        stack![
            profile_btn_base,
            container(
                container(Space::new().width(10).height(10)).style(|_| container::Style {
                    background: Some(Background::Color(UPDATE_RED)),
                    border: Border {
                        color: Color::BLACK,
                        width: 1.5,
                        radius: Radius::from(999.0),
                    },
                    ..Default::default()
                })
            )
            .width(Length::Fixed(44.0))
            .height(Length::Fixed(44.0))
            .align_x(Alignment::End)
            .align_y(Alignment::Start)
            .padding(2)
        ]
        .into()
    } else {
        profile_btn_base.into()
    };

    let right_inset = app.header_right_queue_inset.max(0.0);

    let left_cluster = container(
        row![back_btn, fwd_btn]
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(72.0))
    .align_x(Alignment::Start)
    .align_y(Alignment::Center)
    .padding(theme::pad4(
        0.0,
        0.0,
        0.0,
        18.0 + app.header_left_queue_inset + app.header_start_pad,
    ));

    let right_clear = header_right_clearance(right_inset);
    let center_cluster = container(
        row![home_btn, search_pill, fullscreen_btn]
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(72.0))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .padding(theme::pad4(
        0.0,
        right_clear,
        0.0,
        18.0 + app.header_left_queue_inset,
    ));

    let right_cluster = container(
        row![listen_btn, profile_btn]
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(72.0))
    .align_x(Alignment::End)
    .align_y(Alignment::Center)
    .padding(theme::pad4(0.0, right_clear, 0.0, 0.0));

    let (safe_top, safe_right, _safe_bar_bottom, _safe_left) = app.safe_bar_insets();
    let header_bar = container(stack![left_cluster, center_cluster, right_cluster])
        .width(Length::Fill)
        .height(Length::Fixed(72.0 + safe_top))
        .padding(theme::pad4(safe_top, safe_right, 0.0, 0.0));

    mouse_area(header_bar)
        .interaction(mouse::Interaction::None)
        .on_enter(Message::HeaderHoverChanged(true))
        .on_exit(Message::HeaderHoverChanged(false))
        .into()
}

fn kmp_track_subtitle_row<'a>(track: &Track) -> Element<'a, Message> {
    let artist_album =
        if !rl_jvm::is_blank(&track.album) && !track.album.eq_ignore_ascii_case(&track.title) {
            format!("{}   {}", track.artist, track.album)
        } else {
            track.artist.clone()
        };
    if track.explicit {
        row![
            explicit_badge(TEXT_SECONDARY),
            text(artist_album)
                .font(FONT_REGULAR)
                .size(12)
                .color(TEXT_SECONDARY),
        ]
        .spacing(5)
        .align_y(Alignment::Center)
        .into()
    } else {
        text(artist_album)
            .font(FONT_REGULAR)
            .size(12)
            .color(TEXT_SECONDARY)
            .into()
    }
}

fn search_dropdown_track_card<'a>(app: &'a RecordLabsApp, trk: &Track) -> Element<'a, Message> {
    let title_str = if trk.title.chars().count() > 38 {
        let cut: String = trk.title.chars().take(37).collect();
        format!("{cut}…")
    } else {
        trk.title.clone()
    };

    let card = container(
        row![
            button(
                row![
                    artwork_box(app, trk.artwork_url.as_deref(), 52.0, 8.0, Icon::AudioFile),
                    column![
                        text(title_str)
                            .font(FONT_MEDIUM)
                            .size(14)
                            .color(Color::WHITE),
                        kmp_track_subtitle_row(trk),
                    ]
                    .spacing(3)
                    .width(Length::Fill),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding(0)
            .width(Length::Fill)
            .style(|_, s| theme::search_glass_row_style(s))
            .on_press(Message::PlayTrackAndCloseSearch(trk.clone())),
            button(
                container(icon_svg(Icon::MoreVert, 19.0, TEXT_SECONDARY))
                    .width(Length::Fixed(34.0))
                    .height(Length::Fixed(34.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::OpenContextMenuAtPointer(ActiveModal::TrackMenu(
                trk.clone(),
            ))),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(10)
    .style(theme::search_glass_card_style);

    let swiped = swipe_play_next(
        card,
        app.effective_accent(),
        true,
        Message::EnqueueNext(trk.clone()),
    )
    .on_more(Message::OpenContextMenuAtPointer(ActiveModal::TrackMenu(
        trk.clone(),
    )));
    super::views_browse::right_click_menu(swiped, ActiveModal::TrackMenu(trk.clone()))
}

fn search_dropdown_entity_card<'a>(
    app: &'a RecordLabsApp,
    item: &rl_ytm::models::CatalogItem,
    kind: &str,
) -> Element<'a, Message> {
    let is_artist = kind.eq_ignore_ascii_case("Artist");
    let subtitle = if item.subtitle.is_empty() {
        kind.to_string()
    } else {
        item.subtitle.clone()
    };
    let card = container(
        button(
            row![
                artwork_box(
                    app,
                    item.artwork_url.as_deref(),
                    54.0,
                    if is_artist { 999.0 } else { 8.0 },
                    if is_artist { Icon::Person } else { Icon::Album }
                ),
                column![
                    text(item.title.clone())
                        .font(FONT_BOLD)
                        .size(16)
                        .color(Color::WHITE),
                    text(subtitle)
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(3)
                .width(Length::Fill),
                icon_svg(Icon::ChevronRight, 18.0, TEXT_SECONDARY),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding(10)
        .width(Length::Fill)
        .style(|_, s| theme::search_glass_row_style(s))
        .on_press(Message::OpenCatalogAndCloseSearch {
            browse_id: item.browse_id.clone(),
            kind: kind.to_string(),
            title: item.title.clone(),
        }),
    )
    .width(Length::Fill)
    .style(theme::search_glass_card_style);
    super::views_browse::right_click_menu(
        card,
        ActiveModal::CollectionPageMenu {
            browse_id: item.browse_id.clone(),
            title: item.title.clone(),
            subtitle: item.subtitle.clone(),
            kind: kind.to_lowercase(),
            artwork_url: item.artwork_url.clone(),
            tracks: std::sync::Arc::from([]),
        },
    )
}

pub fn view_search_dropdown(app: &RecordLabsApp) -> Element<'_, Message> {
    let trimmed = rl_jvm::trim(&app.search_query);
    let mut body = Column::new().spacing(4).width(Length::Fill);

    let lib_page = app.library_page_label();
    if let Some(ref page_label) = lib_page {
        let is_local = app.library_search_active;
        let scope_chip = |label: String, selected: bool, target_local: bool| {
            button(
                text(label)
                    .font(if selected { FONT_SEMIBOLD } else { FONT_MEDIUM })
                    .size(12.5)
                    .color(if selected {
                        Color::WHITE
                    } else {
                        TEXT_SECONDARY
                    }),
            )
            .padding([6, 14])
            .style(move |_, status| {
                let hovered = matches!(status, iced::widget::button::Status::Hovered);
                button::Style {
                    background: Some(Background::Color(if selected {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
                    } else if hovered {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.04)
                    })),
                    border: Border {
                        color: if selected {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.28)
                        } else {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
                        },
                        width: 1.0,
                        radius: Radius::from(18.0),
                    },
                    text_color: if selected {
                        Color::WHITE
                    } else {
                        TEXT_SECONDARY
                    },
                    ..Default::default()
                }
            })
            .on_press(Message::SetLibrarySearchScope(target_local))
        };
        body = body.push(
            container(
                row![
                    scope_chip(page_label.clone(), is_local, true),
                    scope_chip("All".to_string(), !is_local, false),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding(theme::pad4(4.0, 6.0, 8.0, 6.0)),
        );
    }

    if let Some(page_label) = lib_page.filter(|_| app.library_search_active) {
        if trimmed.is_empty() {
            body = body.push(
                container(
                    text(format!("Filter in {page_label}…"))
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                )
                .padding([12, 10]),
            );
        } else {
            body = body.push(
                button(
                    row![
                        icon_svg(Icon::Search, 18.0, BLUE_ACCENT),
                        text(format!("Search \"{trimmed}\" everywhere"))
                            .font(FONT_MEDIUM)
                            .size(14.0)
                            .color(Color::WHITE),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding(12)
                .width(Length::Fill)
                .style(|_, s| theme::search_glass_row_style(s))
                .on_press(Message::SearchEverywhereFromLibrary),
            );
        }
    } else if trimmed.is_empty() {
        if app.search_history.is_empty() {
            body = body.push(
                container(
                    text("Type a song, artist, or album…")
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                )
                .padding([12, 10]),
            );
        } else {
            body = body.push(
                container(
                    text("Recent searches")
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                )
                .padding(theme::pad4(8.0, 10.0, 6.0, 10.0)),
            );
            for q in app.search_history.iter().take(10) {
                body = body.push(
                    row![
                        button(
                            row![
                                icon_svg(Icon::History, 18.0, TEXT_SECONDARY),
                                text(q.clone())
                                    .font(FONT_REGULAR)
                                    .size(14.5)
                                    .color(Color::WHITE),
                            ]
                            .spacing(12)
                            .align_y(Alignment::Center),
                        )
                        .padding(12)
                        .width(Length::Fill)
                        .style(|_, s| theme::search_glass_row_style(s))
                        .on_press(Message::SelectSearchSuggestion(q.clone())),
                        button(icon_svg(Icon::Close, 16.0, TEXT_SECONDARY))
                            .padding(6)
                            .style(|_, s| theme::icon_btn_style(s))
                            .on_press(Message::RemoveSearchHistory(q.clone())),
                    ]
                    .align_y(Alignment::Center),
                );
            }
        }
    } else {
        let top_track_id = app
            .search_suggestion_top
            .as_ref()
            .and_then(|top| top.track.as_ref().map(|t| t.id.as_str()));
        let top_browse_id = app
            .search_suggestion_top
            .as_ref()
            .and_then(|top| top.item.as_ref().map(|i| i.browse_id.as_str()));
        let filtered_tracks: Vec<&Track> = app
            .search_suggestion_tracks
            .iter()
            .filter(|t| Some(t.id.as_str()) != top_track_id)
            .take(5)
            .collect();
        let filtered_artists: Vec<_> = app
            .search_suggestion_artists
            .iter()
            .filter(|a| Some(a.browse_id.as_str()) != top_browse_id)
            .take(3)
            .collect();
        let filtered_albums: Vec<_> = app
            .search_suggestion_albums
            .iter()
            .filter(|a| Some(a.browse_id.as_str()) != top_browse_id)
            .take(3)
            .collect();

        let has_content = !app.search_suggestions.is_empty()
            || app.search_suggestion_top.is_some()
            || !filtered_tracks.is_empty()
            || !filtered_artists.is_empty()
            || !filtered_albums.is_empty();

        if !has_content {
            if app.search_suggestions_loading {
                body = body.push(
                    container(loading_spinner(
                        24.0,
                        2.5,
                        app.ambient_time_secs,
                        TEXT_PRIMARY,
                    ))
                    .width(Length::Fill)
                    .padding(18)
                    .align_x(Alignment::Center),
                );
            } else {
                body = body.push(
                    container(
                        text(format!("No suggestions for \"{trimmed}\""))
                            .font(FONT_REGULAR)
                            .size(13)
                            .color(TEXT_SECONDARY),
                    )
                    .padding([12, 10]),
                );
            }
        } else {
            for term in app.search_suggestions.iter().take(7) {
                body = body.push(
                    button(
                        row![
                            icon_svg(Icon::Search, 18.0, TEXT_SECONDARY),
                            text(term.clone())
                                .font(FONT_REGULAR)
                                .size(14.5)
                                .color(Color::WHITE),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding(12)
                    .width(Length::Fill)
                    .style(|_, s| theme::search_glass_row_style(s))
                    .on_press(Message::SelectSearchSuggestion(term.clone())),
                );
            }

            if let Some(top) = &app.search_suggestion_top {
                body = body.push(
                    container(
                        text("Top result")
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    )
                    .padding(theme::pad4(8.0, 10.0, 2.0, 10.0)),
                );
                if let Some(ref trk) = top.track {
                    body = body.push(search_dropdown_track_card(app, trk));
                } else if let Some(ref cat) = top.item {
                    body = body.push(search_dropdown_entity_card(app, cat, &top.kind));
                }
            }

            if !filtered_tracks.is_empty() {
                body = body.push(
                    container(
                        text("Songs")
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    )
                    .padding(theme::pad4(8.0, 10.0, 2.0, 10.0)),
                );
                for trk in filtered_tracks {
                    body = body.push(search_dropdown_track_card(app, trk));
                }
            }

            if !filtered_artists.is_empty() {
                body = body.push(
                    container(
                        text("Artists")
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    )
                    .padding(theme::pad4(8.0, 10.0, 2.0, 10.0)),
                );
                for art in filtered_artists {
                    body = body.push(search_dropdown_entity_card(app, art, "Artist"));
                }
            }

            if !filtered_albums.is_empty() {
                body = body.push(
                    container(
                        text("Albums")
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    )
                    .padding(theme::pad4(8.0, 10.0, 2.0, 10.0)),
                );
                for alb in filtered_albums {
                    body = body.push(search_dropdown_entity_card(app, alb, "Album"));
                }
            }

            if app.search_suggestions_loading {
                body = body.push(
                    container(loading_spinner(
                        16.0,
                        2.0,
                        app.ambient_time_secs,
                        TEXT_SECONDARY,
                    ))
                    .width(Length::Fill)
                    .padding([6, 0])
                    .align_x(Alignment::Center),
                );
            }
        }
    }

    let (safe_top, _safe_right, safe_bottom, _safe_left) = app.safe_insets();
    let max_h = (app.window_size.height - 72.0 - safe_top - safe_bottom - 24.0).clamp(160.0, 560.0);
    let width = dynamic_search_pill_width(app);
    let scroller = scrollable(body)
        .height(Length::Shrink)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new()
                .width(4)
                .scroller_width(4)
                .margin(2)
                .spacing(0),
        ))
        .style(theme::page_scrollbar_style);
    let panel = container(super::views_browse::vertical_drag_scrollable_ex(
        scroller, None, 6.0,
    ))
    .width(Length::Fixed(width))
    .max_height(max_h)
    .padding(12)
    .style(theme::search_dropdown_panel_style);

    liquid_glass(panel, LiquidGlassMode::Frosted, 22.0)
        .capture_layer(3)
        .interactive(false)
        .border_alpha(0.22)
        .fallback_tint(Color::from_rgb(0.14, 0.14, 0.16), 0.52)
        .into()
}

fn circle_header_icon<'a>(
    icon: Icon,
    active: bool,
    tint: Color,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    circle_header_icon_layer(icon, active, tint, on_press, 1)
}

fn home_refresh_morph_icon<'a>(
    size: f32,
    morph: f32,
    spin_rad: f32,
    tint: Color,
) -> Element<'a, Message> {
    struct HomeRefreshMorphProgram {
        morph: f32,
        spin_rad: f32,
        tint: Color,
    }

    impl canvas::Program<Message> for HomeRefreshMorphProgram {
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
            let side = bounds.width.min(bounds.height).max(1.0);
            let s = side / 24.0;
            let cx = bounds.width * 0.5;
            let cy = bounds.height * 0.5;
            let t = super::lyrics_canvas::ease_out_cubic(self.morph.clamp(0.0, 1.0));

            let xform = |px: f32, py: f32, scale: f32, angle: f32| -> Point {
                let dx = (px - 12.0) * s * scale;
                let dy = (py - 12.0) * s * scale;
                let (sn, cs) = angle.sin_cos();
                Point::new(cx + dx * cs - dy * sn, cy + dx * sn + dy * cs)
            };

            let home_alpha = (1.0 - t * 1.25).clamp(0.0, 1.0);
            if home_alpha > 0.01 {
                let home_scale = 1.0 - 0.45 * t;
                let home_angle = 0.436_332_32 * t; // +25 deg
                let stroke = Stroke::default()
                    .with_color(Color::from_rgba(
                        self.tint.r,
                        self.tint.g,
                        self.tint.b,
                        self.tint.a * home_alpha,
                    ))
                    .with_width((1.9 * s * home_scale).max(0.9))
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round);
                let home_path = Path::new(|b| {
                    // Roof
                    b.move_to(xform(2.25, 12.0, home_scale, home_angle));
                    b.line_to(xform(11.45, 2.8, home_scale, home_angle));
                    b.line_to(xform(12.0, 2.55, home_scale, home_angle));
                    b.line_to(xform(12.55, 2.8, home_scale, home_angle));
                    b.line_to(xform(21.75, 12.0, home_scale, home_angle));
                    // Walls & floor
                    b.move_to(xform(4.5, 9.75, home_scale, home_angle));
                    b.line_to(xform(4.5, 20.1, home_scale, home_angle));
                    b.line_to(xform(5.4, 21.0, home_scale, home_angle));
                    b.line_to(xform(18.6, 21.0, home_scale, home_angle));
                    b.line_to(xform(19.5, 20.1, home_scale, home_angle));
                    b.line_to(xform(19.5, 9.75, home_scale, home_angle));
                    // Door
                    b.move_to(xform(9.75, 21.0, home_scale, home_angle));
                    b.line_to(xform(9.75, 15.6, home_scale, home_angle));
                    b.line_to(xform(10.65, 15.0, home_scale, home_angle));
                    b.line_to(xform(13.35, 15.0, home_scale, home_angle));
                    b.line_to(xform(14.25, 15.6, home_scale, home_angle));
                    b.line_to(xform(14.25, 21.0, home_scale, home_angle));
                });
                frame.stroke(&home_path, stroke);
            }

            let refresh_alpha = ((t - 0.15) / 0.85).clamp(0.0, 1.0);
            if refresh_alpha > 0.01 {
                let ref_scale = 0.55 + 0.45 * t;
                let ref_angle = self.spin_rad;
                let stroke = Stroke::default()
                    .with_color(Color::from_rgba(
                        self.tint.r,
                        self.tint.g,
                        self.tint.b,
                        self.tint.a * refresh_alpha,
                    ))
                    .with_width((1.75 * s * ref_scale).max(0.9))
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round);
                let radius = 7.5;
                let start_ang = -std::f32::consts::FRAC_PI_4;
                let sweep = std::f32::consts::TAU * 0.82;
                let segments = 24usize;
                let ref_path = Path::new(|b| {
                    for i in 0..=segments {
                        let frac = i as f32 / segments as f32;
                        let a = start_ang - frac * sweep;
                        let px = 12.0 + radius * a.cos();
                        let py = 12.0 + radius * a.sin();
                        let pt = xform(px, py, ref_scale, ref_angle);
                        if i == 0 {
                            b.move_to(pt);
                        } else {
                            b.line_to(pt);
                        }
                    }
                    // Arrowhead matching `Icon::Refresh` pointing clockwise along the arc tip.
                    b.move_to(xform(19.5, 4.5, ref_scale, ref_angle));
                    b.line_to(xform(19.5, 8.5, ref_scale, ref_angle));
                    b.line_to(xform(15.5, 8.5, ref_scale, ref_angle));
                });
                frame.stroke(&ref_path, stroke);
            }

            vec![frame.into_geometry()]
        }
    }

    Canvas::new(HomeRefreshMorphProgram {
        morph,
        spin_rad,
        tint,
    })
    .width(Length::Fixed(size))
    .height(Length::Fixed(size))
    .into()
}

fn circle_header_icon_layer<'a>(
    icon: Icon,
    active: bool,
    tint: Color,
    on_press: Option<Message>,
    capture_layer: u8,
) -> Element<'a, Message> {
    circle_header_content_layer(icon_svg(icon, 20.0, tint), active, on_press, capture_layer)
}

fn circle_header_content_layer<'a>(
    content: Element<'a, Message>,
    active: bool,
    on_press: Option<Message>,
    capture_layer: u8,
) -> Element<'a, Message> {
    let mut b = button(
        container(content)
            .width(Length::Fixed(44.0))
            .height(Length::Fixed(44.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .style(move |_, s| theme::liquid_glass_btn_style(if active { 0.30 } else { 0.16 }, s));
    if let Some(m) = on_press {
        b = b.on_press(m);
    }
    liquid_glass(b, LiquidGlassMode::Default, -1.0)
        .capture_layer(capture_layer)
        .border_alpha(if active { 0.30 } else { 0.16 })
        .into()
}

// ---------------------------------------------------------------------------
// 3. MiniPlayer (`Main.kt:9765-9875`): 5 exact controls + progress bar
// ---------------------------------------------------------------------------

pub fn view_mini_player(app: &RecordLabsApp) -> Element<'_, Message> {
    let Some(track) = app.current_track.as_ref() else {
        return Space::new().width(0).height(0).into();
    };

    let dur = app.effective_duration_ms().max(1);
    let progress = (app.effective_position_ms() as f32 / dur as f32).clamp(0.0, 1.0);
    let pt = super::lyrics_canvas::ease_out_cubic(app.mini_player_pill_anim.clamp(0.0, 1.0));
    let mt = super::lyrics_canvas::ease_out_cubic(app.mini_player_minimalist_anim.clamp(0.0, 1.0));
    let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
    let browse_q_width = app.queue_panel_width.clamp(260.0, 368.0)
        * super::lyrics_canvas::ease_out_cubic(app.global_queue_anim);
    let ms = app.mini_player_minimalist_scale.clamp(
        super::MINI_PLAYER_MINIMALIST_SCALE_MIN,
        super::MINI_PLAYER_MINIMALIST_SCALE_MAX,
    );
    let geom = super::landscape_mini_player_geometry(
        app.window_size.width.max(320.0),
        app.window_size.height.max(480.0),
        browse_q_width,
        mt,
        pt,
        ms,
    );
    let mini_tint = app.mini_player_tint();
    let accent = app.effective_accent();
    let art_radius = geom.art_rad;
    let art_sz = geom.art_size;
    let art: Element<'_, Message> = if app.is_landscape_artwork_morph_active() {
        Space::new().width(art_sz).height(art_sz).into()
    } else {
        artwork_box(
            app,
            track.artwork_url.as_deref(),
            art_sz,
            art_radius,
            Icon::AudioFile,
        )
    };

    let title_fs = lerp(15.0, (13.5 * ms).clamp(11.0, 18.0), mt);
    let title_lh = lerp(22.0, (19.0 * ms).clamp(15.0, 25.0), mt);
    let artist_fs = lerp(13.0, (11.5 * ms).clamp(9.5, 15.5), mt);
    let artist_lh = lerp(19.0, (16.0 * ms).clamp(13.0, 21.0), mt);
    let row_pad_x = geom.inner_pad_x;
    let row_pad_y = geom.inner_pad_y;
    let row_gap = lerp(12.0, (8.0 * ms).clamp(6.0, 13.0), mt);
    let info_gap = lerp(12.0, (10.0 * ms).clamp(7.0, 14.0), mt);
    let mut mini_title_row = Row::new()
        .push(marquee_text(
            track.title.clone(),
            FONT_SEMIBOLD,
            title_fs,
            TEXT_PRIMARY,
            title_lh,
        ))
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);
    if track.explicit {
        mini_title_row = mini_title_row.push(explicit_badge(TEXT_SECONDARY));
    }
    let info_btn = button(
        row![
            art,
            column![
                mini_title_row,
                marquee_text(
                    track.artist.clone(),
                    FONT_REGULAR,
                    artist_fs,
                    Color::from_rgba(1.0, 1.0, 1.0, 0.80),
                    artist_lh,
                ),
            ]
            .spacing(lerp(2.0, 1.0, mt))
            .width(Length::Fill)
        ]
        .spacing(info_gap)
        .align_y(Alignment::Center),
    )
    .padding(0)
    .width(Length::Fill)
    .style(|_, s| theme::liquid_glass_btn_style(0.0, s))
    .on_press(Message::ReopenLastOverlay);

    // Exact 5 actions matching KMP `MiniPlayer`: Connect, QueueList, Previous, Play/Pause, Next
    let action_sz = lerp(22.0, (19.0 * ms).clamp(15.0, 26.0), mt);
    let action_pad = lerp(7.0, (5.0 * ms).clamp(3.0, 8.0), mt);
    let play_box_sz = lerp(40.0, (34.0 * ms).clamp(28.0, 46.0), mt);
    let play_icon_sz = lerp(24.0, (20.0 * ms).clamp(16.0, 28.0), mt);
    let connect_active = app.connect_remote_owner_id.is_some()
        || app.cast_active_session.is_some()
        || app.cast_airplay_route.is_some();
    let connect_tint = if connect_active {
        Color::from_rgb(1.0, 0.584, 0.0)
    } else {
        Color::WHITE
    };
    let connect_btn = button(icon_svg(Icon::Connect, action_sz, connect_tint))
        .padding(action_pad)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::OpenModal(ActiveModal::ConnectDevices));

    let queue_btn = button(icon_svg(
        Icon::QueueList,
        action_sz,
        if app.global_queue_open {
            accent
        } else {
            Color::WHITE
        },
    ))
    .padding(action_pad)
    .style(|_, s| theme::icon_btn_style(s))
    .on_press(Message::ToggleQueuePanel);

    let prev_btn = button(icon_svg(Icon::SkipPrevious, action_sz, Color::WHITE))
        .padding(action_pad)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::PreviousTrack);

    let play_btn = bouncy_play_pause_button(app, play_box_sz, play_icon_sz, Color::WHITE);

    let next_btn = button(icon_svg(Icon::SkipNext, action_sz, Color::WHITE))
        .padding(action_pad)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::NextTrack);

    let fallback_tint_color = mini_tint.unwrap_or_else(|| Color::from_rgb(0.11, 0.115, 0.14));
    let fallback_tint_alpha = if mini_tint.is_some() { 0.42 } else { 0.34 };
    let glass_corner_arg = geom.bar_corner_rad;
    let progress_pad_x = lerp(12.0, lerp(22.0, 20.0, mt), pt);

    let body = column![
        row![
            info_btn,
            row![connect_btn, queue_btn, prev_btn, play_btn, next_btn]
                .spacing(lerp(2.0, 1.0, mt))
                .align_y(Alignment::Center),
        ]
        .spacing(row_gap)
        .padding(theme::pad4(row_pad_y, row_pad_x, row_pad_y, row_pad_x))
        .align_y(Alignment::Center),
        container(
            progress_bar(0.0..=1.0, progress)
                .length(Length::Fill)
                .girth(Length::Fixed(lerp(3.0, 2.5, mt)))
                .style(theme::mini_progress_tinted_style(accent)),
        )
        .padding(theme::pad4(0.0, progress_pad_x, 0.0, progress_pad_x)),
    ]
    .spacing(0);

    let glass_frame = container(body)
        .width(Length::Fixed(geom.bar_w))
        .height(Length::Fixed(geom.bar_h));

    let interactive_glass = liquid_glass(glass_frame, LiquidGlassMode::Default, glass_corner_arg)
        .capture_layer(1)
        .border_alpha(0.16)
        .swipe_up(Message::ReopenLastOverlay)
        .on_drag_up_start(|start_y, current_y| Message::MiniPlayerDragBegin { start_y, current_y })
        .fallback_tint(fallback_tint_color, fallback_tint_alpha);

    let (_safe_top, safe_right, safe_bar_bottom, _safe_left) = app.safe_bar_insets();
    container(interactive_glass)
        .padding(theme::pad4(
            0.0,
            18.0 + safe_right,
            geom.bottom_pad + safe_bar_bottom,
            18.0,
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .into()
}

// ---------------------------------------------------------------------------
// 3b. KMP Portrait Chrome (`CompactHeader` & `CompactBottomBar` `Main.kt:5494-5985`)
// ---------------------------------------------------------------------------

pub fn view_compact_settings_header<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let (title, subtitle) = app
        .compact_settings_header_meta()
        .unwrap_or(("Settings", ""));
    let (safe_top, safe_right, _safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let mut titles = Column::new()
        .spacing(1)
        .width(Length::Fill)
        .push(text(title).font(FONT_SEMIBOLD).size(18).color(TEXT_PRIMARY));
    if !subtitle.is_empty() {
        titles = titles.push(
            text(subtitle)
                .font(FONT_REGULAR)
                .size(11.5)
                .color(TEXT_SECONDARY),
        );
    }
    let header_row = Row::new()
        .spacing(12)
        .padding([0, 14])
        .width(Length::Fill)
        .height(Length::Fixed(72.0))
        .align_y(Alignment::Center)
        .push(circle_header_icon(
            Icon::ArrowBack,
            false,
            TEXT_PRIMARY,
            Some(Message::NavigateBack),
        ))
        .push(titles);

    container(header_row)
        .width(Length::Fill)
        .height(Length::Fixed(72.0 + safe_top))
        .padding(theme::pad4(safe_top, safe_right, 0.0, safe_left))
        .style(|_| container::Style {
            background: Some(Background::Gradient(
                iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::from_rgba(0.0, 0.0, 0.0, 0.72))
                    .add_stop(0.75, Color::from_rgba(0.0, 0.0, 0.0, 0.28))
                    .add_stop(1.0, Color::TRANSPARENT)
                    .into(),
            )),
            ..Default::default()
        })
        .into()
}

pub fn view_compact_header<'a>(
    app: &'a RecordLabsApp,
    interactive_input: bool,
) -> Element<'a, Message> {
    let on_library_subpage = matches!(
        app.route,
        Route::Library(_) | Route::LibraryCategory(_) | Route::PlaylistDetail(_)
    );

    let search_placeholder = if app.library_search_active {
        if let Some(page) = app.library_page_label() {
            format!("Search {page}")
        } else {
            "What do you want to play?".to_string()
        }
    } else {
        "What do you want to play?".to_string()
    };

    let search_input_widget: Element<'_, Message> = if interactive_input {
        text_input(&search_placeholder, &app.search_query)
            .id(search_input_id())
            .font(FONT_REGULAR)
            .size(14.5)
            .padding([12, 4])
            .width(Length::Fill)
            .style(theme::header_pill_input_style)
            .on_input(Message::SearchQueryChanged)
            .on_submit(Message::SubmitSearch)
            .into()
    } else {
        let label = if app.search_query.is_empty() {
            search_placeholder
        } else {
            app.search_query.clone()
        };
        let label_color = if app.search_query.is_empty() {
            TEXT_TERTIARY
        } else {
            TEXT_PRIMARY
        };
        container(text(label).font(FONT_REGULAR).size(14.5).color(label_color))
            .width(Length::Fill)
            .padding([0, 4])
            .into()
    };

    let clear_inner: Element<'_, Message> = if !app.search_query.is_empty() {
        button(icon_svg(Icon::Close, 17.0, TEXT_SECONDARY))
            .padding(6)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::ClearSearchQuery)
            .into()
    } else {
        Space::new().width(0).height(0).into()
    };

    let rec_btn = button(
        container(icon_svg(
            Icon::GraphicEq,
            19.0,
            if app.recognizing_busy {
                BLUE_ACCENT
            } else {
                TEXT_PRIMARY
            },
        ))
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .padding(0)
    .style(|_, s| theme::liquid_glass_btn_style(0.20, s))
    .on_press(Message::OpenModal(ActiveModal::SongRecognition));

    let search_inner = row![
        button(icon_svg(Icon::Search, 19.0, TEXT_SECONDARY))
            .padding(2)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::OpenSearchDropdown),
        search_input_widget,
        clear_inner,
        container(rec_btn)
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(34.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.08))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.20),
                    width: 1.0,
                    radius: Radius::from(999.0),
                },
                ..Default::default()
            }),
    ]
    .spacing(8)
    .padding([0, 10])
    .align_y(Alignment::Center);

    let search_pill_body = mouse_area(
        container(search_inner)
            .height(Length::Fixed(48.0))
            .width(Length::Fill)
            .align_y(Alignment::Center),
    )
    .interaction(mouse::Interaction::Text);
    let search_pill = liquid_glass(search_pill_body, LiquidGlassMode::Default, -1.0)
        .capture_layer(1)
        .on_press_peek(Message::SearchBoxClicked)
        .publish_drag_offset(app.search_pill_drag_offset.clone())
        .border_alpha(0.16)
        .fallback_tint(Color::from_rgb(0.16, 0.165, 0.18), 0.44);

    let mut header_row = Row::new()
        .spacing(10)
        .padding([0, 12])
        .width(Length::Fill)
        .height(Length::Fixed(72.0))
        .align_y(Alignment::Center);

    if on_library_subpage {
        header_row = header_row.push(circle_header_icon(
            Icon::ArrowBack,
            false,
            TEXT_PRIMARY,
            Some(Message::NavigateBack),
        ));
    }

    header_row = header_row.push(container(search_pill).width(Length::Fill));

    if on_library_subpage {
        header_row = header_row.push(circle_header_icon(
            Icon::SwapHoriz,
            false,
            TEXT_PRIMARY,
            Some(Message::OpenModal(ActiveModal::PlaylistMigration {
                tab: 0,
                input: String::new(),
                resolving: false,
                progress_done: 0,
                progress_total: 0,
                progress_status: String::new(),
                service: String::new(),
                parsed_name: String::new(),
                matches: Vec::new(),
                status: None,
            })),
        ));
    }

    let (safe_top, safe_right, _safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let scrim = container(header_row)
        .width(Length::Fill)
        .height(Length::Fixed(72.0 + safe_top))
        .padding(theme::pad4(safe_top, safe_right, 0.0, safe_left))
        .style(|_| container::Style {
            background: Some(Background::Gradient(
                iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::from_rgba(0.0, 0.0, 0.0, 0.44))
                    .add_stop(0.7, Color::from_rgba(0.0, 0.0, 0.0, 0.10))
                    .add_stop(1.0, Color::TRANSPARENT)
                    .into(),
            )),
            ..Default::default()
        });

    mouse_area(scrim)
        .interaction(mouse::Interaction::None)
        .on_enter(Message::HeaderHoverChanged(true))
        .on_exit(Message::HeaderHoverChanged(false))
        .into()
}

pub(crate) fn compact_dock_chrome_alpha(flight_active: bool, eff_p: f32) -> f32 {
    if !flight_active {
        1.0
    } else {
        (1.0 - (eff_p.clamp(0.0, 1.0) / 0.15)).clamp(0.0, 1.0)
    }
}

fn dock_song_bar<'a>(
    app: &'a RecordLabsApp,
    track: &'a Track,
    bar_height: f32,
) -> Element<'a, Message> {
    let mini_tint = app.mini_player_tint();
    let sheet_moving = app.is_compact_sheet_moving();
    let flight_active = app.is_compact_sheet_flight_active();
    let chrome_alpha =
        compact_dock_chrome_alpha(flight_active, app.compact_sheet_effective_progress());
    let remote_orange = Color::from_rgb(0.922, 0.384, 0.208);
    let base_play_tint = if app.connect_remote_owner_id.is_some()
        || app.cast_active_session.is_some()
        || app.cast_airplay_route.is_some()
    {
        remote_orange
    } else {
        Color::WHITE
    };
    let play_tint = Color {
        a: base_play_tint.a * chrome_alpha,
        ..base_play_tint
    };

    let art: Element<'a, Message> = if flight_active {
        Space::new().width(40).height(40).into()
    } else {
        artwork_box(
            app,
            track.artwork_url.as_deref(),
            40.0,
            9.0,
            Icon::AudioFile,
        )
    };
    let text_col_el: Element<'a, Message> = if chrome_alpha <= 0.01 {
        Space::new().width(Length::Fill).height(40).into()
    } else {
        let mut title_row = Row::new()
            .push(marquee_text(
                track.title.clone(),
                FONT_SEMIBOLD,
                15.0,
                Color::from_rgba(1.0, 1.0, 1.0, chrome_alpha),
                21.0,
            ))
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill);
        if track.explicit {
            title_row = title_row.push(explicit_badge(Color::from_rgba(
                1.0,
                1.0,
                1.0,
                0.65 * chrome_alpha,
            )));
        }
        column![
            title_row,
            marquee_text(
                track.artist.clone(),
                FONT_REGULAR,
                13.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.72 * chrome_alpha),
                18.0,
            ),
        ]
        .spacing(1)
        .width(Length::Fill)
        .into()
    };

    let info_btn = button(
        row![art, text_col_el]
            .spacing(11)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .width(Length::Fill)
    .style(|_, s| theme::liquid_glass_btn_style(0.0, s))
    .on_press(Message::ReopenLastOverlay);

    let play_btn: Element<'a, Message> = if chrome_alpha <= 0.01 {
        Space::new().width(44).height(44).into()
    } else {
        bouncy_play_pause_button(app, 44.0, 24.0, play_tint)
    };
    let next_btn: Element<'a, Message> = if chrome_alpha <= 0.01 {
        Space::new().width(40).height(44).into()
    } else {
        button(
            container(icon_svg(
                Icon::SkipNext,
                24.0,
                Color::from_rgba(1.0, 1.0, 1.0, chrome_alpha),
            ))
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(44.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::NextTrack)
        .into()
    };

    let inner = container(
        row![info_btn, play_btn, next_btn]
            .spacing(2)
            .padding(theme::pad4(0.0, 6.0, 0.0, 8.0))
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(bar_height))
    .align_y(Alignment::Center);

    let fallback_tint_color = mini_tint.unwrap_or_else(|| Color::from_rgb(0.20, 0.20, 0.22));
    let fallback_tint_alpha = if mini_tint.is_some() { 0.44 } else { 0.43 };

    let bar_glass = liquid_glass(inner, LiquidGlassMode::Default, -1.0)
        .capture_layer(1)
        .border_alpha(0.16)
        .swipe_up(Message::ReopenLastOverlay)
        .on_drag_up_start(|start_y, current_y| Message::MiniPlayerDragBegin { start_y, current_y })
        .publish_drag_offset(app.mini_player_drag_offset.clone())
        .fallback_tint(fallback_tint_color, fallback_tint_alpha)
        .into();

    let dock_bounce_y = if sheet_moving {
        let (_safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
        super::SheetFlightMetrics::compute_with_insets(
            app.overlay_anim,
            app.overlay_drag_y,
            app.window_size.width,
            app.window_size.height,
            app.compact_dock_collapsed,
            safe_left,
            safe_right,
            safe_bar_bottom,
        )
        .dock_bounce_y
    } else {
        0.0
    };
    translate_y_public(dock_bounce_y, bar_glass)
}

pub(crate) fn view_pull_refresh_ball<'a>(
    app: &'a RecordLabsApp,
    refreshing: bool,
    top_inset: f32,
) -> Element<'a, Message> {
    const THRESHOLD: f32 = 84.0;
    let resting_px = if refreshing { THRESHOLD } else { 0.0 };
    let shown_px = app.pull_refresh_offset.max(resting_px);
    if shown_px <= 0.5 {
        return Space::new().width(0).height(0).into();
    }

    let progress = (app.pull_refresh_offset / THRESHOLD).clamp(0.0, 1.0);
    let alpha = if refreshing {
        1.0
    } else {
        (shown_px / (THRESHOLD * 0.6)).clamp(0.0, 1.0)
    };
    let y_off = (top_inset + shown_px - 40.0).max(8.0);
    let accent = app.effective_accent();
    let time_secs = app.ambient_time_secs;

    struct PullSpinnerProgram {
        refreshing: bool,
        progress: f32,
        alpha: f32,
        time_secs: f32,
        accent: Color,
    }

    impl canvas::Program<Message> for PullSpinnerProgram {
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
            let cx = bounds.width * 0.5;
            let cy = bounds.height * 0.5;
            let r = 9.5_f32;
            let (start_ang, sweep, col) = if self.refreshing {
                let st = self.time_secs * 5.2;
                let sw = std::f32::consts::PI * 1.38;
                (
                    st,
                    sw,
                    Color {
                        a: self.alpha,
                        ..self.accent
                    },
                )
            } else {
                let rot = -std::f32::consts::FRAC_PI_2 + self.progress * (270.0_f32.to_radians());
                let sw = (0.18 + 0.82 * self.progress) * std::f32::consts::PI * 1.5;
                (
                    rot,
                    sw,
                    Color {
                        a: self.alpha * (0.4 + 0.6 * self.progress),
                        ..self.accent
                    },
                )
            };
            let arc = Path::new(|b| {
                b.arc(canvas::path::Arc {
                    center: Point::new(cx, cy),
                    radius: r,
                    start_angle: iced::Radians(start_ang),
                    end_angle: iced::Radians(start_ang + sweep),
                });
            });
            frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(col)
                    .with_width(2.5)
                    .with_line_cap(canvas::LineCap::Round),
            );
            vec![frame.into_geometry()]
        }
    }

    let ball = container(
        Canvas::new(PullSpinnerProgram {
            refreshing,
            progress,
            alpha,
            time_secs,
            accent,
        })
        .width(Length::Fixed(22.0))
        .height(Length::Fixed(22.0)),
    )
    .width(Length::Fixed(40.0))
    .height(Length::Fixed(40.0))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_| container::Style {
        background: Some(Background::Color(Color::from_rgba(
            0.165, 0.165, 0.180, alpha,
        ))),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.10 * alpha),
            width: 1.0,
            radius: Radius::from(999.0),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.45 * alpha),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 12.0,
        },
        ..Default::default()
    });

    container(ball)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Start)
        .padding(theme::pad4(y_off, 0.0, 0.0, 0.0))
        .into()
}

pub(crate) fn dock_z_order(mini_ty: f32, tabs_ty: f32) -> [usize; 3] {
    if mini_ty > 0.5 {
        [1, 2, 0]
    } else if tabs_ty < -0.5 {
        [0, 2, 1]
    } else {
        [0, 1, 2]
    }
}

struct DockZStack<'a> {
    children: [Element<'a, Message>; 3],
    size: Size,
    mini_drag: crate::shaders::SharedDragOffset,
    tabs_drag: crate::shaders::SharedDragOffset,
}

impl Widget<Message, iced::Theme, iced::Renderer> for DockZStack<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(
            Length::Fixed(self.size.width),
            Length::Fixed(self.size.height),
        )
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        let child_limits = layout::Limits::new(Size::ZERO, self.size);
        let nodes = self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .map(|(child, child_tree)| {
                child
                    .as_widget_mut()
                    .layout(child_tree, renderer, &child_limits)
            })
            .collect();
        layout::Node::with_children(self.size, nodes)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        let layouts: Vec<_> = layout.children().collect();
        for idx in 0..3 {
            if let (Some(child_tree), Some(&child_layout)) =
                (tree.children.get_mut(idx), layouts.get(idx))
            {
                self.children[idx].as_widget_mut().operate(
                    child_tree,
                    child_layout,
                    renderer,
                    operation,
                );
            }
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let (_, mini_ty) = self.mini_drag.get();
        let (_, tabs_ty) = self.tabs_drag.get();
        let order = dock_z_order(mini_ty, tabs_ty);
        let layouts: Vec<_> = layout.children().collect();
        for &idx in order.iter().rev() {
            if let (Some(child_tree), Some(&child_layout)) =
                (tree.children.get_mut(idx), layouts.get(idx))
            {
                self.children[idx].as_widget_mut().update(
                    child_tree,
                    event,
                    child_layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
                if shell.is_event_captured() {
                    break;
                }
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let (_, mini_ty) = self.mini_drag.get();
        let (_, tabs_ty) = self.tabs_drag.get();
        let order = dock_z_order(mini_ty, tabs_ty);
        let layouts: Vec<_> = layout.children().collect();
        for &idx in order.iter().rev() {
            if let (Some(child_tree), Some(&child_layout)) =
                (tree.children.get(idx), layouts.get(idx))
            {
                let inter = self.children[idx].as_widget().mouse_interaction(
                    child_tree,
                    child_layout,
                    cursor,
                    viewport,
                    renderer,
                );
                if inter != mouse::Interaction::None {
                    return inter;
                }
            }
        }
        mouse::Interaction::None
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let (_, mini_ty) = self.mini_drag.get();
        let (_, tabs_ty) = self.tabs_drag.get();
        let order = dock_z_order(mini_ty, tabs_ty);
        let layouts: Vec<_> = layout.children().collect();
        for &idx in &order {
            if let (Some(child_tree), Some(&child_layout)) =
                (tree.children.get(idx), layouts.get(idx))
            {
                self.children[idx].as_widget().draw(
                    child_tree,
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    viewport,
                );
            }
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let [c0, c1, c2] = &mut self.children;
        let mut t_iter = tree.children.iter_mut();
        let (t0, t1, t2) = (t_iter.next()?, t_iter.next()?, t_iter.next()?);
        let mut l_iter = layout.children();
        let (l0, l1, l2) = (l_iter.next()?, l_iter.next()?, l_iter.next()?);
        let o0 = c0
            .as_widget_mut()
            .overlay(t0, l0, renderer, viewport, translation);
        let o1 = c1
            .as_widget_mut()
            .overlay(t1, l1, renderer, viewport, translation);
        let o2 = c2
            .as_widget_mut()
            .overlay(t2, l2, renderer, viewport, translation);
        let (_, mini_ty) = self.mini_drag.get();
        let (_, tabs_ty) = self.tabs_drag.get();
        let order = dock_z_order(mini_ty, tabs_ty);
        let mut slots = [o0, o1, o2];
        for &idx in order.iter().rev() {
            if let Some(ov) = slots[idx].take() {
                return Some(ov);
            }
        }
        None
    }
}

pub fn view_compact_bottom_bar<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let active_tab = app.compact_dock_tab_index();
    let profile_active = active_tab.is_none();

    #[derive(Debug, Default)]
    struct DockTabGestureState {
        pressed: bool,
        dragging: bool,
        press_x: f32,
        drag_pos: f32,
    }

    struct DockTabGestureProgram;

    impl canvas::Program<Message> for DockTabGestureProgram {
        type State = DockTabGestureState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            let tab_w = (bounds.width / 3.0).max(1.0);
            let to_pos = |local_x: f32| ((local_x / tab_w) - 0.5).clamp(0.0, 2.0);
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                    if let Some(pos) = cursor.position_in(bounds) {
                        state.pressed = true;
                        state.dragging = false;
                        state.press_x = pos.x;
                        state.drag_pos = to_pos(pos.x);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if state.pressed
                        && let Some(win) = cursor.position()
                    {
                        let local_x = win.x - bounds.x;
                        if !state.dragging && (local_x - state.press_x).abs() >= 6.0 {
                            state.dragging = true;
                            state.drag_pos = to_pos(local_x);
                            return Some(
                                Action::publish(Message::DockTabDragStart(state.drag_pos))
                                    .and_capture(),
                            );
                        }
                        if state.dragging {
                            state.drag_pos = to_pos(local_x);
                            return Some(
                                Action::publish(Message::DockTabDragMove(state.drag_pos))
                                    .and_capture(),
                            );
                        }
                        return Some(Action::capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    if state.pressed {
                        let was_drag = state.dragging;
                        let target_from_drag = state.drag_pos.round().clamp(0.0, 2.0) as usize;
                        let tap_target = cursor.position().map_or(target_from_drag, |win| {
                            let local_x = (win.x - bounds.x).clamp(0.0, bounds.width);
                            ((local_x / tab_w).floor() as usize).min(2)
                        });
                        state.pressed = false;
                        state.dragging = false;
                        return Some(
                            Action::publish(if was_drag {
                                Message::DockTabDragEnd(target_from_drag)
                            } else {
                                Message::DockTabTap(tap_target)
                            })
                            .and_capture(),
                        );
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                    if bounds.contains(*position) {
                        let local_x = position.x - bounds.x;
                        state.pressed = true;
                        state.dragging = false;
                        state.press_x = local_x;
                        state.drag_pos = to_pos(local_x);
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    if state.pressed {
                        let local_x = position.x - bounds.x;
                        if !state.dragging && (local_x - state.press_x).abs() >= 6.0 {
                            state.dragging = true;
                            state.drag_pos = to_pos(local_x);
                            return Some(
                                Action::publish(Message::DockTabDragStart(state.drag_pos))
                                    .and_capture(),
                            );
                        }
                        if state.dragging {
                            state.drag_pos = to_pos(local_x);
                            return Some(
                                Action::publish(Message::DockTabDragMove(state.drag_pos))
                                    .and_capture(),
                            );
                        }
                        return Some(Action::capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerLifted { position, .. }) => {
                    if state.pressed {
                        let was_drag = state.dragging;
                        let target_from_drag = state.drag_pos.round().clamp(0.0, 2.0) as usize;
                        let local_x = (position.x - bounds.x).clamp(0.0, bounds.width);
                        let tap_target = ((local_x / tab_w).floor() as usize).min(2);
                        state.pressed = false;
                        state.dragging = false;
                        return Some(
                            Action::publish(if was_drag {
                                Message::DockTabDragEnd(target_from_drag)
                            } else {
                                Message::DockTabTap(tap_target)
                            })
                            .and_capture(),
                        );
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                    if state.pressed {
                        let was_drag = state.dragging;
                        let target = state.drag_pos.round().clamp(0.0, 2.0) as usize;
                        state.pressed = false;
                        state.dragging = false;
                        if was_drag {
                            return Some(
                                Action::publish(Message::DockTabDragEnd(target)).and_capture(),
                            );
                        }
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
            if state.dragging {
                mouse::Interaction::Grabbing
            } else if cursor.is_over(bounds) {
                mouse::Interaction::Pointer
            } else {
                mouse::Interaction::default()
            }
        }

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            vec![Frame::new(renderer, bounds.size()).into_geometry()]
        }
    }

    let lit_tab: Option<usize> = if app.dock_pill_dragging {
        Some(app.dock_pill_drag_pos.round().clamp(0.0, 2.0) as usize)
    } else if active_tab.is_some() {
        Some(app.dock_pill_pos.round().clamp(0.0, 2.0) as usize)
    } else {
        None
    };

    let tab_icon = |icon: Icon, idx: usize| -> Element<'a, Message> {
        let tint = if lit_tab == Some(idx) {
            accent
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.86)
        };
        container(icon_svg(icon, 25.0, tint))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    };

    let pill_visible = active_tab.is_some() || app.dock_pill_dragging;
    let dock_w = (app.window_size.width - 28.0 - 58.0 - 10.0).clamp(160.0, 620.0);
    let inner_w = (dock_w - 8.0).max(120.0);
    let tab_w = inner_w / 3.0;
    let held = app.dock_pill_held.clamp(0.0, 1.18);
    let speed = app.dock_pill_vel.abs().min(6.0);
    let scale_x = 1.0 + 0.12 * held + 0.02 * speed;
    let scale_y = 1.0 + 0.10 * held - 0.01 * speed.min(3.0);
    let pill_w = (tab_w * scale_x).min(inner_w);
    let pill_h = (50.0 * scale_y).min(56.0);
    let pill_x = ((app.dock_pill_pos.clamp(0.0, 2.0) + 0.5) * tab_w - pill_w * 0.5)
        .clamp(0.0, (inner_w - pill_w).max(0.0));
    let pill_top = ((50.0 - pill_h) * 0.5).max(0.0);

    let highlight_pill: Element<'a, Message> = if pill_visible {
        let frosted_pill =
            container(Space::new().width(pill_w).height(pill_h)).style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    1.0,
                    1.0,
                    1.0,
                    (0.14 + 0.08 * held).clamp(0.0, 1.0),
                ))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, (0.22 + 0.16 * held).clamp(0.0, 1.0)),
                    width: 1.0,
                    radius: Radius::from(999.0),
                },
                ..Default::default()
            });

        container(frosted_pill)
            .width(Length::Fill)
            .height(Length::Fixed(58.0))
            .padding(theme::pad4(4.0 + pill_top, 4.0, 4.0, 4.0 + pill_x))
            .into()
    } else {
        Space::new().width(Length::Fill).height(58.0).into()
    };

    let icons_row = container(
        row![
            tab_icon(Icon::Home, 0),
            tab_icon(Icon::LibraryMusic, 1),
            tab_icon(Icon::Group, 2),
        ]
        .spacing(0)
        .padding(4)
        .width(Length::Fill)
        .height(Length::Fixed(58.0))
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(58.0));

    let tabs_stack = stack![
        highlight_pill,
        icons_row,
        Canvas::new(DockTabGestureProgram)
            .width(Length::Fill)
            .height(Length::Fixed(58.0)),
    ]
    .width(Length::Fill)
    .height(Length::Fixed(58.0));

    let tabs_glass = liquid_glass(tabs_stack, LiquidGlassMode::Default, -1.0)
        .capture_layer(1)
        .pull_scale(0.35, 0.85)
        .publish_drag_offset(app.dock_tabs_drag_offset.clone())
        .border_alpha(0.16)
        .fallback_tint(Color::from_rgb(0.22, 0.22, 0.24), 0.44);

    let profile_visual: Element<'_, Message> = if let Some(handle) = app.artwork_handle(
        app.account_profile
            .as_ref()
            .and_then(|p| p.photo_url.as_deref()),
    ) {
        image(handle)
            .width(Length::Fixed(34.0))
            .height(Length::Fixed(34.0))
            .content_fit(ContentFit::Cover)
            .border_radius(999.0)
            .into()
    } else {
        icon_svg(
            Icon::Person,
            24.0,
            if profile_active { accent } else { Color::WHITE },
        )
    };

    let profile_circle_inner = container(profile_visual)
        .width(Length::Fixed(50.0))
        .height(Length::Fixed(50.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: profile_active
                .then_some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))),
            border: Border {
                radius: Radius::from(999.0),
                ..Default::default()
            },
            ..Default::default()
        });
    let profile_glass = liquid_glass(
        button(
            container(profile_circle_inner)
                .width(Length::Fixed(58.0))
                .height(Length::Fixed(58.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(|_, s| theme::liquid_glass_btn_style(0.0, s))
        .on_press(Message::Navigate(Route::Profile)),
        LiquidGlassMode::Default,
        -1.0,
    )
    .capture_layer(1)
    .border_alpha(0.16)
    .fallback_tint(Color::from_rgb(0.22, 0.22, 0.24), 0.44);

    let profile_btn: Element<'_, Message> = if app.available_update.is_some() {
        stack![
            profile_glass,
            container(
                container(Space::new().width(12).height(12)).style(|_| container::Style {
                    background: Some(Background::Color(UPDATE_RED)),
                    border: Border {
                        color: Color::from_rgb(0.06, 0.065, 0.08),
                        width: 1.5,
                        radius: Radius::from(999.0),
                    },
                    ..Default::default()
                }),
            )
            .width(Length::Fixed(58.0))
            .height(Length::Fixed(58.0))
            .align_x(Alignment::End)
            .align_y(Alignment::Start)
            .padding(4),
        ]
        .into()
    } else {
        profile_glass.into()
    };

    let (_safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let k = if app.current_track.is_some() {
        app.compact_dock_collapse_anim.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dock_content: Element<'a, Message> = if let Some(ref tr) = app.current_track {
        let inner_w = (app.window_size.width - (28.0 + safe_left + safe_right)).max(240.0);
        let total_h = 122.0 + (58.0 - 122.0) * k;
        let expanded_tabs_w = (inner_w - 68.0).max(120.0);
        let tabs_w = (expanded_tabs_w + (58.0 - expanded_tabs_w) * k).max(58.0);
        let tabs_y = (total_h - 58.0).max(0.0);
        let song_x = 68.0 * k;
        let song_w = (inner_w - 136.0 * k).max(80.0);
        let song_h = 56.0 + 2.0 * k;
        let profile_x = (inner_w - 58.0).max(0.0);
        let profile_y = (total_h - 58.0).max(0.0);

        let song_bar = dock_song_bar(app, tr, song_h);
        let song_slot: Element<'_, Message> = container(
            container(song_bar)
                .width(Length::Fixed(song_w))
                .height(Length::Fixed(song_h)),
        )
        .width(Length::Fixed(inner_w))
        .height(Length::Fixed(total_h))
        .padding(theme::pad4(0.0, 0.0, 0.0, song_x))
        .into();

        let tabs_widget: Element<'_, Message> = if k >= 0.55 {
            let active_icon = match active_tab {
                Some(1) => Icon::LibraryMusic,
                Some(2) => Icon::Group,
                _ => Icon::Home,
            };
            liquid_glass(
                button(
                    container(icon_svg(active_icon, 24.0, accent))
                        .width(Length::Fixed(58.0))
                        .height(Length::Fixed(58.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(|_, s| theme::liquid_glass_btn_style(0.0, s))
                .on_press(Message::SetCompactDockCollapsed(false)),
                LiquidGlassMode::Default,
                -1.0,
            )
            .capture_layer(1)
            .publish_drag_offset(app.dock_tabs_drag_offset.clone())
            .border_alpha(0.16)
            .fallback_tint(Color::from_rgb(0.22, 0.22, 0.24), 0.44)
            .into()
        } else {
            container(tabs_glass)
                .width(Length::Fixed(tabs_w))
                .height(Length::Fixed(58.0))
                .clip(k > 0.01)
                .into()
        };
        let tabs_slot: Element<'_, Message> = container(tabs_widget)
            .width(Length::Fixed(inner_w))
            .height(Length::Fixed(total_h))
            .padding(theme::pad4(tabs_y, 0.0, 0.0, 0.0))
            .into();

        let profile_slot: Element<'_, Message> = container(profile_btn)
            .width(Length::Fixed(inner_w))
            .height(Length::Fixed(total_h))
            .padding(theme::pad4(profile_y, 0.0, 0.0, profile_x))
            .into();

        container(Element::new(DockZStack {
            children: [song_slot, tabs_slot, profile_slot],
            size: Size::new(inner_w, total_h),
            mini_drag: app.mini_player_drag_offset.clone(),
            tabs_drag: app.dock_tabs_drag_offset.clone(),
        }))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .into()
    } else {
        row![container(tabs_glass).width(Length::Fill), profile_btn]
            .spacing(10)
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .into()
    };

    container(
        container(dock_content)
            .width(Length::Fill)
            .padding(theme::pad4(
                10.0,
                14.0 + safe_right,
                12.0 + safe_bar_bottom,
                14.0 + safe_left,
            )),
    )
    .width(Length::Fill)
    .style(|_| container::Style {
        background: Some(Background::Gradient(
            iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI))
                .add_stop(0.0, Color::TRANSPARENT)
                .add_stop(0.45, Color::from_rgba(0.0, 0.0, 0.0, 0.36))
                .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.68))
                .into(),
        )),
        ..Default::default()
    })
    .into()
}

// ---------------------------------------------------------------------------
// 4. Queue Drawer (`GlassUi.kt` / `PlaybackQueueDialog`): Left in Player, Right in Browse
// ---------------------------------------------------------------------------

pub fn view_queue_panel(app: &RecordLabsApp) -> Element<'_, Message> {
    view_queue_panel_width_side(app, app.queue_panel_width.clamp(260.0, 368.0), false)
}

pub fn view_queue_panel_width<'a>(app: &'a RecordLabsApp, width: f32) -> Element<'a, Message> {
    view_queue_panel_width_side(app, width, false)
}

fn queue_truncate_line(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars && max_chars > 1 {
        let cut: String = s.chars().take(max_chars - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        s.to_string()
    }
}

fn queue_row_card<'a>(
    app: &'a RecordLabsApp,
    track: &'a Track,
    is_current: bool,
    swipe_dx: f32,
    elevated: bool,
    panel_width: f32,
) -> Element<'a, Message> {
    let swipe_alpha = (1.0 - swipe_dx.abs() / 240.0).clamp(0.32, 1.0);
    let will_remove = swipe_dx.abs() >= 96.0;

    let art = artwork_box(
        app,
        track.artwork_url.as_deref(),
        48.0,
        8.0,
        Icon::AudioFile,
    );
    let max_title_chars = (((panel_width - 148.0).max(56.0)) / 7.5).floor() as usize;
    let max_artist_chars = (((panel_width - 156.0).max(56.0)) / 6.2).floor() as usize;
    let title_str = queue_truncate_line(&track.title, max_title_chars.max(8));
    let artist_str = queue_truncate_line(&track.artist, max_artist_chars.max(8));

    let mut artist_row = Row::new().spacing(5).align_y(Alignment::Center);
    if track.explicit {
        artist_row = artist_row.push(explicit_badge(Color::from_rgba(
            1.0,
            1.0,
            1.0,
            0.65 * swipe_alpha,
        )));
    }
    artist_row = artist_row.push(
        text(artist_str)
            .font(FONT_REGULAR)
            .size(12)
            .wrapping(text::Wrapping::None)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.65 * swipe_alpha)),
    );

    let trailing: Element<'_, Message> = if is_current {
        container(icon_svg(Icon::Play, 17.0, Color::WHITE))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    } else {
        container(icon_svg(
            Icon::ReorderGrip,
            18.0,
            Color::from_rgba(
                1.0,
                1.0,
                1.0,
                if elevated { 0.90 } else { 0.72 } * swipe_alpha,
            ),
        ))
        .width(Length::Fixed(38.0))
        .height(Length::Fixed(38.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    };

    let show_box = elevated || swipe_dx.abs() > 0.5;
    let row_bg = if will_remove {
        Some(Background::Color(Color::from_rgba(0.65, 0.14, 0.16, 0.42)))
    } else if show_box {
        Some(Background::Color(Color::from_rgba(
            0.169, 0.176, 0.200, 0.95,
        )))
    } else {
        None
    };

    let border = if show_box {
        Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, if will_remove { 0.32 } else { 0.24 }),
            width: 1.0,
            radius: Radius::from(12.0),
        }
    } else {
        Border {
            radius: Radius::from(10.0),
            ..Default::default()
        }
    };
    let shadow = if show_box {
        Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.65),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 26.0,
        }
    } else {
        Shadow::default()
    };

    container(
        row![
            art,
            column![
                text(title_str)
                    .font(FONT_REGULAR)
                    .size(14.5)
                    .wrapping(text::Wrapping::None)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, swipe_alpha)),
                artist_row,
            ]
            .spacing(2)
            .width(Length::Fill),
            trailing,
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(68.0))
    .padding(theme::pad4(10.0, 6.0, 10.0, 10.0))
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: row_bg,
        border,
        shadow,
        ..Default::default()
    })
    .into()
}

pub fn browse_queue_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("rl_browse_queue_scroll")
}

pub fn player_queue_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("rl_player_queue_scroll")
}

struct TranslateXY<'a, Message> {
    offset_x: f32,
    offset_y: f32,
    child: Element<'a, Message>,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for TranslateXY<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        self.child.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.child
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.child
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let shifted = if let Some(p) = cursor.position() {
            mouse::Cursor::Available(Point::new(p.x - self.offset_x, p.y - self.offset_y))
        } else {
            cursor
        };
        self.child.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            shifted,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let shifted = if let Some(p) = cursor.position() {
            mouse::Cursor::Available(Point::new(p.x - self.offset_x, p.y - self.offset_y))
        } else {
            cursor
        };
        self.child.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            shifted,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        if self.offset_x.abs() <= 0.05 && self.offset_y.abs() <= 0.05 {
            self.child.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
            return;
        }
        let shifted = if let Some(p) = cursor.position() {
            mouse::Cursor::Available(Point::new(p.x - self.offset_x, p.y - self.offset_y))
        } else {
            cursor
        };
        renderer.with_transformation(
            Transformation::translate(self.offset_x, self.offset_y),
            |renderer| {
                self.child.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    layout,
                    shifted,
                    viewport,
                );
            },
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.child.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            Vector::new(translation.x + self.offset_x, translation.y + self.offset_y),
        )
    }
}

pub(crate) fn translate_xy<'a, Message: 'a>(
    offset_x: f32,
    offset_y: f32,
    child: Element<'a, Message>,
) -> Element<'a, Message> {
    Element::new(TranslateXY {
        offset_x,
        offset_y,
        child,
    })
}

pub(crate) fn translate_y_public<'a, Message: 'a>(
    offset_y: f32,
    child: Element<'a, Message>,
) -> Element<'a, Message> {
    translate_xy(0.0, offset_y, child)
}

fn translate_y<'a, Message: 'a>(
    offset_y: f32,
    child: Element<'a, Message>,
) -> Element<'a, Message> {
    translate_xy(0.0, offset_y, child)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum RowDragMode {
    #[default]
    None,
    Pending,
    Swipe,
    Reorder,
}

#[derive(Debug, Default)]
struct QueueRowGestureState {
    press_win: Option<Point>,
    press_epoch: u64,
    in_handle: bool,
    in_artist: bool,
    artist_hovered: bool,
    last_dx: f32,
    mode: RowDragMode,
}

struct QueueRowGestureProgram {
    idx: usize,
    track: Track,
    is_current: bool,
    can_reorder: bool,
    drag_active: bool,
}

impl QueueRowGestureProgram {
    fn artist_rect(&self, bounds: Rectangle) -> Option<Rectangle> {
        if self.track.artist.trim().is_empty()
            || self
                .track
                .artist
                .trim()
                .eq_ignore_ascii_case("Unknown Artist")
        {
            return None;
        }
        let badge_w = if self.track.explicit { 19.0 } else { 0.0 };
        let start_x = 70.0 + badge_w;
        let max_right = (bounds.width - 56.0).max(start_x);
        let rect = artist_text_hit_rect(&self.track.artist, 12.0, start_x, max_right, 36.5, 16.0);
        (rect.width > 2.0).then_some(rect)
    }
}

impl canvas::Program<Message> for QueueRowGestureProgram {
    type State = QueueRowGestureState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        if state.press_win.is_some() && super::should_abort_orphaned_drag(state.press_epoch, event)
        {
            let mode = state.mode;
            let dx = cursor
                .position()
                .and_then(|w| state.press_win.map(|s| w.x - s.x))
                .unwrap_or(state.last_dx);
            state.press_win = None;
            state.in_handle = false;
            state.in_artist = false;
            state.last_dx = 0.0;
            state.mode = RowDragMode::None;
            return match mode {
                RowDragMode::Swipe => Some(Action::publish(Message::QueueItemSwipeEnd {
                    idx: self.idx,
                    dx,
                })),
                RowDragMode::Reorder => Some(Action::publish(Message::QueueItemDragEnd)),
                RowDragMode::Pending | RowDragMode::None => None,
            };
        }
        if !self.drag_active && state.mode == RowDragMode::Reorder {
            if state.press_win.is_some() {
                state.mode = RowDragMode::Swipe;
            } else {
                state.mode = RowDragMode::None;
                state.press_win = None;
            }
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if cursor.is_over(bounds) {
                    return Some(
                        Action::publish(Message::OpenContextMenuAtPointer(ActiveModal::TrackMenu(
                            self.track.clone(),
                        )))
                        .and_capture(),
                    );
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(local) = cursor.position_in(bounds)
                    && let Some(win) = cursor.position()
                {
                    state.press_win = Some(win);
                    state.press_epoch = super::left_mouse_release_epoch();
                    state.last_dx = 0.0;
                    state.in_handle = !self.is_current && local.x >= bounds.width - 52.0;
                    state.in_artist = !state.in_handle
                        && self.artist_rect(bounds).is_some_and(|r| r.contains(local));
                    if self.can_reorder && state.in_handle {
                        state.mode = RowDragMode::Reorder;
                        return Some(
                            Action::publish(Message::QueueItemDragStart {
                                idx: self.idx,
                                row_win_y: bounds.y,
                                press_win_y: win.y,
                            })
                            .and_capture(),
                        );
                    }
                    state.mode = RowDragMode::Pending;
                    return Some(Action::request_redraw().and_capture());
                }
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered_now = state.mode == RowDragMode::None
                    && cursor
                        .position_in(bounds)
                        .and_then(|local| self.artist_rect(bounds).map(|r| r.contains(local)))
                        .unwrap_or(false);
                let hover_changed = hovered_now != state.artist_hovered;
                state.artist_hovered = hovered_now;

                let Some(start) = state.press_win else {
                    return hover_changed.then(Action::request_redraw);
                };
                let Some(win) = cursor.position() else {
                    return hover_changed.then(Action::request_redraw);
                };
                let dx = win.x - start.x;
                let dy = win.y - start.y;
                if state.mode == RowDragMode::Pending && (dx.abs() >= 6.0 || dy.abs() >= 4.0) {
                    if !self.is_current && dx.abs() > dy.abs() && dx.abs() >= 6.0 {
                        state.mode = RowDragMode::Swipe;
                    } else if !self.is_current
                        && state.in_handle
                        && dy.abs() >= 4.0
                        && dy.abs() >= dx.abs()
                    {
                        state.mode = RowDragMode::Reorder;
                        return Some(
                            Action::publish(Message::QueueItemDragStart {
                                idx: self.idx,
                                row_win_y: bounds.y,
                                press_win_y: win.y,
                            })
                            .and_capture(),
                        );
                    } else if (dx.abs() + dy.abs()) >= 8.0 {
                        state.press_win = None;
                        state.mode = RowDragMode::None;
                        return None;
                    }
                }
                match state.mode {
                    RowDragMode::Swipe => {
                        state.last_dx = dx;
                        Some(
                            Action::publish(Message::QueueItemSwipe { idx: self.idx, dx })
                                .and_capture(),
                        )
                    }
                    RowDragMode::Reorder => Some(Action::capture()),
                    RowDragMode::Pending | RowDragMode::None => Some(Action::capture()),
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.artist_hovered {
                    state.artist_hovered = false;
                    return Some(Action::request_redraw());
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let mode = state.mode;
                let press_start = state.press_win;
                let dx = cursor
                    .position()
                    .and_then(|w| press_start.map(|s| w.x - s.x))
                    .unwrap_or(state.last_dx);
                let in_artist = state.in_artist;
                state.press_win = None;
                state.in_handle = false;
                state.in_artist = false;
                state.last_dx = 0.0;
                state.mode = RowDragMode::None;
                match mode {
                    RowDragMode::Swipe => Some(
                        Action::publish(Message::QueueItemSwipeEnd { idx: self.idx, dx })
                            .and_capture(),
                    ),
                    RowDragMode::Reorder => {
                        Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                    }
                    RowDragMode::Pending => {
                        if let Some(start) = press_start
                            && let Some(win) = cursor.position()
                            && cursor.is_over(bounds)
                            && (win.x - start.x).abs() < 8.0
                            && (win.y - start.y).abs() < 8.0
                        {
                            if in_artist {
                                Some(
                                    Action::publish(Message::OpenTrackArtist(self.track.clone()))
                                        .and_capture(),
                                )
                            } else {
                                Some(
                                    Action::publish(Message::PlayQueueIndex(self.idx))
                                        .and_capture(),
                                )
                            }
                        } else {
                            None
                        }
                    }
                    RowDragMode::None => None,
                }
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if let Some(local) = cursor.position_in(bounds) {
                    state.press_win = Some(*position);
                    state.press_epoch = super::left_mouse_release_epoch();
                    state.last_dx = 0.0;
                    state.in_handle = !self.is_current && local.x >= bounds.width - 52.0;
                    state.in_artist = !state.in_handle
                        && self.artist_rect(bounds).is_some_and(|r| r.contains(local));
                    if self.can_reorder && state.in_handle {
                        state.mode = RowDragMode::Reorder;
                        let row_win_y = position.y - local.y;
                        return Some(
                            Action::publish(Message::QueueItemDragStart {
                                idx: self.idx,
                                row_win_y,
                                press_win_y: position.y,
                            })
                            .and_capture(),
                        );
                    }
                    state.mode = RowDragMode::Pending;
                    return Some(Action::request_redraw().and_capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                let start = state.press_win?;
                let dx = position.x - start.x;
                let dy = position.y - start.y;
                if state.mode == RowDragMode::Pending && (dx.abs() >= 6.0 || dy.abs() >= 4.0) {
                    if !self.is_current && dx.abs() > dy.abs() && dx.abs() >= 6.0 {
                        state.mode = RowDragMode::Swipe;
                    } else if !self.is_current
                        && state.in_handle
                        && dy.abs() >= 4.0
                        && dy.abs() >= dx.abs()
                    {
                        state.mode = RowDragMode::Reorder;
                        let row_win_y = cursor
                            .position_in(bounds)
                            .map_or(bounds.y, |l| position.y - l.y);
                        return Some(
                            Action::publish(Message::QueueItemDragStart {
                                idx: self.idx,
                                row_win_y,
                                press_win_y: position.y,
                            })
                            .and_capture(),
                        );
                    } else if (dx.abs() + dy.abs()) >= 8.0 {
                        state.press_win = None;
                        state.mode = RowDragMode::None;
                        return None;
                    }
                }
                match state.mode {
                    RowDragMode::Swipe => {
                        state.last_dx = dx;
                        Some(
                            Action::publish(Message::QueueItemSwipe { idx: self.idx, dx })
                                .and_capture(),
                        )
                    }
                    RowDragMode::Reorder => Some(Action::capture()),
                    RowDragMode::Pending | RowDragMode::None => Some(Action::capture()),
                }
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. }) => {
                let mode = state.mode;
                let press_start = state.press_win;
                let dx = press_start.map_or(state.last_dx, |s| position.x - s.x);
                let in_artist = state.in_artist;
                state.press_win = None;
                state.in_handle = false;
                state.in_artist = false;
                state.last_dx = 0.0;
                state.mode = RowDragMode::None;
                match mode {
                    RowDragMode::Swipe => Some(
                        Action::publish(Message::QueueItemSwipeEnd { idx: self.idx, dx })
                            .and_capture(),
                    ),
                    RowDragMode::Reorder => {
                        Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                    }
                    RowDragMode::Pending => {
                        if let Some(start) = press_start
                            && (position.x - start.x).abs() < 12.0
                            && (position.y - start.y).abs() < 12.0
                        {
                            if in_artist {
                                Some(
                                    Action::publish(Message::OpenTrackArtist(self.track.clone()))
                                        .and_capture(),
                                )
                            } else {
                                Some(
                                    Action::publish(Message::PlayQueueIndex(self.idx))
                                        .and_capture(),
                                )
                            }
                        } else {
                            None
                        }
                    }
                    RowDragMode::None => None,
                }
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                let mode = state.mode;
                let dx = state.last_dx;
                state.press_win = None;
                state.in_handle = false;
                state.in_artist = false;
                state.last_dx = 0.0;
                state.mode = RowDragMode::None;
                match mode {
                    RowDragMode::Swipe => Some(
                        Action::publish(Message::QueueItemSwipeEnd { idx: self.idx, dx })
                            .and_capture(),
                    ),
                    RowDragMode::Reorder => {
                        Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                    }
                    RowDragMode::Pending | RowDragMode::None => None,
                }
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
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        if matches!(state.mode, RowDragMode::None | RowDragMode::Pending)
            && let Some(local) = cursor.position_in(bounds)
            && let Some(rect) = self.artist_rect(bounds)
            && rect.contains(local)
        {
            let uy = (rect.y + rect.height - 1.5).min(bounds.height - 2.0);
            frame.fill_rectangle(
                Point::new(rect.x, uy),
                Size::new(rect.width, 1.15),
                Color::from_rgba(1.0, 1.0, 1.0, 0.65),
            );
        }
        vec![frame.into_geometry()]
    }
}

pub(crate) fn queue_visible_window(total: usize, scroll_y: f32, viewport_h: f32) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    let first = ((scroll_y / 72.0).floor().max(0.0) as usize)
        .saturating_sub(4)
        .min(total);
    let visible_rows = ((viewport_h.max(600.0) / 72.0).ceil() as usize) + 10;
    let end = (first + visible_rows).min(total);
    (first, end)
}

pub fn view_queue_panel_width_side<'a>(
    app: &'a RecordLabsApp,
    width: f32,
    on_right: bool,
) -> Element<'a, Message> {
    #[derive(Debug, Default)]
    struct QueueDragCaptureState {
        origin_win_x: Option<f32>,
        origin_win_y: Option<f32>,
        committed_y: bool,
    }

    struct QueueDragCaptureProgram {
        drag_idx: Option<usize>,
    }

    impl canvas::Program<Message> for QueueDragCaptureProgram {
        type State = QueueDragCaptureState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            let Some(idx) = self.drag_idx else {
                *state = QueueDragCaptureState::default();
                return None;
            };
            if matches!(event, Event::Window(iced::window::Event::Unfocused))
                || (rl_platform::is_primary_mouse_button_physically_down() == Some(false)
                    && matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. })))
            {
                *state = QueueDragCaptureState::default();
                return Some(Action::publish(Message::QueueItemDragEnd));
            }
            match event {
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if let Some(win) = cursor.position() {
                        let ox = *state.origin_win_x.get_or_insert(win.x);
                        let oy = *state.origin_win_y.get_or_insert(win.y);
                        let dx = win.x - ox;
                        let dy = win.y - oy;
                        if !state.committed_y && dy.abs() >= 8.0 && dy.abs() >= dx.abs() {
                            state.committed_y = true;
                        } else if !state.committed_y
                            && dx.abs() >= 8.0
                            && dx.abs() > dy.abs() * 1.25
                        {
                            *state = QueueDragCaptureState::default();
                            return Some(
                                Action::publish(Message::QueueItemSwipe { idx, dx }).and_capture(),
                            );
                        }
                        return Some(
                            Action::publish(Message::QueueItemDragMove {
                                cur_win_y: win.y,
                                list_top_y: bounds.y,
                            })
                            .and_capture(),
                        );
                    }
                    Some(Action::capture())
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    *state = QueueDragCaptureState::default();
                    Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    let ox = *state.origin_win_x.get_or_insert(position.x);
                    let oy = *state.origin_win_y.get_or_insert(position.y);
                    let dx = position.x - ox;
                    let dy = position.y - oy;
                    if !state.committed_y && dy.abs() >= 8.0 && dy.abs() >= dx.abs() {
                        state.committed_y = true;
                    } else if !state.committed_y && dx.abs() >= 8.0 && dx.abs() > dy.abs() * 1.25 {
                        *state = QueueDragCaptureState::default();
                        return Some(
                            Action::publish(Message::QueueItemSwipe { idx, dx }).and_capture(),
                        );
                    }
                    Some(
                        Action::publish(Message::QueueItemDragMove {
                            cur_win_y: position.y,
                            list_top_y: bounds.y,
                        })
                        .and_capture(),
                    )
                }
                Event::Touch(
                    iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
                ) => {
                    *state = QueueDragCaptureState::default();
                    Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                }
                _ => None,
            }
        }

        fn mouse_interaction(
            &self,
            _state: &Self::State,
            _bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> mouse::Interaction {
            mouse::Interaction::default()
        }

        fn draw(
            &self,
            _state: &Self::State,
            renderer: &iced::Renderer,
            _theme: &iced::Theme,
            bounds: Rectangle,
            _cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            vec![Frame::new(renderer, bounds.size()).into_geometry()]
        }
    }

    #[derive(Debug, Default)]
    struct QueueResizeHandleState {
        dragging: bool,
        last_win_x: f32,
    }

    struct QueueResizeHandleProgram {
        on_right: bool,
    }

    impl canvas::Program<Message> for QueueResizeHandleProgram {
        type State = QueueResizeHandleState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                    if cursor.is_over(bounds)
                        && let Some(win) = cursor.position()
                    {
                        state.dragging = true;
                        state.last_win_x = win.x;
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if state.dragging
                        && let Some(win) = cursor.position()
                    {
                        let raw_dx = win.x - state.last_win_x;
                        state.last_win_x = win.x;
                        let delta = if self.on_right { -raw_dx } else { raw_dx };
                        if delta.abs() > 0.1 {
                            return Some(
                                Action::publish(Message::ResizeQueuePanel(delta)).and_capture(),
                            );
                        }
                        return Some(Action::capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    if state.dragging {
                        state.dragging = false;
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                    if bounds.contains(*position) {
                        state.dragging = true;
                        state.last_win_x = position.x;
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    if state.dragging {
                        let raw_dx = position.x - state.last_win_x;
                        state.last_win_x = position.x;
                        let delta = if self.on_right { -raw_dx } else { raw_dx };
                        if delta.abs() > 0.1 {
                            return Some(
                                Action::publish(Message::ResizeQueuePanel(delta)).and_capture(),
                            );
                        }
                        return Some(Action::capture());
                    }
                    None
                }
                Event::Touch(
                    iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
                ) => {
                    if state.dragging {
                        state.dragging = false;
                        return Some(Action::request_redraw().and_capture());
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
            if state.dragging || cursor.is_over(bounds) {
                mouse::Interaction::ResizingHorizontally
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
            cursor: mouse::Cursor,
        ) -> Vec<Geometry> {
            let mut frame = Frame::new(renderer, bounds.size());
            let active = state.dragging || cursor.is_over(bounds);
            let alpha = if active { 0.60 } else { 0.20 };
            let pill_w = 4.0;
            let pill_h = 44.0;
            let x = (bounds.width - pill_w) * 0.5;
            let y = (bounds.height - pill_h) * 0.5;
            frame.fill(
                &Path::rounded_rectangle(Point::new(x, y), Size::new(pill_w, pill_h), 2.0.into()),
                Color::from_rgba(1.0, 1.0, 1.0, alpha),
            );
            vec![frame.into_geometry()]
        }
    }

    let panel_visual_w = if on_right {
        width.max(1.0)
    } else {
        (width - 8.0).max(1.0)
    };
    let q_tint = app.queue_tint();
    let palette_mix =
        rl_core::color::mix_ambient_palettes(&app.palette_from, &app.palette_to, app.palette_blend);
    let flat_t = if on_right {
        app.browse_queue_flat_t()
    } else {
        app.flat_theme_t()
    };
    let accent_strength = (1.0 - flat_t).clamp(0.0, 1.0);
    let accent = app.effective_accent();
    let q_active = !app.queue_drawer_history_tab;
    let h_active = app.queue_drawer_history_tab;
    let tab_switcher = row![
        button(
            text("Queue")
                .font(FONT_SEMIBOLD)
                .size(13)
                .color(if q_active {
                    Color::from_rgb(0.06, 0.06, 0.07)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.80)
                }),
        )
        .padding([6, 12])
        .style(move |_, s| theme::chip_btn_style(q_active, s))
        .on_press(Message::SetQueueDrawerHistoryTab(false)),
        button(
            text("History")
                .font(FONT_SEMIBOLD)
                .size(13)
                .color(if h_active {
                    Color::from_rgb(0.06, 0.06, 0.07)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.80)
                }),
        )
        .padding([6, 12])
        .style(move |_, s| theme::chip_btn_style(h_active, s))
        .on_press(Message::SetQueueDrawerHistoryTab(true)),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    let close_btn = button(icon_svg(Icon::Close, 20.0, Color::WHITE))
        .padding(6)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::ToggleQueuePanel);

    let header: Element<'_, Message> = if on_right {
        row![close_btn, tab_switcher, Space::new().width(Length::Fill)]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    } else {
        row![tab_switcher, Space::new().width(Length::Fill), close_btn]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    };

    if app.queue_drawer_history_tab {
        let snap = app.library.snapshot();
        let recents: Vec<Track> = snap.history.iter().take(60).cloned().collect();
        let mut hist_col = Column::new().spacing(6);
        if recents.is_empty() {
            hist_col = hist_col.push(
                container(
                    text("No recently played tracks yet")
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                )
                .padding([20, 12]),
            );
        } else {
            hist_col = hist_col.push(
                row![
                    text(format!("{} recently played", recents.len()))
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY)
                        .width(Length::Fill),
                    button(text("Clear").font(FONT_SEMIBOLD).size(12).color(LIKE_RED),)
                        .padding([4, 10])
                        .style(|_, s| theme::glass_pill_btn(false, Some(LIKE_RED), s))
                        .on_press(Message::ClearRecentlyPlayed),
                ]
                .padding([2, 6])
                .align_y(Alignment::Center),
            );
            for (idx, t) in recents.iter().enumerate() {
                let title_str = clip_display_cols(&t.title, 30);
                let artist_str = clip_display_cols(&t.artist, 28);
                let art = artwork_box(app, t.artwork_url.as_deref(), 44.0, 8.0, Icon::AudioFile);
                let ctx_tracks = recents.clone();
                hist_col = hist_col.push(super::views_browse::right_click_menu(
                    button(
                        row![
                            art,
                            column![
                                text(title_str)
                                    .font(FONT_SEMIBOLD)
                                    .size(13)
                                    .wrapping(text::Wrapping::None)
                                    .color(TEXT_PRIMARY),
                                clickable_artist_text(
                                    artist_str,
                                    Some(t.clone()),
                                    11.5,
                                    TEXT_SECONDARY,
                                ),
                            ]
                            .spacing(2)
                            .width(Length::Fill),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([6, 8])
                    .width(Length::Fill)
                    .style(|_, s| theme::row_btn_style(false, s))
                    .on_press(Message::PlayQueueList(ctx_tracks, idx)),
                    ActiveModal::TrackMenu(t.clone()),
                ));
            }
        }
        let list_area = super::views_browse::vertical_drag_scrollable_ex(
            scrollable(
                container(hist_col)
                    .width(Length::Fill)
                    .padding(theme::pad4(0.0, 10.0, 0.0, 0.0)),
            )
            .height(Length::Fill)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(5)
                    .scroller_width(5)
                    .margin(3)
                    .spacing(4),
            ))
            .style(theme::queue_scrollbar_style),
            None,
            14.0,
        );

        let handle_strip = Canvas::new(QueueResizeHandleProgram { on_right })
            .width(Length::Fixed(14.0))
            .height(Length::Fill);
        let panel_body = column![header, list_area]
            .spacing(12)
            .padding(theme::pad4(14.0, 2.0, 14.0, 14.0))
            .width(Length::Fill)
            .height(Length::Fill);
        let panel_row: Element<'_, Message> = if on_right {
            row![handle_strip, panel_body]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            row![panel_body, handle_strip]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        return container(panel_row)
            .width(Length::Fixed(panel_visual_w))
            .height(Length::Fill)
            .clip(true)
            .style(move |_| theme::queue_drawer_tinted_style(q_tint))
            .into();
    }

    let cur_scroll_y = if on_right {
        app.browse_queue_scroll_y
    } else {
        app.player_queue_scroll_y
    };
    let viewport_h = if on_right {
        app.browse_queue_viewport_h
    } else {
        app.player_queue_viewport_h
    };
    let (first_vis, vis_end) = queue_visible_window(app.queue.len(), cur_scroll_y, viewport_h);

    let drag_active = app.queue_drag.is_some();
    let mut list_col = Column::new().spacing(4);
    if first_vis > 0 {
        let top_h = (first_vis as f32) * 72.0 - 4.0;
        if top_h > 0.5 {
            list_col = list_col.push(
                Space::new()
                    .width(Length::Fill)
                    .height(Length::Fixed(top_h)),
            );
        }
    }
    for idx in first_vis..vis_end {
        let track = &app.queue[idx];
        let is_current = idx == app.queue_index;
        let is_floating = app.queue_drag.is_some_and(|d| d.idx == idx);
        let swipe_dx = app
            .queue_swipe_row
            .and_then(|(si, dx)| if si == idx { Some(dx) } else { None })
            .unwrap_or(0.0);

        let row_inner: Element<'_, Message> = if is_floating {
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(68.0))
                .into()
        } else {
            queue_row_card(app, track, is_current, swipe_dx, false, panel_visual_w)
        };

        let can_reorder = idx > app.queue_index;
        let row_widget: Element<'_, Message> = stack![
            translate_xy(swipe_dx, 0.0, row_inner),
            Canvas::new(QueueRowGestureProgram {
                idx,
                track: track.clone(),
                is_current,
                can_reorder,
                drag_active,
            })
            .width(Length::Fill)
            .height(Length::Fixed(68.0)),
        ]
        .into();

        let row_offset_y = queue_row_key_at(&app.queue, idx)
            .and_then(|k| app.queue_row_offsets.get(&k))
            .map(|s| s.offset_y)
            .unwrap_or(0.0);
        list_col = list_col.push(translate_y(row_offset_y, row_widget));
    }

    if app.queue.len() <= 1
        && let Some(ref cur) = app.current_track
    {
        list_col = list_col.push(
            container(
                button(
                    row![
                        icon_svg(Icon::Radio, 14.0, TEXT_PRIMARY),
                        text("Load Radio Queue")
                            .font(FONT_MEDIUM)
                            .size(12)
                            .color(TEXT_PRIMARY),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([7, 14])
                .style(move |_, s| theme::glass_pill_btn(false, Some(accent), s))
                .on_press(Message::StartRadio(cur.clone())),
            )
            .padding(theme::pad4(10.0, 0.0, 4.0, 0.0)),
        );
    }

    let bottom_rows = app.queue.len().saturating_sub(vis_end);
    let rendered_any = vis_end > first_vis;
    let bottom_spacer_h = if bottom_rows > 0 {
        (bottom_rows as f32) * 72.0 - if rendered_any { 4.0 } else { 0.0 } + 12.0
    } else if !app.queue.is_empty() {
        12.0
    } else {
        0.0
    };
    if bottom_spacer_h > 1.0 {
        list_col = list_col.push(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(bottom_spacer_h)),
        );
    }

    let ghost_layer: Element<'_, Message> = if let Some(drag) = app.queue_drag
        && let Some(track) = app.queue.get(drag.idx)
    {
        let min_top = ((app.queue_index as f32 + 1.0) * 72.0 - cur_scroll_y).max(0.0);
        let ghost_top = drag.ghost_top.max(min_top);
        container(
            column![
                Space::new()
                    .width(Length::Fill)
                    .height(Length::Fixed(ghost_top)),
                queue_row_card(app, track, false, 0.0, true, panel_visual_w),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .padding(theme::pad4(0.0, 22.0, 0.0, 0.0))
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into()
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let scroll_id = if on_right {
        browse_queue_scroll_id()
    } else {
        player_queue_scroll_id()
    };

    let lock_y = (app.queue_index as f32) * 72.0;
    let desktop_scroller = scrollable(
        container(list_col)
            .width(Length::Fill)
            .padding(theme::pad4(0.0, 10.0, 0.0, 0.0)),
    )
    .id(scroll_id)
    .height(Length::Fill)
    .direction(scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(5)
            .scroller_width(5)
            .margin(3)
            .spacing(4),
    ))
    .on_scroll(move |vp| Message::QueueScrolled {
        on_right,
        y: vp.absolute_offset().y,
        viewport_h: vp.bounds().height,
    })
    .style(theme::queue_scrollbar_style);

    let locked_desktop_scroller =
        super::views_browse::queue_scroll_lock_scrollable(desktop_scroller, cur_scroll_y, lock_y);

    let list_area = stack![
        super::views_browse::vertical_drag_scrollable_ex(locked_desktop_scroller, None, 56.0),
        ghost_layer,
        Canvas::new(QueueDragCaptureProgram {
            drag_idx: app.queue_drag.map(|d| d.idx),
        })
        .width(Length::Fill)
        .height(Length::Fill),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let handle_strip = Canvas::new(QueueResizeHandleProgram { on_right })
        .width(Length::Fixed(14.0))
        .height(Length::Fill);

    let panel_body = column![header, list_area]
        .spacing(12)
        .padding(theme::pad4(14.0, 2.0, 14.0, 14.0))
        .width(Length::Fill)
        .height(Length::Fill);

    let panel_row: Element<'_, Message> = if on_right {
        row![handle_strip, panel_body]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        row![panel_body, handle_strip]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    };

    let blur_handle = if accent_strength > 0.005 {
        app.current_queue_blur_handle()
    } else {
        None
    };
    let has_blur_img = blur_handle.is_some();
    let queue_content: Element<'_, Message> = if let Some(bh) = blur_handle {
        stack![
            image(bh)
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Fill)
                .border_radius(24.0)
                .opacity(0.42_f32 * accent_strength),
            panel_row,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        panel_row
    };

    container(queue_content)
        .width(Length::Fixed(panel_visual_w))
        .height(Length::Fill)
        .clip(true)
        .style(move |t| {
            if has_blur_img {
                theme::queue_drawer_glass_style(t)
            } else if on_right {
                theme::queue_drawer_tinted_style(q_tint)
            } else {
                theme::queue_drawer_ambient_style_blended(&palette_mix, flat_t)
            }
        })
        .into()
}

pub(crate) fn artist_text_hit_rect(
    artist: &str,
    font_size: f32,
    start_x: f32,
    max_right_x: f32,
    top_y: f32,
    height: f32,
) -> Rectangle {
    let est_w: f32 = artist
        .chars()
        .map(|ch| {
            if ch.is_ascii() {
                font_size * 0.56
            } else {
                font_size * 0.98
            }
        })
        .sum();
    let max_w = (max_right_x - start_x).max(0.0);
    Rectangle {
        x: start_x,
        y: top_y,
        width: est_w.min(max_w),
        height,
    }
}

#[derive(Debug, Default)]
struct HoverLinkState {
    hovered: bool,
    pressed: bool,
}

struct HoverUnderlineLink<'a> {
    child: Element<'a, Message>,
    underline_color: Color,
    on_press: Message,
}

impl Widget<Message, iced::Theme, iced::Renderer> for HoverUnderlineLink<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HoverLinkState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HoverLinkState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.child
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.child
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let st = tree.state.downcast_mut::<HoverLinkState>();
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let over = cursor.is_over(bounds);
                if over != st.hovered {
                    st.hovered = over;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if st.hovered || st.pressed {
                    st.hovered = false;
                    st.pressed = false;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if cursor.is_over(bounds) {
                    st.pressed = true;
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if st.pressed => {
                st.pressed = false;
                if cursor.is_over(bounds) {
                    shell.publish(self.on_press.clone());
                }
                shell.capture_event();
                shell.request_redraw();
                return;
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    st.pressed = true;
                    st.hovered = true;
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. }) if st.pressed => {
                st.pressed = false;
                st.hovered = false;
                if bounds.contains(*position) {
                    shell.publish(self.on_press.clone());
                }
                shell.capture_event();
                shell.request_redraw();
                return;
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) if st.pressed => {
                st.pressed = false;
                st.hovered = false;
                shell.capture_event();
                shell.request_redraw();
                return;
            }
            _ => {}
        }
        self.child.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        self.child.as_widget().draw(
            &_tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        let bounds = layout.bounds();
        if cursor.is_over(bounds) && bounds.width > 1.0 && self.underline_color.a > 0.01 {
            renderer.fill_quad(
                adv_renderer::Quad {
                    bounds: Rectangle {
                        x: bounds.x,
                        y: (bounds.y + bounds.height - 1.5).max(bounds.y),
                        width: bounds.width,
                        height: 1.25,
                    },
                    border: Border::default(),
                    shadow: Shadow::default(),
                    snap: true,
                },
                Background::Color(self.underline_color),
            );
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.child.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

pub fn clickable_link_wrapper_colored<'a>(
    child: impl Into<Element<'a, Message>>,
    underline_color: Color,
    msg: Message,
) -> Element<'a, Message> {
    Element::new(HoverUnderlineLink {
        child: child.into(),
        underline_color,
        on_press: msg,
    })
}

pub fn clickable_link_wrapper<'a>(
    child: impl Into<Element<'a, Message>>,
    msg: Message,
) -> Element<'a, Message> {
    clickable_link_wrapper_colored(child, Color::from_rgba(1.0, 1.0, 1.0, 0.80), msg)
}

pub fn clickable_artist_text<'a>(
    label: impl Into<String>,
    track: Option<Track>,
    font_size: f32,
    color: Color,
) -> Element<'a, Message> {
    let display = label.into();
    let artist_candidate = track
        .as_ref()
        .map(|t| t.artist.as_str())
        .filter(|s| !rl_jvm::is_blank(s))
        .unwrap_or(display.as_str());
    let clean_artist: String = artist_candidate
        .split(['•', '·'])
        .next()
        .map(rl_jvm::trim)
        .unwrap_or("")
        .to_string();
    if rl_jvm::is_blank(&clean_artist) || clean_artist.eq_ignore_ascii_case("Unknown Artist") {
        return text(display)
            .font(FONT_REGULAR)
            .size(font_size)
            .wrapping(text::Wrapping::None)
            .color(color)
            .into();
    }
    let resolved_track = match track {
        Some(mut t) => {
            t.artist = clean_artist;
            t
        }
        None => Track {
            artist: clean_artist,
            ..Track::default()
        },
    };
    clickable_link_wrapper_colored(
        text(display)
            .font(FONT_REGULAR)
            .size(font_size)
            .wrapping(text::Wrapping::None)
            .color(color),
        color,
        Message::OpenTrackArtist(resolved_track),
    )
}

#[inline]
fn collapsed_height(intrinsic_h: f32, factor: f32) -> f32 {
    let f = factor.clamp(0.0, 1.0);
    if f <= 0.005 {
        0.0
    } else if f >= 0.999 {
        intrinsic_h.max(0.0)
    } else {
        (intrinsic_h.max(0.0) * f).round()
    }
}

struct AnimatedCollapseY<'a, Message> {
    factor: f32,
    child: Element<'a, Message>,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for AnimatedCollapseY<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.child.as_widget().size().width, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let max_w = limits.max().width;
        let max_h = limits.max().height.max(600.0);
        let child_limits = layout::Limits::new(Size::ZERO, Size::new(max_w, max_h));
        let child_node =
            self.child
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, &child_limits);
        let intrinsic = child_node.size();
        let h = collapsed_height(intrinsic.height, self.factor);
        layout::Node::with_children(Size::new(intrinsic.width, h), vec![child_node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        if self.factor <= 0.05 {
            return;
        }
        let child_layout = layout.children().next().unwrap_or(layout);
        self.child.as_widget_mut().operate(
            &mut tree.children[0],
            child_layout,
            renderer,
            operation,
        );
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if self.factor <= 0.05 {
            return;
        }
        let child_layout = layout.children().next().unwrap_or(layout);
        self.child.as_widget_mut().update(
            &mut tree.children[0],
            event,
            child_layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.factor <= 0.05 {
            return mouse::Interaction::default();
        }
        let child_layout = layout.children().next().unwrap_or(layout);
        self.child.as_widget().mouse_interaction(
            &tree.children[0],
            child_layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let f = self.factor.clamp(0.0, 1.0);
        if f <= 0.005 {
            return;
        }
        let child_layout = layout.children().next().unwrap_or(layout);
        if f >= 0.999 {
            self.child.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                child_layout,
                cursor,
                viewport,
            );
            return;
        }
        let Some(clip) = layout.bounds().intersection(viewport) else {
            return;
        };
        if clip.width <= 0.5 || clip.height <= 0.5 {
            return;
        }
        use iced::advanced::Renderer as _;
        renderer.with_layer(clip, |r| {
            self.child.as_widget().draw(
                &tree.children[0],
                r,
                theme,
                style,
                child_layout,
                cursor,
                &clip,
            );
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        if self.factor <= 0.05 {
            return None;
        }
        let child_layout = layout.children().next().unwrap_or(layout);
        self.child.as_widget_mut().overlay(
            &mut tree.children[0],
            child_layout,
            renderer,
            viewport,
            translation,
        )
    }
}

/// Collapses/expands `child` smoothly between `0.0` and `1.0` using its exact measured
/// intrinsic height so reaching `1.0` never jumps or overshoots.
pub(crate) fn animated_collapse_y<'a, Message: 'a>(
    factor: f32,
    child: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    Element::new(AnimatedCollapseY {
        factor: factor.clamp(0.0, 1.0),
        child: child.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::{
        BouncyScaleState, QueueRowGestureProgram, QueueRowGestureState, RowDragMode,
        collapsed_height, header_right_clearance, queue_visible_window,
    };
    use iced::widget::canvas::Program;
    use iced::{Event, Point, Rectangle, mouse};
    use rl_core::models::Track;

    fn sample_queue_track() -> Track {
        Track {
            id: "song-1".into(),
            title: "Sports car".into(),
            artist: "Tate McRae".into(),
            album: String::new(),
            streams: String::new(),
            artwork_url: None,
            duration_ms: 166_000,
            explicit: false,
            music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()),
            is_official: true,
            local_path: None,
        }
    }

    #[test]
    fn queue_row_click_still_plays_and_opens_artist_when_global_release_runs_first() {
        let track = sample_queue_track();
        let prog = QueueRowGestureProgram {
            idx: 3,
            track: track.clone(),
            is_current: false,
            can_reorder: true,
            drag_active: false,
        };
        let bounds = Rectangle::new(Point::new(10.0, 20.0), iced::Size::new(320.0, 56.0));
        let title_pos = Point::new(bounds.x + 80.0, bounds.y + 16.0);
        let artist_local = prog.artist_rect(bounds).expect("artist rect");
        let artist_pos = Point::new(
            bounds.x + artist_local.x + artist_local.width * 0.5,
            bounds.y + artist_local.y + artist_local.height * 0.5,
        );

        let press_ev = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let release_ev = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

        // 1. Clicking song title triggers PlayQueueIndex even though global release increments epoch first
        let mut st = QueueRowGestureState::default();
        super::super::note_global_left_mouse_pressed();
        let _ = prog.update(
            &mut st,
            &press_ev,
            bounds,
            mouse::Cursor::Available(title_pos),
        );
        assert_eq!(st.mode, RowDragMode::Pending);
        super::super::note_global_left_mouse_released();
        let act = prog
            .update(
                &mut st,
                &release_ev,
                bounds,
                mouse::Cursor::Available(title_pos),
            )
            .expect("title click should emit action");
        let (msg, _, _) = act.into_inner();
        assert!(matches!(msg, Some(super::Message::PlayQueueIndex(3))));

        // 1b. RedrawRequested between press and release does NOT abort a fast single-click
        let mut st_redraw = QueueRowGestureState::default();
        super::super::note_global_left_mouse_pressed();
        let _ = prog.update(
            &mut st_redraw,
            &press_ev,
            bounds,
            mouse::Cursor::Available(title_pos),
        );
        let redraw_ev = Event::Window(iced::window::Event::RedrawRequested(
            std::time::Instant::now(),
        ));
        let _ = prog.update(
            &mut st_redraw,
            &redraw_ev,
            bounds,
            mouse::Cursor::Available(title_pos),
        );
        assert_eq!(st_redraw.mode, RowDragMode::Pending);
        super::super::note_global_left_mouse_released();
        let act = prog
            .update(
                &mut st_redraw,
                &release_ev,
                bounds,
                mouse::Cursor::Available(title_pos),
            )
            .expect("single click after redraw should still emit PlayQueueIndex");
        let (msg, _, _) = act.into_inner();
        assert!(matches!(msg, Some(super::Message::PlayQueueIndex(3))));

        // 2. Clicking artist text triggers OpenTrackArtist even though global release increments epoch first
        let mut st_artist = QueueRowGestureState::default();
        super::super::note_global_left_mouse_pressed();
        let _ = prog.update(
            &mut st_artist,
            &press_ev,
            bounds,
            mouse::Cursor::Available(artist_pos),
        );
        assert!(st_artist.in_artist);
        super::super::note_global_left_mouse_released();
        let act = prog
            .update(
                &mut st_artist,
                &release_ev,
                bounds,
                mouse::Cursor::Available(artist_pos),
            )
            .expect("artist click should emit action");
        let (msg, _, _) = act.into_inner();
        assert!(matches!(
            msg,
            Some(super::Message::OpenTrackArtist(ref t)) if t.id == track.id
        ));

        // 3. Orphaned press (e.g. released outside) aborts when CursorMoved sees new epoch
        let mut st_orphan = QueueRowGestureState::default();
        super::super::note_global_left_mouse_pressed();
        let _ = prog.update(
            &mut st_orphan,
            &press_ev,
            bounds,
            mouse::Cursor::Available(title_pos),
        );
        super::super::note_global_left_mouse_released();
        let move_ev = Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(title_pos.x + 2.0, title_pos.y),
        });
        let _ = prog.update(
            &mut st_orphan,
            &move_ev,
            bounds,
            mouse::Cursor::Available(title_pos),
        );
        assert!(st_orphan.press_win.is_none());
        assert_eq!(st_orphan.mode, RowDragMode::None);
    }

    #[test]
    fn animated_collapse_y_scales_height_without_overshoot() {
        let intrinsic = 297.5_f32;
        assert_eq!(collapsed_height(intrinsic, 0.0), 0.0);
        assert_eq!(collapsed_height(intrinsic, 0.004), 0.0);
        let mid = collapsed_height(intrinsic, 0.5);
        assert!((mid - 149.0).abs() <= 0.5);
        assert_eq!(collapsed_height(intrinsic, 1.0), intrinsic);
        assert_eq!(collapsed_height(intrinsic, 1.2), intrinsic);
    }

    #[test]
    fn bouncy_scale_press_sinks_and_release_overshoots_like_kmp() {
        let mut s = BouncyScaleState::default();
        s.press();
        for _ in 0..8 {
            s.step(0.80, 1.0 / 60.0);
        }
        assert!(
            s.scale < 0.86,
            "held press should sink toward 0.80, got {}",
            s.scale
        );

        s.release(0.80);
        let mut saw_overshoot = false;
        for _ in 0..45 {
            s.step(0.80, 1.0 / 60.0);
            if s.scale > 1.015 {
                saw_overshoot = true;
            }
        }
        assert!(
            saw_overshoot,
            "spring release (damping=0.38) must overshoot above 1.0"
        );

        for _ in 0..60 {
            s.step(0.80, 1.0 / 60.0);
        }
        assert!(
            (s.scale - 1.0).abs() < 0.01,
            "must settle at 1.0, got {}",
            s.scale
        );
    }

    #[test]
    fn quick_tap_sinks_before_bouncing_back() {
        let mut s = BouncyScaleState::default();
        s.press();
        s.step(0.80, 1.0 / 120.0);
        s.release(0.80);
        assert!(
            s.tap_pulse_left > 0.05,
            "quick tap above threshold must schedule brief dip pulse"
        );
        let mut min_scale = s.scale;
        for _ in 0..10 {
            s.step(0.80, 1.0 / 60.0);
            min_scale = min_scale.min(s.scale);
        }
        assert!(
            min_scale < 0.96,
            "quick tap must visibly dip, got {min_scale}"
        );
    }

    #[test]
    fn queue_visible_window_preserves_exact_row_y_and_total_height() {
        assert_eq!(queue_visible_window(0, 0.0, 800.0), (0, 0));

        let total = 200usize;
        let vp_h = 720.0_f32;
        let tail = vp_h - 68.0;

        // Top of list
        let (f0, e0) = queue_visible_window(total, 0.0, vp_h);
        assert_eq!(f0, 0);
        assert_eq!(e0, 20);
        let h0 = (e0 as f32) * 72.0 + ((total - e0) as f32) * 72.0 + tail;
        assert!((h0 - ((total as f32) * 72.0 + tail)).abs() < 0.01);

        // Mid-scroll
        let (f1, e1) = queue_visible_window(total, 3600.0, vp_h);
        assert_eq!(f1, 46);
        assert_eq!(e1, 66);
        let top_h1 = (f1 as f32) * 72.0 - 4.0;
        let first_row_y = top_h1 + 4.0;
        assert!((first_row_y - (f1 as f32) * 72.0).abs() < 0.01);
        let h1 = top_h1
            + 4.0
            + ((e1 - f1) as f32) * 68.0
            + ((e1 - f1 - 1) as f32) * 4.0
            + 4.0
            + (((total - e1) as f32) * 72.0 + tail);
        assert!((h1 - ((total as f32) * 72.0 + tail)).abs() < 0.01);

        // Near end
        let (f2, e2) = queue_visible_window(total, 14000.0, vp_h);
        assert_eq!(e2, total);
        let top_h2 = (f2 as f32) * 72.0 - 4.0;
        let h2 =
            top_h2 + 4.0 + ((e2 - f2) as f32) * 68.0 + ((e2 - f2 - 1) as f32) * 4.0 + 4.0 + tail;
        assert!((h2 - ((total as f32) * 72.0 + tail)).abs() < 0.01);
    }

    #[test]
    fn header_right_clearance_prevents_scrollbar_overlap_with_and_without_queue() {
        // Without Queue: scrollbar right edge at win_w - 1, thumb width 5 => thumb x >= win_w - 6;
        // profile button right edge at win_w - header_right_clearance(0.0) = win_w - 18 => 12px gap.
        let closed = header_right_clearance(0.0);
        assert!((closed - 18.0).abs() < 0.01);
        assert!(closed >= 16.0);

        // With Queue open (inset = 320, browse_stack spacing = 4, queue right pad = 12):
        // scrollbar outer edge at win_w - 336 => thumb starts at win_w - 342;
        // header right edge at win_w - header_right_clearance(320.0) = win_w - 354 => 12px gap.
        let open = header_right_clearance(320.0);
        assert!((open - 354.0).abs() < 0.01);
        assert!(open >= 320.0 + 32.0);
    }

    #[test]
    fn compact_dock_chrome_alpha_complements_sheet_card_alpha_without_blank_gap() {
        use super::compact_dock_chrome_alpha;
        assert_eq!(compact_dock_chrome_alpha(false, 0.8), 1.0);
        assert_eq!(compact_dock_chrome_alpha(true, 0.0), 1.0);
        for eff_p in [0.0_f32, 0.03, 0.075, 0.12, 0.15] {
            let card_alpha = (eff_p / 0.15).clamp(0.0, 1.0);
            let dock_alpha = compact_dock_chrome_alpha(true, eff_p);
            assert!(
                (dock_alpha + card_alpha - 1.0).abs() < 1e-5,
                "handoff gap/spike at eff_p={eff_p}: dock={dock_alpha}, card={card_alpha}"
            );
        }
    }

    #[test]
    fn clip_display_cols_handles_ascii_cjk_newlines_and_separators() {
        use super::{clip_display_cols, display_cols};

        assert_eq!(
            clip_display_cols("Taro   Umebayashi\n", 24),
            "Taro Umebayashi"
        );
        assert_eq!(
            clip_display_cols("The Summer Hikaru Died • ", 30),
            "The Summer Hikaru Died •"
        );
        let clipped = clip_display_cols("Artist Name • Very Long Album Title (Deluxe)", 16);
        assert!(clipped.ends_with('…'));
        assert!(display_cols(&clipped) <= 16);
        assert!(!clipped.ends_with("•…"));

        // CJK wide chars count as 2 display columns each.
        assert_eq!(display_cols("空の境界"), 8);
        let cjk = clip_display_cols("空の境界 矛盾螺旋", 9);
        assert!(cjk.ends_with('…'));
        assert!(display_cols(&cjk) <= 9);
    }

    #[test]
    fn dock_z_order_raises_dragged_mini_player_or_navbar() {
        use super::dock_z_order;
        assert_eq!(dock_z_order(0.0, 0.0), [0, 1, 2]);
        assert_eq!(dock_z_order(6.0, 0.0), [1, 2, 0]);
        assert_eq!(dock_z_order(0.0, -6.0), [0, 2, 1]);
        assert_eq!(dock_z_order(4.0, -4.0), [1, 2, 0]);
    }
}
