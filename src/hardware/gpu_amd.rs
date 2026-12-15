//! Modular AMD / generic DXGI fallback GPU provider.
//!
//! Enumerates DXGI hardware adapters to expose adapter name and dedicated VRAM total
//! without fake sensor values when vendor-specific telemetry (ADLX) is not yet enabled.

use std::sync::Arc;

use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};

use super::GpuMetrics;
use super::gpu::GpuProvider;

const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_NVIDIA: u32 = 0x10DE;
const BYTES_PER_MB: u64 = 1024 * 1024;

pub struct AmdOrDxgiGpuProvider {
    name: Option<Arc<str>>,
    vram_total_mb: Option<u64>,
    luid: LUID,
}

impl AmdOrDxgiGpuProvider {
    /// Detects the primary AMD (or non-software DXGI) hardware adapter if available.
    pub fn try_new() -> Option<Self> {
        let mut adapters = enumerate_hardware_adapters();
        let index = adapters
            .iter()
            .position(|a| a.vendor_id == VENDOR_AMD)
            .unwrap_or(0);
        if adapters.is_empty() {
            return None;
        }
        let chosen = adapters.swap_remove(index);

        Some(Self {
            name: Some(chosen.name.into()),
            vram_total_mb: (chosen.dedicated_vram_mb > 0).then_some(chosen.dedicated_vram_mb),
            luid: chosen.luid,
        })
    }

    /// The DXGI adapter this provider reports on.
    pub fn adapter_luid(&self) -> LUID {
        self.luid
    }
}

/// LUID of the first hardware adapter from `vendor_id` (e.g. [`VENDOR_NVIDIA`]).
pub fn find_adapter_luid(vendor_id: u32) -> Option<LUID> {
    enumerate_hardware_adapters()
        .into_iter()
        .find(|a| a.vendor_id == vendor_id)
        .map(|a| a.luid)
}

impl GpuProvider for AmdOrDxgiGpuProvider {
    fn sample(&mut self) -> GpuMetrics {
        GpuMetrics {
            name: self.name.clone(),
            vram_total_mb: self.vram_total_mb,
            ..Default::default()
        }
    }
}

struct DxgiAdapterInfo {
    vendor_id: u32,
    luid: LUID,
    name: String,
    dedicated_vram_mb: u64,
}

fn enumerate_hardware_adapters() -> Vec<DxgiAdapterInfo> {
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut idx = 0;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            if let Some(info) = parse_adapter_desc(&desc) {
                out.push(info);
            }
        }
        out
    }
}

fn parse_adapter_desc(desc: &DXGI_ADAPTER_DESC1) -> Option<DxgiAdapterInfo> {
    let len = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    let name = String::from_utf16_lossy(&desc.Description[..len])
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    Some(DxgiAdapterInfo {
        vendor_id: desc.VendorId,
        luid: desc.AdapterLuid,
        name,
        dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) / BYTES_PER_MB,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amd_dxgi_fallback_never_fabricates_unsupported_metrics() {
        if let Some(mut provider) = AmdOrDxgiGpuProvider::try_new() {
            let m = provider.sample();
            assert!(m.name.is_some());
            assert_eq!(m.utilization_pct, None);
            assert_eq!(m.temperature_c, None);
            assert_eq!(m.vram_used_mb, None);
            assert_eq!(m.clock_mhz, None);
            assert_eq!(m.power_watts, None);
        }
    }
}
