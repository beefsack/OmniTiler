//! Linux compositor host selection and trusted owner-name mapping.
//!
//! The planner-service command line selects this once at startup. The
//! selected host supplies the trusted well-known compositor name used by the
//! shared authorization and namespace checks; callers can never supply that
//! name themselves. Automatic detection inspects only
//! `XDG_CURRENT_DESKTOP` (split on `:`, ASCII case-insensitive) and never
//! probes the bus.

pub(crate) mod kde;

/// Supported Linux compositor hosts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Host {
    #[default]
    Kde,
    Gnome,
}

impl Host {
    /// Trusted compositor owner name for shared authorization and namespace
    /// derivation. Never accepted from a caller.
    #[must_use]
    pub const fn trusted_owner_name(self) -> &'static str {
        match self {
            Self::Kde => "org.kde.KWin",
            Self::Gnome => "org.gnome.Shell",
        }
    }

    /// Stable lowercase token used by the startup line.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Kde => "kde",
            Self::Gnome => "gnome",
        }
    }
}

/// Why the service selected its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostReason {
    /// An explicit `--host kde|gnome` value.
    Explicit,
    /// `--host auto` (or omitted) recognized a desktop value.
    Auto,
    /// `--host auto` (or omitted) found no KDE/Plasma/GNOME token and used
    /// the KDE default.
    AutoFallback,
}

impl HostReason {
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Auto => "auto",
            Self::AutoFallback => "auto-fallback",
        }
    }
}

/// Resolved host plus the reason, used for the one startup stderr line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostSelection {
    pub host: Host,
    pub reason: HostReason,
}

impl HostSelection {
    #[must_use]
    pub const fn new(host: Host, reason: HostReason) -> Self {
        Self { host, reason }
    }

    /// One bounded startup line. Deliberately omits the environment value.
    #[must_use]
    pub fn startup_line(self) -> String {
        format!(
            "omnitiler:planner-host host={} reason={}",
            self.host.token(),
            self.reason.token()
        )
    }
}

/// Resolve the automatic host from `XDG_CURRENT_DESKTOP`. KDE or Plasma wins
/// over GNOME regardless of component order; otherwise GNOME; otherwise the
/// KDE default. Missing, empty, non-UTF-8, and unrecognized values fall back.
#[must_use]
pub fn resolve_auto(xdg_current_desktop: Option<&str>) -> HostSelection {
    let mut saw_gnome = false;
    if let Some(value) = xdg_current_desktop {
        for component in value.split(':') {
            if component.eq_ignore_ascii_case("kde") || component.eq_ignore_ascii_case("plasma") {
                return HostSelection::new(Host::Kde, HostReason::Auto);
            }
            if component.eq_ignore_ascii_case("gnome") {
                saw_gnome = true;
            }
        }
    }
    if saw_gnome {
        HostSelection::new(Host::Gnome, HostReason::Auto)
    } else {
        HostSelection::new(Host::Kde, HostReason::AutoFallback)
    }
}

/// Parse `planner-service` arguments. The only accepted forms are no
/// arguments (auto) and exactly `--host auto|kde|gnome`. Any other form or
/// value refuses; there is no silent fallback.
pub fn parse_service_args(
    args: &[String],
    xdg_current_desktop: Option<&str>,
) -> Result<HostSelection, String> {
    match args {
        [] => Ok(resolve_auto(xdg_current_desktop)),
        [flag, value] if flag == "--host" => match value.as_str() {
            "auto" => Ok(resolve_auto(xdg_current_desktop)),
            "kde" => Ok(HostSelection::new(Host::Kde, HostReason::Explicit)),
            "gnome" => Ok(HostSelection::new(Host::Gnome, HostReason::Explicit)),
            other => Err(format!("invalid --host value: {other}")),
        },
        [flag] if flag == "--host" => Err("--host requires a value".to_owned()),
        _ => Err("planner-service accepts only --host <auto|kde|gnome>".to_owned()),
    }
}

