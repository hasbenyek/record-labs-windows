//! KMP Player & Lyrics Full-Screen Liquid Glass Overlays.
//!
//! Ported verbatim from `Main.kt` (`PlayerPage`, `LandscapeTransportControls`,
//! `LandscapePageCorners`, `DismissPill`, `LyricsPage`, `LyricsControlPanel`,
//! `PortraitSeekBar`, `PortraitVolumeRow`, and LEFT animated Queue drawer).

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer as adv_renderer;
use iced::advanced::widget::Operation;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::border::Radius;
use iced::mouse;
use iced::widget::canvas::{self, Action, Canvas, Event, Frame, Geometry, Path};
use iced::widget::{
    Column, Row, Space, button, column, container, image, mouse_area, row, scrollable, shader,
    slider, stack, text,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Point, Rectangle, Size,
    Vector, keyboard, touch,
};
use rl_core::color::mix_ambient_palettes;

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash as _, Hasher as _};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::chrome::{
    animated_collapse_y, artist_text_hit_rect, artwork_box, artwork_box_alpha,
    artwork_box_alpha_deferred, bouncy_icon_button, bouncy_pill_button, bouncy_play_pause_button,
    clickable_link_wrapper_colored, explicit_badge, marquee_text, view_queue_panel_width_side,
};
use super::lyrics_canvas::{
    DisplayLyricRow, build_lyrics_rows, ease_out_cubic, estimate_char_width, inter_baseline_ratio,
    rasterize_glyph_alpha_bitmap, view_lyrics_canvas_with_alpha_offset,
    view_portrait_lyrics_preview_canvas,
};
use super::state::{ActiveModal, Message, Overlay, RecordLabsApp, RepeatMode};
use crate::icons::{
    FONT_BOLD, FONT_MEDIUM, FONT_REGULAR, FONT_SEMIBOLD, Icon, LYRICS_DISPLAY_BOLD,
    LYRICS_PNG_BYTES, REPEAT_ONE_PNG_BYTES, REPEAT_PNG_BYTES, SHUFFLE_PNG_BYTES, icon_png_tinted,
    icon_svg,
};
use crate::shaders::{AmbientBackground, LiquidGlassMode, liquid_glass};
use crate::theme::{self, TEXT_PRIMARY, TEXT_SECONDARY, format_duration, format_remaining};

struct IdleCursorState {
    last_activity: Instant,
    last_cursor_pos: Option<Point>,
    last_wake_sent: Option<Instant>,
}

impl Default for IdleCursorState {
    fn default() -> Self {
        Self {
            last_activity: Instant::now(),
            last_cursor_pos: None,
            last_wake_sent: None,
        }
    }
}

struct IdleCursorGuard<'a> {
    hide_cursor: bool,
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
}

fn with_idle_cursor_guard<'a>(
    hide_cursor: bool,
    content: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    Element::new(IdleCursorGuard {
        hide_cursor,
        content: content.into(),
    })
}

impl Widget<Message, iced::Theme, iced::Renderer> for IdleCursorGuard<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<IdleCursorState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(IdleCursorState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        if let Some(child_tree) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .layout(child_tree, renderer, limits)
        } else {
            layout::Node::new(Size::ZERO)
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child_tree) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .operate(child_tree, layout, renderer, operation);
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
        let state = tree.state.downcast_mut::<IdleCursorState>();
        let throttle_ok = |st: &IdleCursorState, force: bool| {
            force
                || st
                    .last_wake_sent
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(150))
        };
        match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some(prev) = state.last_cursor_pos {
                    if (position.x - prev.x).hypot(position.y - prev.y) >= 0.5 {
                        state.last_cursor_pos = Some(*position);
                        state.last_activity = Instant::now();
                        if throttle_ok(state, self.hide_cursor) {
                            state.last_wake_sent = Some(Instant::now());
                            shell.publish(Message::GlobalCursorMoved(position.x, position.y));
                        }
                    }
                } else {
                    state.last_cursor_pos = Some(*position);
                }
            }
            Event::Mouse(
                mouse::Event::ButtonPressed(_)
                | mouse::Event::ButtonReleased(_)
                | mouse::Event::WheelScrolled { .. },
            )
            | Event::Touch(
                touch::Event::FingerPressed { .. }
                | touch::Event::FingerMoved { .. }
                | touch::Event::FingerLifted { .. },
            )
            | Event::Keyboard(keyboard::Event::KeyPressed { .. }) => {
                state.last_activity = Instant::now();
                if throttle_ok(state, self.hide_cursor) {
                    state.last_wake_sent = Some(Instant::now());
                    shell.publish(Message::PlayerInteractionWake);
                }
            }
            _ => {}
        }
        if let Some(child_tree) = tree.children.first_mut() {
            self.content.as_widget_mut().update(
                child_tree, event, layout, cursor, renderer, clipboard, shell, viewport,
            );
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
        let state = tree.state.downcast_ref::<IdleCursorState>();
        let recently_active = state.last_activity.elapsed() < Duration::from_secs(3);
        if self.hide_cursor && !recently_active && cursor.is_over(layout.bounds()) {
            return mouse::Interaction::Hidden;
        }
        if let Some(child_tree) = tree.children.first() {
            self.content
                .as_widget()
                .mouse_interaction(child_tree, layout, cursor, viewport, renderer)
        } else {
            mouse::Interaction::default()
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
        if let Some(child_tree) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child_tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            tree.children.first_mut()?,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

#[derive(Debug, Default)]
struct DragBackdropState {
    active: bool,
}

struct DragBackdropProgram;

impl canvas::Program<Message> for DragBackdropProgram {
    type State = DragBackdropState;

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
                    state.active = true;
                    return Some(
                        Action::publish(Message::OverlayDragBegin {
                            start_y: win.y,
                            from_pill: false,
                        })
                        .and_capture(),
                    );
                }
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.active || cursor.is_over(bounds) {
                    return Some(Action::capture());
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_active = state.active;
                state.active = false;
                if was_active || cursor.is_over(bounds) {
                    return Some(Action::capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    state.active = true;
                    return Some(
                        Action::publish(Message::OverlayDragBegin {
                            start_y: position.y,
                            from_pill: false,
                        })
                        .and_capture(),
                    );
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                if state.active || bounds.contains(*position) {
                    return Some(Action::capture());
                }
                None
            }
            Event::Touch(
                iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
            ) => {
                let was_active = state.active;
                state.active = false;
                if was_active {
                    return Some(Action::capture());
                }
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

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::None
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

#[inline]
fn fade_color(c: Color, alpha: f32) -> Color {
    Color {
        a: (c.a * alpha).clamp(0.0, 1.0),
        ..c
    }
}

pub(crate) fn render_player_backdrop<'a>(app: &'a RecordLabsApp) -> Element<'a, Message> {
    render_player_backdrop_styled(app, 0.0, 1.0)
}

pub(crate) fn render_player_backdrop_styled<'a>(
    app: &'a RecordLabsApp,
    corner_radius: f32,
    alpha: f32,
) -> Element<'a, Message> {
    let a = alpha.clamp(0.0, 1.0);
    let flat_t = app.flat_theme_t();
    let solid_bg = || {
        let radius = if corner_radius < 0.0 {
            let r = -corner_radius;
            iced::border::Radius {
                top_left: r,
                top_right: r,
                bottom_right: 0.0,
                bottom_left: 0.0,
            }
        } else {
            iced::border::Radius::from(corner_radius)
        };
        container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(fade_color(theme::current_app_bg(), a))),
                border: Border {
                    radius,
                    ..Default::default()
                },
                ..Default::default()
            })
    };
    if flat_t >= 0.999 {
        solid_bg().into()
    } else if flat_t <= 0.001 {
        // KMP `AmbientArtworkBackground.kt`: AMBIENT_SPREAD = 0.06, AMBIENT_DIM = 0.18
        let palette = mix_ambient_palettes(&app.palette_from, &app.palette_to, app.palette_blend);
        shader(AmbientBackground {
            time_secs: app.ambient_time_secs,
            spread: 0.06,
            dim: 0.18,
            corner_radius,
            alpha: a,
            palette,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        let palette = mix_ambient_palettes(&app.palette_from, &app.palette_to, app.palette_blend);
        let ambient_a = a * (1.0 - flat_t);
        stack![
            solid_bg(),
            shader(AmbientBackground {
                time_secs: app.ambient_time_secs,
                spread: 0.06,
                dim: 0.18,
                corner_radius,
                alpha: ambient_a,
                palette,
            })
            .width(Length::Fill)
            .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

fn themed_slider<'a, F>(
    style_name: &str,
    accent: Color,
    value: f32,
    step: f32,
    on_change: F,
) -> Element<'a, Message>
where
    F: Fn(f32) -> Message + 'a,
{
    if style_name == "modern" {
        slider(0.0..=1.0, value, on_change)
            .step(step)
            .width(Length::Fill)
            .style(theme::modern_slider_style(accent))
            .into()
    } else {
        slider(0.0..=1.0, value, on_change)
            .step(step)
            .width(Length::Fill)
            .style(theme::classic_slider_style(accent))
            .into()
    }
}

fn dismiss_pill<'a>() -> Element<'a, Message> {
    #[derive(Debug, Default)]
    struct DismissPillState {
        active: bool,
    }

    struct DismissPillWidget;

    impl Widget<Message, iced::Theme, iced::Renderer> for DismissPillWidget {
        fn tag(&self) -> tree::Tag {
            tree::Tag::of::<DismissPillState>()
        }

        fn state(&self) -> tree::State {
            tree::State::new(DismissPillState::default())
        }

        fn size(&self) -> Size<Length> {
            Size::new(Length::Fixed(140.0), Length::Fixed(36.0))
        }

        fn layout(
            &mut self,
            _tree: &mut Tree,
            _renderer: &iced::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            layout::Node::new(limits.resolve(
                Length::Fixed(140.0),
                Length::Fixed(36.0),
                Size::new(140.0, 36.0),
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
            let state = tree.state.downcast_mut::<DismissPillState>();
            let bounds = layout.bounds();
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                    if cursor.is_over(bounds)
                        && let Some(win) = cursor.position()
                    {
                        state.active = true;
                        shell.publish(Message::OverlayDragBegin {
                            start_y: win.y,
                            from_pill: true,
                        });
                        shell.capture_event();
                    }
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if state.active {
                        shell.capture_event();
                    }
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    let was_active = state.active;
                    state.active = false;
                    if was_active {
                        shell.capture_event();
                    }
                }
                Event::Touch(touch::Event::FingerPressed { position, .. }) => {
                    if bounds.contains(*position) {
                        state.active = true;
                        shell.publish(Message::OverlayDragBegin {
                            start_y: position.y,
                            from_pill: true,
                        });
                        shell.capture_event();
                    }
                }
                Event::Touch(touch::Event::FingerMoved { .. }) => {
                    if state.active {
                        shell.capture_event();
                    }
                }
                Event::Touch(
                    touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. },
                ) => {
                    let was_active = state.active;
                    state.active = false;
                    if was_active {
                        shell.capture_event();
                    }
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
            let state = tree.state.downcast_ref::<DismissPillState>();
            if state.active || cursor.is_over(layout.bounds()) {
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
            _viewport: &Rectangle,
        ) {
            use iced::advanced::Renderer as _;

            let state = tree.state.downcast_ref::<DismissPillState>();
            let bounds = layout.bounds();
            let hovered = state.active || cursor.is_over(bounds);
            let pill_w = 48.0;
            let pill_h = 4.0;
            let x = bounds.x + (bounds.width - pill_w) * 0.5;
            let y = bounds.y + (bounds.height - pill_h) * 0.5;
            renderer.fill_quad(
                adv_renderer::Quad {
                    bounds: Rectangle::new(Point::new(x, y), Size::new(pill_w, pill_h)),
                    border: Border {
                        radius: Radius::from(2.0),
                        ..Default::default()
                    },
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::from_rgba(
                    1.0,
                    1.0,
                    1.0,
                    if hovered { 0.75 } else { 0.44 },
                )),
            );
        }
    }

    Element::new(DismissPillWidget)
}

fn centered_dismiss_pill_layer<'a>(
    app: &'a RecordLabsApp,
    fade_alpha: f32,
) -> Element<'a, Message> {
    if fade_alpha <= 0.01 {
        return Space::new().width(0).height(0).into();
    }
    let (safe_top, safe_right, _safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let top_pad = 4.0 + safe_top + 68.0 * app.header_slide_anim.clamp(0.0, 1.0);
    container(dismiss_pill())
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Start)
        .padding(theme::pad4(top_pad, safe_right, 0.0, safe_left))
        .into()
}

/// KMP `LandscapePageCorners` (`Main.kt:10690-10847`):
/// - Top-left: clear Liquid Glass Fullscreen circle
/// - Top-center: `48x4` `DismissPill`
/// - Top-right: clear Liquid Glass Search circle
/// - Bottom-left (both Player & Lyrics): clear Liquid Glass Translate circle
/// - Bottom-right (both Player & Lyrics): compact 2-icon Liquid Glass capsule `[Lyrics icon | 1px | PiP icon]`
fn landscape_corners<'a>(
    app: &'a RecordLabsApp,
    is_lyrics: bool,
    queue_shift: f32,
    fade_alpha: f32,
) -> Element<'a, Message> {
    let a = fade_alpha.clamp(0.0, 1.0);
    if a <= 0.01 {
        return Space::new().width(0).height(0).into();
    }
    let accent = fade_color(app.effective_accent(), a);
    let white = fade_color(Color::WHITE, a);

    #[cfg(not(target_os = "android"))]
    let top_left = bouncy_icon_button(
        liquid_glass(
            container(icon_svg(
                if app.is_fullscreen {
                    Icon::FullscreenExit
                } else {
                    Icon::Fullscreen
                },
                20.0,
                white,
            ))
            .width(Length::Fixed(42.0))
            .height(Length::Fixed(42.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
            LiquidGlassMode::Clear,
            -1.0,
        )
        .capture_layer(2)
        .panel_unfold(1.0, 1.0, 0.5, 0.5, a)
        .border_alpha(0.16 * a)
        .fallback_tint(Color::WHITE, 0.12 * a),
        Message::ToggleFullscreen,
    );

    #[cfg(target_os = "android")]
    let top_left_pill = row![
        bouncy_icon_button(
            container(icon_svg(Icon::Close, 20.0, white))
                .width(Length::Fixed(38.0))
                .height(Length::Fixed(34.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            Message::CloseOverlay,
        ),
        container(Space::new().width(1).height(20)).style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.28 * a))),
            ..Default::default()
        }),
        bouncy_icon_button(
            container(icon_svg(
                if app.is_fullscreen {
                    Icon::FullscreenExit
                } else {
                    Icon::Fullscreen
                },
                20.0,
                white,
            ))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(34.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
            Message::ToggleFullscreen,
        ),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .padding([4, 6]);

    #[cfg(target_os = "android")]
    let top_left = liquid_glass(
        container(top_left_pill)
            .width(Length::Fixed(100.0))
            .height(Length::Fixed(42.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        LiquidGlassMode::Clear,
        -1.0,
    )
    .capture_layer(2)
    .panel_unfold(1.0, 1.0, 0.5, 0.5, a)
    .border_alpha(0.16 * a)
    .fallback_tint(Color::WHITE, 0.12 * a);

    #[cfg(not(target_os = "android"))]
    let top_right = bouncy_icon_button(
        liquid_glass(
            container(icon_svg(
                Icon::Search,
                19.0,
                if app.player_header_visible {
                    accent
                } else {
                    white
                },
            ))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(38.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
            LiquidGlassMode::Clear,
            -1.0,
        )
        .capture_layer(2)
        .panel_unfold(1.0, 1.0, 0.5, 0.5, a)
        .border_alpha(if app.player_header_visible {
            0.32 * a
        } else {
            0.16 * a
        })
        .fallback_tint(
            Color::WHITE,
            if app.player_header_visible {
                0.22 * a
            } else {
                0.12 * a
            },
        ),
        Message::SummonPlayerSearch,
    );

    #[cfg(target_os = "android")]
    let top_right = liquid_glass(
        bouncy_icon_button(
            container(icon_svg(
                Icon::Search,
                20.0,
                if app.player_header_visible {
                    accent
                } else {
                    white
                },
            ))
            .width(Length::Fixed(42.0))
            .height(Length::Fixed(42.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
            Message::SummonPlayerSearch,
        ),
        LiquidGlassMode::Clear,
        -1.0,
    )
    .capture_layer(2)
    .panel_unfold(1.0, 1.0, 0.5, 0.5, a)
    .border_alpha(if app.player_header_visible {
        0.32 * a
    } else {
        0.16 * a
    })
    .fallback_tint(
        Color::WHITE,
        if app.player_header_visible {
            0.22 * a
        } else {
            0.12 * a
        },
    );

    #[cfg(not(target_os = "android"))]
    let bottom_left: Element<'a, Message> = bouncy_icon_button(
        liquid_glass(
            container(icon_svg(
                Icon::Translate,
                19.0,
                if app.lyrics_translate_enabled {
                    accent
                } else {
                    white
                },
            ))
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(40.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
            LiquidGlassMode::Clear,
            -1.0,
        )
        .capture_layer(2)
        .panel_unfold(1.0, 1.0, 0.5, 0.5, a)
        .border_alpha(if app.lyrics_translate_enabled {
            0.32 * a
        } else {
            0.16 * a
        })
        .fallback_tint(
            Color::WHITE,
            if app.lyrics_translate_enabled {
                0.22 * a
            } else {
                0.12 * a
            },
        ),
        Message::OpenContextMenuAtPointer(super::state::ActiveModal::TranslateProviderMenu),
    );

    #[cfg(target_os = "android")]
    let bottom_left: Element<'a, Message> = Space::new().width(0).height(0).into();

    #[cfg(not(target_os = "android"))]
    let pill_row = row![
        bouncy_icon_button(
            container(icon_png_tinted(
                "lyrics",
                LYRICS_PNG_BYTES,
                21.0,
                if is_lyrics { accent } else { white },
            ))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(34.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
            Message::OpenOverlay(if is_lyrics {
                Overlay::Player
            } else {
                Overlay::Lyrics
            }),
        ),
        container(Space::new().width(1).height(20)).style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.28 * a))),
            ..Default::default()
        }),
        bouncy_icon_button(
            container(icon_svg(
                Icon::PictureInPicture,
                20.0,
                if app.pip_lyrics_enabled {
                    accent
                } else {
                    white
                },
            ))
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(34.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
            Message::TogglePipLyrics,
        ),
    ]
    .spacing(4)
    .align_y(Alignment::Center)
    .padding([4, 6]);

    #[cfg(target_os = "android")]
    let pill_row: Row<'a, Message> = if is_lyrics {
        row![
            bouncy_icon_button(
                container(icon_png_tinted("lyrics", LYRICS_PNG_BYTES, 21.0, accent))
                    .width(Length::Fixed(38.0))
                    .height(Length::Fixed(34.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                Message::OpenOverlay(Overlay::Player),
            ),
            container(Space::new().width(1).height(20)).style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.28 * a))),
                ..Default::default()
            }),
            bouncy_icon_button(
                container(icon_svg(
                    Icon::Translate,
                    20.0,
                    if app.lyrics_translate_enabled {
                        accent
                    } else {
                        white
                    },
                ))
                .width(Length::Fixed(38.0))
                .height(Length::Fixed(34.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
                Message::OpenContextMenuAtPointer(super::state::ActiveModal::TranslateProviderMenu),
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .padding([4, 6])
    } else {
        row![bouncy_icon_button(
            container(icon_png_tinted("lyrics", LYRICS_PNG_BYTES, 21.0, white))
                .width(Length::Fixed(36.0))
                .height(Length::Fixed(36.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            Message::OpenOverlay(Overlay::Lyrics),
        )]
        .align_y(Alignment::Center)
        .padding([4, 4])
    };

    let pill_content = container(pill_row)
        .width(Length::Fixed(
            if cfg!(target_os = "android") && !is_lyrics {
                44.0
            } else {
                100.0
            },
        ))
        .height(Length::Fixed(44.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    let bottom_right = liquid_glass(pill_content, LiquidGlassMode::Clear, -1.0)
        .capture_layer(2)
        .panel_unfold(1.0, 1.0, 0.5, 0.5, a)
        .border_alpha(0.16 * a)
        .fallback_tint(Color::WHITE, 0.12 * a);

    let top_row = if app.header_slide_anim > 0.25 {
        row![Space::new().width(1).height(42.0)]
    } else {
        row![
            top_left,
            Space::new().width(Length::Fill).height(1),
            top_right
        ]
    };

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    column![
        top_row.align_y(Alignment::Center),
        Space::new().width(1).height(Length::Fill),
        row![
            bottom_left,
            Space::new().width(Length::Fill).height(1),
            bottom_right,
        ]
        .align_y(Alignment::Center),
    ]
    .padding(theme::pad4(
        14.0 + safe_top,
        20.0 + safe_right,
        20.0 + safe_bar_bottom,
        16.0 + queue_shift + safe_left,
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn is_lossless_track(app: &RecordLabsApp) -> bool {
    app.current_track
        .as_ref()
        .and_then(|t| t.local_path.as_deref())
        .is_some_and(|p| {
            let low = p.to_lowercase();
            low.ends_with(".flac")
                || low.ends_with(".wav")
                || low.ends_with(".aiff")
                || low.ends_with(".alac")
        })
}

fn title_artist_action_row<'a>(
    app: &'a RecordLabsApp,
    liked: bool,
    menu_modal: ActiveModal,
    is_lyrics: bool,
    compact: bool,
    fade_alpha: f32,
) -> Element<'a, Message> {
    let fa = fade_alpha.clamp(0.0, 1.0);
    if let Some(track) = &app.current_track {
        let artist_line =
            if !rl_jvm::is_blank(&track.album) && !track.album.eq_ignore_ascii_case(&track.title) {
                format!("{}   {}", track.artist, track.album)
            } else {
                track.artist.clone()
            };
        let sub_color = fade_color(
            if is_lyrics {
                Color::from_rgba(1.0, 1.0, 1.0, 0.72)
            } else {
                TEXT_SECONDARY
            },
            fa,
        );
        let sub_size = if is_lyrics {
            if compact { 11.5 } else { 13.5 }
        } else {
            15.0
        };
        let mut sub_row = row![].spacing(6).align_y(Alignment::Center);
        if track.explicit {
            sub_row = sub_row.push(explicit_badge(sub_color));
        }
        sub_row = sub_row.push(marquee_text(
            artist_line,
            FONT_REGULAR,
            sub_size,
            sub_color,
            (sub_size * 1.42).ceil(),
        ));

        let title_size = if is_lyrics {
            if compact { 16.5 } else { 20.0 }
        } else {
            18.0
        };
        let circle_sz = if is_lyrics && compact { 28.0 } else { 30.0 };

        let mut actions = row![].spacing(8).align_y(Alignment::Center);
        if !app.video_mode {
            actions = actions.push(bouncy_icon_button(
                container(icon_svg(
                    if app.animated_artwork {
                        Icon::MotionPhotosOn
                    } else {
                        Icon::MotionPhotosOff
                    },
                    19.0,
                    fade_color(
                        if app.animated_artwork {
                            Color::WHITE
                        } else {
                            TEXT_SECONDARY
                        },
                        fa,
                    ),
                ))
                .padding(5),
                Message::ToggleAnimatedArtwork(!app.animated_artwork),
            ));
        }
        actions = actions
            .push(bouncy_icon_button(
                container(icon_svg(
                    if liked {
                        Icon::FavoriteFilled
                    } else {
                        Icon::Favorite
                    },
                    15.0,
                    fade_color(Color::WHITE, fa),
                ))
                .width(Length::Fixed(circle_sz))
                .height(Length::Fixed(circle_sz))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        1.0,
                        1.0,
                        1.0,
                        0.16 * fa,
                    ))),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                Message::ToggleLike(track.clone()),
            ))
            .push(bouncy_icon_button(
                container(icon_svg(
                    Icon::MoreHoriz,
                    17.0,
                    fade_color(Color::WHITE, fa),
                ))
                .width(Length::Fixed(circle_sz))
                .height(Length::Fixed(circle_sz))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        1.0,
                        1.0,
                        1.0,
                        0.16 * fa,
                    ))),
                    border: Border {
                        radius: Radius::from(999.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                Message::OpenModal(menu_modal),
            ));

        let can_open_artist = !rl_jvm::is_blank(&track.artist)
            && !track.artist.trim().eq_ignore_ascii_case("Unknown Artist");
        let sub_el: Element<'_, Message> = if can_open_artist {
            clickable_link_wrapper_colored(
                sub_row,
                sub_color,
                Message::OpenTrackArtist(track.clone()),
            )
        } else {
            sub_row.into()
        };
        let title_col = fade_color(Color::WHITE, fa);
        let title_el = clickable_link_wrapper_colored(
            marquee_text(
                track.title.clone(),
                if is_lyrics { FONT_BOLD } else { FONT_SEMIBOLD },
                title_size,
                title_col,
                (title_size * 1.42).ceil(),
            ),
            title_col,
            Message::OpenTrackAlbum(track.clone()),
        );

        row![
            column![title_el, sub_el].spacing(2).width(Length::Fill),
            actions,
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
    } else {
        text("Nothing playing")
            .font(FONT_BOLD)
            .size(18)
            .color(fade_color(TEXT_PRIMARY, fa))
            .into()
    }
}

fn seek_section_view<'a>(
    app: &'a RecordLabsApp,
    _accent: Color,
    fade_alpha: f32,
) -> Element<'a, Message> {
    let fa = fade_alpha.clamp(0.0, 1.0);
    let dur = app.effective_duration_ms().max(1);
    let pos = app.effective_position_ms();
    let norm = (pos as f32 / dur as f32).clamp(0.0, 1.0);

    let center_badge: Element<'_, Message> = if is_lossless_track(app) {
        text("Lossless")
            .font(FONT_SEMIBOLD)
            .size(11)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.80 * fa))
            .into()
    } else {
        Space::new().width(1).height(1).into()
    };

    let track_col = if app.seek_bar_style == "classic" {
        Color::from_rgba(1.0, 1.0, 1.0, fa)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.88 * fa)
    };
    let slider_el = themed_slider(
        &app.seek_bar_style,
        track_col,
        norm,
        0.002_f32,
        Message::SeekTo,
    );
    let slider_slot: Element<'_, Message> = if app.is_compact_layout() {
        container(slider_el)
            .width(Length::Fill)
            .height(Length::Fixed(26.0))
            .align_y(Alignment::Center)
            .into()
    } else {
        slider_el
    };
    column![
        slider_slot,
        row![
            text(format_duration(pos))
                .font(FONT_MEDIUM)
                .size(11.5)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.58 * fa)),
            Space::new().width(Length::Fill).height(1),
            center_badge,
            Space::new().width(Length::Fill).height(1),
            text(format_remaining(pos, dur))
                .font(FONT_MEDIUM)
                .size(11.5)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.58 * fa)),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(2)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn transport_controls_row<'a>(
    app: &'a RecordLabsApp,
    accent: Color,
    controls_width: f32,
    edge_icon: f32,
    play_icon: f32,
    skip_icon: f32,
    mode_icon: f32,
    max_gap: f32,
    fade_alpha: f32,
) -> Element<'a, Message> {
    let fa = fade_alpha.clamp(0.0, 1.0);
    let white = fade_color(Color::WHITE, fa);
    let accent_f = fade_color(accent, fa);
    let (repeat_key, repeat_bytes) = match app.repeat_mode {
        RepeatMode::One => ("repeat_one", REPEAT_ONE_PNG_BYTES),
        _ => ("repeat", REPEAT_PNG_BYTES),
    };
    let edge_btn = edge_icon + 14.0;
    let side_btn = skip_icon + 12.0;
    let play_btn = play_icon + 12.0;
    let free = (controls_width - edge_btn * 2.0 - 16.0 - side_btn * 4.0 - play_btn).max(16.0);
    let gap = (free / 4.0).clamp(4.0, max_gap);

    row![
        bouncy_icon_button(
            container(icon_svg(
                Icon::Connect,
                edge_icon,
                if app.connect_remote_owner_id.is_some() {
                    fade_color(Color::from_rgb(1.0, 0.584, 0.0), fa)
                } else {
                    white
                },
            ))
            .padding(6),
            Message::OpenModal(ActiveModal::ConnectDevices),
        ),
        Space::new().width(Length::Fill).height(1),
        row![
            bouncy_icon_button(
                container(icon_png_tinted(
                    "shuffle",
                    SHUFFLE_PNG_BYTES,
                    mode_icon,
                    if app.shuffle_enabled { accent_f } else { white },
                ))
                .width(Length::Fixed(side_btn))
                .height(Length::Fixed(side_btn))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
                Message::ToggleShuffle,
            ),
            bouncy_icon_button(
                container(icon_svg(Icon::SkipPrevious, skip_icon, white)).padding(6),
                Message::PreviousTrack,
            ),
            bouncy_play_pause_button(app, play_btn, play_icon, white),
            bouncy_icon_button(
                container(icon_svg(Icon::SkipNext, skip_icon, white)).padding(6),
                Message::NextTrack,
            ),
            bouncy_icon_button(
                container(icon_png_tinted(
                    repeat_key,
                    repeat_bytes,
                    mode_icon,
                    if app.repeat_mode != RepeatMode::Off {
                        accent_f
                    } else {
                        white
                    },
                ))
                .width(Length::Fixed(side_btn))
                .height(Length::Fixed(side_btn))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
                Message::CycleRepeat,
            ),
        ]
        .spacing(gap)
        .align_y(Alignment::Center),
        Space::new().width(Length::Fill).height(1),
        bouncy_icon_button(
            container(icon_svg(
                Icon::QueueList,
                edge_icon,
                if app.player_queue_open {
                    accent_f
                } else {
                    white
                },
            ))
            .padding(6),
            Message::ToggleQueuePanel,
        ),
    ]
    .width(Length::Fill)
    .align_y(Alignment::Center)
    .into()
}

