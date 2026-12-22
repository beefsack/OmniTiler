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
//! Keybindings is a live staged page (manual chord editing with explicit
//! Preview/Confirm Apply and Restore; see `keybindings`). System is a
//! live page (health summary, top-bar pager toggles, debug-logging
//! toggle, diagnostics export; see `system`). Apps & Gaming is
//! reachable in the nav rail but renders
//! an honest "not available in this build yet" card: this slice has no
//! real controls for it, so none are faked.
//!
//! Keyboard support: stock iced 0.14 buttons, togglers, radios, and sliders
//! do not participate in focus traversal (only text inputs implement
//! `Focusable`), so `view::focus_wrap::FocusWrap` is a thin decorator that
//! lends any control a focus ring and Enter/Space activation plus arrow-key
//! stepping, emitting the same messages a pointer would. Tab order itself
//! is owned by the `Focusable` operations (`focus_next`/`focus_previous`),
//! driven from `main`'s subscription. Text inputs keep their native focus.
//!
//! Split by responsibility: `focus_wrap` (keyboard decorator), `color`
//! (colour editor), `preview` (Appearance live preview), `keybindings`
//! (Keybindings page), and `pages` (app shell and page bodies). Shared
//! value access and styles stay here.

mod color;
mod focus_wrap;
mod keybindings;
mod pages;
mod preview;
mod recorder_input;
pub(super) mod system;

use iced::widget::text::Style as TextStyle;
use iced::widget::{Column, container, text};
use iced::{Background, Border, Color, Element, Theme};
use tiler_core::settings_catalog::{self, FieldDef, SettingValue};
use tiler_settings::schema_v2::PortableValue;

use crate::state::State;

pub(crate) use pages::view;
pub(crate) use recorder_input::PANEL as RECORDER_PANEL;

/// Fixed nav rail width in logical pixels.
const NAV_WIDTH: f32 = 212.0;

// ---------------------------------------------------------------------------
// Shared styles
// ---------------------------------------------------------------------------

/// Stroke width for the 1 px outlines on cards, banners, buttons, and
/// chips. `Border::default()` has width 0.0 and renders nothing in
/// `iced_tiny_skia`, so every visible border must set its width explicitly
/// through [`bordered`].
const BORDER_WIDTH: f32 = 1.0;

/// A 1 px border in `color` with the given corner radius.
fn bordered(color: Color, radius: f32) -> Border {
    Border::default()
        .color(color)
        .width(BORDER_WIDTH)
        .rounded(radius)
}

fn card_style(theme: &Theme) -> container::Style {
    container::Style {
        text_color: None,
        background: Some(Background::Color(theme.palette().text.scale_alpha(0.04))),
        border: bordered(theme.palette().text.scale_alpha(0.12), 10.0),
        shadow: iced::Shadow::default(),
        snap: true,
    }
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

fn label_block(field: &FieldDef, tip: Option<&str>) -> Element<'static, crate::state::Message> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bordered_styles_set_a_visible_one_pixel_width() {
        // `Border::default().color(..).rounded(..)` keeps width 0.0, which
        // iced_tiny_skia does not render at all; `bordered` is the shared
        // constructor every outlined style in this module goes through.
        let border = bordered(Color::BLACK, 8.0);
        assert_eq!(border.width, 1.0);
        assert_eq!(border.color, Color::BLACK);
        assert_eq!(border.radius.top_left, 8.0);
        assert_eq!(BORDER_WIDTH, 1.0);
    }
}
