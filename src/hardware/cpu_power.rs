//! CPU package power from the Windows Energy Meter performance counters.
//!
//! Windows publishes the CPU's built-in energy counters (Intel RAPL) through the
//! Energy Metering Interface as the `Energy Meter` counter set. Reading them needs
//! no driver and no admin rights. Units, verified against the `Power` counter:
//! `Energy` is cumulative picowatt-hours and `Time` is milliseconds.
//!
//! Power is reported as the average over each poll interval (energy delta divided
//! by time delta), matching how CPU utilization is averaged.

use windows::Win32::System::Performance::{
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PDH_RAW_COUNTER, PDH_RAW_COUNTER_ITEM_W,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetRawCounterArrayW,
    PdhGetRawCounterValue, PdhOpenQueryW,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::cpu::CpuSupplementalProvider;

/// Joules per picowatt-hour.
const JOULES_PER_PWH: f64 = 3.6e-9;
/// Readings above this are treated as counter glitches, not real package power.
const MAX_PLAUSIBLE_WATTS: f64 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct EnergySample {
    energy_pwh: i64,
    time_ms: i64,
}

/// Average power in watts between two cumulative energy samples.
/// `None` if time did not advance or a counter went backwards (reset or wrap).
fn average_power_watts(prev: EnergySample, curr: EnergySample) -> Option<f32> {
    let energy = curr.energy_pwh.checked_sub(prev.energy_pwh)?;
    let elapsed_ms = curr.time_ms.checked_sub(prev.time_ms)?;
    if energy < 0 || elapsed_ms <= 0 {
        return None;
    }
    let watts = energy as f64 * JOULES_PER_PWH / (elapsed_ms as f64 / 1000.0);
    (watts.is_finite() && watts < MAX_PLAUSIBLE_WATTS).then_some(watts as f32)
}

/// Picks the CPU package instance (e.g. `rapl_package0_pkg`) from the Energy Meter
/// instances. Other instances are sub-domains (`_pp0` cores, `_pp1` graphics,
/// `_dram`) or the `_total` aggregate. The first package wins on multi-socket systems.
fn pick_package_instance(names: &[String]) -> Option<&str> {
    names
        .iter()
        .map(String::as_str)
        .find(|n| n.to_ascii_lowercase().ends_with("_pkg"))
}

/// CPU package power provider backed by the Energy Meter counters.
pub struct EnergyMeterPowerProvider {
    query: PDH_HQUERY,
    energy: PDH_HCOUNTER,
    time: PDH_HCOUNTER,
    prev: Option<EnergySample>,
}

// PDH handles are owned exclusively by this provider and never used concurrently.
unsafe impl Send for EnergyMeterPowerProvider {}

impl EnergyMeterPowerProvider {
    /// Returns `None` when the system exposes no CPU package energy counter.
    pub fn try_new() -> Option<Self> {
        let instance = find_package_instance()?;
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 || query.is_invalid() {
                return None;
            }

            let energy_path = HSTRING::from(format!("\\Energy Meter({instance})\\Energy"));
            let time_path = HSTRING::from(format!("\\Energy Meter({instance})\\Time"));
            let mut energy = PDH_HCOUNTER::default();
            let mut time = PDH_HCOUNTER::default();
            if PdhAddEnglishCounterW(query, &energy_path, 0, &mut energy) != 0
                || PdhAddEnglishCounterW(query, &time_path, 0, &mut time) != 0
            {
                let _ = PdhCloseQuery(query);
                return None;
            }

            let mut provider = Self {
                query,
                energy,
                time,
                prev: None,
            };
            provider.prev = provider.read();
            provider.prev.is_some().then_some(provider)
        }
    }

    fn read(&self) -> Option<EnergySample> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            Some(EnergySample {
                energy_pwh: read_raw(self.energy)?,
                time_ms: read_raw(self.time)?,
            })
        }
    }
}

impl CpuSupplementalProvider for EnergyMeterPowerProvider {
    fn sample(&mut self) -> (Option<f32>, Option<f32>) {
        let curr = self.read();
        let power = match (self.prev, curr) {
            (Some(prev), Some(curr)) => average_power_watts(prev, curr),
            _ => None,
        };
        if curr.is_some() {
            self.prev = curr;
        }
        (None, power)
    }

    fn reset_baseline(&mut self) {
        self.prev = self.read();
    }
}

