use iced::widget::{
    Column, Row, button, container, radio, scrollable, slider, space, text, toggler,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use tiler_core::settings_catalog::{
    self, FIELD_BORDER_WIDTH, FieldDef, FieldType, SettingsPageId, Timing,
};
use tiler_settings::host_backend::{
    HealthSeverity, PlatformFieldDescriptor, PlatformFieldKind, PlatformSettingsSection,
};
use tiler_settings::schema_v2::PortableValue;

use super::color::color_row;
use super::focus_wrap::focusable;
use super::keybindings::keybindings_page;
use super::preview::appearance_preview;
use super::{
    NAV_WIDTH, bold, bool_of, bordered, card_style, float_of, format_number, int_of, label_block,
    muted_text, text_of,
};
use crate::state::system;
use crate::state::{Message, State};

/// Stable focus id for the Workspaces-page per-display toggler.
const PER_DISPLAY_TOGGLE_ID: &str = "workspaces-per-display";

// ---------------------------------------------------------------------------
// App shell
// ---------------------------------------------------------------------------

/// Root view: nav rail beside the current page.
pub(crate) fn view(state: &State) -> Element<'_, Message> {
    let page: Element<'_, Message> = if state.is_loading() {
        container(text("Loading settings...").size(15.0).style(muted_text))
            .center(Length::Fill)
            .into()
    } else {
        page_content(state)
    };

    let content = Row::new()
        .width(Length::Fill)
        .height(Length::Fill)
        .push(nav_rail(state))
        .push(
            container(space().width(Length::Fixed(1.0)).height(Length::Fill))
                .height(Length::Fill)
                .style(|theme: &Theme| container::Style {
                    text_color: None,
                    background: Some(Background::Color(theme.palette().text.scale_alpha(0.14))),
                    border: Border::default(),
                    shadow: iced::Shadow::default(),
                    snap: true,
                }),
        )
        .push(page)
        .into();
    super::recorder_input::shield(content, state.capture_input_generation())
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
            text("Ordinary settings save automatically.")
                .size(12.0)
                .style(muted_text),
        )
        .push(space().height(Length::Fixed(12.0)));

    for page in SettingsPageId::ALL {
        rail = rail.push(nav_item(page, page == current));
    }

    rail.push(space().height(Length::Fill)).into()
}

/// The pages before and after `page` in the sidebar, wrapping at both ends.
fn nav_neighbours(page: SettingsPageId) -> (SettingsPageId, SettingsPageId) {
    let index = SettingsPageId::ALL
        .iter()
        .position(|candidate| *candidate == page)
        .expect("page in ALL");
    let previous =
        SettingsPageId::ALL[(index + SettingsPageId::ALL.len() - 1) % SettingsPageId::ALL.len()];
    let next = SettingsPageId::ALL[(index + 1) % SettingsPageId::ALL.len()];
    (previous, next)
}

/// Messages a sidebar item emits on ArrowDown and ArrowUp: down moves to
/// the next page, up to the previous one.
fn nav_arrow_messages(page: SettingsPageId) -> (Message, Message) {
    let (previous, next) = nav_neighbours(page);
    (Message::Navigate(next), Message::Navigate(previous))
}

