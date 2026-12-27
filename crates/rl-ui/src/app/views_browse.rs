//! KMP Browse Views: `Home` (Mood chips + Speed Dial 3x3 + 4-row horizontal List shelves & Cards),
//! `Search` (Live suggestions + Top result + Songs/Albums/Artists/Playlists),
//! `Library` (5 filter chips, 7 colorful hub tiles, Playlists, floating FABs), and `Catalog`/`PlaylistDetail`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::Operation;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::border::Radius;
use iced::gradient;
use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry};
use iced::widget::image::FilterMethod;
use iced::widget::{
    Column, Row, Space, button, column, container, image as iced_image, row, scrollable, shader,
    stack, text,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Event, Length, Point, Radians,
    Rectangle, Size, Vector,
};
use rl_core::models::{Track, catalog_kind_for};
use rl_ytm::models::{
    CatalogItem, CatalogPageData, CatalogShelf, CatalogShelfItem, HomeItem, HomeShelf,
    HomeShelfLayout,
};

use super::chrome::{
    artwork_box, clickable_artist_text, clickable_link_wrapper_colored, clip_display_cols,
    display_cols, loading_spinner, title_with_explicit, view_pull_refresh_ball,
};
use super::runtime::artist_hero_banner_url;
use super::state::{
    ActiveModal, LibraryFilter, LibraryTab, Message, RecordLabsApp, Route, SpeedDialEntry,
    build_speed_dial_items_seeded, catalog_cache_key, is_top_songs_shelf_title,
};
use super::views_player::portrait_faded_artwork_handle;
use crate::icons::{FONT_BOLD, FONT_MEDIUM, FONT_REGULAR, FONT_SEMIBOLD, Icon, icon_svg};
use crate::shaders::{AmbientBackground, LiquidGlassMode, liquid_glass};
use crate::swipe_row::swipe_play_next;
use crate::theme::{
    self, BLUE_ACCENT, HUB_CACHED, HUB_DOWNLOADED, HUB_LIKED, HUB_LOCAL, HUB_MONTHLY, HUB_TOP50,
    HUB_WEEKLY, LIKE_RED, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_TERTIARY, format_duration,
};

const TOP_HEADER_SPACER: f32 = 76.0;

fn intersects_viewport_margin(bounds: Rectangle, viewport: &Rectangle, margin: f32) -> bool {
    let vp = Rectangle {
        x: viewport.x - margin,
        y: viewport.y - margin,
        width: viewport.width + margin * 2.0,
        height: viewport.height + margin * 2.0,
    };
    bounds.intersects(&vp)
}

fn intersects_viewport(bounds: Rectangle, viewport: &Rectangle) -> bool {
    intersects_viewport_margin(bounds, viewport, 16.0)
}

#[derive(Debug, Default)]
struct ViewportCullState {
    active_press: bool,
}

struct ViewportCull<'a, Message> {
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
}

