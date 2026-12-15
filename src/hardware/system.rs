//! Unified real-hardware telemetry source combining CPU, GPU, and RAM collectors.

use super::cpu::CpuCollector;
use super::gpu::{GpuProvider, create_default_gpu_provider};
use super::memory::MemoryCollector;
use super::{HardwareSnapshot, TelemetrySource};

pub struct SystemTelemetrySource {
    cpu: CpuCollector,
    gpu: Box<dyn GpuProvider>,
    memory: MemoryCollector,
}

impl SystemTelemetrySource {
    pub fn new() -> Self {
        Self {
            cpu: CpuCollector::new(),
            gpu: create_default_gpu_provider(),
            memory: MemoryCollector::new(),
        }
    }

    #[allow(dead_code)]
    pub fn with_parts(
        cpu: CpuCollector,
        gpu: Box<dyn GpuProvider>,
        memory: MemoryCollector,
    ) -> Self {
        Self { cpu, gpu, memory }
    }
}

impl Default for SystemTelemetrySource {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetrySource for SystemTelemetrySource {
    fn sample(&mut self) -> HardwareSnapshot {
        HardwareSnapshot {
            cpu: self.cpu.sample(),
            gpu: self.gpu.sample(),
            memory: self.memory.sample(),
        }
    }

    fn reset_baselines(&mut self) {
        self.cpu.reset_baseline();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::gpu::UnavailableGpuProvider;

    #[test]
    fn fault_injected_gpu_failure_preserves_cpu_and_memory_with_none_gpu() {
        let mut source = SystemTelemetrySource::with_parts(
            CpuCollector::new(),
            Box::new(UnavailableGpuProvider),
            MemoryCollector::new(),
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
        let snap = source.sample();
        assert!(snap.cpu.utilization_pct.is_some());
        assert!(snap.memory.total_mb.is_some());
        assert_eq!(snap.gpu.utilization_pct, None);
        assert_eq!(snap.gpu.temperature_c, None);
        assert_eq!(snap.gpu.vram_used_mb, None);
        assert_eq!(snap.gpu.vram_total_mb, None);
        assert_eq!(snap.gpu.clock_mhz, None);
        assert_eq!(snap.gpu.power_watts, None);
    }
}
