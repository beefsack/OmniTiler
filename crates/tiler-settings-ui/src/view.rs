//! App shell plus the Tiling, Workspaces & Displays, and Appearance pages.
//!
//! Pages and fields are catalog-driven (`tiler_core::settings_catalog`):
//! sections render in catalog order under the page that owns them, and every
//! control carries the catalog label, help, options, bounds, and timing
//! help. Ordinary edits emit only the view-contract messages from
//! `crate::state` (`Edit` saves at once; continuous sliders emit `Slide`
//! with `Release` on pointer release, which the state debounces); nothing
//! here mutates host OS state, and there are no platform branches.
//!
//! Keybindings, Apps & Gaming, and System are reachable in the nav rail but
//! render an honest "not available in this build yet" card: this slice has
//! no real controls for them, so none are faked.
//!
//! Keyboard support: stock iced 0.14 buttons, togglers, radios, and sliders
//! do not participate in focus traversal (only text inputs implement
//! `Focusable`), so [`FocusWrap`] is a thin decorator that lends any control
//! a focus ring and Enter/Space activation plus arrow-key stepping, emitting
//! the same messages a pointer would. Tab order itself is owned by the
//! `Focusable` operations (`focus_next`/`focus_previous`), driven from
//! `main`'s subscription; hex inputs keep their native focus.

use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse;
use iced::advanced::overlay;
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::keyboard::key::Named;
use iced::widget::text::Style as TextStyle;
use iced::widget::{
    Column, Row, button, container, radio, scrollable, slider, space, text,
    text_input, toggler,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Rectangle, Theme};
use tiler_core::settings_catalog::{
    self, FieldDef, FieldType, SettingValue, SettingsPageId, Timing,
    FIELD_BORDER_COLOR, FIELD_BORDER_ENABLED, FIELD_BORDER_GAP, FIELD_BORDER_RADIUS,
    FIELD_BORDER_USE_THEME, FIELD_BORDER_WIDTH, FIELD_DRAG_PREVIEW_COLOR,
    FIELD_DRAG_PREVIEW_ENABLED, FIELD_PAGER_HIGHLIGHT_COLOR,
    FIELD_PAGER_HIGHLIGHT_USE_THEME, FIELD_UNDERLAY_COLOR, FIELD_UNDERLAY_ENABLED,
    FIELD_UNDERLAY_EXTENSION,
};
use tiler_settings::host_backend::{
    HealthSeverity, PlatformFieldKind, PlatformSettingsSection,
};
use tiler_settings::schema_v2::PortableValue;

use crate::state::{Message, State};

/// Fixed nav rail width in logical pixels.
const NAV_WIDTH: f32 = 212.0;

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
/// and steps with ArrowUp/ArrowDown. Mouse behaviour of the wrapped
/// control is untouched; clicking elsewhere unfocuses it.
struct FocusWrap<'a, Message> {
    content: Element<'a, Message>,
    id: Option<Id>,
    on_activate: Option<Message>,
    on_step_down: Option<Message>,
    on_step_up: Option<Message>,
    disabled: bool,
}

impl<'a, Message> FocusWrap<'a, Message> {
    fn new(content: impl Into<Element<'a, Message>>) -> Self {
        Self {
            content: content.into(),
            id: None,
            on_activate: None,
            on_step_down: None,
            on_step_up: None,
            disabled: false,
        }
    }

    fn id(mut self, id: &'static str) -> Self {
        self.id = Some(Id::new(id));
        self
    }

    /// Message emitted when the focused control is activated (Enter/Space).
    fn on_activate(mut self, message: Message) -> Self {
        self.on_activate = Some(message);
        self
    }

    /// Messages for ArrowDown (step down) and ArrowUp (step up).
    fn on_step(mut self, down: Message, up: Message) -> Self {
        self.on_step_down = Some(down);
        self.on_step_up = Some(up);
        self
    }

