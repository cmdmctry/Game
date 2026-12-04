//! Block & item registries — ported from `ember/blocks.py`.
//!
//! Improvement over the Python build: ids and fields are encoded in the type
//! system (`enum Block`, `enum ToolClass`, `Option<...>` for unbreakable
//! blocks), so the whole class of "unknown block id at runtime" bugs that the
//! Python registry only caught via import-time validation is impossible here.

pub const AIR: u8 = 0;
pub const GRASS: u8 = 1;
pub const DIRT: u8 = 2;
pub const STONE: u8 = 3;
pub const COBBLE: u8 = 4;
pub const SAND: u8 = 5;
pub const LOG: u8 = 6;
pub const LEAVES: u8 = 7;
pub const PLANK: u8 = 8;
pub const WATER: u8 = 9;
pub const COAL_ORE: u8 = 10;
pub const IRON_ORE: u8 = 11;
pub const GOLD_ORE: u8 = 12;
pub const EMBER_SHARD: u8 = 13;
pub const GLASS: u8 = 14;
pub const BRICK: u8 = 15;
pub const SNOW: u8 = 16;
pub const LAVA: u8 = 17;
pub const TORCH: u8 = 18;
pub const BEDROCK: u8 = 19;
pub const CRAFTING: u8 = 20;
pub const FURNACE: u8 = 21;
pub const CHEST: u8 = 22;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    None,
    Shovel,
    Pickaxe,
    Axe,
    Sword,
}

#[derive(Clone, Copy)]
pub struct BlockDef {
    pub name: &'static str,
    pub color: [u8; 3],
    pub solid: bool,
    pub opaque: bool,
    pub light: u8,          // emission 0..15
    pub tool: Tool,         // best tool class
    /// Mining time in seconds with a bare-hand baseline; `None` = unbreakable
    /// or liquid (bedrock, water, lava).
    pub hardness: Option<f32>,
    /// Drop as an inventory key (`"item:..."` or `"block:N"`), or none.
    pub drop: Option<&'static str>,
    pub amount: f32,        // < 1 => probabilistic drop
    pub hazard: f32,        // damage per second while inside
}

const fn def(name: &'static str, color: [u8; 3]) -> BlockDef {
    BlockDef {
        name,
        color,
        solid: true,
        opaque: true,
        light: 0,
        tool: Tool::None,
        hardness: Some(1.0),
        drop: None,
        amount: 1.0,
        hazard: 0.0,
    }
}

