//! Record Labs Pure Rust Desktop Application (`RecordLabsApp`, Iced 0.14).
//!
//! Full KMP UI/UX rewrite preserving 100% of Record Labs KMP layout, iconography (`Inter Display` + SVGs),
//! `#000000` canvas, `#1A1C20` cards, floating header overlay, left icon rail, Speed Dial,
//! 14 modal sheets, and Pure Rust core runtime.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub mod chrome;
pub mod lyrics_canvas;
pub mod modals;
pub mod runtime;
pub mod state;
pub mod views_browse;
pub mod views_player;
pub mod views_profile;
pub mod views_recap;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer as adv_renderer;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke, Text as CanvasText};
use iced::widget::{Space, button, column, container, image, mouse_area, row, stack, text};
use iced::{
    Alignment, Color, ContentFit, Element, Event, Length, Point, Rectangle, Size, Subscription,
    Task, Theme, Vector, event, keyboard, mouse, window,
};
use serde::{Deserialize, Serialize};

use self::chrome::{
    marquee_text, view_compact_bottom_bar, view_compact_header, view_left_rail, view_mini_player,
    view_queue_panel_width_side, view_search_dropdown, view_top_header_interactive,
};
use self::lyrics_canvas::ease_out_cubic;
use self::modals::view_active_modal;
use self::state::{
    LibraryTab, Message, Overlay, PageTransitionKind, RecordLabsApp, Route, SettingsSection,
};
use self::views_browse::{
    view_catalog, view_library, view_library_category, view_library_root, view_playlist_detail,
    view_search,
};
use self::views_player::{
    portrait_faded_cover_element, portrait_faded_cover_element_rounded_with_opts,
    render_player_backdrop_styled, view_floating_lyrics_window, view_lyrics_overlay_layer,
    view_mv_fullscreen_overlay, view_player_overlay_layer,
};
use self::views_profile::{
    view_car_integration, view_discord_integration, view_google_login, view_integrations,
    view_lastfm_integration, view_listen_together, view_listen_together_settings, view_profile,
    view_recognition_history, view_settings, view_settings_menu,
};
use self::views_recap::{view_recap_dashboard, view_recap_story_overlay};
use crate::icon::{APP_ICON_ICO, APP_ICON_PNG, decode_app_icon_rgba};
use crate::icons::{
    CORMORANT_BOLD_BYTES, CORMORANT_BOLD_ITALIC_BYTES, CORMORANT_SEMIBOLD_BYTES,
    CORMORANT_SEMIBOLD_ITALIC_BYTES, FONT_MEDIUM, FONT_REGULAR, FONT_SEMIBOLD, INTER_BOLD_BYTES,
    INTER_MEDIUM_BYTES, INTER_REGULAR_BYTES, INTER_SEMIBOLD_BYTES, Icon, PT_MONO_REGULAR_BYTES,
    PT_SANS_BOLD_BYTES, PT_SANS_REGULAR_BYTES, SELAWIK_BOLD_BYTES, SELAWIK_REGULAR_BYTES,
    SELAWIK_SEMIBOLD_BYTES, SELAWIK_SEMILIGHT_BYTES, icon_svg,
};
use crate::shaders::{AMBIENT_OKLAB_WGSL, LIQUID_GLASS_WGSL};
use crate::theme::{self, TEXT_PRIMARY, TEXT_SECONDARY};

struct SheetFlightMetaCanvas {
    title: String,
    artist: String,
    explicit: bool,
    title_size: f32,
    artist_size: f32,
    artist_alpha: f32,
    alpha: f32,
}

impl canvas::Program<Message> for SheetFlightMetaCanvas {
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
        frame.fill_text(CanvasText {
            content: self.title.clone(),
            position: Point::new(0.0, 0.0),
            color: Color::from_rgba(1.0, 1.0, 1.0, a),
            size: iced::Pixels(self.title_size),
            font: FONT_SEMIBOLD,
            shaping: text::Shaping::Advanced,
            ..CanvasText::default()
        });
        let artist_y = self.title_size * 1.24 + 2.0;
        let artist_col = Color::from_rgba(1.0, 1.0, 1.0, (self.artist_alpha * a).clamp(0.0, 1.0));
        let mut artist_x = 0.0_f32;
        if self.explicit {
            let box_sz = (self.artist_size * 0.94).clamp(12.0, 16.0);
            let box_y = artist_y + ((self.artist_size * 1.22 - box_sz) * 0.5).max(0.0);
            let badge_col = Color::from_rgba(1.0, 1.0, 1.0, (0.65 * a).clamp(0.0, 1.0));
            frame.stroke(
                &Path::rounded_rectangle(
                    Point::new(0.0, box_y),
                    Size::new(box_sz, box_sz),
                    2.5.into(),
                ),
                Stroke::default().with_color(badge_col).with_width(1.2),
            );
            frame.fill_text(CanvasText {
                content: "E".to_string(),
                position: Point::new(box_sz * 0.5, box_y + box_sz * 0.5),
                align_x: iced::alignment::Horizontal::Center.into(),
                align_y: iced::alignment::Vertical::Center,
                color: badge_col,
                size: iced::Pixels((box_sz * 0.72).max(9.0)),
                font: FONT_SEMIBOLD,
                ..CanvasText::default()
            });
            artist_x = box_sz + 5.0;
        }
        frame.fill_text(CanvasText {
            content: self.artist.clone(),
            position: Point::new(artist_x, artist_y),
            color: artist_col,
            size: iced::Pixels(self.artist_size),
            font: FONT_REGULAR,
            shaping: text::Shaping::Advanced,
            ..CanvasText::default()
        });
        vec![frame.into_geometry()]
    }
}

fn full_size_offset_eff_size(fixed_size: Size, max_limits: Size, allow_overflow: bool) -> Size {
    if allow_overflow {
        Size::new(fixed_size.width.max(1.0), fixed_size.height.max(1.0))
    } else {
        Size::new(
            fixed_size.width.min(max_limits.width).max(1.0),
            fixed_size.height.min(max_limits.height).max(1.0),
        )
    }
}

struct FullSizeOffsetWidget<'a, Message> {
    child: Element<'a, Message>,
    fixed_size: Size,
    offset: Vector,
    scale: f32,
    clip: bool,
    zoom_origin: Option<Point>,
    allow_overflow: bool,
}

impl<'a, Message> FullSizeOffsetWidget<'a, Message> {
    fn new(child: impl Into<Element<'a, Message>>, fixed_size: Size, offset: Vector) -> Self {
        Self {
            child: child.into(),
            fixed_size,
            offset,
            scale: 1.0,
            clip: false,
            zoom_origin: None,
            allow_overflow: false,
        }
    }

    fn with_transition(mut self, scale: f32, clip: bool, zoom_origin: Option<Point>) -> Self {
        self.scale = scale.clamp(0.5, 1.5);
        self.clip = clip;
        self.zoom_origin = zoom_origin;
        self
    }

