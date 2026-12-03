"""Save/load with versioning, validation and atomic writes.

Bug fixes vs old build:
- Old build crashed on load when a save referenced removed content or had a
  corrupt JSON blob. Here every field is validated; unknown/out-of-range data
  is dropped safely and a corrupt file never prevents booting to the title.
- Atomic write (tmp + os.replace) so power loss mid-save can't corrupt saves.
- Versioned format: incompatible versions are reported cleanly, not crashed on.
"""
from __future__ import annotations

import json
import os
import time

from .settings import SAVE_VERSION, data_dir

SLOT = "save1.json"


def _path(slot: str = SLOT) -> str:
    return os.path.join(data_dir(), slot)


def has_save(slot: str = SLOT) -> bool:
    return os.path.isfile(_path(slot))


def write_save(state: dict, slot: str = SLOT) -> tuple[bool, str]:
    """Returns (ok, message). Never raises."""
    state = dict(state)
    state["version"] = SAVE_VERSION
    state["saved_at"] = time.time()
    p = _path(slot)
    tmp = p + ".tmp"
    try:
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(state, f)
        os.replace(tmp, p)
        return True, "Game saved."
    except (OSError, TypeError, ValueError) as e:
        try:
            os.remove(tmp)
        except OSError:
            pass
        return False, f"Save failed: {e}"


def read_save(slot: str = SLOT) -> dict | None:
    """Validated load. Returns None (and keeps game bootable) on any problem."""
    p = _path(slot)
    try:
        with open(p, "r", encoding="utf-8") as f:
            st = json.load(f)
    except FileNotFoundError:
        return None
    except (OSError, ValueError):
        return None
    if not isinstance(st, dict):
        return None
    v = st.get("version", 0)
    if not isinstance(v, int) or v > SAVE_VERSION:
        return None  # newer save than this build understands — refuse cleanly
    if v < SAVE_VERSION - 1:
        return None  # too old
    # ---- validate required fields; drop anything malformed ----
    def vec3(x, cast=float):
        return (isinstance(x, (list, tuple)) and len(x) == 3
                and all(isinstance(c, (int, float)) for c in x))

    checks = {
        "pos": lambda s: vec3(s.get("pos")),
        "yaw": lambda s: isinstance(s.get("yaw"), (int, float)),
        "pitch": lambda s: isinstance(s.get("pitch"), (int, float)),
        "hp": lambda s: isinstance(s.get("hp"), (int, float)) and 0 < s["hp"] <= 40,
        "inv": lambda s: isinstance(s.get("inv"), list),
        "sel": lambda s: isinstance(s.get("sel"), int) and 0 <= s["sel"] < len(s.get("inv", [])),
        "seed": lambda s: isinstance(s.get("seed"), str),
        "diffs": lambda s: isinstance(s.get("diffs"), list) and all(
            isinstance(d, (list, tuple)) and len(d) == 4
            and all(isinstance(c, (int, float)) for c in d) for d in s["diffs"]),
        "goals": lambda s: isinstance(s.get("goals"), list),
        "day": lambda s: isinstance(s.get("day"), (int, float)),
        "time": lambda s: isinstance(s.get("time"), (int, float)),
        "kills": lambda s: isinstance(s.get("kills"), int) and s["kills"] >= 0,
        "mined": lambda s: isinstance(s.get("mined"), int) and s["mined"] >= 0,
        "placed": lambda s: isinstance(s.get("placed"), int) and s["placed"] >= 0,
    }
    for name, fn in checks.items():
        try:
            if not fn(st):
                return None
        except (KeyError, TypeError):
            return None
    # sanitize inventory entries against registry (fixes "missing item" crash)
    from .blocks import ITEMS, BLOCKS
    clean_inv = []
    for stack in st["inv"]:
        if not (isinstance(stack, dict) and isinstance(stack.get("key"), str)
                and isinstance(stack.get("n"), int) and stack["n"] > 0):
            continue
        k = stack["key"]
        ok = (k in ITEMS) or (k.startswith("block:") and k[6:].isdigit() and int(k[6:]) in BLOCKS)
        if ok:
            clean_inv.append({"key": k, "n": min(stack["n"], 999)})
    if len(clean_inv) != 9:  # hotbar must be exactly 9 slots
        clean_inv = (clean_inv + [None] * 9)[:9]
        clean_inv = [{"key": s["key"], "n": s["n"]} if s else None for s in clean_inv]
    st["inv"] = clean_inv
    return st


def delete_save(slot: str = SLOT) -> None:
    try:
        os.remove(_path(slot))
    except OSError:
        pass
