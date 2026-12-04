//! Deterministic, dependency-free scrubbing for diagnostics exports.
//!
//! [`Scrubber`] implements the ordered exporter rules in
//! `docs/changes/observability-and-diagnostics.md` section 3.3 items 1-5:
//! resolved home, generic home-path fallback, runtime UID directories,
//! hostname/username tokens, and Windows SIDs. The caller injects every
//! machine-specific value; this module performs no environment discovery.
//! Matching is textual (no JSON parsing), and every replacement token is
//! plain ASCII, so only a match that starts on a complete escaped separator
//! is accepted and JSON syntax is preserved.
//!
//! [`AppAliases`] is the separately opt-in app-name redactor for values the
//! exporter has already identified as an app class, bundle id, executable
//! basename, or per-app rule pattern; it never scans a document by itself.
//! The journal predicates at the bottom are membership checks only; time and
//! line-count selection stay with the exporter.
//!
//! Home rules replace only the matched home prefix. They are not a general
//! absolute-path or URL classifier.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

const HOME_TOKEN: &str = "<HOME>";
const HOST_TOKEN: &str = "<HOST>";
const USER_HOST_TOKEN: &str = "<USER>@<HOST>";
const SID_TOKEN: &str = "<SID>";
const UID_PREFIX: &str = "/run/user/";
const UID_REPLACEMENT: &str = "/run/user/<UID>";
const HOST_FIELD_PREFIX: &str = "_HOSTNAME=";
const SID_PREFIX: &str = "S-1-5-21-";

/// Path-comparison case mode.
///
/// Windows and macOS use [`Self::Insensitive`] and Unix hosts use
/// [`Self::Sensitive`] by default. Insensitive comparison uses locale-independent
/// Unicode lowercase matching. Tests pass an explicit mode independent of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathCase {
    /// Compare path and identity text exactly.
    Sensitive,
    /// Compare letters using locale-independent lowercase mappings.
    Insensitive,
}

impl PathCase {
    /// The case mode normally used by the build host.
    #[must_use]
    pub const fn host_default() -> Self {
        if cfg!(any(windows, target_os = "macos")) {
            Self::Insensitive
        } else {
            Self::Sensitive
        }
    }

    fn eq_text(self, left: &str, right: &str) -> bool {
        match self {
            Self::Sensitive => left == right,
            Self::Insensitive => left
                .chars()
                .flat_map(char::to_lowercase)
                .eq(right.chars().flat_map(char::to_lowercase)),
        }
    }

    fn match_prefix(self, text: &str, start: usize, wanted: &str) -> Option<usize> {
        let rest = text.get(start..)?;
        if self == Self::Sensitive {
            return rest.starts_with(wanted).then_some(start + wanted.len());
        }
        let mut rest = rest.chars();
        for expected in wanted.chars() {
            let actual = rest.next()?;
            if !actual.eq_ignore_ascii_case(&expected)
                && !actual.to_lowercase().eq(expected.to_lowercase())
            {
                return None;
            }
        }
        Some(text.len() - rest.as_str().len())
    }
}

/// One deterministic scrubber instance for an export.
///
/// Construct it once per export and pass every text, JSON, or journal file
/// through [`Self::scrub`]. `home` is the resolved home directory; `hostname`
/// and `username` are the resolved local names. A hostname shorter than three
/// characters is not matched as a hostname to avoid replacing common short
/// strings; a `user@host` token is still redacted when the username matches.
#[derive(Clone, Debug)]
pub struct Scrubber {
    home: Option<HomePath>,
    path_case: PathCase,
    hostname: Option<String>,
    username: Option<String>,
}

impl Scrubber {
    /// Builds a scrubber from caller-resolved input. No value is discovered
    /// here; the caller owns platform resolution and path case selection.
    #[must_use]
    pub fn new(
        home: Option<&str>,
        path_case: PathCase,
        hostname: Option<&str>,
        username: Option<&str>,
    ) -> Self {
        Self {
            home: home.and_then(HomePath::parse),
            path_case,
            hostname: hostname
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            username: username
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
        }
    }

    /// Applies the ordered redaction passes and returns the scrubbed text.
    ///
    /// Exact home runs before the generic home fallback, identity tokens
    /// before header hostnames, and SIDs last.
    #[must_use]
    pub fn scrub(&self, text: &str) -> String {
        let mut current: Cow<'_, str> = Cow::Borrowed(text);
        current = next_stage(current, |input| self.redact_resolved_home(input));
        current = next_stage(current, |input| self.redact_home_patterns(input));
        current = next_stage(current, |input| self.redact_runtime_uid(input));
        current = next_stage(current, |input| self.redact_user_host_tokens(input));
        current = next_stage(current, |input| self.redact_hostname_fields(input));
        current = next_stage(current, |input| self.redact_header_hosts(input));
        current = next_stage(current, |input| self.redact_windows_sids(input));
        current.into_owned()
    }

