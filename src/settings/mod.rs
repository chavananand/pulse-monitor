//! User preferences and TOML configuration persistence (Stage 5).

#[derive(Debug, Clone, PartialEq)]
pub struct AppConfig {
    pub poll_interval_ms: u64,
    pub always_on_top: bool,
    pub compact_view: bool,
    pub opacity: f32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: 1500,
            always_on_top: true,
            compact_view: true,
            opacity: 0.92,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_uses_sensible_polling_interval() {
        let config = AppConfig::default();
        assert!((1000..=2000).contains(&config.poll_interval_ms));
    }
}
