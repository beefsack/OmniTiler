#![forbid(unsafe_code)]
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let result = match args.as_slice() {
        [] => Err("missing executable argument".to_owned()),
        [_] => omnitiler::tray_endpoint::run().map_err(|error| error.to_string()),
        [_, command, rest @ ..] => match command.as_str() {
            "planner-service" => match tiler_broker::host::resolve_service_args(rest) {
                Ok(selection) => tiler_broker::planner_service::run(selection)
                    .map_err(|_| "planner service failed".to_owned()),
                Err(_) => Err("planner service failed".to_owned()),
            },
            "tray" if rest.is_empty() => {
                omnitiler::tray_endpoint::run().map_err(|error| error.to_string())
            }
            "tray" => Err("tray takes no arguments".to_owned()),
            "diagnostics" => omnitiler::diagnostics::run(rest),
            "gnome-shortcuts-recover" if rest.is_empty() => recover_gnome_shortcuts(),
            "gnome-shortcuts-recover" => {
                Err("gnome-shortcuts-recover takes no arguments".to_owned())
            }
            command => Err(format!("unknown command: {command}")),
        },
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn recover_gnome_shortcuts() -> Result<(), String> {
    use tiler_settings::linux_gnome::{RecoverOutcome, recover_orphaned_shortcuts};

    match recover_orphaned_shortcuts() {
        Ok(RecoverOutcome::ExtensionStateUnknown) => {
            Err("GNOME shortcut recovery could not verify the extension is disabled".to_owned())
        }
        Ok(_) => Ok(()),
        Err(_) => Err("GNOME shortcut recovery could not complete".to_owned()),
    }
}
