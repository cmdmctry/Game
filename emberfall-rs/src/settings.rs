//! Persistent user settings & save paths — port of `ember/settings.py`.
//!
//! Improvements over the Python build:
//! - Settings are a **typed struct** with serde; corrupt or missing files fall
//!   back to `Default::default()` instead of a dict of loosely-checked values.
//! - Every field is clamped on load *and* on set, so an out-of-range JSON
//!   value can never reach the renderer or audio mixer.
//! - Atomic writes (tmp + rename) preserved from the Python bug-fix.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "Emberfall";
pub const SAVE_VERSION: u32 = 4; // bumped for the Rust save schema

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub seed: String,
    pub render_scale: f32,
    pub master_volume: f32,
    pub sfx_volume: f32,
    pub music_volume: f32,
    pub mouse_sensitivity: f32,
    pub invert_y: bool,
    pub show_fps: bool,
    pub bobbing: bool,
    pub fov: i32,
    pub autosave_minutes: i32,
    pub name: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            seed: String::new(),
            render_scale: 1.0,
            master_volume: 0.8,
            sfx_volume: 0.9,
            music_volume: 0.6,
            mouse_sensitivity: 1.0,
            invert_y: false,
            show_fps: false,
            bobbing: true,
            fov: 75,
            autosave_minutes: 2,
            name: "Wanderer".into(),
        }
    }
}

impl Settings {
    pub fn clamp(&mut self) {
        self.render_scale = self.render_scale.clamp(0.5, 2.0);
        self.master_volume = self.master_volume.clamp(0.0, 1.0);
        self.sfx_volume = self.sfx_volume.clamp(0.0, 1.0);
        self.music_volume = self.music_volume.clamp(0.0, 1.0);
        self.mouse_sensitivity = self.mouse_sensitivity.clamp(0.2, 3.0);
        self.fov = self.fov.clamp(55, 100);
        self.autosave_minutes = self.autosave_minutes.clamp(0, 30);
    }
}

/// OS-appropriate data directory with write-probe fallback (port of
/// `settings.data_dir`), plus an optional override via EMBERFALL_DATA_DIR.
pub fn data_dir() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(d) = std::env::var("EMBERFALL_DATA_DIR") {
        candidates.push(PathBuf::from(d));
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dirs_home());
        candidates.push(base.join(APP_NAME));
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push(dirs_home().join("Library/Application Support").join(APP_NAME));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dirs_home().join(".local/share"));
        candidates.push(base.join(APP_NAME.to_lowercase()));
    }
    candidates.push(std::env::current_dir().unwrap_or_default().join(format!(".{APP_NAME}-data").to_lowercase()));

    for d in &candidates {
        if fs::create_dir_all(d).is_ok() {
            let probe = d.join(".write-probe");
            if fs::write(&probe, b"x").is_ok() {
                let _ = fs::remove_file(&probe);
                return d.clone();
            }
        }
    }
    let tmp = std::env::temp_dir().join("emberfall-data");
    let _ = fs::create_dir_all(&tmp);
    tmp
}

fn dirs_home() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// Load settings; any problem yields defaults (never panics, never blocks boot).
pub fn load() -> Settings {
    load_from(&settings_path())
}

pub fn load_from(path: &Path) -> Settings {
    let mut s = match fs::read_to_string(path) {
        Ok(txt) => serde_json::from_str::<Settings>(&txt).unwrap_or_default(),
        Err(_) => Settings::default(),
    };
    s.clamp();
    s
}

/// Atomic save: tmp file then rename. Returns Err message on failure.
pub fn save(s: &Settings) -> Result<(), String> {
    save_to(s, &settings_path())
}

pub fn save_to(s: &Settings, path: &Path) -> Result<(), String> {
    let mut c = s.clone();
    c.clamp();
    if let Err(e) = fs::create_dir_all(path.parent().unwrap_or(Path::new("."))) {
        return Err(format!("mkdir failed: {e}"));
    }
    let tmp = path.with_extension("json.tmp");
    let txt = serde_json::to_string_pretty(&c).map_err(|e| e.to_string())?;
    fs::write(&tmp, txt).map_err(|e| format!("write failed: {e}"))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(format!("rename failed: {e}"))
        }
    }
}
