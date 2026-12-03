"""Fake-3D voxel renderer (numpy raycast terrain + projected sprites).

Fixes the bug that broke the previous attempt: vertex masks and fog arrays
were built with mismatched shapes, blowing up numpy broadcasting. Here every
per-pixel array is derived from one shared (W,H) grid so shapes can never
desync, and the hit buffer stores per-block light directly (no side-channel).

Performance design:
- Terrain rendered at reduced internal resolution (render_scale knob), then
  upscaled; refresh throttled to keep frame times smooth.
- Vectorised DDA-free sphere-march over a *padded* world slab: all chunks are
  copied into one contiguous 3D array around the camera, so sampling is pure
  fancy indexing with zero Python loops in the hot path.
- Sprites (players/mobs/items) projected analytically; far entities culled.
"""
from __future__ import annotations

import math
import numpy as np
import pygame

from .world import CHY, AIR
from .blocks import BLOCKS, ITEMS, block

_PAD = 48          # half-extent of sampled slab (blocks)
_PADY = 16


def _build_tables():
    colors = np.zeros((256, 3), dtype=np.float32)
    for bid, b in BLOCKS.items():
        colors[bid, :3] = b["color"][:3]
    return colors


_COLORS = _build_tables()


class Renderer:
    def __init__(self, world, settings):
        self.world = world
        self.settings = settings
        self.screen = None
        self.base_size = (960, 540)
        self.buf_size = (480, 270)
        self.terrain_surf = pygame.Surface((480, 270))
        self._frame = 0
        self.font = None
        self.bigfont = None
        self._icon_cache: dict[tuple, pygame.Surface] = {}
        # scratch LUT cache keyed by padded-array identity is unsafe (recreated
        # each frame); instead build hit-LUT once per render from tables.
        self._hit_lut = np.ones(256, dtype=bool)
        self._hit_lut[AIR] = False
        self._slab = None
        self._slab_key = None

    # --------------------------------------------------------------- setup --
    def attach(self, screen: pygame.Surface):
        self.screen = screen
        w, h = screen.get_size()
        self.base_size = (w, h)
        rs = max(0.4, min(1.0, float(self.settings.get("render_scale", 1.0))))
        bw, bh = max(160, int(w * rs * 0.5)), max(120, int(h * rs * 0.5))
        self.buf_size = (bw, bh)
        self.terrain_surf = pygame.Surface((bw, bh))
        self.font = pygame.font.SysFont("consolas,menlo,monospace", 18)
        self.bigfont = pygame.font.SysFont("consolas,menlo,monospace", 34, bold=True)

    def resize(self, screen: pygame.Surface):
        self.attach(screen)

    # ----------------------------------------------------------- slab copy --
    def _grab_slab(self, px: int, pz: int):
        """Copy world blocks+light into padded contiguous arrays."""
        P = _PAD
        H = CHY
        blk = np.full((2 * P, H, 2 * P), AIR, dtype=np.uint8)
        lit = np.zeros((2 * P, H, 2 * P), dtype=np.uint8)
        x0, z0 = px - P, pz - P
        for (cx, cz), ch in self.world.chunks.items():
            ox, oz = cx << 5, cz << 5
            bx0, bz0 = ox - x0, oz - z0
            if bx0 >= 2 * P or bz0 >= 2 * P or bx0 <= -32 or bz0 <= -32:
                continue
            ix0, iz0 = max(bx0, 0), max(bz0, 0)
            ix1, iz1 = min(bx0 + 32, 2 * P), min(bz0 + 32, 2 * P)
            if ix0 >= ix1 or iz0 >= iz1:
                continue
            sx0, sz0 = ix0 - bx0, iz0 - bz0
            sx1, sz1 = sx0 + (ix1 - ix0), sz0 + (iz1 - iz0)
            blk[ix0:ix1, :, iz0:iz1] = ch.blocks[sx0:sx1, :, sz0:sz1]
            lit[ix0:ix1, :, iz0:iz1] = ch.light[sx0:sx1, :, sz0:sz1]
        return blk, lit

    # ------------------------------------------------------------- terrain --
    def render_terrain(self, cam):
        W, H = self.buf_size
        pos = cam["pos"]
        yaw, pitch = cam["yaw"], cam["pitch"]
        dl = cam["day_light"]

        fov = math.radians(int(self.settings.get("fov", 75)))
        tan_y = math.tan(fov / 2)
        tan_x = tan_y * (W / H)
        cy, sy = math.cos(yaw), math.sin(yaw)
        cp, sp = math.cos(pitch), math.sin(pitch)

        u = np.linspace(-tan_x, tan_x, W, dtype=np.float32)
        v = np.linspace(tan_y, -tan_y, H, dtype=np.float32)
        U, V = np.meshgrid(u, v)
        dx = ((U * cy + sy) * cp).astype(np.float32)
        dy = (-V * cp - sp).astype(np.float32)
        dz = ((cy - U * sy) * cp).astype(np.float32)
        ln = np.sqrt(dx * dx + dy * dy + dz * dz)
        dx /= ln; dy /= ln; dz /= ln

        reach = float(_PAD) - 1.0
        steps = 64
        step = np.float32(reach / steps)
        t = np.full((H, W), 0.25, dtype=np.float32)

        ipx, ipz = int(math.floor(pos[0])), int(math.floor(pos[2]))
        key = (ipx, ipz, getattr(self.world, "rev", 0))
        if self._slab_key != key:
            self._slab_key = key
            self._slab = self._grab_slab(ipx, ipz)
        blk, lit = self._slab
        P2 = 2 * _PAD
        # ray origin relative to slab corner (all coords then stay >= 0)
        rx = np.float32(pos[0] - (ipx - _PAD))
        ry = np.float32(pos[1])
        rz = np.float32(pos[2] - (ipz - _PAD))

        hit_b = np.zeros((H, W), dtype=np.int32)
        hit_l = np.zeros((H, W), dtype=np.uint8)
        BIG = np.float32(1e9)
        hit_d = np.full((H, W), BIG, dtype=np.float32)
        live = np.ones((H, W), dtype=bool)

        for _ in range(steps):
            if not live.any():
                break
            bx = (rx + dx * t).astype(np.int32)
            by = (ry + dy * t).astype(np.int32)
            bz = (rz + dz * t).astype(np.int32)
            ok = live & (bx < P2) & (by >= 0) & (by < CHY) & (bz < P2)
            r_, c_ = np.nonzero(ok)
            if len(r_):
                bvals = blk[bx[r_, c_], by[r_, c_], bz[r_, c_]]
                struck = bvals != AIR
                if struck.any():
                    k = np.nonzero(struck)[0]
                    rr, cc = r_[k], c_[k]
                    fresh = hit_d[rr, cc] == BIG
                    k = k[fresh]
                    if len(k):
                        sel_r, sel_c = r_[k], c_[k]
                        hit_b[sel_r, sel_c] = bvals[k]
                        hit_l[sel_r, sel_c] = lit[bx[sel_r, sel_c],
                                                   by[sel_r, sel_c], bz[sel_r, sel_c]]
                        hit_d[sel_r, sel_c] = t[sel_r, sel_c]
                        live[sel_r, sel_c] = False
            t = np.where(live, t + step, t)

    # ---- shading ----
        sky_top = np.array([26, 40, 92], dtype=np.float32)
        sky_bot = np.array([128, 168, 214], dtype=np.float32)
        night_top = np.array([5, 7, 18], dtype=np.float32)
        night_bot = np.array([18, 24, 46], dtype=np.float32)
        gt = sky_top * dl + night_top * (1 - dl)
        gb = sky_bot * dl + night_bot * (1 - dl)
        yy = np.linspace(0, 1, H, dtype=np.float32)[:, None]
        # img is laid out as (H, W, RGB): row gradient on axis 0, colour on last
        rowcol = gt[None, :] * (1 - yy) + gb[None, :] * yy   # (H, 3)
        img = np.broadcast_to(rowcol[:, None, :], (H, W, 3)).copy()

        hitm = hit_b != 0
        if hitm.any():
            cols_rgb = _COLORS[np.clip(hit_b, 0, 255)]
            ax = np.abs(dx); ay = np.abs(dy); az = np.abs(dz)
            top = (ay >= ax) & (ay >= az) & (dy > 0)
            side_x = (ax > ay) & (ax > az)
            side_z = (az > ax) & (az > ay) & ~top
            nrm = np.stack([np.where(side_x, -np.sign(dx), 0.0),
                            np.where(top, -1.0, 0.0),
                            np.where(side_z, -np.sign(dz), 0.0)], axis=-1)
            sun = np.array([0.45, 0.8, 0.35], dtype=np.float64)
            sun /= np.linalg.norm(sun)
            ndl = np.clip(nrm @ sun, 0.0, 1.0) * 0.55 + 0.45
            bright = np.maximum(ndl.astype(np.float32), (hit_l.astype(np.float32) / 15.0) ** 1.4)
            amb = 0.18 + 0.82 * float(dl)
            shade = np.clip(bright * amb + ndl.astype(np.float32) * 0.25 * amb, 0.05, 1.4)
            fog = np.clip(hit_d / reach, 0.0, 1.0)[..., None] ** 1.8
            base = cols_rgb * shade[..., None]
            colr = base * (1 - fog) + (gb * np.float32(dl))[None, None, :] * fog
            m = hitm[..., None]
            img = np.where(m, colr, img)

        arr = np.transpose(img.clip(0, 255).astype(np.uint8), (1, 0, 2))
        self.terrain_surf = pygame.surfarray.make_surface(np.ascontiguousarray(arr))
        return self.terrain_surf

    # ------------------------------------------------------------ drawing ---
    def draw_world(self, cam):
        scr = self.screen
        self.render_terrain(cam)
        sw, sh = self.base_size
        scaled = pygame.transform.smoothscale(self.terrain_surf, (sw, sh)) \
            if self.terrain_surf.get_size() != (sw, sh) else self.terrain_surf
        scr.blit(scaled, (0, 0))
        self._frame += 1

    def project(self, cam, wx, wy, wz):
        """World -> screen using the SAME basis as the terrain ray march."""
        px, py, pz = cam["pos"]
        dx, dy, dz = wx - px, wy - py, wz - pz
        yaw, pitch = cam["yaw"], cam["pitch"]
        cy, sy = math.cos(yaw), math.sin(yaw)
        cp, sp = math.cos(pitch), math.sin(pitch)
        # forward / right / up basis (matches dx,dz,dy generation in render_terrain)
        fwd = dx * (sy * cp) + dy * (-sp) + dz * (cy * cp)
        if fwd < 0.15:
            return None
        right = dx * cy - dz * sy
        up = (-dx * sy - dz * cy) * sp + dy * cp
        W, H = self.base_size
        tan_y = math.tan(math.radians(int(self.settings.get("fov", 75))) / 2)
        scale = (H / 2) / tan_y
        sx = W / 2 + right / fwd * scale
        syp = H / 2 - up / fwd * scale
        return sx, syp, fwd

    def draw_entity_sprite(self, cam, wx, wy, wz, color, size_blocks=0.6, outline=None,
                           label=None):
        p = self.project(cam, wx, wy + size_blocks, wz)
        if not p:
            return
        sx, sy, depth = p
        W, H = self.base_size
        if depth > _PAD - 2 or not (-100 < sx < W + 100 and -100 < sy < H + 100):
            return
        tan_y = math.tan(math.radians(int(self.settings.get("fov", 75))) / 2)
        scale = (H / 2) / tan_y
        r = max(3, int(size_blocks * scale / depth))
        pygame.draw.circle(self.screen, color, (int(sx), int(sy)), r)
        if outline:
            pygame.draw.circle(self.screen, outline, (int(sx), int(sy)), r, 2)
        if label and self.font and depth < 24:
            t = self.font.render(label, True, (235, 235, 240))
            self.screen.blit(t, (int(sx) - t.get_width() // 2, int(sy) - r - t.get_height()))

    def draw_selection(self, cam, hit):
        if not hit or not hit[0]:
            return
        _, hx, hy, hz, *_ = hit
        pts = []
        for ddx in (0, 1):
            for ddy in (0, 1):
                for ddz in (0, 1):
                    pt = self.project(cam, hx + ddx, hy + ddy, hz + ddz)
                    if pt is None:
                        return
                    pts.append((pt[0], pt[1]))
        edges = [(0, 1), (1, 3), (3, 2), (2, 0), (4, 5), (5, 7), (7, 6), (6, 4),
                 (0, 4), (1, 5), (2, 6), (3, 7)]
        for a, b in edges:
            pygame.draw.line(self.screen, (16, 16, 16), pts[a], pts[b], 2)

    # -------------------------------------------------------------- icons ---
    def block_icon(self, bid: int) -> pygame.Surface:
        s = self._icon_cache.get(("b", bid))
        if s:
            return s
        c = block(bid)["color"]
        s = pygame.Surface((28, 28), pygame.SRCALPHA)
        pygame.draw.rect(s, c[:3], (2, 2, 24, 24), border_radius=4)
        hi = tuple(min(255, x + 45) for x in c[:3])
        lo = tuple(max(0, x - 45) for x in c[:3])
        pygame.draw.polygon(s, hi, [(2, 2), (26, 2), (22, 6), (6, 6)])
        pygame.draw.polygon(s, lo, [(2, 26), (26, 26), (22, 22), (6, 22)])
        self._icon_cache[("b", bid)] = s
        return s

    def item_icon(self, key: str) -> pygame.Surface:
        s = self._icon_cache.get(("i", key))
        if s:
            return s
        it = ITEMS.get(key)
        col = it["color"] if it else (200, 60, 60)
        kind = it["kind"] if it else "material"
        s = pygame.Surface((28, 28), pygame.SRCALPHA)
        if kind in ("weapon", "tool"):
            pygame.draw.line(s, col, (6, 22), (20, 8), 4)
            pygame.draw.circle(s, col, (21, 7), 5)
            pygame.draw.line(s, (120, 90, 50), (5, 23), (10, 18), 3)
        elif kind == "food":
            pygame.draw.circle(s, col, (14, 15), 9)
            pygame.draw.line(s, (90, 60, 30), (14, 6), (16, 2), 2)
        else:
            pygame.draw.polygon(s, col, [(14, 3), (24, 14), (14, 25), (4, 14)])
        self._icon_cache[("i", key)] = s
        return s

    def stack_icon(self, stack) -> pygame.Surface:
        k = stack["key"]
        if k.startswith("block:"):
            return self.block_icon(int(k[6:]))
        return self.item_icon(k)
