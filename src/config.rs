//! Configuration file: saved locations, units, refresh intervals and the
//! optional AI model backend. Stored as TOML in the user's config directory.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UnitsSetting {
    Auto,
    Metric,
    Imperial,
}

impl Default for UnitsSetting {
    fn default() -> Self {
        UnitsSetting::Auto
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSetting {
    Amber,
    Green,
}

impl Default for ThemeSetting {
    fn default() -> Self {
        ThemeSetting::Amber
    }
}

/// Map underlay style under the radar echo.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MapSetting {
    Off,
    Coast,
    Borders,
    Full,
}

impl Default for MapSetting {
    fn default() -> Self {
        MapSetting::Full
    }
}

impl MapSetting {
    pub fn label(self) -> &'static str {
        match self {
            MapSetting::Off => "OFF",
            MapSetting::Coast => "COAST",
            MapSetting::Borders => "BORDERS",
            MapSetting::Full => "FULL",
        }
    }
}

/// Which radar layer to show.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RadarProduct {
    Composite,
    Rain,
    Snow,
}

impl Default for RadarProduct {
    fn default() -> Self {
        RadarProduct::Composite
    }
}

impl RadarProduct {
    pub fn label(self) -> &'static str {
        match self {
            RadarProduct::Composite => "COMPOSITE",
            RadarProduct::Rain => "RAIN",
            RadarProduct::Snow => "SNOW",
        }
    }
}

/// Radar loop playback speed.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AnimSpeed {
    Slow,
    Normal,
    Fast,
}

impl Default for AnimSpeed {
    fn default() -> Self {
        AnimSpeed::Normal
    }
}

