#![forbid(unsafe_code)]
use tiler_windows::lifecycle::{
    is_medium_rid, parse_restore_args, parse_run_args, stop_request_matches,
};

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn run_defaults_and_bounds() {
    let options = parse_run_args(&[]).expect("defaults");
    assert_eq!(options.seconds, 120);
    assert!(!options.trace);
    let options = parse_run_args(&strings(&["--seconds", "10", "--trace"])).expect("parsed");
    assert_eq!(options.seconds, 10);
    assert!(options.trace);
    assert!(parse_run_args(&strings(&["--seconds", "0"])).is_err());
    assert!(parse_run_args(&strings(&["--seconds", "601"])).is_err());
    assert!(parse_run_args(&strings(&["--bogus"])).is_err());
    assert!(parse_run_args(&strings(&["--seconds=10"])).is_err());
}

#[test]
fn restore_args_bare_and_all_only() {
    // Both forms validate to unit (semantically identical restores);
    // anything else refuses.
    assert!(parse_restore_args(&[]).is_ok());
    assert!(parse_restore_args(&strings(&["--all"])).is_ok());
    assert!(parse_restore_args(&strings(&["--all", "--all"])).is_err());
    assert!(parse_restore_args(&strings(&["--bogus"])).is_err());
    assert!(parse_restore_args(&strings(&["--all=true"])).is_err());
    assert!(parse_restore_args(&strings(&["extra"])).is_err());
}

#[test]
fn medium_range() {
    assert!(!is_medium_rid(8191));
    assert!(is_medium_rid(8192));
    assert!(is_medium_rid(8448));
    assert!(is_medium_rid(12287));
    assert!(!is_medium_rid(12288));
    assert!(!is_medium_rid(16384));
}

#[test]
fn stop_request_matching() {
    assert!(stop_request_matches("000000000000abcd", "000000000000abcd"));
    assert!(stop_request_matches(
        "000000000000abcd\n",
        "000000000000abcd"
    ));
    assert!(!stop_request_matches(
        "ffffffffffffffff",
        "000000000000abcd"
    ));
    assert!(!stop_request_matches("", "000000000000abcd"));
    assert!(!stop_request_matches("000000000000abcd", ""));
}