pub(crate) fn viewport_cull<'a>(
    content: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    Element::new(ViewportCull {
        content: content.into(),
    })
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for ViewportCull<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ViewportCullState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ViewportCullState::default())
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
        let bounds = layout.bounds();
        let on_screen = intersects_viewport_margin(bounds, viewport, 48.0);
        let state = tree.state.downcast_mut::<ViewportCullState>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                if on_screen && cursor.is_over(bounds) {
                    state.active_press = true;
                } else if !on_screen && !state.active_press {
                    return;
                }
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                let pos = cursor.position().unwrap_or(*position);
                if on_screen && bounds.contains(pos) {
                    state.active_press = true;
                } else if !on_screen && !state.active_press {
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(_))
            | Event::Touch(
                iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. },
            )
            | Event::Window(iced::window::Event::Unfocused) => {
                if !state.active_press && !on_screen {
                    return;
                }
                if let Some(child_tree) = tree.children.first_mut() {
                    self.content.as_widget_mut().update(
                        child_tree, event, layout, cursor, renderer, clipboard, shell, viewport,
                    );
                }
                state.active_press = false;
                return;
            }
            Event::Window(iced::window::Event::RedrawRequested(_))
            | Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::WheelScrolled { .. })
            | Event::Touch(iced::touch::Event::FingerMoved { .. }) => {
                if !on_screen && !state.active_press {
                    return;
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
        if !intersects_viewport_margin(layout.bounds(), viewport, 16.0) {
            return mouse::Interaction::default();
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
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if !intersects_viewport_margin(layout.bounds(), viewport, 24.0) {
            return;
        }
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

struct StaticOffsetY<'a, Message> {
    offset_y: f32,
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for StaticOffsetY<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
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
        let max = limits.max();
        let child_limits =
            layout::Limits::new(Size::new(0.0, 0.0), Size::new(max.width, f32::INFINITY))
                .width(Length::Fill);
        let child_node = self
            .content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &child_limits)
            .move_to(Point::new(0.0, self.offset_y));
        layout::Node::with_children(
            limits.resolve(Length::Fill, Length::Fill, max),
            vec![child_node],
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        if let Some(child_layout) = layout.children().next() {
            renderer.with_layer(clip, |r| {
                self.content.as_widget().draw(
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
    }
}

fn flight_rects_store() -> &'static Mutex<HashMap<String, Rectangle>> {
    static RECTS: OnceLock<Mutex<HashMap<String, Rectangle>>> = OnceLock::new();
    RECTS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn flight_rect_for(key: &str) -> Option<Rectangle> {
    flight_rects_store()
        .lock()
        .ok()
        .and_then(|map| map.get(key).copied())
}

struct FlightBoundsReporter<'a, Message> {
    key: String,
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
}

pub(crate) fn flight_bounds<'a>(
    key: impl Into<String>,
    content: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    Element::new(FlightBoundsReporter {
        key: key.into(),
        content: content.into(),
    })
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for FlightBoundsReporter<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if !intersects_viewport(bounds, viewport) {
            return;
        }
        if let Ok(mut guard) = flight_rects_store().lock() {
            guard.insert(self.key.clone(), bounds);
        }
        if let Some(child_tree) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child_tree, renderer, theme, style, layout, cursor, viewport);
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ScrollRenderContext {
    pub scroll_token: u64,
    pub compact: bool,
    pub header_h: f32,
    pub track_art_step_px: f32,
    pub home_scroll_to_top_active: bool,
    pub page_scroll_y: f32,
    pub compact_dock_collapsed: bool,
}

static HORIZONTAL_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static COLOR_PICKER_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
pub(crate) static TOUCH_SCROLL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_touch_scroll_active() -> bool {
    TOUCH_SCROLL_ACTIVE.load(Ordering::Acquire)
}

fn set_touch_scroll_active(active: bool) {
    TOUCH_SCROLL_ACTIVE.store(active, Ordering::Release);
}
static CURRENT_RENDER_SCROLL_TOKEN: AtomicU64 = AtomicU64::new(1);
static CURRENT_RENDER_SCROLL_COMPACT: AtomicBool = AtomicBool::new(false);
static CURRENT_RENDER_SCROLL_HEADER_H_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0x4290_0000); // 72.0_f32
static CURRENT_RENDER_SCROLL_ART_STEP_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
static CURRENT_RENDER_SCROLL_TOP_ACTIVE: AtomicBool = AtomicBool::new(false);
static CURRENT_RENDER_SCROLL_Y_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
static CURRENT_RENDER_SCROLL_COLLAPSED: AtomicBool = AtomicBool::new(false);
static LIVE_PAGE_SCROLL_TOKEN: AtomicU64 = AtomicU64::new(0);
static LIVE_PAGE_SCROLL_Y_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static NEXT_ROUTE_SCROLL_TOKEN: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_route_scroll_token() -> u64 {
    NEXT_ROUTE_SCROLL_TOKEN.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn live_page_scroll_y(scroll_token: u64, fallback_y: f32) -> f32 {
    if LIVE_PAGE_SCROLL_TOKEN.load(Ordering::Acquire) == scroll_token {
        f32::from_bits(LIVE_PAGE_SCROLL_Y_BITS.load(Ordering::Acquire)).max(0.0)
    } else {
        fallback_y.max(0.0)
    }
}

pub(crate) fn set_live_page_scroll_y(scroll_token: u64, y: f32) {
    LIVE_PAGE_SCROLL_Y_BITS.store(y.max(0.0).to_bits(), Ordering::Release);
    LIVE_PAGE_SCROLL_TOKEN.store(scroll_token, Ordering::Release);
}

pub(crate) fn set_color_picker_drag_active(active: bool) {
    COLOR_PICKER_DRAG_ACTIVE.store(active, Ordering::Release);
}

#[allow(dead_code)]
pub(crate) fn set_render_scroll_token(token: u64) {
    CURRENT_RENDER_SCROLL_TOKEN.store(token, Ordering::Release);
}

pub(crate) fn set_render_scroll_context(ctx: ScrollRenderContext) {
    CURRENT_RENDER_SCROLL_TOKEN.store(ctx.scroll_token, Ordering::Release);
    CURRENT_RENDER_SCROLL_COMPACT.store(ctx.compact, Ordering::Release);
    CURRENT_RENDER_SCROLL_HEADER_H_BITS.store(ctx.header_h.to_bits(), Ordering::Release);
    CURRENT_RENDER_SCROLL_ART_STEP_BITS.store(ctx.track_art_step_px.to_bits(), Ordering::Release);
    CURRENT_RENDER_SCROLL_TOP_ACTIVE.store(ctx.home_scroll_to_top_active, Ordering::Release);
    CURRENT_RENDER_SCROLL_Y_BITS.store(ctx.page_scroll_y.to_bits(), Ordering::Release);
    CURRENT_RENDER_SCROLL_COLLAPSED.store(ctx.compact_dock_collapsed, Ordering::Release);
}

fn current_render_scroll_context() -> ScrollRenderContext {
    ScrollRenderContext {
        scroll_token: CURRENT_RENDER_SCROLL_TOKEN.load(Ordering::Acquire),
        compact: CURRENT_RENDER_SCROLL_COMPACT.load(Ordering::Acquire),
        header_h: f32::from_bits(CURRENT_RENDER_SCROLL_HEADER_H_BITS.load(Ordering::Acquire)),
        track_art_step_px: f32::from_bits(
            CURRENT_RENDER_SCROLL_ART_STEP_BITS.load(Ordering::Acquire),
        ),
        home_scroll_to_top_active: CURRENT_RENDER_SCROLL_TOP_ACTIVE.load(Ordering::Acquire),
        page_scroll_y: f32::from_bits(CURRENT_RENDER_SCROLL_Y_BITS.load(Ordering::Acquire)),
        compact_dock_collapsed: CURRENT_RENDER_SCROLL_COLLAPSED.load(Ordering::Acquire),
    }
}

#[derive(Debug, Default)]
struct HorizontalDragScrollState {
    pressed: bool,
    dragging: bool,
    press_x: f32,
    press_y: f32,
    last_x: f32,
    press_epoch: u64,
    velocity_x: f32,
    last_move_at: Option<Instant>,
    last_fling_at: Option<Instant>,
    last_touch_at: Option<Instant>,
    active_finger: Option<iced::touch::Finger>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum HorizontalDragStep {
    PassThrough,
    Drag {
        just_started: bool,
        dx: f32,
        clamped_cursor: Point,
    },
}

impl HorizontalDragScrollState {
    fn step_cursor_move(&mut self, bounds: Rectangle, pos: Point) -> HorizontalDragStep {
        let total_dx = (pos.x - self.press_x).abs();
        let total_dy = (pos.y - self.press_y).abs();
        if !self.dragging && total_dy > total_dx * 1.15 && total_dy >= 8.0 {
            self.active_finger = None;
            self.pressed = false;
            self.velocity_x = 0.0;
            HORIZONTAL_DRAG_ACTIVE.store(false, Ordering::Release);
            return HorizontalDragStep::PassThrough;
        }
        if !self.dragging && (total_dx < 5.0 || total_dx < total_dy * 0.9) {
            return HorizontalDragStep::PassThrough;
        }
        let just_started = !self.dragging;
        self.dragging = true;
        HORIZONTAL_DRAG_ACTIVE.store(true, Ordering::Release);
        let dx = pos.x - self.last_x;
        self.last_x = pos.x;
        let now = Instant::now();
        if let Some(prev) = self.last_move_at {
            let dt = now.duration_since(prev).as_secs_f32();
            if (0.002..=0.12).contains(&dt) {
                let inst_vel = (dx / dt).clamp(-5000.0, 5000.0);
                self.velocity_x = self.velocity_x * 0.55 + inst_vel * 0.45;
            } else if dt > 0.12 {
                self.velocity_x = 0.0;
            }
        }
        self.last_move_at = Some(now);
        let clamped_cursor = Point::new(
            pos.x.clamp(
                bounds.x + 1.0,
                (bounds.x + bounds.width - 1.0).max(bounds.x + 1.0),
            ),
            pos.y.clamp(
                bounds.y + 1.0,
                (bounds.y + bounds.height - 1.0).max(bounds.y + 1.0),
            ),
        );
        HorizontalDragStep::Drag {
            just_started,
            dx,
            clamped_cursor,
        }
    }
}

struct HorizontalDragScroll<'a, Message> {
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
}

pub(crate) fn horizontal_drag_scrollable<'a>(
    content: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    let scroller: Element<'a, Message, iced::Theme, iced::Renderer> = scrollable(content)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::hidden(),
        ))
        .into();
    Element::new(HorizontalDragScroll { content: scroller })
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for HorizontalDragScroll<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HorizontalDragScrollState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HorizontalDragScrollState::default())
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
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<HorizontalDragScrollState>();

        match event {
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if !state.pressed && state.velocity_x.abs() >= 14.0 {
                    let dt = state
                        .last_fling_at
                        .map_or(0.016, |prev| now.duration_since(prev).as_secs_f32())
                        .clamp(0.001, 0.05);
                    state.last_fling_at = Some(*now);
                    let dx = state.velocity_x * dt;
                    state.velocity_x *= (-4.2 * dt).exp();
                    if state.velocity_x.abs() < 14.0 {
                        state.velocity_x = 0.0;
                        state.last_fling_at = None;
                    }
                    if dx.abs() > 0.05
                        && let Some(child_tree) = tree.children.first_mut()
                    {
                        let scroll_ev = Event::Mouse(mouse::Event::WheelScrolled {
                            delta: mouse::ScrollDelta::Pixels { x: dx, y: 0.0 },
                        });
                        let center = Point::new(
                            bounds.x + bounds.width * 0.5,
                            bounds.y + bounds.height * 0.5,
                        );
                        self.content.as_widget_mut().update(
                            child_tree,
                            &scroll_ev,
                            layout,
                            mouse::Cursor::Available(center),
                            renderer,
                            clipboard,
                            shell,
                            viewport,
                        );
                    }
                    crate::shaders::notify_touch_scroll_activity();
                    if state.velocity_x.abs() >= 14.0 {
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let recent_touch = state
                    .last_touch_at
                    .is_some_and(|t| t.elapsed().as_millis() < 80);
                if !recent_touch
                    && let Some(pos) = cursor.position()
                    && context_menu_touch_hit(bounds, viewport, pos)
                {
                    state.pressed = true;
                    state.dragging = false;
                    state.press_x = pos.x;
                    state.press_y = pos.y;
                    state.last_x = pos.x;
                    state.velocity_x = 0.0;
                    state.last_move_at = Some(Instant::now());
                    state.last_fling_at = None;
                    state.press_epoch = super::left_mouse_release_epoch();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                let recent_touch = state
                    .last_touch_at
                    .is_some_and(|t| t.elapsed().as_millis() < 80);
                if !recent_touch {
                    state.pressed = false;
                    HORIZONTAL_DRAG_ACTIVE.store(false, Ordering::Release);
                    if state.dragging {
                        state.dragging = false;
                        let keep_fling = state.velocity_x.abs() >= 60.0
                            && state
                                .last_move_at
                                .is_some_and(|t| t.elapsed().as_millis() < 90);
                        if keep_fling {
                            state.last_fling_at = Some(Instant::now());
                        } else {
                            state.velocity_x = 0.0;
                            state.last_fling_at = None;
                        }
                        if let Some(child_tree) = tree.children.first_mut() {
                            self.content.as_widget_mut().update(
                                child_tree,
                                event,
                                layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                        }
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                }
            }
            Event::Window(iced::window::Event::Unfocused)
                if state.pressed || state.active_finger.is_some() =>
            {
                state.active_finger = None;
                state.pressed = false;
                state.dragging = false;
                state.velocity_x = 0.0;
                state.last_fling_at = None;
                HORIZONTAL_DRAG_ACTIVE.store(false, Ordering::Release);
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.pressed => {
                let recent_touch = state
                    .last_touch_at
                    .is_some_and(|t| t.elapsed().as_millis() < 80);
                if !recent_touch {
                    if !state.dragging && is_touch_scroll_active() {
                        state.pressed = false;
                        state.velocity_x = 0.0;
                    } else if super::should_abort_orphaned_drag(state.press_epoch, event) {
                        state.pressed = false;
                        state.dragging = false;
                        state.velocity_x = 0.0;
                        state.last_fling_at = None;
                        HORIZONTAL_DRAG_ACTIVE.store(false, Ordering::Release);
                    } else if let Some(pos) = cursor.position() {
                        match state.step_cursor_move(bounds, pos) {
                            HorizontalDragStep::PassThrough => {}
                            HorizontalDragStep::Drag {
                                just_started,
                                dx,
                                clamped_cursor,
                            } => {
                                if just_started && let Some(child_tree) = tree.children.first_mut()
                                {
                                    let release_ev = Event::Mouse(mouse::Event::ButtonReleased(
                                        mouse::Button::Left,
                                    ));
                                    self.content.as_widget_mut().update(
                                        child_tree,
                                        &release_ev,
                                        layout,
                                        mouse::Cursor::Unavailable,
                                        renderer,
                                        clipboard,
                                        shell,
                                        viewport,
                                    );
                                }
                                if dx.abs() > 0.01
                                    && let Some(child_tree) = tree.children.first_mut()
                                {
                                    let scroll_ev = Event::Mouse(mouse::Event::WheelScrolled {
                                        delta: mouse::ScrollDelta::Pixels { x: dx, y: 0.0 },
                                    });
                                    self.content.as_widget_mut().update(
                                        child_tree,
                                        &scroll_ev,
                                        layout,
                                        mouse::Cursor::Available(clamped_cursor),
                                        renderer,
                                        clipboard,
                                        shell,
                                        viewport,
                                    );
                                }
                                crate::shaders::notify_touch_scroll_activity();
                                shell.capture_event();
                                shell.request_redraw();
                                return;
                            }
                        }
                    }
                }
            }
            Event::Touch(iced::touch::Event::FingerPressed { id, position }) => {
                state.last_touch_at = Some(Instant::now());
                let pos = *position;
                let layout_pos = cursor.position().unwrap_or(pos);
                if context_menu_touch_hit(bounds, viewport, layout_pos)
                    && (!state.pressed || state.active_finger.is_none())
                {
                    state.active_finger = Some(*id);
                    state.pressed = true;
                    state.dragging = false;
                    state.press_x = pos.x;
                    state.press_y = pos.y;
                    state.last_x = pos.x;
                    state.velocity_x = 0.0;
                    state.last_move_at = Some(Instant::now());
                    state.last_fling_at = None;
                    state.press_epoch = super::left_mouse_release_epoch();
                }
            }
            Event::Touch(iced::touch::Event::FingerMoved { id, position })
                if state.pressed && state.active_finger.is_none_or(|f| f == *id) =>
            {
                state.last_touch_at = Some(Instant::now());
                let pos = *position;
                match state.step_cursor_move(bounds, pos) {
                    HorizontalDragStep::PassThrough => {}
                    HorizontalDragStep::Drag {
                        just_started, dx, ..
                    } => {
                        if just_started && let Some(child_tree) = tree.children.first_mut() {
                            let release_ev =
                                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                            self.content.as_widget_mut().update(
                                child_tree,
                                &release_ev,
                                layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                            let lost_actual = Event::Touch(iced::touch::Event::FingerLost {
                                id: *id,
                                position: pos,
                            });
                            self.content.as_widget_mut().update(
                                child_tree,
                                &lost_actual,
                                layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                            if id.0 != 0 {
                                let lost_zero = Event::Touch(iced::touch::Event::FingerLost {
                                    id: iced::touch::Finger(0),
                                    position: pos,
                                });
                                self.content.as_widget_mut().update(
                                    child_tree,
                                    &lost_zero,
                                    layout,
                                    mouse::Cursor::Unavailable,
                                    renderer,
                                    clipboard,
                                    shell,
                                    viewport,
                                );
                            }
                        }
                        if dx.abs() > 0.01
                            && let Some(child_tree) = tree.children.first_mut()
                        {
                            let scroll_ev = Event::Mouse(mouse::Event::WheelScrolled {
                                delta: mouse::ScrollDelta::Pixels { x: dx, y: 0.0 },
                            });
                            let center = Point::new(
                                bounds.x + bounds.width * 0.5,
                                bounds.y + bounds.height * 0.5,
                            );
                            self.content.as_widget_mut().update(
                                child_tree,
                                &scroll_ev,
                                layout,
                                mouse::Cursor::Available(center),
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                        }
                        crate::shaders::notify_touch_scroll_activity();
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                }
            }
            Event::Touch(
                iced::touch::Event::FingerLifted { id, .. }
                | iced::touch::Event::FingerLost { id, .. },
            ) if state.active_finger == Some(*id)
                || (state.pressed && state.active_finger.is_none()) =>
            {
                state.last_touch_at = Some(Instant::now());
                state.active_finger = None;
                state.pressed = false;
                HORIZONTAL_DRAG_ACTIVE.store(false, Ordering::Release);
                if state.dragging {
                    state.dragging = false;
                    let keep_fling = state.velocity_x.abs() >= 60.0
                        && state
                            .last_move_at
                            .is_some_and(|t| t.elapsed().as_millis() < 90);
                    if keep_fling {
                        state.last_fling_at = Some(Instant::now());
                    } else {
                        state.velocity_x = 0.0;
                        state.last_fling_at = None;
                    }
                    if let Some(child_tree) = tree.children.first_mut() {
                        let release_ev =
                            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                        self.content.as_widget_mut().update(
                            child_tree,
                            &release_ev,
                            layout,
                            mouse::Cursor::Unavailable,
                            renderer,
                            clipboard,
                            shell,
                            viewport,
                        );
                    }
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
            }
            _ => {
                if state.pressed && super::should_abort_orphaned_drag(state.press_epoch, event) {
                    state.active_finger = None;
                    state.pressed = false;
                    state.dragging = false;
                    state.velocity_x = 0.0;
                    state.last_fling_at = None;
                    HORIZONTAL_DRAG_ACTIVE.store(false, Ordering::Release);
                }
            }
        }

        if matches!(
            event,
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x, .. },
            }) if x.abs() <= 0.001
        ) {
            return;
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
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if !intersects_viewport(layout.bounds(), viewport) {
            return;
        }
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

#[derive(Debug, Clone, Copy)]
pub(crate) struct PullRefreshConfig {
    pub at_top: bool,
    pub pull_offset: f32,
}

#[derive(Debug, Default)]
struct PageScrollGate {
    inited: bool,
    last_seen_y: f32,
    last_pub_y: f32,
    last_pub_at_top: bool,
    last_pub_near_top: bool,
    last_pub_past_header: bool,
    last_emitted_collapsed: Option<bool>,
    turn_anchor_y: f32,
    last_dir_down: Option<bool>,
    pending_y: Option<f32>,
}

impl PageScrollGate {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn sync_external(&mut self, ctx: ScrollRenderContext) {
        if !self.inited {
            return;
        }
        if self.pending_y.is_none() && (ctx.page_scroll_y - self.last_pub_y).abs() > 2.0 {
            let y = ctx.page_scroll_y.max(0.0);
            self.last_pub_y = y;
            self.last_seen_y = y;
            self.turn_anchor_y = y;
            self.last_pub_at_top = y <= 1.0;
            self.last_pub_near_top = y <= 4.0;
            self.last_pub_past_header = y > ctx.header_h;
            self.last_emitted_collapsed = Some(ctx.compact_dock_collapsed);
        }
    }

    fn push_if_needed(&mut self, raw_y: f32, ctx: ScrollRenderContext, out: &mut Vec<f32>) {
        let y = raw_y.max(0.0);
        set_live_page_scroll_y(ctx.scroll_token, y);
        if !self.inited {
            self.inited = true;
            self.last_seen_y = y;
            self.last_pub_y = y;
            self.turn_anchor_y = y;
            self.last_pub_at_top = y <= 1.0;
            self.last_pub_near_top = y <= 4.0;
            self.last_pub_past_header = y > ctx.header_h;
            self.last_emitted_collapsed = Some(ctx.compact_dock_collapsed);
            self.pending_y = None;
            out.push(y);
            return;
        }

        if y > self.last_seen_y + 0.1 {
            if self.last_dir_down == Some(false) {
                self.turn_anchor_y = self.last_seen_y;
            }
            self.last_dir_down = Some(true);
        } else if y < self.last_seen_y - 0.1 {
            if self.last_dir_down == Some(true) {
                self.turn_anchor_y = self.last_seen_y;
            }
            self.last_dir_down = Some(false);
        }
        self.last_seen_y = y;

        let at_top = y <= 1.0;
        let near_top = y <= 4.0;
        let past_header = y > ctx.header_h;
        let want_collapse = if !ctx.compact {
            None
        } else if near_top {
            Some(false)
        } else if self.last_dir_down == Some(true) && (y - self.turn_anchor_y) > 6.0 {
            Some(true)
        } else if self.last_dir_down == Some(false) && (self.turn_anchor_y - y) > 6.0 {
            Some(false)
        } else {
            None
        };
        let collapse_changed =
            want_collapse.is_some_and(|w| self.last_emitted_collapsed != Some(w));
        let threshold_changed = at_top != self.last_pub_at_top
            || near_top != self.last_pub_near_top
            || past_header != self.last_pub_past_header
            || collapse_changed;
        let art_step =
            ctx.track_art_step_px > 0.0 && (y - self.last_pub_y).abs() >= ctx.track_art_step_px;
        let cancel_scroll_to_top =
            ctx.home_scroll_to_top_active && (y - self.last_pub_y).abs() >= 12.0;

        if threshold_changed || art_step || cancel_scroll_to_top {
            if collapse_changed
                && (self.turn_anchor_y - self.last_pub_y).abs() > 0.5
                && (y - self.turn_anchor_y).abs() > 6.0
            {
                out.push(self.turn_anchor_y);
            }
            out.push(y);
            self.last_pub_y = y;
            self.last_pub_at_top = at_top;
            self.last_pub_near_top = near_top;
            self.last_pub_past_header = past_header;
            if let Some(c) = want_collapse {
                self.last_emitted_collapsed = Some(c);
            }
            self.pending_y = None;
        } else {
            self.pending_y = Some(y);
        }
    }

    fn take_flush(&mut self, ctx: ScrollRenderContext) -> Option<f32> {
        let y = self.pending_y.take()?;
        self.last_pub_y = y;
        self.last_pub_at_top = y <= 1.0;
        self.last_pub_near_top = y <= 4.0;
        self.last_pub_past_header = y > ctx.header_h;
        Some(y)
    }
}

#[derive(Debug, Default)]
struct VerticalDragScrollState {
    pressed: bool,
    dragging: bool,
    pulling_refresh: bool,
    press_pos: Point,
    last_y: f32,
    press_epoch: u64,
    velocity_y: f32,
    last_move_at: Option<Instant>,
    last_fling_at: Option<Instant>,
    last_touch_at: Option<Instant>,
    active_finger: Option<iced::touch::Finger>,
    last_scroll_token: u64,
    page_gate: PageScrollGate,
}

impl VerticalDragScrollState {
    fn flush_pending_page_scroll(
        &mut self,
        ctx: ScrollRenderContext,
        shell: &mut Shell<'_, Message>,
    ) {
        if let Some(y) = self.page_gate.take_flush(ctx) {
            shell.publish(Message::PageScrolled(y));
        }
    }
}

fn forward_update_gating_page_scroll(
    content: &mut Element<'_, Message, iced::Theme, iced::Renderer>,
    child_tree: &mut Tree,
    event: &Event,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    renderer: &iced::Renderer,
    clipboard: &mut dyn Clipboard,
    shell: &mut Shell<'_, Message>,
    viewport: &Rectangle,
    state: &mut VerticalDragScrollState,
    ctx: ScrollRenderContext,
) {
    state.page_gate.sync_external(ctx);
    let mut inner_msgs = Vec::new();
    let mut inner_shell = Shell::new(&mut inner_msgs);
    content.as_widget_mut().update(
        child_tree,
        event,
        layout,
        cursor,
        renderer,
        clipboard,
        &mut inner_shell,
        viewport,
    );
    if inner_shell.is_event_captured() {
        shell.capture_event();
    }
    shell.request_redraw_at(inner_shell.redraw_request());
    if inner_shell.is_layout_invalid() {
        shell.invalidate_layout();
    }
    if inner_shell.are_widgets_invalid() {
        shell.invalidate_widgets();
    }
    shell.request_input_method(inner_shell.input_method());
    drop(inner_shell);

    let mut page_ys = Vec::new();
    for msg in inner_msgs {
        match msg {
            Message::PageScrolled(y) => {
                state.page_gate.push_if_needed(y, ctx, &mut page_ys);
                for py in page_ys.drain(..) {
                    shell.publish(Message::PageScrolled(py));
                }
            }
            other => shell.publish(other),
        }
    }
}

struct VerticalDragScroll<'a, Message> {
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
    pull_refresh: Option<PullRefreshConfig>,
    exclude_right_px: f32,
    scroll_ctx: ScrollRenderContext,
    reset_on_route_change: bool,
}

pub(crate) fn vertical_drag_scrollable<'a>(
    scroller: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
    pull_refresh: Option<PullRefreshConfig>,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    Element::new(VerticalDragScroll {
        content: scroller.into(),
        pull_refresh,
        exclude_right_px: 14.0,
        scroll_ctx: current_render_scroll_context(),
        reset_on_route_change: true,
    })
}

pub(crate) fn vertical_drag_scrollable_ex<'a>(
    scroller: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
    pull_refresh: Option<PullRefreshConfig>,
    exclude_right_px: f32,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    Element::new(VerticalDragScroll {
        content: scroller.into(),
        pull_refresh,
        exclude_right_px,
        scroll_ctx: current_render_scroll_context(),
        reset_on_route_change: false,
    })
}

impl Widget<Message, iced::Theme, iced::Renderer> for VerticalDragScroll<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<VerticalDragScrollState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(VerticalDragScrollState {
            last_scroll_token: self.scroll_ctx.scroll_token,
            ..Default::default()
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<VerticalDragScrollState>();
        if self.reset_on_route_change && state.last_scroll_token != self.scroll_ctx.scroll_token {
            state.last_scroll_token = self.scroll_ctx.scroll_token;
            state.pressed = false;
            state.dragging = false;
            state.pulling_refresh = false;
            state.velocity_y = 0.0;
            state.last_fling_at = None;
            state.active_finger = None;
            set_touch_scroll_active(false);
            set_live_page_scroll_y(self.scroll_ctx.scroll_token, self.scroll_ctx.page_scroll_y);
            state.page_gate.reset();
            tree.children = vec![Tree::new(&self.content)];
            return;
        }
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
        let bounds = layout.bounds();
        let ctx = self.scroll_ctx;
        let state = tree.state.downcast_mut::<VerticalDragScrollState>();

        match event {
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if !state.pressed && state.velocity_y.abs() >= 14.0 {
                    let dt = state
                        .last_fling_at
                        .map_or(0.016, |prev| now.duration_since(prev).as_secs_f32())
                        .clamp(0.001, 0.05);
                    state.last_fling_at = Some(*now);
                    let dy = state.velocity_y * dt;
                    let decay_rate = if cfg!(target_os = "ios") { 2.8 } else { 3.4 };
                    state.velocity_y *= (-decay_rate * dt).exp();
                    if state.velocity_y.abs() < 14.0 {
                        state.velocity_y = 0.0;
                        state.last_fling_at = None;
                    }
                    if dy.abs() > 0.05
                        && let Some(child_tree) = tree.children.first_mut()
                    {
                        let scroll_ev = Event::Mouse(mouse::Event::WheelScrolled {
                            delta: mouse::ScrollDelta::Pixels { x: 0.0, y: dy },
                        });
                        let center = Point::new(
                            bounds.x + bounds.width * 0.5,
                            bounds.y + bounds.height * 0.5,
                        );
                        forward_update_gating_page_scroll(
                            &mut self.content,
                            child_tree,
                            &scroll_ev,
                            layout,
                            mouse::Cursor::Available(center),
                            renderer,
                            clipboard,
                            shell,
                            viewport,
                            state,
                            ctx,
                        );
                    }
                    if state.velocity_y.abs() >= 14.0 {
                        set_touch_scroll_active(true);
                        if cfg!(any(target_os = "android", target_os = "ios")) {
                            crate::shaders::notify_touch_scroll_activity();
                        }
                        shell.request_redraw();
                    } else {
                        set_touch_scroll_active(false);
                        state.flush_pending_page_scroll(ctx, shell);
                    }
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let recent_touch = state
                    .last_touch_at
                    .is_some_and(|t| t.elapsed().as_millis() < 80);
                if !recent_touch
                    && let Some(pos) = cursor.position()
                    && bounds.contains(pos)
                    && pos.x <= (bounds.x + bounds.width - self.exclude_right_px)
                {
                    state.pressed = true;
                    state.dragging = false;
                    state.pulling_refresh = false;
                    state.press_pos = pos;
                    state.last_y = pos.y;
                    state.velocity_y = 0.0;
                    state.last_move_at = Some(Instant::now());
                    state.last_fling_at = None;
                    set_touch_scroll_active(false);
                    state.press_epoch = super::left_mouse_release_epoch();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.pressed => {
                let recent_touch = state
                    .last_touch_at
                    .is_some_and(|t| t.elapsed().as_millis() < 80);
                if !recent_touch {
                    state.pressed = false;
                    let was_pull = state.pulling_refresh;
                    state.pulling_refresh = false;
                    if was_pull {
                        state.dragging = false;
                        state.velocity_y = 0.0;
                        state.last_fling_at = None;
                        set_touch_scroll_active(false);
                        shell.publish(Message::PullRefreshRelease);
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                    if state.dragging {
                        state.dragging = false;
                        let keep_fling = state.velocity_y.abs() >= 60.0
                            && state
                                .last_move_at
                                .is_some_and(|t| t.elapsed().as_millis() < 90);
                        if keep_fling {
                            state.last_fling_at = Some(Instant::now());
                            set_touch_scroll_active(true);
                        } else {
                            state.velocity_y = 0.0;
                            state.last_fling_at = None;
                            set_touch_scroll_active(false);
                            state.flush_pending_page_scroll(ctx, shell);
                        }
                        if let Some(child_tree) = tree.children.first_mut() {
                            forward_update_gating_page_scroll(
                                &mut self.content,
                                child_tree,
                                event,
                                layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                                state,
                                ctx,
                            );
                        }
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                }
            }
            Event::Window(iced::window::Event::Unfocused) => {
                HORIZONTAL_DRAG_ACTIVE.store(false, Ordering::Release);
                COLOR_PICKER_DRAG_ACTIVE.store(false, Ordering::Release);
                if state.pressed || state.active_finger.is_some() {
                    let was_pull = state.pulling_refresh;
                    state.active_finger = None;
                    state.pressed = false;
                    state.dragging = false;
                    state.pulling_refresh = false;
                    state.velocity_y = 0.0;
                    state.last_fling_at = None;
                    set_touch_scroll_active(false);
                    if was_pull {
                        shell.publish(Message::PullRefreshRelease);
                        shell.request_redraw();
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.pressed => {
                let recent_touch = state
                    .last_touch_at
                    .is_some_and(|t| t.elapsed().as_millis() < 80);
                if !recent_touch {
                    if HORIZONTAL_DRAG_ACTIVE.load(Ordering::Acquire)
                        || COLOR_PICKER_DRAG_ACTIVE.load(Ordering::Acquire)
                        || (!state.dragging && is_touch_scroll_active())
                    {
                        if state.dragging {
                            set_touch_scroll_active(false);
                        }
                        state.pressed = false;
                        state.dragging = false;
                        state.pulling_refresh = false;
                        state.velocity_y = 0.0;
                    } else if super::should_abort_orphaned_drag(state.press_epoch, event) {
                        if state.dragging {
                            set_touch_scroll_active(false);
                        }
                        let was_pull = state.pulling_refresh;
                        state.pressed = false;
                        state.dragging = false;
                        state.pulling_refresh = false;
                        state.velocity_y = 0.0;
                        state.last_fling_at = None;
                        if was_pull {
                            shell.publish(Message::PullRefreshRelease);
                            shell.request_redraw();
                        }
                    } else if let Some(position) = cursor.position() {
                        let total_dx = (position.x - state.press_pos.x).abs();
                        let total_dy = (position.y - state.press_pos.y).abs();
                        if !state.dragging && total_dx > total_dy && total_dx >= 8.0 {
                            state.pressed = false;
                            state.pulling_refresh = false;
                            state.velocity_y = 0.0;
                        } else if state.dragging || (total_dy >= 8.0 && total_dy >= total_dx * 1.1)
                        {
                            let was_dragging = state.dragging;
                            state.dragging = true;
                            set_touch_scroll_active(true);
                            let dy = position.y - state.last_y;
                            state.last_y = position.y;
                            let now = Instant::now();
                            if let Some(prev) = state.last_move_at {
                                let dt = now.duration_since(prev).as_secs_f32();
                                if (0.002..=0.12).contains(&dt) {
                                    let inst_vel = (dy / dt).clamp(-5000.0, 5000.0);
                                    state.velocity_y = state.velocity_y * 0.55 + inst_vel * 0.45;
                                } else if dt > 0.12 {
                                    state.velocity_y = 0.0;
                                }
                            }
                            state.last_move_at = Some(now);
                            if !was_dragging && let Some(child_tree) = tree.children.first_mut() {
                                let release_ev =
                                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                                self.content.as_widget_mut().update(
                                    child_tree,
                                    &release_ev,
                                    layout,
                                    mouse::Cursor::Unavailable,
                                    renderer,
                                    clipboard,
                                    shell,
                                    viewport,
                                );
                            }
                            if let Some(pr) = self.pull_refresh
                                && (state.pulling_refresh || (pr.at_top && dy > 0.0))
                            {
                                if dy < 0.0 && pr.pull_offset <= 0.5 {
                                    state.pulling_refresh = false;
                                } else {
                                    state.pulling_refresh = true;
                                    state.velocity_y = 0.0;
                                    if dy.abs() > 0.01 {
                                        shell.publish(Message::PullRefreshDragDelta(dy));
                                    }
                                    shell.capture_event();
                                    shell.request_redraw();
                                    return;
                                }
                            }
                            if dy.abs() > 0.01
                                && let Some(child_tree) = tree.children.first_mut()
                            {
                                let scroll_ev = Event::Mouse(mouse::Event::WheelScrolled {
                                    delta: mouse::ScrollDelta::Pixels { x: 0.0, y: dy },
                                });
                                let clamped_cursor = mouse::Cursor::Available(Point::new(
                                    position.x.clamp(
                                        bounds.x + 1.0,
                                        (bounds.x + bounds.width - 1.0).max(bounds.x + 1.0),
                                    ),
                                    position.y.clamp(
                                        bounds.y + 1.0,
                                        (bounds.y + bounds.height - 1.0).max(bounds.y + 1.0),
                                    ),
                                ));
                                forward_update_gating_page_scroll(
                                    &mut self.content,
                                    child_tree,
                                    &scroll_ev,
                                    layout,
                                    clamped_cursor,
                                    renderer,
                                    clipboard,
                                    shell,
                                    viewport,
                                    state,
                                    ctx,
                                );
                            }
                            shell.capture_event();
                            shell.request_redraw();
                            return;
                        }
                    }
                }
            }
            Event::Touch(iced::touch::Event::FingerPressed { id, position }) => {
                state.last_touch_at = Some(Instant::now());
                let pos = *position;
                let layout_pos = cursor.position().unwrap_or(pos);
                if !COLOR_PICKER_DRAG_ACTIVE.load(Ordering::Acquire)
                    && (!state.pressed || state.active_finger.is_none())
                    && bounds.contains(layout_pos)
                    && layout_pos.x <= (bounds.x + bounds.width - self.exclude_right_px)
                {
                    state.active_finger = Some(*id);
                    state.pressed = true;
                    state.dragging = false;
                    state.pulling_refresh = false;
                    state.press_pos = pos;
                    state.last_y = pos.y;
                    state.velocity_y = 0.0;
                    state.last_move_at = Some(Instant::now());
                    state.last_fling_at = None;
                    set_touch_scroll_active(false);
                    state.press_epoch = super::left_mouse_release_epoch();
                }
            }
            Event::Touch(iced::touch::Event::FingerMoved { id, position })
                if state.pressed && state.active_finger.is_none_or(|f| f == *id) =>
            {
                state.last_touch_at = Some(Instant::now());
                if HORIZONTAL_DRAG_ACTIVE.load(Ordering::Acquire)
                    || COLOR_PICKER_DRAG_ACTIVE.load(Ordering::Acquire)
                {
                    state.active_finger = None;
                    state.pressed = false;
                    state.dragging = false;
                    state.pulling_refresh = false;
                    state.velocity_y = 0.0;
                } else {
                    let pos = *position;
                    let total_dx = (pos.x - state.press_pos.x).abs();
                    let total_dy = (pos.y - state.press_pos.y).abs();
                    let v_slop = if cfg!(any(target_os = "android", target_os = "ios")) {
                        7.0
                    } else {
                        8.0
                    };
                    if !state.dragging && total_dx >= 5.0 && total_dx >= total_dy * 0.9 {
                        state.active_finger = None;
                        state.pressed = false;
                        state.pulling_refresh = false;
                        state.velocity_y = 0.0;
                    } else if state.dragging || (total_dy >= v_slop && total_dy >= total_dx * 1.15)
                    {
                        let was_dragging = state.dragging;
                        state.dragging = true;
                        set_touch_scroll_active(true);
                        if cfg!(any(target_os = "android", target_os = "ios")) {
                            crate::shaders::notify_touch_scroll_activity();
                        }
                        let dy = pos.y - state.last_y;
                        state.last_y = pos.y;
                        let now = Instant::now();
                        if let Some(prev) = state.last_move_at {
                            let dt = now.duration_since(prev).as_secs_f32();
                            if (0.002..=0.12).contains(&dt) {
                                let inst_vel = (dy / dt).clamp(-5000.0, 5000.0);
                                state.velocity_y = state.velocity_y * 0.55 + inst_vel * 0.45;
                            } else if dt > 0.12 {
                                state.velocity_y = 0.0;
                            }
                        }
                        state.last_move_at = Some(now);
                        if !was_dragging && let Some(child_tree) = tree.children.first_mut() {
                            let release_ev =
                                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                            self.content.as_widget_mut().update(
                                child_tree,
                                &release_ev,
                                layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                            let lost_ev = Event::Touch(iced::touch::Event::FingerLost {
                                id: iced::touch::Finger(0),
                                position: pos,
                            });
                            self.content.as_widget_mut().update(
                                child_tree,
                                &lost_ev,
                                layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                        }
                        if let Some(pr) = self.pull_refresh
                            && (state.pulling_refresh || (pr.at_top && dy > 0.0))
                        {
                            if dy < 0.0 && pr.pull_offset <= 0.5 {
                                state.pulling_refresh = false;
                            } else {
                                state.pulling_refresh = true;
                                state.velocity_y = 0.0;
                                if dy.abs() > 0.01 {
                                    shell.publish(Message::PullRefreshDragDelta(dy));
                                }
                                shell.capture_event();
                                shell.request_redraw();
                                return;
                            }
                        }
                        if dy.abs() > 0.01
                            && let Some(child_tree) = tree.children.first_mut()
                        {
                            let scroll_ev = Event::Mouse(mouse::Event::WheelScrolled {
                                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: dy },
                            });
                            let clamped_cursor = mouse::Cursor::Available(Point::new(
                                pos.x.clamp(
                                    bounds.x + 1.0,
                                    (bounds.x + bounds.width - 1.0).max(bounds.x + 1.0),
                                ),
                                pos.y.clamp(
                                    bounds.y + 1.0,
                                    (bounds.y + bounds.height - 1.0).max(bounds.y + 1.0),
                                ),
                            ));
                            forward_update_gating_page_scroll(
                                &mut self.content,
                                child_tree,
                                &scroll_ev,
                                layout,
                                clamped_cursor,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                                state,
                                ctx,
                            );
                        }
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                }
            }
            Event::Touch(
                iced::touch::Event::FingerLifted { id, .. }
                | iced::touch::Event::FingerLost { id, .. },
            ) if state.active_finger == Some(*id)
                || (state.pressed && state.active_finger.is_none()) =>
            {
                state.last_touch_at = Some(Instant::now());
                state.active_finger = None;
                state.pressed = false;
                let was_pull = state.pulling_refresh;
                state.pulling_refresh = false;
                if was_pull {
                    state.dragging = false;
                    state.velocity_y = 0.0;
                    state.last_fling_at = None;
                    set_touch_scroll_active(false);
                    shell.publish(Message::PullRefreshRelease);
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
                if state.dragging {
                    state.dragging = false;
                    let (min_vel, max_idle_ms) = if cfg!(target_os = "ios") {
                        (45.0, 120)
                    } else {
                        (60.0, 90)
                    };
                    let keep_fling = state.velocity_y.abs() >= min_vel
                        && state
                            .last_move_at
                            .is_some_and(|t| t.elapsed().as_millis() < max_idle_ms);
                    if keep_fling {
                        state.last_fling_at = Some(Instant::now());
                        set_touch_scroll_active(true);
                    } else {
                        state.velocity_y = 0.0;
                        state.last_fling_at = None;
                        set_touch_scroll_active(false);
                        state.flush_pending_page_scroll(ctx, shell);
                    }
                    if let Some(child_tree) = tree.children.first_mut() {
                        let release_ev =
                            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                        forward_update_gating_page_scroll(
                            &mut self.content,
                            child_tree,
                            &release_ev,
                            layout,
                            mouse::Cursor::Unavailable,
                            renderer,
                            clipboard,
                            shell,
                            viewport,
                            state,
                            ctx,
                        );
                    }
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
            }
            _ => {
                if state.pressed && super::should_abort_orphaned_drag(state.press_epoch, event) {
                    let was_pull = state.pulling_refresh;
                    state.active_finger = None;
                    state.pressed = false;
                    state.dragging = false;
                    state.pulling_refresh = false;
                    state.velocity_y = 0.0;
                    state.last_fling_at = None;
                    set_touch_scroll_active(false);
                    if was_pull {
                        shell.publish(Message::PullRefreshRelease);
                        shell.request_redraw();
                    } else {
                        state.flush_pending_page_scroll(ctx, shell);
                    }
                }
            }
        }

        if let Some(child_tree) = tree.children.first_mut() {
            forward_update_gating_page_scroll(
                &mut self.content,
                child_tree,
                event,
                layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
                state,
                ctx,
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
        if let Some(child_tree) = tree.children.first() {
            let state = tree.state.downcast_ref::<VerticalDragScrollState>();
            if state.dragging {
                return mouse::Interaction::Grabbing;
            }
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
        style: &renderer::Style,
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

/// Port of KMP `QueueScrollLock.kt`: scrolling up past the current-track / "Continue Playing"
/// anchor pauses cleanly at `lock_y` so previously played songs / history do not fly into view
/// unintentionally; a second deliberate push (or sustained push) releases the lock until the user
/// scrolls back down past `lock_y`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScrollLockAction {
    PassThrough,
    Swallow,
    ClampTo(f32),
}

#[derive(Debug, Clone)]
pub(crate) struct QueueScrollLockState {
    pub released: bool,
    pub at_lock: bool,
    pub last_lock_y: f32,
    pub last_wheel_ms: Option<u128>,
    pub fresh_pressure: f32,
    pub fresh_stream: bool,
    pub total_pressure: f32,
    pub at_lock_since_ms: Option<u128>,
}

impl Default for QueueScrollLockState {
    fn default() -> Self {
        Self {
            released: false,
            at_lock: false,
            last_lock_y: -1.0,
            last_wheel_ms: None,
            fresh_pressure: 0.0,
            fresh_stream: false,
            total_pressure: 0.0,
            at_lock_since_ms: None,
        }
    }
}

impl QueueScrollLockState {
    const STREAM_GAP_MS: u128 = 250;
    const RELEASE_AMOUNT: f32 = 0.75;
    const HARD_PUSH_AMOUNT: f32 = 12.0;
    const HARD_PUSH_MS: u128 = 1_500;

    fn mark_at_lock(&mut self, now_ms: u128) {
        if self.at_lock {
            return;
        }
        self.at_lock = true;
        self.at_lock_since_ms = Some(now_ms);
        self.fresh_stream = false;
        self.fresh_pressure = 0.0;
        self.total_pressure = 0.0;
    }

    pub(crate) fn on_new_drag_press(&mut self) {
        if self.at_lock {
            self.fresh_stream = true;
            self.fresh_pressure = 0.0;
        }
    }

    pub(crate) fn step(
        &mut self,
        current_scroll_y: f32,
        lock_y: f32,
        available_px: f32,
        notch: f32,
        now_ms: u128,
    ) -> ScrollLockAction {
        if (lock_y - self.last_lock_y).abs() > 1.0 {
            self.last_lock_y = lock_y;
            self.released = false;
            self.at_lock = false;
            self.fresh_stream = false;
            self.fresh_pressure = 0.0;
            self.total_pressure = 0.0;
            self.at_lock_since_ms = None;
        }
        if lock_y <= 0.5 || available_px.abs() < 0.001 {
            return ScrollLockAction::PassThrough;
        }
        if available_px < 0.0 {
            // Scrolling down into Up Next: once past the lock anchor again, re-arm the lock.
            if current_scroll_y > lock_y + 0.5 || (current_scroll_y - available_px) > lock_y + 0.5 {
                self.released = false;
                self.at_lock = false;
                self.fresh_stream = false;
                self.fresh_pressure = 0.0;
                self.total_pressure = 0.0;
                self.at_lock_since_ms = None;
            }
            return ScrollLockAction::PassThrough;
        }
        if self.released || current_scroll_y < lock_y - 1.5 {
            return ScrollLockAction::PassThrough;
        }

        let distance = (current_scroll_y - lock_y).max(0.0);
        let gap_ms = self
            .last_wheel_ms
            .map_or(u128::MAX, |prev| now_ms.saturating_sub(prev));
        self.last_wheel_ms = Some(now_ms);

        if distance <= 1.0 {
            if !self.at_lock {
                self.mark_at_lock(now_ms);
                return ScrollLockAction::Swallow;
            }
            if gap_ms > Self::STREAM_GAP_MS {
                self.fresh_stream = true;
                self.fresh_pressure = 0.0;
            }
            self.total_pressure += notch;
            if self.fresh_stream {
                self.fresh_pressure += notch;
            }
            let pushed_long = self.total_pressure >= Self::HARD_PUSH_AMOUNT
                && self
                    .at_lock_since_ms
                    .is_some_and(|s| now_ms.saturating_sub(s) >= Self::HARD_PUSH_MS);
            if self.fresh_pressure >= Self::RELEASE_AMOUNT || pushed_long {
                self.released = true;
                self.at_lock = false;
                ScrollLockAction::PassThrough
            } else {
                ScrollLockAction::Swallow
            }
        } else if available_px > distance {
            self.mark_at_lock(now_ms);
            ScrollLockAction::ClampTo(distance)
        } else {
            ScrollLockAction::PassThrough
        }
    }
}

struct QueueScrollLockWidgetState {
    lock: QueueScrollLockState,
    origin: Instant,
    virtual_scroll_y: f32,
    last_prop_scroll_y: f32,
}

impl Default for QueueScrollLockWidgetState {
    fn default() -> Self {
        Self {
            lock: QueueScrollLockState::default(),
            origin: Instant::now(),
            virtual_scroll_y: 0.0,
            last_prop_scroll_y: -1.0,
        }
    }
}

struct QueueScrollLockWidget<'a, Message> {
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
    current_scroll_y: f32,
    lock_y: f32,
}

pub(crate) fn queue_scroll_lock_scrollable<'a>(
    scroller: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
    current_scroll_y: f32,
    lock_y: f32,
) -> Element<'a, Message, iced::Theme, iced::Renderer> {
    Element::new(QueueScrollLockWidget {
        content: scroller.into(),
        current_scroll_y: current_scroll_y.max(0.0),
        lock_y: lock_y.max(0.0),
    })
}

impl Widget<Message, iced::Theme, iced::Renderer> for QueueScrollLockWidget<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<QueueScrollLockWidgetState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(QueueScrollLockWidgetState {
            virtual_scroll_y: self.current_scroll_y,
            last_prop_scroll_y: self.current_scroll_y,
            ..QueueScrollLockWidgetState::default()
        })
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
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<QueueScrollLockWidgetState>();
        if (self.current_scroll_y - state.last_prop_scroll_y).abs() > 0.25 {
            state.virtual_scroll_y = self.current_scroll_y;
            state.last_prop_scroll_y = self.current_scroll_y;
        }

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if cursor.is_over(bounds) {
                    state.lock.on_new_drag_press();
                }
            }
            Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                if bounds.contains(*position) {
                    state.lock.on_new_drag_press();
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                const WHEEL_LINE_PX: f32 = 60.0;
                let (available_px, notch) = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => (*y * WHEEL_LINE_PX, y.abs()),
                    mouse::ScrollDelta::Pixels { y, .. } => (*y, y.abs() / WHEEL_LINE_PX),
                };
                let now_ms = state.origin.elapsed().as_millis();
                let eff_scroll_y = state.virtual_scroll_y;
                match state
                    .lock
                    .step(eff_scroll_y, self.lock_y, available_px, notch, now_ms)
                {
                    ScrollLockAction::PassThrough => {
                        state.virtual_scroll_y = (eff_scroll_y - available_px).max(0.0);
                    }
                    ScrollLockAction::Swallow => {
                        shell.capture_event();
                        return;
                    }
                    ScrollLockAction::ClampTo(dist) => {
                        state.virtual_scroll_y = self.lock_y;
                        if dist > 0.05
                            && let Some(child_tree) = tree.children.first_mut()
                        {
                            let clamped_ev = Event::Mouse(mouse::Event::WheelScrolled {
                                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: dist },
                            });
                            self.content.as_widget_mut().update(
                                child_tree,
                                &clamped_ev,
                                layout,
                                cursor,
                                renderer,
                                clipboard,
                                shell,
                                viewport,
                            );
                        }
                        shell.capture_event();
                        return;
                    }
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
        style: &renderer::Style,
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

fn view_library_sync_banner<'a>(app: &'a RecordLabsApp) -> Option<Element<'a, Message>> {
    let (msg, at) = app.library_sync_banner.as_ref()?;
    let e = at.elapsed().as_secs_f32();
    let alpha = if e >= 3.5 {
        return None;
    } else if e >= 3.15 {
        (1.0 - (e - 3.15) / 0.35).clamp(0.0, 1.0)
    } else {
        (e / 0.20).clamp(0.0, 1.0)
    };
    if alpha <= 0.01 {
        return None;
    }
    Some(
        container(
            row![
                icon_svg(Icon::Sync, 14.0, Color::from_rgba(0.55, 0.88, 0.72, alpha)),
                text(msg.clone())
                    .font(FONT_MEDIUM)
                    .size(12.5)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.92 * alpha)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([7, 14])
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                0.11,
                0.13,
                0.16,
                0.86 * alpha,
            ))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.14 * alpha),
                width: 1.0,
                radius: Radius::from(16.0),
            },
            ..Default::default()
        })
        .into(),
    )
}

fn matches_library_filter(t: &Track, q_lower: &str) -> bool {
    t.title.to_lowercase().contains(q_lower)
        || t.artist.to_lowercase().contains(q_lower)
        || t.album.to_lowercase().contains(q_lower)
}

/// Unified deduplicated Library > Songs collection (`LibrarySearch` parity).
pub(crate) fn collect_library_songs(
    liked: &[Track],
    local: &[Track],
    history: &[Track],
    playlists: &[rl_store::library::WindowsPlaylist],
    query: Option<&str>,
) -> Vec<Track> {
    let mut seen = std::collections::HashSet::<String>::new();
    let mut out = Vec::new();
    let q_low = query.map(str::to_lowercase);
    let playlist_tracks = playlists.iter().flat_map(|p| p.tracks.iter());
    for track in liked
        .iter()
        .chain(local.iter())
        .chain(history.iter())
        .chain(playlist_tracks)
    {
        if !seen.insert(track.id.clone()) {
            continue;
        }
        if let Some(ref q) = q_low
            && !matches_library_filter(track, q)
        {
            continue;
        }
        out.push(track.clone());
        if q_low.is_none() && out.len() >= 80 {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Shared Compact Track Row (`52x52` cover + Title/Explicit + Artist/Dur + Single `⋮` Menu)
// ---------------------------------------------------------------------------

fn compact_track_row<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    queue_context: Vec<Track>,
    index: usize,
) -> Element<'a, Message> {
    track_row_with_swipe_inner(
        app,
        track,
        Message::PlayQueueList(queue_context, index),
        true,
        true,
    )
}

fn compact_track_row_with_art_enqueue<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    queue_context: std::sync::Arc<[Track]>,
    index: usize,
    enqueue_art: bool,
) -> Element<'a, Message> {
    track_row_with_swipe_inner(
        app,
        track,
        Message::PlaySharedQueueList(queue_context, index),
        true,
        enqueue_art,
    )
}

fn track_row_with_swipe<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    queue_context: Vec<Track>,
    index: usize,
    swipeable: bool,
) -> Element<'a, Message> {
    track_row_with_swipe_inner(
        app,
        track,
        Message::PlayQueueList(queue_context, index),
        swipeable,
        true,
    )
}

fn track_row_with_swipe_inner<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    play_msg: Message,
    swipeable: bool,
    enqueue_art: bool,
) -> Element<'a, Message> {
    track_row_with_swipe_sized(app, track, play_msg, swipeable, enqueue_art, None)
}

fn track_row_with_swipe_sized<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    play_msg: Message,
    swipeable: bool,
    enqueue_art: bool,
    row_width_hint: Option<f32>,
) -> Element<'a, Message> {
    let is_current = app.current_track.as_ref().map(|t| t.id.as_str()) == Some(&track.id);
    let art = super::chrome::artwork_box_deferred(
        app,
        track.artwork_url.as_deref(),
        50.0,
        8.0,
        Icon::AudioFile,
        enqueue_art,
    );
    let liked = app.is_liked(&track.id);

    let dur = if track.duration_ms > 0 {
        format!(" · {}", format_duration(track.duration_ms))
    } else {
        String::new()
    };

    let row_w = row_width_hint.unwrap_or_else(|| browse_avail_width(app));
    let avail_text_w = (row_w - 132.0 - if liked { 18.0 } else { 0.0 }).max(110.0);
    let title_cols = ((avail_text_w / 7.8).floor() as usize).clamp(14, 48);
    let sub_cols = ((avail_text_w / 6.7).floor() as usize).clamp(16, 56);
    let dur_cols = display_cols(&dur);
    let artist_cols = if dur_cols > 0 && sub_cols > dur_cols + 6 {
        sub_cols - dur_cols
    } else {
        sub_cols
    };
    let artist_display = clip_display_cols(&track.artist, artist_cols);

    let sub_color = if is_current {
        BLUE_ACCENT
    } else {
        TEXT_SECONDARY
    };
    let mut sub_row = Row::new().align_y(Alignment::Center);
    sub_row = sub_row.push(clickable_artist_text(
        artist_display,
        Some(track.clone()),
        12.0,
        sub_color,
    ));
    if !dur.is_empty() && sub_cols > dur_cols + 6 {
        sub_row = sub_row.push(
            text(dur)
                .font(FONT_REGULAR)
                .size(12)
                .wrapping(text::Wrapping::None)
                .color(sub_color),
        );
    }

    let play_btn = button(
        row![
            art,
            column![title_with_explicit(&track, 14.0, Some(title_cols)), sub_row]
                .spacing(2)
                .width(Length::Fill),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding([6, 8])
    .width(Length::Fill)
    .style(move |_, s| theme::row_btn_style(is_current, s))
    .on_press(play_msg);

    let mut trail = Row::new().spacing(4).align_y(Alignment::Center);
    if liked {
        trail = trail.push(icon_svg(Icon::FavoriteFilled, 14.0, LIKE_RED));
    }
    trail = trail.push(
        button(icon_svg(Icon::MoreVert, 18.0, TEXT_SECONDARY))
            .padding(8)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::OpenContextMenuAtPointer(ActiveModal::TrackMenu(
                track.clone(),
            ))),
    );

    let row_el = row![play_btn, trail].spacing(4).align_y(Alignment::Center);
    if swipeable {
        let menu_modal = ActiveModal::TrackMenu(track.clone());
        let swiped = swipe_play_next(
            row_el,
            app.effective_accent(),
            true,
            Message::EnqueueNext(track),
        )
        .on_more(Message::OpenContextMenuAtPointer(menu_modal.clone()));
        right_click_menu(swiped, menu_modal)
    } else {
        right_click_menu(row_el, ActiveModal::TrackMenu(track))
    }
}

const LONG_PRESS_DURATION: Duration = Duration::from_millis(480);
const LONG_PRESS_SLOP_DP: f32 = 8.0;
const LONG_PRESS_MOUSE_SUPPRESS: Duration = Duration::from_millis(150);

fn context_menu_touch_hit(bounds: Rectangle, viewport: &Rectangle, layout_pos: Point) -> bool {
    bounds.contains(layout_pos) && viewport.contains(layout_pos)
}

#[derive(Default)]
struct ContextMenuTriggerState {
    finger: Option<iced::touch::Finger>,
    mouse_down: bool,
    press_win_pos: Point,
    press_at: Option<Instant>,
    triggered: bool,
    suppress_mouse_until: Option<Instant>,
}

struct ContextMenuTrigger<'a> {
    content: Element<'a, Message>,
    modal: ActiveModal,
    allow_left_mouse_hold: bool,
}

impl Widget<Message, iced::Theme, iced::Renderer> for ContextMenuTrigger<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ContextMenuTriggerState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ContextMenuTriggerState::default())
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
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<ContextMenuTriggerState>();

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if let Some(layout_pos) = cursor.position()
                    && context_menu_touch_hit(bounds, viewport, layout_pos)
                {
                    let win_pos = super::latest_global_cursor().unwrap_or(layout_pos);
                    state.finger = None;
                    state.mouse_down = false;
                    state.press_at = None;
                    state.triggered = false;
                    shell.publish(Message::OpenContextMenuAt(win_pos, self.modal.clone()));
                    shell.capture_event();
                    shell.request_redraw();
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if self.allow_left_mouse_hold
                    && let Some(layout_pos) = cursor.position()
                    && context_menu_touch_hit(bounds, viewport, layout_pos)
                {
                    let win_pos = super::latest_global_cursor().unwrap_or(layout_pos);
                    let now = Instant::now();
                    state.finger = None;
                    state.mouse_down = true;
                    state.press_win_pos = win_pos;
                    state.press_at = Some(now);
                    state.triggered = false;
                    shell.request_redraw_at(now + LONG_PRESS_DURATION);
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if state.mouse_down {
                    let dist = (position.x - state.press_win_pos.x)
                        .hypot(position.y - state.press_win_pos.y);
                    if dist > LONG_PRESS_SLOP_DP {
                        state.mouse_down = false;
                        state.press_at = None;
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_mouse_triggered = state.mouse_down && state.triggered;
                state.mouse_down = false;
                if was_mouse_triggered {
                    state.press_at = None;
                    state.triggered = false;
                    state.suppress_mouse_until = None;
                    shell.capture_event();
                    return;
                }
                if state.finger.is_none() {
                    state.press_at = None;
                    state.triggered = false;
                }
                if state
                    .suppress_mouse_until
                    .is_some_and(|until| Instant::now() < until)
                {
                    state.suppress_mouse_until = None;
                    shell.capture_event();
                    return;
                }
            }
            Event::Touch(iced::touch::Event::FingerPressed { id, position }) => {
                let layout_pos = cursor.position().unwrap_or(*position);
                if context_menu_touch_hit(bounds, viewport, layout_pos)
                    && !HORIZONTAL_DRAG_ACTIVE.load(Ordering::Acquire)
                    && !COLOR_PICKER_DRAG_ACTIVE.load(Ordering::Acquire)
                    && !is_touch_scroll_active()
                {
                    let now = Instant::now();
                    state.finger = Some(*id);
                    state.press_win_pos = *position;
                    state.press_at = Some(now);
                    state.triggered = false;
                    shell.request_redraw_at(now + LONG_PRESS_DURATION);
                }
            }
            Event::Touch(iced::touch::Event::FingerMoved { id, position }) => {
                if state.finger == Some(*id) {
                    let dx = (position.x - state.press_win_pos.x).abs();
                    let dy = (position.y - state.press_win_pos.y).abs();
                    let dist = dx.hypot(dy);
                    if dx >= 5.0
                        || dy >= 6.0
                        || dist > LONG_PRESS_SLOP_DP
                        || HORIZONTAL_DRAG_ACTIVE.load(Ordering::Acquire)
                        || COLOR_PICKER_DRAG_ACTIVE.load(Ordering::Acquire)
                        || is_touch_scroll_active()
                    {
                        state.finger = None;
                        state.press_at = None;
                    }
                }
            }
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if let Some(at) = state.press_at
                    && !state.triggered
                {
                    if HORIZONTAL_DRAG_ACTIVE.load(Ordering::Acquire)
                        || COLOR_PICKER_DRAG_ACTIVE.load(Ordering::Acquire)
                        || is_touch_scroll_active()
                    {
                        state.press_at = None;
                        state.finger = None;
                        state.mouse_down = false;
                    } else if now.duration_since(at) >= LONG_PRESS_DURATION {
                        state.press_at = None;
                        state.triggered = true;
                        let is_mouse = state.mouse_down && state.finger.is_none();
                        if !is_mouse {
                            state.suppress_mouse_until = Some(*now + LONG_PRESS_MOUSE_SUPPRESS);
                        }
                        let pos = state.press_win_pos;
                        if let Some(child_tree) = tree.children.first_mut() {
                            let mut discard = Vec::new();
                            let mut cancel_shell = Shell::new(&mut discard);
                            if !is_mouse {
                                let lost_ev = Event::Touch(iced::touch::Event::FingerLost {
                                    id: state.finger.unwrap_or(iced::touch::Finger(0)),
                                    position: pos,
                                });
                                self.content.as_widget_mut().update(
                                    child_tree,
                                    &lost_ev,
                                    layout,
                                    mouse::Cursor::Unavailable,
                                    renderer,
                                    clipboard,
                                    &mut cancel_shell,
                                    viewport,
                                );
                            }
                            let rel_ev =
                                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
                            self.content.as_widget_mut().update(
                                child_tree,
                                &rel_ev,
                                layout,
                                mouse::Cursor::Unavailable,
                                renderer,
                                clipboard,
                                &mut cancel_shell,
                                viewport,
                            );
                        }
                        rl_platform::haptics::trigger_haptic(
                            rl_platform::haptics::HapticEffect::MediumTap,
                        );
                        shell.publish(Message::OpenContextMenuAt(pos, self.modal.clone()));
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    } else {
                        shell.request_redraw_at(at + LONG_PRESS_DURATION);
                    }
                }
            }
            Event::Touch(iced::touch::Event::FingerLifted { id, .. }) => {
                if state.finger == Some(*id) {
                    let was_triggered = state.triggered;
                    state.finger = None;
                    state.press_at = None;
                    state.triggered = false;
                    if was_triggered {
                        state.suppress_mouse_until =
                            Some(Instant::now() + LONG_PRESS_MOUSE_SUPPRESS);
                        shell.capture_event();
                        return;
                    }
                }
            }
            Event::Touch(iced::touch::Event::FingerLost { id, .. }) => {
                if state.finger == Some(*id) || id.0 == 0 {
                    state.finger = None;
                    state.press_at = None;
                    state.triggered = false;
                }
            }
            Event::Window(iced::window::Event::Unfocused) => {
                state.finger = None;
                state.mouse_down = false;
                state.press_at = None;
                state.triggered = false;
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
        if let Some(child_tree) = tree.children.first() {
            self.content
                .as_widget()
                .mouse_interaction(child_tree, layout, cursor, viewport, renderer)
        } else {
            mouse::Interaction::default()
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
        tree.children.first_mut().and_then(|child_tree| {
            self.content.as_widget_mut().overlay(
                child_tree,
                layout,
                renderer,
                viewport,
                translation,
            )
        })
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if !intersects_viewport(layout.bounds(), viewport) {
            return;
        }
        if let Some(child_tree) = tree.children.first() {
            self.content
                .as_widget()
                .draw(child_tree, renderer, theme, style, layout, cursor, viewport);
        }
    }
}

pub(crate) fn right_click_menu<'a>(
    el: impl Into<Element<'a, Message>>,
    modal: ActiveModal,
) -> Element<'a, Message> {
    Element::new(ContextMenuTrigger {
        content: el.into(),
        modal,
        allow_left_mouse_hold: false,
    })
}

pub(crate) fn long_press_context_menu<'a>(
    el: impl Into<Element<'a, Message>>,
    modal: ActiveModal,
) -> Element<'a, Message> {
    Element::new(ContextMenuTrigger {
        content: el.into(),
        modal,
        allow_left_mouse_hold: true,
    })
}

