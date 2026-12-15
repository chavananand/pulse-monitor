//! Physical RAM telemetry via Win32 `GlobalMemoryStatusEx`.

use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use super::MemoryMetrics;

const BYTES_PER_MB: u64 = 1024 * 1024;

#[derive(Debug, Default)]
pub struct MemoryCollector;

impl MemoryCollector {
    pub fn new() -> Self {
        Self
    }

    pub fn sample(&self) -> MemoryMetrics {
        unsafe {
            let mut status = MEMORYSTATUSEX {
                dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            if GlobalMemoryStatusEx(&mut status).is_err() {
                return MemoryMetrics::default();
            }
            metrics_from_bytes(status.ullTotalPhys, status.ullAvailPhys)
        }
    }
}

pub(crate) fn metrics_from_bytes(total_bytes: u64, avail_bytes: u64) -> MemoryMetrics {
    if total_bytes == 0 {
        return MemoryMetrics::default();
    }
    let used_bytes = total_bytes.saturating_sub(avail_bytes);
    let total_mb = total_bytes / BYTES_PER_MB;
    let used_mb = used_bytes / BYTES_PER_MB;
    let utilization_pct =
        ((used_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32;

    MemoryMetrics {
        utilization_pct: Some(utilization_pct),
        used_mb: Some(used_mb),
        total_mb: Some(total_mb),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_collector_returns_real_physical_ram() {
        let collector = MemoryCollector::new();
        let m = collector.sample();
        let total = m.total_mb.expect("Windows should report physical RAM");
        let used = m.used_mb.expect("Windows should report used RAM");
        let pct = m.utilization_pct.expect("Windows should report RAM %");
        assert!(total > 0);
        assert!(used <= total);
        assert!((0.0..=100.0).contains(&pct));
    }

    #[test]
    fn metrics_from_zero_total_returns_none() {
        let m = metrics_from_bytes(0, 0);
        assert_eq!(m, MemoryMetrics::default());
    }

    #[test]
    fn metrics_from_bytes_calculates_used_total_and_pct() {
        let gib = 1024 * 1024 * 1024;
        let m = metrics_from_bytes(32 * gib, 18 * gib);
        assert_eq!(m.total_mb, Some(32 * 1024));
        assert_eq!(m.used_mb, Some(14 * 1024));
        let pct = m.utilization_pct.unwrap();
        assert!((pct - 43.75).abs() < 0.01);
    }
}
