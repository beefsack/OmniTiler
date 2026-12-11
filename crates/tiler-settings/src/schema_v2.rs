//! Unified portable settings JSON v2 document.
//!
//! The envelope is `{ "version": 2, "revision": <u64>, ...portable }`.
//! Portable paths are derived from the dotted catalog field IDs by keeping
//! the exact tokens, hyphens included: `gaps.inner`, `move.same-axis`,
//! `pager.highlight.color`, and so on. Only catalog leaves plus the
//! [`ShortcutSettings`] section are persisted; per-app, update-check, and
//! host-only shapes belong to their first real backend consumer.
//!
//! Catalog values live in one private sparse map keyed by the catalog ID.
//! Absent entries are the authoritative `FieldDef::default`, so defaults,
//! validation, parsing, serialization, lookup, and diffing all iterate
//! `tiler_core::settings_catalog::ALL_FIELDS` exactly once per concern instead
//! of mirroring fields per section.
//!
//! Parsing is field-local: a malformed leaf is reported in
//! [`SettingsRefusal`] and keeps the supplied defaults (catalog defaults for a
//! normal load), while valid siblings survive. Values are never clamped.
//! Envelope damage and unknown versions are document-level failures handled by
//! `storage`; unknown extra keys are ignored for forward compatibility and are
//! not persisted by this module.
//!
//! Shortcut validation uses `tiler_core::shortcuts`: profile, conflict mode,
//! primary role, action tokens, and canonical chords. The schema does not
//! resolve host capabilities or physical collisions; that stays with the
//! backend's `resolve_keymap` / `detect_duplicates` step.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use tiler_core::settings_catalog::{self as catalog, FieldDef, FieldType, SettingValue, Timing};
use tiler_core::shortcuts::{
    ActionId, Chord, ConflictMode, PrimaryModifierRole, ShortcutOverrides, ShortcutProfile,
};

use crate::shortcuts::HostPlatform;

/// Supported JSON document version.
pub const SETTINGS_SCHEMA_VERSION: u32 = 2;

/// Opaque optimistic-concurrency token for one settings backend.
///
/// Equality is semantic only: tokens compare equal when they were minted by
/// the same backend constructor over the same observed state, and never
/// across backends. The payload is not exposed; callers must not order,
/// serialize, or arithmetic on a token. JSON v2 tokens are minted by
/// `storage` loads/saves; the KDE/GNOME constructors are reserved for those
/// backends' future native implementations (no hashing or native storage
/// happens here) and exist so the shared host-backend trait can name one
/// token type across all hosts.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RevisionToken {
    kind: RevisionTokenKind,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum RevisionTokenKind {
    JsonV2(u64),
    KdeKwinrcDigest([u8; 32]),
    GnomeSchemaDigest([u8; 32]),
}

impl RevisionToken {
    /// Token backed by the persisted JSON v2 `revision` (`0` = missing file).
    #[must_use]
    pub fn json_v2(revision: u64) -> Self {
        Self {
            kind: RevisionTokenKind::JsonV2(revision),
        }
    }

    /// Token backed by a digest of the `kwinrc` groups OmniTiler owns.
    /// Reserved for the future KDE backend; pass the backend's digest of the
    /// owned groups as observed at load time.
    #[must_use]
    pub fn kde_kwinrc_digest(digest: [u8; 32]) -> Self {
        Self {
            kind: RevisionTokenKind::KdeKwinrcDigest(digest),
        }
    }

    /// Token backed by a digest of the OmniTiler GSettings schema keys.
    /// Reserved for the future GNOME backend; pass the backend's digest of
    /// the schema keys as observed at load time.
    #[must_use]
    pub fn gnome_schema_digest(digest: [u8; 32]) -> Self {
        Self {
            kind: RevisionTokenKind::GnomeSchemaDigest(digest),
        }
    }

    /// The persisted revision behind a JSON v2 token; `None` for native
    /// backend tokens. Crate-private: the numeric projection is published
    /// only through the JSON storage adapter seam (`storage::json_revision`),
    /// never on the generic token type.
    #[must_use]
    pub(crate) fn json_revision(&self) -> Option<u64> {
        match self.kind {
            RevisionTokenKind::JsonV2(revision) => Some(revision),
            RevisionTokenKind::KdeKwinrcDigest(_) | RevisionTokenKind::GnomeSchemaDigest(_) => None,
        }
    }
}

impl fmt::Debug for RevisionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Name the backend kind only; the payload is opaque.
        f.write_str(match self.kind {
            RevisionTokenKind::JsonV2(_) => "RevisionToken(json-v2)",
            RevisionTokenKind::KdeKwinrcDigest(_) => "RevisionToken(kde-kwinrc-digest)",
            RevisionTokenKind::GnomeSchemaDigest(_) => "RevisionToken(gnome-schema-digest)",
        })
    }
}

/// One refused document leaf, with the dotted catalog/JSON path and a
/// UI-readable reason. Paths follow the document shape, for example
/// `border.width` or `shortcuts.overrides.focus-left[1]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsRefusal {
    pub path: String,
    pub reason: String,
}

impl SettingsRefusal {
    /// Build one refusal. `path` and `reason` are escaped to one bounded
    /// UI-readable line.
    #[must_use]
    pub fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: bounded_path(path.into()),
            reason: bounded_reason(reason.into()),
        }
    }
}

impl fmt::Display for SettingsRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.reason)
    }
}

const MAX_REASON_CHARS: usize = 240;
const MAX_PATH_CHARS: usize = 240;

fn bounded_reason(reason: String) -> String {
    bounded_line(reason, MAX_REASON_CHARS)
}

fn bounded_path(path: String) -> String {
    bounded_line(path, MAX_PATH_CHARS)
}

/// Escape control characters so a refusal always renders as one line, then cap
/// it at `limit` characters with a trailing ellipsis.
fn bounded_line(text: String, limit: usize) -> String {
    let mut count = 0usize;
    let already_safe = text.chars().all(|character| {
        count += 1;
        count <= limit && !character.is_control()
    });
    if already_safe {
        return text;
    }
    bounded_chars(text.chars(), limit)
}

/// Stream `chars` into an escaped single-line value bounded to `limit`
/// characters, reading only enough input to fill the cap and detect truncation.
fn bounded_chars(chars: impl Iterator<Item = char>, limit: usize) -> String {
    let mut bounded = String::with_capacity(limit);
    let mut count = 0usize;
    let mut truncated = false;
    'input: for character in chars {
        if character.is_control() {
            for escaped in character.escape_default() {
                if count == limit {
                    truncated = true;
                    break 'input;
                }
                bounded.push(escaped);
                count += 1;
            }
        } else {
            if count == limit {
                truncated = true;
                break;
            }
            bounded.push(character);
            count += 1;
        }
    }
    if truncated {
        let keep = limit - 3;
        let boundary = bounded
            .char_indices()
            .nth(keep)
            .map_or(bounded.len(), |(index, _)| index);
        bounded.truncate(boundary);
        bounded.push_str("...");
    }
    bounded
}

/// Bound a trusted literal prefix followed by an untrusted token without
/// materializing the full token concatenation first.
fn bounded_prefixed_path(prefix: &str, token: &str) -> String {
    bounded_chars(prefix.chars().chain(token.chars()), MAX_PATH_CHARS)
}

// ---------------------------------------------------------------------------
// Catalog-backed portable values
// ---------------------------------------------------------------------------

/// One typed portable value. `Text` carries enum tokens and color strings.
#[derive(Debug, Clone, PartialEq)]
pub enum PortableValue {
    Bool(bool),
    Int(i32),
    Float(f64),
    Text(String),
}

/// `shortcuts` section.
///
/// Stored chords are logical/canonical (`Primary+Shift+1`), never host names.
/// An absent action inherits the profile, an empty array disables it, and a
/// nonempty array is the exact ordered override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSettings {
    pub profile: ShortcutProfile,
    pub conflict_mode: ConflictMode,
    pub primary_modifier: PrimaryModifierRole,
    pub overrides: ShortcutOverrides,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        Self {
            profile: ShortcutProfile::default(),
            conflict_mode: ConflictMode::default(),
            // Schema seed only. Host code must use
            // [`PortableSettingsV2::platform_default`] so macOS gets Control
            // while Linux/Windows get the fixed Super role.
            primary_modifier: PrimaryModifierRole::Control,
            overrides: ShortcutOverrides::new(),
        }
    }
}

