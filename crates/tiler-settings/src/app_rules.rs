//! Typed producer for the v4 `Settings.values.appRules` leaf.
//!
//! Encodes owned [`AppRule`]s into the exact raw array-of-objects shape the
//! core settings state validates. Rule persistence and UI are deferred, so
//! this module only builds the wire leaf entry; it never writes a stored
//! document.

use tiler_core::app_rules::{AppRule, AppRuleAction, AppRuleKey};
use tiler_core::connection::RawSettingValue;
use tiler_core::settings_state::APP_RULES_WIRE_KEY;

/// Encode typed rules as the raw `appRules` leaf value: an array of
/// `{key: {kind, value}, action}` objects with closed token strings.
#[must_use]
pub fn encode_app_rules(rules: &[AppRule]) -> RawSettingValue {
    RawSettingValue::Array(
        rules
            .iter()
            .map(|rule| {
                let (kind, value) = match &rule.key {
                    AppRuleKey::AppId(value) => ("app-id", value),
                    AppRuleKey::Class(value) => ("class", value),
                    AppRuleKey::Executable(value) => ("executable", value),
                };
                RawSettingValue::Object(vec![
                    (
                        "key".to_owned(),
                        RawSettingValue::Object(vec![
                            ("kind".to_owned(), RawSettingValue::String(kind.to_owned())),
                            ("value".to_owned(), RawSettingValue::String(value.clone())),
                        ]),
                    ),
                    (
                        "action".to_owned(),
                        RawSettingValue::String(
                            match rule.action {
                                AppRuleAction::Exclude => "exclude",
                                AppRuleAction::Float => "float",
                            }
                            .to_owned(),
                        ),
                    ),
                ])
            })
            .collect(),
    )
}

/// Build one settings entry (`appRules` leaf) ready to append to a
/// settings request's values.
#[must_use]
pub fn app_rules_setting_entry(rules: &[AppRule]) -> (String, RawSettingValue) {
    (APP_RULES_WIRE_KEY.to_owned(), encode_app_rules(rules))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiler_core::app_rules::AppRuleAction::{Exclude, Float};
    use tiler_core::connection::{HostCapabilities, SettingsRequest};
    use tiler_core::settings_state::SettingsState;

    fn test_rules() -> Vec<AppRule> {
        vec![
            AppRule {
                key: AppRuleKey::AppId("code".to_owned()),
                action: Exclude,
            },
            AppRule {
                key: AppRuleKey::Class("Code".to_owned()),
                action: Float,
            },
            AppRule {
                key: AppRuleKey::Executable("code".to_owned()),
                action: Float,
            },
        ]
    }

    #[test]
    fn app_rules_producer_agrees_with_core_settings_state() {
        let mut state = SettingsState::default();
        let request = SettingsRequest {
            adapter: "a".to_owned(),
            generation: "g".to_owned(),
            request: "r1".to_owned(),
            revision: 1,
            values: vec![app_rules_setting_entry(&test_rules())],
        };
        let reply = state.process(&request, &HostCapabilities::default());
        assert!(
            reply.diagnostics.iter().all(|d| d.key != "appRules"),
            "core refused the produced leaf: {:?}",
            reply.diagnostics
        );
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(Exclude)
        );
        assert_eq!(
            state.app_rules.lookup(None, Some("Code"), None),
            Some(Float)
        );
        assert_eq!(
            state.app_rules.lookup(None, None, Some("code")),
            Some(Float)
        );
        assert_eq!(state.app_rules.lookup(None, Some("code"), None), None);

        let clearing = SettingsRequest {
            adapter: "a".to_owned(),
            generation: "g".to_owned(),
            request: "r2".to_owned(),
            revision: 2,
            values: vec![app_rules_setting_entry(&[])],
        };
        let cleared = state.process(&clearing, &HostCapabilities::default());
        assert!(
            cleared.diagnostics.iter().all(|d| d.key != "appRules"),
            "{:?}",
            cleared.diagnostics
        );
        assert_eq!(state.app_rules.lookup(Some("code"), None, None), None);
    }
}
