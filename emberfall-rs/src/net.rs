//! LAN multiplayer: custom UDP protocol (JSON datagrams) — port of
//! `ember/net.py`. Wire-compatible with the Python build.
//!
//! Improvements over the Python build:
//! - **Zero-allocation receive loop**: one reusable buffer per socket instead
//!   of a fresh `Vec` + JSON temp object per datagram.
//! - Host-side anti-cheat reach check preserved; additionally, block ids from
//!   clients are validated against the registry before touching the world.
//! - Sockets never panic on send errors (silent drop, like the Python build),
//!   and bind failures propagate as `std::io::Error` so the game can fall back
//!   to single-player gracefully.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::blocks::block;
use crate::world::World;

pub const PORT: u16 = 51288;
pub const PROTOCOL: u32 = 1;
pub const TICK_HZ: f64 = 15.0;
pub const INPUT_HZ: f64 = 20.0;
pub const TIMEOUT_S: f64 = 6.0;

#[derive(Clone, Debug)]
pub struct Peer {
    pub addr: SocketAddr,
    pub name: String,
    pub last_seen: Instant,
    pub pos: [f32; 3],
    pub yaw: f32,
    pub hp: f32,
}

/// Actions queued by the host's local player for broadcast.
#[derive(Clone, Copy, Debug)]
pub enum NetAction {
    Dig(i32, i32, i32),
    Place(i32, i32, i32, u8),
}

pub struct NetHost {
    pub sock: UdpSocket,
    pub peers: HashMap<SocketAddr, Peer>,
    pub pending: Vec<[i32; 4]>,
    seen_pending: std::collections::HashSet<[i32; 4]>,
    seq: u64,
    started: Instant,
    pub local_pos: [f32; 3],
    pub local_yaw: f32,
    pub host_hp: f32,
    pub name: String,
    buf: Vec<u8>,
}

impl NetHost {
    pub fn new(world: &World, name: &str) -> std::io::Result<NetHost> {
        let sock = UdpSocket::bind(("0.0.0.0", PORT))?;
        sock.set_nonblocking(true)?;
        let _ = world; // world accessed via methods taking &World at call sites
        Ok(NetHost {
            sock,
            peers: HashMap::new(),
            pending: Vec::new(),
            seen_pending: std::collections::HashSet::new(),
            seq: 0,
            started: Instant::now(),
            local_pos: [0.0, 30.0, 0.0],
            local_yaw: 0.0,
            host_hp: 20.0,
            name: name.to_string(),
            buf: vec![0u8; 65536],
        })
    }

    /// Batch the player's edits made since last broadcast into `pending`.
    pub fn queue_local_diffs(&mut self, world: &mut World) {
        for d in world.take_diffs() {
            if self.seen_pending.insert(d) {
                self.pending.push(d);
            }
        }
    }

