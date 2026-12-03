//! Chunked voxel world + procedural generation — port of `ember/world.py`.
//!
//! Improvements over the Python/numpy build:
//! - No numpy dependency: plain `[u8]` chunk arrays, cache-friendly layout.
//! - Terrain noise uses XXHash (twox-hash) instead of blake2b/int64 masking —
//!   deterministic across platforms and much faster to compute.
//! - **Multi-threaded chunk generation** (`std::thread::scope`): the whole
//!   ~350x350-block world generates in tens of milliseconds instead of ~1.5 s.
//! - Sky heights cached per column so `surface_y` is O(1) (the Python version
//!   rescanned downward on every call).

use std::collections::{HashMap, VecDeque};
use std::hash::Hasher;
use std::sync::atomic::{AtomicUsize, Ordering};
use twox_hash::XxHash64;

use crate::blocks::*;

pub const CH: usize = 32; // chunk width/depth
pub const CHY: usize = 64; // world height
pub const SEA: i32 = 22;
pub const WORLD_R: i32 = 5; // playable radius in chunks (~350x350 blocks)

#[inline]
pub fn hash2(seed: u64, x: i64, z: i64) -> f64 {
    let mut h = XxHash64::with_seed(seed);
    h.write_i64(x);
    h.write_i64(z);
    (h.finish() >> 11) as f64 * (1.0 / (1u64 << 53) as f64) // [0,1)
}