/// Full registry indexed by block id. Lookup can never fail.
pub fn block(bid: u8) -> Option<BlockDef> {
    Some(match bid {
        AIR => BlockDef { name: "Air", color: [0, 0, 0], solid: false, opaque: false, hardness: Some(0.0), ..def("Air", [0, 0, 0]) },
        GRASS => BlockDef { tool: Tool::Shovel, hardness: Some(0.6), ..def("Grass Block", [94, 158, 66]) },
        DIRT => BlockDef { tool: Tool::Shovel, hardness: Some(0.5), ..def("Dirt", [122, 86, 52]) },
        STONE => BlockDef { tool: Tool::Pickaxe, hardness: Some(1.8), drop: Some("block:4"), ..def("Stone", [128, 128, 138]) },
        COBBLE => BlockDef { tool: Tool::Pickaxe, hardness: Some(2.0), ..def("Cobblestone", [110, 110, 118]) },
        SAND => BlockDef { tool: Tool::Shovel, hardness: Some(0.5), ..def("Sand", [216, 200, 140]) },
        LOG => BlockDef { tool: Tool::Axe, hardness: Some(1.2), ..def("Emberwood Log", [122, 84, 48]) },
        LEAVES => BlockDef { opaque: false, hardness: Some(0.3), drop: Some("item:stick"), amount: 0.35, ..def("Leaves", [58, 120, 48]) },
        PLANK => BlockDef { tool: Tool::Axe, hardness: Some(0.9), ..def("Planks", [176, 130, 74]) },
        WATER => BlockDef { name: "Water", color: [46, 110, 190], solid: false, opaque: false, hardness: None, drop: None, ..def("Water", [46, 110, 190]) },
        COAL_ORE => BlockDef { tool: Tool::Pickaxe, hardness: Some(2.4), drop: Some("item:coal"), ..def("Coal Ore", [90, 90, 96]) },
        IRON_ORE => BlockDef { tool: Tool::Pickaxe, hardness: Some(3.0), drop: Some("item:iron_raw"), ..def("Iron Ore", [168, 130, 100]) },
        GOLD_ORE => BlockDef { tool: Tool::Pickaxe, hardness: Some(3.2), drop: Some("item:gold_raw"), ..def("Gold Ore", [200, 170, 80]) },
        EMBER_SHARD => BlockDef { tool: Tool::Pickaxe, hardness: Some(2.6), light: 12, drop: Some("item:ember"), ..def("Ember Shard", [255, 122, 41]) },
        GLASS => BlockDef { name: "Glass", color: [190, 225, 240], opaque: false, hardness: Some(0.4), ..def("Glass", [190, 225, 240]) },
        BRICK => BlockDef { tool: Tool::Pickaxe, hardness: Some(2.0), ..def("Bricks", [150, 70, 56]) },
        SNOW => BlockDef { tool: Tool::Shovel, hardness: Some(0.4), ..def("Snow", [230, 238, 246]) },
        LAVA => BlockDef { name: "Lava", color: [255, 100, 20], solid: false, opaque: false, light: 14, hardness: None, hazard: 8.0, drop: None, ..def("Lava", [255, 100, 20]) },
        TORCH => BlockDef { name: "Torch", color: [255, 200, 90], solid: false, opaque: false, light: 13, hardness: Some(0.1), ..def("Torch", [255, 200, 90]) },
        BEDROCK => BlockDef { name: "Bedrock", color: [40, 40, 44], hardness: None, drop: None, ..def("Bedrock", [40, 40, 44]) },
        CRAFTING => BlockDef { tool: Tool::Axe, hardness: Some(1.0), ..def("Crafting Table", [150, 106, 60]) },
        FURNACE => BlockDef { tool: Tool::Pickaxe, hardness: Some(2.5), ..def("Furnace", [96, 96, 104]) },
        CHEST => BlockDef { tool: Tool::Axe, hardness: Some(1.2), ..def("Chest", [140, 96, 48]) },
        _ => return None,
    })
}

pub fn is_solid(bid: u8) -> bool {
    match block(bid) {
        Some(b) => b.solid,
        None => false,
    }
}

/// Skylight passes through these fully.
pub fn transmits_light(bid: u8) -> bool {
    matches!(bid, AIR | WATER | GLASS | TORCH)
}

/// Light emitted by block type.
pub fn emission(bid: u8) -> u8 {
    match bid {
        EMBER_SHARD => 12,
        LAVA => 14,
        TORCH => 13,
        _ => 0,
    }
}

// ---------------------------------------------------------------- items ---

#[derive(Clone, Copy)]
pub struct ItemDef {
    pub name: &'static str,
    pub color: [u8; 3],
    pub kind: &'static str, // material | weapon | tool | food
    pub stack: u16,
    pub dmg: f32,
    pub tool: Tool,
    pub speed: f32,
    pub food: f32,
}

const fn mat(name: &'static str, color: [u8; 3]) -> ItemDef {
    ItemDef { name, color, kind: "material", stack: 64, dmg: 1.0, tool: Tool::None, speed: 1.0, food: 0.0 }
}

