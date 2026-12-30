//! Structured single-line log formatting for `tiler-log`.
//!
//! Every line has exactly this shape (one ASCII line, newline-terminated):
//!
//! ```text
//! <ISO-8601-UTC-ms> | <LEVEL5> | <component> | <event> | <key=value ...>
//! ```
//!
//! The timestamp is computed with pure `std` civil-date arithmetic. Components
//! and events are closed enums, field keys are a closed enum, and values are
//! rendered either from borrowed text or lazily from `Display`. Values are
//! ASCII-escaped: every byte outside safe printable ASCII, including space,
//! `%`, `|`, `=`, CR/LF/tab/NUL and all other controls, and every UTF-8 byte,
//! is written as an uppercase `%HH` escape. A value can therefore never inject
//! a delimiter or a second line.
//!
//! The cap is measured after escaping. A record that would exceed
//! [`LINE_CAP_BYTES`] (including the trailing newline) is replaced by one
//! bounded `WARN | log | line-omitted` marker.
//!
//! # Decoding rule
//!
//! Readers tokenize first, then decode once: split the line on ` | ` into the
//! timestamp, `LEVEL5`, component, event, and field payload; split the payload
//! on single spaces into `key=value` fields (keys and values never contain a
//! raw space); split each field on the first `=`; finally apply exactly one
//! percent-decode pass to the value. `%HH` is not recursive: `%25` decodes to
//! `%`, and `%2541` decodes to `%41`, not `A`. Component, event, and key
//! columns are closed tokens and are never escaped.
//!
//! # Trust boundary
//!
//! Escaping guarantees line integrity and ASCII output, not privacy. Callers
//! must pass only the safe values listed by the observability specification
//! (`docs/changes/observability-and-diagnostics.md` §3.1-3.2): opaque
//! session-local ids, app class/bundle basename, geometry, counters, and
//! closed-vocabulary outcome tokens. Window titles, URLs, document paths,
//! clipboard content, keystrokes, environment/auth material, and full
//! executable paths must never be passed as field values. There is
//! deliberately no API for an arbitrary raw message.

use std::fmt::{self, Write as _};
use std::time::{Duration, UNIX_EPOCH};

/// Hard cap for one formatted line, including the trailing newline.
pub const LINE_CAP_BYTES: usize = 4096;

/// Generates a closed token vocabulary with a stable wire token per variant.
macro_rules! token_enum {
    (
        $(#[$meta:meta])*
        $name:ident {
            $($variant:ident => $token:literal),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            /// Every token of this closed vocabulary, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// Canonical wire token.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $token),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

/// Severity of one record, also used as the live filtering threshold.
///
/// The numeric order is `ERROR < WARN < INFO < DEBUG`: a record is enabled
/// when its value is less than or equal to the configured maximum. The default
/// threshold is [`Level::Info`]. Hosts may change it at any time through a
/// relaxed atomic store; no restart or formatter reconfiguration is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

impl Level {
    /// Default filtering threshold, as required by the observability spec.
    pub const DEFAULT: Self = Self::Info;

    /// Stable atomic representation.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Decode a stored atomic value, rejecting values outside the vocabulary.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Error),
            1 => Some(Self::Warn),
            2 => Some(Self::Info),
            3 => Some(Self::Debug),
            _ => None,
        }
    }

    /// Fixed five-character column used by the line schema.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN ",
            Self::Info => "INFO ",
            Self::Debug => "DEBUG",
        }
    }

    /// Lowercase token for non-line contexts (for example a control reply).
    pub const fn token(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }

    /// Whether a record at `self` is enabled by the `threshold` maximum.
    pub const fn is_enabled(self, threshold: Self) -> bool {
        (self as u8) <= (threshold as u8)
    }
}

impl Default for Level {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl fmt::Display for Level {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.token())
    }
}

token_enum! {
    /// Closed lowercase emission-source vocabulary.
    ///
    /// Components are deliberately not arbitrary strings: adding a new emitter
    /// requires a new variant and token here.
    Component {
        Core => "core",
        Broker => "broker",
        Daemon => "daemon",
        KwinScript => "kwin-script",
        KwinEffect => "kwin-effect",
        GnomeExt => "gnome-ext",
        Settings => "settings",
        Shortcuts => "shortcuts",
        Panic => "panic",
        Log => "log",
    }
}