    /// Locked mode (settings cannot be edited right now): excluded from
    /// focus traversal, never activated by keyboard, and pointer/touch
    /// input is swallowed so the wrapped control stays inert while its
    /// saved value remains visible. State still refuses any message a
    /// stray event might carry.
    fn disabled(mut self, disabled: bool) -> Self {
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
        // sees them. Stock sliders answer ArrowUp/ArrowDown while merely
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
                Named::Enter | Named::Space | Named::ArrowUp | Named::ArrowDown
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
                let message = match named {
                    Named::Enter | Named::Space => self.on_activate.as_ref(),
                    Named::ArrowUp => self.on_step_up.as_ref(),
                    Named::ArrowDown => self.on_step_down.as_ref(),
                    _ => None,
                };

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

        let state = tree.state.downcast_ref::<FocusState>();

        if state.focused && !self.disabled {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: Border::default()
                        .color(theme.palette().primary)
                        .rounded(6.0),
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

/// Wrap one control so keyboard users can reach and activate it.
fn focusable<'a>(
    content: impl Into<Element<'a, Message>>,
    id: &'static str,
) -> FocusWrap<'a, Message> {
    FocusWrap::new(content).id(id)
}

// ---------------------------------------------------------------------------
// Value access (catalog defaults stand in until the first load lands)
// ---------------------------------------------------------------------------

fn default_portable(field: &FieldDef) -> PortableValue {
    match field.default {
        SettingValue::Bool(value) => PortableValue::Bool(value),
        SettingValue::Int(value) => PortableValue::Int(value),
        SettingValue::Float(value) => PortableValue::Float(value),
        SettingValue::Text(value) => PortableValue::Text(value.to_owned()),
    }
}

fn value_of(state: &State, field: &FieldDef) -> PortableValue {
    state
        .value(field.id)
        .unwrap_or_else(|| default_portable(field))
}

fn bool_of(state: &State, field: &FieldDef) -> bool {
    match value_of(state, field) {
        PortableValue::Bool(value) => value,
        _ => matches!(field.default, SettingValue::Bool(true)),
    }
}

fn int_of(state: &State, field: &FieldDef) -> i32 {
    match value_of(state, field) {
        PortableValue::Int(value) => value,
        PortableValue::Float(value) => value.round() as i32,
        _ => match field.default {
            SettingValue::Int(value) => value,
            _ => 0,
        },
    }
}

fn float_of(state: &State, field: &FieldDef) -> f64 {
    match value_of(state, field) {
        PortableValue::Float(value) => value,
        PortableValue::Int(value) => f64::from(value),
        _ => match field.default {
            SettingValue::Float(value) => value,
            _ => 0.0,
        },
    }
}

fn text_of(state: &State, field: &FieldDef) -> String {
    match value_of(state, field) {
        PortableValue::Text(value) => value,
        _ => match field.default {
            SettingValue::Text(value) => value.to_owned(),
            _ => String::new(),
        },
    }
}

fn field(id: &'static str) -> &'static FieldDef {
    settings_catalog::find_field(id).expect("catalog field id")
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        let text = format!("{value:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

// ---------------------------------------------------------------------------
// App shell
// ---------------------------------------------------------------------------

/// Root view: nav rail beside the current page.
pub(crate) fn view(state: &State) -> Element<'_, Message> {
    let page: Element<'_, Message> = if state.is_loading() {
        container(
            text("Loading settings...")
                .size(15.0)
                .style(|theme: &Theme| TextStyle {
                    color: Some(theme.palette().text.scale_alpha(0.65)),
                }),
        )
        .center(Length::Fill)
        .into()
    } else {
        page_content(state)
    };

    Row::new()
        .width(Length::Fill)
        .height(Length::Fill)
        .push(nav_rail(state))
        .push(
            container(space().width(Length::Fixed(1.0)).height(Length::Fill))
                .height(Length::Fill)
                .style(|theme: &Theme| container::Style {
                    text_color: None,
                    background: Some(Background::Color(
                        theme.palette().text.scale_alpha(0.14),
                    )),
                    border: Border::default(),
                    shadow: iced::Shadow::default(),
                    snap: true,
                }),
        )
        .push(page)
        .into()
}

fn nav_rail(state: &State) -> Element<'_, Message> {
    let current = state.page();
    let mut rail = Column::new()
        .width(Length::Fixed(NAV_WIDTH))
        .height(Length::Fill)
        .padding(16.0)
        .spacing(4.0)
        .push(text("OmniTiler Settings").size(17.0).font(bold()))
        .push(
            text("Changes are saved automatically.")
                .size(12.0)
                .style(muted_text),
        )
        .push(space().height(Length::Fixed(12.0)));

    for page in SettingsPageId::ALL {
        rail = rail.push(nav_item(page, page == current));
    }

    rail.push(space().height(Length::Fill)).into()
}

fn nav_item(page: SettingsPageId, selected: bool) -> Element<'static, Message> {
    let index = SettingsPageId::ALL
        .iter()
        .position(|candidate| *candidate == page)
        .expect("page in ALL");
    let previous = SettingsPageId::ALL[(index + SettingsPageId::ALL.len() - 1) % SettingsPageId::ALL.len()];
    let next = SettingsPageId::ALL[(index + 1) % SettingsPageId::ALL.len()];

    focusable(
        button(text(page.label()).size(14.0))
            .on_press(Message::Navigate(page))
            .width(Length::Fill)
            .padding([7.0, 12.0])
            .style(move |theme: &Theme, _status: button::Status| button::Style {
                background: selected.then(|| {
                    Background::Color(theme.palette().primary.scale_alpha(0.18))
                }),
                text_color: theme.palette().text,
                border: Border::default()
                    .color(Color::TRANSPARENT)
                    .rounded(8.0),
                shadow: iced::Shadow::default(),
                snap: true,
            }),
        page.id(),
    )
    .on_activate(Message::Navigate(page))
    .on_step(Message::Navigate(previous), Message::Navigate(next))
    .into()
}

