//! User preferences and TOML configuration persistence.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

pub const MIN_POLL_INTERVAL_MS: u64 = 500;
pub const MAX_POLL_INTERVAL_MS: u64 = 10_000;
pub const MIN_OPACITY: f32 = 0.45;
pub const MAX_OPACITY: f32 = 1.0;

/// Where the widget sits in the window stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowLayer {
    /// Pinned to the desktop: just above the wallpaper, below every window, and still
    /// visible on Show Desktop (Win+D).
    #[default]
    Desktop,
    /// Floating overlay above all normal windows.
    OnTop,
}

impl WindowLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            WindowLayer::Desktop => "desktop",
            WindowLayer::OnTop => "on_top",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().trim_matches('"') {
            "desktop" => Some(WindowLayer::Desktop),
            "on_top" => Some(WindowLayer::OnTop),
            _ => None,
        }
    }
}

/// How much the widget shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    /// One slim strip: CPU, GPU and RAM side by side with tiny traces.
    Mini,
    /// Three rows with numerals, meta lines and traces.
    #[default]
    Compact,
    /// Compact plus a details line per row.
    Expanded,
}

impl ViewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ViewMode::Mini => "mini",
            ViewMode::Compact => "compact",
            ViewMode::Expanded => "expanded",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().trim_matches('"') {
            "mini" => Some(ViewMode::Mini),
            "compact" => Some(ViewMode::Compact),
            "expanded" => Some(ViewMode::Expanded),
            _ => None,
        }
    }
}

/// Unit for the weather temperature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TemperatureUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

impl TemperatureUnit {
    pub fn as_str(self) -> &'static str {
        match self {
            TemperatureUnit::Celsius => "c",
            TemperatureUnit::Fahrenheit => "f",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().trim_matches('"').to_ascii_lowercase().as_str() {
            "c" | "celsius" => Some(TemperatureUnit::Celsius),
            "f" | "fahrenheit" => Some(TemperatureUnit::Fahrenheit),
            _ => None,
        }
    }

    /// Converts from °C, the unit readings are stored in.
    pub fn convert_celsius(self, celsius: f32) -> f32 {
        match self {
            TemperatureUnit::Celsius => celsius,
            TemperatureUnit::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
        }
    }
}

