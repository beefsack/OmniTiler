#![forbid(unsafe_code)]
use super::*;

/// CLI options for the normal `tile` command (user dogfood only).
/// `seconds: None` runs until an exact-owner stop request. Terminal windows
/// are ordinary tile targets and require explicit `--user-start`: agents
/// never run this path. Unknown arguments are refused here so lost
/// arguments can never fall back to a surprising mode.
///
/// Optional repeatable `--scope-exe NAME` restricts management to the named
/// executables (top-level exe basename, case-insensitive; `Calculator` means
/// its `ApplicationFrameHost.exe` host). Empty (default) means no filter:
/// every eligible window is managed. A scoped run fences observation,
/// geometry writes, workspace hide/reveal membership, and focus actuation to
/// the named exes; anything else is reported `scope-excluded` with no writes.
///
/// Keyboard takeover defaults ON (Win+H/J/K/L and Win+arrows focus, Shift
/// variants move, per the KDE catalog): `--no-keyboard-snap-takeover` turns it
/// visibly off. Unshifted Win+L stays gated behind `--allow-win-l` (default
/// off); Win+Shift+L is approved without it.
///
/// Session-only mouse-Snap prevention (`SPI_SETWINARRANGING FALSE` while
/// product tiling is active) defaults ON as well:
/// `--no-mouse-snap-prevention` turns it visibly off. The exact preimage is
/// persisted before the first setter with readback, and restored
/// conditionally on stop (or independent restore after a crash) only while
/// the live value is still ours.
#[derive(Debug, Clone, PartialEq)]
pub struct TileOptions {
    pub seconds: Option<u64>,
    pub trace: bool,
    pub user_start: bool,
    pub no_keyboard_snap_takeover: bool,
    pub allow_win_l: bool,
    pub no_mouse_snap_prevention: bool,
    pub border: crate::active_border::ActiveBorderOptions,
    pub pager_highlight: crate::pager_highlight::PagerHighlightStyle,
    pub underlay: crate::group_underlay::GroupUnderlayOptions,
    /// Live inner gap (KDE 0..64, default 8). Saved settings supply the base;
    /// `--inner-gap` overrides explicitly.
    pub inner_gap: i32,
    /// Live outer gap (KDE 0..64, default 8). Saved settings supply the base;
    /// `--outer-gap` overrides explicitly.
    pub outer_gap: i32,
    pub scope_exes: Vec<String>,
    /// Explicit host-to-child scope pairs (repeatable `--scope-host-child
    /// HOST=CHILD`). Empty (default) means no child constraint. A listed host
    /// passes observation and hide admission only while a live hosted child
    /// matches, so a newly appearing hosted app can never ride another app's
    /// host executable into management.
    pub scope_hosts: Vec<ScopeHostChild>,
}

/// Basename of one exe path for scope matching: after the last `\` or `/`,
/// lowercased. Empty input maps to empty.
#[must_use]
pub fn scope_exe_basename(exe_path: &str) -> String {
    exe_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_path)
        .to_ascii_lowercase()
}

/// True when `exe_path` passes the explicit scope filter. An empty scope
/// allows everything (no default filter); a nonempty scope allows only the
/// named basenames (case-insensitive, slash-insensitive).
#[must_use]
pub fn scope_allows(scope: &[String], exe_path: &str) -> bool {
    if scope.is_empty() {
        return true;
    }
    let base = scope_exe_basename(exe_path);
    scope.iter().any(|entry| scope_exe_basename(entry) == base)
}

/// One explicit host-to-child scope pair: top-level windows of `host` pass
/// only while at least one live hosted (different-process) child matches
/// `child`. Stored raw; matching normalizes basenames. Empty pair list means
/// no constraint; a top-level executable that names no pair is unconstrained.
/// A listed host with zero matching hosted children fails closed (a bare
/// host frame shows no app and manages nothing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeHostChild {
    pub host: String,
    pub child: String,
}

/// True when a top-level window passes the explicit hosted-child fence.
/// `hosted` carries the live different-process child executable paths of the
/// top-level window (unreadable children contribute nothing, never a match).
#[must_use]
pub fn hosted_child_allows(top_exe: &str, hosted: &[String], pairs: &[ScopeHostChild]) -> bool {
    if pairs.is_empty() {
        return true;
    }
    let top = scope_exe_basename(top_exe);
    let mut constrained = false;
    for pair in pairs {
        if scope_exe_basename(&pair.host) != top {
            continue;
        }
        constrained = true;
        if hosted
            .iter()
            .any(|exe| scope_exe_basename(exe) == scope_exe_basename(&pair.child))
        {
            return true;
        }
    }
    !constrained
}

