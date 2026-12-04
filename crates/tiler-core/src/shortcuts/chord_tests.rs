use super::*;
use std::collections::BTreeSet;

fn mask(bits: u8) -> ModifierMask {
    ModifierMask {
        primary: bits & 1 != 0,
        ctrl: bits & 2 != 0,
        alt: bits & 4 != 0,
        shift: bits & 8 != 0,
    }
}

fn physical(super_or_cmd: bool, ctrl: bool, alt_or_opt: bool, shift: bool) -> PhysicalModifiers {
    PhysicalModifiers {
        super_or_cmd,
        ctrl,
        alt_or_opt,
        shift,
    }
}

fn chord(text: &str) -> Chord {
    text.parse().unwrap()
}

fn canonical(mask: ModifierMask, key: &str) -> String {
    let mut text = String::new();
    for (present, token) in [
        (mask.primary, "Primary"),
        (mask.ctrl, "Ctrl"),
        (mask.alt, "Alt"),
        (mask.shift, "Shift"),
    ] {
        if present {
            if !text.is_empty() {
                text.push('+');
            }
            text.push_str(token);
        }
    }
    if !text.is_empty() {
        text.push('+');
    }
    text.push_str(key);
    text
}

#[test]
fn every_mask_round_trips_through_every_role() {
    for bits in 0..16 {
        let logical = mask(bits);
        for role in PrimaryModifierRole::ALL {
            assert_eq!(
                role.unresolve(role.resolve(logical)),
                logical,
                "role {role:?} failed mask {logical:?}"
            );
        }
    }
}

#[test]
fn every_role_permutation_is_injective() {
    for role in PrimaryModifierRole::ALL {
        let mut seen = BTreeSet::new();
        for bits in 0..16 {
            assert!(
                seen.insert(role.resolve(mask(bits))),
                "role {role:?} collapsed two logical masks into one physical mask"
            );
        }
        assert_eq!(seen.len(), 16);
    }
}

#[test]
fn permutation_table_matches_spec() {
    assert_eq!(
        PrimaryModifierRole::Super.resolve(mask(0b0001)),
        physical(true, false, false, false)
    );
    assert_eq!(
        PrimaryModifierRole::Super.resolve(mask(0b1111)),
        physical(true, true, true, true)
    );
    assert_eq!(
        PrimaryModifierRole::Command.resolve(mask(0b0001)),
        physical(true, false, false, false)
    );
    assert_eq!(
        PrimaryModifierRole::Control.resolve(mask(0b0001)),
        physical(false, true, false, false)
    );
    assert_eq!(
        PrimaryModifierRole::Control.resolve(mask(0b0010)),
        physical(true, false, false, false)
    );
    assert_eq!(
        PrimaryModifierRole::Control.resolve(mask(0b0100)),
        physical(false, false, true, false)
    );
    assert_eq!(
        PrimaryModifierRole::Option.resolve(mask(0b0001)),
        physical(false, false, true, false)
    );
    assert_eq!(
        PrimaryModifierRole::Option.resolve(mask(0b0010)),
        physical(false, true, false, false)
    );
    assert_eq!(
        PrimaryModifierRole::Option.resolve(mask(0b0100)),
        physical(true, false, false, false)
    );
    assert_eq!(
        PrimaryModifierRole::Option.resolve(mask(0b1000)),
        physical(false, false, false, true)
    );
}

#[test]
fn unresolve_finds_the_unique_logical_slot() {
    let super_only = physical(true, false, false, false);
    let ctrl_only = physical(false, true, false, false);
    let alt_only = physical(false, false, true, false);
    assert!(PrimaryModifierRole::Super.unresolve(super_only).primary);
    assert!(PrimaryModifierRole::Command.unresolve(super_only).primary);
    assert!(PrimaryModifierRole::Control.unresolve(super_only).ctrl);
    assert!(PrimaryModifierRole::Control.unresolve(ctrl_only).primary);
    assert!(PrimaryModifierRole::Option.unresolve(super_only).alt);
    assert!(PrimaryModifierRole::Option.unresolve(alt_only).primary);
    assert_eq!(
        PrimaryModifierRole::Super.unresolve(PhysicalModifiers::NONE),
        ModifierMask::EMPTY
    );
}

