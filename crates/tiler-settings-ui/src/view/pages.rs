use iced::widget::{
    Column, Row, button, container, radio, scrollable, slider, space, text, toggler,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use tiler_core::settings_catalog::{
    self, FIELD_BORDER_WIDTH, FieldDef, FieldType, SettingsPageId, Timing,
};
use tiler_settings::host_backend::{HealthSeverity, PlatformFieldKind, PlatformSettingsSection};
use tiler_settings::schema_v2::PortableValue;

use super::color::color_row;
use super::focus_wrap::focusable;
use super::keybindings::keybindings_page;
use super::preview::appearance_preview;
use super::{
    NAV_WIDTH, bold, bool_of, bordered, card_style, float_of, format_number, int_of, label_block,
    muted_text, text_of,
};
use crate::state::{Message, State};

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
                    if let Some(card) = workspace_backend_card(section) {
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
// Read-only workspace backend descriptors (no host actions here)
// ---------------------------------------------------------------------------

fn workspace_backend_card(section: &PlatformSettingsSection) -> Option<Element<'_, Message>> {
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
}
