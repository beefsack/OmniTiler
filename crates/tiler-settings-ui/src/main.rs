#![forbid(unsafe_code)]
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod focus;
mod state;
mod view;

use iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use tiler_core::settings_catalog::SettingsPageId;

pub(crate) const KEYBINDINGS_SEARCH: &str = "settings-keybindings-search";

fn main() -> iced::Result {
    iced::application(state::boot, update, view::view)
        .title("OmniTiler Settings")
        .subscription(|_| {
            iced::Subscription::batch([
                iced::event::listen_with(keyboard_shortcuts),
                iced::window::close_requests().map(|_| state::Message::CloseRequested),
            ])
        })
        .window(iced::window::Settings {
            size: iced::Size::new(920.0, 660.0),
            min_size: Some(iced::Size::new(780.0, 560.0)),
            exit_on_close_request: false,
            ..iced::window::Settings::default()
        })
        .run()
}

fn update(state: &mut state::State, message: state::Message) -> iced::Task<state::Message> {
    if let state::Message::TraverseFocus(backwards) = message {
        return focus::traverse(backwards);
    }

    if let state::Message::Keybindings(action) = &message {
        match action.as_ref() {
            state::keybindings::Message::FocusSearch => {
                return if state.page() == SettingsPageId::Keybindings {
                    iced::widget::operation::focus(KEYBINDINGS_SEARCH).chain(
                        iced::widget::operation::snap_to(
                            focus::PAGE_SCROLL,
                            iced::widget::operation::RelativeOffset::START,
                        ),
                    )
                } else {
                    iced::Task::none()
                };
            }
            state::keybindings::Message::CancelDrawer
                if state.page() != SettingsPageId::Keybindings =>
            {
                return iced::Task::none();
            }
            _ => {}
        }
    }

    let navigation = match message {
        state::Message::Navigate(page) => Some((page, page != state.page())),
        _ => None,
    };
    let task = state.update(message);
    match navigation {
        Some((page, changed)) => {
            let task = task.chain(iced::widget::operation::focus(page.id()));
            if changed {
                task.chain(iced::widget::operation::snap_to(
                    focus::PAGE_SCROLL,
                    iced::widget::operation::RelativeOffset::START,
                ))
            } else {
                task
            }
        }
        None => task,
    }
}

fn keyboard_shortcuts(
    event: iced::Event,
    status: iced::event::Status,
    _: iced::window::Id,
) -> Option<state::Message> {
    use state::keybindings::Message as Keybindings;

    match event {
        iced::Event::Keyboard(KeyEvent::KeyPressed {
            key: Key::Character(key),
            modifiers,
            repeat: false,
            ..
        }) if modifiers == Modifiers::COMMAND && key.eq_ignore_ascii_case("f") => Some(
            state::Message::Keybindings(Box::new(Keybindings::FocusSearch)),
        ),
        iced::Event::Keyboard(KeyEvent::KeyPressed {
            key: Key::Named(Named::Escape),
            modifiers,
            repeat: false,
            ..
        }) if modifiers.is_empty() => Some(state::Message::Keybindings(Box::new(
            Keybindings::CancelDrawer,
        ))),
        iced::Event::Keyboard(KeyEvent::KeyPressed {
            key: Key::Named(Named::Tab),
            modifiers,
            ..
        }) if status == iced::event::Status::Ignored
            && !modifiers.control()
            && !modifiers.alt()
            && !modifiers.logo() =>
        {
            Some(state::Message::TraverseFocus(modifiers.shift()))
        }
        _ => None,
    }
}
