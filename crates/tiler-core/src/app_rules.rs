//! Typed per-app rules over exact identity strings (S3).
//!
//! A rule targets one field — native `app_id`, `class`, or the
//! `executable` basename. [`AppRules::lookup`] matches `app_id` and
//! `class` exactly as supplied and derives the executable basename
//! slash-first (text after the last `/` if present, otherwise after
//! the last `\`), compared exactly: no case folding, trimming, or
//! extension stripping, and an empty basename never matches. Fields
//! are never aliased into one another, and `None` (absent or
//! unavailable) never matches. [`AppRuleAction::Exclude`] beats
//! `Float` regardless of rule or field order.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

/// Identity field a rule targets; the string is compared exactly as supplied.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AppRuleKey {
    /// Native application id (`app_id`), never aliased from other fields.
    AppId(String),
    /// Native window class (`class`).
    Class(String),
    /// Executable basename (`executable`): facts may carry a full path;
    /// lookup derives the basename slash-first, compared exactly.
    Executable(String),
}

/// Action a matching rule applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppRuleAction {
    /// Excluded from tiling.
    Exclude,
    /// Floats instead of tiling by core classification.
    Float,
}

/// One typed rule: an exact value on one identity field plus its action.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppRule {
    pub key: AppRuleKey,
    pub action: AppRuleAction,
}

/// Owned exact-match index of [`AppRule`]s, partitioned by field so
/// borrowed lookups allocate nothing and kinds cannot cross-match.
/// Same-key conflicts keep `Exclude` over `Float`; duplicates are idempotent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppRules {
    by_app_id: BTreeMap<String, AppRuleAction>,
    by_class: BTreeMap<String, AppRuleAction>,
    by_executable: BTreeMap<String, AppRuleAction>,
}

impl AppRules {
    /// Whether no rules are indexed. The default empty index lets call
    /// sites skip identity scans and lookups entirely.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_app_id.is_empty() && self.by_class.is_empty() && self.by_executable.is_empty()
    }

    /// Insert one rule, keeping the stronger action for its key: `Float`
    /// never downgrades `Exclude`, and `Exclude` upgrades `Float`.
    pub fn insert(&mut self, rule: AppRule) {
        let AppRule { key, action } = rule;
        match key {
            AppRuleKey::AppId(value) => insert_strongest(&mut self.by_app_id, value, action),
            AppRuleKey::Class(value) => insert_strongest(&mut self.by_class, value, action),
            AppRuleKey::Executable(value) => {
                insert_strongest(&mut self.by_executable, value, action)
            }
        }
    }

    /// Resolve the strongest matching action for `app_id`, `class`, and
    /// `executable` (in that order). `None` never matches and never blocks
    /// a present-field match. `app_id` and `class` compare exactly as
    /// supplied; `executable` compares by its slash-first basename, and
    /// an empty basename never matches.
    /// The default empty index returns `None` before any basename or
    /// map work.
    #[must_use]
    pub fn lookup(
        &self,
        app_id: Option<&str>,
        class: Option<&str>,
        executable: Option<&str>,
    ) -> Option<AppRuleAction> {
        if self.is_empty() {
            return None;
        }
        let executable = if self.by_executable.is_empty() {
            None
        } else {
            executable
                .map(executable_basename)
                .filter(|name| !name.is_empty())
        };
        let checks: [(&BTreeMap<String, AppRuleAction>, Option<&str>); 3] = [
            (&self.by_app_id, app_id),
            (&self.by_class, class),
            (&self.by_executable, executable),
        ];
        let mut matched = None;
        for (map, value) in checks {
            if let Some(action) = value.and_then(|value| map.get(value).copied()) {
                if action == AppRuleAction::Exclude {
                    return Some(AppRuleAction::Exclude);
                }
                matched = Some(action);
            }
        }
        matched
    }
}

impl FromIterator<AppRule> for AppRules {
    fn from_iter<T: IntoIterator<Item = AppRule>>(iter: T) -> Self {
        let mut rules = Self::default();
        rules.extend(iter);
        rules
    }
}

impl Extend<AppRule> for AppRules {
    fn extend<T: IntoIterator<Item = AppRule>>(&mut self, iter: T) {
        for rule in iter {
            self.insert(rule);
        }
    }
}

/// Slash-first executable basename (User 2026-12-11): text after the
/// last `/` when the value contains one, otherwise text after the last
/// `\`, otherwise the whole value. Separators are ASCII, so the split
/// index is always a UTF-8 boundary; no case folding, trimming, OS
/// probing, or extension stripping. A trailing separator yields `""`,
/// which [`AppRules::lookup`] never matches.
fn executable_basename(value: &str) -> &str {
    let separator = if value.contains('/') {
        value.rfind('/')
    } else {
        value.rfind('\\')
    };
    match separator {
        Some(index) => &value[index + 1..],
        None => value,
    }
}

