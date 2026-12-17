#![forbid(unsafe_code)]
//! Off-hook recorded-key translation and typed-event construction.
//!
//! The hook callback captures raw scalars only (see
//! [`super::RawRecordedKey`]); everything here runs on the owner/IPC
//! thread after the lease's generation-validated drain: the `base_char`
//! is derived from the captured scan code / VK through the foreground
//! layout captured at the event (unmodified key state, never inside
//! the callback); modifiers ride along on the typed key only.
//! This module builds the typed `S1` v1 `RecordedKeyV1` the pipe server
//! encodes; it performs no I/O and logs nothing (recorded keys are
//! delivered only to the lease peer and never logged).

use super::RawRecordedKey;

/// Typed modifier level in wire order (`super_or_cmd`, `ctrl`,
/// `alt_or_opt`, `shift`). `tiler-windows` does not depend on
/// `tiler-settings`; the IPC glue maps this onto
/// `tiler_settings::daemon_control::KeyModifiersV1` field-for-field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedModifiers {
    pub super_or_cmd: bool,
    pub ctrl: bool,
    pub alt_or_opt: bool,
    pub shift: bool,
}

/// One typed Windows recorded key, ready for the IPC glue to wrap in
/// the `S1` v1 event: raw scan/VK/extended plus the modifier level and
/// the off-hook layout translation (`None` for absent/dead keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsRecordedKey {
    pub scan_code: u32,
    pub vk_code: u32,
    pub extended: bool,
    pub modifiers: RecordedModifiers,
    pub base_char: Option<char>,
}

/// Translate one drained raw key into its typed wire shape.
///
/// `base_char` comes from `translate` (the caller's layout lookup over
/// the captured scan code, VK, and layout handle); `None`
/// (dead/absent key) omits the field, exactly as the wire
/// contract requires. The closure runs off-hook on the owner thread;
/// the glue maps the result onto the `S1` v1 event and validates the
/// lease correlation before sending.
pub fn translate_raw_key(
    raw: RawRecordedKey,
    translate: impl FnOnce(&RawRecordedKey) -> Option<char>,
) -> WindowsRecordedKey {
    let base_char = translate(&raw);
    WindowsRecordedKey {
        scan_code: raw.scan_code,
        vk_code: raw.vk_code,
        extended: raw.extended,
        modifiers: RecordedModifiers {
            super_or_cmd: raw.modifiers_super,
            ctrl: raw.modifiers_ctrl,
            alt_or_opt: raw.modifiers_alt,
            shift: raw.modifiers_shift,
        },
        base_char,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw() -> RawRecordedKey {
        RawRecordedKey {
            scan_code: 30,
            vk_code: 65,
            extended: false,
            modifiers_super: true,
            modifiers_ctrl: false,
            modifiers_alt: false,
            modifiers_shift: true,
            layout: 0x0409,
        }
    }

    #[test]
    fn typed_key_carries_raw_fields_and_translation_verbatim() {
        let typed = translate_raw_key(raw(), |_| Some('a'));
        assert_eq!(
            (typed.scan_code, typed.vk_code, typed.extended),
            (30, 65, false)
        );
        assert_eq!(
            typed.modifiers,
            RecordedModifiers {
                super_or_cmd: true,
                ctrl: false,
                alt_or_opt: false,
                shift: true,
            }
        );
        assert_eq!(typed.base_char, Some('a'));
    }

    #[test]
    fn dead_key_translation_omits_base_char() {
        let typed = translate_raw_key(raw(), |_| None);
        assert_eq!(typed.base_char, None);
    }

    #[test]
    fn translation_receives_the_captured_raw_key() {
        let typed = translate_raw_key(raw(), |captured| {
            assert_eq!(captured.scan_code, 30);
            assert_eq!(captured.layout, 0x0409);
            Some('x')
        });
        assert_eq!(typed.base_char, Some('x'));
    }
}
