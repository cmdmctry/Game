//! EMBERFALL — native Rust voxel survival game.
//!
//! Library crate exposing all game modules so integration tests (and the
//! headless benchmark binary) can exercise simulation logic without opening a
//! window. The playable entry point lives in `src/main.rs`.

pub mod audio;
pub mod blocks;
pub mod crafting;
pub mod mobs;
pub mod net;
pub mod player;
pub mod render;
pub mod saves;
pub mod settings;
pub mod world;

pub const DAY_LEN: f32 = 180.0; // seconds per full day/night cycle
pub const TITLE: &str = "EMBERFALL";

/// t in [0,1) fraction of day -> ambient light 0..1.
pub fn day_light_of(t: f32) -> f32 {
    ((t * std::f32::consts::TAU).sin() * 1.4 + 0.5).clamp(0.06, 1.0)
}