fn volume_row_view<'a>(app: &'a RecordLabsApp, fade_alpha: f32) -> Element<'a, Message> {
    let fa = fade_alpha.clamp(0.0, 1.0);
    // KMP `PortraitVolumeRow`: low speaker left, white/tinted slider, high speaker right — no % text
    let track_col = if app.volume_bar_style == "classic" {
        Color::from_rgba(1.0, 1.0, 1.0, fa)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.72 * fa)
    };
    row![
        bouncy_icon_button(
            container(icon_svg(
                if app.muted || app.playback.volume <= 0.01 {
                    Icon::VolumeOff
                } else {
                    Icon::VolumeDown
                },
                16.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.58 * fa),
            ))
            .padding(4),
            Message::ToggleMute,
        ),
        {
            let vol_slider = themed_slider(
                &app.volume_bar_style,
                track_col,
                app.playback.volume,
                0.02_f32,
                Message::VolumeChanged,
            );
            if app.is_compact_layout() {
                Element::from(
                    container(vol_slider)
                        .width(Length::Fill)
                        .height(Length::Fixed(26.0))
                        .align_y(Alignment::Center),
                )
            } else {
                vol_slider
            }
        },
        icon_svg(
            Icon::VolumeUp,
            18.0,
            Color::from_rgba(1.0, 1.0, 1.0, 0.58 * fa),
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

// ---------------------------------------------------------------------------
// 1. PLAYER OVERLAY (`PlayerPage` `Main.kt:10207-10287`)
// ---------------------------------------------------------------------------

fn artwork_shadow_style(radius: f32) -> container::Style {
    container::Style {
        border: Border {
            radius: Radius::from(radius),
            ..Default::default()
        },
        shadow: iced::Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.75),
            offset: iced::Vector::new(0.0, 14.0),
            blur_radius: 44.0,
        },
        ..Default::default()
    }
}

const VERSION_PILL_PAD: f32 = 3.0;
const VERSION_PILL_SEG_W: f32 = 36.0;
const VERSION_PILL_SEG_H: f32 = 26.0;
const VERSION_PILL_W: f32 = VERSION_PILL_SEG_W * 2.0 + VERSION_PILL_PAD * 2.0;
const VERSION_PILL_H: f32 = VERSION_PILL_SEG_H + VERSION_PILL_PAD * 2.0;

#[derive(Debug)]
struct VersionPillState {
    dragging: bool,
    press_x: f32,
    start_frac: f32,
    drag_frac: f32,
    anim_frac: f32,
    initialized: bool,
    last_tick: Option<std::time::Instant>,
}

impl Default for VersionPillState {
    fn default() -> Self {
        Self {
            dragging: false,
            press_x: 0.0,
            start_frac: 0.0,
            drag_frac: 0.0,
            anim_frac: 0.0,
            initialized: false,
            last_tick: None,
        }
    }
}

struct VersionPillProgram {
    video_mode: bool,
    alpha: f32,
}

impl canvas::Program<Message> for VersionPillProgram {
    type State = VersionPillState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let target = if self.video_mode { 1.0 } else { 0.0 };
        if !state.initialized {
            state.anim_frac = target;
            state.drag_frac = target;
            state.initialized = true;
        }
        match event {
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                let dt = state
                    .last_tick
                    .map_or(0.016, |p| now.duration_since(p).as_secs_f32())
                    .clamp(0.001, 0.05);
                state.last_tick = Some(*now);
                let goal = if state.dragging {
                    state.drag_frac
                } else {
                    target
                };
                if (state.anim_frac - goal).abs() > 0.002 {
                    state.anim_frac += (goal - state.anim_frac) * (dt * 16.0).clamp(0.0, 1.0);
                    return Some(Action::request_redraw());
                } else {
                    state.anim_frac = goal;
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    state.press_x = pos.x;
                    state.start_frac = target;
                    state.drag_frac = target;
                    return Some(Action::request_redraw().and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.dragging
                    && let Some(pos) = cursor.position()
                {
                    let local_x = pos.x - bounds.x;
                    let delta = (local_x - state.press_x) / VERSION_PILL_SEG_W.max(1.0);
                    state.drag_frac = (state.start_frac + delta).clamp(0.0, 1.0);
                    state.anim_frac = state.drag_frac;
                    return Some(Action::request_redraw().and_capture());
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
                let dragged_far = cursor
                    .position()
                    .is_some_and(|p| ((p.x - bounds.x) - state.press_x).abs() >= 6.0);
                let next_video = if dragged_far {
                    state.drag_frac >= 0.5
                } else if let Some(pos) = cursor.position_in(bounds) {
                    pos.x >= bounds.width * 0.5
                } else {
                    self.video_mode
                };
                state.dragging = false;
                return if next_video != self.video_mode {
                    Some(Action::publish(Message::ToggleTrackVersion(next_video)).and_capture())
                } else {
                    Some(Action::request_redraw().and_capture())
                };
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    state.dragging = true;
                    state.press_x = position.x - bounds.x;
                    state.start_frac = target;
                    state.drag_frac = target;
                    return Some(Action::request_redraw().and_capture());
                }
            }
            Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                if state.dragging {
                    let local_x = position.x - bounds.x;
                    let delta = (local_x - state.press_x) / VERSION_PILL_SEG_W.max(1.0);
                    state.drag_frac = (state.start_frac + delta).clamp(0.0, 1.0);
                    state.anim_frac = state.drag_frac;
                    return Some(Action::request_redraw().and_capture());
                }
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. }) if state.dragging => {
                let local_x = position.x - bounds.x;
                let dragged_far = (local_x - state.press_x).abs() >= 6.0;
                let next_video = if dragged_far {
                    state.drag_frac >= 0.5
                } else if bounds.contains(*position) {
                    local_x >= bounds.width * 0.5
                } else {
                    self.video_mode
                };
                state.dragging = false;
                return if next_video != self.video_mode {
                    Some(Action::publish(Message::ToggleTrackVersion(next_video)).and_capture())
                } else {
                    Some(Action::request_redraw().and_capture())
                };
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) if state.dragging => {
                state.dragging = false;
                return Some(Action::request_redraw().and_capture());
            }
            _ => {}
        }
        None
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
        let a = self.alpha.clamp(0.0, 1.0);
        if a <= 0.01 {
            return vec![frame.into_geometry()];
        }
        let frac = if state.initialized {
            state.anim_frac.clamp(0.0, 1.0)
        } else if self.video_mode {
            1.0
        } else {
            0.0
        };
        let thumb_w = VERSION_PILL_SEG_W;
        let thumb_h = (bounds.height - VERSION_PILL_PAD * 2.0).max(4.0);
        let max_x = (bounds.width - VERSION_PILL_PAD * 2.0 - thumb_w).max(0.0);
        let thumb_x = VERSION_PILL_PAD + max_x * frac;
        let thumb_path = Path::rounded_rectangle(
            iced::Point::new(thumb_x, VERSION_PILL_PAD),
            iced::Size::new(thumb_w, thumb_h),
            (thumb_h * 0.5).into(),
        );
        frame.fill(&thumb_path, Color::from_rgba(1.0, 1.0, 1.0, 0.92 * a));
        vec![frame.into_geometry()]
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
}

fn track_version_toggle_pill<'a>(app: &'a RecordLabsApp, fade_alpha: f32) -> Element<'a, Message> {
    let a = (app.version_pill_alpha * fade_alpha).clamp(0.0, 1.0);
    if a <= 0.01 {
        return Space::new().width(0).height(0).into();
    }
    let song_color = if !app.video_mode {
        Color::from_rgba(0.08, 0.08, 0.08, a)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.78 * a)
    };
    let video_color = if app.video_mode {
        Color::from_rgba(0.08, 0.08, 0.08, a)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.78 * a)
    };
    let icons = row![
        container(icon_svg(Icon::MusicNote, 18.0, song_color))
            .width(Length::Fixed(VERSION_PILL_SEG_W))
            .height(Length::Fixed(VERSION_PILL_SEG_H))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        container(icon_svg(Icon::Movie, 18.0, video_color))
            .width(Length::Fixed(VERSION_PILL_SEG_W))
            .height(Length::Fixed(VERSION_PILL_SEG_H))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    ]
    .padding(VERSION_PILL_PAD as u16);

    let pill_inner = stack![
        Canvas::new(VersionPillProgram {
            video_mode: app.video_mode,
            alpha: a,
        })
        .width(Length::Fixed(VERSION_PILL_W))
        .height(Length::Fixed(VERSION_PILL_H)),
        container(icons)
            .width(Length::Fixed(VERSION_PILL_W))
            .height(Length::Fixed(VERSION_PILL_H)),
    ]
    .width(Length::Fixed(VERSION_PILL_W))
    .height(Length::Fixed(VERSION_PILL_H));

    if cfg!(target_os = "android") && app.is_compact_sheet_flight_active() {
        return container(pill_inner)
            .width(Length::Fixed(VERSION_PILL_W))
            .height(Length::Fixed(VERSION_PILL_H))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.36 * a))),
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.18 * a),
                    width: 1.0,
                    radius: Radius::from(999.0),
                },
                ..Default::default()
            })
            .into();
    }

    liquid_glass(pill_inner, LiquidGlassMode::Clear, -1.0)
        .capture_layer(2)
        .interactive(true)
        .pull_scale(0.85, 0.85)
        .panel_unfold(1.0, 1.0, 0.5, 0.5, a)
        .border_alpha(0.18 * a)
        .fallback_tint(Color::BLACK, 0.36 * a)
        .into()
}

fn player_artwork_widget<'a>(
    app: &'a RecordLabsApp,
    width: f32,
    height: f32,
    radius: f32,
    fade_alpha: f32,
) -> Element<'a, Message> {
    let fa = fade_alpha.clamp(0.0, 1.0);
    let mut art_stack = stack![];
    let mut has_live_layer = false;

    if app.video_mode
        && let Some(handle) = app.mv_frame.clone()
    {
        has_live_layer = true;
        let vid_alpha = if app.mv_fullscreen_anim > 0.01 {
            0.0
        } else {
            fa
        };
        let mut vid_stack = stack![
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        0.04, 0.04, 0.04, vid_alpha
                    ))),
                    border: Border {
                        radius: Radius::from(radius),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        ];
        if let Some(prev_handle) = app.mv_prev_frame.clone() {
            vid_stack = vid_stack.push(
                image(prev_handle)
                    .width(Length::Fixed(width))
                    .height(Length::Fixed(height))
                    .content_fit(ContentFit::Contain)
                    .border_radius(radius)
                    .opacity(vid_alpha),
            );
        }
        vid_stack = vid_stack.push(
            image(handle)
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .content_fit(ContentFit::Contain)
                .border_radius(radius)
                .opacity(vid_alpha),
        );
        if app.mv_captions_enabled
            && vid_alpha > 0.01
            && let Some(cap_txt) =
                rl_media::captions::text_at(&app.mv_captions, app.effective_position_ms())
        {
            vid_stack = vid_stack.push(
                container(
                    container(
                        text(cap_txt)
                            .font(FONT_MEDIUM)
                            .size(13)
                            .color(fade_color(Color::WHITE, vid_alpha)),
                    )
                    .padding([4, 10])
                    .style(move |_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(
                            0.0,
                            0.0,
                            0.0,
                            0.72 * vid_alpha,
                        ))),
                        border: Border {
                            radius: Radius::from(6.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                )
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .align_x(Alignment::Center)
                .align_y(iced::alignment::Vertical::Bottom)
                .padding(theme::pad4(0.0, 0.0, 12.0, 0.0)),
            );
        }
        if vid_alpha > 0.01 {
            vid_stack = vid_stack.push(
                container(bouncy_icon_button(
                    liquid_glass(
                        container(icon_svg(
                            Icon::Fullscreen,
                            15.0,
                            fade_color(Color::WHITE, vid_alpha),
                        ))
                        .padding(6),
                        LiquidGlassMode::Clear,
                        -1.0,
                    )
                    .capture_layer(2)
                    .border_alpha(0.22 * vid_alpha)
                    .fallback_tint(Color::BLACK, 0.35 * vid_alpha),
                    Message::ToggleMvFullscreen(true),
                ))
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .align_x(iced::alignment::Horizontal::Right)
                .align_y(iced::alignment::Vertical::Bottom)
                .padding(10),
            );
        }
        art_stack = art_stack.push(super::views_browse::flight_bounds(
            "mv_video_box",
            vid_stack,
        ));
    } else if !app.video_mode
        && let Some(handle) = if app.animated_artwork {
            app.animated_cover_handle.clone()
        } else if app.animated_switching_off {
            app.held_animated_frame.clone()
        } else {
            None
        }
    {
        has_live_layer = true;
        art_stack = art_stack.push(
            image(handle)
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .opacity(fa),
        );
    }

    let cross_blur = if app.outgoing_artwork_handle.is_some() && app.outgoing_artwork_alpha > 0.01 {
        (std::f32::consts::PI * (1.0 - app.outgoing_artwork_alpha.clamp(0.0, 1.0)))
            .sin()
            .clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (blur_blend, fade_out) = if has_live_layer {
        RecordLabsApp::artwork_reveal_curves(app.artwork_reveal)
    } else {
        (0.0, 0.0)
    };
    let static_alpha = if has_live_layer {
        (1.0 - fade_out).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if static_alpha > 0.01 {
        let url = app
            .current_track
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref());
        if let Some(cached) = url.and_then(|u| app.artwork_cache.get(u)) {
            let sharp_op = (static_alpha * fa).clamp(0.0, 1.0);
            if sharp_op > 0.01 {
                art_stack = art_stack.push(
                    image(cached.handle.clone())
                        .width(Length::Fixed(width))
                        .height(Length::Fixed(height))
                        .content_fit(ContentFit::Cover)
                        .border_radius(radius)
                        .opacity(sharp_op),
                );
            }
            let combined_blur = blur_blend.max(cross_blur);
            let blur_op = (static_alpha * combined_blur * fa).clamp(0.0, 1.0);
            if blur_op > 0.01
                && let Some(reveal_blur) = app.current_artwork_blurred_handle()
            {
                art_stack = art_stack.push(
                    image(reveal_blur)
                        .width(Length::Fixed(width))
                        .height(Length::Fixed(height))
                        .content_fit(ContentFit::Cover)
                        .border_radius(radius)
                        .opacity(blur_op),
                );
            }
        } else if !has_live_layer {
            art_stack = art_stack.push(artwork_box(
                app,
                url,
                width.min(height),
                radius,
                Icon::AudioFile,
            ));
        }
    }

    if let Some(ref out_h) = app.outgoing_artwork_handle
        && app.outgoing_artwork_alpha > 0.01
    {
        let t = app.outgoing_artwork_alpha.clamp(0.0, 1.0);
        let ease = t * t * (3.0 - 2.0 * t);
        art_stack = art_stack.push(
            image(out_h.clone())
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .opacity((ease * fa).clamp(0.0, 1.0)),
        );
        if cross_blur > 0.01
            && let Some(ref out_blur) = app.outgoing_artwork_blur_handle
        {
            art_stack = art_stack.push(
                image(out_blur.clone())
                    .width(Length::Fixed(width))
                    .height(Length::Fixed(height))
                    .content_fit(ContentFit::Cover)
                    .border_radius(radius)
                    .opacity((ease * cross_blur * fa).clamp(0.0, 1.0)),
            );
        }
    }

    if app.active_counterpart.is_some() {
        art_stack = art_stack.push(
            container(track_version_toggle_pill(app, fa))
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .align_x(Alignment::Center)
                .align_y(iced::alignment::Vertical::Top)
                .padding(theme::pad4(12.0, 0.0, 0.0, 0.0)),
        );
    }

    let boxed = container(art_stack)
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .clip(true)
        .style(move |_| {
            let mut st = theme::artwork_box_style(radius);
            if let Some(Background::Color(c)) = st.background {
                st.background = Some(Background::Color(fade_color(c, fa)));
            }
            st
        });

    mouse_area(boxed)
        .on_enter(Message::ArtworkHoverChanged(true))
        .on_exit(Message::ArtworkHoverChanged(false))
        .on_move(|_| Message::ArtworkPointerMoved)
        .into()
}

pub(crate) fn music_video_edge(
    square_edge: f32,
    aspect: f32,
    max_width: f32,
    max_height: f32,
) -> f32 {
    if aspect > 1.01 {
        max_width.min(max_height * aspect).max(square_edge)
    } else {
        square_edge
    }
}

pub(crate) fn artwork_box_size(edge: f32, aspect: f32) -> (f32, f32) {
    let a = aspect.clamp(0.56, 2.4);
    if a >= 1.0 {
        (edge.round(), ((edge / a).max(120.0)).round())
    } else {
        (((edge * a).max(120.0)).round(), edge.round())
    }
}

pub(crate) fn clamp_landscape_player_artwork_size(
    raw_w: f32,
    raw_h: f32,
    page_h: f32,
    header_room: f32,
    safe_top: f32,
    safe_bar_bottom: f32,
    is_android: bool,
) -> (f32, f32) {
    let cap = if page_h < 540.0 {
        (page_h - 92.0 - safe_top - safe_bar_bottom).clamp(112.0, 240.0)
    } else if is_android && page_h < 680.0 {
        let pad_top = 16.0 + header_room + safe_top;
        let pad_bot = 20.0 + safe_bar_bottom;
        let stack_gap = 12.0;
        let controls_budget = 196.0;
        (page_h - pad_top - pad_bot - stack_gap - controls_budget).clamp(132.0, 420.0)
    } else if is_android && page_h < 780.0 {
        let pad_top = 22.0 + header_room + safe_top;
        let pad_bot = 28.0 + safe_bar_bottom;
        let stack_gap = 16.0;
        let controls_budget = 224.0;
        (page_h - pad_top - pad_bot - stack_gap - controls_budget).clamp(160.0, 500.0)
    } else if page_h < 760.0 {
        let pad_top = 28.0 + header_room + safe_top;
        let pad_bot = 52.0 + safe_bar_bottom;
        let stack_gap = 18.0;
        let controls_budget = 228.0;
        (page_h - pad_top - pad_bot - stack_gap - controls_budget).clamp(140.0, 640.0)
    } else {
        return (raw_w, raw_h);
    };
    if raw_h > cap && raw_h > 1.0 {
        let scale = cap / raw_h;
        ((raw_w * scale).round(), cap.round())
    } else {
        (raw_w, raw_h)
    }
}

pub(crate) fn clamp_landscape_lyrics_artwork_size(
    raw_w: f32,
    raw_h: f32,
    page_h: f32,
    header_room: f32,
    safe_top: f32,
    safe_bar_bottom: f32,
) -> (f32, f32) {
    let cap = if page_h < 540.0 {
        (page_h - 178.0 - header_room * 0.5 - safe_top - safe_bar_bottom).clamp(76.0, 180.0)
    } else {
        let pad_v = 48.0 + header_room + safe_top + safe_bar_bottom;
        let controls_budget = if page_h < 900.0 { 196.0 } else { 222.0 };
        (page_h - pad_v - controls_budget).clamp(120.0, 640.0)
    };
    if raw_h > cap && raw_h > 1.0 {
        let scale = cap / raw_h;
        ((raw_w * scale).round(), cap.round())
    } else {
        (raw_w, raw_h)
    }
}

pub(crate) fn kmp_player_artwork_edge(
    page_w: f32,
    page_h: f32,
    q_width: f32,
    header_room: f32,
) -> f32 {
    let avail_w = (page_w - q_width).max(520.0);
    if page_h < 540.0 {
        return (page_h - 84.0 - header_room * 0.5)
            .min(avail_w * 0.34)
            .clamp(120.0, 240.0);
    }
    if cfg!(target_os = "android") && page_h < 780.0 {
        return (page_h * 0.56)
            .min(page_h - 68.0 - header_room - 248.0)
            .min(avail_w * 0.48)
            .clamp(150.0, 640.0);
    }
    (page_h * 0.58)
        .min(page_h - 120.0 - header_room - 250.0)
        .min(avail_w * 0.42)
        .clamp(200.0, 640.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortraitTab {
    None,
    Lyrics,
    Queue,
}

pub fn portrait_queue_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("rl_portrait_queue_scroll")
}

/// Zero-resample portrait bottom fade used by animated cover frames: slices any vertical
/// top/bottom `ContentFit::Cover` overflow once (if `src_aspect < target_aspect`) and
/// applies the KMP bottom-fade curve (`v=0.40..=0.985 -> 1.0..0.0`) in-place on the alpha
/// channel, leaving scaling/horizontal crop to the GPU texture sampler.
pub(crate) fn apply_portrait_cover_fade_fast(
    mut rgba: Vec<u8>,
    src_w: u32,
    src_h: u32,
    target_w: f32,
    target_h: f32,
) -> (u32, u32, Vec<u8>) {
    let row_bytes = (src_w as usize).saturating_mul(4);
    let expected = row_bytes.saturating_mul(src_h as usize);
    if src_w == 0 || src_h == 0 || rgba.len() < expected {
        return (src_w, src_h, rgba);
    }

    let target_aspect = target_w.max(64.0) / target_h.max(64.0);
    let src_aspect = (src_w as f32) / (src_h as f32);
    let (out_h, mut out_rgba) = if src_aspect < target_aspect {
        let crop_h = ((src_w as f32 / target_aspect).round() as u32).clamp(1, src_h);
        let y_start = (src_h - crop_h) / 2;
        let start = (y_start as usize) * row_bytes;
        let end = start + (crop_h as usize) * row_bytes;
        (crop_h, rgba[start..end].to_vec())
    } else {
        rgba.truncate(expected);
        (src_h, rgba)
    };

    for oy in 0..out_h {
        let v = (oy as f32 + 0.5) / (out_h as f32);
        if v <= 0.40 {
            continue;
        }
        let fade_mul = if v <= 0.70 {
            1.0 - 0.20 * ((v - 0.40) / 0.30)
        } else if v >= 0.985 {
            0.0_f32
        } else {
            let t = ((v - 0.70) / 0.285).clamp(0.0, 1.0);
            let smooth = t * t * (3.0 - 2.0 * t);
            0.80 * (1.0 - smooth)
        };
        let row_off = (oy as usize) * row_bytes;
        if fade_mul <= 0.001 {
            for px in out_rgba[row_off..row_off + row_bytes]
                .as_chunks_mut::<4>()
                .0
            {
                px[3] = 0;
            }
        } else {
            let scale = (fade_mul * 256.0).round().clamp(0.0, 256.0) as u32;
            for px in out_rgba[row_off..row_off + row_bytes]
                .as_chunks_mut::<4>()
                .0
            {
                px[3] = ((u32::from(px[3]) * scale) >> 8) as u8;
            }
        }
    }
    (src_w, out_h, out_rgba)
}

/// Center-crops `rgba` to `(target_w, target_h)` aspect (`ContentFit::Cover`)
/// and multiplies alpha along KMP's `BlendMode.DstIn` bottom fade (`0.40..=1.00`)
/// with feathering down to exact `0` at the bottom row so static & animated covers
/// blend seamlessly into `AmbientBackground`.
pub(crate) fn crop_and_fade_portrait_rgba(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: f32,
    target_h: f32,
    max_bucket: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if src_w == 0 || src_h == 0 || rgba.len() < (src_w as usize) * (src_h as usize) * 4 {
        return None;
    }
    let tw = target_w.max(64.0).round() as u32;
    let th = target_h.max(64.0).round() as u32;
    let bucket_w = (tw.div_ceil(8) * 8).clamp(64, 680);
    let bucket_h = (th.div_ceil(8) * 8).clamp(64, 680);
    let max_dim = bucket_w.max(bucket_h);
    let scale = if max_dim > max_bucket {
        (max_bucket as f32) / (max_dim as f32)
    } else {
        1.0
    };
    let out_w = ((bucket_w as f32) * scale).round().max(32.0) as u32;
    let out_h = ((bucket_h as f32) * scale).round().max(32.0) as u32;

    let target_aspect = (out_w as f32) / (out_h as f32);
    let src_aspect = (src_w as f32) / (src_h as f32);
    let (crop_w, crop_h, crop_x0, crop_y0) = if src_aspect > target_aspect {
        let cw = (src_h as f32 * target_aspect).max(1.0);
        let cx = ((src_w as f32) - cw) * 0.5;
        (cw, src_h as f32, cx, 0.0)
    } else {
        let ch = (src_w as f32 / target_aspect).max(1.0);
        let cy = ((src_h as f32) - ch) * 0.5;
        (src_w as f32, ch, 0.0, cy)
    };

    let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    let sw_i = src_w.saturating_sub(1);
    let sh_i = src_h.saturating_sub(1);
    for oy in 0..out_h {
        let v = (oy as f32 + 0.5) / (out_h as f32);
        let sy = (crop_y0 + v * crop_h).clamp(0.0, sh_i as f32);
        let y0 = (sy.floor() as u32).min(sh_i);
        let y1 = (y0 + 1).min(sh_i);
        let fy = sy - (y0 as f32);

        let fade_mul = if v <= 0.40 {
            1.0_f32
        } else if v <= 0.70 {
            1.0 - 0.20 * ((v - 0.40) / 0.30)
        } else if v >= 0.985 {
            0.0_f32
        } else {
            let t = ((v - 0.70) / 0.285).clamp(0.0, 1.0);
            let smooth = t * t * (3.0 - 2.0 * t);
            0.80 * (1.0 - smooth)
        };

        let row_dst = (oy as usize) * (out_w as usize) * 4;
        for ox in 0..out_w {
            let u = (ox as f32 + 0.5) / (out_w as f32);
            let sx = (crop_x0 + u * crop_w).clamp(0.0, sw_i as f32);
            let x0 = (sx.floor() as u32).min(sw_i);
            let x1 = (x0 + 1).min(sw_i);
            let fx = sx - (x0 as f32);

            let i00 = ((y0 as usize) * (src_w as usize) + (x0 as usize)) * 4;
            let i10 = ((y0 as usize) * (src_w as usize) + (x1 as usize)) * 4;
            let i01 = ((y1 as usize) * (src_w as usize) + (x0 as usize)) * 4;
            let i11 = ((y1 as usize) * (src_w as usize) + (x1 as usize)) * 4;

            let d_off = row_dst + (ox as usize) * 4;
            for c in 0..3 {
                let top = f32::from(rgba[i00 + c]) * (1.0 - fx) + f32::from(rgba[i10 + c]) * fx;
                let bot = f32::from(rgba[i01 + c]) * (1.0 - fx) + f32::from(rgba[i11 + c]) * fx;
                out[d_off + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
            let a_top = f32::from(rgba[i00 + 3]) * (1.0 - fx) + f32::from(rgba[i10 + 3]) * fx;
            let a_bot = f32::from(rgba[i01 + 3]) * (1.0 - fx) + f32::from(rgba[i11 + 3]) * fx;
            let a_mix = a_top * (1.0 - fy) + a_bot * fy;
            out[d_off + 3] = (a_mix * fade_mul).round().clamp(0.0, 255.0) as u8;
        }
    }
    Some((out_w, out_h, out))
}

pub(crate) fn portrait_faded_artwork_handle(
    url: &str,
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: f32,
    target_h: f32,
) -> Option<iced::widget::image::Handle> {
    let tw = target_w.max(64.0).round() as u32;
    let th = target_h.max(64.0).round() as u32;
    let bucket_w = (tw.div_ceil(8) * 8).clamp(64, 680);
    let bucket_h = (th.div_ceil(8) * 8).clamp(64, 680);
    let max_cap: u32 = if cfg!(target_os = "android") {
        352
    } else {
        540
    };
    let max_dim = bucket_w.max(bucket_h);
    let scale = if max_dim > max_cap {
        (max_cap as f32) / (max_dim as f32)
    } else {
        1.0
    };
    let out_w_key = ((bucket_w as f32) * scale).round().max(32.0) as u32;
    let out_h_key = ((bucket_h as f32) * scale).round().max(32.0) as u32;

    type PortraitFadeCacheEntry = (String, u32, u32, iced::widget::image::Handle);
    static CACHE: OnceLock<Mutex<VecDeque<PortraitFadeCacheEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(guard) = cache.lock()
        && let Some((_, _, _, hit)) = guard
            .iter()
            .rev()
            .find(|(u, w, h, _)| u == url && *w == out_w_key && *h == out_h_key)
    {
        return Some(hit.clone());
    }

    let (out_w, out_h, out) =
        crop_and_fade_portrait_rgba(rgba, src_w, src_h, target_w, target_h, max_cap)?;

    let handle = iced::widget::image::Handle::from_rgba(out_w, out_h, out);
    if let Ok(mut guard) = cache.lock() {
        guard.retain(|(u, w, h, _)| !(u == url && *w == out_w && *h == out_h));
        guard.push_back((url.to_string(), out_w, out_h, handle.clone()));
        while guard.len() > 10 {
            guard.pop_front();
        }
    }
    Some(handle)
}

pub(crate) fn portrait_faded_cover_element<'a>(
    app: &'a RecordLabsApp,
    width: f32,
    height: f32,
    fa: f32,
) -> Element<'a, Message> {
    portrait_faded_cover_element_rounded(app, width, height, iced::border::Radius::from(0.0), fa)
}

pub(crate) fn portrait_faded_cover_element_rounded<'a>(
    app: &'a RecordLabsApp,
    width: f32,
    height: f32,
    radius: iced::border::Radius,
    fa: f32,
) -> Element<'a, Message> {
    portrait_faded_cover_element_rounded_with_opts(app, width, height, radius, fa, true)
}

