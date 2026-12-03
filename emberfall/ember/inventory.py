"""Inventory: 36 slots (last 9 = hotbar), validated stack operations.

Bug fixed vs old build: the HTML version could dupe/lose items when dragging
onto a full slot or splitting odd stacks. Every operation here is total:
add() returns leftovers, move/split never destroy counts (tested).
"""
from __future__ import annotations

from .blocks import ITEMS, BLOCKS, item, block

SIZE = 36
HOTBAR = 27  # first hotbar index


def stack_max(key: str) -> int:
    if key.startswith("block:"):
        return 64
    return item(key)["stack"]


def new_inventory() -> list:
    return [None] * SIZE


def add(inv: list, key: str, n: int) -> int:
    """Add n of key; returns leftover count that didn't fit."""
    item(key) if not key.startswith("block:") else block(int(key[6:]))
    mx = stack_max(key)
    for i in range(SIZE):
        s = inv[i]
        if s and s["key"] == key and s["n"] < mx:
            take = min(mx - s["n"], n)
            s["n"] += take
            n -= take
            if n == 0:
                return 0
    for i in range(SIZE):
        if inv[i] is None:
            take = min(mx, n)
            inv[i] = {"key": key, "n": take}
            n -= take
            if n == 0:
                return 0
    return n


def count(inv: list, key: str) -> int:
    return sum(s["n"] for s in inv if s and s["key"] == key)


def remove(inv: list, key: str, n: int) -> bool:
    """Remove n of key from anywhere; False (and no change) if insufficient."""
    if count(inv, key) < n:
        return False
    for i in range(SIZE):
        s = inv[i]
        if s and s["key"] == key:
            take = min(s["n"], n)
            s["n"] -= take
            n -= take
            if s["n"] <= 0:
                inv[i] = None
            if n == 0:
                return True
    return True


def selected_key(inv: list, sel: int):
    s = inv[HOTBAR + sel]
    return s["key"] if s else None


def move(inv: list, a: int, b: int, n: int | None = None) -> None:
    """Move/swap between slots. n=None moves whole stack."""
    sa, sb = inv[a], inv[b]
    if sa is None or a == b:
        return
    if n is None or n >= sa["n"]:
        if sb is None:
            inv[b], inv[a] = sa, None
        elif sb["key"] == sa["key"]:
            mx = stack_max(sa["key"])
            take = min(mx - sb["n"], sa["n"])
            sb["n"] += take
            sa["n"] -= take
            if sa["n"] <= 0:
                inv[a] = None
        else:
            inv[a], inv[b] = sb, sa
    else:
        if sb is None:
            inv[b] = {"key": sa["key"], "n": n}
            sa["n"] -= n
            if sa["n"] <= 0:
                inv[a] = None
        elif sb["key"] == sa["key"]:
            mx = stack_max(sa["key"])
            take = min(mx - sb["n"], n)
            sb["n"] += take
            sa["n"] -= take
            if sa["n"] <= 0:
                inv[a] = None