impl ShortcutSettings {
    fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("profile".to_owned(), Value::from(self.profile.as_str()));
        map.insert(
            "conflict_mode".to_owned(),
            Value::from(self.conflict_mode.as_str()),
        );
        map.insert(
            "primary_modifier".to_owned(),
            Value::from(self.primary_modifier.as_str()),
        );
        let mut overrides = Map::new();
        for (action, chords) in &self.overrides {
            let chords = chords
                .iter()
                .map(|chord| Value::String((*chord).format_canonical()))
                .collect();
            overrides.insert(action.as_str().to_owned(), Value::Array(chords));
        }
        map.insert("overrides".to_owned(), Value::Object(overrides));
        Value::Object(map)
    }
}

impl Serialize for ShortcutSettings {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.to_json_value().serialize(serializer)
    }
}

/// Catalog-only staged edits, type-separated from [`ShortcutSettings`].
///
/// This is the ordinary-settings draft handed to the ordinary save lane: it
/// reuses the same sparse catalog storage as [`PortableSettingsV2`] but has
/// no shortcut section, so an ordinary save cannot express — and therefore
/// cannot leak — staged shortcut edits into the persisted document. Absent
/// entries are the authoritative `FieldDef::default`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrdinarySettingsDraft {
    values: BTreeMap<&'static str, PortableValue>,
}

impl OrdinarySettingsDraft {
    /// Effective value for one catalog leaf. Unknown IDs return `None`.
    #[must_use]
    pub fn get(&self, field_id: &str) -> Option<PortableValue> {
        let field = catalog::find_field(field_id)?;
        Some(self.effective(field))
    }

    /// Effective boolean for one catalog leaf; `None` for unknown or non-bool.
    #[must_use]
    pub fn get_bool(&self, field_id: &str) -> Option<bool> {
        match self.get(field_id)? {
            PortableValue::Bool(value) => Some(value),
            _ => None,
        }
    }

    /// Effective integer for one catalog leaf; `None` for unknown or non-int.
    #[must_use]
    pub fn get_int(&self, field_id: &str) -> Option<i32> {
        match self.get(field_id)? {
            PortableValue::Int(value) => Some(value),
            _ => None,
        }
    }

    /// Effective number for one catalog leaf; `None` for unknown or non-float.
    #[must_use]
    pub fn get_float(&self, field_id: &str) -> Option<f64> {
        match self.get(field_id)? {
            PortableValue::Float(value) => Some(value),
            _ => None,
        }
    }

    /// Effective text token/color for one catalog leaf; `None` for unknown or
    /// non-text.
    #[must_use]
    pub fn get_text(&self, field_id: &str) -> Option<String> {
        match self.get(field_id)? {
            PortableValue::Text(value) => Some(value),
            _ => None,
        }
    }

    /// Validate and store one catalog value. Wrong types, unknown IDs,
    /// malformed colors, unknown enum tokens, and out-of-range numbers refuse
    /// without changing the draft or clamping.
    pub fn set(&mut self, field_id: &str, value: PortableValue) -> Result<(), SettingsRefusal> {
        let Some(field) = catalog::find_field(field_id) else {
            return Err(SettingsRefusal::new(field_id, "unknown settings field"));
        };
        if let Err(reason) = validate_portable(field, &value) {
            return Err(SettingsRefusal::new(field.id, reason));
        }
        if value == catalog_default(field) {
            self.values.remove(field.id);
        } else {
            self.values.insert(field.id, value);
        }
        Ok(())
    }

    /// Validated boolean setter.
    pub fn set_bool(&mut self, field_id: &str, value: bool) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Bool(value))
    }

    /// Validated integer setter.
    pub fn set_int(&mut self, field_id: &str, value: i32) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Int(value))
    }

    /// Validated number setter.
    pub fn set_float(&mut self, field_id: &str, value: f64) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Float(value))
    }

    /// Validated text token/color setter.
    pub fn set_text(
        &mut self,
        field_id: &str,
        value: impl Into<String>,
    ) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Text(value.into()))
    }

    /// Validate every effective catalog value. Shortcut chords are not part
    /// of this draft and are never validated here. Empty = valid. Values are
    /// never clamped.
    #[must_use]
    pub fn validate(&self) -> Vec<SettingsRefusal> {
        let mut refusals = Vec::new();
        for field in catalog::ALL_FIELDS {
            let value = self.effective(field);
            if let Err(reason) = validate_portable(field, &value) {
                refusals.push(SettingsRefusal::new(field.id, reason));
            }
        }
        refusals
    }

    fn effective(&self, field: &FieldDef) -> PortableValue {
        self.values
            .get(field.id)
            .cloned()
            .unwrap_or_else(|| catalog_default(field))
    }

    fn to_json_map(&self) -> Map<String, Value> {
        let mut root = Map::new();
        for field in catalog::ALL_FIELDS {
            insert_path(&mut root, field.id, portable_to_json(self.effective(field)));
        }
        root
    }
}

/// Portable settings in the settled JSON v2 nesting.
///
/// Catalog values are sparse: absent means the catalog default. Read with
/// [`PortableSettingsV2::get`] (or the typed getters) and write with
/// [`PortableSettingsV2::set`] (or the typed setters), which validates through
/// the shared catalog without clamping. This is the combined loaded view;
/// staged edits go through the type-separated [`OrdinarySettingsDraft`] and
/// [`ShortcutSettings`] lanes instead of mutating a loaded document before a
/// combined save.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PortableSettingsV2 {
    ordinary: OrdinarySettingsDraft,
    pub shortcuts: ShortcutSettings,
}

impl PortableSettingsV2 {
    /// Host-aware seed for a missing file or a fresh in-memory document.
    ///
    /// Catalog leaves stay at their shared defaults; only the shortcut primary
    /// role follows the host capability policy, so macOS seeds Control while
    /// Linux/Windows seed their fixed Super role.
    #[must_use]
    pub fn platform_default(host: HostPlatform) -> Self {
        let shortcuts = ShortcutSettings {
            primary_modifier: host.capabilities().default_primary_role,
            ..ShortcutSettings::default()
        };
        Self::from_parts(OrdinarySettingsDraft::default(), shortcuts)
    }

    pub(crate) fn from_parts(ordinary: OrdinarySettingsDraft, shortcuts: ShortcutSettings) -> Self {
        Self {
            ordinary,
            shortcuts,
        }
    }

    /// Catalog-only copy of this document for the ordinary save lane. The
    /// shortcut section is deliberately not carried over.
    #[must_use]
    pub fn ordinary_draft(&self) -> OrdinarySettingsDraft {
        self.ordinary.clone()
    }

    /// Effective value for one catalog leaf. Unknown IDs return `None`.
    #[must_use]
    pub fn get(&self, field_id: &str) -> Option<PortableValue> {
        self.ordinary.get(field_id)
    }

    /// Effective boolean for one catalog leaf; `None` for unknown or non-bool.
    #[must_use]
    pub fn get_bool(&self, field_id: &str) -> Option<bool> {
        match self.get(field_id)? {
            PortableValue::Bool(value) => Some(value),
            _ => None,
        }
    }

    /// Effective integer for one catalog leaf; `None` for unknown or non-int.
    #[must_use]
    pub fn get_int(&self, field_id: &str) -> Option<i32> {
        match self.get(field_id)? {
            PortableValue::Int(value) => Some(value),
            _ => None,
        }
    }

    /// Effective number for one catalog leaf; `None` for unknown or non-float.
    #[must_use]
    pub fn get_float(&self, field_id: &str) -> Option<f64> {
        match self.get(field_id)? {
            PortableValue::Float(value) => Some(value),
            _ => None,
        }
    }

    /// Effective text token/color for one catalog leaf; `None` for unknown or
    /// non-text.
    #[must_use]
    pub fn get_text(&self, field_id: &str) -> Option<String> {
        match self.get(field_id)? {
            PortableValue::Text(value) => Some(value),
            _ => None,
        }
    }

