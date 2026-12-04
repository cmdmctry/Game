//! Save/load with versioning, validation and atomic writes — port of
//! `ember/saves.py`.
//!
//! Improvements over the Python build:
//! - The save schema is a serde struct (`SaveV4`): unknown fields are ignored,
//!   missing optional fields default, and **no hand-written validator lambda
//!   can be forgotten** — malformed data simply fails to deserialize and the
//!   game boots to the title instead.
//! - **Backward compatibility**: v3 saves written by the Python build are
//!   accepted through a lenient intermediate shape and migrated on load.
//! - Inventory keys are sanitized against the block/item registry (unknown
//!   entries dropped) exactly like the Python loader, so content removals in
//!   future versions can't brick an old save.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::blocks::{block, block_key_to_id, item};
use crate::crafting::{Stack, SLOTS};
use crate::settings::{data_dir, SAVE_VERSION};

pub const SLOT: &str = "save1.json";

#[inline]
fn de_36<'de, D>(d: D) -> Result<Vec<Option<Stack>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Vec::<Option<Stack>>::deserialize(d)?;
    Ok(pad_slots(v))
}

fn pad_slots(mut v: Vec<Option<Stack>>) -> Vec<Option<Stack>> {
    if v.len() > SLOTS {
        v.truncate(SLOTS);
    }
    while v.len() < SLOTS {
        v.push(None);
    }
    v
}

/// Typed current-generation save format.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveV4 {
    pub version: u32,
    pub saved_at: f64,
    pub seed: String,
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub hp: f32,
    pub max_hp: f32,
    #[serde(default)]
    pub spawn: Option<[f32; 3]>,
    #[serde(deserialize_with = "de_36", serialize_with = "ser_36")]
    pub inv: Vec<Option<Stack>>,
    pub sel: usize,
    /// Player-edit diffs `[x, y, z, block_id]`.
    pub diffs: Vec<[i32; 4]>,
    /// Quest progress: (stat key, value).
    pub goals: Vec<(String, u32)>,
    pub quest: usize,
    pub day: f32,
    pub time: f64,
    pub kills: u32,
    pub mined: u32,
    pub placed: u32,
}

fn ser_36<S: serde::Serializer>(v: &Vec<Option<Stack>>, s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeSeq;
    let mut seq = s.serialize_seq(Some(v.len()))?;
    for e in v {
        seq.serialize_element(e)?;
    }
    seq.end()
}

/// Lenient shape used only to *detect* legacy (Python v3) saves.
#[derive(Deserialize)]
struct LegacyRaw {
    #[serde(default)]
    version: u32,
    seed: String,
    pos: [f32; 3],
    #[serde(default)]
    yaw: f32,
    #[serde(default)]
    pitch: f32,
    #[serde(default = "default_hp")]
    hp: f32,
    inv: Vec<Option<Stack>>,
    #[serde(default)]
    sel: usize,
    #[serde(default)]
    diffs: Vec<[i32; 4]>,
    #[serde(default)]
    goals: Vec<LegacyGoal>,
    #[serde(default)]
    quest: usize,
    #[serde(default = "default_day")]
    day: f32,
    #[serde(default)]
    time: f64,
    #[serde(default)]
    kills: u32,
    #[serde(default)]
    mined: u32,
    #[serde(default)]
    placed: u32,
}

fn default_hp() -> f32 {
    20.0
}
fn default_day() -> f32 {
    0.25
}

#[derive(Deserialize)]
struct LegacyGoal {
    i: String,
    v: u32,
}

pub fn path(slot: &str) -> PathBuf {
    data_dir().join(slot)
}

pub fn has_save(slot: &str) -> bool {
    path(slot).is_file()
}

/// Sanitize stacks: drop unknown keys / zero counts, clamp stack sizes.
fn clean_inv(inv: Vec<Option<Stack>>) -> Vec<Option<Stack>> {
    inv.into_iter()
        .map(|s| {
            let s = s?;
            if s.n == 0 || !valid_stack_key(&s.key) {
                return None;
            }
            Some(Stack { key: s.key, n: s.n.min(999) })
        })
        .collect()
}

fn valid_stack_key(key: &str) -> bool {
    match block_key_to_id(key) {
        Some(bid) => block(bid).is_some(),
        None => item(key).is_some(),
    }
}

/// Write a save atomically. Never panics; returns Err(msg) on IO problems.
pub fn write_save(st: &SaveV4, slot: &str) -> Result<(), String> {
    let p = path(slot);
    let dir = p.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let txt = serde_json::to_string(st).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    fs::write(&tmp, txt).map_err(|e| e.to_string())?;
    match fs::rename(&tmp, &p) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e.to_string())
        }
    }
}

/// Load + validate a save. Returns `None` (game stays bootable) for any
/// problem: missing file, corrupt JSON, incompatible version.
pub fn read_save(slot: &str) -> Option<SaveV4> {
    let raw = fs::read_to_string(path(slot)).ok()?;
    // Try current format first.
    if let Ok(mut st) = serde_json::from_str::<SaveV4>(&raw) {
        if st.version > SAVE_VERSION || st.version < SAVE_VERSION.saturating_sub(1) {
            return None; // refuse cleanly, never crash
        }
        st.inv = clean_inv(st.inv);
        st.sel = st.sel.min(crate::crafting::HOTBAR);
        st.hp = st.hp.clamp(1.0, 40.0);
        st.max_hp = st.max_hp.clamp(20.0, 40.0);
        st.day %= 1.0;
        return Some(st);
    }
    // Legacy migration (Python build, version 3).
    let lg = serde_json::from_str::<LegacyRaw>(&raw).ok()?;
    if lg.version > 3 {
        return None;
    }
    let mut inv = clean_inv(lg.inv);
    // Python hotbar was 9 slots; migrate into the first 9 of 36.
    inv = pad_slots(inv);
    Some(SaveV4 {
        version: SAVE_VERSION,
        saved_at: 0.0,
        seed: lg.seed,
        pos: lg.pos,
        yaw: lg.yaw,
        pitch: lg.pitch,
        hp: lg.hp.clamp(1.0, 40.0),
        max_hp: 20.0,
        spawn: None,
        inv,
        sel: lg.sel.min(crate::crafting::HOTBAR),
        diffs: lg.diffs,
        goals: lg.goals.into_iter().map(|g| (g.i, g.v)).collect(),
        quest: lg.quest,
        day: lg.day % 1.0,
        time: lg.time,
        kills: lg.kills,
        mined: lg.mined,
        placed: lg.placed,
    })
}

pub fn delete_save(slot: &str) {
    let _ = fs::remove_file(path(slot));
}
