//! System page: host health summary, the top-bar pager toggles, the
//! debug-logging toggle, and the diagnostics export (build preview,
//! save, reveal/copy).

use iced::widget::{Column, Row, button, container, text, text_input, toggler};
use iced::{Alignment, Element, Font, Length};
use tiler_settings::host_backend::HealthSeverity;

use super::focus_wrap::focusable;
use super::pages::badge_chip;
use super::{bold, card_style, muted_text};
use crate::state::system;
use crate::state::{Message, State};

fn sys(message: system::Message) -> Message {
    Message::System(Box::new(message))
}

/// Stable focus ids for the System page controls. Every button and
/// toggler carries one through `focusable(...).id(...)` so actuators
/// (and tests) can target it directly instead of counting tree order;
/// the ids stay distinct from the sidebar page id (`system`).
const BUILD_PREVIEW_ID: &str = "system-build-preview";
const SAVE_EXPORT_ID: &str = "system-save-export";
const TOGGLE_PREVIEW_ID: &str = "system-toggle-preview";
const REVEAL_SAVED_ID: &str = "system-reveal-saved";
const COPY_SAVED_PATH_ID: &str = "system-copy-saved-path";
const OPEN_LOGS_ID: &str = "system-open-logs";
const REDACT_TOGGLE_ID: &str = "system-redact-app-names";
const DEBUG_TOGGLE_ID: &str = "system-debug-logging";
const TOP_BAR_PAGER_TOGGLE_ID: &str = "system-top-bar-pager";
const REPLACE_ACTIVITIES_TOGGLE_ID: &str = "system-replace-activities-button";

/// Whole System page body: health card, top-bar pager card (only on
/// hosts whose descriptors reported pager support), debug-logging
/// card, and the diagnostics export card.
pub(super) fn system_page(state: &State) -> Element<'static, Message> {
    let sys_state = state.system();
    let mut content = Column::new()
        .width(Length::Fill)
        .spacing(16.0)
        .push(health_card(state));
    if sys_state.pager_supported() {
        content = content.push(pager_card(state));
    }
    content = content.push(debug_card(state));

    let mut export = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(text("Diagnostics").size(16.0).font(bold()))
        .push(
            text(
                "Build a diagnostics archive (settings, health, recent \
                 logs) and save it to a file you choose. Every archive is \
                 automatically scrubbed of paths and identity. You can \
                 additionally redact app names below. Nothing leaves this \
                 machine.",
            )
            .size(13.0)
            .style(muted_text),
        )
        .push(redact_row(state))
        .push(text("Save destination").size(13.0).font(bold()))
        .push(
            text_input("Diagnostics archive path", sys_state.destination())
                .on_input(|text| sys(system::Message::DestinationEdited(text)))
                .width(Length::Fill),
        );

    let mut actions = Row::new().spacing(10.0).align_y(Alignment::Center);
    if sys_state.export_busy() {
        actions = actions.push(text("Working...").size(13.0).style(muted_text));
    } else {
        actions = actions.push(
            focusable(
                button(text("Build preview").size(13.0))
                    .on_press(sys(system::Message::BuildExport)),
            )
            .id(BUILD_PREVIEW_ID)
            .on_activate(sys(system::Message::BuildExport)),
        );
        if sys_state.built().is_some() {
            actions = actions.push(
                focusable(
                    button(text("Save diagnostics").size(13.0))
                        .on_press(sys(system::Message::SaveExport)),
                )
                .id(SAVE_EXPORT_ID)
                .on_activate(sys(system::Message::SaveExport)),
            );
        }
    }
    export = export.push(actions);

    if !sys_state.built_files().is_empty() {
        let mut files = Column::new().width(Length::Fill).spacing(4.0);
        for file in sys_state.built_files() {
            files = files.push(
                Row::new()
                    .width(Length::Fill)
                    .spacing(10.0)
                    .push(text(file.path.clone()).size(12.0).font(Font::MONOSPACE))
                    .push(
                        text(format!("{} bytes", file.bytes))
                            .size(12.0)
                            .style(muted_text),
                    ),
            );
        }
        export = export.push(files);
    }

    if let Some(built) = sys_state.built() {
        let toggle_label = if sys_state.show_text() {
            "Hide text preview"
        } else {
            "Show text preview"
        };
        export = export.push(
            focusable(
                button(text(toggle_label).size(13.0)).on_press(sys(system::Message::TogglePreview)),
            )
            .id(TOGGLE_PREVIEW_ID)
            .on_activate(sys(system::Message::TogglePreview)),
        );
        if sys_state.show_text() {
            export = export.push(
                text(built.preview_manifest.clone())
                    .size(11.0)
                    .font(Font::MONOSPACE),
            );
            if let Some(settings) = &built.preview_settings {
                export = export
                    .push(text("settings_effective.json").size(13.0).font(bold()))
                    .push(text(settings.clone()).size(11.0).font(Font::MONOSPACE));
            }
        }
    }

    if let Some((path, size)) = sys_state.saved() {
        export = export.push(
            Row::new()
                .width(Length::Fill)
                .spacing(10.0)
                .align_y(Alignment::Center)
                .push(text(format!("Saved {size} bytes to {}", path.display())).size(13.0))
                .push(
                    focusable(
                        button(text("Reveal").size(13.0))
                            .on_press(sys(system::Message::RevealSaved)),
                    )
                    .id(REVEAL_SAVED_ID)
                    .on_activate(sys(system::Message::RevealSaved)),
                )
                .push(
                    focusable(
                        button(text("Copy Path").size(13.0))
                            .on_press(sys(system::Message::CopySavedPath)),
                    )
                    .id(COPY_SAVED_PATH_ID)
                    .on_activate(sys(system::Message::CopySavedPath)),
                ),
        );
    }

    if let Some(error) = sys_state.export_error() {
        export = export.push(text(error.to_owned()).size(13.0).style(muted_text));
    }

    export = export.push(
        focusable(
            button(text("Open Logs Folder").size(13.0)).on_press(sys(system::Message::OpenLogs)),
        )
        .id(OPEN_LOGS_ID)
        .on_activate(sys(system::Message::OpenLogs)),
    );

    content = content.push(
        container(export)
            .width(Length::Fill)
            .padding(16.0)
            .style(card_style),
    );
    content.into()
}

