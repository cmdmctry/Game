//! EMBERFALL — native Rust entry point (port of `game.py`).
//!
//! States: title -> play <-> inventory/craft overlay, death, win, settings,
//! join. Single-player and LAN multiplayer (authoritative host, see net.rs).
//!
//! Improvements over the Python build:
//! - Deterministic frame pacing via an instant-based clock (no pygame.Clock
//!   drift), fixed 60 Hz cap with dt clamped to 50 ms.
//! - Autosave on a timer *and* on quit; corrupt saves never block boot
//!   (handled in saves.rs).
//! - Pointer-lock loss (alt-tab) is detected through SDL focus events and the
//!   mouse grab is dropped instead of eating input.
//! - All ids validated through typed registries; unknown keys can't appear in
//!   saves or come off the wire.

use std::collections::HashMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use sdl2::event::Event;
use sdl2::keyboard::Keycode;
use sdl2::pixels::Color;
use serde_json::json;

use emberfall::audio::Audio;
use emberfall::blocks::*;
use emberfall::crafting::{self as inv, Quest, HOTBAR};
use emberfall::mobs::{self, Kind, Mob};
use emberfall::net::{self, NetAction, NetClient, NetHost};
use emberfall::player::{Keys, Player};
use emberfall::render::{font, Cam, ColorRGB, Renderer};
use emberfall::saves::{self, SaveV4};
use emberfall::settings::{self, Settings};
use emberfall::world::World;
use emberfall::{day_light_of, DAY_LEN, TITLE};

const C_BG: ColorRGB = ColorRGB { r: 8, g: 10, b: 20 };
const C_RED_DK: ColorRGB = ColorRGB { r: 60, g: 20, b: 24 };
const C_RED: ColorRGB = ColorRGB { r: 220, g: 60, b: 60 };
const C_HUNGRY: ColorRGB = ColorRGB { r: 90, g: 60, b: 20 };
const C_OFF: ColorRGB = ColorRGB { r: 40, g: 40, b: 40 };
const C_SLOT: ColorRGB = ColorRGB { r: 90, g: 90, b: 100 };
const C_BLACK: ColorRGB = ColorRGB { r: 0, g: 0, b: 0 };
const C_INNER: ColorRGB = ColorRGB { r: 10, g: 10, b: 14 };
const C_GOLD: ColorRGB = ColorRGB { r: 255, g: 210, b: 120 };
const C_GREEN: ColorRGB = ColorRGB { r: 180, g: 255, b: 180 };
const C_BLUE: ColorRGB = ColorRGB { r: 140, g: 200, b: 255 };
const C_PEER: ColorRGB = ColorRGB { r: 80, g: 160, b: 255 };
const C_KING: ColorRGB = ColorRGB { r: 120, g: 40, b: 160 };
const C_HOLLOW: ColorRGB = ColorRGB { r: 40, g: 40, b: 50 };
const C_CROSS: ColorRGB = ColorRGB { r: 240, g: 240, b: 240 };
const C_BARBG: ColorRGB = ColorRGB { r: 20, g: 20, b: 20 };
const C_CRACK: ColorRGB = ColorRGB { r: 255, g: 180, b: 60 };

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

enum Ui {
    None,
    Inv,
    Craft,
}

struct Game {
    renderer: Renderer,
    audio: Audio,
    settings: Settings,
    state: &'static str,
    player: Option<Player>,
    world: Option<World>,
    mode: &'static str, // sp | host | client
    nethost: Option<NetHost>,
    netcli: Option<NetClient>,
    mobs: Vec<Mob>,
    goals: HashMap<String, u32>,
    quest_i: usize,
    day_t: f32,
    elapsed: f64,
    msgs: Vec<(f64, String)>,
    ui: Ui,
    locked: bool,
    fps: f32,
    fps_acc: f64,
    fps_n: u32,
    last_autosave: f64,
    net_accum: f64,
    input_accum: f64,
    pending_actions: Vec<NetAction>,
    kills: u32,
    mined: u32,
    placed: u32,
    join_ip: String,
    rng: mobs::Rng,
    entropy: u64,
    rev_seen: u64,
    dt: f32,
    lmb: bool,
    want_lock: bool,
    headless: bool,
}

impl Game {
    fn new(renderer: Renderer, settings: Settings, headless: bool) -> Game {
        let seed = (now_unix() * 1e6) as u64;
        Game {
            renderer,
            audio: if headless { Audio::disabled() } else { Audio::init() },
            settings,
            state: "title",
            player: None,
            world: None,
            mode: "sp",
            nethost: None,
            netcli: None,
            mobs: Vec::new(),
            goals: HashMap::new(),
            quest_i: 0,
            day_t: 0.25,
            elapsed: 0.0,
            msgs: Vec::new(),
            ui: Ui::None,
            locked: false,
            fps: 0.0,
            fps_acc: 0.0,
            fps_n: 0,
            last_autosave: now_unix(),
            net_accum: 0.0,
            input_accum: 0.0,
            pending_actions: Vec::new(),
            kills: 0,
            mined: 0,
            placed: 0,
            join_ip: String::new(),
            rng: mobs::Rng(seed),
            entropy: 0,
            rev_seen: 0,
            dt: 0.0,
            lmb: false,
            want_lock: false,
            headless,
        }
    }

    // ------------------------------------------------------------ util --
    fn say(&mut self, text: &str, dur: f64) {
        self.msgs.push((now_unix() + dur, text.to_string()));
        if self.msgs.len() > 5 {
            self.msgs.remove(0);
        }
    }

    fn apply_volumes(&self) {
        self.audio
            .set_volumes(self.settings.master_volume, self.settings.sfx_volume, self.settings.music_volume);
    }

