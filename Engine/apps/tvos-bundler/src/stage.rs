//! `stage`: the extraction to the folder the app bundle takes.
//!
//! Layout under the stage root (the folder `xcode` gives to XcodeGen):
//! - `GameData/` — `big/`, `disc/`, `setup.json`, `content.tsv`, every path lower-cased. The game lower-cases every
//!   asset request, and the Apple TV's volume is case-sensitive, so this is what makes the bundle load on the device.
//!   `content.tsv` is rewritten to match and `setup.json`'s recorded index hash is updated, or the game would call its
//!   own index damaged (and the multiplayer/sim-id hashes that read it would fail).
//! - `fonts/` — the six shipped fonts and their manifest, beside the executable inside the `.app` (that is where
//!   `ssx-content/src/font/shipped.rs` looks first).
//! - `launch.json` — the game's arguments the app adds to its own (`--lang …`); the tvOS entry point appends the
//!   process's arguments after them, so `simctl launch -- …` still works.
//!
//! Files are hard-linked when the stage and the extraction are on one volume (instant, no second copy) and copied
//! otherwise. Re-running replaces the stage's files, so a changed extraction is picked up.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ssx_content::hash::{ContentHash, ContentIndex};

use crate::{paths, util};

pub struct Stage {
    pub data: PathBuf,
    pub out: PathBuf,
    pub lang: String,
    pub fonts: PathBuf,
}

impl Stage {
    pub fn run(&self) -> Result<()> {
        const LANGS: [&str; 6] = ["eng_us", "fre_fr", "ger_de", "spa_es", "ita_it", "jpn_jp"];
        if !LANGS.contains(&self.lang.as_str()) {
            bail!("unknown language {}: one of {}", self.lang, LANGS.join(", "));
        }
        let game = self.out.join("GameData");
        check_source(&self.data)?;
        fs::create_dir_all(&game).with_context(|| format!("creating {}", game.display()))?;
        let mut placed = Placed::default();
        for tree in ["big", "disc"] {
            let source = self.data.join(tree);
            if !source.is_dir() {
                bail!("{} is missing: {} is not a finished extraction", source.display(), self.data.display());
            }
            let entries = paths::walk(&source)?;
            println!("staging {} ({} files)", source.display(), util::count(entries.len() as u64));
            for entry in entries {
                let dest = game.join(tree).join(&entry.to);
                placed.place(&entry.from, &dest)?;
            }
        }

        // The content index, lower-cased and sorted again; its new BLAKE3 goes into the marker.
        let index_path = self.data.join(ssx_assets::folder::INDEX_FILE);
        let text = fs::read_to_string(&index_path).with_context(|| format!("reading {}", index_path.display()))?;
        let (lowered, files, bytes) = lower_index(&text)?;
        fs::write(game.join(ssx_assets::folder::INDEX_FILE), &lowered)
            .with_context(|| format!("writing {}", game.join("content.tsv").display()))?;

        let marker_path = self.data.join(ssx_assets::setup::MARKER);
        let marker_text =
            fs::read_to_string(&marker_path).with_context(|| format!("reading {}", marker_path.display()))?;
        let marker = rewrite_marker(&marker_text, files, bytes, ContentHash::of(lowered.as_bytes()))?;
        fs::write(game.join(ssx_assets::setup::MARKER), marker)
            .with_context(|| format!("writing {}", game.join("setup.json").display()))?;

        let fonts_out = self.out.join("fonts");
        let fonts = copy_tree(&self.fonts, &fonts_out)
            .with_context(|| format!("copying the fonts from {}", self.fonts.display()))?;
        if !fonts_out.join("fonts.toml").is_file() {
            bail!("{} has no fonts.toml: pass --fonts with Engine/assets/fonts", self.fonts.display());
        }

        let launch = serde_json::json!(["--lang", self.lang]);
        let mut launch = serde_json::to_vec_pretty(&launch)?;
        launch.push(b'\n');
        fs::write(self.out.join("launch.json"), launch)
            .with_context(|| format!("writing {}", self.out.join("launch.json").display()))?;

        println!(
            "staged {} files ({}) into {}; {} font files, launch.json (--lang {})",
            util::count(placed.files),
            util::bytes(placed.bytes + fs::metadata(game.join("content.tsv")).map_or(0, |m| m.len())),
            game.display(),
            util::count(fonts as u64),
            self.lang,
        );
        println!("next: tvos-bundler xcode --stage {} --config sim", self.out.display());
        Ok(())
    }
}

