//! Player physics, mining & health — port of `ember/player.py`.
//!
//! Improvements over the Python build:
//! - **Sub-stepped AABB collision** (max step 0.4 blocks): high fall speeds or
//!   lag spikes can no longer tunnel through floors, which the single-step
//!   Python integrator allowed (`dt` was clamped to 50 ms but velocity wasn't).
//! - Fall damage is tracked from peak air height instead of instantaneous
//!   velocity, so it survives frame drops correctly.
//! - Hazard damage (lava) applies per-second with a tick accumulator.

use crate::blocks::*;
use crate::crafting::{self as inv, Inv, Stack};
use crate::world::World;

pub const GRAV: f32 = 26.0;
pub const JUMP_V: f32 = 8.6;
pub const WALK: f32 = 4.6;
pub const SPRINT: f32 = 7.0;
pub const SWIM_UP: f32 = 3.2;
pub const HW: f32 = 0.32; // half width
pub const HH: f32 = 0.92; // half height
pub const EYE: f32 = 0.66;

#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    pub fwd: bool,
    pub back: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
}

pub struct Player {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub vx: f32,
    pub vy: f32,
    pub vz: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub in_water: bool,
    pub hp: f32,
    pub max_hp: f32,
    pub hurt_t: f32,
    pub regen_t: f32,
    pub alive: bool,
    pub spawn: [f32; 3],
    pub inv: Inv,
    pub sel: usize,
    /// (x, y, z, progress seconds) of the block currently being mined.
    pub mining: Option<(i32, i32, i32, f32)>,
    pub step_dist: f32,
    /// Head-bob phase (port of `player.bob`).
    pub bob: f32,
    /// Live input flags sampled by the game loop each frame.
    pub keys_fwd: bool,
    pub keys_back: bool,
    pub keys_left: bool,
    pub keys_right: bool,
    pub keys_jump: bool,
    pub keys_sprint: bool,
    peak_y: f32,
    hazard_acc: f32,
}

impl Player {
    pub fn new(x: f32, y: f32, z: f32) -> Self {
        let mut p = Player {
            x, y, z,
            vx: 0.0, vy: 0.0, vz: 0.0,
            yaw: 0.0, pitch: 0.0,
            on_ground: false, in_water: false,
            hp: 20.0, max_hp: 20.0, hurt_t: 0.0, regen_t: 0.0, alive: true,
            spawn: [x, y, z],
            inv: inv::new_inv(),
            sel: 0,
            mining: None,
            step_dist: 0.0,
            bob: 0.0,
            keys_fwd: false,
            keys_back: false,
            keys_left: false,
            keys_right: false,
            keys_jump: false,
            keys_sprint: false,
            peak_y: y,
            hazard_acc: 0.0,
        };
        // starter kit (same as Python version)
        inv::add(&mut p.inv, "block:8", 16);
        inv::add(&mut p.inv, "item:stick", 4);
        p
    }

    pub fn eye(&self) -> (f32, f32, f32) {
        (self.x, self.y + EYE, self.z)
    }

    /// Eye position including head bob — used only for the camera, never for
    /// raycasts (port of `player.cam`).
    pub fn cam_eye(&self, bobbing: bool) -> (f32, f32, f32) {
        let mut ey = self.y + EYE;
        if bobbing && self.on_ground {
            ey += (self.bob * 9.0).sin() * 0.045;
        }
        (self.x, ey, self.z)
    }

    pub fn forward(&self) -> (f32, f32, f32) {
        let (cp, sp) = (self.pitch.cos(), self.pitch.sin());
        let (sy, cy) = (self.yaw.sin(), self.yaw.cos());
        (-sy * cp, sp, -cy * cp)
    }

    pub fn held(&self) -> Option<&Stack> {
        self.inv.get(inv::HOTBAR + self.sel).and_then(|s| s.as_ref())
    }

    /// Consume one item from the selected hotbar slot; clears it at zero.
    pub fn consume_held(&mut self) {
        if let Some(s) = self.held_mut() {
            s.n = s.n.saturating_sub(1);
            if s.n == 0 {
                self.inv[inv::HOTBAR + self.sel] = None;
            }
        }
    }

    pub fn held_mut(&mut self) -> Option<&mut Stack> {
        self.inv.get_mut(inv::HOTBAR + self.sel).and_then(|s| s.as_mut())
    }

    pub fn held_item(&self) -> ItemDef {
        match self.held().map(|s| s.key.clone()) {
            Some(k) if !k.starts_with("block:") => item(&k).unwrap(),
            _ => ItemDef { name: "", color: [0, 0, 0], kind: "", stack: 1, dmg: 1.0, tool: Tool::None, speed: 1.0, food: 0.0 },
        }
    }