pub(crate) fn portrait_faded_cover_element_rounded_with_opts<'a>(
    app: &'a RecordLabsApp,
    width: f32,
    height: f32,
    radius: iced::border::Radius,
    fa: f32,
    show_version_pill: bool,
) -> Element<'a, Message> {
    let mut art_stack = stack![];
    let mut has_live = false;
    if app.video_mode
        && let Some(mv_h) = app.mv_frame.clone()
    {
        has_live = true;
        art_stack = art_stack.push(
            image(mv_h)
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .opacity(fa),
        );
    } else if !app.video_mode
        && let Some(anim_h) = if app.animated_artwork {
            app.animated_cover_portrait_handle
                .clone()
                .or_else(|| app.animated_cover_handle.clone())
        } else if app.animated_switching_off {
            app.held_animated_frame.clone()
        } else {
            None
        }
    {
        has_live = true;
        art_stack = art_stack.push(
            image(anim_h)
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .opacity(fa),
        );
    }

    let (_, fade_out) = if has_live {
        RecordLabsApp::artwork_reveal_curves(app.artwork_reveal)
    } else {
        (0.0, 0.0)
    };
    let static_alpha = ((1.0 - fade_out) * fa).clamp(0.0, 1.0);
    if static_alpha > 0.01 {
        let url_opt = app
            .current_track
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref());
        let settled_w = app.window_size.width.max(320.0);
        let settled_h = (app.window_size.height.max(480.0) * 0.50).max(200.0);
        if let Some(url) = url_opt
            && let Some((sw, sh, rgba)) = app.lookup_artwork_rgba(url)
            && let Some(faded_h) =
                portrait_faded_artwork_handle(url, &rgba, sw, sh, settled_w, settled_h)
        {
            art_stack = art_stack.push(
                image(faded_h)
                    .width(Length::Fixed(width))
                    .height(Length::Fixed(height))
                    .content_fit(ContentFit::Fill)
                    .border_radius(radius)
                    .opacity(static_alpha),
            );
        } else if let Some(cached) = url_opt.and_then(|u| app.artwork_cache.get(u)) {
            art_stack = art_stack.push(
                image(cached.handle.clone())
                    .width(Length::Fixed(width))
                    .height(Length::Fixed(height))
                    .content_fit(ContentFit::Cover)
                    .border_radius(radius)
                    .opacity(static_alpha),
            );
        } else if !has_live {
            art_stack = art_stack.push(
                container(artwork_box(
                    app,
                    url_opt,
                    width.min(height),
                    0.0,
                    Icon::AudioFile,
                ))
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .clip(true)
                .style(move |_| container::Style {
                    border: Border {
                        radius,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            );
        }
    }

    if show_version_pill && app.active_counterpart.is_some() {
        art_stack = art_stack.push(
            container(track_version_toggle_pill(app, fa))
                .width(Length::Fixed(width))
                .height(Length::Fixed(height))
                .align_x(Alignment::Center)
                .align_y(iced::alignment::Vertical::Top)
                .padding(theme::pad4(38.0, 0.0, 0.0, 0.0)),
        );
    }

    art_stack
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .into()
}

fn portrait_glass_circle_btn<'a>(
    icon: Icon,
    icon_size: f32,
    fa: f32,
    on_press: Message,
) -> Element<'a, Message> {
    bouncy_icon_button(
        container(
            container(icon_svg(icon, icon_size, fade_color(Color::WHITE, fa)))
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(Length::Fixed(34.0))
        .height(Length::Fixed(34.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                1.0,
                1.0,
                1.0,
                0.16 * fa,
            ))),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: Radius::from(999.0),
            },
            ..Default::default()
        }),
        on_press,
    )
}

fn portrait_title_row<'a>(
    app: &'a RecordLabsApp,
    liked: bool,
    menu_modal: ActiveModal,
    fa: f32,
) -> Element<'a, Message> {
    let Some(track) = app.current_track.as_ref() else {
        return text("Nothing playing")
            .font(FONT_BOLD)
            .size(19)
            .color(fade_color(Color::WHITE, fa))
            .into();
    };
    let dim = Color::from_rgba(1.0, 1.0, 1.0, 0.58 * fa);
    let mut sub_row = Row::new().spacing(6).align_y(Alignment::Center);
    if track.explicit {
        sub_row = sub_row.push(explicit_badge(dim));
    }
    sub_row = sub_row.push(marquee_text(
        track.artist.clone(),
        FONT_REGULAR,
        19.0,
        dim,
        26.0,
    ));

    let like_icon = if liked {
        Icon::FavoriteFilled
    } else {
        Icon::Favorite
    };
    let can_open_artist = !rl_jvm::is_blank(&track.artist)
        && !track.artist.trim().eq_ignore_ascii_case("Unknown Artist");
    let sub_el: Element<'_, Message> = if can_open_artist {
        clickable_link_wrapper_colored(sub_row, dim, Message::OpenTrackArtist(track.clone()))
    } else {
        sub_row.into()
    };
    let title_col = fade_color(Color::WHITE, fa);
    let title_el = clickable_link_wrapper_colored(
        marquee_text(track.title.clone(), FONT_SEMIBOLD, 21.0, title_col, 29.0),
        title_col,
        Message::OpenTrackAlbum(track.clone()),
    );
    row![
        column![title_el, sub_el].spacing(2).width(Length::Fill),
        row![
            portrait_glass_circle_btn(like_icon, 17.0, fa, Message::ToggleLike(track.clone())),
            portrait_glass_circle_btn(Icon::MoreHoriz, 19.0, fa, Message::OpenModal(menu_modal)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

fn portrait_mini_header<'a>(
    app: &'a RecordLabsApp,
    liked: bool,
    menu_modal: ActiveModal,
    tap_art_msg: Option<Message>,
    hide_art: bool,
    hide_text: bool,
    fa: f32,
) -> Element<'a, Message> {
    let Some(track) = app.current_track.as_ref() else {
        return Space::new().width(0).height(0).into();
    };
    let dim = Color::from_rgba(1.0, 1.0, 1.0, 0.58 * fa);
    let art_el: Element<'a, Message> = if hide_art {
        Space::new().width(64).height(64).into()
    } else {
        artwork_box_alpha(
            app,
            track.artwork_url.as_deref(),
            64.0,
            8.0,
            Icon::AudioFile,
            fa,
        )
    };
    let art_slot: Element<'a, Message> = if let Some(msg) = tap_art_msg {
        bouncy_pill_button(art_el, msg)
    } else {
        art_el
    };
    let like_icon = if liked {
        Icon::FavoriteFilled
    } else {
        Icon::Favorite
    };

    let can_open_artist = !rl_jvm::is_blank(&track.artist)
        && !track.artist.trim().eq_ignore_ascii_case("Unknown Artist");
    let mini_title_col = fade_color(Color::WHITE, fa);
    let mini_title_el = clickable_link_wrapper_colored(
        marquee_text(
            track.title.clone(),
            FONT_SEMIBOLD,
            17.0,
            mini_title_col,
            23.0,
        ),
        mini_title_col,
        Message::OpenTrackAlbum(track.clone()),
    );
    let mut artist_row = Row::new().spacing(6).align_y(Alignment::Center);
    if track.explicit {
        artist_row = artist_row.push(explicit_badge(dim));
    }
    artist_row = artist_row.push(marquee_text(
        track.artist.clone(),
        FONT_REGULAR,
        16.0,
        dim,
        22.0,
    ));
    let mini_artist_el: Element<'_, Message> = if can_open_artist {
        clickable_link_wrapper_colored(artist_row, dim, Message::OpenTrackArtist(track.clone()))
    } else {
        artist_row.into()
    };

    let text_slot: Element<'_, Message> = if hide_text {
        Space::new()
            .width(Length::Fill)
            .height(Length::Fixed(47.0))
            .into()
    } else {
        column![mini_title_el, mini_artist_el]
            .spacing(2)
            .width(Length::Fill)
            .into()
    };

    container(
        row![
            art_slot,
            text_slot,
            row![
                portrait_glass_circle_btn(like_icon, 16.0, fa, Message::ToggleLike(track.clone())),
                portrait_glass_circle_btn(
                    Icon::MoreHoriz,
                    18.0,
                    fa,
                    Message::OpenModal(menu_modal)
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(64.0))
    .into()
}

#[derive(Default)]
struct PortraitPlainLyricsState {
    press_pos: Option<Point>,
    moved: bool,
    drag_started: bool,
}

struct PortraitPlainLyricsTapOrDrag<'a> {
    child: Element<'a, Message>,
}

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer>
    for PortraitPlainLyricsTapOrDrag<'_>
{
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        iced::advanced::widget::tree::Tag::of::<PortraitPlainLyricsState>()
    }

    fn state(&self) -> iced::advanced::widget::tree::State {
        iced::advanced::widget::tree::State::new(PortraitPlainLyricsState::default())
    }

    fn children(&self) -> Vec<iced::advanced::widget::Tree> {
        vec![iced::advanced::widget::Tree::new(&self.child)]
    }

    fn diff(&self, tree: &mut iced::advanced::widget::Tree) {
        tree.diff_children(std::slice::from_ref(&self.child));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        self.child
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        event: &Event,
        layout: iced::advanced::Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let st = tree.state.downcast_mut::<PortraitPlainLyricsState>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position()
                    && bounds.contains(pos)
                {
                    st.press_pos = Some(pos);
                    st.moved = false;
                    st.drag_started = false;
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(start) = st.press_pos
                    && let Some(pos) = cursor.position()
                {
                    let dy = pos.y - start.y;
                    let dx = pos.x - start.x;
                    if !st.drag_started && dy >= 8.0 && dy > dx.abs() * 1.1 {
                        st.moved = true;
                        st.drag_started = true;
                        shell.publish(Message::OverlayDragBegin {
                            start_y: start.y,
                            from_pill: false,
                        });
                        shell.capture_event();
                    } else if dx.hypot(dy) >= 6.0 {
                        st.moved = true;
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_tap = st.press_pos.is_some()
                    && !st.moved
                    && !st.drag_started
                    && cursor.is_over(bounds);
                st.press_pos = None;
                st.moved = false;
                st.drag_started = false;
                if was_tap {
                    shell.publish(Message::OpenOverlay(Overlay::Lyrics));
                    shell.capture_event();
                }
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    st.press_pos = Some(*position);
                    st.moved = false;
                    st.drag_started = false;
                    shell.capture_event();
                }
            }
            Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                if let Some(start) = st.press_pos {
                    let dy = position.y - start.y;
                    let dx = position.x - start.x;
                    if !st.drag_started && dy >= 8.0 && dy > dx.abs() * 1.1 {
                        st.moved = true;
                        st.drag_started = true;
                        shell.publish(Message::OverlayDragBegin {
                            start_y: start.y,
                            from_pill: false,
                        });
                        shell.capture_event();
                    } else if dx.hypot(dy) >= 6.0 {
                        st.moved = true;
                    }
                }
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. }) => {
                let was_tap = st.press_pos.is_some()
                    && !st.moved
                    && !st.drag_started
                    && bounds.contains(*position);
                st.press_pos = None;
                st.moved = false;
                st.drag_started = false;
                if was_tap {
                    shell.publish(Message::OpenOverlay(Overlay::Lyrics));
                    shell.capture_event();
                }
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                st.press_pos = None;
                st.moved = false;
                st.drag_started = false;
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.child.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }
}

fn portrait_lyrics_preview<'a>(
    app: &'a RecordLabsApp,
    wide_video: bool,
    fa: f32,
) -> Element<'a, Message> {
    let rows = build_lyrics_rows(app);
    let has_synced = !rows.is_empty();
    let preview_inner: Element<'a, Message> = if has_synced {
        view_portrait_lyrics_preview_canvas(app, wide_video, fa)
    } else if !app.plain_lyrics.is_empty() {
        let plain_el: Element<'a, Message> = container(
            text(app.plain_lyrics[0].text.clone())
                .font(FONT_SEMIBOLD)
                .size(19)
                .line_height(1.24)
                .color(Color::from_rgba(1.0, 1.0, 1.0, fa)),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([0, 24])
        .align_y(iced::alignment::Vertical::Top)
        .into();
        Element::new(PortraitPlainLyricsTapOrDrag { child: plain_el })
    } else {
        Space::new().width(Length::Fill).height(1).into()
    };

    if wide_video {
        container(preview_inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(theme::pad4(8.0, 0.0, 6.0, 0.0))
            .align_y(iced::alignment::Vertical::Top)
            .into()
    } else {
        // KMP `Main.kt:10306-10336`: preview sits inside `weight(1f)` aligned `BottomStart`,
        // with extra headroom for soft top & bottom gradient edge fades.
        container(
            container(preview_inner)
                .width(Length::Fill)
                .height(Length::Fill)
                .max_height(124.0)
                .padding(theme::pad4(2.0, 0.0, 6.0, 0.0)),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(iced::alignment::Vertical::Bottom)
        .into()
    }
}

fn portrait_local_device_label() -> String {
    let name = rl_platform::env::device_name();
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if cfg!(target_os = "ios") {
        "iPhone".to_string()
    } else if cfg!(target_os = "android") {
        "Record Labs Android".to_string()
    } else {
        "This computer".to_string()
    }
}

fn portrait_bottom_bar<'a>(
    app: &'a RecordLabsApp,
    active_tab: PortraitTab,
    fa: f32,
) -> Element<'a, Message> {
    let tab_h = if cfg!(target_os = "ios") { 46.0 } else { 54.0 };
    let tab_btn = |icon_el: Element<'a, Message>, selected: bool, on_press: Message| {
        let bg_a = if selected { 0.22 * fa } else { 0.0 };
        container(bouncy_icon_button(
            container(icon_el)
                .width(Length::Fixed(44.0))
                .height(Length::Fixed(44.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: (bg_a > 0.01)
                        .then_some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, bg_a))),
                    border: Border {
                        radius: Radius::from(12.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            on_press,
        ))
        .width(Length::Fill)
        .height(Length::Fixed(tab_h))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
    };

    let lyr_sel = active_tab == PortraitTab::Lyrics;
    let q_sel = active_tab == PortraitTab::Queue;
    let lyr_tint = fade_color(
        if lyr_sel {
            Color::WHITE
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.78)
        },
        fa,
    );
    let q_tint = fade_color(
        if q_sel {
            Color::WHITE
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.78)
        },
        fa,
    );

    let lyr_slot = super::views_browse::long_press_context_menu(
        tab_btn(
            icon_png_tinted("lyrics", LYRICS_PNG_BYTES, 24.0, lyr_tint),
            lyr_sel,
            Message::OpenOverlay(if lyr_sel {
                Overlay::Player
            } else {
                Overlay::Lyrics
            }),
        ),
        ActiveModal::LyricsProviderMenu,
    );

    let remote_owner = app
        .connect_remote_owner_id
        .as_deref()
        .and_then(|id| app.connect_devices.iter().find(|d| d.id == id));
    let remote_active = app.connect_remote_owner_id.is_some();
    let white = fade_color(Color::WHITE, fa);
    let connect_slot: Element<'a, Message> = if remote_active {
        let remote_is_phone = remote_owner.is_some_and(|d| {
            d.platform.eq_ignore_ascii_case("ios") || d.platform.eq_ignore_ascii_case("android")
        });
        let remote_icon = if remote_is_phone {
            Icon::Phone
        } else {
            Icon::Computer
        };
        let local_icon = if cfg!(any(target_os = "android", target_os = "ios")) {
            Icon::Phone
        } else {
            Icon::Computer
        };
        // KMP `PortraitPlayer.kt:384-428`: `104x36` rounded-full pill (`White 0.16`),
        // left half nested pill (`White 0.16`) with white local icon, right half transparent with white remote icon.
        container(bouncy_pill_button(
            container(
                row![
                    container(icon_svg(local_icon, 19.0, white))
                        .width(Length::FillPortion(1))
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(Color::from_rgba(
                                1.0,
                                1.0,
                                1.0,
                                0.16 * fa,
                            ))),
                            border: Border {
                                radius: Radius::from(999.0),
                                ..Default::default()
                            },
                            ..Default::default()
                        }),
                    container(icon_svg(remote_icon, 20.0, white))
                        .width(Length::FillPortion(1))
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                ]
                .width(Length::Fixed(104.0))
                .height(Length::Fixed(36.0)),
            )
            .width(Length::Fixed(104.0))
            .height(Length::Fixed(36.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    1.0,
                    1.0,
                    1.0,
                    0.16 * fa,
                ))),
                border: Border {
                    radius: Radius::from(999.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
            Message::OpenModal(ActiveModal::ConnectDevices),
        ))
        .width(Length::Fill)
        .height(Length::Fixed(tab_h))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        tab_btn(
            icon_svg(
                Icon::Connect,
                25.0,
                fade_color(Color::from_rgba(1.0, 1.0, 1.0, 0.78), fa),
            ),
            false,
            Message::OpenModal(ActiveModal::ConnectDevices),
        )
        .into()
    };

    let queue_slot = tab_btn(
        icon_svg(Icon::QueueList, 26.0, q_tint),
        q_sel,
        Message::ToggleQueuePanel,
    );

    row![lyr_slot, connect_slot, queue_slot]
        .padding([0, 18])
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .into()
}

fn portrait_connect_route_label<'a>(app: &'a RecordLabsApp, fa: f32) -> Element<'a, Message> {
    let Some(ref owner_id) = app.connect_remote_owner_id else {
        return Space::new().width(0).height(0).into();
    };
    let remote_name = app
        .connect_devices
        .iter()
        .find(|d| d.id == *owner_id)
        .map(|d| d.name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("another device");
    let local_name = portrait_local_device_label();
    container(
        text(format!("{local_name} \u{2192} {remote_name}"))
            .font(FONT_MEDIUM)
            .size(12)
            .wrapping(text::Wrapping::None)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.62 * fa)),
    )
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .padding(theme::pad4(2.0, 16.0, 0.0, 16.0))
    .into()
}

fn portrait_controls<'a>(
    app: &'a RecordLabsApp,
    active_tab: PortraitTab,
    short_portrait: bool,
    fa: f32,
) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let white = fade_color(Color::WHITE, fa);
    let scale = if short_portrait { 0.86_f32 } else { 1.0_f32 };
    let prev_btn = bouncy_icon_button(
        container(icon_svg(Icon::SkipPrevious, (40.0 * scale).round(), white))
            .width(Length::Fixed((64.0 * scale).round()))
            .height(Length::Fixed((64.0 * scale).round()))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        Message::PreviousTrack,
    );

    let play_btn =
        bouncy_play_pause_button(app, (76.0 * scale).round(), (58.0 * scale).round(), white);

    let next_btn = bouncy_icon_button(
        container(icon_svg(Icon::SkipNext, (40.0 * scale).round(), white))
            .width(Length::Fixed((64.0 * scale).round()))
            .height(Length::Fixed((64.0 * scale).round()))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        Message::NextTrack,
    );

    let transport = container(
        row![prev_btn, play_btn, next_btn]
            .spacing((34.0 * scale).round())
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .align_x(Alignment::Center);

    let (seek_to_transport_gap, transport_to_vol_gap, vol_to_bottom_gap) =
        if cfg!(target_os = "ios") {
            (
                if short_portrait { 12.0 } else { 20.0 },
                if short_portrait { 12.0 } else { 22.0 },
                if short_portrait { 4.0 } else { 10.0 },
            )
        } else {
            (
                if short_portrait { 6.0 } else { 16.0 },
                if short_portrait { 6.0 } else { 18.0 },
                if short_portrait { 4.0 } else { 14.0 },
            )
        };

    column![
        seek_section_view(app, accent, fa),
        Space::new().height(seek_to_transport_gap),
        transport,
        Space::new().height(transport_to_vol_gap),
        volume_row_view(app, fa),
        Space::new().height(vol_to_bottom_gap),
        portrait_bottom_bar(app, active_tab, fa),
    ]
    .spacing(0)
    .width(Length::Fill)
    .into()
}

