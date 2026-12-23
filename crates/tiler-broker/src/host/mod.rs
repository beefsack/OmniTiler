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

    /// Stable lowercase token used by the structured startup record.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Kde => "kde",
            Self::Gnome => "gnome",
        }
    }
}

/// GNOME schema `border-radius` default
/// (`gnome/schemas/org.gnome.shell.extensions.omnitiler.gschema.xml`).
/// The GNOME broker seeds core settings with it at construction so a
/// snapshot omitting the border group retains 10; KDE (and every
/// engine not constructed through the broker) keeps the catalog 6.
pub(crate) const GNOME_BORDER_RADIUS_DEFAULT: f64 = 10.0;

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

/// Resolved host plus the reason. Carried into the structured startup record;
/// the reason deliberately omits the environment value.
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
}

/// Parsed `planner-service` invocation: the selected host plus the developer
/// DEBUG opt-in. Environment log policy is resolved by the broker logging
/// session, not here, so argument parsing stays pure and testable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceSelection {
    pub host: HostSelection,
    pub debug: bool,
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

/// Parse `planner-service` arguments. The accepted forms are any order of one
/// optional `--host auto|kde|gnome` (or `--host=auto|kde|gnome`) and one
/// optional `--debug`, including neither. Repeated flags, missing values,
/// and any other argument refuse; there is no silent fallback.
pub fn parse_service_args(
    args: &[String],
    xdg_current_desktop: Option<&str>,
) -> Result<ServiceSelection, String> {
    let mut host_value: Option<&str> = None;
    let mut debug = false;
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--debug" if !debug => debug = true,
            "--debug" => return Err("--debug may appear only once".to_owned()),
            "--host" => {
                if host_value.is_some() {
                    return Err("--host may appear only once".to_owned());
                }
                let Some(value) = arguments.next() else {
                    return Err("--host requires a value".to_owned());
                };
                host_value = Some(value.as_str());
            }
            _ => match argument.strip_prefix("--host=") {
                Some(value) if host_value.is_none() => host_value = Some(value),
                Some(_) => return Err("--host may appear only once".to_owned()),
                None => {
                    return Err(
                        "planner-service accepts only --host <auto|kde|gnome> (or --host=<value>) and --debug"
                            .to_owned(),
                    );
                }
            },
        }
    }
    let host = match host_value {
        None | Some("auto") => resolve_auto(xdg_current_desktop),
        Some("kde") => HostSelection::new(Host::Kde, HostReason::Explicit),
        Some("gnome") => HostSelection::new(Host::Gnome, HostReason::Explicit),
        Some(other) => return Err(format!("invalid --host value: {other}")),
    };
    Ok(ServiceSelection { host, debug })
}

/// Read `XDG_CURRENT_DESKTOP` and parse the service arguments.
pub fn resolve_service_args(args: &[String]) -> Result<ServiceSelection, String> {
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
        assert_eq!(selection.host.host, Host::Kde);
        assert_eq!(selection.host.reason, HostReason::Explicit);
        assert!(!selection.debug);
    }

    #[test]
    fn explicit_gnome_is_selected_without_detection() {
        let selection = parse_service_args(&args(&["--host", "gnome"]), Some("KDE"))
            .expect("explicit gnome is valid");
        assert_eq!(selection.host.host, Host::Gnome);
        assert_eq!(selection.host.reason, HostReason::Explicit);
        assert!(!selection.debug);
    }

    #[test]
    fn auto_resolves_the_trusted_bus_name() {
        let selection =
            parse_service_args(&[], Some("KDE")).expect("omitted --host defaults to auto");
        assert_eq!(selection.host.host, Host::Kde);
        assert_eq!(selection.host.reason, HostReason::Auto);
        assert_eq!(selection.host.host.trusted_owner_name(), "org.kde.KWin");

        let selection = parse_service_args(&args(&["--host", "auto"]), Some("GNOME"))
            .expect("explicit auto is valid");
        assert_eq!(selection.host.host, Host::Gnome);
        assert_eq!(selection.host.reason, HostReason::Auto);
        assert_eq!(selection.host.host.trusted_owner_name(), "org.gnome.Shell");
    }

    #[test]
    fn debug_flag_combines_with_every_host_form() {
        for values in [
            &["--debug"][..],
            &["--debug", "--host", "kde"][..],
            &["--host", "gnome", "--debug"][..],
        ] {
            let selection =
                parse_service_args(&args(values), Some("KDE")).expect("debug form is valid");
            assert!(selection.debug, "{values:?}");
        }
        let selection =
            parse_service_args(&args(&["--host", "auto"]), Some("GNOME")).expect("auto is valid");
        assert!(!selection.debug);
        assert_eq!(selection.host.host, Host::Gnome);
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
    fn joined_host_values_resolve_like_separate_values() {
        for (value, host, reason) in [
            ("kde", Host::Kde, HostReason::Explicit),
            ("gnome", Host::Gnome, HostReason::Explicit),
            ("auto", Host::Gnome, HostReason::Auto),
        ] {
            let selection = parse_service_args(
                &[format!("--host={value}"), "--debug".into()],
                Some("GNOME"),
            )
            .expect("joined host flag is valid");
            assert_eq!(selection.host, HostSelection::new(host, reason));
            assert!(selection.debug);
        }
    }

    #[test]
    fn invalid_host_values_and_forms_refuse() {
        assert!(parse_service_args(&args(&["--host", "bogus"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host", "KDE"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host="]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--host=bogus"]), Some("KDE")).is_err());
        for values in [
            &["--host=kde", "--host=gnome"][..],
            &["--host=kde", "--host", "gnome"][..],
            &["--host", "kde", "--host=gnome"][..],
        ] {
            assert_eq!(
                parse_service_args(&args(values), Some("KDE")).unwrap_err(),
                "--host may appear only once"
            );
        }
        assert!(parse_service_args(&args(&["--host", "auto", "extra"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["extra"]), Some("KDE")).is_err());
        assert!(parse_service_args(&args(&["--debug", "--debug"]), Some("KDE")).is_err());
        assert!(
            parse_service_args(&args(&["--host", "kde", "--host", "gnome"]), Some("KDE")).is_err()
        );
        assert!(parse_service_args(&args(&["--debug", "extra"]), Some("KDE")).is_err());
    }
}
