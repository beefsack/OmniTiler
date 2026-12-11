//! The transport-neutral daemon control client trait.

use super::*;

/// Shared control client over the eight logical operations.
///
/// Implementations are transport adapters: Linux maps onto the named
/// `Planner1` D-Bus methods (where `notify_settings_changed` reports
/// [`DaemonControlError::UnsupportedOperation`] and recorded keys are
/// delivered directly, never relayed); Windows/macOS speak the JSON-lines
/// codec in this module. Relayed recorded-key events arrive out of band
/// from these request/reply calls and are correlated by
/// [`validate_event_for_lease`].
pub trait DaemonControlClient: Send + Sync {
    fn get_health_snapshot(&self) -> Result<DaemonHealthSnapshot, DaemonControlError>;
    fn notify_settings_changed(&self, revision: u64) -> Result<(), DaemonControlError>;
    fn begin_capture_pause(
        &self,
        client_pid: u32,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<CapturePauseMode, DaemonControlError>;
    fn renew_capture_pause(
        &self,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<(), DaemonControlError>;
    fn end_capture_pause(&self, lease_id: NonZeroU64) -> Result<(), DaemonControlError>;
    fn set_log_level(&self, level: ActiveLogLevel) -> Result<ActiveLogLevel, DaemonControlError>;
    /// The same v1 sanitized JSON text the Linux D-Bus method returns.
    fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError>;
    /// GNOME only; preserving later user edits is not an error.
    fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_control::test_support::*;

    #[test]
    fn trait_is_usable_as_dyn_client() {
        struct Stub;
        impl DaemonControlClient for Stub {
            fn get_health_snapshot(&self) -> Result<DaemonHealthSnapshot, DaemonControlError> {
                Ok(sample_health())
            }
            fn notify_settings_changed(&self, _revision: u64) -> Result<(), DaemonControlError> {
                Err(DaemonControlError::UnsupportedOperation)
            }
            fn begin_capture_pause(
                &self,
                _client_pid: u32,
                _lease_id: NonZeroU64,
                ttl_ms: u32,
            ) -> Result<CapturePauseMode, DaemonControlError> {
                validate_capture_pause_ttl(ttl_ms)?;
                Ok(CapturePauseMode::Relayed)
            }
            fn renew_capture_pause(
                &self,
                _lease_id: NonZeroU64,
                ttl_ms: u32,
            ) -> Result<(), DaemonControlError> {
                validate_capture_pause_ttl(ttl_ms)
            }
            fn end_capture_pause(&self, _lease_id: NonZeroU64) -> Result<(), DaemonControlError> {
                Ok(())
            }
            fn set_log_level(
                &self,
                level: ActiveLogLevel,
            ) -> Result<ActiveLogLevel, DaemonControlError> {
                Ok(level)
            }
            fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError> {
                Ok("{}".to_string())
            }
            fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError> {
                Err(DaemonControlError::UnsupportedOperation)
            }
        }
        let client: Box<dyn DaemonControlClient> = Box::new(Stub);
        assert_eq!(
            client
                .begin_capture_pause(1, nz64(7), 5_000)
                .expect("stub begin"),
            CapturePauseMode::Relayed
        );
        assert_eq!(
            client.begin_capture_pause(1, nz64(7), 0),
            Err(DaemonControlError::InvalidArgument)
        );
        assert_eq!(
            client.notify_settings_changed(1),
            Err(DaemonControlError::UnsupportedOperation)
        );
    }
}