/// Counts what was placed and whether links or copies were needed.
#[derive(Default)]
struct Placed {
    files: u64,
    bytes: u64,
    copied: u64,
    linked: u64,
}

impl Placed {
    fn place(&mut self, from: &Path, to: &Path) -> Result<()> {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        // A re-run replaces: `hard_link` and `copy` both refuse an existing destination.
        if to.exists() {
            fs::remove_file(to).with_context(|| format!("removing the old {}", to.display()))?;
        }
        match fs::hard_link(from, to) {
            Ok(()) => self.linked += 1,
            Err(_) => {
                fs::copy(from, to).with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
                self.copied += 1;
            }
        }
        self.files += 1;
        self.bytes += fs::metadata(to).map_or(0, |m| m.len());
        if self.files.is_multiple_of(2500) {
            println!("  {} files, {}", util::count(self.files), util::bytes(self.bytes));
        }
        Ok(())
    }
}

/// Checks that `data` looks like an extraction before anything is written.
fn check_source(data: &Path) -> Result<()> {
    for needed in ["big", "disc", "setup.json", "content.tsv"] {
        if !data.join(needed).exists() {
            bail!(
                "{} has no {needed}: run `tvos-bundler extract --iso <path>` first (or point --data at an extraction)",
                data.display()
            );
        }
    }
    Ok(())
}

/// Lower-cases every path of a content index, refusing two names that would become one. Returns the canonical TSV, its
/// file count and its byte count.
fn lower_index(text: &str) -> Result<(String, u64, u64)> {
    let index = ContentIndex::from_tsv(text).map_err(|e| anyhow::anyhow!("content.tsv: {e}"))?;
    let mut lowered = ContentIndex::default();
    let mut origin: BTreeMap<String, String> = BTreeMap::new();
    let mut bytes = 0u64;
    for (path, (size, hash)) in index.entries {
        let to = path.to_lowercase();
        if let Some(other) = origin.insert(to.clone(), path.clone()) {
            bail!("{other} and {path} differ only by case: both become {to} on the Apple TV");
        }
        bytes = bytes.checked_add(size).context("content.tsv's sizes overflow")?;
        lowered.entries.insert(to, (size, hash));
    }
    let files = lowered.entries.len() as u64;
    Ok((lowered.to_tsv(), files, bytes))
}

/// Rewrites the marker's recorded index hash so `folder::check` still calls the staged folder complete.
fn rewrite_marker(text: &str, files: u64, bytes: u64, blake3: ContentHash) -> Result<Vec<u8>> {
    let mut marker: serde_json::Value = serde_json::from_str(text).context("setup.json is not JSON")?;
    let recorded =
        marker.get_mut("content_index").context("setup.json has no content_index: the extraction did not finish")?;
    recorded["files"] = serde_json::json!(files);
    recorded["bytes"] = serde_json::json!(bytes);
    recorded["blake3"] = serde_json::json!(blake3.to_string());
    Ok(serde_json::to_string_pretty(&marker)?.into_bytes())
}

