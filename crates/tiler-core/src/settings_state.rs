//! Revisioned, validated settings state for a connected adapter lifetime.

use crate::app_rules::{AppRule, AppRuleAction, AppRuleKey, AppRules};
use crate::connection::{
    HostCapabilities, NativeSelectorScope, RawSettingValue, SettingsDiagnostic,
    SettingsDiagnosticKind as Kind, SettingsReply, SettingsRequest, SettingsStatus,
};
use crate::settings_catalog::{self as catalog, FieldType, SettingValue, Timing, Validity};
use std::collections::BTreeMap;

const WIRE_FIELDS: [(&str, &str); 18] = [
    ("gap", catalog::FIELD_INNER_GAP),
    ("outer", catalog::FIELD_OUTER_GAP),
    ("defaultTiled", catalog::FIELD_WORKSPACE_DEFAULT_TILED),
    ("mode", catalog::FIELD_WORKSPACE_MODE),
    ("sameAxis", catalog::FIELD_SAME_AXIS_MOVE),
    ("bornMaximized", catalog::FIELD_BORN_MAXIMIZED),
    ("predicate", catalog::FIELD_FIXED_SIZE),
    ("refill", catalog::FIELD_MIGRATION_REFILL),
    ("switchTarget", catalog::FIELD_SWITCH_TARGET),
    ("freshPlacement", catalog::FIELD_FRESH_PLACEMENT),
    ("focusFollowsCursor", catalog::FIELD_FOCUS_FOLLOWS_CURSOR),
    ("cursorWarp", catalog::FIELD_CURSOR_WARP),
    ("borderEnabled", catalog::FIELD_BORDER_ENABLED),
    ("underlayEnabled", catalog::FIELD_UNDERLAY_ENABLED),
    ("borderWidth", catalog::FIELD_BORDER_WIDTH),
    ("borderGap", catalog::FIELD_BORDER_GAP),
    ("borderRadius", catalog::FIELD_BORDER_RADIUS),
    ("underlayExtension", catalog::FIELD_UNDERLAY_EXTENSION),
];

/// Wire leaf name for the optional composite per-app rules list.
pub const APP_RULES_WIRE_KEY: &str = "appRules";
/// Maximum UTF-8 byte length of one app-rule key value.
const MAX_APP_RULE_VALUE_BYTES: usize = 4096;

/// Validated computational settings. Text values are only closed enum tokens.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectiveSetting {
    Bool(bool),
    Int(i32),
    Float(f64),
    Enum(&'static str),
}

/// The effective settings and revision state for one adapter lifetime.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsState {
    /// Last-good accepted values, including a later restart-only request.
    pub requested: BTreeMap<&'static str, EffectiveSetting>,
    /// Values currently in use; restart-only values remain at startup values.
    pub effective: BTreeMap<&'static str, EffectiveSetting>,
    pub workspace_mode: crate::workspace_scope::WorkspaceMode,
    pub same_axis_move: crate::directional::SameAxisMove,
    pub born_maximized: crate::born_maximized::BornMaximized,
    pub fixed_size_predicate: crate::size_hints::FixedSizePredicate,
    pub migration_refill: crate::output_selection::MigrationSourceRefill,
    pub switch_target: crate::cursor_targeting::SwitchTarget,
    pub fresh_placement: crate::cursor_targeting::FreshPlacement,
    /// Compiled exact-match index from the last accepted `appRules` leaf.
    pub app_rules: AppRules,
    revision: Option<u64>,
    last_values: Option<Vec<(String, RawSettingValue)>>,
    last_diagnostics: Vec<SettingsDiagnostic>,
    /// Float fields with a caller-seeded pre-snapshot default
    /// (see [`SettingsState::seed_float_default`]); retained so a
    /// handshake reset can re-seed the fresh state.
    float_seeds: BTreeMap<&'static str, f64>,
    started: bool,
}

impl Default for SettingsState {
    fn default() -> Self {
        let mut requested = BTreeMap::new();
        for (wire, field_id) in WIRE_FIELDS {
            let field = catalog::find_field(field_id).expect("wire field in catalog");
            requested.insert(field_id, from_catalog(field.default));
            let _ = wire;
        }
        let workspace_mode = crate::workspace_scope::WorkspaceMode::PerOutputLocal;
        let mut state = Self {
            effective: requested.clone(),
            requested,
            workspace_mode,
            same_axis_move: crate::directional::SameAxisMove::GroupWithNeighbor,
            born_maximized: crate::born_maximized::BornMaximized::TileOnLaunch,
            fixed_size_predicate: crate::size_hints::FixedSizePredicate::BothAxes,
            migration_refill: crate::output_selection::MigrationSourceRefill::LastRemaining,
            switch_target: crate::cursor_targeting::SwitchTarget::Active,
            fresh_placement: crate::cursor_targeting::FreshPlacement::ActiveOutputMru,
            app_rules: AppRules::default(),
            revision: None,
            last_values: None,
            last_diagnostics: Vec::new(),
            float_seeds: BTreeMap::new(),
            started: false,
        };
        state.refresh_policy_enums();
        state
    }
}

/// Staged computational settings produced by [`SettingsState::prepare`] and
/// committed only after the caller's bounded reply check succeeds.
pub(crate) struct PreparedSettingsTransition {
    requested: BTreeMap<&'static str, EffectiveSetting>,
    effective: BTreeMap<&'static str, EffectiveSetting>,
    workspace_mode: crate::workspace_scope::WorkspaceMode,
    /// Compiled only when the candidate leaf validated; `None` retains.
    next_app_rules: Option<AppRules>,
    revision: u64,
    started: bool,
}

