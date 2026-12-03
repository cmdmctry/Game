//! Inventory & crafting — port of `ember/inventory.py` + `ember/crafting.py`.
//!
//! Improvement: item stacks are a typed `Option<Stack>` array (fixed 36 slots)
//! instead of a dict soup; every mutation goes through functions that validate
//! keys against the registry, so an invalid item can never enter the game.

use serde::{Deserialize, Serialize};

use crate::blocks::*;

pub const HOTBAR: usize = 9;
pub const SLOTS: usize = 36;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stack {
    pub key: String,
    pub n: u16,
}

pub type Inv = Vec<Option<Stack>>; // len == SLOTS

pub fn new_inv() -> Inv {
    vec![None; SLOTS]
}

/// Add up to `want`; returns how many were actually stored.
pub fn add(inv: &mut Inv, key: &str, want: u16) -> u16 {
    if want == 0 || !valid_key(key) {
        return 0;
    }
    let cap = stack_max(key);
    let mut left = want;
    for slot in inv.iter_mut() {
        if left == 0 {
            break;
        }
        if let Some(s) = slot {
            if s.key == key && s.n < cap {
                let take = (cap - s.n).min(left);
                s.n += take;
                left -= take;
            }
        }
    }
    for slot in inv.iter_mut() {
        if left == 0 {
            break;
        }
        if slot.is_none() {
            let take = cap.min(left);
            *slot = Some(Stack { key: key.to_string(), n: take });
            left -= take;
        }
    }
    want - left
}

pub fn count(inv: &Inv, key: &str) -> u16 {
    inv.iter().flatten().filter(|s| s.key == key).map(|s| s.n as u32).sum::<u32>() as u16
}

pub fn has(inv: &Inv, key: &str, n: u16) -> bool {
    count(inv, key) >= n
}

pub fn remove(inv: &mut Inv, key: &str, want: u16) -> bool {
    if count(inv, key) < want {
        return false;
    }
    let mut left = want;
    for slot in inv.iter_mut() {
        if left == 0 {
            break;
        }
        if let Some(s) = slot {
            if s.key == key {
                let take = s.n.min(left);
                s.n -= take;
                left -= take;
                if s.n == 0 {
                    *slot = None;
                }
            }
        }
    }
    true
}

// ------------------------------------------------------------- recipes ---

#[derive(Clone, Debug)]
pub struct Recipe {
    pub id: &'static str,
    pub out: (&'static str, u16),
    pub inputs: &'static [(&'static str, u16)],
    pub table: bool,
}

pub const RECIPES: &[Recipe] = &[
    Recipe { id: "planks", out: ("block:8", 4), inputs: &[("block:6", 1)], table: false },
    Recipe { id: "stick", out: ("item:stick", 4), inputs: &[("block:8", 2)], table: false },
    Recipe { id: "torch", out: ("block:18", 4), inputs: &[("item:stick", 1), ("item:coal", 1)], table: false },
    Recipe { id: "table", out: ("block:20", 1), inputs: &[("block:8", 4)], table: false },
    Recipe { id: "chest", out: ("block:22", 1), inputs: &[("block:8", 8)], table: false },
    Recipe { id: "furnace", out: ("block:21", 1), inputs: &[("block:4", 8)], table: true },
    Recipe { id: "wood_sword", out: ("item:wood_sword", 1), inputs: &[("block:8", 2), ("item:stick", 1)], table: true },
    Recipe { id: "stone_sword", out: ("item:stone_sword", 1), inputs: &[("block:4", 2), ("item:stick", 1)], table: true },
    Recipe { id: "iron_sword", out: ("item:iron_sword", 1), inputs: &[("item:iron", 2), ("item:stick", 1)], table: true },
    Recipe { id: "wood_pickaxe", out: ("item:wood_pickaxe", 1), inputs: &[("block:8", 3), ("item:stick", 2)], table: true },
    Recipe { id: "stone_pickaxe", out: ("item:stone_pickaxe", 1), inputs: &[("block:4", 3), ("item:stick", 2)], table: true },
    Recipe { id: "iron_pickaxe", out: ("item:iron_pickaxe", 1), inputs: &[("item:iron", 3), ("item:stick", 2)], table: true },
    Recipe { id: "wood_axe", out: ("item:wood_axe", 1), inputs: &[("block:8", 3), ("item:stick", 2)], table: true },
    Recipe { id: "stone_axe", out: ("item:stone_axe", 1), inputs: &[("block:4", 3), ("item:stick", 2)], table: true },
    Recipe { id: "iron_axe", out: ("item:iron_axe", 1), inputs: &[("item:iron", 3), ("item:stick", 2)], table: true },
    Recipe { id: "wood_shovel", out: ("item:wood_shovel", 1), inputs: &[("block:8", 1), ("item:stick", 2)], table: true },
    Recipe { id: "iron_shovel", out: ("item:iron_shovel", 1), inputs: &[("item:iron", 1), ("item:stick", 2)], table: true },
    Recipe { id: "glass", out: ("block:14", 1), inputs: &[("block:5", 1), ("item:coal", 1)], table: true },
    Recipe { id: "brick", out: ("block:15", 4), inputs: &[("block:2", 4), ("item:coal", 1)], table: true },
    Recipe { id: "ember_blade", out: ("item:ember_blade", 1), inputs: &[("item:ember", 6), ("item:gold", 2), ("item:iron", 2), ("item:gem", 1)], table: true },
];

