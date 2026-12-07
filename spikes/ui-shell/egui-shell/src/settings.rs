//! Display and key settings that survive a restart, kept in
//! `Club Voice/egui-settings.json` under the user data directory.
//! Nothing secret is stored here.

use std::fs;
use std::path::PathBuf;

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
    pub scale: f32,
    pub message_size: f32,
    /// Interface language; `None` follows the system language.
    pub language: Option<Lang>,
    pub output_volume: u8,
    pub voice_activity: bool,
    /// Mic sensitivity: voice activity opens the mic above this level.
    pub voice_activity_db: i32,
    /// Mic volume in percent (0 to 200): how loud others hear you.
    pub mic_volume: u8,
    pub light_theme: bool,
    /// Faint pattern behind the chat.
    pub chat_pattern: bool,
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
            voice_activity: false,
            voice_activity_db: DEFAULT_VOICE_ACTIVITY_DB,
            mic_volume: 100,
            light_theme: false,
            chat_pattern: true,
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
            voice_activity: v["voice_activity"].as_bool().unwrap_or(d.voice_activity),
            voice_activity_db: v["voice_activity_db"]
                .as_i64()
                .map_or(d.voice_activity_db, |x| {
                    x.clamp(
                        i64::from(*VOICE_ACTIVITY_DB_RANGE.start()),
                        i64::from(*VOICE_ACTIVITY_DB_RANGE.end()),
                    ) as i32
                }),
            mic_volume: v["mic_volume"]
                .as_u64()
                .map_or(d.mic_volume, |x| x.min(u64::from(MAX_MIC_VOLUME)) as u8),
            light_theme: v["theme"].as_str().map_or(d.light_theme, |t| t == "light"),
            chat_pattern: v["chat_pattern"].as_bool().unwrap_or(d.chat_pattern),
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
            "voice_activity": self.voice_activity,
            "voice_activity_db": self.voice_activity_db,
            "mic_volume": self.mic_volume,
            "theme": if self.light_theme { "light" } else { "dark" },
            "chat_pattern": self.chat_pattern,
            "keys": keys,
        })
    }

    pub fn load() -> Self {
        path()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .map_or_else(Self::default, |v| Self::from_json(&v))
    }

    /// Best effort: a read-only profile keeps the settings for this run only.
    pub fn save(&self) {
        let Some(path) = path() else { return };
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if fs::write(
            &tmp,
            serde_json::to_vec_pretty(&self.to_json()).unwrap_or_default(),
        )
        .is_ok()
        {
            let _ = fs::rename(tmp, path);
        }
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
    fn settings_round_trip_and_clamp() {
        let s = Settings {
            scale: 1.5,
            message_size: 18.0,
            language: Some(Lang::Ru),
            output_volume: 70,
            voice_activity: true,
            voice_activity_db: -52,
            mic_volume: 150,
            light_theme: true,
            chat_pattern: false,
            keys: vec![("mute".into(), Some("F9".into())), ("ptt".into(), None)],
        };
        let back = Settings::from_json(&s.to_json());
        assert_eq!(back.scale, 1.5);
        assert_eq!(back.message_size, 18.0);
        assert_eq!(back.language, Some(Lang::Ru));
        assert_eq!(back.output_volume, 70);
        assert!(back.voice_activity);
        assert_eq!(back.voice_activity_db, -52);
        assert_eq!(back.mic_volume, 150);
        assert!(back.light_theme && !back.chat_pattern);
        assert!(back.keys.contains(&("ptt".into(), None)));
        let odd = Settings::from_json(
            &json!({"scale": 7.0, "message_size": 2.0, "output_volume": 900, "voice_activity_db": -5}),
        );
        assert_eq!(
            (odd.scale, odd.message_size, odd.output_volume),
            (2.0, 11.0, 100)
        );
        assert_eq!(odd.language, None);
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