fn bold() -> iced::Font {
    iced::Font {
        weight: iced::font::Weight::Bold,
        ..iced::Font::default()
    }
}

fn muted_text(theme: &Theme) -> TextStyle {
    TextStyle {
        color: Some(theme.palette().text.scale_alpha(0.62)),
    }
}

fn danger_text(theme: &Theme) -> TextStyle {
    TextStyle {
        color: Some(theme.palette().danger),
    }
}

// ---------------------------------------------------------------------------
// Page composition
// ---------------------------------------------------------------------------

fn page_content(state: &State) -> Element<'_, Message> {
    let page = state.page();

    // Header, inline error, and lock notice stay above the scrollable
    // body so the transient Saved pill and conflicts remain visible
    // while editing rows further down a long page. Their focusables
    // precede the scrollable in tree order, which the focus-reveal
    // operation accounts for.
    let mut header = Column::new()
        .width(Length::Fill)
        .padding([20.0, 24.0])
        .spacing(12.0)
        .push(page_header(state));

    if let Some(error) = state.error() {
        header = header.push(error_banner(error));
    }

    if !state.can_edit() {
        header = header.push(
            text(
                "These settings can't be changed right now; your saved values \
                 are shown below.",
            )
            .size(13.0)
            .style(muted_text),
        );
    }

    let mut content = Column::new()
        .width(Length::Fill)
        .padding([0.0, 24.0])
        .spacing(16.0);

    match page {
        SettingsPageId::Tiling
        | SettingsPageId::Workspaces
        | SettingsPageId::Appearance => {
            if page == SettingsPageId::Appearance {
                content = content.push(appearance_preview(state));
            }

            for section in settings_catalog::ALL_SECTIONS
                .iter()
                .filter(|section| section.page == page)
            {
                // `State::value` is `None` until loaded and for fields the
                // host backend does not support; either way no control is
                // rendered for it, so the supported surface is State's call.
                let fields: Vec<&FieldDef> = settings_catalog::ALL_FIELDS
                    .iter()
                    .filter(|field| {
                        field.section == section.id && state.value(field.id).is_some()
                    })
                    .collect();

                if !fields.is_empty() {
                    content = content.push(section_card(section.label, &fields, state));
                }
            }

            if page == SettingsPageId::Workspaces {
                for section in state.workspace_sections() {
                    if let Some(card) = workspace_backend_card(section) {
                        content = content.push(card);
                    }
                }
            }
        }
        SettingsPageId::Keybindings
        | SettingsPageId::AppsAndGaming
        | SettingsPageId::System => {
            content = content.push(unavailable_card(page));
        }
    }

    content = content.push(space().height(Length::Fixed(20.0)));

    Column::new()
        .width(Length::Fill)
        .height(Length::Fill)
        .push(header)
        .push(
            scrollable(content)
                .id(crate::focus::PAGE_SCROLL)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .into()
}

fn page_header(state: &State) -> Element<'_, Message> {
    let mut header = Row::new()
        .width(Length::Fill)
        .spacing(12.0)
        .align_y(Alignment::Center)
        .push(text(state.page().label()).size(22.0).font(bold()));

    if state.saved_visible() {
        header = header.push(
            container(text("Saved").size(12.0))
                .padding([3.0, 10.0])
                .style(|theme: &Theme| container::Style {
                    text_color: None,
                    background: Some(Background::Color(
                        theme.palette().success.scale_alpha(0.18),
                    )),
                    border: Border::default().rounded(999.0),
                    shadow: iced::Shadow::default(),
                    snap: true,
                }),
        );
    }

    header
        .push(space().width(Length::Fill))
        .push(
            focusable(
                button(text("Reload").size(13.0))
                    .on_press(Message::Reload)
                    .padding([6.0, 12.0])
                    .style(|theme: &Theme, _status: button::Status| button::Style {
                        background: None,
                        text_color: theme.palette().text,
                        border: Border::default()
                            .color(theme.palette().text.scale_alpha(0.35))
                            .rounded(8.0),
                        shadow: iced::Shadow::default(),
                        snap: true,
                    }),
                "reload",
            )
            .on_activate(Message::Reload),
        )
        .into()
}