fn home_item_context_modal(item: &HomeItem) -> Option<ActiveModal> {
    if let Some(ref tr) = item.track {
        Some(ActiveModal::TrackMenu(tr.clone()))
    } else if let Some(ref bid) = item.browse_id {
        let kind = item
            .kind
            .clone()
            .unwrap_or_else(|| catalog_kind_for(Some(bid), None, || "playlist".to_string()));
        Some(ActiveModal::CollectionPageMenu {
            browse_id: bid.clone(),
            title: item.title.clone(),
            subtitle: item.subtitle.clone(),
            kind,
            artwork_url: item.artwork_url.clone(),
            tracks: std::sync::Arc::from([]),
        })
    } else {
        None
    }
}

pub(crate) fn adaptive_card_width(avail_w: f32, min_w: f32, max_w: f32, _gap: f32) -> f32 {
    (avail_w / 7.2).clamp(min_w, max_w).round()
}

pub(crate) fn adaptive_panel_width(avail_w: f32, base_w: f32, gap: f32) -> f32 {
    let min_w = (base_w * 0.85).max(280.0);
    let max_w = base_w * 2.2;
    if avail_w < 1100.0 {
        return (avail_w - 24.0).clamp(min_w, base_w);
    }
    let cols = ((avail_w - gap) / (base_w + gap)).floor().max(1.0);
    ((avail_w - cols * gap) / (cols + 0.5))
        .clamp(min_w, max_w)
        .round()
}

fn browse_avail_width(app: &RecordLabsApp) -> f32 {
    if app.is_compact_layout() {
        return (app.window_size.width - 20.0).max(280.0);
    }
    let right_q = app.queue_panel_width.clamp(260.0, 368.0)
        * super::lyrics_canvas::ease_out_cubic(app.global_queue_anim.clamp(0.0, 1.0));
    (app.window_size.width - 76.0 - right_q - 24.0).max(520.0)
}

pub(crate) fn browse_list_panel_avail_width(app: &RecordLabsApp) -> f32 {
    if app.is_compact_layout() {
        return (app.window_size.width - 20.0).max(280.0);
    }
    let right_q = app.queue_panel_width.clamp(260.0, 368.0);
    (app.window_size.width - 76.0 - right_q - 24.0).max(520.0)
}

struct ArtistBannerCanvas {
    handle: iced_image::Handle,
    img_w: u32,
    img_h: u32,
}

impl canvas::Program<Message> for ArtistBannerCanvas {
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
        let iw = self.img_w.max(1) as f32;
        let ih = self.img_h.max(1) as f32;
        let scale = (bounds.width / iw).max(bounds.height / ih);
        let dw = iw * scale;
        let dh = ih * scale;
        let dx = (bounds.width - dw) * 0.5;
        let dy = ((bounds.height - dh) * 0.25).clamp((bounds.height - dh).min(0.0), 0.0);
        frame.draw_image(
            Rectangle::new(Point::new(dx, dy), Size::new(dw, dh)),
            canvas::Image::new(self.handle.clone()).filter_method(FilterMethod::Linear),
        );
        vec![frame.into_geometry()]
    }
}

pub(crate) fn fit_artist_logo_size(w: u32, h: u32, compact: bool) -> (f32, f32) {
    let (max_w, max_h) = if compact {
        (320.0_f32, 84.0_f32)
    } else {
        (560.0_f32, 128.0_f32)
    };
    let nw = (w.max(1)) as f32;
    let nh = (h.max(1)) as f32;
    let scale = (max_w / nw).min(max_h / nh);
    ((nw * scale).round(), (nh * scale).round())
}

// ---------------------------------------------------------------------------
// 1. HOME (`HomeMoodFilters` + `SpeedDialSection` + `HomeShelfSection`)
// ---------------------------------------------------------------------------

pub(crate) fn home_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("rl-home-page-scroll")
}

pub fn view_home(app: &RecordLabsApp) -> Element<'_, Message> {
    view_home_with_window(app, None)
}

pub(crate) fn view_home_with_window(
    app: &RecordLabsApp,
    frozen_scroll_y: Option<f32>,
) -> Element<'_, Message> {
    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let compact = app.is_compact_layout();
    let top_pad = (if app.home_feed.chips.is_empty() {
        82.0
    } else {
        80.0
    }) + safe_top;
    let h_pad = if compact { 10.0 } else { 14.0 };
    let win_h = app.window_size.height.max(640.0);
    let frozen_bounds = frozen_scroll_y.map(|sy| (sy - 300.0, sy + win_h + 300.0));
    let mut col =
        Column::new()
            .spacing(18)
            .width(Length::Fill)
            .padding(if frozen_scroll_y.is_some() {
                theme::pad4(0.0, h_pad + safe_right, 0.0, h_pad + safe_left)
            } else {
                theme::pad4(
                    top_pad,
                    h_pad + safe_right,
                    (if compact { 172.0 } else { 112.0 }) + safe_bar_bottom,
                    h_pad + safe_left,
                )
            });
    let mut cur_y = top_pad;
    let mut skipped_top = true;
    let mut top_space = 0.0_f32;
    let mut include_block = |est_h: f32| -> (bool, f32) {
        let start_y = cur_y;
        let keep = match frozen_bounds {
            Some((k_top, k_bot)) => start_y + est_h >= k_top && start_y <= k_bot,
            None => true,
        };
        if keep && skipped_top {
            top_space = start_y;
            skipped_top = false;
        }
        cur_y += est_h + 18.0;
        (keep, start_y)
    };

    // Mood filter chips (KMP has NO "All" chip; clicking active chip deselects)
    if !app.home_feed.chips.is_empty() && include_block(40.0).0 {
        let mut chips = Row::new().spacing(8);
        for chip in &app.home_feed.chips {
            let active = app.active_home_chip.as_deref() == Some(&chip.params);
            let params = chip.params.clone();
            let btn = button(text(chip.title.clone()).font(FONT_MEDIUM).size(13))
                .padding([8, 16])
                .style(move |_, s| theme::liquid_glass_chip_style(active, 22.0, s))
                .on_press(Message::SelectHomeChip(Some(params)));
            chips = chips.push(btn);
        }
        col = col.push(viewport_cull(horizontal_drag_scrollable(
            container(chips).padding(theme::pad4(4.0, 4.0, 6.0, 4.0)),
        )));
    }

    if app.active_home_chip.is_none()
        && let Some(banner) = super::views_recap::view_home_recap_banner(app)
        && include_block(if compact { 124.0 } else { 88.0 }).0
    {
        col = col.push(viewport_cull(banner));
    }

    // Speed Dial (`SpeedDial.kt`, hidden while a mood chip is selected just like KMP)
    if app.active_home_chip.is_none() && include_block(if compact { 424.0 } else { 544.0 }).0 {
        col = col.push(viewport_cull(view_speed_dial(app)));
    }

    if app.home_feed.shelves.is_empty() {
        let msg = if app.home_loading {
            "Loading YouTube Music home shelves…"
        } else {
            "No home feed loaded yet. Press Refresh to try again."
        };
        col = col.push(
            container(
                row![
                    text(msg).font(FONT_REGULAR).size(14).color(TEXT_SECONDARY),
                    Space::new().width(Length::Fill).height(1),
                    button(text("Refresh").font(FONT_MEDIUM).size(13))
                        .padding([7, 14])
                        .style(|_, s| theme::glass_pill_btn(false, None, s))
                        .on_press(Message::RefreshHome),
                ]
                .align_y(Alignment::Center),
            )
            .padding(16)
            .width(Length::Fill)
            .style(theme::card_style),
        );
    } else {
        let vis_scroll_y = frozen_scroll_y.unwrap_or(app.page_scroll_y);
        let vis_top = vis_scroll_y - 400.0;
        let vis_bot = vis_scroll_y + win_h + 700.0;
        for (visible_pos, (shelf_idx, shelf)) in app
            .home_feed
            .shelves
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.title.trim().eq_ignore_ascii_case("Speed dial"))
            .enumerate()
        {
            let est_h = match shelf.layout {
                HomeShelfLayout::Cards => {
                    if compact {
                        250.0
                    } else {
                        300.0
                    }
                }
                HomeShelfLayout::List => 310.0,
            };
            let (keep, est_y) = include_block(est_h);
            if !keep {
                continue;
            }
            let enqueue_art = frozen_scroll_y.is_none()
                && (visible_pos < 3 || (est_y + est_h >= vis_top && est_y <= vis_bot));
            col = col.push(viewport_cull(view_home_shelf(
                app,
                shelf_idx,
                shelf,
                enqueue_art,
            )));
        }
        if frozen_scroll_y.is_none() && app.home_feed.continuation.is_some() {
            col = col.push(
                container(
                    button(
                        text(if app.home_loading {
                            "Loading more…"
                        } else {
                            "Load more"
                        })
                        .font(FONT_MEDIUM)
                        .size(13),
                    )
                    .padding([10, 22])
                    .style(|_, s| theme::glass_pill_btn(false, None, s))
                    .on_press(Message::LoadMoreHome),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
            );
        }
    }

    if let Some(sy) = frozen_scroll_y {
        let offset_y = if skipped_top { 0.0 } else { top_space - sy };
        return Element::new(StaticOffsetY {
            offset_y,
            content: col.into(),
        });
    }

    let pull_cfg = matches!(
        app.route,
        Route::Home
            | Route::LibraryRoot
            | Route::Library(_)
            | Route::LibraryCategory(_)
            | Route::PlaylistDetail(_)
            | Route::Catalog { .. }
    )
    .then_some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = (if app.is_compact_layout() { 72.0 } else { 80.0 }) + safe_top;
    let scroller = scrollable(col)
        .id(home_scroll_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(theme::page_scrollbar_direction())
        .style(theme::page_scrollbar_style)
        .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y));

    if pull_cfg.is_some() {
        stack![
            vertical_drag_scrollable(scroller, pull_cfg),
            view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        vertical_drag_scrollable(scroller, None)
    }
}

fn dice_tile_svg_handle() -> &'static iced::widget::svg::Handle {
    static HANDLE: std::sync::OnceLock<iced::widget::svg::Handle> = std::sync::OnceLock::new();
    HANDLE.get_or_init(|| {
        iced::widget::svg::Handle::from_memory(
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><clipPath id="r"><rect width="100" height="100" rx="10" ry="10"/></clipPath></defs><g clip-path="url(#r)"><rect width="100" height="100" fill="#0b0a10"/><circle cx="100" cy="0" r="85.0" fill="rgb(109,42,68)" fill-opacity="0.10"/><circle cx="0" cy="100" r="105.0" fill="rgb(107,103,166)" fill-opacity="0.12"/><circle cx="100" cy="0" r="70.83" fill="rgb(109,42,68)" fill-opacity="0.10"/><circle cx="0" cy="100" r="87.5" fill="rgb(107,103,166)" fill-opacity="0.12"/><circle cx="100" cy="0" r="56.67" fill="rgb(109,42,68)" fill-opacity="0.10"/><circle cx="0" cy="100" r="70.0" fill="rgb(107,103,166)" fill-opacity="0.12"/><circle cx="100" cy="0" r="42.5" fill="rgb(109,42,68)" fill-opacity="0.10"/><circle cx="0" cy="100" r="52.5" fill="rgb(107,103,166)" fill-opacity="0.12"/><circle cx="100" cy="0" r="28.33" fill="rgb(109,42,68)" fill-opacity="0.10"/><circle cx="0" cy="100" r="35.0" fill="rgb(107,103,166)" fill-opacity="0.12"/><circle cx="100" cy="0" r="14.17" fill="rgb(109,42,68)" fill-opacity="0.10"/><circle cx="0" cy="100" r="17.5" fill="rgb(107,103,166)" fill-opacity="0.12"/><circle cx="23" cy="23" r="10" fill="#b9b8e6"/><circle cx="50" cy="50" r="10" fill="#b9b8e6"/><circle cx="77" cy="77" r="10" fill="#b9b8e6"/></g></svg>"##
                as &[u8],
        )
    })
}

fn view_speed_dial(app: &RecordLabsApp) -> Element<'_, Message> {
    let fallback;
    let cells = if !app.speed_dial_cells.is_empty() {
        &app.speed_dial_cells
    } else {
        let snap = app.library.snapshot();
        let most_played = snap.most_played(60, None);
        fallback = build_speed_dial_items_seeded(
            &app.home_feed,
            &snap.pinned,
            &snap.liked,
            &snap.history,
            &most_played,
            app.speed_dial_seed,
        );
        &fallback
    };
    if cells.is_empty() {
        return Space::new().width(0).height(0).into();
    }

    let eyebrow = app
        .account_profile
        .as_ref()
        .map(|p| p.name.to_uppercase())
        .unwrap_or_else(|| "RECORD LABS".into());

    let avatar = artwork_box(
        app,
        app.account_profile
            .as_ref()
            .and_then(|p| p.photo_url.as_deref()),
        42.0,
        999.0,
        Icon::Person,
    );

    let header = row![
        avatar,
        column![
            text(eyebrow)
                .font(FONT_SEMIBOLD)
                .size(11)
                .color(TEXT_TERTIARY),
            text("Speed dial")
                .font(FONT_BOLD)
                .size(22)
                .color(TEXT_PRIMARY),
        ]
        .spacing(1)
        .width(Length::Fill),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    // KMP `SpeedDialSection`: adaptive 3x3 square artwork tiles (`160..240` px desktop, 3-up in compact portrait)
    let compact = app.is_compact_layout();
    let gap = if compact { 10.0_f32 } else { 12.0_f32 };
    let card_h_pad = if compact { 24.0 } else { 36.0 };
    let avail_w = (browse_avail_width(app) - card_h_pad).max(260.0);
    let tile = if compact {
        ((avail_w - gap * 2.0 - 8.0) / 3.0).clamp(88.0, 128.0)
    } else {
        adaptive_card_width(avail_w, 160.0, 240.0, gap)
    };

    let mut pages_row = Row::new().spacing(gap);
    for (page_idx, page_cells) in cells.chunks(9).enumerate() {
        let mut art_col = Column::new().spacing(gap);
        let mut overlay_col = Column::new().spacing(gap);
        for (r_idx, chunk_row) in page_cells.chunks(3).enumerate() {
            let mut art_row = Row::new().spacing(gap);
            let mut overlay_row = Row::new().spacing(gap);
            for (c_idx, cell) in chunk_row.iter().enumerate() {
                let global_idx = page_idx * 9 + r_idx * 3 + c_idx;
                let is_dice = matches!(cell.entry, super::state::SpeedDialEntry::Dice);
                let art_cell: Element<'_, Message> = if is_dice {
                    iced::widget::svg(dice_tile_svg_handle().clone())
                        .content_fit(iced::ContentFit::Cover)
                        .width(Length::Fixed(tile))
                        .height(Length::Fixed(tile))
                        .into()
                } else {
                    super::chrome::artwork_box_deferred(
                        app,
                        cell.artwork_url.as_deref(),
                        tile,
                        10.0,
                        Icon::AudioFile,
                        page_idx == 0,
                    )
                };
                let overlay_cell: Element<'_, Message> = if is_dice {
                    container(
                        Space::new()
                            .width(Length::Fixed(tile))
                            .height(Length::Fixed(tile)),
                    )
                    .style(|_| container::Style {
                        border: Border {
                            color: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
                            width: 1.0,
                            radius: Radius::from(10.0),
                        },
                        ..Default::default()
                    })
                    .into()
                } else {
                    let short_title = if cell.title.chars().count() > 28 {
                        let cut: String = cell.title.chars().take(27).collect();
                        format!("{cut}…")
                    } else {
                        cell.title.clone()
                    };
                    let scrim_caption = container(
                        text(short_title)
                            .font(FONT_SEMIBOLD)
                            .size(12)
                            .color(Color::WHITE),
                    )
                    .width(Length::Fixed(tile))
                    .height(Length::Fixed(tile))
                    .padding(theme::pad4(0.0, 8.0, 7.0, 8.0))
                    .align_x(Alignment::Start)
                    .align_y(Alignment::End)
                    .style(|_| container::Style {
                        background: Some(Background::Gradient(
                            gradient::Linear::new(Radians(std::f32::consts::PI))
                                .add_stop(0.45, Color::TRANSPARENT)
                                .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.82))
                                .into(),
                        )),
                        border: Border {
                            radius: Radius::from(10.0),
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                    if let super::state::SpeedDialEntry::Catalog { ref browse_id, .. } = cell.entry
                    {
                        flight_bounds(format!("src:{browse_id}"), scrim_caption)
                    } else {
                        scrim_caption.into()
                    }
                };

                let tile_btn = button(overlay_cell)
                    .padding(0)
                    .style(|_, s| theme::shelf_card_btn_style(s))
                    .on_press(Message::OpenSpeedDialCell(global_idx));
                let tile_el: Element<'_, Message> = match &cell.entry {
                    SpeedDialEntry::Track(tr) => {
                        right_click_menu(tile_btn, ActiveModal::TrackMenu(tr.clone()))
                    }
                    SpeedDialEntry::Catalog {
                        browse_id,
                        kind,
                        title,
                        subtitle,
                        artwork_url,
                    } => right_click_menu(
                        tile_btn,
                        ActiveModal::CollectionPageMenu {
                            browse_id: browse_id.clone(),
                            title: title.clone(),
                            subtitle: subtitle.clone(),
                            kind: kind.clone(),
                            artwork_url: artwork_url.clone(),
                            tracks: std::sync::Arc::from([]),
                        },
                    ),
                    SpeedDialEntry::Dice => tile_btn.into(),
                };
                art_row = art_row.push(art_cell);
                overlay_row = overlay_row.push(tile_el);
            }
            art_col = art_col.push(art_row);
            overlay_col = overlay_col.push(overlay_row);
        }
        pages_row = pages_row.push(viewport_cull(stack![art_col, overlay_col]));
    }

    let scroller = horizontal_drag_scrollable(pages_row);

    container(column![header, scroller].spacing(12))
        .padding(if compact {
            theme::pad4(14.0, 12.0, 14.0, 12.0)
        } else {
            theme::pad4(16.0, 18.0, 16.0, 18.0)
        })
        .width(Length::Fill)
        .style(theme::home_section_card_style)
        .into()
}

