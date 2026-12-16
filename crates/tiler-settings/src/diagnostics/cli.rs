//! Command-line contract shared by the host diagnostics collectors.

use std::fmt;
use std::path::{Path, PathBuf};

use super::ExportReport;

pub struct Options {
    pub out: Option<PathBuf>,
    pub redact_apps: bool,
    pub no_journal: bool,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut out = None;
        let mut redact_apps = false;
        let mut no_journal = false;
        let mut arguments = args.iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--out" if out.is_none() => {
                    let Some(value) = arguments.next() else {
                        return Err("--out requires a path".to_owned());
                    };
                    if value.is_empty() {
                        return Err("--out requires a non-empty path".to_owned());
                    }
                    out = Some(PathBuf::from(value));
                }
                "--out" => return Err("--out may appear only once".to_owned()),
                "--redact-apps" if !redact_apps => redact_apps = true,
                "--redact-apps" => return Err("--redact-apps may appear only once".to_owned()),
                "--no-journal" if !no_journal => no_journal = true,
                "--no-journal" => return Err("--no-journal may appear only once".to_owned()),
                _ => {
                    return Err(format!(
                        "diagnostics accepts only --out <path>, --redact-apps, and --no-journal (got {argument})"
                    ));
                }
            }
        }
        Ok(Self {
            out,
            redact_apps,
            no_journal,
        })
    }
}

pub fn destination(out: Option<&Path>, archive_name: &str) -> Result<PathBuf, String> {
    let Some(path) = out else {
        return std::env::current_dir()
            .map(|current| current.join(archive_name))
            .map_err(|error| format!("cannot resolve current directory: {error}"));
    };
    if path.is_dir() {
        return Ok(path.join(archive_name));
    }
    // Inspect the path losslessly. Windows treats both slash forms as separators.
    if path
        .as_os_str()
        .as_encoded_bytes()
        .last()
        .is_some_and(|byte| *byte == b'/' || (cfg!(windows) && *byte == b'\\'))
    {
        return Err(format!(
            "--out path `{}` ends with a directory separator but is not an existing directory",
            path.display()
        ));
    }
    Ok(path.to_path_buf())
}

/// Formats the result of a successful local export without copying the manifest.
pub struct Report<'a>(pub &'a ExportReport);

impl fmt::Display for Report<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let report = self.0;
        writeln!(out, "Saved diagnostics to {}", report.path.display())?;
        writeln!(out, "Archive size: {} bytes", report.bytes)?;
        writeln!(out, "Archive SHA-256: {}", report.sha256)?;
        write!(out, "Included files ({}):", report.files.len())?;
        for file in &report.files {
            write!(
                out,
                "\n  {} ({} bytes, sha256 {})",
                file.path, file.bytes, file.sha256
            )?;
        }
        Ok(())
    }
}
