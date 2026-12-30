//! Child-process execution for the GNOME backend: the production
//! [`CommandRunner`] and the `gsettings monitor` spawner.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::host_backend::ExternalChange;

const GSETTINGS_TIMEOUT: Duration = Duration::from_secs(5);

/// One executed child process: exit state plus captured output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs one external command. Production uses `std::process`; tests inject a
/// scripted fake so the `gsettings` read/write sequences stay hermetic.
pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String>;

    /// Run with per-child environment overrides. The default ignores
    /// `env` (scripted fakes do not need a backend), so existing
    /// runners keep working; [`ProcessRunner`] forwards every pair to
    /// the child. Foreign-schema primitives use this to pin an
    /// isolated backend without mutating this process's environment.
    fn run_with_env(
        &self,
        program: &str,
        args: &[&str],
        env: &[(String, String)],
    ) -> Result<CommandOutput, String> {
        let _ = (program, args, env);
        self.run(program, args)
    }
}

pub(super) struct ProcessChild {
    child: Option<Child>,
}

impl ProcessChild {
    pub(super) fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ProcessChild {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Production runner: `std::process::Command` with a hard timeout so a wedged
/// `gsettings` (or an unreachable D-Bus session behind it) can never hang the
/// Settings window. Both output pipes are drained concurrently while the
/// child runs, so pipe-sized output cannot deadlock against the deadline;
/// the reader threads are detached and never joined, so a descendant
/// holding a pipe open cannot extend the wait past the deadline either.
pub struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        self.run_with_env(program, args, &[])
    }

    fn run_with_env(
        &self,
        program: &str,
        args: &[&str],
        env: &[(String, String)],
    ) -> Result<CommandOutput, String> {
        self.run_with_timeout(program, args, env, GSETTINGS_TIMEOUT)
    }
}

impl ProcessRunner {
    fn run_with_timeout(
        &self,
        program: &str,
        args: &[&str],
        env: &[(String, String)],
        timeout: Duration,
    ) -> Result<CommandOutput, String> {
        let mut command = Command::new(program);
        command.args(args);
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("could not start {program}: {error}"))?;
        let deadline = std::time::Instant::now() + timeout;
        let result = (|child: &mut Child| -> Result<CommandOutput, String> {
            let timed_out_did_not_exit = || format!("{program} timed out: did not exit in time");
            let timed_out_drain =
                |stream| format!("{program} timed out: exited but its {stream} did not finish");
            let (stdout_tx, stdout_rx) = channel();
            let (stderr_tx, stderr_rx) = channel();
            let mut stdout_pipe = child
                .stdout
                .take()
                .ok_or_else(|| format!("could not read {program} stdout"))?;
            let mut stderr_pipe = child
                .stderr
                .take()
                .ok_or_else(|| format!("could not read {program} stderr"))?;
            std::thread::Builder::new()
                .spawn(move || {
                    let mut bytes = Vec::new();
                    let _ = stdout_pipe.read_to_end(&mut bytes);
                    let _ = stdout_tx.send(bytes);
                })
                .map_err(|error| error.to_string())?;
            std::thread::Builder::new()
                .spawn(move || {
                    let mut bytes = Vec::new();
                    let _ = stderr_pipe.read_to_end(&mut bytes);
                    let _ = stderr_tx.send(bytes);
                })
                .map_err(|error| error.to_string())?;
            let drain =
                |receiver: &Receiver<Vec<u8>>| -> Option<String> {
                    let remaining = deadline.checked_duration_since(std::time::Instant::now())?;
                    let bytes = receiver.recv_timeout(remaining).ok()?;
                    Some(String::from_utf8(bytes).unwrap_or_else(|error| {
                        String::from_utf8_lossy(error.as_bytes()).into_owned()
                    }))
                };
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if std::time::Instant::now() >= deadline {
                            return Err(timed_out_did_not_exit());
                        }
                        let stdout = drain(&stdout_rx).ok_or_else(|| timed_out_drain("stdout"))?;
                        let stderr = drain(&stderr_rx).ok_or_else(|| timed_out_drain("stderr"))?;
                        return Ok(CommandOutput {
                            success: status.success(),
                            stdout,
                            stderr,
                        });
                    }
                    Ok(None) => {
                        if std::time::Instant::now() >= deadline {
                            return Err(timed_out_did_not_exit());
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
        })(&mut child);
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

/// Spawn `gsettings monitor` and forward authentic GLib monitor lines
/// (`<key>: <value>`, see `monitor_line_is_owned`) for owned keys to the
/// external-change channel. Production-only: hermetic tests never spawn a
/// real monitor against a host backend.
pub(super) fn spawn_gsettings_monitor(
    program: &str,
    args: &[String],
    owned: Vec<String>,
    tx: Sender<ExternalChange>,
    stop: Arc<AtomicBool>,
) -> Option<Mutex<Option<ProcessChild>>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut pending = String::new();
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                    while let Some(idx) = pending.find('\n') {
                        let line: String = pending.drain(..=idx).collect();
                        let line = line.trim_end();
                        if !stop.load(Ordering::Relaxed) && monitor_line_is_owned(line, &owned) {
                            let _ = tx.send(ExternalChange::SettingsChanged);
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });
    Some(Mutex::new(Some(ProcessChild { child: Some(child) })))
}

/// GLib's `gsettings monitor` (gsettings-tool.c) prints one
/// `<key>: <gvariant>` line per change -- there is no `changed:` prefix
/// (that spelling belongs to `Gio.Settings` signal names). A line counts
/// only when the key before the first colon is an owned key.
pub(super) fn monitor_line_is_owned(line: &str, owned: &[String]) -> bool {
    let Some((key, rest)) = line.split_once(':') else {
        return false;
    };
    rest.starts_with(' ') && owned.iter().any(|owned| owned == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_TIMEOUT: Duration = Duration::from_millis(200);

    #[test]
    fn child_that_does_not_exit_reports_did_not_exit() {
        let error = ProcessRunner
            .run_with_timeout("sh", &["-c", "exec sleep 2"], &[], TEST_TIMEOUT)
            .expect_err("a child that stays alive past the deadline must time out");
        assert_eq!(error, "sh timed out: did not exit in time");
    }

    #[test]
    fn immediate_exit_at_expired_deadline_reports_exit_timeout() {
        let error = ProcessRunner
            .run_with_timeout("sh", &["-c", "exit 0"], &[], Duration::ZERO)
            .expect_err("a child with no time to exit must time out");
        assert_eq!(error, "sh timed out: did not exit in time");
    }

    #[test]
    fn exited_child_with_undrained_output_reports_drain_timeout() {
        let error = ProcessRunner
            .run_with_timeout(
                "sh",
                &["-c", "sleep 5 2>/dev/null & exit 0"],
                &[],
                Duration::from_secs(2),
            )
            .expect_err("a descendant holding stdout open must time out the drain");
        assert!(error.contains("timed out"), "unexpected: {error}");
        assert!(
            error.contains("exited but its stdout did not finish"),
            "unexpected: {error}"
        );
        assert!(!error.contains("did not exit"), "unexpected: {error}");
    }
}