fn portrait_queue_panel<'a>(
    app: &'a RecordLabsApp,
    fa: f32,
    hide_header: bool,
) -> Element<'a, Message> {
    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    enum PortraitRowMode {
        #[default]
        None,
        Pending,
        Swipe,
        Reorder,
    }

    #[derive(Debug, Default)]
    struct PortraitQueueRowGestureState {
        press_win: Option<iced::Point>,
        press_epoch: u64,
        in_handle: bool,
        in_artist: bool,
        artist_hovered: bool,
        last_dx: f32,
        mode: PortraitRowMode,
    }

    struct PortraitQueueRowGestureProgram {
        idx: usize,
        track: rl_core::models::Track,
        drag_active: bool,
    }

    impl PortraitQueueRowGestureProgram {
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
            let start_x = 62.0;
            let max_right = (bounds.width - 62.0).max(start_x);
            let rect =
                artist_text_hit_rect(&self.track.artist, 14.0, start_x, max_right, 32.0, 19.0);
            (rect.width > 2.0).then_some(rect)
        }
    }

    impl canvas::Program<Message> for PortraitQueueRowGestureProgram {
        type State = PortraitQueueRowGestureState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            if state.press_win.is_some()
                && super::should_abort_orphaned_drag(state.press_epoch, event)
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
                state.mode = PortraitRowMode::None;
                return match mode {
                    PortraitRowMode::Swipe => Some(Action::publish(Message::QueueItemSwipeEnd {
                        idx: self.idx,
                        dx,
                    })),
                    PortraitRowMode::Reorder => Some(Action::publish(Message::QueueItemDragEnd)),
                    PortraitRowMode::Pending | PortraitRowMode::None => None,
                };
            }
            if !self.drag_active && state.mode == PortraitRowMode::Reorder {
                if state.press_win.is_some() {
                    state.mode = PortraitRowMode::Swipe;
                } else {
                    state.mode = PortraitRowMode::None;
                    state.press_win = None;
                }
            }
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                    if cursor.is_over(bounds) {
                        return Some(
                            Action::publish(Message::OpenContextMenuAtPointer(
                                ActiveModal::TrackMenu(self.track.clone()),
                            ))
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
                        state.in_handle = local.x >= bounds.width - 54.0;
                        state.in_artist = !state.in_handle
                            && self.artist_rect(bounds).is_some_and(|r| r.contains(local));
                        if state.in_handle {
                            state.mode = PortraitRowMode::Reorder;
                            return Some(
                                Action::publish(Message::QueueItemDragStart {
                                    idx: self.idx,
                                    row_win_y: bounds.y,
                                    press_win_y: win.y,
                                })
                                .and_capture(),
                            );
                        }
                        state.mode = PortraitRowMode::Pending;
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    let hovered_now = state.mode == PortraitRowMode::None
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
                    if state.mode == PortraitRowMode::Pending
                        && (dx.abs() >= 6.0 || dy.abs() >= 4.0)
                    {
                        if dx.abs() > dy.abs() && dx.abs() >= 6.0 {
                            state.mode = PortraitRowMode::Swipe;
                        } else if state.in_handle && dy.abs() >= 4.0 && dy.abs() >= dx.abs() {
                            state.mode = PortraitRowMode::Reorder;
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
                            state.mode = PortraitRowMode::None;
                            return None;
                        }
                    }
                    match state.mode {
                        PortraitRowMode::Swipe => {
                            state.last_dx = dx;
                            Some(
                                Action::publish(Message::QueueItemSwipe { idx: self.idx, dx })
                                    .and_capture(),
                            )
                        }
                        PortraitRowMode::Reorder => Some(Action::capture()),
                        PortraitRowMode::Pending | PortraitRowMode::None => Some(Action::capture()),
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
                    state.mode = PortraitRowMode::None;
                    match mode {
                        PortraitRowMode::Swipe => Some(
                            Action::publish(Message::QueueItemSwipeEnd { idx: self.idx, dx })
                                .and_capture(),
                        ),
                        PortraitRowMode::Reorder => {
                            Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                        }
                        PortraitRowMode::Pending => {
                            if let Some(start) = press_start
                                && let Some(win) = cursor.position()
                                && cursor.is_over(bounds)
                                && (win.x - start.x).abs() < 8.0
                                && (win.y - start.y).abs() < 8.0
                            {
                                if in_artist {
                                    Some(
                                        Action::publish(Message::OpenTrackArtist(
                                            self.track.clone(),
                                        ))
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
                        PortraitRowMode::None => None,
                    }
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                    if let Some(local) = cursor.position_in(bounds) {
                        state.press_win = Some(*position);
                        state.press_epoch = super::left_mouse_release_epoch();
                        state.last_dx = 0.0;
                        state.in_handle = local.x >= bounds.width - 54.0;
                        state.in_artist = !state.in_handle
                            && self.artist_rect(bounds).is_some_and(|r| r.contains(local));
                        if state.in_handle {
                            state.mode = PortraitRowMode::Reorder;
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
                        state.mode = PortraitRowMode::Pending;
                        return Some(Action::request_redraw().and_capture());
                    }
                    None
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    let start = state.press_win?;
                    let dx = position.x - start.x;
                    let dy = position.y - start.y;
                    if state.mode == PortraitRowMode::Pending
                        && (dx.abs() >= 6.0 || dy.abs() >= 4.0)
                    {
                        if dx.abs() > dy.abs() && dx.abs() >= 6.0 {
                            state.mode = PortraitRowMode::Swipe;
                        } else if state.in_handle && dy.abs() >= 4.0 && dy.abs() >= dx.abs() {
                            state.mode = PortraitRowMode::Reorder;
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
                            state.mode = PortraitRowMode::None;
                            return None;
                        }
                    }
                    match state.mode {
                        PortraitRowMode::Swipe => {
                            state.last_dx = dx;
                            Some(
                                Action::publish(Message::QueueItemSwipe { idx: self.idx, dx })
                                    .and_capture(),
                            )
                        }
                        PortraitRowMode::Reorder => Some(Action::capture()),
                        PortraitRowMode::Pending | PortraitRowMode::None => Some(Action::capture()),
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
                    state.mode = PortraitRowMode::None;
                    match mode {
                        PortraitRowMode::Swipe => Some(
                            Action::publish(Message::QueueItemSwipeEnd { idx: self.idx, dx })
                                .and_capture(),
                        ),
                        PortraitRowMode::Reorder => {
                            Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                        }
                        PortraitRowMode::Pending => {
                            if let Some(start) = press_start
                                && (position.x - start.x).abs() < 12.0
                                && (position.y - start.y).abs() < 12.0
                            {
                                if in_artist {
                                    Some(
                                        Action::publish(Message::OpenTrackArtist(
                                            self.track.clone(),
                                        ))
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
                        PortraitRowMode::None => None,
                    }
                }
                Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                    let mode = state.mode;
                    let dx = state.last_dx;
                    state.press_win = None;
                    state.in_handle = false;
                    state.in_artist = false;
                    state.last_dx = 0.0;
                    state.mode = PortraitRowMode::None;
                    match mode {
                        PortraitRowMode::Swipe => Some(
                            Action::publish(Message::QueueItemSwipeEnd { idx: self.idx, dx })
                                .and_capture(),
                        ),
                        PortraitRowMode::Reorder => {
                            Some(Action::publish(Message::QueueItemDragEnd).and_capture())
                        }
                        PortraitRowMode::Pending | PortraitRowMode::None => None,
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
            if matches!(state.mode, PortraitRowMode::None | PortraitRowMode::Pending)
                && let Some(local) = cursor.position_in(bounds)
                && let Some(rect) = self.artist_rect(bounds)
                && rect.contains(local)
            {
                let uy = (rect.y + rect.height - 1.5).min(bounds.height - 2.0);
                frame.fill_rectangle(
                    iced::Point::new(rect.x, uy),
                    Size::new(rect.width, 1.15),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.58),
                );
            }
            vec![frame.into_geometry()]
        }
    }

    #[derive(Debug, Default)]
    struct PortraitQueueDragCaptureState {
        origin_win_x: Option<f32>,
        origin_win_y: Option<f32>,
        committed_y: bool,
    }

    struct PortraitQueueDragCaptureProgram {
        drag_idx: Option<usize>,
    }

    impl canvas::Program<Message> for PortraitQueueDragCaptureProgram {
        type State = PortraitQueueDragCaptureState;

        fn update(
            &self,
            state: &mut Self::State,
            event: &Event,
            bounds: Rectangle,
            cursor: mouse::Cursor,
        ) -> Option<Action<Message>> {
            let Some(idx) = self.drag_idx else {
                *state = PortraitQueueDragCaptureState::default();
                return None;
            };
            if matches!(event, Event::Window(iced::window::Event::Unfocused))
                || (rl_platform::is_primary_mouse_button_physically_down() == Some(false)
                    && matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. })))
            {
                *state = PortraitQueueDragCaptureState::default();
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
                            *state = PortraitQueueDragCaptureState::default();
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
                    *state = PortraitQueueDragCaptureState::default();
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
                        *state = PortraitQueueDragCaptureState::default();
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
                    *state = PortraitQueueDragCaptureState::default();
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

    fn portrait_queue_row_card<'a>(
        app: &'a RecordLabsApp,
        track: &'a rl_core::models::Track,
        swipe_dx: f32,
        elevated: bool,
        row_alpha: f32,
        enqueue_if_missing: bool,
    ) -> Element<'a, Message> {
        let ra = row_alpha.clamp(0.0, 1.0);
        let swipe_alpha = (1.0 - swipe_dx.abs() / 220.0).clamp(0.30, 1.0) * ra;
        let will_remove = swipe_dx.abs() >= 96.0;
        let title_col = Color::from_rgba(1.0, 1.0, 1.0, swipe_alpha);
        let artist_col = Color::from_rgba(1.0, 1.0, 1.0, 0.58 * swipe_alpha);
        let grip_col = Color::from_rgba(
            1.0,
            1.0,
            1.0,
            if elevated { 0.85 } else { 0.45 } * swipe_alpha,
        );

        let art = artwork_box_alpha_deferred(
            app,
            track.artwork_url.as_deref(),
            48.0,
            6.0,
            Icon::AudioFile,
            swipe_alpha,
            enqueue_if_missing,
        );
        let art_layer: Element<'a, Message> = if swipe_alpha < 0.99 {
            container(art)
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .into()
        } else {
            art
        };

        let show_box = elevated || swipe_dx.abs() > 0.5;
        let row_bg = if will_remove {
            Some(Background::Color(Color::from_rgba(
                0.65,
                0.14,
                0.16,
                0.42 * ra,
            )))
        } else if show_box {
            Some(Background::Color(Color::from_rgba(
                0.169, 0.176, 0.200, 0.95,
            )))
        } else {
            None
        };

        container(
            row![
                art_layer,
                column![
                    marquee_text(track.title.clone(), FONT_REGULAR, 16.0, title_col, 21.0),
                    marquee_text(track.artist.clone(), FONT_REGULAR, 14.0, artist_col, 19.0),
                ]
                .spacing(2)
                .width(Length::Fill),
                container(icon_svg(Icon::ReorderGrip, 22.0, grip_col))
                    .width(Length::Fixed(48.0))
                    .height(Length::Fixed(48.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            ]
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(60.0))
        .padding(theme::pad4(
            6.0,
            if show_box { 10.0 } else { 0.0 },
            6.0,
            if show_box { 10.0 } else { 0.0 },
        ))
        .style(move |_| container::Style {
            background: row_bg,
            border: Border {
                color: if show_box {
                    Color::from_rgba(1.0, 1.0, 1.0, if will_remove { 0.30 } else { 0.22 } * ra)
                } else {
                    Color::TRANSPARENT
                },
                width: if show_box { 1.0 } else { 0.0 },
                radius: Radius::from(if show_box { 10.0 } else { 6.0 }),
            },
            shadow: if show_box {
                iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.65 * ra),
                    offset: iced::Vector::new(0.0, 8.0),
                    blur_radius: 26.0,
                }
            } else {
                iced::Shadow::default()
            },
            ..Default::default()
        })
        .into()
    }

    let liked = app
        .current_track
        .as_ref()
        .is_some_and(|t| app.is_liked(&t.id));
    let sheet_moving = app.is_compact_sheet_flight_active();
    let header: Element<'a, Message> = if hide_header {
        Space::new()
            .width(Length::Fill)
            .height(Length::Fixed(64.0))
            .into()
    } else {
        portrait_mini_header(
            app,
            liked,
            ActiveModal::PlayerMenu,
            None,
            sheet_moving,
            sheet_moving,
            fa,
        )
    };

    let mode_btn = |icon_el: Element<'a, Message>, selected: bool, on_press: Message| {
        let bg = if selected {
            Color::from_rgba(1.0, 1.0, 1.0, 0.82 * fa)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.16 * fa)
        };
        container(bouncy_pill_button(
            container(icon_el)
                .width(Length::Fill)
                .height(Length::Fixed(42.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border {
                        radius: Radius::from(12.0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            on_press,
        ))
        .width(Length::Fill)
    };

    let selected_glyph = fade_color(Color::from_rgb(0.165, 0.145, 0.133), fa);
    let white = fade_color(Color::WHITE, fa);
    let dim = Color::from_rgba(1.0, 1.0, 1.0, 0.58 * fa);
    let (repeat_key, repeat_bytes) = match app.repeat_mode {
        RepeatMode::One => ("repeat_one", REPEAT_ONE_PNG_BYTES),
        _ => ("repeat", REPEAT_PNG_BYTES),
    };

    let mode_row = row![
        mode_btn(
            icon_png_tinted(
                "shuffle",
                SHUFFLE_PNG_BYTES,
                22.0,
                if app.shuffle_enabled {
                    selected_glyph
                } else {
                    white
                },
            ),
            app.shuffle_enabled,
            Message::ToggleShuffle,
        ),
        mode_btn(
            icon_png_tinted(
                repeat_key,
                repeat_bytes,
                22.0,
                if app.repeat_mode != RepeatMode::Off {
                    selected_glyph
                } else {
                    white
                },
            ),
            app.repeat_mode != RepeatMode::Off,
            Message::CycleRepeat,
        ),
        mode_btn(
            icon_svg(
                Icon::AllInclusive,
                24.0,
                if app.autoplay { selected_glyph } else { white },
            ),
            app.autoplay,
            Message::ToggleAutoplay(!app.autoplay),
        ),
    ]
    .spacing(12)
    .width(Length::Fill);

    let scroll_y = app.portrait_queue_scroll_y;
    let vp_h = if app.portrait_queue_viewport_h > 40.0 {
        app.portrait_queue_viewport_h
    } else {
        (app.window_size.height - 320.0).clamp(220.0, 720.0)
    };
    let bottom_fade_for_row = |content_y: f32, row_h: f32| -> f32 {
        let rel_bot = (content_y + row_h) - scroll_y;
        let fade_len = (vp_h * 0.16).max(32.0);
        let fade_start = vp_h - fade_len;
        if rel_bot <= fade_start {
            fa
        } else {
            let t = 1.0 - ((rel_bot - fade_start) / fade_len).clamp(0.0, 1.0);
            (fa * t).clamp(0.08 * fa, fa)
        }
    };

    let row_visible =
        |row_y: f32| (row_y + 60.0) >= (scroll_y - 180.0) && row_y <= (scroll_y + vp_h + 180.0);
    let mut list_col = Column::new().spacing(0).width(Length::Fill);

    // 1. History ABOVE initial scroll fold (revealed when pulling/scrolling up)
    let played = app.portrait_queue_history_items();
    if !played.is_empty() {
        list_col = list_col.push(
            container(
                row![
                    text("History")
                        .font(FONT_SEMIBOLD)
                        .size(18)
                        .color(white)
                        .width(Length::Fill),
                    bouncy_pill_button(
                        container(
                            text("Clear")
                                .font(FONT_MEDIUM)
                                .size(15)
                                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.70 * fa)),
                        )
                        .padding([4, 8]),
                        Message::ClearRecentlyPlayed,
                    ),
                ]
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fixed(38.0))
            .align_y(Alignment::Center),
        );
        for (idx, tr) in played.iter().enumerate() {
            let row_y = 38.0 + (idx as f32) * 60.0;
            let row_a = bottom_fade_for_row(row_y, 60.0);
            let art = artwork_box_alpha_deferred(
                app,
                tr.artwork_url.as_deref(),
                48.0,
                6.0,
                Icon::AudioFile,
                row_a,
                row_visible(row_y),
            );
            let mut ctx = played.clone();
            ctx.reverse();
            let ctx_idx = ctx.iter().position(|t| t.id == tr.id).unwrap_or(0);
            list_col = list_col.push(
                button(
                    row![
                        art,
                        column![
                            marquee_text(
                                tr.title.clone(),
                                FONT_REGULAR,
                                16.0,
                                fade_color(Color::WHITE, row_a),
                                21.0
                            ),
                            marquee_text(
                                tr.artist.clone(),
                                FONT_REGULAR,
                                14.0,
                                Color::from_rgba(1.0, 1.0, 1.0, 0.58 * row_a),
                                19.0
                            ),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    ]
                    .spacing(14)
                    .align_y(Alignment::Center),
                )
                .padding([6, 0])
                .width(Length::Fill)
                .height(Length::Fixed(60.0))
                .style(|_, s| theme::row_btn_style(false, s))
                .on_press(Message::PlayQueueList(ctx, ctx_idx)),
            );
        }
        list_col = list_col.push(Space::new().height(14));
    }

    // 2. `now-playing` section (`PortraitPlayer.kt:755-779`)
    list_col = list_col
        .push(header)
        .push(Space::new().height(16))
        .push(mode_row)
        .push(Space::new().height(18))
        .push(
            container(
                text("Continue Playing")
                    .font(FONT_SEMIBOLD)
                    .size(18)
                    .color(white),
            )
            .width(Length::Fill)
            .height(Length::Fixed(24.0))
            .align_y(Alignment::Center),
        );
    if app.autoplay {
        list_col = list_col.push(
            container(
                text("Autoplaying similar music")
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(dim),
            )
            .width(Length::Fill)
            .height(Length::Fixed(20.0))
            .align_y(Alignment::Center),
        );
    }
    list_col = list_col.push(Space::new().height(6));

    // 3. Up Next rows with right-side 3-line ReorderGrip & swipe-to-remove (NO `X` buttons)
    let drag_active = app.queue_drag.is_some();
    let up_next_start = app.queue_index.saturating_add(1);
    let up_base_y = app.portrait_queue_upnext_base_y();
    let up_next_len = app.queue.len().saturating_sub(up_next_start);
    let up_next_h: f32 = if up_next_len == 0 {
        list_col = list_col.push(
            container(
                text("Nothing up next")
                    .font(FONT_REGULAR)
                    .size(14)
                    .color(dim),
            )
            .width(Length::Fill)
            .height(Length::Fixed(76.0))
            .align_y(Alignment::Center),
        );
        76.0
    } else {
        for (up_i, idx) in (up_next_start..app.queue.len()).enumerate() {
            let tr = &app.queue[idx];
            let is_floating = app.queue_drag.is_some_and(|d| d.idx == idx);
            let swipe_dx = app
                .queue_swipe_row
                .and_then(|(si, dx)| if si == idx { Some(dx) } else { None })
                .unwrap_or(0.0);
            let row_y = up_base_y + (up_i as f32) * 60.0;
            let row_a = bottom_fade_for_row(row_y, 60.0);

            let row_inner: Element<'a, Message> = if is_floating {
                Space::new()
                    .width(Length::Fill)
                    .height(Length::Fixed(60.0))
                    .into()
            } else {
                portrait_queue_row_card(app, tr, swipe_dx, false, row_a, row_visible(row_y))
            };

            let row_widget: Element<'a, Message> = stack![
                super::chrome::translate_xy(swipe_dx, 0.0, row_inner),
                Canvas::new(PortraitQueueRowGestureProgram {
                    idx,
                    track: tr.clone(),
                    drag_active,
                })
                .width(Length::Fill)
                .height(Length::Fixed(60.0)),
            ]
            .into();

            let row_offset_y = super::state::queue_row_key_at(&app.queue, idx)
                .and_then(|k| app.queue_row_offsets.get(&k))
                .map(|s| s.offset_y)
                .unwrap_or(0.0);
            list_col = list_col.push(super::chrome::translate_y_public(row_offset_y, row_widget));
        }
        (up_next_len as f32) * 60.0
    };

    // 4. End-room spacer so `now-playing` always pins cleanly at top on open (`PortraitPlayer.kt:790-797`)
    let end_room = (vp_h - app.portrait_queue_now_section_h() - up_next_h + 12.0).max(0.0);
    if end_room > 1.0 {
        list_col = list_col.push(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(end_room)),
        );
    }

    let ghost_layer: Element<'a, Message> = if let Some(drag) = app.queue_drag
        && let Some(track) = app.queue.get(drag.idx)
    {
        let min_top = (up_base_y - scroll_y).max(0.0);
        let ghost_top = drag.ghost_top.max(min_top);
        container(
            column![
                Space::new()
                    .width(Length::Fill)
                    .height(Length::Fixed(ghost_top)),
                portrait_queue_row_card(app, track, 0.0, true, fa, true),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into()
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let scroller = scrollable(list_col)
        .id(portrait_queue_scroll_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .on_scroll(|vp| Message::PortraitQueueScrolled {
            y: vp.absolute_offset().y,
            viewport_h: vp.bounds().height,
        });

    let locked_scroller = super::views_browse::queue_scroll_lock_scrollable(
        scroller,
        app.portrait_queue_scroll_y,
        app.portrait_queue_history_offset_y(),
    );

    stack![
        super::views_browse::vertical_drag_scrollable_ex(locked_scroller, None, 56.0),
        ghost_layer,
        Canvas::new(PortraitQueueDragCaptureProgram {
            drag_idx: app.queue_drag.map(|d| d.idx),
        })
        .width(Length::Fill)
        .height(Length::Fill),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

#[derive(Debug, Default)]
struct PortraitMediaHoverState {
    hovered: bool,
}

struct PortraitMediaHoverTap<'a> {
    child: Element<'a, Message>,
}

impl Widget<Message, iced::Theme, iced::Renderer> for PortraitMediaHoverTap<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PortraitMediaHoverState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(PortraitMediaHoverState::default())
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
        operation: &mut dyn Operation,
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

        let st = tree.state.downcast_mut::<PortraitMediaHoverState>();
        let bounds = layout.bounds();
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if cursor.is_over(bounds) {
                    if !st.hovered {
                        st.hovered = true;
                        shell.publish(Message::ArtworkHoverChanged(true));
                    }
                    shell.publish(Message::ArtworkPointerMoved);
                } else if st.hovered {
                    st.hovered = false;
                    shell.publish(Message::ArtworkHoverChanged(false));
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if st.hovered {
                    st.hovered = false;
                    shell.publish(Message::ArtworkHoverChanged(false));
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if cursor.is_over(bounds) =>
            {
                if !st.hovered {
                    st.hovered = true;
                    shell.publish(Message::ArtworkHoverChanged(true));
                }
                shell.publish(Message::ArtworkPointerMoved);
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                if bounds.contains(*position) =>
            {
                shell.publish(Message::ArtworkPointerMoved);
            }
            _ => {}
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
        self.child.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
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
        self.child.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.child.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

fn portrait_media_hover_tap<'a>(child: Element<'a, Message>) -> Element<'a, Message> {
    Element::new(PortraitMediaHoverTap { child })
}

fn portrait_controls_bottom_pad(short_portrait: bool) -> f32 {
    if cfg!(target_os = "ios") {
        if short_portrait { 2.0 } else { 4.0 }
    } else if short_portrait {
        14.0
    } else {
        36.0
    }
}

fn view_portrait_player_overlay<'a>(
    app: &'a RecordLabsApp,
    fa: f32,
    with_backdrop: bool,
) -> Element<'a, Message> {
    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let short_portrait = app.is_short_portrait();
    let liked = app
        .current_track
        .as_ref()
        .is_some_and(|t| app.is_liked(&t.id));
    let bottom_pad = portrait_controls_bottom_pad(short_portrait) + safe_bar_bottom;

    let bg_slot: Element<'_, Message> = if with_backdrop {
        render_player_backdrop(app)
    } else {
        Space::new().width(0).height(0).into()
    };

    let pin_pending = app.pending_portrait_queue_pin && !app.portrait_queue_pin_ready;
    let q_t = if pin_pending {
        0.0
    } else {
        ease_out_cubic(app.player_queue_anim.clamp(0.0, 1.0))
    };
    let active_tab = if app.player_queue_open || q_t >= 0.5 {
        PortraitTab::Queue
    } else {
        PortraitTab::None
    };

    let main_alpha = (fa * (1.0 - q_t)).clamp(0.0, 1.0);
    let queue_alpha = (fa * q_t).clamp(0.0, 1.0);
    let hide_static_art = app.overlay_swap_from.is_some() || app.is_compact_sheet_flight_active();

    let win_w = app.window_size.width.max(320.0);
    let win_h = app.window_size.height.max(480.0);
    let cover_h = (win_h * 0.50).max(200.0);
    let vs = app.portrait_video_shape_tween.value.clamp(0.0, 1.0);
    let ws = app.portrait_wide_shape_tween.value.clamp(0.0, 1.0);
    let box_h = if app.portrait_box_h_tween.value > 50.0 {
        app.portrait_box_h_tween.value
    } else {
        cover_h
    };
    let wide_video = ws > 0.35 || (app.video_mode && app.mv_aspect_ratio > 1.05);

    let main_top_layer: Element<'a, Message> = if main_alpha > 0.01 {
        let top_media: Element<'a, Message> = if hide_static_art {
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(box_h))
                .into()
        } else {
            let t = app.overlay_anim.clamp(0.0, 1.0);
            let open_edge = ((1.0 - t) * 10.0 + app.overlay_drag_y.max(0.0) / 16.0).clamp(0.0, 1.0);
            let top_pad = (56.0 + safe_top) * ws;
            let side_pad = 16.0 * ws + safe_left.max(safe_right);
            let bot_pad = 8.0 * ws;
            let inner_w = (win_w - side_pad * 2.0).max(120.0);
            let inner_h = (box_h - top_pad - bot_pad).max(120.0);
            let base_top_r = 24.0 * open_edge;
            let r_top = base_top_r + (14.0 - base_top_r) * vs;
            let r_bot = 14.0 * vs;
            let box_rad = iced::border::Radius {
                top_left: r_top,
                top_right: r_top,
                bottom_right: r_bot,
                bottom_left: r_bot,
            };

            let mut media_stack = stack![];
            // 1. Live or held video layer smoothly crossfades in/out across audio <-> video
            let mv_handle = if app.video_mode {
                app.mv_frame.clone()
            } else {
                app.held_mv_frame.clone()
            };
            let video_alpha = if app.mv_fullscreen_anim > 0.01 {
                0.0
            } else if app.video_mode && app.mv_frame.is_some() {
                (vs.max(app.artwork_reveal) * main_alpha).clamp(0.0, 1.0)
            } else if app.held_mv_frame.is_some() {
                (vs * main_alpha).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let vid_fit = if app.mv_aspect_ratio < 0.95 {
                ContentFit::Contain
            } else {
                ContentFit::Cover
            };
            if video_alpha > 0.01
                && let Some(mv_h) = mv_handle
            {
                if let Some(prev_mv) = app.mv_prev_frame.clone()
                    && app.video_mode
                {
                    media_stack = media_stack.push(
                        image(prev_mv)
                            .width(Length::Fixed(inner_w))
                            .height(Length::Fixed(inner_h))
                            .content_fit(vid_fit)
                            .border_radius(box_rad)
                            .opacity(video_alpha),
                    );
                }
                media_stack = media_stack.push(
                    image(mv_h)
                        .width(Length::Fixed(inner_w))
                        .height(Length::Fixed(inner_h))
                        .content_fit(vid_fit)
                        .border_radius(box_rad)
                        .opacity(video_alpha),
                );
            }

            // 2. Unfaded cover bridge while video stream finishes revealing
            let bridge_alpha = if vs > 0.01 && video_alpha < main_alpha * 0.99 {
                ((main_alpha - video_alpha) * vs).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if bridge_alpha > 0.01
                && let Some(url) = app
                    .current_track
                    .as_ref()
                    .and_then(|t| t.artwork_url.as_deref())
                && let Some(cached) = app.artwork_cache.get(url)
            {
                media_stack = media_stack.push(
                    image(cached.handle.clone())
                        .width(Length::Fixed(inner_w))
                        .height(Length::Fixed(inner_h))
                        .content_fit(ContentFit::Cover)
                        .border_radius(box_rad)
                        .opacity(bridge_alpha),
                );
            }

            // 3. KMP bottom-faded audio artwork layer (opacity 1 -> 0 as vs goes 0 -> 1)
            let faded_alpha = ((1.0 - vs) * main_alpha).clamp(0.0, 1.0);
            if faded_alpha > 0.01 {
                media_stack = media_stack.push(portrait_faded_cover_element_rounded_with_opts(
                    app,
                    inner_w,
                    inner_h,
                    box_rad,
                    faded_alpha,
                    false,
                ));
            }

            // 4. Fullscreen button on live video fading with video shape
            if app.video_mode && app.mv_frame.is_some() && vs * main_alpha > 0.02 {
                let fs_a = (vs * main_alpha).clamp(0.0, 1.0);
                media_stack = media_stack.push(
                    container(bouncy_icon_button(
                        liquid_glass(
                            container(icon_svg(
                                Icon::Fullscreen,
                                15.0,
                                fade_color(Color::WHITE, fs_a),
                            ))
                            .padding(6),
                            LiquidGlassMode::Clear,
                            -1.0,
                        )
                        .capture_layer(2)
                        .border_alpha(0.22 * fs_a)
                        .fallback_tint(Color::BLACK, 0.35 * fs_a),
                        Message::ToggleMvFullscreen(true),
                    ))
                    .width(Length::Fixed(inner_w))
                    .height(Length::Fixed(inner_h))
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Bottom)
                    .padding(10),
                );
            }

            let media_box = container(
                container(media_stack)
                    .width(Length::Fixed(inner_w))
                    .height(Length::Fixed(inner_h))
                    .clip(true)
                    .style(move |_| container::Style {
                        border: Border {
                            radius: box_rad,
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
            )
            .width(Length::Fill)
            .height(Length::Fixed(box_h))
            .padding(theme::pad4(top_pad, side_pad, bot_pad, side_pad))
            .align_x(Alignment::Center);

            let mut outer_layers = stack![media_box]
                .width(Length::Fill)
                .height(Length::Fixed(box_h));
            if app.active_counterpart.is_some() {
                outer_layers = outer_layers.push(
                    container(track_version_toggle_pill(app, main_alpha))
                        .width(Length::Fill)
                        .height(Length::Fixed(box_h))
                        .align_x(Alignment::Center)
                        .align_y(iced::alignment::Vertical::Top)
                        .padding(theme::pad4(44.0 + safe_top, 0.0, 0.0, 0.0)),
                );
            }
            portrait_media_hover_tap(outer_layers.into())
        };

        let bottom_meta = container(
            column![
                portrait_lyrics_preview(app, wide_video, main_alpha),
                container(portrait_title_row(
                    app,
                    liked,
                    ActiveModal::PlayerMenu,
                    main_alpha
                ))
                .padding(theme::pad4(0.0, 24.0, 0.0, 24.0))
                .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill);

        column![top_media, bottom_meta]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let mount_queue = queue_alpha > 0.01 || app.player_queue_open || app.player_queue_anim > 0.005;
    let queue_top_layer: Element<'a, Message> = if mount_queue {
        container(portrait_queue_panel(app, queue_alpha, false))
            .padding(theme::pad4(
                40.0 + safe_top,
                24.0 + safe_right,
                0.0,
                24.0 + safe_left,
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let top_content = stack![main_top_layer, queue_top_layer]
        .width(Length::Fill)
        .height(Length::Fill);

    let controls_top_pad = if cfg!(target_os = "ios") { 8.0 } else { 12.0 };
    let controls_wrap = container(portrait_controls(app, active_tab, short_portrait, fa))
        .padding(theme::pad4(
            controls_top_pad,
            24.0 + safe_right,
            bottom_pad,
            24.0 + safe_left,
        ))
        .width(Length::Fill);

    let route_label_bottom_pad = if cfg!(target_os = "ios") {
        (safe_bar_bottom - 14.0).max(4.0)
    } else {
        (bottom_pad - 22.0).max(4.0)
    };
    let route_label_layer = container(portrait_connect_route_label(app, fa))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(theme::pad4(0.0, 0.0, route_label_bottom_pad, 0.0));

    let body = stack![
        column![top_content, controls_wrap]
            .width(Length::Fill)
            .height(Length::Fill),
        route_label_layer,
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    stack![
        bg_slot,
        Canvas::new(DragBackdropProgram)
            .width(Length::Fill)
            .height(Length::Fill),
        body,
        centered_dismiss_pill_layer(app, fa),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn view_portrait_lyrics_overlay<'a>(
    app: &'a RecordLabsApp,
    fa: f32,
    with_backdrop: bool,
) -> Element<'a, Message> {
    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let short_portrait = app.is_short_portrait();
    let liked = app
        .current_track
        .as_ref()
        .is_some_and(|t| app.is_liked(&t.id));
    let bottom_pad = portrait_controls_bottom_pad(short_portrait) + safe_bar_bottom;

    let bg_slot: Element<'_, Message> = if with_backdrop {
        render_player_backdrop(app)
    } else {
        Space::new().width(0).height(0).into()
    };

    let pin_pending = app.pending_portrait_queue_pin && !app.portrait_queue_pin_ready;
    let q_t = if pin_pending {
        0.0
    } else {
        ease_out_cubic(app.player_queue_anim.clamp(0.0, 1.0))
    };
    let active_tab = if app.player_queue_open || q_t >= 0.5 {
        PortraitTab::Queue
    } else {
        PortraitTab::Lyrics
    };

    let lyrics_alpha = (fa * (1.0 - q_t)).clamp(0.0, 1.0);
    let queue_alpha = (fa * q_t).clamp(0.0, 1.0);
    let queue_settled = q_t >= 0.995;
    let hide_mini_art = app.overlay_swap_from.is_some();
    let ctrl_t = ease_out_cubic(app.lyrics_controls_anim.clamp(0.0, 1.0));
    let ctrl_fa = (fa * ctrl_t).clamp(0.0, 1.0);

    let lyrics_top_layer: Element<'a, Message> = if lyrics_alpha > 0.01 {
        let accent = app.effective_accent();
        let loading_a = (lyrics_alpha * ease_out_cubic(app.lyrics_loading_fade)).clamp(0.0, 1.0);
        let content_eased = ease_out_cubic(app.lyrics_content_fade.clamp(0.0, 1.0));
        let content_a = (lyrics_alpha * content_eased).clamp(0.0, 1.0);
        let appear_offset_y = (1.0 - content_eased) * 14.0;

        let content_layer: Element<'a, Message> = if !app.lyrics_loading && content_a > 0.01 {
            if !app.rich_lyrics.is_empty() || !app.plain_lyrics.is_empty() {
                let mut lyrics_stack = stack![view_lyrics_canvas_with_alpha_offset(
                    app,
                    content_a,
                    appear_offset_y,
                )];
                if app.lyrics_manual_offset.abs() > 24.0 && content_a > 0.05 {
                    let sync_btn = bouncy_pill_button(
                        liquid_glass(
                            container(
                                row![
                                    icon_svg(Icon::Sync, 18.0, fade_color(Color::WHITE, content_a)),
                                    text("Sync")
                                        .font(FONT_SEMIBOLD)
                                        .size(14)
                                        .color(fade_color(Color::WHITE, content_a)),
                                ]
                                .spacing(7)
                                .align_y(Alignment::Center),
                            )
                            .padding([9, 16]),
                            LiquidGlassMode::Clear,
                            -1.0,
                        )
                        .capture_layer(2)
                        .panel_unfold(1.0, 1.0, 0.5, 0.5, content_a)
                        .border_alpha(0.16 * content_a)
                        .fallback_tint(Color::WHITE, 0.12 * content_a),
                        Message::SyncLyricsScroll,
                    );
                    lyrics_stack = lyrics_stack.push(
                        container(sync_btn)
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::End)
                            .padding(theme::pad4(0.0, 0.0, 8.0, 0.0)),
                    );
                }
                lyrics_stack.width(Length::Fill).height(Length::Fill).into()
            } else {
                let fallback = app
                    .lyrics_error
                    .clone()
                    .unwrap_or_else(|| "No lyrics available for this track.".into());
                container(
                    column![
                        text(fallback)
                            .font(FONT_MEDIUM)
                            .size(16)
                            .color(fade_color(TEXT_SECONDARY, content_a)),
                        bouncy_pill_button(
                            container(
                                text("Search lyrics…")
                                    .font(FONT_MEDIUM)
                                    .size(13)
                                    .color(fade_color(Color::WHITE, content_a)),
                            )
                            .padding([9, 18])
                            .style(move |_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(
                                    accent.r,
                                    accent.g,
                                    accent.b,
                                    0.26 * content_a,
                                ))),
                                border: Border {
                                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.24 * content_a),
                                    width: 1.0,
                                    radius: Radius::from(999.0),
                                },
                                ..Default::default()
                            }),
                            Message::OpenModal(ActiveModal::LyricsSearch {
                                title: app
                                    .lyrics_source_track
                                    .as_ref()
                                    .or(app.current_track.as_ref())
                                    .map(|t| t.title.clone())
                                    .unwrap_or_default(),
                                artist: app
                                    .lyrics_source_track
                                    .as_ref()
                                    .or(app.current_track.as_ref())
                                    .map(|t| t.artist.clone())
                                    .unwrap_or_default(),
                                show_results: false,
                                loading: false,
                                candidates: Vec::new(),
                                expanded_idx: None,
                            }),
                        ),
                    ]
                    .spacing(12)
                    .align_x(Alignment::Center),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([0, 24])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
            }
        } else {
            Space::new().width(Length::Fill).height(Length::Fill).into()
        };

        let loading_layer: Element<'a, Message> = if loading_a > 0.01 {
            container(
                text("Fetching synced lyrics…")
                    .font(FONT_MEDIUM)
                    .size(18)
                    .color(fade_color(TEXT_SECONDARY, loading_a)),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            Space::new().width(Length::Fill).height(Length::Fill).into()
        };

        let lyrics_body: Element<'a, Message> = stack![content_layer, loading_layer]
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

        let translate_btn: Element<'a, Message> = animated_collapse_y(
            ctrl_t,
            container(super::views_browse::long_press_context_menu(
                bouncy_icon_button(
                    container(icon_svg(
                        Icon::Translate,
                        20.0,
                        if app.lyrics_translate_enabled {
                            fade_color(Color::from_rgb(0.165, 0.145, 0.133), ctrl_fa)
                        } else {
                            fade_color(Color::WHITE, ctrl_fa)
                        },
                    ))
                    .width(Length::Fixed(42.0))
                    .height(Length::Fixed(42.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(if app.lyrics_translate_enabled {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.86 * ctrl_fa)
                        } else {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.18 * ctrl_fa)
                        })),
                        border: Border {
                            radius: Radius::from(12.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    Message::ToggleTranslateLyrics(!app.lyrics_translate_enabled),
                ),
                ActiveModal::TranslateProviderMenu,
            ))
            .width(Length::Fill)
            .align_x(Alignment::End),
        );

        container(
            column![
                Space::new().width(Length::Fill).height(Length::Fixed(64.0)),
                Space::new().height(6),
                container(lyrics_body)
                    .width(Length::Fill)
                    .height(Length::Fill),
                container(translate_btn)
                    .padding(theme::pad4(0.0, 24.0, 0.0, 24.0))
                    .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .padding(theme::pad4(
            40.0 + safe_top,
            safe_right,
            14.0 * (1.0 - ctrl_t),
            safe_left,
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let mount_queue = queue_alpha > 0.01 || app.player_queue_open || app.player_queue_anim > 0.005;
    let queue_top_layer: Element<'a, Message> = if mount_queue {
        container(portrait_queue_panel(app, queue_alpha, !queue_settled))
            .padding(theme::pad4(
                40.0 + safe_top,
                24.0 + safe_right,
                0.0,
                24.0 + safe_left,
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let shared_header_layer: Element<'a, Message> = if !queue_settled {
        container(portrait_mini_header(
            app,
            liked,
            if q_t < 0.5 {
                ActiveModal::LyricsPageMenu
            } else {
                ActiveModal::PlayerMenu
            },
            if q_t < 0.5 {
                Some(Message::OpenOverlay(Overlay::Player))
            } else {
                None
            },
            hide_mini_art || app.is_compact_sheet_flight_active(),
            app.is_compact_sheet_flight_active(),
            fa,
        ))
        .padding(theme::pad4(
            40.0 + safe_top,
            24.0 + safe_right,
            0.0,
            24.0 + safe_left,
        ))
        .width(Length::Fill)
        .into()
    } else {
        Space::new().width(0).height(0).into()
    };

    let top_content = stack![lyrics_top_layer, queue_top_layer, shared_header_layer]
        .width(Length::Fill)
        .height(Length::Fill);

    let controls_top_pad = if cfg!(target_os = "ios") { 8.0 } else { 12.0 };
    let controls_wrap: Element<'a, Message> = animated_collapse_y(
        ctrl_t,
        container(portrait_controls(app, active_tab, short_portrait, ctrl_fa))
            .padding(theme::pad4(
                controls_top_pad,
                24.0 + safe_right,
                bottom_pad,
                24.0 + safe_left,
            ))
            .width(Length::Fill),
    );

    let route_label_bottom_pad = if cfg!(target_os = "ios") {
        (safe_bar_bottom - 14.0).max(4.0)
    } else {
        (bottom_pad - 22.0).max(4.0)
    };
    let route_label_layer: Element<'a, Message> = if ctrl_t > 0.05 {
        container(portrait_connect_route_label(app, ctrl_fa))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(iced::alignment::Vertical::Bottom)
            .padding(theme::pad4(0.0, 0.0, route_label_bottom_pad, 0.0))
            .into()
    } else {
        Space::new().width(0).height(0).into()
    };

    let body = stack![
        column![top_content, controls_wrap]
            .width(Length::Fill)
            .height(Length::Fill),
        route_label_layer,
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    stack![
        bg_slot,
        Canvas::new(DragBackdropProgram)
            .width(Length::Fill)
            .height(Length::Fill),
        body,
        centered_dismiss_pill_layer(app, fa),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

pub fn view_player_overlay(app: &RecordLabsApp) -> Element<'_, Message> {
    view_player_overlay_layer(app, 1.0, true)
}

pub fn view_player_overlay_layer(
    app: &RecordLabsApp,
    fade_alpha: f32,
    with_backdrop: bool,
) -> Element<'_, Message> {
    if app.is_compact_layout() {
        return view_portrait_player_overlay(app, fade_alpha.clamp(0.0, 1.0), with_backdrop);
    }
    let fa = fade_alpha.clamp(0.0, 1.0);
    let accent = app.effective_accent();
    let liked = app
        .current_track
        .as_ref()
        .is_some_and(|t| app.is_liked(&t.id));

    let page_w = app.window_size.width.max(700.0);
    let page_h = app.window_size.height.max(320.0);
    let phone_landscape = page_h < 540.0;
    let compact_android_tablet = cfg!(target_os = "android") && !phone_landscape && page_h < 680.0;
    let mid_android_tablet =
        cfg!(target_os = "android") && !phone_landscape && (680.0..780.0).contains(&page_h);
    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let header_room = 64.0 * app.header_slide_anim.clamp(0.0, 1.0);
    let q_width = app.landscape_overlay_queue_width(Overlay::Player);
    let avail_w = (page_w - q_width - 84.0).max(200.0);
    let (raw_art_w, raw_art_h) =
        artwork_box_size(app.player_edge_tween.value, app.mv_aspect_tween.value);
    let (art_w, art_h) = clamp_landscape_player_artwork_size(
        raw_art_w,
        raw_art_h,
        page_h,
        header_room,
        safe_top,
        safe_bar_bottom,
        cfg!(target_os = "android"),
    );
    let controls_width = if phone_landscape {
        (avail_w - art_w - 28.0).clamp(260.0, 440.0)
    } else if cfg!(target_os = "android") {
        art_w.min(avail_w)
    } else {
        art_w.max(360.0).min(avail_w.max(360.0))
    };

    let cover_inner: Element<'_, Message> = if app.is_landscape_artwork_morph_active() {
        Space::new()
            .width(Length::Fixed(art_w))
            .height(Length::Fixed(art_h))
            .into()
    } else {
        container(player_artwork_widget(app, art_w, art_h, 12.0, fa))
            .style(move |_| artwork_shadow_style(12.0))
            .into()
    };
    let cover = app.wrap_landscape_artwork_target_probe(
        Overlay::Player,
        art_w,
        art_h,
        q_width,
        cover_inner,
    );

    let (t_edge, t_play, t_skip, t_mode, t_gap, col_spacing) = if phone_landscape {
        (20.0, 44.0, 24.0, 18.0, 18.0, 4)
    } else if compact_android_tablet {
        let s = if controls_width < 320.0 {
            (controls_width / 320.0).clamp(0.76, 1.0)
        } else {
            1.0
        };
        (22.0 * s, 50.0 * s, 26.0 * s, 18.0 * s, 22.0 * s, 5)
    } else if controls_width < 340.0 {
        let s = (controls_width / 340.0).clamp(0.76, 1.0);
        (26.0 * s, 64.0 * s, 32.0 * s, 22.0 * s, 28.0 * s, 7)
    } else {
        (26.0, 64.0, 32.0, 22.0, 28.0, 8)
    };
    let controls_col = column![
        title_artist_action_row(
            app,
            liked,
            ActiveModal::PlayerMenu,
            phone_landscape,
            phone_landscape || compact_android_tablet,
            fa
        ),
        seek_section_view(app, accent, fa),
        transport_controls_row(
            app,
            accent,
            controls_width,
            t_edge,
            t_play,
            t_skip,
            t_mode,
            t_gap,
            fa,
        ),
        volume_row_view(app, fa),
    ]
    .spacing(col_spacing)
    .width(Length::Fixed(controls_width));

    let center_player_inner: Element<'_, Message> = if phone_landscape {
        row![cover, controls_col]
            .spacing(24)
            .align_y(Alignment::Center)
            .into()
    } else {
        let stack_gap = if compact_android_tablet {
            12
        } else if mid_android_tablet {
            16
        } else {
            20
        };
        column![cover, controls_col]
            .spacing(stack_gap)
            .align_x(Alignment::Center)
            .into()
    };
    let center_player = container(center_player_inner)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    let pad_top = (if phone_landscape {
        12.0 + header_room * 0.5
    } else if compact_android_tablet {
        16.0 + header_room
    } else if mid_android_tablet {
        22.0 + header_room
    } else {
        28.0 + header_room
    }) + safe_top;
    let pad_bot = (if phone_landscape {
        24.0
    } else if compact_android_tablet {
        20.0
    } else if mid_android_tablet {
        28.0
    } else {
        82.0
    }) + safe_bar_bottom;
    let content_body: Element<'_, Message> = if q_width > 2.0 {
        row![
            container(view_queue_panel_width_side(app, q_width, false))
                .padding(theme::pad4(
                    8.0 + safe_top,
                    0.0,
                    8.0 + safe_bar_bottom,
                    8.0 + safe_left
                ))
                .height(Length::Fill),
            container(center_player)
                .padding(theme::pad4(pad_top, 32.0 + safe_right, pad_bot, 16.0))
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .spacing(8)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        container(center_player)
            .padding(theme::pad4(
                pad_top,
                36.0 + safe_right,
                pad_bot,
                36.0 + safe_left,
            ))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    };

    let bg_slot: Element<'_, Message> = if with_backdrop {
        render_player_backdrop(app)
    } else {
        Space::new().width(0).height(0).into()
    };

    let corners_alpha = (fa * app.player_corners_alpha).clamp(0.0, 1.0);
    let hide_cursor = app.player_corners_idle_secs >= 3.0
        && app.player_corners_alpha <= 0.05
        && !app.player_queue_open
        && app.active_modal.is_none()
        && !app.player_header_visible
        && !app.search_dropdown_open
        && !app.mv_fullscreen;

    with_idle_cursor_guard(
        hide_cursor,
        stack![
            bg_slot,
            Canvas::new(DragBackdropProgram)
                .width(Length::Fill)
                .height(Length::Fill),
            content_body,
            landscape_corners(
                app,
                false,
                if q_width > 2.0 { q_width } else { 0.0 },
                corners_alpha,
            ),
            centered_dismiss_pill_layer(app, corners_alpha),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. LYRICS OVERLAY (`LyricsPage` `Main.kt:11461-11588`)
// ---------------------------------------------------------------------------

pub(crate) fn kmp_lyrics_artwork_size(
    page_w: f32,
    page_h: f32,
    q_width: f32,
    header_room: f32,
) -> f32 {
    let container_w = (page_w - q_width).max(520.0);
    if page_h < 540.0 {
        let controls_below = 148.0;
        let header_clear = 40.0 + header_room * 0.5;
        let avail_h = (page_h - header_clear - controls_below).max(72.0);
        return (container_w * 0.24).min(avail_h).clamp(80.0, 180.0);
    }
    let short_vp = page_h < 900.0;
    let ultra_short = page_h < 700.0;
    let controls_below = 210.0;
    let header_clear = 84.0;
    let mut h_limit = if short_vp {
        (page_h * 0.58).min((page_h - header_clear * 2.0) / 0.88 - controls_below)
    } else {
        page_h * 0.58
    };
    if header_room > 0.5 {
        h_limit = h_limit.min((page_h - header_room * 2.0 - 48.0) / 0.88 - controls_below);
    }
    let min_art = if ultra_short {
        180.0
    } else if short_vp {
        240.0
    } else {
        360.0
    };
    let art_here = (container_w * 0.30).min(h_limit).max(min_art);
    let max_ceiling = art_here.max(((container_w - 100.0) * 0.50 / 0.88).max(180.0));
    let kmp_art_dp = ((container_w + q_width) * 0.30)
        .min(h_limit)
        .max(min_art)
        .min(max_ceiling);
    (kmp_art_dp * 0.88).clamp(160.0, ((container_w - 100.0) * 0.48).max(160.0))
}

pub fn view_lyrics_overlay(app: &RecordLabsApp) -> Element<'_, Message> {
    view_lyrics_overlay_layer(app, 1.0, true)
}

pub fn view_lyrics_overlay_layer(
    app: &RecordLabsApp,
    fade_alpha: f32,
    with_backdrop: bool,
) -> Element<'_, Message> {
    if app.is_compact_layout() {
        return view_portrait_lyrics_overlay(app, fade_alpha.clamp(0.0, 1.0), with_backdrop);
    }
    let fa = fade_alpha.clamp(0.0, 1.0);
    let accent = app.effective_accent();
    let liked = app
        .current_track
        .as_ref()
        .is_some_and(|t| app.is_liked(&t.id));

    let page_h = app.window_size.height.max(320.0);
    let phone_landscape = page_h < 540.0;
    let header_room = 64.0 * app.header_slide_anim.clamp(0.0, 1.0);
    let q_width = app.landscape_overlay_queue_width(Overlay::Lyrics);
    let short_vp = page_h < 900.0;

    let (safe_top, _safe_right, safe_bar_bottom, _safe_left) = app.safe_bar_insets();
    let (raw_art_w, raw_art_h) =
        artwork_box_size(app.lyrics_edge_tween.value, app.mv_aspect_tween.value);
    let (art_w, art_h) = clamp_landscape_lyrics_artwork_size(
        raw_art_w,
        raw_art_h,
        page_h,
        header_room,
        safe_top,
        safe_bar_bottom,
    );
    let cover_inner: Element<'_, Message> = if app.is_landscape_artwork_morph_active() {
        Space::new()
            .width(Length::Fixed(art_w))
            .height(Length::Fixed(art_h))
            .into()
    } else {
        container(player_artwork_widget(app, art_w, art_h, 14.0, fa))
            .style(|_| artwork_shadow_style(14.0))
            .into()
    };
    let cover = app.wrap_landscape_artwork_target_probe(
        Overlay::Lyrics,
        art_w,
        art_h,
        q_width,
        cover_inner,
    );

    let (edge_ic, play_ic, skip_ic, mode_ic, max_gap) = if phone_landscape {
        (18.0, 36.0, 20.0, 16.0, 12.0)
    } else if short_vp {
        (21.0, 44.0, 24.0, 18.0, 18.0)
    } else {
        (24.0, 54.0, 28.0, 20.0, 26.0)
    };
    let panel_w = if phone_landscape {
        art_w.max(240.0)
    } else {
        art_w
    };

    // KMP `LyricsControlPanel`: exact same full transport + seek + volume width-matched to artwork/video
    let left_panel = container(
        column![
            cover,
            Space::new()
                .width(1)
                .height(if phone_landscape { 0 } else { 2 }),
            title_artist_action_row(app, liked, ActiveModal::LyricsPageMenu, true, short_vp, fa),
            seek_section_view(app, accent, fa),
            transport_controls_row(
                app, accent, panel_w, edge_ic, play_ic, skip_ic, mode_ic, max_gap, fa
            ),
            volume_row_view(app, fa),
        ]
        .spacing(if phone_landscape {
            3
        } else if short_vp {
            6
        } else {
            9
        })
        .align_x(Alignment::Center)
        .width(Length::Fixed(panel_w)),
    )
    .width(Length::FillPortion(500))
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    let loading_a = (fa * ease_out_cubic(app.lyrics_loading_fade)).clamp(0.0, 1.0);
    let content_eased = ease_out_cubic(app.lyrics_content_fade.clamp(0.0, 1.0));
    let content_a = (fa * content_eased).clamp(0.0, 1.0);
    let appear_offset_y = (1.0 - content_eased) * 14.0;

    let right_content_layer: Element<'_, Message> = if !app.lyrics_loading && content_a > 0.01 {
        if !app.rich_lyrics.is_empty() || !app.plain_lyrics.is_empty() {
            let mut lyrics_stack = stack![view_lyrics_canvas_with_alpha_offset(
                app,
                content_a,
                appear_offset_y,
            )];
            if app.lyrics_manual_offset.abs() > 24.0 && content_a > 0.05 {
                let sync_btn = bouncy_pill_button(
                    liquid_glass(
                        container(
                            row![
                                icon_svg(Icon::Sync, 18.0, fade_color(Color::WHITE, content_a)),
                                text("Sync")
                                    .font(FONT_SEMIBOLD)
                                    .size(14)
                                    .color(fade_color(Color::WHITE, content_a)),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .padding([8, 16]),
                        LiquidGlassMode::Clear,
                        -1.0,
                    )
                    .capture_layer(2)
                    .panel_unfold(1.0, 1.0, 0.5, 0.5, content_a)
                    .border_alpha(0.18 * content_a)
                    .fallback_tint(Color::WHITE, 0.08 * content_a),
                    Message::SyncLyricsScroll,
                );
                lyrics_stack = lyrics_stack.push(
                    container(sync_btn)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::End)
                        .padding(theme::pad4(0.0, 0.0, 20.0, 0.0)),
                );
            }
            lyrics_stack.width(Length::Fill).height(Length::Fill).into()
        } else {
            let fallback = app
                .lyrics_error
                .clone()
                .unwrap_or_else(|| "No lyrics available for this track.".into());
            container(
                column![
                    text(fallback)
                        .font(FONT_MEDIUM)
                        .size(18)
                        .color(fade_color(TEXT_SECONDARY, content_a)),
                    row![
                        bouncy_pill_button(
                            container(
                                row![
                                    icon_svg(
                                        Icon::Refresh,
                                        16.0,
                                        fade_color(TEXT_PRIMARY, content_a)
                                    ),
                                    text("Refetch")
                                        .font(FONT_MEDIUM)
                                        .size(13)
                                        .color(fade_color(TEXT_PRIMARY, content_a)),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                            )
                            .padding([9, 16])
                            .style(move |_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(
                                    1.0,
                                    1.0,
                                    1.0,
                                    0.12 * content_a,
                                ))),
                                border: Border {
                                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.22 * content_a),
                                    width: 1.0,
                                    radius: Radius::from(999.0),
                                },
                                ..Default::default()
                            }),
                            Message::RefetchLyrics,
                        ),
                        bouncy_pill_button(
                            container(
                                text("Search lyrics…")
                                    .font(FONT_MEDIUM)
                                    .size(13)
                                    .color(fade_color(TEXT_PRIMARY, content_a)),
                            )
                            .padding([9, 18])
                            .style(move |_| container::Style {
                                background: Some(Background::Color(Color::from_rgba(
                                    accent.r,
                                    accent.g,
                                    accent.b,
                                    0.28 * content_a,
                                ))),
                                border: Border {
                                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.24 * content_a),
                                    width: 1.0,
                                    radius: Radius::from(999.0),
                                },
                                ..Default::default()
                            }),
                            Message::OpenModal(ActiveModal::LyricsSearch {
                                title: app
                                    .lyrics_source_track
                                    .as_ref()
                                    .or(app.current_track.as_ref())
                                    .map(|t| t.title.clone())
                                    .unwrap_or_default(),
                                artist: app
                                    .lyrics_source_track
                                    .as_ref()
                                    .or(app.current_track.as_ref())
                                    .map(|t| t.artist.clone())
                                    .unwrap_or_default(),
                                show_results: false,
                                loading: false,
                                candidates: Vec::new(),
                                expanded_idx: None,
                            }),
                        ),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                ]
                .spacing(12)
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        }
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let right_loading_layer: Element<'_, Message> = if loading_a > 0.01 {
        container(
            text("Fetching synced lyrics…")
                .font(FONT_MEDIUM)
                .size(18)
                .color(fade_color(TEXT_SECONDARY, loading_a)),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    };

    let right_lyrics: Element<'_, Message> = stack![right_content_layer, right_loading_layer]
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let trailing = app.lyrics_trailing_weight_tween.value.clamp(0.001, 0.25);
    let lyrics_portion = ((0.50 - trailing) * 1000.0).round().max(100.0) as u16;
    let trailing_portion = (trailing * 1000.0).round().max(1.0) as u16;
    let lyrics_gap = app.lyrics_video_gap_tween.value.max(0.0);

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let split_body = row![
        left_panel,
        Space::new().width(32).height(1),
        container(right_lyrics)
            .width(Length::FillPortion(lyrics_portion))
            .height(Length::Fill)
            .padding(theme::pad4(24.0, 0.0, 24.0, lyrics_gap)),
        Space::new()
            .width(Length::FillPortion(trailing_portion))
            .height(1),
    ]
    .spacing(0)
    .padding(theme::pad4(
        24.0 + header_room + safe_top,
        34.0 + safe_right,
        24.0 + safe_bar_bottom,
        if q_width > 2.0 {
            34.0
        } else {
            34.0 + safe_left
        },
    ))
    .width(Length::Fill)
    .height(Length::Fill);

    let full_body: Element<'_, Message> = if q_width > 2.0 {
        row![
            container(view_queue_panel_width_side(app, q_width, false))
                .padding(theme::pad4(
                    8.0 + safe_top,
                    0.0,
                    8.0 + safe_bar_bottom,
                    8.0 + safe_left
                ))
                .height(Length::Fill),
            split_body,
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        split_body.into()
    };

    let bg_slot: Element<'_, Message> = if with_backdrop {
        render_player_backdrop(app)
    } else {
        Space::new().width(0).height(0).into()
    };

    let corners_alpha = (fa * app.player_corners_alpha).clamp(0.0, 1.0);
    let hide_cursor = app.player_corners_idle_secs >= 3.0
        && app.player_corners_alpha <= 0.05
        && !app.player_queue_open
        && app.active_modal.is_none()
        && !app.player_header_visible
        && !app.search_dropdown_open
        && !app.mv_fullscreen;

    with_idle_cursor_guard(
        hide_cursor,
        stack![
            bg_slot,
            Canvas::new(DragBackdropProgram)
                .width(Length::Fill)
                .height(Length::Fill),
            full_body,
            landscape_corners(
                app,
                true,
                if q_width > 2.0 { q_width } else { 0.0 },
                corners_alpha,
            ),
            centered_dismiss_pill_layer(app, corners_alpha),
        ],
    )
}

pub(crate) fn view_mv_fullscreen_overlay(app: &RecordLabsApp) -> Element<'_, Message> {
    let Some(mv_h) = app.mv_frame.clone() else {
        return Space::new().width(0).height(0).into();
    };
    let raw_t = app.mv_fullscreen_anim.clamp(0.0, 1.0);
    let eased = super::cubic_bezier_ease(0.4, 0.0, 0.2, 1.0, raw_t);
    let win_w = app.window_size.width.max(640.0);
    let win_h = app.window_size.height.max(360.0);
    let aspect =
        (app.mv_natural_dims.0 as f32 / app.mv_natural_dims.1.max(1) as f32).clamp(0.56, 2.4);

    let (target_w, target_h) = if win_w / win_h >= aspect {
        ((win_h * aspect).min(win_w), win_h)
    } else {
        (win_w, (win_w / aspect).min(win_h))
    };
    let target_x = (win_w - target_w) * 0.5;
    let target_y = (win_h - target_h) * 0.5;

    let origin = app.mv_fullscreen_origin.unwrap_or_else(|| {
        let ow = (win_w * 0.52).min(640.0);
        let oh = ow / aspect;
        Rectangle::new(
            iced::Point::new((win_w - ow) * 0.5, (win_h - oh) * 0.5),
            iced::Size::new(ow, oh),
        )
    });

    let lerp = |a: f32, b: f32| a + (b - a) * eased;
    let cur_x = lerp(origin.x, target_x).max(0.0);
    let cur_y = lerp(origin.y, target_y).max(0.0);
    let cur_w = lerp(origin.width, target_w).max(64.0);
    let cur_h = lerp(origin.height, target_h).max(64.0);
    let radius = 16.0 * (1.0 - eased);

    let mut vid_stack = stack![
        container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fixed(cur_w))
            .height(Length::Fixed(cur_h))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::BLACK)),
                border: Border {
                    radius: Radius::from(radius),
                    ..Default::default()
                },
                ..Default::default()
            }),
    ];
    if let Some(prev_h) = app.mv_prev_frame.clone() {
        vid_stack = vid_stack.push(
            image(prev_h)
                .width(Length::Fixed(cur_w))
                .height(Length::Fixed(cur_h))
                .content_fit(ContentFit::Contain)
                .border_radius(radius),
        );
    }
    vid_stack = vid_stack.push(
        image(mv_h)
            .width(Length::Fixed(cur_w))
            .height(Length::Fixed(cur_h))
            .content_fit(ContentFit::Contain)
            .border_radius(radius),
    );
    if app.mv_captions_enabled
        && let Some(cap) =
            rl_media::captions::text_at(&app.mv_captions, app.effective_position_ms())
    {
        vid_stack = vid_stack.push(
            container(
                container(text(cap).font(FONT_MEDIUM).size(18).color(Color::WHITE))
                    .padding([6, 14])
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.72))),
                        border: Border {
                            radius: Radius::from(8.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
            )
            .width(Length::Fixed(cur_w))
            .height(Length::Fixed(cur_h))
            .align_x(Alignment::Center)
            .align_y(iced::alignment::Vertical::Bottom)
            .padding(theme::pad4(0.0, 0.0, (92.0 * eased).max(16.0), 0.0)),
        );
    }

    let positioned_video = column![
        Space::new().width(1).height(Length::Fixed(cur_y)),
        row![
            Space::new().width(Length::Fixed(cur_x)).height(1),
            container(vid_stack)
                .width(Length::Fixed(cur_w))
                .height(Length::Fixed(cur_h))
                .clip(true)
                .style(move |_| container::Style {
                    border: Border {
                        radius: Radius::from(radius),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        ],
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let backdrop = container(Space::new().width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, eased))),
            ..Default::default()
        });

    let idle_fade = (1.0 - ((app.mv_fullscreen_controls_idle - 2.5) / 0.35)).clamp(0.0, 1.0);
    let hud_alpha = if app.mv_fullscreen {
        (eased * idle_fade).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let mut overlay_stack = stack![backdrop, positioned_video];
    if hud_alpha > 0.01 {
        let accent = app.effective_accent();
        let mut q_row = row![bouncy_pill_button(
            liquid_glass(
                container(
                    text(if app.mv_captions_enabled {
                        "CC On"
                    } else {
                        "CC"
                    })
                    .font(FONT_SEMIBOLD)
                    .size(12)
                    .color(if app.mv_captions_enabled {
                        fade_color(accent, hud_alpha)
                    } else {
                        fade_color(Color::WHITE, hud_alpha)
                    }),
                )
                .padding([6, 12]),
                LiquidGlassMode::Clear,
                -1.0,
            )
            .capture_layer(2)
            .border_alpha(0.20 * hud_alpha)
            .fallback_tint(Color::BLACK, 0.36 * hud_alpha),
            Message::ToggleMvCaptions(!app.mv_captions_enabled),
        )]
        .spacing(8)
        .align_y(Alignment::Center);

        for &qh in &app.mv_heights {
            let sel = app.mv_selected_height == Some(qh);
            q_row =
                q_row.push(bouncy_pill_button(
                    container(text(format!("{qh}p")).font(FONT_SEMIBOLD).size(11.5).color(
                        if sel {
                            Color::from_rgba(0.0, 0.0, 0.0, hud_alpha)
                        } else {
                            Color::from_rgba(1.0, 1.0, 1.0, hud_alpha)
                        },
                    ))
                    .padding([5, 10])
                    .style(move |_| container::Style {
                        background: Some(Background::Color(if sel {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.92 * hud_alpha)
                        } else {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.16 * hud_alpha)
                        })),
                        border: Border {
                            radius: Radius::from(12.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    Message::SelectMvQuality(qh),
                ));
        }
        let exit_fs_btn = bouncy_icon_button(
            liquid_glass(
                container(icon_svg(
                    Icon::FullscreenExit,
                    18.0,
                    fade_color(Color::WHITE, hud_alpha),
                ))
                .padding(10),
                LiquidGlassMode::Clear,
                -1.0,
            )
            .capture_layer(2)
            .border_alpha(0.22 * hud_alpha)
            .fallback_tint(Color::BLACK, 0.36 * hud_alpha),
            Message::ToggleMvFullscreen(false),
        );

        let track_meta: Element<'_, Message> = if let Some(ref tr) = app.current_track {
            column![
                text(tr.title.clone())
                    .font(FONT_SEMIBOLD)
                    .size(15)
                    .color(fade_color(Color::WHITE, hud_alpha)),
                text(tr.artist.clone())
                    .font(FONT_REGULAR)
                    .size(12.5)
                    .color(fade_color(TEXT_SECONDARY, hud_alpha)),
            ]
            .spacing(2)
            .into()
        } else {
            Space::new().width(0).height(0).into()
        };

        let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
        let fs_white = fade_color(Color::WHITE, hud_alpha);
        let fs_prev_btn = bouncy_icon_button(
            container(icon_svg(Icon::SkipPrevious, 28.0, fs_white))
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            Message::PreviousTrack,
        );
        let fs_play_btn = bouncy_play_pause_button(app, 58.0, 38.0, fs_white);
        let fs_next_btn = bouncy_icon_button(
            container(icon_svg(Icon::SkipNext, 28.0, fs_white))
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            Message::NextTrack,
        );
        let fs_transport = row![fs_prev_btn, fs_play_btn, fs_next_btn]
            .spacing(34.0)
            .align_y(Alignment::Center);

        let hud = column![
            row![
                track_meta,
                Space::new().width(Length::Fill).height(1),
                q_row,
            ]
            .align_y(Alignment::Center),
            Space::new().width(1).height(Length::Fill),
            container(
                column![
                    seek_section_view(app, accent, hud_alpha),
                    container(fs_transport)
                        .width(Length::Fill)
                        .align_x(Alignment::Center),
                ]
                .spacing(6)
                .max_width(640.0),
            )
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .padding(14)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    0.0,
                    0.0,
                    0.0,
                    0.56 * hud_alpha
                ))),
                border: Border {
                    radius: Radius::from(16.0),
                    ..Default::default()
                },
                ..Default::default()
            }),
        ]
        .padding(theme::pad4(
            16.0 + safe_top,
            20.0 + safe_right,
            16.0 + safe_bar_bottom,
            20.0 + safe_left,
        ))
        .width(Length::Fill)
        .height(Length::Fill);

        overlay_stack = overlay_stack.push(hud).push(
            container(exit_fs_btn)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(iced::alignment::Vertical::Bottom)
                .padding(theme::pad4(
                    0.0,
                    20.0 + safe_right,
                    16.0 + safe_bar_bottom,
                    0.0,
                )),
        );
    }

    mouse_area(overlay_stack.width(Length::Fill).height(Length::Fill))
        .on_move(|_| Message::MvFullscreenPointerMoved)
        .on_press(Message::MvFullscreenPointerMoved)
        .into()
}

