use super::mode_tests::TAG;
use super::{
    INTENT_FLOAT_MASK, INTENT_FLOAT_SHIFT, INTENT_HASH_SHIFT, INTENT_PID_MASK, INTENT_PID_SHIFT,
    INTENT_RESERVED_MASK, INTENT_STICKY_MASK, commit_intent_slot, decode_intent_slot,
    encode_intent_slot,
};
use crate::tiling_sys::IntentStorage;
use std::cell::{Cell, RefCell};

// ---- one packed lifetime-bound intent slot (D1/D2) ----

const SLOT_PID: u32 = 4242;
const SLOT_CREATION: &str = "create-slot";

fn slot_storage(sticky: Option<bool>, float: Option<bool>) -> IntentStorage {
    IntentStorage {
        sticky_prior: sticky,
        float,
    }
}

/// Scripted slot table stand-in for the native window property: `None`
/// is an absent property, `Some(stored)` is present. Decoding against
/// the fixed test lifetime mirrors [`super::read_intent_slot_for`].
fn read_scripted(table: &RefCell<Option<usize>>) -> Option<Option<IntentStorage>> {
    match *table.borrow() {
        None => Some(None),
        Some(stored) => decode_intent_slot(stored, SLOT_PID, SLOT_CREATION, TAG).map(Some),
    }
}

#[test]
fn intent_slot_round_trips_all_nine_states() {
    let mut distinct = Vec::new();
    for sticky in [None, Some(false), Some(true)] {
        for float in [None, Some(false), Some(true)] {
            let storage = slot_storage(sticky, float);
            let stored = encode_intent_slot(&storage, SLOT_PID, SLOT_CREATION, TAG)
                .expect("every valid storage encodes");
            assert_ne!(stored, 0, "a stored zero is never a valid slot");
            assert_eq!(
                decode_intent_slot(stored, SLOT_PID, SLOT_CREATION, TAG),
                Some(storage),
                "round trip for {storage:?}"
            );
            distinct.push(stored);
        }
    }
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        9,
        "all nine float x sticky states encode distinctly"
    );
}

#[test]
fn intent_slot_layout_pins_two_bits_per_lane() {
    let stored = encode_intent_slot(
        &slot_storage(Some(true), Some(false)),
        SLOT_PID,
        SLOT_CREATION,
        TAG,
    )
    .expect("encodes");
    let encoded = u64::try_from(stored).expect("64-bit") - 1;
    assert_eq!(encoded & INTENT_STICKY_MASK, 2, "sticky(true) is code 2");
    assert_eq!(
        (encoded & INTENT_FLOAT_MASK) >> INTENT_FLOAT_SHIFT,
        2,
        "float(false), the tile override, is code 2 (bit 3)"
    );
    let float_true = encode_intent_slot(
        &slot_storage(None, Some(true)),
        SLOT_PID,
        SLOT_CREATION,
        TAG,
    )
    .expect("encodes");
    let float_true = u64::try_from(float_true).expect("64-bit") - 1;
    assert_eq!(
        (float_true & INTENT_FLOAT_MASK) >> INTENT_FLOAT_SHIFT,
        1,
        "float(true), the explicit float, is code 1 (bit 2)"
    );
    assert_eq!(encoded & INTENT_RESERVED_MASK, 0, "reserved bits stay zero");
    assert_eq!(
        encoded & INTENT_PID_MASK,
        u64::from(SLOT_PID) << INTENT_PID_SHIFT
    );
}

