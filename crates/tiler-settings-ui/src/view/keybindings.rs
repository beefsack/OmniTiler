//! Keybindings page: record or enter chords manually, then stage them
//! in `crate::state::keybindings`.
//!
//! Nothing here takes effect on its own: chord edits stage into the
//! keybindings draft, and only the explicit Preview/Confirm Apply and
//! Preview/Confirm Restore flows mutate host settings. Chord and
//! modifier display text comes from the draft's host label helpers
//! (`chord_label` / `modifier_label`, so the primary slot reads as the
//! host's own name rather than the logical `Primary`); this view contains
//! no platform branches of its own.

use iced::widget::keyed::Column as KeyedColumn;
use iced::widget::text::Style as TextStyle;
use iced::widget::{Column, Row, button, container, radio, text, text_input};
use iced::{Alignment, Background, Color, Element, Length, Theme};
use tiler_core::shortcuts::{
    ActionCategory, ActionId, ActionMeta, Chord, ConflictMode, ConflictSeverity, DuplicateConflict,
    HostConflict, KeyCode, LogicalModifier, ResolvedKeymap, ShortcutProfile,
};
use tiler_settings::host_backend::HostMutationKind;

use super::focus_wrap::focusable;
use super::{bold, bordered, card_style, danger_text, muted_text};
use crate::state::keybindings::{Draft, Manual, Message as KbMessage, OpKind, State as KbState};
use crate::state::{Message, RecorderView, State};

fn kb(message: KbMessage) -> Message {
    Message::Keybindings(Box::new(message))
}

fn warning_text(theme: &Theme) -> TextStyle {
    TextStyle {
        color: Some(theme.palette().warning),
    }
}

// ---------------------------------------------------------------------------
// Pure presentation helpers
// ---------------------------------------------------------------------------

/// Display order of the catalog categories.
const CATEGORIES: [ActionCategory; 7] = [
    ActionCategory::Focus,
    ActionCategory::Move,
    ActionCategory::Resize,
    ActionCategory::LayoutAndState,
    ActionCategory::Workspaces,
    ActionCategory::Output,
    ActionCategory::System,
];

fn category_label(category: ActionCategory) -> &'static str {
    match category {
        ActionCategory::Focus => "Focus",
        ActionCategory::Move => "Move",
        ActionCategory::Resize => "Resize",
        ActionCategory::LayoutAndState => "Layout & state",
        ActionCategory::Workspaces => "Workspaces",
        ActionCategory::Output => "Output",
        ActionCategory::System => "System",
    }
}

fn conflict_mode_label(mode: ConflictMode) -> &'static str {
    match mode {
        ConflictMode::OverrideOs => "Override OS bindings",
        ConflictMode::KeepOs => "Keep OS bindings",
    }
}

fn conflict_mode_help(mode: ConflictMode) -> &'static str {
    match mode {
        ConflictMode::OverrideOs => "Match the profile and take over safe, reversible OS bindings.",
        ConflictMode::KeepOs => {
            "Keep OS bindings; conflicting profile defaults are dropped or safely replaced."
        }
    }
}

fn severity_label(severity: ConflictSeverity) -> &'static str {
    match severity {
        ConflictSeverity::Overrideable => "can be overridden",
        ConflictSeverity::Relocatable => "will be relocated",
        ConflictSeverity::IncompleteContainment => "containment may be incomplete",
        ConflictSeverity::UninterceptableOptIn => "needs explicit opt-in",
        ConflictSeverity::Blocker => "blocks applying",
    }
}

/// Friendly label for one picker key. Letters, digits, function, and
/// navigation keys keep their canonical token; base punctuation shows the
/// unshifted glyph a user scans for, and `Return` reads as `Enter`.
fn key_label(key: KeyCode) -> &'static str {
    match key {
        KeyCode::Return => "Enter",
        KeyCode::Minus => "-",
        KeyCode::Equal => "=",
        KeyCode::BracketLeft => "[",
        KeyCode::BracketRight => "]",
        KeyCode::Semicolon => ";",
        KeyCode::Quote => "'",
        KeyCode::Backquote => "`",
        KeyCode::Backslash => "\\",
        KeyCode::Comma => ",",
        KeyCode::Period => ".",
        KeyCode::Slash => "/",
        _ => key.as_str(),
    }
}

/// Whether `key` matches a picker search: case-insensitive substring over
/// the canonical token, the friendly label, and the `Enter`/`Esc` aliases.
fn key_matches(query: &str, key: KeyCode) -> bool {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return true;
    }
    key.as_str().to_ascii_lowercase().contains(&query)
        || key_label(key).to_ascii_lowercase().contains(&query)
        || (key == KeyCode::Return && "enter".contains(query.as_str()))
        || (key == KeyCode::Escape && "esc".contains(query.as_str()))
}

/// Whether an action passes the search/category list filters. Search covers
/// the catalog label, description, and stable token.
fn action_matches(query: &str, category: Option<ActionCategory>, meta: &ActionMeta) -> bool {
    if category.is_some_and(|category| meta.category != category) {
        return false;
    }
    let query = query.trim().to_ascii_lowercase();
    query.is_empty()
        || meta.label.to_ascii_lowercase().contains(&query)
        || meta.description.to_ascii_lowercase().contains(&query)
        || meta.token.contains(&query)
}

/// Chord list for one-line summaries, labelled through `label` (the draft's
/// host `chord_label` in production); empty reads as unbound.
fn chord_list_text(chords: &[Chord], label: &dyn Fn(Chord) -> String) -> String {
    if chords.is_empty() {
        "unbound".to_owned()
    } else {
        chords
            .iter()
            .map(|chord| label(*chord))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The chord currently occupying the manual editor's slot, if it replaces
/// an existing chip. This is what a true swap hands to the other action.
fn replaced_chord(draft: &Draft, manual: &Manual) -> Option<Chord> {
    manual
        .slot
        .and_then(|slot| draft.resolved().chords(manual.action).get(slot).copied())
}

/// The chord the manual editor currently describes, validated through the
/// same invariant the resolver enforces. Error text is core's own.
fn manual_chord(manual: &Manual) -> Result<Chord, String> {
    let key = manual.key.ok_or_else(|| "Choose a key first.".to_owned())?;
    Chord::new(manual.modifiers, key).map_err(|error| error.to_string())
}

fn host_conflict_text(conflict: &HostConflict, label: &dyn Fn(Chord) -> String) -> String {
    format!(
        "{}: {} is held by {} ({}). {}",
        conflict.action.meta().label,
        label(conflict.chord),
        conflict.holder_label,
        severity_label(conflict.severity),
        conflict.consequence,
    )
}

/// One structured host mutation as a plain-English line.
fn host_mutation_text(mutation: &HostMutationKind) -> String {
    match mutation {
        HostMutationKind::ClearForeign {
            holder_label,
            removed_chords,
            remaining_chords,
            ..
        } => {
            let mut line = format!("Remove {} from {}", removed_chords.join(", "), holder_label);
            if !remaining_chords.is_empty() {
                line.push_str(&format!("; keep {}", remaining_chords.join(", ")));
            }
            line
        }
        HostMutationKind::RelocateForeign {
            holder_label,
            from_chords,
            to_chords,
            displaced_authorized_label,
            ..
        } => {
            let mut line = format!(
                "Move {} from {} to {}",
                holder_label,
                from_chords.join(", "),
                to_chords.join(", ")
            );
            if let Some(displaced) = displaced_authorized_label {
                line.push_str(&format!(" (displaces {displaced})"));
            }
            line
        }
        HostMutationKind::EnableNativeHolder {
            holder_label,
            chord_display,
            ..
        } => format!("Enable {holder_label} with {chord_display}"),
    }
}

/// Per-action differences between the saved keymap and the Apply target.
fn target_changes(
    current: &ResolvedKeymap,
    target: &ResolvedKeymap,
    label: &dyn Fn(Chord) -> String,
) -> Vec<String> {
    let mut lines = Vec::new();
    for action in ActionId::ALL {
        let before = current.chords(action);
        let after = target.chords(action);
        if before != after {
            lines.push(format!(
                "{}: {} -> {}",
                action.meta().label,
                chord_list_text(before, label),
                chord_list_text(after, label),
            ));
        }
    }
    lines
}

// ---------------------------------------------------------------------------
// Small controls (all keyboard-reachable through `focusable`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Normal,
    Active,
    Accent,
}

fn action_button(
    label: impl Into<String>,
    message: Message,
    disabled: bool,
    retain_focus: bool,
    tone: Tone,
) -> Element<'static, Message> {
    focusable(
        button(text(label.into()).size(13.0))
            .on_press_maybe((!disabled).then(|| message.clone()))
            .padding([6.0, 12.0])
            .style(move |theme, status| action_button_style(theme, tone, status)),
    )
    .disabled(disabled)
    .retain_focus_when_disabled_by_own_write(retain_focus)
    .on_activate(message)
    .into()
}

