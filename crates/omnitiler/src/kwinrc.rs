//! Direct safe-Rust access to the effective `kwinrc` KConfig cascade.
//!
//! Replaces the former `kreadconfig6` subprocess reads: the tray now parses
//! the files itself and watches the user file's directory with inotify, so
//! idle tray processes neither spawn helpers nor wake on a timer. The
//! parser is deliberately small — sections, `key=value` entries, comments,
//! and the typed getters the tray needs — rather than a full KConfig clone.
//!
//! Effective reads preserve the former `--include-globals` cascade:
//! user `kwinrc`, user `kdeglobals`, then each `$XDG_CONFIG_DIRS`
//! directory's `kwinrc`, then each directory's `kdeglobals`, with KConfig
//! `[$i]`/`[$d]` marker precedence across the whole chain: key markers,
//! group `[$i]` section locks (installed when their file finishes), and
//! file-level `[$i]` suppression of later same-kind files. Only the
//! user `kwinrc` parent directory is watched (the baseline mtime poll
//! likewise noticed only that file), so a change confined to a global
//! file is picked up on the next user-file event or restart. Entries
//! before any section header, and directly under a bare `[$i]` header,
//! belong to no group and are ignored: KConfig's unnamed default
//! group is intentionally not modelled.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

/// `[Windows]` group holding the electric-border settings KWin conflicts
/// with. Other owner: `kwin/native-effect/unifiedsettings_module.cpp`.
pub const WINDOW_CONFLICT_GROUP: &str = "Windows";

const ELECTRIC_BORDER_TILING_KEY: &str = "ElectricBorderTiling";
const ELECTRIC_BORDER_MAXIMIZE_KEY: &str = "ElectricBorderMaximize";
const ELECTRIC_BORDERS_KEY: &str = "ElectricBorders";

/// User `kwinrc` path: `$XDG_CONFIG_HOME/kwinrc`, else
/// `$HOME/.config/kwinrc`. An empty `XDG_CONFIG_HOME` counts as unset.
pub fn user_kwinrc_path() -> PathBuf {
    user_kwinrc_path_for(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

pub fn user_kwinrc_path_for(xdg_config_home: Option<&str>, home: Option<&str>) -> PathBuf {
    config_home_dir_for(xdg_config_home, home).join("kwinrc")
}

fn config_home_dir_for(xdg_config_home: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(dir) = xdg_config_home.filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from(home.unwrap_or_default()).join(".config")
}

/// Whether a cascade file comes from the user or a system directory.
/// The scope decides how an inherited group lock applies: user files
/// are blocked entirely, system files may still overwrite or delete a
/// pre-existing unlocked entry (but may not insert a missing key).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KwinrcCascadeScope {
    User,
    System,
}

/// Which cascade file a path is. A file-level `[$i]` marker suppresses
/// only later files of the same kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KwinrcCascadeKind {
    Kwinrc,
    Globals,
}

/// One file of the effective cascade, tagged with its scope and kind.
/// Opaque outside this module: the `kwinrc_cascade_paths` builders are
/// the sole constructors, so callers only pass the list through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KwinrcCascadeFile {
    path: PathBuf,
    scope: KwinrcCascadeScope,
    kind: KwinrcCascadeKind,
}

/// The effective `kwinrc` cascade, highest priority first: user
/// `kwinrc`, user `kdeglobals`, each global directory's `kwinrc`, then
/// each global directory's `kdeglobals` — the order the former
/// `kreadconfig6 --include-globals` reads resolved. Global directories
/// come from `$XDG_CONFIG_DIRS` (`/etc/xdg` when unset or empty; empty
/// and relative entries are ignored, per the XDG basedir spec).
pub fn kwinrc_cascade_paths() -> Vec<KwinrcCascadeFile> {
    kwinrc_cascade_paths_for(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
        std::env::var("XDG_CONFIG_DIRS").ok().as_deref(),
    )
}

pub fn kwinrc_cascade_paths_for(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
    xdg_config_dirs: Option<&str>,
) -> Vec<KwinrcCascadeFile> {
    use KwinrcCascadeKind::{Globals, Kwinrc};
    use KwinrcCascadeScope::{System, User};
    let config_home = config_home_dir_for(xdg_config_home, home);
    let global_dirs = global_config_dirs(xdg_config_dirs);
    let file = |path: PathBuf, scope: KwinrcCascadeScope, kind: KwinrcCascadeKind| {
        KwinrcCascadeFile { path, scope, kind }
    };
    let mut paths = vec![
        file(config_home.join("kwinrc"), User, Kwinrc),
        file(config_home.join("kdeglobals"), User, Globals),
    ];
    for dir in &global_dirs {
        paths.push(file(dir.join("kwinrc"), System, Kwinrc));
    }
    for dir in &global_dirs {
        paths.push(file(dir.join("kdeglobals"), System, Globals));
    }
    paths
}

fn global_config_dirs(xdg_config_dirs: Option<&str>) -> Vec<PathBuf> {
    match xdg_config_dirs.filter(|dirs| !dirs.is_empty()) {
        None => vec![PathBuf::from("/etc/xdg")],
        Some(dirs) => dirs
            .split(':')
            .filter(|dir| !dir.is_empty() && Path::new(dir).is_absolute())
            .map(PathBuf::from)
            .collect(),
    }
}

/// Parsed `kwinrc`: group name → key → value. Later entries override
/// earlier ones, matching KConfig's read semantics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KwinrcConfig {
    groups: HashMap<String, HashMap<String, String>>,
}

impl KwinrcConfig {
    /// Parse `kwinrc` text as a standalone user file (user scope, no
    /// cascade). Blank lines and `#`/`;` comments are skipped, unknown
    /// or malformed lines are ignored, and entries before any section
    /// header belong to no group. Inline `#`/`;` inside a value is
    /// kept, as KConfig does not strip it. Key `[$i]`/`[$d]` markers
    /// and group/file `[$i]` markers apply within the text: entries in
    /// a locked section are immutable at once, while the group lock
    /// itself installs only at the end of the text, so a reopened plain
    /// section in the same text can still add or change unlocked keys.
    /// Text without group/file markers parses exactly as before.
    pub fn parse(text: &str) -> Self {
        config_from_cascade([CascadeInput {
            scope: KwinrcCascadeScope::User,
            parsed: parse_entries(text),
        }])
    }

    /// Read and parse `path`. A missing file parses as empty (every lookup
    /// then yields its default, as `kreadconfig6 --default` did); other I/O
    /// errors return `None` so callers keep their previous state.
    /// Non-UTF-8 bytes are decoded lossily, like KConfig's text codec.
    pub fn read(path: &Path) -> Option<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Some(Self::parse(&String::from_utf8_lossy(&bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Self::default()),
            Err(_) => None,
        }
    }

    /// Read a priority-ordered cascade (`paths[0]` highest priority, as
    /// from [`kwinrc_cascade_paths`]) into one effective config. Missing
    /// files are skipped; an existing but unreadable file fails the whole
    /// read (`None`). Marker precedence follows KConfig across the chain:
    /// files apply lowest-priority first, a key `[$i]` locks its key
    /// against every later entry including `[$d]`, and `[$d]` deletes
    /// lower-priority values so the key reads as absent. A group `[$i]`
    /// section additionally locks its exact group for later files once
    /// its own file has been read: user files then cannot touch the
    /// group at all, while system files may still overwrite or delete
    /// a pre-existing unlocked entry but cannot insert a missing key.
    /// A file-level `[$i]` suppresses every later (higher-priority)
    /// file of the same kind, which is skipped before it is read.
    pub fn read_cascaded(paths: &[KwinrcCascadeFile]) -> Option<Self> {
        let mut files = Vec::with_capacity(paths.len());
        let mut suppress_globals = false;
        let mut suppress_kwinrc = false;
        for file in paths.iter().rev() {
            let suppressed = match file.kind {
                KwinrcCascadeKind::Globals => suppress_globals,
                KwinrcCascadeKind::Kwinrc => suppress_kwinrc,
            };
            if suppressed {
                continue;
            }
            let parsed = match std::fs::read(&file.path) {
                Ok(bytes) => parse_entries(&String::from_utf8_lossy(&bytes)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => ParsedFile::default(),
                Err(_) => return None,
            };
            if parsed.file_immutable {
                match file.kind {
                    KwinrcCascadeKind::Globals => suppress_globals = true,
                    KwinrcCascadeKind::Kwinrc => suppress_kwinrc = true,
                }
            }
            files.push(CascadeInput {
                scope: file.scope,
                parsed,
            });
        }
        Some(config_from_cascade(files))
    }

    pub fn get(&self, group: &str, key: &str) -> Option<&str> {
        self.groups.get(group)?.get(key).map(String::as_str)
    }

    /// Bool read with the former `kreadconfig6 --type bool` semantics: a
    /// present value is false only for `false`/`0`/`no`/`off`
    /// (case-insensitive) and true for everything else, recognized or
    /// not; a missing key yields `default`.
    pub fn get_bool(&self, group: &str, key: &str, default: bool) -> bool {
        self.get(group, key).map(parse_bool).unwrap_or(default)
    }

    /// KConfig int read: a missing or unparseable value yields `default`.
    pub fn get_int(&self, group: &str, key: &str, default: i64) -> i64 {
        self.get(group, key)
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(default)
    }

    /// Effective `[Windows]` conflict against the KWin defaults
    /// (electric tiling/maximize on, borders 0): any of the three settings
    /// deviating in the conflicting direction is a conflict. Mirrors the
    /// former `kreadconfig6` reads exactly: bools use exit-code semantics
    /// (see [`get_bool`](Self::get_bool)), borders parse the printed
    /// value and an unparseable present value makes the whole read
    /// unavailable (`None`); a missing borders key counts as 0.
    pub fn window_conflicts(&self) -> Option<bool> {
        let borders = match self.get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY) {
            None => 0,
            Some(value) => value.trim().parse().ok()?,
        };
        Some(
            self.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, true)
                || self.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_MAXIMIZE_KEY, true)
                || borders != 0,
        )
    }
}