#[test]
fn legacy_v2_raw_bit_patterns_recover_the_same_intent() {
    // The packed slot keeps the `.v2` property name, so values written
    // by the baseline encoder must keep their meaning: bit 2 is the
    // explicit float true and bit 3 the explicit tile override, while
    // the sticky lane's 1/2 stay ex-tiled/ex-float.
    let base = (u64::from(SLOT_PID) << INTENT_PID_SHIFT)
        | (u64::from(super::intent_slot_hash(SLOT_CREATION, TAG)) << INTENT_HASH_SHIFT);
    let decode = |bits: u64| {
        let stored = usize::try_from(bits + 1).expect("legacy bits fit");
        decode_intent_slot(stored, SLOT_PID, SLOT_CREATION, TAG)
    };
    assert_eq!(
        decode(base | (1 << INTENT_FLOAT_SHIFT)),
        Some(slot_storage(None, Some(true))),
        "legacy bit 2 is the explicit float true"
    );
    assert_eq!(
        decode(base | (2 << INTENT_FLOAT_SHIFT)),
        Some(slot_storage(None, Some(false))),
        "legacy bit 3 is the explicit tile override"
    );
    assert_eq!(
        decode(base | 1),
        Some(slot_storage(Some(false), None)),
        "sticky lane 1 stays ex-tiled"
    );
    assert_eq!(
        decode(base | 2),
        Some(slot_storage(Some(true), None)),
        "sticky lane 2 stays ex-float"
    );
    assert_eq!(
        decode(base | 1 | (1 << INTENT_FLOAT_SHIFT)),
        Some(slot_storage(Some(false), Some(true))),
        "legacy combined sticky + float patterns stay decodable"
    );
    assert_eq!(
        decode(base | 2 | (2 << INTENT_FLOAT_SHIFT)),
        Some(slot_storage(Some(true), Some(false))),
        "legacy combined sticky + tile patterns stay decodable"
    );
    assert_eq!(
        decode(base | (3 << INTENT_FLOAT_SHIFT)),
        None,
        "the legacy both-bit float shape was never a valid intent"
    );
}

#[test]
fn intent_slot_foreign_pid_or_lifetime_reads_unreadable() {
    let storage = slot_storage(Some(true), Some(true));
    let stored = encode_intent_slot(&storage, SLOT_PID, SLOT_CREATION, TAG).expect("encodes");
    assert_eq!(
        decode_intent_slot(stored, SLOT_PID + 1, SLOT_CREATION, TAG),
        None,
        "wrong pid is unreadable"
    );
    assert_eq!(
        decode_intent_slot(stored, SLOT_PID, "other-creation", TAG),
        None,
        "wrong process creation is unreadable"
    );
    assert_eq!(
        decode_intent_slot(stored, SLOT_PID, SLOT_CREATION, "fedcba9876543210"),
        None,
        "wrong member tag is unreadable"
    );
    assert_ne!(
        decode_intent_slot(stored, SLOT_PID + 1, SLOT_CREATION, TAG),
        Some(IntentStorage::default()),
        "a foreign lifetime never reads as canonical no-intent"
    );
}

#[test]
fn intent_slot_corrupt_code_or_zero_reads_unreadable() {
    assert_eq!(
        decode_intent_slot(0, SLOT_PID, SLOT_CREATION, TAG),
        None,
        "the never-stored zero value is corrupt"
    );
    let storage = slot_storage(Some(false), Some(true));
    let stored = encode_intent_slot(&storage, SLOT_PID, SLOT_CREATION, TAG).expect("encodes");
    let encoded = u64::try_from(stored).expect("64-bit") - 1;

    let sticky3 = (encoded & !INTENT_STICKY_MASK) | 0b11;
    assert_eq!(
        decode_intent_slot(
            usize::try_from(sticky3 + 1).expect("fits"),
            SLOT_PID,
            SLOT_CREATION,
            TAG
        ),
        None,
        "sticky code 3 is invalid"
    );

    let float3 = (encoded & !INTENT_FLOAT_MASK) | (0b11 << INTENT_FLOAT_SHIFT);
    assert_eq!(
        decode_intent_slot(
            usize::try_from(float3 + 1).expect("fits"),
            SLOT_PID,
            SLOT_CREATION,
            TAG
        ),
        None,
        "float code 3 is invalid"
    );

    let reserved = usize::try_from(encoded | 0x10).expect("fits");
    assert_eq!(
        decode_intent_slot(reserved + 1, SLOT_PID, SLOT_CREATION, TAG),
        None,
        "a stray reserved bit is corrupt"
    );

    let foreign_hash = usize::try_from(encoded ^ (1 << 40)).expect("fits");
    assert_eq!(
        decode_intent_slot(foreign_hash + 1, SLOT_PID, SLOT_CREATION, TAG),
        None,
        "a foreign creation/tag hash is unreadable"
    );
}