/// Parse one `--scope-host-child HOST=CHILD` value into its normalized pair.
/// Exactly one `=` with non-empty sides; anything else is a refusal.
pub fn parse_scope_host_child(value: &str) -> Result<ScopeHostChild, String> {
    let (host, child) = value
        .split_once('=')
        .ok_or_else(|| "refuse: --scope-host-child needs HOST=CHILD".to_owned())?;
    let host = host.trim().to_owned();
    let child = child.trim().to_owned();
    if host.is_empty() || child.is_empty() || child.contains('=') {
        return Err("refuse: --scope-host-child needs HOST=CHILD".to_owned());
    }
    Ok(ScopeHostChild { host, child })
}

/// Parse one live gap value in `0..=64` (KDE `domain-gap.ts` parity).
pub fn parse_gap_value(value: &str) -> Result<i32, String> {
    let usage = "refuse: gap needs 0..=64";
    let parsed: i32 = value.parse().map_err(|_| usage.to_owned())?;
    if !(0..=64).contains(&parsed) {
        return Err(usage.to_owned());
    }
    Ok(parsed)
}

/// Effective defaults for the normal `tile` command: shipped KDE parity
/// (gaps 8/8, border on with theme accent, underlay on, both takeovers on).
/// Saved settings supply an alternate base via
/// [`crate::settings::tile_options_from_settings`]; explicit CLI switches
/// always override the base they start from.
///
/// Explicit switches stay authoritative for the whole run: the owner records
/// them in [`CliOverrides`] at startup and re-applies them over every live
/// settings-file change, so an unrelated file edit never silently drops a
/// CLI lane.
#[must_use]
pub fn tile_options_defaults() -> TileOptions {
    TileOptions {
        seconds: None,
        trace: false,
        user_start: false,
        no_keyboard_snap_takeover: false,
        allow_win_l: false,
        no_mouse_snap_prevention: false,
        border: crate::active_border::ActiveBorderOptions::default(),
        pager_highlight: crate::pager_highlight::PagerHighlightStyle::default(),
        underlay: crate::group_underlay::GroupUnderlayOptions::default(),
        inner_gap: INNER_GAP,
        outer_gap: OUTER_GAP,
        scope_exes: Vec::new(),
        scope_hosts: Vec::new(),
    }
}

/// Parse `tile` args with compiled-in defaults (no settings file).
pub fn parse_tile_args(args: &[String]) -> Result<TileOptions, String> {
    parse_tile_args_from(args, &tile_options_defaults())
}

/// Explicit per-lane CLI overrides captured at startup. Every `Some` value
/// came from an explicit switch and stays authoritative for the whole run:
/// live settings-file changes apply underneath these lanes (see
/// [`apply_cli_overrides`]). Scope, seconds, trace, and the user-start fence
/// are CLI/run-only and never come from the file, so they carry no override.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CliOverrides {
    pub inner_gap: Option<i32>,
    pub outer_gap: Option<i32>,
    pub no_keyboard_snap_takeover: Option<bool>,
    pub allow_win_l: Option<bool>,
    pub no_mouse_snap_prevention: Option<bool>,
    pub border_enabled: Option<bool>,
    pub border_width: Option<f64>,
    pub border_gap: Option<f64>,
    pub border_radius: Option<f64>,
    pub border_color: Option<(u8, u8, u8)>,
    pub border_use_theme: Option<bool>,
    pub underlay_enabled: Option<bool>,
    pub underlay_color: Option<((u8, u8, u8), u8)>,
    pub underlay_extension: Option<f64>,
}