token_enum! {
    /// Closed hyphenated event vocabulary.
    ///
    /// There is intentionally no constructor from a runtime string. New events
    /// must be added here so the token vocabulary stays auditable and grep-able.
    Event {
        SessionStarted => "session-started",
        SessionStopped => "session-stopped",
        WorldCall => "world-call",
        DragPreviewProjection => "drag-preview-projection",
        PersistenceOutcome => "persistence-outcome",
        BrokerFault => "broker-fault",
        CommandRefused => "command-refused",
        CommandNoEffect => "command-no-effect",
        ResumeProofRefused => "resume-proof-refused",
        ResizeRefused => "resize-refused",
        ScopeHeld => "scope-held",
        ScopeRecovered => "scope-recovered",
        SleepEntered => "sleep-entered",
        WakeRecovered => "wake-recovered",
        DisplayHotplug => "display-hotplug",
        SettingsReloaded => "settings-reloaded",
        PreimageRestored => "preimage-restored",
        LinesDropped => "lines-dropped",
        LineOmitted => "line-omitted",
        ThreadPanic => "thread-panic",
        FullscreenProtected => "fullscreen-protected",
        FullscreenReleased => "fullscreen-released",
        TapDisabled => "tap-disabled",
        TapRecovered => "tap-recovered",
        HookDisabled => "hook-disabled",
        HookRecovered => "hook-recovered",
        PermissionLost => "permission-lost",
        PermissionRecovered => "permission-recovered",
    }
}

token_enum! {
    /// Closed field-key vocabulary.
    ///
    /// Keys deliberately exclude privacy-sensitive names (titles, paths, URLs,
    /// clipboard text, environment/auth material, native handles); values are
    /// still caller-filtered per the module trust boundary.
    FieldKey {
        Version => "version",
        Host => "host",
        Mode => "mode",
        Req => "req",
        Cmdseq => "cmdseq",
        Op => "op",
        Subject => "subject",
        Dir => "dir",
        Internal => "internal",
        Wire => "wire",
        Output => "output",
        Window => "window",
        Ws => "ws",
        Origin => "origin",
        Action => "action",
        Outcome => "outcome",
        Dropped => "dropped",
        Component => "component",
        Role => "role",
        File => "file",
        Line => "line",
        Col => "col",
        Payload => "payload",
        Bytes => "bytes",
        Cap => "cap",
        Gen => "gen",
        Rev => "rev",
        Obs => "obs",
        Reason => "reason",
        Count => "count",
        State => "state",
        Rect => "rect",
        Scale => "scale",
        RefreshHz => "refresh_hz",
        App => "app",
        Bundle => "bundle",
        Executable => "executable",
        DurUs => "dur_us",
        P99Us => "p99_us",
        PreimageCount => "preimage_count",
    }
}

/// One structured field: a closed-vocabulary key plus an explicit value.
///
/// Values are either borrowed text or a borrow of something implementing
/// `Display`. The latter is formatted only after the live level gate accepts
/// the record, so disabled debug records perform no value formatting.
///
/// # Trust boundary
///
/// This type guarantees ASCII output, single-line output, and delimiter
/// escaping. It does not redact content. Pass only values permitted by
/// `docs/changes/observability-and-diagnostics.md` §3.2; never titles, URLs,
/// clipboard text, typed keys, environment/auth material, or full paths.
#[derive(Clone, Copy)]
pub struct Field<'a> {
    key: FieldKey,
    value: FieldValue<'a>,
}

#[derive(Clone, Copy)]
enum FieldValue<'a> {
    Text(&'a str),
    Display(&'a (dyn fmt::Display + 'a)),
}

impl<'a> Field<'a> {
    /// Borrowed text value. Escaped when the record is formatted.
    pub const fn text(key: FieldKey, value: &'a str) -> Self {
        Self {
            key,
            value: FieldValue::Text(value),
        }
    }

    /// Lazily formatted value; `Display` runs only when the record is emitted.
    ///
    /// Passing a concrete value (`&42_u64`, `&token`) coerces to the trait
    /// object at the call site.
    pub fn display(key: FieldKey, value: &'a dyn fmt::Display) -> Self {
        Self {
            key,
            value: FieldValue::Display(value),
        }
    }

    /// Closed-vocabulary key of this field.
    pub const fn key(self) -> FieldKey {
        self.key
    }

    fn write_value(&self, out: &mut impl fmt::Write) -> fmt::Result {
        match self.value {
            FieldValue::Text(text) => write_escaped(out, text),
            FieldValue::Display(value) => {
                let mut escaped = EscapedWriter { out };
                write!(&mut escaped, "{value}")
            }
        }
    }
}

