//! Input shield for chord capture: a root decorator that always wraps
//! the app (so the widget tree is never rebuilt when the recorder
//! opens or closes) and only intervenes while a capture is
//! pending/active, i.e. while its generation is `Some`. With `None` it
//! forwards ordinary input and IME unchanged.
//!
//! Keyboard and IME events are reserved before any other widget sees
//! them: every key press is published as `Message::CaptureKey` and all
//! keyboard/IME events are captured (never forwarded). The IME is forced
//! off on the shell after each forwarded event, so a child that keeps
//! text focus cannot re-enable it (a focused text input re-requests
//! `Enabled` on every redraw; `Shell::request_input_method(Disabled)`
//! would merge back to `Enabled`, so the shield assigns `Disabled`
//! outright instead).
//!
//! A mouse/touch press outside the inline recorder panel (the widget
//! registered under `PANEL`) publishes `Message::CancelCapture` and
//! is then forwarded, so e.g. clicking a nav item still navigates;
//! presses inside the panel (including its manual/cancel buttons) are
//! forwarded without cancelling. Everything else forwards untouched.
//! The owning state gates its own shortcut controls while recording;
//! this shield only reserves the input.

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::operation::Scrollable;
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, InputMethod, Shell};
use iced::{Element, Point, Rectangle, Theme, Vector};

use crate::state::Message;

/// Widget id of the inline recorder panel, set by the recorder's
/// container so the shield can tell inside presses from outside ones.
pub(crate) const PANEL: &str = "settings-recorder-panel";

/// Wrap the app root (always; see the module docs), tagging every
/// emitted message with `generation` while a capture is pending/active.
/// The wrapped tree is otherwise untouched: layout, drawing,
/// operations (focus traversal included), overlays, and pointer
/// interaction all forward unchanged.
pub(super) fn shield<'a>(
    content: Element<'a, Message>,
    generation: Option<u64>,
) -> Element<'a, Message> {
    Element::new(Shield {
        content,
        generation,
    })
}

struct Shield<'a> {
    content: Element<'a, Message>,
    /// Generation of the active capture, echoed on every message so a
    /// late event from a stale drawer cannot touch a newer capture.
    /// `None` while no capture is pending: the shield then forwards
    /// everything unchanged.
    generation: Option<u64>,
}

impl Widget<Message, Theme, iced::Renderer> for Shield<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> iced::Size<iced::Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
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
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Some(generation) = self.generation {
            match event {
                iced::Event::Keyboard(key) => {
                    if matches!(key, iced::keyboard::Event::KeyPressed { .. }) {
                        shell.publish(Message::CaptureKey(
                            generation,
                            key.clone(),
                            std::time::Instant::now(),
                        ));
                    }
                    shell.capture_event();
                    force_ime_off(shell);
                    return;
                }
                iced::Event::InputMethod(_) => {
                    shell.capture_event();
                    force_ime_off(shell);
                    return;
                }
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(_)) => {
                    if let Some(position) = cursor.position()
                        && is_outside_press(position, self.panel_bounds(tree, layout, renderer))
                    {
                        shell.publish(Message::CancelCapture(generation));
                    }
                }
                iced::Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                    if is_outside_press(*position, self.panel_bounds(tree, layout, renderer)) =>
                {
                    shell.publish(Message::CancelCapture(generation));
                }
                _ => {}
            }
        }

        // Forwarded even after an outside press: the press must still
        // reach the widget under the pointer (a nav item navigates, a
        // text input takes focus, ...). The state has already been told
        // to cancel capture; it gates its own controls meanwhile. With
        // no active capture this forward is the whole update.
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );

        if self.generation.is_some() {
            // After forwarding, not before: a focused text input will
            // have re-requested `Enabled` during its own update
            // (redraw), and merging `Disabled` over that would lose.
            // Assigning outright is what makes the runtime see
            // `Disabled` and call `set_ime_allowed(false)`.
            force_ime_off(shell);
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
        self.content.as_widget().mouse_interaction(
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
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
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
        translation: iced::Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl Shield<'_> {
    /// The recorder panel's visible bounds, found with a fresh operation
    /// traversal so scrolling or resizing since the last frame cannot
    /// stale them. `None` when no panel is registered (treated as
    /// outside by [`is_outside_press`]).
    fn panel_bounds(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
    ) -> Option<Rectangle> {
        let mut finder = PanelFinder::default();
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, &mut finder);
        finder.panel
    }
}

fn force_ime_off(shell: &mut Shell<'_, Message>) {
    *shell.input_method_mut() = InputMethod::Disabled;
}

/// Whether a press at `position` landed outside the panel's visible
/// bounds. A press with no registered panel counts as outside: while
/// the shield is up the recorder owns the pointer, so any press that
/// cannot be shown to be inside it cancels capture.
fn is_outside_press(position: Point, panel: Option<Rectangle>) -> bool {
    !panel.is_some_and(|panel| panel.contains(position))
}

/// The part of `bounds` actually on screen inside the page scrollable.
/// `operate` reports untransformed bounds: content inside the
/// scrollable is laid out at its unscrolled position, so the
/// scrollable shifts it by `-translation`, and its viewport clips it.
/// With no page scrollable enclosing `bounds` it is on screen as
/// reported.
fn visible_bounds(bounds: Rectangle, page: Option<(Rectangle, Vector)>) -> Option<Rectangle> {
    let Some((viewport, translation)) = page else {
        return Some(bounds);
    };
    let shifted = Rectangle {
        x: bounds.x - translation.x,
        y: bounds.y - translation.y,
        ..bounds
    };
    shifted.intersection(&viewport)
}