/// Re-apply explicit startup CLI switches over a settings-file base. Called
/// at startup (equivalent to parsing over the base) and on every live
/// settings apply, so unrelated file edits never drop a CLI lane.
pub fn apply_cli_overrides(base: &mut TileOptions, cli: &CliOverrides) {
    if let Some(value) = cli.inner_gap {
        base.inner_gap = value;
    }
    if let Some(value) = cli.outer_gap {
        base.outer_gap = value;
    }
    if let Some(value) = cli.no_keyboard_snap_takeover {
        base.no_keyboard_snap_takeover = value;
    }
    if let Some(value) = cli.allow_win_l {
        base.allow_win_l = value;
    }
    if let Some(value) = cli.no_mouse_snap_prevention {
        base.no_mouse_snap_prevention = value;
    }
    if let Some(value) = cli.border_enabled {
        base.border.enabled = value;
    }
    if let Some(value) = cli.border_width {
        base.border.style.width = value;
    }
    if let Some(value) = cli.border_gap {
        base.border.style.gap = value;
    }
    if let Some(value) = cli.border_radius {
        base.border.style.radius = value;
    }
    if let Some(value) = cli.border_color {
        base.border.style.color = value;
    }
    if let Some(value) = cli.border_use_theme {
        base.border.style.use_theme = value;
    }
    if let Some(value) = cli.underlay_enabled {
        base.underlay.enabled = value;
    }
    if let Some((color, alpha)) = cli.underlay_color {
        base.underlay.style.color = color;
        base.underlay.style.alpha = alpha;
    }
    if let Some(value) = cli.underlay_extension {
        base.underlay.style.extension = value;
    }
}

/// Parse `tile --user-start [...]` starting from a caller-supplied base
/// (normally the persisted settings, so saved values are the defaults and
/// every explicit switch overrides its corresponding value). All existing
/// switches are preserved; `--inner-gap N` and `--outer-gap N` (0..64) are
/// new. `--user-start` always starts false: saved settings can never satisfy
/// the explicit user-start fence, so agents never run this path by accident.
pub fn parse_tile_args_from(
    args: &[String],
    defaults: &TileOptions,
) -> Result<TileOptions, String> {
    parse_tile_args_from_with_overrides(args, defaults).map(|(options, _)| options)
}

