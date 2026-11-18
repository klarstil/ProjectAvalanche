//! `extract`: the ISO to `Extracted/`.
//!
//! Calls `ssx_assets::setup::run` — the launcher's own extraction, in-process, no egui — with a terminal progress line.
//! Ctrl-C sets the same cancel flag the launcher sets, so an interrupted run leaves a resumable folder: the next run
//! keeps what is byte-identical and replaces what is damaged (that is `run`'s own behaviour).

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::util;

pub struct Extract {
    pub iso: PathBuf,
    pub out: PathBuf,
}

impl Extract {
    pub fn run(&self) -> Result<()> {
        if !self.iso.is_file() {
            anyhow::bail!(
                "{} is not a file: point --iso at the SSX (2012) Xbox 360 ISO (a .iso disc image)",
                self.iso.display()
            );
        }
        let cancel = install_cancel();
        println!("extracting {} into {}", self.iso.display(), self.out.display());
        println!("(Ctrl-C stops after the current chunk; running it again keeps what is already right)");
        let started = Instant::now();
        let mut last = Instant::now() - Duration::from_secs(1);
        let terminal = std::io::stdout().is_terminal();
        let summary = ssx_assets::setup::run(&self.iso, &self.out, cancel, &mut |p| {
            if last.elapsed() < Duration::from_millis(150) {
                return;
            }
            last = Instant::now();
            let line = progress_line(p, started);
            if terminal {
                print!("\r{line}\x1b[K");
                let _ = std::io::stdout().flush();
            } else {
                println!("{line}");
            }
        });
        if terminal {
            println!();
        }
        let summary = match summary {
            Ok(summary) => summary,
            Err(e) if e.is::<ssx_assets::setup::Cancelled>() => {
                anyhow::bail!("extraction cancelled; {} keeps what it finished", self.out.display())
            }
            Err(e) => return Err(e).context(format!("extracting {} into {}", self.iso.display(), self.out.display())),
        };
        println!(
            "extracted {} files, {} written ({} kept, {} replaced); movies {} written, {} kept; {} files in the content \
             index; took {}",
            util::count((summary.members_written + summary.members_kept + summary.members_replaced) as u64),
            util::bytes(summary.bytes_written),
            util::count(summary.members_kept as u64),
            util::count(summary.members_replaced as u64),
            util::count(summary.movies_written as u64),
            util::count(summary.movies_kept as u64),
            util::count(summary.content_files as u64),
            duration(started.elapsed()),
        );
        if !summary.failures.is_empty() {
            println!(
                "warning: {} members of the disc are truncated or damaged (the disc's own fault); the game tolerates \
                 them, but a re-extraction will try them again",
                summary.failures.len()
            );
            for name in summary.failures.iter().take(5) {
                println!("  {name}");
            }
            if summary.failures.len() > 5 {
                println!("  … and {} more", summary.failures.len() - 5);
            }
        }
        Ok(())
    }
}

fn progress_line(p: &ssx_assets::setup::Progress, started: Instant) -> String {
    let percent = if p.bytes_total == 0 { 0.0 } else { 100.0 * p.bytes_done as f64 / p.bytes_total as f64 };
    let elapsed = started.elapsed().as_secs_f64();
    let rate = if elapsed > 0.0 { p.bytes_done as f64 / elapsed } else { 0.0 };
    format!(
        "[{}/{}] {} · {}/{} files · {}/{} · {percent:.0}% · {}/s",
        p.archive_index + 1,
        p.archive_count,
        p.archive,
        util::count(p.files_done as u64),
        util::count(p.files_total as u64),
        util::bytes(p.bytes_done),
        util::bytes(p.bytes_total),
        util::bytes(rate as u64),
    )
}

fn duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 { format!("{}m {:02}s", secs / 60, secs % 60) } else { format!("{secs}s") }
}

/// The cancel flag `setup::run` polls; Ctrl-C flips it.
#[cfg(unix)]
static CANCELLED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_sigint(_: libc::c_int) {
    CANCELLED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_cancel() -> &'static AtomicBool {
    // A plain handler, not a closure: `setup::run` only reads the flag, and the default Ctrl-C behaviour (a second
    // press, or a process killed while a write is in flight) is not wanted mid-extraction.
    unsafe {
        libc::signal(libc::SIGINT, on_sigint as *const () as libc::sighandler_t);
    }
    &CANCELLED
}

#[cfg(not(unix))]
static CANCELLED: AtomicBool = AtomicBool::new(false);

#[cfg(not(unix))]
fn install_cancel() -> &'static AtomicBool {
    // The bundler is a macOS tool; elsewhere this keeps the crate compiling and the extraction running to the end.
    &CANCELLED
}
