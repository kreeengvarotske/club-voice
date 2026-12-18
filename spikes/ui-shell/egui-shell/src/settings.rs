//! Display and key settings that survive a restart, kept in
//! `Club Voice/egui-settings.json` under the user data directory.
//! Nothing secret is stored here.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::i18n::Lang;

/// Interface scale steps, as offered in the scale dialog.
pub const SCALES: [f32; 10] = [0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
pub const MESSAGE_SIZES: std::ops::RangeInclusive<f32> = 11.0..=24.0;
pub const DEFAULT_MESSAGE_SIZE: f32 = 14.0;
/// Voice activity threshold (dBFS) before anyone moves the sensitivity
/// slider, and the range the v5 engine accepts.
pub const DEFAULT_VOICE_ACTIVITY_DB: i32 = -45;
pub const VOICE_ACTIVITY_DB_RANGE: std::ops::RangeInclusive<i32> = -60..=-15;
/// Mic volume goes up to 200% so a quiet mic can be boosted.
pub const MAX_MIC_VOLUME: u8 = 200;
/// The smallest window the layout is designed for, in points at 100%.
pub const MIN_WINDOW: [f32; 2] = [640.0, 420.0];

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub listener_levels: std::collections::BTreeMap<String, u8>,
    pub scale: f32,
    pub message_size: f32,
    /// Interface language; `None` follows the system language.
    pub language: Option<Lang>,
    pub output_volume: u8,
    pub connection_sounds: bool,
    pub mic_device: Option<String>,
    pub output_device: Option<String>,
    pub voice_activity: bool,
    /// Mic sensitivity: voice activity opens the mic above this level.
    pub voice_activity_db: i32,
    /// Mic volume in percent (0 to 200): how loud others hear you.
    pub mic_volume: u8,
    pub input_profile: u8,
    pub denoise: bool,
    pub auto_gain: bool,
    pub light_theme: bool,
    /// Faint pattern behind the chat.
    pub chat_pattern: bool,
    pub show_members: bool,
    pub remember_last_connection: bool,
    /// Action name to key text ("F8", "Ctrl+ArrowUp"), or `None` when unset.
    pub keys: Vec<(String, Option<String>)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scale: 1.0,
            message_size: DEFAULT_MESSAGE_SIZE,
            language: None,
            output_volume: 100,
            connection_sounds: true,
            mic_device: None,
            output_device: None,
            voice_activity: false,
            voice_activity_db: DEFAULT_VOICE_ACTIVITY_DB,
            mic_volume: 100,
            listener_levels: Default::default(),
            input_profile: 0,
            denoise: true,
            auto_gain: false,
            light_theme: false,
            chat_pattern: true,
            show_members: true,
            remember_last_connection: true,
            keys: Vec::new(),
        }
    }
}

/// Nearest offered scale, so a hand-edited file cannot break the layout.
pub fn snap_scale(scale: f32) -> f32 {
    SCALES
        .iter()
        .copied()
        .min_by(|a, b| (a - scale).abs().total_cmp(&(b - scale).abs()))
        .unwrap_or(1.0)
}

impl Settings {
    pub fn from_json(v: &Value) -> Self {
        let d = Self::default();
        let keys = v["keys"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().map(str::to_owned)))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            scale: v["scale"]
                .as_f64()
                .map_or(d.scale, |s| snap_scale(s as f32)),
            message_size: v["message_size"].as_f64().map_or(d.message_size, |s| {
                (s as f32).clamp(*MESSAGE_SIZES.start(), *MESSAGE_SIZES.end())
            }),
            language: v["language"].as_str().and_then(Lang::from_code),
            output_volume: v["output_volume"]
                .as_u64()
                .map_or(d.output_volume, |x| x.min(100) as u8),
            connection_sounds: v["connection_sounds"]
                .as_bool()
                .unwrap_or(d.connection_sounds),
            mic_device: v["mic_device"].as_str().map(str::to_owned),
            output_device: v["output_device"].as_str().map(str::to_owned),
            voice_activity: v["voice_activity"].as_bool().unwrap_or(d.voice_activity),
            voice_activity_db: v["voice_activity_db"]
                .as_i64()
                .map_or(d.voice_activity_db, |x| {
                    x.clamp(
                        i64::from(*VOICE_ACTIVITY_DB_RANGE.start()),
                        i64::from(*VOICE_ACTIVITY_DB_RANGE.end()),
                    ) as i32
                }),
            listener_levels: v["listener_levels"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(key, value)| {
                    let level = value.as_u64()?;
                    (key.len() == 64 && level <= 200 && level != 100)
                        .then(|| (key.clone(), level as u8))
                })
                .collect(),
            input_profile: v["input_profile"].as_u64().filter(|n| *n <= 2).unwrap_or(0) as u8,
            denoise: v["denoise"].as_bool().unwrap_or(d.denoise),
            auto_gain: v["auto_gain"].as_bool().unwrap_or(d.auto_gain),
            mic_volume: v["mic_volume"]
                .as_u64()
                .map_or(d.mic_volume, |x| x.min(u64::from(MAX_MIC_VOLUME)) as u8),
            light_theme: v["theme"].as_str().map_or(d.light_theme, |t| t == "light"),
            chat_pattern: v["chat_pattern"].as_bool().unwrap_or(d.chat_pattern),
            show_members: v["show_members"].as_bool().unwrap_or(d.show_members),
            remember_last_connection: v["remember_last_connection"]
                .as_bool()
                .unwrap_or(d.remember_last_connection),
            keys,
        }
    }

    pub fn to_json(&self) -> Value {
        let keys: serde_json::Map<String, Value> = self
            .keys
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.as_ref().map_or(Value::Null, |s| Value::String(s.clone())),
                )
            })
            .collect();
        json!({
            "scale": self.scale,
            "message_size": self.message_size,
            "language": self.language.map_or("system", Lang::code),
            "output_volume": self.output_volume,
            "connection_sounds": self.connection_sounds,
            "mic_device": self.mic_device,
            "output_device": self.output_device,
            "voice_activity": self.voice_activity,
            "voice_activity_db": self.voice_activity_db,
            "listener_levels": self.listener_levels,
            "input_profile": self.input_profile,
            "denoise": self.denoise,
            "auto_gain": self.auto_gain,
            "mic_volume": self.mic_volume,
            "theme": if self.light_theme { "light" } else { "dark" },
            "chat_pattern": self.chat_pattern,
            "show_members": self.show_members,
            "remember_last_connection": self.remember_last_connection,
            "keys": keys,
        })
    }

    pub fn load() -> Self {
        path().map_or_else(Self::default, |file| Self::load_from(&file))
    }

    fn load_from(file: &Path) -> Self {
        fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .map_or_else(Self::default, |value| Self::from_json(&value))
    }

    pub fn save(&self) {
        if let Some(file) = path()
            && let Err(error) = self.save_to(&file)
        {
            eprintln!("Could not save Club Voice preferences: {error}");
        }
    }

    fn save_to(&self, file: &Path) -> io::Result<()> {
        let directory = file
            .parent()
            .ok_or_else(|| io::Error::other("missing settings directory"))?;
        fs::create_dir_all(directory)?;
        let mut pending = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut pending, &self.to_json())?;
        pending.flush()?;
        pending.as_file().sync_all()?;
        pending.persist(file)?;
        Ok(())
    }
}

