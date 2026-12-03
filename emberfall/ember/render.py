"""Fake-3D voxel software renderer (painter's algorithm, numpy-vectorised).

Why not OpenGL: a pure-software rasteriser on top of pygame runs everywhere —
Windows without GPU drivers, VMs, old laptops — and the game ships data-free.

Performance design (fixes the old build's frame hitches):
- Chunks are meshed ONCE into world-space numpy triangle arrays when dirty;
  per-frame work is one batched matrix transform + vectorised near/far,
  frustum and backface culling + painter sort for visible chunks only.
- Mesh budget: at most `budget` chunk rebuilds per frame, nearest first.
- Interior faces between solid blocks are culled at mesh time.

Bug fixes:
- Neighbour lookups across chunk borders go through World.get(), which safely
  returns AIR out of bounds (old build crashed here).
- Triangles behind the camera or with degenerate projections are rejected by
  winding/finite checks — no NaN garbage polygons.
- Consistent CCW screen winding for all faces => reliable backface culling.
"""
from __future__ import annotations

import math
import numpy as np
import pygame

from . import world as W
from .blocks import BLOCKS

TRANSPARENT = frozenset({W.WATER, W.GLASS, W.TORCH})


def _shade(color, light16, facing_mult, day_light):
    l = max(0.0, min(1.0, light16 / 15.0))
    v = min(1.0, (0.10 + 0.90 * l) * facing_mult * day_light)
    return tuple(min(255, int(c * v)) for c in color[:3])