/// Copies a folder's files (no symlinks; the fonts folder has none).
fn copy_tree(from: &Path, to: &Path) -> Result<usize> {
    let mut count = 0;
    let mut names: Vec<_> = fs::read_dir(from)?.collect::<std::io::Result<Vec<_>>>()?;
    names.sort_by_key(|e| e.file_name());
    for entry in names {
        let source = entry.path();
        let dest = to.join(entry.file_name());
        let meta = entry.metadata()?;
        if meta.is_dir() {
            fs::create_dir_all(&dest)?;
            count += copy_tree(&source, &dest)?;
        } else if meta.is_file() {
            fs::create_dir_all(to)?;
            fs::copy(&source, &dest).with_context(|| format!("copying {} to {}", source.display(), dest.display()))?;
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(seed: &[u8]) -> String {
        ContentHash::of(seed).to_string()
    }

    fn fixture(root: &Path) -> Stage {
        let data = root.join("Extracted");
        let files = [
            ("big/Data0/Data/Xenon/GameExplorer/Alps0101", b"map".as_slice()),
            ("disc/Data/Common/FMV/Boot.VP6", b"movie".as_slice()),
        ];
        let mut index = ContentIndex::default();
        for (path, bytes) in files {
            let full = data.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, bytes).unwrap();
            index.entries.insert(path.to_string(), (bytes.len() as u64, ContentHash::of(bytes)));
        }
        fs::write(data.join("content.tsv"), index.to_tsv()).unwrap();
        let marker = serde_json::json!({
            "format": 2,
            "complete": true,
            "finished": { "data0": {}, "bootcache": {}, "memresident": {}, "cache0": {}, "cache1": {}, "cache3": {},
                          "cache4": {}, "cache5": {}, "cache6": {}, "cache7": {}, "cache8": {}, "audiobestream": {},
                          "feaudiocache": {}, "fecache": {} },
            "movies": {},
            "content_index": { "files": index.entries.len(), "bytes": 7, "blake3": hash(b"old") },
        });
        fs::write(data.join("setup.json"), serde_json::to_string_pretty(&marker).unwrap()).unwrap();
        let fonts = root.join("assets/fonts");
        fs::create_dir_all(&fonts).unwrap();
        fs::write(fonts.join("fonts.toml"), b"manifest").unwrap();
        fs::write(fonts.join("NotoSans-Regular.ttf"), b"font").unwrap();
        Stage { data, out: root.join("Stage"), lang: "eng_us".into(), fonts }
    }

    #[test]
    fn stages_a_lower_case_tree_with_a_matching_index() {
        let root = std::env::temp_dir().join(format!("tvos-bundler-stage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let stage = fixture(&root);
        stage.run().unwrap();
        let game = stage.out.join("GameData");
        assert!(game.join("big/data0/data/xenon/gameexplorer/alps0101").is_file());
        assert!(game.join("disc/data/common/fmv/boot.vp6").is_file());
        assert!(stage.out.join("fonts/fonts.toml").is_file());
        let launch: serde_json::Value =
            serde_json::from_slice(&fs::read(stage.out.join("launch.json")).unwrap()).unwrap();
        assert_eq!(launch, serde_json::json!(["--lang", "eng_us"]));

        // The index is the one the files are at, and the marker records its hash.
        let text = fs::read_to_string(game.join("content.tsv")).unwrap();
        assert!(text.contains("big/data0/data/xenon/gameexplorer/alps0101\t3\t"), "{text}");
        let marker: serde_json::Value = serde_json::from_slice(&fs::read(game.join("setup.json")).unwrap()).unwrap();
        assert_eq!(marker["content_index"]["blake3"], ContentHash::of(text.as_bytes()).to_string());
        assert_eq!(marker["content_index"]["files"], 2);
        let checked = ssx_assets::folder::state(&game);
        assert!(checked.is_complete(), "{checked}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_an_index_with_two_names_of_one_case() {
        let text = format!("path\tsize\tblake3\nbig/data0/A\t1\t{}\nbig/data0/a\t1\t{}\n", hash(b"x"), hash(b"y"));
        let err = lower_index(&text).unwrap_err().to_string();
        assert!(err.contains("differ only by case"), "{err}");
    }

    #[test]
    fn a_missing_extraction_says_what_to_run() {
        let root = std::env::temp_dir().join(format!("tvos-bundler-stage-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let stage = Stage {
            data: root.join("nothing"),
            out: root.join("Stage"),
            lang: "eng_us".into(),
            fonts: root.join("fonts"),
        };
        let err = stage.run().unwrap_err().to_string();
        assert!(err.contains("tvos-bundler extract --iso"), "{err}");
    }
}