impl SettingsState {
    /// Last accepted revision, when any settings were accepted.
    #[must_use]
    pub fn revision(&self) -> Option<u64> {
        self.revision
    }

    /// Seed one float field's pre-snapshot default. Host-default
    /// construction only: a host-selected broker seeds its sole
    /// engine's fresh state before any adapter snapshot arrives,
    /// so a snapshot omitting (or refusing) the field retains the
    /// seed in `prepare` while a valid supplied value overwrites
    /// it. Both maps are seeded. No-op once settings have started,
    /// or when the field is not a seeded float slot.
    pub fn seed_float_default(&mut self, field_id: &'static str, value: f64) {
        if self.started
            || !matches!(
                self.requested.get(field_id),
                Some(EffectiveSetting::Float(_))
            )
        {
            return;
        }
        self.float_seeds.insert(field_id, value);
        if let Some(slot) = self.requested.get_mut(field_id) {
            *slot = EffectiveSetting::Float(value);
        }
        if let Some(slot) = self.effective.get_mut(field_id) {
            *slot = EffectiveSetting::Float(value);
        }
    }

    /// Re-apply this state's float seeds to a fresh state. A
    /// handshake reset replaces the whole connection (fresh
    /// settings included); propagating the seeds keeps the host
    /// default across rebinds.
    pub(crate) fn apply_float_seeds_to(&self, fresh: &mut SettingsState) {
        let seeds: Vec<(&'static str, f64)> = self
            .float_seeds
            .iter()
            .map(|(field, value)| (*field, *value))
            .collect();
        for (field_id, value) in seeds {
            fresh.seed_float_default(field_id, value);
        }
    }

    pub fn process(&mut self, request: &SettingsRequest, caps: &HostCapabilities) -> SettingsReply {
        let (reply, next) = self.prepare(request, caps);
        if let Some(transition) = next {
            self.commit_prepared(transition, &request.values, &reply.diagnostics);
        }
        reply
    }

    pub(crate) fn prepare(
        &self,
        request: &SettingsRequest,
        caps: &HostCapabilities,
    ) -> (SettingsReply, Option<PreparedSettingsTransition>) {
        let mut reply = SettingsReply {
            adapter: request.adapter.clone(),
            generation: request.generation.clone(),
            request: request.request.clone(),
            revision: request.revision,
            status: SettingsStatus::Accepted,
            diagnostics: Vec::new(),
        };
        if let Some(revision) = self.revision {
            if request.revision < revision {
                reply.status = SettingsStatus::Stale;
                return (reply, None);
            }
            if request.revision == revision {
                if equivalent_values(
                    self.last_values.as_deref().unwrap_or_default(),
                    &request.values,
                ) {
                    reply.diagnostics.clone_from(&self.last_diagnostics);
                    return (reply, None);
                }
                reply.status = SettingsStatus::RevisionReused;
                return (reply, None);
            }
        }

        let supplied: BTreeMap<&str, &RawSettingValue> = request
            .values
            .iter()
            .map(|(key, value)| (key.as_str(), value))
            .collect();
        let mut requested = self.requested.clone();
        for (wire, field_id) in WIRE_FIELDS {
            match supplied.get(wire) {
                None => reply.diagnostics.push(diag(wire, Kind::Missing)),
                Some(raw) => {
                    let field = catalog::find_field(field_id).expect("wire field in catalog");
                    let value = match convert(raw, field) {
                        Ok(value) => value,
                        Err(kind) => {
                            reply.diagnostics.push(diag(wire, kind));
                            continue;
                        }
                    };
                    match catalog::validate_field_value(field, &value) {
                        Validity::Invalid(reason) => {
                            let kind = if reason == "unknown token" {
                                Kind::UnknownValue
                            } else if reason == "below minimum" || reason == "above maximum" {
                                Kind::OutOfRange
                            } else {
                                Kind::WrongType
                            };
                            reply.diagnostics.push(diag(wire, kind));
                        }
                        Validity::Valid => {
                            let effective = from_catalog(value);
                            if field.timing == Timing::Restart
                                && self.started
                                && self.effective.get(field_id) != Some(&effective)
                            {
                                reply.diagnostics.push(diag(wire, Kind::RestartRequired));
                            }
                            requested.insert(field_id, effective);
                        }
                    }
                }
            }
        }
        // Optional composite leaf: omitted silently retains last-good (or
        // the empty default); present-but-invalid retains the whole leaf
        // behind one closed diagnostic while good scalar siblings apply.
        let mut next_app_rules = None;
        if let Some(raw) = supplied.get(APP_RULES_WIRE_KEY) {
            match parse_app_rules(raw) {
                Ok(rules) => next_app_rules = Some(rules),
                Err(kind) => reply.diagnostics.push(diag(APP_RULES_WIRE_KEY, kind)),
            }
        }
        for key in supplied.keys().copied().filter(|key| {
            *key != APP_RULES_WIRE_KEY && !WIRE_FIELDS.iter().any(|(known, _)| known == key)
        }) {
            reply.diagnostics.push(diag(key, Kind::UnknownField));
        }

        // Defaults and good sibling updates are committed together; invalid fields retain last-good.
        let effective = if !self.started {
            requested.clone()
        } else {
            let mut next_effective = self.effective.clone();
            for (_, field_id) in WIRE_FIELDS {
                let field = catalog::find_field(field_id).expect("wire field in catalog");
                if field.timing != Timing::Restart {
                    next_effective.insert(field_id, requested[field_id].clone());
                }
            }
            next_effective
        };
        let requested_mode = match effective[catalog::FIELD_WORKSPACE_MODE] {
            EffectiveSetting::Enum(token) => token,
            _ => unreachable!(),
        };
        use crate::workspace_scope::{WorkspaceMode, parse_workspace_mode};
        let requested_mode = parse_workspace_mode(requested_mode);
        let workspace_mode = match caps.host_owned_selector_scope() {
            Some(NativeSelectorScope::AllOutputs) => WorkspaceMode::Shared,
            Some(NativeSelectorScope::PrimaryOnly) => WorkspaceMode::PerOutputLocal,
            _ => requested_mode,
        };
        if workspace_mode != requested_mode && !reply.diagnostics.iter().any(|d| d.key == "mode") {
            reply.diagnostics.push(diag("mode", Kind::UnsupportedMode));
        }
        if matches!(
            effective[catalog::FIELD_CURSOR_WARP],
            EffectiveSetting::Bool(true)
        ) && !caps.warp
            && !reply.diagnostics.iter().any(|d| d.key == "cursorWarp")
        {
            reply
                .diagnostics
                .push(diag("cursorWarp", Kind::UnsupportedCapability));
        }
        let transition = PreparedSettingsTransition {
            requested,
            effective,
            workspace_mode,
            next_app_rules,
            revision: request.revision,
            started: true,
        };
        (reply, Some(transition))
    }

    pub(crate) fn commit_prepared(
        &mut self,
        transition: PreparedSettingsTransition,
        values: &[(String, RawSettingValue)],
        diagnostics: &[SettingsDiagnostic],
    ) {
        self.requested = transition.requested;
        self.effective = transition.effective;
        self.workspace_mode = transition.workspace_mode;
        if let Some(app_rules) = transition.next_app_rules {
            self.app_rules = app_rules;
        }
        self.refresh_policy_enums();
        self.revision = Some(transition.revision);
        self.started = transition.started;
        self.last_values = Some(values.to_vec());
        self.last_diagnostics = diagnostics.to_vec();
    }

    fn refresh_policy_enums(&mut self) {
        let token = |id| match self.effective[id] {
            EffectiveSetting::Enum(value) => value,
            _ => unreachable!(),
        };
        self.same_axis_move =
            crate::directional::SameAxisMove::parse_wire(token(catalog::FIELD_SAME_AXIS_MOVE))
                .expect("validated policy token");
        self.born_maximized =
            crate::born_maximized::BornMaximized::parse_wire(token(catalog::FIELD_BORN_MAXIMIZED))
                .expect("validated policy token");
        self.fixed_size_predicate =
            crate::size_hints::FixedSizePredicate::parse_wire(token(catalog::FIELD_FIXED_SIZE))
                .expect("validated policy token");
        self.migration_refill = crate::output_selection::MigrationSourceRefill::parse_wire(token(
            catalog::FIELD_MIGRATION_REFILL,
        ))
        .expect("validated policy token");
        self.switch_target =
            crate::cursor_targeting::SwitchTarget::parse_wire(token(catalog::FIELD_SWITCH_TARGET))
                .expect("validated policy token");
        self.fresh_placement = crate::cursor_targeting::FreshPlacement::parse_wire(token(
            catalog::FIELD_FRESH_PLACEMENT,
        ))
        .expect("validated policy token");
    }
}

fn diag(key: &str, kind: Kind) -> SettingsDiagnostic {
    SettingsDiagnostic {
        key: key.to_owned(),
        kind,
    }
}

fn from_catalog(value: SettingValue) -> EffectiveSetting {
    match value {
        SettingValue::Bool(v) => EffectiveSetting::Bool(v),
        SettingValue::Int(v) => EffectiveSetting::Int(v),
        SettingValue::Float(v) => EffectiveSetting::Float(v),
        SettingValue::Text(v) => EffectiveSetting::Enum(v),
    }
}

fn convert(raw: &RawSettingValue, field: &catalog::FieldDef) -> Result<SettingValue, Kind> {
    match (field.field_type, raw) {
        (FieldType::Bool, RawSettingValue::Bool(v)) => Ok(SettingValue::Bool(*v)),
        (FieldType::Int, RawSettingValue::Number(v)) if !v.is_finite() || v.fract() != 0.0 => {
            Err(Kind::WrongType)
        }
        (FieldType::Int, RawSettingValue::Number(v))
            if *v < i32::MIN as f64 || *v > i32::MAX as f64 =>
        {
            Err(Kind::OutOfRange)
        }
        (FieldType::Int, RawSettingValue::Number(v)) => Ok(SettingValue::Int(*v as i32)),
        (FieldType::Float, RawSettingValue::Number(v)) => Ok(SettingValue::Float(*v)),
        (FieldType::Enum, RawSettingValue::String(v)) => field
            .options
            .iter()
            .find(|option| option.token == v)
            .map(|option| SettingValue::Text(option.token))
            .ok_or(Kind::UnknownValue),
        _ => Err(Kind::WrongType),
    }
}

fn parse_app_rules(raw: &RawSettingValue) -> Result<AppRules, Kind> {
    let RawSettingValue::Array(entries) = raw else {
        return Err(Kind::WrongType);
    };
    // Compile directly in one pass; a failed candidate is dropped whole
    // and never reaches the staged transition.
    let mut rules = AppRules::default();
    for entry in entries {
        rules.insert(parse_app_rule_entry(entry)?);
    }
    Ok(rules)
}

fn parse_app_rule_entry(entry: &RawSettingValue) -> Result<AppRule, Kind> {
    let RawSettingValue::Object(fields) = entry else {
        return Err(Kind::WrongType);
    };
    let (mut key_raw, mut action_raw) = (None, None);
    for (name, value) in fields {
        match name.as_str() {
            "key" if key_raw.is_none() => key_raw = Some(value),
            "action" if action_raw.is_none() => action_raw = Some(value),
            _ => return Err(Kind::WrongType),
        }
    }
    let (Some(key_raw), Some(action_raw)) = (key_raw, action_raw) else {
        return Err(Kind::WrongType);
    };
    let RawSettingValue::Object(key_fields) = key_raw else {
        return Err(Kind::WrongType);
    };
    let (mut kind_raw, mut value_raw) = (None, None);
    for (name, value) in key_fields {
        match name.as_str() {
            "kind" if kind_raw.is_none() => kind_raw = Some(value),
            "value" if value_raw.is_none() => value_raw = Some(value),
            _ => return Err(Kind::WrongType),
        }
    }
    let (Some(kind_raw), Some(value_raw)) = (kind_raw, value_raw) else {
        return Err(Kind::WrongType);
    };
    // Shape first: all three leaves must be strings before token or range
    // validation, so malformed structure is always WrongType.
    let RawSettingValue::String(kind_token) = kind_raw else {
        return Err(Kind::WrongType);
    };
    let RawSettingValue::String(value) = value_raw else {
        return Err(Kind::WrongType);
    };
    let RawSettingValue::String(action_token) = action_raw else {
        return Err(Kind::WrongType);
    };
    if !matches!(kind_token.as_str(), "app-id" | "class" | "executable") {
        return Err(Kind::UnknownValue);
    }
    if value.is_empty() || value.len() > MAX_APP_RULE_VALUE_BYTES || value.contains('\0') {
        return Err(Kind::OutOfRange);
    }
    let action = match action_token.as_str() {
        "exclude" => AppRuleAction::Exclude,
        "float" => AppRuleAction::Float,
        _ => return Err(Kind::UnknownValue),
    };
    let key = match kind_token.as_str() {
        "app-id" => AppRuleKey::AppId(value.to_owned()),
        "class" => AppRuleKey::Class(value.to_owned()),
        "executable" => AppRuleKey::Executable(value.to_owned()),
        _ => unreachable!("validated app-rule kind token"),
    };
    Ok(AppRule { key, action })
}

fn equivalent_values(a: &[(String, RawSettingValue)], b: &[(String, RawSettingValue)]) -> bool {
    equivalent_pairs(a, b)
}

fn equivalent_pairs(a: &[(String, RawSettingValue)], b: &[(String, RawSettingValue)]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // Fast path: identical key order (also exact for duplicate names)
    // compares values once, with no allocation and no fallback recheck.
    if a.iter().zip(b).all(|((ka, _), (kb, _))| ka == kb) {
        return a
            .iter()
            .zip(b)
            .all(|((_, va), (_, vb))| equivalent_raw(va, vb));
    }
    // Reordered fields: stable-sort borrowed refs by name and compare
    // elementwise. Equal-name sequences keep occurrence order, so each
    // duplicate consumes its own slot without a quadratic scan.
    let mut sorted_a: Vec<&(String, RawSettingValue)> = a.iter().collect();
    let mut sorted_b: Vec<&(String, RawSettingValue)> = b.iter().collect();
    sorted_a.sort_by(|x, y| x.0.cmp(&y.0));
    sorted_b.sort_by(|x, y| x.0.cmp(&y.0));
    sorted_a
        .iter()
        .zip(sorted_b)
        .all(|((ka, va), (kb, vb))| ka == kb && equivalent_raw(va, vb))
}

fn equivalent_raw(a: &RawSettingValue, b: &RawSettingValue) -> bool {
    match (a, b) {
        (RawSettingValue::Number(a), RawSettingValue::Number(b)) => a == b,
        (RawSettingValue::Array(a), RawSettingValue::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equivalent_raw(a, b))
        }
        (RawSettingValue::Object(a), RawSettingValue::Object(b)) => equivalent_pairs(a, b),
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(scope: NativeSelectorScope, warp: bool) -> HostCapabilities {
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: false,
            birth_clear: true,
            native_selector_scope: scope,
            window_suppression: true,
            state_neutral_suppression: false,
            level_triggered_visibility: false,
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            warp,
            tiled_float_transfer: true,
            unavailable_facts: Vec::new(),
            detached_fullscreen_view: false,
            native_dynamic_roster: false,
            non_overlay_pager: false,
            clear_focus: false,
            attached_modal_dialogs: false,
        }
    }
    fn req(revision: u64, values: Vec<(&str, RawSettingValue)>) -> SettingsRequest {
        SettingsRequest {
            adapter: "a".into(),
            generation: "g".into(),
            request: format!("r{revision}"),
            revision,
            values: values.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        }
    }
    fn s(v: &str) -> RawSettingValue {
        RawSettingValue::String(v.into())
    }
    fn n(v: f64) -> RawSettingValue {
        RawSettingValue::Number(v)
    }
    fn key_obj(kind: RawSettingValue, value: RawSettingValue) -> RawSettingValue {
        RawSettingValue::Object(vec![("kind".into(), kind), ("value".into(), value)])
    }
    fn entry_obj(key: RawSettingValue, action: RawSettingValue) -> RawSettingValue {
        RawSettingValue::Object(vec![("key".into(), key), ("action".into(), action)])
    }
    fn app_rule(kind: &str, value: &str, action: &str) -> RawSettingValue {
        entry_obj(
            key_obj(s(kind), RawSettingValue::String(value.into())),
            s(action),
        )
    }
    fn dup_kind_entry(second_kind: &str) -> RawSettingValue {
        entry_obj(
            RawSettingValue::Object(vec![
                ("kind".into(), s("app-id")),
                ("kind".into(), s(second_kind)),
                ("value".into(), s("code")),
            ]),
            s("exclude"),
        )
    }