/// Effective `[Windows]` conflict over a cascaded file list (see
/// [`KwinrcConfig::read_cascaded`]): `Some` when the cascade read
/// succeeded, `None` when it did not.
pub fn read_window_conflicts_cascaded(paths: &[KwinrcCascadeFile]) -> Option<bool> {
    KwinrcConfig::read_cascaded(paths).and_then(|config| config.window_conflicts())
}

/// KConfig entry suffix marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryMarker {
    Plain,
    /// `[$i]` — immutable: locks the key against all later entries.
    Immutable,
    /// `[$d]` — delete: removes lower-priority values for the key.
    Delete,
    /// `[$e]` — encoded value; read like a plain entry here.
    Encoded,
}

struct RawEntry {
    group: String,
    key: String,
    marker: EntryMarker,
    value: String,
    /// The entry appeared in a locked section (`[G][$i]`, or any section
    /// after a file-level `[$i]`), so it applies as immutable at once.
    locked: bool,
}

/// One parsed file: its entries, whether a file-level `[$i]` appeared,
/// and the groups whose lock installs when the file ends.
#[derive(Default)]
struct ParsedFile {
    entries: Vec<RawEntry>,
    file_immutable: bool,
    immutable_groups: Vec<String>,
}

fn parse_entries(text: &str) -> ParsedFile {
    let mut parsed = ParsedFile::default();
    let mut group: Option<String> = None;
    let mut group_locked = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') {
            // A malformed header ends the current group so following
            // keys are never misattributed to the previous section.
            match parse_group_header(trimmed, parsed.file_immutable) {
                Some(header) if header.file_marker => {
                    parsed.file_immutable = true;
                    group = None;
                    group_locked = false;
                }
                Some(header) => {
                    if header.locked {
                        parsed.immutable_groups.push(header.group.clone());
                    }
                    group = Some(header.group);
                    group_locked = header.locked;
                }
                None => {
                    group = None;
                    group_locked = false;
                }
            }
            continue;
        }
        let Some(group) = group.as_deref() else {
            continue;
        };
        match trimmed.find('=') {
            Some(equal) => {
                let (key, marker) = parse_key_marker(trimmed[..equal].trim());
                if key.is_empty() {
                    continue;
                }
                parsed.entries.push(RawEntry {
                    group: group.to_owned(),
                    key: key.to_owned(),
                    marker,
                    value: unescape_value(trimmed[equal + 1..].trim()),
                    locked: group_locked,
                });
            }
            None => {
                // KConfig also writes deletions without a value part:
                // a bare `key[$d]` line.
                let (key, marker) = parse_key_marker(trimmed);
                if marker == EntryMarker::Delete && !key.is_empty() {
                    parsed.entries.push(RawEntry {
                        group: group.to_owned(),
                        key: key.to_owned(),
                        marker,
                        value: String::new(),
                        locked: group_locked,
                    });
                }
            }
        }
    }
    parsed
}

/// Effective value of one cascaded key.
#[derive(Default)]
struct EffectiveEntry {
    value: Option<String>,
    immutable: bool,
}

/// One parsed file plus the scope it was read with.
struct CascadeInput {
    scope: KwinrcCascadeScope,
    parsed: ParsedFile,
}

/// Merge entry files given lowest-priority first (see
/// [`KwinrcConfig::read_cascaded`]). Group locks install at the end of
/// the file that declared them: entries in a locked section are
/// immutable at once, but a plain reopen within the same file still
/// applies until the lock installs. Once installed, user entries in
/// the group are blocked entirely, while system entries may still
/// overwrite or delete a pre-existing unlocked entry but may not
/// insert a missing key.
fn config_from_cascade(files: impl IntoIterator<Item = CascadeInput>) -> KwinrcConfig {
    use std::collections::hash_map::Entry;
    let mut effective: HashMap<(String, String), EffectiveEntry> = HashMap::new();
    let mut locked_groups: HashSet<String> = HashSet::new();
    for input in files {
        let scope = input.scope;
        for entry in input.parsed.entries {
            let RawEntry {
                group,
                key,
                marker,
                value,
                locked,
            } = entry;
            let group_locked = locked_groups.contains(&group);
            if group_locked && scope == KwinrcCascadeScope::User {
                continue;
            }
            let slot = match effective.entry((group, key)) {
                Entry::Occupied(occupied) => occupied.into_mut(),
                Entry::Vacant(vacant) => {
                    // A system entry may not create a slot in a locked
                    // group (user files already continued above). A
                    // plain system deletion of a never-present key is
                    // a default-only tombstone with no observable
                    // state, so it is not inserted either; a locked
                    // deletion still inserts its immutable tombstone.
                    if group_locked
                        || (scope == KwinrcCascadeScope::System
                            && marker == EntryMarker::Delete
                            && !locked)
                    {
                        continue;
                    }
                    vacant.insert(EffectiveEntry::default())
                }
            };
            if slot.immutable {
                continue;
            }
            match marker {
                EntryMarker::Delete => {
                    slot.value = None;
                    if locked {
                        slot.immutable = true;
                    }
                }
                EntryMarker::Immutable => {
                    slot.value = Some(value);
                    slot.immutable = true;
                }
                EntryMarker::Plain | EntryMarker::Encoded => {
                    slot.value = Some(value);
                    if locked {
                        slot.immutable = true;
                    }
                }
            }
        }
        locked_groups.extend(input.parsed.immutable_groups);
    }
    let mut config = KwinrcConfig::default();
    for ((group, key), entry) in effective {
        if let Some(value) = entry.value {
            config.groups.entry(group).or_default().insert(key, value);
        }
    }
    config
}

/// Parsed section header outcome.
struct GroupHeader {
    group: String,
    /// Entries under this header are locked (terminal `[$i]` segment,
    /// or a file-level `[$i]` appeared earlier in the file).
    locked: bool,
    /// The header was a bare `[$i]`: a file-level marker, not a group.
    file_marker: bool,
}

/// Section header → group name. Consecutive bracketed segments
/// (`[Colors][View]`) join with `\u{1}` so subgroups never merge into
/// their parent group. A terminal `[$i]` segment locks the exact
/// group it trails (`[A][B][$i]` locks only `A`/`B`); a lone `[$i]`
/// (or one trailing only raw-empty segments, matching upstream's
/// empty group-name buffer) is the file-level marker. A non-terminal
/// `[$i]` segment stays a literal group segment. Marker admission
/// follows upstream strictly: only a literal `[$i]` that ends the
/// trimmed header line counts, and only when every bracket segment
/// sits directly against the previous `]` with no gap, so
/// `[G][$i] junk`, `[G] [$i]`, `[G] [Sub][$i]`, and `[G][ $i ]` are
/// plain literal-segment groups.
fn parse_group_header(line: &str, file_immutable: bool) -> Option<GroupHeader> {
    let mut rest = line;
    let mut segments = Vec::new();
    let mut raw_empty = Vec::new();
    let mut adjacent = true;
    while let Some(after_open) = rest.strip_prefix('[') {
        let close = after_open.find(']')?;
        let raw = &after_open[..close];
        raw_empty.push(raw.is_empty());
        segments.push(raw.trim());
        let tail = &after_open[close + 1..];
        rest = tail.trim_start();
        if rest.len() != tail.len() {
            adjacent = false;
        }
    }
    if segments.is_empty() {
        return None;
    }
    let terminal_immutable = adjacent
        && segments.last() == Some(&"$i")
        && line
            .strip_suffix("[$i]")
            .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with(']'));
    let (group_segments, locked) = if terminal_immutable {
        (&segments[..segments.len() - 1], true)
    } else {
        (&segments[..], file_immutable)
    };
    let group = group_segments.join("\u{1}");
    let prefix_raw_empty = raw_empty[..raw_empty.len() - 1].iter().all(|empty| *empty);
    if terminal_immutable && prefix_raw_empty {
        // `[$i]` alone: trailing marker with no group before it.
        Some(GroupHeader {
            group,
            locked: false,
            file_marker: true,
        })
    } else {
        Some(GroupHeader {
            group,
            locked,
            file_marker: false,
        })
    }
}

