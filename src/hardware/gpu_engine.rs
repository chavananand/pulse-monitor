//! GPU utilization from the Windows `GPU Engine` performance counters, the same source
//! Task Manager uses. Works for any WDDM GPU (NVIDIA, AMD, Intel).
//!
//! Task Manager's GPU % for an adapter is the busiest engine (3D, copy, video decode, ...)
//! where each engine's load is summed over all processes, averaged over the sample
//! interval. NVML's "utilization" instead reports whether any kernel ran during a short
//! window, which at idle clocks turns tiny bursts into large spikes that Task Manager
//! never shows.

use windows::Win32::Foundation::LUID;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};
use windows::core::{PCWSTR, w};

/// Engines tracked per physical adapter node. Real adapters expose well under this.
const MAX_ENGINES: usize = 64;
/// Physical nodes tracked per adapter (linked multi-GPU); almost always 1.
const MAX_PHYS: usize = 4;

/// Instance-name fragment identifying an adapter, as it appears in counter instance
/// names: `luid_0x<high>_0x<low>` in lowercase hex.
pub fn luid_tag(luid: LUID) -> String {
    format!("luid_0x{:08x}_0x{:08x}", luid.HighPart as u32, luid.LowPart)
}

/// Task Manager style utilization for one adapter from `(instance name, percent)` pairs.
///
/// Instance names look like
/// `pid_11524_luid_0x00000000_0x00018299_phys_0_eng_0_engtype_3d`. Load is summed per
/// engine across processes, and the busiest engine wins. `None` if no instance belongs
/// to the adapter.
fn adapter_utilization<'a>(
    items: impl IntoIterator<Item = (&'a str, f64)>,
    luid_tag: &str,
) -> Option<f32> {
    let mut sums = [0.0f64; MAX_PHYS * MAX_ENGINES];
    let mut seen = false;
    for (name, value) in items {
        let Some(rest) = after_tag(name, luid_tag) else {
            continue;
        };
        let Some((phys, eng)) = parse_engine(rest) else {
            continue;
        };
        if phys < MAX_PHYS && eng < MAX_ENGINES && value.is_finite() {
            sums[phys * MAX_ENGINES + eng] += value.max(0.0);
            seen = true;
        }
    }
    seen.then(|| sums.iter().copied().fold(0.0, f64::max).clamp(0.0, 100.0) as f32)
}

/// The part of `name` after `tag`, matching case-insensitively.
fn after_tag<'a>(name: &'a str, tag: &str) -> Option<&'a str> {
    let pos = name
        .as_bytes()
        .windows(tag.len())
        .position(|w| w.eq_ignore_ascii_case(tag.as_bytes()))?;
    Some(&name[pos + tag.len()..])
}

/// Parses `_phys_<p>_eng_<e>_engtype_...` into `(p, e)`.
fn parse_engine(rest: &str) -> Option<(usize, usize)> {
    let rest = rest.strip_prefix("_phys_")?;
    let (phys, rest) = rest.split_once('_')?;
    let rest = rest.strip_prefix("eng_")?;
    let (eng, _) = rest.split_once('_')?;
    Some((phys.parse().ok()?, eng.parse().ok()?))
}

/// Open PDH query over all GPU engine instances for one adapter.
pub struct GpuEngineCounter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    luid_tag: String,
    /// Reused item buffer; u64 backing keeps it 8-byte aligned for the f64 values.
    buf: Vec<u64>,
    names: String,
}

// PDH handles are owned exclusively by this counter and never used concurrently.
unsafe impl Send for GpuEngineCounter {}