fn action_button_style(theme: &Theme, tone: Tone, status: button::Status) -> button::Style {
    let palette = theme.palette();
    let opacity = if matches!(status, button::Status::Disabled) {
        0.45
    } else {
        1.0
    };
    let background = match tone {
        Tone::Normal => palette.text.scale_alpha(0.06),
        Tone::Active => palette.primary.scale_alpha(0.20),
        Tone::Accent => palette.primary.scale_alpha(0.32),
    };
    button::Style {
        background: Some(Background::Color(background.scale_alpha(opacity))),
        text_color: palette.text.scale_alpha(opacity),
        border: bordered(palette.text.scale_alpha(0.35 * opacity), 8.0),
        shadow: iced::Shadow::default(),
        snap: true,
    }
}

fn card(body: Column<'static, Message>) -> Element<'static, Message> {
    container(body)
        .width(Length::Fill)
        .padding(16.0)
        .style(card_style)
        .into()
}

fn card_title(title: &str) -> Element<'static, Message> {
    text(title.to_owned()).size(16.0).font(bold()).into()
}

fn help_text(body: &str) -> Element<'static, Message> {
    text(body.to_owned()).size(12.0).style(muted_text).into()
}

// ---------------------------------------------------------------------------
// Page
// ---------------------------------------------------------------------------

pub(super) fn keybindings_page(state: &State) -> Element<'_, Message> {
    let kb_state = state.keybindings();
    let busy = kb_state.busy();
    let editable = !busy && state.can_edit() && state.capture_input_generation().is_none();

    // Keyed so the status/"Working..." slot appearing or vanishing
    // above the cards does not shift the cards' widget-tree states
    // (focus included) by one positional slot.
    let mut page = KeyedColumn::new().width(Length::Fill).spacing(16.0);

    if let Some(status) = kb_state.status() {
        page = page.push(
            "status",
            container(text(status.to_owned()).size(13.0).width(Length::Fill))
                .width(Length::Fill)
                .padding([10.0, 14.0])
                .style(|theme: &Theme| container::Style {
                    text_color: Some(theme.palette().text),
                    background: Some(Background::Color(theme.palette().primary.scale_alpha(0.10))),
                    border: bordered(theme.palette().primary.scale_alpha(0.40), 10.0),
                    shadow: iced::Shadow::default(),
                    snap: true,
                }),
        );
    } else if busy {
        page = page.push("status", help_text("Working..."));
    }

    // The manual editor lives inline under its owning action row (see
    // `action_list`), with an above-list fallback when the current
    // search/category filters would hide that row.
    page = page.push("controls", controls_card(state, editable, busy));
    let can_confirm = state.shortcut_confirmation_available();
    if kb_state.apply_plan().is_some() {
        page = page.push("apply", apply_card(kb_state, busy, editable, can_confirm));
    }
    if kb_state.restore_plan().is_some() {
        page = page.push(
            "restore",
            restore_card(kb_state, busy, editable, can_confirm),
        );
    }

    page.push("actions", action_list(state, editable)).into()
}

fn controls_card(state: &State, editable: bool, busy: bool) -> Element<'static, Message> {
    let kb_state = state.keybindings();
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(12.0)
        .push(card_title("Find and edit shortcuts"))
        .push(help_text(
            "Edits are staged until you preview and confirm Apply. Choose a \
             chord chip or Add chord to record, or use Manual entry.",
        ))
        .push(
            Row::new()
                .width(Length::Fill)
                .spacing(12.0)
                .align_y(Alignment::Center)
                .push(
                    text_input("Search actions...", kb_state.query())
                        .id(crate::KEYBINDINGS_SEARCH)
                        .on_input_maybe(
                            editable.then_some(|value: String| kb(KbMessage::Search(value))),
                        )
                        .width(Length::Fill)
                        .padding([7.0, 10.0]),
                )
                .push(action_button(
                    if kb_state.dirty() {
                        "Discard draft and reload"
                    } else {
                        "Reload keybindings"
                    },
                    kb(KbMessage::Reload),
                    !editable,
                    kb_state.active_op() == Some(OpKind::Load),
                    Tone::Normal,
                )),
        );

    // Category pills, wrapped four to a row so they fit the narrow window.
    let selected = kb_state.category();
    let mut pill_options: Vec<(&str, Option<ActionCategory>)> = vec![("All actions", None)];
    pill_options.extend(CATEGORIES.map(|category| (category_label(category), Some(category))));
    let mut pills = Column::new().spacing(8.0);
    for pill_row in pill_options.chunks(4) {
        let mut row = Row::new().spacing(8.0);
        for (label, category) in pill_row {
            row = row.push(action_button(
                *label,
                kb(KbMessage::Category(*category)),
                !editable,
                false,
                if selected == *category {
                    Tone::Active
                } else {
                    Tone::Normal
                },
            ));
        }
        pills = pills.push(row);
    }
    body = body.push(pills);

    if let Some(draft) = kb_state.draft() {
        let settings = draft.settings();

        let mut profiles = Row::new()
            .spacing(14.0)
            .align_y(Alignment::Center)
            .push(text("Profile").size(14.0));
        for profile in ShortcutProfile::ALL {
            profiles = profiles.push(
                focusable(radio(
                    profile.display_name(),
                    profile,
                    Some(settings.profile),
                    move |value| kb(KbMessage::Profile(value)),
                ))
                .disabled(!editable)
                .on_activate(kb(KbMessage::Profile(profile))),
            );
        }
        body = body.push(profiles);

        let mut modes = Row::new()
            .spacing(14.0)
            .align_y(Alignment::Center)
            .push(text("OS conflicts").size(14.0));
        for mode in ConflictMode::ALL {
            modes = modes.push(
                focusable(radio(
                    conflict_mode_label(mode),
                    mode,
                    Some(settings.conflict_mode),
                    move |value| kb(KbMessage::ConflictMode(value)),
                ))
                .disabled(!editable)
                .on_activate(kb(KbMessage::ConflictMode(mode))),
            );
        }
        body = body
            .push(modes)
            .push(help_text(conflict_mode_help(settings.conflict_mode)));
    } else if !busy {
        body = body.push(help_text(if !state.has_loaded_settings() {
            "Settings have not loaded. Use Reload settings to try again."
        } else if editable {
            "Keybindings have not loaded. Use Reload keybindings to try again."
        } else {
            "Keybindings have not loaded."
        }));
    }

    if kb_state.apply_plan().is_none() && kb_state.restore_plan().is_none() {
        body = body.push(
            Row::new()
                .spacing(8.0)
                .align_y(Alignment::Center)
                .push(action_button(
                    "Preview Apply",
                    kb(KbMessage::PreviewApply),
                    !editable || kb_state.draft().is_none(),
                    kb_state.active_op() == Some(OpKind::PlanApply),
                    Tone::Normal,
                ))
                .push(action_button(
                    "Preview Restore",
                    kb(KbMessage::PreviewRestore),
                    !editable,
                    kb_state.active_op() == Some(OpKind::PlanRestore),
                    Tone::Normal,
                ))
                .push(help_text(if kb_state.dirty() {
                    "Unapplied changes"
                } else {
                    ""
                })),
        );
    }

    card(body)
}

