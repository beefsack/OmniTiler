//! X11 dialogs use checked properties on winit's own window IDs. Winit
//! sets the dialog type and keeps the window hidden until these writes finish.

use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, PropMode, Window as XWindow};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

#[derive(Default)]
pub struct X11Dialogs {
    connection: Option<RustConnection>,
    modal_atoms: Option<[Atom; 2]>,
}

impl X11Dialogs {
    pub fn connect(&mut self) -> Result<(), String> {
        if self.connection.is_none() {
            // Winit and x11rb use the same process DISPLAY; the fixture has
            // no separate display setting and never modifies the environment.
            let (connection, _) = x11rb::connect(None)
                .map_err(|err| format!("connecting to X11 for dialog properties: {err}"))?;
            self.connection = Some(connection);
        }
        Ok(())
    }

    pub fn apply_dialog(
        &mut self,
        window: &Window,
        parent: &Window,
        modal: bool,
    ) -> Result<(), String> {
        let child = xid(window)?;
        let parent = xid(parent)?;
        let connection = self
            .connection
            .as_ref()
            .ok_or("X11 dialog is not connected")?;
        connection
            .change_property32(
                PropMode::REPLACE,
                child,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[parent],
            )
            .map_err(property_error)?
            .check()
            .map_err(property_error)?;
        if !modal {
            return Ok(());
        }
        let [state_atom, modal_atom] = match self.modal_atoms {
            Some(atoms) => atoms,
            None => {
                let atoms = [
                    intern(connection, b"_NET_WM_STATE")?,
                    intern(connection, b"_NET_WM_STATE_MODAL")?,
                ];
                self.modal_atoms = Some(atoms);
                atoms
            }
        };
        let reply = connection
            .get_property(false, child, state_atom, AtomEnum::ATOM, 0, u32::MAX)
            .map_err(property_error)?
            .reply()
            .map_err(property_error)?;
        let mut states: Vec<_> = reply.value32().into_iter().flatten().collect();
        if !states.contains(&modal_atom) {
            states.push(modal_atom);
            connection
                .change_property32(
                    PropMode::REPLACE,
                    child,
                    state_atom,
                    AtomEnum::ATOM,
                    &states,
                )
                .map_err(property_error)?
                .check()
                .map_err(property_error)?;
        }
        Ok(())
    }
}

fn intern(connection: &RustConnection, name: &[u8]) -> Result<Atom, String> {
    connection
        .intern_atom(false, name)
        .map_err(property_error)?
        .reply()
        .map(|reply| reply.atom)
        .map_err(property_error)
}

fn xid(window: &Window) -> Result<XWindow, String> {
    match window.window_handle().map_err(property_error)?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).map_err(property_error),
        RawWindowHandle::Xcb(handle) => Ok(handle.window.get()),
        _ => Err("fixture window does not have an X11 handle".to_string()),
    }
}

fn property_error(error: impl std::fmt::Display) -> String {
    format!("X11 dialog property: {error}")
}