fn redact_row(state: &State) -> Element<'static, Message> {
    let sys_state = state.system();
    let mut row = Row::new().spacing(10.0).align_y(Alignment::Center);
    if sys_state.export_busy() {
        // Refused while an archive is built or saving, so the choice
        // captured for the archive stays accurate.
        row = row.push(text(if sys_state.redact() { "On" } else { "Off" }).size(13.0));
    } else {
        row = row.push(
            focusable(
                toggler(sys_state.redact())
                    .on_toggle(|value| sys(system::Message::RedactToggle(value))),
            )
            .id(REDACT_TOGGLE_ID)
            .on_activate(sys(system::Message::RedactToggle(!sys_state.redact()))),
        );
    }
    row.push(text("Redact app names (optional)").size(13.0))
        .into()
}

fn health_card(state: &State) -> Element<'static, Message> {
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(8.0)
        .push(text("Health").size(16.0).font(bold()));
    let items = state.system().health_items();
    if items.is_empty() {
        body = body.push(
            text("No health checks reported by this host.")
                .size(13.0)
                .style(muted_text),
        );
    }
    for item in items {
        let (label, severity) = match item.severity {
            HealthSeverity::Healthy => ("Healthy", item.severity),
            HealthSeverity::Advisory => ("Advisory", item.severity),
            HealthSeverity::ActionRequired => ("Action required", item.severity),
        };
        body = body.push(
            Row::new()
                .width(Length::Fill)
                .spacing(10.0)
                .align_y(Alignment::Center)
                .push(
                    Column::new()
                        .width(Length::Fill)
                        .spacing(2.0)
                        .push(text(item.title.clone()).size(13.0).font(bold()))
                        .push(text(item.detail.clone()).size(12.0).style(muted_text)),
                )
                .push(badge_chip(label, severity)),
        );
    }
    container(body)
        .width(Length::Fill)
        .padding(16.0)
        .style(card_style)
        .into()
}