#[test]
fn intent_slot_transition_rewrites_all_bits_in_one_set() {
    let table = RefCell::new(None);
    let sets = Cell::new(0u32);
    let removes = Cell::new(0u32);
    let commit = |desired: IntentStorage| {
        commit_intent_slot(
            desired,
            (SLOT_PID, SLOT_CREATION, TAG),
            |stored| {
                sets.set(sets.get() + 1);
                *table.borrow_mut() = Some(stored);
                true
            },
            || {
                removes.set(removes.get() + 1);
                *table.borrow_mut() = None;
            },
            || read_scripted(&table),
        )
    };

    commit(slot_storage(Some(false), None)).expect("install sticky");
    let before = u64::try_from(table.borrow().expect("slot present")).expect("64-bit") - 1;
    sets.set(0);

    commit(slot_storage(None, Some(true))).expect("one rewrite to float");
    assert_eq!(sets.get(), 1, "exactly one native set per transition");
    assert_eq!(removes.get(), 0, "no remove on a non-empty transition");
    let after = u64::try_from(table.borrow().expect("slot present")).expect("64-bit") - 1;
    assert_ne!(
        before & 0b11,
        after & 0b11,
        "sticky code changed in the same write"
    );
    assert_eq!(
        (after & INTENT_FLOAT_MASK) >> INTENT_FLOAT_SHIFT,
        1,
        "float(true), the explicit float, moved into the float lane in the same write"
    );
    assert_eq!(
        read_scripted(&table),
        Some(Some(slot_storage(None, Some(true))))
    );
}

#[test]
fn intent_slot_failed_set_keeps_previous_storage() {
    let previous = slot_storage(Some(true), Some(true));
    let stored = encode_intent_slot(&previous, SLOT_PID, SLOT_CREATION, TAG).expect("encodes");
    let table = RefCell::new(Some(stored));
    let set_calls = Cell::new(0u32);
    let result = commit_intent_slot(
        slot_storage(None, Some(false)),
        (SLOT_PID, SLOT_CREATION, TAG),
        |_| {
            set_calls.set(set_calls.get() + 1);
            false
        },
        || panic!("the empty branch must not run"),
        || read_scripted(&table),
    );
    assert_eq!(result, Err(()), "a refused SetProp fails the transition");
    assert_eq!(set_calls.get(), 1, "exactly one attempted set");
    assert_eq!(
        read_scripted(&table),
        Some(Some(previous)),
        "the previous storage stays readable and unchanged"
    );
}

#[test]
fn intent_slot_empty_transition_removes_the_single_slot() {
    let stored = encode_intent_slot(
        &slot_storage(None, Some(true)),
        SLOT_PID,
        SLOT_CREATION,
        TAG,
    )
    .expect("encodes");
    let table = RefCell::new(Some(stored));
    let remove_calls = Cell::new(0u32);
    let result = commit_intent_slot(
        IntentStorage::default(),
        (SLOT_PID, SLOT_CREATION, TAG),
        |_| panic!("an empty transition never sets"),
        || {
            remove_calls.set(remove_calls.get() + 1);
            *table.borrow_mut() = None;
        },
        || read_scripted(&table),
    );
    assert_eq!(result, Ok(()));
    assert_eq!(
        remove_calls.get(),
        1,
        "the slot removal is the single commit"
    );
    assert_eq!(read_scripted(&table), Some(None));
}

#[test]
fn intent_slot_empty_transition_fails_when_removal_does_not_verify() {
    let previous = slot_storage(None, Some(true));
    let stored = encode_intent_slot(&previous, SLOT_PID, SLOT_CREATION, TAG).expect("encodes");
    let table = RefCell::new(Some(stored));
    let result = commit_intent_slot(
        IntentStorage::default(),
        (SLOT_PID, SLOT_CREATION, TAG),
        |_| panic!("an empty transition never sets"),
        || {},
        || read_scripted(&table),
    );
    assert_eq!(result, Err(()), "an unverified removal is never success");
    assert_eq!(
        read_scripted(&table),
        Some(Some(previous)),
        "the previous storage stays readable"
    );
}

fn live_intent_window() -> (
    crate::ffi::TestWindow,
    crate::model::ProcessIdentity,
    String,
) {
    let window =
        crate::ffi::TestWindow::create_message_only("OmniTiler.IntentSlotTest", "intent-slot")
            .expect("message-only test window creates");
    let me = crate::native::current_identity().expect("current identity reads");
    let tag = super::install_member_tag(window.hwnd(), me.pid).expect("member tag installs");
    (window, me, tag)
}

fn live_intent_key(
    hwnd: u64,
    me: &crate::model::ProcessIdentity,
) -> crate::native_guards::WindowKey {
    crate::native_guards::WindowKey {
        hwnd,
        pid: me.pid,
        creation: me.process_creation.clone(),
    }
}