    /// Validate and store one catalog value. Wrong types, unknown IDs,
    /// malformed colors, unknown enum tokens, and out-of-range numbers refuse
    /// without changing the document or clamping.
    pub fn set(&mut self, field_id: &str, value: PortableValue) -> Result<(), SettingsRefusal> {
        self.ordinary.set(field_id, value)
    }

    /// Validated boolean setter.
    pub fn set_bool(&mut self, field_id: &str, value: bool) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Bool(value))
    }

    /// Validated integer setter.
    pub fn set_int(&mut self, field_id: &str, value: i32) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Int(value))
    }

    /// Validated number setter.
    pub fn set_float(&mut self, field_id: &str, value: f64) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Float(value))
    }

    /// Validated text token/color setter.
    pub fn set_text(
        &mut self,
        field_id: &str,
        value: impl Into<String>,
    ) -> Result<(), SettingsRefusal> {
        self.set(field_id, PortableValue::Text(value.into()))
    }

    fn effective(&self, field: &FieldDef) -> PortableValue {
        self.ordinary.effective(field)
    }

    /// Validate every effective catalog value and the shortcut chords. Empty =
    /// valid. Values are never clamped. Host capability and physical-collision
    /// policy deliberately stays out of schema validation.
    #[must_use]
    pub fn validate(&self) -> Vec<SettingsRefusal> {
        let mut refusals = self.ordinary.validate();
        validate_chords(&self.shortcuts, &mut refusals);
        refusals
    }

    /// Compare the stored portable layer with `after` and classify catalog
    /// changes by their declared [`Timing`]. Shortcut changes are separate
    /// because they are not catalog fields.
    #[must_use]
    pub fn diff(&self, after: &Self) -> SettingsDiff {
        diff(self, after)
    }

    fn to_json_value(&self) -> Value {
        let mut root = self.ordinary.to_json_map();
        root.insert("shortcuts".to_owned(), self.shortcuts.to_json_value());
        Value::Object(root)
    }
}

impl Serialize for PortableSettingsV2 {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.to_json_value().serialize(serializer)
    }
}

fn catalog_default(field: &FieldDef) -> PortableValue {
    match field.default {
        SettingValue::Bool(value) => PortableValue::Bool(value),
        SettingValue::Int(value) => PortableValue::Int(value),
        SettingValue::Float(value) => PortableValue::Float(value),
        SettingValue::Text(value) => PortableValue::Text(value.to_owned()),
    }
}

fn portable_to_json(value: PortableValue) -> Value {
    match value {
        PortableValue::Bool(value) => Value::Bool(value),
        PortableValue::Int(value) => Value::from(value),
        PortableValue::Float(value) => serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        PortableValue::Text(value) => Value::String(value),
    }
}

fn insert_path(root: &mut Map<String, Value>, field_id: &'static str, value: Value) {
    let segments: Vec<&str> = field_id.split('.').collect();
    let Some((leaf, parents)) = segments.split_last() else {
        return;
    };
    let mut current = root;
    for parent in parents {
        let entry = current
            .entry((*parent).to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(next) = entry.as_object_mut() else {
            return;
        };
        current = next;
    }
    current.insert((*leaf).to_owned(), value);
}

// ---------------------------------------------------------------------------
// Field validation and JSON conversion
// ---------------------------------------------------------------------------

fn wrong_type_reason(field: &FieldDef) -> &'static str {
    match field.field_type {
        FieldType::Bool => "must be true or false",
        FieldType::Int => "must be an integer",
        FieldType::Float => "must be a number",
        FieldType::ColorRgb => "must be a #rrggbb string",
        FieldType::ColorArgb => "must be a #aarrggbb string",
        FieldType::Enum => "must be a string",
    }
}

fn validity_reason(field: &FieldDef, reason: &'static str) -> String {
    match reason {
        "unknown token" => {
            let allowed: Vec<&str> = field.options.iter().map(|option| option.token).collect();
            format!("unknown token; expected one of: {}", allowed.join(", "))
        }
        "below minimum" => match field.min_int {
            Some(bound) => format!("below minimum {bound}"),
            None => match field.min_float {
                Some(bound) => format!("below minimum {bound}"),
                None => reason.to_owned(),
            },
        },
        "above maximum" => match field.max_int {
            Some(bound) => format!("above maximum {bound}"),
            None => match field.max_float {
                Some(bound) => format!("above maximum {bound}"),
                None => reason.to_owned(),
            },
        },
        other => other.to_owned(),
    }
}

fn validate_portable(field: &FieldDef, value: &PortableValue) -> Result<(), String> {
    match (field.field_type, value) {
        (FieldType::Bool, PortableValue::Bool(_)) => Ok(()),
        (FieldType::Int, PortableValue::Int(value)) => {
            match catalog::validate_field_value(field, &SettingValue::Int(*value)) {
                catalog::Validity::Valid => Ok(()),
                catalog::Validity::Invalid(reason) => Err(validity_reason(field, reason)),
            }
        }
        (FieldType::Float, PortableValue::Float(value)) => {
            match catalog::validate_field_value(field, &SettingValue::Float(*value)) {
                catalog::Validity::Valid => Ok(()),
                catalog::Validity::Invalid(reason) => Err(validity_reason(field, reason)),
            }
        }
        (
            FieldType::ColorRgb | FieldType::ColorArgb | FieldType::Enum,
            PortableValue::Text(text),
        ) => match catalog::validate_text(field, text) {
            catalog::Validity::Valid => Ok(()),
            catalog::Validity::Invalid(reason) => Err(validity_reason(field, reason)),
        },
        _ => Err(wrong_type_reason(field).to_owned()),
    }
}

fn json_leaf(field: &FieldDef, value: &Value) -> Result<PortableValue, String> {
    let portable = match field.field_type {
        FieldType::Bool => value
            .as_bool()
            .map(PortableValue::Bool)
            .ok_or_else(|| wrong_type_reason(field).to_owned())?,
        FieldType::Int => {
            let number = value
                .as_i64()
                .ok_or_else(|| wrong_type_reason(field).to_owned())?;
            let number =
                i32::try_from(number).map_err(|_| "must fit in a 32-bit integer".to_owned())?;
            PortableValue::Int(number)
        }
        FieldType::Float => value
            .as_f64()
            .map(PortableValue::Float)
            .ok_or_else(|| wrong_type_reason(field).to_owned())?,
        FieldType::ColorRgb | FieldType::ColorArgb | FieldType::Enum => value
            .as_str()
            .map(|text| PortableValue::Text(text.to_owned()))
            .ok_or_else(|| wrong_type_reason(field).to_owned())?,
    };
    validate_portable(field, &portable)?;
    Ok(portable)
}

/// Validate one staged shortcut section on its own (the shortcut save lane).
pub(crate) fn validate_shortcut_settings(shortcuts: &ShortcutSettings) -> Vec<SettingsRefusal> {
    let mut refusals = Vec::new();
    validate_chords(shortcuts, &mut refusals);
    refusals
}

