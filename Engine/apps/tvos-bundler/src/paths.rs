//! The staging paths.
//!
//! The game lower-cases every asset request before it joins it onto the data folder (`ssx-ui/src/assets/fs.rs`,
//! `normalise`), while extraction keeps the disc's own case (`ssx-assets/src/disc/setup.rs`, `safe_relative`). On a
//! case-insensitive volume (macOS, the Simulator) the two meet anyway; on the Apple TV's case-sensitive APFS they only
//! meet when the staged tree is lower-case too. So staging lower-cases every path and refuses a tree in which two disc
//! names would become the same file (which the disc's own content index already rules out for files, but not for
//! folders).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// One file of the source tree and where it goes in the stage, relative to the stage root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Lower-cases one path component. Non-UTF-8 names are kept as they are: the game can never request them, so they are
/// copied faithfully rather than refused.
pub fn lower_component(name: &OsStr) -> std::ffi::OsString {
    match name.to_str() {
        Some(s) => s.to_lowercase().into(),
        None => name.to_os_string(),
    }
}

/// The lower-cased form of a relative path.
pub fn lower_relative(rel: &Path) -> PathBuf {
    rel.components().map(|c| lower_component(c.as_os_str())).collect()
}

/// What a lower-cased path is: a folder or a file. Used to catch a file that becomes a folder's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
}

/// Walks `root` and returns every file under it with its lower-cased destination, sorted by destination so two runs
/// produce the same order (and the same error).
///
/// Fails when two names differ only by case, or when one name is a file and another a folder of the same lower-cased
/// name: both would silently overwrite or shadow each other on the device.
pub fn walk(root: &Path) -> Result<Vec<Entry>> {
    let mut seen: BTreeMap<PathBuf, (PathBuf, Kind)> = BTreeMap::new();
    let mut out = Vec::new();
    visit(root, Path::new(""), &mut seen, &mut out)?;
    Ok(out)
}

/// Records one path of the walk and refuses a collision: two files of one lower-cased name, or a file where a folder of
/// the same name lands. Two folders of one name merge (harmless; their files are checked on their own).
fn record(seen: &mut BTreeMap<PathBuf, (PathBuf, Kind)>, original: &Path, lowered: PathBuf, kind: Kind) -> Result<()> {
    match seen.get(&lowered) {
        Some((_, other_kind)) if *other_kind == Kind::Dir && kind == Kind::Dir => Ok(()),
        Some((other, other_kind)) if *other_kind != kind => bail!(
            "{} is a {} and {} is a {}: after lower-casing both are {}",
            other.display(),
            if *other_kind == Kind::Dir { "folder" } else { "file" },
            original.display(),
            if kind == Kind::Dir { "folder" } else { "file" },
            lowered.display()
        ),
        Some((other, _)) => bail!(
            "{} and {} differ only by case: both become {} on the Apple TV's case-sensitive volume",
            other.display(),
            original.display(),
            lowered.display()
        ),
        None => {
            seen.insert(lowered, (original.to_path_buf(), kind));
            Ok(())
        }
    }
}

fn visit(root: &Path, rel: &Path, seen: &mut BTreeMap<PathBuf, (PathBuf, Kind)>, out: &mut Vec<Entry>) -> Result<()> {
    let dir = root.join(rel);
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(|| format!("reading {}", dir.display()))?;
    names.sort_by_key(|e| e.file_name());
    for entry in names {
        let name = entry.file_name();
        let child = rel.join(&name);
        let lowered = lower_relative(&child);
        let meta = entry.metadata().with_context(|| format!("reading {}", entry.path().display()))?;
        let kind = if meta.is_dir() {
            Kind::Dir
        } else if meta.is_file() {
            Kind::File
        } else {
            bail!(
                "{} is neither a file nor a folder (a link?); the stage takes plain files only",
                entry.path().display()
            );
        };
        record(seen, &child, lowered.clone(), kind)?;
        if kind == Kind::Dir {
            visit(root, &child, seen, out)?;
        } else {
            out.push(Entry { from: root.join(&child), to: lowered });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, files: &[&str]) {
        for f in files {
            let path = root.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, f.as_bytes()).unwrap();
        }
    }

    #[test]
    fn lower_cases_every_component() {
        assert_eq!(
            lower_relative(Path::new("big/Cache1/Data/Xenon/AttribDb")),
            PathBuf::from("big/cache1/data/xenon/attribdb")
        );
    }

    #[test]
    fn walks_and_lowers() {
        let root = std::env::temp_dir().join(format!("tvos-bundler-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        tree(&root, &["big/Data0/Data/Xenon/GameExplorer/Alps0101", "disc/Data/Common/FMV/Boot.VP6"]);
        let entries = walk(&root).unwrap();
        let got: Vec<_> = entries.iter().map(|e| e.to.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(got, ["big/data0/data/xenon/gameexplorer/alps0101", "disc/data/common/fmv/boot.vp6"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    // The collision checks are tested on the walk's bookkeeping, not on a real tree: macOS's own volume is
    // case-insensitive, so the two names of a collision cannot exist side by side here (they could in an extraction made
    // on Linux, or on a case-sensitive APFS volume).
    #[test]
    fn refuses_names_that_differ_only_by_case() {
        let mut seen = BTreeMap::new();
        record(&mut seen, Path::new("a/File.bin"), PathBuf::from("a/file.bin"), Kind::File).unwrap();
        let err = record(&mut seen, Path::new("a/file.bin"), PathBuf::from("a/file.bin"), Kind::File)
            .unwrap_err()
            .to_string();
        assert!(err.contains("differ only by case"), "{err}");
    }

    #[test]
    fn refuses_a_file_where_a_folder_lands() {
        let mut seen = BTreeMap::new();
        record(&mut seen, Path::new("A"), PathBuf::from("a"), Kind::Dir).unwrap();
        let err = record(&mut seen, Path::new("a"), PathBuf::from("a"), Kind::File).unwrap_err().to_string();
        assert!(err.contains("is a folder") && err.contains("is a file"), "{err}");
    }

    #[test]
    fn folders_of_one_case_merge() {
        let mut seen = BTreeMap::new();
        record(&mut seen, Path::new("Data"), PathBuf::from("data"), Kind::Dir).unwrap();
        record(&mut seen, Path::new("data"), PathBuf::from("data"), Kind::Dir).unwrap();
    }
}
