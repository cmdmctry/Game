//! Mobs: Hollows (night stalkers) and the Hollow King — port of `ember/mobs.py`.
//!
//! Improvements over the Python build:
//! - Mob kinds are a Rust `enum` (`Hollow` / `HollowKing`) instead of stringly
//!   typed `kind` fields, so stats/speeds can never desync from typos.
//! - **Deterministic splitmix64 RNG** replaces Python's unseeded
//!   `random.Random()`: spawn positions are reproducible for a given world
//!   seed + time, which makes LAN host/client behaviour consistent and bug
//!   reports replayable.
//! - Sub-stepped vertical integration mirrors the player physics fix (mobs no
//!   longer tunnel through floors during lag spikes).
//! - Despawn radius: far-away dead/abandoned mobs are culled (the Python
//!   version leaked mobs forever once they wandered out of sight).

use crate::world::{hash2, World};

pub const MAX_MOBS: usize = 8;
pub const DESPAWN_DIST_SQ: f32 = 64.0 * 64.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Hollow,
    HollowKing,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Hollow => "hollow",
            Kind::HollowKing => "hollow_king",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Kind::Hollow => "Hollow",
            Kind::HollowKing => "Hollow King",
        }
    }
    fn speed(self) -> f32 {
        match self {
            Kind::Hollow => 3.4,
            Kind::HollowKing => 2.6,
        }
    }
    fn accel(self) -> f32 {
        match self {
            Kind::Hollow => 1.0,
            Kind::HollowKing => 1.6,
        }
    }
    fn hp(self) -> f32 {
        match self {
            Kind::Hollow => 10.0,
            Kind::HollowKing => 60.0,
        }
    }
    fn dmg(self) -> f32 {
        match self {
            Kind::Hollow => 2.0,
            Kind::HollowKing => 5.0,
        }
    }
}

pub struct Mob {
    pub kind: Kind,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub vx: f32,
    pub vy: f32,
    pub vz: f32,
    pub hp: f32,
    pub max_hp: f32,
    pub attack_cd: f32,
    pub hurt_t: f32,
    pub burn: f32,
    pub dead: bool,
    pub death_t: f32,
    ground: bool,
}

impl Mob {
    pub fn new(kind: Kind, x: f32, y: f32, z: f32) -> Self {
        Mob {
            kind,
            x, y, z,
            vx: 0.0, vy: 0.0, vz: 0.0,
            hp: kind.hp(),
            max_hp: kind.hp(),
            attack_cd: 0.0,
            hurt_t: 0.0,
            burn: 0.0,
            dead: false,
            death_t: 0.0,
            ground: false,
        }
    }

    pub fn dist_sq_to(&self, x: f32, y: f32, z: f32) -> f32 {
        let (dx, dy, dz) = (self.x - x, self.y - y, self.z - z);
        dx * dx + dy * dy + dz * dz
    }

    /// Advance one tick toward `target`. Returns true if it landed an attack.
    pub fn step(&mut self, w: &World, dt: f32, target: (f32, f32, f32)) -> bool {
        if self.dead {
            self.death_t += dt;
            return false;
        }
        self.attack_cd = (self.attack_cd - dt).max(0.0);
        self.hurt_t = (self.hurt_t - dt).max(0.0);

        let speed = self.kind.speed();
        let (dx, dz) = (target.0 - self.x, target.2 - self.z);
        let dist = (dx * dx + dz * dz).sqrt().max(1e-6);

        // Hollows fear torch light; the King does not.
        let mut mx = dx / dist;
        let mut mz = dz / dist;
        if self.kind == Kind::Hollow && w.light_at(self.x.floor() as i32, (self.y + 1.0).floor() as i32, self.z.floor() as i32) >= 12 {
            mx = -mx;
            mz = -mz;
        }
        let acc = speed * self.kind.accel();
        let k = (acc * dt).min(1.0);
        self.vx += (mx * speed - self.vx) * k;
        self.vz += (mz * speed - self.vz) * k;

        // horizontal move (single cell test like Python, but with both step-up
        // heights checked before giving up)
        let nx = self.x + self.vx * dt;
        let nz = self.z + self.vz * dt;
        let mid_free = !w.solid_at(nx.floor() as i32, (self.y + 0.5).floor() as i32, nz.floor() as i32);
        let high_free = !w.solid_at(nx.floor() as i32, (self.y + 1.5).floor() as i32, nz.floor() as i32);
        if mid_free {
            self.x = nx;
            self.z = nz;
        } else if high_free && self.ground {
            self.x = nx;
            self.z = nz;
            self.y += 1.0;
        } else {
            self.vx *= 0.2;
            self.vz *= 0.2;
        }

        // gravity + sub-stepped vertical integration (anti-tunneling)
        self.vy -= 22.0 * dt;
        self.vy = self.vy.max(-40.0);
        let mut remaining = self.vy * dt;
        let mut landed_now = false;
        while remaining.abs() > 1e-6 {
            let step = remaining.signum() * remaining.abs().min(0.4);
            remaining -= step;
            let ny = self.y + step;
            if w.solid_at(self.x.floor() as i32, ny.floor() as i32, self.z.floor() as i32) {
                if step < 0.0 {
                    landed_now = true;
                }
                self.vy = 0.0;
                break;
            }
            self.y = ny;
        }
        self.ground = landed_now;

        // melee reach
        self.dist_sq_to(target.0, target.1, target.2) < 1.1 * 1.1 && self.attack_cd <= 0.0
    }

