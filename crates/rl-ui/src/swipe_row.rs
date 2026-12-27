//! KMP `SwipePlayNextContainer` (`Main.kt:8330-8418`) custom Iced widget:
//! - Linear 1:1 right-only drag clamped to `[0.0, 150.0]`
//! - Engages after `> 6px` horizontal dominance so vertical scrolling & clicks stay crisp
//! - Springs back (`stiffness = 520.0`, `damping_ratio = 0.82`) on release
//! - Fires `on_play_next` when dragged `>= 76.0px`
//! - Right-click triggers optional `on_more` context menu message
//! - Paints `#17191D` backing under the shifted row + accent-tinted rounded pill behind with
//!   QueueMusic bars and `"Play next"` label when `drag_x >= 122.0px`.

use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::Renderer as TextRenderer;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse};
use iced::border::Radius;
use iced::widget::text::{Alignment as TextAlignment, LineHeight, Shaping, Wrapping};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Length, Pixels, Point, Rectangle, Shadow,
    Size, Transformation,
};

use crate::icons::FONT_BOLD;

pub const SWIPE_THRESHOLD_PX: f32 = 76.0;
pub const SWIPE_MAX_DRAG_PX: f32 = 150.0;
pub const SWIPE_LABEL_PX: f32 = 122.0;

pub fn swipe_play_next<'a, Message: Clone + 'a>(
    content: impl Into<Element<'a, Message, iced::Theme, iced::Renderer>>,
    accent: Color,
    enabled: bool,
    on_play_next: Message,
) -> SwipePlayNext<'a, Message> {
    SwipePlayNext {
        content: content.into(),
        accent,
        enabled,
        on_play_next,
        on_more: None,
    }
}

pub struct SwipePlayNext<'a, Message> {
    content: Element<'a, Message, iced::Theme, iced::Renderer>,
    accent: Color,
    enabled: bool,
    on_play_next: Message,
    on_more: Option<Message>,
}

impl<'a, Message> SwipePlayNext<'a, Message> {
    pub fn on_more(mut self, msg: Message) -> Self {
        self.on_more = Some(msg);
        self
    }
}

#[derive(Debug, Default)]
struct SwipeState {
    press_start: Option<Point>,
    press_epoch: u64,
    engaged: bool,
    suppress_click: bool,
    drag_x: f32,
    vel_x: f32,
    last_tick: Option<Instant>,
}

impl SwipeState {
    fn handle_orphaned_abort(&mut self, event: &Event) -> bool {
        let should_commit = !matches!(event, Event::Window(iced::window::Event::Unfocused))
            && self.engaged
            && self.drag_x >= SWIPE_THRESHOLD_PX;
        self.press_start = None;
        self.engaged = false;
        self.suppress_click = false;
        self.last_tick = Some(Instant::now());
        should_commit
    }

    fn apply_horizontal_move(&mut self, dx: f32, dy: f32) -> bool {
        if !self.engaged && dx >= 10.0 && dx > dy.abs() * 1.25 {
            self.engaged = true;
            self.suppress_click = true;
        }
        if self.engaged {
            self.drag_x = dx.clamp(0.0, SWIPE_MAX_DRAG_PX);
            self.vel_x = 0.0;
            true
        } else {
            false
        }
    }