/// Format one structured record, bounding the result to [`LINE_CAP_BYTES`].
///
/// The returned line always ends with `\n`. The cap is applied after value
/// escaping. If the fully formatted record would exceed the cap, the result is
/// instead one `WARN | log | line-omitted | bytes=<n> cap=4096` marker carrying
/// the same timestamp; `<n>` is the number of escaped bytes the omitted line
/// would have occupied, including its newline.
pub(crate) fn format_line(
    level: Level,
    component: Component,
    event: Event,
    fields: &[Field<'_>],
    time: std::time::SystemTime,
) -> String {
    let mut out = CappedWriter::new();
    let _ = write_timestamp(&mut out, time);
    let _ = write!(
        &mut out,
        " | {} | {} | {} | ",
        level.label(),
        component.as_str(),
        event.as_str()
    );
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            let _ = out.write_char(' ');
        }
        let _ = out.write_str(field.key.as_str());
        let _ = out.write_char('=');
        let _ = field.write_value(&mut out);
    }
    let _ = out.write_char('\n');

    if out.written > LINE_CAP_BYTES {
        // Reuse the capped buffer instead of allocating a second String for
        // the rare omission marker.
        out.stored.clear();
        let _ = write_timestamp(&mut out.stored, time);
        let _ = writeln!(
            &mut out.stored,
            " | {} | {} | {} | bytes={} cap={}",
            Level::Warn.label(),
            Component::Log.as_str(),
            Event::LineOmitted.as_str(),
            out.written,
            LINE_CAP_BYTES
        );
        debug_assert!(out.stored.len() <= LINE_CAP_BYTES);
    }
    out.stored
}

/// Write one UTC timestamp in the fixed `YYYY-MM-DDTHH:MM:SS.mmmZ` schema.
///
/// Pure `std`: no date/time crate and no allocation. Times before the Unix epoch
/// clamp to the epoch; the log pipeline only ever passes `SystemTime::now()`.
pub(crate) fn write_timestamp(
    out: &mut impl std::fmt::Write,
    time: std::time::SystemTime,
) -> std::fmt::Result {
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let seconds = since_epoch.as_secs();
    let millis = since_epoch.subsec_millis();
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / 3_600;
    let minute = (day_seconds / 60) % 60;
    let second = day_seconds % 60;
    write!(
        out,
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
    )
}

/// Howard Hinnant's civil-from-days algorithm over Unix day numbers.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// A formatter sink that keeps at most one capped line while counting the full
/// attempted length. Overflow text is dropped; the caller substitutes a marker.
struct CappedWriter {
    stored: String,
    written: usize,
}

impl CappedWriter {
    fn new() -> Self {
        Self {
            // Typical lines are well under 256 bytes; the cap is enforced on
            // the rare long-value path without reserving 4 KiB per record.
            stored: String::with_capacity(128),
            written: 0,
        }
    }
}

impl fmt::Write for CappedWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.written = self.written.saturating_add(text.len());
        if self.stored.len() < LINE_CAP_BYTES {
            let room = LINE_CAP_BYTES - self.stored.len();
            let mut take = room.min(text.len());
            while take > 0 && !text.is_char_boundary(take) {
                take -= 1;
            }
            self.stored.push_str(&text[..take]);
        }
        Ok(())
    }
}

/// Adapter that percent-escapes every chunk a `Display` implementation writes.
struct EscapedWriter<'a, W: fmt::Write> {
    out: &'a mut W,
}

impl<W: fmt::Write> fmt::Write for EscapedWriter<'_, W> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write_escaped(self.out, text)
    }
}

/// Escape one value to printable ASCII on a single line.
///
/// Everything outside printable ASCII (0x21..=0x7e), plus space, `%`, `|`, and
/// `=`, is emitted as uppercase `%XX` over its UTF-8 bytes. Iterating bytes
/// keeps multibyte UTF-8 on the encoded path; every slice emitted verbatim is a
/// run of safe ASCII bytes and therefore a valid char boundary.
fn write_escaped(out: &mut impl fmt::Write, text: &str) -> fmt::Result {
    let bytes = text.as_bytes();
    let mut run_start = 0;
    for (index, &byte) in bytes.iter().enumerate() {
        if !is_safe_value_byte(byte) {
            if run_start < index {
                out.write_str(&text[run_start..index])?;
            }
            write!(out, "%{byte:02X}")?;
            run_start = index + 1;
        }
    }
    if run_start < bytes.len() {
        out.write_str(&text[run_start..])?;
    }
    Ok(())
}

