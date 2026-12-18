#![forbid(unsafe_code)]
use super::*;

// One packed, lifetime-bound intent slot on the window.
//
// Both canonical `v:1` intent choices (`float: Option<bool>` and
// `sticky_prior: Option<bool>`, all nine semantic states) move in one native
// mutation, and the value binds to the exact live window lifetime (PID plus
// the FNV-1a hash over the process creation and member tag) so a recycled
// HWND or a same-process reuse can never read a foreign value as its own.
// The retired per-lane `OmniTiler.Sticky.v1` / `.FloatIntent.v1` /
// `.TileOverride.v1` properties are never read (D1): pre-upgrade residue can
// neither resurrect intent nor shadow this slot.
//
// Layout of the encoded value (stored as `encoded + 1`, so a stored zero is
// never valid):
// - bits 0-1: sticky prior code (0 none, 1 prior false, 2 prior true, 3 invalid)
// - bits 2-3: float code (0 none, 1 float true/explicit float, 2 float false/tile override, 3 invalid)
// - bits 4-7: reserved, must read zero
// - bits 8-39: window PID (32 bits)
// - bits 40-63: low 24 bits of FNV-1a over `process_creation` then the tag
pub(crate) const INTENT_SLOT_PROP: &str = "OmniTiler.IntentSlot.v2";
pub(super) const INTENT_STICKY_MASK: u64 = 0b11;
pub(super) const INTENT_FLOAT_SHIFT: u32 = 2;
pub(super) const INTENT_FLOAT_MASK: u64 = 0b11 << INTENT_FLOAT_SHIFT;
pub(super) const INTENT_RESERVED_MASK: u64 = 0xf0;
pub(super) const INTENT_PID_SHIFT: u32 = 8;
pub(super) const INTENT_PID_MASK: u64 = 0xffff_ffff << INTENT_PID_SHIFT;
pub(super) const INTENT_HASH_SHIFT: u32 = 40;
pub(super) const INTENT_HASH_MASK: u64 = 0x00ff_ffff << INTENT_HASH_SHIFT;

