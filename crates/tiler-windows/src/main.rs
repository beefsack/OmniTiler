#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

#[cfg(windows)]
use std::io::{self, Write};

#[cfg(windows)]
fn main() {
    match real_main() {
        Ok(()) => {}
        Err((code, message)) => {
            let _ = writeln!(io::stderr(), "{message}");
            std::process::exit(code);
        }
    }
}

#[cfg(windows)]
fn real_main() -> Result<(), (i32, String)> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Every explicit CLI invocation attaches to the parent console so its
    // output is visible despite the GUI subsystem (redirected handles are
    // respected untouched); the bare daemon launch below stays
    // console-free.
    if !args.is_empty() {
        tiler_windows::ffi::console::attach_parent_console_for_cli();
    }
    let Some((first, rest)) = args.split_first() else {
        // Bare launch: the production owner from the persisted-settings
        // base, no CLI overrides. Overlapping launches onto a live
        // same-session owner report already-running inside run_product
        // and exit successfully here; other failures stay errors.
        let (mut base, live, settings_dir) = tiler_windows::tiling_sys::load_normal_tile_base();
        base.user_start = true;
        let output = tiler_windows::tiling_sys::cmd_tile(
            &base,
            live,
            settings_dir,
            tiler_windows::tiling::CliOverrides::default(),
        )
        .map_err(|e| (1, e.to_string()))?;
        // Optional inherited output must not change the daemon's exit status.
        let _ = writeln!(io::stdout(), "{output}");
        return Ok(());
    };
    let (command, rest) = (first.as_str(), rest);
    let output = match command {
        "--help" | "-h" | "help" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler --help".to_owned()));
            }
            println!("omnitiler {}", env!("CARGO_PKG_VERSION"));
            println!(
                "commands:\n  (no command)  start the production tiling owner (already-running exits successfully)\n  --version  print the version\n  --help  print this help\n  identity  print current process identity as JSON\n  run --seconds N [--trace]  bounded owner run\n  ready  report owner readiness as JSON\n  restore [--all]  standalone reveal of owned hidden windows and ledger cleanup after owner exit (call explicitly after stop)\n  stop  request graceful exit of verified owner only; leaves ledger/windows for standalone restore\n  emergency-stop  terminate verified owner only; leaves ledger/windows for standalone restore\n  tile --user-start [--seconds N] [--trace] [--no-keyboard-snap-takeover] [--allow-win-l] [--no-mouse-snap-prevention] [--inner-gap N] [--outer-gap N] [--scope-exe NAME ...] [--scope-host-child HOST=CHILD ...]  normal user tiling loop until stop (no hide, geometry left in place; keyboard takeover on by default, unshifted Win+L needs --allow-win-l; session-only mouse-Snap prevention on by default; gaps default to saved %LOCALAPPDATA%\\omnitiler\\settings.json values (8/8) with explicit switches overriding; repeatable --scope-exe restricts management to named exes, empty default manages everything; repeatable --scope-host-child HOST=CHILD admits a listed host only with a live matching hosted child; first run with no settings file prompts authentic/compatible once and persists the choice; owner tray icon with Settings and Stop)
  Active-border options for the tile loop: --no-active-border, --active-border-width N (0..32, default 3), --active-border-gap N (0..64, default 0), --active-border-radius N (0..64, default 6), --active-border-color #rrggbb (fallback #2a82da), --active-border-theme|--no-active-border-theme (system accent, default on: configured color wins unless --active-border-theme finds an accent). Border is on by default; dimensions are logical pixels.
  Group-underlay options for the tile loop: --no-group-underlay, --group-underlay-color #aarrggbb (fill #662a82da), --group-underlay-extension N (-1..=32, default -1 follows the border width). Underlay is on by default and shows for Win+Shift hold (either order, extras allowed, stationary allowed) or a focused titlebar move; resize alone never shows it.
  workspace (--select|--send|--stay) INDEX | --previous | --fullscreen | --float | --sticky | (--relative|--send-relative|--stay-relative) (previous|next)  exact-owner out-of-hook control for the normal tile loop only (queues one bounded request 0..9, select focuses / send moves the focused managed window and follows / stay moves without following / previous toggles the previous view / fullscreen toggles fullscreen on the focused managed window / float toggles float and sticky toggles sticky on the focused managed window, both test-needed routes tentative pending user review / relative forms step the scoped ring with select/follow/stay)
  resize --direction (left|right|up|down) --mode (outwards|inwards)  test-needed exact-owner keyboard-resize control for the normal tile loop only, tentative pending user review (queues one bounded request; the owner resolves the live foreground as the subject and dispatches through the real keyboard_tick resize arm with all production fences and the repeat tracker; synthetic input can never drive a resize)
  directional (--move|--focus) --direction (left|right|up|down)  test-needed exact-owner directional move/focus control for the normal tile loop only, tentative pending user review (queues one bounded request; the owner resolves the live foreground as the subject and dispatches through the real keyboard_tick directional arm with production fences, keyboard takeover not required; injected keyboard filtering unchanged)
  send-output (--follow|--stay) --direction (left|right|up|down)  test-needed exact-owner explicit output-send control for the normal tile loop only, tentative pending user review (queues one bounded request; the owner resolves the live foreground as the subject and dispatches through the real SendToOutput production route with production fences, keyboard takeover not required; injected keyboard filtering unchanged)
  migrate-workspace --direction (left|right|up|down)  test-needed exact-owner whole-workspace migration control for the normal tile loop only, tentative pending user review (queues one bounded request; the owner dispatches through the real MigrateDirectional production route with production fences, keyboard takeover not required; injected keyboard filtering unchanged)
  settings  open the native settings window (gaps, border, underlay, takeover, shortcuts with authentic/compatible presets; Apply validates and saves, Revert discards edits, Close never applies)\n  inventory  read-only top-level window list for selecting targets (no titles)\n  children --hwnd HWND [--hwnd HWND ...]  read-only child-window report with verified process identity (no titles)\n  border-inspect  read-only report of the running owner's process-owned border overlay (geometry/visibility only; no titles, no content, no screen capture)\n             underlay-inspect  read-only report of the running owner's process-owned group-underlay fill
           (geometry/visibility only; no titles, no content, no screen capture)\n  preview-inspect  read-only report of the running owner's
           process-owned drop-preview fill (geometry/visibility only; no titles, no content, no screen capture)"
            );
            return Ok(());
        }
        "--version" | "-V" | "version" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler --version".to_owned()));
            }
            println!("omnitiler {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        "identity" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler identity".to_owned()));
            }
            identity_report().map_err(|e| (1, e.to_string()))?
        }
        "run" => {
            let options =
                tiler_windows::lifecycle::parse_run_args(rest).map_err(|message| (2, message))?;
            tiler_windows::lifecycle::sys::cmd_run(options.seconds, options.trace)
                .map_err(|e| (1, e.to_string()))?
        }
        "ready" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler ready".to_owned()));
            }
            tiler_windows::lifecycle::sys::cmd_ready().map_err(|e| (1, e.to_string()))?
        }
        "restore" => {
            // Bare and --all run the same full dead-owner restore; the
            // parser refuses anything else before state is touched.
            tiler_windows::lifecycle::parse_restore_args(rest).map_err(|message| (2, message))?;
            tiler_windows::lifecycle::sys::cmd_restore().map_err(|e| (1, e.to_string()))?
        }
        "stop" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler stop".to_owned()));
            }
            tiler_windows::lifecycle::sys::cmd_stop(false).map_err(|e| (1, e.to_string()))?
        }
        "tile" => {
            let (base, live, settings_dir) = tiler_windows::tiling_sys::load_normal_tile_base();
            let (options, cli_overrides) =
                tiler_windows::tiling::parse_tile_args_from_with_overrides(rest, &base)
                    .map_err(|message| (2, message))?;
            tiler_windows::tiling_sys::cmd_tile(&options, live, settings_dir, cli_overrides)
                .map_err(|e| (1, e.to_string()))?
        }
        "workspace" => {
            let options = tiler_windows::tiling::parse_workspace_args(rest)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling::verify_workspace_argv_consistency(rest, &options)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling_sys::cmd_workspace(&options).map_err(|e| (1, e.to_string()))?
        }
        "resize" => {
            let options =
                tiler_windows::tiling::parse_resize_args(rest).map_err(|message| (2, message))?;
            tiler_windows::tiling::verify_resize_argv_consistency(rest, &options)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling_sys::cmd_resize(&options).map_err(|e| (1, e.to_string()))?
        }
        "directional" => {
            let options = tiler_windows::tiling::parse_directional_args(rest)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling::verify_directional_argv_consistency(rest, &options)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling_sys::cmd_directional(&options).map_err(|e| (1, e.to_string()))?
        }
        "send-output" => {
            let options = tiler_windows::tiling::parse_send_output_args(rest)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling::verify_send_output_argv_consistency(rest, &options)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling_sys::cmd_send_output(&options).map_err(|e| (1, e.to_string()))?
        }
        "migrate-workspace" => {
            let options = tiler_windows::tiling::parse_migrate_workspace_args(rest)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling::verify_migrate_workspace_argv_consistency(rest, &options)
                .map_err(|message| (2, message))?;
            tiler_windows::tiling_sys::cmd_migrate_workspace(&options)
                .map_err(|e| (1, e.to_string()))?
        }
        "inventory" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler inventory".to_owned()));
            }
            tiler_windows::tiling_sys::cmd_inventory().map_err(|e| (1, e.to_string()))?
        }
        "children" => {
            let options =
                tiler_windows::tiling::parse_children_args(rest).map_err(|message| (2, message))?;
            tiler_windows::tiling_sys::cmd_children(&options).map_err(|e| (1, e.to_string()))?
        }
        "border-inspect" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler border-inspect".to_owned()));
            }
            tiler_windows::tiling_sys::cmd_border_inspect().map_err(|e| (1, e.to_string()))?
        }
        "underlay-inspect" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler underlay-inspect".to_owned()));
            }
            tiler_windows::tiling_sys::cmd_underlay_inspect().map_err(|e| (1, e.to_string()))?
        }
        "preview-inspect" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler preview-inspect".to_owned()));
            }
            tiler_windows::tiling_sys::cmd_preview_inspect().map_err(|e| (1, e.to_string()))?
        }
        "settings" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler settings".to_owned()));
            }
            tiler_windows::settings_ui::cmd_settings().map_err(|e| (1, e.to_string()))?
        }
        "emergency-stop" => {
            if !rest.is_empty() {
                return Err((2, "usage: omnitiler emergency-stop".to_owned()));
            }
            tiler_windows::lifecycle::sys::cmd_stop(true).map_err(|e| (1, e.to_string()))?
        }
        "watch-owner" => {
            let (pid, creation) = parse_watch_owner_args(rest)?;
            tiler_windows::product_hide::sys::cmd_watch_owner(pid, &creation)
                .map_err(|e| (1, e.to_string()))?
        }
        _ => {
            return Err((
                2,
                "usage: omnitiler identity|run --seconds N [--trace]|ready|restore [--all]|stop|emergency-stop|watch-owner --pid PID --creation HEX|tile --user-start [--seconds N] [--trace] [--no-keyboard-snap-takeover] [--allow-win-l] [--no-mouse-snap-prevention] [--inner-gap N] [--outer-gap N] [--scope-exe NAME ...] [--scope-host-child HOST=CHILD ...]|workspace (--select|--send) INDEX|resize --direction DIR --mode MODE|directional (--move|--focus) --direction DIR|send-output (--follow|--stay) --direction DIR|migrate-workspace --direction DIR|inventory|children --hwnd HWND|border-inspect|underlay-inspect|preview-inspect|settings"
                    .to_owned(),
            ));
        }
    };
    println!("{output}");
    Ok(())
}

#[cfg(windows)]
fn parse_watch_owner_args(rest: &[String]) -> Result<(u32, String), (i32, String)> {
    let usage = "usage: omnitiler watch-owner --pid PID --creation HEX".to_owned();
    if rest.len() != 4 || rest[0] != "--pid" || rest[2] != "--creation" || rest[3].is_empty() {
        return Err((2, usage));
    }
    let pid: u32 = rest[1].parse().map_err(|_| (2, usage.clone()))?;
    if pid == 0 {
        return Err((2, usage));
    }
    Ok((pid, rest[3].clone()))
}

#[cfg(windows)]
fn identity_report() -> Result<String, Box<dyn std::error::Error>> {
    let process = tiler_windows::native::current_identity()?;
    let integrity_level = tiler_windows::native::current_integrity_level()?;
    let ledger_directory = tiler_windows::native::ledger_directory()?;
    Ok(serde_json::json!({
        "process": process,
        "integrity_level": integrity_level,
        "ledger_directory": ledger_directory,
    })
    .to_string())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("omnitiler is Windows-only");
    std::process::exit(2);
}