impl GpuEngineCounter {
    /// `None` if the counters are unavailable.
    pub fn open(adapter: LUID) -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 || query.is_invalid() {
                return None;
            }
            let mut counter = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(
                query,
                w!("\\GPU Engine(*)\\Utilization Percentage"),
                0,
                &mut counter,
            ) != 0
            {
                let _ = PdhCloseQuery(query);
                return None;
            }
            // Rate counter: the first collection only sets the baseline.
            let _ = PdhCollectQueryData(query);
            Some(Self {
                query,
                counter,
                luid_tag: luid_tag(adapter),
                buf: Vec::new(),
                names: String::new(),
            })
        }
    }

    /// Utilization since the previous call, Task Manager style. `None` until two
    /// collections exist, or if the adapter has no engine instances.
    pub fn sample(&mut self) -> Option<f32> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut size_bytes = 0u32;
            let mut count = 0u32;
            if PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size_bytes,
                &mut count,
                None,
            ) != PDH_MORE_DATA
                || size_bytes == 0
            {
                return None;
            }
            let needed = (size_bytes as usize).div_ceil(8);
            if self.buf.len() < needed {
                self.buf.resize(needed, 0);
            }
            let items_ptr = self.buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size_bytes,
                &mut count,
                Some(items_ptr),
            ) != 0
            {
                return None;
            }
            let items = std::slice::from_raw_parts(items_ptr, count as usize);

            // Decode names into one reused String, recording (start, end, value) spans.
            // PDH_CSTATUS_VALID_DATA (0) and PDH_CSTATUS_NEW_DATA (1) are valid; instances
            // that appeared since the last collection have no rate yet and are skipped.
            self.names.clear();
            let mut spans = Vec::with_capacity(items.len());
            for item in items {
                if item.FmtValue.CStatus > 1 || item.szName.is_null() {
                    continue;
                }
                let start = self.names.len();
                let wide = item.szName.as_wide();
                self.names.extend(
                    char::decode_utf16(wide.iter().copied())
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
                );
                spans.push((start, self.names.len(), item.FmtValue.Anonymous.doubleValue));
            }
            let names = &self.names;
            adapter_utilization(
                spans.iter().map(|&(s, e, v)| (&names[s..e], v)),
                &self.luid_tag,
            )
        }
    }
}

impl Drop for GpuEngineCounter {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NV: &str = "luid_0x00000000_0x00018299";

    #[test]
    fn luid_tag_matches_counter_instance_format() {
        let luid = LUID {
            LowPart: 0x0001_8299,
            HighPart: 0,
        };
        assert_eq!(luid_tag(luid), NV);
    }

    #[test]
    fn sums_processes_per_engine_and_takes_busiest_engine() {
        let items = [
            // 3D engine: two processes, 1.0 + 0.6 = 1.6
            (
                "pid_11524_luid_0x00000000_0x00018299_phys_0_eng_0_engtype_3d",
                1.0,
            ),
            (
                "pid_2200_luid_0x00000000_0x00018299_phys_0_eng_0_engtype_3d",
                0.6,
            ),
            // Copy engine: 0.4
            (
                "pid_11524_luid_0x00000000_0x00018299_phys_0_eng_10_engtype_copy",
                0.4,
            ),
            // Another adapter: ignored even though it is busier.
            (
                "pid_11524_luid_0x00000000_0x0001ac39_phys_0_eng_0_engtype_3d",
                90.0,
            ),
        ];
        let got = adapter_utilization(items, NV).unwrap();
        assert!((got - 1.6).abs() < 1e-4, "got {got}");
    }

    #[test]
    fn matches_adapter_case_insensitively_and_caps_at_100() {
        let items = [
            (
                "pid_1_LUID_0X00000000_0X00018299_phys_0_eng_0_engtype_3D",
                70.0,
            ),
            (
                "pid_2_luid_0x00000000_0x00018299_phys_0_eng_0_engtype_3d",
                60.0,
            ),
        ];
        assert_eq!(adapter_utilization(items, NV), Some(100.0));
    }

    #[test]
    fn no_instances_for_adapter_is_unavailable() {
        let items = [(
            "pid_1_luid_0x00000000_0x0001ac39_phys_0_eng_0_engtype_3d",
            5.0,
        )];
        assert_eq!(adapter_utilization(items, NV), None);
        assert_eq!(adapter_utilization([("garbage", 1.0)], NV), None);
    }

    #[test]
    fn idle_adapter_reports_zero_not_none() {
        let items = [(
            "pid_1_luid_0x00000000_0x00018299_phys_0_eng_3_engtype_videodecode",
            0.0,
        )];
        assert_eq!(adapter_utilization(items, NV), Some(0.0));
    }

    /// Cost check, run manually: `cargo test --release engine_sample_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn engine_sample_cost() {
        let luid =
            crate::hardware::gpu_amd::find_adapter_luid(crate::hardware::gpu_amd::VENDOR_NVIDIA)
                .expect("NVIDIA adapter");
        let mut counter = GpuEngineCounter::open(luid).expect("counter");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut times = Vec::new();
        for _ in 0..10 {
            let start = std::time::Instant::now();
            let v = counter.sample();
            times.push(start.elapsed().as_secs_f64() * 1000.0);
            assert!(v.is_some());
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        times.sort_by(f64::total_cmp);
        println!("sample() ms: median={:.2} max={:.2}", times[5], times[9]);
    }
}
