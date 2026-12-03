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

#[derive(Clone, Debug)]
pub struct Quest {
    pub id: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub stat: &'static str,
    pub need: u32,
    pub reward: &'static [(&'static str, u16)],
}

pub const QUESTS: &[Quest] = &[
    Quest { id: "punch", title: "First Blood", desc: "Slay a Hollow", stat: "kill_hollow", need: 1, reward: &[("item:apple", 2)] },
    Quest { id: "wood", title: "Timber!", desc: "Chop 8 logs", stat: "logs", need: 8, reward: &[("item:stick", 8)] },
    Quest { id: "craft", title: "Handmade", desc: "Craft any recipe", stat: "crafted", need: 1, reward: &[("item:coal", 4)] },
    Quest { id: "pick", title: "Rock Bottom", desc: "Craft a stone pickaxe", stat: "craft_stone_pickaxe", need: 1, reward: &[("item:apple", 2)] },
    Quest { id: "mine", title: "Deep Delving", desc: "Mine 40 blocks", stat: "mined", need: 40, reward: &[("item:iron_raw", 3)] },
    Quest { id: "smelt", title: "Hot Metal", desc: "Smelt 2 iron", stat: "smelt_iron", need: 2, reward: &[("item:apple", 3)] },
    Quest { id: "snow", title: "Cold Climb", desc: "Stand on snow", stat: "snow", need: 1, reward: &[("block:18", 6)] },
    Quest { id: "embers", title: "Emberseeker", desc: "Mine 6 ember shards", stat: "ember", need: 6, reward: &[("item:gem", 1)] },
    Quest { id: "blade", title: "Forged in Fire", desc: "Craft the Ember Blade", stat: "craft_ember_blade", need: 1, reward: &[("item:apple", 4)] },
    Quest { id: "king", title: "The Hollow King", desc: "End the Hollow King", stat: "kill_king", need: 1, reward: &[] },
];