    #[test]
    fn startup_defaults_then_later_omission_keeps_last_good() {
        let mut state = SettingsState::default();
        let first = state.process(
            &req(1, vec![("gap", n(12.0))]),
            &caps(NativeSelectorScope::PerOutput, true),
        );
        assert_eq!(first.diagnostics.len(), 17);
        assert_eq!(
            state.requested[catalog::FIELD_OUTER_GAP],
            EffectiveSetting::Int(8)
        );
        let second = state.process(&req(2, vec![]), &caps(NativeSelectorScope::PerOutput, true));
        assert_eq!(second.diagnostics.len(), 18);
        assert!(second.diagnostics.iter().all(|d| d.kind == Kind::Missing));
        assert_eq!(
            state.requested[catalog::FIELD_INNER_GAP],
            EffectiveSetting::Int(12)
        );
    }

    #[test]
    fn seeded_float_default_retained_on_omission_overwritten_when_supplied_and_propagates() {
        let mut state = SettingsState::default();
        state.seed_float_default(catalog::FIELD_BORDER_RADIUS, 10.0);
        assert_eq!(
            state.effective[catalog::FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(10.0)
        );
        assert_eq!(
            state.requested[catalog::FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(10.0)
        );
        let c = caps(NativeSelectorScope::PerOutput, true);
        // An omitted border group retains the seed, not catalog 6.
        state.process(&req(1, vec![]), &c);
        assert_eq!(
            state.effective[catalog::FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(10.0)
        );
        // Seeds propagate onto a fresh state (the handshake reset).
        let mut fresh = SettingsState::default();
        state.apply_float_seeds_to(&mut fresh);
        assert_eq!(
            fresh.effective[catalog::FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(10.0)
        );
        // A valid supplied value overwrites the seed.
        state.process(&req(2, vec![("borderRadius", n(4.0))]), &c);
        assert_eq!(
            state.effective[catalog::FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(4.0)
        );
        // Once started, reseeding is a no-op.
        state.seed_float_default(catalog::FIELD_BORDER_RADIUS, 9.0);
        assert_eq!(
            state.effective[catalog::FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(4.0)
        );
    }

    #[test]
    fn revisions_are_idempotent_stale_or_reused_without_mutation() {
        let mut state = SettingsState::default();
        let c = caps(NativeSelectorScope::PerOutput, true);
        state.process(&req(2, vec![("gap", n(12.0))]), &c);
        let equivalent = req(
            2,
            vec![
                ("gap", n(12.0)),
                (
                    "extra",
                    RawSettingValue::Object(vec![
                        ("b".into(), n(-0.0)),
                        ("a".into(), RawSettingValue::Bool(true)),
                    ]),
                ),
            ],
        );
        // Different content at equal revision is rejected; same-content key ordering is checked separately below.
        assert_eq!(
            state.process(&equivalent, &c).status,
            SettingsStatus::RevisionReused
        );
        assert_eq!(
            state.process(&req(1, vec![]), &c).status,
            SettingsStatus::Stale
        );
        assert_eq!(
            state.requested[catalog::FIELD_INNER_GAP],
            EffectiveSetting::Int(12)
        );
        state.last_values = Some(vec![(
            "x".into(),
            RawSettingValue::Object(vec![
                ("a".into(), RawSettingValue::Bool(true)),
                ("b".into(), n(0.0)),
            ]),
        )]);
        state.revision = Some(3);
        state.last_diagnostics.clear();
        let same = req(
            3,
            vec![(
                "x",
                RawSettingValue::Object(vec![
                    ("b".into(), n(-0.0)),
                    ("a".into(), RawSettingValue::Bool(true)),
                ]),
            )],
        );
        assert_eq!(state.process(&same, &c).status, SettingsStatus::Accepted);
    }

    #[test]
    fn duplicate_revision_replays_diagnostics_with_new_request_correlation() {
        let mut state = SettingsState::default();
        let c = caps(NativeSelectorScope::PerOutput, true);
        let first = state.process(&req(1, vec![]), &c);
        assert_eq!(first.diagnostics.len(), 18);
        let mut duplicate = req(1, vec![]);
        duplicate.request = "redelivery".into();
        let replay = state.process(&duplicate, &c);
        assert_eq!(replay.request, "redelivery");
        assert_eq!(replay.diagnostics, first.diagnostics);
    }

    #[test]
    fn field_diagnostics_bounds_restart_and_support_precedence() {
        let mut state = SettingsState::default();
        let all_outputs = caps(NativeSelectorScope::AllOutputs, false);
        let first = state.process(
            &req(
                1,
                vec![
                    ("mode", s("per-output-local")),
                    ("cursorWarp", RawSettingValue::Bool(true)),
                    ("gap", n(100.0)),
                    ("outer", n(7.0)),
                    ("sameAxis", s("bad")),
                    ("defaultTiled", n(1.0)),
                ],
            ),
            &all_outputs,
        );
        assert!(first.diagnostics.contains(&diag("gap", Kind::OutOfRange)));
        assert!(
            first
                .diagnostics
                .contains(&diag("sameAxis", Kind::UnknownValue))
        );
        assert!(
            first
                .diagnostics
                .contains(&diag("defaultTiled", Kind::WrongType))
        );
        assert!(
            first
                .diagnostics
                .iter()
                .any(|d| d.key == "mode" && d.kind == Kind::UnsupportedMode)
        );
        assert!(
            first
                .diagnostics
                .iter()
                .any(|d| d.key == "cursorWarp" && d.kind == Kind::UnsupportedCapability)
        );
        assert_eq!(
            state.workspace_mode,
            crate::workspace_scope::WorkspaceMode::Shared
        );
        assert_eq!(
            state.requested[catalog::FIELD_OUTER_GAP],
            EffectiveSetting::Int(7)
        );
        let second = state.process(
            &req(2, vec![("mode", s("global-unique")), ("gap", n(9.0))]),
            &all_outputs,
        );
        assert_eq!(
            second
                .diagnostics
                .iter()
                .filter(|d| d.key == "mode")
                .count(),
            1
        );
        assert_eq!(
            second
                .diagnostics
                .iter()
                .find(|d| d.key == "mode")
                .unwrap()
                .kind,
            Kind::RestartRequired
        );
        assert_eq!(
            state.effective[catalog::FIELD_INNER_GAP],
            EffectiveSetting::Int(9)
        );
        assert_eq!(
            state.workspace_mode,
            crate::workspace_scope::WorkspaceMode::Shared
        );
        let third = state.process(&req(3, vec![("mode", s("global-unique"))]), &all_outputs);
        assert_eq!(
            third
                .diagnostics
                .iter()
                .find(|d| d.key == "mode")
                .unwrap()
                .kind,
            Kind::RestartRequired
        );
        assert_eq!(
            state.workspace_mode,
            crate::workspace_scope::WorkspaceMode::Shared
        );
    }

    #[test]
    fn primary_only_preserves_incompatible_requested_modes() {
        for mode in ["shared", "global-unique", "per-output-local"] {
            let mut state = SettingsState::default();
            let mut capabilities = caps(NativeSelectorScope::PrimaryOnly, true);
            let request = req(1, vec![("mode", s(mode))]);
            let reply = state.process(&request, &capabilities);
            assert_eq!(
                state.workspace_mode,
                crate::workspace_scope::WorkspaceMode::PerOutputLocal
            );
            assert_eq!(
                reply
                    .diagnostics
                    .contains(&diag("mode", Kind::UnsupportedMode)),
                mode != "per-output-local"
            );
            assert_eq!(
                state.requested[catalog::FIELD_WORKSPACE_MODE],
                EffectiveSetting::Enum(mode)
            );
            assert_eq!(
                state.effective[catalog::FIELD_WORKSPACE_MODE],
                EffectiveSetting::Enum(mode)
            );

            capabilities.host_owned = false;
            let mut unowned = SettingsState::default();
            let reply = unowned.process(&request, &capabilities);
            assert!(
                !reply
                    .diagnostics
                    .contains(&diag("mode", Kind::UnsupportedMode))
            );
            assert_eq!(
                unowned.workspace_mode,
                crate::workspace_scope::parse_workspace_mode(mode)
            );
        }
    }

    #[test]
    fn native_selector_scope_is_ignored_for_non_host_owned_adapters() {
        let mut state = SettingsState::default();
        let mut capabilities = caps(NativeSelectorScope::AllOutputs, true);
        capabilities.host_owned = false;
        let reply = state.process(&req(1, vec![("mode", s("global-unique"))]), &capabilities);
        assert!(
            !reply
                .diagnostics
                .iter()
                .any(|d| d.key == "mode" && d.kind == Kind::UnsupportedMode)
        );
        assert_eq!(
            state.workspace_mode,
            crate::workspace_scope::WorkspaceMode::GlobalUnique
        );
    }

    #[test]
    fn app_rules_leaf_compiles_all_kinds_omission_retains_and_empty_clears() {
        let mut state = SettingsState::default();
        assert_eq!(state.app_rules.lookup(Some("code"), None, None), None);
        let c = caps(NativeSelectorScope::PerOutput, true);
        let reply = state.process(
            &req(
                1,
                vec![(
                    "appRules",
                    RawSettingValue::Array(vec![
                        app_rule("app-id", "code", "exclude"),
                        app_rule("class", "Code", "float"),
                        app_rule("executable", "code", "float"),
                    ]),
                )],
            ),
            &c,
        );
        assert!(
            !reply.diagnostics.iter().any(|d| d.key == "appRules"),
            "{:?}",
            reply.diagnostics
        );
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(AppRuleAction::Exclude)
        );
        assert_eq!(
            state.app_rules.lookup(None, Some("Code"), None),
            Some(AppRuleAction::Float)
        );
        assert_eq!(
            state.app_rules.lookup(None, None, Some("code")),
            Some(AppRuleAction::Float)
        );
        assert_eq!(state.app_rules.lookup(None, Some("code"), None), None);

        let omitted = state.process(&req(2, vec![]), &c);
        assert!(
            !omitted.diagnostics.iter().any(|d| d.key == "appRules"),
            "omitted appRules stays silent: {:?}",
            omitted.diagnostics
        );
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(AppRuleAction::Exclude)
        );

        let cleared = state.process(
            &req(3, vec![("appRules", RawSettingValue::Array(vec![]))]),
            &c,
        );
        assert!(
            !cleared.diagnostics.iter().any(|d| d.key == "appRules"),
            "{:?}",
            cleared.diagnostics
        );
        assert_eq!(state.app_rules.lookup(Some("code"), None, None), None);

        let long_value = "a".repeat(4096);
        let boundary = state.process(
            &req(
                4,
                vec![(
                    "appRules",
                    RawSettingValue::Array(vec![app_rule("executable", &long_value, "float")]),
                )],
            ),
            &c,
        );
        assert!(
            !boundary.diagnostics.iter().any(|d| d.key == "appRules"),
            "{:?}",
            boundary.diagnostics
        );
        assert_eq!(
            state
                .app_rules
                .lookup(None, None, Some(long_value.as_str())),
            Some(AppRuleAction::Float)
        );
    }

    #[test]
    fn app_rules_invalid_entry_retains_whole_leaf_and_good_scalars_apply() {
        let mut state = SettingsState::default();
        let c = caps(NativeSelectorScope::PerOutput, true);
        state.process(
            &req(
                1,
                vec![
                    ("gap", n(12.0)),
                    (
                        "appRules",
                        RawSettingValue::Array(vec![app_rule("class", "Code", "float")]),
                    ),
                ],
            ),
            &c,
        );
        let reply = state.process(
            &req(
                2,
                vec![
                    ("gap", n(9.0)),
                    (
                        "appRules",
                        RawSettingValue::Array(vec![
                            app_rule("executable", "code", "exclude"),
                            app_rule("bogus-kind", "x", "float"),
                        ]),
                    ),
                ],
            ),
            &c,
        );
        let app_rules_diags: Vec<_> = reply
            .diagnostics
            .iter()
            .filter(|d| d.key == "appRules")
            .collect();
        assert_eq!(app_rules_diags.len(), 1, "{:?}", reply.diagnostics);
        assert_eq!(app_rules_diags[0].kind, Kind::UnknownValue);
        assert_eq!(
            state.requested[catalog::FIELD_INNER_GAP],
            EffectiveSetting::Int(9)
        );
        assert_eq!(
            state.app_rules.lookup(None, Some("Code"), None),
            Some(AppRuleAction::Float)
        );
        assert_eq!(state.app_rules.lookup(None, None, Some("code")), None);
    }

    #[test]
    fn app_rules_rejects_malformed_leaves_with_closed_kinds_and_retains_last_good() {
        let good_key = || key_obj(s("class"), s("Code"));
        let cases: Vec<(&str, RawSettingValue, Kind)> = vec![
            ("non-array string leaf", s("nope"), Kind::WrongType),
            (
                "non-array null leaf",
                RawSettingValue::Null,
                Kind::WrongType,
            ),
            (
                "entry not an object",
                RawSettingValue::Array(vec![s("x")]),
                Kind::WrongType,
            ),
            (
                "entry missing action",
                RawSettingValue::Array(vec![RawSettingValue::Object(vec![(
                    "key".into(),
                    good_key(),
                )])]),
                Kind::WrongType,
            ),
            (
                "entry unknown field",
                RawSettingValue::Array(vec![RawSettingValue::Object(vec![
                    ("key".into(), good_key()),
                    ("action".into(), s("float")),
                    ("note".into(), s("leak")),
                ])]),
                Kind::WrongType,
            ),
            (
                "entry duplicate action field",
                RawSettingValue::Array(vec![RawSettingValue::Object(vec![
                    ("key".into(), good_key()),
                    ("action".into(), s("float")),
                    ("action".into(), s("exclude")),
                ])]),
                Kind::WrongType,
            ),
            (
                "key not an object",
                RawSettingValue::Array(vec![entry_obj(s("code"), s("exclude"))]),
                Kind::WrongType,
            ),
            (
                "key missing value",
                RawSettingValue::Array(vec![entry_obj(
                    RawSettingValue::Object(vec![("kind".into(), s("class"))]),
                    s("float"),
                )]),
                Kind::WrongType,
            ),
            (
                "key unknown field",
                RawSettingValue::Array(vec![entry_obj(
                    RawSettingValue::Object(vec![
                        ("kind".into(), s("class")),
                        ("value".into(), s("Code")),
                        ("extra".into(), s("leak")),
                    ]),
                    s("float"),
                )]),
                Kind::WrongType,
            ),
            (
                "key duplicate kind field",
                RawSettingValue::Array(vec![dup_kind_entry("class")]),
                Kind::WrongType,
            ),
            (
                "kind non-string",
                RawSettingValue::Array(vec![entry_obj(key_obj(n(1.0), s("code")), s("float"))]),
                Kind::WrongType,
            ),
            (
                "kind unknown token",
                RawSettingValue::Array(vec![app_rule("app_id", "code", "float")]),
                Kind::UnknownValue,
            ),
            (
                "value non-string",
                RawSettingValue::Array(vec![entry_obj(
                    key_obj(s("class"), RawSettingValue::Bool(true)),
                    s("float"),
                )]),
                Kind::WrongType,
            ),
            (
                "value empty",
                RawSettingValue::Array(vec![app_rule("class", "", "float")]),
                Kind::OutOfRange,
            ),
            (
                "value over 4096 bytes",
                RawSettingValue::Array(vec![entry_obj(
                    key_obj(s("class"), RawSettingValue::String("a".repeat(4097))),
                    s("float"),
                )]),
                Kind::OutOfRange,
            ),
            (
                "value contains NUL",
                RawSettingValue::Array(vec![entry_obj(
                    key_obj(s("class"), RawSettingValue::String("a\0b".into())),
                    s("float"),
                )]),
                Kind::OutOfRange,
            ),
            (
                "action non-string",
                RawSettingValue::Array(vec![entry_obj(good_key(), n(1.0))]),
                Kind::WrongType,
            ),
            (
                "action unknown token",
                RawSettingValue::Array(vec![app_rule("class", "Code", "hide")]),
                Kind::UnknownValue,
            ),
        ];
        for (name, leaf, kind) in cases {
            let mut state = SettingsState::default();
            let c = caps(NativeSelectorScope::PerOutput, true);
            state.process(
                &req(
                    1,
                    vec![(
                        "appRules",
                        RawSettingValue::Array(vec![app_rule("class", "Code", "float")]),
                    )],
                ),
                &c,
            );
            let reply = state.process(&req(2, vec![("appRules", leaf)]), &c);
            let app_rules_diags: Vec<_> = reply
                .diagnostics
                .iter()
                .filter(|d| d.key == "appRules")
                .collect();
            assert_eq!(app_rules_diags.len(), 1, "{name}: {:?}", reply.diagnostics);
            assert_eq!(app_rules_diags[0].kind, kind, "{name}");
            assert_eq!(
                state.app_rules.lookup(None, Some("Code"), None),
                Some(AppRuleAction::Float),
                "{name} must retain the whole last-good leaf"
            );
            assert!(
                reply.diagnostics.iter().all(|d| {
                    d.key == "appRules"
                        || WIRE_FIELDS.iter().any(|(wire, _)| *wire == d.key.as_str())
                }),
                "{name} leaked a diagnostic key: {:?}",
                reply.diagnostics
            );
        }
    }

    #[test]
    fn app_rules_revision_semantics_and_atomic_prepare_commit() {
        let mut state = SettingsState::default();
        let c = caps(NativeSelectorScope::PerOutput, true);
        let request = req(
            1,
            vec![(
                "appRules",
                RawSettingValue::Array(vec![app_rule("app-id", "code", "exclude")]),
            )],
        );
        let (reply, transition) = state.prepare(&request, &c);
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            None,
            "prepare must not mutate before commit"
        );
        let transition = transition.expect("accepted candidate stages a transition");
        state.commit_prepared(transition, &request.values, &reply.diagnostics);
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(AppRuleAction::Exclude)
        );

        // A prepared-but-discarded transition leaves the leaf untouched.
        let clearing = req(2, vec![("appRules", RawSettingValue::Array(vec![]))]);
        let (_, discarded) = state.prepare(&clearing, &c);
        drop(discarded);
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(AppRuleAction::Exclude)
        );

        let replay = state.process(&request, &c);
        assert_eq!(replay.status, SettingsStatus::Accepted);
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(AppRuleAction::Exclude)
        );
        let reused = state.process(
            &req(1, vec![("appRules", RawSettingValue::Array(vec![]))]),
            &c,
        );
        assert_eq!(reused.status, SettingsStatus::RevisionReused);
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(AppRuleAction::Exclude)
        );
        let stale = state.process(&req(0, vec![]), &c);
        assert_eq!(stale.status, SettingsStatus::Stale);
        assert_eq!(
            state.app_rules.lookup(Some("code"), None, None),
            Some(AppRuleAction::Exclude)
        );
    }

    #[test]
    fn app_rules_repeated_malformed_duplicate_object_is_idempotent() {
        let mut state = SettingsState::default();
        let c = caps(NativeSelectorScope::PerOutput, true);
        let first = state.process(
            &req(
                1,
                vec![(
                    "appRules",
                    RawSettingValue::Array(vec![dup_kind_entry("app-id")]),
                )],
            ),
            &c,
        );
        assert!(
            first
                .diagnostics
                .contains(&diag("appRules", Kind::WrongType)),
            "{:?}",
            first.diagnostics
        );
        // Exact redelivery of the malformed duplicate object replays.
        let replay = state.process(
            &req(
                1,
                vec![(
                    "appRules",
                    RawSettingValue::Array(vec![dup_kind_entry("app-id")]),
                )],
            ),
            &c,
        );
        assert_eq!(replay.status, SettingsStatus::Accepted);
        assert_eq!(replay.diagnostics, first.diagnostics);
        // Changed duplicate content at the same revision is not equivalent.
        let changed = state.process(
            &req(
                1,
                vec![(
                    "appRules",
                    RawSettingValue::Array(vec![dup_kind_entry("class")]),
                )],
            ),
            &c,
        );
        assert_eq!(changed.status, SettingsStatus::RevisionReused);
    }

    #[test]
    fn removed_anchor_fallback_is_unknown_field_and_retains_valid_siblings() {
        for removed_value in ["no-search", "closest-splittable-relative"] {
            let mut state = SettingsState::default();
            let reply = state.process(
                &req(
                    1,
                    vec![("anchorFallback", s(removed_value)), ("gap", n(12.0))],
                ),
                &caps(NativeSelectorScope::PerOutput, true),
            );
            assert_eq!(reply.status, SettingsStatus::Accepted);
            assert!(
                reply
                    .diagnostics
                    .contains(&diag("anchorFallback", Kind::UnknownField)),
                "removed anchorFallback ({removed_value}) must report UnknownField: {:?}",
                reply.diagnostics
            );
            assert_eq!(
                state.requested[catalog::FIELD_INNER_GAP],
                EffectiveSetting::Int(12)
            );
            assert_eq!(
                state.effective[catalog::FIELD_INNER_GAP],
                EffectiveSetting::Int(12)
            );
        }
    }

    #[test]
    fn removed_no_space_result_is_unknown_field_and_retains_valid_siblings() {
        for removed_value in ["float", "allow-overlap"] {
            let mut state = SettingsState::default();
            let reply = state.process(
                &req(
                    1,
                    vec![("noSpaceResult", s(removed_value)), ("gap", n(12.0))],
                ),
                &caps(NativeSelectorScope::PerOutput, true),
            );
            assert_eq!(reply.status, SettingsStatus::Accepted);
            assert!(
                reply
                    .diagnostics
                    .contains(&diag("noSpaceResult", Kind::UnknownField)),
                "removed noSpaceResult ({removed_value}) must report UnknownField: {:?}",
                reply.diagnostics
            );
            assert_eq!(
                state.requested[catalog::FIELD_INNER_GAP],
                EffectiveSetting::Int(12)
            );
            assert_eq!(
                state.effective[catalog::FIELD_INNER_GAP],
                EffectiveSetting::Int(12)
            );
        }
    }
}
