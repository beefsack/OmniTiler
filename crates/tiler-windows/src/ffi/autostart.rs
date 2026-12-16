//! Raw HKCU Run-key registry calls for autostart (no policy classification).
//!
//! Every `Reg*` call lives here; buffers are allocated here and returned
//! as owned values. The safe caller ([`crate::autostart`]) owns quoting,
//! drift classification, and planning.
//!
//! Writes are recheck-then-write under one open key handle — opens,
//! reads, then sets/deletes. That is NOT an atomic compare-and-set and
//! NOT a registry transaction: the current value is re-read and must
//! equal the caller's snapshot exactly before any set/delete, which
//! refuses raced or drifted entries observed at recheck time, but a
//! concurrent writer to the same value can still interleave between
//! the recheck and the write itself; nothing here serializes against
//! other processes (the Settings singleton covers Settings windows
//! only). Only the one named value is ever written or deleted; no
//! other value in the key is touched. The Run subkey itself is created
//! only when the plan observed `MissingKey` on an explicit enable, and
//! only when creation reports `REG_CREATED_NEW_KEY` (see
//! [`recheck_and_write_run_value`]).

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::HKEY;

/// Upper bound on a stored Run payload this seam will materialize. Real
/// owned commands are a single exe path; anything larger reports
/// `Unreadable`, which the safe layer refuses to write over.
const MAX_DATA_BYTES: u32 = 65_536;
/// `ERROR_MORE_DATA` numeric, reported for over-cap payloads.
const ERROR_MORE_DATA_CODE: u32 = 234;

/// Raw snapshot of the named Run value: absent markers plus the exact
/// reported type and byte payload (trailing NUL included) for the safe
/// classifier and the pre-write recheck equality check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawRunValue {
    MissingKey,
    MissingValue,
    Value { reg_type: u32, data: Vec<u8> },
    Unreadable(u32),
}

/// Outcome of one recheck-then-write attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawWriteOutcome {
    Applied,
    /// Stored content no longer equals the expected snapshot; no write.
    Stale,
    Failed(u32),
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Read the named value from an already-open key (two-pass query so the
/// reported type and exact byte count win over any fixed buffer). Always
/// bounded by [`MAX_DATA_BYTES`].
fn read_from_open_key(key: HKEY, value_w: &[u16]) -> RawRunValue {
    use windows_sys::Win32::System::Registry::RegQueryValueExW;
    let mut kind: u32 = 0;
    let mut size: u32 = 0;
    let probed = unsafe {
        RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if probed == ERROR_FILE_NOT_FOUND || probed == ERROR_PATH_NOT_FOUND {
        return RawRunValue::MissingValue;
    }
    if probed != ERROR_SUCCESS {
        return RawRunValue::Unreadable(probed);
    }
    if size > MAX_DATA_BYTES {
        return RawRunValue::Unreadable(ERROR_MORE_DATA_CODE);
    }
    let mut data = vec![0u8; size as usize];
    let mut read_size = size;
    let mut read_kind: u32 = 0;
    let queried = unsafe {
        RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut read_kind,
            data.as_mut_ptr(),
            &mut read_size,
        )
    };
    if queried == ERROR_FILE_NOT_FOUND || queried == ERROR_PATH_NOT_FOUND {
        return RawRunValue::MissingValue;
    }
    if queried != ERROR_SUCCESS {
        return RawRunValue::Unreadable(queried);
    }
    data.truncate((read_size as usize).min(data.len()));
    RawRunValue::Value {
        reg_type: read_kind,
        data,
    }
}

/// Read-only snapshot of one Run value. Always closes the key. A missing
/// key reads `MissingKey`; a missing value reads `MissingValue`.
pub fn read_run_value(subkey: &str, value: &str) -> RawRunValue {
    use windows_sys::Win32::System::Registry::{KEY_READ, RegCloseKey, RegOpenKeyExW};
    let subkey_w = wide(subkey);
    let value_w = wide(value);
    let mut key: HKEY = std::ptr::null_mut();
    let opened = unsafe {
        RegOpenKeyExW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_READ,
            &mut key,
        )
    };
    if opened == ERROR_FILE_NOT_FOUND || opened == ERROR_PATH_NOT_FOUND {
        return RawRunValue::MissingKey;
    }
    if opened != ERROR_SUCCESS {
        return RawRunValue::Unreadable(opened);
    }
    let read = read_from_open_key(key, &value_w);
    unsafe {
        RegCloseKey(key);
    }
    read
}