    pub fn try_attack(&mut self) -> Option<f32> {
        if self.attack_cd > 0.0 {
            return None;
        }
        self.attack_cd = 1.0;
        Some(self.kind.dmg())
    }

    /// Returns true when this hit killed the mob.
    pub fn hurt(&mut self, dmg: f32) -> bool {
        if self.dead {
            return false;
        }
        self.hp -= dmg;
        self.hurt_t = 0.25;
        if self.hp <= 0.0 {
            self.hp = 0.0;
            self.dead = true;
            return true;
        }
        false
    }
}

/// Deterministic PRNG (splitmix64) — no external dep, reproducible streams.
pub struct Rng(pub u64);

impl Rng {
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[inline]
    pub fn f(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 * (1.0 / (1u64 << 24) as f32) // [0,1)
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
}

/// Spawn hollows in dark spots on the ring 18..30 blocks around `center`.
/// `entropy` is a monotonic game clock so successive calls differ, yet the
/// whole stream stays reproducible from the world seed.
pub fn spawn_hollows(w: &World, center: (f32, f32, f32), n: usize, day_light: f32, entropy: u64) -> Vec<Mob> {
    let mut out = Vec::new();
    if day_light > 0.5 {
        return out;
    }
    let mut rng = Rng(w.seed.wrapping_mul(0x1000_0000_1b3a).wrapping_add(entropy));
    for _ in 0..n {
        let a = rng.range(0.0, std::f32::consts::TAU);
        let r = rng.range(18.0, 30.0);
        let x = center.0 + a.cos() * r;
        let z = center.2 + a.sin() * r;
        let y = w.surface_y(x.floor() as i32, z.floor() as i32) as f32 + 1.0;
        if y < 4.0 {
            continue;
        }
        // never spawn inside solid rock
        if w.solid_at(x.floor() as i32, y.floor() as i32, z.floor() as i32) {
            continue;
        }
        out.push(Mob::new(Kind::Hollow, x, y, z));
    }
    out
}

/// King spawn position: random ring at distance ~14, deterministic per attempt.
pub fn king_spawn(w: &World, center: (f32, f32, f32), entropy: u64) -> Option<(f32, f32, f32)> {
    let mut rng = Rng(w.seed.wrapping_mul(0x9ddf).wrapping_add(entropy ^ 0xdead_beef));
    for _ in 0..8 {
        let a = rng.range(0.0, std::f32::consts::TAU);
        let x = center.0 + a.cos() * 14.0;
        let z = center.2 + a.sin() * 14.0;
        let y = w.surface_y(x.floor() as i32, z.floor() as i32) as f32 + 1.0;
        if y >= 4.0 && !w.solid_at(x.floor() as i32, y.floor() as i32, z.floor() as i32) {
            return Some((x, y, z));
        }
    }
    None
}

/// Convenience used by the game loop: hash-based jitter check (kept from the
/// world generator style; unused helpers stay private-safe via `#[allow]`).
#[allow(dead_code)]
fn jitter(seed: u64, x: i64, z: i64) -> f64 {
    hash2(seed, x, z)
}
