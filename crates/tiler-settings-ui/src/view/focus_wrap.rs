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
///
/// `retained` is the brief-disabled case: the control was focused,
/// a write it started disabled it, and focus stays held (hidden,
/// inert) in the tree until the control re-enables. Focus
/// operations therefore still see it as the current focus - Tab
/// moves on from it and an explicit focus elsewhere unfocuses it -
/// and either departure clears `retained` instead of restoring.
#[derive(Default)]
struct FocusState {
    focused: bool,
    retained: bool,
}

impl Focusable for FocusState {
    fn is_focused(&self) -> bool {
        self.focused || self.retained
    }

    fn focus(&mut self) {
        self.focused = true;
        self.retained = false;
    }

    fn unfocus(&mut self) {
        self.focused = false;
        self.retained = false;
    }
}

impl FocusState {
    /// Reconcile focus with a freshly rendered disabled state.
    /// Becoming disabled retains focus only when the caller marked
    /// the disable as this control's own in-flight write
    /// (`retain_focus`); any other disable (unavailable, blocked,
    /// or another control's write) drops focus outright.
    /// Re-enabling a retained control restores its focus.
    fn sync(&mut self, disabled: bool, retain_focus: bool) {
        if disabled {
            if retain_focus && self.focused {
                self.retained = true;
            }
            self.focused = false;
            if !retain_focus {
                self.retained = false;
            }
        } else if self.retained {
            self.focused = true;
            self.retained = false;
        }
    }
}