// ---------------------------------------------------------------------------
// Manual chord editor (inline under its action)
// ---------------------------------------------------------------------------

/// Duplicate-chord prompt text, distinguished by `replacing` alone (the
/// manual editor's slot): replacing an existing chip is a true swap (the
/// other action takes the replaced chord, named in `old_label` when the
/// draft still shows it); appending has no old chord to give back, so it
/// is labelled as a move.
fn swap_prompt_text(
    chord_text: &str,
    other_label: &str,
    action_label: &str,
    replacing: bool,
    old_label: Option<String>,
) -> String {
    if replacing {
        match old_label {
            Some(old) => format!(
                "{chord_text} is already used by {other_label}. Swap moves it to \
                 {action_label} and gives {other_label} the chord it replaces ({old})."
            ),
            None => format!(
                "{chord_text} is already used by {other_label}. Swap moves it to \
                 {action_label} and gives {other_label} the chord it replaces."
            ),
        }
    } else {
        format!(
            "{chord_text} is already used by {other_label}. Move chord removes \
             it from {other_label} and gives it to {action_label}."
        )
    }
}

fn manual_editor(
    manual: &Manual,
    editable: bool,
    draft: Option<&Draft>,
    replaced_chord: Option<Chord>,
) -> Element<'static, Message> {
    let meta = manual.action.meta();
    let chord = manual_chord(manual);
    let can_accept = editable && chord.is_ok();
    // Host display names come from the draft; the canonical logical form is
    // only a fallback for the (pre-load) case where there is no draft yet.
    let chord_label = |chord: Chord| match draft {
        Some(draft) => draft.chord_label(chord),
        None => chord.format_canonical(),
    };

    let mut summary = match &chord {
        Ok(chord) => format!("{}: {}", meta.label, chord_label(*chord)),
        Err(_) => match manual.key {
            Some(key) => format!(
                "{}: choose a valid combination for {}",
                meta.label,
                key_label(key)
            ),
            None => format!("{}: choose a key", meta.label),
        },
    };
    if let Some(slot) = manual.slot {
        summary.push_str(&format!(" (replacing chord {})", slot + 1));
    }

    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(card_title(&format!("Edit chord for {}", meta.label)))
        .push(text(summary).size(13.0).font(bold()));

    let mut controls = Column::new().width(Length::Fill).spacing(10.0);
    // Modifier chips, named through the draft's host `modifier_label` so
    // the primary slot reads as the host's own modifier, not `Primary`.
    let mut chips = Row::new().spacing(8.0);
    for modifier in LogicalModifier::ALL {
        let held = manual.modifiers.contains(modifier);
        let label = match draft {
            Some(draft) => draft.modifier_label(modifier),
            None => modifier.as_str(),
        };
        chips = chips.push(action_button(
            label,
            kb(KbMessage::ToggleModifier(modifier)),
            !editable,
            false,
            if held { Tone::Active } else { Tone::Normal },
        ));
    }
    controls = controls
        .push(text("Modifiers").size(13.0))
        .push(chips)
        .push(
            text_input("Search keys...", &manual.key_query)
                .on_input_maybe(editable.then_some(|value: String| kb(KbMessage::KeySearch(value))))
                .width(Length::Fill)
                .padding([7.0, 10.0]),
        );

    if let Err(error) = &chord
        && manual.key.is_some()
    {
        controls = controls.push(text(error.clone()).size(12.0).style(danger_text));
    }

    // Searchable key picker.
    let keys: Vec<KeyCode> = KeyCode::ALL
        .iter()
        .copied()
        .filter(|key| key_matches(&manual.key_query, *key))
        .collect();
    if keys.is_empty() {
        controls = controls.push(
            text("No keys match your search.")
                .size(12.0)
                .style(muted_text),
        );
    } else {
        let mut grid = Column::new().width(Length::Fill).spacing(4.0);
        for row_keys in keys.chunks(6) {
            let mut row = Row::new().spacing(4.0);
            for key in row_keys {
                row = row.push(action_button(
                    key_label(*key),
                    kb(KbMessage::SelectKey(*key)),
                    !editable,
                    false,
                    if manual.key == Some(*key) {
                        Tone::Active
                    } else {
                        Tone::Normal
                    },
                ));
            }
            grid = grid.push(row);
        }
        controls = controls.push(grid);
    }

    // Inline duplicate prompt: a true swap when replacing a chip (the other
    // action takes the replaced chord), an explicitly labelled move when
    // appending a new chord (there is no old chord to give back).
    if let Some(swap) = &manual.swap {
        let other = swap.other.meta();
        let chord_text = chord.as_ref().map_or_else(
            |_| {
                manual
                    .key
                    .map_or_else(|| "That chord".to_owned(), |key| key.as_str().to_owned())
            },
            |chord| chord_label(*chord),
        );
        let replacing = manual.slot.is_some();
        let old_label = replaced_chord.map(chord_label);
        body = body.push(
            container(
                Column::new()
                    .width(Length::Fill)
                    .spacing(8.0)
                    .push(
                        text(swap_prompt_text(
                            &chord_text,
                            other.label,
                            meta.label,
                            replacing,
                            old_label,
                        ))
                        .size(13.0)
                        .width(Length::Fill),
                    )
                    .push(
                        Row::new()
                            .spacing(8.0)
                            .push(action_button(
                                if replacing { "Swap" } else { "Move chord" },
                                kb(KbMessage::Swap),
                                !editable,
                                false,
                                Tone::Accent,
                            ))
                            .push(action_button(
                                "Cancel",
                                kb(KbMessage::CancelDrawer),
                                !editable,
                                false,
                                Tone::Normal,
                            )),
                    ),
            )
            .width(Length::Fill)
            .padding([10.0, 12.0])
            .style(|theme: &Theme| container::Style {
                text_color: Some(theme.palette().text),
                background: Some(Background::Color(theme.palette().warning.scale_alpha(0.12))),
                border: bordered(theme.palette().warning.scale_alpha(0.45), 8.0),
                shadow: iced::Shadow::default(),
                snap: true,
            }),
        );
        return card(body.push(controls));
    }

    card(
        body.push(controls).push(
            Row::new()
                .spacing(8.0)
                .push(action_button(
                    "Use this chord",
                    kb(KbMessage::AcceptChord),
                    !can_accept,
                    false,
                    Tone::Accent,
                ))
                .push(action_button(
                    "Cancel",
                    kb(KbMessage::CancelDrawer),
                    !editable,
                    false,
                    Tone::Normal,
                )),
        ),
    )
}