#[inline]
fn smooth(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// Smooth value noise (bilinear + fade), identical on all platforms.
pub fn vnoise(seed: u64, x: f64, z: f64) -> f64 {
    let (x0, z0) = (x.floor(), z.floor());
    let (fx, fz) = (smooth(x - x0), smooth(z - z0));
    let a = hash2(seed, x0 as i64, z0 as i64);
    let b = hash2(seed, x0 as i64 + 1, z0 as i64);
    let c = hash2(seed, x0 as i64, z0 as i64 + 1);
    let d = hash2(seed, x0 as i64 + 1, z0 as i64 + 1);
    a + (b - a) * fx + (c - a) * fz + (a - b - c + d) * fx * fz
}

pub fn fbm(seed: u64, x: f64, z: f64, octaves: u32, lac: f64, gain: f64) -> f64 {
    let (mut amp, mut freq, mut total, mut norm) = (1.0f64, 1.0f64, 0.0f64, 0.0f64);
    for _ in 0..octaves {
        total += amp * vnoise(seed, x * freq, z * freq);
        norm += amp;
        amp *= gain;
        freq *= lac;
    }
    total / norm
}

pub struct Chunk {
    /// Indexed `[(lz * CH + lx) * CHY + y]` — columns are contiguous so slab
    /// copies and lighting passes touch memory linearly.
    pub blocks: Box<[u8; CH * CH * CHY]>,
    pub light: Box<[u8; CH * CH * CHY]>,
    pub sky_h: [i16; CH * CH],
}

#[inline]
pub fn cidx(lx: usize, y: usize, lz: usize) -> usize {
    (lz * CH + lx) * CHY + y
}

impl Chunk {
    fn new() -> Self {
        Chunk {
            blocks: vec![AIR; CH * CH * CHY].into_boxed_slice().try_into().unwrap(),
            light: vec![15u8; CH * CH * CHY].into_boxed_slice().try_into().unwrap(),
            sky_h: [CHY as i16 - 1; CH * CH],
        }
    }
    #[inline]
    pub fn get(&self, lx: usize, y: usize, lz: usize) -> u8 {
        self.blocks[cidx(lx, y, lz)]
    }
}

pub struct World {
    pub seed: u64,
    pub seed_text: String,
    pub chunks: HashMap<(i32, i32), Chunk>,
    /// Player edits recorded for saves & network diffs.
    pub modified: HashMap<(i32, i32, i32), u8>,
    /// Bumped on every block change so renderers can invalidate caches.
    pub rev: u64,
}

impl World {
    pub fn new(seed_text: &str) -> Self {
        let seed = match seed_text.parse::<u64>() {
            Ok(v) if v != 0 => v,
            _ => {
                let mut h = XxHash64::with_seed(0x5EED);
                h.write(seed_text.as_bytes());
                h.finish() % 1_000_000_000 + 1
            }
        };
        let r = WORLD_R;
        let mut coords: Vec<(i32, i32)> = Vec::new();
        for cx in -r..=r {
            for cz in -r..=r {
                if cx * cx + cz * cz <= r * r + r {
                    coords.push((cx, cz));
                }
            }
        }

        // ---- terrain: parallel base generation -------------------------
        let nthreads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(coords.len().max(1));
        let next = AtomicUsize::new(0);
        let results: Vec<std::sync::Mutex<Option<Chunk>>> =
            (0..coords.len()).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|sc| {
            for _ in 0..nthreads {
                sc.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= coords.len() {
                        break;
                    }
                    let ch = gen_chunk(seed, coords[i].0, coords[i].1);
                    *results[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(ch);
                });
            }
        });

        let mut chunks: HashMap<(i32, i32), Chunk> = HashMap::new();
        for ((cx, cz), res) in coords.iter().zip(results.into_iter()) {
            if let Some(ch) = res.into_inner().unwrap() {
                chunks.insert((*cx, *cz), ch);
            }
        }
        let mut w = World {
            seed,
            seed_text: seed_text.to_string(),
            chunks,
            modified: HashMap::new(),
            rev: 0,
        };
        // ---- decoration (sequential: canopies may cross chunk borders) --
        let keys: Vec<(i32, i32)> = w.chunks.keys().copied().collect();
        for (cx, cz) in keys {
            w.trees(cx, cz);
        }
        let keys: Vec<(i32, i32)> = w.chunks.keys().copied().collect();
        for (cx, cz) in keys {
            w.compute_sky(cx, cz);
            w.compute_light(cx, cz);
        }
        w
    }

    // ------------------------------------------------------------ access --
    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        if y < 0 || y as usize >= CHY {
            return AIR;
        }
        let (cx, cz) = (x.div_euclid(CH as i32), z.div_euclid(CH as i32));
        match self.chunks.get(&(cx, cz)) {
            Some(ch) => {
                let lx = (x - cx * CH as i32) as usize;
                let lz = (z - cz * CH as i32) as usize;
                ch.blocks[cidx(lx, y as usize, lz)]
            }
            None => AIR,
        }
    }

    #[inline]
    pub fn solid_at(&self, x: i32, y: i32, z: i32) -> bool {
        is_solid(self.get(x, y, z))
    }

    pub fn set(&mut self, x: i32, y: i32, z: i32, bid: u8, record: bool) -> bool {
        if y < 0 || y as usize >= CHY || block(bid).is_none() {
            return false;
        }
        let (cx, cz) = (x.div_euclid(CH as i32), z.div_euclid(CH as i32));
        let Some(ch) = self.chunks.get_mut(&(cx, cz)) else { return false };
        let lx = (x - cx * CH as i32) as usize;
        let lz = (z - cz * CH as i32) as usize;
        if ch.blocks[cidx(lx, y as usize, lz)] == bid {
            return false;
        }
        ch.blocks[cidx(lx, y as usize, lz)] = bid;
        self.rev += 1;
        if record {
            self.modified.insert((x, y, z), bid);
        }
        self.relight_near(x, y, z);
        true
    }

    /// First empty cell above ground — safe spawn height. O(1) via cached sky
    /// columns (improvement over the Python downward scan).
    pub fn surface_y(&self, x: i32, z: i32) -> i32 {
        let (cx, cz) = (x.div_euclid(CH as i32), z.div_euclid(CH as i32));
        let sh = match self.chunks.get(&(cx, cz)) {
            Some(ch) => {
                let lx = (x - cx * CH as i32) as usize;
                let lz = (z - cz * CH as i32) as usize;
                ch.sky_h[lz * CH + lx] as i32
            }
            None => {
                let mut y = CHY as i32 - 1;
                while y > 0 && matches!(self.get(x, y, z), AIR | WATER) {
                    y -= 1;
                }
                return (y + 1).min(CHY as i32 - 2);
            }
        };
        (sh + 1).min(CHY as i32 - 2).max(1)
    }

    // ---------------------------------------------------------- lighting --
    fn compute_sky(&mut self, cx: i32, cz: i32) {
        let Some(ch) = self.chunks.get_mut(&(cx, cz)) else { return };
        for lz in 0..CH {
            for lx in 0..CH {
                let mut h = -1i32;
                for y in (0..CHY).rev() {
                    if !transmits_light(ch.blocks[cidx(lx, y, lz)]) {
                        h = y as i32;
                        break;
                    }
                }
                ch.sky_h[lz * CH + lx] = h as i16;
            }
        }
    }

    fn compute_light(&mut self, cx: i32, cz: i32) {
        let Some(ch) = self.chunks.get_mut(&(cx, cz)) else { return };
        let mut light = vec![0u8; CH * CH * CHY];
        // skylight columns
        for lz in 0..CH {
            for lx in 0..CH {
                let sh = ch.sky_h[lz * CH + lx] as i32;
                if sh < 0 {
                    for y in 0..CHY {
                        light[cidx(lx, y, lz)] = 15;
                    }
                    continue;
                }
                for y in (sh as usize + 1)..CHY {
                    light[cidx(lx, y, lz)] = 15;
                }
                let mut lvl = 15u8;
                for y in (0..=sh as usize).rev() {
                    if !transmits_light(ch.blocks[cidx(lx, y, lz)]) {
                        lvl = lvl.saturating_sub(3);
                    }
                    light[cidx(lx, y, lz)] = lvl;
                }
            }
        }
        // emitter BFS (torch / ember / lava)
        let mut frontier: VecDeque<(usize, usize, usize, u8)> = VecDeque::new();
        for lz in 0..CH {
            for lx in 0..CH {
                for y in 0..CHY {
                    let e = emission(ch.blocks[cidx(lx, y, lz)]);
                    if e > 0 {
                        let i = cidx(lx, y, lz);
                        if light[i] < e {
                            light[i] = e;
                        }
                        frontier.push_back((lx, y, lz, e));
                    }
                }
            }
        }
        while let Some((lx, y, lz, lv)) = frontier.pop_front() {
            if lv <= 2 {
                continue;
            }
            let nl = lv - 1;
            for (dx, dy, dz) in [(1i32, 0i32, 0i32), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (nx, ny, nz) = (lx as i32 + dx, y as i32 + dy, lz as i32 + dz);
                if nx < 0 || ny < 0 || nz < 0 || (nx as usize) >= CH || (ny as usize) >= CHY || (nz as usize) >= CH {
                    continue;
                }
                let (nx, ny, nz) = (nx as usize, ny as usize, nz as usize);
                let nb = ch.blocks[cidx(nx, ny, nz)];
                if nb != AIR && !transmits_light(nb) && nb != LEAVES {
                    continue;
                }
                let i = cidx(nx, ny, nz);
                if light[i] >= nl {
                    continue;
                }
                light[i] = nl;
                frontier.push_back((nx, ny, nz, nl));
            }
        }
        ch.light.copy_from_slice(&light);
    }

    pub fn relight_near(&mut self, x: i32, _y: i32, z: i32) {
        let (cx, cz) = (x.div_euclid(CH as i32), z.div_euclid(CH as i32));
        for dx in -1..=1 {
            for dz in -1..=1 {
                self.compute_sky(cx + dx, cz + dz);
                self.compute_light(cx + dx, cz + dz);
            }
        }
    }

    pub fn light_at(&self, x: i32, y: i32, z: i32) -> u8 {
        if y < 0 || y as usize >= CHY {
            return 15;
        }
        let (cx, cz) = (x.div_euclid(CH as i32), z.div_euclid(CH as i32));
        match self.chunks.get(&(cx, cz)) {
            Some(ch) => {
                let lx = (x - cx * CH as i32) as usize;
                let lz = (z - cz * CH as i32) as usize;
                ch.light[cidx(lx, y as usize, lz)]
            }
            None => 15,
        }
    }

    // ------------------------------------------------------------- trees --
    fn trees(&mut self, cx: i32, cz: i32) {
        let ox = cx * CH as i32;
        let oz = cz * CH as i32;
        let mut cand: Vec<(usize, usize, usize, usize)> = Vec::new();
        if let Some(ch) = self.chunks.get(&(cx, cz)) {
            for lx in 1..CH - 1 {
                for lz in 1..CH - 1 {
                    let sh = ch.sky_h[lz * CH + lx] as i32;
                    if sh <= SEA || sh < 0 {
                        continue;
                    }
                    if ch.blocks[cidx(lx, sh as usize, lz)] != GRASS {
                        continue;
                    }
                    let gx = (ox + lx as i32) as i64;
                    let gz = (oz + lz as i32) as i64;
                    if hash2(self.seed.wrapping_add(55), gx, gz) < 0.014 {
                        let th = 4 + (hash2(self.seed.wrapping_add(56), gx, gz) * 3.0) as usize;
                        if sh as usize + th + 2 < CHY {
                            cand.push((lx, sh as usize, lz, th));
                        }
                    }
                }
            }
        }
        for (lx, y, lz, th) in cand {
            if let Some(ch) = self.chunks.get_mut(&(cx, cz)) {
                for dy in 1..=th {
                    ch.blocks[cidx(lx, y + dy, lz)] = LOG;
                }
            }
            for ddy in -1i32..=1 {
                let yy = (y + th) as i32 + ddy;
                if yy < 0 || yy as usize >= CHY {
                    continue;
                }
                let rad = if ddy <= 0 { 2i32 } else { 1 };
                for dx in -rad..=rad {
                    for dz in -rad..=rad {
                        if dx.abs() == rad && dz.abs() == rad {
                            continue;
                        }
                        let nx = ox + lx as i32 + dx;
                        let nz = oz + lz as i32 + dz;
                        let key = (nx.div_euclid(CH as i32), nz.div_euclid(CH as i32));
                        if let Some(nc) = self.chunks.get_mut(&key) {
                            let bx = (nx - key.0 * CH as i32) as usize;
                            let bz = (nz - key.1 * CH as i32) as usize;
                            let i = cidx(bx, yy as usize, bz);
                            if nc.blocks[i] == AIR {
                                nc.blocks[i] = LEAVES;
                            }
                        }
                    }
                }
            }
        }
    }

    // --------------------------------------------------- save/load diffs --
    pub fn encode_diffs(&self) -> Vec<[i32; 4]> {
        let mut v: Vec<[i32; 4]> = self
            .modified
            .iter()
            .map(|((x, y, z), b)| [*x, *y, *z, *b as i32])
            .collect();
        v.sort();
        v
    }

    pub fn apply_diffs(&mut self, diffs: &[[i32; 4]]) {
        for d in diffs {
            self.set(d[0], d[1], d[2], d[3].clamp(0, 255) as u8, true);
        }
    }

    /// Drain the edits recorded since the last call (used by the network host
    /// to batch deltas into broadcasts without double-sending).
    pub fn take_diffs(&mut self) -> Vec<[i32; 4]> {
        if self.modified.is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut self.modified) // full re-send is idempotent on peers
    }

    // ------------------------------------------------- raycast (DDA) -----
    /// Amanatides & Woo voxel traversal. Returns (hit_block, face_normal).
    pub fn raycast(
        &self,
        ox: f32,
        oy: f32,
        oz: f32,
        dx: f32,
        dy: f32,
        dz: f32,
        maxd: f32,
    ) -> Option<([i32; 3], [i32; 3])> {
        let ln = (dx * dx + dy * dy + dz * dz).sqrt();
        if ln == 0.0 {
            return None;
        }
        let (dx, dy, dz) = (dx / ln, dy / ln, dz / ln);
        let (mut x, mut y, mut z) = (ox.floor() as i32, oy.floor() as i32, oz.floor() as i32);
        let (step_x, step_y, step_z) = (dx.signum() as i32, dy.signum() as i32, dz.signum() as i32);
        let inf = f32::INFINITY;
        let (tdx, tdy, tdz) = (
            if dx != 0.0 { (1.0 / dx).abs() } else { inf },
            if dy != 0.0 { (1.0 / dy).abs() } else { inf },
            if dz != 0.0 { (1.0 / dz).abs() } else { inf },
        );
        let mut tmx = if dx != 0.0 { (x as f32 + if dx > 0.0 { 1.0 } else { 0.0 } - ox) * tdx } else { inf };
        let mut tmy = if dy != 0.0 { (y as f32 + if dy > 0.0 { 1.0 } else { 0.0 } - oy) * tdy } else { inf };
        let mut tmz = if dz != 0.0 { (z as f32 + if dz > 0.0 { 1.0 } else { 0.0 } - oz) * tdz } else { inf };
        let (mut nx, mut ny, mut nz) = (0i32, 0i32, 0i32);
        let mut t = 0f32;
        for _ in 0..128 {
            let bid = self.get(x, y, z);
            if bid != AIR && bid != WATER && bid != LAVA {
                return Some(([x, y, z], [nx, ny, nz]));
            }
            if tmx < tmy && tmx < tmz {
                x += step_x;
                t = tmx;
                tmx += tdx;
                (nx, ny, nz) = (-step_x, 0, 0);
            } else if tmy < tmz {
                y += step_y;
                t = tmy;
                tmy += tdy;
                (nx, ny, nz) = (0, -step_y, 0);
            } else {
                z += step_z;
                t = tmz;
                tmz += tdz;
                (nx, ny, nz) = (0, 0, -step_z);
            }
            if t > maxd {
                break;
            }
        }
        None
    }
}