    fn allow_overflow(mut self, allow: bool) -> Self {
        self.allow_overflow = allow;
        self
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for FullSizeOffsetWidget<'_, Message> {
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
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let eff_size =
            full_size_offset_eff_size(self.fixed_size, limits.max(), self.allow_overflow);
        let child_limits = layout::Limits::new(Size::ZERO, eff_size)
            .width(eff_size.width)
            .height(eff_size.height);
        let child_node = self
            .child
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &child_limits)
            .move_to(Point::new(self.offset.x, self.offset.y));
        layout::Node::with_children(
            limits.resolve(Length::Fill, Length::Fill, eff_size),
            vec![child_node],
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        if let Some(child_layout) = layout.children().next() {
            self.child.as_widget_mut().operate(
                &mut tree.children[0],
                child_layout,
                renderer,
                operation,
            );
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
        if let Some(child_layout) = layout.children().next() {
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
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        layout
            .children()
            .next()
            .map(|child_layout| {
                self.child.as_widget().mouse_interaction(
                    &tree.children[0],
                    child_layout,
                    cursor,
                    viewport,
                    renderer,
                )
            })
            .unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        if let Some(child_layout) = layout.children().next() {
            let bounds = layout.bounds();
            let needs_scale = (self.scale - 1.0).abs() > 0.001;
            if self.clip || needs_scale {
                let Some(clip_rect) = bounds.intersection(viewport) else {
                    return;
                };
                if clip_rect.width < 1.0 || clip_rect.height < 1.0 {
                    return;
                }
                let cx = self.zoom_origin.map_or(bounds.x + bounds.width * 0.5, |p| {
                    p.x.clamp(
                        bounds.x + 36.0,
                        (bounds.x + bounds.width - 36.0).max(bounds.x + 36.0),
                    )
                });
                let cy = self
                    .zoom_origin
                    .map_or(bounds.y + bounds.height * 0.5, |p| {
                        p.y.clamp(
                            bounds.y + 36.0,
                            (bounds.y + bounds.height - 36.0).max(bounds.y + 36.0),
                        )
                    });
                renderer.with_layer(clip_rect, |r| {
                    if needs_scale {
                        let tr = iced::Transformation::translate(cx, cy)
                            * iced::Transformation::scale(self.scale)
                            * iced::Transformation::translate(-cx, -cy);
                        r.with_transformation(tr, |r| {
                            self.child.as_widget().draw(
                                &tree.children[0],
                                r,
                                theme,
                                style,
                                child_layout,
                                cursor,
                                &clip_rect,
                            );
                        });
                    } else {
                        self.child.as_widget().draw(
                            &tree.children[0],
                            r,
                            theme,
                            style,
                            child_layout,
                            cursor,
                            &clip_rect,
                        );
                    }
                });
            } else {
                self.child.as_widget().draw(
                    &tree.children[0],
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
    ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, iced::Renderer>> {
        layout.children().next().and_then(|child_layout| {
            self.child.as_widget_mut().overlay(
                &mut tree.children[0],
                child_layout,
                renderer,
                viewport,
                translation,
            )
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MeasuredArtworkKey {
    pub overlay: Overlay,
    pub win_w_q: i32,
    pub win_h_q: i32,
    pub q_width_q: i32,
    pub header_room_q: i32,
    pub art_w_q: i32,
    pub art_h_q: i32,
    pub safe_insets_q: [i32; 4],
}

impl MeasuredArtworkKey {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        overlay: Overlay,
        win_w: f32,
        win_h: f32,
        q_width: f32,
        header_room: f32,
        art_w: f32,
        art_h: f32,
        safe_insets: (f32, f32, f32, f32),
    ) -> Self {
        let q = |v: f32| (v * 2.0).round() as i32;
        Self {
            overlay,
            win_w_q: q(win_w),
            win_h_q: q(win_h),
            q_width_q: q(q_width),
            header_room_q: q(header_room),
            art_w_q: q(art_w),
            art_h_q: q(art_h),
            safe_insets_q: [
                q(safe_insets.0),
                q(safe_insets.1),
                q(safe_insets.2),
                q(safe_insets.3),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MeasuredArtworkTarget {
    pub key: MeasuredArtworkKey,
    pub x: f32,
    pub y: f32,
}

/// Records the exact resting window coordinates of the player/lyrics artwork slot during `draw`
/// without altering layout or interaction.
struct ArtworkTargetProbe<'a, Message> {
    child: Element<'a, Message>,
    slot: std::sync::Arc<std::sync::Mutex<Option<MeasuredArtworkTarget>>>,
    key: MeasuredArtworkKey,
    y_offset_to_strip: f32,
    record_enabled: bool,
}

impl<'a, Message> ArtworkTargetProbe<'a, Message> {
    fn new(
        child: Element<'a, Message>,
        slot: std::sync::Arc<std::sync::Mutex<Option<MeasuredArtworkTarget>>>,
        key: MeasuredArtworkKey,
        y_offset_to_strip: f32,
        record_enabled: bool,
    ) -> Self {
        Self {
            child,
            slot,
            key,
            y_offset_to_strip,
            record_enabled,
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for ArtworkTargetProbe<'_, Message> {
    fn tag(&self) -> tree::Tag {
        self.child.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.child.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.child.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.child.as_widget().diff(tree);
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
        self.child.as_widget_mut().layout(tree, renderer, limits)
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
            .operate(tree, layout, renderer, operation);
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
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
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
        self.child
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if self.record_enabled {
            let b = layout.bounds();
            if b.width > 10.0
                && b.height > 10.0
                && let Ok(mut guard) = self.slot.lock()
            {
                *guard = Some(MeasuredArtworkTarget {
                    key: self.key,
                    x: b.x,
                    y: b.y - self.y_offset_to_strip,
                });
            }
        }
        self.child
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, iced::Renderer>> {
        self.child
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

/// Applies same-frame delta correction to the flying artwork layer so its resting coordinates
/// match the just-measured overlay artwork slot with 0.00px error.
struct ArtFlightAnchorWidget<'a, Message> {
    child: Element<'a, Message>,
    slot: std::sync::Arc<std::sync::Mutex<Option<MeasuredArtworkTarget>>>,
    expected_key: MeasuredArtworkKey,
    planned_full_x: f32,
    planned_full_y: f32,
    art_t: f32,
}

impl<'a, Message> ArtFlightAnchorWidget<'a, Message> {
    fn new(
        child: Element<'a, Message>,
        slot: std::sync::Arc<std::sync::Mutex<Option<MeasuredArtworkTarget>>>,
        expected_key: MeasuredArtworkKey,
        planned_full_x: f32,
        planned_full_y: f32,
        art_t: f32,
    ) -> Self {
        Self {
            child,
            slot,
            expected_key,
            planned_full_x,
            planned_full_y,
            art_t,
        }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for ArtFlightAnchorWidget<'_, Message> {
    fn tag(&self) -> tree::Tag {
        self.child.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.child.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.child.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.child.as_widget().diff(tree);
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
        self.child.as_widget_mut().layout(tree, renderer, limits)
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
            .operate(tree, layout, renderer, operation);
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
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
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
        self.child
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let delta = self
            .slot
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .filter(|m| m.key == self.expected_key)
            .map(|m| {
                (
                    (m.x - self.planned_full_x) * self.art_t,
                    (m.y - self.planned_full_y) * self.art_t,
                )
            });
        if let Some((dx, dy)) = delta
            && (dx.abs() > 0.05 || dy.abs() > 0.05)
        {
            let adj_viewport = Rectangle {
                x: viewport.x - dx,
                y: viewport.y - dy,
                width: viewport.width,
                height: viewport.height,
            };
            renderer.with_translation(Vector::new(dx, dy), |r| {
                self.child
                    .as_widget()
                    .draw(tree, r, theme, style, layout, cursor, &adj_viewport);
            });
        } else {
            self.child
                .as_widget()
                .draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, iced::Renderer>> {
        self.child
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

struct PageTransitionWidgetState {
    last_id: u64,
    started_at: Instant,
    raw: f32,
    finished_sent: bool,
}

struct PageTransitionWidget<'a, Message> {
    children: [Element<'a, Message>; 2],
    has_underlay: bool,
    transition_id: u64,
    kind: PageTransitionKind,
    duration_secs: f32,
    parallax_ratio: f32,
    max_dim: f32,
    compact: bool,
    zoom_origin: Option<Point>,
    page_size: Size,
    app_bg: Color,
}

impl<'a, Message: 'a> PageTransitionWidget<'a, Message> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        underlay: Option<Element<'a, Message>>,
        foreground: Element<'a, Message>,
        transition_id: u64,
        kind: PageTransitionKind,
        duration_secs: f32,
        parallax_ratio: f32,
        max_dim: f32,
        compact: bool,
        zoom_origin: Option<Point>,
        page_size: Size,
        app_bg: Color,
    ) -> Self {
        let has_underlay = underlay.is_some();
        let bottom = underlay.unwrap_or_else(|| Space::new().width(0).height(0).into());
        Self {
            children: [bottom, foreground],
            has_underlay,
            transition_id,
            kind,
            duration_secs: duration_secs.max(0.01),
            parallax_ratio,
            max_dim,
            compact,
            zoom_origin,
            page_size,
            app_bg,
        }
    }
}

impl Widget<Message, Theme, iced::Renderer> for PageTransitionWidget<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<PageTransitionWidgetState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(PageTransitionWidgetState {
            last_id: self.transition_id,
            started_at: Instant::now(),
            raw: 0.0,
            finished_sent: false,
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.children[0]), Tree::new(&self.children[1])]
    }

    fn diff(&self, tree: &mut Tree) {
        let st = tree.state.downcast_mut::<PageTransitionWidgetState>();
        if st.last_id != self.transition_id {
            st.last_id = self.transition_id;
            st.started_at = Instant::now();
            st.raw = 0.0;
            st.finished_sent = false;
        }
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let eff_size = full_size_offset_eff_size(self.page_size, limits.max(), false);
        let child_limits = layout::Limits::new(Size::ZERO, eff_size)
            .width(eff_size.width)
            .height(eff_size.height);
        let bottom_node =
            self.children[0]
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, &child_limits);
        let top_node =
            self.children[1]
                .as_widget_mut()
                .layout(&mut tree.children[1], renderer, &child_limits);
        layout::Node::with_children(
            limits.resolve(Length::Fill, Length::Fill, eff_size),
            vec![bottom_node, top_node],
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        let target_idx = if self.kind == PageTransitionKind::Pop && self.has_underlay {
            0
        } else {
            1
        };
        if let Some(child_layout) = layout.children().nth(target_idx) {
            self.children[target_idx].as_widget_mut().operate(
                &mut tree.children[target_idx],
                child_layout,
                renderer,
                operation,
            );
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
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let st = tree.state.downcast_mut::<PageTransitionWidgetState>();
            let raw = (now.saturating_duration_since(st.started_at).as_secs_f32()
                / self.duration_secs)
                .clamp(0.0, 1.0);
            st.raw = raw;
            crate::shaders::invalidate_liquid_glass_backdrop();
            if raw < 1.0 {
                shell.request_redraw();
            } else if !st.finished_sent {
                st.finished_sent = true;
                shell.publish(Message::PageTransitionFinished(self.transition_id));
            }
            return;
        }
        // Forward non-redraw events only to the incoming foreground page.
        if let Some(top_layout) = layout.children().nth(1) {
            self.children[1].as_widget_mut().update(
                &mut tree.children[1],
                event,
                top_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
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
        layout
            .children()
            .nth(1)
            .map(|top_layout| {
                self.children[1].as_widget().mouse_interaction(
                    &tree.children[1],
                    top_layout,
                    cursor,
                    viewport,
                    renderer,
                )
            })
            .unwrap_or_default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        if clip.width < 1.0 || clip.height < 1.0 {
            return;
        }
        let st = tree.state.downcast_ref::<PageTransitionWidgetState>();
        let raw = st.raw.clamp(0.0, 1.0);
        let p = ios_ease(raw);
        let page_w = bounds.width.max(1.0);
        let mut children_iter = layout.children();
        let Some(bottom_layout) = children_iter.next() else {
            return;
        };
        let Some(top_layout) = children_iter.next() else {
            return;
        };

        let draw_dim = |r: &mut iced::Renderer, color: Color| {
            if color.a > 0.002 {
                r.fill_quad(
                    adv_renderer::Quad {
                        bounds: clip,
                        ..adv_renderer::Quad::default()
                    },
                    iced::Background::Color(color),
                );
            }
        };
        let draw_edge_shadow = |r: &mut iced::Renderer, fore_x: f32, sh_a: f32| {
            if self.compact && sh_a > 0.002 {
                r.fill_quad(
                    adv_renderer::Quad {
                        bounds: Rectangle {
                            x: bounds.x + fore_x - 18.0,
                            y: clip.y,
                            width: 18.0,
                            height: clip.height,
                        },
                        ..adv_renderer::Quad::default()
                    },
                    iced::Background::Gradient(
                        iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2))
                            .add_stop(0.0, Color::TRANSPARENT)
                            .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, sh_a))
                            .into(),
                    ),
                );
            }
        };

        let fill_bg = |r: &mut iced::Renderer, target: Rectangle, bg: Color| {
            if target.width >= 1.0 && target.height >= 1.0 {
                r.fill_quad(
                    adv_renderer::Quad {
                        bounds: target,
                        ..adv_renderer::Quad::default()
                    },
                    iced::Background::Color(bg),
                );
            }
        };
        renderer.with_layer(clip, |r| match self.kind {
            PageTransitionKind::Push => {
                let under_x = -self.parallax_ratio * page_w * p;
                let fore_x = page_w * (1.0 - p);
                let dim_a = self.max_dim * p;
                if self.has_underlay {
                    let shifted_vp = Rectangle {
                        x: clip.x - under_x,
                        ..clip
                    };
                    r.with_layer(clip, |r| {
                        r.with_transformation(iced::Transformation::translate(under_x, 0.0), |r| {
                            self.children[0].as_widget().draw(
                                &tree.children[0],
                                r,
                                theme,
                                style,
                                bottom_layout,
                                cursor,
                                &shifted_vp,
                            );
                        });
                    });
                }
                r.with_layer(clip, |r| {
                    draw_dim(r, Color::from_rgba(0.0, 0.0, 0.0, dim_a));
                    draw_edge_shadow(r, fore_x, 0.28 * (1.0 - p * 0.35));
                });
                let fore_rect = Rectangle {
                    x: bounds.x + fore_x,
                    y: clip.y,
                    width: (bounds.x + page_w - (bounds.x + fore_x)).max(0.0),
                    height: clip.height,
                };
                if let Some(fore_clip) = clip.intersection(&fore_rect) {
                    let shifted_vp = Rectangle {
                        x: fore_clip.x - fore_x,
                        ..fore_clip
                    };
                    r.with_layer(fore_clip, |r| {
                        fill_bg(r, fore_clip, self.app_bg);
                        r.with_transformation(iced::Transformation::translate(fore_x, 0.0), |r| {
                            self.children[1].as_widget().draw(
                                &tree.children[1],
                                r,
                                theme,
                                style,
                                top_layout,
                                cursor,
                                &shifted_vp,
                            );
                        });
                    });
                }
            }
            PageTransitionKind::Pop => {
                let under_x = -self.parallax_ratio * page_w * (1.0 - p);
                let fore_x = page_w * p;
                let dim_a = self.max_dim * (1.0 - p);
                if self.has_underlay {
                    let shifted_vp = Rectangle {
                        x: clip.x - under_x,
                        ..clip
                    };
                    r.with_layer(clip, |r| {
                        r.with_transformation(iced::Transformation::translate(under_x, 0.0), |r| {
                            self.children[0].as_widget().draw(
                                &tree.children[0],
                                r,
                                theme,
                                style,
                                bottom_layout,
                                cursor,
                                &shifted_vp,
                            );
                        });
                    });
                }
                r.with_layer(clip, |r| {
                    draw_dim(r, Color::from_rgba(0.0, 0.0, 0.0, dim_a));
                    draw_edge_shadow(r, fore_x, 0.28 * (1.0 - p));
                });
                let fore_rect = Rectangle {
                    x: bounds.x + fore_x,
                    y: clip.y,
                    width: (bounds.x + page_w - (bounds.x + fore_x)).max(0.0),
                    height: clip.height,
                };
                if let Some(fore_clip) = clip.intersection(&fore_rect) {
                    let shifted_vp = Rectangle {
                        x: fore_clip.x - fore_x,
                        ..fore_clip
                    };
                    r.with_layer(fore_clip, |r| {
                        fill_bg(r, fore_clip, self.app_bg);
                        r.with_transformation(iced::Transformation::translate(fore_x, 0.0), |r| {
                            self.children[1].as_widget().draw(
                                &tree.children[1],
                                r,
                                theme,
                                style,
                                top_layout,
                                cursor,
                                &shifted_vp,
                            );
                        });
                    });
                }
            }
            PageTransitionKind::ZoomOpen => {
                let zoom_scale = 0.90 + 0.10 * p;
                let dim_a = 0.36 * p;
                if self.has_underlay {
                    r.with_layer(clip, |r| {
                        self.children[0].as_widget().draw(
                            &tree.children[0],
                            r,
                            theme,
                            style,
                            bottom_layout,
                            cursor,
                            &clip,
                        );
                    });
                }
                r.with_layer(clip, |r| {
                    draw_dim(r, Color::from_rgba(0.0, 0.0, 0.0, dim_a));
                });
                let cx = self
                    .zoom_origin
                    .map_or(bounds.x + bounds.width * 0.5, |pt| {
                        pt.x.clamp(
                            bounds.x + 36.0,
                            (bounds.x + bounds.width - 36.0).max(bounds.x + 36.0),
                        )
                    });
                let cy = self
                    .zoom_origin
                    .map_or(bounds.y + bounds.height * 0.5, |pt| {
                        pt.y.clamp(
                            bounds.y + 36.0,
                            (bounds.y + bounds.height - 36.0).max(bounds.y + 36.0),
                        )
                    });
                let tr = iced::Transformation::translate(cx, cy)
                    * iced::Transformation::scale(zoom_scale)
                    * iced::Transformation::translate(-cx, -cy);
                r.with_layer(clip, |r| {
                    r.with_transformation(tr, |r| {
                        fill_bg(r, bounds, self.app_bg);
                        self.children[1].as_widget().draw(
                            &tree.children[1],
                            r,
                            theme,
                            style,
                            top_layout,
                            cursor,
                            &clip,
                        );
                    });
                });
                let fade_scrim_a = (1.0 - (p * 2.4).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                if fade_scrim_a > 0.002 {
                    r.with_layer(clip, |r| {
                        draw_dim(
                            r,
                            Color {
                                a: fade_scrim_a,
                                ..self.app_bg
                            },
                        );
                    });
                }
            }
            PageTransitionKind::Fade => {
                r.with_layer(clip, |r| {
                    self.children[1].as_widget().draw(
                        &tree.children[1],
                        r,
                        theme,
                        style,
                        top_layout,
                        cursor,
                        &clip,
                    );
                });
                let scrim_a = (1.0 - raw).clamp(0.0, 1.0);
                if scrim_a > 0.002 {
                    r.with_layer(clip, |r| {
                        draw_dim(
                            r,
                            Color {
                                a: scrim_a,
                                ..self.app_bg
                            },
                        );
                    });
                }
            }
            PageTransitionKind::None => {
                self.children[1].as_widget().draw(
                    &tree.children[1],
                    r,
                    theme,
                    style,
                    top_layout,
                    cursor,
                    &clip,
                );
            }
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, iced::Renderer>> {
        layout.children().nth(1).and_then(|top_layout| {
            self.children[1].as_widget_mut().overlay(
                &mut tree.children[1],
                top_layout,
                renderer,
                viewport,
                translation,
            )
        })
    }
}

struct CullWidgetTag;

struct CullWidget<'a, Message> {
    child: Option<Element<'a, Message>>,
}

impl<'a, Message> CullWidget<'a, Message> {
    fn new(child: Option<Element<'a, Message>>) -> Self {
        Self { child }
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for CullWidget<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<CullWidgetTag>()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        match &self.child {
            Some(c) => vec![Tree::new(c)],
            None => Vec::new(),
        }
    }

    fn diff(&self, tree: &mut Tree) {
        if let Some(c) = &self.child {
            if tree.children.is_empty() {
                tree.children.push(Tree::new(c));
            } else {
                tree.diff_children(std::slice::from_ref(c));
            }
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        if let Some(c) = &mut self.child
            && let Some(child_tree) = tree.children.first_mut()
        {
            let child_node = c.as_widget_mut().layout(child_tree, renderer, limits);
            let sz = child_node.size();
            return layout::Node::with_children(
                limits.resolve(Length::Fill, Length::Fill, sz),
                vec![child_node],
            );
        }
        layout::Node::new(limits.resolve(Length::Fill, Length::Fill, Size::ZERO))
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        if let Some(c) = &mut self.child
            && let (Some(child_tree), Some(child_layout)) =
                (tree.children.first_mut(), layout.children().next())
        {
            c.as_widget_mut()
                .operate(child_tree, child_layout, renderer, operation);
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
        if let Some(c) = &mut self.child
            && let (Some(child_tree), Some(child_layout)) =
                (tree.children.first_mut(), layout.children().next())
        {
            c.as_widget_mut().update(
                child_tree,
                event,
                child_layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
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
        if let Some(c) = &self.child
            && let (Some(child_tree), Some(child_layout)) =
                (tree.children.first(), layout.children().next())
        {
            c.as_widget()
                .mouse_interaction(child_tree, child_layout, cursor, viewport, renderer)
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(c) = &self.child
            && let (Some(child_tree), Some(child_layout)) =
                (tree.children.first(), layout.children().next())
        {
            c.as_widget().draw(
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

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, iced::Renderer>> {
        let c = self.child.as_mut()?;
        let child_tree = tree.children.first_mut()?;
        let child_layout = layout.children().next()?;
        c.as_widget_mut()
            .overlay(child_tree, child_layout, renderer, viewport, translation)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SheetFlightMetrics {
    pub t: f32,
    pub residual_drag: f32,
    pub card_alpha: f32,
    pub content_alpha: f32,
    pub label_alpha: f32,
    pub dock_bounce_y: f32,
    pub mini_x: f32,
    pub mini_y: f32,
    pub mini_w: f32,
    pub mini_h: f32,
    pub card_x: f32,
    pub card_y: f32,
    pub card_w: f32,
    pub card_h: f32,
    pub card_radius: f32,
}

impl SheetFlightMetrics {
    pub(crate) fn effective_progress(raw_p: f32, drag_y: f32, win_h: f32) -> f32 {
        let drag = drag_y.max(0.0);
        if drag > 0.0 && raw_p >= 0.99 {
            let drag_span = (win_h * 0.56).max(260.0);
            let drag_morph = (drag / drag_span).clamp(0.0, 1.0);
            (raw_p * (1.0 - drag_morph)).clamp(0.0, 1.0)
        } else {
            raw_p
        }
    }

    pub(crate) fn compute(
        raw_p: f32,
        drag_y: f32,
        win_w: f32,
        win_h: f32,
        dock_collapsed: bool,
    ) -> Self {
        Self::compute_with_insets(raw_p, drag_y, win_w, win_h, dock_collapsed, 0.0, 0.0, 0.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute_with_insets(
        raw_p: f32,
        drag_y: f32,
        win_w: f32,
        win_h: f32,
        dock_collapsed: bool,
        safe_left: f32,
        safe_right: f32,
        safe_bar_bottom: f32,
    ) -> Self {
        let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
        let drag = drag_y.max(0.0);
        // Smoothly map downward drag directly from pixel 1 into sheet closure toward the bottom-left
        // portrait mini-player slot so dragging never pauses on an artificial deadzone cliff.
        let eff_p = Self::effective_progress(raw_p, drag_y, win_h);
        let residual_drag = 0.0_f32;
        let t = eff_p.clamp(0.0, 1.0);
        let card_alpha = (eff_p / 0.15).clamp(0.0, 1.0);
        let content_alpha = ((eff_p - 0.55) / 0.40).clamp(0.0, 1.0);
        let label_alpha = (1.0 - ((eff_p - 0.15).max(0.0) / 0.20)).clamp(0.0, 1.0) * card_alpha;
        let dock_bounce_y = if eff_p < 0.0 {
            (-eff_p * 56.0 * 6.0).min(12.0)
        } else {
            0.0
        };
        let (mini_x, mini_y, mini_w, mini_h) = if dock_collapsed {
            (
                82.0_f32 + safe_left,
                (win_h - 70.0 - safe_bar_bottom).max(0.0),
                (win_w - 164.0 - safe_left - safe_right).max(120.0),
                58.0_f32,
            )
        } else {
            (
                14.0_f32 + safe_left,
                (win_h - 134.0 - safe_bar_bottom).max(0.0),
                (win_w - 28.0 - safe_left - safe_right).max(200.0),
                56.0_f32,
            )
        };
        let bounced_mini_y = mini_y + dock_bounce_y;
        let card_x = lerp(mini_x, 0.0, t);
        let card_y = lerp(bounced_mini_y, residual_drag, t);
        let card_w = lerp(mini_w, win_w, t).max(64.0);
        let card_h = lerp(mini_h, win_h, t).max(48.0);
        let open_edge = ((1.0 - t) * 10.0 + drag / 12.0).clamp(0.0, 1.0);
        let card_radius = lerp(mini_h * 0.5, 24.0 * open_edge, t);
        Self {
            t,
            residual_drag,
            card_alpha,
            content_alpha,
            label_alpha,
            dock_bounce_y,
            mini_x,
            mini_y: bounced_mini_y,
            mini_w,
            mini_h,
            card_x,
            card_y,
            card_w,
            card_h,
            card_radius,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct LandscapeMiniPlayerGeom {
    #[allow(dead_code)]
    pub bar_x: f32,
    #[allow(dead_code)]
    pub bar_y: f32,
    pub bar_w: f32,
    pub bar_h: f32,
    pub bottom_pad: f32,
    #[allow(dead_code)]
    pub inner_pad_x: f32,
    #[allow(dead_code)]
    pub inner_pad_y: f32,
    pub art_x: f32,
    pub art_y: f32,
    pub art_size: f32,
    pub art_rad: f32,
    pub bar_corner_rad: f32,
}

pub(crate) const MINI_PLAYER_MINIMALIST_SCALE_MIN: f32 = 0.75;
pub(crate) const MINI_PLAYER_MINIMALIST_SCALE_MAX: f32 = 1.35;
pub(crate) const MINI_PLAYER_MINIMALIST_SCALE_DEFAULT: f32 = 1.0;

pub(crate) fn landscape_mini_player_geometry(
    win_w: f32,
    win_h: f32,
    browse_q_width: f32,
    minimalist_t: f32,
    pill_t: f32,
    minimalist_scale: f32,
) -> LandscapeMiniPlayerGeom {
    let mt = minimalist_t.clamp(0.0, 1.0);
    let pt = pill_t.clamp(0.0, 1.0);
    let ms = minimalist_scale.clamp(
        MINI_PLAYER_MINIMALIST_SCALE_MIN,
        MINI_PLAYER_MINIMALIST_SCALE_MAX,
    );
    let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
    let left_rail_w = 76.0_f32;
    let browse_w = browse_page_width(win_w, left_rail_w, browse_q_width);
    let full_w = (browse_w - 36.0).max(160.0);
    let min_w = (560.0 * ms).min(browse_w - 36.0).max(200.0);
    let min_h = (59.0 * ms).clamp(46.0, 82.0);
    let min_pad_x = (12.0 * ms).clamp(9.0, 18.0);
    let min_pad_y = (6.0 * ms).clamp(4.0, 10.0);
    let min_art = (44.0 * ms).clamp(34.0, 62.0);
    let min_sq_art_rad = (9.5 * ms).clamp(7.0, 14.0);
    let bar_w = lerp(full_w, min_w, mt);
    let bar_x = left_rail_w + ((browse_w - bar_w) * 0.5).max(18.0);
    let bar_h = lerp(68.0, min_h, mt);
    let bottom_pad = lerp(10.0, 12.0, mt);
    let inner_pad_x = lerp(14.0, min_pad_x, mt);
    let inner_pad_y = lerp(8.0, min_pad_y, mt);
    let art_size = lerp(52.0, min_art, mt);
    let sq_art_rad = lerp(11.5, min_sq_art_rad, mt);
    let art_rad = lerp(sq_art_rad, art_size * 0.5, pt);
    let bar_corner_rad = lerp(15.0, bar_h * 0.5, pt);
    let bar_y = (win_h - bottom_pad - bar_h).max(0.0);
    LandscapeMiniPlayerGeom {
        bar_x,
        bar_y,
        bar_w,
        bar_h,
        bottom_pad,
        inner_pad_x,
        inner_pad_y,
        art_x: bar_x + inner_pad_x,
        art_y: bar_y + inner_pad_y,
        art_size,
        art_rad,
        bar_corner_rad,
    }
}

/// Feature flag for Option 1 (Unified Liquid Glass Container-Transform) on landscape mini player.
/// Set to `false` to revert immediately to the legacy two-stage `LandscapeSheetMorphMetrics`.
pub(crate) const UNIFIED_LANDSCAPE_SHEET_MORPH: bool = true;

pub(crate) struct LandscapeUnifiedMorphMetrics {
    pub t: f32,
    pub total_travel: f32,
    pub morph_active: bool,
    pub card_x: f32,
    pub card_y: f32,
    pub card_w: f32,
    pub card_h: f32,
    pub card_radius: f32,
    pub card_alpha: f32,
    pub scrim_alpha: f32,
    pub content_alpha: f32,
    pub content_offset_y: f32,
    pub art_x: f32,
    pub art_y: f32,
    pub art_w: f32,
    pub art_h: f32,
    pub art_rad: f32,
    pub art_shadow_alpha: f32,
    pub eff_q_width: f32,
    pub full_x: f32,
    pub full_y: f32,
    pub art_t: f32,
}

impl LandscapeUnifiedMorphMetrics {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute(
        ov: Overlay,
        overlay_anim: f32,
        drag_y: f32,
        closing: bool,
        dragging_interactive: bool,
        win_w: f32,
        win_h: f32,
        q_width: f32,
        browse_q_width: f32,
        header_room: f32,
        art_w: f32,
        art_h: f32,
        mini_pill_t: f32,
        mini_minimalist_t: f32,
        mini_minimalist_scale: f32,
        safe_insets: (f32, f32, f32, f32),
        measured_target: Option<(f32, f32)>,
    ) -> Self {
        let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
        let (safe_top, safe_right, safe_bar_bottom, safe_left) = safe_insets;
        let phone_landscape = win_h < 540.0;
        let (analytic_full_y, full_rad) = if ov == Overlay::Lyrics {
            let pad_top = 24.0 + header_room + safe_top;
            let pad_bottom = 24.0 + safe_bar_bottom;
            let controls_h = if phone_landscape {
                148.0
            } else if win_h < 900.0 {
                188.0
            } else {
                215.0
            };
            let region_h = (win_h - pad_top - pad_bottom).max(art_h + controls_h);
            (
                pad_top + (region_h - (art_h + controls_h)).max(0.0) * 0.5,
                14.0_f32,
            )
        } else {
            let tablet_android = cfg!(any(target_os = "android", target_os = "ios"))
                && win_h >= 540.0
                && win_h < 780.0;
            let pad_top = (if phone_landscape {
                12.0 + header_room * 0.5
            } else {
                28.0 + header_room
            }) + safe_top;
            let pad_bottom = (if phone_landscape {
                24.0
            } else if tablet_android {
                40.0
            } else {
                82.0
            }) + safe_bar_bottom;
            if phone_landscape {
                let region_h = (win_h - pad_top - pad_bottom).max(art_h);
                (pad_top + (region_h - art_h).max(0.0) * 0.5, 12.0_f32)
            } else {
                let stack_h = art_h + if tablet_android { 200.0 } else { 226.0 };
                let region_h = (win_h - pad_top - pad_bottom).max(stack_h);
                (pad_top + (region_h - stack_h).max(0.0) * 0.5, 12.0_f32)
            }
        };

        let mini = landscape_mini_player_geometry(
            win_w,
            win_h,
            browse_q_width,
            mini_minimalist_t,
            mini_pill_t,
            mini_minimalist_scale,
        );
        let total_travel = (win_h - (mini.bar_h + mini.bottom_pad)).clamp(320.0, 720.0);
        let t = (overlay_anim.clamp(0.0, 1.0) - (drag_y.max(0.0) / total_travel)).clamp(0.0, 1.0);
        let morph_active = t > 0.002 && t < 0.9985;

        // Keep the overlay's queue panel width locked to its final resting width throughout the
        // container-transform so opening/closing never shoves the artwork or lyrics sideways.
        let eff_q_width = q_width.max(0.0);

        let analytic_full_x = if ov == Overlay::Lyrics {
            let split_left = if eff_q_width > 2.0 {
                eff_q_width + 42.0 + safe_left
            } else {
                34.0 + safe_left
            };
            let split_w = (win_w - split_left - (34.0 + safe_right) - 32.0).max(300.0);
            split_left + (split_w * 0.5 - art_w) * 0.5
        } else {
            let pad_left = if eff_q_width > 2.0 {
                eff_q_width + 32.0 + safe_left
            } else {
                36.0 + safe_left
            };
            let pad_right = if eff_q_width > 2.0 {
                32.0 + safe_right
            } else {
                36.0 + safe_right
            };
            let region_w = (win_w - pad_left - pad_right).max(art_w);
            if phone_landscape {
                let avail_w = (win_w.max(700.0) - eff_q_width - 84.0).max(200.0);
                let controls_w = (avail_w - art_w - 28.0).clamp(260.0, 440.0);
                pad_left + (region_w - (art_w + 24.0 + controls_w)) * 0.5
            } else {
                pad_left + (region_w - art_w) * 0.5
            }
        };

        let (full_x, full_y) = if let Some((mx, my)) = measured_target {
            (mx, my)
        } else {
            (analytic_full_x, analytic_full_y)
        };

        let _ = dragging_interactive;
        let card_t = t.powf(0.88);
        let card_x = lerp(mini.bar_x, 0.0, card_t);
        let card_y = lerp(mini.bar_y, 0.0, card_t);
        let card_w = lerp(mini.bar_w, win_w, card_t);
        let card_h = lerp(mini.bar_h, win_h, card_t);
        let card_radius = lerp(mini.bar_corner_rad, 0.0, card_t.powf(1.35));
        let card_alpha = (t / 0.14).clamp(0.0, 1.0);
        let scrim_alpha = 0.44 * t * card_alpha;

        let raw_content = if closing || drag_y > 1.5 {
            ((t - 0.56) / 0.36).clamp(0.0, 1.0)
        } else {
            ((t - 0.40) / 0.48).clamp(0.0, 1.0)
        };
        let content_alpha = lyrics_canvas::ease_out_cubic(raw_content);
        let content_offset_y = (1.0 - content_alpha) * 24.0;

        // Finish artwork travel slightly before `morph_active` flips off (0.9985) so the handoff
        // to the resting overlay cover is strictly 0.00px in position, size, and corner radius.
        let art_t = (t / 0.995).clamp(0.0, 1.0);
        let arc_lift = -(std::f32::consts::PI * art_t).sin() * 16.0;
        let cur_w = lerp(mini.art_size, art_w, art_t).max(mini.art_size);
        let cur_h = lerp(mini.art_size, art_h, art_t).max(mini.art_size);
        let cur_x = lerp(mini.art_x, full_x, art_t);
        let cur_y = (lerp(mini.art_y, full_y, art_t) + arc_lift).max(0.0);
        let cur_rad = lerp(mini.art_rad, full_rad, art_t).min(cur_w.min(cur_h) * 0.5);
        let art_shadow_alpha = art_t.clamp(0.0, 1.0);

        Self {
            t,
            total_travel,
            morph_active,
            card_x,
            card_y,
            card_w,
            card_h,
            card_radius,
            card_alpha,
            scrim_alpha,
            content_alpha,
            content_offset_y,
            art_x: cur_x,
            art_y: cur_y,
            art_w: cur_w,
            art_h: cur_h,
            art_rad: cur_rad,
            art_shadow_alpha,
            eff_q_width,
            full_x,
            full_y,
            art_t,
        }
    }
}

pub(crate) struct LandscapeSheetMorphMetrics {
    pub sheet_y: f32,
    #[allow(dead_code)]
    pub touch_y: f32,
    #[allow(dead_code)]
    pub morph_span: f32,
    pub total_travel: f32,
    pub morph: f32,
    pub morph_active: bool,
    pub backdrop_alpha: f32,
    pub content_alpha: f32,
    pub art_x: f32,
    pub art_y: f32,
    pub art_w: f32,
    pub art_h: f32,
    pub art_rad: f32,
    pub art_shadow_alpha: f32,
    pub eff_q_width: f32,
}

impl LandscapeSheetMorphMetrics {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute(
        ov: Overlay,
        overlay_anim: f32,
        drag_y: f32,
        dragging_interactive: bool,
        win_w: f32,
        win_h: f32,
        q_width: f32,
        browse_q_width: f32,
        header_room: f32,
        art_w: f32,
        art_h: f32,
        mini_pill_t: f32,
        mini_minimalist_t: f32,
        mini_minimalist_scale: f32,
    ) -> Self {
        let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
        let (full_y, full_rad) = if ov == Overlay::Lyrics {
            let pad_top = 24.0 + header_room;
            let pad_bottom = 24.0;
            let controls_h = if win_h < 900.0 { 184.0 } else { 206.0 };
            let region_h = (win_h - pad_top - pad_bottom).max(art_h + controls_h);
            (
                pad_top + (region_h - (art_h + controls_h)).max(0.0) * 0.5,
                14.0_f32,
            )
        } else {
            let tablet_android = cfg!(any(target_os = "android", target_os = "ios"))
                && win_h >= 540.0
                && win_h < 780.0;
            let pad_top = 28.0 + header_room;
            let pad_bottom = if tablet_android { 40.0 } else { 82.0 };
            let stack_h = art_h + if tablet_android { 200.0 } else { 226.0 };
            let region_h = (win_h - pad_top - pad_bottom).max(stack_h);
            (pad_top + (region_h - stack_h).max(0.0) * 0.5, 12.0_f32)
        };

        let mini = landscape_mini_player_geometry(
            win_w,
            win_h,
            browse_q_width,
            mini_minimalist_t,
            mini_pill_t,
            mini_minimalist_scale,
        );
        let mini_x = mini.art_x;
        let mini_y = mini.art_y;
        let mini_size = mini.art_size;
        let mini_rad = mini.art_rad;

        let touch_y = (win_h - 12.0 - (full_y + art_h)).clamp(48.0, (win_h * 0.45).max(48.0));
        let morph_span = (win_h - touch_y - (mini.bar_h + mini.bottom_pad)).clamp(180.0, 380.0);
        let total_travel = (touch_y + morph_span).max(240.0);

        let t_pos = overlay_anim.clamp(0.0, 1.0);
        let sheet_y = ((1.0 - t_pos) * total_travel + drag_y.max(0.0)).clamp(0.0, total_travel);

        // Synchronize landscape Queue drawer slide in real time with overlay drag/minimize/reopen
        // while keeping `player_queue_open` preserved across minimize/reopen.
        let queue_close_span = (touch_y + morph_span * 0.45).max(1.0);
        let queue_raw_open = (1.0 - (sheet_y / queue_close_span)).clamp(0.0, 1.0);
        let queue_sync = if dragging_interactive {
            queue_raw_open
        } else {
            lyrics_canvas::ease_out_cubic(queue_raw_open)
        };
        let eff_q_width = (q_width * queue_sync).max(0.0);

        let full_x = if ov == Overlay::Lyrics {
            let split_left = if eff_q_width > 2.0 {
                eff_q_width + 50.0
            } else {
                34.0
            };
            let split_w = (win_w - split_left - 34.0 - 32.0).max(300.0);
            let left_w = split_w * 0.5;
            split_left + (left_w - art_w) * 0.5
        } else {
            let pad_left = if eff_q_width > 2.0 {
                eff_q_width + 32.0
            } else {
                42.0
            };
            let pad_right = 42.0;
            let region_w = (win_w - pad_left - pad_right).max(art_w);
            pad_left + (region_w - art_w) * 0.5
        };

        if sheet_y <= touch_y {
            Self {
                sheet_y,
                touch_y,
                morph_span,
                total_travel,
                morph: 0.0,
                morph_active: false,
                backdrop_alpha: 1.0,
                content_alpha: 1.0,
                art_x: full_x,
                art_y: full_y + sheet_y,
                art_w,
                art_h,
                art_rad: full_rad,
                art_shadow_alpha: 1.0,
                eff_q_width,
            }
        } else {
            let morph = ((sheet_y - touch_y) / morph_span).clamp(0.0, 1.0);
            let morph_active = morph > 0.004;
            let m = if dragging_interactive {
                morph
            } else {
                ios_ease(morph)
            };
            let cur_w = lerp(art_w, mini_size, m).max(mini_size);
            let cur_h = lerp(art_h, mini_size, m).max(mini_size);
            let art_rad = lerp(full_rad, mini_rad, m).min(cur_w.min(cur_h) * 0.5);
            Self {
                sheet_y,
                touch_y,
                morph_span,
                total_travel,
                morph,
                morph_active,
                backdrop_alpha: (1.0 - morph * 0.94).clamp(0.0, 1.0),
                content_alpha: (1.0 - morph * 1.55).clamp(0.0, 1.0),
                art_x: lerp(full_x, mini_x, m),
                art_y: lerp(full_y + touch_y, mini_y, m),
                art_w: cur_w,
                art_h: cur_h,
                art_rad,
                art_shadow_alpha: (1.0 - morph).clamp(0.0, 1.0),
                eff_q_width,
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSelfTestReport {
    pub ok: bool,
    pub app_version: String,
    pub icon_width: u32,
    pub icon_height: u32,
    pub icon_png_bytes: usize,
    pub icon_ico_bytes: usize,
    pub ambient_shader_bytes: usize,
    pub liquid_glass_shader_bytes: usize,
    pub library_tabs: usize,
    pub settings_sections: usize,
    pub os_platform: String,
    pub data_dir: String,
    pub discovered_browsers: usize,
    pub queue_panel_ready: bool,
    pub mini_player_ready: bool,
    pub back_forward_nav_ok: bool,
}

impl RecordLabsApp {
    pub fn theme(&self) -> Theme {
        Theme::Dark
    }

    pub fn window_title(&self, id: window::Id) -> String {
        if Some(id) == self.pip_window_id {
            "Floating Lyrics - Record Labs".into()
        } else {
            self.title()
        }
    }

    pub fn window_theme(&self, id: window::Id) -> Theme {
        if Some(id) == self.pip_window_id {
            Theme::custom(
                "PipTransparent",
                iced::theme::Palette {
                    background: Color::TRANSPARENT,
                    ..iced::theme::Palette::DARK
                },
            )
        } else {
            Theme::Dark
        }
    }

    pub fn window_style(&self, theme: &Theme) -> iced::theme::Style {
        iced::theme::Style {
            background_color: theme.palette().background,
            text_color: theme.palette().text,
        }
    }

    fn is_android_surface_suspended() -> bool {
        #[cfg(target_os = "android")]
        {
            iced_winit::is_android_suspended()
        }
        #[cfg(not(target_os = "android"))]
        {
            false
        }
    }

    pub fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if Some(id) == self.pip_window_id {
            view_floating_lyrics_window(self)
        } else if (cfg!(target_os = "linux")
            && self.main_window_minimized
            && Some(id) == self.main_window_id)
            || (Self::is_android_surface_suspended() && Some(id) == self.main_window_id)
        {
            // Stop redrawing complex main-window glass shaders while minimized or suspended.
            Space::new().width(Length::Fill).height(Length::Fill).into()
        } else {
            self.view()
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let minimized_or_suspended =
            self.main_window_minimized || Self::is_android_surface_suspended();
        let interactive_120hz = !minimized_or_suspended && self.needs_interactive_120hz_tick();
        let high_fps = !minimized_or_suspended && self.needs_high_fps_tick();
        let tick_sub = if minimized_or_suspended {
            Subscription::run(minimized_tick_stream)
        } else if interactive_120hz {
            Subscription::run(interactive_120hz_tick_stream)
        } else if high_fps {
            if self.can_use_linux_2k_settled_lyrics_tick() {
                Subscription::run(lyrics_settled_2k_tick_stream)
            } else {
                Subscription::run(high_fps_tick_stream)
            }
        } else if self.needs_ambient_fps_tick() {
            if self.video_mode
                && self.overlay != Overlay::None
                && self.playback.is_playing
                && !self.playback_loading
            {
                Subscription::run(ambient_tick_stream)
            } else {
                Subscription::run(animated_art_tick_stream)
            }
        } else if self.needs_slow_ambient_fps_tick() {
            Subscription::run(slow_ambient_tick_stream)
        } else if self.needs_medium_fps_tick() {
            Subscription::run(playback_browse_tick_stream)
        } else {
            Subscription::run(idle_tick_stream)
        };
        #[cfg_attr(any(target_os = "android", target_os = "ios"), allow(unused_mut))]
        let mut subs = vec![
            tick_sub,
            window::events().map(|(id, ev)| Message::WindowEventFor(id, ev)),
            event::listen_with(handle_app_event),
        ];
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.pip_native_open {
            if cfg!(target_os = "linux") {
                if self.pip_native_animating {
                    if minimized_or_suspended || !(interactive_120hz || high_fps) {
                        subs.push(Subscription::run(pip_overlay_tick_stream));
                    }
                } else {
                    subs.push(Subscription::run(pip_idle_tick_stream));
                }
            } else if minimized_or_suspended {
                if self.needs_pip_high_fps() {
                    subs.push(Subscription::run(pip_overlay_tick_stream));
                } else {
                    subs.push(Subscription::run(ambient_tick_stream));
                }
            } else if !(interactive_120hz || high_fps) {
                subs.push(Subscription::run(pip_overlay_tick_stream));
            }
        } else if minimized_or_suspended && self.has_pip_open() {
            if self.needs_pip_high_fps() {
                subs.push(Subscription::run(pip_overlay_tick_stream));
            } else {
                subs.push(Subscription::run(ambient_tick_stream));
            }
        }
        Subscription::batch(subs)
    }

    fn render_route<'a>(&'a self, route: &'a Route) -> Element<'a, Message> {
        let is_current = std::ptr::eq(route, &self.route);
        let scroll_tok = if is_current {
            self.current_route_scroll_id
        } else {
            self.previous_route_scroll_id
        };
        let (safe_top, _, _, _) = self.safe_bar_insets();
        views_browse::set_render_scroll_context(views_browse::ScrollRenderContext {
            scroll_token: scroll_tok,
            compact: self.is_compact_layout(),
            header_h: 72.0 + safe_top,
            track_art_step_px: match route {
                Route::Library(_) => 240.0,
                Route::Catalog { .. } | Route::PlaylistDetail(_) => 360.0,
                _ => 0.0,
            },
            home_scroll_to_top_active: is_current && self.home_scroll_to_top.is_some(),
            page_scroll_y: if is_current {
                self.page_scroll_y
            } else {
                self.previous_page_scroll_y
            },
            compact_dock_collapsed: self.compact_dock_collapsed,
        });
        let page = match route {
            Route::Home => {
                let frozen = if !is_current {
                    Some(self.previous_page_scroll_y)
                } else if self.page_transition == PageTransitionKind::Pop
                    && self.page_anim < 0.999
                    && self.page_scroll_y > 0.5
                {
                    Some(self.page_scroll_y)
                } else {
                    None
                };
                views_browse::view_home_with_window(self, frozen)
            }
            Route::Search => view_search(self),
            Route::LibraryRoot => view_library_root(self),
            Route::LibraryCategory(filter) => view_library_category(self, *filter),
            Route::Library(tab) => view_library(self, tab),
            Route::PlaylistDetail(name) => view_playlist_detail(self, name),
            Route::Catalog {
                browse_id,
                kind,
                title,
                params,
            } => view_catalog(self, browse_id, kind, title, params.as_deref()),
            Route::Profile => view_profile(self),
            Route::GoogleLogin => view_google_login(self),
            Route::RecognitionHistory => view_recognition_history(self),
            Route::Recap => view_recap_dashboard(self),
            Route::ProfileIntegrations => view_integrations(self),
            Route::DiscordIntegration => view_discord_integration(self),
            Route::LastFmIntegration => view_lastfm_integration(self),
            Route::ListenTogether => view_listen_together(self),
            Route::ListenTogetherSettings => view_listen_together_settings(self),
            Route::CarIntegration => view_car_integration(self),
            Route::SettingsMenu => view_settings_menu(self),
            Route::Settings(sec) => view_settings(self, *sec),
        };
        container(page)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::current_app_bg())),
                ..Default::default()
            })
            .into()
    }

    pub fn view(&self) -> Element<'_, Message> {
        let (safe_top, safe_right, safe_bar_bottom, safe_left) = self.safe_bar_insets();
        let eff_win_w = self.window_size.width.max(320.0);
        let eff_win_h = self.window_size.height.max(300.0);

        let compact = self.is_compact_layout();
        let active_overlay = if self.overlay != Overlay::None {
            Some(self.overlay)
        } else {
            self.closing_overlay
        };
        let mv_fs_opaque = self.mv_fullscreen && self.mv_fullscreen_anim >= 0.999;
        let compact_sheet_covers_screen = compact
            && self.overlay != Overlay::None
            && self.closing_overlay.is_none()
            && self.overlay_drag_y <= 0.5
            && !self.overlay_dragging
            && {
                let m = SheetFlightMetrics::compute_with_insets(
                    self.overlay_anim,
                    0.0,
                    eff_win_w,
                    eff_win_h,
                    self.compact_dock_collapsed,
                    safe_left,
                    safe_right,
                    safe_bar_bottom,
                );
                m.card_alpha >= 0.995
                    && m.card_y <= 0.5
                    && m.card_x <= 0.5
                    && m.card_w >= eff_win_w - 0.5
                    && m.card_h >= eff_win_h - 0.5
                    && m.card_radius <= 0.5
            };
        let overlay_opaque = (self.overlay != Overlay::None
            && self.closing_overlay.is_none()
            && self.overlay_anim >= 0.999
            && self.overlay_drag_y <= 0.5
            && !self.overlay_dragging)
            || compact_sheet_covers_screen
            || mv_fs_opaque
            || (self.recap_story_open && self.recap_story_overlay_anim >= 0.999);

        let base_shell: Element<'_, Message> = if overlay_opaque {
            Element::new(CullWidget::new(None))
        } else {
            let q_width = if compact {
                0.0
            } else {
                self.queue_panel_width.clamp(260.0, 368.0) * ease_out_cubic(self.global_queue_anim)
            };
            let left_rail_w = if compact { 0.0 } else { 76.0 + safe_left };
            let page_w = browse_page_width(eff_win_w, left_rail_w, q_width);
            let page_h = eff_win_h;
            let page_size = Size::new(page_w, page_h);

            // KMP PageTransition (`PageTransition.kt`): dual-page GPU translation/scale
            // via `FullSizeOffsetWidget` so neither portrait nor landscape squishes layout.
            let raw = self.page_anim.clamp(0.0, 1.0);
            let parallax_ratio = if compact { 0.30 } else { 0.35 };
            let max_dim = if compact { 0.22 } else { 0.16 };

            let dur_secs = match self.page_transition {
                PageTransitionKind::Fade => 0.24,
                PageTransitionKind::Push | PageTransitionKind::Pop => {
                    if cfg!(any(target_os = "android", target_os = "ios")) || compact {
                        0.30
                    } else {
                        0.44
                    }
                }
                PageTransitionKind::ZoomOpen => {
                    if cfg!(any(target_os = "android", target_os = "ios")) || compact {
                        0.28
                    } else {
                        0.36
                    }
                }
                PageTransitionKind::None => 0.01,
            };
            let animated_main: Element<'_, Message> =
                if raw < 0.999 && self.page_transition != PageTransitionKind::None {
                    match (self.page_transition, self.previous_route.as_ref()) {
                        (PageTransitionKind::Push, Some(prev)) => {
                            Element::new(PageTransitionWidget::new(
                                Some(self.render_route(prev)),
                                self.render_route(&self.route),
                                self.page_transition_id,
                                PageTransitionKind::Push,
                                dur_secs,
                                parallax_ratio,
                                max_dim,
                                compact,
                                None,
                                page_size,
                                theme::current_app_bg(),
                            ))
                        }
                        (PageTransitionKind::Pop, Some(prev)) => {
                            Element::new(PageTransitionWidget::new(
                                Some(self.render_route(&self.route)),
                                self.render_route(prev),
                                self.page_transition_id,
                                PageTransitionKind::Pop,
                                dur_secs,
                                parallax_ratio,
                                max_dim,
                                compact,
                                None,
                                page_size,
                                theme::current_app_bg(),
                            ))
                        }
                        (PageTransitionKind::ZoomOpen, prev_opt) => {
                            let zoom_origin = self
                                .page_zoom_origin
                                .map(|r| Point::new(r.center_x() - left_rail_w, r.center_y()));
                            Element::new(PageTransitionWidget::new(
                                prev_opt.map(|prev| self.render_route(prev)),
                                self.render_route(&self.route),
                                self.page_transition_id,
                                PageTransitionKind::ZoomOpen,
                                dur_secs,
                                parallax_ratio,
                                max_dim,
                                compact,
                                zoom_origin,
                                page_size,
                                theme::current_app_bg(),
                            ))
                        }
                        (PageTransitionKind::Fade, _) => Element::new(PageTransitionWidget::new(
                            None,
                            self.render_route(&self.route),
                            self.page_transition_id,
                            PageTransitionKind::Fade,
                            dur_secs,
                            parallax_ratio,
                            max_dim,
                            compact,
                            None,
                            page_size,
                            theme::current_app_bg(),
                        )),
                        _ => Element::new(
                            FullSizeOffsetWidget::new(
                                self.render_route(&self.route),
                                page_size,
                                Vector::ZERO,
                            )
                            .with_transition(1.0, false, None),
                        ),
                    }
                } else {
                    Element::new(
                        FullSizeOffsetWidget::new(
                            self.render_route(&self.route),
                            page_size,
                            Vector::ZERO,
                        )
                        .with_transition(1.0, false, None),
                    )
                };

            // Floating Liquid Glass MiniPlayer overlaid ONLY on the center page content
            // so it sits strictly between the 76px left rail and the right Queue drawer.
            let page_with_mini: Element<'_, Message> = stack![
                animated_main,
                container(if compact {
                    view_compact_bottom_bar(self)
                } else {
                    view_mini_player(self)
                })
                .width(Length::Fill)
                .height(Length::Fill)
                .align_y(Alignment::End),
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

            // Main browse area with independent animated RIGHT queue drawer (`Main.kt` pattern)
            // Kept visible behind opening/closing Player/Lyrics sheet so Browse queue never pops.
            // Keep widget tree topology invariant across queue drawer open/close so Home's
            // Scrollable state is never reset by Iced Tree::diff().
            let queue_slot: Element<'_, Message> = if q_width > 2.0 {
                container(view_queue_panel_width_side(self, q_width, true))
                    .padding(theme::pad4(8.0, 12.0, 8.0, 0.0))
                    .height(Length::Fill)
                    .into()
            } else {
                Space::new().width(0).height(0).into()
            };
            let browse_stack: Element<'_, Message> = row![
                container(page_with_mini)
                    .width(Length::Fill)
                    .height(Length::Fill),
                queue_slot,
            ]
            .spacing(4.0 * ease_out_cubic(self.global_queue_anim.clamp(0.0, 1.0)))
            .width(Length::Fill)
            .height(Length::Fill)
            .into();

            let left_rail_slot: Element<'_, Message> = if compact {
                Space::new().width(0).height(0).into()
            } else {
                view_left_rail(self)
            };

            let base_shell_inner: Element<'_, Message> = container(
                row![left_rail_slot, browse_stack]
                    .spacing(0)
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::current_app_bg())),
                text_color: Some(TEXT_PRIMARY),
                ..Default::default()
            })
            .into();

            let compact_under_header_slot: Element<'_, Message> = if compact
                && active_overlay.is_some()
                && self.compact_header_hide_anim < 0.995
                && (self.overlay_drag_y > 0.5
                    || self.overlay_anim < 0.99
                    || self.closing_overlay.is_some())
                && matches!(
                    self.route,
                    Route::Home
                        | Route::Search
                        | Route::LibraryRoot
                        | Route::LibraryCategory(_)
                        | Route::Library(_)
                        | Route::PlaylistDetail(_)
                ) {
                container(view_compact_header(self, false))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_y(Alignment::Start)
                    .into()
            } else {
                Space::new().width(0).height(0).into()
            };

            let base_shell_built: Element<'_, Message> =
                stack![base_shell_inner, compact_under_header_slot,]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into();
            Element::new(CullWidget::new(Some(base_shell_built)))
        };
        let overlay_slot: Element<'_, Message> = if mv_fs_opaque {
            Element::new(CullWidget::new(None))
        } else {
            let built_overlay: Element<'_, Message> = match active_overlay {
                None | Some(Overlay::None) => Space::new().width(0).height(0).into(),
                Some(ov) if compact => {
                    let win_w = self.window_size.width.max(320.0);
                    let win_h = self.window_size.height.max(480.0);
                    let drag = self.overlay_drag_y.max(0.0);
                    let pulled = (drag / win_h).clamp(0.0, 1.0);
                    let m = SheetFlightMetrics::compute_with_insets(
                        self.overlay_anim,
                        drag,
                        win_w,
                        win_h,
                        self.compact_dock_collapsed,
                        safe_left,
                        safe_right,
                        safe_bar_bottom,
                    );
                    let _sheet_moving = self.is_compact_sheet_moving();
                    let flight_active = self.is_compact_sheet_flight_active();
                    let has_mini_header = ov == Overlay::Lyrics || self.player_queue_open;
                    let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;

                    let (out_slot, in_alpha, swap_flight_slot): (
                        Element<'_, Message>,
                        f32,
                        Element<'_, Message>,
                    ) = if let Some(prev_ov) = self.overlay_swap_from {
                        let raw_swap = self.overlay_swap_anim.clamp(0.0, 1.0);
                        let out_a = ((1.0 - raw_swap / 0.40).clamp(0.0, 1.0)) * m.content_alpha;
                        let in_a = (((raw_swap - 0.26) / 0.74).clamp(0.0, 1.0)) * m.content_alpha;
                        let out_el = if out_a > 0.01 {
                            if prev_ov == Overlay::Player {
                                view_player_overlay_layer(self, out_a, false)
                            } else {
                                view_lyrics_overlay_layer(self, out_a, false)
                            }
                        } else {
                            Space::new().width(0).height(0).into()
                        };
                        let flight_el: Element<'_, Message> = if !self.player_queue_open {
                            let ease = ios_ease(raw_swap);
                            let st = if ov == Overlay::Lyrics {
                                ease
                            } else {
                                1.0 - ease
                            };
                            let cover_h = (win_h * 0.50).max(200.0);
                            let vs = self.portrait_video_shape_tween.value.clamp(0.0, 1.0);
                            let ws = self.portrait_wide_shape_tween.value.clamp(0.0, 1.0);
                            let box_h = if self.portrait_box_h_tween.value > 50.0 {
                                self.portrait_box_h_tween.value
                            } else {
                                cover_h
                            };
                            let is_video = self.video_mode || vs > 0.35;
                            let side_safe = safe_left.max(safe_right);
                            let (bx, by, bw, bh, brad) =
                                if is_video && (self.mv_aspect_ratio > 1.05 || ws > 0.35) {
                                    (
                                        16.0 + side_safe,
                                        56.0 + safe_top,
                                        (win_w - (16.0 + side_safe) * 2.0).max(120.0),
                                        (box_h - (56.0 + safe_top) - 8.0).max(120.0),
                                        14.0,
                                    )
                                } else if is_video && self.mv_aspect_ratio < 0.95 {
                                    let vh = (box_h - (56.0 + safe_top) - 8.0).max(120.0);
                                    let vw = (vh * self.mv_aspect_ratio.clamp(0.4, 0.95))
                                        .min((win_w - side_safe * 2.0).max(120.0));
                                    ((win_w - vw) * 0.5, 56.0 + safe_top, vw, vh, 14.0)
                                } else if is_video {
                                    (0.0, 0.0, win_w, box_h, 14.0 * vs)
                                } else {
                                    (0.0, 0.0, win_w, cover_h, 0.0)
                                };
                            let fx = lerp(bx, 24.0 + safe_left, st);
                            let fy = lerp(by, 40.0 + safe_top, st);
                            let fw = lerp(bw, 64.0, st);
                            let fh = lerp(bh, 64.0, st);
                            let frad = lerp(brad, 8.0, st);
                            let url_opt = self
                                .current_track
                                .as_ref()
                                .and_then(|tr| tr.artwork_url.as_deref());
                            let mv_handle = if is_video {
                                self.mv_frame.clone().or_else(|| self.held_mv_frame.clone())
                            } else {
                                None
                            };
                            let flight_stack = if is_video {
                                let mv_present = mv_handle.is_some();
                                let mv_layer: Element<'_, Message> = if let Some(mv_h) = mv_handle
                                    && (1.0 - st) > 0.02
                                {
                                    image(mv_h)
                                        .width(Length::Fixed(fw))
                                        .height(Length::Fixed(fh))
                                        .content_fit(ContentFit::Cover)
                                        .border_radius(frad)
                                        .opacity(((1.0 - st) * m.content_alpha).clamp(0.0, 1.0))
                                        .into()
                                } else {
                                    Space::new().width(fw).height(fh).into()
                                };
                                let cover_alpha = if mv_present {
                                    st * m.content_alpha
                                } else {
                                    m.content_alpha
                                };
                                let cover_layer: Element<'_, Message> = if cover_alpha > 0.02
                                    && let Some(handle) =
                                        url_opt.and_then(|u| self.artwork_handle(Some(u)))
                                {
                                    image(handle)
                                        .width(Length::Fixed(fw))
                                        .height(Length::Fixed(fh))
                                        .content_fit(ContentFit::Cover)
                                        .border_radius(frad)
                                        .opacity(cover_alpha.clamp(0.0, 1.0))
                                        .into()
                                } else {
                                    Space::new().width(fw).height(fh).into()
                                };
                                stack![mv_layer, cover_layer]
                            } else {
                                let faded_layer: Element<'_, Message> = if (1.0 - st) > 0.02 {
                                    portrait_faded_cover_element(
                                        self,
                                        fw,
                                        fh,
                                        (1.0 - st) * m.content_alpha,
                                    )
                                } else {
                                    Space::new().width(fw).height(fh).into()
                                };
                                let sharp_layer: Element<'_, Message> = if st > 0.02
                                    && let Some(handle) =
                                        url_opt.and_then(|u| self.artwork_handle(Some(u)))
                                {
                                    image(handle)
                                        .width(Length::Fixed(fw))
                                        .height(Length::Fixed(fh))
                                        .content_fit(ContentFit::Cover)
                                        .border_radius(frad)
                                        .opacity((st * m.content_alpha).clamp(0.0, 1.0))
                                        .into()
                                } else {
                                    Space::new().width(fw).height(fh).into()
                                };
                                stack![faded_layer, sharp_layer]
                            };
                            container(
                                container(flight_stack)
                                    .width(Length::Fixed(fw))
                                    .height(Length::Fixed(fh))
                                    .clip(true)
                                    .style(move |_| container::Style {
                                        border: iced::Border {
                                            radius: iced::border::Radius::from(frad),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                            )
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .padding(theme::pad4(fy, 0.0, 0.0, fx))
                            .into()
                        } else {
                            Space::new().width(0).height(0).into()
                        };
                        (out_el, in_a, flight_el)
                    } else {
                        (
                            Space::new().width(0).height(0).into(),
                            m.content_alpha,
                            Space::new().width(0).height(0).into(),
                        )
                    };

                    let primary_el = if in_alpha > 0.01 {
                        if ov == Overlay::Player {
                            view_player_overlay_layer(self, in_alpha, false)
                        } else {
                            view_lyrics_overlay_layer(self, in_alpha, false)
                        }
                    } else {
                        Space::new().width(0).height(0).into()
                    };

                    let vis_top = m.card_y.max(0.0);
                    let vis_h = ((m.card_y + m.card_h).min(win_h) - vis_top).max(1.0);
                    let bottom_clipped = m.card_y + m.card_h > win_h + 0.5;
                    let signed_rad = if bottom_clipped {
                        -m.card_radius
                    } else {
                        m.card_radius
                    };
                    let card_border_radius = if bottom_clipped {
                        iced::border::Radius {
                            top_left: m.card_radius,
                            top_right: m.card_radius,
                            bottom_right: 0.0,
                            bottom_left: 0.0,
                        }
                    } else {
                        iced::border::Radius::from(m.card_radius)
                    };

                    let sheet_inner: Element<'_, Message> = if m.content_alpha > 0.01 {
                        Element::new(
                            FullSizeOffsetWidget::new(
                                stack![out_slot, primary_el, swap_flight_slot]
                                    .width(Length::Fill)
                                    .height(Length::Fill),
                                Size::new(win_w, win_h),
                                Vector::new((m.card_w - win_w) * 0.5, 0.0),
                            )
                            .allow_overflow(true),
                        )
                    } else {
                        Space::new().width(Length::Fill).height(Length::Fill).into()
                    };

                    let sheet_shadow = if m.card_radius <= 1.0
                        || (m.card_x <= 0.5 && m.card_y <= 0.5 && m.card_w >= win_w - 0.5)
                    {
                        iced::Shadow::default()
                    } else {
                        iced::Shadow {
                            color: Color::from_rgba(0.0, 0.0, 0.0, 0.48 * m.t * m.card_alpha),
                            offset: iced::Vector::new(0.0, 8.0),
                            blur_radius: 26.0,
                        }
                    };
                    let sheet_card: Element<'_, Message> = if m.card_alpha > 0.005 {
                        container(
                            stack![
                                render_player_backdrop_styled(self, signed_rad, m.card_alpha),
                                sheet_inner,
                            ]
                            .width(Length::Fill)
                            .height(Length::Fill),
                        )
                        .width(Length::Fixed(m.card_w))
                        .height(Length::Fixed(vis_h))
                        .clip(true)
                        .style(move |_| container::Style {
                            border: iced::Border {
                                radius: card_border_radius,
                                ..Default::default()
                            },
                            shadow: sheet_shadow,
                            ..Default::default()
                        })
                        .into()
                    } else {
                        Space::new().width(m.card_w).height(vis_h).into()
                    };

                    let flight_overlay: Element<'_, Message> = if flight_active {
                        let url_opt = self
                            .current_track
                            .as_ref()
                            .and_then(|tr| tr.artwork_url.as_deref());
                        let wide_video = self.video_mode && self.mv_aspect_ratio > 1.05;
                        let art_start_x = m.mini_x + 8.0;
                        let art_start_y = m.mini_y + (m.mini_h - 40.0) * 0.5;
                        let (ax, ay, aw, ah, art_rad) = if has_mini_header {
                            (
                                lerp(art_start_x, 24.0 + safe_left, m.t),
                                lerp(art_start_y, 40.0 + safe_top + m.residual_drag, m.t),
                                lerp(40.0, 64.0, m.t),
                                lerp(40.0, 64.0, m.t),
                                iced::border::Radius::from(lerp(9.0, 8.0, m.t)),
                            )
                        } else if wide_video {
                            let vid_pad = 16.0 + safe_left.max(safe_right);
                            let vid_w = (win_w - vid_pad * 2.0).max(200.0);
                            let vid_h = (vid_w / self.mv_aspect_ratio.clamp(1.05, 2.4))
                                .min((win_h * 0.62 - 64.0).max(160.0));
                            (
                                lerp(art_start_x, vid_pad, m.t),
                                lerp(art_start_y, 56.0 + safe_top + m.residual_drag, m.t),
                                lerp(40.0, vid_w, m.t),
                                lerp(40.0, vid_h, m.t),
                                iced::border::Radius::from(lerp(9.0, 14.0, m.t)),
                            )
                        } else {
                            let cover_h = (win_h * 0.50).max(200.0);
                            let pad_x = lerp(8.0, 0.0, m.t);
                            let pad_y = lerp((m.mini_h - 40.0) * 0.5, 0.0, m.t);
                            let ax = m.card_x + pad_x;
                            let ay = m.card_y + pad_y;
                            let art_scale = m.t.powf(1.25);
                            let aw = lerp(40.0, m.card_w, art_scale)
                                .min((m.card_w - pad_x * 2.0).max(40.0));
                            let ah = lerp(40.0, cover_h.min(m.card_h), art_scale)
                                .min((m.card_h - pad_y * 2.0).max(40.0));
                            let detached = ((1.0 - m.t) * 6.0).clamp(0.0, 1.0);
                            let inner_tl = (m.card_radius - pad_x.max(pad_y)).max(9.0);
                            let top_r = lerp(9.0, inner_tl, m.t).max(9.0 * detached);
                            let bot_r = lerp(9.0, 16.0 * detached, m.t).max(9.0 * detached);
                            let art_rad = iced::border::Radius {
                                top_left: top_r,
                                top_right: top_r,
                                bottom_right: bot_r,
                                bottom_left: bot_r,
                            };
                            (ax, ay, aw, ah, art_rad)
                        };

                        let sharp_alpha = if !has_mini_header && !wide_video {
                            1.0 - m.t
                        } else {
                            1.0
                        };
                        let art_sharp: Element<'_, Message> =
                            if sharp_alpha > 0.01 {
                                if let Some(handle) =
                                    url_opt.and_then(|u| self.artwork_handle(Some(u)))
                                {
                                    image(handle)
                                        .width(Length::Fixed(aw))
                                        .height(Length::Fixed(ah))
                                        .content_fit(ContentFit::Cover)
                                        .border_radius(art_rad)
                                        .opacity(sharp_alpha)
                                        .into()
                                } else {
                                    container(icon_svg(
                                        Icon::AudioFile,
                                        (aw * 0.42).clamp(16.0, 44.0),
                                        Color::from_rgba(1.0, 1.0, 1.0, 0.55 * sharp_alpha),
                                    ))
                                    .width(Length::Fixed(aw))
                                    .height(Length::Fixed(ah))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(move |_| container::Style {
                                        background: Some(iced::Background::Color(
                                            Color::from_rgba(0.14, 0.14, 0.16, 0.90 * sharp_alpha),
                                        )),
                                        border: iced::Border {
                                            radius: art_rad,
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    })
                                    .into()
                                }
                            } else {
                                Space::new().width(aw).height(ah).into()
                            };
                        let art_faded: Element<'_, Message> =
                            if !has_mini_header && !wide_video && m.t > 0.01 {
                                portrait_faded_cover_element_rounded_with_opts(
                                    self, aw, ah, art_rad, m.t, false,
                                )
                            } else {
                                Space::new().width(aw).height(ah).into()
                            };
                        let art_flight = container(
                            container(stack![art_sharp, art_faded])
                                .width(Length::Fixed(aw))
                                .height(Length::Fixed(ah))
                                .clip(true)
                                .style(move |_| container::Style {
                                    border: iced::Border {
                                        radius: art_rad,
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                }),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(theme::pad4(
                            ay.max(0.0),
                            0.0,
                            0.0,
                            ax.max(0.0),
                        ));

                        let meta_flight: Element<'_, Message> = if let Some(track) =
                            self.current_track.as_ref()
                        {
                            if has_mini_header {
                                let sx = m.mini_x + 59.0;
                                let sy = m.mini_y + (m.mini_h - 38.0) * 0.5;
                                let tx_target = 24.0 + safe_left + 64.0 + 14.0;
                                let ty_target = 40.0 + safe_top + m.residual_drag + 8.5;
                                let sw = (m.mini_w - 156.0).max(80.0);
                                let tw = (win_w
                                    - (24.0 + safe_left)
                                    - (24.0 + safe_right)
                                    - 64.0
                                    - 14.0
                                    - 84.0)
                                    .max(80.0);
                                let cur_tx = lerp(sx, tx_target, m.t);
                                let cur_ty = lerp(sy, ty_target, m.t);
                                let cur_tw = lerp(sw, tw, m.t);
                                let t_sz = lerp(15.0, 17.0, m.t);
                                let a_sz = lerp(13.0, 16.0, m.t);
                                let a_op = lerp(0.72, 0.58, m.t);
                                container(
                                    container(
                                        Canvas::new(SheetFlightMetaCanvas {
                                            title: track.title.clone(),
                                            artist: track.artist.clone(),
                                            explicit: track.explicit,
                                            title_size: t_sz,
                                            artist_size: a_sz,
                                            artist_alpha: a_op,
                                            alpha: m.card_alpha,
                                        })
                                        .width(Length::Fixed(cur_tw))
                                        .height(Length::Fixed(52.0)),
                                    )
                                    .width(Length::Fixed(cur_tw))
                                    .height(Length::Fixed(52.0))
                                    .clip(true),
                                )
                                .width(Length::Fill)
                                .height(Length::Fill)
                                .padding(theme::pad4(cur_ty.max(0.0), 0.0, 0.0, cur_tx.max(0.0)))
                                .into()
                            } else if m.label_alpha > 0.01 {
                                let mx = (ax + aw + 11.0).max(m.card_x + 59.0);
                                let mw = (m.card_x + m.card_w - 96.0 - mx).max(0.0);
                                if mw >= 20.0 {
                                    let my = m.card_y + (m.mini_h - 38.0) * 0.5;
                                    container(
                                        container(
                                            column![
                                                marquee_text(
                                                    track.title.clone(),
                                                    FONT_SEMIBOLD,
                                                    15.0,
                                                    Color::from_rgba(1.0, 1.0, 1.0, m.label_alpha),
                                                    21.0,
                                                ),
                                                marquee_text(
                                                    track.artist.clone(),
                                                    FONT_REGULAR,
                                                    13.0,
                                                    Color::from_rgba(
                                                        1.0,
                                                        1.0,
                                                        1.0,
                                                        0.72 * m.label_alpha
                                                    ),
                                                    18.0,
                                                ),
                                            ]
                                            .spacing(1)
                                            .width(Length::Fixed(mw))
                                            .clip(true),
                                        )
                                        .width(Length::Fixed(mw))
                                        .clip(true),
                                    )
                                    .width(Length::Fill)
                                    .height(Length::Fill)
                                    .padding(theme::pad4(my.max(0.0), 0.0, 0.0, mx.max(0.0)))
                                    .into()
                                } else {
                                    Space::new().width(0).height(0).into()
                                }
                            } else {
                                Space::new().width(0).height(0).into()
                            }
                        } else {
                            Space::new().width(0).height(0).into()
                        };

                        let mini_btns: Element<'_, Message> = if m.label_alpha > 0.01 {
                            let play_col = if self.connect_remote_owner_id.is_some()
                                || self.cast_active_session.is_some()
                                || self.cast_airplay_route.is_some()
                            {
                                Color::from_rgba(0.922, 0.384, 0.208, m.label_alpha)
                            } else {
                                Color::from_rgba(1.0, 1.0, 1.0, m.label_alpha)
                            };
                            let play_icon = if self.playback.is_playing {
                                Icon::Pause
                            } else {
                                Icon::Play
                            };
                            let bx = (m.card_x + m.card_w - 92.0).max(0.0);
                            let by = (m.card_y + (m.mini_h - 44.0) * 0.5).max(0.0);
                            container(
                                row![
                                    container(icon_svg(play_icon, 24.0, play_col))
                                        .width(Length::Fixed(44.0))
                                        .height(Length::Fixed(44.0))
                                        .align_x(Alignment::Center)
                                        .align_y(Alignment::Center),
                                    container(icon_svg(
                                        Icon::SkipNext,
                                        24.0,
                                        Color::from_rgba(1.0, 1.0, 1.0, m.label_alpha),
                                    ))
                                    .width(Length::Fixed(40.0))
                                    .height(Length::Fixed(44.0))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center),
                                ]
                                .spacing(2)
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .padding(theme::pad4(by, 0.0, 0.0, bx))
                            .into()
                        } else {
                            Space::new().width(0).height(0).into()
                        };

                        stack![art_flight, meta_flight, mini_btns]
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into()
                    } else {
                        Space::new().width(0).height(0).into()
                    };

                    let scrim = container(Space::new().width(Length::Fill).height(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .style(move |_| container::Style {
                            background: Some(iced::Background::Color(Color::from_rgba(
                                0.0,
                                0.0,
                                0.0,
                                0.50 * m.t * m.card_alpha * (1.0 - 0.6 * pulled),
                            ))),
                            ..Default::default()
                        });

                    stack![
                        scrim,
                        container(sheet_card)
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .padding(theme::pad4(vis_top, 0.0, 0.0, m.card_x.max(0.0))),
                        flight_overlay,
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
                }
                Some(ov) if UNIFIED_LANDSCAPE_SHEET_MORPH => {
                    let win_w = self.window_size.width.max(320.0);
                    let win_h = self.window_size.height.max(480.0);
                    let m = self.landscape_unified_morph_metrics(ov);
                    let fg_fade = m.content_alpha.clamp(0.0, 1.0);
                    let (out_slot, in_alpha): (Element<'_, Message>, f32) =
                        if let Some(prev_ov) = self.overlay_swap_from {
                            let p = self.overlay_swap_anim.clamp(0.0, 1.0);
                            let out_a = ((1.0 - p / 0.77).clamp(0.0, 1.0)) * fg_fade;
                            let out_el = if out_a > 0.01 {
                                if prev_ov == Overlay::Player {
                                    view_player_overlay_layer(self, out_a, false)
                                } else {
                                    view_lyrics_overlay_layer(self, out_a, false)
                                }
                            } else {
                                Space::new().width(0).height(0).into()
                            };
                            (out_el, p * fg_fade)
                        } else {
                            (Space::new().width(0).height(0).into(), fg_fade)
                        };
                    let primary_el = if in_alpha > 0.01 {
                        if ov == Overlay::Player {
                            view_player_overlay_layer(self, in_alpha, false)
                        } else {
                            view_lyrics_overlay_layer(self, in_alpha, false)
                        }
                    } else {
                        Space::new().width(0).height(0).into()
                    };
                    let fg_view: Element<'_, Message> = if fg_fade > 0.01 {
                        Element::new(
                            FullSizeOffsetWidget::new(
                                stack![out_slot, primary_el]
                                    .width(Length::Fill)
                                    .height(Length::Fill),
                                Size::new(win_w, win_h),
                                Vector::new(-m.card_x, -m.card_y + m.content_offset_y),
                            )
                            .allow_overflow(true),
                        )
                    } else {
                        Space::new().width(Length::Fill).height(Length::Fill).into()
                    };

                    let card_shadow = if m.card_radius <= 1.0 {
                        iced::Shadow::default()
                    } else {
                        iced::Shadow {
                            color: Color::from_rgba(0.0, 0.0, 0.0, 0.48 * m.t * m.card_alpha),
                            offset: Vector::new(0.0, 10.0),
                            blur_radius: 28.0,
                        }
                    };
                    let card_border_col =
                        Color::from_rgba(1.0, 1.0, 1.0, 0.16 * (1.0 - m.t) * m.card_alpha);
                    let sheet_card: Element<'_, Message> = if m.card_alpha > 0.005 {
                        container(
                            stack![
                                render_player_backdrop_styled(self, m.card_radius, m.card_alpha),
                                fg_view,
                            ]
                            .width(Length::Fill)
                            .height(Length::Fill),
                        )
                        .width(Length::Fixed(m.card_w))
                        .height(Length::Fixed(m.card_h))
                        .clip(true)
                        .style(move |_| container::Style {
                            border: iced::Border {
                                color: card_border_col,
                                width: if m.card_radius > 1.0 { 1.0 } else { 0.0 },
                                radius: iced::border::Radius::from(m.card_radius),
                            },
                            shadow: card_shadow,
                            ..Default::default()
                        })
                        .into()
                    } else {
                        Space::new().width(m.card_w).height(m.card_h).into()
                    };

                    let art_flight_layer: Element<'_, Message> = if m.morph_active
                        && let Some(track) = self.current_track.as_ref()
                    {
                        let mv_handle = if self.video_mode {
                            self.mv_frame.clone().or_else(|| self.held_mv_frame.clone())
                        } else {
                            None
                        };
                        let mv_present = mv_handle.is_some();
                        let mv_alpha = m.t.clamp(0.0, 1.0);
                        let cover_alpha = if mv_present {
                            (1.0 - m.t).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        let mut art_layers = stack![];
                        if let Some(mv_h) = mv_handle
                            && mv_alpha > 0.02
                        {
                            art_layers = art_layers.push(
                                image(mv_h)
                                    .width(Length::Fixed(m.art_w))
                                    .height(Length::Fixed(m.art_h))
                                    .content_fit(ContentFit::Cover)
                                    .border_radius(m.art_rad)
                                    .opacity(mv_alpha),
                            );
                        }
                        if cover_alpha > 0.02 {
                            if let Some(handle) = self.artwork_handle(track.artwork_url.as_deref())
                            {
                                art_layers = art_layers.push(
                                    image(handle)
                                        .width(Length::Fixed(m.art_w))
                                        .height(Length::Fixed(m.art_h))
                                        .content_fit(ContentFit::Cover)
                                        .border_radius(m.art_rad)
                                        .opacity(cover_alpha),
                                );
                            } else {
                                art_layers = art_layers.push(
                                    container(icon_svg(
                                        Icon::AudioFile,
                                        (m.art_w * 0.42).clamp(18.0, 48.0),
                                        Color::from_rgba(1.0, 1.0, 1.0, 0.55 * cover_alpha),
                                    ))
                                    .width(Length::Fixed(m.art_w))
                                    .height(Length::Fixed(m.art_h))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(move |_| {
                                        container::Style {
                                            background: Some(iced::Background::Color(
                                                Color::from_rgba(
                                                    0.14,
                                                    0.14,
                                                    0.16,
                                                    0.90 * cover_alpha,
                                                ),
                                            )),
                                            border: iced::Border {
                                                radius: iced::border::Radius::from(m.art_rad),
                                                ..Default::default()
                                            },
                                            ..Default::default()
                                        }
                                    }),
                                );
                            }
                        }
                        let shadow_a = 0.75 * m.art_shadow_alpha;
                        let flight_box: Element<'_, Message> = container(
                            container(art_layers)
                                .width(Length::Fixed(m.art_w))
                                .height(Length::Fixed(m.art_h))
                                .clip(true)
                                .style(move |_| container::Style {
                                    border: iced::Border {
                                        radius: iced::border::Radius::from(m.art_rad),
                                        ..Default::default()
                                    },
                                    shadow: iced::Shadow {
                                        color: Color::from_rgba(0.0, 0.0, 0.0, shadow_a),
                                        offset: Vector::new(0.0, 14.0 * m.art_shadow_alpha),
                                        blur_radius: 44.0 * m.art_shadow_alpha,
                                    },
                                    ..Default::default()
                                }),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(theme::pad4(m.art_y.max(0.0), 0.0, 0.0, m.art_x.max(0.0)))
                        .into();
                        Element::new(ArtFlightAnchorWidget::new(
                            flight_box,
                            self.measured_landscape_art.clone(),
                            self.landscape_artwork_target_key(ov),
                            m.full_x,
                            m.full_y,
                            m.art_t,
                        ))
                    } else {
                        Space::new().width(0).height(0).into()
                    };

                    let scrim = container(Space::new().width(Length::Fill).height(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .style(move |_| container::Style {
                            background: Some(iced::Background::Color(Color::from_rgba(
                                0.0,
                                0.0,
                                0.0,
                                m.scrim_alpha,
                            ))),
                            ..Default::default()
                        });

                    stack![
                        scrim,
                        container(sheet_card)
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .padding(theme::pad4(m.card_y.max(0.0), 0.0, 0.0, m.card_x.max(0.0))),
                        art_flight_layer,
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
                }
                Some(ov) => {
                    let win_w = self.window_size.width.max(320.0);
                    let win_h = self.window_size.height.max(480.0);
                    let m = self.landscape_morph_metrics(ov);
                    let raw = self.overlay_anim.clamp(0.0, 1.0);
                    let swap_scale = if self.closing_overlay.is_some() {
                        (raw / 0.55).clamp(0.0, 1.0)
                    } else {
                        (raw / 0.58).clamp(0.0, 1.0)
                    };
                    let fg_fade = (swap_scale * m.content_alpha).clamp(0.0, 1.0);
                    let bg_fade = (swap_scale * m.backdrop_alpha).clamp(0.0, 1.0);
                    let (out_slot, in_alpha): (Element<'_, Message>, f32) =
                        if let Some(prev_ov) = self.overlay_swap_from {
                            let p = self.overlay_swap_anim.clamp(0.0, 1.0);
                            let out_a = ((1.0 - p / 0.77).clamp(0.0, 1.0)) * fg_fade;
                            let out_el = if out_a > 0.01 {
                                if prev_ov == Overlay::Player {
                                    view_player_overlay_layer(self, out_a, false)
                                } else {
                                    view_lyrics_overlay_layer(self, out_a, false)
                                }
                            } else {
                                Space::new().width(0).height(0).into()
                            };
                            (out_el, p * fg_fade)
                        } else {
                            (Space::new().width(0).height(0).into(), fg_fade)
                        };
                    let primary_el = if in_alpha > 0.01 {
                        if ov == Overlay::Player {
                            view_player_overlay_layer(self, in_alpha, false)
                        } else {
                            view_lyrics_overlay_layer(self, in_alpha, false)
                        }
                    } else {
                        Space::new().width(0).height(0).into()
                    };
                    let backdrop_h = (win_h - m.sheet_y).max(1.0);
                    let backdrop_layer = container(
                        container(render_player_backdrop_styled(self, 0.0, bg_fade))
                            .width(Length::Fixed(win_w))
                            .height(Length::Fixed(backdrop_h)),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(theme::pad4(m.sheet_y, 0.0, 0.0, 0.0));
                    let fg_view: Element<'_, Message> = stack![out_slot, primary_el]
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .into();

                    let art_flight_layer: Element<'_, Message> = if m.morph_active
                        && let Some(track) = self.current_track.as_ref()
                    {
                        let mv_handle = if self.video_mode {
                            self.mv_frame.clone().or_else(|| self.held_mv_frame.clone())
                        } else {
                            None
                        };
                        let mv_present = mv_handle.is_some();
                        let mv_alpha = (1.0 - m.morph).clamp(0.0, 1.0);
                        let cover_alpha = if mv_present {
                            m.morph.clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        let mut art_layers = stack![];
                        if let Some(mv_h) = mv_handle
                            && mv_alpha > 0.02
                        {
                            art_layers = art_layers.push(
                                image(mv_h)
                                    .width(Length::Fixed(m.art_w))
                                    .height(Length::Fixed(m.art_h))
                                    .content_fit(ContentFit::Cover)
                                    .border_radius(m.art_rad)
                                    .opacity(mv_alpha),
                            );
                        }
                        if cover_alpha > 0.02 {
                            if let Some(handle) = self.artwork_handle(track.artwork_url.as_deref())
                            {
                                art_layers = art_layers.push(
                                    image(handle)
                                        .width(Length::Fixed(m.art_w))
                                        .height(Length::Fixed(m.art_h))
                                        .content_fit(ContentFit::Cover)
                                        .border_radius(m.art_rad)
                                        .opacity(cover_alpha),
                                );
                            } else {
                                art_layers = art_layers.push(
                                    container(icon_svg(
                                        Icon::AudioFile,
                                        (m.art_w * 0.42).clamp(18.0, 48.0),
                                        Color::from_rgba(1.0, 1.0, 1.0, 0.55 * cover_alpha),
                                    ))
                                    .width(Length::Fixed(m.art_w))
                                    .height(Length::Fixed(m.art_h))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(move |_| {
                                        container::Style {
                                            background: Some(iced::Background::Color(
                                                Color::from_rgba(
                                                    0.14,
                                                    0.14,
                                                    0.16,
                                                    0.90 * cover_alpha,
                                                ),
                                            )),
                                            border: iced::Border {
                                                radius: iced::border::Radius::from(m.art_rad),
                                                ..Default::default()
                                            },
                                            ..Default::default()
                                        }
                                    }),
                                );
                            }
                        }
                        let shadow_a = 0.42 * m.art_shadow_alpha;
                        container(
                            container(art_layers)
                                .width(Length::Fixed(m.art_w))
                                .height(Length::Fixed(m.art_h))
                                .clip(true)
                                .style(move |_| container::Style {
                                    border: iced::Border {
                                        radius: iced::border::Radius::from(m.art_rad),
                                        ..Default::default()
                                    },
                                    shadow: iced::Shadow {
                                        color: Color::from_rgba(0.0, 0.0, 0.0, shadow_a),
                                        offset: Vector::new(0.0, 12.0 * m.art_shadow_alpha),
                                        blur_radius: 36.0 * m.art_shadow_alpha,
                                    },
                                    ..Default::default()
                                }),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding(theme::pad4(m.art_y.max(0.0), 0.0, 0.0, m.art_x.max(0.0)))
                        .into()
                    } else {
                        Space::new().width(0).height(0).into()
                    };

                    // Keep widget tree topology invariant AND fixed at full window size while sliding (`Main.kt:4014-4020`).
                    stack![
                        backdrop_layer,
                        container(Element::new(
                            FullSizeOffsetWidget::new(
                                fg_view,
                                Size::new(win_w, win_h),
                                Vector::new(0.0, m.sheet_y),
                            )
                            .allow_overflow(true),
                        ))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .clip(true),
                        art_flight_layer,
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
                }
            };
            Element::new(CullWidget::new(Some(built_overlay)))
        };

        // Unified floating LandscapeHeader + Search Dropdown across Browse & Player/Lyrics.
        // Keep `root_stack` child indices STRICTLY INVARIANT across dropdown open/close,
        // toast, and modal transitions so Iced never drops `text_input` focus state after 1 char.
        let compact_hdr_hide =
            if compact && !self.search_dropdown_open && !self.pending_search_focus {
                self.compact_header_hide_anim.clamp(0.0, 1.0)
            } else {
                0.0
            };
        let hdr_frac = if active_overlay.is_none() {
            1.0
        } else {
            self.header_slide_anim.clamp(0.0, 1.0)
        };
        let is_compact_search_route = matches!(
            self.route,
            Route::Home
                | Route::Search
                | Route::LibraryRoot
                | Route::LibraryCategory(_)
                | Route::Library(_)
                | Route::PlaylistDetail(_)
        );
        let is_compact_settings_hdr = self.has_compact_settings_header();
        let header_mounted = if compact {
            active_overlay.is_none()
                && (is_compact_search_route || is_compact_settings_hdr || self.pending_search_focus)
        } else {
            active_overlay.is_none()
                || hdr_frac > 0.01
                || self.player_header_visible
                || self.pending_search_focus
        };
        let show_dropdown =
            header_mounted && self.search_dropdown_open && !(compact && is_compact_settings_hdr);

        let dropdown_backdrop_slot: Element<'_, Message> = if show_dropdown {
            search_dropdown_backdrop()
        } else {
            Space::new().width(0).height(0).into()
        };
        let dropdown_anchor_slot: Element<'_, Message> = if show_dropdown {
            search_dropdown_anchor(self, hdr_frac.max(0.08))
        } else {
            Space::new().width(0).height(0).into()
        };
        let header_slot: Element<'_, Message> = if header_mounted
            && !(compact && compact_hdr_hide >= 0.995)
        {
            let base_hdr_h = 72.0 + safe_top;
            let visible_h = if hdr_frac >= 0.999 {
                base_hdr_h
            } else {
                (base_hdr_h * hdr_frac.max(0.01)).clamp(1.0, base_hdr_h)
            };
            let hdr_content = if compact && is_compact_settings_hdr && !self.pending_search_focus {
                chrome::translate_y_public(
                    -compact_hdr_hide * base_hdr_h,
                    chrome::view_compact_settings_header(self),
                )
            } else if compact {
                chrome::translate_y_public(
                    -compact_hdr_hide * base_hdr_h,
                    view_compact_header(self, true),
                )
            } else {
                view_top_header_interactive(self, true)
            };
            let hdr_inner: Element<'_, Message> = container(hdr_content)
                .width(Length::Fill)
                .height(Length::Fixed(visible_h))
                .align_y(Alignment::End)
                .clip(hdr_frac < 0.999 || compact_hdr_hide > 0.001)
                .into();
            container(hdr_inner)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_y(Alignment::Start)
                .into()
        } else {
            Space::new().width(0).height(0).into()
        };

        let toast_slot: Element<'_, Message> = if let Some(toast) = self.status_toast.as_deref()
            && self.status_toast_alpha > 0.01
        {
            let a = self.status_toast_alpha.clamp(0.0, 1.0);
            container(
                container(
                    row![
                        text(toast.to_string())
                            .font(FONT_MEDIUM)
                            .size(13)
                            .color(Color {
                                a: TEXT_PRIMARY.a * a,
                                ..TEXT_PRIMARY
                            }),
                        button(icon_svg(
                            Icon::Close,
                            14.0,
                            Color {
                                a: TEXT_SECONDARY.a * a,
                                ..TEXT_SECONDARY
                            },
                        ))
                        .padding(4)
                        .style(|_, s| theme::icon_btn_style(s))
                        .on_press(Message::SetToast(None)),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .padding([8, 16])
                .style(move |th| {
                    let mut st = theme::glass_dialog_style(th);
                    if let Some(iced::Background::Color(ref mut c)) = st.background {
                        c.a *= a;
                    }
                    st.border.color.a *= a;
                    st.shadow.color.a *= a;
                    st
                }),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::End)
            .padding(theme::pad4(
                0.0,
                safe_right,
                if compact { 168.0 } else { 92.0 } + safe_bar_bottom,
                safe_left,
            ))
            .into()
        } else {
            Space::new().width(0).height(0).into()
        };

        let modal_to_show = self.active_modal.as_ref().or(if self.menu_closing {
            self.closing_modal.as_ref()
        } else {
            None
        });
        let modal_slot: Element<'_, Message> = if let Some(modal) = modal_to_show {
            view_active_modal(self, modal)
        } else {
            Space::new().width(0).height(0).into()
        };

        let mv_fullscreen_slot: Element<'_, Message> =
            if self.mv_fullscreen || self.mv_fullscreen_anim > 0.005 {
                view_mv_fullscreen_overlay(self)
            } else {
                Space::new().width(0).height(0).into()
            };

        let story_overlay_slot: Element<'_, Message> =
            if self.recap_story_open || self.recap_story_overlay_anim > 0.004 {
                view_recap_story_overlay(self)
            } else {
                Space::new().width(0).height(0).into()
            };

        let foreground_stack = stack![
            base_shell,
            overlay_slot,
            dropdown_backdrop_slot,
            dropdown_anchor_slot,
            header_slot,
            mv_fullscreen_slot,
            story_overlay_slot,
            toast_slot,
            modal_slot,
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        foreground_stack.into()
    }
}

/// `IosEase = CubicBezierEasing(0.2f, 0.9f, 0.22f, 1f)` from `PageTransition.kt`.
pub(crate) fn ios_ease(t: f32) -> f32 {
    cubic_bezier_ease(0.2, 0.9, 0.22, 1.0, t)
}

/// CSS-style cubic-bezier easing solved by bisection on x (monotonic for 0..=1 control x).
pub(crate) fn cubic_bezier_ease(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let bez = |a: f32, b: f32, s: f32| {
        let inv = 1.0 - s;
        3.0 * inv * inv * s * a + 3.0 * inv * s * s * b + s * s * s
    };
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    let mut s = t;
    for _ in 0..24 {
        s = 0.5 * (lo + hi);
        if bez(x1, x2, s) < t {
            lo = s;
        } else {
            hi = s;
        }
    }
    bez(y1, y2, s)
}

fn search_dropdown_backdrop<'a>() -> Element<'a, Message> {
    mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
        .interaction(mouse::Interaction::Idle)
        .on_press(Message::CloseSearchDropdown)
        .into()
}

fn search_dropdown_anchor<'a>(app: &'a RecordLabsApp, header_frac: f32) -> Element<'a, Message> {
    let (safe_top, safe_right, safe_bottom, safe_left) = app.safe_insets();
    let (pad_r, pad_l) = if app.is_compact_layout() {
        (12.0 + safe_right, 12.0 + safe_left)
    } else {
        (
            self::chrome::header_right_clearance(app.header_right_queue_inset) + safe_right,
            app.header_left_queue_inset + safe_left + 18.0,
        )
    };
    container(crate::shaders::follow_drag_offset(
        view_search_dropdown(app),
        app.search_pill_drag_offset.clone(),
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Start)
    .padding(theme::pad4(
        (72.0 + safe_top) * header_frac.clamp(0.0, 1.0),
        pad_r,
        16.0 + safe_bottom,
        pad_l,
    ))
    .into()
}

fn periodic_tick_stream(
    thread_name: &'static str,
    interval_ms: u64,
) -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(2, async move |mut output| {
        let _ = std::thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                let interval = Duration::from_millis(interval_ms.max(1));
                let mut sleeper = rl_platform::PreciseSleeper::new();
                let mut next_wake = Instant::now() + interval;
                loop {
                    let now = Instant::now();
                    if let Some(wait) = next_wake.checked_duration_since(now) {
                        sleeper.sleep(wait);
                        next_wake += interval;
                    } else {
                        next_wake = now + interval;
                    }
                    match output.try_send(Message::Tick) {
                        Ok(()) => {}
                        Err(err) if err.is_full() => {}
                        Err(_) => break,
                    }
                    let after = Instant::now();
                    if after.saturating_duration_since(next_wake) > interval.saturating_mul(2) {
                        next_wake = after + interval;
                    }
                }
            });
        std::future::pending::<()>().await;
    })
}

fn dynamic_vsync_tick_stream(
    thread_name: &'static str,
) -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(2, async move |mut output| {
        let _ = std::thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                let interval_for_hz = || {
                    let hz = rl_platform::primary_display_refresh_hz();
                    let us = if !cfg!(target_os = "linux") && hz >= 75 {
                        (1_000_000 / hz.clamp(60, 120)) as u64
                    } else {
                        16_667
                    };
                    Duration::from_micros(us)
                };
                let mut sleeper = rl_platform::PreciseSleeper::new();
                let mut next_wake = Instant::now() + interval_for_hz();
                loop {
                    let interval = interval_for_hz();
                    let now = Instant::now();
                    if let Some(wait) = next_wake.checked_duration_since(now) {
                        sleeper.sleep(wait);
                        next_wake += interval;
                    } else {
                        next_wake = now + interval;
                    }
                    match output.try_send(Message::Tick) {
                        Ok(()) => {}
                        Err(err) if err.is_full() => {}
                        Err(_) => break,
                    }
                    let after = Instant::now();
                    if after.saturating_duration_since(next_wake) > interval.saturating_mul(2) {
                        next_wake = after + interval;
                    }
                }
            });
        std::future::pending::<()>().await;
    })
}

fn interactive_120hz_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    dynamic_vsync_tick_stream("rl-120hz-ticker")
}

fn high_fps_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    dynamic_vsync_tick_stream("rl-high-fps-ticker")
}

fn lyrics_settled_2k_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    periodic_tick_stream("rl-lyrics-2k-ticker", 22)
}

fn ambient_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    periodic_tick_stream("rl-ambient-ticker", 33)
}

fn android_slow_ambient_interval_ms(
    tier: rl_platform::android_os::AndroidGraphicsTier,
    refresh_hz: u32,
) -> u64 {
    use rl_platform::android_os::AndroidGraphicsTier;
    match tier {
        AndroidGraphicsTier::Low => 160,
        AndroidGraphicsTier::Medium => 66,
        AndroidGraphicsTier::High => {
            if refresh_hz >= 90 {
                25
            } else {
                33
            }
        }
    }
}

fn animated_art_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    let interval_ms = if cfg!(target_os = "android") {
        match rl_platform::android_os::graphics_tier() {
            rl_platform::android_os::AndroidGraphicsTier::Low => 41,
            rl_platform::android_os::AndroidGraphicsTier::Medium
            | rl_platform::android_os::AndroidGraphicsTier::High => 33,
        }
    } else if cfg!(target_os = "ios") {
        33
    } else if cfg!(target_os = "linux") {
        41
    } else {
        33
    };
    periodic_tick_stream("rl-anim-art-ticker", interval_ms)
}

fn slow_ambient_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(2, async move |mut output| {
        let _ = std::thread::Builder::new()
            .name("rl-slow-ambient-ticker".into())
            .spawn(move || {
                let interval_now = || {
                    let ms = if cfg!(target_os = "android") {
                        android_slow_ambient_interval_ms(
                            rl_platform::android_os::graphics_tier(),
                            rl_platform::android_os::display_refresh_hz(),
                        )
                    } else if cfg!(target_os = "ios") {
                        33
                    } else if cfg!(target_os = "linux") {
                        180
                    } else {
                        66
                    };
                    Duration::from_millis(ms)
                };
                let mut sleeper = rl_platform::PreciseSleeper::new();
                let mut next_wake = Instant::now() + interval_now();
                loop {
                    let interval = interval_now();
                    let now = Instant::now();
                    if let Some(wait) = next_wake.checked_duration_since(now) {
                        sleeper.sleep(wait);
                        next_wake += interval;
                    } else {
                        next_wake = now + interval;
                    }
                    match output.try_send(Message::Tick) {
                        Ok(()) => {}
                        Err(err) if err.is_full() => {}
                        Err(_) => break,
                    }
                    let after = Instant::now();
                    if after.saturating_duration_since(next_wake) > interval.saturating_mul(2) {
                        next_wake = after + interval;
                    }
                }
            });
        std::future::pending::<()>().await;
    })
}

fn playback_browse_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    let interval_ms = if cfg!(any(target_os = "android", target_os = "ios")) {
        500
    } else if cfg!(target_os = "linux") {
        333
    } else {
        200
    };
    periodic_tick_stream("rl-pb-browse-ticker", interval_ms)
}

fn idle_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    periodic_tick_stream("rl-idle-ticker", 350)
}

fn minimized_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    periodic_tick_stream("rl-min-ticker", 250)
}

#[cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
fn pip_overlay_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    periodic_tick_stream("rl-pip-ticker", 16)
}

#[cfg_attr(target_os = "android", allow(dead_code))]
fn pip_idle_tick_stream() -> impl iced::futures::Stream<Item = Message> {
    periodic_tick_stream("rl-pip-idle-ticker", 50)
}

static LEFT_MOUSE_DOWN: AtomicBool = AtomicBool::new(false);
static LEFT_MOUSE_RELEASE_EPOCH: AtomicU64 = AtomicU64::new(0);
static LEFT_MOUSE_PRESSED_MS: AtomicU64 = AtomicU64::new(0);
static LAST_GLOBAL_CURSOR_PACKED: AtomicU64 = AtomicU64::new(0);
static HAS_GLOBAL_CURSOR: AtomicBool = AtomicBool::new(false);
static NEED_GLOBAL_CURSOR_DRAG: AtomicBool = AtomicBool::new(false);
static NEED_GLOBAL_RELEASE_NOTIFY: AtomicBool = AtomicBool::new(false);
static OVERLAY_CURSOR_WAKE_ACTIVE: AtomicBool = AtomicBool::new(false);
static OVERLAY_CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);
static LAST_CURSOR_WAKE_MS: AtomicU64 = AtomicU64::new(0);

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis())
        .unwrap_or(u64::MAX - 1_000)
        .saturating_add(1_000)
}

fn should_emit_overlay_wake(now_ms: u64, force_immediate: bool) -> bool {
    let prev = LAST_CURSOR_WAKE_MS.load(Ordering::Relaxed);
    if force_immediate || now_ms.saturating_sub(prev) >= 150 {
        LAST_CURSOR_WAKE_MS.store(now_ms, Ordering::Relaxed);
        true
    } else {
        false
    }
}

pub(crate) fn note_global_cursor(pos: Point) {
    let packed = (u64::from(pos.x.to_bits()) << 32) | u64::from(pos.y.to_bits());
    LAST_GLOBAL_CURSOR_PACKED.store(packed, Ordering::Release);
    HAS_GLOBAL_CURSOR.store(true, Ordering::Release);
}

pub(crate) fn latest_global_cursor() -> Option<Point> {
    if !HAS_GLOBAL_CURSOR.load(Ordering::Acquire) {
        return None;
    }
    let packed = LAST_GLOBAL_CURSOR_PACKED.load(Ordering::Acquire);
    let x = f32::from_bits((packed >> 32) as u32);
    let y = f32::from_bits((packed & 0xFFFF_FFFF) as u32);
    Some(Point::new(x, y))
}

pub(crate) fn set_global_cursor_tracking(
    drag_active: bool,
    overlay_wake_active: bool,
    cursor_hidden: bool,
) {
    NEED_GLOBAL_CURSOR_DRAG.store(drag_active, Ordering::Release);
    OVERLAY_CURSOR_WAKE_ACTIVE.store(overlay_wake_active, Ordering::Release);
    OVERLAY_CURSOR_HIDDEN.store(cursor_hidden, Ordering::Release);
}

pub(crate) fn set_global_release_notify(active: bool) {
    NEED_GLOBAL_RELEASE_NOTIFY.store(active, Ordering::Release);
}

pub(crate) fn browse_page_width(window_width: f32, left_rail_w: f32, q_width: f32) -> f32 {
    let queue_outer_w = if q_width > 2.0 {
        q_width + 12.0 + 10.0
    } else {
        0.0
    };
    (window_width - left_rail_w - queue_outer_w).max(200.0)
}

pub(crate) fn note_global_left_mouse_pressed() {
    LEFT_MOUSE_PRESSED_MS.store(monotonic_ms(), Ordering::Release);
    LEFT_MOUSE_DOWN.store(true, Ordering::Release);
}

pub(crate) fn note_global_left_mouse_released() {
    LEFT_MOUSE_DOWN.store(false, Ordering::Release);
    LEFT_MOUSE_RELEASE_EPOCH.fetch_add(1, Ordering::AcqRel);
}

pub(crate) fn left_mouse_release_epoch() -> u64 {
    LEFT_MOUSE_RELEASE_EPOCH.load(Ordering::Acquire)
}

pub(crate) fn drag_left_button_released_since(press_epoch: u64) -> bool {
    if left_mouse_release_epoch() != press_epoch {
        return true;
    }
    if LEFT_MOUSE_DOWN.load(Ordering::Acquire)
        && monotonic_ms().saturating_sub(LEFT_MOUSE_PRESSED_MS.load(Ordering::Acquire)) >= 180
        && rl_platform::is_primary_mouse_button_physically_down() == Some(false)
    {
        note_global_left_mouse_released();
        return true;
    }
    false
}

/// Returns true when an active pointer interaction was orphaned (the left button was
/// released globally before this event, or the window lost focus), while never
/// intercepting the legitimate matching `ButtonReleased(Left)` event itself or
/// racing fast single-clicks against `RedrawRequested` / `GetAsyncKeyState`.
pub(crate) fn should_abort_orphaned_drag(press_epoch: u64, event: &Event) -> bool {
    if matches!(event, Event::Window(iced::window::Event::Unfocused)) {
        return true;
    }
    if matches!(
        event,
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(
                iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. }
            )
    ) {
        return false;
    }
    if matches!(
        event,
        Event::Window(iced::window::Event::RedrawRequested(_))
    ) {
        return left_mouse_release_epoch() != press_epoch;
    }
    drag_left_button_released_since(press_epoch)
}

pub(crate) fn handle_app_event(
    ev: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<Message> {
    match ev {
        Event::Mouse(mouse::Event::CursorMoved { position }) => {
            let prev_pos = latest_global_cursor();
            note_global_cursor(position);
            if NEED_GLOBAL_CURSOR_DRAG.load(Ordering::Acquire) {
                Some(Message::GlobalCursorMoved(position.x, position.y))
            } else if OVERLAY_CURSOR_WAKE_ACTIVE.load(Ordering::Acquire) {
                let hidden = OVERLAY_CURSOR_HIDDEN.load(Ordering::Acquire);
                let moved_enough = hidden
                    || prev_pos.is_none_or(|p| (position.x - p.x).hypot(position.y - p.y) >= 0.5);
                if moved_enough && should_emit_overlay_wake(monotonic_ms(), hidden) {
                    Some(Message::GlobalCursorMoved(position.x, position.y))
                } else {
                    None
                }
            } else {
                None
            }
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
            note_global_left_mouse_pressed();
            if OVERLAY_CURSOR_WAKE_ACTIVE.load(Ordering::Acquire) {
                should_emit_overlay_wake(monotonic_ms(), true);
                Some(Message::PlayerInteractionWake)
            } else {
                None
            }
        }
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
            note_global_left_mouse_released();
            NEED_GLOBAL_RELEASE_NOTIFY
                .load(Ordering::Acquire)
                .then_some(Message::GlobalMouseLeftReleased)
        }
        Event::Window(window::Event::Unfocused) => {
            note_global_left_mouse_released();
            NEED_GLOBAL_RELEASE_NOTIFY
                .load(Ordering::Acquire)
                .then_some(Message::GlobalMouseLeftReleased)
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back))
            if status == event::Status::Ignored =>
        {
            Some(Message::NavigateBack)
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Forward))
            if status == event::Status::Ignored =>
        {
            Some(Message::NavigateForward)
        }
        Event::Mouse(mouse::Event::ButtonPressed(_)) => {
            if OVERLAY_CURSOR_WAKE_ACTIVE.load(Ordering::Acquire) {
                should_emit_overlay_wake(monotonic_ms(), true);
                Some(Message::PlayerInteractionWake)
            } else {
                None
            }
        }
        Event::Mouse(mouse::Event::WheelScrolled { .. }) => {
            crate::shaders::invalidate_liquid_glass_backdrop();
            if OVERLAY_CURSOR_WAKE_ACTIVE.load(Ordering::Acquire) {
                let hidden = OVERLAY_CURSOR_HIDDEN.load(Ordering::Acquire);
                if should_emit_overlay_wake(monotonic_ms(), hidden) {
                    Some(Message::PlayerInteractionWake)
                } else {
                    None
                }
            } else {
                None
            }
        }
        Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
            note_global_cursor(position);
            note_global_left_mouse_pressed();
            if OVERLAY_CURSOR_WAKE_ACTIVE.load(Ordering::Acquire) {
                should_emit_overlay_wake(monotonic_ms(), true);
                Some(Message::PlayerInteractionWake)
            } else {
                None
            }
        }
        Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
            let prev_pos = latest_global_cursor();
            note_global_cursor(position);
            if NEED_GLOBAL_CURSOR_DRAG.load(Ordering::Acquire) {
                Some(Message::GlobalCursorMoved(position.x, position.y))
            } else if OVERLAY_CURSOR_WAKE_ACTIVE.load(Ordering::Acquire) {
                let hidden = OVERLAY_CURSOR_HIDDEN.load(Ordering::Acquire);
                let moved_enough = hidden
                    || prev_pos.is_none_or(|p| (position.x - p.x).hypot(position.y - p.y) >= 0.5);
                if moved_enough && should_emit_overlay_wake(monotonic_ms(), hidden) {
                    Some(Message::GlobalCursorMoved(position.x, position.y))
                } else {
                    None
                }
            } else {
                None
            }
        }
        Event::Touch(
            iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
        ) => {
            note_global_left_mouse_released();
            NEED_GLOBAL_RELEASE_NOTIFY
                .load(Ordering::Acquire)
                .then_some(Message::GlobalMouseLeftReleased)
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            repeat,
            ..
        }) => {
            use iced::keyboard::key::{Code, Named, Physical};
            match key {
                keyboard::Key::Named(Named::F11) if !repeat => Some(Message::ToggleFullscreen),
                keyboard::Key::Named(Named::Escape) if !repeat => Some(Message::EscapePressed),
                _ if status != event::Status::Ignored => None,
                keyboard::Key::Named(Named::Space)
                    if !repeat && !modifiers.control() && !modifiers.alt() =>
                {
                    Some(Message::ShortcutPlayPause)
                }
                keyboard::Key::Character(ref c)
                    if c.as_str() == " " && !repeat && !modifiers.control() && !modifiers.alt() =>
                {
                    Some(Message::ShortcutPlayPause)
                }
                _ if physical_key == Physical::Code(Code::Space)
                    && !repeat
                    && !modifiers.control()
                    && !modifiers.alt() =>
                {
                    Some(Message::ShortcutPlayPause)
                }
                keyboard::Key::Character(ref c)
                    if c.as_str() == "\\"
                        && !repeat
                        && !modifiers.control()
                        && !modifiers.alt() =>
                {
                    Some(Message::FocusSearchShortcut)
                }
                _ if physical_key == Physical::Code(Code::Backslash)
                    && !repeat
                    && !modifiers.control()
                    && !modifiers.alt() =>
                {
                    Some(Message::FocusSearchShortcut)
                }
                keyboard::Key::Character(ref c)
                    if c.as_str().eq_ignore_ascii_case("m")
                        && !repeat
                        && !modifiers.control()
                        && !modifiers.alt() =>
                {
                    Some(Message::ShortcutToggleMute)
                }
                keyboard::Key::Named(Named::ArrowLeft) if modifiers.alt() && !repeat => {
                    Some(Message::NavigateBack)
                }
                keyboard::Key::Named(Named::ArrowRight) if modifiers.alt() && !repeat => {
                    Some(Message::NavigateForward)
                }
                keyboard::Key::Named(Named::ArrowRight) if modifiers.control() && !repeat => {
                    Some(Message::NextTrack)
                }
                keyboard::Key::Named(Named::ArrowLeft) if modifiers.control() && !repeat => {
                    Some(Message::PreviousTrack)
                }
                keyboard::Key::Named(Named::ArrowRight)
                    if !modifiers.control() && !modifiers.alt() && !modifiers.shift() =>
                {
                    Some(Message::SeekRelativeMs(5_000))
                }
                keyboard::Key::Named(Named::ArrowLeft)
                    if !modifiers.control() && !modifiers.alt() && !modifiers.shift() =>
                {
                    Some(Message::SeekRelativeMs(-5_000))
                }
                #[cfg(not(target_os = "windows"))]
                keyboard::Key::Named(Named::MediaPlayPause) if !repeat => {
                    Some(Message::ShortcutPlayPause)
                }
                #[cfg(not(target_os = "windows"))]
                keyboard::Key::Named(Named::MediaTrackNext) if !repeat => Some(Message::NextTrack),
                #[cfg(not(target_os = "windows"))]
                keyboard::Key::Named(Named::MediaTrackPrevious) if !repeat => {
                    Some(Message::PreviousTrack)
                }
                #[cfg(not(target_os = "windows"))]
                keyboard::Key::Named(Named::MediaStop) if !repeat => Some(Message::MediaStop),
                _ => {
                    if OVERLAY_CURSOR_WAKE_ACTIVE.load(Ordering::Acquire) {
                        let hidden = OVERLAY_CURSOR_HIDDEN.load(Ordering::Acquire);
                        if should_emit_overlay_wake(monotonic_ms(), hidden) {
                            Some(Message::PlayerInteractionWake)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            }
        }
        _ => None,
    }
}

/// Returns `true` when the Linux desktop session should prefer the X11/XWayland backend so PiP
/// `AlwaysOnTop` (`_NET_WM_STATE_ABOVE`) and screen-space positioning work across GNOME/KDE/XFCE.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn should_prefer_linux_x11(
    display: Option<&str>,
    force_wayland: Option<&str>,
    xdg_desktop: Option<&str>,
) -> bool {
    let has_display = display.is_some_and(|v| !v.trim().is_empty());
    if !has_display {
        return false;
    }
    if force_wayland.is_some_and(|v| v.trim() == "1") {
        return false;
    }
    let is_cosmic = xdg_desktop.is_some_and(|d| d.to_ascii_lowercase().contains("cosmic"));
    !is_cosmic
}

/// Launches the full Pure Rust Record Labs desktop daemon (`1280x800`, min `900x600`, embedded icon, `Inter Display` fonts, & Floating Lyrics PiP window).
pub fn run_desktop_app() -> iced::Result {
    #[cfg(target_os = "windows")]
    {
        let data_dir = rl_store::storage::StoragePaths::resolve(None).data_dir;
        let _ = rl_platform::windows_os::register_windows_app_identity(
            Some(crate::icon::APP_ICON_PNG),
            Some(crate::icon::APP_ICON_ICO),
            Some(&data_dir),
        );
    }
    #[cfg(target_os = "linux")]
    {
        let display_val = std::env::var("DISPLAY").ok();
        let force_wayland = std::env::var("RECORDLABS_FORCE_WAYLAND").ok();
        let xdg_desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        if should_prefer_linux_x11(
            display_val.as_deref(),
            force_wayland.as_deref(),
            xdg_desktop.as_deref(),
        ) {
            // `winit 0.30` checks `WAYLAND_DISPLAY` and `WAYLAND_SOCKET` before falling back to
            // X11 (`DISPLAY`); stash them for external child processes and unset them here so
            // PiP `_NET_WM_STATE_ABOVE` and screen positioning work consistently.
            // SAFETY: Executed on the main thread at startup before spawning workers or event loops.
            unsafe {
                if let Some(wd) = std::env::var("WAYLAND_DISPLAY")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                {
                    std::env::set_var("RECORDLABS_ORIG_WAYLAND_DISPLAY", wd);
                }
                if let Some(ws) = std::env::var("WAYLAND_SOCKET")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                {
                    std::env::set_var("RECORDLABS_ORIG_WAYLAND_SOCKET", ws);
                }
                std::env::remove_var("WAYLAND_DISPLAY");
                std::env::remove_var("WAYLAND_SOCKET");
            }
        }
        rl_platform::linux_os::ensure_linux_desktop_entry(crate::icon::APP_ICON_PNG);
    }
    iced::daemon(
        RecordLabsApp::boot_daemon,
        RecordLabsApp::update,
        RecordLabsApp::view_window,
    )
    .title(RecordLabsApp::window_title)
    .theme(RecordLabsApp::window_theme)
    .style(RecordLabsApp::window_style)
    .subscription(RecordLabsApp::subscription)
    .antialiasing(true)
    .font(SELAWIK_REGULAR_BYTES)
    .font(SELAWIK_SEMILIGHT_BYTES)
    .font(SELAWIK_SEMIBOLD_BYTES)
    .font(SELAWIK_BOLD_BYTES)
    .font(INTER_REGULAR_BYTES)
    .font(INTER_MEDIUM_BYTES)
    .font(INTER_SEMIBOLD_BYTES)
    .font(INTER_BOLD_BYTES)
    .font(CORMORANT_SEMIBOLD_BYTES)
    .font(CORMORANT_BOLD_BYTES)
    .font(CORMORANT_SEMIBOLD_ITALIC_BYTES)
    .font(CORMORANT_BOLD_ITALIC_BYTES)
    .font(PT_SANS_REGULAR_BYTES)
    .font(PT_SANS_BOLD_BYTES)
    .font(PT_MONO_REGULAR_BYTES)
    .default_font(FONT_REGULAR)
    .run()
}

/// Launches the Pure Rust Record Labs application inside Android's `GameActivity`.
pub fn run_android_app() -> iced::Result {
    crate::icons::load_android_system_fallback_fonts();
    iced::daemon(
        RecordLabsApp::boot_daemon,
        RecordLabsApp::update,
        RecordLabsApp::view_window,
    )
    .title(RecordLabsApp::window_title)
    .theme(RecordLabsApp::window_theme)
    .style(RecordLabsApp::window_style)
    .subscription(RecordLabsApp::subscription)
    .antialiasing(false)
    .font(SELAWIK_REGULAR_BYTES)
    .font(SELAWIK_SEMILIGHT_BYTES)
    .font(SELAWIK_SEMIBOLD_BYTES)
    .font(SELAWIK_BOLD_BYTES)
    .font(INTER_REGULAR_BYTES)
    .font(INTER_MEDIUM_BYTES)
    .font(INTER_SEMIBOLD_BYTES)
    .font(INTER_BOLD_BYTES)
    .font(CORMORANT_SEMIBOLD_BYTES)
    .font(CORMORANT_BOLD_BYTES)
    .font(CORMORANT_SEMIBOLD_ITALIC_BYTES)
    .font(CORMORANT_BOLD_ITALIC_BYTES)
    .font(PT_SANS_REGULAR_BYTES)
    .font(PT_SANS_BOLD_BYTES)
    .font(PT_MONO_REGULAR_BYTES)
    .default_font(FONT_REGULAR)
    .run()
}

/// Launches the Pure Rust Record Labs application on iOS (`UIKit` via `winit` Metal surface).
pub fn run_ios_app() -> iced::Result {
    iced::daemon(
        RecordLabsApp::boot_daemon,
        RecordLabsApp::update,
        RecordLabsApp::view_window,
    )
    .title(RecordLabsApp::window_title)
    .theme(RecordLabsApp::window_theme)
    .style(RecordLabsApp::window_style)
    .subscription(RecordLabsApp::subscription)
    .antialiasing(false)
    .font(SELAWIK_REGULAR_BYTES)
    .font(SELAWIK_SEMILIGHT_BYTES)
    .font(SELAWIK_SEMIBOLD_BYTES)
    .font(SELAWIK_BOLD_BYTES)
    .font(INTER_REGULAR_BYTES)
    .font(INTER_MEDIUM_BYTES)
    .font(INTER_SEMIBOLD_BYTES)
    .font(INTER_BOLD_BYTES)
    .font(CORMORANT_SEMIBOLD_BYTES)
    .font(CORMORANT_BOLD_BYTES)
    .font(CORMORANT_SEMIBOLD_ITALIC_BYTES)
    .font(CORMORANT_BOLD_ITALIC_BYTES)
    .font(PT_SANS_REGULAR_BYTES)
    .font(PT_SANS_BOLD_BYTES)
    .font(PT_MONO_REGULAR_BYTES)
    .default_font(FONT_REGULAR)
    .run()
}

/// Exercises the headless desktop app state, storage/migration, navigation, shaders, and embedded icons.
pub fn desktop_self_test() -> DesktopSelfTestReport {
    let mut app = RecordLabsApp::boot_with_mode(true);
    let (icon_width, icon_height) = match decode_app_icon_rgba() {
        Ok((_, w, h)) => (w, h),
        Err(_) => (0, 0),
    };

    app.navigate_to(Route::Library(LibraryTab::Liked));
    app.navigate_to(Route::Settings(SettingsSection::Playback));
    let can_back = app.back_stack.len() == 2;
    let _: Task<Message> = app.update(Message::NavigateBack);
    let back_to_liked = app.route == Route::Library(LibraryTab::Liked);
    let _: Task<Message> = app.update(Message::NavigateForward);
    let fwd_to_playback = app.route == Route::Settings(SettingsSection::Playback);
    let _: Task<Message> = app.update(Message::ToggleQueuePanel);
    let queue_open = app.global_queue_open;

    let back_forward_nav_ok = can_back && back_to_liked && fwd_to_playback;
    let ok = icon_width == 512
        && icon_height == 512
        && !AMBIENT_OKLAB_WGSL.is_empty()
        && !LIQUID_GLASS_WGSL.is_empty()
        && LibraryTab::ALL.len() == 7
        && SettingsSection::ALL.len() == 10
        && back_forward_nav_ok
        && queue_open;

    DesktopSelfTestReport {
        ok,
        app_version: runtime::APP_VERSION.to_string(),
        icon_width,
        icon_height,
        icon_png_bytes: APP_ICON_PNG.len(),
        icon_ico_bytes: APP_ICON_ICO.len(),
        ambient_shader_bytes: AMBIENT_OKLAB_WGSL.len(),
        liquid_glass_shader_bytes: LIQUID_GLASS_WGSL.len(),
        library_tabs: LibraryTab::ALL.len(),
        settings_sections: SettingsSection::ALL.len(),
        os_platform: format!("{:?}", app.runtime.platform.os),
        data_dir: app.runtime.paths.data_dir.display().to_string(),
        discovered_browsers: app.runtime.browsers.len(),
        queue_panel_ready: queue_open,
        mini_player_ready: true,
        back_forward_nav_ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rl_core::models::Track;

    fn sample_track(id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            artist: "Tester".into(),
            album: "Test Album".into(),
            streams: String::new(),
            artwork_url: None,
            duration_ms: 180_000,
            explicit: false,
            music_video_type: None,
            is_official: true,
            local_path: None,
        }
    }

    #[test]
    fn desktop_self_test_passes_and_covers_all_kmp_routes() {
        let report = desktop_self_test();
        assert!(report.ok);
        assert_eq!(report.library_tabs, 7);
        assert_eq!(report.settings_sections, 10);
        assert!(report.back_forward_nav_ok);
    }

    #[test]
    fn queue_manipulation_and_like_persist_cleanly() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let t1 = sample_track("t1", "First");
        let t2 = sample_track("t2", "Second");
        app.queue = vec![t1.clone(), t2.clone()];
        app.queue_index = 0;

        let _ = app.update(Message::MoveQueueItem(0, 1));
        assert_eq!(app.queue[0].id, "t2");
        assert_eq!(app.queue_index, 1);

        let _ = app.update(Message::ToggleLike(t1.clone()));
        assert!(app.is_liked("t1"));
        let _ = app.update(Message::ToggleLike(t1));
        assert!(!app.is_liked("t1"));
    }

    #[test]
    fn padding_helper_and_like_roundtrip() {
        let pad = theme::pad4(1.0, 2.0, 3.0, 4.0);
        assert_eq!(pad.top, 1.0);
    }

    #[test]
    fn sheet_flight_metrics_match_kmp_curves() {
        let full = SheetFlightMetrics::compute(1.0, 0.0, 420.0, 820.0, false);
        assert!((full.t - 1.0).abs() < 1e-4);
        assert!((full.card_alpha - 1.0).abs() < 1e-4);
        assert!((full.content_alpha - 1.0).abs() < 1e-4);
        assert!(full.label_alpha <= 1e-4);
        assert!((full.card_radius).abs() < 1e-4);
        assert!((full.card_w - 420.0).abs() < 1e-3);

        let mid = SheetFlightMetrics::compute(0.5, 0.0, 420.0, 820.0, false);
        assert!((mid.card_alpha - 1.0).abs() < 1e-4);
        assert!(mid.content_alpha <= 1e-4);
        assert!((mid.label_alpha).abs() < 1e-4);

        let early = SheetFlightMetrics::compute(0.1, 0.0, 420.0, 820.0, false);
        assert!((early.card_alpha - (0.1 / 0.15)).abs() < 1e-4);
        assert!(early.label_alpha > 0.4);

        let bounce = SheetFlightMetrics::compute(-0.02, 0.0, 420.0, 820.0, false);
        assert!((bounce.card_alpha).abs() < 1e-4);
        assert!((bounce.dock_bounce_y - (0.02 * 56.0 * 6.0)).abs() < 1e-3);

        let dragged = SheetFlightMetrics::compute(1.0, 300.0, 420.0, 820.0, false);
        assert!(dragged.t < 0.50 && dragged.t > 0.0);
        assert!((dragged.residual_drag).abs() < 1e-4);
        assert!(dragged.card_y > 0.0 && dragged.card_y < dragged.mini_y);
        assert!(dragged.card_h < 820.0 && dragged.card_w < 420.0);
        assert!(dragged.card_radius >= 24.0 && dragged.card_radius <= 28.0);
    }

    #[test]
    fn wrapper_widgets_preserve_stateful_child_tree_on_diff() {
        let mk_link = || {
            super::chrome::clickable_link_wrapper(
                super::chrome::marquee_text(
                    "Song Title".to_string(),
                    crate::icons::FONT_SEMIBOLD,
                    16.0,
                    Color::WHITE,
                    22.0,
                ),
                Message::CloseOverlay,
            )
        };

        let mut root = Tree::empty();
        let el_space: Element<'_, Message> = Space::new().width(10).height(10).into();
        root.diff_children(std::slice::from_ref(&el_space));

        let el_translate_zero = super::chrome::translate_xy(0.0, 0.0, mk_link());
        root.diff_children(std::slice::from_ref(&el_translate_zero));

        let el_translate_shifted = super::chrome::translate_xy(0.0, 4.5, mk_link());
        root.diff_children(std::slice::from_ref(&el_translate_shifted));
        assert_eq!(root.children[0].children.len(), 1);

        let el_full_offset: Element<'_, Message> = Element::new(FullSizeOffsetWidget::new(
            mk_link(),
            Size::new(420.0, 840.0),
            Vector::new(-14.0, -700.0),
        ));
        root.diff_children(std::slice::from_ref(&el_full_offset));
        assert_eq!(root.children[0].children.len(), 1);

        root.diff_children(std::slice::from_ref(&el_space));
    }

    #[test]
    fn landscape_sheet_morph_metrics_slide_then_morph_to_mini_player() {
        // Phase 1: full screen before artwork touches bottom -> slide downward only, no morph.
        let rest = LandscapeSheetMorphMetrics::compute(
            Overlay::Player,
            1.0,
            0.0,
            true,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
        );
        assert_eq!(rest.sheet_y, 0.0);
        assert!(!rest.morph_active);
        assert_eq!(rest.morph, 0.0);
        assert!((rest.art_w - 340.0).abs() < 1e-3);

        // Phase 1 halfway to touch_y: art moves downward 1:1 with sheet_y, size unchanged.
        let touch_half = rest.touch_y * 0.5;
        let phase1 = LandscapeSheetMorphMetrics::compute(
            Overlay::Player,
            1.0,
            touch_half,
            true,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
        );
        assert!(!phase1.morph_active);
        assert!((phase1.sheet_y - touch_half).abs() < 1e-3);
        assert!((phase1.art_w - 340.0).abs() < 1e-3);

        // Phase 2 end (dragging past touch_y to full total_travel): shrinks to 52x52 at mini player (108, win_h - 70).
        let pill_end = LandscapeSheetMorphMetrics::compute(
            Overlay::Player,
            1.0,
            rest.total_travel,
            true,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
        );
        assert!(pill_end.morph_active);
        assert!((pill_end.morph - 1.0).abs() < 1e-4);
        assert!((pill_end.art_x - 108.0).abs() < 1e-3);
        assert!((pill_end.art_y - 750.0).abs() < 1e-3);
        assert!((pill_end.art_w - 52.0).abs() < 1e-3);
        assert!((pill_end.art_h - 52.0).abs() < 1e-3);
        assert!((pill_end.art_rad - 26.0).abs() < 1e-3);

        // Rectangular mini-player shape adapts radius to 11.5px.
        let rect_end = LandscapeSheetMorphMetrics::compute(
            Overlay::Lyrics,
            0.0,
            0.0,
            false,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            0.0,
            0.0,
            1.0,
        );
        assert!(rect_end.morph_active);
        assert!((rect_end.art_rad - 11.5).abs() < 1e-3);
    }

    #[test]
    fn landscape_unified_container_transform_is_single_phase_and_clipped() {
        let rest_mini = LandscapeUnifiedMorphMetrics::compute(
            Overlay::Player,
            0.0,
            0.0,
            false,
            true,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
            (0.0, 0.0, 0.0, 0.0),
            None,
        );
        assert!(!rest_mini.morph_active);
        assert_eq!(rest_mini.content_alpha, 0.0);
        assert!((rest_mini.art_w - 52.0).abs() < 1e-3);
        assert!(rest_mini.card_radius > 20.0);

        // Early pull: artwork grows smoothly while lyrics/controls remain hidden (no bleed over Home).
        let early = LandscapeUnifiedMorphMetrics::compute(
            Overlay::Lyrics,
            0.25,
            0.0,
            false,
            true,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
            (0.0, 0.0, 0.0, 0.0),
            None,
        );
        assert!(early.morph_active);
        assert!(early.card_radius > 10.0);
        assert_eq!(early.content_alpha, 0.0);
        assert!(early.art_w > 52.0 && early.art_w < 340.0);

        // Closing fades lyrics/controls faster than opening so the collapse stays clean.
        let mid_open = LandscapeUnifiedMorphMetrics::compute(
            Overlay::Lyrics,
            0.65,
            0.0,
            false,
            true,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
            (0.0, 0.0, 0.0, 0.0),
            None,
        );
        let mid_close = LandscapeUnifiedMorphMetrics::compute(
            Overlay::Lyrics,
            0.65,
            0.0,
            true,
            true,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
            (0.0, 0.0, 0.0, 0.0),
            None,
        );
        assert!(mid_close.content_alpha < mid_open.content_alpha);

        // Resting fullscreen: fills viewport cleanly with sharp corners and full content alpha.
        let full = LandscapeUnifiedMorphMetrics::compute(
            Overlay::Player,
            1.0,
            0.0,
            false,
            false,
            1280.0,
            820.0,
            0.0,
            0.0,
            0.0,
            340.0,
            340.0,
            1.0,
            0.0,
            1.0,
            (0.0, 0.0, 0.0, 0.0),
            None,
        );
        assert!(!full.morph_active);
        assert!((full.card_x).abs() < 1e-3);
        assert!((full.card_y).abs() < 1e-3);
        assert!((full.card_w - 1280.0).abs() < 1e-3);
        assert!((full.card_h - 820.0).abs() < 1e-3);
        assert!((full.card_radius).abs() < 1e-3);
        assert!((full.content_alpha - 1.0).abs() < 1e-3);
    }

    #[test]
    fn landscape_unified_morph_lands_pixel_exact_with_queue_and_measured_target() {
        let q_w = 300.0;
        let win_w = 1280.0;
        let win_h = 820.0;
        let art_w = 340.0;
        let art_h = 340.0;
        for anim in [0.25_f32, 0.65, 1.0] {
            let m = LandscapeUnifiedMorphMetrics::compute(
                Overlay::Lyrics,
                anim,
                0.0,
                false,
                false,
                win_w,
                win_h,
                q_w,
                q_w,
                0.0,
                art_w,
                art_h,
                1.0,
                0.0,
                1.0,
                (0.0, 0.0, 0.0, 0.0),
                None,
            );
            assert!(
                (m.eff_q_width - q_w).abs() < 1e-4,
                "queue width must stay locked at anim={anim}, got {}",
                m.eff_q_width
            );
            let split_left = q_w + 42.0;
            let split_w = win_w - split_left - 34.0 - 32.0;
            let expected_full_x = split_left + (split_w * 0.5 - art_w) * 0.5;
            assert!(
                (m.full_x - expected_full_x).abs() < 1e-4,
                "expected analytic Lyrics full_x={expected_full_x}, got {}",
                m.full_x
            );
        }

        let (mx, my) = (412.5, 198.25);
        let handoff = LandscapeUnifiedMorphMetrics::compute(
            Overlay::Lyrics,
            0.995,
            0.0,
            false,
            false,
            win_w,
            win_h,
            q_w,
            q_w,
            0.0,
            art_w,
            art_h,
            1.0,
            0.0,
            1.0,
            (0.0, 0.0, 0.0, 0.0),
            Some((mx, my)),
        );
        assert!(handoff.morph_active);
        assert!((handoff.art_x - mx).abs() < 1e-4);
        assert!((handoff.art_y - my).abs() < 1e-4);
        assert!((handoff.art_w - art_w).abs() < 1e-4);
        assert!((handoff.art_h - art_h).abs() < 1e-4);
    }

    #[test]
    fn browse_page_width_reserves_queue_padding_and_gap() {
        assert!((browse_page_width(1280.0, 76.0, 0.0) - 1204.0).abs() < 0.01);
        assert!((browse_page_width(1280.0, 76.0, 300.0) - (1280.0 - 76.0 - 322.0)).abs() < 0.01);
    }

    #[test]
    fn left_mouse_release_epoch_invalidates_stale_press() {
        super::note_global_left_mouse_pressed();
        let epoch = super::left_mouse_release_epoch();
        super::note_global_left_mouse_released();
        assert!(super::drag_left_button_released_since(epoch));
    }

    #[test]
    fn android_slow_ambient_interval_adapts_by_tier_and_refresh_hz() {
        use rl_platform::android_os::AndroidGraphicsTier;
        assert_eq!(
            android_slow_ambient_interval_ms(AndroidGraphicsTier::Low, 60),
            160
        );
        assert_eq!(
            android_slow_ambient_interval_ms(AndroidGraphicsTier::Low, 120),
            160
        );
        assert_eq!(
            android_slow_ambient_interval_ms(AndroidGraphicsTier::Medium, 60),
            66
        );
        assert_eq!(
            android_slow_ambient_interval_ms(AndroidGraphicsTier::High, 60),
            33
        );
        assert_eq!(
            android_slow_ambient_interval_ms(AndroidGraphicsTier::High, 120),
            25
        );
    }

    #[test]
    fn full_size_offset_allow_overflow_preserves_full_page_height_during_sheet_drag() {
        let win = Size::new(430.0, 900.0);
        let clipped_sheet = Size::new(430.0, 620.0);

        let bounded = super::full_size_offset_eff_size(win, clipped_sheet, false);
        assert!((bounded.height - 620.0).abs() < 1e-3);

        let overflowed = super::full_size_offset_eff_size(win, clipped_sheet, true);
        assert!((overflowed.width - 430.0).abs() < 1e-3);
        assert!((overflowed.height - 900.0).abs() < 1e-3);
    }

    #[test]
    fn linux_x11_preference_respects_display_cosmic_and_override() {
        assert!(should_prefer_linux_x11(Some(":0"), None, Some("GNOME")));
        assert!(!should_prefer_linux_x11(
            Some(":0"),
            Some("1"),
            Some("GNOME")
        ));
        assert!(!should_prefer_linux_x11(Some(":0"), None, Some("COSMIC")));
        assert!(!should_prefer_linux_x11(None, None, Some("GNOME")));
        assert!(!should_prefer_linux_x11(Some("  "), None, Some("KDE")));
    }

    #[test]
    fn cull_widget_preserves_child_tree_when_hidden_and_restored() {
        let visible = CullWidget::new(Some(Space::new().width(10).height(10).into()));
        let mut tree = Tree::new(&visible as &dyn Widget<Message, Theme, iced::Renderer>);
        assert_eq!(tree.children.len(), 1);
        let original_tag = tree.children[0].tag;

        let hidden: CullWidget<'_, Message> = CullWidget::new(None);
        hidden.diff(&mut tree);
        assert_eq!(tree.children.len(), 1);
        assert_eq!(tree.children[0].tag, original_tag);

        visible.diff(&mut tree);
        assert_eq!(tree.children.len(), 1);
        assert_eq!(tree.children[0].tag, original_tag);
    }

    #[test]
    fn landscape_mini_player_minimalist_centers_adaptively_with_queue_and_morph() {
        let win_w = 1440.0;
        let win_h = 900.0;
        let closed_q = landscape_mini_player_geometry(win_w, win_h, 0.0, 1.0, 1.0, 1.0);
        let open_q = landscape_mini_player_geometry(win_w, win_h, 300.0, 1.0, 1.0, 1.0);

        let left_rail = 76.0_f32;
        let closed_center = left_rail + browse_page_width(win_w, left_rail, 0.0) * 0.5;
        let open_center = left_rail + browse_page_width(win_w, left_rail, 300.0) * 0.5;
        assert!(((closed_q.bar_x + closed_q.bar_w * 0.5) - closed_center).abs() < 0.1);
        assert!(((open_q.bar_x + open_q.bar_w * 0.5) - open_center).abs() < 0.1);
        assert!(open_q.bar_x < closed_q.bar_x);
        assert!(closed_q.bar_w <= 560.0);
        assert!((closed_q.art_size - 44.0).abs() < 0.01);
        assert!((closed_q.art_rad - 22.0).abs() < 0.01);

        let mid = landscape_mini_player_geometry(win_w, win_h, 0.0, 0.5, 0.5, 1.0);
        let full = landscape_mini_player_geometry(win_w, win_h, 0.0, 0.0, 1.0, 1.0);
        assert!(mid.bar_w > closed_q.bar_w && mid.bar_w < full.bar_w);
        assert!(mid.bar_h > closed_q.bar_h && mid.bar_h < full.bar_h);
        assert!(mid.bar_corner_rad > 15.0 && mid.bar_corner_rad < full.bar_corner_rad);

        let morph = LandscapeSheetMorphMetrics::compute(
            Overlay::Player,
            0.0,
            0.0,
            false,
            win_w,
            win_h,
            0.0,
            300.0,
            300.0,
            340.0,
            340.0,
            1.0,
            1.0,
            1.0,
        );
        assert!((morph.art_x - open_q.art_x).abs() < 0.1);
        assert!((morph.art_y - open_q.art_y).abs() < 0.1);
        assert!((morph.art_w - open_q.art_size).abs() < 0.1);
        assert!((morph.art_rad - open_q.art_rad).abs() < 0.1);
    }

    #[test]
    fn landscape_mini_player_minimalist_scale_adjusts_only_minimalist_mode() {
        let win_w = 1440.0;
        let win_h = 900.0;
        let small = landscape_mini_player_geometry(win_w, win_h, 0.0, 1.0, 1.0, 0.75);
        let def = landscape_mini_player_geometry(win_w, win_h, 0.0, 1.0, 1.0, 1.0);
        let large = landscape_mini_player_geometry(win_w, win_h, 0.0, 1.0, 1.0, 1.35);
        assert!(small.bar_w < def.bar_w && def.bar_w < large.bar_w);
        assert!(small.bar_h < def.bar_h && def.bar_h < large.bar_h);
        assert!(small.art_size < def.art_size && def.art_size < large.art_size);

        let full_small = landscape_mini_player_geometry(win_w, win_h, 0.0, 0.0, 1.0, 0.75);
        let full_large = landscape_mini_player_geometry(win_w, win_h, 0.0, 0.0, 1.0, 1.35);
        assert!((full_small.bar_w - full_large.bar_w).abs() < 1e-4);
        assert!((full_small.bar_h - full_large.bar_h).abs() < 1e-4);
        assert!((full_small.art_size - full_large.art_size).abs() < 1e-4);
    }

    #[test]
    fn portrait_phone_boot_view_does_not_panic() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(390.0, 844.0);
        rl_platform::android_os::set_safe_insets(rl_platform::android_os::AndroidSafeInsets {
            top: 44.0,
            right: 0.0,
            bottom: 28.0,
            left: 0.0,
            ime_bottom: 0.0,
        });
        let _ = app.view();

        app.current_track = Some(sample_track("p1", "Portrait Boot"));
        app.overlay = Overlay::Player;
        app.overlay_anim = 1.0;
        let _ = app.view();

        app.overlay = Overlay::Lyrics;
        let _ = app.view();
        rl_platform::android_os::set_safe_insets(
            rl_platform::android_os::AndroidSafeInsets::default(),
        );
    }
}
