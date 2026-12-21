use iced::widget::{Column, Row, button, container, slider, space, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use tiler_core::settings_catalog::{FieldDef, FieldType, SettingValue};
use tiler_settings::schema_v2::PortableValue;

use super::focus_wrap::focusable;
use super::{bordered, danger_text, label_block, muted_text, text_of};
use crate::state::{Message, State};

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

/// One editable colour channel. Channel tuples in this module are
/// `(alpha, red, green, blue)`, so each variant names its tuple slot
/// explicitly: binding a slider row to a `Channel` cannot drift the way
/// deriving a bare index from the display-row position did (on ARGB
/// fields that wrote Red into Alpha, Green into Red, and so on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    Alpha,
    Red,
    Green,
    Blue,
}

/// A slider row: display label plus the channel it edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChannelRow {
    channel: Channel,
    label: &'static str,
}

/// RGB rows in display order; alpha is not editable for `#rrggbb` fields.
const RGB_CHANNEL_ROWS: [ChannelRow; 3] = [
    ChannelRow {
        channel: Channel::Red,
        label: "Red",
    },
    ChannelRow {
        channel: Channel::Green,
        label: "Green",
    },
    ChannelRow {
        channel: Channel::Blue,
        label: "Blue",
    },
];

/// ARGB rows in display order; alpha binds explicitly to `Channel::Alpha`.
const ARGB_CHANNEL_ROWS: [ChannelRow; 4] = [
    ChannelRow {
        channel: Channel::Red,
        label: "Red",
    },
    ChannelRow {
        channel: Channel::Green,
        label: "Green",
    },
    ChannelRow {
        channel: Channel::Blue,
        label: "Blue",
    },
    ChannelRow {
        channel: Channel::Alpha,
        label: "Alpha",
    },
];

fn channel_rows(argb: bool) -> &'static [ChannelRow] {
    if argb {
        &ARGB_CHANNEL_ROWS
    } else {
        &RGB_CHANNEL_ROWS
    }
}

fn channel_value(channels: (u8, u8, u8, u8), channel: Channel) -> i32 {
    let (alpha, red, green, blue) = channels;
    i32::from(match channel {
        Channel::Alpha => alpha,
        Channel::Red => red,
        Channel::Green => green,
        Channel::Blue => blue,
    })
}

fn hex_with_channel(
    channels: (u8, u8, u8, u8),
    channel: Channel,
    value: i32,
    argb: bool,
) -> String {
    let mut next = channels;
    let value = value.clamp(0, 255) as u8;
    match channel {
        Channel::Alpha => next.0 = value,
        Channel::Red => next.1 = value,
        Channel::Green => next.2 = value,
        Channel::Blue => next.3 = value,
    }
    format_hex(next, argb)
}

pub(super) fn channels_of(state: &State, field: &FieldDef) -> (u8, u8, u8, u8) {
    parse_hex(&text_of(state, field)).unwrap_or_else(|| {
        parse_hex(match field.default {
            SettingValue::Text(text) => text,
            _ => "#000000",
        })
        .unwrap_or((255, 0, 0, 0))
    })
}

