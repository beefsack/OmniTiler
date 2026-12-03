#![forbid(unsafe_code)]
//! Host-neutral Linux world broker and planner D-Bus service.
//!
//! The trusted compositor owner name is selected once at service startup
//! ([`host`]) and is never accepted from a caller. World and intent calls use
//! the fail-closed same-UID check in [`planner_service`] via
//! `GetConnectionUnixUser`; compositor-only methods additionally require the
//! current selected-compositor owner. KDE gesture normalization is confined
//! to `host::kde` and is entered only when that host is selected.
pub mod host;
pub mod planner_service;
pub mod world_broker;
pub mod world_service;

pub(crate) mod float_intent_store;
pub(crate) mod native_preimage_store;

#[cfg(test)]
mod test_private_bus;