fn path() -> Option<PathBuf> {
    if std::env::var_os("CV_NO_SETTINGS").is_some() {
        return None;
    }
    crate::net::data_directory().map(|d| d.join("Club Voice").join("egui-settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_overwrite_and_reload_from_disk() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("Club Voice").join("egui-settings.json");
        Settings::default().save_to(&file).unwrap();
        let changed = Settings {
            mic_device: Some("USB microphone".into()),
            output_device: Some("USB headphones".into()),
            voice_activity: true,
            voice_activity_db: -34,
            output_volume: 40,
            mic_volume: 130,
            listener_levels: [("b".repeat(64), 165)].into(),
            input_profile: 2,
            denoise: false,
            auto_gain: true,
            connection_sounds: false,
            show_members: false,
            remember_last_connection: false,
            keys: vec![("ptt".into(), Some("F7".into()))],
            ..Settings::default()
        };
        changed.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file), changed);
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn settings_round_trip_and_clamp() {
        let s = Settings {
            scale: 1.5,
            message_size: 18.0,
            language: Some(Lang::Ru),
            output_volume: 70,
            connection_sounds: false,
            mic_device: Some("Microphone".into()),
            output_device: Some("Headphones".into()),
            voice_activity: true,
            voice_activity_db: -52,
            mic_volume: 150,
            listener_levels: [("a".repeat(64), 38)].into(),
            input_profile: 1,
            denoise: true,
            auto_gain: false,
            light_theme: true,
            chat_pattern: false,
            show_members: false,
            remember_last_connection: false,
            keys: vec![("mute".into(), Some("F9".into())), ("ptt".into(), None)],
        };
        let back = Settings::from_json(&s.to_json());
        assert_eq!(back.scale, 1.5);
        assert_eq!(back.message_size, 18.0);
        assert_eq!(back.language, Some(Lang::Ru));
        assert_eq!(back.output_volume, 70);
        assert!(!back.connection_sounds);
        assert_eq!(back.mic_device, s.mic_device);
        assert_eq!(back.output_device, s.output_device);
        assert!(back.voice_activity);
        assert_eq!(back.voice_activity_db, -52);
        assert_eq!(back.mic_volume, 150);
        assert!(back.light_theme && !back.chat_pattern && !back.show_members);
        assert!(!back.remember_last_connection);
        assert!(back.keys.contains(&("ptt".into(), None)));
        let odd = Settings::from_json(
            &json!({"scale": 7.0, "message_size": 2.0, "output_volume": 900, "voice_activity_db": -5}),
        );
        assert_eq!(
            (odd.scale, odd.message_size, odd.output_volume),
            (2.0, 11.0, 100)
        );
        assert_eq!(odd.language, None);
        assert!(odd.connection_sounds);
        assert_eq!(odd.voice_activity_db, -15);
        assert_eq!(
            Settings::from_json(&json!({"voice_activity_db": -400})).voice_activity_db,
            -60
        );
        assert_eq!(Settings::default().voice_activity_db, -45);
        assert_eq!(Settings::default().mic_volume, 100);
        assert_eq!(
            Settings::from_json(&json!({"mic_volume": 900})).mic_volume,
            200
        );
        let english = Settings::from_json(&json!({"language": "en"}));
        assert_eq!(english.language, Some(Lang::En));
        let system = Settings::from_json(&json!({"language": "system"}));
        assert_eq!(system.language, None);
        assert_eq!(Settings::default().to_json()["language"], "system");
        assert_eq!(snap_scale(0.6), 0.67);
        assert_eq!(Settings::from_json(&json!(null)), Settings::default());
    }
}
