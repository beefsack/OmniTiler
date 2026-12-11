#![forbid(unsafe_code)]
//! Shipping Linux binary surface. The host-neutral broker, planner service,
//! intent/preimage stores, and gesture transport live in the sibling
//! `tiler-broker` crate; the tray and its D-Bus endpoint stay here.
pub mod diagnostics;
pub mod kwinrc;
pub mod tray;
pub mod tray_endpoint;

#[cfg(test)]
mod test_private_bus;