fn view_home_shelf<'a>(
    app: &'a RecordLabsApp,
    shelf_idx: usize,
    shelf: &'a HomeShelf,
    enqueue_art: bool,
) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let has_playable = shelf.items.iter().any(|i| i.track.is_some());
    let header_action: Element<'_, Message> = if has_playable {
        button(text("Play all").font(FONT_MEDIUM).size(12).color(accent))
            .padding([4, 10])
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::PlayHomeShelf(shelf_idx))
            .into()
    } else {
        Space::new().width(1).height(1).into()
    };

    let header = row![
        text(shelf.title.clone())
            .font(FONT_BOLD)
            .size(21)
            .color(TEXT_PRIMARY)
            .width(Length::Fill),
        header_action,
    ]
    .align_y(Alignment::Center);

    let compact = app.is_compact_layout();
    let card_h_pad = if compact { 24.0 } else { 36.0 };
    let avail_w = (browse_avail_width(app) - card_h_pad).max(260.0);
    let body: Element<'a, Message> = match shelf.layout {
        HomeShelfLayout::Cards => {
            let card_w = if compact {
                128.0
            } else {
                adaptive_card_width(avail_w, 160.0, 240.0, 14.0)
            };
            let mut r = Row::new().spacing(14);
            for item in &shelf.items {
                let raw_art = super::chrome::artwork_box_deferred(
                    app,
                    item.artwork_url.as_deref(),
                    card_w,
                    16.0,
                    Icon::Album,
                    enqueue_art,
                );
                let art: Element<'_, Message> = if let Some(ref bid) = item.browse_id {
                    flight_bounds(format!("src:{bid}"), raw_art)
                } else {
                    raw_art
                };
                let title_cols = ((card_w / 7.4).floor() as usize).clamp(14, 32);
                let sub_cols = ((card_w / 6.8).floor() as usize).clamp(15, 34);
                let title_cut = clip_display_cols(&item.title, title_cols);
                let sub_cut = clip_display_cols(&item.subtitle, sub_cols);
                let sub_el: Element<'_, Message> = if item.track.is_some() {
                    clickable_artist_text(sub_cut, item.track.clone(), 12.0, TEXT_SECONDARY)
                } else {
                    text(sub_cut)
                        .font(FONT_REGULAR)
                        .size(12)
                        .wrapping(text::Wrapping::None)
                        .color(TEXT_SECONDARY)
                        .into()
                };
                let card_btn = button(
                    column![
                        art,
                        text(title_cut)
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .wrapping(text::Wrapping::None)
                            .color(TEXT_PRIMARY),
                        sub_el,
                    ]
                    .spacing(5)
                    .width(Length::Fixed(card_w)),
                )
                .padding(6)
                .style(|_, s| theme::shelf_card_btn_style(s))
                .on_press(Message::OpenHomeItem(item.clone()));
                let card_el: Element<'_, Message> =
                    if let Some(modal) = home_item_context_modal(item) {
                        right_click_menu(card_btn, modal)
                    } else {
                        card_btn.into()
                    };
                r = r.push(viewport_cull(card_el));
            }
            horizontal_drag_scrollable(r)
        }
        HomeShelfLayout::List => {
            // KMP horizontal columns of 4 stacked compact track rows
            let panel_avail_w = (browse_list_panel_avail_width(app) - card_h_pad).max(260.0);
            let panel_w = if compact {
                (panel_avail_w * 0.82).clamp(240.0, 320.0)
            } else {
                adaptive_panel_width(panel_avail_w, 380.0, 16.0)
            };
            let mut cols = Row::new().spacing(16);
            for chunk in shelf.items.chunks(4) {
                let mut group = Column::new().spacing(6).width(Length::Fixed(panel_w));
                for item in chunk {
                    if let Some(ref track) = item.track {
                        // Clicking a Quick Picks / Home track starts single-track radio
                        // rather than queuing the shelf sequentially.
                        group = group.push(track_row_with_swipe_sized(
                            app,
                            track.clone(),
                            Message::PlayQueueList(vec![track.clone()], 0),
                            false,
                            enqueue_art,
                            Some(panel_w),
                        ));
                    } else {
                        let raw_art = super::chrome::artwork_box_deferred(
                            app,
                            item.artwork_url.as_deref(),
                            54.0,
                            8.0,
                            Icon::Album,
                            enqueue_art,
                        );
                        let art: Element<'_, Message> = if let Some(ref bid) = item.browse_id {
                            flight_bounds(format!("src:{bid}"), raw_art)
                        } else {
                            raw_art
                        };
                        let avail_item_w = (panel_w - 86.0).max(110.0);
                        let item_title_cols = ((avail_item_w / 7.8).floor() as usize).clamp(14, 40);
                        let item_sub_cols = ((avail_item_w / 6.7).floor() as usize).clamp(16, 46);
                        let row_btn = button(
                            row![
                                art,
                                column![
                                    text(clip_display_cols(&item.title, item_title_cols))
                                        .font(FONT_SEMIBOLD)
                                        .size(14)
                                        .wrapping(text::Wrapping::None)
                                        .color(TEXT_PRIMARY),
                                    text(clip_display_cols(&item.subtitle, item_sub_cols))
                                        .font(FONT_REGULAR)
                                        .size(12)
                                        .wrapping(text::Wrapping::None)
                                        .color(TEXT_SECONDARY),
                                ]
                                .spacing(2),
                            ]
                            .spacing(12)
                            .align_y(Alignment::Center),
                        )
                        .padding([6, 8])
                        .width(Length::Fill)
                        .style(|_, s| theme::row_btn_style(false, s))
                        .on_press(Message::OpenHomeItem(item.clone()));
                        let row_el: Element<'_, Message> =
                            if let Some(modal) = home_item_context_modal(item) {
                                right_click_menu(row_btn, modal)
                            } else {
                                row_btn.into()
                            };
                        group = group.push(row_el);
                    }
                }
                cols = cols.push(viewport_cull(group));
            }
            horizontal_drag_scrollable(cols)
        }
    };

    container(column![header, body].spacing(12))
        .padding(if compact {
            theme::pad4(14.0, 12.0, 14.0, 12.0)
        } else {
            theme::pad4(16.0, 18.0, 16.0, 18.0)
        })
        .width(Length::Fill)
        .style(theme::home_section_card_style)
        .into()
}

// ---------------------------------------------------------------------------
// 2. SEARCH (`Main.kt:7074-7394`)
// ---------------------------------------------------------------------------

pub fn view_search(app: &RecordLabsApp) -> Element<'_, Message> {
    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let compact = app.is_compact_layout();
    let h_pad = if compact { 12.0 } else { 24.0 };
    let b_pad = (if compact { 196.0 } else { 112.0 }) + safe_bar_bottom;
    let mut col = Column::new()
        .spacing(20)
        .width(Length::Fill)
        .padding(theme::pad4(
            TOP_HEADER_SPACER + safe_top,
            h_pad + safe_right,
            b_pad,
            h_pad + safe_left,
        ));

    if !app.search_submitted {
        // Live Suggestions & Recent Search History
        if !app.search_query.is_empty() && !app.search_suggestions.is_empty() {
            let mut sug_col = Column::new().spacing(4).push(
                text("Suggestions")
                    .font(FONT_BOLD)
                    .size(18)
                    .color(TEXT_PRIMARY),
            );
            for term in app.search_suggestions.iter().take(7) {
                sug_col = sug_col.push(
                    button(
                        row![
                            icon_svg(Icon::Search, 16.0, TEXT_SECONDARY),
                            text(term.clone())
                                .font(FONT_MEDIUM)
                                .size(14)
                                .color(TEXT_PRIMARY),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding([8, 10])
                    .width(Length::Fill)
                    .style(|_, s| theme::row_btn_style(false, s))
                    .on_press(Message::SelectSearchSuggestion(term.clone())),
                );
            }
            col = col.push(sug_col);
        }

        if let Some(top) = &app.search_suggestion_top {
            if let Some(ref track) = top.track {
                col = col.push(
                    column![
                        text("Top result")
                            .font(FONT_BOLD)
                            .size(18)
                            .color(TEXT_PRIMARY),
                        compact_track_row(app, track.clone(), vec![track.clone()], 0),
                    ]
                    .spacing(6),
                );
            } else if let Some(ref item) = top.item {
                col = col.push(catalog_shelf_row(
                    app,
                    "Top result",
                    &top.kind,
                    std::slice::from_ref(item),
                ));
            }
        }

        if !app.search_suggestion_tracks.is_empty() {
            let mut quick = Column::new()
                .spacing(6)
                .push(text("Songs").font(FONT_BOLD).size(18).color(TEXT_PRIMARY));
            for (idx, t) in app.search_suggestion_tracks.iter().take(5).enumerate() {
                quick = quick.push(compact_track_row(
                    app,
                    t.clone(),
                    app.search_suggestion_tracks.clone(),
                    idx,
                ));
            }
            col = col.push(quick);
        }

        if !app.search_suggestion_artists.is_empty() {
            col = col.push(catalog_shelf_row(
                app,
                "Artists",
                "Artist",
                &app.search_suggestion_artists,
            ));
        }

        if !app.search_suggestion_albums.is_empty() {
            col = col.push(catalog_shelf_row(
                app,
                "Albums",
                "Album",
                &app.search_suggestion_albums,
            ));
        }

        if !app.search_history.is_empty() {
            let mut hist_col = Column::new().spacing(4).push(
                text("Recent searches")
                    .font(FONT_BOLD)
                    .size(18)
                    .color(TEXT_PRIMARY),
            );
            for q in &app.search_history {
                hist_col = hist_col.push(
                    row![
                        button(
                            row![
                                icon_svg(Icon::History, 16.0, TEXT_SECONDARY),
                                text(q.clone())
                                    .font(FONT_MEDIUM)
                                    .size(14)
                                    .color(TEXT_PRIMARY),
                            ]
                            .spacing(12)
                            .align_y(Alignment::Center),
                        )
                        .padding([8, 10])
                        .width(Length::Fill)
                        .style(|_, s| theme::row_btn_style(false, s))
                        .on_press(Message::SelectSearchSuggestion(q.clone())),
                        button(icon_svg(Icon::Close, 15.0, TEXT_TERTIARY))
                            .padding(8)
                            .style(|_, s| theme::icon_btn_style(s))
                            .on_press(Message::RemoveSearchHistory(q.clone())),
                    ]
                    .align_y(Alignment::Center),
                );
            }
            col = col.push(hist_col);
        }

        if app.search_suggestions.is_empty()
            && app.search_suggestion_top.is_none()
            && app.search_suggestion_tracks.is_empty()
            && app.search_suggestion_artists.is_empty()
            && app.search_suggestion_albums.is_empty()
            && app.search_history.is_empty()
        {
            col = col.push(
                container(
                    text("Type in the search bar above to see live YouTube Music suggestions, songs, albums, and artists.")
                        .font(FONT_REGULAR)
                        .size(14)
                        .color(TEXT_SECONDARY),
                )
                .padding(18)
                .width(Length::Fill)
                .style(theme::card_style),
            );
        }
    } else {
        // Submitted search results with filter chips
        let filters = [
            (None, "All"),
            (Some("songs"), "Songs"),
            (Some("videos"), "Videos"),
            (Some("albums"), "Albums"),
            (Some("artists"), "Artists"),
            (Some("playlists"), "Playlists"),
        ];
        let chip_row = filters
            .into_iter()
            .fold(Row::new().spacing(8), |r, (f, label)| {
                let active = app.search_filter.as_deref() == f;
                let btn = button(text(label).font(FONT_MEDIUM).size(13))
                    .padding([8, 16])
                    .style(move |_, s| theme::liquid_glass_chip_style(active, 18.0, s))
                    .on_press(Message::SelectSearchFilter(f.map(ToString::to_string)));
                r.push(btn)
            });
        col = col.push(container(chip_row).padding(theme::pad4(8.0, 6.0, 8.0, 6.0)));

        if app.search_loading {
            let label_q = if app.search_active_query.is_empty() {
                app.search_query.as_str()
            } else {
                app.search_active_query.as_str()
            };
            col = col.push(
                container(
                    column![
                        loading_spinner(28.0, 2.8, app.ambient_time_secs, app.effective_accent(),),
                        text(format!("Searching \"{label_q}\"…"))
                            .font(FONT_MEDIUM)
                            .size(14)
                            .color(TEXT_SECONDARY),
                    ]
                    .spacing(14)
                    .align_x(Alignment::Center),
                )
                .width(Length::Fill)
                .padding(theme::pad4(56.0, 16.0, 56.0, 16.0))
                .align_x(Alignment::Center),
            );
        } else {
            if let Some(top) = &app.search_results.top_result {
                let top_text_w = (browse_avail_width(app) - 220.0).max(120.0);
                let top_title_cols = ((top_text_w / 9.4).floor() as usize).clamp(14, 42);
                let top_sub_cols = ((top_text_w / 7.2).floor() as usize).clamp(16, 48);
                if let Some(ref track) = top.track {
                    let top_artist_cols = top_sub_cols.saturating_sub(7).max(8);
                    let top_card = container(
                        row![
                            artwork_box(
                                app,
                                track.artwork_url.as_deref(),
                                82.0,
                                12.0,
                                Icon::AudioFile
                            ),
                            column![
                                title_with_explicit(track, 18.0, Some(top_title_cols)),
                                row![
                                    text("Song · ")
                                        .font(FONT_REGULAR)
                                        .size(13)
                                        .wrapping(text::Wrapping::None)
                                        .color(TEXT_SECONDARY),
                                    clickable_artist_text(
                                        clip_display_cols(&track.artist, top_artist_cols),
                                        Some(track.clone()),
                                        13.0,
                                        TEXT_SECONDARY,
                                    ),
                                ]
                                .align_y(Alignment::Center),
                            ]
                            .spacing(4)
                            .width(Length::Fill),
                            button(
                                row![
                                    icon_svg(Icon::Play, 16.0, Color::WHITE),
                                    text("Play")
                                        .font(FONT_SEMIBOLD)
                                        .size(13)
                                        .color(Color::WHITE),
                                ]
                                .spacing(6)
                                .align_y(Alignment::Center),
                            )
                            .padding([10, 18])
                            .style({
                                let accent = app.effective_accent();
                                move |_, s| theme::glass_pill_btn(true, Some(accent), s)
                            })
                            .on_press(Message::PlayTrack(track.clone())),
                        ]
                        .spacing(16)
                        .align_y(Alignment::Center),
                    )
                    .padding(16)
                    .width(Length::Fill)
                    .style(theme::card_style);
                    col = col.push(
                        column![
                            text("Top result")
                                .font(FONT_BOLD)
                                .size(20)
                                .color(TEXT_PRIMARY),
                            swipe_play_next(
                                top_card,
                                app.effective_accent(),
                                true,
                                Message::EnqueueNext(track.clone()),
                            )
                            .on_more(
                                Message::OpenContextMenuAtPointer(ActiveModal::TrackMenu(
                                    track.clone(),
                                ))
                            ),
                        ]
                        .spacing(10),
                    );
                } else if let Some(ref item) = top.item {
                    let top_box =
                        container(
                            row![
                                flight_bounds(
                                    format!("src:{}", item.browse_id),
                                    artwork_box(
                                        app,
                                        item.artwork_url.as_deref(),
                                        82.0,
                                        12.0,
                                        Icon::Album
                                    ),
                                ),
                                column![
                                    text(clip_display_cols(&item.title, top_title_cols))
                                        .font(FONT_BOLD)
                                        .size(18)
                                        .wrapping(text::Wrapping::None)
                                        .color(TEXT_PRIMARY),
                                    text(clip_display_cols(
                                        &format!("{} · {}", top.kind, item.subtitle),
                                        top_sub_cols,
                                    ))
                                    .font(FONT_REGULAR)
                                    .size(13)
                                    .wrapping(text::Wrapping::None)
                                    .color(TEXT_SECONDARY),
                                ]
                                .spacing(4)
                                .width(Length::Fill),
                                button(
                                    text("Open")
                                        .font(FONT_SEMIBOLD)
                                        .size(13)
                                        .color(Color::WHITE)
                                )
                                .padding([10, 18])
                                .style({
                                    let accent = app.effective_accent();
                                    move |_, s| theme::glass_pill_btn(true, Some(accent), s)
                                })
                                .on_press(Message::Navigate(Route::Catalog {
                                    browse_id: item.browse_id.clone(),
                                    kind: top.kind.clone(),
                                    title: item.title.clone(),
                                    params: None,
                                })),
                            ]
                            .spacing(16)
                            .align_y(Alignment::Center),
                        )
                        .padding(16)
                        .width(Length::Fill)
                        .style(theme::card_style);
                    col = col.push(
                        column![
                            text("Top result")
                                .font(FONT_BOLD)
                                .size(20)
                                .color(TEXT_PRIMARY),
                            right_click_menu(
                                top_box,
                                ActiveModal::CollectionPageMenu {
                                    browse_id: item.browse_id.clone(),
                                    title: item.title.clone(),
                                    subtitle: item.subtitle.clone(),
                                    kind: top.kind.clone(),
                                    artwork_url: item.artwork_url.clone(),
                                    tracks: std::sync::Arc::from([]),
                                },
                            ),
                        ]
                        .spacing(10),
                    );
                }
            }

            if !app.search_results.tracks.is_empty() {
                let mut songs = Column::new()
                    .spacing(4)
                    .push(text("Songs").font(FONT_BOLD).size(20).color(TEXT_PRIMARY));
                for track in &app.search_results.tracks {
                    // Playing a Search result song starts similar-track radio rather than
                    // queuing unrelated search results sequentially.
                    songs = songs.push(compact_track_row(
                        app,
                        track.clone(),
                        vec![track.clone()],
                        0,
                    ));
                }
                col = col.push(songs);
            }

            if !app.search_results.artists.is_empty() {
                col = col.push(catalog_shelf_row(
                    app,
                    "Artists",
                    "artist",
                    &app.search_results.artists,
                ));
            }
            if !app.search_results.albums.is_empty() {
                col = col.push(catalog_shelf_row(
                    app,
                    "Albums",
                    "album",
                    &app.search_results.albums,
                ));
            }
            if !app.search_results.playlists.is_empty() {
                col = col.push(catalog_shelf_row(
                    app,
                    "Playlists",
                    "playlist",
                    &app.search_results.playlists,
                ));
            }
        }
    }

    let pull_cfg = matches!(
        app.route,
        Route::Home
            | Route::LibraryRoot
            | Route::Library(_)
            | Route::LibraryCategory(_)
            | Route::PlaylistDetail(_)
            | Route::Catalog { .. }
    )
    .then_some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = (if app.is_compact_layout() { 72.0 } else { 80.0 }) + safe_top;
    let scroller = scrollable(col)
        .id(home_scroll_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(theme::page_scrollbar_direction())
        .style(theme::page_scrollbar_style)
        .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y));

    if pull_cfg.is_some() {
        stack![
            vertical_drag_scrollable(scroller, pull_cfg),
            view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        vertical_drag_scrollable(scroller, None)
    }
}

fn catalog_shelf_row<'a>(
    app: &'a RecordLabsApp,
    heading: &'a str,
    kind: &'a str,
    items: &'a [CatalogItem],
) -> Element<'a, Message> {
    let card_w = if app.is_compact_layout() {
        128.0
    } else {
        adaptive_card_width(browse_avail_width(app), 160.0, 240.0, 14.0)
    };
    let mut r = Row::new().spacing(14);
    for item in items {
        let raw_art = artwork_box(
            app,
            item.artwork_url.as_deref(),
            card_w,
            if kind == "artist" { 999.0 } else { 12.0 },
            if kind == "artist" {
                Icon::Person
            } else {
                Icon::Album
            },
        );
        let art = flight_bounds(format!("src:{}", item.browse_id), raw_art);
        let card = button(
            column![
                art,
                text(item.title.clone())
                    .font(FONT_SEMIBOLD)
                    .size(13)
                    .color(TEXT_PRIMARY),
                text(item.subtitle.clone())
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(5)
            .width(Length::Fixed(card_w)),
        )
        .padding(6)
        .style(|_, s| theme::shelf_card_btn_style(s))
        .on_press(Message::Navigate(Route::Catalog {
            browse_id: item.browse_id.clone(),
            kind: kind.to_string(),
            title: item.title.clone(),
            params: None,
        }));
        r = r.push(viewport_cull(right_click_menu(
            card,
            ActiveModal::CollectionPageMenu {
                browse_id: item.browse_id.clone(),
                title: item.title.clone(),
                subtitle: item.subtitle.clone(),
                kind: kind.to_string(),
                artwork_url: item.artwork_url.clone(),
                tracks: std::sync::Arc::from([]),
            },
        )));
    }
    column![
        text(heading).font(FONT_BOLD).size(20).color(TEXT_PRIMARY),
        horizontal_drag_scrollable(r),
    ]
    .spacing(12)
    .into()
}

// ---------------------------------------------------------------------------
// 3. LIBRARY ROOT + 7 COLORFUL HUB TILES + FABS + DETAIL TABS
// ---------------------------------------------------------------------------

fn humanize_privacy(privacy: &str) -> &'static str {
    match privacy.to_ascii_uppercase().as_str() {
        "PUBLIC" => "Public",
        "UNLISTED" => "Unlisted",
        _ => "Private",
    }
}

fn library_filter_chips<'a>(active_filter: Option<LibraryFilter>) -> Element<'a, Message> {
    let chips = LibraryFilter::ALL
        .iter()
        .fold(Row::new().spacing(8), |r, &f| {
            let active = active_filter == Some(f);
            let btn = button(text(f.label()).font(FONT_MEDIUM).size(13))
                .padding([8, 16])
                .style(move |_, s| theme::liquid_glass_chip_style(active, 18.0, s))
                .on_press(Message::SelectLibraryFilter(f));
            r.push(btn)
        });
    horizontal_drag_scrollable(container(chips).padding(theme::pad4(8.0, 6.0, 8.0, 6.0)))
}