    fn redact_resolved_home(&self, text: &str) -> Option<String> {
        let home = self.home.as_ref()?;
        replace_spans(
            text,
            |input, start| home.end_at(input, start, self.path_case),
            HOME_TOKEN,
        )
    }

    fn redact_home_patterns(&self, text: &str) -> Option<String> {
        replace_spans(
            text,
            |input, start| self.fallback_home_end(input, start),
            HOME_TOKEN,
        )
    }

    fn redact_runtime_uid(&self, text: &str) -> Option<String> {
        replace_spans(text, uid_end, UID_REPLACEMENT)
    }

    fn redact_user_host_tokens(&self, text: &str) -> Option<String> {
        let host = self.hostname.as_deref();
        let host_active = host.is_some_and(|value| value.chars().count() >= 3);
        let user = self.username.as_deref();
        if user.is_none() && !host_active {
            return None;
        }

        let mut output: Option<String> = None;
        let mut last = 0;
        for (at, _) in text.match_indices('@') {
            if at < last {
                continue;
            }
            let user_start = username_start(text, at, last);
            if user_start == at {
                continue;
            }
            // Preserve a standalone JSON control escape before `@`.
            let escaped = user_start > last && is_escaped_position(text, user_start);
            let initial = text.as_bytes()[user_start];
            let escaped_control = escaped && matches!(initial, b'b' | b'f' | b'n' | b'r' | b't');
            if escaped_control && user_start + 1 == at {
                continue;
            }
            let host_start = at + 1;
            let Some(raw_host_end) = hostname_token_end(text, host_start) else {
                continue;
            };

            let mut host_end = raw_host_end;
            let mut host_matches = host_active
                && host.is_some_and(|value| {
                    self.path_case
                        .eq_text(&text[host_start..raw_host_end], value)
                });
            if !host_matches {
                while host_end > host_start && text[..host_end].ends_with('.') {
                    host_end -= 1;
                }
                host_matches = host_end > host_start
                    && host_active
                    && host.is_some_and(|value| {
                        self.path_case.eq_text(&text[host_start..host_end], value)
                    });
            }
            if host_end == host_start {
                continue;
            }

            let user_matches =
                user.is_some_and(|value| self.path_case.eq_text(&text[user_start..at], value));
            if !user_matches && !host_matches {
                continue;
            }

            let output = output.get_or_insert_with(|| String::with_capacity(text.len()));
            // Consume the introducing slash if replacing a JSON escape;
            // otherwise retain ordinary separators such as DOMAIN\alice.
            let start = user_start - usize::from(escaped_control || escaped && initial == b'u');
            output.push_str(&text[last..start]);
            output.push_str(USER_HOST_TOKEN);
            last = host_end;
        }

        output.map(|mut output| {
            output.push_str(&text[last..]);
            output
        })
    }

    fn redact_hostname_fields(&self, text: &str) -> Option<String> {
        let host = self.hostname.as_deref()?;
        if host.chars().count() < 3 {
            return None;
        }
        replace_spans(
            text,
            |input, start| {
                if start < HOST_FIELD_PREFIX.len() || !input[..start].ends_with(HOST_FIELD_PREFIX) {
                    return None;
                }
                let end = host_value_end(input, start)?;
                self.path_case
                    .eq_text(&input[start..end], host)
                    .then_some(end)
            },
            HOST_TOKEN,
        )
    }

    fn redact_header_hosts(&self, text: &str) -> Option<String> {
        let host = self.hostname.as_deref()?;
        if host.chars().count() < 3 {
            return None;
        }

        let mut output: Option<String> = None;
        let mut last = 0;
        let mut line_start = 0;
        for line in text.split_inclusive('\n') {
            if let Some((start, end)) = header_host_span(line)
                && self.path_case.eq_text(&line[start..end], host)
            {
                let start = line_start + start;
                let end = line_start + end;
                let output = output.get_or_insert_with(|| String::with_capacity(text.len()));
                output.push_str(&text[last..start]);
                output.push_str(HOST_TOKEN);
                last = end;
            }
            line_start += line.len();
        }

        output.map(|mut output| {
            output.push_str(&text[last..]);
            output
        })
    }

    fn redact_windows_sids(&self, text: &str) -> Option<String> {
        replace_spans(text, sid_end, SID_TOKEN)
    }

    fn fallback_home_end(&self, text: &str, start: usize) -> Option<usize> {
        self.unix_fallback_home_end(text, start)
            .or_else(|| self.drive_fallback_home_end(text, start))
    }