// ---------------------------------------------------------------------------
// Action list
// ---------------------------------------------------------------------------

fn chord_editor(
    state: &State,
    manual: &Manual,
    editable: bool,
    draft: &Draft,
) -> Element<'static, Message> {
    let Some((generation, recorder)) = state.recorder_view() else {
        return manual_editor(manual, editable, Some(draft), replaced_chord(draft, manual));
    };

    let (status, hint) = match recorder {
        RecorderView::Starting => ("Pausing OmniTiler shortcuts...", None),
        RecorderView::Recording(hint) => ("Press the chord you want to use.", hint),
        RecorderView::Unavailable => (
            "OmniTiler shortcuts could not be paused. Use Manual entry.",
            None,
        ),
    };
    let verb = if manual.slot.is_some() {
        "Replace"
    } else {
        "Add"
    };
    let title = format!("{verb} a chord for {}", manual.action.meta().label);
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(card_title(&title))
        .push(text(status).size(14.0).font(bold()))
        .push(help_text(
            "Press Escape to cancel. If your desktop keeps a shortcut for itself, use Manual entry.",
        ));
    if let Some(hint) = hint {
        body = body.push(text(hint).size(13.0).font(bold()));
    }
    body = body.push(
        Row::new()
            .spacing(8.0)
            .push(action_button(
                "Manual entry",
                Message::CaptureManual(generation),
                !state.can_edit(),
                false,
                Tone::Accent,
            ))
            .push(action_button(
                "Cancel",
                Message::CancelCapture(generation),
                false,
                false,
                Tone::Normal,
            )),
    );

    container(body)
        .id(iced::advanced::widget::Id::new(
            super::recorder_input::PANEL,
        ))
        .width(Length::Fill)
        .padding(16.0)
        .style(card_style)
        .into()
}

fn action_list(state: &State, editable: bool) -> Element<'static, Message> {
    let kb_state = state.keybindings();
    let Some(draft) = kb_state.draft() else {
        return card(
            Column::new()
                .width(Length::Fill)
                .spacing(8.0)
                .push(card_title("Shortcuts"))
                .push(help_text("Keybindings have not loaded yet.")),
        );
    };

    let resolved = draft.resolved();
    let manual = kb_state.manual();
    let editing = manual.map(|manual| manual.action);
    let recordable = state.capture_start_available();
    let capture_target = state.capture_target();
    let duplicates = tiler_core::shortcuts::detect_duplicates(resolved);

    // The editor expands inline directly under its owning row. When the
    // current search/category filters would hide that row, the editor is
    // shown above the list instead so the open drawer never vanishes.
    let owner_visible = manual.is_some_and(|manual| {
        resolved.bindings.contains_key(&manual.action)
            && action_matches(kb_state.query(), kb_state.category(), manual.action.meta())
    });

    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(16.0)
        .push(card_title("Shortcuts"));

    if let Some(manual) = manual
        && !owner_visible
    {
        body = body.push(chord_editor(state, manual, editable, draft));
    }

    let mut shown = 0usize;
    for category in CATEGORIES {
        let mut actions = resolved
            .bindings
            .keys()
            .copied()
            .filter(|action| {
                action.meta().category == category
                    && action_matches(kb_state.query(), kb_state.category(), action.meta())
            })
            .peekable();
        if actions.peek().is_none() {
            continue;
        }

        let mut section = Column::new().width(Length::Fill).spacing(10.0).push(
            text(category_label(category).to_owned())
                .size(14.0)
                .font(bold()),
        );

        for action in actions {
            shown += 1;
            // Exact capture initiator for this row: Some(None) is
            // its Add chord button, Some(Some(i)) its i-th chord
            // chip. Held on the recorder until its lease settles,
            // so it survives the recorder closing at completion or
            // cancel. Only that button may retain focus while the
            // unsettled lease disables it.
            let capture_slot = match capture_target {
                Some((target_action, slot)) if target_action == action => Some(slot),
                _ => None,
            };
            section = section.push(action_row(
                draft,
                action,
                &duplicates,
                editing == Some(action),
                editable,
                recordable,
                capture_slot,
            ));

            if let Some(manual) = manual
                && manual.action == action
            {
                section = section.push(chord_editor(state, manual, editable, draft));
            }
        }

        body = body.push(section);
    }

    if shown == 0 {
        body = body.push(help_text("No actions match your search."));
    }

    card(body)
}

fn action_row(
    draft: &Draft,
    action: ActionId,
    duplicates: &[DuplicateConflict],
    editing: bool,
    editable: bool,
    recordable: bool,
    capture_slot: Option<Option<usize>>,
) -> Element<'static, Message> {
    let meta = action.meta();
    let chords = draft.resolved().chords(action);
    let is_override = draft.settings().overrides.contains_key(&action);

    let mut heading = Row::new()
        .width(Length::Fill)
        .spacing(8.0)
        .align_y(Alignment::Center)
        .push(text(meta.label).size(14.0).font(bold()));
    if editing {
        heading = heading.push(
            container(text("Editing").size(11.0))
                .padding([2.0, 8.0])
                .style(|theme: &Theme| container::Style {
                    text_color: Some(theme.palette().text),
                    background: Some(Background::Color(theme.palette().primary.scale_alpha(0.18))),
                    border: bordered(Color::TRANSPARENT, 999.0),
                    shadow: iced::Shadow::default(),
                    snap: true,
                }),
        );
    }
    if is_override {
        heading = heading.push(help_text(if chords.is_empty() {
            "Custom: unbound"
        } else {
            "Custom"
        }));
    }

    // Chord rows live in their own keyed sub-column so appending one
    // leaves the buttons row below at a fixed sibling index in the
    // body: positional diffing must not shift the buttons row (and
    // its retained focus) onto the appended row.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum ChordKey {
        Empty,
        Row(usize),
    }

    let mut chords_list = KeyedColumn::new().width(Length::Fill).spacing(6.0);
    if chords.is_empty() {
        chords_list = chords_list.push(
            ChordKey::Empty,
            help_text(if is_override {
                "No chord bound. Add a chord or use the profile default."
            } else {
                "Not bound by default."
            }),
        );
    } else {
        for (index, chord) in chords.iter().enumerate() {
            let label = draft.chord_label(*chord);
            let remove = format!("Remove {label}");
            chords_list = chords_list.push(
                ChordKey::Row(index),
                Row::new()
                    .spacing(8.0)
                    .align_y(Alignment::Center)
                    .push(action_button(
                        label,
                        Message::StartCapture(action, Some(index)),
                        !recordable,
                        capture_slot == Some(Some(index)),
                        Tone::Normal,
                    ))
                    .push(action_button(
                        "Manual entry",
                        kb(KbMessage::OpenManual(action, Some(index))),
                        !editable,
                        false,
                        Tone::Normal,
                    ))
                    .push(action_button(
                        remove,
                        kb(KbMessage::Remove(action, index)),
                        !editable,
                        false,
                        Tone::Normal,
                    )),
            );
        }
    }

    let mut buttons = Row::new()
        .spacing(8.0)
        .push(action_button(
            "Add chord",
            Message::StartCapture(action, None),
            !recordable,
            capture_slot == Some(None),
            Tone::Normal,
        ))
        .push(action_button(
            "Manual entry",
            kb(KbMessage::OpenManual(action, None)),
            !editable,
            false,
            Tone::Normal,
        ));
    if is_override {
        buttons = buttons.push(action_button(
            "Use profile default",
            kb(KbMessage::Inherit(action)),
            !editable,
            false,
            Tone::Normal,
        ));
    }
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(6.0)
        .push(heading)
        .push(text(meta.description).size(12.0).style(muted_text))
        .push(chords_list)
        .push(buttons);

    for conflict in draft
        .resolved()
        .conflicts
        .iter()
        .filter(|c| c.action == action)
    {
        let style = if conflict.is_blocker() {
            danger_text
        } else {
            warning_text
        };
        body = body.push(
            text(host_conflict_text(conflict, &|chord| {
                draft.chord_label(chord)
            }))
            .size(12.0)
            .style(style),
        );
    }
    for dup in duplicates {
        let other = if dup.first_action == action {
            dup.second_action
        } else if dup.second_action == action {
            dup.first_action
        } else {
            continue;
        };
        body = body.push(
            text(duplicate_warning(
                &draft.chord_label(dup.chord),
                action,
                other,
            ))
            .size(12.0)
            .style(warning_text),
        );
    }

    body.into()
}

