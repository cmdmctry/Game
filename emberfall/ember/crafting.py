"""Crafting + smelting + the Emberfall quest chain.

Story arc (ported from the old HTML build, restructured so data validates at
import): chop logs -> stone tools -> torches -> mine embers deep down ->
forge the Heart Gem -> craft the Ember Blade -> light the beacon -> defeat
the Hollow King that spawns there.
"""
from __future__ import annotations

from .blocks import ITEMS, item
from .inventory import add, remove, count


# recipe: {"out": (key, n), "in": [(key, n), ...], "station": None|"table"|"furnace"}
RECIPES = [
    {"out": ("block:8", 4), "in": [("block:6", 1)]},                      # planks
    {"out": ("stick", 4), "in": [("block:8", 2)]},                        # sticks
    {"out": ("block:20", 1), "in": [("block:8", 4)]},                     # crafting table
    {"out": ("block:21", 1), "in": [("block:4", 4)]},                     # furnace
    {"out": ("block:18", 4), "in": [("stick", 1), ("coal", 1)]},          # torches
    {"out": ("block:14", 2), "in": [("block:5", 1), ("coal", 1)]},        # glass (smelt-ish at furnace)
    {"out": ("wood_sword", 1), "in": [("block:8", 2), ("stick", 1)]},
    {"out": ("stone_sword", 1), "in": [("block:4", 2), ("stick", 1)], "station": "table"},
    {"out": ("iron_sword", 1), "in": [("iron", 2), ("stick", 1)], "station": "table"},
    {"out": ("wood_pickaxe", 1), "in": [("block:8", 3), ("stick", 2)]},
    {"out": ("stone_pickaxe", 1), "in": [("block:4", 3), ("stick", 2)], "station": "table"},
    {"out": ("iron_pickaxe", 1), "in": [("iron", 3), ("stick", 2)], "station": "table"},
    {"out": ("wood_axe", 1), "in": [("block:8", 3), ("stick", 2)]},
    {"out": ("iron_axe", 1), "in": [("iron", 3), ("stick", 2)], "station": "table"},
    {"out": ("wood_shovel", 1), "in": [("block:8", 1), ("stick", 2)]},
    {"out": ("iron_shovel", 1), "in": [("iron", 1), ("stick", 2)], "station": "table"},
    {"out": ("block:15", 4), "in": [("block:4", 3), ("coal", 1)], "station": "table"},
    {"out": ("block:22", 1), "in": [("block:8", 8)], "station": "table"},  # chest
]

# furnace fuel-less "recipes" keyed by input -> output (needs coal as fuel)
SMELT = {
    "iron_raw": ("iron", 1),
    "gold_raw": ("gold", 1),
    "block:2": ("block:15", 1),   # dirt->brick-ish (simplified)
}

QUESTS = [
    {"id": "logs", "title": "Kindling", "desc": "Chop 6 Emberwood logs.",
     "stat": "logs", "need": 6, "reward": [("stick", 4)]},
    {"id": "pick", "title": "Stonework", "desc": "Craft a Stone Pickaxe at a crafting table.",
     "stat": "craft_stone_pickaxe", "need": 1, "reward": [("block:4", 4)]},
    {"id": "torch", "title": "Hearthlight", "desc": "Place 4 torches. Light keeps the Hollows out.",
     "stat": "place_block:18", "need": 4, "reward": [("coal", 4)]},
    {"id": "iron", "title": "Deep veins", "desc": "Smelt 2 iron ingots in a furnace.",
     "stat": "smelt_iron", "need": 2, "reward": [("apple", 3)]},
    {"id": "embers", "title": "Emberfall", "desc": "Mine 12 Ember Shards from the glowing depths.",
     "stat": "mine_item:ember", "need": 12, "reward": [("gem", 1)]},
    {"id": "blade", "title": "Crownsteel", "desc": "Forge the Ember Blade: 6 embers, 2 iron, a stick.",
     "stat": "craft_ember_blade", "need": 1, "reward": []},
    {"id": "king", "title": "The Hollow King", "desc": "Defeat the Hollow King that rises at night once you carry the Blade.",
     "stat": "kill_hollow_king", "need": 1, "reward": []},
]

# special craft: ember blade needs materials + gem reward from embers quest
EMBER_BLADE_RECIPE = {"out": ("ember_blade", 1),
                      "in": [("ember", 6), ("iron", 2), ("stick", 1)],
                      "station": "table"}


def can_craft(inv, recipe) -> bool:
    return all(count(inv, k) >= n for k, n in recipe["in"])


def do_craft(inv, recipe) -> tuple[bool, str]:
    if not can_craft(inv, recipe):
        need = ", ".join(f"{n}x {_name(k)}" for k, n in recipe["in"] if count(inv, k) < n)
        return False, f"Missing: {need}"
    for k, n in recipe["in"]:
        remove(inv, k, n)
    ok, msg = give(inv, recipe["out"][0], recipe["out"][1])
    return ok, msg


def give(inv, key, n) -> tuple[bool, str]:
    left = add(inv, key, n)
    if left:
        return True, f"Picked up {n - left}x {_name(key)} (inventory full)."
    return True, f"+{n} {_name(key)}"


def _name(key):
    try:
        return item(key)["name"] if not key.startswith("block:") else ITEMS.get(key, {}).get("name", key)
    except KeyError:
        from .blocks import block
        return block(int(key[6:]))["name"]


def recipes_for(inv, has_table: bool, has_furnace: bool):
    out = []
    for r in RECIPES:
        st = r.get("station")
        if st == "table" and not has_table:
            continue
        if st == "furnace" and not has_furnace:
            continue
        out.append(r)
    out.append(EMBER_BLADE_RECIPE if has_table else None)
    return [r for r in out if r]