// ---------------------------------------------------------------------------
// 4. FLOATING LYRICS (PiP) WINDOW (`FloatingLyrics.kt`)
// ---------------------------------------------------------------------------

fn pip_char_width(ch: char, font_size: f32) -> f32 {
    super::lyrics_canvas::estimate_char_width(ch, font_size)
}

fn pip_wrap_lines_with_spans(
    text: &str,
    max_w: f32,
    font_size: f32,
) -> Vec<(String, usize, usize)> {
    let mut lines: Vec<(String, usize, usize)> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0.0_f32;
    let mut line_start_char = 0_usize;
    let mut total_chars = 0_usize;
    let space_w = font_size * 0.29;

    for word in text.split_whitespace() {
        let word_chars = word.chars().count();
        let word_w: f32 = word.chars().map(|c| pip_char_width(c, font_size)).sum();
        if !cur.is_empty() && cur_w + space_w + word_w > max_w {
            lines.push((std::mem::take(&mut cur), line_start_char, total_chars));
            cur_w = 0.0;
            line_start_char = total_chars + 1;
        }
        if !cur.is_empty() {
            cur.push(' ');
            cur_w += space_w;
            total_chars += 1;
        }
        cur.push_str(word);
        cur_w += word_w;
        total_chars += word_chars;
    }
    if !cur.is_empty() {
        lines.push((cur, line_start_char, total_chars));
    }
    if lines.is_empty() {
        lines.push((text.to_string(), 0, text.chars().count()));
    }
    lines
}