fn validate_chords(shortcuts: &ShortcutSettings, refusals: &mut Vec<SettingsRefusal>) {
    for (action, chords) in &shortcuts.overrides {
        for (index, chord) in chords.iter().enumerate() {
            let canonical = (*chord).format_canonical();
            match Chord::parse(&canonical) {
                Ok(parsed) if parsed == *chord => {}
                _ => refusals.push(SettingsRefusal::new(
                    format!("shortcuts.overrides.{}[{index}]", action.as_str()),
                    "chord is not canonical or is not a valid physical chord",
                )),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Document parsing
// ---------------------------------------------------------------------------

/// Document-level parse failure. Leaf failures are [`SettingsRefusal`]s
/// instead, so valid siblings survive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DocumentError {
    Corrupt(String),
    UnknownVersion(u64),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedDocument {
    pub(crate) settings: PortableSettingsV2,
    pub(crate) revision: u64,
    pub(crate) refusals: Vec<SettingsRefusal>,
}

/// Borrowed top-level envelope for the save/reset lanes: the persisted
/// revision plus every top-level section as a borrowed raw fragment.
///
/// Keys are `Cow`: borrowed for plain keys, owned only when serde_json had
/// to unescape a key (e.g. `"\u0076ersion"`), which a borrowed `&str` key
/// cannot represent. Values always borrow the input text.
///
/// Callers must classify with [`envelope_revision`] first: the raw scanner
/// alone is more lenient than `Value` validation (number range, string
/// escapes such as lone surrogates, nesting depth), so byte preservation
/// via this envelope is only sound on already-validated input. The typed
/// load path does not use it and retains no raw fragments.
#[derive(Debug)]
pub(crate) struct RawEnvelope<'a> {
    pub(crate) revision: u64,
    pub(crate) sections: BTreeMap<Cow<'a, str>, &'a RawValue>,
}

pub(crate) fn parse_envelope(text: &str) -> Result<RawEnvelope<'_>, DocumentError> {
    let sections: BTreeMap<Cow<'_, str>, &RawValue> =
        serde_json::from_str(text).map_err(|error| {
            DocumentError::Corrupt(bounded_reason(format!("invalid JSON: {error}")))
        })?;
    let version = raw_envelope_u64(&sections, "version")?;
    if version != u64::from(SETTINGS_SCHEMA_VERSION) {
        return Err(DocumentError::UnknownVersion(version));
    }
    let revision = raw_envelope_u64(&sections, "revision")?;
    Ok(RawEnvelope { revision, sections })
}

fn raw_envelope_u64(
    sections: &BTreeMap<Cow<'_, str>, &RawValue>,
    key: &str,
) -> Result<u64, DocumentError> {
    let Some(raw) = sections.get(key) else {
        return Err(DocumentError::Corrupt(format!("missing `{key}`")));
    };
    serde_json::from_str::<u64>(raw.get())
        .map_err(|_| DocumentError::Corrupt(format!("`{key}` must be a non-negative integer")))
}

/// The one envelope classification shared by typed load, both save lanes,
/// and Backup & Reset: UTF-8, full JSON validity, object root, supported
/// `version`, non-negative integer `revision`. Returns the revision.
///
/// This is a full `Value` parse, so every number, string escape, and
/// nesting level is validated exactly as typed load validates it — the
/// save/reset lanes therefore cannot classify a document valid that load
/// would refuse (or vice versa). Disagreement between lanes is impossible
/// by construction; the borrowed raw parse afterwards only recovers
/// byte-exact fragments from already-validated text.
pub(crate) fn envelope_revision(bytes: &[u8]) -> Result<u64, DocumentError> {
    let (_root, revision) = parse_root_value(bytes)?;
    Ok(revision)
}

fn parse_root_value(bytes: &[u8]) -> Result<(Map<String, Value>, u64), DocumentError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| DocumentError::Corrupt("settings file is not valid UTF-8".to_owned()))?;
    let root: Value = serde_json::from_str(text).map_err(|error| {
        DocumentError::Corrupt(bounded_reason(format!("invalid JSON: {error}")))
    })?;
    let Value::Object(root) = root else {
        return Err(DocumentError::Corrupt(
            "settings root must be a JSON object".to_owned(),
        ));
    };
    let version = envelope_u64(&root, "version")?;
    if version != u64::from(SETTINGS_SCHEMA_VERSION) {
        return Err(DocumentError::UnknownVersion(version));
    }
    let revision = envelope_u64(&root, "revision")?;
    Ok((root, revision))
}

pub(crate) fn parse_document(
    bytes: &[u8],
    defaults: &PortableSettingsV2,
) -> Result<ParsedDocument, DocumentError> {
    let (root, revision) = parse_root_value(bytes)?;

    // Catalog leaves absent from the file are always the shared catalog
    // defaults. `defaults` only seeds the host shortcut section, so an invalid
    // or absent leaf can never inherit a stale catalog value.
    let mut ordinary = OrdinarySettingsDraft::default();
    let mut refusals = Vec::new();
    let mut reported_sections = BTreeSet::new();
    for field in catalog::ALL_FIELDS {
        let segments: Vec<&str> = field.id.split('.').collect();
        match lookup(&root, &segments) {
            Ok(None) => {}
            Ok(Some(value)) => match json_leaf(field, value) {
                Ok(value) => {
                    if value == catalog_default(field) {
                        ordinary.values.remove(field.id);
                    } else {
                        ordinary.values.insert(field.id, value);
                    }
                }
                Err(reason) => refusals.push(SettingsRefusal::new(field.id, reason)),
            },
            Err(section_path) => {
                if reported_sections.insert(section_path.clone()) {
                    refusals.push(SettingsRefusal::new(section_path, "must be a JSON object"));
                }
            }
        }
    }

    let mut shortcuts = defaults.shortcuts.clone();
    match root.get("shortcuts") {
        None => {}
        Some(Value::Object(map)) => {
            shortcuts = parse_shortcuts(map, &shortcuts, &mut refusals);
        }
        Some(_) => refusals.push(SettingsRefusal::new("shortcuts", "must be a JSON object")),
    }

    Ok(ParsedDocument {
        settings: PortableSettingsV2::from_parts(ordinary, shortcuts),
        revision,
        refusals,
    })
}

fn envelope_u64(root: &Map<String, Value>, key: &str) -> Result<u64, DocumentError> {
    let Some(value) = root.get(key) else {
        return Err(DocumentError::Corrupt(format!("missing `{key}`")));
    };
    value
        .as_u64()
        .ok_or_else(|| DocumentError::Corrupt(format!("`{key}` must be a non-negative integer")))
}

/// `Ok(None)` = absent; `Ok(Some)` = leaf value; `Err(path)` = an intermediate
/// path exists but is not an object.
fn lookup<'a>(
    root: &'a Map<String, Value>,
    segments: &[&str],
) -> Result<Option<&'a Value>, String> {
    let mut current = root;
    for (index, segment) in segments.iter().enumerate() {
        let Some(value) = current.get(*segment) else {
            return Ok(None);
        };
        if index + 1 == segments.len() {
            return Ok(Some(value));
        }
        let Some(next) = value.as_object() else {
            return Err(segments[..=index].join("."));
        };
        current = next;
    }
    Ok(None)
}

fn parse_shortcuts(
    map: &Map<String, Value>,
    fallback: &ShortcutSettings,
    refusals: &mut Vec<SettingsRefusal>,
) -> ShortcutSettings {
    ShortcutSettings {
        profile: read_profile(map, fallback.profile, refusals),
        conflict_mode: read_conflict_mode(map, fallback.conflict_mode, refusals),
        primary_modifier: read_primary_modifier(map, fallback.primary_modifier, refusals),
        overrides: read_overrides(map, &fallback.overrides, refusals),
    }
}

fn read_profile(
    map: &Map<String, Value>,
    fallback: ShortcutProfile,
    refusals: &mut Vec<SettingsRefusal>,
) -> ShortcutProfile {
    match map.get("profile") {
        None => fallback,
        Some(Value::String(token)) => match ShortcutProfile::parse(token) {
            Some(profile) => profile,
            None => {
                let allowed: Vec<&str> = ShortcutProfile::ALL
                    .iter()
                    .map(|profile| profile.as_str())
                    .collect();
                refusals.push(SettingsRefusal::new(
                    "shortcuts.profile",
                    format!("unknown profile; expected one of: {}", allowed.join(", ")),
                ));
                fallback
            }
        },
        Some(_) => {
            refusals.push(SettingsRefusal::new(
                "shortcuts.profile",
                "must be a string",
            ));
            fallback
        }
    }
}

fn read_conflict_mode(
    map: &Map<String, Value>,
    fallback: ConflictMode,
    refusals: &mut Vec<SettingsRefusal>,
) -> ConflictMode {
    match map.get("conflict_mode") {
        None => fallback,
        Some(Value::String(token)) => match ConflictMode::parse(token) {
            Some(mode) => mode,
            None => {
                refusals.push(SettingsRefusal::new(
                    "shortcuts.conflict_mode",
                    "unknown mode; expected override-os or keep-os (legacy authentic/compatible accepted)",
                ));
                fallback
            }
        },
        Some(_) => {
            refusals.push(SettingsRefusal::new(
                "shortcuts.conflict_mode",
                "must be a string",
            ));
            fallback
        }
    }
}