fn error_banner(error: &str) -> Element<'_, Message> {
    container(
        Row::new()
            .width(Length::Fill)
            .spacing(12.0)
            .align_y(Alignment::Center)
            .push(
                text(error.to_owned())
                    .size(13.0)
                    .width(Length::Fill),
            )
            .push(
                focusable(
                    button(text("Reload settings").size(13.0))
                        .on_press(Message::Reload)
                        .padding([6.0, 12.0])
                        .style(|theme: &Theme, _status: button::Status| button::Style {
                            background: None,
                            text_color: theme.palette().danger,
                            border: Border::default()
                                .color(theme.palette().danger.scale_alpha(0.55))
                                .rounded(8.0),
                            shadow: iced::Shadow::default(),
                            snap: true,
                        }),
                    "error-reload",
                )
                .on_activate(Message::Reload),
            ),
    )
    .width(Length::Fill)
    .padding([10.0, 14.0])
    .style(|theme: &Theme| container::Style {
        text_color: Some(theme.palette().danger),
        background: Some(Background::Color(
            theme.palette().danger.scale_alpha(0.10),
        )),
        border: Border::default()
            .color(theme.palette().danger.scale_alpha(0.45))
            .rounded(10.0),
        shadow: iced::Shadow::default(),
        snap: true,
    })
    .into()
}

fn card_style(theme: &Theme) -> container::Style {
    container::Style {
        text_color: None,
        background: Some(Background::Color(
            theme.palette().text.scale_alpha(0.04),
        )),
        border: Border::default()
            .color(theme.palette().text.scale_alpha(0.12))
            .rounded(10.0),
        shadow: iced::Shadow::default(),
        snap: true,
    }
}

fn section_card(
    title: &str,
    fields: &[&FieldDef],
    state: &State,
) -> Element<'static, Message> {
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(14.0)
        .push(text(title.to_owned()).size(16.0).font(bold()));

    for field in fields {
        body = body.push(field_row(state, field));
    }

    container(body)
        .width(Length::Fill)
        .padding(16.0)
        .style(card_style)
        .into()
}

fn label_block(field: &FieldDef, tip: Option<&str>) -> Element<'static, Message> {
    let help = match tip {
        Some(tip) => format!("{} ({tip})", field.help),
        None => field.help.to_owned(),
    };

    Column::new()
        .spacing(2.0)
        .push(text(field.label).size(14.0))
        .push(text(help).size(12.0).style(muted_text))
        .into()
}

fn timing_line(field: &FieldDef) -> Option<Element<'static, Message>> {
    match field.timing {
        Timing::Live => None,
        Timing::NextAdmission => Some(
            text(field.timing_help)
                .size(12.0)
                .style(muted_text)
                .into(),
        ),
        Timing::Restart => Some(
            container(text(field.timing_help).size(12.0))
                .width(Length::Fill)
                .padding([8.0, 12.0])
                .style(|theme: &Theme| container::Style {
                    text_color: Some(theme.palette().text),
                    background: Some(Background::Color(
                        theme.palette().warning.scale_alpha(0.12),
                    )),
                    border: Border::default()
                        .color(theme.palette().warning.scale_alpha(0.45))
                        .rounded(8.0),
                    shadow: iced::Shadow::default(),
                    snap: true,
                })
                .into(),
        ),
    }
}

fn with_timing(
    body: Element<'static, Message>,
    field: &FieldDef,
) -> Element<'static, Message> {
    let mut column = Column::new().width(Length::Fill).spacing(6.0).push(body);

    if let Some(timing) = timing_line(field) {
        column = column.push(timing);
    }

    column.into()
}

fn field_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
    match field.field_type {
        FieldType::Bool => {
            let current = bool_of(state, field);
            let id = field.id;
            with_timing(
                Row::new()
                    .width(Length::Fill)
                    .spacing(12.0)
                    .align_y(Alignment::Center)
                    .push(
                        Column::new()
                            .width(Length::Fill)
                            .push(label_block(field, None)),
                    )
                    .push(
                        focusable(
                            toggler(current).on_toggle(move |value: bool| {
                                Message::Edit(id, PortableValue::Bool(value))
                            }),
                            id,
                        )
                        .disabled(!state.can_edit())
                        .on_activate(Message::Edit(
                            field.id,
                            PortableValue::Bool(!current),
                        )),
                    )
                    .into(),
                field,
            )
        }
        FieldType::Enum => with_timing(enum_row(state, field), field),
        FieldType::Int => with_timing(int_slider_row(state, field), field),
        FieldType::Float => with_timing(float_slider_row(state, field), field),
        FieldType::ColorRgb | FieldType::ColorArgb => {
            with_timing(color_row(state, field), field)
        }
    }
}

// ---------------------------------------------------------------------------
// Enum radios (stock pick lists have no keyboard path in iced 0.14)
// ---------------------------------------------------------------------------

fn enum_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
    let id = field.id;
    let current = text_of(state, field);
    let selected = field
        .options
        .iter()
        .find(|option| option.token == current)
        .map(|option| option.token)
        .unwrap_or_else(|| field.options.first().map_or("", |option| option.token));
    let tip = field
        .options
        .iter()
        .find(|option| option.token == selected)
        .map(|option| option.tip);

    let body = Column::new()
        .width(Length::Fill)
        .spacing(8.0)
        .push(label_block(field, tip));

    let mut radios = Column::new().spacing(6.0);
    for option in field.options {
        radios = radios.push(
            focusable(
                radio(
                    option.label,
                    option.token,
                    Some(selected),
                    move |token: &'static str| {
                        Message::Edit(id, PortableValue::Text(token.to_owned()))
                    },
                ),
                id,
            )
            .disabled(!state.can_edit())
            .on_activate(Message::Edit(
                field.id,
                PortableValue::Text(option.token.to_owned()),
            )),
        );
    }

    body.push(radios).into()
}

