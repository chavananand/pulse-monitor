//! Hardware metric definitions and collection traits.
//!
//! Kept strictly independent of UI and Windows shell integrations.

#[allow(dead_code)]
pub mod cpu;
#[allow(dead_code)]
pub mod gpu;
#[allow(dead_code)]
pub mod gpu_amd;
#[allow(dead_code)]
pub mod gpu_nvidia;
#[allow(dead_code)]
pub mod memory;
#[allow(dead_code)]
pub mod mock;
#[allow(dead_code)]
pub mod system;

#[allow(unused_imports)]
pub use system::SystemTelemetrySource;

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

impl MemoryMetrics {
    pub fn used_gb(&self) -> Option<f32> {
        self.used_mb.map(|mb| mb as f32 / 1024.0)
    }

    pub fn total_gb(&self) -> Option<f32> {
        self.total_mb.map(|mb| mb as f32 / 1024.0)
    }
}

impl GpuMetrics {
    pub fn vram_used_gb(&self) -> Option<f32> {
        self.vram_used_mb.map(|mb| mb as f32 / 1024.0)
    }

    pub fn vram_total_gb(&self) -> Option<f32> {
        self.vram_total_mb.map(|mb| mb as f32 / 1024.0)
    }

    #[cfg(test)]
    pub fn vram_pct(&self) -> Option<f32> {
        match (self.vram_used_mb, self.vram_total_mb) {
            (Some(used), Some(total)) if total > 0 => Some((used as f32 / total as f32) * 100.0),
            _ => None,
        }
    }
}

/// Source of hardware snapshots (mock in Stage 2, real collectors in Stage 3+).
pub trait TelemetrySource {
    fn sample(&mut self) -> HardwareSnapshot;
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
        assert_eq!(snapshot.gpu.vram_pct(), None);
    }

    #[test]
    fn memory_and_vram_conversions_work() {
        let gpu = GpuMetrics {
            vram_used_mb: Some(4096),
            vram_total_mb: Some(8192),
            ..Default::default()
        };
        assert_eq!(gpu.vram_used_gb(), Some(4.0));
        assert_eq!(gpu.vram_total_gb(), Some(8.0));
        assert_eq!(gpu.vram_pct(), Some(50.0));
    }
}
