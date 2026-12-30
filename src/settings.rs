//! Persistent UI/engine settings stored at `%APPDATA%\VoxPure\settings.json`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::dsp::VoiceParams;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub monitor_device: Option<String>,
    pub monitor_enabled: bool,
    pub voice: VoiceParams,
    /// Whether the first-open tour has been completed or skipped.
    pub tour_seen: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            monitor_device: None,
            monitor_enabled: false,
            voice: VoiceParams::default(),
            tour_seen: false,
        }
    }
}

/// `%APPDATA%\VoxPure\settings.json` (falls back to the working directory).
pub fn default_path() -> PathBuf {
    match std::env::var_os("APPDATA") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("VoxPure").join("settings.json"),
        _ => PathBuf::from("voxpure-settings.json"),
    }
}

impl Settings {
    /// Missing or corrupt files yield defaults; values are clamped.
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(mut s) => {
                    s.sanitize();
                    s
                }
                Err(_) => Self::default(),
            },
            Err(_) => Self::default(),
        }
    }

    pub fn load_default() -> Self {
        Self::load(&default_path())
    }

    /// Atomic save: write `*.json.tmp`, then rename over the target.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut clean = self.clone();
        clean.sanitize();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
            }
        }
        let json = serde_json::to_string_pretty(&clean)
            .map_err(|e| format!("failed to serialize settings: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|e| format!("failed to replace {}: {e}", path.display()))?;
        Ok(())
    }

    pub fn sanitize(&mut self) {
        for slot in [&mut self.input_device, &mut self.output_device, &mut self.monitor_device] {
            if slot.as_deref().map(|s| s.trim().is_empty()).unwrap_or(false) {
                *slot = None;
            }
        }
        if self.monitor_enabled && self.monitor_device.is_none() {
            self.monitor_enabled = false;
        }
        self.voice.sanitize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::PresetId;

    fn temp_path(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "voxpure-settings-test-{}-{tag}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn save_then_load_roundtrips_all_fields() {
        let path = temp_path("roundtrip");
        let mut s = Settings::default();
        s.input_device = Some("wasapi:in-1".into());
        s.output_device = Some("wasapi:out-2".into());
        s.monitor_device = Some("wasapi:mon-3".into());
        s.monitor_enabled = true;
        s.tour_seen = true;
        s.voice = VoiceParams::from_preset(PresetId::WarmPodcast);
        s.voice.nr = 80.0;
        s.voice.warmth = 12.0;
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("json.tmp"));
    }

    #[test]
    fn missing_and_corrupt_files_fall_back_to_defaults() {
        let path = temp_path("corrupt");
        let _ = fs::remove_file(&path);
        assert_eq!(Settings::load(&path), Settings::default());
        fs::write(&path, "{ this is not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn out_of_range_values_are_clamped_on_save_and_load() {
        let path = temp_path("clamp");
        let mut s = Settings::default();
        s.input_device = Some("   ".into());
        s.monitor_enabled = true; // no monitor_device -> disabled
        s.voice.preset = PresetId::LaptopMicRescue;
        s.voice.nr = 999.0;
        s.voice.clarity = -10.0;
        s.voice.warmth = -500.0;
        s.voice.compression = 250.0;
        s.voice.output_gain_db = 99.0;
        s.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.input_device, None);
        assert!(!loaded.monitor_enabled);
        assert_eq!(loaded.voice.nr, 100.0);
        assert_eq!(loaded.voice.clarity, 0.0);
        assert_eq!(loaded.voice.warmth, -30.0);
        assert_eq!(loaded.voice.compression, 100.0);
        assert_eq!(loaded.voice.output_gain_db, 12.0);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn non_finite_values_are_replaced_by_defaults_before_writing() {
        let path = temp_path("nan");
        let mut s = Settings::default();
        s.voice.preset = PresetId::NaturalClean;
        s.voice.nr = f32::NAN;
        s.voice.clarity = f32::INFINITY;
        s.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.voice.nr, 65.0);
        assert_eq!(loaded.voice.clarity, 100.0);
        let _ = fs::remove_file(&path);
    }
}