/// (source, fuel-invariant) smelting map: source key -> (output, count).
pub const SMELT: &[(&str, &str, u16)] = &[
    ("item:iron_raw", "item:iron", 1),
    ("item:gold_raw", "item:gold", 1),
    ("block:4", "block:3", 1),
    ("block:2", "block:15", 1),
    ("block:5", "block:14", 1),
];

pub fn can_craft(inv: &Inv, r: &Recipe) -> bool {
    r.inputs.iter().all(|(k, n)| has(inv, k, *n))
}

/// Returns Err(message) on failure, Ok(output description) on success.
pub fn do_craft(inv: &mut Inv, r: &Recipe) -> Result<String, String> {
    if !can_craft(inv, r) {
        return Err("Missing materials.".into());
    }
    for (k, n) in r.inputs {
        remove(inv, k, *n);
    }
    let got = add(inv, r.out.0, r.out.1);
    if got == 0 {
        // pack full — refund inputs (improvement: Python silently voided them)
        for (k, n) in r.inputs {
            add(inv, k, *n);
        }
        return Err("Pack is full!".into());
    }
    Ok(format!("Crafted {}x {}", got, display_name(r.out.0)))
}

pub fn smelt_once(inv: &mut Inv) -> Result<String, String> {
    if count(inv, "item:coal") < 1 {
        return Err("Need coal as fuel.".into());
    }
    for (src, dst, n) in SMELT {
        if count(inv, src) >= 1 {
            remove(inv, src, 1);
            remove(inv, "item:coal", 1);
            let got = add(inv, dst, *n);
            if got == 0 {
                add(inv, src, 1);
                add(inv, "item:coal", 1);
                return Err("Pack is full!".into());
            }
            return Ok(format!("Smelted 1 {} -> {n}x {}", display_name(src), display_name(dst)));
        }
    }
    Err("Nothing to smelt (need ore + coal).".into())
}

// ---------------------------------------------------------------- quests --