/// What to do when the Run key cannot be opened because it is absent.
/// Pure decision over the plan snapshot, unit-tested below without any
/// registry access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissingKeyDecision {
    /// Plan observed `MissingKey` and this is an explicit enable: create.
    Create,
    /// Plan observed `MissingKey` and this is a delete: already absent.
    AlreadyApplied,
    /// Anything else: this call must not create the key or claim success.
    Stale,
}

fn decide_missing_key(expected: &RawRunValue, replacement: Option<&[u8]>) -> MissingKeyDecision {
    match replacement {
        Some(_) if matches!(expected, RawRunValue::MissingKey) => MissingKeyDecision::Create,
        Some(_) => MissingKeyDecision::Stale,
        None if matches!(expected, RawRunValue::MissingKey) => MissingKeyDecision::AlreadyApplied,
        None => MissingKeyDecision::Stale,
    }
}

/// Whether re-read content still permits the write. A key this call
/// actually created (`REG_CREATED_NEW_KEY`) must still carry no value;
/// an opened-existing key — including one created by a racing writer
/// between our failed open and our create attempt, reported as
/// `REG_OPENED_EXISTING_KEY` — is an ordinary existing key and must
/// match the plan snapshot exactly, so a raced key's `MissingValue`
/// never masquerades as the plan's `MissingKey` preimage. Pure;
/// unit-tested below.
fn recheck_allows_write(
    created_new_key: bool,
    current: &RawRunValue,
    expected: &RawRunValue,
) -> bool {
    if created_new_key {
        matches!(current, RawRunValue::MissingValue)
    } else {
        current == expected
    }
}