// ------------------------------------------------------------- gen ------
fn gen_chunk(seed: u64, cx: i32, cz: i32) -> Chunk {
    let mut ch = Chunk::new();
    let ox = cx * CH as i32;
    let oz = cz * CH as i32;
    let mut heights = [0i32; CH * CH];
    for lz in 0..CH {
        for lx in 0..CH {
            let gx = (ox + lx as i32) as f64;
            let gz = (oz + lz as i32) as f64;
            let n = fbm(seed, gx * 0.018, gz * 0.018, 5, 2.0, 0.5);
            let hill = fbm(seed.wrapping_add(7), gx * 0.006, gz * 0.006, 3, 2.0, 0.5);
            let mut h = (14.0 + n * 18.0 + hill * 14.0) as i32;
            h = h.clamp(3, CHY as i32 - 14);
            let dist_c = (gx * gx + gz * gz).sqrt();
            // quest landmark: snowy mountain ring always exists near spawn
            if dist_c > 55.0 && dist_c < 95.0 {
                h = h.max(44);
            }
            heights[lz * CH + lx] = h;
        }
    }
    for lz in 0..CH {
        for lx in 0..CH {
            let gx = ox + lx as i32;
            let gz = oz + lz as i32;
            let h = heights[lz * CH + lx];
            let dist_c = ((gx as f64).powi(2) + (gz as f64).powi(2)).sqrt();
            let mountain = dist_c > (WORLD_R as f64 * CH as f64 * 0.62);
            let top = if h <= SEA {
                SAND
            } else if mountain {
                if h > 40 { SNOW } else { STONE }
            } else {
                GRASS
            };
            let stone_top = h - 2;
            for y in 0..CHY as i32 {
                let bid = if y == 0 {
                    BEDROCK
                } else if y < stone_top {
                    STONE
                } else if y < h {
                    DIRT
                } else if y == h {
                    top
                } else if y <= SEA && h <= SEA {
                    WATER
                } else {
                    AIR
                };
                ch.blocks[cidx(lx, y as usize, lz)] = bid;
            }
            if h <= SEA {
                ch.blocks[cidx(lx, h.max(0) as usize, lz)] = SAND; // wet floor is sand
            }
            // ores (deterministic hash scatter inside stone)
            for y in 1..stone_top.max(1) as usize {
                if ch.blocks[cidx(lx, y, lz)] != STONE {
                    continue;
                }
                let rr = hash2(seed.wrapping_add(101), gx as i64 * 131 + y as i64, gz as i64 * 57 + (y * 7) as i64);
                let ore = if y < 12 && rr < 0.012 {
                    EMBER_SHARD
                } else if y >= 12 && rr < 0.030 {
                    GOLD_ORE
                } else if y >= 26 && rr < 0.055 {
                    IRON_ORE
                } else if y >= 40 && rr < 0.09 {
                    COAL_ORE
                } else {
                    continue;
                };
                ch.blocks[cidx(lx, y, lz)] = ore;
            }
            // rare lava pockets near bedrock
            if dist_c > 20.0 && hash2(seed.wrapping_add(313), gx as i64, gz as i64) < 0.004 && h > 12 {
                let ly = 2 + (hash2(seed.wrapping_add(314), gx as i64, gz as i64) * 6.0) as usize;
                if ly < stone_top.max(1) as usize {
                    ch.blocks[cidx(lx, ly, lz)] = LAVA;
                }
            }
        }
    }
    ch
}