impl AnimSpeed {
    pub fn label(self) -> &'static str {
        match self {
            AnimSpeed::Slow => "SLOW",
            AnimSpeed::Normal => "NORMAL",
            AnimSpeed::Fast => "FAST",
        }
    }

    /// Milliseconds per radar frame.
    pub fn frame_ms(self) -> i64 {
        match self {
            AnimSpeed::Slow => 1000,
            AnimSpeed::Normal => 450,
            AnimSpeed::Fast => 220,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AiBackendSetting {
    /// Use the model when one is configured, otherwise rules only.
    Auto,
    /// Never call a model.
    Rules,
    /// Require the model; fall back to rules with a note if it fails.
    Model,
}

impl Default for AiBackendSetting {
    fn default() -> Self {
        AiBackendSetting::Auto
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedLocation {
    pub name: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub country_code: String,
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub timezone: String,
    /// True for the home station chosen by auto-detection.
    #[serde(default)]
    pub home: bool,
}

impl SavedLocation {
    pub fn label(&self) -> String {
        if self.region.is_empty() || self.region == self.name {
            if self.country.is_empty() {
                self.name.clone()
            } else {
                format!("{}, {}", self.name, self.country)
            }
        } else {
            format!("{}, {}", self.name, self.region)
        }
    }

    /// Stable key for cache files.
    pub fn key(&self) -> String {
        format!("{:.3}_{:.3}", self.latitude, self.longitude)
    }

    pub fn winnipeg() -> Self {
        SavedLocation {
            name: "Winnipeg".into(),
            region: "Manitoba".into(),
            country: "Canada".into(),
            country_code: "CA".into(),
            latitude: 49.8951,
            longitude: -97.1384,
            timezone: "America/Winnipeg".into(),
            home: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// auto | rules | model
    pub backend: AiBackendSetting,
    /// OpenAI-compatible chat completions base URL (Ollama, llama.cpp, LM Studio, vLLM, ...).
    pub base_url: String,
    /// Model name. Empty means "no model configured" (rules only).
    pub model: String,
    /// Name of the environment variable that holds the API key (optional for local servers).
    pub api_key_env: String,
    pub timeout_secs: u64,
}

impl Default for AiConfig {
    fn default() -> Self {
        AiConfig {
            backend: AiBackendSetting::Auto,
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: String::new(),
            api_key_env: "WEATHER_TUI_AI_KEY".into(),
            timeout_secs: 25,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// auto | metric | imperial
    pub units: UnitsSetting,
    pub refresh_secs: u64,
    pub radar_refresh_secs: u64,
    /// 0 = very wide view, 5 = close up. Each step halves the ground distance per cell.
    pub radar_zoom: u8,
    pub radar_loop: bool,
    /// amber | green phosphor theme
    pub theme: ThemeSetting,
    /// Try official sources (ECCC/NWS, GeoMet radar) first; third-party is cross-check and fallback.
    pub official_first: bool,
    /// Radar scope sweep animation.
    pub sweep: bool,
    /// Capture mouse events (SGR mode). Keyboard always works.
    pub mouse: bool,
    /// Map underlay under the radar echo: off | coast | borders | full.
    pub map: MapSetting,
    /// Radar layer: composite (rain+snow) | rain | snow.
    pub radar_product: RadarProduct,
    /// Radar loop playback speed: slow | normal | fast.
    pub anim_speed: AnimSpeed,
    /// Key of the last used saved location (`SavedLocation::key`).
    pub last_location: String,
    /// Folder used by export (empty = home folder).
    pub export_dir: String,
    /// Personal watch rules: frost, wind, rain/snow start, temperature drop.
    pub watch: Vec<crate::watch::WatchRule>,
    pub locations: Vec<SavedLocation>,
    pub ai: AiConfig,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            units: UnitsSetting::Auto,
            refresh_secs: 600,
            radar_refresh_secs: 300,
            radar_zoom: 2,
            radar_loop: true,
            theme: ThemeSetting::Amber,
            official_first: true,
            sweep: false,
            mouse: true,
            map: MapSetting::Full,
            radar_product: RadarProduct::Composite,
            anim_speed: AnimSpeed::Normal,
            last_location: String::new(),
            export_dir: String::new(),
            watch: crate::watch::default_rules(),
            locations: vec![SavedLocation::winnipeg()],
            ai: AiConfig::default(),
        }
    }
}

impl Config {
    pub fn default_path() -> PathBuf {
        if let Ok(p) = std::env::var("WEATHER_TUI_CONFIG") {
            return PathBuf::from(p);
        }
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("weather-tui")
            .join("config.toml")
    }

    /// Load config. Returns the config and an optional human-readable warning.
    pub fn load(path: &Path) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    let warn = cfg.sanitize();
                    (cfg, warn)
                }
                Err(e) => {
                    let mut cfg = Config::default();
                    cfg.sanitize();
                    (cfg, Some(format!("Config error ({}); using defaults", e)))
                }
            },
            Err(_) => {
                let mut cfg = Config::default();
                cfg.sanitize();
                (cfg, None)
            }
        }
    }

    /// Clamp values into sane ranges and make sure there is at least one location.
    pub fn sanitize(&mut self) -> Option<String> {
        let mut warn = None;
        if self.locations.is_empty() {
            self.locations = Config::default().locations;
            warn = Some("No saved locations; added Winnipeg".into());
        }
        self.refresh_secs = self.refresh_secs.clamp(30, 86_400);
        self.radar_refresh_secs = self.radar_refresh_secs.clamp(60, 86_400);
        self.radar_zoom = self.radar_zoom.min(5);
        self.ai.timeout_secs = self.ai.timeout_secs.clamp(3, 120);
        for r in &mut self.watch {
            r.threshold = match r.kind {
                crate::watch::WatchKind::Frost => r.threshold.clamp(-60.0, 20.0),
                crate::watch::WatchKind::Wind => r.threshold.clamp(10.0, 250.0),
                crate::watch::WatchKind::RainSnow => r.threshold.clamp(1.0, 24.0),
                crate::watch::WatchKind::TempDrop => r.threshold.clamp(1.0, 40.0),
            };
        }
        warn
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Cannot create config dir: {e}"))?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| format!("Cannot encode config: {e}"))?;
        std::fs::write(path, text).map_err(|e| format!("Cannot write config: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_has_winnipeg() {
        let cfg = Config::default();
        assert_eq!(cfg.locations[0].name, "Winnipeg");
        assert_eq!(cfg.locations[0].country_code, "CA");
        assert_eq!(cfg.units, UnitsSetting::Auto);
    }

    #[test]
    fn round_trip_toml() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.locations, cfg.locations);
        assert_eq!(back.refresh_secs, cfg.refresh_secs);
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let cfg: Config = toml::from_str("units = \"imperial\"\n").unwrap();
        assert_eq!(cfg.units, UnitsSetting::Imperial);
        assert_eq!(cfg.locations.len(), 1);
        assert_eq!(cfg.ai.backend, AiBackendSetting::Auto);
        assert_eq!(cfg.theme, ThemeSetting::Amber);
        assert!(cfg.official_first);
    }

    #[test]
    fn theme_and_source_settings_round_trip() {
        let mut cfg = Config::default();
        cfg.theme = ThemeSetting::Green;
        cfg.official_first = false;
        let back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back.theme, ThemeSetting::Green);
        assert!(!back.official_first);
        let green: Config = toml::from_str("theme = \"green\"\n").unwrap();
        assert_eq!(green.theme, ThemeSetting::Green);
    }

    #[test]
    fn sanitize_fixes_bad_values() {
        let mut cfg: Config = toml::from_str("refresh_secs = 1\nradar_zoom = 99\n").unwrap();
        cfg.locations.clear();
        assert!(cfg.sanitize().is_some());
        assert_eq!(cfg.refresh_secs, 30);
        assert_eq!(cfg.radar_zoom, 5);
        assert_eq!(cfg.locations.len(), 1);
    }

    #[test]
    fn new_fields_default_and_round_trip() {
        let mut cfg = Config::default();
        assert_eq!(cfg.last_location, "");
        assert_eq!(cfg.export_dir, "");
        assert_eq!(cfg.watch.len(), 4);
        cfg.last_location = cfg.locations[0].key();
        cfg.export_dir = "/tmp/weather-out".into();
        let back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back.last_location, cfg.locations[0].key());
        assert_eq!(back.export_dir, "/tmp/weather-out");
        assert_eq!(back.watch, cfg.watch);
        // Old config files without the new fields get the default watch rules.
        let old: Config = toml::from_str("units = \"metric\"\n").unwrap();
        assert_eq!(old.watch.len(), 4);
    }
}
