"""World storage + procedural generation (chunked numpy voxels).

Performance design (fixes the old build's frame hitches and slow boot):
- Chunked numpy storage (32x64x32 uint8) instead of a JS object map keyed by
  "x,y,z" strings. Terrain noise is fully vectorised with a fast integer
  hash, so generating the whole world takes well under a second.
- Lighting = cached sky columns + bounded BFS from emitters, recomputed only
  for chunks marked dirty (old build re-scanned everything repeatedly).

Bug fixes:
- Out-of-bounds reads at chunk borders return AIR safely (old crash).
- Negative coordinates use floor division consistently (old build broke when
  digging west/north of origin).
- Tree canopies that overhang the chunk border now write into the neighbour
  chunk through World.get/set-style bounds checks (old build silently lost
  leaves and desynced sky heights across borders).
"""
from __future__ import annotations

import hashlib
import math
import numpy as np

CH = 32          # chunk width/depth
CHY = 64         # world height
SEA = 22
WORLD_R = 5      # playable radius in chunks (~350x350 blocks)

AIR, GRASS, DIRT, STONE, COBBLE, SAND = 0, 1, 2, 3, 4, 5
LOG, LEAVES, PLANK, WATER = 6, 7, 8, 9
COAL_ORE, IRON_ORE, GOLD_ORE, EMBER_SHARD = 10, 11, 12, 13
GLASS, BRICK, SNOW, LAVA, TORCH, BEDROCK = 14, 15, 16, 17, 18, 19
CRAFTING, FURNACE, CHEST = 20, 21, 22

# light-transmitting blocks (skylight passes through these fully)
TRANSMIT = frozenset({AIR, WATER, GLASS, TORCH})
# blocks that emit light 0..15
EMIT = {EMBER_SHARD: 12, LAVA: 14, TORCH: 13}


# ------------------------------------------------------------- noise ------
_M32 = 0xFFFFFFFF


def _hash2(seed: int, x: int, z: int) -> float:
    """Deterministic scalar value noise in [0,1) — identical on all platforms."""
    h = hashlib.blake2b(f"{seed}:{x}:{z}".encode(), digest_size=8).digest()
    return int.from_bytes(h, "big") / float(1 << 64)


def _ihash2(x: np.ndarray, z: np.ndarray, seed: int) -> np.ndarray:
    """Vectorised 32-bit avalanche hash -> float array in [0,1).

    All intermediate products are masked to 32 bits so results are identical
    on every platform (no reliance on int64 overflow behaviour).
    """
    n = (x * 374761393 + z * 668265263 + np.int64(seed) * 1442695041) & _M32
    n = ((n ^ (n >> 13)) * 1274126177) & _M32
    n = n ^ (n >> 16)
    return (n & 0xFFFFFF).astype(np.float64) / float(1 << 24)


def _smooth(t):
    return t * t * (3 - 2 * t)


def vnoise(seed: int, x: float, z: float) -> float:
    x0, z0 = math.floor(x), math.floor(z)
    fx, fz = _smooth(x - x0), _smooth(z - z0)
    a = _hash2(seed, x0, z0)
    b = _hash2(seed, x0 + 1, z0)
    c = _hash2(seed, x0, z0 + 1)
    d = _hash2(seed, x0 + 1, z0 + 1)
    return a + (b - a) * fx + (c - a) * fz + (a - b - c + d) * fx * fz


def _vnoise_arr(seed: int, xs: np.ndarray, zs: np.ndarray) -> np.ndarray:
    xf, zf = np.floor(xs), np.floor(zs)
    fx, fz = _smooth(xs - xf), _smooth(zs - zf)
    xi, zi = xf.astype(np.int64), zf.astype(np.int64)
    a = _ihash2(xi, zi, seed)
    b = _ihash2(xi + 1, zi, seed)
    c = _ihash2(xi, zi + 1, seed)
    d = _ihash2(xi + 1, zi + 1, seed)
    return a + (b - a) * fx + (c - a) * fz + (a - b - c + d) * fx * fz


def _fbm_arr(seed: int, xs: np.ndarray, zs: np.ndarray, octaves=4, lac=2.0, gain=0.5) -> np.ndarray:
    amp, freq, total, norm = 1.0, 1.0, np.zeros_like(xs), 0.0
    for _ in range(octaves):
        total += amp * _vnoise_arr(seed, xs * freq, zs * freq)
        norm += amp
        amp *= gain
        freq *= lac
    return total / norm


