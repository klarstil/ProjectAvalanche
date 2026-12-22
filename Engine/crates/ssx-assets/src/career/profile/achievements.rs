use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use ssx_formats::attrib::fnv1;

pub const FORMAT: i64 = 1;
pub const MAX_FILE_BYTES: u64 = 64 << 10;

const EMBEDDED: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/achievements.toml"));

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AchievementText {
    pub id: u32,
    pub name: String,
    pub flag: Option<String>,
    pub title: String,
    pub description: String,
    pub icon: Option<String>,
    pub points: u16,
    pub dlc: bool,
    /// The Game Center achievement identifier (`game_center` in the catalogue); none means the numeric id.
    pub game_center: Option<String>,
}

impl AchievementText {
    pub fn game_center_identifier(&self) -> String {
        self.game_center.clone().unwrap_or_else(|| self.id.to_string())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Catalogue {
    entries: Vec<AchievementText>,
    by_id: BTreeMap<u32, usize>,
    by_name: HashMap<u32, usize>,
    by_flag: HashMap<u32, usize>,
}

#[derive(Deserialize)]
struct CatalogueFile {
    format: i64,
    #[serde(default)]
    achievements: Vec<EntryFile>,
}

#[derive(Deserialize)]
struct EntryFile {
    id: u32,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    flag: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    points: u16,
    #[serde(default)]
    dlc: bool,
    #[serde(default)]
    game_center: Option<String>,
}

impl Catalogue {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: CatalogueFile = toml::from_str(text).map_err(|e| e.message().to_string())?;
        if file.format != FORMAT {
            return Err(format!("format {} (this build reads {FORMAT})", file.format));
        }
        let mut c = Catalogue::default();
        for e in file.achievements {
            let names: Vec<String> = e.name.into_iter().chain(e.aliases).filter(|n| !n.is_empty()).collect();
            let flag = e.flag.filter(|f| !f.is_empty());
            let trigger = names.first().cloned().or_else(|| flag.clone());
            if e.id == 0 || trigger.is_none() {
                return Err(format!("achievement {} needs an id and a name or flag", e.id));
            }
            if c.by_id.contains_key(&e.id) {
                return Err(format!("achievement id {} is listed twice", e.id));
            }
            let name = trigger.expect("a trigger");
            let title = if e.title.is_empty() { name.clone() } else { e.title };
            let at = c.entries.len();
            for n in &names {
                let h = fnv1(n.as_bytes());
                if c.by_name.insert(h, at).is_some() {
                    return Err(format!("award name {n:?} is listed twice"));
                }
            }
            if let Some(f) = &flag {
                let h = fnv1(f.as_bytes());
                if c.by_flag.insert(h, at).is_some() {
                    return Err(format!("permanent flag {f:?} is listed twice"));
                }
            }
            c.by_id.insert(e.id, at);
            c.entries.push(AchievementText {
                id: e.id,
                name,
                flag,
                title,
                description: e.description,
                icon: e.icon.filter(|i| !i.is_empty()),
                points: e.points,
                dlc: e.dlc,
                game_center: e.game_center.filter(|g| !g.is_empty()),
            });
        }
        Ok(c)
    }

    pub fn entries(&self) -> &[AchievementText] {
        &self.entries
    }

    pub fn by_id(&self, id: u32) -> Option<&AchievementText> {
        self.by_id.get(&id).map(|&i| &self.entries[i])
    }

    pub fn by_name(&self, name: &str) -> Option<&AchievementText> {
        self.by_name_hash(fnv1(name.as_bytes()))
    }

    pub fn by_name_hash(&self, hash: u32) -> Option<&AchievementText> {
        self.by_name.get(&hash).map(|&i| &self.entries[i])
    }

    pub fn by_flag(&self, flag: &str) -> Option<&AchievementText> {
        self.by_flag_hash(fnv1(flag.as_bytes()))
    }

    pub fn by_flag_hash(&self, hash: u32) -> Option<&AchievementText> {
        self.by_flag.get(&hash).map(|&i| &self.entries[i])
    }
}

static CATALOGUE: OnceLock<Catalogue> = OnceLock::new();

pub fn catalogue() -> &'static Catalogue {
    CATALOGUE.get_or_init(|| match Catalogue::parse(EMBEDDED) {
        Ok(c) => c,
        Err(e) => {
            ssx_core::eprintln!("achievements: the catalogue is not read: {e}");
            Catalogue::default()
        }
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Achievements {
    pub unlocked: BTreeSet<u32>,
}

#[derive(Deserialize, Serialize)]
struct StoreFile {
    format: i64,
    #[serde(default)]
    unlocked: Vec<u32>,
}

impl Achievements {
    pub fn unlock(&mut self, id: u32) -> bool {
        self.unlocked.insert(id)
    }

    pub fn contains(&self, id: u32) -> bool {
        self.unlocked.contains(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.unlocked.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.unlocked.iter().copied()
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|e| format!("not UTF-8: {e}"))?;
        let file: StoreFile = toml::from_str(text).map_err(|e| e.message().to_string())?;
        if file.format != FORMAT {
            return Err(format!("format {} (this build reads {FORMAT})", file.format));
        }
        let mut unlocked = BTreeSet::new();
        for id in file.unlocked {
            if id == 0 {
                return Err("achievement id 0".to_string());
            }
            unlocked.insert(id);
        }
        Ok(Achievements { unlocked })
    }

    pub fn write(&self) -> String {
        let file = StoreFile { format: FORMAT, unlocked: self.unlocked.iter().copied().collect() };
        format!(
            "# Project Avalanche: the achievements unlocked in this profile\n{}",
            toml::to_string(&file).unwrap_or_default()
        )
    }

    pub fn read_file(path: &Path) -> Result<Option<Self>, String> {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if !meta.is_file() {
            return Err(format!("{}: not a regular file", path.display()));
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(format!("{}: {} bytes; at most {MAX_FILE_BYTES}", path.display(), meta.len()));
        }
        let mut bytes = Vec::new();
        let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        std::io::Read::read_to_end(&mut std::io::Read::take(f, MAX_FILE_BYTES + 1), &mut bytes)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Achievements::parse(&bytes).map(Some).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn write_file(&self, path: &Path) -> Result<(), String> {
        ssx_files::replace(path, self.write().as_bytes(), &ssx_files::Options::new())
            .map_err(|e| format!("{}: {}", path.display(), e.io()))
    }
}

pub fn achievements_path(save: &Path) -> PathBuf {
    let mut name = save.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".achievements.toml");
    save.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::career::Profile;

    #[test]
    fn the_embedded_catalogue_reads_every_base_and_dlc_entry() {
        let c = Catalogue::parse(EMBEDDED).expect("the embedded catalogue");
        assert_eq!(c.entries().len(), 56, "50 base and 6 DLC achievements");
        assert_eq!(c.by_id(1).map(|a| a.name.as_str()), Some("ThisGearIsBronze"));
        assert_eq!(c.by_id(1).map(AchievementText::game_center_identifier), Some("1".to_string()));
        assert_eq!(c.by_name("ThisGearIsBronze").map(|a| a.id), Some(1));
        assert_eq!(c.by_name("INeedABoost").map(|a| a.id), Some(50));
        assert_eq!(c.by_name("NoSuchAchievement"), None);
        assert_eq!(c.by_flag("DLC_Feeling_Loopy").map(|a| a.id), Some(51));
        assert_eq!(c.by_flag("DLC_Tricky_Enough").map(|a| a.id), Some(58));
        assert_eq!(c.by_flag("DLC_Kick_The_Can"), None, "55 is commented out in the game's script");
        assert!(c.by_id(51).is_some_and(|a| a.dlc && a.title == "Feeling Loopy"));
        assert_eq!(c.by_id(51).map(|a| a.flag.as_deref()), Some(Some("DLC_Feeling_Loopy")));
    }

    #[test]
    fn the_catalogue_refuses_duplicates_and_unknown_formats() {
        let dup_id = r#"
format = 1
[[achievements]]
id = 1
name = "One"
[[achievements]]
id = 1
name = "Two"
"#;
        assert!(Catalogue::parse(dup_id).unwrap_err().contains("listed twice"));
        let dup_name = r#"
format = 1
[[achievements]]
id = 1
name = "Same"
[[achievements]]
id = 2
aliases = ["Same"]
"#;
        assert!(Catalogue::parse(dup_name).unwrap_err().contains("listed twice"));
        let format = r#"
format = 9
[[achievements]]
id = 1
name = "One"
"#;
        assert!(Catalogue::parse(format).unwrap_err().contains("format 9"));
        let bare = r#"
format = 1
[[achievements]]
id = 3
"#;
        assert!(Catalogue::parse(bare).unwrap_err().contains("needs an id and a name or flag"));
        let aliases = r#"
format = 1
[[achievements]]
id = 3
name = "One"
aliases = ["AlsoOne"]
flag = "Flag_One"
title = "Title One"
"#;
        let c = Catalogue::parse(aliases).unwrap();
        assert_eq!(c.by_name("AlsoOne").map(|a| a.id), Some(3));
        assert_eq!(c.by_flag("Flag_One").map(|a| a.id), Some(3));
        assert_eq!(c.by_id(3).map(|a| a.title.as_str()), Some("Title One"));
    }

    #[test]
    fn the_store_round_trips_and_refuses_bad_files() {
        let mut a = Achievements::default();
        assert!(a.unlock(50));
        assert!(!a.unlock(50));
        assert!(a.unlock(51));
        let text = a.write();
        assert_eq!(Achievements::parse(text.as_bytes()).unwrap(), a);
        assert_eq!(Achievements::parse(b"format = 2\nunlocked = [1]\n").unwrap_err(), "format 2 (this build reads 1)");
        assert!(Achievements::parse(b"format = 1\nunlocked = [0]\n").is_err());
    }

    #[test]
    fn the_profile_awards_each_achievement_once_by_name_id_and_flag() {
        let mut p = Profile::new();
        let a = p.award_achievement_name("TeamSSX").expect("the base achievement");
        assert_eq!((a.id, a.title.as_str()), (22, "TeamSSX"));
        assert!(p.award_achievement_name("TeamSSX").is_none(), "awarded once");
        assert!(p.award_achievement_name("NoSuchAchievement").is_none());
        let b = p.award_achievement_id(50).expect("by id");
        assert_eq!(b.name, "INeedABoost");
        assert!(p.award_achievement_id(50).is_none());
        assert!(p.sync_flag_achievements().is_empty(), "no DLC flag yet");
        p.set_named_flag("DLC_Open_Wide", true);
        let dlc = p.sync_flag_achievements();
        assert_eq!(dlc.iter().map(|a| a.id).collect::<Vec<_>>(), [52]);
        assert!(p.achievements.contains(52));
        assert!(p.sync_flag_achievements().is_empty(), "the flag stays set, the award is once");
    }
}
