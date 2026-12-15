//! GPU provider abstraction and auto-selection across vendors.

use super::GpuMetrics;
use super::gpu_amd::AmdOrDxgiGpuProvider;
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

pub fn create_default_gpu_provider() -> Box<dyn GpuProvider> {
    if let Some(nvidia) = NvidiaGpuProvider::try_new() {
        return Box::new(nvidia);
    }
    if let Some(fallback) = AmdOrDxgiGpuProvider::try_new() {
        return Box::new(fallback);
    }
    Box::new(UnavailableGpuProvider)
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