// ---------------------------------------------------------------------------
// Numeric sliders (Slide while dragging, Release on pointer release)
// ---------------------------------------------------------------------------

fn slider_value_text(field: &FieldDef, value: f64) -> String {
    if field.id == settings_catalog::FIELD_UNDERLAY_EXTENSION && value == -1.0 {
        "-1 (follows border width)".to_owned()
    } else {
        format_number(value)
    }
}

fn float_step(field: &FieldDef) -> f64 {
    if field.id == FIELD_BORDER_WIDTH { 0.5 } else { 1.0 }
}

fn int_slider_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
    let id = field.id;
    let min = field.min_int.unwrap_or(0);
    let max = field.max_int.unwrap_or(0);
    let value = int_of(state, field).clamp(min, max);

    Column::new()
        .width(Length::Fill)
        .spacing(6.0)
        .push(
            Row::new()
                .width(Length::Fill)
                .spacing(12.0)
                .align_y(Alignment::Center)
                .push(Column::new().width(Length::Fill).push(label_block(field, None)))
                .push(text(value.to_string()).size(13.0)),
        )
        .push(
            focusable(
                slider(min..=max, value, move |next: i32| {
                    Message::Slide(id, PortableValue::Int(next))
                })
                .step(1)
                .on_release(Message::Release(id))
                .width(Length::Fill),
                id,
            )
            .disabled(!state.can_edit())
            .on_activate(Message::Release(id))
            .on_step(
                Message::Edit(id, PortableValue::Int((value - 1).clamp(min, max))),
                Message::Edit(id, PortableValue::Int((value + 1).clamp(min, max))),
            ),
        )
        .into()
}

fn float_slider_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
    let id = field.id;
    let min = field.min_float.unwrap_or(0.0);
    let max = field.max_float.unwrap_or(0.0);
    let step = float_step(field);
    let value = float_of(state, field).clamp(min, max);

    Column::new()
        .width(Length::Fill)
        .spacing(6.0)
        .push(
            Row::new()
                .width(Length::Fill)
                .spacing(12.0)
                .align_y(Alignment::Center)
                .push(Column::new().width(Length::Fill).push(label_block(field, None)))
                .push(text(slider_value_text(field, value)).size(13.0)),
        )
        .push(
            focusable(
                slider(min..=max, value, move |next: f64| {
                    Message::Slide(id, PortableValue::Float(next))
                })
                .step(step)
                .on_release(Message::Release(id))
                .width(Length::Fill),
                id,
            )
            .disabled(!state.can_edit())
            .on_activate(Message::Release(id))
            .on_step(
                Message::Edit(
                    id,
                    PortableValue::Float((value - step).clamp(min, max)),
                ),
                Message::Edit(
                    id,
                    PortableValue::Float((value + step).clamp(min, max)),
                ),
            ),
        )
        .into()
}

// ---------------------------------------------------------------------------
// Colour editor: swatch preview, hex text, RGBA sliders, curated swatches
// ---------------------------------------------------------------------------

/// `(alpha, red, green, blue)` parsed from a catalog `#rrggbb`/`#aarrggbb`
/// string; `None` for anything else. Pure display helper: validation and
/// refusal stay with the catalog and `State`.
fn parse_hex(text: &str) -> Option<(u8, u8, u8, u8)> {
    let digits = text.strip_prefix('#')?;
    let pair = |index: usize| u8::from_str_radix(digits.get(index..index + 2)?, 16).ok();
    match digits.len() {
        6 => Some((255, pair(0)?, pair(2)?, pair(4)?)),
        8 => Some((pair(0)?, pair(2)?, pair(4)?, pair(6)?)),
        _ => None,
    }
}

fn format_hex((alpha, red, green, blue): (u8, u8, u8, u8), argb: bool) -> String {
    if argb {
        format!("#{alpha:02x}{red:02x}{green:02x}{blue:02x}")
    } else {
        format!("#{red:02x}{green:02x}{blue:02x}")
    }
}

fn hex_with_channel(
    channels: (u8, u8, u8, u8),
    channel: usize,
    value: i32,
    argb: bool,
) -> String {
    let mut next = channels;
    let value = value.clamp(0, 255) as u8;
    match channel {
        0 => next.0 = value,
        1 => next.1 = value,
        2 => next.2 = value,
        _ => next.3 = value,
    }
    format_hex(next, argb)
}