fn read_primary_modifier(
    map: &Map<String, Value>,
    fallback: PrimaryModifierRole,
    refusals: &mut Vec<SettingsRefusal>,
) -> PrimaryModifierRole {
    match map.get("primary_modifier") {
        None => fallback,
        Some(Value::String(token)) => match PrimaryModifierRole::parse(token) {
            Ok(role) => role,
            Err(_) => {
                let allowed: Vec<&str> = PrimaryModifierRole::ALL
                    .iter()
                    .map(|role| role.as_str())
                    .collect();
                refusals.push(SettingsRefusal::new(
                    "shortcuts.primary_modifier",
                    format!(
                        "unknown primary modifier; expected one of: {}",
                        allowed.join(", ")
                    ),
                ));
                fallback
            }
        },
        Some(_) => {
            refusals.push(SettingsRefusal::new(
                "shortcuts.primary_modifier",
                "must be a string",
            ));
            fallback
        }
    }
}

fn read_overrides(
    map: &Map<String, Value>,
    fallback: &ShortcutOverrides,
    refusals: &mut Vec<SettingsRefusal>,
) -> ShortcutOverrides {
    let Some(value) = map.get("overrides") else {
        return fallback.clone();
    };
    let Some(object) = value.as_object() else {
        refusals.push(SettingsRefusal::new(
            "shortcuts.overrides",
            "must be a JSON object keyed by shortcut action token",
        ));
        return fallback.clone();
    };
    let mut overrides = fallback.clone();
    for (token, value) in object {
        let Some(action) = ActionId::parse(token) else {
            refusals.push(SettingsRefusal::new(
                bounded_prefixed_path("shortcuts.overrides.", token),
                "unknown shortcut action token",
            ));
            continue;
        };
        if let Some(chords) = read_chords(value, token, refusals) {
            overrides.insert(action, chords);
        }
    }
    overrides
}

fn read_chords(
    value: &Value,
    action_token: &str,
    refusals: &mut Vec<SettingsRefusal>,
) -> Option<Vec<Chord>> {
    let base = format!("shortcuts.overrides.{action_token}");
    let Some(array) = value.as_array() else {
        refusals.push(SettingsRefusal::new(
            base,
            "must be an array of chord strings",
        ));
        return None;
    };
    let mut chords = Vec::with_capacity(array.len());
    for (index, entry) in array.iter().enumerate() {
        let Some(text) = entry.as_str() else {
            refusals.push(SettingsRefusal::new(
                format!("{base}[{index}]"),
                "must be a chord string",
            ));
            return None;
        };
        match Chord::parse(text) {
            Ok(chord) => chords.push(chord),
            Err(error) => {
                refusals.push(SettingsRefusal::new(
                    format!("{base}[{index}]"),
                    error.to_string(),
                ));
                return None;
            }
        }
    }
    Some(chords)
}

// ---------------------------------------------------------------------------
// Live diff
// ---------------------------------------------------------------------------

/// One changed catalog field with its declared adoption timing.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldChange {
    pub field: &'static str,
    pub timing: Timing,
    pub before: PortableValue,
    pub after: PortableValue,
}

/// One changed sparse shortcut override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverrideChange {
    Added {
        action: ActionId,
        chords: Vec<Chord>,
    },
    Removed {
        action: ActionId,
        chords: Vec<Chord>,
    },
    Changed {
        action: ActionId,
        before: Vec<Chord>,
        after: Vec<Chord>,
    },
}

/// Shortcut-layer changes. These are not catalog fields and carry no adoption
/// timing: the host backend decides whether resolution changes, whether an
/// explicit Apply/preview is needed, and whether the stored primary role or
/// profile is meaningful for its platform.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShortcutDiff {
    /// `(before, after)` for a changed profile.
    pub profile: Option<(ShortcutProfile, ShortcutProfile)>,
    /// `(before, after)` for a changed conflict mode.
    pub conflict_mode: Option<(ConflictMode, ConflictMode)>,
    /// `(before, after)` for a changed primary role.
    pub primary_modifier: Option<(PrimaryModifierRole, PrimaryModifierRole)>,
    pub overrides: Vec<OverrideChange>,
}

impl ShortcutDiff {
    /// True when no shortcut-layer value changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.profile.is_none()
            && self.conflict_mode.is_none()
            && self.primary_modifier.is_none()
            && self.overrides.is_empty()
    }
}

/// Stored portable-layer changes, grouped by catalog [`Timing`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SettingsDiff {
    pub live: Vec<FieldChange>,
    pub next_admission: Vec<FieldChange>,
    pub restart: Vec<FieldChange>,
    pub shortcuts: ShortcutDiff,
}

impl SettingsDiff {
    /// True when nothing in the stored portable layer changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
            && self.next_admission.is_empty()
            && self.restart.is_empty()
            && self.shortcuts.is_empty()
    }

    /// True when a catalog field with [`Timing::Restart`] changed. The
    /// running owner keeps its startup value until it is restarted.
    #[must_use]
    pub fn restart_required(&self) -> bool {
        !self.restart.is_empty()
    }
}

/// Compare two stored portable documents by catalog `Timing`.
///
/// This is a persisted-layer diff, not a claim about a running owner: live
/// fields still need the host apply/reload path, and shortcut changes are
/// reported separately because the host decides whether they are runtime
/// safe, require an explicit Apply, or are ignored (for example a non-Super
/// primary role on Windows).
#[must_use]
pub fn diff(before: &PortableSettingsV2, after: &PortableSettingsV2) -> SettingsDiff {
    let mut live = Vec::new();
    let mut next_admission = Vec::new();
    let mut restart = Vec::new();
    for field in catalog::ALL_FIELDS {
        let before_value = before.effective(field);
        let after_value = after.effective(field);
        if before_value == after_value {
            continue;
        }
        let change = FieldChange {
            field: field.id,
            timing: field.timing,
            before: before_value,
            after: after_value,
        };
        match field.timing {
            Timing::Live => live.push(change),
            Timing::NextAdmission => next_admission.push(change),
            Timing::Restart => restart.push(change),
        }
    }
    SettingsDiff {
        live,
        next_admission,
        restart,
        shortcuts: shortcut_diff(&before.shortcuts, &after.shortcuts),
    }
}

impl ShortcutSettings {
    /// Compare the stored shortcut layer; see [`ShortcutDiff`] for its limits.
    #[must_use]
    pub fn diff(&self, after: &Self) -> ShortcutDiff {
        shortcut_diff(self, after)
    }
}

fn shortcut_diff(before: &ShortcutSettings, after: &ShortcutSettings) -> ShortcutDiff {
    let profile = (before.profile != after.profile).then_some((before.profile, after.profile));
    let conflict_mode = (before.conflict_mode != after.conflict_mode)
        .then_some((before.conflict_mode, after.conflict_mode));
    let primary_modifier = (before.primary_modifier != after.primary_modifier)
        .then_some((before.primary_modifier, after.primary_modifier));
    let actions: BTreeSet<ActionId> = before
        .overrides
        .keys()
        .chain(after.overrides.keys())
        .copied()
        .collect();
    let mut overrides = Vec::new();
    for action in actions {
        match (before.overrides.get(&action), after.overrides.get(&action)) {
            (None, Some(chords)) => overrides.push(OverrideChange::Added {
                action,
                chords: chords.clone(),
            }),
            (Some(chords), None) => overrides.push(OverrideChange::Removed {
                action,
                chords: chords.clone(),
            }),
            (Some(before_chords), Some(after_chords)) if before_chords != after_chords => {
                overrides.push(OverrideChange::Changed {
                    action,
                    before: before_chords.clone(),
                    after: after_chords.clone(),
                });
            }
            _ => {}
        }
    }
    ShortcutDiff {
        profile,
        conflict_mode,
        primary_modifier,
        overrides,
    }
}

// ---------------------------------------------------------------------------
// Document serialization
// ---------------------------------------------------------------------------

pub(crate) fn document_value(settings: &PortableSettingsV2, revision: u64) -> Value {
    let mut root = Map::new();
    root.insert("version".to_owned(), Value::from(SETTINGS_SCHEMA_VERSION));
    root.insert("revision".to_owned(), Value::from(revision));
    if let Value::Object(portable) = settings.to_json_value() {
        root.extend(portable);
    }
    Value::Object(root)
}

pub(crate) fn document_bytes(
    settings: &PortableSettingsV2,
    revision: u64,
) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec_pretty(&document_value(settings, revision))
}