/// Split a trailing KConfig suffix marker (`key[$i]`, `key[$d]`,
/// `key[$e]`) from its plain key.
fn parse_key_marker(key: &str) -> (&str, EntryMarker) {
    if let Some(stripped) = key.strip_suffix("[$i]") {
        (stripped, EntryMarker::Immutable)
    } else if let Some(stripped) = key.strip_suffix("[$d]") {
        (stripped, EntryMarker::Delete)
    } else if let Some(stripped) = key.strip_suffix("[$e]") {
        (stripped, EntryMarker::Encoded)
    } else {
        (key, EntryMarker::Plain)
    }
}

/// KConfig value unescaping for the sequences its writer emits; an
/// unrecognized escape yields the escaped character itself.
fn unescape_value(value: &str) -> String {
    if !value.contains('\\') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn parse_bool(value: &str) -> bool {
    // Mirrors `kreadconfig6 --type bool`: false only for these spellings.
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "false" | "0" | "no" | "off"
    )
}

/// Outcome of one [`KwinrcWatcher::wait_for_change`] call. The
/// watcher guarantees the loss diagnostics implied by `WatchLost`
/// and `WatchLostTerminal` are reported at most once per loss
/// episode: a later `Terminal` for the same episode is silent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KwinrcWaitOutcome {
    /// Relevant change: rescan silently.
    Changed,
    /// Target watch lost for the first time: log once and rescan
    /// once. A replacement may already be re-armed in the same batch.
    WatchLost,
    /// Target watch (or anchor) lost terminally as the first report
    /// of this episode: log once, rescan once, then stop.
    WatchLostTerminal,
    /// Stop silently: terminal loss already reported as `WatchLost`,
    /// or a wait after a terminal outcome.
    Terminal,
    /// Woken for shutdown: stop silently.
    Shutdown,
}

/// Blocking directory watch on the file's parent directory.
///
/// Watching the directory instead of the file itself covers atomic
/// replacement (KConfig saves via temp file + rename, which lands as
/// `MOVED_TO`), first appearance of a previously missing file, and
/// in-place edits. [`KwinrcWatcher::wait_for_change`] blocks in `poll`
/// with no timeout, so an idle watcher never wakes the process. Only
/// this one file's directory is watched: changes confined to global
/// cascade files do not fire it (see the module docs).
///
/// If that directory is deleted or moved, an anchor watch on its
/// parent (the grandparent directory) reports a replacement
/// directory at the same path; a fresh watch is armed on the
/// replacement before the change is reported, and waiting continues
/// with no polling. Losing the anchor itself (deleted, moved, or
/// removed) is terminal even if the target watch is still set —
/// the target inode may have moved with its parent, so that watch
/// no longer proves the path. With no anchor armed, target-watch
/// loss is likewise terminal. See [`KwinrcWaitOutcome`].
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct KwinrcWatcher {
    inner: std::sync::Arc<KwinrcWatcherInner>,
    // Current-watch ownership lives in the waiting clone (`wait` takes
    // `&mut self`); other clones only wake. Descriptors are raw inotify
    // watch numbers (`i32`) from the one shared inotify fd.
    target_wd: Option<i32>,
    anchor_wd: Option<i32>,
    stale_target_wd: Option<i32>,
    awaiting_replacement: bool,
    loss_reported: bool,
    stopped: bool,
}

#[cfg(target_os = "linux")]
struct KwinrcWatcherInner {
    inotify_fd: std::os::fd::OwnedFd,
    wake_read: std::os::fd::OwnedFd,
    wake_write: std::os::fd::OwnedFd,
    file_name: String,
    dir_name: String,
    target_dir: PathBuf,
}

#[cfg(target_os = "linux")]
impl KwinrcWatcher {
    /// Watch `path`'s parent directory for changes to `path`. Create the
    /// watcher before the first read so a change racing startup cannot be
    /// missed between reading and watching.
    pub fn new(path: &Path) -> io::Result<Self> {
        use rustix::fs::inotify;
        let inotify_fd =
            inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let target_wd = inotify::add_watch(&inotify_fd, parent, target_watch_flags())?;
        // Best-effort anchor: without it the watcher still works until
        // the target watch is lost, then stops (see the type docs).
        let anchor_wd = anchor_watch(&inotify_fd, parent);
        // NONBLOCK on the shutdown pipe: `wake` must never block, even
        // when a previous wake byte is still unread.
        let (wake_read, wake_write) = rustix::pipe::pipe_with(
            rustix::pipe::PipeFlags::CLOEXEC | rustix::pipe::PipeFlags::NONBLOCK,
        )?;
        Ok(Self {
            inner: std::sync::Arc::new(KwinrcWatcherInner {
                inotify_fd,
                wake_read,
                wake_write,
                file_name: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                dir_name: parent
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                target_dir: parent.to_path_buf(),
            }),
            target_wd: Some(target_wd),
            anchor_wd,
            stale_target_wd: None,
            awaiting_replacement: false,
            loss_reported: false,
            stopped: false,
        })
    }

    fn arm_target(&self) -> io::Result<i32> {
        Ok(rustix::fs::inotify::add_watch(
            &self.inner.inotify_fd,
            &self.inner.target_dir,
            target_watch_flags(),
        )?)
    }

    /// Block until the watched file changes or [`wake`](Self::wake) is
    /// called; events for other files are consumed silently and the
    /// wait continues. There is no idle timeout. See
    /// [`KwinrcWaitOutcome`] for the return values: callers log on
    /// `WatchLost`/`WatchLostTerminal`, rescan on those and on
    /// `Changed`, and stop on `Terminal`/`Shutdown` (and after a
    /// terminal outcome's rescan).
    pub fn wait_for_change(&mut self) -> KwinrcWaitOutcome {
        use KwinrcWaitOutcome::{Changed, Shutdown, Terminal, WatchLost, WatchLostTerminal};
        use rustix::event::{PollFd, PollFlags};
        use rustix::fs::inotify::Reader;
        use rustix::io::Errno;
        if self.stopped {
            return Terminal;
        }
        loop {
            let mut fds = [
                PollFd::new(&self.inner.inotify_fd, PollFlags::IN),
                PollFd::new(&self.inner.wake_read, PollFlags::IN),
            ];
            match rustix::event::poll(&mut fds, None) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(_) => {
                    self.stopped = true;
                    return if self.loss_reported {
                        Terminal
                    } else {
                        WatchLostTerminal
                    };
                }
            }
            if fds[1]
                .revents()
                .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
            {
                return Shutdown;
            }
            let events = fds[0].revents();
            if events.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) {
                self.stopped = true;
                return if self.loss_reported {
                    Terminal
                } else {
                    WatchLostTerminal
                };
            }
            if !events.contains(PollFlags::IN) {
                continue;
            }
            // Drain the whole queued batch so one save reports one
            // change, however many events it produced, and so events
            // buffered by the reader are never dropped with it.
            // Events are applied in place, in queue order, against
            // the current descriptors; events from any other
            // descriptor are stale and ignored.
            let mut buffer = [std::mem::MaybeUninit::<u8>::uninit(); 8192];
            let mut reader = Reader::new(&self.inner.inotify_fd, &mut buffer);
            use rustix::fs::inotify::ReadFlags;
            let mut report_change = false;
            let mut replacement_seen = false;
            let mut loss_seen = false;
            let mut anchor_loss_seen = false;
            loop {
                match reader.next() {
                    Ok(event) => {
                        let flags = event.events();
                        let name = event.file_name().and_then(|n| n.to_str().ok());
                        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                            report_change = true;
                            continue;
                        }
                        if Some(event.wd()) == self.anchor_wd {
                            if name.is_none() && is_watch_loss_event(None, flags) {
                                self.anchor_wd = None;
                                anchor_loss_seen = true;
                            } else if name == Some(self.inner.dir_name.as_str()) {
                                // Tracked whether or not the target is
                                // already lost: an anchor candidate
                                // queued before the target self-event
                                // in this batch must still re-arm.
                                if flags.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO) {
                                    replacement_seen = true;
                                } else if flags
                                    .intersects(ReadFlags::DELETE | ReadFlags::MOVED_FROM)
                                {
                                    replacement_seen = false;
                                }
                            }
                            continue;
                        }
                        if Some(event.wd()) == self.target_wd {
                            if name.is_none() && is_watch_loss_event(None, flags) {
                                // Detach logically, but keep the kernel
                                // watch allocated as `stale_target_wd`
                                // until a replacement is armed: its
                                // events stay stale-filtered by
                                // descriptor, and arming the replacement
                                // first prevents its descriptor being
                                // reused while stale events are queued.
                                self.stale_target_wd = self.target_wd.take();
                                self.awaiting_replacement = true;
                                loss_seen = true;
                            } else if is_relevant_event(name, flags, &self.inner.file_name) {
                                report_change = true;
                            }
                        }
                    }
                    Err(Errno::AGAIN) => break,
                    Err(Errno::INTR) => continue,
                    Err(_) => break,
                }
            }
            // Anchor self-loss is terminal even with the target watch
            // still set (the target inode may have moved with its
            // parent), as is a lost target with no anchor. A loss
            // already reported as `WatchLost` stops silently here.
            if anchor_loss_seen || (self.awaiting_replacement && self.anchor_wd.is_none()) {
                self.stopped = true;
                return if self.loss_reported && !loss_seen {
                    Terminal
                } else {
                    WatchLostTerminal
                };
            }
            if self.awaiting_replacement && (loss_seen || replacement_seen) {
                // Attempt re-arm after draining, before reporting, so
                // the caller's rescan cannot be overtaken by a write
                // racing the replacement — and so a replacement that
                // already exists is armed even when its anchor event
                // preceded the target self-event or is still queued.
                // The stale watch is removed only after arming
                // succeeds; a same-inode replacement returns the
                // stale descriptor itself, which must be kept.
                match self.arm_target() {
                    Ok(new_wd) => {
                        if let Some(stale) = self.stale_target_wd.take()
                            && stale != new_wd
                        {
                            let _ =
                                rustix::fs::inotify::remove_watch(&self.inner.inotify_fd, stale);
                        }
                        self.target_wd = Some(new_wd);
                        self.awaiting_replacement = false;
                        self.loss_reported = false;
                        return if loss_seen { WatchLost } else { Changed };
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        if loss_seen {
                            self.loss_reported = true;
                            return WatchLost;
                        }
                        // Replacement vanished again before it could
                        // be armed; keep waiting on the anchor.
                    }
                    Err(_) => {
                        self.stopped = true;
                        return if self.loss_reported && !loss_seen {
                            Terminal
                        } else {
                            WatchLostTerminal
                        };
                    }
                }
            }
            if report_change {
                return Changed;
            }
        }
    }

    /// Wake a thread blocked in [`wait_for_change`](Self::wait_for_change)
    /// so it returns [`KwinrcWaitOutcome::Shutdown`]. Harmless when nobody is waiting, and
    /// never blocks: the shutdown pipe is nonblocking, so a write onto
    /// a still-unread wake byte simply fails and is dropped while the
    /// pipe stays readable for the waiter.
    pub fn wake(&self) {
        let _ = rustix::io::write(&self.inner.wake_write, b"x");
    }
}

