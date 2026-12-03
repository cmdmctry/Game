"""Persistent user settings and save paths.

Bugs fixed vs the old HTML build:
- Settings now actually persist between sessions (was silently failing when
  stored JSON was corrupt; now validated + atomic write).
- Save directory is per-user and OS-appropriate (Windows / macOS / Linux),
  created on demand, never crashes if unwritable (falls back to temp dir).
"""
from __future__ import annotations

import json
import os
import sys
import tempfile

APP_NAME = "Emberfall"
SAVE_VERSION = 3  # bump when save format changes; older saves are rejected cleanly


def _user_dir() -> str:
    if sys.platform.startswith("win"):
        base = os.environ.get("APPDATA") or os.path.expanduser("~")
        return os.path.join(base, APP_NAME)
    if sys.platform == "darwin":
        return os.path.join(os.path.expanduser("~/Library/Application Support"), APP_NAME)
    return os.path.join(os.environ.get("XDG_DATA_HOME", os.path.expanduser("~/.local/share")), APP_NAME.lower())


_DIR_CANDIDATES = [_user_dir(), os.path.join(os.getcwd(), "." + APP_NAME.lower() + "-data")]


def data_dir() -> str:
    for d in _DIR_CANDIDATES:
        try:
            os.makedirs(d, exist_ok=True)
            probe = os.path.join(d, ".write-probe")
            with open(probe, "w") as f:
                f.write("x")
            os.remove(probe)
            return d
        except OSError:
            continue
    return tempfile.mkdtemp(prefix="emberfall-")


DEFAULTS = {
    "seed": "",                # "" => random each new world
    "render_scale": 1.0,       # internal resolution multiplier (perf knob)
    "master_volume": 0.8,      # 0..1
    "sfx_volume": 0.9,
    "music_volume": 0.6,
    "mouse_sensitivity": 1.0,
    "invert_y": False,
    "show_fps": False,
    "bobbing": True,
    "fov": 75,                 # degrees for the fake-3D projection
    "autosave_minutes": 2,     # 0 disables autosave
    "name": "Wanderer",
}

_cache: dict | None = None


def load_settings() -> dict:
    global _cache
    if _cache is not None:
        return _cache
    path = os.path.join(data_dir(), "settings.json")
    s = dict(DEFAULTS)
    try:
        with open(path, "r", encoding="utf-8") as f:
            raw = json.load(f)
        if isinstance(raw, dict):
            for k in DEFAULTS:
                if k not in raw:
                    continue
                want, got = type(DEFAULTS[k]), type(raw[k])
                if want is got:
                    s[k] = raw[k]
                elif isinstance(raw[k], (int, float)) and isinstance(DEFAULTS[k], (int, float)):
                    s[k] = want(raw[k])
                elif want is bool:
                    s[k] = bool(raw[k])
    except (OSError, ValueError):
        pass  # corrupt/missing file => defaults, never crash
    _clamp(s)
    _cache = s
    return s


def _clamp(s: dict) -> None:
    s["render_scale"] = min(2.0, max(0.5, float(s["render_scale"])))
    for k in ("master_volume", "sfx_volume", "music_volume"):
        s[k] = min(1.0, max(0.0, float(s[k])))
    s["mouse_sensitivity"] = min(3.0, max(0.2, float(s["mouse_sensitivity"])))
    s["fov"] = min(100, max(55, int(s["fov"])))
    s["autosave_minutes"] = min(30, max(0, int(s["autosave_minutes"])))


def save_settings() -> None:
    """Atomic write so a crash mid-save can't wipe settings."""
    s = load_settings()
    _clamp(s)
    path = os.path.join(data_dir(), "settings.json")
    tmp = path + ".tmp"
    try:
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(s, f, indent=1)
        os.replace(tmp, path)
    except OSError:
        pass


def set_setting(key: str, value) -> None:
    s = load_settings()
    if key in DEFAULTS:
        s[key] = value
        save_settings()