#[derive(Clone, Copy, Debug)]
pub enum Stat {
    Logs,
    Mined,
    Placed,
    Kills,
    Craft(&'static str),          // recipe id crafted (e.g. "stone_pickaxe")
    SmeltItem(&'static str),      // smelted output key ("item:iron")
    PlaceBlock(u8),               // placed block id (torches = 18)
    MineItem(&'static str),       // mined drop key ("item:ember")
    KillKind(&'static str),       // mob kind killed ("hollow", "hollow_king")
    Biome(&'static str),          // stood on biome surface ("snow")
}

impl Stat {
    /// Stable textual form for saves / debug output.
    pub fn as_stat_key(&self) -> String {
        match self {
            Stat::Logs => "logs".into(),
            Stat::Mined => "mined".into(),
            Stat::Placed => "placed".into(),
            Stat::Kills => "kills".into(),
            Stat::Craft(id) => format!("craft_{id}"),
            Stat::SmeltItem(k) => format!("smelt_{k}"),
            Stat::PlaceBlock(b) => format!("place_block:{b}"),
            Stat::MineItem(k) => format!("mine_item:{k}"),
            Stat::KillKind(k) => format!("kill_{k}"),
            Stat::Biome(b) => (*b).to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Quest {
    pub id: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub stat: Stat,
    pub need: u32,
    pub reward: &'static [(&'static str, u16)],
}

/// Story arc, ported from `ember/crafting.py` QUESTS (numbers kept faithful).
pub const QUESTS: &[Quest] = &[
    Quest { id: "logs",   title: "Kindling",      desc: "Chop 6 Emberwood logs.",                       stat: Stat::Logs, need: 6,  reward: &[("item:stick", 4)] },
    Quest { id: "pick",   title: "Stonework",     desc: "Craft a Stone Pickaxe at a crafting table.",   stat: Stat::Craft("stone_pickaxe"), need: 1, reward: &[("block:4", 4)] },
    Quest { id: "torch",  title: "Hearthlight",   desc: "Place 4 torches. Light keeps the Hollows out.",stat: Stat::PlaceBlock(TORCH), need: 4, reward: &[("item:coal", 4)] },
    Quest { id: "iron",   title: "Deep Veins",    desc: "Smelt 2 iron ingots in a furnace.",            stat: Stat::SmeltItem("item:iron"), need: 2, reward: &[("item:apple", 3)] },
    Quest { id: "embers", title: "Emberfall",     desc: "Mine 12 Ember Shards from the glowing depths.",stat: Stat::MineItem("item:ember"), need: 12, reward: &[("item:gem", 1)] },
    Quest { id: "blade",  title: "Crownsteel",    desc: "Forge the Ember Blade: embers, gold, iron and the Heart Gem.", stat: Stat::Craft("ember_blade"), need: 1, reward: &[] },
    Quest { id: "king",   title: "The Hollow King", desc: "Defeat the Hollow King that rises at night once you carry the Blade.", stat: Stat::KillKind("hollow_king"), need: 1, reward: &[] },
];

/// True when this quest's completion should grant the Heart Gem max-HP bonus.
pub fn grants_heart_gem(q: &Quest) -> bool {
    q.reward.iter().any(|(k, _)| *k == "item:gem")
}

/// Recipes craftable given nearby stations (port of `recipes_for`): station-
/// gated recipes are hidden until the player stands near a crafting table.
pub fn recipes_for(table: bool, _furnace: bool) -> Vec<&'static Recipe> {
    RECIPES.iter().filter(|r| !r.table || table).collect()
}

/// Stable quest-stat key matching the Python `bump()` strings exactly, so v3
/// saves carry quest progress over intact.
pub fn stat_key(s: &Stat) -> String {
    match s {
        Stat::Logs => "logs".into(),
        Stat::Mined => "mined".into(),
        Stat::Placed => "placed".into(),
        Stat::Kills => "kills".into(),
        Stat::Craft(id) => format!("craft_{id}"),
        Stat::SmeltItem(k) => format!("smelt_{}", k.trim_start_matches("item:")),
        Stat::PlaceBlock(b) => format!("place_block:{b}"),
        Stat::MineItem(k) => format!("mine_item:{}", k.trim_start_matches("item:")),
        Stat::KillKind(k) => format!("kill_{k}"),
        Stat::Biome(b) => (*b).to_string(),
    }
}

/// Deterministic display of required materials for UI lines.
pub fn inputs_label(r: &Recipe) -> String {
    r.inputs
        .iter()
        .map(|(k, n)| format!("{n}x {}", display_name(k)))
        .collect::<Vec<_>>()
        .join(", ")
}