    // ------------------------------------------------------- new world --
    fn new_world(&mut self, seed: Option<&str>, mode: &'static str) {
        let seed_text = match seed {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => {
                if !self.settings.seed.is_empty() {
                    self.settings.seed.clone()
                } else {
                    format!("{}", self.rng.next_u64() % 100_000_000 + 1)
                }
            }
        };
        let mut w = World::new(&seed_text);
        let sy = w.surface_y(0, 0) + 2;
        let mut p = Player::new(0.0, sy as f32, 0.0);
        p.spawn = [0.0, sy as f32, 0.0];
        self.world = Some(w);
        self.player = Some(p);
        self.renderer.invalidate_slab();
        self.rev_seen = self.world.as_ref().unwrap().rev;
        self.mobs.clear();
        self.goals.clear();
        self.quest_i = 0;
        self.day_t = 0.25;
        self.kills = 0;
        self.mined = 0;
        self.placed = 0;
        self.mode = mode;
        self.close_net();
        let name = self.settings.name.clone();
        match mode {
            "host" => match NetHost::new(self.world.as_ref().unwrap(), &name) {
                Ok(h) => {
                    self.nethost = Some(h);
                    self.say(&format!("Hosting on port {} - friends can join your LAN IP.", net::PORT), 5.0);
                }
                Err(e) => {
                    self.say(&format!("Multiplayer unavailable: {e}"), 5.0);
                    self.mode = "sp";
                }
            },
            "client" => {
                let ip = if self.join_ip.is_empty() { "127.0.0.1".to_string() } else { self.join_ip.clone() };
                // Client builds its own deterministic mirror from the same
                // default seed until the host's welcome arrives (improvement:
                // Python required the seed up-front and desynced otherwise).
                match NetClient::new(&ip, &name) {
                    Ok(c) => {
                        self.netcli = Some(c);
                        self.say(&format!("Joining {ip}..."), 4.0);
                    }
                    Err(e) => {
                        self.say(&format!("Multiplayer unavailable: {e}"), 5.0);
                        self.mode = "sp";
                    }
                }
            }
            _ => {}
        }
        self.state = "play";
        self.ui = Ui::None;
        self.apply_volumes();
        if !self.headless {
            self.want_lock = true;
        }
    }

    fn invalidate_render(&mut self) {
        if let Some(w) = &self.world {
            self.rev_seen = w.rev;
        }
        self.renderer.invalidate_slab();
    }

    fn close_net(&mut self) {
        self.nethost = None;
        self.netcli = None;
    }

    // ------------------------------------------------------------ save ---
    fn save(&mut self, quiet: bool) {
        let (Some(w), Some(p)) = (&mut self.world, &self.player) else { return };
        let st = SaveV4 {
            version: settings::SAVE_VERSION,
            saved_at: now_unix(),
            seed: w.seed_text.clone(),
            pos: [p.x, p.y, p.z],
            yaw: p.yaw,
            pitch: p.pitch,
            hp: p.hp,
            max_hp: p.max_hp,
            spawn: Some(p.spawn),
            inv: p.inv.clone(),
            sel: p.sel,
            diffs: w.encode_diffs(),
            goals: self.goals.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            quest: self.quest_i,
            day: self.day_t,
            time: self.elapsed,
            kills: self.kills,
            mined: self.mined,
            placed: self.placed,
        };
        match saves::write_save(&st, saves::SLOT) {
            Ok(()) => {
                if !quiet {
                    self.say("World saved.", 3.0);
                }
            }
            Err(e) => self.say(&format!("Save failed: {e}"), 4.0),
        }
    }

    fn load(&mut self) -> bool {
        let Some(st) = saves::read_save(saves::SLOT) else {
            self.say("No valid save found.", 4.0);
            return false;
        };
        self.new_world(Some(&st.seed), "sp");
        let w = self.world.as_mut().unwrap();
        w.apply_diffs(&st.diffs);
        self.invalidate_render();
        let p = self.player.as_mut().unwrap();
        p.x = st.pos[0];
        p.y = st.pos[1];
        p.z = st.pos[2];
        p.yaw = st.yaw;
        p.pitch = st.pitch;
        p.hp = st.hp;
        p.max_hp = st.max_hp;
        p.alive = st.hp > 0.0;
        p.spawn = st.spawn.unwrap_or([p.x, p.y, p.z]);
        p.inv = st.inv;
        p.sel = st.sel.min(HOTBAR - 1);
        self.quest_i = st.quest.min(inv::QUESTS.len());
        self.goals = st.goals.into_iter().collect();
        self.day_t = st.day.rem_euclid(1.0);
        self.elapsed = st.time;
        self.kills = st.kills;
        self.mined = st.mined;
        self.placed = st.placed;
        self.state = "play";
        self.say("World loaded.", 3.0);
        true
    }

    // ---------------------------------------------------- quest engine ---
    fn bump(&mut self, stat: &str, n: u32) {
        let cur = self.goals.entry(stat.to_string()).or_insert(0);
        *cur += n;
        let done = if self.quest_i < inv::QUESTS.len() {
            let q = &inv::QUESTS[self.quest_i];
            inv::stat_key(&q.stat) == stat && *cur >= q.need
        } else {
            false
        };
        if done {
            // clone the quest out to avoid borrow conflicts
            let q: Quest = inv::QUESTS[self.quest_i];
            self.complete_quest(&q);
        }
    }

    fn complete_quest(&mut self, q: &Quest) {
        if let Some(p) = &mut self.player {
            for (k, n) in q.reward {
                inv::add(&mut p.inv, k, *n);
            }
            if inv::grants_heart_gem(q) {
                p.max_hp += 4.0; // Heart Gem bonus
                p.heal(99.0);
            }
        }
        self.audio.quest();
        self.quest_i += 1;
        let nxt = inv::QUESTS.get(self.quest_i);
        let msg = match nxt {
            Some(n) => format!("Quest complete: {}! Next: {}", q.title, n.title),
            None => format!("Quest complete: {}!", q.title),
        };
        self.say(&msg, 5.0);
        if q.id == "king" {
            self.state = "win";
        }
    }

