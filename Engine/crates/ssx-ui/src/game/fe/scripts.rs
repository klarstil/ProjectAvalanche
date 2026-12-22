use std::collections::BTreeMap;
use std::path::Path;

use ssx_lua::game::objectives::{Effect, Name, Runner, StatKey, StatValue, World};
use ssx_physics::objectives::{DropScripts, GAME_SCRIPTS, LevelObjectives, LoadWorld};
use ssx_physics::stats::StatsStore;

use super::FrontEnd;
use crate::game::loc::Localization;

#[derive(Clone, Debug)]
pub struct FeScripts {
    pub runner: Runner,
    pub problems: usize,
}

impl FeScripts {
    pub fn load(big_root: &Path, permanent_flags: &[u32]) -> Self {
        let scripts = DropScripts::load(big_root, Vec::new());
        let game = scripts.named(&GAME_SCRIPTS);
        let mut o = LevelObjectives::load(&game, &[], LoadWorld::default(), false, None, permanent_flags);
        o.runner.level_active = false;
        FeScripts { runner: o.runner, problems: o.report.problems.len() }
    }
}

struct FeWorld<'a> {
    store: &'a mut StatsStore,
    effects: Vec<(String, Effect)>,
}

impl World for FeWorld<'_> {
    fn stat(&mut self, key: &StatKey) -> Option<StatValue> {
        self.store.get(key)
    }
    fn badge_set(&mut self, badge: &Name, category: i32) -> Option<bool> {
        Some(self.store.awarded(badge.hash, usize::try_from(category).unwrap_or(2)))
    }
    fn track_bonus_set(&mut self, bonus: &Name) -> Option<bool> {
        Some(self.store.awarded(bonus.hash, 0))
    }
    fn effect(&mut self, objective: &Name, e: &Effect) {
        match e {
            Effect::AwardBadge { badge, .. } => self.store.award(&badge.text, 2),
            Effect::AwardTrackBonus { bonus, .. } => self.store.award(&bonus.text, 0),
            _ => {}
        }
        self.effects.push((objective.text.to_string(), e.clone()));
    }
}

pub fn update(fe: &mut FrontEnd, loc: &mut Localization, dt: f32) {
    if fe.in_drop {
        return;
    }
    let Some(mut scripts) = fe.scripts.take() else { return };
    // The profile's permanent flags (set by rides, hints and earlier front ends) seed the runner's store; the flags
    // the scripts set or clear come back into the profile.
    let flags = fe.profile.named_flags.clone();
    let known: std::collections::BTreeSet<u32> = scripts.runner.flags.permanent_hashes().into_iter().collect();
    for &h in flags.difference(&known) {
        scripts.runner.flags.set_permanent_hash(h, true);
    }
    for &h in known.difference(&flags) {
        scripts.runner.flags.set_permanent_hash(h, false);
    }
    let mut store = StatsStore::default();
    crate::game::stats::into_session(&mut store, &fe.profile, &BTreeMap::new());
    let mut world = FeWorld { store: &mut store, effects: Vec::new() };
    scripts.runner.update(dt, &mut world);
    let effects = std::mem::take(&mut world.effects);
    fe.profile.named_flags = scripts.runner.flags.permanent_hashes().into_iter().collect();
    fe.scripts = Some(scripts);
    let mut unlocked = fe.profile.sync_flag_achievements();
    for a in &unlocked {
        fe.note(format!("front end: achievement {} unlocked ({})", a.name, a.title));
        super::notify::post_achievement(fe, a);
    }
    let reported = effects.iter().filter(|(_, e)| matches!(e, Effect::BadgeProgress { .. })).count();
    if reported > 0 {
        fe.note(format!("front end: set A: {reported} badge progress report(s)"));
    }
    for (objective, e) in effects {
        match e {
            Effect::BadgeProgress { badge, progress } => {
                fe.badge_progress.insert(badge.hash, progress);
            }
            Effect::AwardBadge { badge, .. } => {
                let Some(b) = fe.rules.badge_texts.get(&badge.hash).cloned() else { continue };
                if fe.profile.award_badge(badge.hash) {
                    fe.note(format!("front end: {objective}: badge {} awarded ({})", b.name, b.title));
                    super::notify::post_badge(fe, loc, &b);
                }
            }
            Effect::AwardAchievement(name) => {
                if let Some(a) = fe.profile.award_achievement_name(&name.text) {
                    fe.note(format!("front end: {objective}: achievement {} unlocked ({})", a.name, a.title));
                    super::notify::post_achievement(fe, &a);
                    unlocked.push(a);
                }
            }
            Effect::AwardAchievementRaw(id) => {
                if let Ok(id) = u32::try_from(id)
                    && let Some(a) = fe.profile.award_achievement_id(id)
                {
                    fe.note(format!("front end: {objective}: achievement {} unlocked ({})", a.name, a.title));
                    super::notify::post_achievement(fe, &a);
                    unlocked.push(a);
                }
            }
            _ => {}
        }
    }
    if !unlocked.is_empty() {
        fe.savemgr.request(super::savemgr::SaveEnd::Achievements);
    }
}