fn debug_card(state: &State) -> Element<'static, Message> {
    let sys_state = state.system();
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(8.0)
        .push(text("Debug logging").size(16.0).font(bold()))
        .push(
            text("Verbose extension diagnostics. Applies live via GSettings.")
                .size(13.0)
                .style(muted_text),
        );
    match sys_state.debug() {
        None => {
            body = body.push(
                text("Debug logging state has not loaded yet.")
                    .size(13.0)
                    .style(muted_text),
            );
        }
        Some(Ok(Some(value))) => {
            let mut row = Row::new()
                .width(Length::Fill)
                .spacing(10.0)
                .align_y(Alignment::Center);
            if state.host_toggle_admissible() {
                row = row.push(
                    focusable(toggler(*value).on_toggle(|new| {
                        sys(system::Message::HostToggle(
                            system::DEBUG_LOGGING_FIELD_ID,
                            new,
                        ))
                    }))
                    .id(DEBUG_TOGGLE_ID)
                    .on_activate(sys(system::Message::HostToggle(
                        system::DEBUG_LOGGING_FIELD_ID,
                        !*value,
                    ))),
                );
            } else {
                row = row.push(text(if *value { "On" } else { "Off" }).size(13.0));
            }
            if *value {
                row = row.push(badge_chip("Active", HealthSeverity::Advisory));
            }
            if sys_state.host_busy() {
                row = row.push(text("Saving...").size(13.0).style(muted_text));
            }
            body = body.push(row);
            if *value {
                body = body.push(
                    text(
                        "Debug logging is active: verbose extension logs \
                         may contain sensitive detail. Turn it off before \
                         sharing logs you do not want to disclose.",
                    )
                    .size(12.0)
                    .style(muted_text),
                );
            }
        }
        Some(Ok(None)) => {
            body = body.push(
                text("Debug logging is not available on this system.")
                    .size(13.0)
                    .style(muted_text),
            );
        }
        Some(Err(_)) => {
            body = body.push(
                Row::new()
                    .width(Length::Fill)
                    .spacing(10.0)
                    .align_y(Alignment::Center)
                    .push(badge_chip("Unavailable", HealthSeverity::Advisory))
                    .push(
                        text("The debug logging state could not be read.")
                            .size(13.0)
                            .style(muted_text),
                    ),
            );
        }
    }
    if let Some(error) = sys_state.error_for(system::DEBUG_LOGGING_FIELD_ID) {
        body = body.push(text(error.to_owned()).size(13.0).style(muted_text));
    }
    container(body)
        .width(Length::Fill)
        .padding(16.0)
        .style(card_style)
        .into()
}