    fn unix_fallback_home_end(&self, text: &str, start: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        if start > 0 && is_separator(bytes[start - 1]) {
            return None;
        }
        let keyword_start = match bytes.get(start..) {
            Some(rest) if rest.first() == Some(&b'/') => skip_separators(bytes, start),
            Some([b'\\', b'/', ..]) => start + 2,
            _ => return None,
        };
        let keyword_end = ["home", "Users"].into_iter().find_map(|keyword| {
            let end = self.path_case.match_prefix(text, keyword_start, keyword)?;
            (skip_separators(bytes, end) > end).then_some(end)
        })?;
        let segment_start = skip_separators(bytes, keyword_end);
        fallback_segment_end(text, segment_start)
    }

    fn drive_fallback_home_end(&self, text: &str, start: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        if !bytes.get(start)?.is_ascii_alphabetic() {
            return None;
        }
        if start > 0 && is_path_continuation(text[..start].chars().next_back()?) {
            return None;
        }
        if bytes.get(start + 1) != Some(&b':') {
            return None;
        }
        let keyword_start = skip_separators(bytes, start + 2);
        if keyword_start == start + 2 {
            return None;
        }
        let keyword_end = self.path_case.match_prefix(text, keyword_start, "Users")?;
        let segment_start = skip_separators(bytes, keyword_end);
        if segment_start == keyword_end {
            return None;
        }
        fallback_segment_end(text, segment_start)
    }
}

fn next_stage<'a>(input: Cow<'a, str>, stage: impl FnOnce(&str) -> Option<String>) -> Cow<'a, str> {
    match stage(&input) {
        Some(next) => Cow::Owned(next),
        None => input,
    }
}

#[derive(Clone, Debug)]
struct HomePath {
    absolute: bool,
    segments: Vec<String>,
}

impl HomePath {
    fn parse(home: &str) -> Option<Self> {
        let absolute = home
            .as_bytes()
            .first()
            .is_some_and(|byte| is_separator(*byte));
        let segments = home
            .split(['/', '\\'])
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if segments.is_empty() {
            return None;
        }
        Some(Self { absolute, segments })
    }

    fn end_at(&self, text: &str, start: usize, path_case: PathCase) -> Option<usize> {
        let bytes = text.as_bytes();
        let mut pos = start;
        if self.absolute {
            // Start only at the beginning of a separator run. A match that
            // begins midway through `\/` would delete the escaped character
            // and leave the preceding backslash dangling in JSON text.
            if start > 0 && is_separator(bytes[start - 1]) {
                return None;
            }
            pos = skip_separators(bytes, pos);
            if pos == start {
                return None;
            }
        } else if start > 0 && is_path_continuation(text[..start].chars().next_back()?) {
            return None;
        }

        for (index, segment) in self.segments.iter().enumerate() {
            if index > 0 {
                let after_separators = skip_separators(bytes, pos);
                if after_separators == pos {
                    return None;
                }
                pos = after_separators;
            }
            pos = path_case.match_prefix(text, pos, segment)?;
            if !home_boundary_at(text, pos) {
                return None;
            }
        }
        Some(pos)
    }
}

/// A home path may be followed by a separator, a token delimiter, or sentence
/// punctuation. A terminal dot run is punctuation; `.txt` and `./file` are
/// longer components, so `/custom/al` must not match inside them.
fn home_boundary_at(text: &str, pos: usize) -> bool {
    let Some(next) = text[pos..].chars().next() else {
        return true;
    };
    if next == '/' || next == '\\' {
        return true;
    }
    if !is_path_continuation(next) {
        return true;
    }
    if next != '.' {
        return false;
    }
    match text[pos..].trim_start_matches('.').chars().next() {
        None => true,
        Some(after_dots) => {
            !is_path_continuation(after_dots) && after_dots != '/' && after_dots != '\\'
        }
    }
}

fn replace_spans(
    text: &str,
    mut end_at: impl FnMut(&str, usize) -> Option<usize>,
    replacement: &str,
) -> Option<String> {
    let mut output: Option<String> = None;
    let mut last = 0;
    let mut pos = 0;

    while pos < text.len() {
        let matched = if is_escaped_position(text, pos) {
            None
        } else {
            end_at(text, pos)
        };
        if let Some(end) = matched
            && end > pos
            && end <= text.len()
            && text.is_char_boundary(end)
        {
            let output = output.get_or_insert_with(|| String::with_capacity(text.len()));
            output.push_str(&text[last..pos]);
            output.push_str(replacement);
            last = end;
            pos = end;
            continue;
        }
        pos += text[pos..].chars().next().map_or(1, char::len_utf8);
    }

    output.map(|mut output| {
        output.push_str(&text[last..]);
        output
    })
}

