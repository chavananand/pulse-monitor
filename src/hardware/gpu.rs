//! GPU provider abstraction and auto-selection across vendors.

use super::GpuMetrics;
use super::gpu_amd::{AmdOrDxgiGpuProvider, VENDOR_NVIDIA, find_adapter_luid};
use super::gpu_engine::GpuEngineCounter;
use super::gpu_nvidia::NvidiaGpuProvider;

pub trait GpuProvider: Send {
    fn sample(&mut self) -> GpuMetrics;
}

#[derive(Debug, Default)]
pub struct UnavailableGpuProvider;

impl GpuProvider for UnavailableGpuProvider {
    fn sample(&mut self) -> GpuMetrics {
        GpuMetrics::default()
    }
}

/// Wraps a vendor provider and replaces its utilization with the Windows GPU Engine
/// counters (Task Manager's source) whenever they produce a value.
struct EngineUtilization {
    inner: Box<dyn GpuProvider>,
    engines: GpuEngineCounter,
}

impl GpuProvider for EngineUtilization {
    fn sample(&mut self) -> GpuMetrics {
        let mut metrics = self.inner.sample();
        if let Some(pct) = self.engines.sample() {
            metrics.utilization_pct = Some(pct);
        }
        metrics
    }
}

pub fn create_default_gpu_provider() -> Box<dyn GpuProvider> {
    let (provider, luid): (Box<dyn GpuProvider>, _) =
        if let Some(nvidia) = NvidiaGpuProvider::try_new() {
            (Box::new(nvidia), find_adapter_luid(VENDOR_NVIDIA))
        } else if let Some(fallback) = AmdOrDxgiGpuProvider::try_new() {
            let luid = fallback.adapter_luid();
            (Box::new(fallback), Some(luid))
        } else {
            return Box::new(UnavailableGpuProvider);
        };

    match luid.and_then(GpuEngineCounter::open) {
        Some(engines) => Box::new(EngineUtilization {
            inner: provider,
            engines,
        }),
        None => provider,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_provider_returns_all_none() {
        let mut p = UnavailableGpuProvider;
        assert_eq!(p.sample(), GpuMetrics::default());
    }
}