/// One section of a mixed document encoding: structured values serialize
/// directly, borrowed raw fragments pass through byte-for-byte. No raw
/// value is cloned and no structured value is pre-serialized.
enum Section<'a> {
    Structured(&'a Value),
    Raw(&'a RawValue),
}

impl Serialize for Section<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Section::Structured(value) => value.serialize(serializer),
            Section::Raw(raw) => raw.serialize(serializer),
        }
    }
}

struct MixedDocument<'a> {
    revision: u64,
    sections: BTreeMap<&'a str, Section<'a>>,
}

impl Serialize for MixedDocument<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.sections.len() + 2))?;
        map.serialize_entry("version", &SETTINGS_SCHEMA_VERSION)?;
        map.serialize_entry("revision", &self.revision)?;
        for (key, section) in &self.sections {
            map.serialize_entry(key, section)?;
        }
        map.end()
    }
}

fn serialize_mixed(
    revision: u64,
    sections: BTreeMap<&str, Section<'_>>,
) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec_pretty(&MixedDocument { revision, sections })
}

/// Ordinary-lane encoding replaces catalog-owned sections. Persisted sections
/// outside the catalog, including `shortcuts`, retain their exact raw values.
pub(crate) fn document_bytes_replacing_ordinary(
    ordinary: &OrdinarySettingsDraft,
    revision: u64,
    envelope: Option<&RawEnvelope<'_>>,
) -> Result<Vec<u8>, serde_json::Error> {
    let ordinary_map = ordinary.to_json_map();
    let mut sections: BTreeMap<&str, Section<'_>> = ordinary_map
        .iter()
        .map(|(key, value)| (key.as_str(), Section::Structured(value)))
        .collect();
    if let Some(envelope) = envelope {
        for (key, raw) in &envelope.sections {
            if !matches!(key.as_ref(), "version" | "revision") {
                sections.entry(key.as_ref()).or_insert(Section::Raw(raw));
            }
        }
    }
    serialize_mixed(revision, sections)
}

/// Encoding for a fresh document created by the shortcut lane: catalog
/// defaults plus the typed shortcut section, both structured.
pub(crate) fn document_bytes_with_new_shortcuts(
    ordinary: &OrdinarySettingsDraft,
    revision: u64,
    shortcuts: &ShortcutSettings,
) -> Result<Vec<u8>, serde_json::Error> {
    let ordinary_map = ordinary.to_json_map();
    let shortcuts_value = shortcuts.to_json_value();
    let mut sections: BTreeMap<&str, Section<'_>> = ordinary_map
        .iter()
        .map(|(key, value)| (key.as_str(), Section::Structured(value)))
        .collect();
    sections.insert("shortcuts", Section::Structured(&shortcuts_value));
    serialize_mixed(revision, sections)
}