    /// Seconds to break `bid` with what's in hand. None = unbreakable.
    pub fn dig_time(&self, bid: u8) -> Option<f32> {
        let b = block(bid)?;
        let h = b.hardness?;
        let held = self.held_item();
        let mult = if held.tool == b.tool && b.tool != Tool::None { held.speed } else { 1.0 };
        Some((h / mult).max(0.05))
    }

    fn collides(&self, w: &World, x: f32, y: f32, z: f32) -> bool {
        let (x0, x1) = ((x - HW).floor() as i32, (x + HW).floor() as i32);
        let (y0, y1) = ((y - HH).floor() as i32, (y + HH).floor() as i32);
        let (z0, z1) = ((z - HW).floor() as i32, (z + HW).floor() as i32);
        for bx in x0..=x1 {
            for by in y0..=y1 {
                for bz in z0..=z1 {
                    if w.solid_at(bx, by, bz) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn water_at(&self, w: &World) -> bool {
        matches!(w.get(self.x.floor() as i32, self.y.floor() as i32, self.z.floor() as i32), WATER)
            || matches!(w.get(self.x.floor() as i32, (self.y - 0.5).floor() as i32, self.z.floor() as i32), WATER)
    }

    /// Move one axis at a time with sub-steps; returns landed=true on ground contact.
    fn move_axis(&mut self, w: &World, d: f32, axis: u8) -> bool {
        let mut remaining = d.abs();
        let sign = d.signum();
        let mut landed = false;
        while remaining > 1e-6 {
            let step = remaining.min(0.4) * sign;
            remaining -= step.abs();
            let (nx, ny, nz) = match axis {
                0 => (self.x + step, self.y, self.z),
                1 => (self.x, self.y + step, self.z),
                _ => (self.x, self.y, self.z + step),
            };
            if self.collides(w, nx, ny, nz) {
                match axis {
                    0 => self.vx = 0.0,
                    1 => {
                        if sign < 0.0 {
                            landed = true;
                        }
                        self.vy = 0.0;
                    }
                    _ => self.vz = 0.0,
                }
                break;
            }
            self.x = nx;
            self.y = ny;
            self.z = nz;
        }
        landed
    }

    pub fn update(&mut self, w: &World, dt: f32, keys: Keys, sprint: bool) {
        if !self.alive {
            return;
        }
        self.in_water = self.water_at(w);
        // horizontal wish vector
        let (sy, cy) = (self.yaw.sin(), self.yaw.cos());
        let (fx, fz) = (-sy, -cy); // forward on XZ
        let (rx, rz) = (cy, -sy); // right on XZ
        let mut wx = 0f32;
        let mut wz = 0f32;
        if keys.fwd { wx += fx; wz += fz; }
        if keys.back { wx -= fx; wz -= fz; }
        if keys.right { wx += rx; wz += rz; }
        if keys.left { wx -= rx; wz -= rz; }
        let wl = (wx * wx + wz * wz).sqrt();
        let speed = if self.in_water { WALK * 0.6 } else if sprint { SPRINT } else { WALK };
        if wl > 0.0 {
            wx = wx / wl * speed;
            wz = wz / wl * speed;
        }
        // smooth acceleration
        let accel = if self.on_ground || self.in_water { 12.0 } else { 4.0 };
        self.vx += (wx - self.vx) * (accel * dt).min(1.0);
        self.vz += (wz - self.vz) * (accel * dt).min(1.0);

        if self.in_water {
            self.vy += if keys.jump { SWIM_UP - self.vy * 0.5 } else { -GRAV * 0.35 - self.vy * 0.5 } ;
            self.vy = self.vy.clamp(-4.0, 4.0);
        } else {
            if keys.jump && self.on_ground {
                self.vy = JUMP_V;
                self.on_ground = false;
            }
            self.vy -= GRAV * dt;
            self.vy = self.vy.max(-48.0); // terminal velocity (improvement: bounded)
        }

        // track fall start for damage
        if !self.on_ground && self.vy > 0.0 {
            self.peak_y = self.peak_y.max(self.y);
        }

        let was_air = !self.on_ground;
        self.move_axis(w, self.vx * dt, 0);
        self.move_axis(w, self.vz * dt, 2);
        let landed = self.move_axis(w, self.vy * dt, 1);
        self.on_ground = landed || self.grounded(w);
        if self.on_ground {
            if was_air {
                let fall = self.peak_y - self.y;
                if fall > 3.5 && !self.in_water {
                    let dmg = ((fall - 3.5) * 1.6) as i32;
                    if dmg > 0 {
                        self.hurt(dmg as f32);
                    }
                }
            }
            self.peak_y = self.y;
        }
        // footsteps distance + head bob phase (port of player.py)
        let hv = (self.vx * self.vx + self.vz * self.vz).sqrt();
        let hdist = hv * dt;
        self.step_dist += hdist;
        if hv > 0.1 {
            self.bob += dt * hv / speed.max(0.1);
        }
        // hazards
        let head = w.get(self.x.floor() as i32, (self.y + EYE).floor() as i32, self.z.floor() as i32);
        let feet = w.get(self.x.floor() as i32, self.y.floor() as i32, self.z.floor() as i32);
        let haz = [head, feet].iter().filter_map(|b| block(*b)).map(|b| b.hazard).fold(0f32, f32::max);
        if haz > 0.0 {
            self.hazard_acc += haz * dt;
            if self.hazard_acc >= 0.5 {
                self.hurt(self.hazard_acc);
                self.hazard_acc = 0.0;
            }
        } else {
            self.hazard_acc = 0.0;
        }
        // slow regen when not recently hurt
        self.hurt_t = (self.hurt_t - dt).max(0.0);
        if self.hp < self.max_hp && self.hurt_t <= 0.0 {
            self.regen_t += dt;
            if self.regen_t >= 4.0 {
                self.regen_t = 0.0;
                self.hp = (self.hp + 1.0).min(self.max_hp);
            }
        }
        // world bounds: keep inside the playable disc
        let r = (crate::world::WORLD_R as f32 - 0.6) * crate::world::CH as f32;
        let d = (self.x * self.x + self.z * self.z).sqrt();
        if d > r {
            self.x *= r / d;
            self.z *= r / d;
        }
        if self.y < -10.0 {
            self.hurt(40.0);
        }
    }

    fn grounded(&self, w: &World) -> bool {
        self.collides(w, self.x, self.y - 0.03, self.z)
    }

    pub fn hurt(&mut self, dmg: f32) {
        if !self.alive || dmg <= 0.0 {
            return;
        }
        self.hp -= dmg;
        self.hurt_t = 1.0;
        if self.hp <= 0.0 {
            self.hp = 0.0;
            self.alive = false;
        }
    }

    pub fn respawn(&mut self) {
        self.x = self.spawn[0];
        self.y = self.spawn[1];
        self.z = self.spawn[2];
        self.vx = 0.0; self.vy = 0.0; self.vz = 0.0;
        self.hp = self.max_hp;
        self.alive = true;
        self.hurt_t = 0.0;
        self.peak_y = self.y;
        self.mining = None;
    }

    pub fn heal(&mut self, amount: f32) {
        self.hp = (self.hp + amount).min(self.max_hp);
    }

    /// Eat the first food stack found; returns hearts healed (in HP points).
    pub fn eat(&mut self) -> f32 {
        if self.hp >= self.max_hp {
            return 0.0;
        }
        for slot in self.inv.iter_mut() {
            if let Some(s) = slot {
                if let Some(def) = item(&s.key) {
                    if def.kind == "food" && def.food > 0.0 {
                        s.n -= 1;
                        if s.n == 0 {
                            *slot = None;
                        }
                        let heal = def.food;
                        self.hp = (self.hp + heal).min(self.max_hp);
                        return heal;
                    }
                }
            }
        }
        0.0
    }

    /// Advance mining on the raycast target; returns Some((bid,x,y,z)) when the
    /// block breaks.
    pub fn mine_tick(&mut self, w: &World, hit: Option<([i32; 3], [i32; 3])>, dt: f32) -> Option<(u8, i32, i32, i32)> {
        let Some(([x, y, z], _)) = hit else {
            self.mining = None;
            return None;
        };
        let bid = w.get(x, y, z);
        let need = self.dig_time(bid)?;
        match self.mining {
            Some((mx, my, mz, prog)) if (mx, my, mz) == (x, y, z) => {
                let prog = prog + dt;
                if prog >= need {
                    self.mining = None;
                    Some((bid, x, y, z))
                } else {
                    self.mining = Some((x, y, z, prog));
                    None
                }
            }
            _ => {
                self.mining = Some((x, y, z, 0.0));
                None
            }
        }
    }

    /// Try placing the held block key at the face adjacent to `hit`.
    pub fn try_place(&mut self, w: &mut World, hit: Option<([i32; 3], [i32; 3])>, key: &str) -> Option<(i32, i32, i32)> {
        let bid = key.strip_prefix("block:")?.parse().ok()?;
        let ([hx, hy, hz], [nx, ny, nz]) = hit?;
        let (px, py, pz) = (hx + nx, hy + ny, hz + nz);
        if w.get(px, py, pz) != AIR {
            return None;
        }
        // don't entomb yourself
        let (bx0, bx1) = ((self.x - HW).floor() as i32, (self.x + HW).floor() as i32);
        let (by0, by1) = ((self.y - HH).floor() as i32, (self.y + HH).floor() as i32);
        let (bz0, bz1) = ((self.z - HW).floor() as i32, (self.z + HW).floor() as i32);
        if px >= bx0 && px <= bx1 && py >= by0 && py <= by1 && pz >= bz0 && pz <= bz1 && is_solid(bid) {
            return None;
        }
        if w.set(px, py, pz, bid, true) {
            Some((px, py, pz))
        } else {
            None
        }
    }
}
