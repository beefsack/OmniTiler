#![forbid(unsafe_code)]
//! Child-process checks for the shipping `omnitiler` CLI surface that is
//! safe to exercise without live state: help, version, and usage
//! refusals. The bare daemon launch and valid stop/restore forms touch
//! the live owner ledger and are never spawned here. The binary is
//! opt-in (`windows-product`), so this file is empty without it.

#![cfg(all(windows, feature = "windows-product"))]

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omnitiler"))
        .args(args)
        .output()
        .expect("run the omnitiler binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_exits_zero_and_names_production_launch() {
    let output = run(&["--help"]);
    assert!(output.status.success(), "help must exit 0: {output:?}");
    let text = stdout(&output);
    assert!(
        text.starts_with(&format!("omnitiler {}\n", env!("CARGO_PKG_VERSION"))),
        "help must open with the program name and version: {text:?}"
    );
    assert!(
        text.contains("(no command)"),
        "help names bare launch: {text:?}"
    );
    assert!(text.contains("--version"), "help names --version: {text:?}");
    assert!(
        text.contains("restore [--all]"),
        "help names restore --all: {text:?}"
    );
    assert!(
        !text.contains("tiler-windows commands"),
        "help must not use the retired binary name: {text:?}"
    );
}

#[test]
fn version_prints_name_and_package_version() {
    for flag in ["--version", "version"] {
        let output = run(&[flag]);
        assert!(output.status.success(), "{flag} must exit 0: {output:?}");
        assert_eq!(
            stdout(&output).trim(),
            format!("omnitiler {}", env!("CARGO_PKG_VERSION")),
            "{flag} output"
        );
    }
    let output = run(&["--version", "extra"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "extra arg must refuse: {output:?}"
    );
    assert!(
        stderr(&output).contains("usage: omnitiler --version"),
        "stderr: {:?}",
        stderr(&output)
    );
}

#[test]
fn unknown_command_is_usage_error() {
    let output = run(&["bogus-command"]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "unknown must exit 2: {output:?}"
    );
    assert!(
        stderr(&output).contains("usage: omnitiler"),
        "stderr: {:?}",
        stderr(&output)
    );
}

#[test]
fn restore_rejects_bad_args_before_touching_state() {
    // The valid bare/`--all` forms run the live restore and are never
    // spawned here; every other shape must refuse at the parser.
    let cases: [&[&str]; 2] = [&["restore", "--bogus"], &["restore", "--all", "--all"]];
    for args in cases {
        let output = run(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "bad restore {args:?} must exit 2: {output:?}"
        );
        assert!(
            stderr(&output).contains("usage: omnitiler restore [--all]"),
            "stderr: {:?}",
            stderr(&output)
        );
    }
}