fn swatch_block(color: Color, width: f32, height: f32) -> Element<'static, Message> {
    container(
        space()
            .width(Length::Fixed(width))
            .height(Length::Fixed(height)),
    )
    .style(move |theme: &Theme| container::Style {
        text_color: None,
        background: Some(Background::Color(color)),
        border: bordered(theme.palette().text.scale_alpha(0.25), 6.0),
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

pub(super) fn color_row(state: &State, field: &FieldDef) -> Element<'static, Message> {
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
                .on_input_maybe(
                    state
                        .can_edit()
                        .then_some(move |draft| Message::HexDraft(id, draft)),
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
        hex_row = hex_row.push(text(error.to_owned()).size(12.0).style(danger_text));
    }

    let mut editor = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(label_block(field, None))
        .push(hex_row);

    for row in channel_rows(argb) {
        let channel = row.channel;
        let value = channel_value(channels, channel);
        let decrease = Message::Edit(
            id,
            PortableValue::Text(hex_with_channel(channels, channel, value - 1, argb)),
        );
        let increase = Message::Edit(
            id,
            PortableValue::Text(hex_with_channel(channels, channel, value + 1, argb)),
        );
        editor = editor.push(
            Row::new()
                .width(Length::Fill)
                .spacing(12.0)
                .align_y(Alignment::Center)
                .push(text(row.label).size(13.0).width(Length::Fixed(52.0)))
                .push(
                    focusable(
                        slider(0..=255, value, move |next: i32| {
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
                    )
                    .disabled(!state.can_edit())
                    .on_activate(Message::Release(id))
                    .on_arrow_down(decrease.clone())
                    .on_arrow_up(increase.clone())
                    .on_arrow_left(decrease)
                    .on_arrow_right(increase),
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
            Column::new()
                .spacing(2.0)
                .align_x(iced::alignment::Horizontal::Center)
                .push(
                    focusable(
                        button(swatch_block(swatch_color, 34.0, 22.0))
                            .on_press(Message::Edit(id, PortableValue::Text(hex.clone())))
                            .padding(0.0)
                            .style(|_theme: &Theme, _status: button::Status| button::Style {
                                background: None,
                                text_color: Color::TRANSPARENT,
                                border: Border::default(),
                                shadow: iced::Shadow::default(),
                                snap: true,
                            }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_rows_bind_each_label_to_its_own_channel() {
        let channels = (0x11, 0x22, 0x33, 0x44);
        let rows: Vec<(&str, Channel, i32)> = channel_rows(true)
            .iter()
            .map(|row| (row.label, row.channel, channel_value(channels, row.channel)))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("Red", Channel::Red, 0x22),
                ("Green", Channel::Green, 0x33),
                ("Blue", Channel::Blue, 0x44),
                ("Alpha", Channel::Alpha, 0x11),
            ]
        );
        for (label, channel, _) in &rows {
            let edited = hex_with_channel(channels, *channel, 0x99, true);
            let expected = match *label {
                "Red" => "#11993344",
                "Green" => "#11229944",
                "Blue" => "#11223399",
                "Alpha" => "#99223344",
                _ => unreachable!("unknown channel row label"),
            };
            assert_eq!(
                edited, expected,
                "{label} row must edit only its own channel"
            );
        }
    }

    #[test]
    fn rgb_rows_exclude_alpha_and_keep_channel_positions() {
        let channels = (0x11, 0x22, 0x33, 0x44);
        let rows = channel_rows(false);
        assert_eq!(rows.len(), 3);
        assert_eq!(channel_value(channels, rows[0].channel), 0x22);
        assert_eq!(channel_value(channels, rows[1].channel), 0x33);
        assert_eq!(channel_value(channels, rows[2].channel), 0x44);
        for (row, (label, expected)) in rows.iter().zip([
            ("Red", "#993344"),
            ("Green", "#229944"),
            ("Blue", "#223399"),
        ]) {
            assert_eq!(row.label, label);
            assert_eq!(
                hex_with_channel(channels, row.channel, 0x99, false),
                expected
            );
        }
    }

    #[test]
    fn hex_with_channel_clamps_to_byte_range() {
        let channels = (0x11, 0x22, 0x33, 0x44);
        assert_eq!(
            hex_with_channel(channels, Channel::Red, 999, false),
            "#ff3344"
        );
        assert_eq!(
            hex_with_channel(channels, Channel::Alpha, -5, true),
            "#00223344"
        );
    }

    #[test]
    fn parse_hex_reads_rgb_and_argb_forms() {
        assert_eq!(parse_hex("#112233"), Some((255, 0x11, 0x22, 0x33)));
        assert_eq!(parse_hex("#11223344"), Some((0x11, 0x22, 0x33, 0x44)));
        assert_eq!(parse_hex("112233"), None);
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#gggggg"), None);
    }
}