/// Operation that records the visible bounds of the [`PANEL`] container.
#[derive(Default)]
struct PanelFinder {
    /// `(viewport bounds, translation)` of the page scrollable
    /// (`crate::focus::PAGE_SCROLL`), once entered. Any other
    /// scrollable is ignored, so a sibling scrollable cannot shift or
    /// clip the panel.
    page: Option<(Rectangle, Vector)>,
    /// Set even when the panel is fully clipped (`panel` stays `None`):
    /// the first registered panel wins.
    found: bool,
    panel: Option<Rectangle>,
}

impl PanelFinder {
    fn record_scroll(&mut self, id: Option<&Id>, bounds: Rectangle, translation: Vector) {
        if id == Some(&Id::new(crate::focus::PAGE_SCROLL)) {
            self.page = Some((bounds, translation));
        }
    }
}

impl Operation for PanelFinder {
    fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation)) {
        // Nothing left to find once the panel is recorded.
        if !self.found {
            children(self);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        _content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        self.record_scroll(id, bounds, translation);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if !self.found && id == Some(&Id::new(PANEL)) {
            self.found = true;
            self.panel = visible_bounds(bounds, self.page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PANEL, PanelFinder, is_outside_press, visible_bounds};
    use crate::focus::PAGE_SCROLL;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Point, Rectangle, Vector};

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rectangle {
        Rectangle {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn unscrolled_panel_contains_its_presses_only() {
        let panel = rect(100.0, 200.0, 300.0, 80.0);

        assert!(!is_outside_press(Point::new(150.0, 240.0), Some(panel)));
        assert!(is_outside_press(Point::new(99.0, 240.0), Some(panel)));
        assert!(is_outside_press(Point::new(150.0, 281.0), Some(panel)));
        // No registered panel: every press is outside.
        assert!(is_outside_press(Point::new(150.0, 240.0), None));
    }

    #[test]
    fn scrolled_panel_shifts_by_negative_translation() {
        // Panel laid out at unscrolled y=800, scrolled by 700: it
        // appears at y=100 (window = reported - translation).
        let viewport = rect(212.0, 100.0, 600.0, 400.0);
        let panel = visible_bounds(
            rect(212.0, 800.0, 300.0, 80.0),
            Some((viewport, Vector::new(0.0, 700.0))),
        )
        .expect("panel visible");

        assert_eq!(panel, rect(212.0, 100.0, 300.0, 80.0));
        assert!(!is_outside_press(Point::new(300.0, 120.0), Some(panel)));
        // The unscrolled position is covered by other content now.
        assert!(is_outside_press(Point::new(300.0, 820.0), Some(panel)));
    }

    #[test]
    fn clipped_panel_only_its_visible_part_is_inside() {
        // Scrolled so only the panel's bottom 50 px show.
        let viewport = rect(212.0, 100.0, 600.0, 400.0);
        let panel = visible_bounds(
            rect(212.0, 520.0, 300.0, 80.0),
            Some((viewport, Vector::new(0.0, 450.0))),
        )
        .expect("panel partly visible");

        assert_eq!(panel, rect(212.0, 100.0, 300.0, 50.0));
        assert!(!is_outside_press(Point::new(300.0, 120.0), Some(panel)));
        // Above the viewport the panel is clipped away; that screen
        // area belongs to whatever is drawn there instead.
        assert!(is_outside_press(Point::new(300.0, 90.0), Some(panel)));
    }

    #[test]
    fn fully_clipped_panel_is_outside_everywhere() {
        let viewport = rect(212.0, 100.0, 600.0, 400.0);
        let panel = visible_bounds(
            rect(212.0, 900.0, 300.0, 80.0),
            Some((viewport, Vector::new(0.0, 100.0))),
        );

        assert_eq!(panel, None);
        assert!(is_outside_press(Point::new(300.0, 820.0), panel));
    }

    #[test]
    fn bounds_without_page_scroll_are_as_reported() {
        assert_eq!(
            visible_bounds(rect(10.0, 20.0, 30.0, 40.0), None),
            Some(rect(10.0, 20.0, 30.0, 40.0))
        );
    }

    #[test]
    fn sibling_scrollable_does_not_change_panel_bounds() {
        // A sibling scrollable entered before the page scrollable
        // (e.g. a scrollable nav rail) must not shift or clip the
        // panel: only `PAGE_SCROLL` counts, as in `focus::Reveal`.
        let mut finder = PanelFinder::default();
        finder.record_scroll(
            Some(&Id::new("settings-nav-rail")),
            rect(0.0, 0.0, 100.0, 600.0),
            Vector::new(0.0, 500.0),
        );
        finder.record_scroll(
            Some(&Id::new(PAGE_SCROLL)),
            rect(212.0, 100.0, 600.0, 400.0),
            Vector::new(0.0, 700.0),
        );
        finder.container(Some(&Id::new(PANEL)), rect(212.0, 800.0, 300.0, 80.0));

        assert_eq!(finder.panel, Some(rect(212.0, 100.0, 300.0, 80.0)));
    }
}
