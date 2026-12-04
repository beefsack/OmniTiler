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
            command => Err(format!("unknown command: {command}")),
        },
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}
