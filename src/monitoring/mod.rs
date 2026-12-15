//! Metric caching and fixed-capacity sparkline history buffers.

use crate::hardware::HardwareSnapshot;

pub const SPARKLINE_CAPACITY: usize = 28;

/// Zero-allocation fixed-capacity circular buffer for sparkline series.
#[derive(Debug, Clone)]
pub struct RingHistory<const N: usize> {
    buf: [f32; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Default for RingHistory<N> {
    fn default() -> Self {
        Self {
            buf: [0.0; N],
            head: 0,
            len: 0,
        }
    }
}

impl<const N: usize> RingHistory<N> {
    pub fn push(&mut self, value: f32) {
        self.buf[self.head] = value.clamp(0.0, 100.0);
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
    }

    /// Copies samples oldest-to-newest into `out` without allocating.
    pub fn write_ordered(&self, out: &mut [f32; N]) -> usize {
        if self.len == 0 {
            return 0;
        }
        let start = if self.len < N { 0 } else { self.head };
        for (i, slot) in out.iter_mut().take(self.len).enumerate() {
            *slot = self.buf[(start + i) % N];
        }
        self.len
    }
}

/// Holds the current hardware snapshot alongside bounded sparkline histories.
#[derive(Debug, Clone, Default)]
pub struct MonitorState {
    pub snapshot: HardwareSnapshot,
    pub cpu_history: RingHistory<SPARKLINE_CAPACITY>,
    pub gpu_history: RingHistory<SPARKLINE_CAPACITY>,
    pub ram_history: RingHistory<SPARKLINE_CAPACITY>,
}

impl MonitorState {
    pub fn update(&mut self, snapshot: HardwareSnapshot) {
        if let Some(cpu) = snapshot.cpu.utilization_pct {
            self.cpu_history.push(cpu);
        }
        if let Some(gpu) = snapshot.gpu.utilization_pct {
            self.gpu_history.push(gpu);
        }
        if let Some(ram) = snapshot.memory.utilization_pct {
            self.ram_history.push(ram);
        }
        self.snapshot = snapshot;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_history_preserves_chronological_order_after_wrap() {
        let mut ring = RingHistory::<4>::default();
        for v in [10.0, 20.0, 30.0, 40.0, 50.0, 60.0] {
            ring.push(v);
        }
        let mut out = [0.0; 4];
        let count = ring.write_ordered(&mut out);
        assert_eq!(count, 4);
        assert_eq!(out, [30.0, 40.0, 50.0, 60.0]);
    }
}