impl Drop for EnergyMeterPowerProvider {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

/// Reads a counter's raw first value, rejecting samples PDH marks invalid.
unsafe fn read_raw(counter: PDH_HCOUNTER) -> Option<i64> {
    // PDH_CSTATUS_VALID_DATA (0) and PDH_CSTATUS_NEW_DATA (1) are the only valid states.
    const MAX_VALID_CSTATUS: u32 = 1;
    let mut raw = PDH_RAW_COUNTER::default();
    unsafe {
        if PdhGetRawCounterValue(counter, None, &mut raw) != 0 || raw.CStatus > MAX_VALID_CSTATUS {
            return None;
        }
    }
    Some(raw.FirstValue)
}

/// Lists Energy Meter instances through an English wildcard counter (works on
/// localized Windows) and returns the CPU package instance name.
fn find_package_instance() -> Option<String> {
    unsafe {
        let mut query = PDH_HQUERY::default();
        if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 || query.is_invalid() {
            return None;
        }
        let names = list_instances(query);
        let _ = PdhCloseQuery(query);
        pick_package_instance(&names?).map(str::to_owned)
    }
}

unsafe fn list_instances(query: PDH_HQUERY) -> Option<Vec<String>> {
    unsafe {
        let mut counter = PDH_HCOUNTER::default();
        if PdhAddEnglishCounterW(query, w!("\\Energy Meter(*)\\Energy"), 0, &mut counter) != 0
            || PdhCollectQueryData(query) != 0
        {
            return None;
        }

        let mut size_bytes = 0u32;
        let mut count = 0u32;
        if PdhGetRawCounterArrayW(counter, &mut size_bytes, &mut count, None) != PDH_MORE_DATA
            || size_bytes == 0
        {
            return None;
        }

        // u64 backing keeps the buffer 8-byte aligned for the i64 fields in each item.
        let mut buf = vec![0u64; (size_bytes as usize).div_ceil(8)];
        let items_ptr = buf.as_mut_ptr().cast::<PDH_RAW_COUNTER_ITEM_W>();
        if PdhGetRawCounterArrayW(counter, &mut size_bytes, &mut count, Some(items_ptr)) != 0 {
            return None;
        }

        let items = std::slice::from_raw_parts(items_ptr, count as usize);
        Some(
            items
                .iter()
                .filter_map(|item| item.szName.to_string().ok())
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(energy_pwh: i64, time_ms: i64) -> EnergySample {
        EnergySample {
            energy_pwh,
            time_ms,
        }
    }

    #[test]
    fn average_power_converts_picowatt_hours_per_millisecond_to_watts() {
        // 5e9 pWh = 18 J, over 1000 ms = 18 W.
        let watts = average_power_watts(sample(0, 0), sample(5_000_000_000, 1000)).unwrap();
        assert!((watts - 18.0).abs() < 0.001, "got {watts}");
    }

    #[test]
    fn average_power_rejects_stalled_or_backwards_counters() {
        assert_eq!(
            average_power_watts(sample(100, 500), sample(200, 500)),
            None
        );
        assert_eq!(
            average_power_watts(sample(200, 500), sample(100, 900)),
            None
        );
        assert_eq!(
            average_power_watts(sample(100, 900), sample(200, 500)),
            None
        );
    }

    #[test]
    fn average_power_rejects_implausible_spikes() {
        // 1e12 pWh = 3600 J in 1 s = 3600 W: a glitch, not a CPU.
        assert_eq!(
            average_power_watts(sample(0, 0), sample(1_000_000_000_000, 1000)),
            None
        );
    }

    #[test]
    fn picks_package_instance_over_subdomains_and_total() {
        let names: Vec<String> = [
            "_total",
            "rapl_package0_dram",
            "rapl_package0_pkg",
            "rapl_package0_pp0",
            "rapl_package0_pp1",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(pick_package_instance(&names), Some("rapl_package0_pkg"));
    }

    #[test]
    fn no_package_instance_means_unavailable() {
        let names: Vec<String> = ["_total", "rapl_package0_dram"].map(String::from).to_vec();
        assert_eq!(pick_package_instance(&names), None);
    }

    /// On machines that expose the counters, the live reading must be plausible.
    #[test]
    fn live_package_power_is_plausible_if_present() {
        if let Some(mut provider) = EnergyMeterPowerProvider::try_new() {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let (temp, power) = provider.sample();
            assert_eq!(temp, None, "Energy Meter never reports temperature");
            let watts = power.expect("package power after an interval");
            assert!(
                (0.5..500.0).contains(&watts),
                "implausible package power {watts} W"
            );
        }
    }
}