#[test]
fn intent_slot_for_rejects_foreign_pid_creation_and_tag() {
    let (window, me, tag) = live_intent_window();
    let key = live_intent_key(window.hwnd(), &me);
    let storage = slot_storage(Some(true), Some(false));
    super::write_intent_slot_for(&key, &tag, storage).expect("exact lifetime writes");
    assert_eq!(
        super::read_intent_slot_for(&key, &tag),
        Some(Some(storage)),
        "the exact lifetime reads its own slot"
    );

    let wrong_pid = crate::native_guards::WindowKey {
        pid: key.pid.wrapping_add(1),
        ..key.clone()
    };
    assert_eq!(
        super::read_intent_slot_for(&wrong_pid, &tag),
        None,
        "a foreign pid never reads the slot"
    );
    let wrong_creation = crate::native_guards::WindowKey {
        creation: "create-other".to_owned(),
        ..key.clone()
    };
    assert_eq!(
        super::read_intent_slot_for(&wrong_creation, &tag),
        None,
        "a foreign creation stamp never reads the slot"
    );
    assert_eq!(
        super::read_intent_slot_for(&key, "fedcba9876543210"),
        None,
        "a foreign member tag never reads the slot"
    );
    // A write under a foreign expectation fails closed and never mutates.
    assert!(
        super::write_intent_slot_for(&key, "fedcba9876543210", IntentStorage::default()).is_err(),
        "a foreign tag never writes"
    );
    assert!(
        super::write_intent_slot_for(&wrong_pid, &tag, IntentStorage::default()).is_err(),
        "a foreign pid never writes"
    );
    assert_eq!(
        super::read_intent_slot_for(&key, &tag),
        Some(Some(storage)),
        "refused writes leave the slot untouched"
    );
}

#[test]
fn intent_slot_for_never_trusts_a_replaced_lifetime_tag() {
    let (window, me, tag) = live_intent_window();
    let key = live_intent_key(window.hwnd(), &me);
    let old = slot_storage(None, Some(true));
    super::write_intent_slot_for(&key, &tag, old).expect("writes under the first tag");
    let replacement =
        super::install_member_tag(window.hwnd(), me.pid).expect("replacement tag installs");
    assert_ne!(replacement, tag);
    assert_eq!(
        super::read_intent_slot_for(&key, &tag),
        None,
        "the stale tag never reads the replaced lifetime's slot"
    );
    assert_eq!(
        super::read_intent_slot_for(&key, &replacement),
        None,
        "the surviving slot stays bound to the dead tag, not the new one"
    );
    assert!(
        super::write_intent_slot_for(&key, &tag, IntentStorage::default()).is_err(),
        "a stale-tag write fails closed"
    );
    // The new lifetime can only own a fresh value, never the old one.
    let fresh = slot_storage(Some(false), None);
    super::write_intent_slot_for(&key, &replacement, fresh).expect("new tag writes");
    assert_eq!(
        super::read_intent_slot_for(&key, &replacement),
        Some(Some(fresh))
    );
}

#[test]
fn intent_slot_for_rejects_a_destroyed_window() {
    let (window, me, tag) = live_intent_window();
    let key = live_intent_key(window.hwnd(), &me);
    super::write_intent_slot_for(&key, &tag, slot_storage(None, Some(true)))
        .expect("writes on the live window");
    drop(window);
    assert_eq!(
        super::read_intent_slot_for(&key, &tag),
        None,
        "a destroyed window never reads a slot"
    );
    assert!(
        super::write_intent_slot_for(&key, &tag, IntentStorage::default()).is_err(),
        "a destroyed window never writes"
    );
}

#[test]
fn retired_v1_markers_never_fall_back_to_intent() {
    let (window, me, _tag) = live_intent_window();
    assert!(crate::ffi::set_prop(
        window.hwnd(),
        "OmniTiler.Sticky.v1",
        usize::try_from(crate::tiling::sticky_marker_value(true)).expect("fits")
    ));
    assert!(crate::ffi::set_prop(
        window.hwnd(),
        "OmniTiler.FloatIntent.v1",
        usize::try_from(crate::tiling::float_intent_marker_value()).expect("fits")
    ));
    assert!(crate::ffi::set_prop(
        window.hwnd(),
        "OmniTiler.TileOverride.v1",
        usize::try_from(crate::tiling::tile_override_marker_value()).expect("fits")
    ));
    assert_eq!(
        super::read_intent_slot(window.hwnd()),
        Some(None),
        "pre-upgrade residue is never intent (D1)"
    );
    assert_eq!(
        super::read_intent_slot_for(&live_intent_key(window.hwnd(), &me), ""),
        None,
        "an empty expected tag never reads"
    );
}