/// Thin decorator that makes any wrapped control reachable by keyboard:
/// it joins the `Focusable` traversal (Tab via the focus operations),
/// draws a 2 px accent ring while focused, activates with Enter/Space,
/// and steps with the arrow keys it is bound to (ArrowUp/ArrowDown, plus
/// ArrowLeft/ArrowRight on horizontal sliders). Mouse behaviour of the
/// wrapped control is untouched while enabled; clicking elsewhere
/// unfocuses it, and a disabled wrapper reports no pointer interaction.
/// A wrapper marked with
/// [`FocusWrap::retain_focus_when_disabled_by_own_write`] instead
/// holds focus hidden in the tree while its own write keeps it
/// disabled, restoring it when the write settles.
pub(super) struct FocusWrap<'a, Message> {
    content: Element<'a, Message>,
    id: Option<Id>,
    on_activate: Option<Message>,
    on_arrow_down: Option<Message>,
    on_arrow_up: Option<Message>,
    on_arrow_left: Option<Message>,
    on_arrow_right: Option<Message>,
    disabled: bool,
    retain_focus: bool,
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
            retain_focus: false,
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

    /// Keep keyboard focus (hidden and inert) while this control is
    /// disabled by its OWN in-flight write, restoring it when the
    /// control re-enables. Set this only when the `disabled`
    /// expression is true because an operation this control started
    /// is in flight; controls disabled as unavailable, blocked, or
    /// by another control's write must leave it unset so focus is
    /// dropped. Tabbing away, clicking elsewhere, or focusing
    /// another control cancels the retention, and a removed widget
    /// drops it with its tree state.
    pub(super) fn retain_focus_when_disabled_by_own_write(mut self, retain: bool) -> Self {
        self.retain_focus = retain;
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
        tree.state
            .downcast_mut::<FocusState>()
            .sync(self.disabled, self.retain_focus);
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
        let state = tree.state.downcast_mut::<FocusState>();
        state.sync(self.disabled, self.retain_focus);
        // A retained control stays presented as the current focus
        // (inert, ring hidden) so traversal moves on from it and
        // explicit focus elsewhere unfocuses it; every other
        // disabled control stays out of traversal entirely.
        if !self.disabled || state.retained {
            operation.focusable(self.id.as_ref(), layout.bounds(), state);
        }
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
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
        tree.state
            .downcast_mut::<FocusState>()
            .sync(self.disabled, self.retain_focus);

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
                && !self.disabled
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
            // control in a dragging state. A press (any button)
            // elsewhere abandons any retained focus; a press on the
            // control itself is inert and keeps it.
            let release = matches!(
                event,
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(_))
                    | iced::Event::Touch(iced::touch::Event::FingerLifted { .. })
                    | iced::Event::Touch(iced::touch::Event::FingerLost { .. })
            );
            let state = tree.state.downcast_mut::<FocusState>();
            match event {
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(_))
                    if cursor.position_over(layout.bounds()).is_none() =>
                {
                    state.focused = false;
                    state.retained = false;
                }
                iced::Event::Touch(iced::touch::Event::FingerPressed { position, .. })
                    if !layout.bounds().contains(*position) =>
                {
                    state.focused = false;
                    state.retained = false;
                }
                _ => {}
            }
            if !release {
                return;
            }
        }

        // A pointer press outside this wrapper clears its focus before
        // the wrapped control can capture the event.
        let state = tree.state.downcast_mut::<FocusState>();

        match event {
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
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
pub(super) fn focusable<'a>(content: impl Into<Element<'a, Message>>) -> FocusWrap<'a, Message> {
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
fn effective_interaction(disabled: bool, interaction: mouse::Interaction) -> mouse::Interaction {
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
        let pick = |key: &Named| message_for_key(key, &activate, &down, &up, &left, &right);
        assert_eq!(pick(&Named::Enter), Some(&10));
        assert_eq!(pick(&Named::Space), Some(&10));
        assert_eq!(pick(&Named::ArrowDown), Some(&20));
        assert_eq!(pick(&Named::ArrowUp), Some(&30));
        assert_eq!(pick(&Named::ArrowLeft), Some(&40));
        assert_eq!(pick(&Named::ArrowRight), Some(&50));
        assert_eq!(pick(&Named::Tab), None);

        let none: Option<i32> = None;
        assert_eq!(
            message_for_key(&Named::ArrowDown, &none, &none, &none, &none, &none,),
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

    // -- Behavioural retained-focus tests (widget tree + events) ----

    use iced::advanced::clipboard::Null;
    use iced::advanced::layout::{Limits, Node};
    use iced::advanced::widget::Tree;
    use iced::advanced::widget::operation::focusable::{
        focus as focus_by_id, focus_next, focus_previous,
    };
    use iced::advanced::widget::operation::{Operation, Outcome};
    use iced::advanced::{Layout, Shell};
    use iced::keyboard::key::{Code, Named, Physical};
    use iced::keyboard::{Event as KeyboardEvent, Key, Location, Modifiers};
    use iced::widget::keyed::Column as KeyedColumn;
    use iced::widget::{button, text};
    use iced::{Event, Font, Pixels, Point, Rectangle, Size};

    #[derive(Default)]
    struct FocusCollect {
        ids: Vec<Option<Id>>,
        focused: Vec<usize>,
    }

    impl Operation<()> for FocusCollect {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }
        fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
            if state.is_focused() {
                self.focused.push(self.ids.len());
            }
            self.ids.push(id.cloned());
        }
    }

    fn wrap(
        label: &'static str,
        id: &'static str,
        message: i32,
        disabled: bool,
        retain: bool,
    ) -> Element<'static, i32> {
        let mut wrap = FocusWrap::new(
            button(text(label).size(13.0))
                .on_press(message)
                .padding([6.0, 12.0]),
        )
        .id(id)
        .disabled(disabled)
        .retain_focus_when_disabled_by_own_write(retain)
        .on_activate(message);
        if message == 10 {
            wrap = wrap.on_arrow_down(11);
        }
        wrap.into()
    }

    fn build_column(
        a_disabled: bool,
        a_retain: bool,
        b_disabled: bool,
        b_retain: bool,
        include_a: bool,
    ) -> Element<'static, i32> {
        // Keyed (as on the Keybindings page) so removing a widget
        // splices its tree state out instead of shifting it onto
        // the next sibling.
        let mut column = KeyedColumn::new();
        if include_a {
            column = column.push("a", wrap("A", "a", 10, a_disabled, a_retain));
        }
        column
            .push("b", wrap("B", "b", 20, b_disabled, b_retain))
            .push("c", wrap("C", "c", 30, false, false))
            .into()
    }

    struct Harness {
        element: Element<'static, i32>,
        tree: Tree,
        node: Node,
        renderer: iced::Renderer,
        a_disabled: bool,
        a_retain: bool,
        b_disabled: bool,
        b_retain: bool,
        include_a: bool,
    }

    impl Harness {
        fn new() -> Self {
            let element = build_column(false, false, false, false, true);
            let mut harness = Self {
                tree: Tree::new(element.as_widget()),
                node: Node::default(),
                renderer: iced::Renderer::new(Font::DEFAULT, Pixels(16.0)),
                a_disabled: false,
                a_retain: false,
                b_disabled: false,
                b_retain: false,
                include_a: true,
                element,
            };
            harness.node = harness.layout();
            harness
        }

        fn build(&self) -> Element<'static, i32> {
            build_column(
                self.a_disabled,
                self.a_retain,
                self.b_disabled,
                self.b_retain,
                self.include_a,
            )
        }

        fn layout(&mut self) -> Node {
            let limits = Limits::new(Size::new(0.0, 0.0), Size::new(400.0, 400.0));
            self.element
                .as_widget_mut()
                .layout(&mut self.tree, &self.renderer, &limits)
        }

        fn rebuild(&mut self) {
            let mut fresh = self.build();
            fresh.as_widget_mut().diff(&mut self.tree);
            self.element = fresh;
            self.node = self.layout();
        }

        fn operate(&mut self, op: &mut dyn Operation<()>) {
            self.element.as_widget_mut().operate(
                &mut self.tree,
                Layout::new(&self.node),
                &self.renderer,
                op,
            );
            if let Outcome::Chain(mut next) = op.finish() {
                self.operate(&mut *next);
            }
        }

        fn collect(&mut self) -> FocusCollect {
            let mut collect = FocusCollect::default();
            self.operate(&mut collect);
            collect
        }

        fn focused_ids(&mut self) -> Vec<Option<Id>> {
            let collect = self.collect();
            collect
                .focused
                .iter()
                .map(|&index| collect.ids[index].clone())
                .collect()
        }

        fn focus_id(&mut self, id: &'static str) {
            let mut op = focus_by_id::<()>(Id::new(id));
            self.operate(&mut op);
        }

        fn focus_next(&mut self) {
            let mut op = focus_next::<()>();
            self.operate(&mut op);
        }

        fn focus_previous(&mut self) {
            let mut op = focus_previous::<()>();
            self.operate(&mut op);
        }

        fn update_event(&mut self, event: &Event, cursor: mouse::Cursor) -> Vec<i32> {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            let mut clipboard = Null;
            self.element.as_widget_mut().update(
                &mut self.tree,
                event,
                Layout::new(&self.node),
                cursor,
                &self.renderer,
                &mut clipboard,
                &mut shell,
                &Rectangle::with_size(Size::new(400.0, 400.0)),
            );
            messages
        }

        fn press_key(&mut self, named: Named, repeat: bool) -> Vec<i32> {
            let event = Event::Keyboard(KeyboardEvent::KeyPressed {
                key: Key::Named(named),
                modified_key: Key::Named(named),
                physical_key: Physical::Code(Code::Enter),
                location: Location::Standard,
                modifiers: Modifiers::NONE,
                text: None,
                repeat,
            });
            self.update_event(&event, mouse::Cursor::Unavailable)
        }

        fn press_mouse(&mut self, position: Point) -> Vec<i32> {
            self.press_mouse_button(position, mouse::Button::Left)
        }

        fn press_mouse_button(&mut self, position: Point, button: mouse::Button) -> Vec<i32> {
            let event = Event::Mouse(mouse::Event::ButtonPressed(button));
            self.update_event(&event, mouse::Cursor::Available(position))
        }

        fn a_bounds(&self) -> Rectangle {
            Layout::new(&self.node)
                .children()
                .next()
                .expect("first child")
                .bounds()
        }
    }

    fn id(name: &'static str) -> Option<Id> {
        Some(Id::new(name))
    }

    #[test]
    fn retained_focus_restores_after_own_write_and_held_repeats_do_not_refire() {
        let mut harness = Harness::new();
        harness.focus_id("a");
        assert_eq!(harness.focused_ids(), vec![id("a")]);

        harness.a_disabled = true;
        harness.a_retain = true;
        harness.rebuild();
        assert_eq!(
            harness.focused_ids(),
            vec![id("a")],
            "focus held (hidden) while own write disables the control"
        );
        for named in [Named::Enter, Named::Space, Named::ArrowDown] {
            assert!(
                harness.press_key(named, false).is_empty(),
                "disabled retained control must not activate or queue: {named:?}"
            );
        }

        harness.a_disabled = false;
        harness.a_retain = false;
        harness.rebuild();
        assert_eq!(
            harness.focused_ids(),
            vec![id("a")],
            "focus restored on enable"
        );

        // The key that started the write is still held when the
        // flight lands; its OS repeats must not start another write.
        for named in [Named::Enter, Named::Space] {
            assert!(
                harness.press_key(named, true).is_empty(),
                "held-key repeat after completion must not refire: {named:?}"
            );
        }
        assert_eq!(harness.press_key(Named::Enter, false), vec![10]);
        assert_eq!(harness.press_key(Named::ArrowDown, false), vec![11]);
    }

    #[test]
    fn disabled_for_other_reasons_or_unfocused_does_not_retain() {
        // Disabled by something else (retain not marked): focus drops.
        let mut harness = Harness::new();
        harness.focus_id("a");
        harness.a_disabled = true;
        harness.rebuild();
        assert!(harness.focused_ids().is_empty());
        harness.a_disabled = false;
        harness.rebuild();
        assert!(
            harness.focused_ids().is_empty(),
            "no restoration after other-disable"
        );
        assert!(harness.press_key(Named::Enter, false).is_empty());

        // Marked, but the control never held focus: nothing to retain.
        let mut harness = Harness::new();
        harness.a_disabled = true;
        harness.a_retain = true;
        harness.rebuild();
        harness.a_disabled = false;
        harness.a_retain = false;
        harness.rebuild();
        assert!(harness.focused_ids().is_empty());
    }

    #[test]
    fn tab_and_shift_tab_leave_retained_control_without_restoration() {
        let mut harness = Harness::new();
        harness.focus_id("a");
        harness.a_disabled = true;
        harness.a_retain = true;
        harness.rebuild();
        harness.focus_next();
        assert_eq!(
            harness.focused_ids(),
            vec![id("b")],
            "Tab moves to the next control"
        );
        harness.a_disabled = false;
        harness.a_retain = false;
        harness.rebuild();
        assert_eq!(
            harness.focused_ids(),
            vec![id("b")],
            "no snap-back after Tab"
        );

        let mut harness = Harness::new();
        harness.focus_id("b");
        harness.b_disabled = true;
        harness.b_retain = true;
        harness.rebuild();
        harness.focus_previous();
        assert_eq!(
            harness.focused_ids(),
            vec![id("a")],
            "Shift+Tab moves to the previous control"
        );
        harness.b_disabled = false;
        harness.b_retain = false;
        harness.rebuild();
        assert_eq!(
            harness.focused_ids(),
            vec![id("a")],
            "no snap-back after Shift+Tab"
        );
    }

    #[test]
    fn click_outside_leaves_retained_control_but_click_inside_keeps_it() {
        let mut harness = Harness::new();
        harness.focus_id("a");
        harness.a_disabled = true;
        harness.a_retain = true;
        harness.rebuild();

        let bounds = harness.a_bounds();
        let inside = Point::new(
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        );
        assert!(
            harness.press_mouse(inside).is_empty(),
            "disabled press is inert"
        );
        assert_eq!(
            harness.focused_ids(),
            vec![id("a")],
            "press on itself keeps retention"
        );

        assert!(harness.press_mouse(Point::new(390.0, 390.0)).is_empty());
        assert!(
            harness.focused_ids().is_empty(),
            "press elsewhere abandons retention"
        );
        harness.a_disabled = false;
        harness.a_retain = false;
        harness.rebuild();
        assert!(
            harness.focused_ids().is_empty(),
            "no restoration after click-away"
        );
    }

    #[test]
    fn non_left_press_outside_clears_retention_but_not_enabled_focus() {
        for button in [mouse::Button::Right, mouse::Button::Middle] {
            let mut harness = Harness::new();
            harness.focus_id("a");
            harness.a_disabled = true;
            harness.a_retain = true;
            harness.rebuild();
            assert!(
                harness
                    .press_mouse_button(Point::new(390.0, 390.0), button)
                    .is_empty()
            );
            assert!(
                harness.focused_ids().is_empty(),
                "{button:?} press elsewhere abandons retention"
            );
            harness.a_disabled = false;
            harness.a_retain = false;
            harness.rebuild();
            assert!(
                harness.focused_ids().is_empty(),
                "no restoration after {button:?} click-away"
            );
        }

        // Enabled baseline is unchanged: a non-left press outside an
        // enabled focused control does not clear its focus.
        let mut harness = Harness::new();
        harness.focus_id("a");
        assert!(
            harness
                .press_mouse_button(Point::new(390.0, 390.0), mouse::Button::Right)
                .is_empty()
        );
        assert_eq!(
            harness.focused_ids(),
            vec![id("a")],
            "enabled focus ignores non-left presses outside"
        );
    }

    #[test]
    fn explicit_focus_elsewhere_cancels_retention() {
        let mut harness = Harness::new();
        harness.focus_id("a");
        harness.a_disabled = true;
        harness.a_retain = true;
        harness.rebuild();
        harness.focus_id("b");
        assert_eq!(harness.focused_ids(), vec![id("b")]);
        harness.a_disabled = false;
        harness.a_retain = false;
        harness.rebuild();
        assert_eq!(
            harness.focused_ids(),
            vec![id("b")],
            "only the new focus remains"
        );
    }

    #[test]
    fn removed_widget_does_not_leave_sticky_focus() {
        let mut harness = Harness::new();
        harness.focus_id("a");
        harness.a_disabled = true;
        harness.a_retain = true;
        harness.rebuild();
        assert_eq!(harness.focused_ids(), vec![id("a")]);

        harness.include_a = false;
        harness.rebuild();
        assert!(
            harness.focused_ids().is_empty(),
            "removed widget holds no focus"
        );

        harness.include_a = true;
        harness.a_disabled = false;
        harness.a_retain = false;
        harness.rebuild();
        assert!(
            harness.focused_ids().is_empty(),
            "reappearing widget must not resurrect stale focus"
        );
    }
}
