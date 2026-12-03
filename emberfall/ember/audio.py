"""Procedural audio — zero asset files, works offline on Windows/macOS/Linux.

Bug fix vs old build: the HTML version crashed when AudioContext was created
before any user gesture (autoplay policy) and never recovered. Here audio is
lazily initialised inside the first key/mouse event and every call is wrapped
so a broken audio device degrades to silence instead of crashing the game.
"""
from __future__ import annotations

import math
import os
import random
import numpy as np

os.environ.setdefault("PYGAME_HIDE_SUPPORT_PROMPT", "1")
import pygame  # noqa: E402

_RATE = 22050
_MIXED = None


def init():
    global _MIXED
    if _MIXED is not None:
        return True
    try:
        pygame.mixer.pre_init(_RATE, -16, 2, 256)
        pygame.mixer.init(_RATE, -16, 2, 256)
        _MIXED = True
        return True
    except pygame.error:
        _MIXED = False
        return False


def _vol(settings: dict, which: str) -> float:
    return max(0.0, min(1.0, settings.get("master_volume", 0.8) * settings.get(which, 1.0)))


def _play_buf(buf: np.ndarray, vol: float):
    if _MIXED is not True or vol <= 0.001:
        return
    try:
        s = np.clip(buf * vol, -1.0, 1.0)
        pcm = (s * 32767).astype("<i2")
        if pcm.ndim == 1:
            pcm = np.column_stack([pcm, pcm])
        snd = pygame.sndarray.make_sound(np.ascontiguousarray(pcm))
        snd.play()
    except (pygame.error, ValueError):
        pass


def _mix(*parts):
    """Sum buffers of differing lengths (zero-padded) — fixes the broadcast
    crash when combining e.g. a 0.09 s noise burst with a 0.05 s click."""
    n = max(len(p) for p in parts)
    out = np.zeros(n, dtype=np.float32)
    for p in parts:
        out[:len(p)] += p
    return out


def _tone(f0, f1, dur, kind="sine", vol=0.5, decay=6.0, seed=None):
    n = max(1, int(_RATE * dur))
    t = np.arange(n) / _RATE
    ph = 2 * math.pi * (f0 * t + (f1 - f0) * t * t / (2 * dur)) if f1 != f0 else 2 * math.pi * f0 * t
    if kind == "square":
        w = np.sign(np.sin(ph))
    elif kind == "saw":
        w = 2 * ((ph / (2 * math.pi)) % 1.0) - 1
    elif kind == "noise":
        rng = np.random.default_rng(seed)
        w = rng.standard_normal(n)
    else:
        w = np.sin(ph)
    env = np.exp(-decay * t) * min(1.0, n / (_RATE * 0.005))
    return (w * env).astype(np.float32)


# ------------------------------------------------------------------ sfx ---
def dig(material: str, settings: dict):
    base = {"dirt": 90, "stone": 160, "wood": 120, "sand": 70, "glass": 400}.get(material, 110)
    buf = _mix(_tone(base, base * 0.6, 0.09, "noise", decay=40), 0.4 * _tone(base, base, 0.05, "square", decay=30))
    _play_buf(buf.astype(np.float32), 0.35 * _vol(settings, "sfx_volume"))


def place(settings: dict):
    _play_buf(_tone(300, 220, 0.08, "square", decay=25), 0.3 * _vol(settings, "sfx_volume"))


def step(material: str, settings: dict):
    v = 0.10 * _vol(settings, "sfx_volume")
    if material in ("grass", "dirt", "snow"):
        _play_buf(_tone(60, 40, 0.05, "noise", decay=50), v)
    elif material == "stone":
        _play_buf(_tone(120, 90, 0.04, "noise", decay=60), v)
    else:
        _play_buf(_tone(90, 70, 0.045, "noise", decay=55), v * 0.8)


def jump(settings: dict):
    _play_buf(_tone(180, 260, 0.09, "sine", decay=18), 0.22 * _vol(settings, "sfx_volume"))


def hurt(settings: dict):
    _play_buf(_tone(220, 90, 0.25, "saw", decay=9), 0.4 * _vol(settings, "sfx_volume"))


def pickup(settings: dict):
    _play_buf(_tone(660, 990, 0.10, "sine", decay=14), 0.3 * _vol(settings, "sfx_volume"))


def craft(settings: dict):
    _play_buf(_mix(_tone(440, 660, 0.12, "triangle", decay=12), _tone(330, 495, 0.12, "sine", decay=12)),
              0.35 * _vol(settings, "sfx_volume"))


def smelt(settings: dict):
    _play_buf(_tone(500, 800, 0.3, "noise", decay=5), 0.3 * _vol(settings, "sfx_volume"))


def quest(settings: dict):
    buf = np.concatenate([_tone(523, 523, 0.14, "sine", decay=4),
                          _tone(659, 659, 0.14, "sine", decay=4),
                          _tone(784, 784, 0.22, "sine", decay=5)])
    _play_buf(buf.astype(np.float32), 0.4 * _vol(settings, "sfx_volume"))


def win(settings: dict):
    notes = [523, 659, 784, 1047, 784, 1047, 1319]
    parts = [_tone(f, f, 0.18, "square", decay=5) for f in notes]
    _play_buf(np.concatenate(parts).astype(np.float32), 0.4 * _vol(settings, "sfx_volume"))


def death(settings: dict):
    _play_buf(_tone(300, 60, 0.9, "saw", decay=3), 0.4 * _vol(settings, "sfx_volume"))


def click(settings: dict):
    _play_buf(_tone(880, 880, 0.03, "square", decay=60), 0.2 * _vol(settings, "sfx_volume"))


# ---------------------------------------------------------------- music ---
_music_on = False
_music_thread = None


def start_music(settings: dict):
    """Simple generative ambient loop on a background thread (non-blocking)."""
    global _music_on, _music_thread
    if _MIXED is not True or _music_on:
        return
    _music_on = True
    import threading

    def loop():
        scale = [220.0, 246.9, 293.7, 329.6, 392.0, 440.0, 493.9, 587.3]
        while _music_on:
            v = _vol(settings, "music_volume") * 0.16
            f = random.choice(scale)
            buf = _mix(_tone(f, f, 1.6, "sine", decay=1.2), 0.5 * _tone(f / 2, f / 2, 1.6, "sine", decay=0.9))
            _play_buf(buf.astype(np.float32), v)
            pygame.time.wait(int(random.uniform(1400, 2600)))

    _music_thread = threading.Thread(target=loop, daemon=True)
    _music_thread.start()


def stop_music():
    global _music_on
    _music_on = False