/// True when `pos` is the character after an odd run of backslashes, i.e. the
/// character an escape sequence in JSON (or similar text) applies to. Rule
/// matches must not begin there: replacing the escaped character while leaving
/// its backslash would produce a dangling escape.
fn is_escaped_position(text: &str, pos: usize) -> bool {
    let bytes = text.as_bytes();
    let mut index = pos;
    let mut backslashes = 0usize;
    while index > 0 && bytes[index - 1] == b'\\' {
        backslashes += 1;
        index -= 1;
    }
    backslashes % 2 == 1
}

fn is_separator(byte: u8) -> bool {
    byte == b'/' || byte == b'\\'
}

fn skip_separators(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && is_separator(bytes[pos]) {
        pos += 1;
    }
    pos
}

fn is_path_continuation(character: char) -> bool {
    character.is_alphanumeric()
        || !character.is_ascii()
        || matches!(
            character,
            '_' | '-' | '.' | '@' | '+' | '~' | '%' | '$' | '#'
        )
}

fn fallback_segment_end(text: &str, start: usize) -> Option<usize> {
    let mut end = start;
    for (offset, character) in text[start..].char_indices() {
        if !is_path_continuation(character) {
            break;
        }
        end = start + offset + character.len_utf8();
    }
    if end == start {
        return None;
    }
    if text[end..]
        .chars()
        .next()
        .is_some_and(|character| character == '/' || character == '\\')
    {
        return Some(end);
    }
    while end > start && text[..end].ends_with('.') {
        end -= 1;
    }
    (end > start).then_some(end)
}

fn uid_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if start > 0 && is_separator(bytes[start - 1]) {
        return None;
    }
    let slash = match bytes.get(start..) {
        Some(rest) if rest.first() == Some(&b'/') => start,
        Some([b'\\', b'/', ..]) => start + 1,
        _ => return None,
    };
    text.get(slash..)?.strip_prefix(UID_PREFIX)?;
    let mut end = slash + UID_PREFIX.len();
    let digits_start = end;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == digits_start || !home_boundary_at(text, end) {
        return None;
    }
    Some(end)
}

fn sid_end(text: &str, start: usize) -> Option<usize> {
    if !text.get(start..)?.starts_with(SID_PREFIX) {
        return None;
    }
    if start > 0 {
        let previous = text[..start].chars().next_back()?;
        if previous.is_alphanumeric() || previous == '_' {
            return None;
        }
    }

    let bytes = text.as_bytes();
    let mut end = start + SID_PREFIX.len();
    let mut saw_digit = false;
    while end < bytes.len() {
        match bytes[end] {
            b'0'..=b'9' => {
                saw_digit = true;
                end += 1;
            }
            b'-' => end += 1,
            _ => break,
        }
    }
    if !saw_digit {
        return None;
    }
    if bytes[end - 1] != b'-'
        && let Some(next) = text[end..].chars().next()
        && (next.is_alphanumeric() || next == '_')
    {
        return None;
    }
    Some(end)
}

fn host_value_end(text: &str, start: usize) -> Option<usize> {
    let mut end = start;
    for (offset, character) in text[start..].char_indices() {
        if character.is_whitespace()
            || matches!(
                character,
                '"' | '\''
                    | '`'
                    | '<'
                    | '>'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ','
                    | ';'
                    | ':'
                    | '|'
                    | '='
            )
        {
            break;
        }
        end = start + offset + character.len_utf8();
    }
    (end > start).then_some(end)
}

fn username_start(text: &str, at: usize, floor: usize) -> usize {
    let mut start = at;
    for (offset, character) in text[floor..at].char_indices().rev() {
        if is_username_character(character) {
            start = floor + offset;
        } else {
            break;
        }
    }
    start
}

fn is_username_character(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '.' | '_' | '-' | '+')
}

fn hostname_token_end(text: &str, start: usize) -> Option<usize> {
    let mut end = start;
    for (offset, character) in text[start..].char_indices() {
        if is_hostname_character(character) {
            end = start + offset + character.len_utf8();
        } else {
            break;
        }
    }
    (end > start).then_some(end)
}

fn is_hostname_character(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '.' | '-' | '_')
}

fn token_span(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut start = from;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    if start == bytes.len() {
        return None;
    }
    let mut end = start;
    while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
        end += 1;
    }
    Some((start, end))
}

fn nth_token(text: &str, wanted: usize) -> Option<(usize, usize)> {
    let mut from = 0;
    for index in 0..=wanted {
        let (start, end) = token_span(text, from)?;
        if index == wanted {
            return Some((start, end));
        }
        from = end;
    }
    None
}

fn is_month(token: &str) -> bool {
    matches!(
        token,
        "Jan"
            | "Feb"
            | "Mar"
            | "Apr"
            | "May"
            | "Jun"
            | "Jul"
            | "Aug"
            | "Sep"
            | "Oct"
            | "Nov"
            | "Dec"
    )
}