/// Read `XDG_CURRENT_DESKTOP` and parse the service arguments.
pub fn resolve_service_args(args: &[String]) -> Result<HostSelection, String> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    parse_service_args(args, desktop.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn explicit_kde_is_selected_without_detection() {
        let selection = parse_service_args(&args(&["--host", "kde"]), Some("GNOME"))
            .expect("explicit kde is valid");
        assert_eq!(selection.host, Host::Kde);
        assert_eq!(selection.reason, HostReason::Explicit);
        assert_eq!(
            selection.startup_line(),
            "omnitiler:planner-host host=kde reason=explicit"
        );
    }

    #[test]
    fn explicit_gnome_is_selected_without_detection() {
        let selection = parse_service_args(&args(&["--host", "gnome"]), Some("KDE"))
            .expect("explicit gnome is valid");
        assert_eq!(selection.host, Host::Gnome);
        assert_eq!(selection.reason, HostReason::Explicit);
        assert_eq!(
            selection.startup_line(),
            "omnitiler:planner-host host=gnome reason=explicit"
        );
    }

    #[test]
    fn auto_resolves_the_trusted_bus_name() {
        let selection =
            parse_service_args(&[], Some("KDE")).expect("omitted --host defaults to auto");
        assert_eq!(selection.host, Host::Kde);
        assert_eq!(selection.reason, HostReason::Auto);
        assert_eq!(selection.host.trusted_owner_name(), "org.kde.KWin");

        let selection = parse_service_args(&args(&["--host", "auto"]), Some("GNOME"))
            .expect("explicit auto is valid");
        assert_eq!(selection.host, Host::Gnome);
        assert_eq!(selection.reason, HostReason::Auto);
        assert_eq!(selection.host.trusted_owner_name(), "org.gnome.Shell");
    }

    #[test]
    fn kde_or_plasma_wins_over_gnome_in_any_order() {
        for value in ["KDE:GNOME", "GNOME:KDE", "ubuntu:GNOME:Plasma"] {
            let selection = resolve_auto(Some(value));
            assert_eq!(
                selection,
                HostSelection::new(Host::Kde, HostReason::Auto),
                "{value}"
            );
        }
    }

    #[test]
    fn ubuntu_gnome_resolves_gnome() {
        let selection = resolve_auto(Some("ubuntu:GNOME"));
        assert_eq!(selection, HostSelection::new(Host::Gnome, HostReason::Auto));
    }

    #[test]
    fn unset_empty_sway_and_unrecognized_values_fall_back_to_kde() {
        for value in [None, Some(""), Some("sway"), Some("ubuntu")] {
            let selection = resolve_auto(value);
            assert_eq!(
                selection,
                HostSelection::new(Host::Kde, HostReason::AutoFallback),
                "{value:?}"
            );
        }
    }

    #[test]
    fn ascii_case_insensitive_detection() {
        assert_eq!(
            resolve_auto(Some("kde")),
            HostSelection::new(Host::Kde, HostReason::Auto)
        );
        assert_eq!(
            resolve_auto(Some("pLaSmA")),
            HostSelection::new(Host::Kde, HostReason::Auto)
        );
        assert_eq!(
            resolve_auto(Some("uBuNtU:gNoMe")),
            HostSelection::new(Host::Gnome, HostReason::Auto)
        );
    }

    #[test]
    fn startup_line_never_echoes_the_desktop_value() {
        let selection = resolve_auto(Some("ubuntu:GNOME"));
        let line = selection.startup_line();
        assert!(!line.contains("ubuntu"), "{line}");
        assert!(line.contains("host=gnome"), "{line}");
        assert!(line.contains("reason=auto"), "{line}");

        let fallback = resolve_auto(Some("some-unrecognized-desktop"));
        let line = fallback.startup_line();
        assert!(!line.contains("some-unrecognized-desktop"), "{line}");
        assert!(line.contains("reason=auto-fallback"), "{line}");
    }

    #[test]
    fn invalid_host_values_and_forms_refuse() {
        assert!(parse_service_args(&args(&["--host", "bogus"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host", "KDE"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host=auto"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host", "auto", "extra"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["extra"]), Some("KDE")).is_err());
    }
}