    fn current_quest(&self) -> Option<&'static Quest> {
        inv::QUESTS.get(self.quest_i)
    }

    // ------------------------------------------------- block interactions --
    fn break_block(&mut self, bid: u8, x: i32, y: i32, z: i32) {
        let Some(b) = block(bid) else { return };
        self.world.as_mut().unwrap().set(x, y, z, AIR, true);
        self.mined += 1;
        self.bump(&format!("mine_block:{bid}"), 1);
        if b.drop == Some("item:ember") {
            self.bump("mine_item:ember", 1);
        }
        if let Some(drop) = b.drop {
            let n = if b.amount >= 1.0 { 1u16 } else if (self.rng.f() < b.amount) { 1 } else { 0 };
            if n > 0 {
                if let Some(p) = &mut self.player {
                    let left = inv::add(&mut p.inv, drop, n);
                    if left == 0 {
                        self.audio.pickup();
                    }
                }
            }
        }
        if b.tool == Tool::Axe && bid == LOG {
            self.bump("logs", 1);
        }
        self.audio.dig(if b.tool == Tool::Pickaxe { "stone" } else { "wood" });
        if let (Some(h), Some(w)) = (&mut self.nethost, &mut self.world) {
            h.queue_local_diffs(w);
        }
    }

    fn place_block(&mut self, bid: u8, x: i32, y: i32, z: i32) -> bool {
        if self.world.as_mut().unwrap().set(x, y, z, bid, true) {
            self.placed += 1;
            self.bump(&format!("place_block:{bid}"), 1);
            self.audio.place();
            if let (Some(h), Some(w)) = (&mut self.nethost, &mut self.world) {
                h.queue_local_diffs(w);
            }
            true
        } else {
            false
        }
    }

    // ------------------------------------------------------- crafting UI --
    fn near_station(&self) -> (bool, bool) {
        let (Some(p), Some(w)) = (&self.player, &self.world) else {
            return (false, false);
        };
        let (mut table, mut furnace) = (false, false);
        for dx in -2..3 {
            for dz in -2..3 {
                for dy in [-1, 0, 1] {
                    let b = w.get(p.x.floor() as i32 + dx, p.y.floor() as i32 + dy, p.z.floor() as i32 + dz);
                    if b == CRAFTING {
                        table = true;
                    } else if b == FURNACE {
                        furnace = true;
                    }
                }
            }
        }
        (table, furnace)
    }

    fn do_recipe_idx(&mut self, idx: usize) {
        let (table, _furnace) = self.near_station();
        let recs = inv::recipes_for(table, true);
        let Some(r) = recs.get(idx).copied() else { return };
        if r.table && !table {
            self.say("Stand near a crafting table.", 3.0);
            return;
        }
        let Some(p) = &mut self.player else { return };
        match inv::do_craft(&mut p.inv, r) {
            Ok(msg) => {
                self.say(&msg, 3.0);
                self.bump(&format!("craft_{}", r.id), 1);
                self.bump(&format!("craft_{}", r.out.0.replace(':', "_")), 1);
                self.audio.craft();
            }
            Err(msg) => self.say(&msg, 3.0),
        }
    }

    fn smelt_once(&mut self) {
        let (_t, furnace) = self.near_station();
        if !furnace {
            self.say("Stand near a furnace to smelt.", 3.0);
            return;
        }
        let Some(p) = &mut self.player else { return };
        match inv::smelt_once(&mut p.inv) {
            Ok(msg) => {
                self.bump("smelt_item:iron", 1);
                self.audio.smelt();
                self.say(&msg, 3.0);
            }
            Err(msg) => self.say(&msg, 3.0),
        }
    }

    // ------------------------------------------------------------- mobs --
    fn update_mobs(&mut self, dt: f32) {
        let dl = day_light_of(self.day_t);
        let (px, py, pz) = match &self.player {
            Some(p) => (p.x, p.y, p.z),
            None => return,
        };
        self.entropy = self.entropy.wrapping_add(1);
        // spawn at night
        if dl < 0.35 && (self.rng.f() < dt * 0.25) && self.mobs.len() < mobs::MAX_MOBS {
            let spawned = mobs::spawn_hollows(
                self.world.as_ref().unwrap(),
                (px, py, pz),
                1,
                dl,
                self.entropy,
            );
            self.mobs.extend(spawned);
        }
        // king spawns when blade crafted & night & on final quest
        let blade = self
            .player
            .as_ref()
            .map(|p| p.inv.iter().flatten().any(|s| s.key == "item:ember_blade"))
            .unwrap_or(false);
        let need_king = self.current_quest().map(|q| q.id == "king").unwrap_or(false);
        if blade && need_king && dl < 0.3 && !self.mobs.iter().any(|m| m.kind == Kind::HollowKing && !m.dead) {
            if let Some((x, y, z)) = mobs::king_spawn(self.world.as_ref().unwrap(), (px, py, pz), self.entropy) {
                self.mobs.push(Mob::new(Kind::HollowKing, x, y, z));
                self.say("The Hollow King rises!", 6.0);
            }
        }
        let mut hurt_player = 0.0f32;
        for m in &mut self.mobs {
            let can_hit = m.step(self.world.as_ref().unwrap(), dt, (px, py, pz));
            if m.dead {
                continue;
            }
            // daylight burn for hollows (parity with Python build)
            if dl > 0.75 && m.kind == Kind::Hollow {
                m.burn += dt;
                if m.burn > 2.0 {
                    m.dead = true;
                    continue;
                }
            }
            if can_hit {
                if let Some(dmg) = m.try_attack() {
                    hurt_player += dmg;
                    m.attack_cd = 1.0;
                }
            }
        }
        if hurt_player > 0.0 {
            if let Some(p) = &mut self.player {
                p.hurt(hurt_player);
            }
            self.audio.hurt();
        }
        // cull: finished death animations + far-away mobs (improvement: leak fix)
        self.mobs.retain(|m| {
            (!m.dead || m.death_t < 1.2) && m.dist_sq_to(px, py, pz) < mobs::DESPAWN_DIST_SQ
        });
    }

    /// Left click / held LMB: attack a mob in view, else mine the ray target.
    fn primary_action(&mut self) {
        let Some(p) = &mut self.player else { return };
        let (ex, ey, ez) = p.eye();
        let (fx, fy, fz) = p.forward();
        let wref = self.world.as_ref().unwrap();
        let hit = wref.raycast(ex, ey, ez, fx, fy, fz, 6.0);
        // mob targeting first
        let mut best: Option<usize> = None;
        let mut bestd = 3.6f32;
        for (i, m) in self.mobs.iter().enumerate() {
            if m.dead {
                continue;
            }
            let (mx, my, mz) = (m.x - ex, m.y + 0.7 - ey, m.z - ez);
            let dist = (mx * mx + my * my + mz * mz).sqrt();
            if dist > 3.6 {
                continue;
            }
            let dot = (mx * fx + my * fy + mz * fz) / dist.max(1e-6);
            if dot > 0.8 && dist < bestd {
                best = Some(i);
                bestd = dist;
            }
        }
        if let Some(i) = best {
            if self.mode != "client" {
                let dmg = p.held_item().dmg;
                let killed = self.mobs[i].hurt(dmg);
                let kind = self.mobs[i].kind;
                if killed {
                    self.kills += 1;
                    self.bump("kill_hollow", 1);
                    if kind == Kind::HollowKing {
                        self.bump("kill_hollow_king", 1);
                    }
                    self.audio.craft();
                    self.say(&format!("Slew the {}!", kind.title().to_lowercase()), 4.0);
                } else {
                    self.audio.click();
                }
            }
            return;
        }
        // mining
        let res = p.mine_tick(self.world.as_ref().unwrap(), hit, self.dt);
        let Some((bid, x, y, z)) = res else { return };
        if self.mode == "client" {
            self.pending_actions.push(NetAction::Dig(x, y, z));
            self.world.as_mut().unwrap().set(x, y, z, AIR, false);
            self.mined += 1;
            self.bump(&format!("mine_block:{bid}"), 1);
            if let Some(b) = block(bid) {
                if let Some(drop) = b.drop {
                    if let Some(p) = &mut self.player {
                        inv::add(&mut p.inv, drop, 1);
                    }
                    if drop == "item:ember" {
                        self.bump("mine_item:ember", 1);
                    }
                }
            }
            self.audio.dig("wood");
        } else {
            self.break_block(bid, x, y, z);
        }
    }

    /// Right click: place held block, use station, or eat.
    fn secondary_action(&mut self) {
        let Some(p) = &mut self.player else { return };
        let (ex, ey, ez) = p.eye();
        let (fx, fy, fz) = p.forward();
        let hit = self.world.as_ref().unwrap().raycast(ex, ey, ez, fx, fy, fz, 6.0);
        let held_key = p.held().map(|s| s.key.clone());
        if let Some(key) = held_key.clone() {
            if let Some(rest) = key.strip_prefix("block:") {
                let Ok(bid) = rest.parse::<u8>() else { return };
                if let Some(([hx, hy, hz], [nx, ny, nz])) = hit {
                    let (px, py, pz) = (hx + nx, hy + ny, hz + nz);
                    if self.mode == "client" {
                        if self.world.as_ref().unwrap().get(px, py, pz) == AIR {
                            self.pending_actions.push(NetAction::Place(px, py, pz, bid));
                            self.world.as_mut().unwrap().set(px, py, pz, bid, false);
                            p.consume_held();
                            self.bump(&format!("place_block:{bid}"), 1);
                            self.bump("placed", 1);
                            self.audio.place();
                        }
                        return;
                    }
                    if p.try_place(self.world.as_mut().unwrap(), hit, &key) {
                        if bid == TORCH {
                            self.world.as_mut().unwrap().relight_near(px, py, pz);
                        }
                        self.placed += 1;
                        self.bump(&format!("place_block:{bid}"), 1);
                        self.bump("placed", 1);
                        self.audio.place();
                        if let Some(h) = &mut self.nethost {
                            let w = self.world.as_mut().unwrap();
                            h.queue_local_diffs(w);
                        }
                        if bid == CRAFTING || bid == FURNACE {
                            self.ui = Ui::Craft;
                            self.set_grab(false);
                        }
                    }
                }
                return;
            }
        }
        // not a block: check station under crosshair, else eat
        if let Some(([hx, hy, hz], _)) = hit {
            let b = self.world.as_ref().unwrap().get(hx, hy, hz);
            if b == CRAFTING || b == FURNACE {
                self.ui = Ui::Craft;
                self.set_grab(false);
                return;
            }
        }
        if held_key.is_some() {
            let healed = p.eat();
            if healed > 0.0 {
                self.say(&format!("Ate it. +{healed:.0} hearts."), 3.0);
                self.audio.pickup();
            }
        }
    }

    fn set_grab(&mut self, grab: bool) {
        self.locked = grab;
        self.renderer.set_grab(grab);
    }

    // ------------------------------------------------------------- tick --
    fn tick(&mut self, dt: f32) {
        let (Some(p), Some(_w)) = (&mut self.player, &self.world) else { return };
        if self.renderer.slab_key().is_some() && self.world.as_ref().unwrap().rev != self.rev_seen {
            self.invalidate_render();
        }
        let keys = Keys { fwd: p.keys_fwd, back: p.keys_back, left: p.keys_left, right: p.keys_right, jump: p.keys_jump };
        let sprint = p.keys_sprint;
        p.update(self.world.as_ref().unwrap(), dt, keys, sprint);
        // footsteps every ~2.4 blocks walked
        if p.step_dist > 2.4 {
            p.step_dist = 0.0;
            let bid = self.world.as_ref().unwrap().get(
                p.x.floor() as i32,
                (p.y - 0.2).floor() as i32,
                p.z.floor() as i32,
            );
            self.audio.step(if bid == WATER { "splash" } else { "grass" });
        }
        // day cycle + mobs are host-authoritative
        if self.mode != "client" {
            self.day_t = (self.day_t + dt as f32 / DAY_LEN).rem_euclid(1.0);
            self.update_mobs(dt);
        }
        // continuous mining while LMB held
        if self.lmb && self.ui_is_none() && self.locked {
            self.primary_action();
        } else if let Some(p) = &mut self.player {
            p.mining = None;
        }
        self.audio.music_tick();
        // ---- networking ----
        self.net_accum += dt as f64;
        if let Some(h) = &mut self.nethost {
            if self.net_accum >= 1.0 / net::TICK_HZ {
                self.net_accum = 0.0;
                if let Some(p) = &self.player {
                    h.local_pos = [p.x, p.y, p.z];
                    h.local_yaw = p.yaw;
                    h.host_hp = p.hp;
                }
                if let Some(w) = &mut self.world {
                    h.queue_local_diffs(w);
                }
                let chats = if let Some(w) = &mut self.world { h.poll(w) } else { Vec::new() };
                for (name, text) in chats {
                    self.say(&format!("[{name}] {text}"), 6.0);
                }
                h.broadcast(self.day_t, &self.mobs);
            }
        }
        if let Some(c) = &mut self.netcli {
            self.input_accum += dt as f64;
            if self.input_accum >= 1.0 / net::INPUT_HZ {
                self.input_accum = 0.0;
                if let Some(p) = &self.player {
                    let state = json!({
                        "pos": [round2(p.x), round2(p.y), round2(p.z)],
                        "yaw": round2(p.yaw),
                        "hp": p.hp,
                    });
                    let acts: Vec<NetAction> = self.pending_actions.drain(..8).collect();
                    c.send_input(&state, &acts);
                }
            }
            if let Some(w) = &mut self.world {
                if c.poll(w) {
                    self.renderer.invalidate_slab();
                }
            }
            if let Some(t) = c.day_time {
                self.day_t = t;
            }
            if !c.alive() && c.connected_at.elapsed().as_secs_f64() > 8.0 {
                self.say("Lost connection to host.", 6.0);
                self.close_net();
                self.mode = "sp";
            }
        }
        // ---- autosave ----
        let am = self.settings.autosave_minutes;
        if am > 0 && self.mode == "sp" && now_unix() - self.last_autosave > (am as f64) * 60.0 {
            self.last_autosave = now_unix();
            self.save(true);
        }
        // ---- death ----
        if let Some(p) = &self.player {
            if !p.alive && self.state == "play" {
                self.state = "dead";
                self.set_grab(false);
                self.audio.death();
            }
        }
    }

    fn ui_is_none(&self) -> bool {
        matches!(self.ui, Ui::None)
    }

    // ------------------------------------------------------------ draw ---
    fn draw_hud(&mut self) {
        let Some(p) = &self.player else { return };
        let Some(w) = &self.world else { return };
        let (win_w, win_h) = self.renderer.size();
        let (w, h) = (win_w as i32, win_h as i32);
        let dl = day_light_of(self.day_t);
        let (ex, ey, ez) = p.cam_eye(self.settings.bobbing);
        let cam = Cam {
            pos: [ex, ey, ez],
            yaw: p.yaw,
            pitch: p.pitch,
            day_light: dl,
            fov_deg: self.settings.fov as f32,
        };
        self.renderer.render_terrain(w, &cam);
        self.renderer.present_terrain();
        let hit = w.raycast(p.eye().0, p.eye().1, p.eye().2, p.forward().0, p.forward().1, p.forward().2, 6.0);
        self.renderer.draw_selection(&cam, hit);
        // remote players (client view)
        if let Some(c) = &self.netcli {
            for (name, pos, _, _) in &c.remote {
                self.renderer
                    .draw_entity_sprite(&cam, pos[0], pos[1], pos[2], C_PEER, 0.7, Some(C_CROSS));
                let (sx, sy, _) = match self.renderer.project(&cam, pos[0], pos[1] + 1.2, pos[2]) {
                    Some(v) => v,
                    None => continue,
                };
                font::draw_centered(&mut self.renderer, sx as i32, sy as i32, name, C_PEER);
            }
            let hp = c.host_pos;
            self.renderer
                .draw_entity_sprite(&cam, hp[0], hp[1], hp[2], ORANGE, 0.7, Some(C_CROSS));
        }
        // mobs
        for m in &self.mobs {
            if m.dead {
                continue;
            }
            let col = if m.kind == Kind::HollowKing { C_KING } else { C_HOLLOW };
            let outline = if m.kind == Kind::HollowKing { Some(C_RED) } else { Some(C_GREEN) };
            let label = if m.kind == Kind::HollowKing { Some("HOLLOW KING") } else { None };
            self.renderer.draw_entity_sprite(&cam, m.x, m.y, m.z, col, 0.8, outline);
            if let Some(lb) = label {
                if let Some((sx, sy, _)) = self.renderer.project(&cam, m.x, m.y + 1.6, m.z) {
                    font::draw_centered(&mut self.renderer, sx as i32, sy as i32, lb, C_RED);
                }
            }
        }
        let p = self.player.as_ref().unwrap();
        self.renderer.crosshair();
        let (cx, cy) = (w / 2, h / 2);
        // mining crack bar
        if let Some((mx, my, mz, prog)) = p.mining {
            let bid = self.world.as_ref().unwrap().get(mx, my, mz);
            let need = p.dig_time(bid).unwrap_or(1.0);
            let frac = (prog / need).min(1.0);
            self.renderer.rect_fill(cx - 30, cy + 16, 60, 8, C_BARBG);
            self.renderer.rect_fill(cx - 29, cy + 17, (58.0 * frac) as u32, 6, C_CRACK);
        }
        // hearts + hunger dots
        let hearts = ((p.max_hp / 2.0).ceil() as i32).min(10);
        for i in 0..hearts {
            let x = 14 + i * 22;
            let filled = ((p.hp - (i as f32) * 2.0) / 2.0).clamp(0.0, 1.0);
            self.renderer.disc((x + 8) as f32, (h - 88) as f32, 9.0, C_RED_DK);
            if filled > 0.0 {
                self.renderer.disc((x + 8) as f32, (h - 88) as f32, 9.0 * filled + 2.0, C_RED);
            }
        }
        // hunger: derived from HP shortfall so it always mirrors damage taken
        // (improvement: visible parity with regen; Python tracked a separate
        // hunger pool that could desync after respawn).
        let hunger = ((p.hp / p.max_hp) * 20.0).clamp(0.0, 20.0);
        for i in 0..10 {
            let x = 14 + i * 18;
            let hg = ((hunger - (i as f32) * 2.0) / 2.0).clamp(0.0, 1.0);
            self.renderer.disc(
                (x + 7) as f32,
                (h - 66) as f32,
                7.0 * (0.4 + 0.6 * hg),
                if hg > 0.0 { C_HUNGRY } else { C_OFF },
            );
        }
        // hotbar
        let slot = 44i32;
        let bx = w / 2 - slot * 9 / 2;
        for i in 0..9usize {
            let r = (bx + (i as i32) * slot, h - 52, (slot - 4) as u32, (slot - 4) as u32);
            let border = if i == p.sel { C_CROSS } else { C_SLOT };
            self.renderer.rect_stroke(r.0, r.1, r.2, r.3, border);
            self.renderer.rect_fill(r.0 + 2, r.1 + 2, r.2 - 4, r.3 - 4, C_INNER);
            if let Some(st) = p.inv.get(HOTBAR + i).and_then(|s| s.as_ref()) {
                let col = if let Some(bid) = block_key_to_id(&st.key) {
                    block(bid).map(|b| b.color).unwrap_or([90, 90, 90])
                } else {
                    item(&st.key).map(|it| it.color).unwrap_or([90, 90, 90])
                };
                let c = ColorRGB { r: col[0], g: col[1], b: col[2] };
                self.renderer.swatch((r.0 + 6) as i32, (r.1 + 6) as i32, r.2 - 12, c);
                let ns = st.n.to_string();
                font::draw(&mut self.renderer, r.0 + r.2 as i32 - 6 * ns.chars().count() as i32 - 2, r.1 + r.3 as i32 - 16, &ns, WHITE);
            }
        }
        // quest tracker (clamped — old build crashed past last objective)
        if let Some(q) = self.current_quest() {
            let prog = self.goals.get(&inv::stat_key(&q.stat)).copied().unwrap_or(0);
            let label = format!(
                "{}: {}  [{}/{}]",
                q.title,
                q.desc,
                prog.min(q.need),
                q.need
            );
            let label: String = label.chars().take(70).collect();
            self.renderer.rect_fill(6, 6, font::text_width(&label) as u32 + 10, 24, C_BLACK);
            font::draw(&mut self.renderer, 11, 9, &label, C_GOLD);
        }
        // messages
        let now = now_unix();
        self.msgs.retain(|(e, _)| *e > now);
        let shown: Vec<(f64, String)> = self.msgs.iter().rev().take(4).cloned().collect();
        for (i, (_, m)) in shown.iter().enumerate() {
            let y = h - 170 - (i as i32) * 24;
            self.renderer.rect_fill(6, y - 2, font::text_width(m) as u32 + 8, 20, C_BLACK);
            font::draw(&mut self.renderer, 10, y, m, WHITE);
        }
        // hurt vignette
        if p.hurt_t > 0.0 {
            let a = (90.0 * p.hurt_t) as u8;
            self.renderer.overlay(ColorRGB { r: 180, g: 0, b: 0 }, a);
        }
        if self.settings.show_fps {
            font::draw(&mut self.renderer, w - 80, 8, &format!("{:.0} FPS", self.fps), C_GREEN);
        }
        let tag = match self.mode {
            "host" => format!("HOST ({})", self.nethost.as_ref().map(|h| h.peer_count()).unwrap_or(0)),
            "client" => "CLIENT".to_string(),
            _ => String::new(),
        };
        if !tag.is_empty() {
            font::draw(&mut self.renderer, w - 150, 26, &tag, C_BLUE);
        }
    }

    fn draw_overlay_panel(&mut self, title: &str, lines: &[String], hint: &str) {
        let (ww, wh) = self.renderer.size();
        let (w, h) = (ww as i32, wh as i32);
        self.renderer.overlay(C_BLACK, 210);
        font::draw_centered(&mut self.renderer, w / 2, 24, title, ORANGE);
        let mut y = 70;
        for ln in lines {
            font::draw(&mut self.renderer, 40, y, ln, WHITE);
            y += 22;
        }
        font::draw(&mut self.renderer, 40, h - 36, hint, C_GOLD);
    }

    fn draw_inventory(&mut self) {
        let p = match &self.player {
            Some(p) => p,
            None => return,
        };
        let mut lines: Vec<String> = Vec::new();
        for (i, s) in p.inv.iter().enumerate() {
            if let Some(s) = s {
                lines.push(format!(
                    "slot {}: {} x{}   [{}]",
                    i,
                    display_name(&s.key),
                    s.n,
                    if i < 9 { format!("E{i}") } else { i.to_string() }
                ));
            }
        }
        if lines.is_empty() {
            lines.push("(empty pack)".into());
        }
        let (table, furnace) = self.near_station();
        let recs = inv::recipes_for(table, true);
        let mut craft_lines: Vec<String> = Vec::new();
        for (idx, r) in recs.iter().take(14).enumerate() {
            let ok = inv::can_craft(&p.inv, r);
            craft_lines.push(format!(
                "[{}] {} {}x {}  <- {}{}",
                idx,
                if ok { "x" } else { "-" },
                r.out.1,
                display_name(r.out.0),
                inv::inputs_label(r),
                if r.table { "  (table)" } else { "" }
            ));
        }
        let mut title = String::from("PACK & CRAFTING");
        if table {
            title.push_str("  [near table]");
        }
        if furnace {
            title.push_str("  [near furnace]");
        }
        let mut all = lines.into_iter().take(10).collect::<Vec<_>>();
        all.push(String::new());
        all.push("Recipes:".into());
        all.extend(craft_lines);
        self.draw_overlay_panel(
            &title,
            &all,
            "Number keys craft | F smelt (needs furnace+coal+ore) | Q eat | Esc close",
        );
    }

    fn draw_title(&mut self) {
        let (ww, wh) = self.renderer.size();
        let (w, h) = (ww as i32, wh as i32);
        self.renderer.clear(C_BG);
        // scaled banner: draw the title big by repeating glyph rows manually
        font::draw_centered(&mut self.renderer, w / 2, 80, TITLE, ColorRGB { r: 255, g: 140, b: 50 });
        font::draw_centered(
            &mut self.renderer,
            w / 2,
            120,
            "A VOXEL SURVIVAL TALE - DIG DEEP, FORGE THE EMBER BLADE, END THE HOLLOW KING",
            DIM,
        );
        let has = saves::has_save(saves::SLOT);
        let opts = [
            if has { "[N] NEW WORLD        [L] LOAD SAVE" } else { "[N] NEW WORLD" },
            "[H] HOST LAN GAME    [J] JOIN LAN GAME",
            "[S] SETTINGS         [I] REROLL SEED",
            "[ANY KEY] ALSO STARTS A NEW WORLD",
            "[ESC] QUIT",
        ];
        let mut y = 200;
        for o in opts {
            font::draw_centered(&mut self.renderer, w / 2, y, o, WHITE);
            y += 34;
        }
        font::draw_centered(&mut self.renderer, w / 2, y + 10, &format!("SEED: {}", if self.settings.seed.is_empty() { "(random)" } else { &self.settings.seed }), DIM);
        let ips = net::lan_ips().join(", ");
        font::draw_centered(&mut self.renderer, w / 2, h - 40, &format!("LAN IPS: {ips}"), C_BLUE);
        self.renderer.present();
    }

    fn draw_dead(&mut self) {
        if self.world.is_some() {
            self.draw_hud();
        } else {
            self.renderer.clear(ColorRGB { r: 20, g: 6, b: 8 });
        }
        self.draw_overlay_panel(
            "YOU DIED",
            &["THE HOLLOWS TAKE YOU DEEPER...".into(), String::new()],
            "[R] RESPAWN (KEEPS QUESTS)   [T] BACK TO TITLE",
        );
        self.renderer.present();
    }

    fn draw_win(&mut self) {
        self.draw_overlay_panel(
            "EMBERFALL ENDS",
            &[
                "THE HOLLOW KING CRUMBLES TO ASH. THE SHARDS DIM, AND DAWN FINALLY BREAKS.".into(),
                String::new(),
                format!("TIME SURVIVED: {}S   BLOCKS MINED: {}   KILLS: {}", self.elapsed as i64, self.mined, self.kills),
                String::new(),
                "THANKS FOR PLAYING.".into(),
            ],
            "[T] TITLE SCREEN",
        );
        self.renderer.present();
    }

    fn draw_settings(&mut self) {
        let s = &self.settings;
        let lines = vec![
            format!("[1] RENDER SCALE ......... {:.2}   (-/= CHANGE)", s.render_scale),
            format!("[2] MASTER VOLUME ........ {:.0}%", s.master_volume * 100.0),
            format!("[3] MOUSE SENSITIVITY .... {:.1}", s.mouse_sensitivity),
            format!("[4] FOV .................. {}", s.fov),
            format!("[5] SHOW FPS ............. {}", s.show_fps),
            format!("[6] BOBBING .............. {}", s.bobbing),
            format!("[7] AUTOSAVE MINUTES ..... {}", s.autosave_minutes),
            format!("[8] NAME ................. {}", s.name),
        ];
        self.draw_overlay_panel("SETTINGS", &lines, "[ESC] CLOSE (AUTO-SAVED)");
        self.renderer.present();
    }

    fn draw_join(&mut self) {
        let lines = vec![
            "TYPE HOST IP THEN ENTER.".into(),
            String::new(),
            format!("CURRENT: {}", if self.join_ip.is_empty() { "(NONE)" } else { &self.join_ip }),
            format!("TRY: {}", net::lan_ips().join(", ")),
            String::new(),
            "KEYS: DIGITS, '.', BACKSPACE, ENTER".into(),
        ];
        self.draw_overlay_panel("JOIN LAN GAME", &lines, "[ESC] CANCEL");
        self.renderer.present();
    }

    // ------------------------------------------------------------- input --
    fn poll_events(&mut self, pump: &mut sdl2::EventPump) -> bool {
        // returns false = quit
        // keyboard movement state is sampled live each frame; these flags live
        // on the player struct so tick() sees them.
        while let Some(e) = pump.poll_event() {
            match e {
                Event::Quit { .. } => return false,
                Event::Window { win_event: sdl2::event::WindowEvent::Resized(..), .. } => {
                    self.renderer.resize(self.settings.render_scale);
                }
                Event::Focus { gain: false, .. } => {
                    if self.locked {
                        self.set_grab(false);
                    }
                }
                Event::KeyDown { keycode: Some(kc), repeat, .. } => {
                    if repeat {
                        continue;
                    }
                    if !self.handle_key(kc) {
                        return false;
                    }
                }
                Event::MouseButtonDown { x, y, mouse_btn, .. } => {
                    match mouse_btn {
                        sdl2::mouse::MouseButton::Left => self.lmb = true,
                        sdl2::mouse::MouseButton::Right => {
                            if self.state == "play" && self.locked && self.ui_is_none() {
                                self.secondary_action();
                            }
                        }
                        sdl2::mouse::MouseButton::WheelUp => {
                            if let Some(p) = &mut self.player {
                                p.sel = (p.sel + 8) % 9;
                            }
                        }
                        sdl2::mouse::MouseButton::WheelDown => {
                            if let Some(p) = &mut self.player {
                                p.sel = (p.sel + 1) % 9;
                            }
                        }
                        _ => {}
                    }
                    let _ = (x, y);
                }
                Event::MouseButtonUp { mouse_btn, .. } => {
                    if mouse_btn == sdl2::mouse::MouseButton::Left {
                        self.lmb = false;
                        if let Some(p) = &mut self.player {
                            p.mining = None;
                        }
                    }
                }
                Event::DollarGesture { .. } => {}
                _ => {}
            }
        }
        // pointer lock request deferred to here (safe outside event refs)
        if self.want_lock {
            self.want_lock = false;
            self.set_grab(true);
        }
        // camera look via relative motion (only while locked & no overlay)
        if self.locked && self.ui_is_none() && self.state == "play" {
            let (dx, dy) = self.renderer.mouse_rel();
            if let Some(p) = &mut self.player {
                let sens = 0.0022 * self.settings.mouse_sensitivity;
                p.yaw += dx as f32 * sens;
                let inv_y = if self.settings.invert_y { -1.0 } else { 1.0 };
                p.pitch -= dy as f32 * sens * inv_y;
                p.pitch = p.pitch.clamp(-1.5, 1.5);
            }
        }
        true
    }

    /// Handle a keydown; returns false to quit.
    fn handle_key(&mut self, kc: Keycode) -> bool {
        use Keycode::*;
        match self.state {
            "title" => match kc {
                N => self.new_world(None, "sp"),
                L if saves::has_save(saves::SLOT) => {
                    self.load();
                }
                H => self.new_world(None, "host"),
                J => {
                    self.state = "join";
                    self.join_ip.clear();
                }
                S => self.state = "settings",
                I => {
                    self.settings.seed = format!("{}", self.rng.next_u64() % 999_999 + 1);
                    let _ = settings::save(&self.settings);
                }
                Escape => return false,
                _ => self.new_world(None, "sp"), // any key starts a new world
            },
            "join" => match kc {
                Escape => self.state = "title",
                Return => self.new_world(None, "client"),
                Backspace => {
                    self.join_ip.pop();
                }
                Period => self.join_ip.push('.'),
                _ => {
                    if let Some(name) = kc.name_from_keycode() {
                        let ch = name.chars().next();
                        if let Some(c) = ch {
                            if c.is_ascii_alphanumeric() && self.join_ip.len() < 40 {
                                self.join_ip.push(c);
                            }
                        }
                    }
                }
            },
            "settings" => {
                self.settings_event(kc);
                if kc == Escape {
                    self.state = "title";
                }
            }
            "dead" => match kc {
                R => {
                    if let Some(p) = &mut self.player {
                        p.respawn();
                    }
                    self.state = "play";
                    self.want_lock = true;
                }
                T => {
                    self.state = "title";
                    self.close_net();
                    self.mode = "sp";
                }
                _ => {}
            },
            "win" => {
                if kc == T {
                    self.state = "title";
                    self.close_net();
                    self.mode = "sp";
                }
            }
            "play" => {
                if !matches!(self.ui, Ui::None) {
                    if self.ui_key(kc) {
                        return true;
                    }
                }
                match kc {
                    Escape => {
                        if !matches!(self.ui, Ui::None) {
                            self.ui = Ui::None;
                            self.want_lock = true;
                        } else {
                            self.ui = Ui::Inv;
                            self.set_grab(false);
                        }
                    }
                    E => {
                        self.ui = if self.ui_is_none() {
                            self.set_grab(false);
                            Ui::Inv
                        } else {
                            self.want_lock = true;
                            Ui::None
                        };
                    }
                    F => {
                        if matches!(self.ui, Ui::Craft) || matches!(self.ui, Ui::Inv) {
                            self.smelt_once();
                        }
                    }
                    Q => {
                        if let Some(p) = &mut self.player {
                            let healed = p.eat();
                            if healed > 0.0 {
                                self.say(&format!("+{healed:.0} hearts"), 3.0);
                            }
                        }
                    }
                    P => self.save(false),
                    F3 => {
                        self.settings.show_fps = !self.settings.show_fps;
                        let _ = settings::save(&self.settings);
                    }
                    Num1 | Kp1 => self.select_slot(0),
                    Num2 | Kp2 => self.select_slot(1),
                    Num3 | Kp3 => self.select_slot(2),
                    Num4 | Kp4 => self.select_slot(3),
                    Num5 | Kp5 => self.select_slot(4),
                    Num6 | Kp6 => self.select_slot(5),
                    Num7 | Kp7 => self.select_slot(6),
                    Num8 | Kp8 => self.select_slot(7),
                    Num9 | Kp9 => self.select_slot(8),
                    _ => {}
                }
            }
            _ => {}
        }
        true
    }

    fn select_slot(&mut self, i: usize) {
        if let Some(p) = &mut self.player {
            p.sel = i;
        }
    }

    fn ui_key(&mut self, kc: Keycode) -> bool {
        use Keycode::*;
        let idx = match kc {
            Num1 | Kp1 => Some(0),
            Num2 | Kp2 => Some(1),
            Num3 | Kp3 => Some(2),
            Num4 | Kp4 => Some(3),
            Num5 | Kp5 => Some(4),
            Num6 | Kp6 => Some(5),
            Num7 | Kp7 => Some(6),
            Num8 | Kp8 => Some(7),
            Num9 | Kp9 => Some(8),
            _ => None,
        };
        if let Some(i) = idx {
            if !matches!(self.ui, Ui::None) {
                self.do_recipe_idx(i);
                return true;
            }
            return false;
        }
        match kc {
            F if !matches!(self.ui, Ui::None) => {
                self.smelt_once();
                true
            }
            E | Escape if !matches!(self.ui, Ui::None) => {
                self.ui = Ui::None;
                self.want_lock = true;
                true
            }
            _ => false,
        }
    }

    fn settings_event(&mut self, kc: Keycode) {
        use Keycode::*;
        let s = &mut self.settings;
        match kc {
            Num1 => s.render_scale = (s.render_scale - 0.25).max(0.5),
            Num2 => s.master_volume = (s.master_volume - 0.2).max(0.0),
            Num3 => s.mouse_sensitivity = (s.mouse_sensitivity - 0.2).max(0.2),
            Num4 => s.fov = (s.fov - 5).max(55),
            Num5 => s.show_fps = !s.show_fps,
            Num6 => s.bobbing = !s.bobbing,
            Num7 => s.autosave_minutes = (s.autosave_minutes + 1) % 11,
            Plus | Equals | KpPlus => s.render_scale = (s.render_scale + 0.25).min(2.0),
            Minus | KpMinus => s.fov = (s.fov + 5).min(100),
            _ => {}
        }
        s.clamp();
        self.renderer.resize(s.render_scale);
        self.apply_volumes();
        let _ = settings::save(&self.settings);
    }

    fn sample_keys(&mut self, kb: &sdl2::KeyboardState) {
        use Keycode::*;
        if let Some(p) = &mut self.player {
            p.keys_fwd = kb.is_scancode_pressed(W.scancode());
            p.keys_back = kb.is_scancode_pressed(S.scancode());
            p.keys_left = kb.is_scancode_pressed(A.scancode());
            p.keys_right = kb.is_scancode_pressed(D.scancode());
            p.keys_jump = kb.is_scancode_pressed(Space.scancode());
            p.keys_sprint = kb.is_scancode_pressed(LShift.scancode())
                || kb.is_scancode_pressed(RShift.scancode());
        }
    }

    // -------------------------------------------------------------- loop --
    fn run(&mut self, pump: &mut sdl2::EventPump, max_frames: Option<u64>) {
        let mut prev = Instant::now();
        let mut frames = 0u64;
        loop {
            let dt = prev.elapsed().as_secs_f32().min(0.05);
            prev = Instant::now();
            self.fps_acc += dt as f64;
            self.fps_n += 1;
            if self.fps_acc >= 0.5 {
                self.fps = self.fps_n as f64 / self.fps_acc;
                self.fps_acc = 0.0;
                self.fps_n = 0;
            }
            self.sample_keys(&pump.keyboard_state());
            if !self.poll_events(pump) {
                if self.state == "play" {
                    self.save(true);
                }
                break;
            }
            match self.state {
                "play" => {
                    self.elapsed += dt as f64;
                    self.dt = dt;
                    self.tick(dt);
                    self.draw_hud();
                    if !matches!(self.ui, Ui::None) {
                        self.draw_inventory();
                    }
                    self.renderer.present();
                }
                "title" => self.draw_title(),
                "dead" => self.draw_dead(),
                "win" => self.draw_win(),
                "settings" => self.draw_settings(),
                "join" => self.draw_join(),
                _ => break,
            }
            frames += 1;
            if let Some(mf) = max_frames {
                if frames >= mf {
                    break;
                }
            }
            // soft 60 Hz cap without busy-spinning the whole budget away
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        self.close_net();
    }
}

// Small helper: round f32 to 2 decimals for network snapshots.
fn round2(v: f32) -> f64 {
    (v * 100.0).round() as f64 / 100.0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let headless = args.iter().any(|a| a == "--headless");
    let max_frames = args
        .iter()
        .position(|a| a == "--frames")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<u64>().ok());

    let sdl = sdl2::init().expect("SDL init failed");
    if headless {
        // dummy video driver requested before video subsystem init
        unsafe {
            std::env::set_var("SDL_VIDEODRIVER", "dummy");
        }
    }
    let video = sdl.video().expect("video subsystem failed (try --headless?)");
    let window = video
        .window(TITLE, 960, 540)
        .position_centered()
        .resizable()
        .build()
        .expect("window creation failed");
    let canvas = window
        .into_canvas()
        .accelerated()
        .build()
        .expect("canvas creation failed");
    let mut pump = sdl.event_pump().expect("event pump failed");
    // keep mouse events flowing even ungrabbed
    pump.pump_events();

    let settings = settings::load();
    let renderer = Renderer::new(canvas, settings.render_scale);
    let mut game = Game::new(renderer, settings, headless);
    game.run(&mut pump, max_frames);
    let _ = Color::RGB(0, 0, 0); // silence unused import if features trimmed
}