fn nav_item(page: SettingsPageId, selected: bool) -> Element<'static, Message> {
    let (arrow_down, arrow_up) = nav_arrow_messages(page);

    // `main` focuses the selected item by this id after a Navigate message.
    focusable(
        button(text(page.label()).size(14.0))
            .on_press(Message::Navigate(page))
            .width(Length::Fill)
            .padding([7.0, 12.0])
            .style(
                move |theme: &Theme, _status: button::Status| button::Style {
                    background: selected
                        .then(|| Background::Color(theme.palette().primary.scale_alpha(0.18))),
                    text_color: theme.palette().text,
                    border: bordered(Color::TRANSPARENT, 8.0),
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
            ),
    )
    .id(page.id())
    .on_activate(Message::Navigate(page))
    .on_arrow_down(arrow_down)
    .on_arrow_up(arrow_up)
    .into()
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

    if let Some(notice) = state.edit_notice() {
        header = header.push(
            text(if page == SettingsPageId::Keybindings {
                "Keybindings can't be edited or applied right now."
            } else if notice == crate::state::EditNotice::Blocked {
                "These settings can't be changed right now; your saved values are shown below."
            } else {
                "Settings aren't available yet."
            })
            .size(13.0)
            .style(muted_text),
        );
    }

    let mut content = Column::new()
        .width(Length::Fill)
        .padding([0.0, 24.0])
        .spacing(16.0);

    match page {
        SettingsPageId::Tiling | SettingsPageId::Workspaces | SettingsPageId::Appearance => {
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
                    .filter(|field| field.section == section.id && state.value(field.id).is_some())
                    .collect();

                if !fields.is_empty() {
                    content = content.push(section_card(section.label, &fields, state));
                }
            }

            if page == SettingsPageId::Workspaces {
                for section in state.workspace_sections() {
                    if let Some(card) = workspace_backend_card(state, section) {
                        content = content.push(card);
                    }
                }
            }
        }
        SettingsPageId::Keybindings => {
            content = content.push(keybindings_page(state));
        }
        SettingsPageId::AppsAndGaming => {
            content = content.push(unavailable_card(page));
        }
        SettingsPageId::System => {
            content = content.push(super::system::system_page(state));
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
                    background: Some(Background::Color(theme.palette().success.scale_alpha(0.18))),
                    border: bordered(Color::TRANSPARENT, 999.0),
                    shadow: iced::Shadow::default(),
                    snap: true,
                }),
        );
    }

    if state.page() == SettingsPageId::Keybindings {
        return header.into();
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
                        border: bordered(theme.palette().text.scale_alpha(0.35), 8.0),
                        shadow: iced::Shadow::default(),
                        snap: true,
                    }),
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
            .push(text(error.to_owned()).size(13.0).width(Length::Fill))
            .push(
                focusable(
                    button(text("Reload settings").size(13.0))
                        .on_press(Message::Reload)
                        .padding([6.0, 12.0])
                        .style(|theme: &Theme, _status: button::Status| button::Style {
                            background: None,
                            text_color: theme.palette().danger,
                            border: bordered(theme.palette().danger.scale_alpha(0.55), 8.0),
                            shadow: iced::Shadow::default(),
                            snap: true,
                        }),
                )
                .on_activate(Message::Reload),
            ),
    )
    .width(Length::Fill)
    .padding([10.0, 14.0])
    .style(|theme: &Theme| container::Style {
        text_color: Some(theme.palette().danger),
        background: Some(Background::Color(theme.palette().danger.scale_alpha(0.10))),
        border: bordered(theme.palette().danger.scale_alpha(0.45), 10.0),
        shadow: iced::Shadow::default(),
        snap: true,
    })
    .into()
}

fn section_card(title: &str, fields: &[&FieldDef], state: &State) -> Element<'static, Message> {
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

fn timing_line(field: &FieldDef) -> Option<Element<'static, Message>> {
    match field.timing {
        Timing::Live => None,
        Timing::NextAdmission => Some(text(field.timing_help).size(12.0).style(muted_text).into()),
        Timing::Restart => Some(
            container(text(field.timing_help).size(12.0))
                .width(Length::Fill)
                .padding([8.0, 12.0])
                .style(|theme: &Theme| container::Style {
                    text_color: Some(theme.palette().text),
                    background: Some(Background::Color(theme.palette().warning.scale_alpha(0.12))),
                    border: bordered(theme.palette().warning.scale_alpha(0.45), 8.0),
                    shadow: iced::Shadow::default(),
                    snap: true,
                })
                .into(),
        ),
    }
}

fn with_timing(body: Element<'static, Message>, field: &FieldDef) -> Element<'static, Message> {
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
                        focusable(toggler(current).on_toggle(move |value: bool| {
                            Message::Edit(id, PortableValue::Bool(value))
                        }))
                        .disabled(!state.can_edit())
                        .on_activate(Message::Edit(field.id, PortableValue::Bool(!current))),
                    )
                    .into(),
                field,
            )
        }
        FieldType::Enum => with_timing(enum_row(state, field), field),
        FieldType::Int => with_timing(int_slider_row(state, field), field),
        FieldType::Float => with_timing(float_slider_row(state, field), field),
        FieldType::ColorRgb | FieldType::ColorArgb => with_timing(color_row(state, field), field),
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
            focusable(radio(
                option.label,
                option.token,
                Some(selected),
                move |token: &'static str| Message::Edit(id, PortableValue::Text(token.to_owned())),
            ))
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
    if field.id == FIELD_BORDER_WIDTH {
        0.5
    } else {
        1.0
    }
}