/// Where the weather is shown for, chosen by city name in the menu.
#[derive(Debug, Clone, PartialEq)]
pub struct WeatherPlace {
    /// "Pune, Maharashtra, India".
    pub label: String,
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppConfig {
    pub poll_interval_ms: u64,
    pub layer: WindowLayer,
    pub view: ViewMode,
    pub opacity: f32,
    pub click_through: bool,
    pub start_with_windows: bool,
    pub window_x: Option<i32>,
    pub window_y: Option<i32>,
    /// `None`: weather is off.
    pub weather: Option<WeatherPlace>,
    pub temperature_unit: TemperatureUnit,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: 1500,
            layer: WindowLayer::Desktop,
            view: ViewMode::Compact,
            opacity: 0.92,
            click_through: false,
            start_with_windows: false,
            window_x: None,
            window_y: None,
            weather: None,
            temperature_unit: TemperatureUnit::Celsius,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|dir| PathBuf::from(dir).join("pulse-monitor").join("config.toml"))
    }

    pub fn load() -> Self {
        match Self::config_path() {
            Some(path) => Self::load_from(&path),
            None => Self::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = Self::config_path() else {
            return Ok(());
        };
        self.save_to(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(contents) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::from_toml_str(&contents)
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_toml_string())
    }

    pub fn sanitized(mut self) -> Self {
        self.poll_interval_ms = self
            .poll_interval_ms
            .clamp(MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS);
        self.opacity = if self.opacity.is_finite() {
            self.opacity.clamp(MIN_OPACITY, MAX_OPACITY)
        } else {
            Self::default().opacity
        };
        self
    }

    pub fn to_toml_string(&self) -> String {
        let cfg = self.clone().sanitized();
        let mut out = String::with_capacity(256);
        out.push_str("# Pulse Monitor configuration\n");
        let _ = writeln!(out, "poll_interval_ms = {}", cfg.poll_interval_ms);
        let _ = writeln!(out, "layer = \"{}\"", cfg.layer.as_str());
        let _ = writeln!(out, "view = \"{}\"", cfg.view.as_str());
        let _ = writeln!(out, "opacity = {:.2}", cfg.opacity);
        let _ = writeln!(out, "click_through = {}", cfg.click_through);
        let _ = writeln!(out, "start_with_windows = {}", cfg.start_with_windows);
        if let (Some(x), Some(y)) = (cfg.window_x, cfg.window_y) {
            let _ = writeln!(out, "window_x = {x}");
            let _ = writeln!(out, "window_y = {y}");
        }
        let _ = writeln!(
            out,
            "temperature_unit = \"{}\"",
            cfg.temperature_unit.as_str()
        );
        if let Some(place) = &cfg.weather {
            let _ = writeln!(out, "weather_place = {}", quote(&place.label));
            let _ = writeln!(out, "weather_latitude = {:.5}", place.latitude);
            let _ = writeln!(out, "weather_longitude = {:.5}", place.longitude);
        }
        out
    }

    pub fn from_toml_str(input: &str) -> Self {
        let mut cfg = Self::default();
        let (mut place, mut lat, mut lon) = (None, None, None);
        for raw_line in input.lines() {
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = val.trim();
            match key {
                "poll_interval_ms" => {
                    if let Ok(v) = val.parse::<u64>() {
                        cfg.poll_interval_ms = v;
                    }
                }
                "layer" => {
                    if let Some(v) = WindowLayer::parse(val) {
                        cfg.layer = v;
                    }
                }
                // Legacy `always_on_top` (before desktop mode) is ignored on purpose:
                // configs written by older builds move to the new desktop default.
                "view" => {
                    if let Some(v) = ViewMode::parse(val) {
                        cfg.view = v;
                    }
                }
                // Legacy key from before mini mode.
                "compact_view" => {
                    if let Ok(compact) = val.parse::<bool>() {
                        cfg.view = if compact {
                            ViewMode::Compact
                        } else {
                            ViewMode::Expanded
                        };
                    }
                }
                "opacity" => {
                    if let Ok(v) = val.parse::<f32>() {
                        cfg.opacity = v;
                    }
                }
                "click_through" => {
                    if let Ok(v) = val.parse::<bool>() {
                        cfg.click_through = v;
                    }
                }
                "start_with_windows" => {
                    if let Ok(v) = val.parse::<bool>() {
                        cfg.start_with_windows = v;
                    }
                }
                "window_x" => {
                    if let Ok(v) = val.parse::<i32>() {
                        cfg.window_x = Some(v);
                    }
                }
                "window_y" => {
                    if let Ok(v) = val.parse::<i32>() {
                        cfg.window_y = Some(v);
                    }
                }
                "temperature_unit" => {
                    if let Some(v) = TemperatureUnit::parse(val) {
                        cfg.temperature_unit = v;
                    }
                }
                "weather_place" => place = unquote(val),
                "weather_latitude" => lat = val.parse::<f64>().ok().filter(|v| v.abs() <= 90.0),
                "weather_longitude" => lon = val.parse::<f64>().ok().filter(|v| v.abs() <= 180.0),
                _ => {}
            }
        }
        if let (Some(label), Some(latitude), Some(longitude)) = (place, lat, lon) {
            cfg.weather = Some(WeatherPlace {
                label,
                latitude,
                longitude,
            });
        }
        cfg.sanitized()
    }
}

