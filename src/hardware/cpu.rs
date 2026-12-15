//! CPU telemetry collector:
//! - Model name via Registry (`ProcessorNameString`)
//! - Overall utilization via PDH `% Processor Utility` (what Task Manager shows), with a
//!   `GetSystemTimes` differential as fallback
//! - Active boost clock via reused PDH `\Processor Information(_Total)\% Processor Performance`
//! - Package power via the Windows Energy Meter counters when available (`cpu_power`)
//! - Optional temperature hook (returns `None` in pure driverless user-mode)

use std::sync::Arc;

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::Win32::System::Power::{
    CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{PCWSTR, w};

use super::CpuMetrics;
use super::cpu_power::EnergyMeterPowerProvider;

/// Optional supplemental provider for CPU temperature and package power (e.g., future PawnIO).
pub trait CpuSupplementalProvider: Send {
    /// Returns `(temperature_c, power_watts)`.
    fn sample(&mut self) -> (Option<f32>, Option<f32>);

    /// Discards differential baselines after a pause, like the CPU time counters.
    fn reset_baseline(&mut self) {}
}

#[derive(Debug, Default)]
pub struct UnavailableSupplementalProvider;

impl CpuSupplementalProvider for UnavailableSupplementalProvider {
    fn sample(&mut self) -> (Option<f32>, Option<f32>) {
        (None, None)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct CpuTimesSnapshot {
    idle: u64,
    kernel: u64,
    user: u64,
}

impl CpuTimesSnapshot {
    fn capture() -> Option<Self> {
        unsafe {
            let mut idle = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
            Some(Self {
                idle: filetime_to_u64(idle),
                kernel: filetime_to_u64(kernel),
                user: filetime_to_u64(user),
            })
        }
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Computes utilization percentage from two `GetSystemTimes` snapshots.
/// Note: on Windows, `kernel` includes `idle`.
fn compute_utilization(prev: CpuTimesSnapshot, curr: CpuTimesSnapshot) -> Option<f32> {
    let idle_delta = curr.idle.checked_sub(prev.idle)?;
    let kernel_delta = curr.kernel.checked_sub(prev.kernel)?;
    let user_delta = curr.user.checked_sub(prev.user)?;

    let total = kernel_delta.saturating_add(user_delta);
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(idle_delta);
    Some(((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32)
}

/// Readings from one PDH collection.
#[derive(Debug, Default, Clone, Copy)]
struct PdhCpuSample {
    /// `% Processor Performance`: current speed as a percentage of base clock.
    performance_pct: Option<f64>,
    /// `% Processor Utility`: Task Manager's CPU %, busy time scaled by clock speed.
    utility_pct: Option<f64>,
}

struct PdhPerformanceCounter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    /// Optional: older Windows builds lack `% Processor Utility`.
    utility: Option<PDH_HCOUNTER>,
    primed: bool,
}

// PDH handles are owned exclusively by `CpuCollector` and never shared concurrently.
unsafe impl Send for PdhPerformanceCounter {}

impl PdhPerformanceCounter {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 || query.is_invalid() {
                return None;
            }

            let mut counter = PDH_HCOUNTER::default();
            let status = PdhAddEnglishCounterW(
                query,
                w!("\\Processor Information(_Total)\\% Processor Performance"),
                0,
                &mut counter,
            );
            if status != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }

            let mut utility = PDH_HCOUNTER::default();
            let utility = (PdhAddEnglishCounterW(
                query,
                w!("\\Processor Information(_Total)\\% Processor Utility"),
                0,
                &mut utility,
            ) == 0)
                .then_some(utility);

            let primed = PdhCollectQueryData(query) == 0;
            Some(Self {
                query,
                counter,
                utility,
                primed,
            })
        }
    }

    fn reprime(&mut self) {
        unsafe {
            self.primed = PdhCollectQueryData(self.query) == 0;
        }
    }

    /// Collects once and reads both counters (rate counters: the first collection after
    /// open or reprime only sets the baseline).
    fn sample(&mut self) -> PdhCpuSample {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return PdhCpuSample::default();
            }
            if !self.primed {
                self.primed = true;
                return PdhCpuSample::default();
            }
            PdhCpuSample {
                performance_pct: read_double(self.counter).filter(|pct| *pct > 0.0),
                utility_pct: self.utility.and_then(|c| read_double(c)),
            }
        }
    }
}

/// Formatted value of a counter; PDH caps percentages at 100 by default.
unsafe fn read_double(counter: PDH_HCOUNTER) -> Option<f64> {
    let mut val = PDH_FMT_COUNTERVALUE::default();
    let status = unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut val) };
    if status != 0 {
        return None;
    }
    let value = unsafe { val.Anonymous.doubleValue };
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// CPU % shown in the widget: Task Manager's utility when available, else busy time.
fn pick_utilization(utility_pct: Option<f64>, busy_time_pct: Option<f32>) -> Option<f32> {
    utility_pct
        .map(|pct| pct.clamp(0.0, 100.0) as f32)
        .or(busy_time_pct)
}