fn pip_char_sweep(words: &[rl_lyrics::TimedLyricWord], pos_ms: f64, total_chars: usize) -> f32 {
    if words.is_empty() {
        return total_chars as f32;
    }
    let mut sweep = 0.0_f32;
    let mut char_cursor = 0_usize;
    let mut prev_start = 0_i64;
    for (i, w) in words.iter().enumerate() {
        let w_chars = w.text.chars().count();
        let start = w.start_ms.max(prev_start);
        prev_start = start;
        let raw_dur = (w.end_ms - start).max(40);
        let next_start = words.get(i + 1).map(|nw| nw.start_ms.max(start + 40));
        let end = next_start.map_or(start + raw_dur, |ns| (start + raw_dur).min(ns));
        let start_f = start as f64;
        let end_f = end as f64;
        let dur_f = (end_f - start_f).max(40.0);
        if pos_ms >= end_f {
            sweep = (char_cursor + w_chars) as f32;
        } else if pos_ms > start_f {
            let frac = ((pos_ms - start_f) / dur_f).clamp(0.0, 1.0) as f32;
            sweep = char_cursor as f32 + frac * (w_chars as f32);
            break;
        } else {
            break;
        }
        char_cursor += w_chars;
        if w.trailing_space {
            char_cursor += 1;
        }
    }
    sweep.clamp(0.0, total_chars as f32)
}

pub(crate) fn clear_pip_canvas_shadow_cache() {
    if let Some(cache) = PIP_GLYPH_CACHE.get()
        && let Ok(mut guard) = cache.lock()
    {
        guard.clear();
    }
}

pub(crate) fn unpremultiply_rgba_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let au = u16::from(a);
            let half = au / 2;
            px[0] = ((u16::from(px[0]) * 255 + half) / au).min(255) as u8;
            px[1] = ((u16::from(px[1]) * 255 + half) / au).min(255) as u8;
            px[2] = ((u16::from(px[2]) * 255 + half) / au).min(255) as u8;
        }
    }
}

pub(crate) fn pip_resize_direction_at(
    pos: iced::Point,
    bounds: Rectangle,
) -> Option<iced::window::Direction> {
    use iced::window::Direction;
    if bounds.width < 40.0 || bounds.height < 40.0 {
        return None;
    }
    if pos.x < 0.0 || pos.y < 0.0 || pos.x >= bounds.width || pos.y >= bounds.height {
        return None;
    }
    let edge = 7.0_f32;
    let corner = 14.0_f32;
    let left_c = pos.x < corner;
    let right_c = pos.x >= bounds.width - corner;
    let top_c = pos.y < corner;
    let bottom_c = pos.y >= bounds.height - corner;
    if top_c && left_c {
        return Some(Direction::NorthWest);
    }
    if top_c && right_c {
        return Some(Direction::NorthEast);
    }
    if bottom_c && left_c {
        return Some(Direction::SouthWest);
    }
    if bottom_c && right_c {
        return Some(Direction::SouthEast);
    }
    if pos.x < edge {
        return Some(Direction::West);
    }
    if pos.x >= bounds.width - edge {
        return Some(Direction::East);
    }
    if pos.y < edge {
        return Some(Direction::North);
    }
    if pos.y >= bounds.height - edge {
        return Some(Direction::South);
    }
    None
}

fn pip_resize_interaction(direction: iced::window::Direction) -> mouse::Interaction {
    use iced::window::Direction;
    match direction {
        Direction::East | Direction::West => mouse::Interaction::ResizingHorizontally,
        Direction::North | Direction::South => mouse::Interaction::ResizingVertically,
        Direction::NorthWest | Direction::SouthEast => mouse::Interaction::ResizingDiagonallyDown,
        Direction::NorthEast | Direction::SouthWest => mouse::Interaction::ResizingDiagonallyUp,
    }
}

struct PipResizeOverlay {
    hover_alpha: f32,
}

impl canvas::Program<Message> for PipResizeOverlay {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event
            && let Some(pos) = cursor.position_in(bounds)
            && let Some(dir) =
                pip_resize_direction_at(pos, Rectangle::new(iced::Point::ORIGIN, bounds.size()))
        {
            return Some(Action::publish(Message::ResizePipWindow(dir)).and_capture());
        }
        None
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if let Some(pos) = cursor.position_in(bounds)
            && let Some(dir) =
                pip_resize_direction_at(pos, Rectangle::new(iced::Point::ORIGIN, bounds.size()))
        {
            return pip_resize_interaction(dir);
        }
        mouse::Interaction::None
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        if self.hover_alpha > 0.01 && bounds.width >= 40.0 && bounds.height >= 40.0 {
            let grip_color = Color::from_rgba(1.0, 1.0, 1.0, 0.36 * self.hover_alpha);
            let stroke = canvas::Stroke::default()
                .with_width(1.4)
                .with_color(grip_color);
            let w = bounds.width;
            let h = bounds.height;
            frame.stroke(
                &Path::line(
                    iced::Point::new(w - 13.0, h - 4.5),
                    iced::Point::new(w - 4.5, h - 13.0),
                ),
                stroke,
            );
            frame.stroke(
                &Path::line(
                    iced::Point::new(w - 8.5, h - 4.5),
                    iced::Point::new(w - 4.5, h - 8.5),
                ),
                stroke,
            );
        }
        vec![frame.into_geometry()]
    }
}

#[derive(Debug, Clone)]
struct PipFallbackGlyph {
    ch: String,
    cx: f32,
    y: f32,
    size: f32,
    fg_color: Color,
    shadow_color: Option<Color>,
}

#[derive(Debug, Clone)]
struct CachedPipCanvasFrame {
    key: u64,
    handle: image::Handle,
    fallbacks: Vec<PipFallbackGlyph>,
}

#[allow(clippy::too_many_arguments)]
fn draw_pip_canvas_line_rgba(
    buf: &mut RgbaBuf<'_>,
    fallbacks: &mut Vec<PipFallbackGlyph>,
    txt: &str,
    y: f32,
    size: f32,
    fg_alpha: f32,
    sh_base: f32,
    text_rgb: [f32; 3],
    shadow_rgb: [f32; 3],
    sh_mul: f32,
    char_alphas: Option<&[f32]>,
    edge_fade_px: Option<(f32, f32, f32)>,
) {
    if txt.is_empty() {
        return;
    }
    let w_dip = buf.w as f32;
    let h_dip = buf.h as f32;
    let clip_px = (0.0, 0.0, w_dip, h_dip);
    let shadow_strength = (sh_base * sh_mul).clamp(0.0, 1.0);
    let line_w: f32 = txt.chars().map(|c| pip_char_width(c, size)).sum();
    let start_x = w_dip * 0.5 - line_w * 0.5;
    let baseline_y = y + size * inter_baseline_ratio();

    struct RasterChar {
        gx: i32,
        gy: i32,
        ch_a: f32,
        sh_src: f32,
        glyph: Arc<CachedPipGlyph>,
    }

    let mut glyphs: Vec<RasterChar> = Vec::with_capacity(txt.chars().count());
    let mut pen = start_x;
    for (ci, ch) in txt.chars().enumerate() {
        let cw = pip_char_width(ch, size);
        let ch_a = char_alphas
            .and_then(|s| s.get(ci).copied())
            .unwrap_or(fg_alpha)
            .clamp(0.0, 1.0);
        if !ch.is_whitespace() && ch_a > 0.004 {
            let sh_src = ch_a.max(sh_base * 0.72);
            if let Some(glyph) = cached_pip_glyph(ch, size) {
                let gx = (pen - glyph.ox).round() as i32;
                let gy = (baseline_y - glyph.oy).round() as i32;
                glyphs.push(RasterChar {
                    gx,
                    gy,
                    ch_a,
                    sh_src,
                    glyph,
                });
            } else {
                let core_a = (sh_src * 0.55 * shadow_strength).clamp(0.0, 1.0);
                fallbacks.push(PipFallbackGlyph {
                    ch: ch.to_string(),
                    cx: pen + cw * 0.5,
                    y,
                    size,
                    fg_color: Color::from_rgba(text_rgb[0], text_rgb[1], text_rgb[2], ch_a),
                    shadow_color: (shadow_strength > 0.01 && core_a > 0.004).then_some(
                        Color::from_rgba(shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], core_a),
                    ),
                });
            }
        }
        pen += cw;
    }

    if shadow_strength > 0.01 {
        for item in &glyphs {
            let soft_a = (item.sh_src * 0.92 * shadow_strength).clamp(0.0, 1.0);
            let core_a = (item.sh_src * 0.45 * shadow_strength).clamp(0.0, 1.0);
            blit_pip_glyph(
                buf,
                item.glyph.sw,
                item.glyph.sh,
                &item.glyph.shadow_bits,
                item.gx - item.glyph.shadow_pad,
                item.gy - item.glyph.shadow_pad + 2,
                [shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], soft_a],
                clip_px,
                edge_fade_px,
            );
            blit_pip_glyph(
                buf,
                item.glyph.gw,
                item.glyph.gh,
                &item.glyph.bits,
                item.gx,
                item.gy + 1,
                [shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], core_a],
                clip_px,
                edge_fade_px,
            );
        }
    }

    for item in &glyphs {
        blit_pip_glyph(
            buf,
            item.glyph.gw,
            item.glyph.gh,
            &item.glyph.bits,
            item.gx,
            item.gy,
            [text_rgb[0], text_rgb[1], text_rgb[2], item.ch_a],
            clip_px,
            edge_fade_px,
        );
    }
}

struct FloatingLyricsCanvas {
    title: String,
    artist: String,
    loading: bool,
    font: iced::Font,
    rows: Vec<super::lyrics_canvas::DisplayLyricRow>,
    pos_ms: f64,
    manual_offset: f32,
    manual_browse: bool,
    dark_ink: f32,
    translate_enabled: bool,
    romanize_enabled: bool,
}

#[derive(Debug, Default)]
struct FloatingLyricsCanvasState {
    hit_rows: std::cell::RefCell<Vec<(Rectangle, i64)>>,
    camera_y: std::cell::RefCell<Option<f32>>,
    last_draw: std::cell::Cell<Option<std::time::Instant>>,
    camera_settled: std::cell::Cell<bool>,
    cached_frame: std::cell::RefCell<Option<CachedPipCanvasFrame>>,
    drag_pressed: bool,
    drag_press_y: f32,
    drag_last_y: f32,
    drag_moved: bool,
}

