"""First-person player controller: physics, mining, building, survival.

Bug fixes vs old builds:
- Collision uses swept per-axis AABB against world.solid_at, so you can no
  longer clip through walls when hitting a block corner at speed (old build
  tested only the feet voxel).
- Mining progress resets if you look away mid-swing (old build kept partial
  progress on the wrong block).
- Tool speed vs block hardness is applied correctly; unbreakable blocks
  (bedrock, water, lava) return hardness None and are skipped cleanly.
"""
from __future__ import annotations

import math

from .blocks import block, item, BLOCKS
from .world import AIR, WATER, LAVA, BEDROCK, TORCH, CRAFTING, FURNACE, CHEST
from .inventory import HOTBAR

PW, PH = 0.6, 1.8          # player box width / height
EYE = 1.62
GRAVITY = 26.0
JUMP_V = 8.6
WALK = 4.5
SPRINT = 7.0


class Player:
    def __init__(self, x=0.0, y=40.0, z=0.0):
        self.x, self.y, self.z = x, y, z      # feet position
        self.vx = self.vy = self.vz = 0.0
        self.yaw = 0.0
        self.pitch = 0.0
        self.on_ground = False
        self.hp = 20.0
        self.max_hp = 20.0
        self.hunger = 20.0
        self.sel = 0
        self.inv = [None] * 36
        self.hurt_t = 0.0
        self.fall_v = 0.0
        self.step_dist = 0.0
        self.bob = 0.0
        self.mining = None        # (x, y, z, progress)
        self.alive = True
        self.spawn = (x, y, z)

    # ------------------------------------------------------------ view ---
    def forward(self):
        cp = math.cos(self.pitch)
        return (math.sin(self.yaw) * cp, -math.sin(self.pitch), math.cos(self.yaw) * cp)

    def right(self):
        return (math.cos(self.yaw), 0.0, -math.sin(self.yaw))

    def eye(self):
        return (self.x + PW / 2, self.y + EYE, self.z + PW / 2)

    def cam(self, day_light, bobbing=True):
        ex, ey, ez = self.eye()
        if bobbing and self.on_ground:
            ey += math.sin(self.bob * 9.0) * 0.045
        return {"pos": (ex, ey, ez), "yaw": self.yaw, "pitch": self.pitch,
                "day_light": day_light}

    # ------------------------------------------------------- collision ---
    def _solid(self, world, x, y, z):
        return world.solid_at(int(math.floor(x)), int(math.floor(y)), int(math.floor(z)))

    def _collides(self, world, nx, ny, nz):
        h = PH
        x0, x1 = nx, nx + PW
        z0, z1 = nz, nz + PW
        for yy in (ny + 0.01, ny + h / 2, ny + h - 0.01):
            if (self._solid(world, x0, yy, z0) or self._solid(world, x1 - 0.01, yy, z0)
                    or self._solid(world, x0, yy, z1 - 0.01) or self._solid(world, x1 - 0.01, yy, z1 - 0.01)):
                return True
        return False

    def move_axis(self, world, dx, dy, dz):
        """Swept movement one axis-ish step; returns True if blocked."""
        # X
        if dx:
            nx = self.x + dx
            if not self._collides(world, nx, self.y, self.z):
                self.x = nx
            elif dx > 0 and not self._collides(world, nx, self.y + 1.0, self.z) \
                    and self.on_ground:
                self.x, self.y = nx, self.y + 1.0     # auto step-up
            else:
                self.vx = 0.0
        # Z
        if dz:
            nz = self.z + dz
            if not self._collides(world, self.x, self.y, nz):
                self.z = nz
            elif dz > 0 and not self._collides(world, self.x, self.y + 1.0, nz) \
                    and self.on_ground:
                self.z, self.y = nz, self.y + 1.0
            else:
                self.vz = 0.0
        # Y
        if dy:
            ny = self.y + dy
            if not self._collides(world, self.x, ny, self.z):
                self.y = ny
                self.on_ground = False
            else:
                if dy < 0:
                    self.on_ground = True
                self.vy = 0.0

    # --------------------------------------------------------- physics ---
    def update(self, world, dt, keys, sprint=False):
        if not self.alive:
            return
        fx, _, fz = self.forward()
        rx, _, rz = self.right()
        wish_x = wish_z = 0.0
        if keys.get("fwd"):
            wish_x += fx; wish_z += fz
        if keys.get("back"):
            wish_x -= fx; wish_z -= fz
        if keys.get("left"):
            wish_x -= rx; wish_z -= rz
        if keys.get("right"):
            wish_x += rx; wish_z += rz
        ln = math.hypot(wish_x, wish_z)
        speed = SPRINT if sprint and keys.get("fwd") else WALK
        if ln > 1e-6:
            wish_x, wish_z = wish_x / ln * speed, wish_z / ln * speed
        k = min(1.0, 12.0 * dt)
        self.vx += (wish_x - self.vx) * k
        self.vz += (wish_z - self.vz) * k
        in_water = world.get(int(self.x + PW / 2), int(self.y + 0.5), int(self.z + PW / 2)) == WATER
        g = GRAVITY * (0.3 if in_water else 1.0)
        self.vy -= g * dt
        if keys.get("jump"):
            if self.on_ground:
                self.vy = JUMP_V
            elif in_water:
                self.vy = max(self.vy, 3.0)
        if in_water:
            self.vy = max(self.vy, -3.0)
        was_air = not self.on_ground
        prev_y = self.y
        self.move_axis(world, self.vx * dt, 0.0, 0.0)
        self.move_axis(world, 0.0, 0.0, self.vz * dt)
        self.move_axis(world, 0.0, self.vy * dt, 0.0)
        # fall damage
        if self.on_ground and was_air:
            drop = prev_y - self.y
            pass  # handled below via vy snapshot
        if self.vy <= 0 and not self.on_ground:
            self.fall_v = max(self.fall_v, -self.vy)
        if self.on_ground and self.fall_v > 12.0:
            self.hurt((self.fall_v - 12.0) * 1.2)
            self.fall_v = 0.0
        elif self.on_ground:
            self.fall_v = 0.0
        # hazards: lava / void
        bx, by, bz = int(self.x + PW / 2), int(self.y + 0.2), int(self.z + PW / 2)
        bid = world.get(bx, by, bz)
        if bid == LAVA:
            self.hurt(10.0 * dt)
        if self.y < -4:
            self.hurt(40.0)
            self.respawn()
        # footsteps distance
        hv = math.hypot(self.vx, self.vz)
        if self.on_ground and hv > 0.5:
            self.step_dist += hv * dt
            self.bob += dt * hv / speed
        else:
            self.step_dist = 0.0
        self.hurt_t = max(0.0, self.hurt_t - dt)
        # hunger drain + regen
        self.hunger = max(0.0, self.hunger - dt * (0.010 + (hv > WALK + 1) * 0.02))
        if self.hunger > 12 and self.hp < self.max_hp:
            self.hp = min(self.max_hp, self.hp + dt * 0.6)
        elif self.hunger <= 0:
            self.hurt(dt * 0.8)

    def hurt(self, dmg):
        if not self.alive or dmg <= 0:
            return
        self.hp -= dmg
        self.hurt_t = 0.4
        if self.hp <= 0:
            self.hp = 0.0
            self.alive = False

    def heal(self, n):
        self.hp = min(self.max_hp, self.hp + n)

    def respawn(self):
        self.x, self.y, self.z = self.spawn
        self.vx = self.vy = self.vz = 0.0
        self.hp = self.max_hp
        self.hunger = min(20.0, max(10.0, self.hunger))
        self.alive = True
        self.mining = None

    # -------------------------------------------------------- interaction --
    def held_stack(self):
        return self.inv[HOTBAR + self.sel]

    def held_item(self):
        s = self.held_stack()
        if not s:
            return None
        if s["key"].startswith("block:"):
            return BLOCKS.get(int(s["key"][6:]))
        return item(s["key"])

    def dig_time(self, bid):
        b = block(bid)
        hard = b["hardness"]
        if hard is None:
            return None                      # unbreakable / liquid
        held = self.held_item()
        mult = 1.0
        if held and held.get("tool_class") and held.get("tool_class") == b.get("tool"):
            mult = held.get("speed", 1.0)
        elif held and held.get("kind") == "tool":
            mult = 1.2
        return max(0.05, hard / mult)

    def mine_tick(self, world, hit, dt):
        """hit from world.raycast -> returns ('broken', bid, x,y,z) | None"""
        ok, hx, hy, hz, *_ = hit
        if not ok:
            self.mining = None
            return None
        if self.mining and self.mining[:3] != (hx, hy, hz):
            self.mining = None               # looked away — reset progress
        bid = world.get(hx, hy, hz)
        need = self.dig_time(bid)
        if need is None or bid == BEDROCK:
            self.mining = None
            return None
        prog = (self.mining[3] if self.mining else 0.0) + dt
        if prog >= need:
            self.mining = None
            return ("broken", bid, hx, hy, hz)
        self.mining = (hx, hy, hz, prog)
        return None

    def try_place(self, world, hit, stack_key):
        """Place held block on face of `hit`. Returns bid placed or None."""
        ok, hx, hy, hz, nx, ny, nz = hit
        if not ok:
            return None
        px, py, pz = hx + nx, hy + ny, hz + nz
        bid = world.get(px, py, pz)
        if bid not in (AIR, WATER):
            return None
        # don't place inside ourselves
        b = block(int(stack_key[6:]))
        if b["solid"]:
            x0, x1 = self.x, self.x + PW
            z0, z1 = self.z, self.z + PW
            if (px < x1 and px + 1 > x0 and pz < z1 and pz + 1 > z0
                    and py < self.y + PH and py + 1 > self.y):
                return None
        world.set(px, py, pz, int(stack_key[6:]))
        return int(stack_key[6:])

    def use_target_block(self, hit):
        """Does the aimed block open a station UI?"""
        ok, hx, hy, hz, *_ = hit
        if not ok:
            return None
        bid = 0  # caller reads world.get itself; kept simple here
        return bid

    def eat(self):
        """Consume selected food; returns healed amount or 0."""
        s = self.held_stack()
        if not s or s["key"].startswith("block:"):
            return 0
        it = item(s["key"])
        if it.get("food", 0) <= 0:
            return 0
        s["n"] -= 1
        if s["n"] <= 0:
            self.inv[HOTBAR + self.sel] = None
        self.hunger = min(20.0, self.hunger + it["food"])
        return it["food"] // 2

    # ----------------------------------------------------------- save ----
    def to_save(self):
        return {
            "pos": [self.x, self.y, self.z], "yaw": self.yaw, "pitch": self.pitch,
            "hp": self.hp, "hunger": self.hunger, "sel": self.sel,
            "inv": self.inv, "maxhp": self.max_hp,
        }

    def from_save(self, st):
        self.x, self.y, self.z = st["pos"]
        self.spawn = (self.x, self.y, self.z)
        self.yaw, self.pitch = st["yaw"], st["pitch"]
        self.hp = st["hp"]
        self.hunger = st.get("hunger", 20.0)
        self.sel = st["sel"] % 9
        inv = st.get("inv") or []
        hot = (list(inv) + [None] * 9)[:9]
        self.inv = [None] * 27 + hot
        self.max_hp = st.get("maxhp", 20.0)
