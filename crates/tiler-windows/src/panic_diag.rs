#![forbid(unsafe_code)]
//! Sanitized panic-record helpers (observability only).
//!
//! The production panic hook is the shared `tiler-log` guard installed by
//! the owner-log bundle; this module keeps the Windows owner's closed-
//! vocabulary redaction helpers: thread role, Rust source file basename
//! (never a full source/machine path), line/column, and payload *type*
//! only (never the panic message, user data, error string, or OS info).

use std::any::Any;

/// Closed thread-role vocabulary for the panic record. Derived from the
/// current thread name without logging the name itself.
#[must_use]
pub fn classify_thread_role(name: Option<&str>) -> &'static str {
    match name {
        Some("main") => "owner",
        Some(name) if name.contains("render") => "renderer",
        _ => "other",
    }
}

/// Closed payload-type vocabulary: whether the panic payload was a `&str`,
/// a `String`, or anything else. The payload value is never read.
#[must_use]
pub fn classify_payload_type(payload: &(dyn Any + Send)) -> &'static str {
    if payload.is::<&str>() {
        "str"
    } else if payload.is::<String>() {
        "string"
    } else {
        "other"
    }
}

/// Basename of a Rust source path: the text after the last `/` or `\`.
/// Never returns a directory, machine path, or user name. Empty input maps
/// to `"unknown"`.
#[must_use]
pub fn file_basename(path: &str) -> &str {
    let tail = path.rsplit(['/', '\\']).next().unwrap_or("");
    if tail.is_empty() { "unknown" } else { tail }
}

/// One sanitized panic record. Only closed-vocabulary strings plus numeric
/// line/column: no panic message, no paths, no thread names or ids, no
/// window handles, no user data.
#[must_use]
pub fn panic_event(
    thread_role: &str,
    file: &str,
    line: Option<u32>,
    column: Option<u32>,
    payload_type: &str,
) -> serde_json::Value {
    serde_json::json!({
        "event": "panic",
        "component": "owner",
        "thread_role": thread_role,
        "file": file,
        "line": line,
        "column": column,
        "payload_type": payload_type,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_role_vocabulary_is_closed() {
        assert_eq!(classify_thread_role(Some("main")), "owner");
        assert_eq!(classify_thread_role(Some("omnitiler-render")), "renderer");
        assert_eq!(classify_thread_role(Some("omntiler-pager-icons")), "other");
        assert_eq!(classify_thread_role(Some("worker-1")), "other");
        assert_eq!(classify_thread_role(None), "other");
    }

    #[test]
    fn payload_type_never_carries_the_message() {
        let short: &(dyn Any + Send) = &"secret-message";
        let owned: &(dyn Any + Send) = &String::from("secret-message");
        let other: &(dyn Any + Send) = &42u32;
        assert_eq!(classify_payload_type(short), "str");
        assert_eq!(classify_payload_type(owned), "string");
        assert_eq!(classify_payload_type(other), "other");
    }

    #[test]
    fn basename_strips_directories_and_never_empties() {
        assert_eq!(file_basename("src/panic_diag.rs"), "panic_diag.rs");
        assert_eq!(
            file_basename("C:\\Users\\someone\\repo\\src\\lifecycle.rs"),
            "lifecycle.rs"
        );
        assert_eq!(file_basename("lifecycle.rs"), "lifecycle.rs");
        assert_eq!(file_basename(""), "unknown");
    }

    #[test]
    fn panic_event_shape_carries_no_identity_or_paths() {
        let event = panic_event("renderer", "lifecycle.rs", Some(10), Some(4), "string");
        assert_eq!(event["event"], "panic");
        assert_eq!(event["component"], "owner");
        assert_eq!(event["thread_role"], "renderer");
        assert_eq!(event["file"], "lifecycle.rs");
        assert_eq!(event["line"], 10);
        assert_eq!(event["column"], 4);
        assert_eq!(event["payload_type"], "string");
        let text = serde_json::to_string(&event).expect("event serializes");
        assert!(!text.contains("C:\\"), "no machine path: {text}");
        assert!(!text.contains("secret"), "no payload content: {text}");
    }
}
