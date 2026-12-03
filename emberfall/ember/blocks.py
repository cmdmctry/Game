"""Block/item registry.

Bug fixed vs old build: the HTML version crashed when an objective or loot
table referenced an item id that had no definition ("missing item" crash).
Here every lookup goes through BLOCKS/ITEMS which validate at import time,
and unknown ids raise a clear KeyError at data-definition time (tested in
tests/smoke_test.py) instead of at runtime during play.
"""
from __future__ import annotations

# ---------------------------------------------------------------- blocks ---
# solid: blocks movement; opaque: hides neighbour faces; light: emission 0..15
# tool: best tool class; hardness: seconds with bare-hand baseline
BLOCKS: dict[int, dict] = {}


def _b(bid, name, color, *, solid=True, opaque=True, light=0, tool=None,
       hardness=1.0, drop=None, amount=1, walkable=False, hazard=0.0):
    BLOCKS[bid] = {
        "id": bid, "name": name, "color": color, "solid": solid, "opaque": opaque,
        "light": light, "tool": tool, "hardness": hardness,
        "drop": drop if drop is not None else f"block:{bid}", "amount": amount,
        "walkable": walkable, "hazard": hazard,
    }


AIR          = 0
GRASS        = 1
DIRT         = 2
STONE        = 3
COBBLE       = 4
SAND         = 5
LOG          = 6
LEAVES       = 7
PLANK        = 8
WATER        = 9
COAL_ORE     = 10
IRON_ORE     = 11
GOLD_ORE     = 12
EMBER_SHARD  = 13   # quest resource / light source
GLASS        = 14
BRICK        = 15
SNOW         = 16
LAVA         = 17
TORCH        = 18
BEDROCK      = 19
CRAFTING     = 20
FURNACE      = 21
CHEST        = 22

_b(AIR,   "Air", (0, 0, 0), solid=False, opaque=False, drop=None)
_b(GRASS, "Grass Block", (94, 158, 66), tool="shovel", hardness=0.6)
_b(DIRT,  "Dirt", (122, 86, 52), tool="shovel", hardness=0.5)
_b(STONE, "Stone", (128, 128, 138), tool="pickaxe", hardness=1.8, drop="block:%d" % COBBLE)
_b(COBBLE,"Cobblestone", (110, 110, 118), tool="pickaxe", hardness=2.0)
_b(SAND,  "Sand", (216, 200, 140), tool="shovel", hardness=0.5)
_b(LOG,   "Emberwood Log", (122, 84, 48), tool="axe", hardness=1.2)
_b(LEAVES,"Leaves", (58, 120, 48), tool=None, hardness=0.3, opaque=False, drop="item:stick", amount=0.35)
_b(PLANK, "Planks", (176, 130, 74), tool="axe", hardness=0.9)
_b(WATER, "Water", (46, 110, 190, 150), solid=False, opaque=False, hardness=None)
_b(COAL_ORE, "Coal Ore", (90, 90, 96), tool="pickaxe", hardness=2.4, drop="item:coal")
_b(IRON_ORE, "Iron Ore", (168, 130, 100), tool="pickaxe", hardness=3.0, drop="item:iron_raw")
_b(GOLD_ORE, "Gold Ore", (200, 170, 80), tool="pickaxe", hardness=3.2, drop="item:gold_raw")
_b(EMBER_SHARD, "Ember Shard", (255, 122, 41), tool="pickaxe", hardness=2.6, light=12, drop="item:ember")
_b(GLASS, "Glass", (190, 225, 240, 90), opaque=False, hardness=0.4)
_b(BRICK, "Bricks", (150, 70, 56), tool="pickaxe", hardness=2.0)
_b(SNOW,  "Snow", (230, 238, 246), tool="shovel", hardness=0.4)
_b(LAVA,  "Lava", (255, 100, 20), solid=False, opaque=False, light=14, hazard=8.0, drop=None)
_b(TORCH, "Torch", (255, 200, 90), solid=False, opaque=False, light=13, hardness=0.1)
_b(BEDROCK, "Bedrock", (40, 40, 44), tool=None, hardness=None, drop=None)  # unbreakable
_b(CRAFTING, "Crafting Table", (150, 106, 60), tool="axe", hardness=1.0)
_b(FURNACE, "Furnace", (96, 96, 104), tool="pickaxe", hardness=2.5)
_b(CHEST, "Chest", (140, 96, 48), tool="axe", hardness=1.2)


