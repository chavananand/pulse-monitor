//! NVIDIA GPU monitoring via dynamic NVML loading (`nvml-wrapper`).

use std::sync::Arc;

use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};

use super::GpuMetrics;
use super::gpu::GpuProvider;

const BYTES_PER_MB: u64 = 1024 * 1024;

pub struct NvidiaGpuProvider {
    nvml: Nvml,
    device_index: u32,
    cached_name: Option<Arc<str>>,
}

impl NvidiaGpuProvider {
    /// Attempts to dynamically load `nvml.dll` from standard NVIDIA/system locations.
    pub fn try_new() -> Option<Self> {
        let nvml = Nvml::init()
            .or_else(|_| {
                let program_files = std::env::var_os("ProgramW6432")
                    .or_else(|| std::env::var_os("ProgramFiles"))
                    .unwrap_or_default();
                let mut candidate = std::path::PathBuf::from(program_files);
                candidate.push("NVIDIA Corporation");
                candidate.push("NVSMI");
                candidate.push("nvml.dll");
                Nvml::builder().lib_path(candidate.as_os_str()).init()
            })
            .ok()?;

        Self::from_nvml(nvml)
    }

    /// Loads NVML from an explicit library path (useful for testing missing-DLL handling).
    #[cfg(test)]
    pub fn try_from_lib_path(
        path: &std::ffi::OsStr,
    ) -> Result<Self, nvml_wrapper::error::NvmlError> {
        let nvml = Nvml::builder().lib_path(path).init()?;
        Self::from_nvml(nvml).ok_or(nvml_wrapper::error::NvmlError::NotFound)
    }

    fn from_nvml(nvml: Nvml) -> Option<Self> {
        let count = nvml.device_count().ok()?;
        if count == 0 {
            return None;
        }
        let device_index = 0;
        let cached_name = nvml
            .device_by_index(device_index)
            .ok()
            .and_then(|d| d.name().ok())
            .map(|n| Arc::from(normalize_gpu_name(&n)));

        Some(Self {
            nvml,
            device_index,
            cached_name,
        })
    }
}

impl GpuProvider for NvidiaGpuProvider {
    fn sample(&mut self) -> GpuMetrics {
        let Ok(device) = self.nvml.device_by_index(self.device_index) else {
            return GpuMetrics {
                name: self.cached_name.clone(),
                ..Default::default()
            };
        };

        let utilization_pct = device
            .utilization_rates()
            .ok()
            .map(|u| (u.gpu as f32).clamp(0.0, 100.0));

        let temperature_c = device
            .temperature(TemperatureSensor::Gpu)
            .ok()
            .map(|t| t as f32);

        let (vram_used_mb, vram_total_mb) = match device.memory_info() {
            Ok(mem) => (
                Some(mem.used / BYTES_PER_MB),
                Some(mem.total / BYTES_PER_MB),
            ),
            Err(_) => (None, None),
        };

        let clock_mhz = device.clock_info(Clock::Graphics).ok();
        let power_watts = device.power_usage().ok().map(|mw| mw as f32 / 1000.0);

        GpuMetrics {
            name: self.cached_name.clone(),
            utilization_pct,
            temperature_c,
            vram_used_mb,
            vram_total_mb,
            clock_mhz,
            power_watts,
        }
    }
}

fn normalize_gpu_name(raw: &str) -> String {
    raw.replace("GeForce ", "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_nvml_library_fails_gracefully_without_panic() {
        let err = NvidiaGpuProvider::try_from_lib_path(std::ffi::OsStr::new(
            "nonexistent_nvml_12345.dll",
        ));
        assert!(err.is_err());
    }

    #[test]
    fn gpu_name_normalization_keeps_model_concise() {
        assert_eq!(
            normalize_gpu_name("NVIDIA GeForce RTX 3060 Ti"),
            "NVIDIA RTX 3060 Ti"
        );
    }

    #[test]
    fn nvidia_provider_reads_live_rtx_3060_ti_if_present() {
        if let Some(mut provider) = NvidiaGpuProvider::try_new() {
            let m = provider.sample();
            assert!(m.name.is_some());
            assert!(m.utilization_pct.is_some());
            assert!(m.temperature_c.is_some());
            assert!(m.vram_total_mb.unwrap_or(0) > 0);
            assert!(m.clock_mhz.is_some());
            assert!(m.power_watts.is_some());
        }
    }
}
