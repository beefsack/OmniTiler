//! Deterministic, dependency-free scrubbing for diagnostics exports.
//!
//! [`Scrubber`] implements the ordered exporter rules in
//! `docs/changes/observability-and-diagnostics.md` section 3.3 items 1-5:
//! resolved home, generic home-path fallback, runtime UID directories,
//! hostname/username tokens, and Windows SIDs. The caller injects every
//! machine-specific value; this module performs no environment discovery.
//! Matching is textual (no JSON parsing) and every replacement token is plain
//! ASCII. Path matches start on complete raw or escaped separators (or after a
//! recognized JSON escape), and token boundaries preserve closing JSON quotes.
//!
//! [`AppAliases`] is the separately opt-in app-name redactor for values the
//! exporter has already identified as an app class, bundle id, executable
//! basename, or per-app rule pattern; it never scans a document by itself.
//! The journal predicates at the bottom are membership checks only; time and
//! line-count selection stay with the exporter.
//!
//! A `scheme://` URL pass runs before every path and identity rule. Home rules
//! replace a complete home-rooted path, including its descendants, with
//! `<HOME-PATH>`; they are not a general absolute-path classifier.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

const HOME_TOKEN: &str = "<HOME-PATH>";
const URL_TOKEN: &str = "<URL>";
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
/// Construct it once per export and pass every text, JSON, or journal
/// file through [`Self::scrub`]; pass each already-decoded structured-log
/// field value through [`Self::scrub_value`]. `home` is the resolved home
/// directory; `hostname` and `username` are the resolved local names. A
/// hostname shorter than three characters is not matched as a hostname to
/// avoid replacing common short strings; a `user@host` token is still redacted
/// when the username matches.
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
    /// URLs run before every path and identity rule, exact home runs before
    /// the generic home fallback, and SIDs last.
    #[must_use]
    pub fn scrub(&self, text: &str) -> String {
        self.scrub_with(text, false)
    }

    /// Scrubs one already-decoded field value as a single token.
    ///
    /// A matched URL or home path consumes the rest of `value`, so whitespace
    /// decoded from `%20` cannot leave a path or URL tail outside the
    /// replacement. Other passes keep their normal token boundaries. Callers
    /// must pass one field value, not free text containing several tokens.
    #[must_use]
    pub fn scrub_value(&self, value: &str) -> String {
        self.scrub_with(value, true)
    }

    fn scrub_with(&self, text: &str, whole_value: bool) -> String {
        let mut current: Cow<'_, str> = Cow::Borrowed(text);
        current = next_stage(current, |input| redact_urls(input, whole_value));
        current = next_stage(current, |input| {
            self.redact_resolved_home(input, whole_value)
        });
        current = next_stage(current, |input| {
            self.redact_home_patterns(input, whole_value)
        });
        current = next_stage(current, |input| self.redact_runtime_uid(input));
        current = next_stage(current, |input| self.redact_user_host_tokens(input));
        current = next_stage(current, |input| self.redact_hostname_fields(input));
        current = next_stage(current, |input| self.redact_header_hosts(input));
        current = next_stage(current, |input| self.redact_windows_sids(input));
        current.into_owned()
    }

    fn redact_resolved_home(&self, text: &str, whole_value: bool) -> Option<String> {
        let home = self.home.as_ref()?;
        replace_spans(
            text,
            |input, start| {
                let root_end = home.end_at(input, start, self.path_case)?;
                Some(token_extent(input, start, root_end, whole_value))
            },
            HOME_TOKEN,
        )
    }

    fn redact_home_patterns(&self, text: &str, whole_value: bool) -> Option<String> {
        replace_spans(
            text,
            |input, start| {
                let root_end = self.fallback_home_end(input, start)?;
                Some(token_extent(input, start, root_end, whole_value))
            },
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
            let mut user_start = username_start(text, at, last);
            let mut consume_introducer = false;
            if user_start > last && is_escaped_position(text, user_start) {
                // A JSON control escape may sit directly before the username.
                // Its letter is a valid username character, so the backward
                // scan includes it; skip it and preserve the escape bytes.
                // `\u` keeps the previous consume-the-introducer behavior so a
                // replacement cannot leave a half escape behind.
                match text.as_bytes()[user_start] {
                    b'b' | b'f' | b'n' | b'r' | b't' => user_start += 1,
                    b'u' => consume_introducer = true,
                    _ => {}
                }
            }
            if user_start == at {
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
            // Otherwise retain ordinary separators such as DOMAIN\alice.
            let start = user_start - usize::from(consume_introducer);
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
        if !path_token_start_boundary(text, start, true) {
            return None;
        }
        let keyword_start = match bytes.get(start..) {
            Some(rest) if rest.first() == Some(&b'/') => skip_separators(bytes, start),
            Some([b'\\', b'/', ..]) => skip_separators(bytes, start),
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
        if !path_token_start_boundary(text, start, false) {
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

/// Replaces every `scheme://...` URL with `<URL>`.
///
/// A scheme starts at an ASCII letter and consumes following ASCII letters,
/// digits, `+`, `-`, and `.`; the two separators after `:` may each be a raw
/// `/` or a JSON-escaped `\/`. Matching is textual and deliberately accepts
/// mixed encodings. With `whole_value`, a match consumes the rest of the
/// input, which lets decoded `%20` whitespace stay inside the replacement.
fn redact_urls(text: &str, whole_value: bool) -> Option<String> {
    let bytes = text.as_bytes();
    let mut output: Option<String> = None;
    let mut last = 0;
    let mut pos = 0;
    let mut after_escape = false;

    while pos < text.len() {
        if bytes[pos] == b'\\'
            && let Some(escape_end) = json_escape_end(text, pos)
        {
            // Keep recognized escape bytes verbatim. A URL may start directly
            // after an escape even though its first letter then follows the
            // escape's own letter.
            pos = escape_end;
            after_escape = true;
            continue;
        }
        let byte = bytes[pos];
        // A letter preceded by another letter belongs to a run already
        // considered at that run's start. Digits, `+`, `-`, and `.` cannot
        // start a scheme, so a following letter is still a candidate. A
        // recognized escape makes the following position a fresh start.
        if byte.is_ascii_alphabetic()
            && (after_escape || pos == 0 || !bytes[pos - 1].is_ascii_alphabetic())
        {
            let mut scheme_end = pos + 1;
            while scheme_end < bytes.len() && is_uri_scheme_byte(bytes[scheme_end]) {
                scheme_end += 1;
            }
            if bytes.get(scheme_end) == Some(&b':')
                && let Some(body_start) = url_separator_pair_end(bytes, scheme_end + 1)
            {
                let end = token_extent(text, pos, body_start, whole_value);
                let output = output.get_or_insert_with(|| String::with_capacity(text.len()));
                output.push_str(&text[last..pos]);
                output.push_str(URL_TOKEN);
                last = end;
                pos = end;
                after_escape = false;
                continue;
            }
            pos = scheme_end;
            after_escape = false;
            continue;
        }
        pos += text[pos..].chars().next().map_or(1, char::len_utf8);
        after_escape = false;
    }

    output.map(|mut output| {
        output.push_str(&text[last..]);
        output
    })
}

fn is_uri_scheme_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')
}

/// Consumes exactly two URL slashes starting at `pos`. Each slash is either
/// raw (`/`) or a JSON escape (`\/`).
fn url_separator_pair_end(bytes: &[u8], pos: usize) -> Option<usize> {
    let after_first = escaped_or_raw_slash_end(bytes, pos)?;
    escaped_or_raw_slash_end(bytes, after_first)
}

fn escaped_or_raw_slash_end(bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes.get(pos..) {
        Some([b'/', ..]) => Some(pos + 1),
        Some([b'\\', b'/', ..]) => Some(pos + 2),
        _ => None,
    }
}

/// Returns the extent of a match that starts at `start` and currently ends at
/// `root_end`.
///
/// A decoded single field value is matched as one token, so whitespace
/// decoded from `%20` stays inside the replacement. Free text keeps ordinary
/// token boundaries.
fn token_extent(text: &str, start: usize, root_end: usize, whole_value: bool) -> usize {
    if whole_value {
        text.len()
    } else {
        token_end_after(text, start, root_end)
    }
}

/// Extends a match that starts at `start` and currently ends at `root_end` to
/// the end of its enclosing token.
///
/// A token directly wrapped by `"`, `'`, or `` ` `` ends at the matching
/// unescaped closing delimiter, so spaces are included; the scan never crosses
/// a line or an unescaped double quote that is not its own delimiter. If no
/// closing delimiter appears before such a boundary, the token ends there
/// instead, so a path tail cannot leak past the wrapper. Every other token
/// ends at the first whitespace or unescaped double quote.
/// Backslashes are ordinary token characters here: a Windows `\tax.pdf`
/// remnant is never decoded as a JSON tab escape, and only quote escaping uses
/// backslash parity. Closing quote delimiters are preserved outside the
/// replacement.
fn token_end_after(text: &str, start: usize, root_end: usize) -> usize {
    let close = enclosing_delimiter(text, start);
    for (offset, character) in text[root_end..].char_indices() {
        let pos = root_end + offset;
        let line_end = matches!(character, '\r' | '\n');
        let whitespace_end = close.is_none() && character.is_whitespace();
        let quote_end =
            (character == '"' || close == Some(character)) && !is_escaped_position(text, pos);
        if line_end || whitespace_end || quote_end {
            return pos;
        }
    }
    text.len()
}

/// Returns the closing delimiter when the token starting at `start` is
/// directly wrapped by a recognized opening quote.
fn enclosing_delimiter(text: &str, start: usize) -> Option<char> {
    let previous_index = text[..start].char_indices().next_back()?.0;
    let previous = text[previous_index..].chars().next()?;
    let close = match previous {
        '"' => '"',
        '\'' => '\'',
        '`' => '`',
        _ => return None,
    };
    (!is_escaped_position(text, previous_index)).then_some(close)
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
            // Start only at the beginning of a separator run; a match midway
            // through `\/` would leave a dangling escape. The same boundary as
            // the fallback keeps a resolved `/home/<user>` from matching
            // inside a system path such as `/usr/lib/home/<user>`.
            if !path_token_start_boundary(text, start, true) {
                return None;
            }
            pos = skip_separators(bytes, pos);
            if pos == start {
                return None;
            }
        } else if !path_token_start_boundary(text, start, false) {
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

/// A home root may be followed by a separator, a token delimiter, or sentence
/// punctuation. A terminal dot run is punctuation; `.txt` and `./file` are
/// longer components, so `/custom/al` must not match inside them. The
/// whole-path pass then consumes any following punctuation or terminal dots.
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
    is_component_binding_char(character) || !character.is_ascii()
}

/// True when `character` binds to an adjacent path component in ordinary text.
///
/// Unlike [`is_path_continuation`], non-ASCII punctuation does not bind, so a
/// fullwidth colon in `路径：/home/bob` still starts a path.
fn is_component_binding_char(character: char) -> bool {
    character.is_alphanumeric()
        || matches!(
            character,
            '_' | '-' | '.' | '@' | '+' | '~' | '%' | '$' | '#'
        )
}

/// True at the start of a path token.
///
/// `absolute` rejects a start midway through a leading separator run. A
/// recognized JSON escape ending immediately before the start is a boundary,
/// so `\t/home/bob` and `\u0020/home/bob` redact the path while leaving the
/// escape bytes outside the replacement.
fn path_token_start_boundary(text: &str, start: usize, absolute: bool) -> bool {
    let Some(previous) = text[..start].chars().next_back() else {
        return true;
    };
    if json_escape_ending_at(text, start) {
        return true;
    }
    if absolute && is_separator_char(previous) {
        return false;
    }
    !is_component_binding_char(previous)
}

/// True when a complete recognized JSON escape sequence ends at `end`.
fn json_escape_ending_at(text: &str, end: usize) -> bool {
    let bytes = text.as_bytes();
    if end >= 2 {
        let introducer = end - 2;
        if bytes[introducer] == b'\\'
            && !is_escaped_position(text, introducer)
            && matches!(
                bytes[end - 1],
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't'
            )
        {
            return true;
        }
    }
    end >= 6
        && bytes[end - 6] == b'\\'
        && !is_escaped_position(text, end - 6)
        && bytes[end - 5] == b'u'
        && bytes[end - 4..end]
            .iter()
            .all(|byte| byte.is_ascii_hexdigit())
}

/// End of a recognized JSON escape starting at `start`, or `None` for an
/// ordinary backslash such as a raw Windows separator.
///
/// Callers scanning left to right must treat escapes as pairs; this helper
/// deliberately does not re-check the introducing backslash's parity so a long
/// backslash run stays linear.
fn json_escape_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'\\') {
        return None;
    }
    match bytes.get(start + 1).copied()? {
        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => Some(start + 2),
        b'u' => {
            let end = start + 6;
            (end <= bytes.len()
                && bytes[start + 2..end]
                    .iter()
                    .all(|byte| byte.is_ascii_hexdigit()))
            .then_some(end)
        }
        _ => None,
    }
}

fn is_separator_char(character: char) -> bool {
    character == '/' || character == '\\'
}

/// Returns the end of the username segment after a generic `/home`, `/Users`,
/// or `[A-Za-z]:\Users` root. [`token_end_after`] then extends the replacement
/// over the remaining descendant path.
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

/// Exact GNOME Shell user units approved for the compositor journal
/// allowlist. Both units are explicit: no pattern or prefix broadening.
pub const GNOME_SHELL_UNIT: &str = "org.gnome.Shell@wayland.service";
/// The `org.gnome.Shell@user.service` variant used by some hosts.
pub const GNOME_SHELL_USER_UNIT: &str = "org.gnome.Shell@user.service";
/// Every exact GNOME Shell unit the journal allowlist admits.
pub const GNOME_SHELL_UNITS: [&str; 2] = [GNOME_SHELL_UNIT, GNOME_SHELL_USER_UNIT];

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

/// Membership test for one KDE metadata/process/message triple. Time windows
/// and line caps are applied by the exporter before calling this predicate.
/// `js` is shared by every KWin script and QML, so only an exact Wayland
/// KWin process name (`kwin_wayland`, or `.kwin_wayland-w` for the
/// Nix-wrapped binary) and a literal OmniTiler prefix qualify those rows.
#[must_use]
pub fn kde_journal_record_allowed(category: &str, comm: &str, message: &str) -> bool {
    kde_category_allowed(category)
        || (category == "kwin_scripting" && kde_script_message_allowed(message))
        || (category == "js"
            && matches!(comm, "kwin_wayland" | ".kwin_wayland-w")
            && message.starts_with("omnitiler:"))
}

/// True only for one of the exact approved GNOME Shell units.
#[must_use]
pub fn gnome_unit_allowed(unit: &str) -> bool {
    GNOME_SHELL_UNITS.contains(&unit)
}

/// True when a GNOME Shell extension message starts with the exact
/// `[omnitiler]` marker token. The marker must lead the MESSAGE (the
/// logger's own prefix); an incidental later mention does not qualify.
#[must_use]
pub fn gnome_message_allowed(message: &str) -> bool {
    message == "[omnitiler]" || message.starts_with("[omnitiler] ")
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
            "<HOME-PATH>"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "\\home\\alice\\Documents"
            ),
            "<HOME-PATH>"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "/home\\alice/Documents"
            ),
            "<HOME-PATH>"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "\\/home\\/alice\\/Documents"
            ),
            "<HOME-PATH>"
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
        assert_eq!(home_text("see /custom/al/file"), "see <HOME-PATH>");
        assert_eq!(home_text("see /custom/al."), "see <HOME-PATH>");
        assert_eq!(home_text("see /custom/al, ok"), "see <HOME-PATH> ok");
        assert_eq!(home_text("/custom/al"), "<HOME-PATH>");
    }

    #[test]
    fn resolved_home_rejects_nested_component_matches() {
        let home = Some("/home/bob");
        let home_text = |text| run(home, PathCase::Sensitive, None, None, text);

        assert_eq!(
            home_text("/usr/lib/home/bob/file"),
            "/usr/lib/home/bob/file"
        );
        assert_eq!(
            home_text("/usr/lib, /home/bob/file"),
            "/usr/lib, <HOME-PATH>"
        );
        assert_eq!(
            home_text(r#"{"p":"\t\/home\/bob\/file"}"#),
            r#"{"p":"\t<HOME-PATH>"}"#
        );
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
            "<HOME-PATH>"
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
            "<HOME-PATH>"
        );
        assert_eq!(
            run(
                Some("/Users/Élise"),
                PathCase::Insensitive,
                None,
                None,
                "/users/élise/file",
            ),
            "<HOME-PATH>"
        );
    }

    #[test]
    fn generic_home_patterns_cover_all_supported_shapes() {
        assert_eq!(scrub("/home/bob/file"), "<HOME-PATH>");
        assert_eq!(scrub("/Users/bob/file"), "<HOME-PATH>");
        assert_eq!(scrub("C:\\Users\\bob\\AppData"), "<HOME-PATH>");
        assert_eq!(scrub("C:/Users/bob/AppData"), "<HOME-PATH>");
        assert_eq!(scrub("C:\\\\Users\\\\bob\\\\AppData"), "<HOME-PATH>");
        assert_eq!(scrub("D:\\/Users\\/bob/AppData"), "<HOME-PATH>");
        assert_eq!(scrub("/homepage/bob"), "/homepage/bob");
        assert_eq!(scrub("/home/"), "/home/");
        assert_eq!(scrub("ABC:\\Users\\bob"), "ABC:\\Users\\bob");
    }

    #[test]
    fn generic_home_patterns_follow_case_mode_and_consume_punctuation() {
        assert_eq!(scrub("/HOME/bob/file"), "/HOME/bob/file");
        assert_eq!(scrub("C:\\users\\bob\\file"), "C:\\users\\bob\\file");
        assert_eq!(
            run(None, PathCase::Insensitive, None, None, "/HOME/bob/file"),
            "<HOME-PATH>"
        );
        assert_eq!(
            run(
                None,
                PathCase::Insensitive,
                None,
                None,
                "c:\\users\\bob\\file"
            ),
            "<HOME-PATH>"
        );
        assert_eq!(
            run(None, PathCase::Insensitive, None, None, "see /home/bob."),
            "see <HOME-PATH>"
        );
    }

    #[test]
    fn scheme_urls_are_replaced_before_path_and_identity_passes() {
        assert_eq!(scrub("http://example.com"), "<URL>");
        assert_eq!(
            scrub("see https://example.com/path?q=1#frag now"),
            "see <URL> now"
        );
        assert_eq!(scrub("file:///home/alice/Documents/tax.pdf"), "<URL>");
        assert_eq!(scrub("fetch custom+v1.2://host/path?x=y#z"), "fetch <URL>");
        assert_eq!(
            run(
                Some("/home/alice"),
                PathCase::Sensitive,
                None,
                None,
                "file:///home/alice/Documents/tax.pdf"
            ),
            "<URL>"
        );
        assert_eq!(
            run(
                Some("/home/alice"),
                PathCase::Sensitive,
                None,
                None,
                "https://example.com/home/alice"
            ),
            "<URL>"
        );
        assert_eq!(
            run(
                None,
                PathCase::Sensitive,
                Some("myhost"),
                Some("alice"),
                "https://alice@myhost/path"
            ),
            "<URL>"
        );
        assert_eq!(
            scrub(r#"{"u":"https:\/\/example.com\/a?b=1#c"}"#),
            r#"{"u":"<URL>"}"#
        );
        assert_eq!(
            scrub(r#"{"u":"file:\/\/\/home\/alice\/tax.pdf"}"#),
            r#"{"u":"<URL>"}"#
        );
        assert_eq!(
            scrub(r#"{"u":"https:\//example.com","q":"ok"}"#),
            r#"{"u":"<URL>","q":"ok"}"#
        );
        assert_eq!(scrub("file://"), "<URL>");
        assert_eq!(scrub("http:/example.com"), "http:/example.com");
    }

    #[test]
    fn home_paths_consume_descendants_and_preserve_syntax() {
        let home = Some("/home/alice");
        let run_home = |text| run(home, PathCase::Sensitive, None, None, text);

        assert_eq!(
            run_home("open /home/alice/Documents/tax.pdf now"),
            "open <HOME-PATH> now"
        );
        assert_eq!(
            run_home(r#""/home/alice/My Documents/tax.pdf""#),
            r#""<HOME-PATH>""#
        );
        assert_eq!(
            run_home("'/home/alice/My Documents/tax.pdf'"),
            "'<HOME-PATH>'"
        );
        assert_eq!(run_home("`/home/alice/file`"), "`<HOME-PATH>`");
        assert_eq!(run_home("path=(/home/alice/file)"), "path=(<HOME-PATH>");
        assert_eq!(
            run_home(r#"{"p":"\/home\/alice\/My Documents\/tax.pdf","q":"ok"}"#),
            r#"{"p":"<HOME-PATH>","q":"ok"}"#
        );
        assert_eq!(
            run_home(r#"{"p":"\/home\/alice\/file\"tail","q":"ok"}"#),
            r#"{"p":"<HOME-PATH>","q":"ok"}"#
        );
        assert_eq!(run_home("see /home/alice/file, ok"), "see <HOME-PATH> ok");
        assert_eq!(run_home("/home/alice/file(1)"), "<HOME-PATH>");
    }

    #[test]
    fn escape_prefixed_home_and_url_tokens_are_redacted_without_breaking_json() {
        assert_eq!(
            scrub(r#"{"u":"\thttps://example.com/a"}"#),
            r#"{"u":"\t<URL>"}"#
        );
        assert_eq!(
            scrub(r#"{"u":"\u0020https://example.com/a"}"#),
            r#"{"u":"\u0020<URL>"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\t/home/bob/file"}"#),
            r#"{"p":"\t<HOME-PATH>"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\t\/home\/bob\/file"}"#),
            r#"{"p":"\t<HOME-PATH>"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\u0020/home/bob/file"}"#),
            r#"{"p":"\u0020<HOME-PATH>"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\u0020\/home\/bob\/file"}"#),
            r#"{"p":"\u0020<HOME-PATH>"}"#
        );
        assert_eq!(scrub("路径：/home/bob/file"), "路径：<HOME-PATH>");
        assert_eq!(
            scrub(r#"{"p":"\tC:\\Users\\bob\\file"}"#),
            r#"{"p":"\t<HOME-PATH>"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\u0020C:\\Users\\bob\\file"}"#),
            r#"{"p":"\u0020<HOME-PATH>"}"#
        );
    }

    #[test]
    fn wrapper_boundaries_do_not_swallow_json_syntax_or_later_tokens() {
        let home = Some("/home/alice");
        let run_home = |text| run(home, PathCase::Sensitive, None, None, text);

        assert_eq!(
            run_home(r#"{"p":"'/home/alice/file","a":"it's"}"#),
            r#"{"p":"'<HOME-PATH>","a":"it's"}"#
        );
        assert_eq!(
            run_home(r#"{"p":"'/home/alice/My Documents/file","a":"x"}"#),
            r#"{"p":"'<HOME-PATH>","a":"x"}"#
        );
        assert_eq!(
            run_home(r#"{"p":["[/home/alice/file"]}"#),
            r#"{"p":["[<HOME-PATH>"]}"#
        );
        assert_eq!(
            run_home(r#"{"p":"[/home/alice/a]/secret"}"#),
            r#"{"p":"[<HOME-PATH>"}"#
        );
        assert_eq!(
            scrub("see (https://example.com/a?x=1)y=secret) now"),
            "see (<URL> now"
        );
        assert_eq!(
            scrub(r#"{"u":"'https://example.com/a","a":"it's"}"#),
            r#"{"u":"'<URL>","a":"it's"}"#
        );
        assert_eq!(
            scrub(r#"{"u":"'https://example.com/a b","a":"x"}"#),
            r#"{"u":"'<URL>","a":"x"}"#
        );
    }

    #[test]
    fn home_path_boundary_rule_is_textual() {
        let home = Some("/home/alice");
        let run_home = |text| run(home, PathCase::Sensitive, None, None, text);

        assert_eq!(
            run_home("before /home/alice/My Documents after"),
            "before <HOME-PATH> Documents after"
        );
        assert_eq!(
            run_home(r#""/home/alice/My Documents"after"#),
            r#""<HOME-PATH>"after"#
        );
        assert_eq!(run_home("x='/home/alice/a b';"), "x='<HOME-PATH>';");
        assert_eq!(run_home("/home/alice/a,b;c"), "<HOME-PATH>");
    }

    #[test]
    fn decoded_field_values_use_whole_value_token_semantics() {
        let home = Some("/home/alice");
        let scrubber = Scrubber::new(home, PathCase::Sensitive, None, None);
        let run_value = |text| scrubber.scrub_value(text);

        assert_eq!(run_value("/home/alice/My Documents/tax.pdf"), "<HOME-PATH>");
        assert_eq!(run_value("https://example.com/my secret"), "<URL>");
        assert_eq!(run_value("/home/bob/My Documents/other.pdf"), "<HOME-PATH>");
        assert_eq!(run_value("/usr/lib/libfoo.so"), "/usr/lib/libfoo.so");
        assert_eq!(
            run_value("/run/user/1000/My Documents/report.pdf"),
            "/run/user/<UID>/My Documents/report.pdf"
        );
        assert_eq!(
            run(
                home,
                PathCase::Sensitive,
                None,
                None,
                "before /home/alice/My Documents after"
            ),
            "before <HOME-PATH> Documents after"
        );
    }

    #[test]
    fn home_fallback_ignores_nested_home_components_in_system_paths() {
        assert_eq!(scrub("/usr/lib/libfoo.so"), "/usr/lib/libfoo.so");
        assert_eq!(
            scrub("/nix/store/abc123-pkg-1.0/bin/tool"),
            "/nix/store/abc123-pkg-1.0/bin/tool"
        );
        assert_eq!(scrub("/usr/lib/home/bob/file"), "/usr/lib/home/bob/file");
        assert_eq!(
            scrub("/nix/store/hash-home-1.0/home/bob"),
            "/nix/store/hash-home-1.0/home/bob"
        );
        assert_eq!(
            scrub("/usr/share/Users/bob/file"),
            "/usr/share/Users/bob/file"
        );
        assert_eq!(scrub("/usr/lib, /home/bob/file"), "/usr/lib, <HOME-PATH>");
        assert_eq!(scrub("/usr/lib:/home/bob/file"), "/usr/lib:<HOME-PATH>");
    }

    #[test]
    fn raw_windows_remnants_are_not_decoded_as_json_escapes() {
        let windows = Some("C:\\Users\\Alice");
        assert_eq!(
            run(
                windows,
                PathCase::Sensitive,
                None,
                None,
                "C:\\Users\\Alice\\tax.pdf"
            ),
            "<HOME-PATH>"
        );
        assert_eq!(
            run(
                windows,
                PathCase::Sensitive,
                None,
                None,
                r#"{"p":"C:\\Users\\Alice\\tax.pdf","q":"ok"}"#
            ),
            r#"{"p":"<HOME-PATH>","q":"ok"}"#
        );
        assert_eq!(
            run(
                windows,
                PathCase::Sensitive,
                None,
                None,
                r#"{"p":"C:\\Users\\Alice\tax.pdf","q":"ok"}"#
            ),
            r#"{"p":"<HOME-PATH>","q":"ok"}"#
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
    fn json_control_escape_before_username_only_is_preserved() {
        for letter in ['b', 'f', 'n', 'r', 't'] {
            let input = format!(r#"{{"p":"\{letter}alice@buildbox","q":"ok"}}"#);
            let expected = format!(r#"{{"p":"\{letter}<USER>@<HOST>","q":"ok"}}"#);
            assert_eq!(
                run(
                    None,
                    PathCase::Sensitive,
                    Some("myhost"),
                    Some("alice"),
                    &input
                ),
                expected,
                "literal JSON escape \\{letter} must be retained"
            );
        }
    }

    #[test]
    fn json_control_escape_before_username_and_host_is_preserved() {
        for letter in ['b', 'f', 'n', 'r', 't'] {
            let input = format!(r#"{{"p":"\{letter}alice@myhost","q":"ok"}}"#);
            let expected = format!(r#"{{"p":"\{letter}<USER>@<HOST>","q":"ok"}}"#);
            assert_eq!(
                run(
                    None,
                    PathCase::Sensitive,
                    Some("myhost"),
                    Some("alice"),
                    &input
                ),
                expected,
                "literal JSON escape \\{letter} must be retained"
            );
        }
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
            r#"{"p":"<HOME-PATH>","q":"a \"quote\""}"#
        );

        assert_eq!(
            scrub(r#"{"p":"\/home\/alice\/file"}"#),
            r#"{"p":"<HOME-PATH>"}"#
        );
        assert_eq!(
            scrub(r#"{"p":"\/home\/bob\"tail"}"#),
            r#"{"p":"<HOME-PATH>"}"#
        );
        assert_eq!(
            run(
                Some("/home/al"),
                PathCase::Sensitive,
                None,
                None,
                r#"{"p":"\/home\/alice2"}"#
            ),
            r#"{"p":"<HOME-PATH>"}"#
        );
        assert_eq!(
            run(
                Some("/custom/al"),
                PathCase::Sensitive,
                None,
                None,
                r#"{"p":"\/custom\/al\"tail"}"#
            ),
            r#"{"p":"<HOME-PATH>"}"#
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
            r#"{"p":"<HOME-PATH>","q":"ok"}"#
        );
        assert_eq!(
            run(
                windows,
                PathCase::Insensitive,
                None,
                None,
                r#"{"p":"C:\\Users\\Alice\u0020tail","q":"ok"}"#
            ),
            r#"{"p":"<HOME-PATH>","q":"ok"}"#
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
            "",
            "anything"
        ));
        assert!(kde_journal_record_allowed(
            "kwin_scripting",
            ".kwin_wayland-w",
            "omnitiler: installed"
        ));
        assert!(!kde_journal_record_allowed(
            "kwin_scripting",
            "kwin_wayland",
            "unrelated"
        ));
        assert!(!kde_journal_record_allowed(
            "other",
            "kwin_wayland",
            "omnitiler: installed"
        ));
        assert!(!kde_journal_record_allowed(
            "js",
            "kwin_wayland",
            "unrelated"
        ));
    }

    #[test]
    fn kde_js_journal_rows_require_a_wayland_kwin_comm_and_literal_prefix() {
        assert!(kde_journal_record_allowed(
            "js",
            "kwin_wayland",
            "omnitiler:world:ready ev=ready"
        ));
        assert!(kde_journal_record_allowed(
            "js",
            ".kwin_wayland-w",
            "omnitiler:world:ready ev=wrapped"
        ));
        assert!(!kde_journal_record_allowed(
            "js",
            ".kwin_wayland_w",
            "omnitiler:world:ready ev=launcher"
        ));
        assert!(!kde_journal_record_allowed(
            "js",
            "kwin_x11",
            "omnitiler:world:ready ev=x11"
        ));
        assert!(!kde_journal_record_allowed(
            "js",
            "",
            "omnitiler:world:ready ev=missing"
        ));
        assert!(!kde_journal_record_allowed(
            "js",
            "kwin_wayland",
            "foreign omnitiler: prefix"
        ));
        assert!(!kde_journal_record_allowed(
            "js",
            "kwin_wayland",
            "loaded omnitiler-kwin"
        ));
    }

    #[test]
    fn gnome_journal_allowlist_uses_the_exact_units_and_message_token() {
        assert!(gnome_unit_allowed("org.gnome.Shell@wayland.service"));
        assert!(gnome_unit_allowed("org.gnome.Shell@user.service"));
        assert!(!gnome_unit_allowed("org.gnome.Shell@x11.service"));
        assert!(!gnome_unit_allowed("org.gnome.Shell@wayland.servicex"));
        assert!(!gnome_unit_allowed("org.gnome.Shell@*.service"));
        assert!(!gnome_unit_allowed("gnome-shell.service"));
        assert!(gnome_message_allowed("[omnitiler] ready"));
        assert!(gnome_message_allowed("[omnitiler]"));
        assert!(!gnome_message_allowed("x [omnitiler] ready"));
        assert!(!gnome_message_allowed("[omnitiler]ready"));
        assert!(!gnome_message_allowed("omnitiler ready"));
        assert!(gnome_journal_record_allowed(
            "org.gnome.Shell@wayland.service",
            "[omnitiler] ready"
        ));
        assert!(gnome_journal_record_allowed(
            "org.gnome.Shell@user.service",
            "[omnitiler] warn: ready"
        ));
        assert!(!gnome_journal_record_allowed(
            "org.gnome.Shell@user.service",
            "unrelated"
        ));
        assert!(!gnome_journal_record_allowed(
            "org.gnome.Shell@x11.service",
            "[omnitiler] ready"
        ));
    }
}