impl canvas::Program<Message> for FloatingLyricsCanvas {
    type State = FloatingLyricsCanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        match event {
            Event::Window(iced::window::Event::RedrawRequested(_)) => {
                if !state.camera_settled.get() {
                    return Some(Action::request_redraw());
                }
                None
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if cursor.is_over(bounds) {
                    let dy = match *delta {
                        mouse::ScrollDelta::Lines { y, .. } => y,
                        mouse::ScrollDelta::Pixels { y, .. } => y / 45.0,
                    };
                    if dy.abs() > 0.001 {
                        return Some(Action::publish(Message::PipWheelScroll(dy)).and_capture());
                    }
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.drag_pressed = true;
                    state.drag_press_y = pos.y;
                    state.drag_last_y = pos.y;
                    state.drag_moved = false;
                    return Some(Action::capture());
                }
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.drag_pressed => {
                if let Some(pos) = cursor.position() {
                    let local_y = pos.y - bounds.y;
                    if (local_y - state.drag_press_y).abs() > 5.0 {
                        state.drag_moved = true;
                    }
                    if state.drag_moved {
                        let dy = local_y - state.drag_last_y;
                        state.drag_last_y = local_y;
                        if dy.abs() > 0.1 {
                            return Some(
                                Action::publish(Message::PipDragScroll(-dy)).and_capture(),
                            );
                        }
                    }
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.drag_pressed =>
            {
                let was_drag = state.drag_moved;
                state.drag_pressed = false;
                state.drag_moved = false;
                if !was_drag && let Some(pos) = cursor.position_in(bounds) {
                    for &(rect, start_ms) in state.hit_rows.borrow().iter() {
                        if rect.contains(pos) {
                            return Some(
                                Action::publish(Message::SeekToLyric(start_ms)).and_capture(),
                            );
                        }
                    }
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    let local_y = position.y - bounds.y;
                    state.drag_pressed = true;
                    state.drag_press_y = local_y;
                    state.drag_last_y = local_y;
                    state.drag_moved = false;
                    return Some(Action::capture());
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerMoved { position, .. })
                if state.drag_pressed =>
            {
                let local_y = position.y - bounds.y;
                if (local_y - state.drag_press_y).abs() > 5.0 {
                    state.drag_moved = true;
                }
                if state.drag_moved {
                    let dy = local_y - state.drag_last_y;
                    state.drag_last_y = local_y;
                    if dy.abs() > 0.1 {
                        return Some(Action::publish(Message::PipDragScroll(-dy)).and_capture());
                    }
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerLifted { position, .. })
                if state.drag_pressed =>
            {
                let was_drag = state.drag_moved;
                state.drag_pressed = false;
                state.drag_moved = false;
                if !was_drag && bounds.contains(*position) {
                    let pos = iced::Point::new(position.x - bounds.x, position.y - bounds.y);
                    for &(rect, start_ms) in state.hit_rows.borrow().iter() {
                        if rect.contains(pos) {
                            return Some(
                                Action::publish(Message::SeekToLyric(start_ms)).and_capture(),
                            );
                        }
                    }
                }
                None
            }
            Event::Touch(iced::touch::Event::FingerLost { .. }) if state.drag_pressed => {
                state.drag_pressed = false;
                state.drag_moved = false;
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
        if state.drag_moved {
            return mouse::Interaction::Grabbing;
        }
        if let Some(pos) = cursor.position_in(bounds)
            && state.hit_rows.borrow().iter().any(|(r, _)| r.contains(pos))
        {
            return mouse::Interaction::Pointer;
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut hits = state.hit_rows.borrow_mut();
        hits.clear();
        let mut frame = Frame::new(renderer, bounds.size());
        let w_px = bounds.width.round().clamp(16.0, 2400.0) as u32;
        let h_px = bounds.height.round().clamp(16.0, 1400.0) as u32;
        let cy = bounds.height * 0.5;
        let max_w = (bounds.width * 0.92).max(120.0);
        let font = self.font;
        let dark_ink_q = (self.dark_ink.clamp(0.0, 1.0) * 64.0).round() as u8;
        let (text_rgb, shadow_rgb, sh_mul) = pip_ink_palette(self.dark_ink);

        if self.rows.is_empty() {
            state.camera_settled.set(true);
            let title_line = format!("♫  {}", self.title);
            let sub = if self.loading {
                "Loading lyrics..."
            } else {
                self.artist.as_str()
            };
            let mut hasher = DefaultHasher::new();
            (0_u8, w_px, h_px, dark_ink_q, &title_line, sub).hash(&mut hasher);
            let key = hasher.finish();

            let cached = state
                .cached_frame
                .borrow()
                .as_ref()
                .filter(|c| c.key == key)
                .cloned();
            let frame_data = if let Some(hit) = cached {
                hit
            } else {
                let mut raw = vec![0u8; (w_px as usize) * (h_px as usize) * 4];
                let mut fallbacks = Vec::new();
                {
                    let mut buf = RgbaBuf {
                        w: w_px,
                        h: h_px,
                        data: &mut raw,
                    };
                    draw_pip_canvas_line_rgba(
                        &mut buf,
                        &mut fallbacks,
                        &title_line,
                        cy - 22.0,
                        15.0,
                        0.75,
                        0.75,
                        text_rgb,
                        shadow_rgb,
                        sh_mul,
                        None,
                        None,
                    );
                    draw_pip_canvas_line_rgba(
                        &mut buf,
                        &mut fallbacks,
                        sub,
                        cy + 4.0,
                        16.5,
                        0.88,
                        1.0,
                        text_rgb,
                        shadow_rgb,
                        sh_mul,
                        None,
                        None,
                    );
                }
                unpremultiply_rgba_in_place(&mut raw);
                let built = CachedPipCanvasFrame {
                    key,
                    handle: image::Handle::from_rgba(w_px, h_px, raw),
                    fallbacks,
                };
                *state.cached_frame.borrow_mut() = Some(built.clone());
                built
            };

            frame.draw_image(
                Rectangle::new(iced::Point::ORIGIN, bounds.size()),
                iced::widget::canvas::Image::new(frame_data.handle)
                    .filter_method(image::FilterMethod::Linear),
            );
            for fb in &frame_data.fallbacks {
                if let Some(sh_col) = fb.shadow_color {
                    frame.fill_text(canvas::Text {
                        content: fb.ch.clone(),
                        position: iced::Point::new(fb.cx, fb.y + 1.5),
                        align_x: iced::alignment::Horizontal::Center.into(),
                        align_y: iced::alignment::Vertical::Top,
                        color: sh_col,
                        size: iced::Pixels(fb.size),
                        font,
                        ..canvas::Text::default()
                    });
                }
                frame.fill_text(canvas::Text {
                    content: fb.ch.clone(),
                    position: iced::Point::new(fb.cx, fb.y),
                    align_x: iced::alignment::Horizontal::Center.into(),
                    align_y: iced::alignment::Vertical::Top,
                    color: fb.fg_color,
                    size: iced::Pixels(fb.size),
                    font,
                    ..canvas::Text::default()
                });
            }
            return vec![frame.into_geometry()];
        }

        let current_idx = self
            .rows
            .iter()
            .rposition(|r| (r.start_ms as f64) <= self.pos_ms);

        if current_idx.is_none() && !self.manual_browse {
            state.last_draw.set(Some(std::time::Instant::now()));
            state.camera_settled.set(true);
            let title_line = format!("♫  {} • {}", self.title, self.artist);
            let first = self.rows.first().map_or("• • •", |r| r.text.as_str());
            let mut hasher = DefaultHasher::new();
            (1_u8, w_px, h_px, dark_ink_q, &title_line, first).hash(&mut hasher);
            let key = hasher.finish();

            let cached = state
                .cached_frame
                .borrow()
                .as_ref()
                .filter(|c| c.key == key)
                .cloned();
            let frame_data = if let Some(hit) = cached {
                hit
            } else {
                let mut raw = vec![0u8; (w_px as usize) * (h_px as usize) * 4];
                let mut fallbacks = Vec::new();
                {
                    let mut buf = RgbaBuf {
                        w: w_px,
                        h: h_px,
                        data: &mut raw,
                    };
                    draw_pip_canvas_line_rgba(
                        &mut buf,
                        &mut fallbacks,
                        &title_line,
                        cy - 23.0,
                        14.0,
                        0.65,
                        0.65,
                        text_rgb,
                        shadow_rgb,
                        sh_mul,
                        None,
                        None,
                    );
                    draw_pip_canvas_line_rgba(
                        &mut buf,
                        &mut fallbacks,
                        first,
                        cy + 4.0,
                        19.0,
                        0.90,
                        0.90,
                        text_rgb,
                        shadow_rgb,
                        sh_mul,
                        None,
                        None,
                    );
                }
                unpremultiply_rgba_in_place(&mut raw);
                let built = CachedPipCanvasFrame {
                    key,
                    handle: image::Handle::from_rgba(w_px, h_px, raw),
                    fallbacks,
                };
                *state.cached_frame.borrow_mut() = Some(built.clone());
                built
            };

            frame.draw_image(
                Rectangle::new(iced::Point::ORIGIN, bounds.size()),
                iced::widget::canvas::Image::new(frame_data.handle)
                    .filter_method(image::FilterMethod::Linear),
            );
            for fb in &frame_data.fallbacks {
                if let Some(sh_col) = fb.shadow_color {
                    frame.fill_text(canvas::Text {
                        content: fb.ch.clone(),
                        position: iced::Point::new(fb.cx, fb.y + 1.5),
                        align_x: iced::alignment::Horizontal::Center.into(),
                        align_y: iced::alignment::Vertical::Top,
                        color: sh_col,
                        size: iced::Pixels(fb.size),
                        font,
                        ..canvas::Text::default()
                    });
                }
                frame.fill_text(canvas::Text {
                    content: fb.ch.clone(),
                    position: iced::Point::new(fb.cx, fb.y),
                    align_x: iced::alignment::Horizontal::Center.into(),
                    align_y: iced::alignment::Vertical::Top,
                    color: fb.fg_color,
                    size: iced::Pixels(fb.size),
                    font,
                    ..canvas::Text::default()
                });
            }
            return vec![frame.into_geometry()];
        }

        let focus_idx_layout = current_idx.unwrap_or(0);
        let row_gap = 14.0_f32;
        let active_sz = 20.0_f32;
        let inactive_sz = 16.0_f32;

        type PipCanvasWrappedRow = (Vec<(String, usize, usize)>, Option<String>, f32, f32);
        let wrapped_rows: Vec<PipCanvasWrappedRow> = self
            .rows
            .iter()
            .enumerate()
            .map(|(idx, r)| {
                let sz = if idx == focus_idx_layout {
                    active_sz
                } else {
                    inactive_sz
                };
                let lh = sz * 1.24;
                let wlines = pip_wrap_lines_with_spans(&r.text, max_w, sz);
                let subline = if self.translate_enabled
                    && let Some(ref tr) = r.translated
                {
                    Some(tr.clone())
                } else if self.romanize_enabled
                    && let Some(ref rom) = r.romanized
                {
                    Some(rom.clone())
                } else {
                    None
                };
                (wlines, subline, sz, lh)
            })
            .collect();
        let mut centers: Vec<f32> = Vec::with_capacity(self.rows.len());
        let mut acc_y = 0.0_f32;
        for (wlines, subline, _sz, lh) in &wrapped_rows {
            let sub_h = if subline.is_some() { 18.0 } else { 0.0 };
            let bh = (wlines.len().max(1) as f32 * *lh) + sub_h;
            centers.push(acc_y + bh * 0.5);
            acc_y += bh + row_gap;
        }
        let first_c = centers.first().copied().unwrap_or(0.0);
        let last_c = centers.last().copied().unwrap_or(0.0);
        let base_target = match current_idx {
            Some(i) => centers[i],
            None => first_c - 40.0,
        };
        let target_cam = (base_target + self.manual_offset).clamp(first_c - 60.0, last_c + 60.0);

        let now = std::time::Instant::now();
        let dt = state.last_draw.get().map_or(1.0 / 60.0, |prev| {
            now.duration_since(prev).as_secs_f32().clamp(0.001, 0.1)
        });
        state.last_draw.set(Some(now));

        let mut cam_guard = state.camera_y.borrow_mut();
        let cam_y = match *cam_guard {
            Some(prev) => {
                let diff = target_cam - prev;
                if diff.abs() < 0.35 {
                    state.camera_settled.set(true);
                    target_cam
                } else {
                    state.camera_settled.set(false);
                    let k = if self.manual_browse {
                        28.0_f32
                    } else {
                        15.0_f32
                    };
                    let factor = 1.0 - (-k * dt).exp();
                    prev + diff * factor
                }
            }
            None => {
                state.camera_settled.set(true);
                target_cam
            }
        };
        *cam_guard = Some(cam_y);

        let focus_idx = if self.manual_browse {
            centers
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    ((*a - cam_y).abs())
                        .partial_cmp(&((*b - cam_y).abs()))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map_or(0, |(i, _)| i)
        } else {
            focus_idx_layout
        };

        let tall_window = bounds.height >= 180.0;
        let cam_y_q = (cam_y * 2.0).round() as i32;
        let mut hasher = DefaultHasher::new();
        (
            2_u8,
            w_px,
            h_px,
            dark_ink_q,
            current_idx,
            focus_idx,
            cam_y_q,
            tall_window,
        )
            .hash(&mut hasher);

        struct VisiblePipRow {
            idx: usize,
            top_y: f32,
            alpha: f32,
            is_active: bool,
            sweep_chars: f32,
        }

        let mut visible_rows = Vec::with_capacity(9);
        for (idx, row) in self.rows.iter().enumerate() {
            let dist = idx.abs_diff(focus_idx);
            let alpha = match dist {
                0 => 1.0,
                1 => 0.72,
                2 if tall_window => 0.54,
                3 if tall_window => 0.38,
                _ => 0.0,
            };
            if alpha <= 0.01 {
                continue;
            }
            let (ref wlines, ref subline, _row_sz, row_lh) = wrapped_rows[idx];
            let sub_h = if subline.is_some() { 18.0 } else { 0.0 };
            let block_h = wlines.len().max(1) as f32 * row_lh + sub_h;
            let block_cy = cy + (centers[idx] - cam_y);
            let top_y = block_cy - block_h * 0.5;
            if top_y + block_h < -row_lh || top_y > bounds.height + row_lh {
                continue;
            }
            hits.push((
                Rectangle::new(
                    iced::Point::new(bounds.width * 0.04, top_y - 4.0),
                    iced::Size::new(bounds.width * 0.92, block_h + 8.0),
                ),
                row.start_ms,
            ));
            let is_active = current_idx == Some(idx);
            let row_char_total = row.text.chars().count();
            let sweep_chars = if is_active && !row.words.is_empty() {
                pip_char_sweep(&row.words, self.pos_ms, row_char_total)
            } else if is_active {
                row_char_total as f32
            } else {
                0.0
            };
            (idx, row.start_ms, &row.text, subline, is_active).hash(&mut hasher);
            if is_active && !row.words.is_empty() {
                ((sweep_chars * 10.0).round() as i32).hash(&mut hasher);
            }
            visible_rows.push(VisiblePipRow {
                idx,
                top_y,
                alpha,
                is_active,
                sweep_chars,
            });
        }

        let key = hasher.finish();
        let cached = state
            .cached_frame
            .borrow()
            .as_ref()
            .filter(|c| c.key == key)
            .cloned();
        let frame_data = if let Some(hit) = cached {
            hit
        } else {
            let mut raw = vec![0u8; (w_px as usize) * (h_px as usize) * 4];
            let mut fallbacks = Vec::new();
            let edge_fade = Some((0.0_f32, h_px as f32, 14.0_f32));
            {
                let mut buf = RgbaBuf {
                    w: w_px,
                    h: h_px,
                    data: &mut raw,
                };
                for vr in &visible_rows {
                    let row = &self.rows[vr.idx];
                    let (ref wlines, ref subline, row_sz, row_lh) = wrapped_rows[vr.idx];
                    let sh_row = if vr.is_active {
                        vr.alpha
                    } else {
                        vr.alpha * 0.85
                    };
                    for (li, (line_txt, c_start, _c_end)) in wlines.iter().enumerate() {
                        let ly = vr.top_y + (li as f32) * row_lh;
                        if vr.is_active && !row.words.is_empty() {
                            let per_char: Vec<f32> = line_txt
                                .chars()
                                .enumerate()
                                .map(|(ci, _)| {
                                    let global_ci = (*c_start + ci) as f32;
                                    let lit_frac = (vr.sweep_chars - global_ci).clamp(0.0, 1.0);
                                    vr.alpha * (0.62 + 0.38 * lit_frac)
                                })
                                .collect();
                            draw_pip_canvas_line_rgba(
                                &mut buf,
                                &mut fallbacks,
                                line_txt,
                                ly,
                                row_sz,
                                vr.alpha,
                                sh_row,
                                text_rgb,
                                shadow_rgb,
                                sh_mul,
                                Some(&per_char),
                                edge_fade,
                            );
                        } else {
                            draw_pip_canvas_line_rgba(
                                &mut buf,
                                &mut fallbacks,
                                line_txt,
                                ly,
                                row_sz,
                                vr.alpha,
                                sh_row,
                                text_rgb,
                                shadow_rgb,
                                sh_mul,
                                None,
                                edge_fade,
                            );
                        }
                    }

                    if let Some(sub) = subline {
                        let sub_y = vr.top_y + wlines.len().max(1) as f32 * row_lh;
                        draw_pip_canvas_line_rgba(
                            &mut buf,
                            &mut fallbacks,
                            sub,
                            sub_y,
                            12.5,
                            (vr.alpha * 0.76).clamp(0.32, 0.82),
                            vr.alpha * 0.70,
                            text_rgb,
                            shadow_rgb,
                            sh_mul,
                            None,
                            edge_fade,
                        );
                    }
                }
            }
            unpremultiply_rgba_in_place(&mut raw);
            let built = CachedPipCanvasFrame {
                key,
                handle: image::Handle::from_rgba(w_px, h_px, raw),
                fallbacks,
            };
            *state.cached_frame.borrow_mut() = Some(built.clone());
            built
        };

        frame.draw_image(
            Rectangle::new(iced::Point::ORIGIN, bounds.size()),
            iced::widget::canvas::Image::new(frame_data.handle)
                .filter_method(image::FilterMethod::Linear),
        );
        for fb in &frame_data.fallbacks {
            if let Some(sh_col) = fb.shadow_color {
                frame.fill_text(canvas::Text {
                    content: fb.ch.clone(),
                    position: iced::Point::new(fb.cx, fb.y + 1.5),
                    align_x: iced::alignment::Horizontal::Center.into(),
                    align_y: iced::alignment::Vertical::Top,
                    color: sh_col,
                    size: iced::Pixels(fb.size),
                    font,
                    ..canvas::Text::default()
                });
            }
            frame.fill_text(canvas::Text {
                content: fb.ch.clone(),
                position: iced::Point::new(fb.cx, fb.y),
                align_x: iced::alignment::Horizontal::Center.into(),
                align_y: iced::alignment::Vertical::Top,
                color: fb.fg_color,
                size: iced::Pixels(fb.size),
                font,
                ..canvas::Text::default()
            });
        }

        vec![frame.into_geometry()]
    }
}

pub(crate) fn view_floating_lyrics_window(app: &RecordLabsApp) -> Element<'_, Message> {
    let Some(track) = app.current_track.as_ref() else {
        return container(
            stack![
                mouse_area(
                    container(
                        text("Record Labs Floating Lyrics")
                            .font(FONT_SEMIBOLD)
                            .size(14)
                            .color(Color::WHITE),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::DragPipWindow),
                Canvas::new(PipResizeOverlay { hover_alpha: 0.35 })
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.45))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.15),
                width: 1.0,
                radius: Radius::from(16.0),
            },
            ..Default::default()
        })
        .into();
    };

    let ha = app.pip_hover_alpha.clamp(0.0, 1.0);
    let pip_font = if app.lyrics_font_style.eq_ignore_ascii_case("classic") {
        FONT_BOLD
    } else {
        LYRICS_DISPLAY_BOLD
    };
    let rows: Vec<super::lyrics_canvas::DisplayLyricRow> = build_lyrics_rows(app)
        .iter()
        .filter(|r| !r.is_background && !r.text.trim().is_empty())
        .cloned()
        .collect();

    let lyrics_area = Canvas::new(FloatingLyricsCanvas {
        title: track.title.clone(),
        artist: track.artist.clone(),
        loading: app.lyrics_loading,
        font: pip_font,
        rows,
        pos_ms: app.smooth_lyrics_position_ms(),
        manual_offset: app.pip_manual_offset,
        manual_browse: app.pip_manual_browse,
        dark_ink: app.pip_dark_ink_blend.clamp(0.0, 1.0),
        translate_enabled: app.lyrics_translate_enabled,
        romanize_enabled: app.romanize_enabled,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    let drag_title = mouse_area(
        row![
            icon_svg(
                Icon::DragHandle,
                18.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.60 * ha)
            ),
            container(
                text(format!("{} • {}", track.title, track.artist))
                    .font(pip_font)
                    .size(11.0)
                    .wrapping(iced::widget::text::Wrapping::None)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.75 * ha)),
            )
            .width(Length::Fill)
            .clip(true),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .height(Length::Fill)
        .width(Length::Fill),
    )
    .interaction(mouse::Interaction::Grab)
    .on_press(Message::DragPipWindow);

    let transport = row![
        button(
            container(icon_svg(
                Icon::SkipPrevious,
                16.0,
                Color::from_rgba(1.0, 1.0, 1.0, ha)
            ))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
        )
        .padding(0)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::PreviousTrack),
        button(
            container(icon_svg(
                if app.playback.is_playing {
                    Icon::Pause
                } else {
                    Icon::Play
                },
                16.0,
                Color::from_rgba(1.0, 1.0, 1.0, ha),
            ))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
        )
        .padding(0)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::TogglePlayPause),
        button(
            container(icon_svg(
                Icon::SkipNext,
                16.0,
                Color::from_rgba(1.0, 1.0, 1.0, ha)
            ))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
        )
        .padding(0)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::NextTrack),
    ]
    .spacing(4)
    .align_y(Alignment::Center);

    let win_actions = row![
        button(
            container(icon_svg(
                Icon::OpenInNew,
                16.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.85 * ha),
            ))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
        )
        .padding(0)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::RestoreMainWindowFromPip),
        button(
            container(icon_svg(
                Icon::Close,
                16.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.85 * ha),
            ))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
        )
        .padding(0)
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::ClosePipWindow),
    ]
    .spacing(2)
    .align_y(Alignment::Center);

    let top_strip: Element<'_, Message> = container(
        row![drag_title, transport, win_actions]
            .spacing(8)
            .height(Length::Fixed(28.0))
            .align_y(Alignment::Center),
    )
    .padding(theme::pad4(7.0, 14.0, 3.0, 14.0))
    .height(Length::Fixed(38.0))
    .width(Length::Fill)
    .align_y(iced::alignment::Vertical::Top)
    .into();

    let mut pip_stack = stack![
        container(lyrics_area)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(theme::pad4(38.0, 14.0, 12.0, 14.0)),
        container(top_strip)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(iced::alignment::Vertical::Top),
    ];

    if app.pip_manual_browse {
        let sync_pill = button(
            row![
                icon_svg(Icon::Refresh, 13.0, Color::from_rgba(1.0, 1.0, 1.0, 0.90)),
                text("Sync")
                    .font(FONT_SEMIBOLD)
                    .size(11.0)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.90)),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([4, 10])
        .style(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.68))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.25),
                width: 1.0,
                radius: Radius::from(12.0),
            },
            ..Default::default()
        })
        .on_press(Message::PipSyncLyrics);
        pip_stack = pip_stack.push(
            container(sync_pill)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(iced::alignment::Vertical::Bottom)
                .padding(theme::pad4(0.0, 0.0, 6.0, 0.0)),
        );
    }

    pip_stack = pip_stack.push(
        Canvas::new(PipResizeOverlay { hover_alpha: ha })
            .width(Length::Fill)
            .height(Length::Fill),
    );

    let body = container(pip_stack.width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(if ha > 0.004 {
                Color::from_rgba(0.0, 0.0, 0.0, 0.45 * ha)
            } else {
                Color::TRANSPARENT
            })),
            border: Border {
                color: if ha > 0.004 {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.15 * ha)
                } else {
                    Color::TRANSPARENT
                },
                width: if ha > 0.01 { 1.0 } else { 0.0 },
                radius: Radius::from(16.0),
            },
            ..Default::default()
        });

    mouse_area(body)
        .on_enter(Message::PipHoverChanged(true))
        .on_exit(Message::PipHoverChanged(false))
        .into()
}

/// Interactive hit regions (in logical DIP coordinates) for the native layered PiP window.
#[derive(Debug, Default, Clone)]
pub(crate) struct PipHitTargets {
    pub prev_btn: Option<Rectangle>,
    pub play_btn: Option<Rectangle>,
    pub next_btn: Option<Rectangle>,
    pub restore_btn: Option<Rectangle>,
    pub close_btn: Option<Rectangle>,
    pub sync_btn: Option<Rectangle>,
    pub rows: Vec<(Rectangle, i64)>,
}

struct CachedPipGlyph {
    gw: u32,
    gh: u32,
    ox: f32,
    oy: f32,
    bits: Vec<u8>,
    sw: u32,
    sh: u32,
    shadow_pad: i32,
    shadow_bits: Vec<u8>,
}

type PipGlyphBitmap = Option<Arc<CachedPipGlyph>>;
static PIP_GLYPH_CACHE: OnceLock<Mutex<HashMap<(char, u16), PipGlyphBitmap>>> = OnceLock::new();

fn blur_glyph_shadow(gw: u32, gh: u32, bits: &[u8], radius: usize) -> (u32, u32, i32, Vec<u8>) {
    let r = radius.clamp(2, 12);
    let pad = r * 3;
    let sw = gw as usize + pad * 2;
    let sh = gh as usize + pad * 2;
    let len = sw * sh;
    let mut cur = vec![0.0_f32; len];
    for y in 0..gh as usize {
        let src_row = y * gw as usize;
        let dst_row = (y + pad) * sw + pad;
        for x in 0..gw as usize {
            cur[dst_row + x] = f32::from(bits[src_row + x]);
        }
    }
    let mut tmp = vec![0.0_f32; len];
    let k = (r * 2 + 1) as f32;
    for _pass in 0..3 {
        // Horizontal box blur
        for y in 0..sh {
            let row = y * sw;
            for x in 0..sw {
                let x0 = x.saturating_sub(r);
                let x1 = (x + r).min(sw - 1);
                let mut sum = 0.0_f32;
                for ix in x0..=x1 {
                    sum += cur[row + ix];
                }
                tmp[row + x] = sum / k;
            }
        }
        // Vertical box blur
        for y in 0..sh {
            let y0 = y.saturating_sub(r);
            let y1 = (y + r).min(sh - 1);
            let row = y * sw;
            for x in 0..sw {
                let mut sum = 0.0_f32;
                for iy in y0..=y1 {
                    sum += tmp[iy * sw + x];
                }
                cur[row + x] = sum / k;
            }
        }
    }
    let out: Vec<u8> = cur
        .into_iter()
        .map(|v| {
            let norm = (v / 255.0).clamp(0.0, 1.0);
            let boosted = (norm.powf(0.68) * 1.18).clamp(0.0, 1.0);
            (boosted * 255.0).round() as u8
        })
        .collect();
    (sw as u32, sh as u32, pad as i32, out)
}

fn build_cached_pip_glyph(ch: char, q_em: f32) -> PipGlyphBitmap {
    let (gw, gh, ox, oy, bits) = rasterize_glyph_alpha_bitmap(ch, q_em)?;
    let radius = (q_em * 0.20).round().clamp(4.0, 10.0) as usize;
    let (sw, sh, shadow_pad, shadow_bits) = blur_glyph_shadow(gw, gh, &bits, radius);
    Some(Arc::new(CachedPipGlyph {
        gw,
        gh,
        ox,
        oy,
        bits,
        sw,
        sh,
        shadow_pad,
        shadow_bits,
    }))
}

fn cached_pip_glyph(ch: char, em_px: f32) -> PipGlyphBitmap {
    let key_em = (em_px * 2.0).round().clamp(16.0, 200.0) as u16;
    let q_em = f32::from(key_em) * 0.5;
    let cache = PIP_GLYPH_CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(512)));
    if let Ok(mut guard) = cache.lock() {
        if let Some(hit) = guard.get(&(ch, key_em)) {
            return hit.clone();
        }
        let bmp = build_cached_pip_glyph(ch, q_em);
        if guard.len() > 512 {
            guard.clear();
        }
        guard.insert((ch, key_em), bmp.clone());
        return bmp;
    }
    build_cached_pip_glyph(ch, q_em)
}

struct RgbaBuf<'a> {
    w: u32,
    h: u32,
    data: &'a mut [u8],
}