fn int_slider_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
    let id = field.id;
    let min = field.min_int.unwrap_or(0);
    let max = field.max_int.unwrap_or(0);
    let value = int_of(state, field).clamp(min, max);
    let decrease = Message::Edit(id, PortableValue::Int((value - 1).clamp(min, max)));
    let increase = Message::Edit(id, PortableValue::Int((value + 1).clamp(min, max)));

    Column::new()
        .width(Length::Fill)
        .spacing(6.0)
        .push(
            Row::new()
                .width(Length::Fill)
                .spacing(12.0)
                .align_y(Alignment::Center)
                .push(
                    Column::new()
                        .width(Length::Fill)
                        .push(label_block(field, None)),
                )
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
            )
            .disabled(!state.can_edit())
            .on_activate(Message::Release(id))
            .on_arrow_down(decrease.clone())
            .on_arrow_up(increase.clone())
            .on_arrow_left(decrease)
            .on_arrow_right(increase),
        )
        .into()
}

fn float_slider_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
    let id = field.id;
    let min = field.min_float.unwrap_or(0.0);
    let max = field.max_float.unwrap_or(0.0);
    let step = float_step(field);
    let value = float_of(state, field).clamp(min, max);
    let decrease = Message::Edit(id, PortableValue::Float((value - step).clamp(min, max)));
    let increase = Message::Edit(id, PortableValue::Float((value + step).clamp(min, max)));

    Column::new()
        .width(Length::Fill)
        .spacing(6.0)
        .push(
            Row::new()
                .width(Length::Fill)
                .spacing(12.0)
                .align_y(Alignment::Center)
                .push(
                    Column::new()
                        .width(Length::Fill)
                        .push(label_block(field, None)),
                )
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
            )
            .disabled(!state.can_edit())
            .on_activate(Message::Release(id))
            .on_arrow_down(decrease.clone())
            .on_arrow_up(increase.clone())
            .on_arrow_left(decrease)
            .on_arrow_right(increase),
        )
        .into()
}
// ---------------------------------------------------------------------------
// Workspace backend descriptors: read-only statuses, plus the one
// writable GNOME 50+ per-display toggle (host write via the System lane)
// ---------------------------------------------------------------------------

/// Label-plus-description column shared by every descriptor row in
/// a workspace backend card.
fn descriptor_label(descriptor: &PlatformFieldDescriptor) -> Element<'static, Message> {
    Column::new()
        .width(Length::Fill)
        .spacing(2.0)
        .push(text(descriptor.label.clone()).size(13.0))
        .push(
            text(descriptor.description.clone())
                .size(12.0)
                .style(muted_text),
        )
        .into()
}

