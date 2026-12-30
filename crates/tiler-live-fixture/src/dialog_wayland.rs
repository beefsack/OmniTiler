#![allow(unsafe_code)]
//! Wayland modal-dialog support (`set_modal`) for the live fixture.
//!
//! This Linux-only boundary borrows winit's display and toplevel, alongside
//! the fixture's separate macOS and Windows unsafe boundaries. Libwayland
//! routes this module's events to a separate queue on the same connection;
//! only winit reads the socket and dispatches its own queue.
//!
//! `resumed` sends `get_registry` before any window job. winit 0.30.13
//! `Window::new` (`platform_impl/linux/wayland/window/mod.rs`) roundtrips
//! before returning the first window. The registry announcements precede
//! the sync reply, so the `set_modal` pump can dispatch them even when
//! called immediately after `spawn` in the same batch.
//!
//! Each toplevel can have only one dialog object (`already_used` otherwise).
//! Unsetting the hint retains the object for reuse. Close destroys the
//! dialog before removing the window; on shutdown the manager drops
//! before the window map. The guest retains the owned display handle
//! until after the guest queue drops, even if `run_app` has consumed the loop.

use std::collections::HashMap;

use winit::event_loop::{ActiveEventLoop, OwnedDisplayHandle};
use winit::platform::wayland::WindowExtWayland;
use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use winit::window::Window;

use wayland_client::backend::{Backend, ObjectId};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::dialog::v1::client::xdg_dialog_v1::XdgDialogV1;
use wayland_protocols::xdg::dialog::v1::client::xdg_wm_dialog_v1::XdgWmDialogV1;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use crate::platform::{ModalAction, ModalError, modal_action};

/// Per-window modal state owned by the live backend. Keyed by caller id
/// (the same key the host trait uses), never by a raw native handle.
/// Field order is the drop order: dialog and registry proxies drop
/// before the guest connection/queue/display that they reference.
pub struct ModalDialogs {
    /// The one dialog object per window that has ever been set modal,
    /// with its current modal flag. Entries survive `modal:false`
    /// (unset keeps the object) and are removed only by destroy paths.
    dialogs: HashMap<String, DialogEntry>,
    state: DialogState,
    /// Foreign connection over winit's display, created by `start` on a
    /// Wayland loop. Its backend owns the separate libwayland event
    /// queue all dialog objects are created on. `None` on X11.
    guest: Option<Guest>,
}

struct DialogEntry {
    dialog: XdgDialogV1,
    modal: bool,
}

/// Foreign-backend state. Field order is the drop order: the backend
/// references drop before the retained display handle, so guest-mode
/// queue destruction always runs against a live `wl_display`.
struct Guest {
    connection: Connection,
    queue: EventQueue<DialogState>,
    /// Keeps winit's display alive until the guest backend above has
    /// dropped. Never read; must drop last.
    _display: OwnedDisplayHandle,
}

/// Registry dispatch state: the bound `xdg_wm_dialog_v1` manager once the
/// compositor advertises it, plus the registry/name that produced it so a
/// `global_remove` can drop the binding again.
#[derive(Default)]
struct DialogState {
    registry: Option<WlRegistry>,
    wm_dialog_name: Option<u32>,
    wm_dialog: Option<XdgWmDialogV1>,
}