fn is_safe_value_byte(byte: u8) -> bool {
    (0x21..=0x7e).contains(&byte) && !matches!(byte, b'%' | b'|' | b'=')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn timestamp(seconds: u64, millis: u32) -> String {
        let mut text = String::new();
        write_timestamp(
            &mut text,
            UNIX_EPOCH + Duration::new(seconds, millis * 1_000_000),
        )
        .unwrap();
        text
    }

    fn encoded_value(value: &str) -> String {
        let mut encoded = String::new();
        write_escaped(&mut encoded, value).unwrap();
        encoded
    }

    /// The documented reader rule: tokenize first, then exactly one percent
    /// decode pass over the value.
    fn percent_decode(encoded: &str) -> String {
        let bytes = encoded.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' {
                assert!(index + 2 < bytes.len(), "truncated escape");
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap();
                decoded.push(u8::from_str_radix(hex, 16).unwrap());
                index += 3;
            } else {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8(decoded).unwrap()
    }

    #[test]
    fn timestamp_matches_known_instants() {
        assert_eq!(timestamp(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(timestamp(1_796_184_902, 184), "2026-12-02T04:15:02.184Z");
        assert_eq!(timestamp(951_827_696, 789), "2000-02-29T12:34:56.789Z");
        assert_eq!(timestamp(0, 0).len(), 24);
    }

    #[test]
    fn level_labels_are_fixed_width() {
        assert_eq!(Level::Error.label(), "ERROR");
        assert_eq!(Level::Warn.label(), "WARN ");
        assert_eq!(Level::Info.label(), "INFO ");
        assert_eq!(Level::Debug.label(), "DEBUG");
        for level in [Level::Error, Level::Warn, Level::Info, Level::Debug] {
            assert_eq!(level.label().len(), 5);
            assert!(level.token().bytes().all(|byte| byte.is_ascii_lowercase()));
        }
        assert_eq!(Level::default(), Level::Info);
        assert_eq!(Level::from_u8(4), None);
        assert!(Level::Error.is_enabled(Level::Info));
        assert!(Level::Info.is_enabled(Level::Info));
        assert!(!Level::Debug.is_enabled(Level::Info));
        assert!(Level::Debug.is_enabled(Level::Debug));
    }

    #[test]
    fn line_schema_is_exact() {
        let fields = [
            Field::text(FieldKey::Req, "c-9"),
            Field::display(FieldKey::Cmdseq, &42_u64),
        ];
        let line = format_line(
            Level::Warn,
            Component::Broker,
            Event::CommandRefused,
            &fields,
            UNIX_EPOCH,
        );
        assert_eq!(
            line,
            "1970-01-01T00:00:00.000Z | WARN  | broker | command-refused | req=c-9 cmdseq=42\n"
        );
    }

    #[test]
    fn empty_fields_still_have_the_event_column() {
        let line = format_line(
            Level::Info,
            Component::Log,
            Event::SessionStarted,
            &[],
            UNIX_EPOCH,
        );
        assert_eq!(
            line,
            "1970-01-01T00:00:00.000Z | INFO  | log | session-started | \n"
        );
    }

    #[test]
    fn values_escape_lf_cr_and_nul_injection() {
        let value = "first\nsecond\rthird\0fourth";
        let encoded = encoded_value(value);
        assert_eq!(encoded, "first%0Asecond%0Dthird%00fourth");
        assert!(!encoded.contains('\n'));
        assert!(!encoded.contains('\r'));
        assert!(!encoded.contains('\0'));
        assert_eq!(percent_decode(&encoded), value);

        let fields = [Field::text(FieldKey::Reason, value)];
        let line = format_line(
            Level::Warn,
            Component::Core,
            Event::CommandRefused,
            &fields,
            UNIX_EPOCH,
        );
        assert!(line.contains(" | reason=first%0Asecond%0Dthird%00fourth\n"));
        assert!(line.is_ascii());
        assert_eq!(line.lines().count(), 1);
    }

    #[test]
    fn values_escape_percent_and_delimiters_with_one_pass_decode() {
        let value = "100% | a=b";
        let encoded = encoded_value(value);
        assert_eq!(encoded, "100%25%20%7C%20a%3Db");
        assert_eq!(percent_decode(&encoded), value);

        let fields = [Field::text(FieldKey::Reason, value)];
        let line = format_line(
            Level::Warn,
            Component::Core,
            Event::CommandRefused,
            &fields,
            UNIX_EPOCH,
        );
        assert!(line.contains(" | reason=100%25%20%7C%20a%3Db\n"));

        // One pass only: an escaped percent is not re-interpreted with the
        // following bytes, so `%2541` is `%41`, not `A`.
        assert_eq!(percent_decode("%25"), "%");
        assert_eq!(percent_decode("%2541"), "%41");
        assert_eq!(percent_decode("a%25b%7Cc"), "a%b|c");
    }

    #[test]
    fn values_escape_multibyte_utf8_bytewise() {
        let value = "\u{e9}\u{1F600}";
        let encoded = encoded_value(value);
        assert_eq!(encoded, "%C3%A9%F0%9F%98%80");
        assert!(encoded.is_ascii());
        assert_eq!(percent_decode(&encoded), value);

        let fields = [Field::text(FieldKey::App, value)];
        let line = format_line(
            Level::Info,
            Component::Daemon,
            Event::SessionStarted,
            &fields,
            UNIX_EPOCH,
        );
        assert!(line.contains(" | app=%C3%A9%F0%9F%98%80\n"));
        assert!(line.is_ascii());
    }

    #[test]
    fn cap_is_measured_after_escaping() {
        // The raw value is ~2 KiB but escapes to ~6 KiB.
        let value = "\u{e9}".repeat(1_000);
        assert!(value.len() < LINE_CAP_BYTES);
        let fields = [Field::text(FieldKey::App, &value)];
        let line = format_line(
            Level::Info,
            Component::Daemon,
            Event::SessionStarted,
            &fields,
            UNIX_EPOCH,
        );
        assert!(line.len() <= LINE_CAP_BYTES);
        assert!(line.is_ascii());
        assert!(line.contains(" | WARN  | log | line-omitted | bytes="));
        assert!(line.contains(" cap=4096\n"));
        let reported = line
            .split("bytes=")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!(reported > LINE_CAP_BYTES);
        assert!(reported > value.len());
        assert_eq!(line.lines().count(), 1);
    }

    #[test]
    fn vocabularies_are_closed_ascii_and_unique() {
        assert_tokens(Component::ALL.iter().map(|value| value.as_str()), '-');
        assert_tokens(Event::ALL.iter().map(|value| value.as_str()), '-');
        assert_tokens(FieldKey::ALL.iter().map(|value| value.as_str()), '_');

        assert!(Component::ALL.contains(&Component::Log));
        assert!(Event::ALL.contains(&Event::LinesDropped));
        assert!(Event::ALL.contains(&Event::LineOmitted));
        for (event, token) in [
            (Event::WorldCall, "world-call"),
            (Event::DragPreviewProjection, "drag-preview-projection"),
            (Event::PersistenceOutcome, "persistence-outcome"),
            (Event::BrokerFault, "broker-fault"),
        ] {
            assert!(Event::ALL.contains(&event));
            assert_eq!(event.as_str(), token);
        }
        assert!(FieldKey::ALL.contains(&FieldKey::Dropped));
        assert!(FieldKey::ALL.contains(&FieldKey::Bytes));
        assert!(FieldKey::ALL.contains(&FieldKey::Cap));
    }

    #[test]
    fn field_keys_exclude_never_log_names() {
        const FORBIDDEN: &[&str] = &[
            "title",
            "caption",
            "url",
            "path",
            "clipboard",
            "text",
            "message",
            "user",
            "home",
            "sid",
            "hwnd",
            "token",
            "env",
            "secret",
        ];
        for key in FieldKey::ALL {
            assert!(!FORBIDDEN.contains(&key.as_str()), "{}", key.as_str());
        }
    }

    fn assert_tokens<'a>(tokens: impl Iterator<Item = &'a str>, separator: char) {
        let mut seen = HashSet::new();
        for token in tokens {
            assert!(!token.is_empty());
            assert!(token.is_ascii());
            assert!(token.starts_with(|character: char| character.is_ascii_lowercase()));
            assert!(
                token.bytes().all(|byte| byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || byte == separator as u8),
                "bad token {token}"
            );
            assert!(!token.contains("--"), "bad token {token}");
            assert!(!token.contains("__"), "bad token {token}");
            assert!(seen.insert(token), "duplicate token {token}");
        }
    }
}