/// Keep `Exclude` over `Float` for `value`: only an incoming `Exclude`
/// ever replaces an existing entry.
fn insert_strongest(
    map: &mut BTreeMap<String, AppRuleAction>,
    value: String,
    action: AppRuleAction,
) {
    match map.entry(value) {
        Entry::Vacant(entry) => {
            entry.insert(action);
        }
        Entry::Occupied(mut entry) => {
            if action == AppRuleAction::Exclude {
                entry.insert(action);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AppRuleAction::{Exclude, Float};
    use super::{AppRule, AppRuleAction, AppRuleKey, AppRules};

    fn app_id(value: &str, action: AppRuleAction) -> AppRule {
        AppRule {
            key: AppRuleKey::AppId(value.to_owned()),
            action,
        }
    }

    fn class(value: &str, action: AppRuleAction) -> AppRule {
        AppRule {
            key: AppRuleKey::Class(value.to_owned()),
            action,
        }
    }

    fn executable(value: &str, action: AppRuleAction) -> AppRule {
        AppRule {
            key: AppRuleKey::Executable(value.to_owned()),
            action,
        }
    }

    fn build(rules: Vec<AppRule>) -> AppRules {
        rules.into_iter().collect()
    }

    #[test]
    fn fields_match_only_their_own_kind_exactly() {
        let by_app_id = build(vec![app_id("shared", Float)]);
        assert_eq!(by_app_id.lookup(Some("shared"), None, None), Some(Float));
        assert_eq!(by_app_id.lookup(None, Some("shared"), None), None);
        assert_eq!(by_app_id.lookup(None, None, Some("shared")), None);
        assert_eq!(by_app_id.lookup(Some("Shared"), None, None), None);

        let by_class = build(vec![class("shared", Exclude)]);
        assert_eq!(by_class.lookup(None, Some("shared"), None), Some(Exclude));
        assert_eq!(by_class.lookup(Some("shared"), None, None), None);
        assert_eq!(by_class.lookup(None, None, Some("shared")), None);
        assert_eq!(by_class.lookup(None, Some("Shared"), None), None);

        let by_executable = build(vec![executable("shared", Float)]);
        assert_eq!(
            by_executable.lookup(None, None, Some("shared")),
            Some(Float)
        );
        assert_eq!(by_executable.lookup(Some("shared"), None, None), None);
        assert_eq!(by_executable.lookup(None, Some("shared"), None), None);
        assert_eq!(by_executable.lookup(None, None, Some("Shared")), None);
        assert_eq!(by_executable.lookup(None, None, None), None);
    }

    #[test]
    fn exclude_beats_float_for_same_key_in_both_orders() {
        let orders = [
            build(vec![app_id("code", Float), app_id("code", Exclude)]),
            build(vec![app_id("code", Exclude), app_id("code", Float)]),
        ];
        for rules in orders {
            assert_eq!(rules.lookup(Some("code"), None, None), Some(Exclude));
        }
    }

    #[test]
    fn exclude_beats_float_across_fields_in_both_orders() {
        let orders = [
            build(vec![executable("code", Float), class("Code", Exclude)]),
            build(vec![class("Code", Exclude), executable("code", Float)]),
        ];
        for rules in orders {
            assert_eq!(
                rules.lookup(None, Some("Code"), Some("code")),
                Some(Exclude)
            );
            assert_eq!(rules.lookup(None, None, Some("code")), Some(Float));
        }
    }

    #[test]
    fn executable_matches_slash_first_basename_exactly() {
        let rules = build(vec![
            executable("code", Float),
            executable("tool.exe", Exclude),
            executable("", Float),
        ]);
        // Forward-slash paths (and bare names) reduce to the basename.
        assert_eq!(rules.lookup(None, None, Some("/usr/bin/code")), Some(Float));
        assert_eq!(rules.lookup(None, None, Some("code")), Some(Float));
        assert_eq!(rules.lookup(None, None, Some("/")), None);
        // Backslash-only paths reduce after the last `\`; extensions stay.
        assert_eq!(
            rules.lookup(None, None, Some("C:\\Apps\\tool.exe")),
            Some(Exclude)
        );
        assert_eq!(rules.lookup(None, None, Some("C:\\Apps\\tool")), None);
        // Slash wins over backslash when both appear: only the text
        // after the last `/` is the basename, backslashes included.
        assert_eq!(rules.lookup(None, None, Some("a/b\\code")), None);
        assert_eq!(rules.lookup(None, None, Some("a\\b/code")), Some(Float));
        // Exact UTF-8: no case folding or trimming.
        assert_eq!(rules.lookup(None, None, Some("/usr/bin/Code")), None);
        assert_eq!(rules.lookup(None, None, Some("/usr/bin/code ")), None);
        // Trailing separator: empty basename never matches, not even an
        // empty rule key.
        assert_eq!(rules.lookup(None, None, Some("/usr/bin/")), None);
        assert_eq!(rules.lookup(None, None, Some("C:\\Apps\\")), None);
        assert_eq!(rules.lookup(None, None, Some("")), None);
    }

    #[test]
    fn default_empty_rules_match_nothing() {
        let rules = AppRules::default();
        assert_eq!(
            rules.lookup(Some("code"), Some("Code"), Some("/usr/bin/code")),
            None
        );
    }

    #[test]
    fn duplicate_rules_are_idempotent() {
        let mut rules = AppRules::default();
        rules.insert(class("Code", Float));
        rules.insert(class("Code", Float));
        assert_eq!(rules.lookup(None, Some("Code"), None), Some(Float));
    }
}