impl Dispatch<WlRegistry, (), DialogState> for DialogState {
    fn event(
        state: &mut DialogState,
        registry: &WlRegistry,
        event: <WlRegistry as Proxy>::Event,
        _udata: &(),
        _conn: &Connection,
        qh: &QueueHandle<DialogState>,
    ) {
        type Event = <WlRegistry as Proxy>::Event;
        match event {
            Event::Global {
                name,
                interface,
                version,
            } if interface == "xdg_wm_dialog_v1" => {
                state.wm_dialog_name = Some(name);
                if version >= 1 {
                    let bound: XdgWmDialogV1 = registry.bind(name, 1, qh, ());
                    // A failed bind yields an inert proxy; never store
                    // one as if the global were usable.
                    if bound.is_alive() {
                        state.wm_dialog = Some(bound);
                    }
                }
            }
            Event::GlobalRemove { name } if state.wm_dialog_name == Some(name) => {
                state.wm_dialog_name = None;
                state.wm_dialog = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmDialogV1, (), DialogState> for DialogState {
    fn event(
        _state: &mut DialogState,
        _proxy: &XdgWmDialogV1,
        _event: <XdgWmDialogV1 as Proxy>::Event,
        _udata: &(),
        _conn: &Connection,
        _qh: &QueueHandle<DialogState>,
    ) {
    }
}

impl Dispatch<XdgDialogV1, (), DialogState> for DialogState {
    fn event(
        _state: &mut DialogState,
        _proxy: &XdgDialogV1,
        _event: <XdgDialogV1 as Proxy>::Event,
        _udata: &(),
        _conn: &Connection,
        _qh: &QueueHandle<DialogState>,
    ) {
    }
}

impl ModalDialogs {
    pub fn new() -> Self {
        Self {
            dialogs: HashMap::new(),
            state: DialogState::default(),
            guest: None,
        }
    }

    /// Create the foreign connection and send the registry request on a
    /// Wayland loop (once). Called from `resumed`, before any job can be
    /// handled, so the request is flushed ahead of the first window
    /// creation. On X11 (or without a usable display handle) the guest
    /// stays `None` and every `set_modal` refuses as unsupported.
    pub fn start(&mut self, event_loop: &ActiveEventLoop) {
        if self.guest.is_some() {
            return;
        }
        let owned = event_loop.owned_display_handle();
        let Ok(handle) = owned.display_handle() else {
            return;
        };
        let display = match handle.as_raw() {
            RawDisplayHandle::Wayland(display) => display.display.as_ptr(),
            _ => return,
        };
        // SAFETY: `display` is the non-null `wl_display*` from winit's
        // owned display handle for this event loop, read on the loop
        // thread that owns it. The owned handle is retained in `Guest`
        // (last field, drops last) so the display outlives the guest
        // backend: guest mode never disconnects winit's display, and
        // libwayland creates the separate guest queue inside the
        // callee. No other thread touches these objects.
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let connection = Connection::from_backend(backend);
        let queue = connection.new_event_queue::<DialogState>();
        let queue_handle = queue.handle();
        let registry = connection.display().get_registry(&queue_handle, ());
        self.state.registry = Some(registry);
        self.guest = Some(Guest {
            connection,
            queue,
            _display: owned,
        });
        self.flush();
    }

    /// Drain events already routed to the guest queue, without reading or
    /// waiting. This applies pending `global_remove` events before a request.
    pub fn pump(&mut self) {
        if let Some(guest) = &mut self.guest {
            let _ = guest.queue.dispatch_pending(&mut self.state);
        }
    }

    /// Whether the dialog global is currently bound (last pumped state).
    pub fn has_global(&self) -> bool {
        self.state.wm_dialog.is_some()
    }

    fn guest_toplevel(&self, window: &Window) -> Result<XdgToplevel, ModalError> {
        let toplevel_ptr = window
            .xdg_toplevel()
            .ok_or(ModalError::UnsupportedPlatform)?
            .as_ptr();
        // SAFETY: the borrowed Window owns this live proxy on this event
        // loop's display. The callee verifies its interface; we only use
        // it to marshal a request, never to manage or destroy the proxy.
        let object_id =
            unsafe { ObjectId::from_ptr(XdgToplevel::interface(), toplevel_ptr.cast()) }
                .map_err(|_| ModalError::UnsupportedPlatform)?;
        let guest = self.guest.as_ref().ok_or(ModalError::UnsupportedPlatform)?;
        XdgToplevel::from_id(&guest.connection, object_id)
            .map_err(|_| ModalError::UnsupportedPlatform)
    }

    pub fn preflight_modal(&mut self) -> Result<(), ModalError> {
        self.pump();
        if self.guest.is_none() {
            return Err(ModalError::UnsupportedPlatform);
        }
        if self.state.wm_dialog.is_none() {
            return Err(ModalError::NoGlobal);
        }
        Ok(())
    }

    pub fn apply_dialog(
        &mut self,
        window: &Window,
        id: &str,
        parent: &Window,
        modal: bool,
    ) -> Result<(), ModalError> {
        let toplevel = self.guest_toplevel(window)?;
        let parent = self.guest_toplevel(parent)?;
        toplevel.set_parent(Some(&parent));
        self.flush();
        if modal {
            self.set_modal(window, id, true)?;
        }
        Ok(())
    }

    /// Apply one modal request for a live window. UI-thread only (the
    /// caller is the winit event-loop thread that owns the window).
    /// Every accepted path - including no-ops and unsets on an existing
    /// dialog - first revalidates the bound global after pumping, so a
    /// removed or dead binding refuses instead of faking acceptance on
    /// a stale proxy.
    pub fn set_modal(&mut self, window: &Window, id: &str, modal: bool) -> Result<(), ModalError> {
        self.pump();
        if self.guest.is_none() {
            return Err(ModalError::UnsupportedPlatform);
        }
        if self.state.wm_dialog.is_none() {
            return Err(ModalError::NoGlobal);
        }
        if let Some(entry) = self.dialogs.get(id)
            && !entry.dialog.is_alive()
        {
            self.dialogs.remove(id);
            return Err(ModalError::NoGlobal);
        }
        let existing = self.dialogs.get(id).map(|entry| entry.modal);
        match modal_action(existing, modal) {
            // Already in the requested state (or nothing to unset):
            // no request is sent and no dialog object is created. The
            // platform/global validation above still applies.
            ModalAction::Noop => Ok(()),
            ModalAction::SetModal | ModalAction::UnsetModal => {
                {
                    let entry = self
                        .dialogs
                        .get_mut(id)
                        .expect("action from existing entry");
                    if modal {
                        entry.dialog.set_modal();
                    } else {
                        entry.dialog.unset_modal();
                    }
                    entry.modal = modal;
                }
                self.flush();
                Ok(())
            }
            ModalAction::CreateAndSetModal => {
                let manager = self.state.wm_dialog.as_ref().expect("checked above");
                let toplevel = self.guest_toplevel(window)?;
                let guest = self.guest.as_ref().expect("checked above");
                let queue_handle = guest.queue.handle();
                let dialog = manager.get_xdg_dialog(&toplevel, &queue_handle, ());
                // Creation failure surfaces as an inert proxy; refusing
                // is honest, storing it would fake acceptance.
                if !dialog.is_alive() {
                    return Err(ModalError::NoGlobal);
                }
                dialog.set_modal();
                self.dialogs.insert(
                    id.to_string(),
                    DialogEntry {
                        dialog,
                        modal: true,
                    },
                );
                self.flush();
                Ok(())
            }
        }
    }

    /// Destroy one window's dialog object, if any. The caller invokes
    /// this before dropping/removing the window itself.
    pub fn destroy_window(&mut self, id: &str) {
        if let Some(entry) = self.dialogs.remove(id) {
            entry.dialog.destroy();
            self.flush();
        }
    }

    fn destroy_all(&mut self) {
        if self.dialogs.is_empty() {
            return;
        }
        for (_id, entry) in std::mem::take(&mut self.dialogs) {
            entry.dialog.destroy();
        }
        self.flush();
    }

    /// Best-effort flush of queued requests. winit flushes the shared
    /// display on its own dispatch cycle regardless, so a flush error
    /// here only delays delivery; it never fakes a protocol failure.
    fn flush(&self) {
        if let Some(guest) = &self.guest {
            let _ = guest.connection.flush();
        }
    }
}

impl Default for ModalDialogs {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ModalDialogs {
    /// Last line of teardown ordering: any dialog still registered when
    /// the manager is dropped (app teardown) is destroyed now, while the
    /// windows it annotates are still alive in their map and the guest
    /// display handle still keeps `wl_display` alive.
    fn drop(&mut self) {
        self.destroy_all();
    }
}
