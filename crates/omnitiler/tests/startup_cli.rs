//! Child-process checks for planner-service CLI failures.
//!
//! Planner startup detail belongs in `broker.log`; stderr must stay a fixed
//! generic line that cannot echo arguments, paths, bus names, or zbus detail.

use std::process::Command;

#[test]
fn planner_service_failure_stderr_is_generic_and_sanitized() {
    let output = Command::new(env!("CARGO_BIN_EXE_omnitiler"))
        .args(["planner-service", "--host", "/home/tester/secret-profile"])
        .output()
        .expect("run the omnitiler binary");

    assert!(!output.status.success(), "invalid arguments must fail");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: planner service failed\n"
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("secret-profile"),
        "planner fatal stderr must never echo an argument"
    );
}