#[test]
fn primary_role_codec_uses_canonical_tokens() {
    for role in PrimaryModifierRole::ALL {
        assert_eq!(role.as_str().parse::<PrimaryModifierRole>(), Ok(role));
        assert_eq!(PrimaryModifierRole::parse(role.as_str()), Ok(role));
        assert_eq!(
            role.as_str()
                .to_ascii_uppercase()
                .parse::<PrimaryModifierRole>(),
            Ok(role)
        );
    }
    assert_eq!(PrimaryModifierRole::Super.as_str(), "super");
    assert_eq!(PrimaryModifierRole::Control.as_str(), "control");
    assert_eq!(PrimaryModifierRole::Command.as_str(), "command");
    assert_eq!(PrimaryModifierRole::Option.as_str(), "option");

    let error = "bogus".parse::<PrimaryModifierRole>().unwrap_err();
    assert_eq!(error.token(), "bogus");
    assert!(
        error
            .to_string()
            .contains("super, control, command, or option")
    );
}

#[test]
fn modifier_mask_presents_canonical_order() {
    for bits in 0..16 {
        let got: Vec<_> = mask(bits).present().map(LogicalModifier::as_str).collect();
        let expected: Vec<_> = [
            (mask(bits).primary, "Primary"),
            (mask(bits).ctrl, "Ctrl"),
            (mask(bits).alt, "Alt"),
            (mask(bits).shift, "Shift"),
        ]
        .into_iter()
        .filter_map(|(present, token)| present.then_some(token))
        .collect();
        assert_eq!(got, expected);
    }
}

#[test]
fn modifier_mask_insert_remove_are_idempotent() {
    let mut modifiers = ModifierMask::default();
    assert!(modifiers.is_empty());
    assert_eq!(modifiers, ModifierMask::EMPTY);
    for modifier in LogicalModifier::ALL {
        modifiers.insert(modifier);
        modifiers.insert(modifier);
        assert!(modifiers.contains(modifier));
    }
    assert_eq!(modifiers, mask(0b1111));
    for modifier in LogicalModifier::ALL {
        modifiers.remove(modifier);
        modifiers.remove(modifier);
        assert!(!modifiers.contains(modifier));
    }
    assert!(modifiers.is_empty());
    assert!(PhysicalModifiers::NONE.is_empty());
}

#[test]
fn canonical_format_is_fixed_order() {
    assert_eq!(
        chord("Shift+Alt+Ctrl+Primary+H").to_string(),
        "Primary+Ctrl+Alt+Shift+H"
    );
    assert_eq!(
        chord(" shift + alt + ctrl + primary + h ").format_canonical(),
        "Primary+Ctrl+Alt+Shift+H"
    );
    assert_eq!(chord("Primary+H").to_string(), "Primary+H");
    assert_eq!(chord("Primary+Shift+1").to_string(), "Primary+Shift+1");
    assert_eq!(
        chord("Primary+Ctrl+Shift+H").to_string(),
        "Primary+Ctrl+Shift+H"
    );
    assert_eq!(chord("F1").to_string(), "F1");
    assert_eq!(chord("Shift+F1").to_string(), "Shift+F1");
}

#[test]
fn all_modifier_masks_round_trip_through_grammar() {
    for bits in 0..16 {
        let modifiers = mask(bits);
        // Tab needs a non-Shift modifier; F1 is the only bare-capable 0.1 key.
        let (key, key_token) = if modifiers.primary || modifiers.ctrl || modifiers.alt {
            (KeyCode::Tab, "Tab")
        } else {
            (KeyCode::F1, "F1")
        };
        let expected = canonical(modifiers, key_token);
        let parsed = Chord::parse(&expected).unwrap();
        assert_eq!(parsed.modifiers, modifiers);
        assert_eq!(parsed.key, key);
        assert_eq!(parsed.to_string(), expected);
    }
}

