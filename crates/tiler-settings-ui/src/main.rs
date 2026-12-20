#![forbid(unsafe_code)]
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod focus;
mod state;
mod view;

use iced::keyboard::{Event as KeyEvent, Key, key::Named};

fn main() -> iced::Result {
    iced::application(state::boot, update, view::view)
        .title("OmniTiler Settings")
        .subscription(|_| {
            iced::Subscription::batch([
                iced::event::listen_with(tab_traversal),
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

fn tab_traversal(
    event: iced::Event,
    status: iced::event::Status,
    _: iced::window::Id,
) -> Option<state::Message> {
    match event {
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