fn duplicate_warning(chord: &str, action: ActionId, other: ActionId) -> String {
    if action == other {
        format!("{chord} is bound more than once on this action")
    } else {
        format!("{chord} is also used by {}", other.meta().label)
    }
}

// ---------------------------------------------------------------------------
// Apply / Restore staging cards
// ---------------------------------------------------------------------------

fn apply_card(
    kb_state: &KbState,
    busy: bool,
    editable: bool,
    can_confirm: bool,
) -> Element<'static, Message> {
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(card_title("Apply staged changes"))
        .push(help_text("Review these changes before applying."));

    if let Some(plan) = kb_state.apply_plan() {
        body = body.push(text("Target keymap").size(14.0).font(bold()));

        // Host chord names come from the draft; canonical logical text is
        // only the fallback if the draft has already been dropped.
        let draft_ref = kb_state.draft();
        let chord_label = |chord: Chord| match draft_ref {
            Some(draft) => draft.chord_label(chord),
            None => chord.format_canonical(),
        };

        if let Some(saved) = kb_state.saved_keymap() {
            let changes = target_changes(&saved, &plan.target, &chord_label);
            if changes.is_empty() {
                body = body.push(help_text("No binding changes from the saved keymap."));
            } else {
                for line in changes {
                    body = body.push(text(line).size(13.0));
                }
            }
        }

        let bound = plan
            .target
            .bindings
            .values()
            .filter(|chords| !chords.is_empty())
            .count();
        body = body.push(help_text(&format!(
            "{bound} actions bound in the target. Profile {}, OS conflicts {}.",
            plan.target.profile.display_name(),
            conflict_mode_label(plan.target.conflict_mode),
        )));

        body = body.push(text("Host changes").size(14.0).font(bold()));
        if plan.host_mutations.is_empty() {
            body = body.push(help_text("No host OS shortcuts need to change."));
        } else {
            for mutation in &plan.host_mutations {
                body = body.push(text(host_mutation_text(mutation)).size(13.0));
            }
        }

        if !plan.blockers.is_empty() {
            body = body.push(text("Blockers").size(14.0).font(bold()));
            for blocker in &plan.blockers {
                body = body.push(
                    text(host_conflict_text(blocker, &chord_label))
                        .size(13.0)
                        .style(danger_text),
                );
            }
            if plan.offers_restore() {
                body = body
                    .push(help_text(
                        "Resolve these blockers before applying. If a blocker asks you to \
                         restore first, confirm the Restore preview. OmniTiler will then \
                         prepare a new Apply preview without applying it.",
                    ))
                    .push(action_button(
                        "Preview Restore",
                        kb(KbMessage::PreviewRestore),
                        !editable,
                        kb_state.active_op() == Some(OpKind::PlanRestore),
                        Tone::Normal,
                    ));
            } else {
                body = body.push(help_text("Resolve these blockers before applying."));
            }
        }

        if plan.requires_confirmation {
            body = body.push(help_text(
                "This plan changes host OS shortcuts and needs the confirmation below.",
            ));
        }

        if editable && !can_confirm && plan.blockers.is_empty() {
            body = body.push(help_text(
                "Wait for other settings changes to finish before confirming.",
            ));
        }

        body = body.push(
            Row::new()
                .spacing(8.0)
                .push(action_button(
                    "Confirm Apply",
                    kb(KbMessage::ConfirmApply(kb_state.confirmation_generation())),
                    busy || !can_confirm || !plan.blockers.is_empty(),
                    kb_state.active_op() == Some(OpKind::ExecuteApply),
                    Tone::Accent,
                ))
                .push(action_button(
                    "Cancel",
                    kb(KbMessage::CancelPreview),
                    busy,
                    false,
                    Tone::Normal,
                )),
        );
    }

    card(body)
}

