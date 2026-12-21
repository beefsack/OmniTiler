use iced::widget::{Column, Row, container, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use tiler_core::settings_catalog::{
    FIELD_BORDER_COLOR, FIELD_BORDER_ENABLED, FIELD_BORDER_GAP, FIELD_BORDER_RADIUS,
    FIELD_BORDER_USE_THEME, FIELD_BORDER_WIDTH, FIELD_DRAG_PREVIEW_COLOR,
    FIELD_DRAG_PREVIEW_ENABLED, FIELD_PAGER_HIGHLIGHT_COLOR, FIELD_PAGER_HIGHLIGHT_USE_THEME,
    FIELD_UNDERLAY_COLOR, FIELD_UNDERLAY_ENABLED, FIELD_UNDERLAY_EXTENSION,
};

use super::color::channels_of;
use super::{bold, bool_of, bordered, card_style, field, float_of, muted_text};
use crate::state::{Message, State};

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

/// Content padding inside the previewed window border. The configured gap
/// is clear space between the border's inner edge and the content, so the
/// stroke width is added on top of it: iced strokes inward, and padding of
/// exactly `border_gap` would let the stroke eat into that gap (and touch
/// the content at a zero gap). The extra inset depends only on the stroke,
/// never on the configured gap.
fn preview_content_padding(border_gap: f32, border_width: f32, border_enabled: bool) -> f32 {
    border_gap + if border_enabled { border_width } else { 0.0 }
}

fn text_on(color: Color) -> Color {
    if color.relative_luminance() > 0.35 {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

pub(super) fn appearance_preview(state: &State) -> Element<'_, Message> {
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
                background: Some(Background::Color(theme.palette().text.scale_alpha(0.07))),
                border: bordered(theme.palette().text.scale_alpha(0.18), 6.0),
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
        .padding(preview_content_padding(
            border_gap,
            border_width,
            border_enabled,
        ))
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
            border: bordered(Color::TRANSPARENT, border_radius + extension),
            shadow: iced::Shadow::default(),
            snap: true,
        });

    let drag_line: Element<'_, Message> = if drag_enabled {
        container(text("Drag insertion point").size(11.0))
            .padding([5.0, 10.0])
            .style(move |theme: &Theme| container::Style {
                text_color: Some(theme.palette().text),
                background: Some(Background::Color(drag_color)),
                border: bordered(Color::TRANSPARENT, 6.0),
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
                        border: bordered(
                            if active {
                                Color::TRANSPARENT
                            } else {
                                highlight.scale_alpha(0.6)
                            },
                            6.0,
                        ),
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
                     and pager highlight. Theme-accent colours use the app theme.",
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

#[cfg(test)]
mod tests {
    use super::preview_content_padding;

    #[test]
    fn inward_stroke_is_compensated_independently_of_the_configured_gap() {
        // Zero gap: the stroke alone must keep content clear of the border.
        assert_eq!(preview_content_padding(0.0, 2.0, true), 2.0);
        // Non-zero gap: gap stays fully clear, stroke inset comes on top.
        assert_eq!(preview_content_padding(6.0, 2.0, true), 8.0);
        assert_eq!(preview_content_padding(6.0, 0.5, true), 6.5);
        // Disabled border has no stroke to compensate for.
        assert_eq!(preview_content_padding(6.0, 2.0, false), 6.0);
    }
}
