//! `check`: is this folder a complete extraction (or stage)?
//!
//! Runs `ssx-assets`' own check — the marker, `content.tsv` and every indexed file's size — and prints what it found.
//! It is the cheap answer to "did the extraction finish, and did staging keep it whole?" before a multi-gigabyte
//! rebuild.

use std::path::PathBuf;

use anyhow::Result;

use crate::util;

pub struct Check {
    pub data: PathBuf,
}

impl Check {
    pub fn run(&self) -> Result<()> {
        let folder = ssx_assets::folder::check(&self.data);
        println!("{}: {}", self.data.display(), folder.state);
        match &folder.index {
            Some(index) => {
                let bytes: u64 = index.entries.values().map(|(size, _)| *size).sum();
                println!(
                    "  {} files, {} in the content index",
                    util::count(index.entries.len() as u64),
                    util::bytes(bytes)
                );
            }
            None => println!("  no usable content index"),
        }
        if !folder.state.is_complete() {
            anyhow::bail!("{} is not complete: {}", self.data.display(), folder.state);
        }
        Ok(())
    }
}