#[test]
fn every_key_code_has_a_round_tripping_token() {
    let mut tokens = BTreeSet::new();
    for key in KeyCode::ALL {
        let token = key.as_str();
        assert!(tokens.insert(token), "duplicate key token {token}");
        assert_eq!(KeyCode::from_token(token), Some(*key));
        assert_eq!(KeyCode::from_token(&token.to_ascii_lowercase()), Some(*key));
        let parsed = Chord::parse(&format!("Primary+{token}")).unwrap();
        assert_eq!(parsed.key, *key);
        assert_eq!(parsed.modifiers, mask(0b0001));
        assert_eq!(parsed.to_string(), format!("Primary+{token}"));
    }
}

#[test]
fn key_classes_follow_layout_behavior() {
    for key in [
        KeyCode::Digit1,
        KeyCode::Digit0,
        KeyCode::ArrowLeft,
        KeyCode::Home,
        KeyCode::Tab,
        KeyCode::Return,
        KeyCode::Space,
        KeyCode::Escape,
        KeyCode::Insert,
        KeyCode::F1,
        KeyCode::F24,
    ] {
        assert_eq!(KeyClass::of(key), KeyClass::Positional, "{key:?}");
        assert_eq!(key.class(), KeyClass::Positional);
    }
    for key in [KeyCode::KeyA, KeyCode::KeyH, KeyCode::KeyZ] {
        assert_eq!(KeyClass::of(key), KeyClass::Mnemonic, "{key:?}");
        assert_eq!(key.class(), KeyClass::Mnemonic);
    }
    for key in [
        KeyCode::Minus,
        KeyCode::Equal,
        KeyCode::BracketLeft,
        KeyCode::Quote,
        KeyCode::Backquote,
        KeyCode::Period,
        KeyCode::Slash,
    ] {
        assert_eq!(KeyClass::of(key), KeyClass::Punctuation, "{key:?}");
        assert_eq!(key.class(), KeyClass::Punctuation);
    }
    assert_eq!(KeyClass::of(KeyCode::Digit1), KeyClass::Positional);
    assert_eq!(KeyClass::of(KeyCode::KeyH), KeyClass::Mnemonic);
}

#[test]
fn parse_accepts_enter_and_esc_aliases_but_formats_canonically() {
    let returned = chord("Primary+Enter");
    assert_eq!(returned.key, KeyCode::Return);
    assert_eq!(returned.to_string(), "Primary+Return");
    let escaped = chord("Primary+Esc");
    assert_eq!(escaped.key, KeyCode::Escape);
    assert_eq!(escaped.to_string(), "Primary+Escape");
    assert_eq!(chord("primary+enter"), returned);
    assert_eq!(chord("primary+esc"), escaped);
}

#[test]
fn rejects_empty_and_malformed_separators() {
    assert_eq!(Chord::parse(""), Err(ChordParseError::Empty));
    assert_eq!(Chord::parse("   "), Err(ChordParseError::Empty));
    assert_eq!(Chord::parse("+"), Err(ChordParseError::EmptyToken));
    assert_eq!(Chord::parse("Primary+"), Err(ChordParseError::EmptyToken));
    assert_eq!(Chord::parse("+H"), Err(ChordParseError::EmptyToken));
    assert_eq!(Chord::parse("Primary++H"), Err(ChordParseError::EmptyToken));
    assert_eq!(
        Chord::parse("Primary+Ctrl+"),
        Err(ChordParseError::EmptyToken)
    );
}

#[test]
fn rejects_repeated_modifiers() {
    assert_eq!(
        Chord::parse("Primary+Primary+H"),
        Err(ChordParseError::DuplicateModifier(LogicalModifier::Primary))
    );
    assert_eq!(
        Chord::parse("Ctrl+ctrl+Tab"),
        Err(ChordParseError::DuplicateModifier(LogicalModifier::Ctrl))
    );
    assert_eq!(
        Chord::parse("Alt+Shift+Alt+H"),
        Err(ChordParseError::DuplicateModifier(LogicalModifier::Alt))
    );
}

#[test]
fn rejects_modifiers_after_the_key() {
    assert_eq!(
        Chord::parse("Primary+H+Shift"),
        Err(ChordParseError::ModifierAfterKey(LogicalModifier::Shift))
    );
    assert_eq!(
        Chord::parse("H+Primary"),
        Err(ChordParseError::ModifierAfterKey(LogicalModifier::Primary))
    );
    assert_eq!(
        Chord::parse("F1+Ctrl"),
        Err(ChordParseError::ModifierAfterKey(LogicalModifier::Ctrl))
    );
}

