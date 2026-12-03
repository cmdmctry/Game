"""Mobs: Hollows (night stalkers) and the Hollow King (final boss).

Simple, cheap AI (no pathfinding — direct steering with obstacle step-up),
torch-light avoidance, day burn-off. All numbers deterministic; host-side
authoritative in multiplayer (clients only receive positions).
"""
from __future__ import annotations

import math
import random


class Mob:
    def __init__(self, kind: str, x: float, y: float, z: float, rng=None):
        self.kind = kind
        self.x, self.y, self.z = x, y, z
        self.vx = self.vy = self.vz = 0.0
        self.hp = 10 if kind == "hollow" else 60
        self.max_hp = self.hp
        self.rng = rng or random.Random(hash((kind, int(x), int(z))) & 0xFFFF)
        self.attack_cd = 0.0
        self.hurt_t = 0.0
        self.burn = 0.0
        self.dead = False
        self.death_t = 0.0
        self.ground = False

    # ---- physics --------------------------------------------------------
    def step(self, dt, world, target, light_at):
        if self.dead:
            self.death_t += dt
            return
        self.attack_cd = max(0.0, self.attack_cd - dt)
        self.hurt_t = max(0.0, self.hurt_t - dt)
        speed = 3.4 if self.kind == "hollow" else 2.6
        dx = target[0] - self.x
        dy = target[1] - self.y
        dz = target[2] - self.z
        dist = math.sqrt(dx * dx + dz * dz) or 1e-6
        # flee torch light for hollows
        fear = 0.0
        if self.kind == "hollow":
            l = light_at(int(self.x), int(self.y) + 1, int(self.z))
            if l >= 12:
                fear = 1.0
        if fear:
            mx, mz = -dx / dist, -dz / dist
        else:
            mx, mz = dx / dist, dz / dist
        acc = speed * (1.6 if self.kind == "hollow_king" else 1.0)
        self.vx += (mx * speed - self.vx) * min(1.0, acc * dt)
        self.vz += (mz * speed - self.vz) * min(1.0, acc * dt)
        # integrate with gravity + very simple collision
        self.vy -= 22.0 * dt
        nx = self.x + self.vx * dt
        nz = self.z + self.vz * dt
        ny = self.y + self.vy * dt
        if not world.solid_at(int(nx), int(self.y + 0.5), int(nz)):
            self.x, self.z = nx, nz
        else:
            # try step up one block
            if not world.solid_at(int(nx), int(self.y + 1.5), int(nz)) and self.ground:
                self.x, self.z = nx, nz
                self.y += 1.0
            else:
                self.vx *= 0.2
                self.vz *= 0.2
        if world.solid_at(int(self.x), int(ny), int(self.z)):
            if self.vy < 0:
                self.ground = True
            self.vy = 0.0
        else:
            self.y = ny
            self.ground = False
        # king stomps: shockwave damage handled by game loop via near check

    def hurt(self, dmg):
        self.hp -= dmg
        self.hurt_t = 0.25
        if self.hp <= 0:
            self.dead = True
            return True
        return False


def spawn_hollows(world, center, n, day_light, existing):
    """Spawn hollows in dark spots around the ring 18..30 blocks out."""
    out = []
    if day_light > 0.5:
        return out
    rng = random.Random()
    for _ in range(n):
        if len(existing) >= 8:
            break
        a = rng.uniform(0, math.tau)
        r = rng.uniform(18, 30)
        x = center[0] + math.cos(a) * r
        z = center[2] + math.sin(a) * r
        y = world.surface_y(int(x), int(z)) + 1
        if y < 4:
            continue
        m = Mob("hollow", x, y, z, rng)
        out.append(m)
    return out
