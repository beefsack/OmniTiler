use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::overlay;
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::keyboard::key::Named;
use iced::{Background, Border, Color, Element, Length, Rectangle, Theme};

use crate::state::Message;

// ---------------------------------------------------------------------------
// Keyboard-focus decorator
// ---------------------------------------------------------------------------

/// Focus state tracked in the widget tree for one [`FocusWrap`].
#[derive(Default)]
struct FocusState {
    focused: bool,
}

impl Focusable for FocusState {
    fn is_focused(&self) -> bool {
        self.focused
    }

    fn focus(&mut self) {
        self.focused = true;
    }

    fn unfocus(&mut self) {
        self.focused = false;
    }
}

/// Thin decorator that makes any wrapped control reachable by keyboard:
/// it joins the `Focusable` traversal (Tab via the focus operations),
/// draws a 2 px accent ring while focused, activates with Enter/Space,
/// and steps with the arrow keys it is bound to (ArrowUp/ArrowDown, plus
/// ArrowLeft/ArrowRight on horizontal sliders). Mouse behaviour of the
/// wrapped control is untouched while enabled; clicking elsewhere
/// unfocuses it, and a disabled wrapper reports no pointer interaction.
pub(super) struct FocusWrap<'a, Message> {
    content: Element<'a, Message>,
    id: Option<Id>,
    on_activate: Option<Message>,
    on_arrow_down: Option<Message>,
    on_arrow_up: Option<Message>,
    on_arrow_left: Option<Message>,
    on_arrow_right: Option<Message>,
    disabled: bool,
}

impl<'a, Message> FocusWrap<'a, Message> {
    pub(super) fn new(content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            content: content.into(),
            id: None,
            on_activate: None,
            on_arrow_down: None,
            on_arrow_up: None,
            on_arrow_left: None,
            on_arrow_right: None,
            disabled: false,
        }
    }

    /// Explicit widget id, for controls an `operation::focus` call targets
    /// (the sidebar items, focused by `main` on navigation). Other wrapped
    /// controls leave this unset and join traversal by tree order.
    pub(super) fn id(mut self, id: &'static str) -> Self {
        self.id = Some(Id::new(id));
        self
    }

    /// Message emitted when the focused control is activated (Enter/Space).
    pub(super) fn on_activate(mut self, message: Message) -> Self {
        self.on_activate = Some(message);
        self
    }

    /// Message emitted on ArrowDown while focused.
    pub(super) fn on_arrow_down(mut self, message: Message) -> Self {
        self.on_arrow_down = Some(message);
        self
    }

    /// Message emitted on ArrowUp while focused.
    pub(super) fn on_arrow_up(mut self, message: Message) -> Self {
        self.on_arrow_up = Some(message);
        self
    }

    /// Message emitted on ArrowLeft while focused (horizontal sliders).
    pub(super) fn on_arrow_left(mut self, message: Message) -> Self {
        self.on_arrow_left = Some(message);
        self
    }

    /// Message emitted on ArrowRight while focused (horizontal sliders).
    pub(super) fn on_arrow_right(mut self, message: Message) -> Self {
        self.on_arrow_right = Some(message);
        self
    }

    /// Locked mode (settings cannot be edited right now): excluded from
    /// focus traversal, never activated by keyboard, and pointer/touch
    /// input is swallowed so the wrapped control stays inert while its
    /// saved value remains visible. State still refuses any message a
    /// stray event might carry.
    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl<Message: Clone> Widget<Message, Theme, iced::Renderer> for FocusWrap<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<FocusState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(FocusState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> iced::Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            limits,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if !self.disabled {
            let state = tree.state.downcast_mut::<FocusState>();
            operation.focusable(self.id.as_ref(), layout.bounds(), state);
        }
        self.content.as_widget_mut().operate(
            &mut tree.children[0],
            layout,
            renderer,
            operation,
        );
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
        if self.disabled {
            tree.state.downcast_mut::<FocusState>().focused = false;
        }

        // Intercept activation/stepping keys before the wrapped control
        // sees them. Stock sliders answer the arrow keys while merely
        // hovered, so forwarding first would let keys meant for the
        // focused control write a hovered setting. These keys are never
        // forwarded to wrapped (non-text) widgets; they act only when
        // this wrapper holds focus, the event is still uncaptured, and
        // no chord modifiers are held. Enter/Space repeats are ignored
        // so holding a key cannot toggle repeatedly; arrow repeats step
        // repeatedly. All other events (including modifier changes)
        // forward below.
        if let iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(named),
            modifiers,
            repeat,
            ..
        }) = event
            && matches!(
                named,
                Named::Enter
                    | Named::Space
                    | Named::ArrowUp
                    | Named::ArrowDown
                    | Named::ArrowLeft
                    | Named::ArrowRight
            )
        {
            let plain = !modifiers.control()
                && !modifiers.alt()
                && !modifiers.logo()
                && !modifiers.command();
            let activation = matches!(named, Named::Enter | Named::Space);
            let state = tree.state.downcast_mut::<FocusState>();

            if state.focused
                && plain
                && (!activation || !*repeat)
                && !shell.is_event_captured()
            {
                let message = message_for_key(
                    named,
                    &self.on_activate,
                    &self.on_arrow_down,
                    &self.on_arrow_up,
                    &self.on_arrow_left,
                    &self.on_arrow_right,
                );

                if let Some(message) = message.cloned() {
                    shell.publish(message);
                    shell.capture_event();
                }
            }

            return;
        }

        if self.disabled {
            // Swallow input so the wrapped control stays inert. Releases
            // still forward so locking mid-gesture cannot strand a
            // control in a dragging state.
            match event {
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(_))
                | iced::Event::Touch(iced::touch::Event::FingerLifted { .. })
                | iced::Event::Touch(iced::touch::Event::FingerLost { .. }) => {}
                _ => return,
            }
        }

        // A pointer press outside this wrapper clears its focus before
        // the wrapped control can capture the event.
        let state = tree.state.downcast_mut::<FocusState>();

        match event {
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                iced::mouse::Button::Left,
            )) => {
                if cursor.position_over(layout.bounds()).is_none() {
                    state.focused = false;
                }
            }
            iced::Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                if !layout.bounds().contains(*position) =>
            {
                state.focused = false;
            }
            _ => {}
        }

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
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        effective_interaction(
            self.disabled,
            self.content.as_widget().mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            ),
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

        let state = tree.state.downcast_ref::<FocusState>();

        if state.focused && !self.disabled {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: focus_ring_border(theme.palette().primary),
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::TRANSPARENT),
            );
        }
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