fn library_vertical_fabs<'a>(app: &RecordLabsApp) -> Element<'a, Message> {
    let has_mini_player = app.current_track.is_some();
    let compact = app.is_compact_layout();
    let (_, safe_right, safe_bar_bottom, _) = app.safe_bar_insets();
    let migrate_btn = liquid_glass(
        button(
            container(icon_svg(Icon::SwapHoriz, 20.0, Color::WHITE))
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(|_, s| theme::fab_btn_style(false, s))
        .on_press(Message::OpenModal(ActiveModal::PlaylistMigration {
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
        LiquidGlassMode::Clear,
        -1.0,
    )
    .capture_layer(1);
    let create_btn = liquid_glass(
        button(
            container(icon_svg(Icon::Add, 22.0, Color::BLACK))
                .width(Length::Fixed(52.0))
                .height(Length::Fixed(52.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .style(|_, s| theme::fab_btn_style(true, s))
        .on_press(Message::OpenModal(ActiveModal::PlaylistEditor {
            original_name: None,
            name: String::new(),
            description: String::new(),
            privacy: "PRIVATE".into(),
            error: None,
        })),
        LiquidGlassMode::Clear,
        -1.0,
    )
    .capture_layer(1);
    let bottom_pad = if compact {
        (if has_mini_player { 178.0 } else { 104.0 }) + safe_bar_bottom
    } else if has_mini_player {
        104.0 + safe_bar_bottom
    } else {
        24.0 + safe_bar_bottom
    };
    let right_pad = (if compact { 16.0 } else { 24.0 }) + safe_right;
    container(
        column![migrate_btn, create_btn]
            .spacing(12)
            .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::End)
    .align_y(Alignment::End)
    .padding(theme::pad4(24.0, right_pad, bottom_pad, 24.0))
    .into()
}

fn library_playlists_section<'a>(
    app: &'a RecordLabsApp,
    lib_filter_q: Option<&str>,
) -> Element<'a, Message> {
    let snap = app.library.snapshot();
    let mut playlists: Vec<_> = app
        .sorted_playlists()
        .into_iter()
        .filter(|pl| !pl.is_liked_music())
        .collect();
    let mut saved_playlists: Vec<_> = snap
        .saved_collections
        .iter()
        .filter(|c| c.kind.eq_ignore_ascii_case("Playlist"))
        .filter(|c| {
            !playlists
                .iter()
                .any(|p| p.browse_id.as_deref() == Some(c.browse_id.as_str()))
        })
        .cloned()
        .collect();
    if let Some(q) = lib_filter_q {
        let q_low = q.to_lowercase();
        playlists.retain(|pl| {
            pl.name.to_lowercase().contains(&q_low)
                || pl.description.to_lowercase().contains(&q_low)
        });
        saved_playlists.retain(|c| {
            c.title.to_lowercase().contains(&q_low) || c.subtitle.to_lowercase().contains(&q_low)
        });
    }
    let mut pl_col = Column::new().spacing(8).push(
        row![
            text("Playlists")
                .font(FONT_BOLD)
                .size(20)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
            button(
                text(if app.playlist_sort_recent {
                    "Sort: Recent"
                } else {
                    "Sort: A–Z"
                })
                .font(FONT_MEDIUM)
                .size(12),
            )
            .padding([6, 12])
            .style(|_, s| theme::liquid_glass_chip_style(false, 15.0, s))
            .on_press(Message::TogglePlaylistSort),
        ]
        .align_y(Alignment::Center),
    );
    if playlists.is_empty() && saved_playlists.is_empty() {
        pl_col = pl_col.push(
            container(
                text("No playlists yet. Click + to create or import one.")
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(TEXT_SECONDARY),
            )
            .padding(16)
            .width(Length::Fill)
            .style(theme::card_style),
        );
    } else {
        for pl in playlists {
            let art = artwork_box(app, pl.sidebar_artwork(), 52.0, 10.0, Icon::LibraryMusic);
            let pl_name = pl.name.clone();
            let pl_for_open = pl.clone();
            let collab_tag = if pl.collaborative {
                " · Collaborative"
            } else {
                ""
            };
            let open_row = button(
                row![
                    art,
                    column![
                        row![
                            text(pl.name.clone())
                                .font(FONT_SEMIBOLD)
                                .size(14)
                                .color(TEXT_PRIMARY),
                            if pl.pinned {
                                Element::from(icon_svg(Icon::PushPin, 13.0, BLUE_ACCENT))
                            } else {
                                Element::from(Space::new().width(0).height(0))
                            },
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                        text(format!(
                            "{} songs · {}{collab_tag}",
                            pl.song_total(),
                            humanize_privacy(&pl.privacy)
                        ))
                        .font(FONT_REGULAR)
                        .size(12)
                        .color(TEXT_SECONDARY),
                    ]
                    .spacing(3)
                    .width(Length::Fill),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .style(|_, s| theme::row_btn_style(false, s))
            .on_press(Message::OpenPlaylistItem(pl_for_open));

            pl_col = pl_col.push(right_click_menu(
                row![
                    open_row,
                    button(icon_svg(Icon::MoreVert, 18.0, TEXT_SECONDARY))
                        .padding(8)
                        .style(|_, s| theme::icon_btn_style(s))
                        .on_press(Message::OpenContextMenuAtPointer(
                            ActiveModal::PlaylistMenu(pl_name.clone()),
                        )),
                ]
                .align_y(Alignment::Center),
                ActiveModal::PlaylistMenu(pl_name),
            ));
        }
        for c in saved_playlists {
            let art = artwork_box(
                app,
                c.artwork_url.as_deref(),
                52.0,
                10.0,
                Icon::LibraryMusic,
            );
            let subtitle = if rl_jvm::is_blank(&c.subtitle) {
                "Saved playlist".into()
            } else {
                format!("{} · Saved", c.subtitle)
            };
            let item_btn = button(
                row![
                    art,
                    column![
                        text(c.title.clone())
                            .font(FONT_SEMIBOLD)
                            .size(14)
                            .color(TEXT_PRIMARY),
                        text(subtitle)
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    ]
                    .spacing(3)
                    .width(Length::Fill),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .style(|_, s| theme::row_btn_style(false, s))
            .on_press(Message::Navigate(Route::Catalog {
                browse_id: c.browse_id.clone(),
                kind: c.kind.clone(),
                title: c.title.clone(),
                params: None,
            }));
            pl_col = pl_col.push(right_click_menu(
                item_btn,
                ActiveModal::CollectionPageMenu {
                    browse_id: c.browse_id,
                    title: c.title,
                    subtitle: c.subtitle,
                    kind: c.kind,
                    artwork_url: c.artwork_url,
                    tracks: std::sync::Arc::from([]),
                },
            ));
        }
    }
    pl_col.into()
}

pub fn view_library_root(app: &RecordLabsApp) -> Element<'_, Message> {
    let chips = library_filter_chips(None);
    let snap = app.library.snapshot();
    let cached_mb = (app.cached_audio_cache_bytes as f64) / (1024.0 * 1024.0);
    let hub_specs: [(LibraryTab, Color, Icon, String); 7] = [
        (
            LibraryTab::Liked,
            HUB_LIKED,
            Icon::FavoriteFilled,
            format!("{} songs", snap.liked.len()),
        ),
        (
            LibraryTab::Downloaded,
            HUB_DOWNLOADED,
            Icon::DownloadDone,
            format!("{} songs", app.cached_downloaded_tracks.len()),
        ),
        (
            LibraryTab::Cached,
            HUB_CACHED,
            Icon::AudioFile,
            format!("{cached_mb:.0} MB"),
        ),
        (
            LibraryTab::Top50,
            HUB_TOP50,
            Icon::Sparkles,
            "Most played".into(),
        ),
        (
            LibraryTab::Monthly,
            HUB_MONTHLY,
            Icon::History,
            "Last 30 days".into(),
        ),
        (
            LibraryTab::Weekly,
            HUB_WEEKLY,
            Icon::GraphicEq,
            "Last 7 days".into(),
        ),
        (
            LibraryTab::Local,
            HUB_LOCAL,
            Icon::Folder,
            if app.local_tracks.is_empty() {
                "MP3, FLAC & more".into()
            } else {
                format!("{} songs", app.local_tracks.len())
            },
        ),
    ];

    let hub_row =
        hub_specs
            .into_iter()
            .fold(Row::new().spacing(14), |r, (tab, color, icon, subtitle)| {
                let square = button(
                    container(icon_svg(icon, 56.0, Color::WHITE))
                        .width(Length::Fixed(126.0))
                        .height(Length::Fixed(126.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .style(move |_, s| theme::hub_tile_btn_style(color, s))
                .on_press(Message::Navigate(Route::Library(tab)));
                r.push(
                    column![
                        square,
                        text(tab.label())
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(TEXT_PRIMARY),
                        text(subtitle)
                            .font(FONT_REGULAR)
                            .size(11.5)
                            .color(TEXT_SECONDARY),
                    ]
                    .spacing(4)
                    .width(Length::Fixed(126.0)),
                )
            });

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let compact = app.is_compact_layout();
    let h_pad = if compact { 12.0 } else { 24.0 };
    let b_pad = (if compact { 196.0 } else { 112.0 }) + safe_bar_bottom;
    let mut content = Column::new()
        .spacing(20)
        .width(Length::Fill)
        .padding(theme::pad4(
            TOP_HEADER_SPACER + safe_top,
            h_pad + safe_right,
            b_pad,
            h_pad + safe_left,
        ))
        .push(
            row![
                text("Library")
                    .font(FONT_BOLD)
                    .size(28)
                    .color(TEXT_PRIMARY)
                    .width(Length::Fill),
                button(
                    row![
                        icon_svg(Icon::Sync, 15.0, TEXT_PRIMARY),
                        text("Sync").font(FONT_MEDIUM).size(12),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([7, 14])
                .style(|_, s| theme::liquid_glass_chip_style(false, 16.0, s))
                .on_press(Message::SyncAccountLibrary)
            ]
            .align_y(Alignment::Center),
        )
        .push(chips);
    if let Some(banner) = view_library_sync_banner(app) {
        content = content.push(banner);
    }

    let lib_filter_q = app.active_library_filter_query();
    content = content.push(horizontal_drag_scrollable(hub_row));

    if let Some(ref q) = lib_filter_q {
        let combined = collect_library_songs(
            &snap.liked,
            &app.local_tracks,
            &snap.history,
            &snap.playlists,
            Some(q),
        );
        let mut songs_col = Column::new()
            .spacing(6)
            .push(text("Songs").font(FONT_BOLD).size(20).color(TEXT_PRIMARY));
        if combined.is_empty() {
            songs_col = songs_col.push(
                text("No matching songs in your library")
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(TEXT_SECONDARY),
            );
        } else {
            for (idx, t) in combined.iter().enumerate() {
                songs_col =
                    songs_col.push(compact_track_row(app, t.clone(), combined.clone(), idx));
            }
        }
        content = content.push(songs_col);
    }

    content = content.push(library_playlists_section(app, lib_filter_q.as_deref()));

    let pull_cfg = Some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = (if app.is_compact_layout() { 72.0 } else { 80.0 }) + safe_top;
    let lib_scroll = scrollable(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(theme::page_scrollbar_direction())
        .style(theme::page_scrollbar_style)
        .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y));

    stack![
        vertical_drag_scrollable(lib_scroll, pull_cfg),
        library_vertical_fabs(app),
        view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
    ]
    .into()
}

pub fn view_library_category(app: &RecordLabsApp, filter: LibraryFilter) -> Element<'_, Message> {
    let snap = app.library.snapshot();
    let accent = app.effective_accent();
    let playlists_only = app.library_playlists_only && filter == LibraryFilter::Playlists;
    let lib_filter_q = app.active_library_filter_query();

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let compact = app.is_compact_layout();
    let h_pad = if compact { 12.0 } else { 24.0 };
    let b_pad = (if compact { 196.0 } else { 112.0 }) + safe_bar_bottom;
    let mut content = Column::new()
        .spacing(20)
        .width(Length::Fill)
        .padding(theme::pad4(
            TOP_HEADER_SPACER + safe_top,
            h_pad + safe_right,
            b_pad,
            h_pad + safe_left,
        ))
        .push(
            row![
                text(if playlists_only {
                    "Playlists"
                } else {
                    filter.label()
                })
                .font(FONT_BOLD)
                .size(28)
                .color(TEXT_PRIMARY)
                .width(Length::Fill),
                button(
                    row![
                        icon_svg(Icon::Sync, 15.0, TEXT_PRIMARY),
                        text("Sync").font(FONT_MEDIUM).size(12),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([7, 14])
                .style(|_, s| theme::liquid_glass_chip_style(false, 16.0, s))
                .on_press(Message::SyncAccountLibrary)
            ]
            .align_y(Alignment::Center),
        );
    if !playlists_only {
        content = content.push(library_filter_chips(Some(filter)));
    }
    if let Some(banner) = view_library_sync_banner(app) {
        content = content.push(banner);
    }

    match filter {
        LibraryFilter::Playlists => {
            content = content.push(library_playlists_section(app, lib_filter_q.as_deref()));
        }
        LibraryFilter::Songs => {
            let mut songs = snap.liked.clone();
            if let Some(ref q) = lib_filter_q {
                let q_low = q.to_lowercase();
                songs.retain(|t| matches_library_filter(t, &q_low));
            }
            songs.sort_by_key(|a| a.title.to_lowercase());
            let count = songs.len();
            let mut list = Column::new().spacing(8).push(
                row![
                    column![
                        text("Songs").font(FONT_BOLD).size(20).color(TEXT_PRIMARY),
                        text(format!("{count} liked songs"))
                            .font(FONT_REGULAR)
                            .size(12)
                            .color(TEXT_SECONDARY),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(
                        container(icon_svg(Icon::Shuffle, 16.0, TEXT_PRIMARY))
                            .width(Length::Fixed(36.0))
                            .height(Length::Fixed(36.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .padding(0)
                    .style(|_, s| theme::glass_circle_btn(false, None, s))
                    .on_press_maybe((count > 0).then(|| Message::ShufflePlayTracks(songs.clone()))),
                    button(
                        container(icon_svg(Icon::Play, 18.0, Color::WHITE))
                            .width(Length::Fixed(40.0))
                            .height(Length::Fixed(40.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .padding(0)
                    .style(move |_, s| theme::glass_circle_btn(true, Some(accent), s))
                    .on_press_maybe((count > 0).then(|| Message::PlayQueueList(songs.clone(), 0))),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
            if songs.is_empty() {
                list = list.push(
                    container(
                        text(if lib_filter_q.is_some() {
                            "No matching songs in your liked library"
                        } else {
                            "No liked songs yet."
                        })
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                    )
                    .padding(16)
                    .width(Length::Fill)
                    .style(theme::card_style),
                );
            } else {
                for (idx, t) in songs.iter().enumerate() {
                    list = list.push(compact_track_row(app, t.clone(), songs.clone(), idx));
                }
            }
            content = content.push(list);
        }
        LibraryFilter::Albums | LibraryFilter::Artists => {
            let wanted = if filter == LibraryFilter::Albums {
                "album"
            } else {
                "artist"
            };
            let is_artist = filter == LibraryFilter::Artists;
            let q_low = lib_filter_q.as_deref().map(str::to_lowercase);
            let matches: Vec<_> = snap
                .saved_collections
                .iter()
                .filter(|c| c.kind.to_ascii_lowercase().contains(wanted))
                .filter(|c| match q_low.as_deref() {
                    Some(q) => {
                        c.title.to_lowercase().contains(q) || c.subtitle.to_lowercase().contains(q)
                    }
                    None => true,
                })
                .collect();
            let mut list = Column::new().spacing(12);
            if matches.is_empty() {
                list = list.push(
                    container(
                        text(if is_artist {
                            "No subscribed artists yet."
                        } else {
                            "No saved albums yet."
                        })
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(TEXT_SECONDARY),
                    )
                    .padding(16)
                    .width(Length::Fill)
                    .style(theme::card_style),
                );
            } else {
                let avail_w = browse_avail_width(app);
                let min_cell = if compact { 124.0 } else { 140.0 };
                let cols_count = if compact {
                    ((avail_w + 14.0) / (min_cell + 14.0))
                        .floor()
                        .clamp(2.0, 4.0) as usize
                } else {
                    ((avail_w + 14.0) / (164.0 + 14.0)).floor().clamp(2.0, 8.0) as usize
                };
                let cell_w = ((avail_w - 14.0 * (cols_count.saturating_sub(1) as f32))
                    / cols_count as f32)
                    .clamp(min_cell, 210.0);
                for chunk in matches.chunks(cols_count) {
                    let mut r = Row::new().spacing(14).width(Length::Fill);
                    for item in chunk {
                        let radius = if is_artist { 999.0 } else { 12.0 };
                        let fallback = if is_artist { Icon::Person } else { Icon::Album };
                        let art =
                            artwork_box(app, item.artwork_url.as_deref(), cell_w, radius, fallback);
                        let sub = if rl_jvm::is_blank(&item.subtitle) {
                            "Saved".to_string()
                        } else {
                            format!("{} • Saved", item.subtitle)
                        };
                        let tile = button(
                            column![
                                art,
                                text(item.title.clone())
                                    .font(FONT_SEMIBOLD)
                                    .size(13.5)
                                    .color(TEXT_PRIMARY),
                                text(sub)
                                    .font(FONT_REGULAR)
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                            ]
                            .spacing(5)
                            .width(Length::Fixed(cell_w)),
                        )
                        .padding(6)
                        .style(|_, s| theme::shelf_card_btn_style(s))
                        .on_press(Message::Navigate(Route::Catalog {
                            browse_id: item.browse_id.clone(),
                            kind: item.kind.clone(),
                            title: item.title.clone(),
                            params: None,
                        }));
                        r = r.push(
                            container(right_click_menu(
                                tile,
                                ActiveModal::CollectionPageMenu {
                                    browse_id: item.browse_id.clone(),
                                    title: item.title.clone(),
                                    subtitle: item.subtitle.clone(),
                                    kind: item.kind.clone(),
                                    artwork_url: item.artwork_url.clone(),
                                    tracks: std::sync::Arc::from([]),
                                },
                            ))
                            .width(Length::FillPortion(1)),
                        );
                    }
                    for _ in chunk.len()..cols_count {
                        r = r.push(Space::new().width(Length::FillPortion(1)));
                    }
                    list = list.push(r);
                }
            }
            content = content.push(list);
        }
        LibraryFilter::Podcasts => {
            let q_low = lib_filter_q.as_deref().map(str::to_lowercase);
            let matches: Vec<_> = snap
                .saved_collections
                .iter()
                .filter(|c| c.kind.to_ascii_lowercase().contains("podcast"))
                .filter(|c| match q_low.as_deref() {
                    Some(q) => {
                        c.title.to_lowercase().contains(q) || c.subtitle.to_lowercase().contains(q)
                    }
                    None => true,
                })
                .collect();
            let mut list = Column::new().spacing(8);
            if matches.is_empty() {
                list = list.push(
                    container(
                        column![
                            icon_svg(Icon::Radio, 32.0, TEXT_TERTIARY),
                            text("No saved podcasts yet")
                                .font(FONT_SEMIBOLD)
                                .size(15)
                                .color(TEXT_PRIMARY),
                            text("Saved podcasts from search or charts will show up here.")
                                .font(FONT_REGULAR)
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        ]
                        .spacing(6)
                        .align_x(Alignment::Center),
                    )
                    .padding(28)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .style(theme::card_style),
                );
            } else {
                for item in matches {
                    let art =
                        artwork_box(app, item.artwork_url.as_deref(), 52.0, 10.0, Icon::Radio);
                    let item_btn = button(
                        row![
                            art,
                            column![
                                text(item.title.clone())
                                    .font(FONT_SEMIBOLD)
                                    .size(14)
                                    .color(TEXT_PRIMARY),
                                text(item.subtitle.clone())
                                    .font(FONT_REGULAR)
                                    .size(12)
                                    .color(TEXT_SECONDARY),
                            ]
                            .spacing(2),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding(8)
                    .width(Length::Fill)
                    .style(|_, s| theme::row_btn_style(false, s))
                    .on_press(Message::Navigate(Route::Catalog {
                        browse_id: item.browse_id.clone(),
                        kind: item.kind.clone(),
                        title: item.title.clone(),
                        params: None,
                    }));
                    list = list.push(right_click_menu(
                        item_btn,
                        ActiveModal::CollectionPageMenu {
                            browse_id: item.browse_id.clone(),
                            title: item.title.clone(),
                            subtitle: item.subtitle.clone(),
                            kind: item.kind.clone(),
                            artwork_url: item.artwork_url.clone(),
                            tracks: std::sync::Arc::from([]),
                        },
                    ));
                }
            }
            content = content.push(list);
        }
    }

    let pull_cfg = Some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = if compact { 72.0 } else { 80.0 };
    let scroll_el = vertical_drag_scrollable(
        scrollable(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .direction(theme::page_scrollbar_direction())
            .style(theme::page_scrollbar_style)
            .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
        pull_cfg,
    );

    if filter == LibraryFilter::Playlists {
        stack![
            scroll_el,
            library_vertical_fabs(app),
            view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
        ]
        .into()
    } else {
        stack![
            scroll_el,
            view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

pub fn view_library<'a>(app: &'a RecordLabsApp, tab: &'a LibraryTab) -> Element<'a, Message> {
    let compact = app.is_compact_layout();
    let snap = app.library.snapshot();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);

    let mut tracks: Vec<Track> = match tab {
        LibraryTab::Liked => snap.liked.clone(),
        LibraryTab::Downloaded => app.cached_downloaded_tracks.clone(),
        LibraryTab::Cached => app.cached_cached_tracks.clone(),
        LibraryTab::Top50 => snap.most_played(50, None),
        LibraryTab::Monthly => snap.most_played(usize::MAX, Some(now - 30 * 86_400_000)),
        LibraryTab::Weekly => snap.most_played(usize::MAX, Some(now - 7 * 86_400_000)),
        LibraryTab::Local => app.local_tracks.clone(),
    };
    if let Some(q) = app.active_library_filter_query() {
        let q_low = q.to_lowercase();
        tracks.retain(|t| matches_library_filter(t, &q_low));
    }

    let accent = app.effective_accent();
    let (hub_color, hub_icon) = match tab {
        LibraryTab::Liked => (HUB_LIKED, Icon::FavoriteFilled),
        LibraryTab::Downloaded => (HUB_DOWNLOADED, Icon::DownloadDone),
        LibraryTab::Cached => (HUB_CACHED, Icon::AudioFile),
        LibraryTab::Top50 => (HUB_TOP50, Icon::Sparkles),
        LibraryTab::Monthly => (HUB_MONTHLY, Icon::History),
        LibraryTab::Weekly => (HUB_WEEKLY, Icon::GraphicEq),
        LibraryTab::Local => (HUB_LOCAL, Icon::Folder),
    };
    let subtitle = match tab {
        LibraryTab::Local => format!(
            "{} songs · {} folders",
            tracks.len(),
            app.local_folders.len()
        ),
        _ => format!("{} songs", tracks.len()),
    };
    let tile_sz = if compact { 96.0 } else { 128.0 };
    let icon_tile = container(icon_svg(
        hub_icon,
        if compact { 40.0 } else { 52.0 },
        Color::WHITE,
    ))
    .width(Length::Fixed(tile_sz))
    .height(Length::Fixed(tile_sz))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_| container::Style {
        background: Some(Background::Color(hub_color)),
        border: Border {
            radius: Radius::from(16.0),
            ..Default::default()
        },
        ..Default::default()
    });

    let collection_header = container(
        row![
            icon_tile,
            column![
                text(tab.label())
                    .font(FONT_BOLD)
                    .size(if compact { 22 } else { 28 })
                    .color(TEXT_PRIMARY),
                text(subtitle)
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(TEXT_SECONDARY),
                row![
                    button(
                        container(icon_svg(Icon::Play, 18.0, Color::WHITE))
                            .width(Length::Fixed(42.0))
                            .height(Length::Fixed(42.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .padding(0)
                    .style(move |_, s| theme::glass_circle_btn(true, Some(accent), s))
                    .on_press_maybe(
                        (!tracks.is_empty()).then(|| Message::PlayQueueList(tracks.clone(), 0))
                    ),
                    button(
                        container(icon_svg(Icon::Shuffle, 17.0, TEXT_PRIMARY))
                            .width(Length::Fixed(40.0))
                            .height(Length::Fixed(40.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .padding(0)
                    .style(|_, s| theme::glass_circle_btn(false, None, s))
                    .on_press_maybe(
                        (!tracks.is_empty()).then(|| Message::ShufflePlayTracks(tracks.clone()))
                    ),
                ]
                .spacing(10)
                .padding(theme::pad4(6.0, 0.0, 0.0, 0.0)),
            ]
            .spacing(4)
            .width(Length::Fill),
        ]
        .spacing(20)
        .align_y(Alignment::Center),
    )
    .padding(16)
    .width(Length::Fill)
    .style(theme::card_style);

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let h_pad = if compact { 12.0 } else { 24.0 };
    let b_pad = (if compact { 196.0 } else { 112.0 }) + safe_bar_bottom;
    let mut col = Column::new()
        .spacing(16)
        .width(Length::Fill)
        .padding(theme::pad4(
            TOP_HEADER_SPACER + safe_top,
            h_pad + safe_right,
            b_pad,
            h_pad + safe_left,
        ))
        .push(collection_header);
    if let Some(banner) = view_library_sync_banner(app) {
        col = col.push(banner);
    }

    if *tab == LibraryTab::Local {
        let mut local_card_col = Column::new().spacing(10).push(
            row![
                button(
                    row![
                        icon_svg(Icon::Folder, 15.0, Color::WHITE),
                        text("Add folder")
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([9, 16])
                .style(move |_, s| theme::glass_pill_btn(true, Some(accent), s))
                .on_press(Message::PickLocalMusicFolder),
                button(
                    row![
                        icon_svg(Icon::Refresh, 15.0, TEXT_PRIMARY),
                        text("Rescan")
                            .font(FONT_MEDIUM)
                            .size(13)
                            .color(TEXT_PRIMARY),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([9, 16])
                .style(|_, s| theme::glass_pill_btn(false, None, s))
                .on_press(Message::TriggerLocalMusicScan),
                text(format!("{} folder(s) indexed", app.local_folders.len()))
                    .font(FONT_REGULAR)
                    .size(12.5)
                    .color(TEXT_SECONDARY)
                    .width(Length::Fill),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
        if !app.local_folders.is_empty() {
            let folder_row = app
                .local_folders
                .iter()
                .fold(Row::new().spacing(8), |r, folder| {
                    let label = std::path::Path::new(folder)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(folder.as_str());
                    let short_label = if label.chars().count() > 28 {
                        format!("{}…", label.chars().take(27).collect::<String>())
                    } else {
                        label.to_string()
                    };
                    r.push(
                        button(
                            row![
                                icon_svg(Icon::Folder, 13.0, TEXT_SECONDARY),
                                text(short_label).font(FONT_MEDIUM).size(12),
                                icon_svg(Icon::Close, 13.0, TEXT_SECONDARY),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .padding([6, 10])
                        .style(|_, s| theme::liquid_glass_chip_style(false, 14.0, s))
                        .on_press(Message::RemoveLocalMusicFolder(folder.clone())),
                    )
                });
            local_card_col = local_card_col.push(horizontal_drag_scrollable(folder_row));
        }
        col = col.push(
            container(local_card_col)
                .padding(12)
                .width(Length::Fill)
                .style(theme::card_style),
        );
    }

    let show_ranks = matches!(
        tab,
        LibraryTab::Top50 | LibraryTab::Monthly | LibraryTab::Weekly
    );
    if tracks.is_empty() {
        col = col.push(
            container(
                text(format!("No tracks in {} yet.", tab.label()))
                    .font(FONT_REGULAR)
                    .size(14)
                    .color(TEXT_SECONDARY),
            )
            .padding(20)
            .width(Length::Fill)
            .style(theme::card_style),
        );
    } else {
        let vis_range = super::state::library_visible_track_range(
            app.page_scroll_y,
            app.window_size.height,
            tracks.len(),
        );
        let shared_tracks: std::sync::Arc<[Track]> = std::sync::Arc::from(tracks.as_slice());
        for (idx, t) in tracks.iter().enumerate() {
            let row_el = compact_track_row_with_art_enqueue(
                app,
                t.clone(),
                std::sync::Arc::clone(&shared_tracks),
                idx,
                vis_range.contains(&idx),
            );
            if show_ranks {
                col = col.push(viewport_cull(
                    row![
                        container(
                            text(format!("{}", idx + 1))
                                .font(FONT_SEMIBOLD)
                                .size(13)
                                .color(TEXT_TERTIARY),
                        )
                        .width(Length::Fixed(28.0))
                        .align_x(Alignment::End),
                        container(row_el).width(Length::Fill),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                ));
            } else {
                col = col.push(viewport_cull(row_el));
            }
        }
    }

    let pull_cfg = matches!(
        app.route,
        Route::Home
            | Route::LibraryRoot
            | Route::Library(_)
            | Route::LibraryCategory(_)
            | Route::PlaylistDetail(_)
            | Route::Catalog { .. }
    )
    .then_some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = (if app.is_compact_layout() { 72.0 } else { 80.0 }) + safe_top;
    let scroller = scrollable(col)
        .id(home_scroll_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(theme::page_scrollbar_direction())
        .style(theme::page_scrollbar_style)
        .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y));

    if pull_cfg.is_some() {
        stack![
            vertical_drag_scrollable(scroller, pull_cfg),
            view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        vertical_drag_scrollable(scroller, None)
    }
}

pub fn view_playlist_detail<'a>(app: &'a RecordLabsApp, name: &'a str) -> Element<'a, Message> {
    let Some(pl) = app
        .library
        .snapshot()
        .playlists
        .iter()
        .find(|p| p.name == name)
    else {
        return container(
            text("Playlist not found")
                .font(FONT_MEDIUM)
                .size(15)
                .color(TEXT_SECONDARY),
        )
        .padding(theme::pad4(TOP_HEADER_SPACER, 24.0, 24.0, 24.0))
        .into();
    };

    let compact = app.is_compact_layout();
    let accent = app.effective_accent();
    let win_w = app.window_size.width.max(320.0);
    let can_play = !pl.tracks.is_empty();
    let lib_filter_q = app.active_library_filter_query();
    let filtered_tracks: Vec<(usize, &Track)> = match lib_filter_q.as_deref() {
        Some(q) => {
            let q_low = q.to_lowercase();
            pl.tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| matches_library_filter(t, &q_low))
                .collect()
        }
        None => pl.tracks.iter().enumerate().collect(),
    };

    if compact {
        let hero_h = (app.window_size.height * 0.50).max(260.0);
        let cover_url = pl.sidebar_artwork();
        let hero_cover: Element<'_, Message> = if let Some(u) = cover_url
            && let Some((sw, sh, rgba)) = app.lookup_artwork_rgba(u)
            && let Some(faded_h) = portrait_faded_artwork_handle(u, &rgba, sw, sh, win_w, hero_h)
        {
            iced_image(faded_h)
                .width(Length::Fill)
                .height(Length::Fixed(hero_h))
                .content_fit(ContentFit::Fill)
                .into()
        } else if let Some(u) = cover_url
            && let Some(img_h) = app.artwork_handle(Some(u))
        {
            iced_image(img_h)
                .width(Length::Fill)
                .height(Length::Fixed(hero_h))
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            container(artwork_box(app, cover_url, hero_h, 0.0, Icon::LibraryMusic))
                .width(Length::Fill)
                .height(Length::Fixed(hero_h))
                .align_x(Alignment::Center)
                .into()
        };
        let has_rgba_fade = cover_url.is_some_and(|u| app.lookup_artwork_rgba(u).is_some());
        let hero_scrim = container(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(hero_h)),
        )
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                if has_rgba_fade {
                    gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.38, Color::TRANSPARENT)
                        .add_stop(0.72, Color::from_rgba(0.0, 0.0, 0.0, 0.36))
                        .add_stop(0.90, Color::from_rgba(0.0, 0.0, 0.0, 0.14))
                        .add_stop(1.0, Color::TRANSPARENT)
                } else {
                    gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.36, Color::TRANSPARENT)
                        .add_stop(0.74, Color::from_rgba(0.0, 0.0, 0.0, 0.52))
                        .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.22))
                }
                .into(),
            )),
            ..Default::default()
        });
        let dur_str = format_total_duration(&pl.tracks);
        let summary = if dur_str.is_empty() {
            format!("{} songs", pl.song_total())
        } else {
            format!("{} songs • {dur_str}", pl.song_total())
        };
        let title_sz = if pl.name.chars().count() > 28 { 22 } else { 26 };
        let hero_text = container(
            column![
                text(pl.name.clone())
                    .font(FONT_BOLD)
                    .size(title_sz)
                    .color(Color::WHITE)
                    .align_x(iced::alignment::Horizontal::Center),
                text(summary)
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.70)),
            ]
            .spacing(4)
            .width(Length::Fill)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(hero_h))
        .align_x(Alignment::Center)
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(theme::pad4(0.0, 24.0, 12.0, 24.0));

        let hero_section = stack![hero_cover, hero_scrim, hero_text]
            .width(Length::Fill)
            .height(Length::Fixed(hero_h));

        let pill_btn = |icon: Icon, label: &'static str, msg: Option<Message>| {
            button(
                container(
                    row![
                        icon_svg(icon, 20.0, accent),
                        text(label).font(FONT_SEMIBOLD).size(16).color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .padding([0, 12])
            .width(Length::Fill)
            .height(Length::Fixed(50.0))
            .style(move |_, s| {
                let hovered = matches!(s, iced::widget::button::Status::Hovered);
                button::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        1.0,
                        1.0,
                        1.0,
                        if hovered { 0.24 } else { 0.16 },
                    ))),
                    border: Border {
                        radius: Radius::from(14.0),
                        ..Default::default()
                    },
                    text_color: Color::WHITE,
                    ..Default::default()
                }
            })
            .on_press_maybe(msg)
        };
        let shared_tracks: std::sync::Arc<[Track]> = std::sync::Arc::from(pl.tracks.as_slice());
        let play_shuffle_row = row![
            pill_btn(
                Icon::Play,
                "Play",
                can_play.then(|| Message::PlaySharedQueueList(
                    std::sync::Arc::clone(&shared_tracks),
                    0
                )),
            ),
            pill_btn(
                Icon::Shuffle,
                "Shuffle",
                can_play
                    .then(|| Message::ShuffleSharedTracks(std::sync::Arc::clone(&shared_tracks))),
            ),
        ]
        .spacing(12)
        .width(Length::Fill)
        .padding(theme::pad4(16.0, 24.0, 12.0, 24.0));

        let mut track_col = Column::new().spacing(0).width(Length::Fill);
        if let Some(banner) = view_library_sync_banner(app) {
            track_col =
                track_col.push(container(banner).padding(theme::pad4(4.0, 24.0, 8.0, 24.0)));
        }
        if filtered_tracks.is_empty() {
            track_col = track_col.push(
                container(
                    container(
                        text(if lib_filter_q.is_some() {
                            "No matching songs in this playlist."
                        } else {
                            "This playlist is empty. Add songs from any track menu."
                        })
                        .font(FONT_REGULAR)
                        .size(13)
                        .color(Color::from_rgba(1.0, 1.0, 1.0, 0.72)),
                    )
                    .padding(20)
                    .width(Length::Fill)
                    .style(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.10))),
                        border: Border {
                            color: Color::from_rgba(1.0, 1.0, 1.0, 0.14),
                            width: 1.0,
                            radius: Radius::from(12.0),
                        },
                        ..Default::default()
                    }),
                )
                .padding(theme::pad4(4.0, 24.0, 4.0, 24.0)),
            );
        } else {
            let total = filtered_tracks.len();
            let virtualize = total > 40;
            let row_h = 78.0_f32;
            let win = if virtualize {
                virtual_track_window(
                    app.page_scroll_y,
                    app.window_size.height,
                    hero_h + 78.0,
                    row_h,
                    total,
                )
            } else {
                0..total
            };
            let vis_range = super::state::collection_visible_track_range(
                app.page_scroll_y,
                app.window_size.height,
                hero_h + 78.0,
                total,
            );
            if virtualize && win.start > 0 {
                track_col = track_col.push(
                    Space::new()
                        .width(Length::Fill)
                        .height(Length::Fixed(win.start as f32 * row_h)),
                );
            }
            for pos in win.clone() {
                let (orig_idx, t) = filtered_tracks[pos];
                let row_el = collection_track_row_with_remove(
                    app,
                    t.clone(),
                    std::sync::Arc::clone(&shared_tracks),
                    orig_idx,
                    false,
                    "",
                    1.0,
                    Some(pl.name.clone()),
                    vis_range.contains(&pos),
                );
                track_col = track_col.push(viewport_cull(if virtualize {
                    container(row_el)
                        .width(Length::Fill)
                        .height(Length::Fixed(row_h))
                        .align_y(Alignment::Center)
                        .into()
                } else {
                    row_el
                }));
            }
            if virtualize && win.end < total {
                track_col = track_col.push(
                    Space::new()
                        .width(Length::Fill)
                        .height(Length::Fixed((total - win.end) as f32 * row_h)),
                );
            }
        }

        let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
        let portrait_col = column![
            hero_section,
            play_shuffle_row,
            container(track_col)
                .width(Length::Fill)
                .padding(theme::pad4(
                    4.0,
                    safe_right,
                    180.0 + safe_bar_bottom,
                    safe_left
                )),
        ]
        .width(Length::Fill);

        let pull_cfg = Some(PullRefreshConfig {
            at_top: app.page_scroll_y <= 1.0,
            pull_offset: app.pull_refresh_offset,
        });
        let scroll_view = stack![
            vertical_drag_scrollable(
                scrollable(portrait_col)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .direction(theme::page_scrollbar_direction())
                    .style(theme::page_scrollbar_style)
                    .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
                pull_cfg,
            ),
            view_pull_refresh_ball(app, app.page_refreshing(), 72.0 + safe_top),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        return stack![
            render_collection_ambient_backdrop(app, cover_url, 1.0),
            scroll_view,
            portrait_catalog_top_overlay(app, Some(ActiveModal::PlaylistMenu(pl.name.clone()))),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    }

    let art_sz = 168.0;
    let art = artwork_box(app, pl.sidebar_artwork(), art_sz, 14.0, Icon::LibraryMusic);
    let hero = container(
        row![
            art,
            column![
                text(humanize_privacy(&pl.privacy))
                    .font(FONT_SEMIBOLD)
                    .size(11)
                    .color(TEXT_TERTIARY),
                text(pl.name.clone())
                    .font(FONT_BOLD)
                    .size(28)
                    .color(TEXT_PRIMARY),
                if rl_jvm::is_blank(&pl.description) {
                    text(format!("{} songs", pl.song_total()))
                } else {
                    text(format!("{} · {} songs", pl.description, pl.song_total()))
                }
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
                row![
                    button(
                        row![
                            icon_svg(Icon::Play, 16.0, Color::WHITE),
                            text("Play")
                                .font(FONT_SEMIBOLD)
                                .size(13)
                                .color(Color::WHITE),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .padding([9, 20])
                    .style(move |_, s| theme::glass_pill_btn(true, Some(accent), s))
                    .on_press_maybe(can_play.then(|| Message::PlayQueueList(pl.tracks.clone(), 0))),
                    button(
                        container(icon_svg(Icon::Shuffle, 17.0, TEXT_PRIMARY))
                            .width(Length::Fixed(36.0))
                            .height(Length::Fixed(36.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .padding(0)
                    .style(|_, s| theme::glass_circle_btn(false, None, s))
                    .on_press_maybe(
                        can_play.then(|| Message::ShufflePlayTracks(pl.tracks.clone()))
                    ),
                    liquid_glass(
                        button(
                            container(icon_svg(Icon::MoreHoriz, 18.0, TEXT_PRIMARY))
                                .width(Length::Fixed(36.0))
                                .height(Length::Fixed(36.0))
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center),
                        )
                        .padding(0)
                        .style(|_, s| theme::liquid_glass_btn_style(0.16, s))
                        .on_press(Message::OpenContextMenuAtPointer(
                            ActiveModal::PlaylistMenu(pl.name.clone()),
                        )),
                        LiquidGlassMode::Clear,
                        -1.0,
                    )
                    .capture_layer(1),
                ]
                .spacing(10)
                .padding(theme::pad4(8.0, 0.0, 0.0, 0.0)),
            ]
            .spacing(6),
        ]
        .spacing(20)
        .align_y(Alignment::Center),
    )
    .padding(18)
    .width(Length::Fill)
    .style(move |_| theme::queue_drawer_tinted_style(Some(accent)));

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let h_pad = 24.0;
    let b_pad = 112.0 + safe_bar_bottom;
    let mut col = Column::new()
        .spacing(18)
        .width(Length::Fill)
        .padding(theme::pad4(
            TOP_HEADER_SPACER + safe_top,
            h_pad + safe_right,
            b_pad,
            h_pad + safe_left,
        ))
        .push(hero);
    if let Some(banner) = view_library_sync_banner(app) {
        col = col.push(banner);
    }

    if filtered_tracks.is_empty() {
        col = col.push(
            container(
                text(if lib_filter_q.is_some() {
                    "No matching songs in this playlist."
                } else {
                    "This playlist is empty. Add songs from any track menu."
                })
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
            )
            .padding(20)
            .width(Length::Fill)
            .style(theme::card_style),
        );
    } else {
        let shared_tracks: std::sync::Arc<[Track]> = std::sync::Arc::from(pl.tracks.as_slice());
        let total = filtered_tracks.len();
        let virtualize = total > 40;
        let row_h = 68.0_f32;
        let win = if virtualize {
            virtual_track_window(
                app.page_scroll_y,
                app.window_size.height,
                280.0,
                row_h,
                total,
            )
        } else {
            0..total
        };
        let vis_range = super::state::collection_visible_track_range(
            app.page_scroll_y,
            app.window_size.height,
            280.0,
            total,
        );
        if virtualize {
            let mut list_col = Column::new().spacing(0).width(Length::Fill);
            if win.start > 0 {
                list_col = list_col.push(
                    Space::new()
                        .width(Length::Fill)
                        .height(Length::Fixed(win.start as f32 * row_h)),
                );
            }
            for pos in win.clone() {
                let (orig_idx, t) = filtered_tracks[pos];
                list_col = list_col.push(viewport_cull(
                    container(
                        row![
                            container(compact_track_row_with_art_enqueue(
                                app,
                                t.clone(),
                                std::sync::Arc::clone(&shared_tracks),
                                orig_idx,
                                vis_range.contains(&pos),
                            ))
                            .width(Length::Fill),
                            button(icon_svg(Icon::Delete, 15.0, TEXT_TERTIARY))
                                .padding(8)
                                .style(|_, s| theme::icon_btn_style(s))
                                .on_press(Message::RemoveTrackFromPlaylist(
                                    pl.name.clone(),
                                    orig_idx
                                )),
                        ]
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .height(Length::Fixed(row_h))
                    .align_y(Alignment::Center),
                ));
            }
            if win.end < total {
                list_col = list_col.push(
                    Space::new()
                        .width(Length::Fill)
                        .height(Length::Fixed((total - win.end) as f32 * row_h)),
                );
            }
            col = col.push(list_col);
        } else {
            for (pos, (orig_idx, t)) in filtered_tracks.into_iter().enumerate() {
                col = col.push(viewport_cull(
                    row![
                        container(compact_track_row_with_art_enqueue(
                            app,
                            t.clone(),
                            std::sync::Arc::clone(&shared_tracks),
                            orig_idx,
                            vis_range.contains(&pos),
                        ))
                        .width(Length::Fill),
                        button(icon_svg(Icon::Delete, 15.0, TEXT_TERTIARY))
                            .padding(8)
                            .style(|_, s| theme::icon_btn_style(s))
                            .on_press(Message::RemoveTrackFromPlaylist(pl.name.clone(), orig_idx)),
                    ]
                    .align_y(Alignment::Center),
                ));
            }
        }
    }

    let pull_cfg = matches!(
        app.route,
        Route::Home
            | Route::LibraryRoot
            | Route::Library(_)
            | Route::LibraryCategory(_)
            | Route::PlaylistDetail(_)
            | Route::Catalog { .. }
    )
    .then_some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = (if app.is_compact_layout() { 72.0 } else { 80.0 }) + safe_top;
    let scroller = scrollable(col)
        .id(home_scroll_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(theme::page_scrollbar_direction())
        .style(theme::page_scrollbar_style)
        .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y));

    if pull_cfg.is_some() {
        stack![
            vertical_drag_scrollable(scroller, pull_cfg),
            view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        vertical_drag_scrollable(scroller, None)
    }
}

fn format_total_duration(tracks: &[Track]) -> String {
    let total_ms: i64 = tracks.iter().map(|t| t.duration_ms.max(0)).sum();
    if total_ms <= 0 {
        return String::new();
    }
    let total_secs = total_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins >= 60 {
        format!("{} hr {} min", mins / 60, mins % 60)
    } else {
        format!("{mins}:{secs:02}")
    }
}

fn catalog_item_kind(item: &CatalogItem) -> String {
    catalog_kind_for(Some(&item.browse_id), None, || {
        let lower = item.subtitle.to_lowercase();
        if lower.contains("artist") {
            "Artist".to_string()
        } else if lower.contains("playlist") {
            "Playlist".to_string()
        } else {
            "Album".to_string()
        }
    })
}

fn catalog_card_tile_sized<'a>(
    app: &'a RecordLabsApp,
    item: &'a CatalogItem,
    fallback_kind: Option<&'a str>,
    card_w: f32,
) -> Element<'a, Message> {
    let resolved_kind = fallback_kind
        .filter(|k| !rl_jvm::is_blank(k))
        .map(ToString::to_string)
        .unwrap_or_else(|| catalog_item_kind(item));
    let is_artist = resolved_kind.eq_ignore_ascii_case("Artist");
    let raw_art = artwork_box(
        app,
        item.artwork_url.as_deref(),
        card_w,
        if is_artist { 999.0 } else { 14.0 },
        if is_artist { Icon::Person } else { Icon::Album },
    );
    let art = flight_bounds(format!("src:{}", item.browse_id), raw_art);
    let title_cols = ((card_w / 7.4).floor() as usize).clamp(14, 32);
    let sub_cols = ((card_w / 6.8).floor() as usize).clamp(15, 34);
    let title_cut = clip_display_cols(&item.title, title_cols);
    let sub_cut = clip_display_cols(&item.subtitle, sub_cols);
    let tile_btn = button(
        column![
            art,
            text(title_cut)
                .font(FONT_SEMIBOLD)
                .size(13)
                .wrapping(text::Wrapping::None)
                .color(TEXT_PRIMARY),
            text(sub_cut)
                .font(FONT_REGULAR)
                .size(11.5)
                .wrapping(text::Wrapping::None)
                .color(TEXT_SECONDARY),
        ]
        .spacing(5)
        .width(Length::Fixed(card_w)),
    )
    .padding(6)
    .style(|_, s| theme::shelf_card_btn_style(s))
    .on_press(Message::Navigate(Route::Catalog {
        browse_id: item.browse_id.clone(),
        kind: resolved_kind.clone(),
        title: item.title.clone(),
        params: None,
    }));
    right_click_menu(
        tile_btn,
        ActiveModal::CollectionPageMenu {
            browse_id: item.browse_id.clone(),
            title: item.title.clone(),
            subtitle: item.subtitle.clone(),
            kind: resolved_kind,
            artwork_url: item.artwork_url.clone(),
            tracks: std::sync::Arc::from([]),
        },
    )
}

fn collection_ambient_palette(app: &RecordLabsApp, artwork_url: Option<&str>) -> [f32; 64] {
    if let Some(cached) = artwork_url
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .and_then(|u| app.artwork_cache.get(u))
    {
        return cached.palette;
    }
    let mut flat = [0.0_f32; 64];
    for c in 0..16 {
        let base = c * 4;
        flat[base] = 0.08;
        flat[base + 1] = 0.08;
        flat[base + 2] = 0.11;
        flat[base + 3] = 1.0;
    }
    flat
}

fn render_collection_ambient_backdrop<'a>(
    app: &'a RecordLabsApp,
    artwork_url: Option<&str>,
    alpha: f32,
) -> Element<'a, Message> {
    let a = alpha.clamp(0.0, 1.0);
    if app.flat_theme {
        return container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, a))),
                ..Default::default()
            })
            .into();
    }
    let palette = collection_ambient_palette(app, artwork_url);
    stack![
        container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::BLACK)),
                ..Default::default()
            }),
        shader(AmbientBackground {
            time_secs: app.ambient_time_secs,
            spread: 0.06,
            dim: 0.18,
            corner_radius: 0.0,
            alpha: a,
            palette,
        })
        .width(Length::Fill)
        .height(Length::Fill),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn portrait_catalog_top_overlay<'a>(
    app: &'a RecordLabsApp,
    more_modal: Option<ActiveModal>,
) -> Element<'a, Message> {
    let (safe_top, safe_right, _safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let circle_btn = |icon: Icon, msg: Message| -> Element<'a, Message> {
        liquid_glass(
            button(
                container(icon_svg(icon, 22.0, Color::WHITE))
                    .width(Length::Fixed(44.0))
                    .height(Length::Fixed(44.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .style(|_, s| theme::liquid_glass_btn_style(0.0, s))
            .on_press(msg),
            LiquidGlassMode::Clear,
            -1.0,
        )
        .capture_layer(1)
        .border_alpha(0.24)
        .fallback_tint(Color::from_rgb(0.18, 0.18, 0.21), 0.52)
        .into()
    };

    let mut top_row = Row::new()
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .push(circle_btn(Icon::ArrowBack, Message::NavigateBack))
        .push(Space::new().width(Length::Fill));
    if let Some(modal) = more_modal {
        top_row = top_row.push(circle_btn(
            Icon::MoreHoriz,
            Message::OpenContextMenuAtPointer(modal),
        ));
    }

    container(top_row)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Start)
        .padding(theme::pad4(
            16.0 + safe_top,
            16.0 + safe_right,
            0.0,
            16.0 + safe_left,
        ))
        .into()
}

pub fn view_catalog<'a>(
    app: &'a RecordLabsApp,
    browse_id: &'a str,
    kind: &'a str,
    title: &'a str,
    params: Option<&'a str>,
) -> Element<'a, Message> {
    let cache_key = catalog_cache_key(browse_id, params);
    let Some(page) = app.catalog_pages.get(&cache_key) else {
        let status = if app.catalog_loading.as_deref() == Some(cache_key.as_str()) {
            format!("Loading {title}…")
        } else {
            format!("Could not load {title}")
        };
        return container(
            text(status)
                .font(FONT_REGULAR)
                .size(14)
                .color(TEXT_SECONDARY),
        )
        .padding(theme::pad4(TOP_HEADER_SPACER, 24.0, 112.0, 24.0))
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    };

    if kind.eq_ignore_ascii_case("Artist") {
        return view_artist_page(app, browse_id, title, page);
    }
    if kind.eq_ignore_ascii_case("ArtistSongs") || kind.eq_ignore_ascii_case("Shelf") {
        return view_artist_shelf_page(app, kind, title, page);
    }
    view_collection_page(app, browse_id, kind, title, page)
}

fn is_placeholder_catalog_title(title: &str) -> bool {
    let t = rl_jvm::trim(title);
    rl_jvm::is_blank(t)
        || t.eq_ignore_ascii_case("Music")
        || t.to_ascii_lowercase().starts_with("unknown")
}

fn view_artist_page<'a>(
    app: &'a RecordLabsApp,
    browse_id: &'a str,
    title: &'a str,
    page: &'a CatalogPageData,
) -> Element<'a, Message> {
    let compact = app.is_compact_layout();
    let hero_title = if is_placeholder_catalog_title(&page.title) {
        title
    } else {
        &page.title
    };
    let hero_h = if compact {
        (app.window_size.height * 0.66).clamp(360.0, 720.0)
    } else {
        (app.window_size.height * 0.70).clamp(360.0, 1080.0)
    };
    let hero_banner_url = page
        .artwork_url
        .as_deref()
        .map(|u| artist_hero_banner_url(u, app.window_size.width));
    let hero_cached = hero_banner_url
        .as_deref()
        .and_then(|u| app.artwork_cache.get(u))
        .or_else(|| {
            page.artwork_url
                .as_deref()
                .and_then(|u| app.artwork_cache.get(u))
        });

    let win_w = app.window_size.width.max(320.0);
    let hero_rgba_opt = if compact {
        hero_banner_url
            .as_deref()
            .and_then(|u| app.lookup_artwork_rgba(u).map(|v| (u, v)))
            .or_else(|| {
                page.artwork_url
                    .as_deref()
                    .and_then(|u| app.lookup_artwork_rgba(u).map(|v| (u, v)))
            })
    } else {
        None
    };
    let has_compact_rgba_fade = hero_rgba_opt.is_some();

    let hero_bg: Element<'_, Message> = if let Some((u, (sw, sh, rgba))) = hero_rgba_opt
        && let Some(faded_h) = portrait_faded_artwork_handle(u, &rgba, sw, sh, win_w, hero_h)
    {
        iced_image(faded_h)
            .width(Length::Fill)
            .height(Length::Fixed(hero_h))
            .content_fit(ContentFit::Fill)
            .into()
    } else if let Some(cached) = hero_cached {
        Canvas::new(ArtistBannerCanvas {
            handle: cached.handle.clone(),
            img_w: cached.width,
            img_h: cached.height,
        })
        .width(Length::Fill)
        .height(Length::Fixed(hero_h))
        .into()
    } else {
        container(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(hero_h)),
        )
        .width(Length::Fill)
        .height(Length::Fixed(hero_h))
        .style(|_| container::Style {
            background: Some(Background::Gradient(
                gradient::Linear::new(Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::from_rgb8(0x28, 0x26, 0x30))
                    .add_stop(1.0, Color::from_rgb8(0x0D, 0x0D, 0x0D))
                    .into(),
            )),
            ..Default::default()
        })
        .into()
    };

    let scrim = container(
        Space::new()
            .width(Length::Fill)
            .height(Length::Fixed(hero_h)),
    )
    .width(Length::Fill)
    .height(Length::Fixed(hero_h))
    .style(move |_| container::Style {
        background: Some(Background::Gradient(
            if compact {
                if has_compact_rgba_fade {
                    gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.38, Color::TRANSPARENT)
                        .add_stop(0.72, Color::from_rgba(0.0, 0.0, 0.0, 0.36))
                        .add_stop(0.90, Color::from_rgba(0.0, 0.0, 0.0, 0.14))
                        .add_stop(1.0, Color::TRANSPARENT)
                } else {
                    gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.36, Color::TRANSPARENT)
                        .add_stop(0.74, Color::from_rgba(0.0, 0.0, 0.0, 0.52))
                        .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.22))
                }
            } else {
                gradient::Linear::new(Radians(std::f32::consts::PI))
                    .add_stop(0.0, Color::TRANSPARENT)
                    .add_stop(0.48, Color::from_rgba(0.0, 0.0, 0.0, 0.22))
                    .add_stop(0.80, Color::from_rgba(0.0, 0.0, 0.0, 0.82))
                    .add_stop(1.0, Color::BLACK)
            }
            .into(),
        )),
        ..Default::default()
    });

    let heading_el: Element<'_, Message> =
        if let Some(Some((logo_handle, lw_px, lh_px))) = app.artist_logos.get(browse_id) {
            let (lw, lh) =
                fit_artist_logo_size(*lw_px, *lh_px, compact || app.window_size.width < 960.0);
            container(
                iced_image(logo_handle.clone())
                    .width(Length::Fixed(lw))
                    .height(Length::Fixed(lh))
                    .content_fit(ContentFit::Contain),
            )
            .padding(theme::pad4(0.0, 0.0, 6.0, 0.0))
            .into()
        } else {
            text(hero_title)
                .font(FONT_BOLD)
                .size(48)
                .color(Color::WHITE)
                .into()
        };

    let subscribed = app.library.is_saved_collection(browse_id);
    let top_songs_tracks: Vec<Track> = page
        .shelves
        .iter()
        .find(|s| is_top_songs_shelf_title(&s.title))
        .map(|s| {
            s.items
                .iter()
                .filter_map(|it| match it {
                    CatalogShelfItem::Track(t) => Some(t.clone()),
                    CatalogShelfItem::Catalog(_) => None,
                })
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| page.tracks.clone());

    let mut action_row = Row::new().spacing(10).align_y(Alignment::Center).push(
        button(
            row![
                icon_svg(
                    if subscribed { Icon::Check } else { Icon::Add },
                    15.0,
                    if subscribed {
                        Color::BLACK
                    } else {
                        Color::WHITE
                    },
                ),
                text(if subscribed {
                    "Subscribed"
                } else {
                    "Subscribe"
                })
                .font(FONT_SEMIBOLD)
                .size(13)
                .color(if subscribed {
                    Color::BLACK
                } else {
                    Color::WHITE
                }),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([9, 18])
        .style(move |_, s| {
            if subscribed {
                button::Style {
                    background: Some(Background::Color(Color::WHITE)),
                    border: Border {
                        radius: Radius::from(20.0),
                        ..Default::default()
                    },
                    text_color: Color::BLACK,
                    ..Default::default()
                }
            } else {
                theme::glass_pill_btn(false, None, s)
            }
        })
        .on_press(Message::ToggleSaveCollection {
            browse_id: browse_id.to_string(),
            title: hero_title.to_string(),
            subtitle: page.subtitle.clone(),
            kind: "Artist".into(),
            artwork_url: page.artwork_url.clone(),
        }),
    );

    if let Some(first_song) = top_songs_tracks.first() {
        action_row = action_row
            .push(
                button(
                    row![
                        icon_svg(Icon::Radio, 15.0, Color::WHITE),
                        text("Radio")
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([9, 18])
                .style(|_, s| theme::glass_pill_btn(false, None, s))
                .on_press(Message::StartRadio(first_song.clone())),
            )
            .push(
                button(
                    row![
                        icon_svg(Icon::Shuffle, 15.0, Color::WHITE),
                        text("Shuffle")
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([9, 18])
                .style(|_, s| theme::glass_pill_btn(false, None, s))
                .on_press(Message::ShufflePlayTracks(top_songs_tracks.clone())),
            );
    }

    let mut overlay_meta = Column::new().spacing(8).push(heading_el);
    if !rl_jvm::is_blank(&page.subtitle) {
        overlay_meta = overlay_meta.push(
            text(page.subtitle.clone())
                .font(FONT_MEDIUM)
                .size(13.5)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.78)),
        );
    }
    overlay_meta = overlay_meta.push(action_row.wrap());

    let hero_pad = if compact { 18.0 } else { 28.0 };
    let hero_section = stack![
        hero_bg,
        scrim,
        container(overlay_meta)
            .width(Length::Fill)
            .height(Length::Fixed(hero_h))
            .align_y(iced::alignment::Vertical::Bottom)
            .padding(theme::pad4(24.0, hero_pad, 20.0, hero_pad)),
    ];

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let h_pad = if compact { 14.0 } else { 24.0 };
    let b_pad = (if compact { 196.0 } else { 112.0 }) + safe_bar_bottom;
    let mut body = Column::new()
        .spacing(26)
        .width(Length::Fill)
        .padding(theme::pad4(
            16.0,
            h_pad + safe_right,
            b_pad,
            h_pad + safe_left,
        ));

    let mut rendered_top_songs = false;
    for shelf in &page.shelves {
        let is_top_songs = is_top_songs_shelf_title(&shelf.title);
        if is_top_songs {
            rendered_top_songs = true;
            let tracks: Vec<Track> = shelf
                .items
                .iter()
                .filter_map(|it| match it {
                    CatalogShelfItem::Track(t) => Some(t.clone()),
                    CatalogShelfItem::Catalog(_) => None,
                })
                .collect();
            if tracks.is_empty() {
                continue;
            }
            body = body.push(view_artist_top_songs_section(
                app,
                hero_title,
                &shelf.title,
                &tracks,
                shelf.more_endpoint.as_deref(),
                shelf.more_params.as_deref(),
            ));
        } else {
            body = body.push(view_artist_catalog_shelf_section(app, hero_title, shelf));
        }
    }

    if !rendered_top_songs && !page.tracks.is_empty() {
        body = body.push(view_artist_top_songs_section(
            app,
            hero_title,
            "Top songs",
            &page.tracks,
            None,
            None,
        ));
    }

    if page.shelves.is_empty() && !page.albums.is_empty() {
        body = body.push(catalog_shelf_row(app, "Releases", "album", &page.albums));
    }

    if !rl_jvm::is_blank(&page.description) {
        body = body.push(
            column![
                text("About").font(FONT_BOLD).size(20).color(TEXT_PRIMARY),
                text(page.description.clone())
                    .font(FONT_REGULAR)
                    .size(13.5)
                    .color(TEXT_SECONDARY),
            ]
            .spacing(8),
        );
    }

    let pull_cfg = Some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = (if compact { 72.0 } else { 80.0 }) + safe_top;
    let scroll_el = stack![
        container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::BLACK)),
                ..Default::default()
            }),
        vertical_drag_scrollable(
            scrollable(column![hero_section, body].width(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .direction(theme::page_scrollbar_direction())
                .style(theme::page_scrollbar_style)
                .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
            pull_cfg,
        ),
        view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    if compact {
        stack![scroll_el, portrait_catalog_top_overlay(app, None)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        scroll_el.into()
    }
}

fn view_artist_top_songs_section<'a>(
    app: &'a RecordLabsApp,
    artist_title: &'a str,
    heading: &'a str,
    tracks: &[Track],
    more_endpoint: Option<&'a str>,
    more_params: Option<&'a str>,
) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let show_all_btn: Element<'_, Message> = if let Some(ep) = more_endpoint {
        button(text("Show all").font(FONT_MEDIUM).size(12).color(accent))
            .padding([4, 10])
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::Navigate(Route::Catalog {
                browse_id: ep.to_string(),
                kind: "ArtistSongs".into(),
                title: format!("{artist_title} · {heading}"),
                params: more_params.map(ToString::to_string),
            }))
            .into()
    } else {
        Space::new().width(1).height(1).into()
    };

    let header = row![
        text(heading)
            .font(FONT_BOLD)
            .size(21)
            .color(TEXT_PRIMARY)
            .width(Length::Fill),
        show_all_btn,
    ]
    .align_y(Alignment::Center);

    let avail_w = browse_list_panel_avail_width(app);
    let col_w = if app.is_compact_layout() {
        (avail_w * 0.88).clamp(240.0, 320.0)
    } else {
        adaptive_panel_width(avail_w, 400.0, 16.0)
    };
    let mut cols = Row::new().spacing(16);
    for (chunk_idx, chunk) in tracks.chunks(4).enumerate() {
        let mut group = Column::new().spacing(6).width(Length::Fixed(col_w));
        for (offset, tr) in chunk.iter().enumerate() {
            let abs_idx = chunk_idx * 4 + offset;
            group = group.push(track_row_with_swipe(
                app,
                tr.clone(),
                tracks.to_vec(),
                abs_idx,
                false,
            ));
        }
        cols = cols.push(group);
    }

    column![header, horizontal_drag_scrollable(cols)]
        .spacing(12)
        .into()
}

fn view_artist_catalog_shelf_section<'a>(
    app: &'a RecordLabsApp,
    artist_title: &'a str,
    shelf: &'a CatalogShelf,
) -> Element<'a, Message> {
    let accent = app.effective_accent();
    let show_all_btn: Element<'_, Message> = if let Some(ref ep) = shelf.more_endpoint {
        button(text("Show All").font(FONT_MEDIUM).size(12).color(accent))
            .padding([4, 10])
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::Navigate(Route::Catalog {
                browse_id: ep.clone(),
                kind: "Shelf".into(),
                title: format!("{artist_title} · {}", shelf.title),
                params: shelf.more_params.clone(),
            }))
            .into()
    } else {
        Space::new().width(1).height(1).into()
    };

    let header = row![
        text(shelf.title.clone())
            .font(FONT_BOLD)
            .size(21)
            .color(TEXT_PRIMARY)
            .width(Length::Fill),
        show_all_btn,
    ]
    .align_y(Alignment::Center);

    let shelf_tracks: std::sync::Arc<[Track]> = std::sync::Arc::from(
        shelf
            .items
            .iter()
            .filter_map(|it| match it {
                CatalogShelfItem::Track(t) => Some(t.clone()),
                CatalogShelfItem::Catalog(_) => None,
            })
            .collect::<Vec<_>>(),
    );

    let card_w = if app.is_compact_layout() {
        148.0
    } else {
        adaptive_card_width(browse_avail_width(app), 180.0, 270.0, 14.0)
    };
    let mut r = Row::new().spacing(14);
    for item in &shelf.items {
        match item {
            CatalogShelfItem::Catalog(cat) => {
                r = r.push(viewport_cull(catalog_card_tile_sized(
                    app, cat, None, card_w,
                )));
            }
            CatalogShelfItem::Track(tr) => {
                let idx = shelf_tracks.iter().position(|t| t.id == tr.id).unwrap_or(0);
                let art = artwork_box(
                    app,
                    tr.artwork_url.as_deref(),
                    card_w,
                    12.0,
                    Icon::AudioFile,
                );
                let title_cols = ((card_w / 7.4).floor() as usize).clamp(14, 32);
                let sub_cols = ((card_w / 6.8).floor() as usize).clamp(15, 34);
                let title_cut = clip_display_cols(&tr.title, title_cols);
                let artist_cut = clip_display_cols(&tr.artist, sub_cols);
                let track_card = button(
                    column![
                        art,
                        text(title_cut)
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .wrapping(text::Wrapping::None)
                            .color(TEXT_PRIMARY),
                        clickable_artist_text(artist_cut, Some(tr.clone()), 11.5, TEXT_SECONDARY,),
                    ]
                    .spacing(5)
                    .width(Length::Fixed(card_w)),
                )
                .padding(6)
                .style(|_, s| theme::shelf_card_btn_style(s))
                .on_press(Message::PlaySharedQueueList(
                    std::sync::Arc::clone(&shelf_tracks),
                    idx,
                ));
                r = r.push(viewport_cull(right_click_menu(
                    track_card,
                    ActiveModal::TrackMenu(tr.clone()),
                )));
            }
        }
    }

    column![header, horizontal_drag_scrollable(r)]
        .spacing(12)
        .into()
}

fn view_artist_shelf_page<'a>(
    app: &'a RecordLabsApp,
    _kind: &'a str,
    title: &'a str,
    page: &'a CatalogPageData,
) -> Element<'a, Message> {
    let page_title = if rl_jvm::is_blank(&page.title) || page.title == "Unknown " {
        title
    } else {
        &page.title
    };
    let count_label = match (page.tracks.len(), page.albums.len()) {
        (t, a) if t > 0 && a > 0 => format!("{t} songs · {a} items"),
        (t, 0) if t > 0 => format!("{t} songs"),
        (_, a) => format!("{a} items"),
    };
    let mut header_col = Column::new()
        .spacing(8)
        .push(
            text(page_title)
                .font(FONT_BOLD)
                .size(28)
                .color(TEXT_PRIMARY),
        )
        .push(
            text(count_label)
                .font(FONT_REGULAR)
                .size(13)
                .color(TEXT_SECONDARY),
        );

    let shared_tracks: std::sync::Arc<[Track]> = std::sync::Arc::from(page.tracks.as_slice());
    if !page.tracks.is_empty() {
        let accent = app.effective_accent();
        header_col = header_col.push(
            row![
                button(
                    row![
                        icon_svg(Icon::Play, 15.0, Color::WHITE),
                        text("Play all")
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([9, 18])
                .style(move |_, s| theme::glass_pill_btn(true, Some(accent), s))
                .on_press(Message::PlaySharedQueueList(
                    std::sync::Arc::clone(&shared_tracks),
                    0
                )),
                button(
                    row![
                        icon_svg(Icon::Shuffle, 15.0, Color::WHITE),
                        text("Shuffle")
                            .font(FONT_SEMIBOLD)
                            .size(13)
                            .color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([9, 18])
                .style(|_, s| theme::glass_pill_btn(false, None, s))
                .on_press(Message::ShuffleSharedTracks(std::sync::Arc::clone(
                    &shared_tracks
                ))),
            ]
            .spacing(10),
        );
    }

    let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
    let compact = app.is_compact_layout();
    let h_pad = if compact { 16.0 } else { 24.0 };
    let t_pad = (if compact { 68.0 } else { TOP_HEADER_SPACER }) + safe_top;
    let b_pad = (if compact { 196.0 } else { 112.0 }) + safe_bar_bottom;
    let mut col = Column::new()
        .spacing(16)
        .width(Length::Fill)
        .padding(theme::pad4(
            t_pad,
            h_pad + safe_right,
            b_pad,
            h_pad + safe_left,
        ))
        .push(header_col);

    if !page.tracks.is_empty() {
        let vis_range = super::state::collection_visible_track_range(
            app.page_scroll_y,
            app.window_size.height,
            t_pad + 120.0,
            page.tracks.len(),
        );
        for (idx, t) in page.tracks.iter().enumerate() {
            col = col.push(viewport_cull(compact_track_row_with_art_enqueue(
                app,
                t.clone(),
                std::sync::Arc::clone(&shared_tracks),
                idx,
                vis_range.contains(&idx),
            )));
        }
    }
    if !page.albums.is_empty() {
        let avail_w = browse_avail_width(app);
        let cols_count = if compact {
            2
        } else {
            ((avail_w + 14.0) / (190.0 + 14.0)).floor().clamp(3.0, 7.0) as usize
        };
        let card_w = if compact {
            ((avail_w - 14.0) / 2.0).clamp(120.0, 240.0)
        } else {
            ((avail_w - 14.0 * (cols_count.saturating_sub(1) as f32)) / cols_count as f32)
                .clamp(160.0, 270.0)
        };
        for chunk in page.albums.chunks(cols_count) {
            let mut r = Row::new().spacing(14).width(Length::Fill);
            for item in chunk {
                r = r.push(
                    container(catalog_card_tile_sized(app, item, None, card_w))
                        .width(Length::FillPortion(1)),
                );
            }
            for _ in chunk.len()..cols_count {
                r = r.push(Space::new().width(Length::FillPortion(1)));
            }
            col = col.push(r);
        }
    }

    let pull_cfg = Some(PullRefreshConfig {
        at_top: app.page_scroll_y <= 1.0,
        pull_offset: app.pull_refresh_offset,
    });
    let top_inset = (if compact { 72.0 } else { 80.0 }) + safe_top;
    let scroll_el = stack![
        vertical_drag_scrollable(
            scrollable(col)
                .width(Length::Fill)
                .height(Length::Fill)
                .direction(theme::page_scrollbar_direction())
                .style(theme::page_scrollbar_style)
                .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
            pull_cfg,
        ),
        view_pull_refresh_ball(app, app.page_refreshing(), top_inset),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    if compact {
        stack![scroll_el, portrait_catalog_top_overlay(app, None)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        scroll_el.into()
    }
}

#[allow(clippy::too_many_arguments)]
fn collection_track_row<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    queue_context: std::sync::Arc<[Track]>,
    index: usize,
    is_album: bool,
    year_hint: &'a str,
    ca: f32,
    enqueue_art: bool,
) -> Element<'a, Message> {
    collection_track_row_with_remove(
        app,
        track,
        queue_context,
        index,
        is_album,
        year_hint,
        ca,
        None,
        enqueue_art,
    )
}

#[allow(clippy::too_many_arguments)]
fn collection_track_row_with_remove<'a>(
    app: &'a RecordLabsApp,
    track: Track,
    queue_context: std::sync::Arc<[Track]>,
    index: usize,
    is_album: bool,
    year_hint: &'a str,
    ca: f32,
    remove_from_playlist: Option<String>,
    enqueue_art: bool,
) -> Element<'a, Message> {
    let compact = app.is_compact_layout();
    let is_current = app.current_track.as_ref().map(|t| t.id.as_str()) == Some(&track.id);
    let liked = app.is_liked(&track.id);
    let num_label = text(format!("{}", index + 1))
        .font(FONT_MEDIUM)
        .size(13)
        .color(if is_current {
            Color::from_rgba(BLUE_ACCENT.r, BLUE_ACCENT.g, BLUE_ACCENT.b, ca)
        } else if compact {
            Color::from_rgba(1.0, 1.0, 1.0, 0.65 * ca)
        } else {
            Color::from_rgba(
                TEXT_TERTIARY.r,
                TEXT_TERTIARY.g,
                TEXT_TERTIARY.b,
                TEXT_TERTIARY.a * ca,
            )
        })
        .width(Length::Fixed(if compact { 26.0 } else { 28.0 }))
        .align_x(if compact {
            iced::alignment::Horizontal::Center
        } else {
            iced::alignment::Horizontal::Right
        });

    let sub_color = if is_current {
        Color::from_rgba(BLUE_ACCENT.r, BLUE_ACCENT.g, BLUE_ACCENT.b, ca)
    } else if compact {
        Color::from_rgba(1.0, 1.0, 1.0, 0.68 * ca)
    } else {
        Color::from_rgba(
            TEXT_SECONDARY.r,
            TEXT_SECONDARY.g,
            TEXT_SECONDARY.b,
            TEXT_SECONDARY.a * ca,
        )
    };
    let avail_text_w = if compact {
        (app.window_size.width - 178.0 - if liked { 16.0 } else { 0.0 }).max(120.0)
    } else {
        ((app.window_size.width * 0.52) - 210.0 - if liked { 16.0 } else { 0.0 }).max(220.0)
    };
    let title_cols =
        ((avail_text_w / 7.8).floor() as usize).clamp(16, if compact { 36 } else { 56 });
    let sub_cols = ((avail_text_w / 6.7).floor() as usize).clamp(18, if compact { 42 } else { 64 });

    let mut sub_row = Row::new().align_y(Alignment::Center);
    if is_album && compact {
        let dur = if track.duration_ms > 0 {
            format!(" · {}", format_duration(track.duration_ms))
        } else {
            String::new()
        };
        let dur_cols = display_cols(&dur);
        let artist_budget = if dur_cols > 0 && sub_cols > dur_cols + 6 {
            sub_cols - dur_cols
        } else {
            sub_cols
        };
        if !rl_jvm::is_blank(&track.artist) {
            sub_row = sub_row.push(clickable_artist_text(
                clip_display_cols(&track.artist, artist_budget),
                Some(track.clone()),
                12.0,
                sub_color,
            ));
        }
        if !dur.is_empty() && sub_cols > dur_cols + 6 {
            sub_row = sub_row.push(
                text(dur)
                    .font(FONT_REGULAR)
                    .size(12)
                    .wrapping(text::Wrapping::None)
                    .color(sub_color),
            );
        }
    } else {
        let has_artist = !rl_jvm::is_blank(&track.artist);
        let mut tail_parts: Vec<&str> = Vec::new();
        if !rl_jvm::is_blank(&track.album) {
            tail_parts.push(&track.album);
        }
        if (!compact || tail_parts.is_empty()) && !rl_jvm::is_blank(year_hint) {
            tail_parts.push(year_hint);
        }
        let raw_tail = tail_parts.join(" • ");
        let has_tail = !raw_tail.is_empty();
        if has_artist && has_tail {
            let artist_raw_cols = display_cols(&track.artist);
            let tail_raw_cols = display_cols(&raw_tail);
            if artist_raw_cols + 3 + tail_raw_cols <= sub_cols {
                sub_row = sub_row.push(clickable_artist_text(
                    clip_display_cols(&track.artist, artist_raw_cols),
                    Some(track.clone()),
                    12.0,
                    sub_color,
                ));
                sub_row = sub_row.push(
                    text(format!(
                        " • {}",
                        clip_display_cols(&raw_tail, tail_raw_cols)
                    ))
                    .font(FONT_REGULAR)
                    .size(12)
                    .wrapping(text::Wrapping::None)
                    .color(sub_color),
                );
            } else {
                let artist_budget = (sub_cols * 55 / 100).max(10).min(artist_raw_cols);
                let tail_budget = sub_cols.saturating_sub(artist_budget + 3);
                if tail_budget < 6 {
                    sub_row = sub_row.push(clickable_artist_text(
                        clip_display_cols(&track.artist, sub_cols),
                        Some(track.clone()),
                        12.0,
                        sub_color,
                    ));
                } else {
                    sub_row = sub_row.push(clickable_artist_text(
                        clip_display_cols(&track.artist, artist_budget),
                        Some(track.clone()),
                        12.0,
                        sub_color,
                    ));
                    sub_row = sub_row.push(
                        text(format!(" • {}", clip_display_cols(&raw_tail, tail_budget)))
                            .font(FONT_REGULAR)
                            .size(12)
                            .wrapping(text::Wrapping::None)
                            .color(sub_color),
                    );
                }
            }
        } else if has_artist {
            sub_row = sub_row.push(clickable_artist_text(
                clip_display_cols(&track.artist, sub_cols),
                Some(track.clone()),
                12.0,
                sub_color,
            ));
        } else if has_tail {
            sub_row = sub_row.push(
                text(clip_display_cols(&raw_tail, sub_cols))
                    .font(FONT_REGULAR)
                    .size(12)
                    .wrapping(text::Wrapping::None)
                    .color(sub_color),
            );
        }
    }
    let mut trail = Row::new().spacing(2).align_y(Alignment::Center);
    if liked {
        trail = trail.push(icon_svg(
            Icon::FavoriteFilled,
            14.0,
            Color::from_rgba(LIKE_RED.r, LIKE_RED.g, LIKE_RED.b, ca),
        ));
    }
    if let Some(pl_name) = remove_from_playlist {
        trail = trail.push(
            button(icon_svg(
                Icon::Delete,
                16.0,
                Color::from_rgba(1.0, 1.0, 1.0, 0.62 * ca),
            ))
            .padding(6)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::RemoveTrackFromPlaylist(pl_name, index)),
        );
    }
    trail = trail.push(
        button(icon_svg(
            Icon::MoreVert,
            18.0,
            if compact {
                Color::from_rgba(1.0, 1.0, 1.0, 0.72 * ca)
            } else {
                Color::from_rgba(
                    TEXT_SECONDARY.r,
                    TEXT_SECONDARY.g,
                    TEXT_SECONDARY.b,
                    TEXT_SECONDARY.a * ca,
                )
            },
        ))
        .padding(if compact { 6 } else { 8 })
        .style(|_, s| theme::icon_btn_style(s))
        .on_press(Message::OpenModal(ActiveModal::TrackMenu(track.clone()))),
    );

    let full_row: Element<'_, Message> = if compact {
        let card_content = Row::new()
            .spacing(12)
            .align_y(Alignment::Center)
            .push(super::chrome::artwork_box_deferred(
                app,
                track.artwork_url.as_deref(),
                52.0,
                8.0,
                Icon::AudioFile,
                enqueue_art,
            ))
            .push(
                column![title_with_explicit(&track, 14.0, Some(title_cols)), sub_row]
                    .spacing(2)
                    .width(Length::Fill),
            );
        let play_btn = button(card_content)
            .padding([8, 10])
            .width(Length::Fill)
            .style(|_, s| theme::icon_btn_style(s))
            .on_press(Message::PlaySharedQueueList(queue_context, index));
        let glass_card = container(
            row![play_btn, trail]
                .spacing(2)
                .padding(theme::pad4(0.0, 4.0, 0.0, 2.0))
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                1.0,
                1.0,
                1.0,
                if is_current { 0.18 * ca } else { 0.12 * ca },
            ))),
            border: Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.14 * ca),
                width: 1.0,
                radius: Radius::from(12.0),
            },
            ..Default::default()
        });
        container(
            row![num_label, glass_card]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding(theme::pad4(3.0, 16.0, 3.0, 10.0))
        .into()
    } else {
        let mut row_content = Row::new()
            .spacing(12)
            .align_y(Alignment::Center)
            .push(num_label)
            .push(super::chrome::artwork_box_deferred(
                app,
                track.artwork_url.as_deref(),
                52.0,
                6.0,
                Icon::AudioFile,
                enqueue_art,
            ))
            .push(
                column![title_with_explicit(&track, 14.0, Some(title_cols)), sub_row]
                    .spacing(2)
                    .width(Length::Fill),
            );
        if track.duration_ms > 0 {
            row_content = row_content.push(
                text(format_duration(track.duration_ms))
                    .font(FONT_REGULAR)
                    .size(12)
                    .color(Color::from_rgba(
                        TEXT_TERTIARY.r,
                        TEXT_TERTIARY.g,
                        TEXT_TERTIARY.b,
                        TEXT_TERTIARY.a * ca,
                    )),
            );
        }
        let play_btn = button(row_content)
            .padding([7, 10])
            .width(Length::Fill)
            .style(move |_, s| theme::row_btn_style(is_current, s))
            .on_press(Message::PlaySharedQueueList(queue_context, index));
        row![play_btn, trail]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
    };

    swipe_play_next(
        full_row,
        app.effective_accent(),
        true,
        Message::EnqueueNext(track.clone()),
    )
    .on_more(Message::OpenContextMenuAtPointer(ActiveModal::TrackMenu(
        track,
    )))
    .into()
}

pub(crate) fn virtual_track_window(
    scroll_y: f32,
    viewport_h: f32,
    header_off: f32,
    row_h: f32,
    total: usize,
) -> std::ops::Range<usize> {
    if total <= 40 || row_h <= 1.0 {
        return 0..total;
    }
    let rel_top = (scroll_y - header_off).max(0.0);
    let first_vis = (rel_top / row_h).floor() as usize;
    let vis_count = (viewport_h.max(400.0) / row_h).ceil() as usize + 2;
    let start = first_vis.min(total).saturating_sub(15);
    let end = (first_vis + vis_count + 25).min(total);
    start..end
}

fn view_collection_page<'a>(
    app: &'a RecordLabsApp,
    browse_id: &'a str,
    kind: &'a str,
    title: &'a str,
    page: &'a CatalogPageData,
) -> Element<'a, Message> {
    view_collection_page_for_flight(app, browse_id, kind, title, page, 1.0, false)
}