fn channels_of(state: &State, field: &FieldDef) -> (u8, u8, u8, u8) {
    parse_hex(&text_of(state, field)).unwrap_or_else(|| {
        parse_hex(match field.default {
            SettingValue::Text(text) => text,
            _ => "#000000",
        })
        .unwrap_or((255, 0, 0, 0))
    })
}

fn swatch_block(color: Color, width: f32, height: f32) -> Element<'static, Message> {
    container(space()
        .width(Length::Fixed(width))
        .height(Length::Fixed(height)))
    .style(move |theme: &Theme| container::Style {
        text_color: None,
        background: Some(Background::Color(color)),
        border: Border::default()
            .color(theme.palette().text.scale_alpha(0.25))
            .rounded(6.0),
        shadow: iced::Shadow::default(),
        snap: true,
    })
    .into()
}

const SWATCHES: [(&str, &str); 9] = [
    ("Blue", "2a82da"),
    ("Red", "d64545"),
    ("Orange", "e67e22"),
    ("Yellow", "e3b505"),
    ("Green", "3da35d"),
    ("Teal", "2a9d8f"),
    ("Purple", "7d5ba6"),
    ("Gray", "8a8f98"),
    ("Dark", "2b2f36"),
];

fn color_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
    let id = field.id;
    let argb = field.field_type == FieldType::ColorArgb;
    let channels = channels_of(state, field);
    let (alpha, red, green, blue) = channels;
    let current = Color::from_rgba(
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
        f32::from(alpha) / 255.0,
    );
    let shown = state
        .hex_draft(id)
        .map_or_else(|| format_hex(channels, argb), str::to_owned);

    let mut hex_row = Row::new()
        .spacing(12.0)
        .align_y(Alignment::Center)
        .push(swatch_block(current, 38.0, 30.0))
        .push(
            text_input(if argb { "#aarrggbb" } else { "#rrggbb" }, &shown)
                .id(id)
                .on_input_maybe(
                    state.can_edit().then_some(move |draft| Message::HexDraft(id, draft)),
                )
                .on_submit(Message::CommitHex(id))
                .width(Length::Fixed(132.0))
                .padding([7.0, 10.0]),
        )
        .push(
            text(if argb {
                "8 hex digits including alpha; Enter applies"
            } else {
                "6 hex digits; Enter applies"
            })
            .size(12.0)
            .style(muted_text),
        );

    if let Some(error) = state.hex_error(id) {
        hex_row = hex_row.push(
            text(error.to_owned())
                .size(12.0)
                .style(danger_text),
        );
    }

    let mut editor = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(label_block(field, None))
        .push(hex_row);

    let channel_rows: [(&str, i32); 4] = [
        ("Red", i32::from(red)),
        ("Green", i32::from(green)),
        ("Blue", i32::from(blue)),
        ("Alpha", i32::from(alpha)),
    ];
    let channel_count = if argb { 4 } else { 3 };

    for (index, (label, value)) in channel_rows.iter().take(channel_count).enumerate() {
        let channel = if argb { index } else { index + 1 };
        editor = editor.push(
            Row::new()
                .width(Length::Fill)
                .spacing(12.0)
                .align_y(Alignment::Center)
                .push(text(*label).size(13.0).width(Length::Fixed(52.0)))
                .push(
                    focusable(
                        slider(0..=255, *value, move |next: i32| {
                            Message::Slide(
                                id,
                                PortableValue::Text(hex_with_channel(
                                    channels, channel, next, argb,
                                )),
                            )
                        })
                        .step(1)
                        .on_release(Message::Release(id))
                        .width(Length::Fill),
                        id,
                    )
                    .disabled(!state.can_edit())
                    .on_activate(Message::Release(id))
                    .on_step(
                        Message::Edit(
                            id,
                            PortableValue::Text(hex_with_channel(
                                channels,
                                channel,
                                value - 1,
                                argb,
                            )),
                        ),
                        Message::Edit(
                            id,
                            PortableValue::Text(hex_with_channel(
                                channels,
                                channel,
                                value + 1,
                                argb,
                            )),
                        ),
                    ),
                )
                .push(
                    text(value.to_string())
                        .size(13.0)
                        .width(Length::Fixed(34.0))
                        .align_x(iced::alignment::Horizontal::Right),
                ),
        );
    }

    let mut swatches = Row::new().spacing(8.0);
    for (label, rgb) in SWATCHES {
        let hex = if argb {
            format!("#{alpha:02x}{rgb}")
        } else {
            format!("#{rgb}")
        };
        let swatch_color = parse_hex(&format!("#{rgb}")).map_or(
            Color::TRANSPARENT,
            |(sw_alpha, sw_red, sw_green, sw_blue)| {
                Color::from_rgba(
                    f32::from(sw_red) / 255.0,
                    f32::from(sw_green) / 255.0,
                    f32::from(sw_blue) / 255.0,
                    if argb {
                        f32::from(alpha) / 255.0
                    } else {
                        f32::from(sw_alpha) / 255.0
                    },
                )
            },
        );

        swatches = swatches.push(
            Column::new().spacing(2.0).align_x(iced::alignment::Horizontal::Center).push(
                focusable(
                    button(swatch_block(swatch_color, 34.0, 22.0))
                        .on_press(Message::Edit(
                            id,
                            PortableValue::Text(hex.clone()),
                        ))
                        .padding(0.0)
                        .style(|_theme: &Theme, _status: button::Status| button::Style {
                            background: None,
                            text_color: Color::TRANSPARENT,
                            border: Border::default(),
                            shadow: iced::Shadow::default(),
                            snap: true,
                        }),
                    id,
                )
                .disabled(!state.can_edit())
                .on_activate(Message::Edit(id, PortableValue::Text(hex))),
            )
            .push(
                text(label)
                    .size(10.0)
                    .style(muted_text)
                    .width(Length::Fixed(44.0))
                    .align_x(iced::alignment::Horizontal::Center),
            ),
        );
    }

    editor.push(swatches).into()
}