/// Shortcut-lane encoding: every persisted top-level section except
/// `version`/`revision`/`shortcuts` is spliced back borrowed-verbatim, so
/// ordinary leaves (including refused ones) are never rewritten by this
/// lane; only the revision and the typed shortcut section change.
pub(crate) fn document_bytes_replacing_shortcuts(
    envelope: &RawEnvelope<'_>,
    revision: u64,
    shortcuts: &ShortcutSettings,
) -> Result<Vec<u8>, serde_json::Error> {
    let shortcuts_value = shortcuts.to_json_value();
    let mut sections: BTreeMap<&str, Section<'_>> = BTreeMap::new();
    for (key, raw) in &envelope.sections {
        if !matches!(&**key, "version" | "revision" | "shortcuts") {
            sections.insert(key.as_ref(), Section::Raw(raw));
        }
    }
    sections.insert("shortcuts", Section::Structured(&shortcuts_value));
    serialize_mixed(revision, sections)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).expect("test chord parses")
    }

    #[test]
    fn full_explicit_document_parses_all_catalog_leaves_and_shortcuts() {
        assert_eq!(catalog::ALL_FIELDS.len(), 25);

        let input = json!({
            "version": 2,
            "revision": 7,
            "gaps": {"inner": 12, "outer": 10},
            "move": {"same-axis": "swap-with-neighbor"},
            "admission": {
                "born-maximized": "keep-maximized-overlay",
                "fixed-size": "either-axis-fixed"
            },
            "migration": {"refill": "most-recently-used-workspace"},
            "workspace": {"default-tiled": false, "mode": "shared"},
            "output": {
                "switch-target": "focused-output",
                "fresh-placement": "focused-output-last-focused",
                "focus-follows-cursor": true,
                "cursor-warp": true
            },
            "border": {
                "enabled": false,
                "width": 5.5,
                "gap": 2.5,
                "radius": 9.0,
                "color": "#abcdef",
                "use-theme": false
            },
            "underlay": {"enabled": false, "color": "#80445566", "extension": 7.5},
            "drag-preview": {"enabled": false, "color": "#11223344"},
            "pager": {"highlight": {"color": "#010203", "use-theme": false}},
            "shortcuts": {
                "profile": "hyprland",
                "conflict_mode": "authentic",
                "primary_modifier": "command",
                "overrides": {
                    "focus-left": ["Primary+H", "Primary+Left"],
                    "toggle-float": ["ctrl+Primary+g"],
                    "launch-browser": []
                }
            }
        });
        let bytes = serde_json::to_vec(&input).expect("fixture serializes");
        let parsed = parse_document(&bytes, &PortableSettingsV2::default())
            .expect("full v2 document parses");
        assert_eq!(parsed.revision, 7);
        assert!(parsed.refusals.is_empty(), "{:?}", parsed.refusals);
        assert!(parsed.settings.validate().is_empty());

        let expected = json!({
            "version": 2,
            "revision": 7,
            "gaps": {"inner": 12, "outer": 10},
            "move": {"same-axis": "swap-with-neighbor"},
            "admission": {
                "born-maximized": "keep-maximized-overlay",
                "fixed-size": "either-axis-fixed"
            },
            "migration": {"refill": "most-recently-used-workspace"},
            "workspace": {"default-tiled": false, "mode": "shared"},
            "output": {
                "switch-target": "focused-output",
                "fresh-placement": "focused-output-last-focused",
                "focus-follows-cursor": true,
                "cursor-warp": true
            },
            "border": {
                "enabled": false,
                "width": 5.5,
                "gap": 2.5,
                "radius": 9.0,
                "color": "#abcdef",
                "use-theme": false
            },
            "underlay": {"enabled": false, "color": "#80445566", "extension": 7.5},
            "drag-preview": {"enabled": false, "color": "#11223344"},
            "pager": {"highlight": {"color": "#010203", "use-theme": false}},
            "shortcuts": {
                "profile": "hyprland",
                "conflict_mode": "override-os",
                "primary_modifier": "command",
                "overrides": {
                    "focus-left": ["Primary+H", "Primary+Left"],
                    "toggle-float": ["Primary+Ctrl+G"],
                    "launch-browser": []
                }
            }
        });
        assert_eq!(document_value(&parsed.settings, parsed.revision), expected);

        assert_eq!(
            parsed
                .settings
                .shortcuts
                .overrides
                .get(&ActionId::FocusLeft),
            Some(&vec![chord("Primary+H"), chord("Primary+Left")])
        );
        assert_eq!(
            parsed
                .settings
                .shortcuts
                .overrides
                .get(&ActionId::LaunchBrowser),
            Some(&Vec::<Chord>::new()),
            "explicitly disabled action stays present as an empty array"
        );

        let reserialized = document_bytes(&parsed.settings, parsed.revision).expect("bytes");
        let reparsed =
            parse_document(&reserialized, &PortableSettingsV2::default()).expect("round trips");
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn absent_fields_are_catalog_defaults_and_unknown_keys_are_ignored() {
        let input = json!({
            "version": 2,
            "revision": 1,
            "gaps": {"inner": 5, "future-leaf": true},
            "future-section": {"anything": 1},
            "shortcuts": {"future-shortcut-key": []}
        });
        let bytes = serde_json::to_vec(&input).expect("fixture serializes");
        let parsed = parse_document(&bytes, &PortableSettingsV2::default())
            .expect("forward-compatible parse");
        assert!(parsed.refusals.is_empty());
        assert_eq!(parsed.settings.get_int(catalog::FIELD_INNER_GAP), Some(5));
        assert_eq!(
            parsed.settings.get_int(catalog::FIELD_OUTER_GAP),
            Some(catalog::DEFAULT_GAP)
        );
        assert_eq!(parsed.settings.shortcuts, ShortcutSettings::default());
    }

    #[test]
    fn invalid_siblings_are_refused_but_kept_at_defaults() {
        let input = json!({
            "version": 2,
            "revision": 9,
            "gaps": {"inner": 4, "outer": 999},
            "border": {"width": -2.0, "color": "#123"},
            "workspace": {"mode": "bogus"},
            "shortcuts": {
                "profile": "bogus",
                "conflict_mode": "bogus",
                "overrides": {
                    "focus-left": ["Win+!"],
                    "not-an-action": ["Primary+H"],
                    "toggle-float": []
                }
            }
        });
        let bytes = serde_json::to_vec(&input).expect("fixture serializes");
        let parsed =
            parse_document(&bytes, &PortableSettingsV2::default()).expect("valid envelope");
        assert_eq!(parsed.revision, 9);
        assert_eq!(parsed.settings.get_int(catalog::FIELD_INNER_GAP), Some(4));
        assert_eq!(
            parsed.settings.get_int(catalog::FIELD_OUTER_GAP),
            Some(catalog::DEFAULT_GAP),
            "invalid leaves keep catalog defaults"
        );
        assert_eq!(
            parsed.settings.get_float(catalog::FIELD_BORDER_WIDTH),
            Some(catalog::DEFAULT_CATALOG_BORDER_WIDTH)
        );
        assert_eq!(
            parsed.settings.get_text(catalog::FIELD_BORDER_COLOR),
            Some(catalog::DEFAULT_CATALOG_BORDER_COLOR.to_owned())
        );
        assert_eq!(
            parsed.settings.get_text(catalog::FIELD_WORKSPACE_MODE),
            Some("per-output-local".to_owned())
        );
        assert_eq!(parsed.settings.shortcuts.profile, ShortcutProfile::Cosmic);
        assert_eq!(
            parsed.settings.shortcuts.conflict_mode,
            ConflictMode::OverrideOs
        );
        assert!(
            !parsed
                .settings
                .shortcuts
                .overrides
                .contains_key(&ActionId::FocusLeft),
            "a refused chord array is not partially retained"
        );
        assert_eq!(
            parsed
                .settings
                .shortcuts
                .overrides
                .get(&ActionId::ToggleFloat),
            Some(&Vec::<Chord>::new())
        );
        assert!(
            !parsed
                .settings
                .shortcuts
                .overrides
                .contains_key(&ActionId::LaunchBrowser)
        );

        let paths: Vec<&str> = parsed
            .refusals
            .iter()
            .map(|refusal| refusal.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![
                "gaps.outer",
                "workspace.mode",
                "border.width",
                "border.color",
                "shortcuts.profile",
                "shortcuts.conflict_mode",
                "shortcuts.overrides.focus-left[0]",
                "shortcuts.overrides.not-an-action",
            ]
        );
        assert!(
            parsed
                .refusals
                .iter()
                .any(|refusal| refusal.reason.contains("above maximum 64"))
        );
        assert!(
            parsed
                .refusals
                .iter()
                .any(|refusal| refusal.reason.contains("needs #rrggbb"))
        );
    }

    #[test]
    fn envelope_versions_and_corruption_are_distinct() {
        let defaults = PortableSettingsV2::default();
        assert_eq!(
            parse_document(br#"{"version": 3, "revision": 1}"#, &defaults),
            Err(DocumentError::UnknownVersion(3))
        );
        assert_eq!(
            parse_document(br#"{"version": 1, "revision": 1}"#, &defaults),
            Err(DocumentError::UnknownVersion(1)),
            "v1 is not silently migrated"
        );
        assert!(matches!(
            parse_document(b"{", &defaults),
            Err(DocumentError::Corrupt(_))
        ));
        assert!(matches!(
            parse_document(br#"{"revision": 1}"#, &defaults),
            Err(DocumentError::Corrupt(_))
        ));
        assert!(matches!(
            parse_document(br#"{"version": 2}"#, &defaults),
            Err(DocumentError::Corrupt(_))
        ));
    }

    #[test]
    fn set_validates_against_catalog_without_clamping() {
        let mut settings = PortableSettingsV2::default();
        assert_eq!(
            settings.set_text(catalog::FIELD_WORKSPACE_MODE, "shared"),
            Ok(())
        );
        assert_eq!(
            settings.get_text(catalog::FIELD_WORKSPACE_MODE),
            Some("shared".to_owned())
        );

        let error = settings
            .set_int(catalog::FIELD_INNER_GAP, 999)
            .expect_err("out-of-range refuses");
        assert_eq!(error.path, catalog::FIELD_INNER_GAP);
        assert!(error.reason.contains("above maximum 64"));
        assert_eq!(
            settings.get_int(catalog::FIELD_INNER_GAP),
            Some(catalog::DEFAULT_GAP),
            "refused set never clamps or changes the document"
        );

        assert!(
            settings
                .set_bool(catalog::FIELD_BORDER_ENABLED, true)
                .is_ok()
        );
        assert!(matches!(
            settings.set_text("not.a.field", "x"),
            Err(SettingsRefusal { .. })
        ));
        assert!(matches!(
            settings.set_text(catalog::FIELD_INNER_GAP, "8"),
            Err(SettingsRefusal { .. })
        ));
        assert!(settings.validate().is_empty());
    }

    #[test]
    fn platform_defaults_follow_host_capabilities() {
        assert_eq!(
            PortableSettingsV2::platform_default(HostPlatform::MacOs)
                .shortcuts
                .primary_modifier,
            PrimaryModifierRole::Control
        );
        for host in [
            HostPlatform::Kde,
            HostPlatform::Gnome,
            HostPlatform::Windows,
        ] {
            assert_eq!(
                PortableSettingsV2::platform_default(host)
                    .shortcuts
                    .primary_modifier,
                PrimaryModifierRole::Super,
                "{host:?}"
            );
        }
    }

    #[test]
    fn live_diff_classifies_by_catalog_timing_and_keeps_shortcuts_separate() {
        let before = PortableSettingsV2::default();
        let mut after = before.clone();
        let set = |settings: &mut PortableSettingsV2, field: &str, value: PortableValue| {
            settings.set(field, value).expect("test value is valid");
        };
        set(&mut after, catalog::FIELD_INNER_GAP, PortableValue::Int(20));
        set(
            &mut after,
            catalog::FIELD_FOCUS_FOLLOWS_CURSOR,
            PortableValue::Bool(true),
        );
        set(
            &mut after,
            catalog::FIELD_BORDER_WIDTH,
            PortableValue::Float(4.0),
        );
        set(
            &mut after,
            catalog::FIELD_WORKSPACE_DEFAULT_TILED,
            PortableValue::Bool(false),
        );
        set(
            &mut after,
            catalog::FIELD_SAME_AXIS_MOVE,
            PortableValue::Text("swap-with-neighbor".to_owned()),
        );
        set(
            &mut after,
            catalog::FIELD_BORN_MAXIMIZED,
            PortableValue::Text("keep-maximized-overlay".to_owned()),
        );
        set(
            &mut after,
            catalog::FIELD_WORKSPACE_MODE,
            PortableValue::Text("shared".to_owned()),
        );
        set(
            &mut after,
            catalog::FIELD_DRAG_PREVIEW_ENABLED,
            PortableValue::Bool(false),
        );
        after.shortcuts.profile = ShortcutProfile::Sway;
        after.shortcuts.conflict_mode = ConflictMode::KeepOs;
        after.shortcuts.primary_modifier = PrimaryModifierRole::Command;
        after
            .shortcuts
            .overrides
            .insert(ActionId::FocusLeft, vec![chord("Primary+Left")]);
        after
            .shortcuts
            .overrides
            .insert(ActionId::LaunchTerminal, Vec::new());

        let mut previous = before.clone();
        previous
            .shortcuts
            .overrides
            .insert(ActionId::FocusLeft, vec![chord("Primary+H")]);
        previous
            .shortcuts
            .overrides
            .insert(ActionId::ToggleFloat, Vec::new());
        let changes = previous.diff(&after);

        let live: Vec<&str> = changes.live.iter().map(|change| change.field).collect();
        assert_eq!(
            live,
            vec![
                "gaps.inner",
                "output.focus-follows-cursor",
                "border.width",
                "drag-preview.enabled",
            ]
        );
        assert!(
            changes
                .live
                .iter()
                .all(|change| change.timing == Timing::Live)
        );
        let next: Vec<&str> = changes
            .next_admission
            .iter()
            .map(|change| change.field)
            .collect();
        assert_eq!(
            next,
            vec![
                "workspace.default-tiled",
                "move.same-axis",
                "admission.born-maximized",
            ]
        );
        assert!(
            changes
                .next_admission
                .iter()
                .all(|change| change.timing == Timing::NextAdmission)
        );
        let restart: Vec<&str> = changes.restart.iter().map(|change| change.field).collect();
        assert_eq!(restart, vec!["workspace.mode"]);
        assert!(
            changes
                .restart
                .iter()
                .all(|change| change.timing == Timing::Restart)
        );
        assert!(changes.restart_required());

        assert_eq!(
            changes.shortcuts.profile,
            Some((ShortcutProfile::Cosmic, ShortcutProfile::Sway))
        );
        assert_eq!(
            changes.shortcuts.conflict_mode,
            Some((ConflictMode::OverrideOs, ConflictMode::KeepOs))
        );
        assert_eq!(
            changes.shortcuts.primary_modifier,
            Some((PrimaryModifierRole::Control, PrimaryModifierRole::Command))
        );
        assert_eq!(
            changes.shortcuts.overrides,
            vec![
                OverrideChange::Changed {
                    action: ActionId::FocusLeft,
                    before: vec![chord("Primary+H")],
                    after: vec![chord("Primary+Left")],
                },
                OverrideChange::Removed {
                    action: ActionId::ToggleFloat,
                    chords: Vec::new(),
                },
                OverrideChange::Added {
                    action: ActionId::LaunchTerminal,
                    chords: Vec::new(),
                },
            ]
        );
        assert!(diff(&before, &before).is_empty());
    }

    #[test]
    fn refusal_reason_is_one_bounded_escaped_line() {
        let reason = format!("bad\nvalue\r\t{}", "x".repeat(MAX_REASON_CHARS));
        let refusal = SettingsRefusal::new("shortcuts.profile", reason);
        assert!(
            !refusal.reason.chars().any(char::is_control),
            "reason keeps a raw control character: {:?}",
            refusal.reason
        );
        assert!(refusal.reason.contains("\\n"));
        assert!(refusal.reason.contains("\\r"));
        assert!(refusal.reason.contains("\\t"));
        assert_eq!(refusal.reason.chars().count(), MAX_REASON_CHARS);
        assert!(refusal.reason.ends_with("..."));

        let normal = SettingsRefusal::new("gaps.outer", "above maximum 64");
        assert_eq!(normal.path, "gaps.outer");
        assert_eq!(normal.reason, "above maximum 64");
    }

    #[test]
    fn unknown_override_key_path_is_bounded_and_escaped() {
        let control_token = "a\nb\rc\u{7}d";
        let long_token = "x".repeat(MAX_PATH_CHARS * 2);
        let mut overrides = serde_json::Map::new();
        overrides.insert(control_token.to_owned(), json!(["Primary+H"]));
        overrides.insert(long_token.clone(), json!(["Primary+H"]));
        let input = json!({
            "version": 2,
            "revision": 1,
            "shortcuts": {"overrides": overrides}
        });
        let bytes = serde_json::to_vec(&input).expect("fixture serializes");
        let parsed =
            parse_document(&bytes, &PortableSettingsV2::default()).expect("valid envelope");

        let control_path = parsed
            .refusals
            .iter()
            .find(|refusal| refusal.path.starts_with("shortcuts.overrides.a"))
            .expect("control key is refused")
            .path
            .clone();
        assert_eq!(
            control_path, "shortcuts.overrides.a\\nb\\rc\\u{7}d",
            "controls are escaped without disturbing the useful prefix"
        );

        let long_path = parsed
            .refusals
            .iter()
            .find(|refusal| refusal.path.starts_with("shortcuts.overrides.xxx"))
            .expect("overlong key is refused")
            .path
            .clone();
        assert!(long_path.starts_with("shortcuts.overrides."));
        assert!(long_path.ends_with("..."));
        assert_eq!(long_path.chars().count(), MAX_PATH_CHARS);
        assert!(
            parsed
                .refusals
                .iter()
                .all(|refusal| !refusal.path.chars().any(char::is_control)),
            "no refusal path carries a raw control character"
        );
    }

    #[test]
    fn revision_token_equality_is_backend_and_value_semantic() {
        assert_eq!(RevisionToken::json_v2(3), RevisionToken::json_v2(3));
        assert_ne!(RevisionToken::json_v2(3), RevisionToken::json_v2(4));
        assert_ne!(
            RevisionToken::json_v2(3),
            RevisionToken::kde_kwinrc_digest([3; 32])
        );
        assert_eq!(
            RevisionToken::kde_kwinrc_digest([7; 32]),
            RevisionToken::kde_kwinrc_digest([7; 32])
        );
        assert_ne!(
            RevisionToken::kde_kwinrc_digest([7; 32]),
            RevisionToken::gnome_schema_digest([7; 32]),
            "the same digest bytes from different backends are different tokens"
        );
    }

    #[test]
    fn ordinary_draft_validates_catalog_only_and_reuses_catalog_storage() {
        use tiler_core::shortcuts::{KeyCode, ModifierMask};

        let mut draft = OrdinarySettingsDraft::default();
        assert_eq!(
            draft.get_int(catalog::FIELD_INNER_GAP),
            Some(catalog::DEFAULT_GAP)
        );
        draft.set_int(catalog::FIELD_INNER_GAP, 12).expect("valid");
        assert_eq!(draft.get_int(catalog::FIELD_INNER_GAP), Some(12));
        assert!(draft.validate().is_empty());

        // The draft carries no shortcut section: an invalid chord in the
        // combined view refuses there but never in the ordinary draft.
        let mut settings = PortableSettingsV2::default();
        settings.shortcuts.overrides.insert(
            ActionId::FocusLeft,
            vec![Chord {
                modifiers: ModifierMask::EMPTY,
                key: KeyCode::KeyG,
            }],
        );
        assert!(
            !settings.validate().is_empty(),
            "combined view still validates chords"
        );
        assert!(
            settings.ordinary_draft().validate().is_empty(),
            "ordinary draft has no chords to validate"
        );
    }

    #[test]
    fn envelope_borrows_sections_verbatim_without_typed_parse() {
        let raw = "{\n  \"profile\" : \"bogus\",   \"future\": [1,  2]\n}";
        let text = format!("{{\"version\":2,\"revision\":5,\"shortcuts\":{raw}}}");
        let envelope = parse_envelope(&text).expect("sound envelope");
        assert_eq!(envelope.revision, 5);
        assert_eq!(
            envelope.sections.get("shortcuts").expect("present").get(),
            raw,
            "borrowed envelope keeps the fragment byte-for-byte"
        );

        let absent = parse_envelope(r#"{"version":2,"revision":5}"#).expect("sound envelope");
        assert!(
            !absent.sections.contains_key("shortcuts"),
            "absence stays absence"
        );

        // Escaped keys decode to owned Cow keys instead of failing the
        // borrowed parse the way a borrowed &str key would.
        let escaped =
            parse_envelope(r#"{"\u0076ersion":2,"revision":5}"#).expect("escaped keys decode");
        assert_eq!(escaped.revision, 5);
        assert!(escaped.sections.contains_key("version"));

        // Envelope classification does not typed-parse leaves: a bogus
        // profile is still a sound envelope (typed load refuses the leaf).
        assert!(matches!(
            parse_envelope(r#"{"version":3,"revision":5}"#),
            Err(DocumentError::UnknownVersion(3))
        ));
        assert!(matches!(
            parse_envelope(r#"{"version":2,"revision":5,"future":"bad\q"}"#),
            Err(DocumentError::Corrupt(_))
        ));
    }
}