fn view_collection_page_for_flight<'a>(
    app: &'a RecordLabsApp,
    browse_id: &'a str,
    kind: &'a str,
    title: &'a str,
    page: &'a CatalogPageData,
    content_alpha: f32,
    hide_static_cover: bool,
) -> Element<'a, Message> {
    let is_album = kind.eq_ignore_ascii_case("Album") || browse_id.starts_with("MPREb_");
    let ca = content_alpha.clamp(0.0, 1.0);
    let hero_title = if is_placeholder_catalog_title(&page.title) {
        title
    } else {
        &page.title
    };
    let sub = if !rl_jvm::is_blank(&page.artist) && !rl_jvm::is_blank(&page.year) {
        format!("{} • {}", page.artist, page.year)
    } else if !rl_jvm::is_blank(&page.artist) {
        page.artist.clone()
    } else if !rl_jvm::is_blank(&page.subtitle) {
        page.subtitle.clone()
    } else {
        kind.to_string()
    };

    let dur_str = format_total_duration(&page.tracks);
    let summary = if page.tracks.is_empty() {
        kind.to_string()
    } else if dur_str.is_empty() {
        format!("{} songs", page.tracks.len())
    } else {
        format!("{} songs • {dur_str}", page.tracks.len())
    };

    let compact = app.is_compact_layout();
    let shared_tracks: std::sync::Arc<[Track]> = std::sync::Arc::from(page.tracks.as_slice());
    let tp = Color::from_rgba(
        TEXT_PRIMARY.r,
        TEXT_PRIMARY.g,
        TEXT_PRIMARY.b,
        TEXT_PRIMARY.a * ca,
    );
    let ts = Color::from_rgba(
        TEXT_SECONDARY.r,
        TEXT_SECONDARY.g,
        TEXT_SECONDARY.b,
        TEXT_SECONDARY.a * ca,
    );
    let tt = Color::from_rgba(
        TEXT_TERTIARY.r,
        TEXT_TERTIARY.g,
        TEXT_TERTIARY.b,
        TEXT_TERTIARY.a * ca,
    );

    let left_meta: Element<'a, Message> = if compact {
        Space::new().width(0).height(0).into()
    } else {
        let saved = app.library.is_saved_collection(browse_id);
        let cover_inner: Element<'_, Message> = if hide_static_cover {
            Space::new()
                .width(Length::Fixed(280.0))
                .height(Length::Fixed(280.0))
                .into()
        } else {
            artwork_box(app, page.artwork_url.as_deref(), 280.0, 12.0, Icon::Album)
        };
        let cover = flight_bounds(format!("dst:{browse_id}"), cover_inner);

        let artist_el: Element<'a, Message> = if !rl_jvm::is_blank(&page.artist) {
            button(text(sub.clone()).font(FONT_MEDIUM).size(14).color(ts))
                .padding([2, 6])
                .style(|_, s| theme::icon_btn_style(s))
                .on_press(Message::OpenTrackArtist(Track {
                    id: String::new(),
                    title: String::new(),
                    artist: page.artist.clone(),
                    album: String::new(),
                    streams: String::new(),
                    artwork_url: None,
                    duration_ms: 0,
                    explicit: false,
                    music_video_type: None,
                    is_official: false,
                    local_path: None,
                }))
                .into()
        } else {
            text(sub.clone())
                .font(FONT_MEDIUM)
                .size(14)
                .color(ts)
                .into()
        };

        let actions = row![
            button(
                container(icon_svg(
                    if saved {
                        Icon::FavoriteFilled
                    } else {
                        Icon::Favorite
                    },
                    20.0,
                    if saved {
                        Color::from_rgba(LIKE_RED.r, LIKE_RED.g, LIKE_RED.b, LIKE_RED.a * ca)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, ca)
                    },
                ))
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .padding(0)
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::ToggleSaveCollection {
                browse_id: browse_id.to_string(),
                title: hero_title.to_string(),
                subtitle: sub.clone(),
                kind: kind.to_string(),
                artwork_url: page.artwork_url.clone(),
            }),
            button(
                container(icon_svg(
                    Icon::Play,
                    34.0,
                    Color::from_rgba(1.0, 1.0, 1.0, ca)
                ))
                .width(Length::Fixed(64.0))
                .height(Length::Fixed(64.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .padding(0)
            .style(move |_, _| button::Style {
                background: Some(Background::Color(Color::from_rgba(0.80, 0.0, 0.0, ca))),
                border: Border {
                    radius: Radius::from(32.0),
                    ..Default::default()
                },
                text_color: Color::from_rgba(1.0, 1.0, 1.0, ca),
                ..Default::default()
            })
            .on_press_maybe(if page.tracks.is_empty() {
                None
            } else {
                Some(Message::PlaySharedQueueList(
                    std::sync::Arc::clone(&shared_tracks),
                    0,
                ))
            }),
            button(
                container(icon_svg(
                    Icon::MoreVert,
                    20.0,
                    Color::from_rgba(1.0, 1.0, 1.0, ca)
                ))
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .padding(0)
            .style(|_, s| theme::glass_pill_btn(false, None, s))
            .on_press(Message::OpenContextMenuAtPointer(
                ActiveModal::CollectionPageMenu {
                    browse_id: browse_id.to_string(),
                    title: hero_title.to_string(),
                    subtitle: sub.clone(),
                    kind: kind.to_string(),
                    artwork_url: page.artwork_url.clone(),
                    tracks: std::sync::Arc::clone(&shared_tracks),
                },
            )),
        ]
        .spacing(16)
        .align_y(Alignment::Center);

        let title_sz_landscape = if hero_title.chars().count() > 28 {
            26
        } else {
            32
        };
        let mut lm = Column::new()
            .spacing(8)
            .align_x(Alignment::Center)
            .push(cover)
            .push(Space::new().height(12))
            .push(
                text(hero_title)
                    .font(FONT_BOLD)
                    .size(title_sz_landscape)
                    .color(tp)
                    .align_x(iced::alignment::Horizontal::Center),
            )
            .push(artist_el)
            .push(text(summary.clone()).font(FONT_REGULAR).size(13).color(tt));

        if !rl_jvm::is_blank(&page.subtitle) && page.subtitle != sub {
            lm = lm.push(
                text(page.subtitle.clone())
                    .font(FONT_REGULAR)
                    .size(12.5)
                    .color(tt)
                    .align_x(iced::alignment::Horizontal::Center),
            );
        }

        lm.push(Space::new().height(10)).push(actions).into()
    };

    let header_off = if compact {
        (app.window_size.height * 0.50).max(260.0) + 78.0
    } else {
        120.0
    };
    let total = page.tracks.len();
    let virtualize = total > 40;
    let row_h = if compact { 78.0_f32 } else { 68.0_f32 };
    let win = if virtualize {
        virtual_track_window(
            app.page_scroll_y,
            app.window_size.height,
            header_off,
            row_h,
            total,
        )
    } else {
        0..total
    };
    let vis_range = super::state::collection_visible_track_range(
        app.page_scroll_y,
        app.window_size.height,
        header_off,
        total,
    );
    let mut track_col = Column::new()
        .spacing(if virtualize || compact { 0 } else { 4 })
        .width(Length::Fill);
    if virtualize && win.start > 0 {
        track_col = track_col.push(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(win.start as f32 * row_h)),
        );
    }
    for idx in win.clone() {
        let t = &page.tracks[idx];
        let row_el = collection_track_row(
            app,
            t.clone(),
            std::sync::Arc::clone(&shared_tracks),
            idx,
            is_album,
            &page.year,
            ca,
            vis_range.contains(&idx),
        );
        track_col = track_col.push(viewport_cull(if virtualize {
            container(row_el)
                .width(Length::Fill)
                .height(Length::Fixed(row_h))
                .align_y(Alignment::Center)
                .into()
        } else {
            row_el
        }));
    }
    if virtualize && win.end < total {
        track_col = track_col.push(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed((total - win.end) as f32 * row_h)),
        );
    }
    if !page.albums.is_empty() {
        track_col = track_col.push(Space::new().height(16));
        track_col = track_col.push(catalog_shelf_row(app, "More", "Album", &page.albums));
    }

    let bg_layer: Element<'_, Message> = if !compact
        && page.artwork_url.as_deref().is_some()
        && page.artwork_url.as_deref() == app.current_blur_url.as_deref()
        && let Some(blur_h) = app.current_queue_blur_handle()
    {
        iced_image(blur_h)
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Cover)
            .opacity(0.42 * ca)
            .into()
    } else {
        render_collection_ambient_backdrop(app, page.artwork_url.as_deref(), ca)
    };

    let scrim_layer: Element<'_, Message> = if compact {
        Space::new().width(0).height(0).into()
    } else {
        container(Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Gradient(
                    gradient::Linear::new(Radians(std::f32::consts::FRAC_PI_2))
                        .add_stop(0.0, Color::from_rgba(0.0, 0.0, 0.0, 0.50 * ca))
                        .add_stop(0.50, Color::from_rgba(0.0, 0.0, 0.0, 0.80 * ca))
                        .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.95 * ca))
                        .into(),
                )),
                ..Default::default()
            })
            .into()
    };

    let foreground: Element<'_, Message> = if ca <= 0.01 {
        Space::new().width(Length::Fill).height(Length::Fill).into()
    } else if !compact && app.window_size.width >= 860.0 {
        let right_scroll = vertical_drag_scrollable(
            scrollable(
                container(track_col)
                    .width(Length::Fill)
                    .padding(theme::pad4(112.0, 32.0, 168.0, 8.0)),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .direction(theme::page_scrollbar_direction())
            .style(theme::page_scrollbar_style)
            .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
            Some(PullRefreshConfig {
                at_top: app.page_scroll_y <= 1.0,
                pull_offset: app.pull_refresh_offset,
            }),
        );

        let split_view = row![
            container(left_meta)
                .width(Length::FillPortion(9))
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .padding(theme::pad4(64.0, 20.0, 120.0, 28.0)),
            container(right_scroll)
                .width(Length::FillPortion(11))
                .height(Length::Fill),
        ]
        .spacing(24)
        .width(Length::Fill)
        .height(Length::Fill);

        stack![
            split_view,
            view_pull_refresh_ball(app, app.page_refreshing(), 80.0),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else if compact {
        let accent = app.effective_accent();
        let win_w = app.window_size.width.max(320.0);
        let hero_h = (app.window_size.height * 0.50).max(260.0);
        let url_opt = page.artwork_url.as_deref();
        let has_rgba_fade = url_opt.is_some_and(|u| app.lookup_artwork_rgba(u).is_some());
        let hero_cover: Element<'_, Message> = if hide_static_cover {
            Space::new()
                .width(Length::Fixed(win_w))
                .height(Length::Fixed(hero_h))
                .into()
        } else if let Some(u) = url_opt
            && let Some((sw, sh, rgba)) = app.lookup_artwork_rgba(u)
            && let Some(faded_h) = portrait_faded_artwork_handle(u, &rgba, sw, sh, win_w, hero_h)
        {
            iced_image(faded_h)
                .width(Length::Fill)
                .height(Length::Fixed(hero_h))
                .content_fit(ContentFit::Fill)
                .opacity(ca)
                .into()
        } else if let Some(img_h) = url_opt.and_then(|u| app.artwork_handle(Some(u))) {
            iced_image(img_h)
                .width(Length::Fill)
                .height(Length::Fixed(hero_h))
                .content_fit(ContentFit::Cover)
                .opacity(ca)
                .into()
        } else {
            container(artwork_box(app, url_opt, hero_h, 0.0, Icon::Album))
                .width(Length::Fill)
                .height(Length::Fixed(hero_h))
                .align_x(Alignment::Center)
                .into()
        };
        let hero_art = flight_bounds(format!("dst:{browse_id}"), hero_cover);
        let hero_scrim = container(
            Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(hero_h)),
        )
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                if has_rgba_fade {
                    gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.38, Color::TRANSPARENT)
                        .add_stop(0.72, Color::from_rgba(0.0, 0.0, 0.0, 0.36 * ca))
                        .add_stop(0.90, Color::from_rgba(0.0, 0.0, 0.0, 0.14 * ca))
                        .add_stop(1.0, Color::TRANSPARENT)
                } else {
                    gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.36, Color::TRANSPARENT)
                        .add_stop(0.74, Color::from_rgba(0.0, 0.0, 0.0, 0.52 * ca))
                        .add_stop(1.0, Color::from_rgba(0.0, 0.0, 0.0, 0.22 * ca))
                }
                .into(),
            )),
            ..Default::default()
        });
        let title_sz = if hero_title.chars().count() > 28 {
            22
        } else {
            26
        };
        let white_ca = Color::from_rgba(1.0, 1.0, 1.0, ca);
        let hero_artist_el: Element<'_, Message> = if is_album && !rl_jvm::is_blank(&page.artist) {
            clickable_link_wrapper_colored(
                text(page.artist.clone())
                    .font(FONT_MEDIUM)
                    .size(18)
                    .color(white_ca),
                white_ca,
                Message::OpenTrackArtist(Track {
                    id: String::new(),
                    title: String::new(),
                    artist: page.artist.clone(),
                    album: String::new(),
                    streams: String::new(),
                    artwork_url: None,
                    duration_ms: 0,
                    explicit: false,
                    music_video_type: None,
                    is_official: false,
                    local_path: None,
                }),
            )
        } else {
            Space::new().width(0).height(0).into()
        };
        let portrait_sub = if !rl_jvm::is_blank(&page.subtitle) && !is_album {
            page.subtitle.clone()
        } else {
            summary.clone()
        };
        let hero_text = container(
            column![
                text(hero_title)
                    .font(FONT_BOLD)
                    .size(title_sz)
                    .color(white_ca)
                    .align_x(iced::alignment::Horizontal::Center),
                hero_artist_el,
                text(portrait_sub)
                    .font(FONT_REGULAR)
                    .size(13)
                    .color(Color::from_rgba(1.0, 1.0, 1.0, 0.70 * ca))
                    .align_x(iced::alignment::Horizontal::Center),
            ]
            .spacing(3)
            .width(Length::Fill)
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(hero_h))
        .align_x(Alignment::Center)
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(theme::pad4(0.0, 24.0, 12.0, 24.0));

        let hero_section = stack![hero_art, hero_scrim, hero_text]
            .width(Length::Fill)
            .height(Length::Fixed(hero_h));

        let pill_btn = |icon: Icon, label: &'static str, msg: Option<Message>| {
            button(
                container(
                    row![
                        icon_svg(icon, 20.0, fade_accent(accent, ca)),
                        text(label).font(FONT_SEMIBOLD).size(16).color(white_ca),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .padding([0, 12])
            .width(Length::Fill)
            .height(Length::Fixed(50.0))
            .style(move |_, s| {
                let hovered = matches!(s, iced::widget::button::Status::Hovered);
                button::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        1.0,
                        1.0,
                        1.0,
                        (if hovered { 0.24 } else { 0.16 }) * ca,
                    ))),
                    border: Border {
                        radius: Radius::from(14.0),
                        ..Default::default()
                    },
                    text_color: white_ca,
                    ..Default::default()
                }
            })
            .on_press_maybe(msg)
        };
        let play_shuffle_row = row![
            pill_btn(
                Icon::Play,
                "Play",
                (!page.tracks.is_empty()).then(|| Message::PlaySharedQueueList(
                    std::sync::Arc::clone(&shared_tracks),
                    0
                )),
            ),
            pill_btn(
                Icon::Shuffle,
                "Shuffle",
                (!page.tracks.is_empty())
                    .then(|| Message::ShuffleSharedTracks(std::sync::Arc::clone(&shared_tracks))),
            ),
        ]
        .spacing(12)
        .width(Length::Fill)
        .padding(theme::pad4(16.0, 24.0, 12.0, 24.0));

        let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
        let portrait_col = column![
            hero_section,
            play_shuffle_row,
            container(track_col)
                .width(Length::Fill)
                .padding(theme::pad4(
                    4.0,
                    safe_right,
                    180.0 + safe_bar_bottom,
                    safe_left
                )),
        ]
        .width(Length::Fill);

        let pull_cfg = Some(PullRefreshConfig {
            at_top: app.page_scroll_y <= 1.0,
            pull_offset: app.pull_refresh_offset,
        });
        stack![
            vertical_drag_scrollable(
                scrollable(portrait_col)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .direction(theme::page_scrollbar_direction())
                    .style(theme::page_scrollbar_style)
                    .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
                pull_cfg,
            ),
            view_pull_refresh_ball(app, app.page_refreshing(), 72.0 + safe_top),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        let (safe_top, safe_right, safe_bar_bottom, safe_left) = app.safe_bar_insets();
        let pull_cfg = Some(PullRefreshConfig {
            at_top: app.page_scroll_y <= 1.0,
            pull_offset: app.pull_refresh_offset,
        });
        stack![
            vertical_drag_scrollable(
                scrollable(
                    container(
                        column![
                            container(left_meta)
                                .width(Length::Fill)
                                .align_x(Alignment::Center),
                            track_col,
                        ]
                        .spacing(24),
                    )
                    .width(Length::Fill)
                    .padding(theme::pad4(
                        TOP_HEADER_SPACER + 12.0 + safe_top,
                        24.0 + safe_right,
                        112.0 + safe_bar_bottom,
                        24.0 + safe_left
                    )),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .direction(theme::page_scrollbar_direction())
                .style(theme::page_scrollbar_style)
                .on_scroll(|vp| Message::PageScrolled(vp.absolute_offset().y)),
                pull_cfg,
            ),
            view_pull_refresh_ball(app, app.page_refreshing(), 80.0 + safe_top),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    };

    if compact && ca > 0.01 {
        let more_modal = ActiveModal::CollectionPageMenu {
            browse_id: browse_id.to_string(),
            title: hero_title.to_string(),
            subtitle: sub,
            kind: kind.to_string(),
            artwork_url: page.artwork_url.clone(),
            tracks: std::sync::Arc::clone(&shared_tracks),
        };
        stack![
            bg_layer,
            scrim_layer,
            foreground,
            portrait_catalog_top_overlay(app, Some(more_modal)),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        stack![bg_layer, scrim_layer, foreground]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn fade_accent(c: Color, alpha: f32) -> Color {
    Color::from_rgba(c.r, c.g, c.b, c.a * alpha)
}

#[cfg(test)]
mod tests {
    use super::{
        HorizontalDragScrollState, HorizontalDragStep, PageScrollGate, QueueScrollLockState,
        RecordLabsApp, ScrollLockAction, ScrollRenderContext, adaptive_panel_width,
        browse_avail_width, browse_list_panel_avail_width, intersects_viewport_margin,
        virtual_track_window,
    };
    use iced::{Point, Rectangle, Size};

    #[test]
    fn horizontal_drag_works_inside_vertically_scrolled_shelf() {
        // Simulate a Listen again shelf positioned at y = 500 in scrollable content space
        // (while the viewport is scrolled down 400px, so window y = 100..260).
        let bounds = Rectangle::new(Point::new(20.0, 500.0), Size::new(600.0, 180.0));
        let mut st = HorizontalDragScrollState {
            pressed: true,
            dragging: false,
            press_x: 300.0,
            press_y: 560.0,
            last_x: 300.0,
            press_epoch: 1,
            ..Default::default()
        };

        // Cursor moves left by 24px inside content space (cursor.position() is already translated).
        let step1 = st.step_cursor_move(bounds, Point::new(276.0, 561.0));
        assert!(st.pressed);
        assert!(st.dragging);
        assert_eq!(
            step1,
            HorizontalDragStep::Drag {
                just_started: true,
                dx: -24.0,
                clamped_cursor: Point::new(276.0, 561.0),
            }
        );

        let step2 = st.step_cursor_move(bounds, Point::new(240.0, 562.0));
        assert_eq!(
            step2,
            HorizontalDragStep::Drag {
                just_started: false,
                dx: -36.0,
                clamped_cursor: Point::new(240.0, 562.0),
            }
        );
    }

    #[test]
    fn queue_scroll_lock_stops_at_anchor_and_releases_on_fresh_push_or_hard_push() {
        let mut lock = QueueScrollLockState::default();
        let lock_y = 250.0;

        // Scrolling up from y=320 with 100px impulse clamps to the 70px distance to lock_y.
        assert_eq!(
            lock.step(320.0, lock_y, 100.0, 1.5, 1_000),
            ScrollLockAction::ClampTo(70.0)
        );
        assert!(lock.at_lock);
        assert!(!lock.released);

        // Immediately continuing the same upward stream (< 250ms) is swallowed at lock_y.
        assert_eq!(
            lock.step(lock_y, lock_y, 60.0, 1.0, 1_080),
            ScrollLockAction::Swallow
        );
        assert!(!lock.released);

        // After pausing > 250ms, a fresh push of >= 0.75 notch releases the lock cleanly.
        assert_eq!(
            lock.step(lock_y, lock_y, 60.0, 1.0, 1_400),
            ScrollLockAction::PassThrough
        );
        assert!(lock.released);

        // Scrolling back down past lock_y re-arms the lock for the next trip up.
        assert_eq!(
            lock.step(lock_y + 40.0, lock_y, -50.0, 0.8, 1_500),
            ScrollLockAction::PassThrough
        );
        assert!(!lock.released);
        assert!(!lock.at_lock);

        // Sustained continuous pushing (>= 12 notches over >= 1500ms) also releases.
        assert_eq!(
            lock.step(lock_y, lock_y, 40.0, 0.5, 2_000),
            ScrollLockAction::Swallow
        );
        assert_eq!(
            lock.step(lock_y, lock_y, 40.0, 6.0, 2_100),
            ScrollLockAction::Swallow
        );
        assert_eq!(
            lock.step(lock_y, lock_y, 40.0, 6.0, 3_600),
            ScrollLockAction::PassThrough
        );
        assert!(lock.released);
    }

    #[test]
    fn list_shelf_panel_width_is_consistent_with_queue_open_or_closed() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        for (w, h) in [(2560.0_f32, 1440.0_f32), (1920.0_f32, 1080.0_f32)] {
            app.window_size = Size::new(w, h);
            app.global_queue_open = false;
            let closed_w = adaptive_panel_width(browse_list_panel_avail_width(&app), 380.0, 16.0);
            let closed_cat_w =
                adaptive_panel_width(browse_list_panel_avail_width(&app), 400.0, 16.0);

            app.global_queue_open = true;
            app.global_queue_anim = 1.0;
            let open_w = adaptive_panel_width(browse_list_panel_avail_width(&app), 380.0, 16.0);
            let open_cat_w = adaptive_panel_width(browse_list_panel_avail_width(&app), 400.0, 16.0);
            let open_legacy_w = adaptive_panel_width(browse_avail_width(&app), 380.0, 16.0);

            assert!((closed_w - open_w).abs() < 0.01);
            assert!((closed_cat_w - open_cat_w).abs() < 0.01);
            assert!((closed_w - open_legacy_w).abs() < 0.01);
        }
    }

    #[test]
    fn browse_avail_width_animates_smoothly_with_queue_drawer() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = Size::new(1920.0, 1080.0);
        app.global_queue_open = false;
        app.global_queue_anim = 0.0;
        let closed_w = browse_avail_width(&app);

        app.global_queue_open = true;
        app.global_queue_anim = 0.5;
        let mid_w = browse_avail_width(&app);

        app.global_queue_anim = 1.0;
        let open_w = browse_avail_width(&app);

        assert!(closed_w > mid_w && mid_w > open_w);
    }

    #[test]
    fn page_scroll_gate_suppresses_mid_scroll_rebuilds_and_flushes_at_rest() {
        let mut gate = super::PageScrollGate::default();
        let ctx = super::ScrollRenderContext {
            scroll_token: 1,
            compact: true,
            header_h: 96.0,
            track_art_step_px: 0.0,
            home_scroll_to_top_active: false,
            page_scroll_y: 0.0,
            compact_dock_collapsed: false,
        };
        let mut out = Vec::new();
        gate.push_if_needed(0.0, ctx, &mut out);
        assert_eq!(out, vec![0.0]);
        out.clear();

        // Crosses >4px + >6px collapse threshold -> emits
        gate.push_if_needed(12.0, ctx, &mut out);
        assert_eq!(out, vec![12.0]);
        out.clear();

        // Crosses header_h=96 -> emits
        gate.push_if_needed(120.0, ctx, &mut out);
        assert_eq!(out, vec![120.0]);
        out.clear();

        // Mid-page steady downward scrolling -> 100% suppressed!
        for y in [180.0_f32, 320.0, 640.0, 1200.0] {
            gate.push_if_needed(y, ctx, &mut out);
            assert!(out.is_empty(), "mid-scroll y={y} must not rebuild view()");
        }

        // Direction reversal upward by >6px -> emits turn anchor + new y immediately!
        gate.push_if_needed(1190.0, ctx, &mut out);
        assert_eq!(out, vec![1200.0, 1190.0]);
        out.clear();

        // Further upward mid-scroll -> suppressed until rest flush
        gate.push_if_needed(1120.0, ctx, &mut out);
        assert!(out.is_empty());
        assert_eq!(gate.take_flush(ctx), Some(1120.0));
    }

    #[test]
    fn viewport_margin_and_art_step_gating_work() {
        let vp = Rectangle {
            x: 0.0,
            y: 100.0,
            width: 400.0,
            height: 800.0,
        };
        assert!(intersects_viewport_margin(
            Rectangle {
                x: 10.0,
                y: 80.0,
                width: 100.0,
                height: 20.0,
            },
            &vp,
            24.0
        ));
        assert!(intersects_viewport_margin(
            Rectangle {
                x: 10.0,
                y: 920.0,
                width: 100.0,
                height: 40.0,
            },
            &vp,
            24.0
        ));
        assert!(!intersects_viewport_margin(
            Rectangle {
                x: 10.0,
                y: 950.0,
                width: 100.0,
                height: 40.0,
            },
            &vp,
            24.0
        ));
        assert!(!intersects_viewport_margin(
            Rectangle {
                x: 450.0,
                y: 200.0,
                width: 100.0,
                height: 100.0,
            },
            &vp,
            24.0
        ));

        for (step, mid, trigger) in [(360.0_f32, 300.0_f32, 400.0_f32), (240.0, 200.0, 280.0)] {
            let mut gate = PageScrollGate::default();
            let ctx = ScrollRenderContext {
                scroll_token: 2,
                compact: true,
                header_h: 96.0,
                track_art_step_px: step,
                home_scroll_to_top_active: false,
                page_scroll_y: 0.0,
                compact_dock_collapsed: false,
            };
            let mut out = Vec::new();
            gate.push_if_needed(0.0, ctx, &mut out);
            gate.push_if_needed(120.0, ctx, &mut out);
            out.clear();

            gate.push_if_needed(120.0 + mid, ctx, &mut out);
            assert!(out.is_empty(), "step={step} mid delta {mid} must suppress");

            gate.push_if_needed(120.0 + trigger, ctx, &mut out);
            assert_eq!(out, vec![120.0 + trigger]);
            out.clear();

            gate.push_if_needed(120.0 + trigger + 60.0, ctx, &mut out);
            assert!(out.is_empty());
            assert_eq!(gate.take_flush(ctx), Some(120.0 + trigger + 60.0));
        }
    }

    #[test]
    fn virtual_track_window_preserves_total_height_and_buffers() {
        // Small lists (<= 40) never virtualize
        assert_eq!(virtual_track_window(0.0, 800.0, 400.0, 78.0, 40), 0..40);
        assert_eq!(virtual_track_window(500.0, 800.0, 400.0, 78.0, 12), 0..12);

        // Large list at top
        let total = 548usize;
        let row_h = 78.0_f32;
        let top_win = virtual_track_window(0.0, 800.0, 400.0, row_h, total);
        assert_eq!(top_win.start, 0);
        assert!(top_win.end > 30 && top_win.end < 60);
        let top_h = (top_win.start + top_win.len() + (total - top_win.end)) as f32 * row_h;
        assert!((top_h - total as f32 * row_h).abs() < 0.01);

        // Large list scrolled mid-way (around row 200)
        let scroll_y = 400.0 + 200.0 * row_h;
        let mid_win = virtual_track_window(scroll_y, 800.0, 400.0, row_h, total);
        assert_eq!(mid_win.start, 185);
        assert!(mid_win.end >= 235 && mid_win.end <= 245);
        let mid_h = (mid_win.start + mid_win.len() + (total - mid_win.end)) as f32 * row_h;
        assert!((mid_h - total as f32 * row_h).abs() < 0.01);

        // Large list scrolled past bottom
        let bot_win = virtual_track_window(99_999.0, 800.0, 400.0, row_h, total);
        assert_eq!(bot_win.end, total);
        assert_eq!(bot_win.start, total - 15);
    }

    #[test]
    fn context_menu_touch_hit_uses_scrolled_layout_coords_and_viewport() {
        let bounds =
            iced::Rectangle::new(iced::Point::new(20.0, 900.0), iced::Size::new(350.0, 72.0));
        let viewport =
            iced::Rectangle::new(iced::Point::new(0.0, 700.0), iced::Size::new(400.0, 600.0));
        // Raw window position (y=240) would miss bounds (y=900), while translated layout_pos (y=940) hits.
        assert!(!super::context_menu_touch_hit(
            bounds,
            &viewport,
            iced::Point::new(100.0, 240.0)
        ));
        assert!(super::context_menu_touch_hit(
            bounds,
            &viewport,
            iced::Point::new(100.0, 940.0)
        ));
        // Clipped outside viewport must reject even if inside widget bounds.
        let clipped_vp =
            iced::Rectangle::new(iced::Point::new(0.0, 100.0), iced::Size::new(400.0, 500.0));
        assert!(!super::context_menu_touch_hit(
            bounds,
            &clipped_vp,
            iced::Point::new(100.0, 940.0)
        ));
    }

    #[test]
    fn horizontal_drag_activates_on_diagonal_thumb_swipe_and_yields_to_vertical() {
        let bounds =
            iced::Rectangle::new(iced::Point::new(0.0, 400.0), iced::Size::new(400.0, 180.0));
        // Diagonal horizontal swipe (dx=6, dy=4) must claim horizontal drag immediately.
        let mut h = super::HorizontalDragScrollState {
            pressed: true,
            press_x: 100.0,
            press_y: 450.0,
            last_x: 100.0,
            ..Default::default()
        };
        assert!(matches!(
            h.step_cursor_move(bounds, iced::Point::new(106.0, 454.0)),
            super::HorizontalDragStep::Drag {
                just_started: true,
                ..
            }
        ));
        super::HORIZONTAL_DRAG_ACTIVE.store(false, std::sync::atomic::Ordering::Release);

        // Steep vertical swipe (dx=2, dy=10) must yield to vertical scroll.
        let mut v = super::HorizontalDragScrollState {
            pressed: true,
            press_x: 100.0,
            press_y: 450.0,
            last_x: 100.0,
            ..Default::default()
        };
        assert!(matches!(
            v.step_cursor_move(bounds, iced::Point::new(102.0, 460.0)),
            super::HorizontalDragStep::PassThrough
        ));
        assert!(!v.pressed);
    }

    #[test]
    fn vertical_drag_scroll_mouse_survives_multi_step_drag_and_resets_flag() {
        // Simulate step 1 of mouse vertical drag setting TOUCH_SCROLL_ACTIVE=true.
        // Step 2 must NOT self-abort when `dragging` is already true.
        let mut dragging = false;
        let should_abort = |is_dragging: bool, touch_active: bool| !is_dragging && touch_active;

        // Before drag begins, an active touch scroll from another widget blocks mouse drag.
        super::set_touch_scroll_active(true);
        assert!(should_abort(dragging, super::is_touch_scroll_active()));

        // Fresh press clears stale touch scroll flag.
        super::set_touch_scroll_active(false);
        assert!(!should_abort(dragging, super::is_touch_scroll_active()));

        // Drag step 1 activates the flag.
        dragging = true;
        super::set_touch_scroll_active(true);
        // Drag step 2..5 continue cleanly without self-aborting.
        for _ in 0..4 {
            assert!(!should_abort(dragging, super::is_touch_scroll_active()));
        }
        // Release/abort clears the flag cleanly.
        super::set_touch_scroll_active(false);
        assert!(!super::is_touch_scroll_active());
    }

    #[test]
    fn context_menu_right_click_resolves_window_cursor_not_scrolled_layout_pos() {
        let scrolled_bounds =
            iced::Rectangle::new(iced::Point::new(300.0, 920.0), iced::Size::new(220.0, 260.0));
        let scrolled_vp =
            iced::Rectangle::new(iced::Point::new(0.0, 600.0), iced::Size::new(1920.0, 1080.0));
        let layout_pos = iced::Point::new(410.0, 1050.0);
        let win_pos = iced::Point::new(410.0, 450.0);

        // Hit-test must pass in scrolled layout space & viewport.
        assert!(super::context_menu_touch_hit(
            scrolled_bounds,
            &scrolled_vp,
            layout_pos
        ));
        // Clipped outside viewport must reject.
        let other_vp =
            iced::Rectangle::new(iced::Point::new(0.0, 0.0), iced::Size::new(1920.0, 400.0));
        assert!(!super::context_menu_touch_hit(
            scrolled_bounds,
            &other_vp,
            layout_pos
        ));

        // Window-space cursor overrides scrolled layout coords.
        crate::app::note_global_cursor(win_pos);
        let resolved = crate::app::latest_global_cursor().unwrap_or(layout_pos);
        assert_eq!(resolved, win_pos);
    }

    #[test]
    fn horizontal_drag_vertical_yield_clears_active_finger_for_next_drag() {
        let bounds =
            iced::Rectangle::new(iced::Point::new(0.0, 200.0), iced::Size::new(390.0, 220.0));
        let mut state = HorizontalDragScrollState {
            active_finger: Some(iced::touch::Finger(7)),
            pressed: true,
            dragging: false,
            press_x: 100.0,
            press_y: 250.0,
            last_x: 100.0,
            ..Default::default()
        };

        // Vertical gesture yields to parent vertical scroll and MUST clear active_finger.
        let step1 = state.step_cursor_move(bounds, iced::Point::new(101.0, 270.0));
        assert_eq!(step1, HorizontalDragStep::PassThrough);
        assert!(!state.pressed);
        assert!(
            state.active_finger.is_none(),
            "active_finger must be cleared when yielding to vertical scroll"
        );

        // Next horizontal touch drag on the shelf activates cleanly.
        state.active_finger = Some(iced::touch::Finger(8));
        state.pressed = true;
        state.press_x = 120.0;
        state.press_y = 260.0;
        state.last_x = 120.0;
        let step2 = state.step_cursor_move(bounds, iced::Point::new(138.0, 261.0));
        assert!(matches!(
            step2,
            HorizontalDragStep::Drag {
                just_started: true,
                ..
            }
        ));
        super::HORIZONTAL_DRAG_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
    }
}