/// Returns the hostname token in a journal/syslog header. This is direct
/// token matching, not timestamp parsing: RFC 3164 (`Oct 11 22:14:15 host`),
/// ISO-timestamp headers, and RFC 5424 (`<PRI>1 timestamp host`) place the
/// hostname at a known token index.
fn header_host_span(line: &str) -> Option<(usize, usize)> {
    let header = if let Some(qualified) = line.strip_prefix('<') {
        let (priority, header) = qualified.split_once('>')?;
        if priority.is_empty() || !priority.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        header
    } else {
        line
    };
    let offset = line.len() - header.len();
    let (first_start, first_end) = token_span(header, 0)?;
    let first = &header[first_start..first_end];
    let host_token = if is_month(first) {
        3
    } else if (offset != 0 && first.bytes().all(|b| b.is_ascii_digit()))
        || (first.len() == 10 && first.as_bytes()[4] == b'-' && first.as_bytes()[7] == b'-')
    {
        2
    } else if first.chars().next().is_some_and(|c| c.is_ascii_digit())
        && (first.contains('-') || first.contains(':'))
    {
        1
    } else {
        return None;
    };
    nth_token(header, host_token).map(|(start, end)| (offset + start, offset + end))
}

/// Per-export mapping from identified app names to stable `app-<6hex>` aliases.
///
/// Construct with a fresh caller-supplied salt and exactly the app class,
/// bundle-id, executable-basename, or rule-pattern values the exporter has
/// identified. Lookups are exact: this type never scans text or parses JSON,
/// so unrelated strings cannot be misidentified as app names.
///
/// The alias is a correlation token, not anonymisation: six hex digits expose
/// only 24 bits and collisions are possible. The std `DefaultHasher` is used
/// with the caller salt mixed in; std does not promise hash stability across
/// Rust releases, which is acceptable because a fresh salt is required for
/// each export. Within one export, the same salt and name produce the same
/// token in every file.
#[derive(Clone, Debug)]
pub struct AppAliases {
    aliases: BTreeMap<String, String>,
}

impl AppAliases {
    /// Builds the alias map for one export. Empty names are ignored;
    /// duplicate names share one alias.
    #[must_use]
    pub fn new<I, S>(salt: impl AsRef<[u8]>, app_names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let salt = salt.as_ref();
        let mut aliases = BTreeMap::new();
        for name in app_names {
            let name = name.as_ref();
            if name.is_empty() {
                continue;
            }
            aliases
                .entry(name.to_owned())
                .or_insert_with(|| app_alias(salt, name));
        }
        Self { aliases }
    }

    /// Returns the alias for an exporter-identified app value, or `None` when
    /// the value was not registered. Exact matching is intentional.
    #[must_use]
    pub fn alias_for(&self, app_name: &str) -> Option<&str> {
        self.aliases.get(app_name).map(String::as_str)
    }
}

fn app_alias(salt: &[u8], app_name: &str) -> String {
    let mut hasher = DefaultHasher::new();
    salt.hash(&mut hasher);
    app_name.hash(&mut hasher);
    format!("app-{:06x}", hasher.finish() & 0x00ff_ffff)
}

/// Exact GNOME Shell user unit approved for the compositor journal allowlist.
pub const GNOME_SHELL_UNIT: &str = "org.gnome.Shell@wayland.service";

/// True when a KDE Qt logging category is OmniTiler-owned
/// (`omnitiler.activeborder` or any other `omnitiler.*` category).
#[must_use]
pub fn kde_category_allowed(category: &str) -> bool {
    category.starts_with("omnitiler.")
}

/// True when a `kwin_scripting` message starts with `omnitiler:` or explicitly
/// mentions the `omnitiler-kwin` component.
#[must_use]
pub fn kde_script_message_allowed(message: &str) -> bool {
    message.starts_with("omnitiler:") || message.contains("omnitiler-kwin")
}

/// Membership test for one KDE metadata/message pair. Time windows and line
/// caps are applied by the exporter before calling this predicate.
#[must_use]
pub fn kde_journal_record_allowed(category: &str, message: &str) -> bool {
    kde_category_allowed(category)
        || (category == "kwin_scripting" && kde_script_message_allowed(message))
}

/// True only for the exact approved GNOME Shell unit.
#[must_use]
pub fn gnome_unit_allowed(unit: &str) -> bool {
    unit == GNOME_SHELL_UNIT
}

/// True when a GNOME Shell extension message carries the `[omnitiler]` token.
#[must_use]
pub fn gnome_message_allowed(message: &str) -> bool {
    message.contains("[omnitiler]")
}