#[test]
fn rejects_duplicate_keys() {
    assert_eq!(
        Chord::parse("Primary+H+J"),
        Err(ChordParseError::DuplicateKey)
    );
    assert_eq!(
        Chord::parse("Primary+H+h"),
        Err(ChordParseError::DuplicateKey)
    );
    assert_eq!(
        Chord::parse("Primary+Return+Enter"),
        Err(ChordParseError::DuplicateKey)
    );
}

#[test]
fn rejects_missing_and_unknown_keys() {
    assert_eq!(Chord::parse("Primary"), Err(ChordParseError::MissingKey));
    assert_eq!(
        Chord::parse("Primary+Ctrl+Shift"),
        Err(ChordParseError::MissingKey)
    );
    assert_eq!(
        Chord::parse("Primary+NotAKey"),
        Err(ChordParseError::UnknownToken("NotAKey".to_owned()))
    );
    assert_eq!(
        Chord::parse("Primary+F25"),
        Err(ChordParseError::UnknownToken("F25".to_owned()))
    );
}

#[test]
fn rejects_shifted_digit_symbols_with_layout_neutral_hint() {
    for symbol in ['!', '@', '#', '$', '%', '^', '&', '*', '(', ')'] {
        for input in [
            format!("Primary+{symbol}"),
            format!("Primary+Shift+{symbol}"),
        ] {
            let error = Chord::parse(&input).unwrap_err();
            assert_eq!(
                error,
                ChordParseError::ShiftedSymbol(symbol),
                "input {input}"
            );
            let message = error.to_string();
            assert!(
                message.contains("physical digit token"),
                "error must stay layout-neutral: {message}"
            );
            assert!(
                message.contains("e.g. Shift+1"),
                "error must show a positional example: {message}"
            );
        }
    }
}

#[test]
fn non_function_keys_require_primary_ctrl_or_alt() {
    for key in KeyCode::ALL {
        let token = key.as_str();
        let bare = Chord::parse(token);
        let shifted = Chord::parse(&format!("Shift+{token}"));
        if key.is_function_key() {
            assert_eq!(bare.unwrap().modifiers, ModifierMask::EMPTY, "{token}");
            assert_eq!(
                shifted.unwrap().modifiers,
                mask(0b1000),
                "Shift+{token} must form a valid function-key chord"
            );
            continue;
        }
        assert_eq!(
            bare,
            Err(ChordParseError::RequiresModifier(*key)),
            "bare {token} must be refused"
        );
        assert_eq!(
            shifted,
            Err(ChordParseError::RequiresModifier(*key)),
            "Shift+{token} must be refused"
        );
        for modifier in [
            LogicalModifier::Primary,
            LogicalModifier::Ctrl,
            LogicalModifier::Alt,
        ] {
            let mut expected = ModifierMask::EMPTY;
            expected.insert(modifier);
            let parsed = Chord::parse(&format!("{}+{token}", modifier.as_str())).unwrap();
            assert_eq!(parsed.modifiers, expected);
            assert_eq!(parsed.key, *key);
        }
    }
}

#[test]
fn shifted_digit_is_positional_not_a_symbol() {
    let chord = chord("Primary+Shift+1");
    assert_eq!(chord.key, KeyCode::Digit1);
    assert_eq!(chord.key.class(), KeyClass::Positional);
    assert_eq!(chord.to_string(), "Primary+Shift+1");
    assert_eq!(
        chord.format_with_labels(labels(), PrimaryModifierRole::Super),
        "Mod+Shift+1"
    );
}

fn labels() -> ModifierLabels {
    ModifierLabels {
        super_or_cmd: "Mod",
        ctrl: "Ctrl",
        alt_or_opt: "Alt",
        shift: "Shift",
    }
}

