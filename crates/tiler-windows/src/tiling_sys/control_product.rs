#![forbid(unsafe_code)]

use std::os::windows::io::OwnedHandle;
use std::sync::Arc;

use tiler_log::Level;
use tiler_settings::daemon_control::{ControlReplyV1, ControlRequestV1, DaemonControlError};
use tiler_settings::diagnostics::ActiveLogLevel;

use super::TileLoop;
use super::control_capture::ControlCaptureHandler;
use super::control_owner::{ControlOwner, ControlOwnerCallbacks};
use super::control_status::{health_snapshot, keyboard_armed};
use crate::gaming::GamingMonitor;
use crate::owner_log::OwnerLog;
use crate::storage::LedgerStore;

pub(super) struct ProductControl {
    capture: Arc<ControlCaptureHandler>,
    mailbox: ControlOwner,
}

impl ProductControl {
    pub(super) fn bind(log: &OwnerLog) -> std::io::Result<Self> {
        let capture = Arc::new(ControlCaptureHandler::new()?);
        let disconnect = capture.clone();
        let published = capture.clone();
        let log = log.clone();
        let callbacks = ControlOwnerCallbacks {
            on_disconnect: Some(Arc::new(move |peer| disconnect.on_disconnect(peer))),
            on_capture_published: Some(Arc::new(move |peer, lease| {
                published.on_capture_published(peer, lease);
            })),
            on_connection_capacity: Some(Arc::new(move || {
                log.append_routine_json(&serde_json::json!({
                    "event": "control-pipe",
                    "outcome": "connection-capacity",
                }));
            })),
        };
        match ControlOwner::bind(callbacks) {
            Ok(mailbox) => Ok(Self { capture, mailbox }),
            Err(error) => {
                capture.shutdown_and_join();
                Err(error)
            }
        }
    }

    pub(super) fn wake(&self) -> &OwnedHandle {
        self.mailbox.wake()
    }

    pub(super) fn retire_capture(&self) {
        self.capture.retire_capture();
    }

    pub(super) fn service(
        &self,
        state: &TileLoop,
        store: &LedgerStore,
        gaming: Option<&GamingMonitor>,
    ) {
        self.mailbox.handle_pending(|request| {
            let result = match &request.operation {
                ControlRequestV1::GetHealthSnapshot => {
                    let level = if state.log_path.level() == Level::Debug {
                        ActiveLogLevel::Debug
                    } else {
                        ActiveLogLevel::Info
                    };
                    health_snapshot(state, store, gaming, level)
                        .map(|health| ControlReplyV1::GetHealthSnapshot { health })
                }
                // The mailbox event drives a full owner turn, including the
                // existing last-good settings poll. The payload is a nudge,
                // never authority for a revision or a source of settings.
                ControlRequestV1::NotifySettingsChanged { .. } => {
                    Ok(ControlReplyV1::NotifySettingsChanged)
                }
                ControlRequestV1::SetLogLevel { level } => {
                    state.log_path.set_level(match level {
                        ActiveLogLevel::Info => Level::Info,
                        ActiveLogLevel::Debug => Level::Debug,
                    });
                    Ok(ControlReplyV1::SetLogLevel { level: *level })
                }
                ControlRequestV1::GetSanitizedWorldSummary => {
                    Ok(ControlReplyV1::GetSanitizedWorldSummary {
                        summary: super::control_summary::world_summary(state),
                    })
                }
                ControlRequestV1::BeginCapturePause { .. } if !keyboard_armed(state) => {
                    Err(DaemonControlError::Unavailable)
                }
                ControlRequestV1::BeginCapturePause { .. }
                | ControlRequestV1::RenewCapturePause { .. }
                | ControlRequestV1::EndCapturePause { .. } => self
                    .capture
                    .handle_request(&request.operation, &request.peer),
                ControlRequestV1::RestoreShortcutPreimage => {
                    Err(DaemonControlError::UnsupportedOperation)
                }
            };
            request.respond(result);
        });
    }

    pub(super) fn shutdown(self) {
        // Fail open first. Pipe stop unblocks any outstanding write, and the
        // mailbox drops queued responders before joining dispatch threads.
        self.capture.retire_all();
        self.mailbox.shutdown();
        self.capture.shutdown_and_join();
    }
}