#[inline]
fn blend_premul(buf: &mut [u8], px_idx: usize, sr: f32, sg: f32, sb: f32, sa: f32) {
    let a = sa.clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let off = px_idx * 4;
    let inv = 1.0 - a;
    let dr = f32::from(buf[off]);
    let dg = f32::from(buf[off + 1]);
    let db = f32::from(buf[off + 2]);
    let da = f32::from(buf[off + 3]);

    let out_a = (a * 255.0 + da * inv).clamp(0.0, 255.0);
    buf[off] = (sr * a * 255.0 + dr * inv).clamp(0.0, out_a).round() as u8;
    buf[off + 1] = (sg * a * 255.0 + dg * inv).clamp(0.0, out_a).round() as u8;
    buf[off + 2] = (sb * a * 255.0 + db * inv).clamp(0.0, out_a).round() as u8;
    buf[off + 3] = out_a.round() as u8;
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, rad: f32) -> f32 {
    let r = rad.min(hw).min(hh);
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[allow(clippy::too_many_arguments)]
fn fill_pip_rounded_rect(
    buf: &mut RgbaBuf<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rad: f32,
    color: [f32; 4],
    clip_y: (f32, f32),
) {
    let x0 = x.floor().max(0.0) as i32;
    let x1 = (x + w).ceil().min(buf.w as f32) as i32;
    let y0 = y.floor().max(clip_y.0.floor()).max(0.0) as i32;
    let y1 = (y + h).ceil().min(clip_y.1.ceil()).min(buf.h as f32) as i32;
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hw = w * 0.5;
    let hh = h * 0.5;
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row_off = py as usize * buf.w as usize;
        for px in x0..x1 {
            let d = sd_rounded_box(px as f32 + 0.5, fy, cx, cy, hw, hh, rad);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_premul(
                    buf.data,
                    row_off + px as usize,
                    color[0],
                    color[1],
                    color[2],
                    color[3] * cov,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_pip_rounded_rect(
    buf: &mut RgbaBuf<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rad: f32,
    thickness: f32,
    color: [f32; 4],
) {
    let x0 = (x - thickness).floor().max(0.0) as i32;
    let x1 = (x + w + thickness).ceil().min(buf.w as f32) as i32;
    let y0 = (y - thickness).floor().max(0.0) as i32;
    let y1 = (y + h + thickness).ceil().min(buf.h as f32) as i32;
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hw = w * 0.5;
    let hh = h * 0.5;
    let half_t = (thickness * 0.5).max(0.45);
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row_off = py as usize * buf.w as usize;
        for px in x0..x1 {
            let d = sd_rounded_box(px as f32 + 0.5, fy, cx, cy, hw, hh, rad);
            let ring_d = (d + half_t).abs() - half_t;
            let cov = (0.5 - ring_d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_premul(
                    buf.data,
                    row_off + px as usize,
                    color[0],
                    color[1],
                    color[2],
                    color[3] * cov,
                );
            }
        }
    }
}

fn fill_pip_circle(buf: &mut RgbaBuf<'_>, cx: f32, cy: f32, r: f32, color: [f32; 4]) {
    let x0 = (cx - r - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + r + 1.0).ceil().min(buf.w as f32) as i32;
    let y0 = (cy - r - 1.0).floor().max(0.0) as i32;
    let y1 = (cy + r + 1.0).ceil().min(buf.h as f32) as i32;
    for py in y0..y1 {
        let dy = (py as f32 + 0.5) - cy;
        let row_off = py as usize * buf.w as usize;
        for px in x0..x1 {
            let d = ((px as f32 + 0.5) - cx).hypot(dy) - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_premul(
                    buf.data,
                    row_off + px as usize,
                    color[0],
                    color[1],
                    color[2],
                    color[3] * cov,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_pip_line(
    buf: &mut RgbaBuf<'_>,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    thickness: f32,
    color: [f32; 4],
) {
    let r = thickness * 0.5;
    let x0 = (ax.min(bx) - r - 1.0).floor().max(0.0) as i32;
    let x1 = (ax.max(bx) + r + 1.0).ceil().min(buf.w as f32) as i32;
    let y0 = (ay.min(by) - r - 1.0).floor().max(0.0) as i32;
    let y1 = (ay.max(by) + r + 1.0).ceil().min(buf.h as f32) as i32;
    let vx = bx - ax;
    let vy = by - ay;
    let len_sq = (vx * vx + vy * vy).max(0.0001);
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row_off = py as usize * buf.w as usize;
        for px in x0..x1 {
            let wx = (px as f32 + 0.5) - ax;
            let wy = fy - ay;
            let t = ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0);
            let dist = (wx - vx * t).hypot(wy - vy * t) - r;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_premul(
                    buf.data,
                    row_off + px as usize,
                    color[0],
                    color[1],
                    color[2],
                    color[3] * cov,
                );
            }
        }
    }
}

fn fill_pip_triangle(
    buf: &mut RgbaBuf<'_>,
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    color: [f32; 4],
) {
    let x0 = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
    let x1 = (a.0.max(b.0).max(c.0) + 1.0).ceil().min(buf.w as f32) as i32;
    let y0 = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
    let y1 = (a.1.max(b.1).max(c.1) + 1.0).ceil().min(buf.h as f32) as i32;
    let edge = |p: (f32, f32), q: (f32, f32), x: f32, y: f32| -> f32 {
        (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0)
    };
    let area = edge(a, b, c.0, c.1);
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    for py in y0..y1 {
        let fy = py as f32 + 0.5;
        let row_off = py as usize * buf.w as usize;
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let e0 = edge(a, b, fx, fy) * sign / ((b.0 - a.0).hypot(b.1 - a.1).max(0.001));
            let e1 = edge(b, c, fx, fy) * sign / ((c.0 - b.0).hypot(c.1 - b.1).max(0.001));
            let e2 = edge(c, a, fx, fy) * sign / ((a.0 - c.0).hypot(a.1 - c.1).max(0.001));
            let cov = (e0.min(e1).min(e2) + 0.5).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_premul(
                    buf.data,
                    row_off + px as usize,
                    color[0],
                    color[1],
                    color[2],
                    color[3] * cov,
                );
            }
        }
    }
}

fn measure_pip_text_width(text: &str, font_size_dip: f32) -> f32 {
    text.chars()
        .map(|ch| estimate_char_width(ch, font_size_dip))
        .sum()
}

fn wrap_pip_text(text: &str, font_size_dip: f32, max_width_dip: f32) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let space_w = estimate_char_width(' ', font_size_dip);
    let mut cur_w = 0.0_f32;
    for w in words {
        let ww = measure_pip_text_width(w, font_size_dip);
        if current.is_empty() {
            current.push_str(w);
            cur_w = ww;
        } else if cur_w + space_w + ww <= max_width_dip {
            current.push(' ');
            current.push_str(w);
            cur_w += space_w + ww;
        } else {
            lines.push(current);
            current = w.to_string();
            cur_w = ww;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn blit_pip_glyph(
    buf: &mut RgbaBuf<'_>,
    gw: u32,
    gh: u32,
    alpha_bits: &[u8],
    dst_x: i32,
    dst_y: i32,
    color: [f32; 4],
    clip: (f32, f32, f32, f32),
    edge_fade: Option<(f32, f32, f32)>,
) {
    let (cx0, cy0, cx1, cy1) = clip;
    let x_start = dst_x.max(cx0.floor() as i32).max(0);
    let x_end = (dst_x + gw as i32).min(cx1.ceil() as i32).min(buf.w as i32);
    let y_start = dst_y.max(cy0.floor() as i32).max(0);
    let y_end = (dst_y + gh as i32).min(cy1.ceil() as i32).min(buf.h as i32);
    if x_start >= x_end || y_start >= y_end {
        return;
    }
    for py in y_start..y_end {
        let edge_mul = if let Some((fade_top, fade_bot, fade_len)) = edge_fade {
            let fy = py as f32 + 0.5;
            if fy < fade_top + fade_len {
                ((fy - fade_top) / fade_len).clamp(0.0, 1.0)
            } else if fy > fade_bot - fade_len {
                ((fade_bot - fy) / fade_len).clamp(0.0, 1.0)
            } else {
                1.0
            }
        } else {
            1.0
        };
        if edge_mul <= 0.002 {
            continue;
        }
        let gy = (py - dst_y) as usize;
        let g_row = gy * gw as usize;
        let b_row = py as usize * buf.w as usize;
        for px in x_start..x_end {
            let ga = alpha_bits[g_row + (px - dst_x) as usize];
            if ga == 0 {
                continue;
            }
            let a = (f32::from(ga) / 255.0) * color[3] * edge_mul;
            blend_premul(
                buf.data,
                b_row + px as usize,
                color[0],
                color[1],
                color[2],
                a,
            );
        }
    }
}

fn pip_ink_palette(dark_ink: f32) -> ([f32; 3], [f32; 3], f32) {
    let t = dark_ink.clamp(0.0, 1.0);
    let text_rgb = [
        1.0 + (0.078 - 1.0) * t,
        1.0 + (0.086 - 1.0) * t,
        1.0 + (0.102 - 1.0) * t,
    ];
    let shadow_rgb = [t, t, t];
    let shadow_scale = 1.0 + (0.78 - 1.0) * t;
    (text_rgb, shadow_rgb, shadow_scale)
}

#[allow(clippy::too_many_arguments)]
fn draw_pip_text(
    buf: &mut RgbaBuf<'_>,
    text: &str,
    x_dip: f32,
    y_top_dip: f32,
    font_size_dip: f32,
    scale: f32,
    color: [f32; 4],
    shadow_rgb: [f32; 3],
    shadow_strength: f32,
    clip_dip: (f32, f32, f32, f32),
    edge_fade_px: Option<(f32, f32, f32)>,
) {
    if color[3] <= 0.002 || text.is_empty() {
        return;
    }
    let em_px = font_size_dip * scale;
    let baseline_px = (y_top_dip + font_size_dip * inter_baseline_ratio()) * scale;
    let clip_px = (
        clip_dip.0 * scale,
        clip_dip.1 * scale,
        clip_dip.2 * scale,
        clip_dip.3 * scale,
    );
    let mut glyphs: Vec<(i32, i32, Arc<CachedPipGlyph>)> = Vec::with_capacity(text.chars().count());
    let mut pen_dip = x_dip;
    for ch in text.chars() {
        let adv = estimate_char_width(ch, font_size_dip);
        if !ch.is_whitespace()
            && let Some(glyph) = cached_pip_glyph(ch, em_px)
        {
            let gx = (pen_dip * scale - glyph.ox).round() as i32;
            let gy = (baseline_px - glyph.oy).round() as i32;
            glyphs.push((gx, gy, glyph));
        }
        pen_dip += adv;
    }

    if shadow_strength > 0.01 {
        let drop_y = (2.0 * scale).round().max(1.0) as i32;
        let core_y = (1.0 * scale).round().max(1.0) as i32;
        let soft_a = (color[3] * 0.92 * shadow_strength).clamp(0.0, 1.0);
        let core_a = (color[3] * 0.45 * shadow_strength).clamp(0.0, 1.0);
        for (gx, gy, glyph) in &glyphs {
            blit_pip_glyph(
                buf,
                glyph.sw,
                glyph.sh,
                &glyph.shadow_bits,
                *gx - glyph.shadow_pad,
                *gy - glyph.shadow_pad + drop_y,
                [shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], soft_a],
                clip_px,
                edge_fade_px,
            );
            blit_pip_glyph(
                buf,
                glyph.gw,
                glyph.gh,
                &glyph.bits,
                *gx,
                *gy + core_y,
                [shadow_rgb[0], shadow_rgb[1], shadow_rgb[2], core_a],
                clip_px,
                edge_fade_px,
            );
        }
    }

    for (gx, gy, glyph) in &glyphs {
        blit_pip_glyph(
            buf,
            glyph.gw,
            glyph.gh,
            &glyph.bits,
            *gx,
            *gy,
            color,
            clip_px,
            edge_fade_px,
        );
    }
}

fn draw_pip_hover_controls(
    buf: &mut RgbaBuf<'_>,
    app: &RecordLabsApp,
    width_dip: f32,
    scale: f32,
    hits: &mut PipHitTargets,
) {
    let ha = app.pip_hover_alpha.clamp(0.0, 1.0);
    let top_y = 6.0_f32;
    let btn_sz = 24.0_f32;
    let gap = 4.0_f32;
    let right_margin = 10.0_f32;

    let close_x = width_dip - right_margin - btn_sz;
    let restore_x = close_x - gap - btn_sz;
    let next_x = restore_x - gap - btn_sz;
    let play_x = next_x - gap - btn_sz;
    let prev_x = play_x - gap - btn_sz;

    hits.prev_btn = Some(Rectangle::new(
        [prev_x, top_y].into(),
        [btn_sz, btn_sz].into(),
    ));
    hits.play_btn = Some(Rectangle::new(
        [play_x, top_y].into(),
        [btn_sz, btn_sz].into(),
    ));
    hits.next_btn = Some(Rectangle::new(
        [next_x, top_y].into(),
        [btn_sz, btn_sz].into(),
    ));
    hits.restore_btn = Some(Rectangle::new(
        [restore_x, top_y].into(),
        [btn_sz, btn_sz].into(),
    ));
    hits.close_btn = Some(Rectangle::new(
        [close_x, top_y].into(),
        [btn_sz, btn_sz].into(),
    ));

    if ha <= 0.02 {
        return;
    }

    let dot_c = [1.0, 1.0, 1.0, 0.48 * ha];
    for row_i in 0..3 {
        for col_i in 0..2 {
            fill_pip_circle(
                buf,
                (12.0 + col_i as f32 * 4.5) * scale,
                (13.0 + row_i as f32 * 4.5) * scale,
                1.2 * scale,
                dot_c,
            );
        }
    }

    if let Some(ref tr) = app.current_track {
        let mut label = if tr.artist.trim().is_empty() {
            tr.title.clone()
        } else {
            format!("{} • {}", tr.title, tr.artist)
        };
        let max_title_w = (prev_x - 30.0).max(40.0);
        if measure_pip_text_width(&label, 12.0) > max_title_w {
            while label.chars().count() > 3
                && measure_pip_text_width(&format!("{label}..."), 12.0) > max_title_w
            {
                label.pop();
            }
            label.push_str("...");
        }
        draw_pip_text(
            buf,
            &label,
            26.0,
            top_y + 4.0,
            12.0,
            scale,
            [1.0, 1.0, 1.0, 0.84 * ha],
            [0.0, 0.0, 0.0],
            0.6,
            (24.0, top_y, prev_x - 4.0, top_y + btn_sz),
            None,
        );
    }

    let ic_col = [1.0, 1.0, 1.0, 0.90 * ha];
    let stroke_w = 1.65 * scale;

    {
        let cx = (prev_x + btn_sz * 0.5) * scale;
        let cy = (top_y + btn_sz * 0.5) * scale;
        let d = 4.2 * scale;
        draw_pip_line(
            buf,
            cx - d - 1.2 * scale,
            cy - d,
            cx - d - 1.2 * scale,
            cy + d,
            stroke_w,
            ic_col,
        );
        fill_pip_triangle(
            buf,
            (cx + d, cy - d),
            (cx - d * 0.4, cy),
            (cx + d, cy + d),
            ic_col,
        );
    }
    {
        let cx = (play_x + btn_sz * 0.5) * scale;
        let cy = (top_y + btn_sz * 0.5) * scale;
        if app.playback.is_playing {
            let d = 4.5 * scale;
            let bar_w = 2.4 * scale;
            fill_pip_rounded_rect(
                buf,
                cx - 3.6 * scale,
                cy - d,
                bar_w,
                d * 2.0,
                0.8 * scale,
                ic_col,
                (0.0, buf.h as f32),
            );
            fill_pip_rounded_rect(
                buf,
                cx + 1.2 * scale,
                cy - d,
                bar_w,
                d * 2.0,
                0.8 * scale,
                ic_col,
                (0.0, buf.h as f32),
            );
        } else {
            let d = 5.0 * scale;
            fill_pip_triangle(
                buf,
                (cx - d * 0.65, cy - d),
                (cx + d * 0.95, cy),
                (cx - d * 0.65, cy + d),
                ic_col,
            );
        }
    }
    {
        let cx = (next_x + btn_sz * 0.5) * scale;
        let cy = (top_y + btn_sz * 0.5) * scale;
        let d = 4.2 * scale;
        fill_pip_triangle(
            buf,
            (cx - d, cy - d),
            (cx + d * 0.4, cy),
            (cx - d, cy + d),
            ic_col,
        );
        draw_pip_line(
            buf,
            cx + d + 1.2 * scale,
            cy - d,
            cx + d + 1.2 * scale,
            cy + d,
            stroke_w,
            ic_col,
        );
    }
    {
        let cx = (restore_x + btn_sz * 0.5) * scale;
        let cy = (top_y + btn_sz * 0.5) * scale;
        let d = 4.3 * scale;
        draw_pip_line(buf, cx - d, cy + d, cx + d, cy - d, stroke_w, ic_col);
        draw_pip_line(
            buf,
            cx + 0.5 * scale,
            cy - d,
            cx + d,
            cy - d,
            stroke_w,
            ic_col,
        );
        draw_pip_line(
            buf,
            cx + d,
            cy - d,
            cx + d,
            cy - 0.5 * scale,
            stroke_w,
            ic_col,
        );
        draw_pip_line(
            buf,
            cx - d,
            cy + d,
            cx - 0.5 * scale,
            cy + d,
            stroke_w,
            ic_col,
        );
        draw_pip_line(
            buf,
            cx - d,
            cy + 0.5 * scale,
            cx - d,
            cy + d,
            stroke_w,
            ic_col,
        );
    }
    {
        let cx = (close_x + btn_sz * 0.5) * scale;
        let cy = (top_y + btn_sz * 0.5) * scale;
        let d = 4.0 * scale;
        draw_pip_line(buf, cx - d, cy - d, cx + d, cy + d, stroke_w, ic_col);
        draw_pip_line(buf, cx - d, cy + d, cx + d, cy - d, stroke_w, ic_col);
    }
}

struct PipRowLayout<'a> {
    row: &'a DisplayLyricRow,
    wrapped: Vec<String>,
    subline: Option<String>,
    font_size: f32,
    y_top: f32,
    height: f32,
}

/// Renders the transparent Floating Lyrics PiP window into premultiplied RGBA bytes cleanly in pure Rust.
pub(crate) fn render_floating_lyrics_rgba(
    app: &RecordLabsApp,
    width_dip: f32,
    height_dip: f32,
    scale: f32,
    cam_y: &mut Option<f32>,
) -> (u32, u32, Vec<u8>, PipHitTargets) {
    let w_dip = width_dip.max(rl_store::prefs::PIP_MIN_WIDTH);
    let h_dip = height_dip.max(rl_store::prefs::PIP_MIN_HEIGHT);
    let sc = scale.clamp(1.0, 3.0);
    let w_px = (w_dip * sc).round().max(1.0) as u32;
    let h_px = (h_dip * sc).round().max(1.0) as u32;
    let mut raw = vec![0u8; (w_px as usize) * (h_px as usize) * 4];
    let mut hits = PipHitTargets::default();
    let ha = app.pip_hover_alpha.clamp(0.0, 1.0);

    // 1. Rounded card mask (`alpha = 0` outside card corners; `alpha >= 1` inside when unhovered for Win32 hit-testing)
    let rad_px = 16.0 * sc;
    let w_f = w_px as f32;
    let h_f = h_px as f32;
    let hw = w_f * 0.5;
    let hh = h_f * 0.5;
    let bg_alpha = if ha > 0.004 { 0.45 * ha } else { 0.0 };
    for py in 0..h_px {
        let fy = py as f32 + 0.5;
        let row_off = py as usize * w_px as usize;
        for px in 0..w_px {
            let d = sd_rounded_box(px as f32 + 0.5, fy, hw, hh, hw, hh, rad_px);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let off = (row_off + px as usize) * 4;
                if ha > 0.004 {
                    raw[off] = 0;
                    raw[off + 1] = 0;
                    raw[off + 2] = 0;
                    raw[off + 3] = (bg_alpha * cov * 255.0).round().clamp(1.0, 255.0) as u8;
                } else if cov > 0.05 && cfg!(target_os = "windows") {
                    raw[off + 3] = 1;
                }
            }
        }
    }

    let mut buf = RgbaBuf {
        w: w_px,
        h: h_px,
        data: &mut raw,
    };

    if ha > 0.004 {
        stroke_pip_rounded_rect(
            &mut buf,
            0.5 * sc,
            0.5 * sc,
            w_f - sc,
            h_f - sc,
            rad_px,
            1.0 * sc,
            [1.0, 1.0, 1.0, 0.15 * ha],
        );
    }

    // 2. Top hover controls + hit regions
    draw_pip_hover_controls(&mut buf, app, w_dip, sc, &mut hits);

    // 3. Centered scrolling lyrics body (adaptive white-on-dark vs charcoal-on-bright ink)
    let dark_ink = app.pip_dark_ink_blend.clamp(0.0, 1.0);
    let (text_rgb, shadow_rgb, sh_mul) = pip_ink_palette(dark_ink);
    let body_top = 30.0_f32;
    let body_bot = (h_dip - 4.0).max(body_top + 28.0);
    let body_clip = (4.0, body_top, w_dip - 4.0, body_bot);
    let edge_fade = Some((body_top * sc, body_bot * sc, (14.0 * sc).max(6.0)));
    let rows = build_lyrics_rows(app);

    if rows.is_empty() {
        let placeholder = if app.lyrics_loading {
            "Loading lyrics..."
        } else if let Some(ref tr) = app.current_track {
            tr.title.as_str()
        } else {
            "No lyrics available"
        };
        let font_sz = 16.5;
        let tw = measure_pip_text_width(placeholder, font_sz);
        let px = ((w_dip - tw) * 0.5).max(16.0);
        let py = body_top + ((body_bot - body_top) - font_sz * 1.2) * 0.5;
        draw_pip_text(
            &mut buf,
            placeholder,
            px,
            py,
            font_sz,
            sc,
            [text_rgb[0], text_rgb[1], text_rgb[2], 0.88],
            shadow_rgb,
            sh_mul,
            body_clip,
            edge_fade,
        );
    } else {
        let pos_ms = app.smooth_lyrics_position_ms();
        let mut active_idx = 0usize;
        for (idx, r) in rows.iter().enumerate() {
            if r.start_ms as f64 <= pos_ms {
                active_idx = idx;
            } else {
                break;
            }
        }
        let max_line_w = (w_dip - 36.0).max(140.0);
        let mut layouts: Vec<PipRowLayout<'_>> = Vec::with_capacity(rows.len());
        let mut y_cursor = 0.0_f32;
        for (idx, r) in rows.iter().enumerate() {
            let is_active = idx == active_idx;
            let font_sz = if is_active { 20.0 } else { 16.0 };
            let wrapped = wrap_pip_text(&r.text, font_sz, max_line_w);
            let line_count = wrapped.len().max(1) as f32;
            let subline = if app.lyrics_translate_enabled
                && let Some(ref tr) = r.translated
            {
                Some(tr.clone())
            } else if app.romanize_enabled
                && let Some(ref rom) = r.romanized
            {
                Some(rom.clone())
            } else {
                None
            };
            let sub_h = if subline.is_some() { 18.0 } else { 0.0 };
            let h = line_count * font_sz * 1.24 + sub_h;
            layouts.push(PipRowLayout {
                row: r,
                wrapped,
                subline,
                font_size: font_sz,
                y_top: y_cursor,
                height: h,
            });
            y_cursor += h + 14.0;
        }

        let target_cam = layouts
            .get(active_idx)
            .map(|l| l.y_top + l.height * 0.5)
            .unwrap_or(0.0);
        let smooth_cam = match *cam_y {
            Some(prev) => {
                let diff = target_cam - prev;
                if diff.abs() < 0.35 {
                    target_cam
                } else {
                    prev + diff * 0.22
                }
            }
            None => target_cam,
        };
        *cam_y = Some(smooth_cam);

        let manual_shift = if app.pip_manual_browse {
            app.pip_manual_offset
        } else {
            0.0
        };
        let center_screen_y = (body_top + body_bot) * 0.5;
        let offset_y = center_screen_y - smooth_cam + manual_shift;

        for (idx, layout) in layouts.iter().enumerate() {
            let screen_y = layout.y_top + offset_y;
            if screen_y + layout.height < body_top - 4.0 || screen_y > body_bot + 4.0 {
                continue;
            }
            let dist = idx.abs_diff(active_idx);
            let row_alpha = match dist {
                0 => 1.0_f32,
                1 => 0.72,
                2 => 0.54,
                _ => 0.38,
            };
            hits.rows.push((
                Rectangle::new(
                    [12.0, screen_y.max(body_top)].into(),
                    [w_dip - 24.0, layout.height].into(),
                ),
                layout.row.start_ms,
            ));

            let is_active = dist == 0;
            let words_total = layout.row.words.len();
            let mut word_cursor = 0usize;
            for (li, line_text) in layout.wrapped.iter().enumerate() {
                let ly = screen_y + li as f32 * layout.font_size * 1.24;
                let line_w = measure_pip_text_width(line_text, layout.font_size);
                let start_x = ((w_dip - line_w) * 0.5).max(16.0);

                if !cfg!(target_os = "linux") && is_active && words_total > 0 {
                    let mut x = start_x;
                    for token in line_text.split(' ') {
                        let tw = measure_pip_text_width(token, layout.font_size);
                        let word_a = if let Some(word) = layout.row.words.get(word_cursor) {
                            let ws = word.start_ms as f64;
                            let we = (word.end_ms.max(word.start_ms + 1)) as f64;
                            let frac = ((pos_ms - ws) / (we - ws)).clamp(0.0, 1.0) as f32;
                            0.62 + 0.38 * frac
                        } else {
                            1.0
                        };
                        word_cursor += 1;
                        draw_pip_text(
                            &mut buf,
                            token,
                            x,
                            ly,
                            layout.font_size,
                            sc,
                            [text_rgb[0], text_rgb[1], text_rgb[2], word_a],
                            shadow_rgb,
                            sh_mul,
                            body_clip,
                            edge_fade,
                        );
                        x += tw + estimate_char_width(' ', layout.font_size);
                    }
                } else {
                    draw_pip_text(
                        &mut buf,
                        line_text,
                        start_x,
                        ly,
                        layout.font_size,
                        sc,
                        [text_rgb[0], text_rgb[1], text_rgb[2], row_alpha],
                        shadow_rgb,
                        sh_mul * if is_active { 1.0 } else { 0.85 },
                        body_clip,
                        edge_fade,
                    );
                }
            }

            if let Some(ref sub) = layout.subline {
                let sub_y = screen_y + layout.wrapped.len().max(1) as f32 * layout.font_size * 1.24;
                let sw = measure_pip_text_width(sub, 12.5);
                let sx = ((w_dip - sw) * 0.5).max(16.0);
                draw_pip_text(
                    &mut buf,
                    sub,
                    sx,
                    sub_y,
                    12.5,
                    sc,
                    [
                        text_rgb[0],
                        text_rgb[1],
                        text_rgb[2],
                        (row_alpha * 0.76).clamp(0.32, 0.82),
                    ],
                    shadow_rgb,
                    sh_mul * 0.7,
                    body_clip,
                    edge_fade,
                );
            }
        }
    }

    // 4. Bottom "Sync" pill when manually scrolled
    if app.pip_manual_browse {
        let pill_w = 56.0_f32;
        let pill_h = 22.0_f32;
        let px = (w_dip - pill_w) * 0.5;
        let py = (h_dip - pill_h - 8.0).max(body_top);
        hits.sync_btn = Some(Rectangle::new([px, py].into(), [pill_w, pill_h].into()));
        fill_pip_rounded_rect(
            &mut buf,
            px * sc,
            py * sc,
            pill_w * sc,
            pill_h * sc,
            11.0 * sc,
            [0.08, 0.08, 0.09, 0.78],
            (0.0, h_f),
        );
        stroke_pip_rounded_rect(
            &mut buf,
            px * sc,
            py * sc,
            pill_w * sc,
            pill_h * sc,
            11.0 * sc,
            1.0 * sc,
            [1.0, 1.0, 1.0, 0.28],
        );
        let label = "Sync";
        let lw = measure_pip_text_width(label, 11.5);
        draw_pip_text(
            &mut buf,
            label,
            px + (pill_w - lw) * 0.5,
            py + 4.0,
            11.5,
            sc,
            [1.0, 1.0, 1.0, 0.96],
            [0.0, 0.0, 0.0],
            0.0,
            (px, py, px + pill_w, py + pill_h),
            None,
        );
    }

    // 5. Linux native X11 resize grip matching KMP `PipResizeHandle`
    if cfg!(target_os = "linux") {
        let gx0 = (w_dip - 19.0) * sc;
        let gy0 = (h_dip - 19.0) * sc;
        let g_sz = 12.0 * sc;
        let grip_alpha = if ha > 0.01 { 0.35 + 0.50 * ha } else { 0.35 };
        let grip_col = [1.0, 1.0, 1.0, grip_alpha];
        let stroke = (1.6 * sc).max(1.2);
        for step in 1..=3 {
            let inset = g_sz * (1.0 - step as f32 / 3.0);
            draw_pip_line(
                &mut buf,
                gx0 + g_sz,
                gy0 + inset,
                gx0 + inset,
                gy0 + g_sz,
                stroke,
                grip_col,
            );
        }
    }

    (w_px, h_px, raw, hits)
}

/// Computes a compact state key and animation flag for native PiP overlays so Linux
/// `PipLite` skips CPU rasterization and X11 blits cleanly between lyric lines.
pub(crate) fn compute_native_pip_render_key(
    app: &RecordLabsApp,
    width_dip: f32,
    height_dip: f32,
    scale: f32,
    cam_y: Option<f32>,
) -> (u64, bool) {
    let w_dip = width_dip.max(rl_store::prefs::PIP_MIN_WIDTH);
    let h_dip = height_dip.max(rl_store::prefs::PIP_MIN_HEIGHT);
    let sc = scale.clamp(1.0, 3.0);
    let w_px = (w_dip * sc).round().max(1.0) as u32;
    let h_px = (h_dip * sc).round().max(1.0) as u32;
    let ha_q = (app.pip_hover_alpha.clamp(0.0, 1.0) * 64.0).round() as u8;
    let dark_ink_q = (app.pip_dark_ink_blend.clamp(0.0, 1.0) * 64.0).round() as u8;
    let target_hover = if app.pip_hovered { 1.0_f32 } else { 0.0_f32 };
    let target_ink = if app.pip_backdrop_light {
        1.0_f32
    } else {
        0.0_f32
    };
    let hover_fading = (app.pip_hover_alpha - target_hover).abs() > 0.005;
    let ink_fading = (app.pip_dark_ink_blend - target_ink).abs() > 0.005;

    let mut hasher = DefaultHasher::new();
    (
        w_px,
        h_px,
        ha_q,
        dark_ink_q,
        app.playback.is_playing,
        app.lyrics_loading,
        app.pip_manual_browse,
        app.pip_manual_offset.round() as i32,
        app.lyrics_translate_enabled,
        app.romanize_enabled,
        app.current_track
            .as_ref()
            .map(|t| (t.id.as_str(), t.title.as_str(), t.artist.as_str())),
    )
        .hash(&mut hasher);

    let rows = build_lyrics_rows(app);
    if rows.is_empty() {
        0_u8.hash(&mut hasher);
        return (hasher.finish(), hover_fading || ink_fading);
    }

    let pos_ms = app.smooth_lyrics_position_ms();
    let mut active_idx = 0usize;
    for (idx, r) in rows.iter().enumerate() {
        if r.start_ms as f64 <= pos_ms {
            active_idx = idx;
        } else {
            break;
        }
    }

    let max_line_w = (w_dip - 36.0).max(140.0);
    let mut y_cursor = 0.0_f32;
    let mut target_cam = 0.0_f32;
    for (idx, r) in rows.iter().enumerate() {
        let font_sz = if idx == active_idx { 20.0 } else { 16.0 };
        let wrapped = wrap_pip_text(&r.text, font_sz, max_line_w);
        let has_sub = (app.lyrics_translate_enabled && r.translated.is_some())
            || (app.romanize_enabled && r.romanized.is_some());
        let h = wrapped.len().max(1) as f32 * font_sz * 1.24 + if has_sub { 18.0 } else { 0.0 };
        if idx == active_idx {
            target_cam = y_cursor + h * 0.5;
            break;
        }
        y_cursor += h + 14.0;
    }

    let cam_gliding = cam_y.is_none_or(|prev| (target_cam - prev).abs() >= 0.35);
    let near_next_line = app.playback.is_playing
        && !app.playback_loading
        && rows
            .get(active_idx + 1)
            .is_some_and(|next| (next.start_ms as f64 - pos_ms) <= 150.0);
    let cam_q = cam_y.map_or(i32::MIN, |c| (c * 2.0).round() as i32);
    (
        1_u8,
        active_idx,
        rows.len(),
        rows.get(active_idx).map(|r| r.start_ms),
        rows.get(active_idx).map(|r| r.text.as_str()),
        cam_q,
    )
        .hash(&mut hasher);

    (
        hasher.finish(),
        cam_gliding || hover_fading || ink_fading || app.pip_manual_browse || near_next_line,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pip_ink_palette_transitions_from_white_black_shadow_to_charcoal_light_halo() {
        let (white_fg, black_sh, dark_mul) = pip_ink_palette(0.0);
        assert!((white_fg[0] - 1.0).abs() < 1e-6);
        assert!((black_sh[0] - 0.0).abs() < 1e-6);
        assert!((dark_mul - 1.0).abs() < 1e-6);

        let (charcoal_fg, white_sh, light_mul) = pip_ink_palette(1.0);
        assert!(charcoal_fg[0] < 0.12 && charcoal_fg[1] < 0.12 && charcoal_fg[2] < 0.15);
        assert!((white_sh[0] - 1.0).abs() < 1e-6);
        assert!(light_mul < 0.85);
    }

    #[test]
    fn pip_glyph_cache_clears_and_rebuilds_cleanly() {
        clear_pip_canvas_shadow_cache();
        let g = cached_pip_glyph('A', 18.0).expect("glyph A");
        assert!(g.sw > 0 && g.sh > 0 && !g.shadow_bits.is_empty());
        clear_pip_canvas_shadow_cache();
        let rebuilt = cached_pip_glyph('A', 18.0).expect("rebuilt");
        assert_eq!(rebuilt.sw, g.sw);
    }

    #[test]
    fn unpremultiply_rgba_recovers_straight_alpha_without_overflow() {
        let mut px = vec![0, 0, 0, 0, 128, 64, 0, 128, 200, 100, 50, 255];
        unpremultiply_rgba_in_place(&mut px);
        assert_eq!(&px[0..4], &[0, 0, 0, 0]);
        assert!((254..=255).contains(&px[4]));
        assert!((127..=128).contains(&px[5]));
        assert_eq!(px[6], 0);
        assert_eq!(px[7], 128);
        assert_eq!(&px[8..12], &[200, 100, 50, 255]);
    }

    #[test]
    fn pip_resize_direction_detects_all_edges_and_corners_without_blocking_controls() {
        use iced::window::Direction;
        let bounds = Rectangle::new(iced::Point::ORIGIN, Size::new(500.0, 180.0));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(4.0, 4.0), bounds),
            Some(Direction::NorthWest)
        ));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(496.0, 4.0), bounds),
            Some(Direction::NorthEast)
        ));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(4.0, 176.0), bounds),
            Some(Direction::SouthWest)
        ));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(496.0, 176.0), bounds),
            Some(Direction::SouthEast)
        ));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(3.0, 90.0), bounds),
            Some(Direction::West)
        ));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(497.0, 90.0), bounds),
            Some(Direction::East)
        ));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(250.0, 3.0), bounds),
            Some(Direction::North)
        ));
        assert!(matches!(
            pip_resize_direction_at(iced::Point::new(250.0, 177.0), bounds),
            Some(Direction::South)
        ));
        assert!(pip_resize_direction_at(iced::Point::new(250.0, 90.0), bounds).is_none());
        // Close button sits inside (w - 38..w - 14, y = 7..31) — must remain clickable.
        assert!(pip_resize_direction_at(iced::Point::new(500.0 - 26.0, 18.0), bounds).is_none());
    }

    #[test]
    fn android_landscape_player_and_lyrics_artwork_clamp_preserves_volume_row() {
        for page_h in [540.0_f32, 576.0, 600.0, 640.0, 720.0] {
            let safe_top = 24.0;
            let safe_bot = 24.0;
            let (_w, h) = clamp_landscape_player_artwork_size(
                420.0, 420.0, page_h, 0.0, safe_top, safe_bot, true,
            );
            let (pad_top, pad_bot, gap, controls_budget) = if page_h < 680.0 {
                (16.0 + safe_top, 20.0 + safe_bot, 12.0, 196.0)
            } else {
                (22.0 + safe_top, 28.0 + safe_bot, 16.0, 224.0)
            };
            assert!(
                h + pad_top + pad_bot + gap + controls_budget <= page_h + 0.5,
                "player volume row would clip at page_h={page_h}: art_h={h}"
            );

            let (_lw, lh) =
                clamp_landscape_lyrics_artwork_size(420.0, 420.0, page_h, 0.0, safe_top, safe_bot);
            assert!(
                lh + 48.0 + safe_top + safe_bot + 196.0 <= page_h + 0.5,
                "lyrics volume row would clip at page_h={page_h}: art_h={lh}"
            );
        }
    }
}
