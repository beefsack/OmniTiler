#![forbid(unsafe_code)]

//! Actual main-thread test for `current_keyboard_layout_snapshot`.
//!
//! Registered `harness = false` in `Cargo.toml`, so this binary's
//! `main` runs on the process main thread — where
//! `MainThreadMarker::new()` succeeds — instead of libtest's spawned
//! test threads. It exercises the real native Carbon path
//! (TIS copy + 'uchr' property + `UCKeyTranslate` per keycode), not a
//! stub: the snapshot must be present and carry real ASCII letters
//! from native translation. Non-macOS builds have no Carbon surface
//! and run an empty main.

#[cfg(target_os = "macos")]
fn main() {
    let letters = tiler_macos::ffi::keyboard_layout_letter_count_for_test()
        .expect("native keyboard-layout snapshot on the main thread");
    assert!(letters >= 1, "native translation yielded no ASCII letter");
    println!("keyboard-layout-main letters={letters}");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