class Renderer:
    def __init__(self, w: int, h: int, settings: dict):
        self.settings = settings
        self.tri_budget = 24000
        self.resize(w, h)

    def resize(self, w, h):
        self.w, self.h = int(w), int(h)
        self.cx, self.cy = self.w / 2.0, self.h / 2.0
        fov = self.settings.get("fov", 75)
        self.focal = (self.h / 2.0) / math.tan(math.radians(fov) / 2.0)

    # ------------------------------------------------------- meshing -----
    def ensure_meshes(self, wd: W.World, cam_pos, budget=2, day_light=1.0):
        """Rebuild up to `budget` dirty chunks per frame (nearest first)."""
        dirty = [ch for ch in wd.chunks.values() if ch.dirty]
        if not dirty:
            return 0
        dirty.sort(key=lambda c: ((c.cx << 5) - cam_pos[0]) ** 2 + ((c.cz << 5) - cam_pos[2]) ** 2)
        n = 0
        for ch in dirty[:budget]:
            self._build_chunk(wd, ch, day_light)
            ch.dirty = False
            n += 1
        return n

    def build_all(self, wd: W.World, day_light=1.0):
        for ch in wd.chunks.values():
            self._build_chunk(wd, ch, day_light)
            ch.dirty = False

    def _build_chunk(self, wd: W.World, ch: W.Chunk, day_light: float):
        ox, oz = ch.cx << 5, ch.cz << 5
        verts: list = []
        cols: list = []
        tverts: list = []
        tcols: list = []
        blocks = ch.blocks
        get = wd.get
        light_at = wd.light_at

        for lx in range(W.CH):
            colb = blocks[lx]                     # view: (CHY, CH)
            for lz in range(W.CH):
                ys = np.nonzero(colb[:, lz])[0]
                for y in ys.tolist():
                    bid = int(colb[y, lz])
                    bd = BLOCKS[bid]
                    x, z = ox + lx, oz + lz
                    solid = bd["solid"]
                    transp = bid in TRANSPARENT
                    tgt_v, tgt_c = (tverts, tcols) if transp else (verts, cols)

                    def emit_quad(tv, tc, p0, p1, p2, p3, sh):
                        tv.append((p0, p1, p2))
                        tv.append((p0, p2, p3))
                        tc.extend((sh, sh, sh, sh, sh, sh))

                    # ---- top face (y+1), normal up ----
                    above = get(x, y + 1, z)
                    if (above == 0 or not BLOCKS[above]["opaque"]) and (solid or bid == W.WATER):
                        yy = y + 1 if bid != W.WATER else y + 0.85
                        sh = _shade(bd["color"], light_at(x, y + 1, z), 1.0, day_light)
                        emit_quad(tgt_v, tgt_c, (x, yy, z + 1), (x + 1, yy, z + 1),
                                  (x + 1, yy, z), (x, yy, z), sh)
                    # ---- bottom face ----
                    if solid and get(x, y - 1, z) == 0:
                        sh = _shade(bd["color"], light_at(x, y - 1, z), 0.55, day_light)
                        emit_quad(tgt_v, tgt_c, (x, y, z), (x + 1, y, z),
                                  (x + 1, y, z + 1), (x, y, z + 1), sh)
                    # ---- four sides ----
                    for dxi, dzi, mult in ((1, 0, 0.82), (-1, 0, 0.72), (0, 1, 0.78), (0, -1, 0.88)):
                        n = get(x + dxi, y, z + dzi)
                        if n != 0 and BLOCKS[n]["opaque"]:
                            continue
                        if n == bid and transp:      # hide water-water internal faces
                            continue
                        sh = _shade(bd["color"], light_at(x + dxi, y, z + dzi), mult, day_light)
                        if dxi == 1:     # +X
                            p = [(x + 1, y, z + 1), (x + 1, y + 1, z + 1),
                                 (x + 1, y + 1, z), (x + 1, y, z)]
                        elif dxi == -1:  # -X
                            p = [(x, y, z), (x, y + 1, z),
                                 (x, y + 1, z + 1), (x, y, z + 1)]
                        elif dzi == 1:   # +Z
                            p = [(x, y, z + 1), (x, y + 1, z + 1),
                                 (x + 1, y + 1, z + 1), (x + 1, y, z + 1)]
                        else:            # -Z
                            p = [(x + 1, y, z), (x + 1, y + 1, z),
                                 (x, y + 1, z), (x, y, z)]
                        emit_quad(tgt_v, tgt_c, *p, sh)
        ch.mesh = (np.array(verts, dtype=np.float32), np.array(cols, dtype=np.uint8)) if verts else None
        ch.tmesh = (np.array(tverts, dtype=np.float32), np.array(tcols, dtype=np.uint8)) if tverts else None

    # ------------------------------------------------------ drawing ------
    def render_world(self, screen: pygame.Surface, wd: W.World, pos, yaw, pitch,
                     day_light: float, sky_rgb, draw_dist=4):
        cy_, sy_ = math.cos(yaw), math.sin(yaw)
        cp, sp = math.cos(pitch), math.sin(pitch)
        # camera basis: forward f, right r, up u = r x f
        fx, fy, fz = sy_ * cp, sp, cy_ * cp
        rx_, ry_, rz_ = cy_, 0.0, -sy_
        ux, uy, uz = ry_ * fz - rz_ * fy, rz_ * fx - rx_ * fz, rx_ * fy - ry_ * fx
        R = np.array([[rx_, ry_, rz_], [ux, uy, uz], [fx, fy, fz]], dtype=np.float32)
        eye = np.asarray(pos, dtype=np.float32)
        focal = self.focal
        fog_max = draw_dist * W.CH * 0.85
        cx_i, cz_i = math.floor(eye[0]) >> 5, math.floor(eye[2]) >> 5

        depths, polys, rgbs = [], [], []
        for dcx in range(-draw_dist, draw_dist + 1):
            for dcz in range(-draw_dist, draw_dist + 1):
                if dcx * dcx + dcz * dcz > draw_dist * draw_dist:
                    continue
                ch = wd.chunks.get((cx_i + dcx, cz_i + dcz))
                if ch is None:
                    continue
                for m in (ch.mesh, ch.tmesh):
                    if m is None:
                        continue
                    V, C = m
                    vv = ((V - eye).reshape(-1, 3)) @ R.T          # view space
                    dep_v = vv[:, 2]
                    keep = dep_v > 0.12
                    if not keep.any():
                        continue
                    vv, dep_v = vv[keep], dep_v[keep]
                    near = dep_v < fog_max
                    if not near.any():
                        continue
                    vv, dep_v = vv[near], dep_v[near]
                    Ck = C.reshape(-1, 3)[keep][near]
                    inv = focal / np.maximum(dep_v, 0.12)
                    sx = vv[:, 0] * inv + self.cx
                    syy = self.cy - vv[:, 1] * inv
                    P = np.stack([sx, syy], axis=-1)              # (N*3, 2) vertex screen pos
                    P3 = P.reshape(-1, 3, 2)                     # per-triangle view
                    px, py = P3[:, :, 0], P3[:, :, 1]
                    vis = ((px.max(axis=1) > -4) & (px.min(axis=1) < self.w + 4) &
                           (py.max(axis=1) > -4) & (py.min(axis=1) < self.h + 4))
                    vis &= np.isfinite(P3).all(axis=(1, 2))
                    ax, ay = px[:, 0] - px[:, 2], py[:, 0] - py[:, 2]
                    bx, by = px[:, 1] - px[:, 2], py[:, 1] - py[:, 2]
                    vis &= (ax * by - ay * bx) > 0                  # CCW front faces only
                    if not vis.any():
                        continue
                    P3 = P3[vis]
                    vmask = np.repeat(vis, 3)
                    Ck = Ck[vmask].reshape(-1, 3)
                    dt = dep_v.reshape(-1, 3).mean(axis=1)[vis]
                    fog_t = np.clip(dt / fog_max, 0.0, 0.92)
                    rgb = (Ck.astype(np.float32) * (1.0 - fog_t)[:, None] +
                           np.asarray(sky_rgb, dtype=np.float32)[None, :] * fog_t[:, None]).astype(np.uint8)
                    depths.append(dt)
                    polys.append(P3)
                    rgbs.append(rgb)
        if not depths:
            return 0
        D = np.concatenate(depths)
        PD = np.concatenate(polys)
        CD = np.concatenate(rgbs)
        order = np.argsort(-D)[: self.tri_budget]
        draw_poly = pygame.draw.polygon
        for i in order:
            tri = PD[i]
            c = CD[i, 0]
            draw_poly(screen, (int(c[0]), int(c[1]), int(c[2])),
                      ((tri[0, 0], tri[0, 1]), (tri[1, 0], tri[1, 1]), (tri[2, 0], tri[2, 1])))
        return len(order)

    # --------------------------------------------------- HUD helpers -----
    def draw_block_icon(self, surf, x, y, size, bid, light=15):
        bd = BLOCKS.get(bid)
        if not bd:
            return
        col = bd["color"][:3]
        s = float(size)
        top = [(x + s * 0.5, y), (x + s, y + s * 0.25), (x + s * 0.5, y + s * 0.5), (x, y + s * 0.25)]
        left = [(x, y + s * 0.25), (x + s * 0.5, y + s * 0.5), (x + s * 0.5, y + s), (x, y + s * 0.75)]
        right = [(x + s * 0.5, y + s * 0.5), (x + s, y + s * 0.25), (x + s, y + s * 0.75), (x + s * 0.5, y + s)]
        v = 0.15 + 0.85 * (light / 15.0)
        pygame.draw.polygon(surf, tuple(min(255, int(c * v)) for c in col), top)
        pygame.draw.polygon(surf, tuple(min(255, int(c * v * 0.72)) for c in col), left)
        pygame.draw.polygon(surf, tuple(min(255, int(c * v * 0.88)) for c in col), right)