# --------------------------------------------------------- chunk data -----
class Chunk:
    __slots__ = ("cx", "cz", "blocks", "light", "sky_h", "dirty", "mesh", "tmesh")

    def __init__(self, cx: int, cz: int):
        self.cx, self.cz = cx, cz
        self.blocks = np.zeros((CH, CHY, CH), dtype=np.uint8)
        self.light = np.full((CH, CHY, CH), 15, dtype=np.uint8)
        self.sky_h = np.full((CH, CH), CHY - 1, dtype=np.int16)
        self.dirty = True       # needs remesh
        self.mesh = None        # opaque tris: (verts Nx3x3 world, cols Nx3 rgb)
        self.tmesh = None       # transparent tris (water/glass/torch quads)


# ----------------------------------------------------------- world --------
class World:
    def __init__(self, seed_text: str | int):
        text = str(seed_text)
        try:
            self.seed = abs(int(text))
        except ValueError:
            self.seed = int.from_bytes(
                hashlib.blake2b(text.encode("utf-8"), digest_size=8).digest(), "big") % (10 ** 9)
        self.seed_text = text
        self.chunks: dict[tuple[int, int], Chunk] = {}
        self.modified: set[tuple[int, int, int, int]] = set()  # player edits for saves
        self.rev = 0  # bumped on every block change so renderers can cache slabs
        r = WORLD_R
        # generate terrain for every chunk first ...
        for cx in range(-r, r + 1):
            for cz in range(-r, r + 1):
                if cx * cx + cz * cz <= (r + 0.5) ** 2:
                    self._gen(cx, cz)
        # ... then decorate (trees may legally span into generated neighbours)
        for ch in list(self.chunks.values()):
            self._trees(ch)
        # lighting pass after all terrain exists
        for ch in self.chunks.values():
            self._compute_sky(ch)
        for ch in self.chunks.values():
            self._compute_light(ch)

    # ------------------------------------------------------------ access --
    def get(self, x: int, y: int, z: int) -> int:
        if not (0 <= y < CHY):
            return AIR
        cx, cz = x >> 5, z >> 5
        ch = self.chunks.get((cx, cz))
        if ch is None:
            return AIR
        return int(ch.blocks[x - (cx << 5), y, z - (cz << 5)])

    def solid_at(self, x: int, y: int, z: int) -> bool:
        from .blocks import block
        b = self.get(x, y, z)
        return b != AIR and block(b)["solid"]

    def set(self, x: int, y: int, z: int, bid: int, *, record: bool = True) -> bool:
        if not (0 <= y < CHY):
            return False
        cx, cz = x >> 5, z >> 5
        ch = self.chunks.get((cx, cz))
        if ch is None:
            return False
        lx, lz = x - (cx << 5), z - (cz << 5)
        if int(ch.blocks[lx, y, lz]) == bid:
            return False
        ch.blocks[lx, y, lz] = bid
        self.rev += 1
        if record:
            self.modified.add((x, y, z, bid))
        self._mark_dirty(cx, cz, lx, lz)
        self.relight_near(x, y, z)
        return True

    def _mark_dirty(self, cx, cz, lx, lz):
        self.chunks[(cx, cz)].dirty = True
        if lx == 0: self._touch(cx - 1, cz)
        if lx == CH - 1: self._touch(cx + 1, cz)
        if lz == 0: self._touch(cx, cz - 1)
        if lz == CH - 1: self._touch(cx, cz + 1)

    def _touch(self, cx, cz):
        ch = self.chunks.get((cx, cz))
        if ch is not None:
            ch.dirty = True

    def surface_y(self, x: int, z: int) -> int:
        """First empty cell above ground — safe spawn height."""
        y = CHY - 1
        while y > 0 and self.get(x, y, z) in (AIR, WATER):
            y -= 1
        return min(CHY - 2, y + 1)

    # ---------------------------------------------------------- gen -------
    def _gen(self, cx: int, cz: int):
        ch = Chunk(cx, cz)
        ox, oz = cx << 5, cz << 5
        s = self.seed
        b = ch.blocks
        ax = np.arange(CH, dtype=np.int64)
        X = (ox + ax)[:, None] + np.zeros((1, CH), dtype=np.int64)   # (CH,CH)
        Z = (oz + ax)[None, :] + np.zeros((CH, 1), dtype=np.int64)
        n = _fbm_arr(s, X * 0.018, Z * 0.018, 5)
        hill = _fbm_arr(s + 7, X * 0.006, Z * 0.006, 3)
        h = np.clip((14 + n * 18 + hill * 14).astype(np.int64), 3, CHY - 14)
        dist_c = np.hypot(X.astype(np.float64), Z.astype(np.float64))
        mountain = dist_c > WORLD_R * CH * 0.62
        # ensure the quest landmark (snowy peak) always exists near spawn
        mtn_ring = (dist_c > 55) & (dist_c < 95)
        h = np.where(mtn_ring, np.maximum(h, 44), h)

        ys = np.arange(CHY, dtype=np.int64)[None, :, None]           # (1,CHY,1)
        col = h[:, None, :]                                          # (CH,1,CH)
        b[:] = AIR
        bed = ys == 0
        stone_top = np.maximum(1, col - 2)
        b[np.broadcast_to(bed, (CH, CHY, CH))] = BEDROCK
        b[(ys >= 1) & (ys < stone_top)] = STONE
        b[(ys >= stone_top) & (ys < col)] = DIRT
        top = np.where(h <= SEA, SAND, np.where(mountain, np.where(h > 40, SNOW, STONE), GRASS))
        top_row = ys == col
        b[top_row] = np.broadcast_to(top[:, None, :], (CH, CHY, CH))[top_row]
        # sub-sea columns: sand floor + water fill
        wet = col <= SEA
        b[top_row & np.broadcast_to(wet, (CH, CHY, CH))] = SAND
        water_fill = (ys > col) & (ys <= SEA)
        b[water_fill & np.broadcast_to(wet, (CH, CHY, CH))] = WATER

        # ores (vectorised)
        yy = np.broadcast_to(ys, (CH, CHY, CH))
        Xb = np.broadcast_to(X[:, None, :], (CH, CHY, CH))
        Zb = np.broadcast_to(Z[:, None, :], (CH, CHY, CH))   # Z is (CH,CH): row lz -> axis 2
        rr = _ihash2(Xb * 131 + yy, Zb * 57 + yy * 7, s + 101)
        st = b == STONE
        b[st & (yy < 12) & (rr < 0.012)] = EMBER_SHARD
        b[st & (yy >= 12) & (rr < 0.030)] = GOLD_ORE
        b[st & (yy >= 26) & (rr < 0.055)] = IRON_ORE
        b[st & (yy >= 40) & (rr < 0.09)] = COAL_ORE
        # lava pockets
        lr = _ihash2(X, Z, s + 313)
        ly = _ihash2(X, Z, s + 314)
        pocket = np.nonzero((lr < 0.004) & (h > 12))
        for i0, i1 in zip(*pocket):
            b[i0, int(2 + ly[i0, i1] * 6), i1] = LAVA
        self.chunks[(ch.cx, ch.cz)] = ch

    def _trees(self, ch: Chunk):
        """Place trees rooted in this chunk; canopy may extend into neighbours."""
        ox, oz = ch.cx << 5, ch.cz << 5
        s = self.seed
        b = ch.blocks
        land = (b != AIR)
        sh = np.where(land.any(axis=1), CHY - 1 - land[:, ::-1].argmax(axis=1), -1)
        cand = []
        for lx in range(1, CH - 1):
            for lz in range(1, CH - 1):
                y = int(sh[lx, lz])
                if y <= SEA or b[lx, y, lz] != GRASS:
                    continue
                if _hash2(s + 55, ox + lx, oz + lz) < 0.014:
                    th = 4 + int(_hash2(s + 56, ox + lx, oz + lz) * 3)
                    if y + th + 2 < CHY:
                        cand.append((lx, y, lz, th))
        for lx, y, lz, th in cand:
            b[lx, y + 1:y + 1 + th, lz] = LOG
            for dy in (-1, 0, 1):
                yy = y + th + dy
                rad = 2 if dy <= 0 else 1
                for dx in range(-rad, rad + 1):
                    for dz in range(-rad, rad + 1):
                        if abs(dx) == rad and abs(dz) == rad:
                            continue
                        nx, nz = ox + lx + dx, oz + lz + dz
                        nc = self.chunks.get((nx >> 5, nz >> 5))
                        if nc is None:
                            continue
                        bx, bz = nx - (nx >> 5 << 5), nz - (nz >> 5 << 5)
                        if nc.blocks[bx, yy, bz] == AIR:
                            nc.blocks[bx, yy, bz] = LEAVES

    # ------------------------------------------------------- lighting ----
    def _compute_sky(self, ch: Chunk):
        """Vectorised column scan: highest non-transmitting block per column."""
        solid_col = ~np.isin(ch.blocks, list(TRANSMIT))
        any_hit = solid_col.any(axis=1)
        heights = np.where(any_hit, CHY - 1 - solid_col[:, ::-1].argmax(axis=1), -1)
        ch.sky_h = heights.astype(np.int16)

    def _compute_light(self, ch: Chunk):
        blocks = ch.blocks
        light = np.zeros((CH, CHY, CH), dtype=np.uint8)
        sky = ch.sky_h
        # skylight: 15 above surface, attenuate under cover
        ys = np.arange(CHY)
        above = ys[None, :, None] > sky[:, None, :]
        light[above] = 15
        trans = np.isin(blocks, list(TRANSMIT))
        for lx in range(CH):
            for lz in range(CH):
                sh = int(sky[lx, lz])
                if sh < 0:
                    continue
                l = 15
                col_t = trans[lx, :sh + 1, lz]
                out = light[lx, :sh + 1, lz]
                for y in range(sh, -1, -1):
                    if not col_t[y]:
                        l = max(0, l - 3)
                    if out[y] < l:
                        out[y] = l
        # emitter BFS (torch/ember/lava)
        frontier = []
        for bid, lv in EMIT.items():
            for pos in np.argwhere(blocks == bid):
                lx, y, lz = int(pos[0]), int(pos[1]), int(pos[2])
                if light[lx, y, lz] < lv:
                    light[lx, y, lz] = lv
                frontier.append((lx, y, lz, lv))
        while frontier:
            nxt = []
            for lx, y, lz, lv in frontier:
                nl = lv - 1
                if nl <= 1:
                    continue
                for dx, dy, dz in ((1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)):
                    nx, ny, nz = lx + dx, y + dy, lz + dz
                    if not (0 <= nx < CH and 0 <= ny < CHY and 0 <= nz < CH):
                        continue
                    nb = int(blocks[nx, ny, nz])
                    if nb != AIR and nb not in TRANSMIT and nb != LEAVES:
                        continue  # opaque blocks stop block-light
                    if light[nx, ny, nz] >= nl:
                        continue
                    light[nx, ny, nz] = nl
                    nxt.append((nx, ny, nz, nl))
            frontier = nxt
        ch.light = light

    def relight_near(self, x, y, z):
        cx, cz = x >> 5, z >> 5
        for dx in (-1, 0, 1):
            for dz in (-1, 0, 1):
                ch = self.chunks.get((cx + dx, cz + dz))
                if ch is not None:
                    self._compute_sky(ch)
                    self._compute_light(ch)

    def light_at(self, x, y, z) -> int:
        cx, cz = x >> 5, z >> 5
        ch = self.chunks.get((cx, cz))
        if ch is None or not (0 <= y < CHY):
            return 15
        return int(ch.light[x - (cx << 5), y, z - (cz << 5)])

    # ------------------------------------------------------- save/load ---
    def encode_diffs(self) -> list:
        return sorted(self.modified)

    def apply_diffs(self, diffs):
        for x, y, z, bid in diffs:
            self.set(int(x), int(y), int(z), int(bid), record=False)
            self.modified.add((int(x), int(y), int(z), int(bid)))

    # --------------------------------------------------- raycast (DDA) ---
    def raycast(self, ox, oy, oz, dx, dy, dz, maxd=6.0):
        """Amanatides & Woo voxel traversal. Returns (hit, x, y, z, nx, ny, nz)."""
        ln = math.sqrt(dx * dx + dy * dy + dz * dz)
        if ln == 0:
            return False, 0, 0, 0, 0, 0, 0
        dx, dy, dz = dx / ln, dy / ln, dz / ln
        x, y, z = math.floor(ox), math.floor(oy), math.floor(oz)
        step_x, step_y, step_z = (1 if dx > 0 else -1), (1 if dy > 0 else -1), (1 if dz > 0 else -1)
        tdx = abs(1 / dx) if dx else float("inf")
        tdy = abs(1 / dy) if dy else float("inf")
        tdz = abs(1 / dz) if dz else float("inf")
        tmx = (x + (1 if dx > 0 else 0) - ox) * tdx if dx else float("inf")
        tmy = (y + (1 if dy > 0 else 0) - oy) * tdy if dy else float("inf")
        tmz = (z + (1 if dz > 0 else 0) - oz) * tdz if dz else float("inf")
        nx = ny = nz = 0
        t = 0.0
        for _ in range(128):
            bid = self.get(x, y, z)
            if bid != AIR and bid != WATER and bid != LAVA:
                return True, x, y, z, nx, ny, nz
            if tmx < tmy and tmx < tmz:
                x += step_x; t = tmx; tmx += tdx; nx, ny, nz = -step_x, 0, 0
            elif tmy < tmz:
                y += step_y; t = tmy; tmy += tdy; nx, ny, nz = 0, -step_y, 0
            else:
                z += step_z; t = tmz; tmz += tdz; nx, ny, nz = 0, 0, -step_z
            if t > maxd:
                break
        return False, 0, 0, 0, 0, 0, 0