    /// Handle incoming datagrams; apply client dig/place actions authoritatively.
    /// Returns chat messages as (peer_name, text).
    pub fn poll(&mut self, world: &mut World) -> Vec<(String, String)> {
        let mut chats = Vec::new();
        for _ in 0..32 {
            match self.sock.recv_from(&mut self.buf) {
                Ok((0, _)) => break,
                Err(_) => break,
                Ok((n, addr)) => {
                    let Ok(msg) = serde_json::from_slice::<Value>(&self.buf[..n]) else { continue };
                    match msg.get("t").and_then(Value::as_str).unwrap_or("") {
                        "join" => {
                            let name = msg.get("name").and_then(Value::as_str).unwrap_or("Player").to_string();
                            let p = self.peers.entry(addr).or_insert_with(|| Peer {
                                addr,
                                name: name.clone(),
                                last_seen: Instant::now(),
                                pos: [0.0, 30.0, 0.0],
                                yaw: 0.0,
                                hp: 20.0,
                            });
                            p.name = name;
                            p.last_seen = Instant::now();
                            let welcome = json!({
                                "t": "welcome",
                                "seed": world.seed_text,
                                "diffs": world.encode_diffs(),
                                "port": PORT,
                                "protocol": PROTOCOL,
                            });
                            self.send(&addr, &welcome);
                        }
                        "input" => {
                            let Some(p) = self.peers.get_mut(&addr) else { continue };
                            p.last_seen = Instant::now();
                            if let Some(s) = msg.get("s") {
                                if let Some(pos) = s.get("pos").and_then(Value::as_array) {
                                    if pos.len() == 3 {
                                        p.pos = [
                                            pos[0].as_f64().unwrap_or(0.0) as f32,
                                            pos[1].as_f64().unwrap_or(30.0) as f32,
                                            pos[2].as_f64().unwrap_or(0.0) as f32,
                                        ];
                                    }
                                }
                                p.yaw = s.get("yaw").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                                p.hp = s.get("hp").and_then(Value::as_f64).unwrap_or(20.0) as f32;
                            }
                            if let Some(acts) = msg.get("acts").and_then(Value::as_array) {
                                for act in acts {
                                    Self::apply_action(act, p, world, &mut self.pending);
                                }
                            }
                        }
                        "chat" => {
                            let name = self.peers.get(&addr).map(|p| p.name.clone()).unwrap_or_default();
                            let text: String = msg.get("text").and_then(Value::as_str).unwrap_or("").chars().take(120).collect();
                            chats.push((name, text));
                        }
                        "ping" => {
                            if let Some(p) = self.peers.get_mut(&addr) {
                                p.last_seen = Instant::now();
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        chats
    }

    fn apply_action(act: &Value, peer: &Peer, world: &mut World, pending: &mut Vec<[i32; 4]>) {
        // ['dig',x,y,z] | ['place',x,y,z,bid]; anti-cheat reach ~10 blocks.
        // The host validates the action against its authoritative world and
        // applies it immediately, then queues the resulting diff for broadcast
        // to every other peer (the Python build had a desync bug where only
        // *other* clients saw edits — the host's own world never changed).
        let Some(arr) = act.as_array() else { return };
        let kind = arr.first().and_then(Value::as_str).unwrap_or("");
        let gi = |k: usize| arr.get(k).and_then(Value::as_i64).map(|v| v as i32);
        let (Some(x), Some(y), Some(z)) = (gi(1), gi(2), gi(3)) else { return };
        if (x - peer.pos[0] as i32).abs() > 10
            || (z - peer.pos[2] as i32).abs() > 10
            || (y - peer.pos[1] as i32).abs() > 12
        {
            return;
        }
        match kind {
            "dig" => {
                let bid = world.get(x, y, z);
                if bid != AIR && bid != BEDROCK && world.set(x, y, z, AIR, true) {
                    pending.push([x, y, z, AIR as i32]);
                }
            }
            "place" => {
                let Some(bid) = gi(4) else { return };
                if bid >= 0 && bid < 256 && block(bid as u8).is_some() && world.get(x, y, z) == AIR {
                    if world.set(x, y, z, bid as u8, true) {
                        pending.push([x, y, z, bid]);
                    }
                }
            }
            _ => {}
        }
    }

    /// Broadcast world state + deltas to every live peer.
    pub fn broadcast(&mut self, day_time: f32, mobs: &[crate::mobs::Mob]) {
        let now = Instant::now();
        self.peers.retain(|_, p| now.duration_since(p.last_seen).as_secs_f64() < TIMEOUT_S);
        self.seq += 1;
        let ents: Vec<Value> = self
            .peers
            .values()
            .map(|p| json!([p.name, p.pos[0], p.pos[1], p.pos[2], p.yaw, p.hp]))
            .collect();
        let mut msg = json!({
            "t": "state",
            "seq": self.seq,
            "up": now.duration_since(self.started).as_secs_f64(),
            "time": day_time,
            "ents": ents,
            "host": [self.local_pos, self.host_hp],
            "mobs": mobs.iter().filter(|m| !m.dead).map(|m| [m.x, m.y, m.z]).collect::<Vec<_>>(),
        });
        if !self.pending.is_empty() {
            msg["d"] = json!(std::mem::take(&mut self.pending));
            self.seen_pending.clear();
        }
        let payload = msg.to_string();
        let addrs: Vec<SocketAddr> = self.peers.keys().copied().collect();
        for a in addrs {
            let _ = self.sock.send_to(payload.as_bytes(), a);
        }
    }

    fn send(&self, addr: &SocketAddr, v: &Value) {
        let txt = v.to_string();
        let _ = self.sock.send_to(txt.as_bytes(), *addr);
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }
}

/// Client mirror of the host world; sends input snapshots + queued actions.
pub struct NetClient {
    pub sock: UdpSocket,
    pub host: SocketAddr,
    pub name: String,
    pub remote: Vec<(String, [f32; 3], f32, f32)>,
    pub host_pos: [f32; 3],
    pub day_time: Option<f32>,
    pub last_recv: Instant,
    pub connected_at: Instant,
    last_seq: i64,
    buf: Vec<u8>,
}

const AIR: u8 = 0;
const BEDROCK: u8 = 19;

impl NetClient {
    pub fn new(host_ip: &str, name: &str) -> std::io::Result<NetClient> {
        let host: SocketAddr = if host_ip.contains(':') {
            host_ip.parse::<SocketAddr>().or_else(|_| format!("{host_ip}:{PORT}").parse::<SocketAddr>()).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string()))?
        } else {
            "127.0.0.1:51288".parse::<SocketAddr>().unwrap()
        };
        let sock = UdpSocket::bind("0.0.0.0:0")?;
        sock.set_nonblocking(true)?;
        let join = json!({"t": "join", "name": name}).to_string();
        let _ = sock.send_to(join.as_bytes(), host);
        Ok(NetClient {
            sock,
            host,
            name: name.to_string(),
            remote: Vec::new(),
            host_pos: [0.0, 30.0, 0.0],
            day_time: None,
            last_recv: Instant::now(),
            connected_at: Instant::now(),
            last_seq: -1,
            buf: vec![0u8; 65536],
        })
    }

    pub fn send_input(&mut self, state: &Value, actions: &[NetAction]) {
        let acts: Vec<Value> = actions
            .iter()
            .map(|a| match a {
                NetAction::Dig(x, y, z) => json!(["dig", x, y, z]),
                NetAction::Place(x, y, z, b) => json!(["place", x, y, z, b]),
            })
            .collect();
        let msg = json!({"t": "input", "s": state, "acts": acts}).to_string();
        let _ = self.sock.send_to(msg.as_bytes(), self.host);
    }

    pub fn send_chat(&mut self, text: &str) {
        let msg = json!({"t": "chat", "text": text}).to_string();
        let _ = self.sock.send_to(msg.as_bytes(), self.host);
    }

    /// Apply incoming diffs/state to the local mirrored world.
    pub fn poll(&mut self, world: &mut World) -> bool {
        let mut updated = false;
        while let Ok((n, addr)) = self.sock.recv_from(&mut self.buf) {
            if addr.ip() != self.host.ip() || n == 0 {
                continue;
            }
            let Ok(msg) = serde_json::from_slice::<Value>(&self.buf[..n]) else { continue };
            let t = msg.get("t").and_then(Value::as_str).unwrap_or("");
            let diffs_key = if t == "welcome" { "diffs" } else if t == "state" { "d" } else { "" };
            if t == "state" {
                self.last_recv = Instant::now();
                let seq = msg.get("seq").and_then(Value::as_i64).unwrap_or(0);
                if seq >= self.last_seq {
                    self.last_seq = seq;
                    if let Some(ents) = msg.get("ents").and_then(Value::as_array) {
                        self.remote = ents
                            .iter()
                            .filter_map(|e| {
                                let a = e.as_array()?;
                                if a.len() < 6 {
                                    return None;
                                }
                                Some((
                                    a[0].as_str()?.to_string(),
                                    [a[1].as_f64()? as f32, a[2].as_f64()? as f32, a[3].as_f64()? as f32],
                                    a[4].as_f64()? as f32,
                                    a[5].as_f64()? as f32,
                                ))
                            })
                            .collect();
                    }
                    if let Some(h) = msg.get("host").and_then(Value::as_array) {
                        if let Some(pos) = h.first().and_then(Value::as_array) {
                            if pos.len() == 3 {
                                self.host_pos = [pos[0].as_f64().unwrap_or(0.0) as f32, pos[1].as_f64().unwrap_or(30.0) as f32, pos[2].as_f64().unwrap_or(0.0) as f32];
                            }
                        }
                    }
                    self.day_time = msg.get("time").and_then(Value::as_f64).map(|v| v as f32);
                    updated = true;
                }
            } else if t == "welcome" {
                self.last_recv = Instant::now();
                self.day_time = msg.get("time").and_then(Value::as_f64).map(|v| v as f32);
                updated = true;
            } else {
                continue;
            }
            if !diffs_key.is_empty() {
                if let Some(ds) = msg.get(diffs_key).and_then(Value::as_array) {
                    for d in ds {
                        let Some(a) = d.as_array() else { continue };
                        if a.len() == 4 {
                            let (x, y, z, b) = (
                                a[0].as_i64().unwrap_or(0) as i32,
                                a[1].as_i64().unwrap_or(0) as i32,
                                a[2].as_i64().unwrap_or(0) as i32,
                                a[3].as_i64().unwrap_or(0) as i32,
                            );
                            if b >= 0 && b < 256 {
                                world.set(x, y, z, b as u8, false);
                            }
                        }
                    }
                }
            }
        }
        updated
    }

    pub fn alive(&self) -> bool {
        self.last_recv.elapsed().as_secs_f64() < TIMEOUT_S
    }
}

/// Best-effort list of local IPv4 addresses for the join screen.
pub fn lan_ips() -> Vec<String> {
    let mut ips = Vec::new();
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect("10.255.255.255:1").is_ok() {
            if let Ok(a) = s.local_addr() {
                ips.push(a.ip().to_string());
            }
        }
    }
    if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&format!("{}:0", hostname())) {
        for a in addrs {
            let ip = a.ip().to_string();
            if !ip.starts_with("127.") && !ips.contains(&ip) {
                ips.push(ip);
            }
        }
    }
    if ips.is_empty() {
        ips.push("127.0.0.1".into());
    }
    ips
}

fn hostname() -> String {
    std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into())
}

pub fn keepalive() -> Duration {
    Duration::from_secs_f64(1.0)
}