impl<'a, Message: Clone + 'a> From<FocusWrap<'a, Message>> for Element<'a, Message> {
    fn from(wrap: FocusWrap<'a, Message>) -> Self {
        Element::new(wrap)
    }
}

/// Wrap one control so keyboard users can reach and activate it. No
/// widget id is set here: only controls targeted by an
/// `operation::focus` call (the sidebar items) chain `.id(...)`; every
/// other wrapped control joins Tab traversal by tree order.
pub(super) fn focusable<'a>(
    content: impl Into<Element<'a, Message>>,
) -> FocusWrap<'a, Message> {
    FocusWrap::new(content)
}

/// Width of the keyboard focus ring drawn while focused.
const FOCUS_RING_WIDTH: f32 = 2.0;

/// The 2 px focus ring. `Border::default()` starts at width 0.0 (which
/// `iced_tiny_skia` skips), so the width must be set explicitly.
fn focus_ring_border(color: Color) -> Border {
    Border::default()
        .color(color)
        .width(FOCUS_RING_WIDTH)
        .rounded(6.0)
}

/// The message bound to `key`, if any: Enter/Space activate and each
/// arrow key selects its own binding. Vertical controls bind
/// ArrowDown/ArrowUp; horizontal sliders additionally bind
/// ArrowLeft/ArrowRight, so a sidebar item never answers sideways keys.
fn message_for_key<'m, M>(
    key: &Named,
    activate: &'m Option<M>,
    arrow_down: &'m Option<M>,
    arrow_up: &'m Option<M>,
    arrow_left: &'m Option<M>,
    arrow_right: &'m Option<M>,
) -> Option<&'m M> {
    match key {
        Named::Enter | Named::Space => activate.as_ref(),
        Named::ArrowDown => arrow_down.as_ref(),
        Named::ArrowUp => arrow_up.as_ref(),
        Named::ArrowLeft => arrow_left.as_ref(),
        Named::ArrowRight => arrow_right.as_ref(),
        _ => None,
    }
}

/// Pointer interaction for a wrapper: a disabled (locked) control must
/// not show a clickable cursor, whatever its wrapped widget reports.
fn effective_interaction(
    disabled: bool,
    interaction: mouse::Interaction,
) -> mouse::Interaction {
    if disabled {
        mouse::Interaction::None
    } else {
        interaction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_key_selects_its_own_binding() {
        let activate = Some(10);
        let down = Some(20);
        let up = Some(30);
        let left = Some(40);
        let right = Some(50);
        let pick = |key: &Named| {
            message_for_key(key, &activate, &down, &up, &left, &right)
        };
        assert_eq!(pick(&Named::Enter), Some(&10));
        assert_eq!(pick(&Named::Space), Some(&10));
        assert_eq!(pick(&Named::ArrowDown), Some(&20));
        assert_eq!(pick(&Named::ArrowUp), Some(&30));
        assert_eq!(pick(&Named::ArrowLeft), Some(&40));
        assert_eq!(pick(&Named::ArrowRight), Some(&50));
        assert_eq!(pick(&Named::Tab), None);

        let none: Option<i32> = None;
        assert_eq!(
            message_for_key(
                &Named::ArrowDown,
                &none,
                &none,
                &none,
                &none,
                &none,
            ),
            None
        );
    }

    #[test]
    fn focus_ring_is_two_pixels_wide() {
        let border = focus_ring_border(Color::BLACK);
        assert_eq!(border.width, 2.0);
        assert_eq!(border.color, Color::BLACK);
        assert_eq!(border.radius.top_left, 6.0);
    }

    #[test]
    fn disabled_wrapper_reports_no_clickable_interaction() {
        assert_eq!(
            effective_interaction(true, mouse::Interaction::Pointer),
            mouse::Interaction::None
        );
        assert_eq!(
            effective_interaction(false, mouse::Interaction::Pointer),
            mouse::Interaction::Pointer
        );
    }
}