/// TOML basic string: quoted, with backslashes and quotes escaped.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Reverses `quote`; `None` if the value isn't a quoted string.
fn unquote(raw: &str) -> Option<String> {
    let inner = raw.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(chars.next()?);
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Drops a trailing `# comment`, ignoring `#` inside a quoted string.
fn strip_toml_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        match c {
            '\\' if in_string => escaped = !escaped,
            '"' if !escaped => in_string = !in_string,
            '#' if !in_string => return &line[..i],
            _ => escaped = false,
        }
        if c != '\\' {
            escaped = false;
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_uses_sensible_polling_interval() {
        let config = AppConfig::default();
        assert!((1000..=2000).contains(&config.poll_interval_ms));
    }

    #[test]
    fn toml_round_trip_preserves_all_fields() {
        let original = AppConfig {
            poll_interval_ms: 2000,
            layer: WindowLayer::OnTop,
            view: ViewMode::Expanded,
            opacity: 0.75,
            click_through: true,
            start_with_windows: true,
            window_x: Some(1420),
            window_y: Some(-40),
            weather: Some(WeatherPlace {
                label: "São Paulo, \"SP\", Brazil #1".into(),
                latitude: -23.5475,
                longitude: -46.63611,
            }),
            temperature_unit: TemperatureUnit::Fahrenheit,
        };
        let encoded = original.to_toml_string();
        let decoded = AppConfig::from_toml_str(&encoded);
        assert_eq!(decoded, original);
    }

    #[test]
    fn invalid_and_out_of_range_values_are_clamped_or_defaulted() {
        let raw = r#"
            # User edited file
            poll_interval_ms = 50
            opacity = 9.5
            layer = sideways
            unknown_key = 42
        "#;
        let parsed = AppConfig::from_toml_str(raw);
        assert_eq!(parsed.poll_interval_ms, MIN_POLL_INTERVAL_MS);
        assert_eq!(parsed.opacity, MAX_OPACITY);
        assert_eq!(parsed.layer, WindowLayer::Desktop);
        assert_eq!(parsed.window_x, None);
    }

    #[test]
    fn save_and_load_round_trip_on_disk() {
        let dir = std::env::temp_dir().join("pulse_monitor_cfg_test");
        let path = dir.join("config.toml");
        let _ = fs::remove_dir_all(&dir);

        let cfg = AppConfig {
            poll_interval_ms: 1000,
            layer: WindowLayer::OnTop,
            view: ViewMode::Mini,
            opacity: 0.80,
            click_through: false,
            start_with_windows: false,
            window_x: Some(300),
            window_y: Some(120),
            weather: None,
            temperature_unit: TemperatureUnit::Celsius,
        };
        cfg.save_to(&path).expect("save config");
        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded, cfg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_layer_is_the_default() {
        assert_eq!(AppConfig::default().layer, WindowLayer::Desktop);
    }

    #[test]
    fn legacy_always_on_top_config_moves_to_desktop_default() {
        let parsed = AppConfig::from_toml_str("always_on_top = true\ncompact_view = false\n");
        assert_eq!(parsed.layer, WindowLayer::Desktop);
        assert_eq!(parsed.view, ViewMode::Expanded, "other keys still load");
    }

    #[test]
    fn layer_round_trips_as_quoted_string() {
        let cfg = AppConfig {
            layer: WindowLayer::OnTop,
            ..AppConfig::default()
        };
        let encoded = cfg.to_toml_string();
        assert!(encoded.contains("layer = \"on_top\""), "{encoded}");
        assert_eq!(AppConfig::from_toml_str(&encoded).layer, WindowLayer::OnTop);
    }

    #[test]
    fn legacy_compact_view_maps_to_view_mode() {
        assert_eq!(
            AppConfig::from_toml_str("compact_view = true").view,
            ViewMode::Compact
        );
        assert_eq!(
            AppConfig::from_toml_str("compact_view = false").view,
            ViewMode::Expanded
        );
    }

    #[test]
    fn view_mode_round_trips() {
        for view in [ViewMode::Mini, ViewMode::Compact, ViewMode::Expanded] {
            let cfg = AppConfig {
                view,
                ..AppConfig::default()
            };
            assert_eq!(AppConfig::from_toml_str(&cfg.to_toml_string()).view, view);
        }
    }

    /// Real config files have CRLF line endings, blank lines and keys in any order.
    #[test]
    fn view_parses_from_a_real_world_config_file() {
        let raw = "# Pulse Monitor configuration\r\npoll_interval_ms = 1500\r\n\r\n\r\n\
                   opacity = 1.00\r\nwindow_y = 280\r\n\nlayer = \"on_top\"\nview = \"expanded\"\n";
        let cfg = AppConfig::from_toml_str(raw);
        assert_eq!(cfg.view, ViewMode::Expanded);
        assert_eq!(cfg.layer, WindowLayer::OnTop);
    }

    #[test]
    fn incomplete_weather_settings_mean_weather_off() {
        let cfg = AppConfig::from_toml_str("weather_place = \"Pune\"\nweather_latitude = 18.5\n");
        assert_eq!(cfg.weather, None);
    }

    #[test]
    fn fahrenheit_conversion() {
        assert_eq!(TemperatureUnit::Fahrenheit.convert_celsius(100.0), 212.0);
        assert_eq!(TemperatureUnit::Celsius.convert_celsius(18.0), 18.0);
    }
}