#[test]
fn label_formatting_resolves_roles_in_canonical_order() {
    let tab = chord("Primary+Ctrl+Alt+Shift+Tab");
    assert_eq!(
        tab.format_with_labels(labels(), PrimaryModifierRole::Super),
        "Mod+Ctrl+Alt+Shift+Tab"
    );
    assert_eq!(
        tab.format_with_labels(labels(), PrimaryModifierRole::Control),
        "Ctrl+Mod+Alt+Shift+Tab"
    );
    assert_eq!(
        tab.format_with_labels(labels(), PrimaryModifierRole::Command),
        "Mod+Ctrl+Alt+Shift+Tab"
    );
    assert_eq!(
        tab.format_with_labels(labels(), PrimaryModifierRole::Option),
        "Alt+Ctrl+Mod+Shift+Tab"
    );
    assert_eq!(
        chord("Primary+Ctrl+Tab").format_with_labels(labels(), PrimaryModifierRole::Control),
        "Ctrl+Mod+Tab",
        "logical slots must never collapse to one physical slot"
    );
    assert_eq!(
        chord("Primary+Alt+H").format_with_labels(labels(), PrimaryModifierRole::Control),
        "Ctrl+Alt+H"
    );
    assert_eq!(
        chord("Primary+Ctrl+Alt+H").format_with_labels(labels(), PrimaryModifierRole::Option),
        "Alt+Ctrl+Mod+H"
    );
    assert_eq!(
        chord("Primary+H").format_with_labels(labels(), PrimaryModifierRole::Super),
        "Mod+H"
    );
    assert_eq!(
        chord("Shift+F1").format_with_labels(labels(), PrimaryModifierRole::Super),
        "Shift+F1"
    );
    assert_eq!(
        chord("F1").format_with_labels(labels(), PrimaryModifierRole::Super),
        "F1"
    );
}

#[test]
fn new_and_validate_enforce_the_non_function_modifier_invariant() {
    assert_eq!(
        Chord::new(ModifierMask::EMPTY, KeyCode::KeyA),
        Err(ChordParseError::RequiresModifier(KeyCode::KeyA))
    );
    assert_eq!(
        Chord::new(
            ModifierMask {
                shift: true,
                ..ModifierMask::EMPTY
            },
            KeyCode::KeyA,
        ),
        Err(ChordParseError::RequiresModifier(KeyCode::KeyA))
    );
    assert_eq!(
        Chord::new(ModifierMask::EMPTY, KeyCode::F1),
        Ok(chord("F1"))
    );
    assert_eq!(
        Chord::new(
            ModifierMask {
                primary: true,
                ..ModifierMask::EMPTY
            },
            KeyCode::KeyA,
        ),
        Ok(chord("Primary+A"))
    );
    let bare = chord("F1");
    assert_eq!(bare.validate(), Ok(()));
    let invalid = Chord {
        modifiers: ModifierMask::EMPTY,
        key: KeyCode::KeyA,
    };
    assert_eq!(
        invalid.validate(),
        Err(ChordParseError::RequiresModifier(KeyCode::KeyA))
    );
}

#[test]
fn storage_rejects_host_primary_names() {
    for modifier in ["Meta", "Super", "Win", "Cmd", "Opt"] {
        let displayed = format!("{modifier}+H");
        assert_eq!(
            Chord::parse(&displayed),
            Err(ChordParseError::UnknownToken(modifier.to_owned()))
        );
    }
}

#[test]
fn errors_explain_the_repair() {
    let bare = Chord::parse("H").unwrap_err();
    let message = bare.to_string();
    assert!(message.contains("Primary, Ctrl, or Alt"));
    assert!(message.contains("Shift alone"));

    let after_key = Chord::parse("Primary+H+Shift").unwrap_err();
    assert!(after_key.to_string().contains("before the key"));

    let unknown = Chord::parse("Primary+Whatever").unwrap_err();
    assert!(unknown.to_string().contains("Whatever"));
    assert!(unknown.to_string().contains("modifier or key"));
}

#[test]
fn logical_modifier_ord_follows_canonical_order() {
    let mut modifiers = [
        LogicalModifier::Shift,
        LogicalModifier::Alt,
        LogicalModifier::Ctrl,
        LogicalModifier::Primary,
    ];
    modifiers.sort();
    assert_eq!(modifiers, LogicalModifier::ALL);
    assert!(LogicalModifier::Ctrl < LogicalModifier::Alt);
    assert!(LogicalModifier::Alt < LogicalModifier::Shift);
}