/// Whether an inotify event concerns the watched file: queue overflow
/// always counts (events may have been lost, so the caller re-reads),
/// named events only for the watched file name, and only
/// content-carrying kinds — never reads, opens, or attribute-only
/// changes. Directory self-events are not changes, they are loss —
/// see [`is_watch_loss_event`].
#[cfg(target_os = "linux")]
fn is_relevant_event(
    file_name: Option<&str>,
    events: rustix::fs::inotify::ReadFlags,
    watched_name: &str,
) -> bool {
    use rustix::fs::inotify::ReadFlags;
    if events.contains(ReadFlags::QUEUE_OVERFLOW) {
        return true;
    }
    let changed = ReadFlags::MOVED_TO
        | ReadFlags::MOVED_FROM
        | ReadFlags::CREATE
        | ReadFlags::DELETE
        | ReadFlags::MODIFY
        | ReadFlags::CLOSE_WRITE;
    match file_name {
        Some(name) => name == watched_name && events.intersects(changed),
        None => false,
    }
}

/// Whether an inotify event is the watched directory itself being
/// deleted or moved, or the kernel removing the watch (`IGNORED`
/// always follows a removal). Self-events carry no file name. A
/// moved directory keeps its watch following the inode, away from
/// the watched path, so it is loss for this watcher just like a
/// deletion.
#[cfg(target_os = "linux")]
fn is_watch_loss_event(file_name: Option<&str>, events: rustix::fs::inotify::ReadFlags) -> bool {
    use rustix::fs::inotify::ReadFlags;
    file_name.is_none()
        && events.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::IGNORED)
}

/// Watch flags for the target directory itself.
#[cfg(target_os = "linux")]
fn target_watch_flags() -> rustix::fs::inotify::WatchFlags {
    use rustix::fs::inotify::WatchFlags;
    WatchFlags::ONLYDIR
        | WatchFlags::MOVED_TO
        | WatchFlags::MOVED_FROM
        | WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MODIFY
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
}

/// Watch flags for the anchor (grandparent) directory: only the
/// target directory's own entry leaving or arriving matters, plus
/// the anchor's self-events.
#[cfg(target_os = "linux")]
fn anchor_watch_flags() -> rustix::fs::inotify::WatchFlags {
    use rustix::fs::inotify::WatchFlags;
    WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
}

/// Best-effort anchor watch on `parent`'s parent for `parent`'s
/// basename. `None` when the parent has no basename (`.`, `/`) or the
/// grandparent cannot be watched; the caller then stops for good if
/// the target watch is ever lost.
#[cfg(target_os = "linux")]
fn anchor_watch(inotify_fd: &std::os::fd::OwnedFd, parent: &Path) -> Option<i32> {
    parent.file_name()?;
    let grandparent = parent
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    rustix::fs::inotify::add_watch(inotify_fd, grandparent, anchor_watch_flags()).ok()
}

#[cfg(not(target_os = "linux"))]
#[derive(Clone)]
pub struct KwinrcWatcher;

#[cfg(not(target_os = "linux"))]
impl KwinrcWatcher {
    pub fn new(_path: &Path) -> io::Result<Self> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn wait_for_change(&mut self) -> KwinrcWaitOutcome {
        KwinrcWaitOutcome::Terminal
    }

    pub fn wake(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    #[cfg(target_os = "linux")]
    use std::time::{Duration, Instant};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "omnitiler-kwinrc-test-{tag}-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn user_kwinrc_path_prefers_xdg_over_home() {
        assert_eq!(
            user_kwinrc_path_for(Some("/cfg"), Some("/home/u")),
            PathBuf::from("/cfg/kwinrc")
        );
        assert_eq!(
            user_kwinrc_path_for(None, Some("/home/u")),
            PathBuf::from("/home/u/.config/kwinrc")
        );
        assert_eq!(
            user_kwinrc_path_for(Some(""), Some("/home/u")),
            PathBuf::from("/home/u/.config/kwinrc")
        );
    }

    #[test]
    fn parses_windows_keys_with_comments_and_spacing() {
        let config = KwinrcConfig::parse(
            "# kwinrc\n\
             ; another comment\n\
             \n\
             [Other]\n\
             ElectricBorderTiling=false\n\
             [Windows]\n\
             ElectricBorderTiling = false \n\
             ElectricBorderMaximize=false\n\
             ElectricBorders = 0\n",
        );
        assert_eq!(
            config.get(WINDOW_CONFLICT_GROUP, "ElectricBorderTiling"),
            Some("false")
        );
        assert_eq!(config.window_conflicts(), Some(false));
    }

    #[test]
    fn missing_keys_fall_back_to_kwin_defaults() {
        // No [Windows] settings at all: electric tiling/maximize default
        // on, so the effective state conflicts.
        assert_eq!(KwinrcConfig::default().window_conflicts(), Some(true));
        assert_eq!(
            KwinrcConfig::parse("[Windows]\n").window_conflicts(),
            Some(true)
        );
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=3\n");
        assert_eq!(config.window_conflicts(), Some(true));
    }

    #[test]
    fn later_entries_and_duplicate_groups_win() {
        let config = KwinrcConfig::parse(
            "[Windows]\n\
             ElectricBorderTiling=true\n\
             ElectricBorderMaximize=false\n\
             [Windows]\n\
             ElectricBorders=0\n\
             ElectricBorderTiling=false\n",
        );
        assert!(!config.get_bool(WINDOW_CONFLICT_GROUP, "ElectricBorderTiling", true));
        assert_eq!(config.window_conflicts(), Some(false));
    }