/// 32-bit FNV-1a over `process_creation` bytes followed by the tag bytes,
/// truncated to the low 24 bits. Deliberately dependency-free: the hash is
/// only a lifetime discriminator, never a security boundary.
pub(super) fn intent_slot_hash(process_creation: &str, tag: &str) -> u32 {
    const OFFSET: u32 = 0x811c_9dc5;
    const PRIME: u32 = 0x0100_0193;
    let mut hash = OFFSET;
    for byte in process_creation.as_bytes().iter().chain(tag.as_bytes()) {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash & 0x00ff_ffff
}

fn intent_storage_empty(storage: &IntentStorage) -> bool {
    storage.sticky_prior.is_none() && storage.float.is_none()
}

/// Pack one three-valued intent choice into its two-bit code.
const fn intent_option_code(value: Option<bool>) -> u64 {
    match value {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

/// Unpack one two-bit intent code. `None` for the invalid code `3`.
const fn intent_option_from_code(code: u64) -> Option<Option<bool>> {
    match code {
        0 => Some(None),
        1 => Some(Some(false)),
        2 => Some(Some(true)),
        _ => None,
    }
}

/// Baseline `.v2` float lane: bit 2 is the explicit float intent and bit 3
/// is the explicit tile override. Same live slot name, so the established
/// bit patterns must keep their original meaning.
const fn intent_float_code(value: Option<bool>) -> u64 {
    match value {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    }
}

const fn intent_float_from_code(code: u64) -> Option<Option<bool>> {
    match code {
        0 => Some(None),
        1 => Some(Some(true)),
        2 => Some(Some(false)),
        _ => None,
    }
}

/// Encode one storage value into the packed slot's *stored* value
/// (`encoded + 1`). `None` only on the representational overflow no valid
/// bit pattern can reach; callers fail closed instead of wrapping.
pub(crate) fn encode_intent_slot(
    storage: &IntentStorage,
    pid: u32,
    process_creation: &str,
    tag: &str,
) -> Option<usize> {
    let mut encoded = intent_option_code(storage.sticky_prior);
    encoded |= intent_float_code(storage.float) << INTENT_FLOAT_SHIFT;
    encoded |= u64::from(pid) << INTENT_PID_SHIFT;
    encoded |= u64::from(intent_slot_hash(process_creation, tag)) << INTENT_HASH_SHIFT;
    // A stored zero is never a valid slot, so every encoding adds one.
    usize::try_from(encoded.checked_add(1)?).ok()
}

/// Decode one stored slot value for the live lifetime. `None` covers every
/// corrupt or foreign-lifetime shape: stored zero, an invalid sticky or
/// float code, a stray reserved bit, a different PID, or a different
/// creation/tag hash. Callers read that as unreadable, never as absent.
pub(crate) fn decode_intent_slot(
    stored: usize,
    pid: u32,
    process_creation: &str,
    tag: &str,
) -> Option<IntentStorage> {
    let encoded = u64::try_from(stored).ok()?.checked_sub(1)?;
    if encoded & INTENT_RESERVED_MASK != 0 {
        return None;
    }
    let sticky_prior = intent_option_from_code(encoded & INTENT_STICKY_MASK)?;
    let float = intent_float_from_code((encoded & INTENT_FLOAT_MASK) >> INTENT_FLOAT_SHIFT)?;
    if encoded & INTENT_PID_MASK != u64::from(pid) << INTENT_PID_SHIFT {
        return None;
    }
    if encoded & INTENT_HASH_MASK
        != u64::from(intent_slot_hash(process_creation, tag)) << INTENT_HASH_SHIFT
    {
        return None;
    }
    Some(IntentStorage {
        sticky_prior,
        float,
    })
}

/// Resolve the exact live lifetime the packed slot binds to: the window's
/// live PID, that process's creation stamp, and the live member tag. Any
/// unverifiable read returns `None`; a slot that cannot be bound to a live
/// lifetime is never trusted.
fn intent_slot_identity(hwnd: u64) -> Option<(u32, String, String)> {
    if !crate::ffi::is_window(hwnd) {
        return None;
    }
    let pid = crate::ffi::window_pid(hwnd);
    if pid == 0 {
        return None;
    }
    let held = HeldProcess::open(pid).ok()?;
    let identity = held.identity().ok()?;
    if identity.pid != pid {
        return None;
    }
    let tag = read_member_tag(hwnd).filter(|tag| !tag.is_empty())?;
    Some((pid, identity.process_creation, tag))
}

/// Open the caller's expected lifetime and keep that process alive while the
/// caller touches the window property: the HWND must be live, its live PID
/// must equal `key.pid`, the held process must report `key.creation`, and the
/// live member tag must equal `tag` (nonempty). Every mismatch fails closed.
fn verified_slot_lifetime(key: &crate::native_guards::WindowKey, tag: &str) -> Option<HeldProcess> {
    let _cost_span =
        crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::IntentProcess);
    if tag.is_empty() || !crate::ffi::is_window(key.hwnd) {
        return None;
    }
    let pid = crate::ffi::window_pid(key.hwnd);
    if pid == 0 || pid != key.pid {
        return None;
    }
    let held = HeldProcess::open(pid).ok()?;
    let identity = held.identity().ok()?;
    if identity.pid != pid
        || identity.process_creation != key.creation
        || read_member_tag(key.hwnd).as_deref() != Some(tag)
    {
        return None;
    }
    Some(held)
}

/// Re-run the exact lifetime proof after the property access: the held
/// process pins the creation stamp, and the live HWND must still resolve to
/// `key.pid` and carry the same member tag. A window that died or was
/// recycled mid-access fails closed with no value trusted.
fn slot_lifetime_still_live(
    key: &crate::native_guards::WindowKey,
    tag: &str,
    held: &HeldProcess,
) -> bool {
    held.identity()
        .is_ok_and(|identity| identity.pid == key.pid && identity.process_creation == key.creation)
        && crate::ffi::is_window(key.hwnd)
        && crate::ffi::window_pid(key.hwnd) == key.pid
        && read_member_tag(key.hwnd).as_deref() == Some(tag)
}

/// Read the packed slot: `None` when the property is present but
/// unverifiable (corrupt value, or bound to a different lifetime), never as
/// absent. `Some(None)` is the canonical no-intent state (property absent),
/// and `Some(Some(storage))` is a value proven against the live lifetime.
/// Registered test fakes read their scripted per-lane marker tables.
pub(crate) fn read_intent_slot(hwnd: u64) -> Option<Option<IntentStorage>> {
    #[cfg(test)]
    if fake::marker_active(hwnd) {
        return fake_read_intent_slot(hwnd);
    }
    if !crate::ffi::is_window(hwnd) {
        // Properties die with the window: nothing can be present to trust.
        return Some(None);
    }
    let Some(stored) = crate::ffi::get_prop(hwnd, INTENT_SLOT_PROP) else {
        return Some(None);
    };
    // The identity proof runs after the property read: a value fetched from a
    // window that dies before the proof can only decode against the live
    // lifetime, and a recycled window never carries the old tag.
    let (pid, creation, tag) = intent_slot_identity(hwnd)?;
    decode_intent_slot(stored, pid, &creation, &tag).map(Some)
}

/// Read the packed slot only for the caller's exact expected lifetime.
/// `None` covers every stale, recycled, unreadable, or foreign shape
/// (including an unverifiable window or process); `Some(None)` is the
/// verified empty slot and `Some(Some(storage))` the verified value. The
/// process is held and the identity/tag proof runs on both sides of the
/// property read.
pub(crate) fn read_intent_slot_for(
    key: &crate::native_guards::WindowKey,
    tag: &str,
) -> Option<Option<IntentStorage>> {
    let _cost_span =
        crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::IntentProof);
    let held = verified_slot_lifetime(key, tag)?;
    let stored = crate::ffi::get_prop(key.hwnd, INTENT_SLOT_PROP);
    if !slot_lifetime_still_live(key, tag, &held) {
        return None;
    }
    match stored {
        None => Some(None),
        Some(stored) => decode_intent_slot(stored, key.pid, &key.creation, tag).map(Some),
    }
}

/// Commit one whole packed storage value with exactly one slot mutation.
///
/// Empty storage removes the packed slot, so the removal is the single
/// atomic commit and the old value stays readable if it fails. Non-empty
/// storage performs one `set` and proves the readback. Split from the native
/// calls so the transition order is testable with scripted effects.
pub(super) fn commit_intent_slot(
    storage: IntentStorage,
    identity: (u32, &str, &str),
    set: impl FnOnce(usize) -> bool,
    remove: impl FnOnce(),
    read: impl FnOnce() -> Option<Option<IntentStorage>>,
) -> std::result::Result<(), ()> {
    let (pid, process_creation, tag) = identity;
    if intent_storage_empty(&storage) {
        remove();
        return match read() {
            Some(None) => Ok(()),
            _ => Err(()),
        };
    }
    let stored = encode_intent_slot(&storage, pid, process_creation, tag).ok_or(())?;
    if !set(stored) {
        return Err(());
    }
    match read() {
        Some(Some(back)) if back == storage => Ok(()),
        _ => Err(()),
    }
}

/// Write one whole intent storage into the packed lifetime-bound slot and
/// prove the readback. One slot mutation runs per transition: one `SetProp`
/// for non-empty storage, or one `RemoveProp` for the canonical empty state.
/// Registered test fakes write their scripted per-lane marker tables.
pub(crate) fn write_intent_slot(hwnd: u64, storage: IntentStorage) -> std::result::Result<(), ()> {
    #[cfg(test)]
    if fake::marker_active(hwnd) {
        return fake_write_intent_slot(hwnd, storage);
    }
    let Some((pid, creation, tag)) = intent_slot_identity(hwnd) else {
        return Err(());
    };
    commit_intent_slot(
        storage,
        (pid, &creation, &tag),
        |stored| crate::ffi::set_prop(hwnd, INTENT_SLOT_PROP, stored),
        || crate::ffi::remove_prop(hwnd, INTENT_SLOT_PROP),
        || read_intent_slot(hwnd),
    )
}

/// Write the packed slot only for the caller's exact expected lifetime and
/// prove the readback. The process is held across the whole mutation so a
/// process exit mid-write recycles the HWND and the readback proof fails;
/// every stale, recycled, foreign, or unverifiable target fails closed with
/// no trusted success.
pub(crate) fn write_intent_slot_for(
    key: &crate::native_guards::WindowKey,
    tag: &str,
    storage: IntentStorage,
) -> std::result::Result<(), ()> {
    let held = verified_slot_lifetime(key, tag).ok_or(())?;
    let result = commit_intent_slot(
        storage,
        (key.pid, &key.creation, tag),
        |stored| crate::ffi::set_prop(key.hwnd, INTENT_SLOT_PROP, stored),
        || crate::ffi::remove_prop(key.hwnd, INTENT_SLOT_PROP),
        || read_intent_slot_for(key, tag),
    );
    drop(held);
    result
}

/// Canonical intent read for integration proofs: the window's own live
/// lifetime resolves the packed slot. `None` is an unverifiable (corrupt,
/// foreign-lifetime, or unreadable) slot; `Some((None, None))` is the
/// verified empty slot. Returns `(float, sticky_prior)` in canonical `v:1`
/// order.
pub fn read_window_intent(hwnd_u64: u64) -> Option<(Option<bool>, Option<bool>)> {
    read_intent_slot(hwnd_u64).map(|slot| {
        slot.map_or((None, None), |storage| {
            (storage.float, storage.sticky_prior)
        })
    })
}

/// Canonical intent write for integration proofs: binds both canonical lanes
/// to the window's own live lifetime (PID, process creation, member tag) and
/// proves the readback. Fails closed when the window, its identity, or its
/// member tag cannot be verified.
pub fn write_window_intent(
    hwnd_u64: u64,
    float: Option<bool>,
    sticky_prior: Option<bool>,
) -> Result<()> {
    write_intent_slot(
        hwnd_u64,
        IntentStorage {
            float,
            sticky_prior,
        },
    )
    .map_err(|()| err("error: intent slot write failed"))
}

/// Reconstruct canonical storage from the scripted per-lane marker tables.
/// The fake lane stands in for the window property table, so the same
/// three-valued mapping as the packed slot applies: float `Some(true)` is the
/// float-intent marker, float `Some(false)` the tile-override marker, and a
/// conflicting or corrupt present value is unreadable (`None`), never absent.
#[cfg(test)]
fn fake_read_intent_slot(hwnd: u64) -> Option<Option<IntentStorage>> {
    let sticky_prior = match fake::peek_sticky_mark(hwnd)? {
        None => None,
        Some(value) => Some(crate::tiling::parse_sticky_marker(value)?),
    };
    let float = match (
        fake::peek_float_mark(hwnd).flatten(),
        fake::peek_tile_mark(hwnd).flatten(),
    ) {
        (None, None) => None,
        (Some(value), None) => {
            Some(crate::tiling::parse_float_intent_marker(value).map(|()| true)?)
        }
        (None, Some(value)) => {
            Some(crate::tiling::parse_tile_override_marker(value).map(|()| false)?)
        }
        (Some(_), Some(_)) => return None,
    };
    let storage = IntentStorage {
        sticky_prior,
        float,
    };
    Some(if intent_storage_empty(&storage) {
        None
    } else {
        Some(storage)
    })
}

/// Test-only packed-slot write over the scripted marker tables: a synthetic
/// HWND has no real lifetime to bind, so the fake lane applies both lanes to
/// the same tables [`fake_read_intent_slot`] (and therefore the peeks) reads,
/// then proves the readback against those values. Production semantics are
/// untouched; every store/remove must report success or the transition
/// fails.
#[cfg(test)]
fn fake_write_intent_slot(hwnd: u64, storage: IntentStorage) -> std::result::Result<(), ()> {
    let sticky_ok = match storage.sticky_prior {
        Some(prior) => fake::store_sticky_mark(hwnd, crate::tiling::sticky_marker_value(prior)),
        None => fake::remove_sticky_mark(hwnd),
    };
    let (float_ok, tile_ok) = match storage.float {
        Some(true) => (
            fake::store_float_mark(hwnd, crate::tiling::float_intent_marker_value()),
            fake::remove_tile_mark(hwnd),
        ),
        Some(false) => (
            fake::remove_float_mark(hwnd),
            fake::store_tile_mark(hwnd, crate::tiling::tile_override_marker_value()),
        ),
        None => (fake::remove_float_mark(hwnd), fake::remove_tile_mark(hwnd)),
    };
    let expected = if intent_storage_empty(&storage) {
        Some(None)
    } else {
        Some(Some(storage))
    };
    if sticky_ok && float_ok && tile_ok && fake_read_intent_slot(hwnd) == expected {
        Ok(())
    } else {
        Err(())
    }
}