/// Parse `tile` args plus the explicit per-lane [`CliOverrides`] (see
/// [`apply_cli_overrides`]): same grammar as [`parse_tile_args_from`], but
/// every explicit switch is also recorded so it stays authoritative across
/// live settings-file changes.
pub fn parse_tile_args_from_with_overrides(
    args: &[String],
    defaults: &TileOptions,
) -> Result<(TileOptions, CliOverrides), String> {
    let usage = "usage: tile --user-start [--seconds N] [--trace] [--no-keyboard-snap-takeover] [--allow-win-l] [--no-mouse-snap-prevention] [--inner-gap 0..=64] [--outer-gap 0..=64] [--scope-exe NAME ...] [--scope-host-child HOST=CHILD ...] [--no-active-border] [--active-border-width 0..=32] [--active-border-gap 0..=64] [--active-border-radius 0..=64] [--active-border-color #rrggbb] [--active-border-theme|--no-active-border-theme] [--no-group-underlay] [--group-underlay-color #aarrggbb] [--group-underlay-extension -1..=32]";
    let mut seconds: Option<u64> = defaults.seconds;
    let mut trace = defaults.trace;
    let mut user_start = false;
    let mut no_keyboard_snap_takeover = defaults.no_keyboard_snap_takeover;
    let mut allow_win_l = defaults.allow_win_l;
    let mut no_mouse_snap_prevention = defaults.no_mouse_snap_prevention;
    let mut scope_exes: Vec<String> = defaults.scope_exes.clone();
    let mut scope_hosts: Vec<ScopeHostChild> = defaults.scope_hosts.clone();
    let mut border = defaults.border;
    let pager_highlight = defaults.pager_highlight;
    let mut underlay = defaults.underlay;
    let mut inner_gap = defaults.inner_gap;
    let mut outer_gap = defaults.outer_gap;
    let mut theme_flags = 0u8;
    let mut cli = CliOverrides::default();
    let mut i = 0;
    while i < args.len() {
        if apply_underlay_arg_tracked(args, &mut i, &mut underlay, &mut cli, usage)? {
            continue;
        }
        match args[i].as_str() {
            "--trace" => {
                trace = true;
                i += 1;
            }
            "--user-start" => {
                user_start = true;
                i += 1;
            }
            "--no-keyboard-snap-takeover" => {
                no_keyboard_snap_takeover = true;
                cli.no_keyboard_snap_takeover = Some(true);
                i += 1;
            }
            "--allow-win-l" => {
                allow_win_l = true;
                cli.allow_win_l = Some(true);
                i += 1;
            }
            "--no-mouse-snap-prevention" => {
                no_mouse_snap_prevention = true;
                cli.no_mouse_snap_prevention = Some(true);
                i += 1;
            }
            "--inner-gap" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                inner_gap = parse_gap_value(value)?;
                cli.inner_gap = Some(inner_gap);
                i += 1;
            }
            "--outer-gap" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                outer_gap = parse_gap_value(value)?;
                cli.outer_gap = Some(outer_gap);
                i += 1;
            }
            "--no-active-border" => {
                border.enabled = false;
                cli.border_enabled = Some(false);
                i += 1;
            }
            "--active-border-width" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                border.style.width = crate::active_border::parse_width(value)?;
                cli.border_width = Some(border.style.width);
                i += 1;
            }
            "--active-border-gap" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                border.style.gap = crate::active_border::parse_gap(value)?;
                cli.border_gap = Some(border.style.gap);
                i += 1;
            }
            "--active-border-radius" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                border.style.radius = crate::active_border::parse_radius(value)?;
                cli.border_radius = Some(border.style.radius);
                i += 1;
            }
            "--active-border-color" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                border.style.color = crate::active_border::parse_color(value)?;
                cli.border_color = Some(border.style.color);
                i += 1;
            }
            "--no-active-border-theme" => {
                if theme_flags & 0x02 != 0 {
                    return Err(usage.to_owned());
                }
                theme_flags |= 0x01;
                border.style.use_theme = false;
                cli.border_use_theme = Some(false);
                i += 1;
            }
            "--active-border-theme" => {
                if theme_flags & 0x01 != 0 {
                    return Err(usage.to_owned());
                }
                theme_flags |= 0x02;
                border.style.use_theme = true;
                cli.border_use_theme = Some(true);
                i += 1;
            }
            "--scope-exe" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                if value.trim().is_empty() {
                    return Err("refuse: empty --scope-exe".to_owned());
                }
                let normalized = value.trim().to_owned();
                if !scope_exes
                    .iter()
                    .any(|entry| scope_exe_basename(entry) == scope_exe_basename(&normalized))
                {
                    scope_exes.push(normalized);
                }
                i += 1;
            }
            "--scope-host-child" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                let pair = parse_scope_host_child(value.trim())?;
                if !scope_hosts.iter().any(|entry| {
                    scope_exe_basename(&entry.host) == scope_exe_basename(&pair.host)
                        && scope_exe_basename(&entry.child) == scope_exe_basename(&pair.child)
                }) {
                    scope_hosts.push(pair);
                }
                i += 1;
            }
            "--seconds" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| usage.to_owned())?;
                let parsed: u64 = value.parse().map_err(|_| usage.to_owned())?;
                if parsed == 0 || parsed > crate::lifecycle::MAX_RUN_SECONDS {
                    return Err(format!(
                        "refuse: seconds must be 1..={}",
                        crate::lifecycle::MAX_RUN_SECONDS
                    ));
                }
                seconds = Some(parsed);
                i += 1;
            }
            _ => return Err(usage.to_owned()),
        }
    }
    if !user_start {
        return Err("refuse: tile requires explicit --user-start".to_owned());
    }
    Ok((
        TileOptions {
            seconds,
            trace,
            user_start,
            no_keyboard_snap_takeover,
            allow_win_l,
            no_mouse_snap_prevention,
            border,
            pager_highlight,
            underlay,
            inner_gap,
            outer_gap,
            scope_exes,
            scope_hosts,
        },
        cli,
    ))
}

fn apply_underlay_arg_tracked(
    args: &[String],
    i: &mut usize,
    underlay: &mut crate::group_underlay::GroupUnderlayOptions,
    cli: &mut CliOverrides,
    usage: &str,
) -> Result<bool, String> {
    match args[*i].as_str() {
        "--no-group-underlay" => {
            underlay.enabled = false;
            cli.underlay_enabled = Some(false);
            *i += 1;
            Ok(true)
        }
        "--group-underlay-color" => {
            *i += 1;
            let value = args.get(*i).ok_or_else(|| usage.to_owned())?;
            let (color, alpha) = crate::group_underlay::parse_color_argb(value)?;
            underlay.style.color = color;
            underlay.style.alpha = alpha;
            cli.underlay_color = Some((color, alpha));
            *i += 1;
            Ok(true)
        }
        "--group-underlay-extension" => {
            *i += 1;
            let value = args.get(*i).ok_or_else(|| usage.to_owned())?;
            underlay.style.extension = crate::group_underlay::parse_extension(value)?;
            cli.underlay_extension = Some(underlay.style.extension);
            *i += 1;
            Ok(true)
        }
        _ => Ok(false),
    }
}