/// Top-bar pager card: the two GNOME host toggles. Rendered only
/// when the host's System descriptors reported pager support (see
/// `pager_supported`); each supported field shows its verified
/// value, or Unavailable after a failed read. Unsupported fields
/// render no row.
fn pager_card(state: &State) -> Element<'static, Message> {
    let sys_state = state.system();
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(8.0)
        .push(text("Top-bar pager").size(16.0).font(bold()))
        .push(
            text("Workspace pager in the top bar. Applies live via GSettings.")
                .size(13.0)
                .style(muted_text),
        );
    for (label, value, field_id, toggle_id) in [
        (
            "Top-bar pager",
            sys_state.top_bar_pager(),
            system::TOP_BAR_PAGER_FIELD_ID,
            TOP_BAR_PAGER_TOGGLE_ID,
        ),
        (
            "Replace Activities button",
            sys_state.replace_activities_button(),
            system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
            REPLACE_ACTIVITIES_TOGGLE_ID,
        ),
    ] {
        match value {
            Some(Ok(Some(on))) => {
                let mut row = Row::new()
                    .width(Length::Fill)
                    .spacing(10.0)
                    .align_y(Alignment::Center);
                if state.host_toggle_admissible() {
                    row =
                        row.push(
                            focusable(toggler(*on).on_toggle(move |new| {
                                sys(system::Message::HostToggle(field_id, new))
                            }))
                            .id(toggle_id)
                            .on_activate(sys(system::Message::HostToggle(field_id, !*on))),
                        );
                } else {
                    row = row.push(text(if *on { "On" } else { "Off" }).size(13.0));
                }
                row = row.push(text(label.to_owned()).size(13.0));
                if sys_state.host_busy() {
                    row = row.push(text("Saving...").size(13.0).style(muted_text));
                }
                body = body.push(row);
            }
            Some(Err(_)) => {
                body = body.push(
                    Row::new()
                        .width(Length::Fill)
                        .spacing(10.0)
                        .align_y(Alignment::Center)
                        .push(badge_chip("Unavailable", HealthSeverity::Advisory))
                        .push(
                            text(format!("{label} state could not be read."))
                                .size(13.0)
                                .style(muted_text),
                        ),
                );
            }
            // Unsupported (`Ok(None)`) or not loaded: no row at all.
            // The card itself is only rendered when a descriptor
            // reported support, so other hosts never see this text.
            _ => {}
        }
    }
    if let Some(error) = sys_state
        .error_for(system::TOP_BAR_PAGER_FIELD_ID)
        .or_else(|| sys_state.error_for(system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID))
    {
        body = body.push(text(error.to_owned()).size(13.0).style(muted_text));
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
    use crate::state::{LoadOutcome, LoadPurpose};
    use iced::advanced::clipboard::Null;
    use iced::advanced::layout::{Limits, Node};
    use iced::advanced::mouse::Cursor;
    use iced::advanced::widget::operation::Focusable;
    use iced::advanced::widget::operation::focusable::focus as focus_by_id;
    use iced::advanced::widget::{Id, Operation, Tree};
    use iced::advanced::{Layout, Shell};
    use iced::keyboard::key::{Code, Named, Physical};
    use iced::keyboard::{Event as KeyboardEvent, Key, Location, Modifiers};
    use iced::{Event, Pixels, Rectangle, Size};
    use std::collections::HashSet;
    use tiler_core::settings_catalog::SettingsPageId;
    use tiler_settings::diagnostics::BuiltArchive;
    use tiler_settings::schema_v2::{PortableSettingsV2, RevisionToken};
    use tiler_settings::storage::{LoadedSettings, SettingsSource};

    fn ready_state(debug: Result<Option<bool>, String>) -> State {
        ready_state_with_pager(debug, Ok(Some(true)), Ok(Some(true)))
    }

    fn ready_state_with_pager(
        debug: Result<Option<bool>, String>,
        top_bar_pager: Result<Option<bool>, String>,
        replace_activities_button: Result<Option<bool>, String>,
    ) -> State {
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
                workspace_sections: Some(Vec::new()),
                system_facts: Some(system::SystemFacts {
                    health: Vec::new(),
                    destination_suggestion: "/tmp/suggested.zip".to_owned(),
                    debug,
                    top_bar_pager,
                    replace_activities_button,
                }),
            },
        });
        state.apply(Message::Navigate(SettingsPageId::System));
        state
    }

    #[derive(Default)]
    struct Collect {
        ids: Vec<Option<Id>>,
        focused: Vec<Option<Id>>,
    }

    impl Operation<()> for Collect {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }
        fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
            self.ids.push(id.cloned());
            if state.is_focused() {
                self.focused.push(id.cloned());
            }
        }
    }

    struct Page {
        element: Element<'static, Message>,
        tree: Tree,
        node: Node,
        renderer: iced::Renderer,
    }

    impl Page {
        fn new(state: &State) -> Self {
            let mut element = system_page(state);
            let mut tree = Tree::new(element.as_widget());
            let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(16.0));
            let limits = Limits::new(Size::new(0.0, 0.0), Size::new(900.0, 3000.0));
            let node = element
                .as_widget_mut()
                .layout(&mut tree, &renderer, &limits);
            Self {
                element,
                tree,
                node,
                renderer,
            }
        }
        fn collect(&mut self) -> Collect {
            let mut collect = Collect::default();
            let layout = Layout::new(&self.node);
            self.element.as_widget_mut().operate(
                &mut self.tree,
                layout,
                &self.renderer,
                &mut collect,
            );
            collect
        }
        fn focus(&mut self, id: &'static str) {
            let mut focus = focus_by_id::<()>(Id::new(id));
            let layout = Layout::new(&self.node);
            self.element.as_widget_mut().operate(
                &mut self.tree,
                layout,
                &self.renderer,
                &mut focus,
            );
        }
        fn press(&mut self) -> Vec<Message> {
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
            let mut shell = Shell::new(&mut messages);
            let mut clipboard = Null;
            let layout = Layout::new(&self.node);
            self.element.as_widget_mut().update(
                &mut self.tree,
                &event,
                layout,
                Cursor::Unavailable,
                &self.renderer,
                &mut clipboard,
                &mut shell,
                &Rectangle::with_size(Size::new(900.0, 3000.0)),
            );
            messages
        }
    }

    fn activated(page: &mut Page, id: &'static str) -> system::Message {
        page.focus(id);
        assert_eq!(page.collect().focused, vec![Some(Id::new(id))], "{id}");
        let messages = page.press();
        assert_eq!(messages.len(), 1, "{id}: {messages:?}");
        match &messages[0] {
            Message::System(message) => (**message).clone(),
            other => panic!("{id}: {other:?}"),
        }
    }

    fn refused(page: &mut Page, id: &'static str) {
        assert!(!page.collect().ids.contains(&Some(Id::new(id))), "{id}");
        page.focus(id);
        assert!(page.collect().focused.is_empty(), "{id}");
        assert!(page.press().is_empty(), "{id}");
    }

    #[test]
    fn controls_focus_by_id_and_activate() {
        let mut state = ready_state(Ok(Some(false)));
        let built = std::sync::Arc::new(BuiltArchive {
            bytes: Vec::new(),
            files: Vec::new(),
            preview_manifest: String::new(),
            preview_settings: None,
        });
        state.apply(Message::System(Box::new(system::Message::ExportBuilt(
            built, None,
        ))));
        state.apply(Message::System(Box::new(system::Message::ExportSaved {
            path: "/tmp/saved.zip".into(),
            size: 42,
        })));
        let mut page = Page::new(&state);
        let ids: Vec<Id> = page.collect().ids.into_iter().flatten().collect();
        assert_eq!(
            HashSet::<Id>::from_iter(ids.iter().cloned()).len(),
            ids.len(),
            "unique: {ids:?}"
        );
        for id in [
            BUILD_PREVIEW_ID,
            SAVE_EXPORT_ID,
            TOGGLE_PREVIEW_ID,
            REVEAL_SAVED_ID,
            COPY_SAVED_PATH_ID,
            OPEN_LOGS_ID,
            REDACT_TOGGLE_ID,
            DEBUG_TOGGLE_ID,
            TOP_BAR_PAGER_TOGGLE_ID,
            REPLACE_ACTIVITIES_TOGGLE_ID,
        ] {
            assert!(ids.contains(&Id::new(id)), "{id}");
        }
        // One button plus the toggler inversions (debug reads off,
        // both pager toggles read on).
        assert!(matches!(
            activated(&mut page, BUILD_PREVIEW_ID),
            system::Message::BuildExport
        ));
        assert!(matches!(
            activated(&mut page, REDACT_TOGGLE_ID),
            system::Message::RedactToggle(true)
        ));
        assert!(matches!(
            activated(&mut page, DEBUG_TOGGLE_ID),
            system::Message::HostToggle(id, true)
                if id == system::DEBUG_LOGGING_FIELD_ID
        ));
        assert!(matches!(
            activated(&mut page, TOP_BAR_PAGER_TOGGLE_ID),
            system::Message::HostToggle(id, false)
                if id == system::TOP_BAR_PAGER_FIELD_ID
        ));
        assert!(matches!(
            activated(&mut page, REPLACE_ACTIVITIES_TOGGLE_ID),
            system::Message::HostToggle(id, false)
                if id == system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID
        ));
    }

    #[test]
    fn pager_card_hidden_on_hosts_without_pager_descriptors() {
        // Non-GNOME shared UI: no pager descriptors reported support,
        // so the card (and its text and foci) must not render at all.
        // `pager_supported` is the evidence the gate is closed; the
        // focus checks are the evidence no control is exposed.
        let state = ready_state_with_pager(Ok(None), Ok(None), Ok(None));
        assert!(!state.system().pager_supported());
        let mut page = Page::new(&state);
        refused(&mut page, TOP_BAR_PAGER_TOGGLE_ID);
        refused(&mut page, REPLACE_ACTIVITIES_TOGGLE_ID);

        // No load facts at all (backend not composed on this host):
        // same closed gate, no pager foci.
        let state = State::default();
        assert!(!state.system().pager_supported());
        let mut page = Page::new(&state);
        refused(&mut page, TOP_BAR_PAGER_TOGGLE_ID);
        refused(&mut page, REPLACE_ACTIVITIES_TOGGLE_ID);

        // Failed GNOME reads: descriptors were present, so support
        // stays open (Unavailable rows, no toggler foci).
        let state = ready_state_with_pager(
            Ok(Some(false)),
            Err("boom".to_owned()),
            Err("boom".to_owned()),
        );
        assert!(state.system().pager_supported());
        let mut page = Page::new(&state);
        refused(&mut page, TOP_BAR_PAGER_TOGGLE_ID);
        refused(&mut page, REPLACE_ACTIVITIES_TOGGLE_ID);
    }

    #[test]
    fn refused_controls_stay_unfocusable_and_inert() {
        let mut state = ready_state(Ok(Some(false)));
        state.apply(Message::System(Box::new(system::Message::BuildExport)));
        let mut page = Page::new(&state);
        for id in [
            BUILD_PREVIEW_ID,
            SAVE_EXPORT_ID,
            REDACT_TOGGLE_ID,
            DEBUG_TOGGLE_ID,
            TOP_BAR_PAGER_TOGGLE_ID,
            REPLACE_ACTIVITIES_TOGGLE_ID,
        ] {
            refused(&mut page, id);
        }
        assert!(matches!(
            activated(&mut page, OPEN_LOGS_ID),
            system::Message::OpenLogs
        ));
        let mut page = Page::new(&ready_state(Err("boom".into())));
        refused(&mut page, DEBUG_TOGGLE_ID);
    }
}
