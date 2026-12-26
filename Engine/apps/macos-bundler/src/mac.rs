//! `run`: launch the built macOS `.app`'s executable, optionally with a console log and a time budget.
//!
//! The executable is started directly (`Contents/MacOS/ProjectAvalanche`) so stdout/stderr reach the terminal or the
//! console log; the process is still inside the bundle, so `NSBundle.mainBundle()` and the resources resolve normally.
//! With `--seconds` the output is captured to `<out>/console.log` (default `<game data>/demos/macos/<timestamp>`) and
//! the app is stopped at the budget, matching the tvOS demo harness's evidence folder.

use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::util;
use crate::xcode::APP_NAME;

pub struct Run {
    pub app: PathBuf,
    pub seconds: Option<u64>,
    pub out: Option<PathBuf>,
    pub game_data: PathBuf,
    pub env: Vec<String>,
    pub args: Vec<String>,
}

impl Run {
    pub fn run(&self) -> Result<()> {
        let exe = self.app.join(format!("Contents/MacOS/{APP_NAME}"));
        if !self.app.is_dir() {
            bail!("{} is not an .app folder: run `macos-bundler build` first or pass --app <path>", self.app.display());
        }
        if !exe.is_file() {
            bail!("{} is missing: is the app built?", exe.display());
        }
        let mut cmd = Command::new(&exe);
        cmd.args(&self.args);
        for entry in &self.env {
            let (key, value) = entry.split_once('=').with_context(|| format!("--env {entry}: expected K=V"))?;
            cmd.env(key, value);
        }

        let Some(seconds) = self.seconds else {
            println!("$ {}", exe.display());
            let status = cmd.status().with_context(|| format!("starting {}", exe.display()))?;
            if !status.success() {
                bail!("the app exited with {status}");
            }
            println!("run: the app exited cleanly");
            return Ok(());
        };

        let dir =
            self.out.clone().unwrap_or_else(|| self.game_data.join("demos").join("macos").join(util::timestamp()));
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let log_path = dir.join("console.log");
        let log = File::create(&log_path).with_context(|| format!("creating {}", log_path.display()))?;
        let err = log.try_clone().with_context(|| format!("cloning {}", log_path.display()))?;
        cmd.stdout(Stdio::from(log));
        cmd.stderr(Stdio::from(err));
        println!("$ {} (console log {})", exe.display(), log_path.display());
        let mut child = cmd.spawn().with_context(|| format!("starting {}", exe.display()))?;

        let started = Instant::now();
        while child.try_wait().context("waiting for the app")?.is_none() {
            if started.elapsed().as_secs() >= seconds {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let stopped_at_budget = child.try_wait().context("waiting for the app")?.is_none();
        if stopped_at_budget {
            println!("run: {seconds}s up; stopping the app");
            let _ = child.kill();
        }
        let status = child.wait().context("waiting for the app")?;

        let text = fs::read_to_string(&log_path).unwrap_or_default();
        if let Some(line) = text.lines().find(|line| line.contains("panicked")) {
            bail!("the app panicked: {line}\nfull console: {}", log_path.display());
        }
        if let Some(line) = text.lines().find(|line| line.starts_with("error: ")) {
            bail!("the app failed to start: {line}\nfull console: {}", log_path.display());
        }
        println!("run: console log {} ({} bytes)", log_path.display(), fs::metadata(&log_path).map_or(0, |m| m.len()));
        if stopped_at_budget {
            println!("run: the app ran for {}s and was stopped by the budget", started.elapsed().as_secs());
            return Ok(());
        }
        if !status.success() {
            bail!("the app exited with {status}\nfull console: {}", log_path.display());
        }
        println!("run: the app ran for {}s and exited cleanly", started.elapsed().as_secs());
        Ok(())
    }
}
