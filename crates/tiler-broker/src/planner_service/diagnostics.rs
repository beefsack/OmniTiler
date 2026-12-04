//! Diagnostics-control (`SetLogLevel`) wire error.

/// Fixed description for a rejected diagnostics level.
const INVALID_LOG_LEVEL_DESCRIPTION: &str = "log level must be info or debug";

/// Diagnostics-control error. Authentication stays in the planner error
/// namespace; a bad level is the standard D-Bus invalid-argument error.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SetLogLevelError {
    Unauthorized,
    InvalidArgs,
}

impl zbus::DBusError for SetLogLevelError {
    fn create_reply(
        &self,
        call: &zbus::message::Header<'_>,
    ) -> zbus::Result<zbus::message::Message> {
        let name = self.name();
        match self {
            Self::Unauthorized => zbus::message::Message::error(call, name)?.build(&()),
            Self::InvalidArgs => {
                zbus::message::Message::error(call, name)?.build(&INVALID_LOG_LEVEL_DESCRIPTION)
            }
        }
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        match self {
            Self::Unauthorized => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unauthorized",
            ),
            Self::InvalidArgs => zbus::names::ErrorName::from_static_str_unchecked(
                "org.freedesktop.DBus.Error.InvalidArgs",
            ),
        }
    }

    fn description(&self) -> Option<&str> {
        match self {
            Self::Unauthorized => None,
            Self::InvalidArgs => Some(INVALID_LOG_LEVEL_DESCRIPTION),
        }
    }
}