    fn step_snap_back(&mut self, dt: f32) -> bool {
        if self.engaged {
            return false;
        }
        if self.drag_x.abs() < 0.25 && self.vel_x.abs() < 0.5 {
            self.drag_x = 0.0;
            self.vel_x = 0.0;
            return false;
        }
        let stiffness = 520.0_f32;
        let damping_ratio = 0.82_f32;
        let damping = 2.0 * damping_ratio * stiffness.sqrt();
        let sub_dt = (dt * 0.5).clamp(0.0005, 0.025);
        for _ in 0..2 {
            let accel = -stiffness * self.drag_x - damping * self.vel_x;
            self.vel_x += accel * sub_dt;
            self.drag_x = (self.drag_x + self.vel_x * sub_dt).max(0.0);
        }
        if self.drag_x < 0.25 && self.vel_x.abs() < 0.5 {
            self.drag_x = 0.0;
            self.vel_x = 0.0;
            false
        } else {
            true
        }
    }
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for SwipePlayNext<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SwipeState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SwipeState::default())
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
        let child_node = if let Some(child_tree) = tree.children.first_mut() {
            self.content
                .as_widget_mut()
                .layout(child_tree, renderer, limits)
        } else {
            layout::Node::new(Size::ZERO)
        };
        let sz = child_node.size();
        layout::Node::with_children(sz, vec![child_node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first_mut(), layout.children().next())
        {
            self.content
                .as_widget_mut()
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
        let bounds = layout.bounds();
        let state = tree.state.downcast_mut::<SwipeState>();
        let mut forward = true;

        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) = event
            && cursor.is_over(bounds)
            && let Some(msg) = self.on_more.as_ref()
        {
            shell.publish(msg.clone());
            shell.capture_event();
            forward = false;
        }

        if forward && self.enabled {
            if state.press_start.is_some()
                && crate::app::should_abort_orphaned_drag(state.press_epoch, event)
            {
                if state.handle_orphaned_abort(event) {
                    shell.publish(self.on_play_next.clone());
                }
                shell.request_redraw();
            }
            match event {
                Event::Window(iced::window::Event::RedrawRequested(now)) => {
                    let dt = state
                        .last_tick
                        .map_or(0.016, |prev| now.duration_since(prev).as_secs_f32());
                    state.last_tick = Some(*now);
                    if state.step_snap_back(dt) {
                        shell.request_redraw_at(*now + std::time::Duration::from_millis(16));
                    }
                }
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                    if let Some(pos) = cursor.position()
                        && bounds.contains(pos)
                    {
                        state.press_start = Some(pos);
                        state.press_epoch = crate::app::left_mouse_release_epoch();
                        state.engaged = false;
                        state.suppress_click = false;
                        state.last_tick = Some(Instant::now());
                    }
                }
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if let Some(start) = state.press_start
                        && let Some(pos) = cursor.position()
                        && state.apply_horizontal_move(pos.x - start.x, pos.y - start.y)
                    {
                        forward = false;
                        shell.capture_event();
                        shell.request_redraw();
                    }
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    if state.press_start.take().is_some() =>
                {
                    if state.engaged {
                        state.engaged = false;
                        if state.drag_x >= SWIPE_THRESHOLD_PX {
                            shell.publish(self.on_play_next.clone());
                        }
                        state.last_tick = Some(Instant::now());
                        forward = false;
                        shell.capture_event();
                        shell.request_redraw();
                    } else if state.suppress_click {
                        state.suppress_click = false;
                        forward = false;
                    }
                }
                Event::Touch(iced::touch::Event::FingerPressed { position, .. }) => {
                    let pos = cursor.position().unwrap_or(*position);
                    if bounds.contains(pos) {
                        state.press_start = Some(pos);
                        state.press_epoch = crate::app::left_mouse_release_epoch();
                        state.engaged = false;
                        state.suppress_click = false;
                        state.last_tick = Some(Instant::now());
                    }
                }
                Event::Touch(iced::touch::Event::FingerMoved { position, .. }) => {
                    let pos = cursor.position().unwrap_or(*position);
                    if let Some(start) = state.press_start
                        && state.apply_horizontal_move(pos.x - start.x, pos.y - start.y)
                    {
                        forward = false;
                        shell.capture_event();
                        shell.request_redraw();
                    }
                }
                Event::Touch(iced::touch::Event::FingerLifted { .. })
                    if state.press_start.take().is_some() =>
                {
                    if state.engaged {
                        state.engaged = false;
                        if state.drag_x >= SWIPE_THRESHOLD_PX {
                            shell.publish(self.on_play_next.clone());
                        }
                        state.last_tick = Some(Instant::now());
                        forward = false;
                        shell.capture_event();
                        shell.request_redraw();
                    } else if state.suppress_click {
                        state.suppress_click = false;
                        forward = false;
                    }
                }
                Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                    if state.press_start.take().is_some() || state.engaged || state.suppress_click {
                        state.engaged = false;
                        state.suppress_click = false;
                        state.last_tick = Some(Instant::now());
                        shell.request_redraw();
                    }
                }
                _ => {}
            }
        }

        if forward
            && let (Some(child_tree), Some(child_layout)) =
                (tree.children.first_mut(), layout.children().next())
        {
            self.content.as_widget_mut().update(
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
        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first(), layout.children().next())
        {
            self.content.as_widget().mouse_interaction(
                child_tree,
                child_layout,
                cursor,
                viewport,
                renderer,
            )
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
        use iced::advanced::Renderer as _;

        let bounds = layout.bounds();
        let expanded_vp = Rectangle {
            x: viewport.x - 16.0,
            y: viewport.y - 16.0,
            width: viewport.width + 32.0,
            height: viewport.height + 32.0,
        };
        if !bounds.intersects(&expanded_vp) {
            return;
        }
        let state = tree.state.downcast_ref::<SwipeState>();
        let drag = state.drag_x.clamp(0.0, SWIPE_MAX_DRAG_PX);

        if drag > 0.5 && self.enabled {
            let progress = (drag / SWIPE_THRESHOLD_PX).clamp(0.0, 1.0);
            let armed = drag >= SWIPE_THRESHOLD_PX;
            let gap = (drag - 4.0).max(0.0);
            if gap > 2.0 {
                let pill_alpha = if armed { 0.95 } else { 0.25 + 0.45 * progress };
                let pill_color = Color::from_rgba(
                    self.accent.r,
                    self.accent.g,
                    self.accent.b,
                    self.accent.a * pill_alpha,
                );
                let pill_bounds = Rectangle::new(
                    Point::new(bounds.x, bounds.y + 4.0),
                    Size::new(gap, (bounds.height - 8.0).max(4.0)),
                );
                renderer.fill_quad(
                    Quad {
                        bounds: pill_bounds,
                        border: Border {
                            radius: Radius::from(10.0),
                            ..Default::default()
                        },
                        shadow: Shadow::default(),
                        snap: true,
                    },
                    Background::Color(pill_color),
                );

                // Minimalist crisp QueueMusic icon bars + optional `"Play next"` label
                let fg = if armed { Color::BLACK } else { Color::WHITE };
                let scale = 0.75 + 0.25 * progress;
                let bar_w = 12.0 * scale;
                let bar_h = 2.0 * scale;
                let show_text = gap >= SWIPE_LABEL_PX;
                let content_cx = if show_text {
                    pill_bounds.x + 26.0
                } else {
                    pill_bounds.x + pill_bounds.width * 0.5
                };
                let cy = pill_bounds.y + pill_bounds.height * 0.5;
                for (row_idx, w_factor) in [(0_i32, 1.0_f32), (1, 1.0), (2, 0.65)] {
                    let y = cy + (row_idx as f32 - 1.0) * 4.5 * scale - bar_h * 0.5;
                    renderer.fill_quad(
                        Quad {
                            bounds: Rectangle::new(
                                Point::new(content_cx - bar_w * 0.5, y),
                                Size::new(bar_w * w_factor, bar_h),
                            ),
                            border: Border {
                                radius: Radius::from(1.0),
                                ..Default::default()
                            },
                            shadow: Shadow::default(),
                            snap: true,
                        },
                        Background::Color(fg),
                    );
                }

                if show_text {
                    renderer.fill_text(
                        iced::advanced::text::Text {
                            content: "Play next".to_string(),
                            bounds: Size::new((gap - 44.0).max(10.0), pill_bounds.height),
                            size: Pixels(13.0),
                            line_height: LineHeight::default(),
                            font: FONT_BOLD,
                            align_x: TextAlignment::Left,
                            align_y: Alignment::Center.into(),
                            shaping: Shaping::Basic,
                            wrapping: Wrapping::None,
                        },
                        Point::new(pill_bounds.x + 40.0, cy),
                        fg,
                        *viewport,
                    );
                }
            }

            // Solid `#17191D` backing behind pulled row (KMP Main.kt:8399)
            let shifted_bounds =
                Rectangle::new(Point::new(bounds.x + drag, bounds.y), bounds.size());
            renderer.fill_quad(
                Quad {
                    bounds: shifted_bounds,
                    border: Border {
                        radius: Radius::from(10.0),
                        ..Default::default()
                    },
                    shadow: Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::from_rgb(0.090, 0.098, 0.114)),
            );
        }

        if let (Some(child_tree), Some(child_layout)) =
            (tree.children.first(), layout.children().next())
        {
            if drag > 0.5 && self.enabled {
                renderer.with_transformation(Transformation::translate(drag, 0.0), |r| {
                    self.content.as_widget().draw(
                        child_tree,
                        r,
                        theme,
                        style,
                        child_layout,
                        cursor,
                        viewport,
                    );
                });
            } else {
                self.content.as_widget().draw(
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
}

impl<'a, Message: Clone + 'a> From<SwipePlayNext<'a, Message>>
    for Element<'a, Message, iced::Theme, iced::Renderer>
{
    fn from(w: SwipePlayNext<'a, Message>) -> Self {
        Element::new(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swipe_right_past_threshold_commits_on_orphaned_mouse_release() {
        let mut st = SwipeState {
            press_start: Some(Point::new(20.0, 30.0)),
            press_epoch: 1,
            ..SwipeState::default()
        };
        assert!(st.apply_horizontal_move(90.0, 4.0));
        assert!(st.engaged);
        assert!(st.drag_x >= SWIPE_THRESHOLD_PX);

        let moved = Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(112.0, 34.0),
        });
        assert!(st.handle_orphaned_abort(&moved));
        assert!(st.press_start.is_none());
        assert!(!st.engaged);
        assert!(!st.suppress_click);
    }

    #[test]
    fn swipe_right_unfocused_aborts_without_committing() {
        let mut st = SwipeState {
            press_start: Some(Point::new(20.0, 30.0)),
            press_epoch: 1,
            ..SwipeState::default()
        };
        assert!(st.apply_horizontal_move(90.0, 4.0));
        assert!(!st.handle_orphaned_abort(&Event::Window(iced::window::Event::Unfocused)));
        assert!(st.press_start.is_none());
        assert!(!st.engaged);
    }
}