fn restore_card(
    kb_state: &KbState,
    busy: bool,
    editable: bool,
    can_confirm: bool,
) -> Element<'static, Message> {
    let mut body = Column::new()
        .width(Length::Fill)
        .spacing(10.0)
        .push(card_title("Restore OS shortcuts"))
        .push(help_text(
            "Restore puts back OS shortcuts OmniTiler took over, from the \
             stored originals. Preview first: anything changed outside \
             OmniTiler since then is kept, not overwritten.",
        ));
    if let Some(plan) = kb_state.restore_plan() {
        body = body.push(text("Will restore").size(14.0).font(bold()));
        if plan.entries.is_empty() {
            body = body.push(help_text("Nothing to restore."));
        } else {
            for entry in &plan.entries {
                body = body.push(text(entry.0.clone()).size(13.0));
            }
        }

        if !plan.preserved_external_edits.is_empty() {
            body = body.push(text("Will leave unchanged").size(14.0).font(bold()));
            for edit in &plan.preserved_external_edits {
                body = body.push(text(edit.clone()).size(13.0));
            }
        }

        if editable && !can_confirm && !plan.entries.is_empty() {
            body = body.push(help_text(
                "Wait for other settings changes to finish before confirming.",
            ));
        }

        body = body.push(
            Row::new()
                .spacing(8.0)
                .push(action_button(
                    "Confirm Restore",
                    kb(KbMessage::ConfirmRestore(
                        kb_state.confirmation_generation(),
                    )),
                    busy || !can_confirm || plan.entries.is_empty(),
                    kb_state.active_op() == Some(OpKind::ExecuteRestore),
                    Tone::Accent,
                ))
                .push(action_button(
                    "Cancel",
                    kb(KbMessage::CancelPreview),
                    busy,
                    false,
                    Tone::Normal,
                )),
        );
    }

    card(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use tiler_core::shortcuts::{ModifierMask, PrimaryModifierRole};

    #[test]
    fn every_catalog_category_has_a_filter() {
        let catalog: BTreeSet<_> = ActionId::ALL
            .iter()
            .map(|action| action.meta().category)
            .collect();
        assert_eq!(CATEGORIES.into_iter().collect::<BTreeSet<_>>(), catalog);
        assert_eq!(CATEGORIES.len(), catalog.len());
    }

    #[test]
    fn disabled_actions_dim_the_label_border_and_background() {
        for theme in [Theme::Light, Theme::Dark] {
            let active = action_button_style(&theme, Tone::Accent, button::Status::Active);
            let disabled = action_button_style(&theme, Tone::Accent, button::Status::Disabled);
            assert!(disabled.text_color.a < active.text_color.a);
            assert!(disabled.border.color.a < active.border.color.a);
            let (Some(Background::Color(active)), Some(Background::Color(disabled))) =
                (active.background, disabled.background)
            else {
                panic!("action buttons should have a solid fill");
            };
            assert!(disabled.a < active.a);
        }
    }

    #[test]
    fn duplicate_warning_does_not_name_the_same_action_as_another_owner() {
        assert_eq!(
            duplicate_warning("Super+H", ActionId::FocusLeft, ActionId::FocusLeft),
            "Super+H is bound more than once on this action"
        );
        assert_eq!(
            duplicate_warning("Super+H", ActionId::FocusLeft, ActionId::FocusRight),
            "Super+H is also used by Focus right"
        );
    }

    fn chord(modifiers: ModifierMask, key: KeyCode) -> Chord {
        Chord { modifiers, key }
    }

    fn keymap(bindings: BTreeMap<ActionId, Vec<Chord>>) -> ResolvedKeymap {
        ResolvedKeymap {
            profile: ShortcutProfile::Cosmic,
            conflict_mode: ConflictMode::OverrideOs,
            primary_role: PrimaryModifierRole::Super,
            bindings,
            conflicts: Vec::new(),
        }
    }

    #[test]
    fn search_matches_label_description_and_token_case_insensitively() {
        let focus_left = ActionId::FocusLeft.meta();
        assert!(action_matches("", None, focus_left));
        assert!(action_matches("focus left", None, focus_left));
        assert!(action_matches("WINDOW TO THE LEFT", None, focus_left));
        assert!(action_matches("focus-left", None, focus_left));
        assert!(!action_matches("workspace", None, focus_left));
        // Category filter wins over a matching search.
        assert!(!action_matches(
            "focus",
            Some(ActionCategory::Move),
            focus_left
        ));
        assert!(action_matches(
            "focus",
            Some(ActionCategory::Focus),
            focus_left
        ));
    }

    #[test]
    fn key_search_matches_token_label_and_aliases() {
        assert!(key_matches("", KeyCode::KeyH));
        assert!(key_matches("h", KeyCode::KeyH));
        assert!(key_matches("F1", KeyCode::F12));
        assert!(key_matches("[", KeyCode::BracketLeft));
        assert!(key_matches("bracketleft", KeyCode::BracketLeft));
        assert!(key_matches("enter", KeyCode::Return));
        assert!(key_matches("esc", KeyCode::Escape));
        assert!(!key_matches("z", KeyCode::KeyH));
    }

    #[test]
    fn key_labels_keep_tokens_except_friendly_punctuation() {
        assert_eq!(key_label(KeyCode::KeyH), "H");
        assert_eq!(key_label(KeyCode::F12), "F12");
        assert_eq!(key_label(KeyCode::ArrowLeft), "Left");
        assert_eq!(key_label(KeyCode::Return), "Enter");
        assert_eq!(key_label(KeyCode::BracketLeft), "[");
        assert_eq!(key_label(KeyCode::Slash), "/");
    }

    #[test]
    fn target_changes_reports_only_differing_actions() {
        let primary = ModifierMask {
            primary: true,
            ctrl: false,
            alt: false,
            shift: false,
        };
        let mut before = BTreeMap::new();
        before.insert(ActionId::FocusLeft, vec![chord(primary, KeyCode::KeyH)]);
        before.insert(ActionId::FocusRight, vec![]);
        let mut after = before.clone();
        after.insert(ActionId::FocusLeft, vec![chord(primary, KeyCode::KeyX)]);
        after.insert(ActionId::FocusRight, vec![chord(primary, KeyCode::KeyL)]);

        let lines = target_changes(&keymap(before), &keymap(after), &|chord: Chord| {
            chord.format_canonical()
        });
        assert_eq!(
            lines,
            vec![
                "Focus left: Primary+H -> Primary+X".to_owned(),
                "Focus right: unbound -> Primary+L".to_owned(),
            ]
        );
    }

    #[test]
    fn swap_prompt_distinguishes_exchange_from_append_move() {
        let primary = ModifierMask {
            primary: true,
            ctrl: false,
            alt: false,
            shift: false,
        };
        // Replacing a chip: true exchange, the other action takes the old chord.
        assert_eq!(
            swap_prompt_text(
                "Super+H",
                "Focus left",
                "Focus down",
                true,
                Some(chord(primary, KeyCode::KeyJ).format_canonical()),
            ),
            "Super+H is already used by Focus left. Swap moves it to \
             Focus down and gives Focus left the chord it replaces (Primary+J)."
        );
        // Appending: no old chord, so it is labelled a move.
        assert_eq!(
            swap_prompt_text("Super+H", "Focus left", "Focus down", false, None),
            "Super+H is already used by Focus left. Move chord removes \
             it from Focus left and gives it to Focus down."
        );
    }

    // -- Retained focus through an own in-flight operation -----------

    use iced::advanced::clipboard::Null;
    use iced::advanced::layout::{Limits, Node};
    use iced::advanced::mouse::Cursor;
    use iced::advanced::widget::operation::focusable::focus_next;
    use iced::advanced::widget::operation::{Focusable, Operation, Outcome};
    use iced::advanced::widget::{Id, Tree};
    use iced::advanced::{Layout, Shell};
    use iced::keyboard::key::{Code, Named, Physical};
    use iced::keyboard::{Event as KeyboardEvent, Key, Location, Modifiers};
    use iced::{Event, Font, Pixels, Rectangle, Size};
    use tiler_core::settings_catalog::SettingsPageId;
    use tiler_settings::schema_v2::{PortableSettingsV2, RevisionToken, ShortcutSettings};
    use tiler_settings::shortcuts::HostPlatform;
    use tiler_settings::storage::{LoadedSettings, SettingsSource};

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

    fn kb_page_operate<O: Operation<()>>(
        element: &mut Element<'_, Message>,
        tree: &mut Tree,
        node: &Node,
        renderer: &iced::Renderer,
        op: &mut O,
    ) {
        kb_page_operate_dyn(element, tree, node, renderer, op);
    }

    fn kb_page_operate_dyn(
        element: &mut Element<'_, Message>,
        tree: &mut Tree,
        node: &Node,
        renderer: &iced::Renderer,
        op: &mut dyn Operation<()>,
    ) {
        // The runtime drains `Outcome::Chain` itself; a manual tree
        // traversal must do the same for two-pass operations
        // (`focus_next` counts first, then moves focus).
        element
            .as_widget_mut()
            .operate(tree, Layout::new(node), renderer, op);
        if let Outcome::Chain(mut next) = op.finish() {
            kb_page_operate_dyn(element, tree, node, renderer, &mut *next);
        }
    }

    fn kb_page_collect(
        element: &mut Element<'_, Message>,
        tree: &mut Tree,
        node: &Node,
        renderer: &iced::Renderer,
    ) -> FocusCollect {
        let mut collect = FocusCollect::default();
        kb_page_operate(element, tree, node, renderer, &mut collect);
        collect
    }

    fn kb_page_focus_next(
        element: &mut Element<'_, Message>,
        tree: &mut Tree,
        node: &Node,
        renderer: &iced::Renderer,
    ) {
        let mut op = focus_next::<()>();
        kb_page_operate(element, tree, node, renderer, &mut op);
    }

    fn kb_page_press(
        element: &mut Element<'_, Message>,
        tree: &mut Tree,
        node: &Node,
        renderer: &iced::Renderer,
        named: Named,
        repeat: bool,
    ) -> Vec<Message> {
        let event = Event::Keyboard(KeyboardEvent::KeyPressed {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: Physical::Code(Code::Enter),
            location: Location::Standard,
            modifiers: Modifiers::NONE,
            text: None,
            repeat,
        });
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        let mut clipboard = Null;
        element.as_widget_mut().update(
            tree,
            &event,
            Layout::new(node),
            Cursor::Unavailable,
            renderer,
            &mut clipboard,
            &mut shell,
            &Rectangle::with_size(Size::new(900.0, 4000.0)),
        );
        messages
    }

    fn kb_page_rebuild<'a>(
        element: &mut Element<'a, Message>,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        state: &'a State,
    ) -> Node {
        let mut fresh = keybindings_page(state);
        fresh.as_widget_mut().diff(tree);
        *element = fresh;
        let limits = Limits::new(Size::new(0.0, 0.0), Size::new(900.0, 4000.0));
        element.as_widget_mut().layout(tree, renderer, &limits)
    }

    fn kb_ready_outcome() -> crate::state::keybindings::LoadOutcome {
        crate::state::keybindings::LoadOutcome::Ready {
            settings: ShortcutSettings {
                primary_modifier: PrimaryModifierRole::Super,
                ..ShortcutSettings::default()
            },
            capabilities: HostPlatform::Gnome.capabilities(),
        }
    }

    fn kb_parent_ready() -> State {
        use crate::state::{Effect as ParentEffect, LoadOutcome, LoadPurpose};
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
                system_facts: None,
            },
        });
        let effects = state.apply(Message::Navigate(SettingsPageId::Keybindings));
        let generation = effects
            .iter()
            .find_map(|effect| match effect {
                ParentEffect::Keybindings(crate::state::keybindings::Effect::Load {
                    generation,
                }) => Some(*generation),
                _ => None,
            })
            .expect("one keybindings load effect");
        state.apply(kb(KbMessage::LoadFinished {
            generation,
            outcome: kb_ready_outcome(),
        }));
        assert!(state.keybindings().draft().is_some());
        state
    }

    #[test]
    fn reload_button_keeps_focus_during_own_load() {
        let mut state = kb_parent_ready();
        let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(16.0));
        let limits = Limits::new(Size::new(0.0, 0.0), Size::new(900.0, 4000.0));
        let mut element = keybindings_page(&state);
        let mut tree = Tree::new(element.as_widget());
        let mut node = element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &limits);

        // Traversal order: the native search input first, then the
        // Reload keybindings button.
        let collect = kb_page_collect(&mut element, &mut tree, &node, &renderer);
        assert_eq!(
            collect.ids.first(),
            Some(&Some(Id::new(crate::KEYBINDINGS_SEARCH)))
        );
        assert!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer)
                .focused
                .is_empty()
        );
        kb_page_focus_next(&mut element, &mut tree, &node, &renderer);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![0],
            "first Tab lands on search"
        );
        kb_page_focus_next(&mut element, &mut tree, &node, &renderer);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![1],
            "second Tab lands on Reload"
        );

        let messages = kb_page_press(
            &mut element,
            &mut tree,
            &node,
            &renderer,
            Named::Enter,
            false,
        );
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            matches!(&messages[0], Message::Keybindings(m) if matches!(**m, KbMessage::Reload)),
            "{messages:?}"
        );
        drop(element);
        let effects = state.apply(messages[0].clone());
        let generation = effects
            .iter()
            .find_map(|effect| match effect {
                crate::state::Effect::Keybindings(crate::state::keybindings::Effect::Load {
                    generation,
                }) => Some(*generation),
                _ => None,
            })
            .expect("one keybindings load effect");
        assert!(state.keybindings().busy(), "own load is in flight");

        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);

        // Disabled by its own load: focus is retained (hidden) in the
        // tree and input stays inert.
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![1],
            "focus retained during own load"
        );
        for named in [Named::Enter, Named::Space] {
            assert!(
                kb_page_press(&mut element, &mut tree, &node, &renderer, named, false).is_empty(),
                "disabled retained control must not activate: {named:?}"
            );
        }

        drop(element);
        state.apply(kb(KbMessage::LoadFinished {
            generation,
            outcome: kb_ready_outcome(),
        }));
        assert!(!state.keybindings().busy());

        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![1],
            "focus restored when the control re-enables"
        );
        // A held key completing before release must not re-fire: the
        // repeats arriving after restoration are OS repeats.
        for named in [Named::Enter, Named::Space] {
            assert!(
                kb_page_press(&mut element, &mut tree, &node, &renderer, named, true).is_empty(),
                "held-key repeat after completion must not activate: {named:?}"
            );
        }
        let messages = kb_page_press(
            &mut element,
            &mut tree,
            &node,
            &renderer,
            Named::Enter,
            false,
        );
        assert_eq!(
            messages.len(),
            1,
            "fresh press activates again: {messages:?}"
        );
        assert!(
            matches!(&messages[0], Message::Keybindings(m) if matches!(**m, KbMessage::Reload))
        );
    }

    /// Focus the first Add chord button whose action already has a
    /// chord, by traversal scan: Enter is pressed at each stop
    /// without applying anything until the matching
    /// StartCapture(_, None) stop. Returns its presented index, the
    /// start message, the action and its chord count.
    fn kb_page_add_chord_scan(
        state: &State,
        element: &mut Element<'_, Message>,
        tree: &mut Tree,
        node: &Node,
        renderer: &iced::Renderer,
    ) -> (usize, Message, tiler_core::shortcuts::ActionId, usize) {
        for _ in 0..200 {
            kb_page_focus_next(element, tree, node, renderer);
            let focused = kb_page_collect(element, tree, node, renderer).focused;
            assert_eq!(
                focused.len(),
                1,
                "exactly one control focused while scanning"
            );
            let messages = kb_page_press(element, tree, node, renderer, Named::Enter, false);
            let Some(message) = messages
                .iter()
                .find(|message| matches!(message, Message::StartCapture(_, None)))
            else {
                continue;
            };
            let Message::StartCapture(action, None) = message else {
                continue;
            };
            let chords = state
                .keybindings()
                .draft()
                .expect("draft")
                .resolved()
                .chords(*action)
                .len();
            if chords == 0 {
                continue;
            }
            return (focused[0], message.clone(), *action, chords);
        }
        panic!("an Add chord button with an existing chord");
    }

    #[test]
    fn add_chord_keeps_focus_when_capture_completion_appends_a_chord() {
        use crate::capture_lease::{Effect as LeaseEffect, Message as LeaseMessage};
        use tiler_settings::daemon_control::CapturePauseMode;

        let mut state = kb_parent_ready();
        state.apply(Message::WindowFocus(true));
        let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(16.0));
        let limits = Limits::new(Size::new(0.0, 0.0), Size::new(900.0, 4000.0));
        let mut element = keybindings_page(&state);
        let mut tree = Tree::new(element.as_widget());
        let mut node = element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &limits);

        let (add_index, start_message, action, chords_before) =
            kb_page_add_chord_scan(&state, &mut element, &mut tree, &node, &renderer);
        drop(element);

        let effects = state.apply(start_message);
        let (seq, lease_id) = effects
            .iter()
            .find_map(|effect| match effect {
                crate::state::Effect::CaptureLease(LeaseEffect::Begin { seq, lease_id }) => {
                    Some((*seq, *lease_id))
                }
                _ => None,
            })
            .expect("capture lease begin effect");
        state.apply(Message::CaptureLease(LeaseMessage::BeginFinished {
            seq,
            lease_id,
            started_at: std::time::Instant::now(),
            outcome: Ok(CapturePauseMode::Direct),
        }));
        let generation = state
            .capture_input_generation()
            .expect("capture is recording");

        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);
        // During capture every page button is disabled, so the only
        // presented focusables are the search input and the retained
        // Add chord button: presented index 1.
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![1],
            "Add chord focus retained during capture"
        );
        assert!(
            kb_page_press(
                &mut element,
                &mut tree,
                &node,
                &renderer,
                Named::Enter,
                false
            )
            .is_empty(),
            "retained Add chord stays inert during capture"
        );

        let event = KeyboardEvent::KeyPressed {
            key: Key::Named(Named::F12),
            modified_key: Key::Named(Named::F12),
            physical_key: Physical::Code(Code::F12),
            location: Location::Standard,
            modifiers: Modifiers::LOGO,
            text: None,
            repeat: false,
        };
        drop(element);
        let effects = state.apply(Message::CaptureKey(
            generation,
            event,
            std::time::Instant::now(),
        ));

        // The completing keypress closes the recorder at once, but
        // the lease is unsettled until its End is acknowledged, so
        // chips stay disabled for one more render. Retention must
        // survive that intermediate render, not just the settled one.
        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer)
                .focused
                .len(),
            1,
            "initiator retained through unsettled lease after completion"
        );
        assert!(
            kb_page_press(
                &mut element,
                &mut tree,
                &node,
                &renderer,
                Named::Enter,
                false
            )
            .is_empty(),
            "retained Add chord stays inert while lease is unsettled"
        );
        drop(element);

        if let Some((seq, lease_id)) = effects.iter().find_map(|effect| match effect {
            crate::state::Effect::CaptureLease(LeaseEffect::End { seq, lease_id }) => {
                Some((*seq, *lease_id))
            }
            _ => None,
        }) {
            state.apply(Message::CaptureLease(LeaseMessage::EndFinished {
                seq,
                lease_id,
                outcome: Ok(()),
            }));
        }
        assert_eq!(
            state
                .keybindings()
                .draft()
                .expect("draft")
                .resolved()
                .chords(action)
                .len(),
            chords_before + 1,
            "capture completion appended the chord"
        );

        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![add_index + 3],
            "focus stays on Add chord after the appended row"
        );
    }

    #[test]
    fn add_chord_keeps_focus_when_capture_cancelled_before_lease_settles() {
        use crate::capture_lease::{Effect as LeaseEffect, Message as LeaseMessage};
        use tiler_settings::daemon_control::CapturePauseMode;

        let mut state = kb_parent_ready();
        state.apply(Message::WindowFocus(true));
        let renderer = iced::Renderer::new(Font::DEFAULT, Pixels(16.0));
        let limits = Limits::new(Size::new(0.0, 0.0), Size::new(900.0, 4000.0));
        let mut element = keybindings_page(&state);
        let mut tree = Tree::new(element.as_widget());
        let mut node = element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &limits);

        let (add_index, start_message, action, chords_before) =
            kb_page_add_chord_scan(&state, &mut element, &mut tree, &node, &renderer);
        drop(element);

        let effects = state.apply(start_message);
        let (seq, lease_id) = effects
            .iter()
            .find_map(|effect| match effect {
                crate::state::Effect::CaptureLease(LeaseEffect::Begin { seq, lease_id }) => {
                    Some((*seq, *lease_id))
                }
                _ => None,
            })
            .expect("capture lease begin effect");
        state.apply(Message::CaptureLease(LeaseMessage::BeginFinished {
            seq,
            lease_id,
            started_at: std::time::Instant::now(),
            outcome: Ok(CapturePauseMode::Direct),
        }));
        let generation = state
            .capture_input_generation()
            .expect("capture is recording");

        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![1],
            "Add chord focus retained during capture"
        );

        let event = KeyboardEvent::KeyPressed {
            key: Key::Named(Named::Escape),
            modified_key: Key::Named(Named::Escape),
            physical_key: Physical::Code(Code::Escape),
            location: Location::Standard,
            modifiers: Modifiers::NONE,
            text: None,
            repeat: false,
        };
        drop(element);
        let effects = state.apply(Message::CaptureKey(
            generation,
            event,
            std::time::Instant::now(),
        ));

        // Cancel closes the recorder at once, but the lease stays
        // unsettled until its End is acknowledged and chips stay
        // disabled for that render. Retention must survive it.
        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer)
                .focused
                .len(),
            1,
            "initiator retained through unsettled lease after cancel"
        );
        assert!(
            kb_page_press(
                &mut element,
                &mut tree,
                &node,
                &renderer,
                Named::Enter,
                false
            )
            .is_empty(),
            "retained Add chord stays inert while lease is unsettled"
        );
        drop(element);

        if let Some((seq, lease_id)) = effects.iter().find_map(|effect| match effect {
            crate::state::Effect::CaptureLease(LeaseEffect::End { seq, lease_id }) => {
                Some((*seq, *lease_id))
            }
            _ => None,
        }) {
            state.apply(Message::CaptureLease(LeaseMessage::EndFinished {
                seq,
                lease_id,
                outcome: Ok(()),
            }));
        }
        assert_eq!(
            state
                .keybindings()
                .draft()
                .expect("draft")
                .resolved()
                .chords(action)
                .len(),
            chords_before,
            "cancel appended no chord"
        );

        let mut element = keybindings_page(&state);
        node = kb_page_rebuild(&mut element, &mut tree, &renderer, &state);
        assert_eq!(
            kb_page_collect(&mut element, &mut tree, &node, &renderer).focused,
            vec![add_index],
            "focus restored on Add chord after cancel settles"
        );
    }

    #[test]
    fn mutation_text_covers_each_kind() {
        let clear = HostMutationKind::ClearForeign {
            holder_id: "shell".to_owned(),
            holder_label: "GNOME Shell".to_owned(),
            removed_chords: vec!["Super+H".to_owned()],
            remaining_chords: vec![],
        };
        assert_eq!(
            host_mutation_text(&clear),
            "Remove Super+H from GNOME Shell"
        );

        let relocate = HostMutationKind::RelocateForeign {
            holder_id: "shell".to_owned(),
            holder_label: "GNOME Shell".to_owned(),
            from_chords: vec!["Super+H".to_owned()],
            to_chords: vec!["Super+Alt+H".to_owned()],
            displaced_authorized_label: Some("Old binding".to_owned()),
        };
        assert_eq!(
            host_mutation_text(&relocate),
            "Move GNOME Shell from Super+H to Super+Alt+H (displaces Old binding)"
        );

        let enable = HostMutationKind::EnableNativeHolder {
            holder_id: "shell".to_owned(),
            holder_label: "GNOME Shell".to_owned(),
            chord_display: "Super+H".to_owned(),
        };
        assert_eq!(
            host_mutation_text(&enable),
            "Enable GNOME Shell with Super+H"
        );
    }
}