impl Drop for PdhPerformanceCounter {
    fn drop(&mut self) {
        unsafe {
            if !self.query.is_invalid() {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

pub struct CpuCollector {
    name: Option<Arc<str>>,
    base_mhz: Option<u32>,
    prev_times: Option<CpuTimesSnapshot>,
    pdh_perf: Option<PdhPerformanceCounter>,
    supplemental: Box<dyn CpuSupplementalProvider>,
}

impl CpuCollector {
    pub fn new() -> Self {
        let supplemental: Box<dyn CpuSupplementalProvider> =
            match EnergyMeterPowerProvider::try_new() {
                Some(power) => Box::new(power),
                None => Box::new(UnavailableSupplementalProvider),
            };
        Self::with_supplemental(supplemental)
    }

    pub fn with_supplemental(supplemental: Box<dyn CpuSupplementalProvider>) -> Self {
        let (name, reg_mhz) = read_cpu_registry_info();
        let base_mhz = read_base_mhz_power_info().or(reg_mhz);
        let prev_times = CpuTimesSnapshot::capture();
        let pdh_perf = PdhPerformanceCounter::open();

        Self {
            name: name.map(Arc::from),
            base_mhz,
            prev_times,
            pdh_perf,
            supplemental,
        }
    }

    pub fn reset_baseline(&mut self) {
        self.prev_times = CpuTimesSnapshot::capture();
        if let Some(pdh) = self.pdh_perf.as_mut() {
            pdh.reprime();
        }
        self.supplemental.reset_baseline();
    }

    pub fn sample(&mut self) -> CpuMetrics {
        let busy_time_pct = match (self.prev_times, CpuTimesSnapshot::capture()) {
            (Some(prev), Some(curr)) => {
                let util = compute_utilization(prev, curr);
                if util.is_some() {
                    self.prev_times = Some(curr);
                }
                util
            }
            (None, Some(curr)) => {
                self.prev_times = Some(curr);
                None
            }
            _ => None,
        };

        let pdh = self
            .pdh_perf
            .as_mut()
            .map(PdhPerformanceCounter::sample)
            .unwrap_or_default();
        let utilization_pct = pick_utilization(pdh.utility_pct, busy_time_pct);
        let clock_mhz = match (self.base_mhz, pdh.performance_pct) {
            (Some(base), Some(pct)) => Some((base as f64 * (pct / 100.0)).round() as u32),
            _ => None,
        };

        let (temperature_c, power_watts) = self.supplemental.sample();

        CpuMetrics {
            name: self.name.clone(),
            utilization_pct,
            temperature_c,
            clock_mhz,
            power_watts,
        }
    }
}

impl Default for CpuCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn read_base_mhz_power_info() -> Option<u32> {
    unsafe {
        let mut sys_info = SYSTEM_INFO::default();
        GetSystemInfo(&mut sys_info);
        let count = sys_info.dwNumberOfProcessors.max(1) as usize;
        let mut buf = vec![PROCESSOR_POWER_INFORMATION::default(); count];
        let status = CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            (std::mem::size_of::<PROCESSOR_POWER_INFORMATION>() * count) as u32,
        );
        if status.0 == 0 && buf[0].MaxMhz > 0 {
            Some(buf[0].MaxMhz)
        } else {
            None
        }
    }
}

fn read_cpu_registry_info() -> (Option<String>, Option<u32>) {
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"),
            Some(0),
            KEY_READ,
            &mut hkey,
        );
        if status.is_err() {
            return (None, None);
        }

        let name =
            query_reg_string(hkey, w!("ProcessorNameString")).map(|s| normalize_cpu_name(&s));
        let mhz = query_reg_dword(hkey, w!("~MHz"));
        let _ = RegCloseKey(hkey);
        (name, mhz)
    }
}

unsafe fn query_reg_string(hkey: HKEY, value_name: PCWSTR) -> Option<String> {
    unsafe {
        let mut reg_type = REG_SZ;
        let mut size: u32 = 0;
        if RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut reg_type),
            None,
            Some(&mut size),
        )
        .is_err()
            || size < 2
        {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        if RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .is_err()
        {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

unsafe fn query_reg_dword(hkey: HKEY, value_name: PCWSTR) -> Option<u32> {
    unsafe {
        let mut reg_type = REG_DWORD;
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        if RegQueryValueExW(
            hkey,
            value_name,
            None,
            Some(&mut reg_type),
            Some((&raw mut val).cast()),
            Some(&mut size),
        )
        .is_ok()
            && val > 0
        {
            Some(val)
        } else {
            None
        }
    }
}

fn normalize_cpu_name(raw: &str) -> String {
    let words: Vec<&str> = raw.split_whitespace().collect();
    // Strip leading "<N>th Gen" / "<N>st Gen" marketing prefix generically if present.
    let slice = match words.as_slice() {
        [ord, gen_word, rest @ ..]
            if gen_word.eq_ignore_ascii_case("Gen")
                && ord.chars().next().is_some_and(|c| c.is_ascii_digit()) =>
        {
            rest
        }
        _ => &words,
    };

    let mut out = String::with_capacity(raw.len());
    for word in slice {
        let cleaned = word
            .replace("(R)", "")
            .replace("(TM)", "")
            .replace("(tm)", "");
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(trimmed);
    }
    if out.is_empty() {
        raw.trim().to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utilization_computes_accurate_busy_ratio() {
        let prev = CpuTimesSnapshot {
            idle: 1000,
            kernel: 1500,
            user: 500,
        };
        let curr = CpuTimesSnapshot {
            idle: 1600,
            kernel: 2300,
            user: 700,
        };
        // kernel_delta = 800, user_delta = 200 -> total = 1000; idle_delta = 600 -> busy = 400 (40%)
        let util = compute_utilization(prev, curr).unwrap();
        assert!((util - 40.0).abs() < 0.01);
    }

    #[test]
    fn zero_delta_returns_none_not_zero() {
        let snap = CpuTimesSnapshot {
            idle: 100,
            kernel: 200,
            user: 300,
        };
        assert_eq!(compute_utilization(snap, snap), None);
    }

    #[test]
    fn cpu_name_normalization_strips_trademark_clutter() {
        assert_eq!(
            normalize_cpu_name("12th Gen Intel(R) Core(TM) i5-12400F   "),
            "Intel Core i5-12400F"
        );
        assert_eq!(
            normalize_cpu_name("AMD Ryzen 7 7800X3D 8-Core Processor"),
            "AMD Ryzen 7 7800X3D 8-Core Processor"
        );
    }

    #[test]
    fn cpu_collector_samples_real_utilization_and_clock() {
        let mut collector = CpuCollector::new();
        std::thread::sleep(std::time::Duration::from_millis(250));
        let m = collector.sample();
        assert!(m.name.is_some(), "CPU name should be detected");
        assert!(
            m.utilization_pct.is_some(),
            "CPU utilization should be reported after interval"
        );
        assert!(
            m.clock_mhz.is_some(),
            "CPU clock should be reported via PDH"
        );
        assert_eq!(m.temperature_c, None);
        if let Some(watts) = m.power_watts {
            assert!(
                (0.5..500.0).contains(&watts),
                "implausible package power {watts} W"
            );
        }
    }

    struct PartialSupplemental;
    impl CpuSupplementalProvider for PartialSupplemental {
        fn sample(&mut self) -> (Option<f32>, Option<f32>) {
            (Some(58.5), None)
        }
    }

    #[test]
    fn supplemental_provider_partial_metrics_keep_unavailable_as_none() {
        let mut collector = CpuCollector::with_supplemental(Box::new(PartialSupplemental));
        std::thread::sleep(std::time::Duration::from_millis(120));
        let m = collector.sample();
        assert_eq!(m.temperature_c, Some(58.5));
        assert_eq!(m.power_watts, None);
    }

    #[test]
    fn utilization_prefers_task_manager_utility_and_caps_it() {
        assert_eq!(pick_utilization(Some(28.2), Some(16.5)), Some(28.2));
        assert_eq!(pick_utilization(Some(131.0), Some(90.0)), Some(100.0));
        assert_eq!(
            pick_utilization(Some(0.0), Some(3.0)),
            Some(0.0),
            "0% is a real reading"
        );
        assert_eq!(
            pick_utilization(None, Some(16.5)),
            Some(16.5),
            "fallback to busy time"
        );
        assert_eq!(pick_utilization(None, None), None);
    }
}
