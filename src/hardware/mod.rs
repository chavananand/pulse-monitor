//! Hardware metric definitions and collection traits.
//!
//! Kept strictly independent of UI and Windows shell integrations.

/// Point-in-time hardware telemetry snapshot.
/// Unavailable sensors are represented as `None` and rendered as `N/A`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HardwareSnapshot {
    pub cpu: CpuMetrics,
    pub gpu: GpuMetrics,
    pub memory: MemoryMetrics,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CpuMetrics {
    pub name: Option<String>,
    pub utilization_pct: Option<f32>,
    pub temperature_c: Option<f32>,
    pub clock_mhz: Option<u32>,
    pub power_watts: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuMetrics {
    pub name: Option<String>,
    pub utilization_pct: Option<f32>,
    pub temperature_c: Option<f32>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub clock_mhz: Option<u32>,
    pub power_watts: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryMetrics {
    pub utilization_pct: Option<f32>,
    pub used_mb: Option<u64>,
    pub total_mb: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_snapshot_leaves_sensors_unavailable() {
        let snapshot = HardwareSnapshot::default();
        assert_eq!(snapshot.cpu.utilization_pct, None);
        assert_eq!(snapshot.gpu.temperature_c, None);
        assert_eq!(snapshot.memory.total_mb, None);
    }
}