/// Membership test for one GNOME unit/message pair. Time windows and line
/// caps are applied by the exporter before calling this predicate.
#[must_use]
pub fn gnome_journal_record_allowed(unit: &str, message: &str) -> bool {
    gnome_unit_allowed(unit) && gnome_message_allowed(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        home: Option<&str>,
        path_case: PathCase,
        hostname: Option<&str>,
        username: Option<&str>,
        text: &str,
    ) -> String {
        Scrubber::new(home, path_case, hostname, username).scrub(text)
    }

    fn scrub(text: &str) -> String {
        run(None, PathCase::Sensitive, None, None, text)
    }

    #[test]
    fn resolved_home_handles_separator_and_json_escape_variants() {
        let home = Some("/home/alice");
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "/home/alice/Documents/tax.pdf"
            ),
            "<HOME>/Documents/tax.pdf"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "\\home\\alice\\Documents"
            ),
            "<HOME>\\Documents"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "/home\\alice/Documents"
            ),
            "<HOME>/Documents"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "\\/home\\/alice\\/Documents"
            ),
            "<HOME>\\/Documents"
        );
    }

    #[test]
    fn resolved_home_requires_a_path_boundary() {
        let home = Some("/custom/al");
        let home_text = |text| run(home, PathCase::Sensitive, None, None, text);
        assert_eq!(home_text("/custom/alice/file"), "/custom/alice/file");
        assert_eq!(home_text("/custom/al-other"), "/custom/al-other");
        assert_eq!(home_text("/custom/al_other"), "/custom/al_other");
        assert_eq!(home_text("/custom/al.txt"), "/custom/al.txt");
        assert_eq!(home_text("/custom/al./file"), "/custom/al./file");
        assert_eq!(home_text("see /custom/al/file"), "see <HOME>/file");
        assert_eq!(home_text("see /custom/al."), "see <HOME>.");
        assert_eq!(home_text("see /custom/al, ok"), "see <HOME>, ok");
        assert_eq!(home_text("/custom/al"), "<HOME>");
    }

    #[test]
    fn resolved_home_case_mode_is_explicit() {
        let home = Some("C:\\Users\\Alice");
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "C:\\Users\\Alice\\file"
            ),
            "<HOME>\\file"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "c:\\users\\alice\\file"
            ),
            "c:\\users\\alice\\file"
        );
        assert_eq!(
            run(
                home,
                PathCase::Insensitive,
                None,
                None,
                "c:/Users/alice\\file"
            ),
            "<HOME>\\file"
        );
        assert_eq!(
            run(
                Some("/Users/Élise"),
                PathCase::Insensitive,
                None,
                None,
                "/users/élise/file",
            ),
            "<HOME>/file"
        );
    }

    #[test]
    fn generic_home_patterns_cover_all_supported_shapes() {
        assert_eq!(scrub("/home/bob/file"), "<HOME>/file");
        assert_eq!(scrub("/Users/bob/file"), "<HOME>/file");
        assert_eq!(scrub("C:\\Users\\bob\\AppData"), "<HOME>\\AppData");
        assert_eq!(scrub("C:/Users/bob/AppData"), "<HOME>/AppData");
        assert_eq!(scrub("C:\\\\Users\\\\bob\\\\AppData"), "<HOME>\\\\AppData");
        assert_eq!(scrub("D:\\/Users\\/bob/AppData"), "<HOME>/AppData");
        assert_eq!(scrub("/homepage/bob"), "/homepage/bob");
        assert_eq!(scrub("/home/"), "/home/");
        assert_eq!(scrub("ABC:\\Users\\bob"), "ABC:\\Users\\bob");
    }

    #[test]
    fn generic_home_patterns_follow_case_mode_and_keep_punctuation() {
        assert_eq!(scrub("/HOME/bob/file"), "/HOME/bob/file");
        assert_eq!(scrub("C:\\users\\bob\\file"), "C:\\users\\bob\\file");
        assert_eq!(
            run(None, PathCase::Insensitive, None, None, "/HOME/bob/file"),
            "<HOME>/file"
        );
        assert_eq!(
            run(
                None,
                PathCase::Insensitive,
                None,
                None,
                "c:\\users\\bob\\file"
            ),
            "<HOME>\\file"
        );
        assert_eq!(
            run(None, PathCase::Insensitive, None, None, "see /home/bob."),
            "see <HOME>."
        );
    }

    #[test]
    fn runtime_uid_directory_is_replaced_but_not_partial_tokens() {
        assert_eq!(
            scrub("/run/user/1000/wayland-0"),
            "/run/user/<UID>/wayland-0"
        );
        assert_eq!(scrub("socket=/run/user/1000"), "socket=/run/user/<UID>");
        assert_eq!(scrub("/run/user/1000abc"), "/run/user/1000abc");
        assert_eq!(scrub("/run/user/not-a-uid"), "/run/user/not-a-uid");
    }

    #[test]
    fn hostname_headers_and_journal_fields() {
        let host = Some("myhost");
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                host,
                None,
                "Oct 11 22:14:15 myhost app[42]: msg"
            ),
            "Oct 11 22:14:15 <HOST> app[42]: msg"
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                host,
                None,
                "Oct  1 01:02:03 myhost kernel: msg"
            ),
            "Oct  1 01:02:03 <HOST> kernel: msg"
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                host,
                None,
                "2026-12-04T10:11:12Z myhost app: msg"
            ),
            "2026-12-04T10:11:12Z <HOST> app: msg"
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                host,
                None,
                "<34>1 2026-12-04T10:11:12.123+11:00 myhost app - - msg"
            ),
            "<34>1 2026-12-04T10:11:12.123+11:00 <HOST> app - - msg"
        );
        for (input, expected) in [
            (
                "<34>Oct 11 22:14:15 myhost app: msg",
                "<34>Oct 11 22:14:15 <HOST> app: msg",
            ),
            (
                "2026-12-04 10:11:12 myhost app: msg",
                "2026-12-04 10:11:12 <HOST> app: msg",
            ),
        ] {
            assert_eq!(run(None, PathCase::Sensitive, host, None, input), expected);
        }
        assert_eq!(
            run(None, PathCase::Sensitive, host, None, "_HOSTNAME=myhost\n"),
            "_HOSTNAME=<HOST>\n"
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                host,
                None,
                "message mentions myhost"
            ),
            "message mentions myhost"
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                host,
                None,
                "_HOSTNAME=myhost-extra"
            ),
            "_HOSTNAME=myhost-extra"
        );
    }

    #[test]
    fn short_hostnames_are_not_matched_as_hostnames() {
        let host = Some("pc");
        assert_eq!(
            run(None, PathCase::Sensitive, host, None, "_HOSTNAME=pc\n"),
            "_HOSTNAME=pc\n"
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                host,
                None,
                "Oct 11 22:14:15 pc app: msg"
            ),
            "Oct 11 22:14:15 pc app: msg"
        );
    }

    #[test]
    fn user_at_host_tokens_are_replaced_when_either_identity_matches() {
        let host = Some("myhost");
        let user = Some("alice");
        assert_eq!(
            run(None, PathCase::Sensitive, host, user, "alice@myhost"),
            "<USER>@<HOST>"
        );
        assert_eq!(
            run(None, PathCase::Sensitive, host, user, "bob@myhost"),
            "<USER>@<HOST>"
        );
        assert_eq!(
            run(None, PathCase::Sensitive, host, user, "alice@buildbox"),
            "<USER>@<HOST>"
        );
        assert_eq!(
            run(None, PathCase::Sensitive, host, user, "bob@buildbox"),
            "bob@buildbox"
        );
        assert_eq!(
            run(None, PathCase::Sensitive, host, user, "alice@myhost:22"),
            "<USER>@<HOST>:22"
        );
        assert_eq!(
            run(None, PathCase::Sensitive, host, user, "alice@myhost."),
            "<USER>@<HOST>."
        );
        assert_eq!(
            run(
                None,
                PathCase::Insensitive,
                Some("MyHost"),
                Some("Alice"),
                "alice@myhost"
            ),
            "<USER>@<HOST>"
        );
        assert_eq!(
            run(
                None,
                PathCase::Insensitive,
                host,
                user,
                r"DOMAIN\alice@myhost"
            ),
            r"DOMAIN\<USER>@<HOST>"
        );
    }

    #[test]
    fn windows_sids_are_replaced_only_as_complete_tokens() {
        let sid = "S-1-5-21-1111111111-2222222222-3333333333-1001";
        assert_eq!(
            scrub(&format!("user {sid} logged in")),
            "user <SID> logged in"
        );
        assert_eq!(scrub("\"S-1-5-21-1-2-3-1001\""), "\"<SID>\"");
        assert_eq!(scrub("S-1-5-21-1-2-3-1001-suffix"), "<SID>suffix");
        assert_eq!(scrub("S-1-5-32-544"), "S-1-5-32-544");
        assert_eq!(scrub("XS-1-5-21-1"), "XS-1-5-21-1");
        assert_eq!(scrub("S-1-5-21-1abc"), "S-1-5-21-1abc");
    }

    #[test]
    fn escaped_json_separators_and_quotes_remain_valid_json() {
        let windows = Some("C:\\Users\\Alice");
        assert_eq!(
            run(
                windows,
                PathCase::Insensitive,
                None,
                None,
                r#"{"p":"C:\\Users\\Alice\\Documents","q":"a \"quote\""}"#
            ),
            r#"{"p":"<HOME>\\Documents","q":"a \"quote\""}"#
        );

        assert_eq!(
            scrub(r#"{"p":"\/home\/alice\/file"}"#),
            r#"{"p":"<HOME>\/file"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\/home\/bob\"tail"}"#),
            r#"{"p":"<HOME>\"tail"}"#
        );
        assert_eq!(
            run(
                Some("/home/al"),
                PathCase::Sensitive,
                None,
                None,
                r#"{"p":"\/home\/alice2"}"#
            ),
            r#"{"p":"<HOME>"}"#
        );
        assert_eq!(
            run(
                Some("/custom/al"),
                PathCase::Sensitive,
                None,
                None,
                r#"{"p":"\/custom\/al\"tail"}"#
            ),
            r#"{"p":"<HOME>\"tail"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\/run/user/1000"}"#),
            r#"{"p":"/run/user/<UID>"}"#
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                Some("myhost"),
                Some("n"),
                r#"{"p":"line\n@myhost","q":"a \"quote\""}"#
            ),
            r#"{"p":"line\n@myhost","q":"a \"quote\""}"#
        );
        assert_eq!(
            run(
                windows,
                PathCase::Insensitive,
                None,
                None,
                r#"{"p":"C:\\Users\\Alice\\\"tail","q":"ok"}"#
            ),
            r#"{"p":"<HOME>\\\"tail","q":"ok"}"#
        );
        assert_eq!(
            run(
                windows,
                PathCase::Insensitive,
                None,
                None,
                r#"{"p":"C:\\Users\\Alice\u0020tail","q":"ok"}"#
            ),
            r#"{"p":"<HOME>\u0020tail","q":"ok"}"#
        );
    }

    #[test]
    fn app_aliases_correlate_across_files_and_ignore_unregistered_values() {
        let names = ["firefox", "com.apple.Terminal", "Code.exe", "firefox"];
        let first = AppAliases::new(b"export-salt-one", names);
        let second = AppAliases::new(
            b"export-salt-one",
            ["Code.exe", "firefox", "com.apple.Terminal"],
        );

        for name in ["firefox", "com.apple.Terminal", "Code.exe"] {
            let alias = first.alias_for(name).expect("registered app");
            assert_eq!(alias, second.alias_for(name).unwrap());
            assert!(alias.starts_with("app-"));
            assert_eq!(alias.len(), 10);
            assert!(
                alias[4..]
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            );
        }

        let other_salt = AppAliases::new(
            b"export-salt-two",
            ["firefox", "com.apple.Terminal", "Code.exe"],
        );
        assert!(
            ["firefox", "com.apple.Terminal", "Code.exe"]
                .iter()
                .any(|name| first.alias_for(name) != other_salt.alias_for(name))
        );
        assert!(first.alias_for("firefox*").is_none());
        assert!(first.alias_for("log line mentioning firefox").is_none());
        assert!(first.alias_for("").is_none());
    }

    #[test]
    fn app_rule_patterns_redact_only_when_registered() {
        let aliases = AppAliases::new(b"salt", ["firefox", "rule: firefox*", ""]);
        assert!(aliases.alias_for("firefox").is_some());
        assert!(aliases.alias_for("rule: firefox*").is_some());
        assert!(aliases.alias_for("firefox*").is_none());
        assert!(aliases.alias_for("").is_none());
    }

    #[test]
    fn kde_journal_allowlist_uses_exact_categories_and_script_prefixes() {
        assert!(kde_category_allowed("omnitiler.activeborder"));
        assert!(kde_category_allowed("omnitiler.script-config"));
        assert!(!kde_category_allowed("omnitiler"));
        assert!(!kde_category_allowed("kwin_scripting"));
        assert!(kde_script_message_allowed("omnitiler: installed"));
        assert!(kde_script_message_allowed("loaded omnitiler-kwin"));
        assert!(!kde_script_message_allowed("prefix omnitiler: suffix"));
        assert!(kde_journal_record_allowed(
            "omnitiler.activeborder",
            "anything"
        ));
        assert!(kde_journal_record_allowed(
            "kwin_scripting",
            "omnitiler: installed"
        ));
        assert!(!kde_journal_record_allowed("kwin_scripting", "unrelated"));
        assert!(!kde_journal_record_allowed("other", "omnitiler: installed"));
    }

    #[test]
    fn gnome_journal_allowlist_uses_the_exact_unit_and_message_token() {
        assert!(gnome_unit_allowed("org.gnome.Shell@wayland.service"));
        assert!(!gnome_unit_allowed("org.gnome.Shell@x11.service"));
        assert!(gnome_message_allowed("[omnitiler] ready"));
        assert!(!gnome_message_allowed("omnitiler ready"));
        assert!(gnome_journal_record_allowed(
            "org.gnome.Shell@wayland.service",
            "[omnitiler] ready"
        ));
        assert!(!gnome_journal_record_allowed(
            "org.gnome.Shell@wayland.service",
            "unrelated"
        ));
    }
}