// ---------------------------------------------------------------------------
// Appearance live preview (styled containers only; updates instantly
// because it re-reads the optimistic values on every frame)
// ---------------------------------------------------------------------------

fn preview_color(state: &State, field_id: &'static str) -> Color {
    let (alpha, red, green, blue) = channels_of(state, field(field_id));
    Color::from_rgba(
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
        f32::from(alpha) / 255.0,
    )
}

fn text_on(color: Color) -> Color {
    if color.relative_luminance() > 0.35 {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

fn appearance_preview(state: &State) -> Element<'_, Message> {
    let border_enabled = bool_of(state, field(FIELD_BORDER_ENABLED));
    let border_width = float_of(state, field(FIELD_BORDER_WIDTH)) as f32;
    let border_gap = float_of(state, field(FIELD_BORDER_GAP)) as f32;
    let border_radius = float_of(state, field(FIELD_BORDER_RADIUS)) as f32;
    let border_color = preview_color(state, FIELD_BORDER_COLOR);
    let border_uses_theme = bool_of(state, field(FIELD_BORDER_USE_THEME));
    let underlay_enabled = bool_of(state, field(FIELD_UNDERLAY_ENABLED));
    let underlay_color = preview_color(state, FIELD_UNDERLAY_COLOR);
    let underlay_extension = float_of(state, field(FIELD_UNDERLAY_EXTENSION)) as f32;
    let drag_enabled = bool_of(state, field(FIELD_DRAG_PREVIEW_ENABLED));
    let drag_color = preview_color(state, FIELD_DRAG_PREVIEW_COLOR);
    let pager_color = preview_color(state, FIELD_PAGER_HIGHLIGHT_COLOR);
    let pager_uses_theme = bool_of(state, field(FIELD_PAGER_HIGHLIGHT_USE_THEME));

    let mini_window = |label: &'static str| {
        container(text(label).size(11.0).style(muted_text))
            .width(Length::Fixed(96.0))
            .height(Length::Fixed(52.0))
            .padding(8.0)
            .style(|theme: &Theme| container::Style {
                text_color: None,
                background: Some(Background::Color(
                    theme.palette().text.scale_alpha(0.07),
                )),
                border: Border::default()
                    .color(theme.palette().text.scale_alpha(0.18))
                    .rounded(6.0),
                shadow: iced::Shadow::default(),
                snap: true,
            })
    };

    let window_body = Column::new()
        .spacing(8.0)
        .push(text("Active window").size(13.0).font(bold()))
        .push(
            Row::new()
                .spacing(8.0)
                .push(mini_window("Window A"))
                .push(mini_window("Window B")),
        );

    let bordered_window = container(window_body)
        .width(Length::Fill)
        .padding(border_gap)
        .style(move |theme: &Theme| container::Style {
            text_color: None,
            background: Some(Background::Color(theme.palette().background)),
            border: Border {
                color: if border_uses_theme {
                    theme.palette().primary
                } else {
                    border_color
                },
                width: if border_enabled { border_width } else { 0.0 },
                radius: border_radius.into(),
            },
            shadow: iced::Shadow::default(),
            snap: true,
        });

    let extension = if underlay_extension < 0.0 {
        border_width
    } else {
        underlay_extension
    };

    let underlaid = container(bordered_window)
        .width(Length::Fill)
        .padding(if underlay_enabled { extension } else { 0.0 })
        .style(move |_theme: &Theme| container::Style {
            text_color: None,
            background: underlay_enabled.then_some(Background::Color(underlay_color)),
            border: Border::default()
                .color(Color::TRANSPARENT)
                .rounded(border_radius + extension),
            shadow: iced::Shadow::default(),
            snap: true,
        });

    let drag_line: Element<'_, Message> = if drag_enabled {
        container(text("Drag insertion point").size(11.0))
            .padding([5.0, 10.0])
            .style(move |theme: &Theme| container::Style {
                text_color: Some(theme.palette().text),
                background: Some(Background::Color(drag_color)),
                border: Border::default().rounded(6.0),
                shadow: iced::Shadow::default(),
                snap: true,
            })
            .into()
    } else {
        text("Drag preview is off")
            .size(12.0)
            .style(muted_text)
            .into()
    };

    let mut pager_row = Row::new()
        .spacing(6.0)
        .align_y(Alignment::Center)
        .push(text("Pager").size(12.0).style(muted_text));
    for number in 1..=3 {
        let active = number == 1;
        pager_row = pager_row.push(
            container(text(number.to_string()).size(12.0))
                .padding([3.0, 9.0])
                .style(move |theme: &Theme| {
                    let highlight = if pager_uses_theme {
                        theme.palette().primary
                    } else {
                        pager_color
                    };
                    container::Style {
                        text_color: Some(if active {
                            text_on(highlight)
                        } else {
                            theme.palette().text
                        }),
                        background: active.then_some(Background::Color(highlight)),
                        border: Border::default()
                            .color(if active {
                                Color::TRANSPARENT
                            } else {
                                highlight.scale_alpha(0.6)
                            })
                            .rounded(6.0),
                        shadow: iced::Shadow::default(),
                        snap: true,
                    }
                }),
        );
    }

    container(
        Column::new()
            .width(Length::Fill)
            .spacing(12.0)
            .push(text("Preview").size(16.0).font(bold()))
            .push(
                text(
                    "Live preview of the active border, group underlay, drag preview, \
                     and pager highlight. Theme-accent colours follow your system accent.",
                )
                .size(12.0)
                .style(muted_text),
            )
            .push(underlaid)
            .push(drag_line)
            .push(pager_row),
    )
    .width(Length::Fill)
    .padding(16.0)
    .style(card_style)
    .into()
}