    #[test]
    fn bool_presence_semantics_match_kreadconfig_type_bool() {
        // Verified against host `kreadconfig6 --type bool`: a present
        // value is false only for these spellings (case-insensitive),
        // and true for everything else, even with a false default.
        for value in [
            "false", "FALSE", "False", "0", "no", "No", "NO", "off", "Off", "OFF",
        ] {
            let config = KwinrcConfig::parse(&format!("[Windows]\nElectricBorderTiling={value}\n"));
            assert!(
                !config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, true),
                "{value} must read false"
            );
        }
        for value in [
            "true", "TRUE", "1", "yes", "Yes", "on", "ON", "invalid", "2", "", "f",
        ] {
            let config = KwinrcConfig::parse(&format!("[Windows]\nElectricBorderTiling={value}\n"));
            assert!(
                config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, false),
                "{value} must read true"
            );
        }
        // Only a missing key falls back to the caller's default.
        let config = KwinrcConfig::parse("[Windows]\n");
        assert!(config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, true));
        assert!(!config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, false));
    }

    #[test]
    fn int_parsing_uses_default_for_invalid_values() {
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=wide\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 7),
            7
        );
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=-2\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 7),
            -2
        );
        // The tray conflict read mirrors the former printed-value parse:
        // an unparseable borders value is unavailable, not zero.
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=wide\n");
        assert_eq!(config.window_conflicts(), None);
    }

    #[test]
    fn immutable_marker_keys_read_under_plain_key() {
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders[$i]=2\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 0),
            2
        );
        assert_eq!(config.window_conflicts(), Some(true));
        // Immutable also locks against later entries in the same file.
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders[$i]=2\nElectricBorders=9\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 0),
            2
        );
    }

    #[test]
    fn entries_before_any_group_and_malformed_headers_are_ignored() {
        let config = KwinrcConfig::parse(
            "ElectricBorderTiling=false\n\
             [Windows\n\
             ElectricBorderMaximize=false\n\
             [Windows]\n\
             ElectricBorders=0\n",
        );
        // Only the well-formed final section contributes; the earlier
        // tiling/maximize lines never reach a group.
        assert_eq!(
            config.get(WINDOW_CONFLICT_GROUP, "ElectricBorderTiling"),
            None
        );
        assert_eq!(
            config.get(WINDOW_CONFLICT_GROUP, "ElectricBorderMaximize"),
            None
        );
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 9),
            0
        );
    }

    #[test]
    fn values_keep_equals_and_inline_comment_characters() {
        let config = KwinrcConfig::parse("[Windows]\nNote=a=b # not a comment\n");
        assert_eq!(config.get("Windows", "Note"), Some("a=b # not a comment"));
    }

    #[test]
    fn read_missing_file_yields_defaults_and_present_file_parses() {
        use KwinrcCascadeKind::Kwinrc;
        use KwinrcCascadeScope::User;
        let dir = temp_dir("read");
        let path = dir.join("kwinrc");
        let file = KwinrcCascadeFile {
            path: path.clone(),
            scope: User,
            kind: Kwinrc,
        };
        assert_eq!(
            read_window_conflicts_cascaded(std::slice::from_ref(&file)),
            Some(true)
        );
        std::fs::write(
            &path,
            "[Windows]\nElectricBorderTiling=false\nElectricBorderMaximize=false\nElectricBorders=0\n",
        )
        .unwrap();
        assert_eq!(read_window_conflicts_cascaded(&[file]), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cascade_paths_match_include_globals_order() {
        use KwinrcCascadeKind::{Globals, Kwinrc};
        use KwinrcCascadeScope::{System, User};
        let file =
            |path: &str, scope: KwinrcCascadeScope, kind: KwinrcCascadeKind| KwinrcCascadeFile {
                path: PathBuf::from(path),
                scope,
                kind,
            };
        let paths = kwinrc_cascade_paths_for(Some("/home"), Some("/h"), Some("/g1:/g2"));
        assert_eq!(
            paths,
            vec![
                file("/home/kwinrc", User, Kwinrc),
                file("/home/kdeglobals", User, Globals),
                file("/g1/kwinrc", System, Kwinrc),
                file("/g2/kwinrc", System, Kwinrc),
                file("/g1/kdeglobals", System, Globals),
                file("/g2/kdeglobals", System, Globals),
            ]
        );
        // Unset or empty XDG_CONFIG_DIRS falls back to /etc/xdg; empty
        // and relative entries are ignored.
        for dirs in [None, Some("")] {
            let paths = kwinrc_cascade_paths_for(Some("/home"), None, dirs);
            assert_eq!(paths.len(), 4);
            assert_eq!(paths[2], file("/etc/xdg/kwinrc", System, Kwinrc));
            assert_eq!(paths[3], file("/etc/xdg/kdeglobals", System, Globals));
        }
        let paths = kwinrc_cascade_paths_for(Some("/home"), None, Some("rel:/g1:"));
        assert_eq!(
            paths,
            vec![
                file("/home/kwinrc", User, Kwinrc),
                file("/home/kdeglobals", User, Globals),
                file("/g1/kwinrc", System, Kwinrc),
                file("/g1/kdeglobals", System, Globals),
            ]
        );
    }

    #[test]
    fn cascaded_reads_follow_priority_and_marker_precedence() {
        let dir = temp_dir("cascade");
        let local = dir.join("local");
        let g1 = dir.join("g1");
        let g2 = dir.join("g2");
        for sub in [&local, &g1, &g2] {
            std::fs::create_dir_all(sub).unwrap();
        }
        // Highest priority first, built by the production builder.
        let paths = kwinrc_cascade_paths_for(
            Some(local.to_str().unwrap()),
            None,
            Some(&format!("{}:{}", g1.display(), g2.display())),
        );
        let write = |path: &Path, text: &str| std::fs::write(path, text).unwrap();
        let borders = |paths: &[KwinrcCascadeFile]| {
            KwinrcConfig::read_cascaded(paths).unwrap().get_int(
                WINDOW_CONFLICT_GROUP,
                ELECTRIC_BORDERS_KEY,
                0,
            )
        };
        // Peel the cascade: each file in turn outranks every later file.
        for (index, file) in paths.iter().enumerate() {
            write(
                &file.path,
                &format!("[Windows]\nElectricBorders={}\n", index + 11),
            );
        }
        for (index, file) in paths.iter().enumerate() {
            assert_eq!(
                borders(&paths),
                i64::try_from(index).unwrap() + 11,
                "winner must be file {index}"
            );
            std::fs::remove_file(&file.path).unwrap();
        }
        // A global [$i] beats a plain local value.
        write(&paths[0].path, "[Windows]\nElectricBorders=1\n");
        write(&paths[2].path, "[Windows]\nElectricBorders[$i]=5\n");
        assert_eq!(borders(&paths), 5);
        // A local [$d] deletes a plain global value back to absence;
        // the no-value `key[$d]` line form deletes the same way.
        write(&paths[2].path, "[Windows]\nElectricBorders=5\n");
        write(&paths[0].path, "[Windows]\nElectricBorders[$d]=\n");
        assert_eq!(
            KwinrcConfig::read_cascaded(&paths)
                .unwrap()
                .get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY),
            None
        );
        write(&paths[0].path, "[Windows]\nElectricBorders[$d]\n"); // no-value delete form
        assert_eq!(
            KwinrcConfig::read_cascaded(&paths)
                .unwrap()
                .get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY),
            None
        );
        write(&paths[2].path, "[Windows]\nElectricBorders[$i]=7\n");
        assert_eq!(borders(&paths), 7);
        // A mid-cascade [$d] suppresses lower-priority globals only.
        std::fs::remove_file(&paths[0].path).unwrap();
        std::fs::remove_file(&paths[2].path).unwrap();
        write(&paths[2].path, "[Windows]\nElectricBorders[$d]=\n");
        write(&paths[3].path, "[Windows]\nElectricBorders=9\n");
        assert_eq!(
            KwinrcConfig::read_cascaded(&paths)
                .unwrap()
                .get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY),
            None
        );
        write(&paths[0].path, "[Windows]\nElectricBorders=3\n");
        assert_eq!(borders(&paths), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Write `(path, text)` files under a layout mirroring the production
    /// cascade (`user/`, `sys1/`, `sys2/`) and read them back through
    /// `kwinrc_cascade_paths_for`, so fixtures always use the real file
    /// order. Unwritten production files are simply missing.
    fn oracle_config(tag: &str, files: &[(&str, &str)]) -> KwinrcConfig {
        let dir = temp_dir(tag);
        for (name, text) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, text).unwrap();
        }
        let cascade = kwinrc_cascade_paths_for(
            Some(dir.join("user").to_str().unwrap()),
            None,
            Some(&format!(
                "{}:{}",
                dir.join("sys1").display(),
                dir.join("sys2").display()
            )),
        );
        let config = KwinrcConfig::read_cascaded(&cascade).expect("cascade read");
        let _ = std::fs::remove_dir_all(&dir);
        config
    }

    #[test]
    fn marker_oracle_locked_section_entries_are_immediately_immutable() {
        // Locked section first: its entries win over a later plain reopen.
        let config = KwinrcConfig::parse("[G][$i]\nK=first\n[G]\nK=second\n");
        assert_eq!(config.get("G", "K"), Some("first"));
        // Plain entry first: a locked section may still overwrite it, and
        // a plain reopen after that may not.
        let config = KwinrcConfig::parse("[G]\nK=plain\n[G][$i]\nK=locked\n[G]\nK=third\n");
        assert_eq!(config.get("G", "K"), Some("locked"));
    }

    #[test]
    fn marker_oracle_reopened_plain_sections_apply_until_eof_install() {
        // Header-only lock first, then a plain reopen: the group marker
        // installs only at EOF, so the plain section applies normally.
        let config = KwinrcConfig::parse("[G][$i]\n[G]\nK=v\nNEW=x\n");
        assert_eq!(config.get("G", "K"), Some("v"));
        assert_eq!(config.get("G", "NEW"), Some("x"));
        // Plain entry, header-only lock, plain reopen: the reopen may
        // change the still-unlocked key and add new keys.
        let config = KwinrcConfig::parse("[G]\nK=1\n[G][$i]\n[G]\nK=2\nNEW=x\n");
        assert_eq!(config.get("G", "K"), Some("2"));
        assert_eq!(config.get("G", "NEW"), Some("x"));
        // Locked entry, then plain reopen: the locked key is immutable,
        // but the reopen can still add a new key before EOF.
        let config = KwinrcConfig::parse("[G][$i]\nK=locked\n[G]\nK=plain\nNEW=x\n");
        assert_eq!(config.get("G", "K"), Some("locked"));
        assert_eq!(config.get("G", "NEW"), Some("x"));
    }

    #[test]
    fn marker_oracle_inherited_lock_blocks_user_and_limits_system() {
        let low_locked = "[G]\nMUT=lowmut\n[G][$i]\nIMM=lowimm\n";
        // System override: an existing unlocked slot may be overwritten,
        // an immutable entry may not, and a missing key may not be added.
        let config = oracle_config(
            "oracle-sys-override",
            &[
                (
                    "sys1/kwinrc",
                    "[G]\nMUT=sys1mut\nIMM=sys1imm\nNEW=sys1new\n",
                ),
                ("sys2/kwinrc", low_locked),
            ],
        );
        assert_eq!(config.get("G", "MUT"), Some("sys1mut"));
        assert_eq!(config.get("G", "IMM"), Some("lowimm"));
        assert_eq!(config.get("G", "NEW"), None);
        // User override: the inherited lock blocks every entry, so the
        // earlier unmarked value survives untouched.
        let config = oracle_config(
            "oracle-user-override",
            &[
                (
                    "user/kwinrc",
                    "[G]\nMUT=usermut\nIMM=userimm\nNEW=usernew\n",
                ),
                ("sys2/kwinrc", low_locked),
            ],
        );
        assert_eq!(config.get("G", "MUT"), Some("lowmut"));
        assert_eq!(config.get("G", "IMM"), Some("lowimm"));
        assert_eq!(config.get("G", "NEW"), None);
        // Header-only lock in the low file: same limits, and missing keys
        // stay missing even though the locked section had no entries.
        let low_header_only = "[G]\nMUT=lowmut\n[G][$i]\n";
        let config = oracle_config(
            "oracle-sys-headeronly",
            &[
                ("sys1/kwinrc", "[G]\nMUT=sys1mut\nNEW=n\n"),
                ("sys2/kwinrc", low_header_only),
            ],
        );
        assert_eq!(config.get("G", "MUT"), Some("sys1mut"));
        assert_eq!(config.get("G", "NEW"), None);
        let config = oracle_config(
            "oracle-user-headeronly",
            &[
                ("user/kwinrc", "[G]\nMUT=usermut\nNEW=n\n"),
                ("sys2/kwinrc", low_header_only),
            ],
        );
        assert_eq!(config.get("G", "MUT"), Some("lowmut"));
        assert_eq!(config.get("G", "NEW"), None);
        // Cross-kind, in real cascade order (system kdeglobals, then
        // system kwinrc, then user kdeglobals): a group lock installed
        // by the lowest system kdeglobals constrains every later file.
        // The later system kwinrc may overwrite the pre-existing
        // unlocked MUT (after sys1 kdeglobals already did), may not
        // touch IMM or insert NEW, and may not resurrect TOMB: a plain
        // system deletion of a never-present key leaves no effective
        // slot for the locked group to accept. The user kdeglobals
        // entry is blocked entirely.
        let config = oracle_config(
            "oracle-lock-cross-kind",
            &[
                (
                    "sys2/kdeglobals",
                    "[G]\nMUT=low\nTOMB[$d]\n[G][$i]\nIMM=low\n",
                ),
                ("sys1/kdeglobals", "[G]\nMUT=sys1kde\n"),
                (
                    "sys1/kwinrc",
                    "[G]\nMUT=sys\nIMM=sysimm\nNEW=n\nTOMB=tomb\n",
                ),
                ("user/kdeglobals", "[G]\nMUT=userkde\nTOMB=user\n"),
            ],
        );
        assert_eq!(config.get("G", "MUT"), Some("sys"));
        assert_eq!(config.get("G", "IMM"), Some("low"));
        assert_eq!(config.get("G", "NEW"), None);
        assert_eq!(config.get("G", "TOMB"), None);
        // Deleting an existing effective slot under the lock keeps the
        // slot: a later system file (system kwinrc parses after system
        // kdeglobals) may set it again.
        let config = oracle_config(
            "oracle-lock-slot-survives-delete",
            &[
                ("sys2/kdeglobals", low_header_only),
                ("sys1/kdeglobals", "[G]\nMUT[$d]=\n"),
                ("sys2/kwinrc", "[G]\nMUT=resurrected\n"),
            ],
        );
        assert_eq!(config.get("G", "MUT"), Some("resurrected"));
    }

    #[test]
    fn marker_oracle_deletes_under_lock() {
        let low = "[G]\nMUT=lowmut\n[G][$i]\n";
        // System delete of a pre-existing unlocked slot is permitted.
        let config = oracle_config(
            "oracle-sys-delete",
            &[("sys1/kwinrc", "[G]\nMUT[$d]=\n"), ("sys2/kwinrc", low)],
        );
        assert_eq!(config.get("G", "MUT"), None);
        // User delete of the same slot is blocked by the inherited lock.
        let config = oracle_config(
            "oracle-user-delete",
            &[("user/kwinrc", "[G]\nMUT[$d]=\n"), ("sys2/kwinrc", low)],
        );
        assert_eq!(config.get("G", "MUT"), Some("lowmut"));
        // A higher delete cannot clear an immutable key, whether the
        // immutability came from a locked section or a key marker.
        let config = oracle_config(
            "oracle-delete-group-immutable",
            &[
                ("user/kwinrc", "[G]\nK[$d]=\n"),
                ("sys2/kwinrc", "[G][$i]\nK=locked\n"),
            ],
        );
        assert_eq!(config.get("G", "K"), Some("locked"));
        let config = oracle_config(
            "oracle-delete-key-locked",
            &[
                ("sys1/kwinrc", "[G]\nK[$d]=\n"),
                ("sys2/kwinrc", "[G]\nK[$i]=keylocked\n"),
            ],
        );
        assert_eq!(config.get("G", "K"), Some("keylocked"));
    }

    #[test]
    fn marker_oracle_group_marked_deletion_stays_absent() {
        // Same file: the locked deletion is immutable, a plain reopen
        // cannot resurrect the key, but may add other keys.
        let config = KwinrcConfig::parse("[G][$i]\nK[$d]=\nJ=kept\n[G]\nK=v\nNEWK=newval\n");
        assert_eq!(config.get("G", "K"), None);
        assert_eq!(config.get("G", "J"), Some("kept"));
        assert_eq!(config.get("G", "NEWK"), Some("newval"));
        // Same file, plain value first: the locked deletion wins over
        // both the earlier value and a later plain reopen.
        let config = KwinrcConfig::parse("[G]\nK=plain\n[G][$i]\nK[$d]=\n[G]\nK=v\n");
        assert_eq!(config.get("G", "K"), None);
        // Cascade: neither a system nor a user plain entry resurrects a
        // group-marked deletion from a lower file.
        let config = oracle_config(
            "oracle-del-cascade-sys",
            &[
                ("sys1/kwinrc", "[G]\nK=sys1\n"),
                ("sys2/kwinrc", "[G][$i]\nK[$d]=\n"),
            ],
        );
        assert_eq!(config.get("G", "K"), None);
        let config = oracle_config(
            "oracle-del-cascade-user",
            &[
                ("user/kwinrc", "[G]\nK=user\n"),
                ("sys2/kwinrc", "[G][$i]\nK[$d]=\n"),
            ],
        );
        assert_eq!(config.get("G", "K"), None);
        // A system file may not insert a missing key into the locked
        // group, and the user file after it still cannot either.
        let config = oracle_config(
            "oracle-del-cascade-mut2",
            &[
                ("user/kwinrc", "[G]\nMUT2=usermut2\n"),
                ("sys1/kwinrc", "[G]\nMUT2=sys1mut2\n"),
                ("sys2/kwinrc", "[G][$i]\nK[$d]=\n"),
            ],
        );
        assert_eq!(config.get("G", "MUT2"), None);
        assert_eq!(config.get("G", "K"), None);
    }

    #[test]
    fn marker_oracle_nested_group_lock_is_exact_and_mid_marker_literal() {
        let child = "A\u{1}B";
        // Exact nested lock: `[A][B][$i]` locks only A/B; user entries
        // there are blocked, the parent group stays free.
        let config = oracle_config(
            "oracle-nested-exact",
            &[
                (
                    "user/kwinrc",
                    "[A][B]\nK=high\nNEWK=highnew\n[A]\nP=highp\n",
                ),
                ("sys2/kwinrc", "[A][B][$i]\nK=low\n[A]\nP=lowp\n"),
            ],
        );
        assert_eq!(config.get(child, "K"), Some("low"));
        assert_eq!(config.get(child, "NEWK"), None);
        assert_eq!(config.get("A", "P"), Some("highp"));
        // Parent lock does not reach children: `[A][$i]` still lets a
        // higher file insert into A/B, while A itself stays locked.
        let config = oracle_config(
            "oracle-nested-parent",
            &[
                ("user/kwinrc", "[A][B]\nK=high\n[A]\nP=highp\n"),
                ("sys2/kwinrc", "[A][$i]\nP=lowp\n"),
            ],
        );
        assert_eq!(config.get(child, "K"), Some("high"));
        assert_eq!(config.get("A", "P"), Some("lowp"));
        // Header-only nested lock blocks missing child keys.
        let config = oracle_config(
            "oracle-nested-headeronly",
            &[
                ("user/kwinrc", "[A][B]\nK=high\n"),
                ("sys2/kwinrc", "[A][B][$i]\n"),
            ],
        );
        assert_eq!(config.get(child, "K"), None);
        // Non-terminal [$i] is a literal group segment, not a lock: the
        // entries land in A/$i/B and a plain reopen can overwrite them.
        let literal = "A\u{1}$i\u{1}B";
        let config = KwinrcConfig::parse("[A][$i][B]\nK=first\n[A][$i][B]\nK=second\n");
        assert_eq!(config.get(literal, "K"), Some("second"));
        assert_eq!(config.get(child, "K"), None);
        // Locked nested entry is immutable at once; a plain reopen in
        // the same file can still add a new key before the lock installs.
        let config = KwinrcConfig::parse("[A][B][$i]\nK=first\n[A][B]\nK=second\nNEW=added\n");
        assert_eq!(config.get(child, "K"), Some("first"));
        assert_eq!(config.get(child, "NEW"), Some("added"));
    }

    #[test]
    fn marker_oracle_file_marker_suppresses_later_same_kind_only() {
        // Each file writes a TAG key in its own group, so the matrix
        // isolates file-level suppression from group locks; the marked
        // variant carries a file-level [$i] before its group. The
        // helper reads the files through the production cascade order.
        let specs: [(&str, &str); 6] = [
            ("user/kwinrc", "ukw"),
            ("user/kdeglobals", "ukde"),
            ("sys1/kwinrc", "s1kw"),
            ("sys2/kwinrc", "s2kw"),
            ("sys1/kdeglobals", "s1kde"),
            ("sys2/kdeglobals", "s2kde"),
        ];
        let run = |marked: &str| {
            let texts: [String; 6] = std::array::from_fn(|index| {
                let tag = specs[index].1;
                if tag == marked {
                    format!("[$i]\n[{tag}]\nTAG=present\n")
                } else {
                    format!("[{tag}]\nTAG=present\n")
                }
            });
            let refs: [(&str, &str); 6] =
                std::array::from_fn(|index| (specs[index].0, texts[index].as_str()));
            oracle_config(&format!("oracle-file-{marked}"), &refs)
        };
        let present = |config: &KwinrcConfig, tag: &str| {
            assert_eq!(
                config.get(tag, "TAG"),
                Some("present"),
                "TAG in group {tag} must be present"
            );
        };
        let absent = |config: &KwinrcConfig, tag: &str| {
            assert_eq!(
                config.get(tag, "TAG"),
                None,
                "TAG in group {tag} must be absent"
            );
        };
        // System globals marker (lowest): suppresses higher system and
        // user globals, never any kwinrc file.
        let config = run("s2kde");
        present(&config, "s2kde");
        absent(&config, "s1kde");
        absent(&config, "ukde");
        present(&config, "s2kw");
        present(&config, "s1kw");
        present(&config, "ukw");
        // System globals marker (higher dir): lower system globals were
        // already applied; higher globals are suppressed.
        let config = run("s1kde");
        present(&config, "s2kde");
        present(&config, "s1kde");
        absent(&config, "ukde");
        present(&config, "ukw");
        // System kwinrc marker (lowest): suppresses higher system and
        // user kwinrc, never any kdeglobals.
        let config = run("s2kw");
        present(&config, "s2kw");
        absent(&config, "s1kw");
        absent(&config, "ukw");
        present(&config, "s2kde");
        present(&config, "s1kde");
        present(&config, "ukde");
        // System kwinrc marker (higher dir): lower system kwinrc stands.
        let config = run("s1kw");
        present(&config, "s2kw");
        present(&config, "s1kw");
        absent(&config, "ukw");
        present(&config, "ukde");
        // User globals marker does not stop the user kwinrc.
        let config = run("ukde");
        present(&config, "ukde");
        present(&config, "ukw");
        // User kwinrc is last: its own marker still applies its groups.
        let config = run("ukw");
        present(&config, "ukw");
        // The marked file's own later groups are immutable against a
        // higher file of the other kind.
        let config = oracle_config(
            "oracle-file-own-immutable",
            &[
                ("user/kwinrc", "[G]\nK=user\n"),
                ("sys2/kdeglobals", "[$i]\n[G]\nK=low\n"),
            ],
        );
        assert_eq!(config.get("G", "K"), Some("low"));
        // Single-file parse: a leading [$i] locks the file's own groups.
        let config = KwinrcConfig::parse("[$i]\n[G]\nK=first\n[G]\nK=second\n");
        assert_eq!(config.get("G", "K"), Some("first"));
    }

    #[test]
    fn marker_oracle_loose_immutable_spellings_are_not_markers() {
        // Only a literal adjacent `[$i]` ending the trimmed header line
        // is a marker (upstream group parsing); looser spellings stay
        // plain literal-segment groups and lock nothing.
        for header in ["[G][$i] junk", "[G] [$i]", "[G][ $i ]"] {
            let config = KwinrcConfig::parse(&format!("{header}\nK=first\n{header}\nK=second\n"));
            assert_eq!(
                config.get("G\u{1}$i", "K"),
                Some("second"),
                "{header} must not lock"
            );
            assert_eq!(config.get("G", "K"), None, "{header} must not form group G");
        }
        // The exact spelling still locks.
        let config = KwinrcConfig::parse("[G][$i]\nK=first\n[G]\nK=second\n");
        assert_eq!(config.get("G", "K"), Some("first"));
        // A loose file-level spelling does not suppress later files.
        let config = oracle_config(
            "oracle-loose-file-marker",
            &[
                ("sys2/kdeglobals", "[$i] junk\n[G]\nK=low\n"),
                ("sys1/kdeglobals", "[G]\nK=high\n"),
            ],
        );
        assert_eq!(config.get("G", "K"), Some("high"));
        // A gap before an earlier segment also breaks admission, even
        // when the final [$i] itself is adjacent.
        let config = KwinrcConfig::parse("[G] [Sub][$i]\nK=first\n[G] [Sub][$i]\nK=second\n");
        assert_eq!(config.get("G\u{1}Sub\u{1}$i", "K"), Some("second"));
        assert_eq!(config.get("G\u{1}Sub", "K"), None);
        // Fully adjacent nested spelling still locks the exact group.
        let config = KwinrcConfig::parse("[G][Sub][$i]\nK=first\n[G][Sub]\nK=second\n");
        assert_eq!(config.get("G\u{1}Sub", "K"), Some("first"));
        // Only raw-empty segments before [$i] still count as the
        // file-level marker (upstream empty name buffer).
        let config = KwinrcConfig::parse("[][][$i]\n[G]\nK=first\n[G]\nK=second\n");
        assert_eq!(config.get("G", "K"), Some("first"));
    }

    #[test]
    fn marker_oracle_suppressed_files_are_not_read() {
        let dir = temp_dir("oracle-suppressed-unread");
        for sub in ["user", "sys1", "sys2"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let cascade = kwinrc_cascade_paths_for(
            Some(dir.join("user").to_str().unwrap()),
            None,
            Some(&format!(
                "{}:{}",
                dir.join("sys1").display(),
                dir.join("sys2").display()
            )),
        );
        let mut sys_globals = cascade.iter().filter(|file| {
            file.scope == KwinrcCascadeScope::System && file.kind == KwinrcCascadeKind::Globals
        });
        let high = sys_globals.next().unwrap();
        let low = sys_globals.next().unwrap();
        std::fs::write(&low.path, "[$i]\n[G]\nK=low\n").unwrap();
        // A directory where the suppressed file would be: reading it
        // would fail the whole cascade, skipping it before read cannot.
        std::fs::create_dir(&high.path).unwrap();
        let config = KwinrcConfig::read_cascaded(&cascade).expect("cascade read");
        assert_eq!(config.get("G", "K"), Some("low"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn relevance_filter_matches_only_watched_file_changes() {
        use rustix::fs::inotify::ReadFlags;
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::MOVED_TO,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::CREATE,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::MODIFY,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::CLOSE_WRITE,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::DELETE,
            "kwinrc"
        ));
        assert!(!is_relevant_event(
            Some("other"),
            ReadFlags::MOVED_TO,
            "kwinrc"
        ));
        assert!(!is_relevant_event(
            Some("kwinrc"),
            ReadFlags::ACCESS,
            "kwinrc"
        ));
        assert!(!is_relevant_event(
            Some("kwinrc"),
            ReadFlags::ATTRIB,
            "kwinrc"
        ));
        assert!(is_relevant_event(None, ReadFlags::QUEUE_OVERFLOW, "kwinrc"));
        // Directory self-events are watch loss, not file changes: the
        // kernel removes the watch after a deletion (`IGNORED`), and a
        // moved directory's watch follows the inode off the watched
        // path, so all three end the watch they arrive on (for the
        // target watch, the anchor may then re-arm a replacement).
        for events in [
            ReadFlags::DELETE_SELF,
            ReadFlags::MOVE_SELF,
            ReadFlags::IGNORED,
        ] {
            assert!(!is_relevant_event(None, events, "kwinrc"));
            assert!(is_watch_loss_event(None, events));
        }
        assert!(!is_watch_loss_event(None, ReadFlags::QUEUE_OVERFLOW));
        assert!(!is_watch_loss_event(Some("kwinrc"), ReadFlags::DELETE));
        assert!(!is_watch_loss_event(Some("kwinrc"), ReadFlags::DELETE_SELF));
    }

    #[cfg(target_os = "linux")]
    fn bounded_watch_change(watcher: &mut KwinrcWatcher) -> KwinrcWaitOutcome {
        let wake = watcher.clone();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            scope.spawn(move || {
                let _ = tx.send(watcher.wait_for_change());
            });
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(change) => change,
                Err(error) => {
                    wake.wake();
                    panic!("watch must report the queued event: {error}");
                }
            }
        })
    }

    /// Outcome of a recursive removal. The kernel queues a directory's
    /// self-delete event only once its last open handle closes, and a
    /// process forked by a parallel test can briefly inherit one, so the
    /// watched file's own removal may be reported separately first.
    #[cfg(target_os = "linux")]
    fn bounded_watch_loss(watcher: &mut KwinrcWatcher) -> KwinrcWaitOutcome {
        match bounded_watch_change(watcher) {
            KwinrcWaitOutcome::Changed => bounded_watch_change(watcher),
            outcome => outcome,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_reports_atomic_replacement_and_appearance() {
        let dir = temp_dir("watch-atomic");
        let path = dir.join("kwinrc");
        // Watcher created before the file exists: appearance must report.
        // Each filesystem step completes before the wait, so its
        // events are already queued and one wait drains them all.
        let mut watcher = KwinrcWatcher::new(&path).unwrap();
        std::fs::write(&path, "[Windows]\nElectricBorders=1\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed,
            "file appearance must trigger"
        );
        // Atomic replacement: write a sibling temp, rename over kwinrc.
        let tmp = dir.join(".kwinrc.tmp");
        std::fs::write(&tmp, "[Windows]\nElectricBorders=0\n").unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed,
            "atomic rename replacement must trigger"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_reports_in_place_edit_but_not_unrelated_files() {
        let dir = temp_dir("watch-edit");
        let path = dir.join("kwinrc");
        std::fs::write(&path, "[Windows]\nElectricBorders=1\n").unwrap();
        // One-shot waiter thread: the unrelated-file step must prove
        // no report arrives, which needs a bounded wait.
        let (tx, rx) = std::sync::mpsc::channel();
        let mut thread_watcher = KwinrcWatcher::new(&path).unwrap().clone();
        std::thread::spawn(move || {
            let _ = tx.send(thread_watcher.wait_for_change());
        });
        std::fs::write(dir.join("unrelated"), "noise").unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(300)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "events for other files must not report"
        );
        std::fs::write(&path, "[Windows]\nElectricBorders=2\n").unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(KwinrcWaitOutcome::Changed),
            "in-place edit must trigger"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_rearms_after_target_directory_is_moved_and_recreated() {
        let root = temp_dir("watch-rearm");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        let path = target.join("kwinrc");
        std::fs::write(&path, "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&path).unwrap();
        assert!(watcher.target_wd.is_some(), "target watch armed at setup");
        assert!(watcher.anchor_wd.is_some(), "anchor watch armed at setup");
        // Each step completes before its wait, so one wait drains the
        // step's whole batch and returns exactly one outcome.

        // Move the target away: one `WatchLost`, now awaiting a
        // replacement on the anchor, with no target watch armed.
        std::fs::rename(&target, root.join("cfg-moved")).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(watcher.awaiting_replacement && watcher.target_wd.is_none());

        // Recreate it at the same path (anchor CREATE): the fresh
        // watch must be armed before the outcome is reported, so
        // the `Changed` rescan already sees the new file, and a
        // later edit inside the recreated directory is observed
        // through the fresh watch.
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&path, "[Windows]\nElectricBorders=2\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );
        assert!(watcher.target_wd.is_some() && !watcher.awaiting_replacement);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[Windows]\nElectricBorders=2\n",
            "rescan after re-arm must see the replacement file"
        );
        std::fs::write(&path, "[Windows]\nElectricBorders=3\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );

        // Remove the target entirely, then rename a prepared
        // directory into its place (anchor MOVED_TO): same re-arm,
        // and a later edit must again be observed. The loss is a
        // new episode, so it reports `WatchLost` once more. An open
        // handle holds back the kernel's self-delete event, so the
        // file's own removal is reported first.
        let held = std::fs::File::open(&target).unwrap();
        std::fs::remove_dir_all(&target).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );
        drop(held);
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(watcher.awaiting_replacement && watcher.target_wd.is_none());
        let incoming = root.join("cfg-incoming");
        std::fs::create_dir(&incoming).unwrap();
        std::fs::write(incoming.join("kwinrc"), "[Windows]\nElectricBorders=4\n").unwrap();
        std::fs::rename(&incoming, &target).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );
        assert!(watcher.target_wd.is_some() && !watcher.awaiting_replacement);
        std::fs::write(&path, "[Windows]\nElectricBorders=5\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );

        watcher.wake();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Shutdown
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_stops_after_anchor_and_target_are_deleted() {
        let root = temp_dir("watch-anchor-loss");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("kwinrc"), "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&target.join("kwinrc")).unwrap();
        // Deleting the anchor (grandparent) recursively also deletes
        // the target in the same batch: one terminal report (log +
        // rescan + stop), then silent `Terminal` — never a block on
        // the dead watches, never a second loss report.
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            bounded_watch_loss(&mut watcher),
            KwinrcWaitOutcome::WatchLostTerminal
        );
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Terminal
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_anchor_loss_after_reported_target_loss_is_silent_terminal() {
        let root = temp_dir("watch-anchor-after-loss");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("kwinrc"), "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&target.join("kwinrc")).unwrap();
        // Target loss first (anchor alive, awaiting): reported once.
        std::fs::remove_dir_all(&target).unwrap();
        assert_eq!(
            bounded_watch_loss(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(watcher.awaiting_replacement);
        // Then the anchor itself is lost: terminal, but silent — the
        // episode was already reported, so no second loss line.
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Terminal
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_stops_when_anchor_is_moved_even_if_target_watch_remains() {
        let root = temp_dir("watch-anchor-moved");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("kwinrc"), "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&target.join("kwinrc")).unwrap();
        assert!(watcher.target_wd.is_some() && watcher.anchor_wd.is_some());
        // A replacement already in place is watched in the same batch
        // as the loss. A later anchor move is a separate loss episode.
        std::fs::rename(&target, root.join("cfg-old")).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(!watcher.awaiting_replacement);
        // Moving the grandparent relocates the target inode without
        // a target self-event even though the target watch is live.
        let moved_root = root.parent().unwrap().join(format!(
            "{}-away",
            root.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(&root, &moved_root).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLostTerminal
        );
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Terminal
        );
        let _ = std::fs::remove_dir_all(moved_root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wake_unblocks_wait_for_change() {
        let dir = temp_dir("watch-wake");
        let watcher = KwinrcWatcher::new(&dir.join("kwinrc")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut thread_watcher = watcher.clone();
        std::thread::spawn(move || {
            let _ = tx.send(thread_watcher.wait_for_change());
        });
        // Give the waiter a moment to block in poll; even if wake lands
        // first, the pipe byte stays readable and the wait still returns.
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        watcher.wake();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(KwinrcWaitOutcome::Shutdown)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
