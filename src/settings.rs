//! The settings file, `face-guard.toml` next to the program.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub camera: String,
    pub delay_seconds: f64,
    pub zone_scale: f32,
    pub volume: f32,
    pub screen_tint: bool,
    /// Newer than the first version, so older files lack it.
    #[serde(default)]
    pub silent: bool,
    #[serde(default)]
    pub whole_face: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { camera: String::new(), delay_seconds: 1.0, zone_scale: 1.0, volume: 0.3, screen_tint: true, silent: false, whole_face: false }
    }
}

pub fn path() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("face-guard.toml"))
}

impl Settings {
    /// Whether a touch has any consequence.
    pub fn alerts(&self) -> bool {
        !self.silent && (self.volume > 0.0 || self.screen_tint)
    }

    /// Read the file, creating it when missing.
    pub fn load(path: &Path) -> Result<Settings> {
        if !path.exists() {
            Settings::default().save(path)?;
        }
        let s: Settings = toml::from_str(&std::fs::read_to_string(path)?)
            .with_context(|| format!("mistake in {}", path.display()))?;
        anyhow::ensure!(
            (0.0..=60.0).contains(&s.delay_seconds) && (0.2..=3.0).contains(&s.zone_scale),
            "delay_seconds must be 0 to 60 and zone_scale 0.2 to 3"
        );
        Ok(s)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = format!(
            r#"# Face Guard settings, written by the settings window. If you edit this file by hand,
# close Face Guard first.

# Part of the camera's name; empty uses the first normal camera.
camera = {}
# Seconds a hand must stay on the face before the alert.
delay_seconds = {:.2}
# Size of the zones: below 1 is stricter, above 1 more sensitive.
zone_scale = {:.3}
# Loudness of the chime, 0 to 1 (0 is silent).
volume = {:.3}
# Tint the screen red until the hand is down. Clicks pass through it.
screen_tint = {}
# Count touches without any alert, to have days to compare with.
silent = {}
# false: only fingertips on the eyes, nose or mouth count. true: a hand anywhere on the face.
whole_face = {}
"#,
            toml::Value::from(self.camera.as_str()), self.delay_seconds, self.zone_scale, self.volume, self.screen_tint,
            self.silent,
            self.whole_face,
        );
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_from_the_first_version_still_loads() {
        let old = "camera = \"\"\ndelay_seconds = 1.0\nzone_scale = 1.0\nvolume = 0.3\nscreen_tint = true\n";
        assert_eq!(toml::from_str::<Settings>(old).unwrap(), Settings::default());
    }

    #[test]
    fn what_is_saved_is_what_is_loaded() {
        let path = std::env::temp_dir().join(format!("face-guard-test-{}.toml", std::process::id()));
        let s = Settings { camera: r#"Odd "name" \ cam"#.into(), delay_seconds: 2.5, volume: 0.0, ..Default::default() };
        s.save(&path).unwrap();
        let loaded = Settings::load(&path);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.unwrap(), s);
    }
}