// ---------------------------------------------------------------------------
// Read-only workspace backend descriptors (no host actions here)
// ---------------------------------------------------------------------------

fn workspace_backend_card(
    section: &PlatformSettingsSection,
) -> Option<Element<'_, Message>> {
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(text(section.title.clone()).size(16.0).font(bold()));

    if let Some(subtitle) = &section.subtitle {
        body = body.push(text(subtitle.clone()).size(12.0).style(muted_text));
    }

    let mut rendered = false;
    for descriptor in &section.fields {
        if let PlatformFieldKind::ReadOnlyStatus { badge, severity } = &descriptor.kind {
            rendered = true;
            body = body.push(
                Row::new()
                    .width(Length::Fill)
                    .spacing(12.0)
                    .align_y(Alignment::Center)
                    .push(
                        Column::new()
                            .width(Length::Fill)
                            .spacing(2.0)
                            .push(text(descriptor.label.clone()).size(13.0))
                            .push(
                                text(descriptor.description.clone())
                                    .size(12.0)
                                    .style(muted_text),
                            ),
                    )
                    .push(badge_chip(badge, *severity)),
            );
        }
    }

    rendered.then(|| {
        container(body)
            .width(Length::Fill)
            .padding(16.0)
            .style(card_style)
            .into()
    })
}

fn badge_chip(badge: &str, severity: HealthSeverity) -> Element<'_, Message> {
    container(text(badge.to_owned()).size(11.0))
        .padding([3.0, 9.0])
        .style(move |theme: &Theme| {
            let palette = theme.palette();
            let color = match severity {
                HealthSeverity::Healthy => palette.success,
                HealthSeverity::Advisory => palette.warning,
                HealthSeverity::ActionRequired => palette.danger,
            };
            container::Style {
                text_color: Some(palette.text),
                background: Some(Background::Color(color.scale_alpha(0.15))),
                border: Border::default()
                    .color(color.scale_alpha(0.5))
                    .rounded(999.0),
                shadow: iced::Shadow::default(),
                snap: true,
            }
        })
        .into()
}

// ---------------------------------------------------------------------------
// Pages not covered by this slice
// ---------------------------------------------------------------------------

fn unavailable_card(page: SettingsPageId) -> Element<'static, Message> {
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(8.0)
        .push(
            text(format!("{} is not available in this build yet", page.label()))
                .size(16.0)
                .font(bold()),
        )
        .push(
            text(
                "This first Settings slice covers Tiling, Workspaces & Displays, \
                 and Appearance, which save automatically. Nothing on this page \
                 can be changed yet.",
            )
            .size(13.0)
            .style(muted_text),
        );

    if page == SettingsPageId::AppsAndGaming {
        body = body.push(
            text(settings_catalog::APP_RULES_HELP)
                .size(13.0)
                .style(muted_text),
        );
    }

    container(body)
        .width(Length::Fill)
        .padding(16.0)
        .style(card_style)
        .into()
}