fn workspace_backend_card<'a>(
    state: &State,
    section: &'a PlatformSettingsSection,
) -> Option<Element<'a, Message>> {
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(text(section.title.clone()).size(16.0).font(bold()));

    if let Some(subtitle) = &section.subtitle {
        body = body.push(text(subtitle.clone()).size(12.0).style(muted_text));
    }

    let mut rendered = false;
    for descriptor in &section.fields {
        match &descriptor.kind {
            PlatformFieldKind::ReadOnlyStatus { badge, severity } => {
                rendered = true;
                body = body.push(
                    Row::new()
                        .width(Length::Fill)
                        .spacing(12.0)
                        .align_y(Alignment::Center)
                        .push(descriptor_label(descriptor))
                        .push(badge_chip(badge, *severity)),
                );
            }
            PlatformFieldKind::Toggle { value }
                if descriptor.id == system::PER_DISPLAY_WORKSPACES_FIELD_ID =>
            {
                // Verified value from the host-write lane when it has
                // one (set at load, updated by a landed write); the
                // descriptor is the fallback before that first read.
                let verified = state.system().per_display_workspaces();
                match verified {
                    Some(Err(_)) => {
                        rendered = true;
                        body = body.push(
                            Row::new()
                                .width(Length::Fill)
                                .spacing(12.0)
                                .align_y(Alignment::Center)
                                .push(descriptor_label(descriptor))
                                .push(badge_chip("Unavailable", HealthSeverity::Advisory)),
                        );
                    }
                    Some(Ok(None)) => {}
                    _ => {
                        rendered = true;
                        let on = match verified {
                            Some(Ok(Some(verified_value))) => *verified_value,
                            _ => *value,
                        };
                        let mut row = Row::new()
                            .width(Length::Fill)
                            .spacing(10.0)
                            .align_y(Alignment::Center);
                        if state.host_toggle_admissible() {
                            row = row.push(
                                focusable(toggler(on).on_toggle(|new| {
                                    Message::System(Box::new(system::Message::HostToggle(
                                        system::PER_DISPLAY_WORKSPACES_FIELD_ID,
                                        new,
                                    )))
                                }))
                                .id(PER_DISPLAY_TOGGLE_ID)
                                .on_activate(Message::System(Box::new(
                                    system::Message::HostToggle(
                                        system::PER_DISPLAY_WORKSPACES_FIELD_ID,
                                        !on,
                                    ),
                                ))),
                            );
                        } else {
                            row = row.push(text(if on { "On" } else { "Off" }).size(13.0));
                        }
                        row = row.push(descriptor_label(descriptor));
                        if state.system().host_busy() {
                            row = row.push(text("Saving...").size(13.0).style(muted_text));
                        }
                        body = body.push(row);
                    }
                }
                // Like the debug-logging card, the lane's write
                // error for this field renders whatever the
                // verified readback is (failed read or unsupported
                // included), and alone it keeps the card rendered.
                if let Some(error) = state
                    .system()
                    .error_for(system::PER_DISPLAY_WORKSPACES_FIELD_ID)
                {
                    rendered = true;
                    body = body.push(text(error.to_owned()).size(13.0).style(muted_text));
                }
            }
            _ => {}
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

pub(super) fn badge_chip(badge: &str, severity: HealthSeverity) -> Element<'_, Message> {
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
                border: bordered(color.scale_alpha(0.5), 999.0),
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
            text(format!(
                "{} is not available in this build yet",
                page.label()
            ))
            .size(16.0)
            .font(bold()),
        )
        .push(
            text(
                "Settings so far cover Tiling, Workspaces & Displays, and \
                 Appearance (saved automatically) and Keybindings (staged \
                 edits with explicit Apply). Nothing on this page can be \
                 changed yet.",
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

#[cfg(test)]
mod tests {
    use super::*;

    fn navigate_to(message: Message) -> SettingsPageId {
        match message {
            Message::Navigate(page) => page,
            _ => panic!("expected a Navigate message"),
        }
    }

    #[test]
    fn sidebar_arrow_down_goes_to_next_page_and_arrow_up_to_previous() {
        let (down, up) = nav_arrow_messages(SettingsPageId::Tiling);
        assert_eq!(navigate_to(down), SettingsPageId::Workspaces);
        assert_eq!(navigate_to(up), SettingsPageId::System);

        let (down, up) = nav_arrow_messages(SettingsPageId::Appearance);
        assert_eq!(navigate_to(down), SettingsPageId::Keybindings);
        assert_eq!(navigate_to(up), SettingsPageId::Workspaces);

        let (down, up) = nav_arrow_messages(SettingsPageId::System);
        assert_eq!(navigate_to(down), SettingsPageId::Tiling);
        assert_eq!(navigate_to(up), SettingsPageId::AppsAndGaming);
    }

    #[test]
    fn per_display_toggle_renders_and_exercises_host_write() {
        use iced::advanced::clipboard::Null;
        use iced::advanced::layout::{Limits, Node};
        use iced::advanced::widget::operation::Focusable;
        use iced::advanced::widget::operation::focusable::focus as focus_by_id;
        use iced::advanced::widget::{Id, Operation, Tree};
        use iced::advanced::{Layout, Shell};
        use iced::keyboard::key::{Code, Named, Physical};
        use iced::keyboard::{Event as KeyboardEvent, Key, Location, Modifiers};
        use iced::{Event, Font, Pixels, Rectangle, Size};
        use tiler_settings::host_backend::{
            PlatformFieldDescriptor, PlatformFieldKind, PlatformSettingsSection,
        };
        use tiler_settings::schema_v2::{PortableSettingsV2, RevisionToken};
        use tiler_settings::storage::{LoadedSettings, SettingsSource};

        use crate::state::{Effect, LoadOutcome, LoadPurpose, system};

        // Backend contract (GNOME 50+): a writable Toggle, not a status.
        const FIELD_ID: &str = "workspaces.per-display";
        const TOGGLE_ID: &str = "workspaces-per-display";

        #[derive(Default)]
        struct Collect {
            ids: Vec<Option<Id>>,
            focused: Vec<Option<Id>>,
        }
        impl Operation<()> for Collect {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
                operate(self);
            }
            fn focusable(
                &mut self,
                id: Option<&Id>,
                _bounds: Rectangle,
                state: &mut dyn Focusable,
            ) {
                self.ids.push(id.cloned());
                if state.is_focused() {
                    self.focused.push(id.cloned());
                }
            }
        }

        let section = PlatformSettingsSection {
            id: "gnome-workspaces".to_owned(),
            page: SettingsPageId::Workspaces,
            title: "GNOME workspaces".to_owned(),
            subtitle: None,
            fields: vec![PlatformFieldDescriptor {
                id: FIELD_ID.to_owned(),
                label: "Workspaces per display (GNOME 50+)".to_owned(),
                description: "Experimental: lock and unlock are untested".to_owned(),
                kind: PlatformFieldKind::Toggle { value: true },
                mutates_host_os: false,
                advanced: false,
            }],
            actions: Vec::new(),
        };

        let mut state = State::default();
        state.apply(Message::LoadFinished {
            purpose: LoadPurpose::Initial,
            outcome: LoadOutcome::Ready {
                loaded: Box::new(LoadedSettings {
                    settings: PortableSettingsV2::default(),
                    token: RevisionToken::json_v2(1),
                    source: SettingsSource::Existing,
                    refusals: Vec::new(),
                    backup_path: None,
                }),
                excluded_fields: &[],
                workspace_sections: Some(vec![section]),
                system_facts: Some(system::SystemFacts {
                    health: Vec::new(),
                    destination_suggestion: "/tmp/suggested.zip".to_owned(),
                    debug: Ok(None),
                    top_bar_pager: Ok(None),
                    replace_activities_button: Ok(None),
                }),
            },
        });
        state.apply(Message::Navigate(SettingsPageId::Workspaces));

        let mut element = view(&state);
        let mut tree = Tree::new(element.as_widget());
        let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(16.0));
        let limits = Limits::new(Size::new(0.0, 0.0), Size::new(900.0, 3000.0));
        let node: Node = element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &limits);

        let mut collect = Collect::default();
        element
            .as_widget_mut()
            .operate(&mut tree, Layout::new(&node), &renderer, &mut collect);
        assert!(
            collect.ids.contains(&Some(Id::new(TOGGLE_ID))),
            "per-display toggler must render: ids={:?}",
            collect.ids
        );

        let mut focus = focus_by_id::<()>(Id::new(TOGGLE_ID));
        element
            .as_widget_mut()
            .operate(&mut tree, Layout::new(&node), &renderer, &mut focus);
        let event = Event::Keyboard(KeyboardEvent::KeyPressed {
            key: Key::Named(Named::Enter),
            modified_key: Key::Named(Named::Enter),
            physical_key: Physical::Code(Code::Enter),
            location: Location::Standard,
            modifiers: Modifiers::NONE,
            text: None,
            repeat: false,
        });
        let mut messages = Vec::new();
        element.as_widget_mut().update(
            &mut tree,
            &event,
            Layout::new(&node),
            iced::advanced::mouse::Cursor::Unavailable,
            &renderer,
            &mut Null,
            &mut Shell::new(&mut messages),
            &Rectangle::with_size(Size::new(900.0, 3000.0)),
        );
        assert_eq!(messages.len(), 1, "{messages:?}");
        let Message::System(message) = &messages[0] else {
            panic!("expected System message: {:?}", messages[0]);
        };
        assert!(
            matches!(&**message, system::Message::HostToggle(id, false) if *id == FIELD_ID),
            "toggle activation: {message:?}"
        );

        let message = messages.into_iter().next().expect("one message");
        drop(element);
        drop(tree);
        drop(node);
        let effects = state.apply(message);
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::System(system::Effect::WriteHostField(id, false)) if *id == FIELD_ID
            )),
            "host write effect: {effects:?}"
        );
    }

    #[test]
    fn workspace_write_error_renders_when_readback_failed_or_unsupported() {
        use iced::advanced::Layout;
        use iced::advanced::layout::{Limits, Node};
        use iced::advanced::widget::{Operation, Tree};
        use iced::{Font, Pixels, Rectangle, Size};
        use tiler_settings::host_backend::{
            PlatformFieldDescriptor, PlatformFieldKind, PlatformSettingsSection,
        };
        use tiler_settings::schema_v2::{PortableSettingsV2, RevisionToken};
        use tiler_settings::storage::{LoadedSettings, SettingsSource};

        use crate::state::{LoadOutcome, LoadPurpose, system};

        #[derive(Default)]
        struct CollectTexts {
            texts: Vec<String>,
        }
        impl Operation<()> for CollectTexts {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
                operate(self);
            }
            fn text(
                &mut self,
                _id: Option<&iced::advanced::widget::Id>,
                _bounds: Rectangle,
                text: &str,
            ) {
                self.texts.push(text.to_owned());
            }
        }

        fn rendered_texts(state: &State) -> Vec<String> {
            let mut element = view(state);
            let mut tree = Tree::new(element.as_widget());
            let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(16.0));
            let limits = Limits::new(Size::new(0.0, 0.0), Size::new(900.0, 3000.0));
            let node: Node = element
                .as_widget_mut()
                .layout(&mut tree, &renderer, &limits);
            let mut collect = CollectTexts::default();
            element
                .as_widget_mut()
                .operate(&mut tree, Layout::new(&node), &renderer, &mut collect);
            collect.texts
        }

        fn state_after_failed_write(value: Result<Option<bool>, String>) -> State {
            let section = PlatformSettingsSection {
                id: "gnome-workspaces".to_owned(),
                page: SettingsPageId::Workspaces,
                title: "GNOME workspaces".to_owned(),
                subtitle: None,
                fields: vec![PlatformFieldDescriptor {
                    id: system::PER_DISPLAY_WORKSPACES_FIELD_ID.to_owned(),
                    label: "Workspaces per display (GNOME 50+)".to_owned(),
                    description: "Experimental: lock and unlock are untested".to_owned(),
                    kind: PlatformFieldKind::Toggle { value: true },
                    mutates_host_os: false,
                    advanced: false,
                }],
                actions: Vec::new(),
            };

            let mut state = State::default();
            state.apply(Message::LoadFinished {
                purpose: LoadPurpose::Initial,
                outcome: LoadOutcome::Ready {
                    loaded: Box::new(LoadedSettings {
                        settings: PortableSettingsV2::default(),
                        token: RevisionToken::json_v2(1),
                        source: SettingsSource::Existing,
                        refusals: Vec::new(),
                        backup_path: None,
                    }),
                    excluded_fields: &[],
                    workspace_sections: Some(vec![section]),
                    system_facts: Some(system::SystemFacts {
                        health: Vec::new(),
                        destination_suggestion: "/tmp/suggested.zip".to_owned(),
                        debug: Ok(None),
                        top_bar_pager: Ok(None),
                        replace_activities_button: Ok(None),
                    }),
                },
            });
            state.apply(Message::System(Box::new(system::Message::HostFinished(
                system::HostOutcome::Failed {
                    field_id: system::PER_DISPLAY_WORKSPACES_FIELD_ID,
                    message: "per-display write boom".to_owned(),
                    written: false,
                    value,
                },
            ))));
            state.apply(Message::Navigate(SettingsPageId::Workspaces));
            state
        }

        for value in [Err("read boom".to_owned()), Ok(None)] {
            let state = state_after_failed_write(value.clone());
            assert_eq!(
                state
                    .system()
                    .error_for(system::PER_DISPLAY_WORKSPACES_FIELD_ID),
                Some("per-display write boom"),
                "lane error recorded for {value:?}"
            );
            let texts = rendered_texts(&state);
            assert!(
                texts
                    .iter()
                    .any(|text| text.contains("per-display write boom")),
                "write error must render for readback {value:?}: {texts:?}"
            );
        }
    }
}
