//! The tvOS iCloud key-value sync's platform-free rules: the sealed envelope (a save time and the compressed
//! mirror body), which side is newer, and the achievements union.
//!
//! `tvos.rs` owns the `NSUbiquitousKeyValueStore` side and the LZFSE compression; this module stays free of
//! Objective-C so the rules are unit tested on the host.

use std::time::{SystemTime, UNIX_EPOCH};

use ssx_assets::career::profile::Achievements;

/// The iCloud key-value keys, versioned like the `NSUserDefaults` mirror's.
pub const SAVE_KEY: &str = "ProjectAvalanche.Cloud.Save.v1";
pub const GHOSTS_KEY: &str = "ProjectAvalanche.Cloud.Ghosts.v1";
pub const ACHIEVEMENTS_KEY: &str = "ProjectAvalanche.Cloud.Achievements.v1";

const MAGIC: &[u8; 4] = b"PAV2";
const TIMESTAMP_LEN: usize = 8;

/// Milliseconds since the Unix epoch, the saved-at time of a mirror value.
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Wraps a compressed mirror body with its saved-at time (milliseconds, little-endian).
pub fn seal(timestamp_ms: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(MAGIC.len() + TIMESTAMP_LEN + body.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&timestamp_ms.to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// One stored value: its saved-at time (`None` for a legacy `NSUserDefaults` mirror without the envelope) and the
/// compressed body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened<'a> {
    pub timestamp_ms: Option<u64>,
    pub body: &'a [u8],
}

/// Opens a sealed value; a legacy value (the length-prefixed LZFSE body with no envelope) has no timestamp.
pub fn open(blob: &[u8]) -> Opened<'_> {
    if blob.len() >= MAGIC.len() + TIMESTAMP_LEN && &blob[..MAGIC.len()] == MAGIC {
        let at = u64::from_le_bytes(blob[MAGIC.len()..MAGIC.len() + TIMESTAMP_LEN].try_into().expect("8 bytes"));
        Opened { timestamp_ms: Some(at), body: &blob[MAGIC.len() + TIMESTAMP_LEN..] }
    } else {
        Opened { timestamp_ms: None, body: blob }
    }
}

/// Which side of a differing profile or ghost file wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Local,
    Cloud,
}

/// The newer side: a cloud copy strictly newer than the local file wins; a missing timestamp (a legacy mirror)
/// loses to any timestamped copy; otherwise the local copy stays.
pub fn newer_side(local_ms: Option<u64>, cloud_ms: Option<u64>) -> Side {
    match (local_ms, cloud_ms) {
        (Some(local), Some(cloud)) if cloud > local => Side::Cloud,
        (None, Some(_)) => Side::Cloud,
        _ => Side::Local,
    }
}

/// Achievements are monotonic: the union of two unlocked sets loses none of them.
pub fn union(local: &Achievements, cloud: &Achievements) -> Achievements {
    let mut out = local.clone();
    for id in cloud.ids() {
        out.unlock(id);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_value_keeps_its_time_and_body() {
        let sealed = seal(1234567890123, b"compressed");
        let opened = open(&sealed);
        assert_eq!(opened.timestamp_ms, Some(1234567890123));
        assert_eq!(opened.body, b"compressed");
    }

    #[test]
    fn a_legacy_value_opens_without_a_time() {
        let opened = open(b"old-mirror");
        assert_eq!(opened.timestamp_ms, None);
        assert_eq!(opened.body, b"old-mirror");
    }

    #[test]
    fn the_newer_side_wins() {
        assert_eq!(newer_side(Some(10), Some(20)), Side::Cloud);
        assert_eq!(newer_side(Some(20), Some(10)), Side::Local);
        assert_eq!(newer_side(Some(20), Some(20)), Side::Local, "a tie keeps this device's copy");
        assert_eq!(newer_side(None, Some(1)), Side::Cloud, "a legacy mirror loses to a timestamped cloud copy");
        assert_eq!(newer_side(Some(1), None), Side::Local);
        assert_eq!(newer_side(None, None), Side::Local);
    }

    #[test]
    fn achievements_merge_as_a_union() {
        let mut local = Achievements::default();
        local.unlock(1);
        local.unlock(51);
        let mut cloud = Achievements::default();
        cloud.unlock(51);
        cloud.unlock(58);
        let merged = union(&local, &cloud);
        assert_eq!(merged.ids().collect::<Vec<_>>(), [1, 51, 58]);
    }
}
