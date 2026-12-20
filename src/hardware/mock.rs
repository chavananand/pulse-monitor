//! Deterministic, smoothly varying mock telemetry source for Stage 2 UI verification.

use super::{CpuMetrics, GpuMetrics, HardwareSnapshot, MemoryMetrics, TelemetrySource};

pub struct MockHardwareSource {
    tick: u64,
}

impl MockHardwareSource {
    pub fn new() -> Self {
        Self { tick: 0 }
    }
}

impl Default for MockHardwareSource {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetrySource for MockHardwareSource {
    fn sample(&mut self) -> HardwareSnapshot {
        let t = self.tick as f32 * 0.38;
        self.tick = self.tick.wrapping_add(1);

        // Smooth multi-harmonic curves so metrics look organic without random spikes.
        let cpu_wave = 0.5 + 0.32 * (t * 0.9).sin() + 0.14 * (t * 2.1).cos();
        let cpu_util = (16.0 + cpu_wave * 48.0).clamp(6.0, 94.0);
        let cpu_temp = 42.0 + cpu_util * 0.36;
        let cpu_clock = (2800.0 + cpu_util * 18.0) as u32;
        let cpu_watts = 18.0 + cpu_util * 0.58;

        let gpu_wave = 0.5 + 0.34 * (t * 0.65 + 1.1).sin() + 0.12 * (t * 1.7).cos();
        let gpu_util = (18.0 + gpu_wave * 62.0).clamp(4.0, 97.0);
        let gpu_temp = 44.0 + gpu_util * 0.34;
        let vram_used_mb = (3100.0 + gpu_wave * 2400.0) as u64;
        let gpu_clock = (1410.0 + gpu_util * 5.2) as u32;
        let gpu_watts = 36.0 + gpu_util * 1.48;

        let ram_wave = 0.5 + 0.15 * (t * 0.3 + 2.0).sin();
        let ram_total_mb = 32_768_u64;
        let ram_used_mb = (13_800.0 + ram_wave * 2_600.0) as u64;
        let ram_util = (ram_used_mb as f32 / ram_total_mb as f32) * 100.0;

        HardwareSnapshot {
            cpu: CpuMetrics {
                name: Some("Intel Core i5-12400F".into()),
                utilization_pct: Some(cpu_util),
                busiest_thread_pct: Some((cpu_util * 1.4).min(100.0)),
                temperature_c: Some(cpu_temp),
                clock_mhz: Some(cpu_clock),
                power_watts: Some(cpu_watts),
            },
            gpu: GpuMetrics {
                name: Some("NVIDIA RTX 3060 Ti".into()),
                utilization_pct: Some(gpu_util),
                temperature_c: Some(gpu_temp),
                vram_used_mb: Some(vram_used_mb),
                vram_total_mb: Some(8192),
                clock_mhz: Some(gpu_clock),
                power_watts: Some(gpu_watts),
            },
            memory: MemoryMetrics {
                utilization_pct: Some(ram_util),
                used_mb: Some(ram_used_mb),
                total_mb: Some(ram_total_mb),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_source_produces_bounded_realistic_metrics() {
        let mut src = MockHardwareSource::new();
        for _ in 0..20 {
            let snap = src.sample();
            let cpu = snap.cpu.utilization_pct.unwrap();
            let gpu = snap.gpu.utilization_pct.unwrap();
            let ram = snap.memory.utilization_pct.unwrap();
            assert!((0.0..=100.0).contains(&cpu));
            assert!((0.0..=100.0).contains(&gpu));
            assert!((0.0..=100.0).contains(&ram));
        }
    }
}
