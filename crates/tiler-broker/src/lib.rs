#![forbid(unsafe_code)]
//! Host-neutral Linux world broker and planner D-Bus service.
//!
//! The trusted compositor owner name is selected once at service startup
//! ([`host`]) and is never accepted from a caller. The planner authorizes
//! same-UID callers through the session bus and restricts compositor-only
//! methods to the current selected owner. An ordered `NameOwnerChanged`
//! observer on the serving connection invalidates cached credentials.
//! KDE gesture normalization runs only when the KDE host is selected.
pub mod host;
pub mod planner_service;
pub mod world_broker;
pub mod world_service;

pub(crate) mod broker_log;
pub(crate) mod float_intent_store;
pub(crate) mod health;
pub(crate) mod native_preimage_store;
pub(crate) mod serving_auth;

#[cfg(test)]
mod test_private_bus;
