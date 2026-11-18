//! Running the outside tools: `cargo`, `xcodegen`, `xcodebuild`, `xcrun simctl`.
//!
//! Every call prints its command line first, so the log of a bundle run says exactly what ran; a failing call's error
//! carries the tool's own stderr.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, Result, bail};

/// Builds the command line for the log, quoting an argument that has a space.
pub fn display(program: &OsStr, args: &[OsString]) -> String {
    let mut line = program.to_string_lossy().into_owned();
    for arg in args {
        let text = arg.to_string_lossy();
        line.push(' ');
        if text.contains(' ') || text.is_empty() {
            line.push('\'');
            line.push_str(&text);
            line.push('\'');
        } else {
            line.push_str(&text);
        }
    }
    line
}

fn command(program: &OsStr, args: &[OsString], cwd: Option<&Path>) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd
}

/// Runs a tool to completion, its output going to our own stdout/stderr.
pub fn run(program: impl AsRef<OsStr>, args: &[OsString], cwd: Option<&Path>) -> Result<()> {
    let program = program.as_ref();
    println!("$ {}", display(program, args));
    let status =
        command(program, args, cwd).status().with_context(|| format!("starting {}", program.to_string_lossy()))?;
    if !status.success() {
        bail!("{} failed ({status})", program.to_string_lossy());
    }
    Ok(())
}

/// Runs a tool and captures its output; the error carries stderr when it fails.
pub fn capture(program: impl AsRef<OsStr>, args: &[OsString], cwd: Option<&Path>) -> Result<Output> {
    let program = program.as_ref();
    let output =
        command(program, args, cwd).output().with_context(|| format!("starting {}", program.to_string_lossy()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("{} failed ({})\n{}", display(program, args), output.status, stderr.trim());
    }
    Ok(output)
}

/// The path of a tool on `PATH`, or an error that says what to install.
pub fn which(program: &str, install: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!("{program} is not on PATH; {install}");
}

/// `cargo`, respecting `$CARGO` when a tool (or the test harness) sets it.
pub fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"))
}