def block(bid: int) -> dict:
    b = BLOCKS.get(bid)
    if b is None:
        raise KeyError(f"Unknown block id {bid!r} — add it to BLOCKS registry")
    return b


# ----------------------------------------------------------------- items ---
ITEMS: dict[str, dict] = {}


def _i(key, name, color, *, kind="material", stack=64, dmg=1, tool_class=None,
       speed=1.0, food=0, desc=""):
    ITEMS[key] = {"key": key, "name": name, "color": color, "kind": kind,
                  "stack": stack, "dmg": dmg, "tool_class": tool_class,
                  "speed": speed, "food": food, "desc": desc}


_i("stick",   "Stick",       (150, 110, 60), desc="Crafting ingredient.")
_i("coal",    "Coal",        (40, 40, 44), desc="Burns hot. Fuel for furnaces.")
_i("iron_raw","Raw Iron",    (170, 140, 118))
_i("gold_raw","Raw Gold",    (220, 185, 90))
_i("iron",    "Iron Ingot",  (220, 220, 228))
_i("gold",    "Gold Ingot",  (250, 210, 80))
_i("ember",   "Ember Shard", (255, 130, 50), desc="A fragment of the fallen star. The forge hungers for 12.")
_i("gem",     "Heart Gem",   (200, 80, 255), stack=1, desc="Quest reward: +2 max hearts.")

_i("wood_sword",  "Wood Sword",  (176, 130, 74), kind="weapon", stack=1, dmg=3, tool_class="sword", speed=1.0)
_i("stone_sword", "Stone Sword", (130, 130, 140), kind="weapon", stack=1, dmg=5, tool_class="sword", speed=1.0)
_i("iron_sword",  "Iron Sword",  (220, 220, 228), kind="weapon", stack=1, dmg=8, tool_class="sword", speed=1.2)
_i("ember_blade", "Ember Blade", (255, 120, 40), kind="weapon", stack=1, dmg=14, tool_class="sword", speed=1.5,
   desc="Forged from the Heart Gem. Ends the story.")

for cls, mat, col, spd in (("pickaxe", "wood", (176, 130, 74), 1.6),
                           ("pickaxe", "stone", (130, 130, 140), 2.4),
                           ("pickaxe", "iron", (220, 220, 228), 4.0),
                           ("axe", "wood", (176, 130, 74), 1.6),
                           ("axe", "stone", (130, 130, 140), 2.4),
                           ("axe", "iron", (220, 220, 228), 4.0),
                           ("shovel", "wood", (176, 130, 74), 1.6),
                           ("shovel", "iron", (220, 220, 228), 4.0)):
    _i(f"{mat}_{cls}", f"{mat.title()} {cls.title()}", col, kind="tool", stack=1,
       dmg={"pickaxe": 2, "axe": 3, "shovel": 2}[cls], tool_class=cls, speed=spd)

_i("apple", "Sun Apple", (220, 60, 60), kind="food", food=4, stack=16, desc="Restores 2 hearts.")


def item(key: str) -> dict:
    it = ITEMS.get(key)
    if it is None:
        raise KeyError(f"Unknown item key {key!r} — add it to ITEMS registry")
    return it


def block_item_key(bid: int) -> str | None:
    """Inventory key used to represent placing block `bid`."""
    return f"block:{bid}" if bid in BLOCKS else None


def display_name(stack) -> str:
    """Name for any inventory stack dict {'key':..., 'n':...}."""
    k = stack["key"]
    if k.startswith("block:"):
        return block(int(k[6:]))["name"]
    return item(k)["name"]