/// Recheck-then-write one Run value under a single open key (not atomic;
/// see the module docs): re-read, refuse (`Stale`, zero writes) unless
/// the recheck permits the write, then set `REG_SZ` to `replacement` or
/// delete the value when `replacement` is `None`. The Run key is
/// created only when the plan observed `MissingKey` on an explicit
/// enable ([`decide_missing_key`]); if creation instead reports the
/// key already existed, the raced key is treated as an ordinary
/// existing key and the recheck refuses it. Always closes the key.
pub fn recheck_and_write_run_value(
    subkey: &str,
    value: &str,
    expected: &RawRunValue,
    replacement: Option<&[u8]>,
) -> RawWriteOutcome {
    use windows_sys::Win32::System::Registry::{
        KEY_QUERY_VALUE, KEY_SET_VALUE, REG_CREATED_NEW_KEY, REG_OPTION_NON_VOLATILE, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    };
    let subkey_w = wide(subkey);
    let value_w = wide(value);
    let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
    let mut key: HKEY = std::ptr::null_mut();
    let mut created_new_key = false;
    let opened = unsafe {
        RegOpenKeyExW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            access,
            &mut key,
        )
    };
    if opened == ERROR_FILE_NOT_FOUND || opened == ERROR_PATH_NOT_FOUND {
        // Creation is gated on the plan snapshot via decide_missing_key:
        // only an explicit enable whose plan observed MissingKey may
        // create the key. A delete from a missing key is already
        // applied only for that same snapshot; every other snapshot
        // refuses stale instead of creating anything.
        match decide_missing_key(expected, replacement) {
            MissingKeyDecision::AlreadyApplied => return RawWriteOutcome::Applied,
            MissingKeyDecision::Stale => return RawWriteOutcome::Stale,
            MissingKeyDecision::Create => {}
        }
        let mut disposition: u32 = 0;
        let created_code = unsafe {
            RegCreateKeyExW(
                windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                std::ptr::null(),
                &mut key,
                &mut disposition,
            )
        };
        if created_code != ERROR_SUCCESS {
            return RawWriteOutcome::Failed(created_code);
        }
        // Only a genuinely new key counts as created. REG_OPENED_EXISTING_KEY
        // means a racing writer created it first: leave created_new_key
        // false so the recheck treats it as an ordinary existing key and
        // refuses the MissingKey snapshot instead of writing into the
        // raced key.
        created_new_key = disposition == REG_CREATED_NEW_KEY;
    } else if opened != ERROR_SUCCESS {
        return RawWriteOutcome::Failed(opened);
    }
    let outcome = (|| {
        let current = read_from_open_key(key, &value_w);
        if let RawRunValue::Unreadable(code) = current {
            return RawWriteOutcome::Failed(code);
        }
        if !recheck_allows_write(created_new_key, &current, expected) {
            return RawWriteOutcome::Stale;
        }
        match replacement {
            Some(data) => {
                let written = unsafe {
                    RegSetValueExW(
                        key,
                        value_w.as_ptr(),
                        0,
                        REG_SZ,
                        data.as_ptr(),
                        u32::try_from(data.len()).unwrap_or(u32::MAX),
                    )
                };
                if written == ERROR_SUCCESS {
                    RawWriteOutcome::Applied
                } else {
                    RawWriteOutcome::Failed(written)
                }
            }
            None => {
                let deleted = unsafe { RegDeleteValueW(key, value_w.as_ptr()) };
                if deleted == ERROR_SUCCESS || deleted == ERROR_FILE_NOT_FOUND {
                    RawWriteOutcome::Applied
                } else {
                    RawWriteOutcome::Failed(deleted)
                }
            }
        }
    })();
    unsafe {
        RegCloseKey(key);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::{MissingKeyDecision, RawRunValue, decide_missing_key, recheck_allows_write};

    fn value() -> RawRunValue {
        RawRunValue::Value {
            reg_type: 1,
            data: vec![0x22, 0],
        }
    }

    #[test]
    fn missing_key_creation_requires_missing_key_plan_on_enable() {
        let payload = [0x22u8, 0];
        let set = Some(payload.as_slice());
        let delete = None;
        // Explicit enable planned against a missing key: create.
        assert_eq!(
            decide_missing_key(&RawRunValue::MissingKey, set),
            MissingKeyDecision::Create
        );
        // Delete planned against a missing key: already applied, and
        // creation is never attempted for a delete.
        assert_eq!(
            decide_missing_key(&RawRunValue::MissingKey, delete),
            MissingKeyDecision::AlreadyApplied
        );
        // Any other plan snapshot must not create the key: MissingValue
        // means the plan saw the key exist, so an enable there is stale.
        assert_eq!(
            decide_missing_key(&RawRunValue::MissingValue, set),
            MissingKeyDecision::Stale
        );
        assert_eq!(
            decide_missing_key(&RawRunValue::MissingValue, delete),
            MissingKeyDecision::Stale
        );
        assert_eq!(decide_missing_key(&value(), set), MissingKeyDecision::Stale);
        assert_eq!(
            decide_missing_key(&value(), delete),
            MissingKeyDecision::Stale
        );
    }

    #[test]
    fn recheck_created_key_vs_raced_existing_key() {
        // Genuinely created by this call: an empty key permits the write.
        assert!(recheck_allows_write(
            true,
            &RawRunValue::MissingValue,
            &RawRunValue::MissingKey,
        ));
        // A value raced into the just-created key still refuses.
        assert!(!recheck_allows_write(
            true,
            &value(),
            &RawRunValue::MissingKey
        ));
        // Raced external creation (REG_OPENED_EXISTING_KEY): the key now
        // exists with no value, but that MissingValue is NOT the plan's
        // MissingKey preimage — the write must refuse (stale).
        assert!(!recheck_allows_write(
            false,
            &RawRunValue::MissingValue,
            &RawRunValue::MissingKey,
        ));
        // Ordinary existing-key rechecks still require exact equality.
        assert!(recheck_allows_write(false, &value(), &value()));
        assert!(!recheck_allows_write(
            false,
            &RawRunValue::MissingValue,
            &value()
        ));
        assert!(!recheck_allows_write(
            false,
            &RawRunValue::MissingKey,
            &RawRunValue::MissingValue,
        ));
    }
}