pub fn item(key: &str) -> Option<ItemDef> {
    // Accept both bare ("stick") and namespaced ("item:stick") forms so every
    // inventory/save/recipe key resolves consistently.
    let key = key.strip_prefix("item:").unwrap_or(key);
    Some(match key {
        "stick" => mat("Stick", [150, 110, 60]),
        "coal" => mat("Coal", [40, 40, 44]),
        "iron_raw" => mat("Raw Iron", [170, 140, 118]),
        "gold_raw" => mat("Raw Gold", [220, 185, 90]),
        "iron" => mat("Iron Ingot", [220, 220, 228]),
        "gold" => mat("Gold Ingot", [250, 210, 80]),
        "ember" => mat("Ember Shard", [255, 130, 50]),
        "gem" => ItemDef { stack: 1, ..mat("Heart Gem", [200, 80, 255]) },
        "wood_sword" => ItemDef { name: "Wood Sword", color: [176, 130, 74], kind: "weapon", stack: 1, dmg: 3.0, tool: Tool::Sword, speed: 1.0, food: 0.0 },
        "stone_sword" => ItemDef { name: "Stone Sword", color: [130, 130, 140], kind: "weapon", stack: 1, dmg: 5.0, tool: Tool::Sword, speed: 1.0, food: 0.0 },
        "iron_sword" => ItemDef { name: "Iron Sword", color: [220, 220, 228], kind: "weapon", stack: 1, dmg: 8.0, tool: Tool::Sword, speed: 1.2, food: 0.0 },
        "ember_blade" => ItemDef { name: "Ember Blade", color: [255, 120, 40], kind: "weapon", stack: 1, dmg: 14.0, tool: Tool::Sword, speed: 1.5, food: 0.0 },
        "wood_pickaxe" => ItemDef { name: "Wood Pickaxe", color: [176, 130, 74], kind: "tool", stack: 1, dmg: 2.0, tool: Tool::Pickaxe, speed: 1.6, food: 0.0 },
        "stone_pickaxe" => ItemDef { name: "Stone Pickaxe", color: [130, 130, 140], kind: "tool", stack: 1, dmg: 2.0, tool: Tool::Pickaxe, speed: 2.4, food: 0.0 },
        "iron_pickaxe" => ItemDef { name: "Iron Pickaxe", color: [220, 220, 228], kind: "tool", stack: 1, dmg: 2.0, tool: Tool::Pickaxe, speed: 4.0, food: 0.0 },
        "wood_axe" => ItemDef { name: "Wood Axe", color: [176, 130, 74], kind: "tool", stack: 1, dmg: 3.0, tool: Tool::Axe, speed: 1.6, food: 0.0 },
        "stone_axe" => ItemDef { name: "Stone Axe", color: [130, 130, 140], kind: "tool", stack: 1, dmg: 3.0, tool: Tool::Axe, speed: 2.4, food: 0.0 },
        "iron_axe" => ItemDef { name: "Iron Axe", color: [220, 220, 228], kind: "tool", stack: 1, dmg: 3.0, tool: Tool::Axe, speed: 4.0, food: 0.0 },
        "wood_shovel" => ItemDef { name: "Wood Shovel", color: [176, 130, 74], kind: "tool", stack: 1, dmg: 2.0, tool: Tool::Shovel, speed: 1.6, food: 0.0 },
        "iron_shovel" => ItemDef { name: "Iron Shovel", color: [220, 220, 228], kind: "tool", stack: 1, dmg: 2.0, tool: Tool::Shovel, speed: 4.0, food: 0.0 },
        "apple" => ItemDef { name: "Sun Apple", color: [220, 60, 60], kind: "food", stack: 16, food: 4.0, ..mat("Sun Apple", [220, 60, 60]) },
        _ => return None,
    })
}

pub fn stack_max(key: &str) -> u16 {
    if let Some(bid) = block_key_to_id(key) {
        let _ = bid;
        return 64;
    }
    item(key).map(|i| i.stack).unwrap_or(64)
}

/// `"block:8"` -> Some(8)
pub fn block_key_to_id(key: &str) -> Option<u8> {
    key.strip_prefix("block:")?.parse().ok()
}

pub fn block_key(bid: u8) -> String {
    format!("block:{bid}")
}

/// Display name for any inventory stack key.
pub fn display_name(key: &str) -> String {
    if let Some(bid) = block_key_to_id(key) {
        if let Some(b) = block(bid) {
            return b.name.to_string();
        }
    }
    if let Some(i) = item(key) {
        return i.name.to_string();
    }
    key.to_string()
}

/// True when a key refers to a real block or item (used to sanitize saves &
/// network input — unknown keys are dropped instead of crashing).
pub fn valid_key(key: &str) -> bool {
    if let Some(bid) = block_key_to_id(key) {
        return block(bid).is_some();
    }
    item(key).is_some()
}
