//! Dedicated background hardware polling thread with pause/resume and clean shutdown.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::hardware::TelemetrySource;
use crate::monitoring::TelemetryCache;

const INITIAL_WARMUP: Duration = Duration::from_millis(200);
const RESUME_WARMUP: Duration = Duration::from_millis(180);

#[derive(Debug)]
struct ControlState {
    stop: bool,
    paused: bool,
    interval: Duration,
    interval_changed: bool,
}

pub struct TelemetryPoller {
    control: Arc<(Mutex<ControlState>, Condvar)>,
    cache: TelemetryCache,
    handle: Option<JoinHandle<()>>,
}

impl TelemetryPoller {
    /// Spawns the background polling worker.
    /// Sensor initialization (`factory`) runs inside the worker thread, keeping the UI thread non-blocking.
    pub fn spawn<S, F, N>(factory: F, interval: Duration, on_update: N) -> Self
    where
        S: TelemetrySource + Send + 'static,
        F: FnOnce() -> S + Send + 'static,
        N: Fn() + Send + 'static,
    {
        Self::spawn_with_warmup(factory, interval, INITIAL_WARMUP, RESUME_WARMUP, on_update)
    }

    fn spawn_with_warmup<S, F, N>(
        factory: F,
        interval: Duration,
        initial_warmup: Duration,
        resume_warmup: Duration,
        on_update: N,
    ) -> Self
    where
        S: TelemetrySource + Send + 'static,
        F: FnOnce() -> S + Send + 'static,
        N: Fn() + Send + 'static,
    {
        let cache = TelemetryCache::new();
        let poll_interval = interval.max(Duration::from_millis(250));
        let control = Arc::new((
            Mutex::new(ControlState {
                stop: false,
                paused: false,
                interval: poll_interval,
                interval_changed: false,
            }),
            Condvar::new(),
        ));

        let worker_cache = cache.clone();
        let worker_control = Arc::clone(&control);

        let handle = thread::Builder::new()
            .name("pulse-poller".to_string())
            .spawn(move || {
                poll_loop(
                    factory,
                    worker_cache,
                    worker_control,
                    initial_warmup,
                    resume_warmup,
                    on_update,
                );
            })
            .ok();

        Self {
            control,
            cache,
            handle,
        }
    }

    pub fn cache(&self) -> TelemetryCache {
        self.cache.clone()
    }

    pub fn pause(&self) {
        let (lock, cvar) = &*self.control;
        if let Ok(mut guard) = lock.lock()
            && !guard.paused
        {
            guard.paused = true;
            cvar.notify_all();
        }
    }

    pub fn resume(&self) {
        let (lock, cvar) = &*self.control;
        if let Ok(mut guard) = lock.lock()
            && guard.paused
        {
            guard.paused = false;
            cvar.notify_all();
        }
    }

    pub fn set_interval(&self, interval: Duration) {
        let clamped = interval.max(Duration::from_millis(250));
        let (lock, cvar) = &*self.control;
        if let Ok(mut guard) = lock.lock()
            && guard.interval != clamped
        {
            guard.interval = clamped;
            guard.interval_changed = true;
            cvar.notify_all();
        }
    }

    pub fn is_paused(&self) -> bool {
        let (lock, _) = &*self.control;
        lock.lock().map(|g| g.paused).unwrap_or(false)
    }

    pub fn stop(&mut self) {
        let (lock, cvar) = &*self.control;
        if let Ok(mut guard) = lock.lock() {
            guard.stop = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TelemetryPoller {
    fn drop(&mut self) {
        self.stop();
    }
}

fn poll_loop<S, F, N>(
    factory: F,
    cache: TelemetryCache,
    control: Arc<(Mutex<ControlState>, Condvar)>,
    initial_warmup: Duration,
    resume_warmup: Duration,
    on_update: N,
) where
    S: TelemetrySource,
    F: FnOnce() -> S,
    N: Fn(),
{
    let mut source = factory();

    // Wait briefly so initial differential counters (CPU times, PDH rate) have a valid baseline.
    if !wait_interruptible(&control, Some(initial_warmup)) {
        return;
    }

    let mut was_paused = false;

    loop {
        if !wait_while_paused(&control, &mut was_paused) {
            return;
        }

        if was_paused {
            was_paused = false;
            // Discard pre-pause differential baselines so resume never reports stale averages.
            source.reset_baselines();
            if !wait_interruptible(&control, Some(resume_warmup)) {
                return;
            }
            continue;
        }

        let snap = source.sample();
        cache.publish(snap);
        on_update();

        if !wait_interruptible(&control, None) {
            return;
        }
    }
}

/// Blocks while `paused` is true. Returns `false` if `stop` was requested.
fn wait_while_paused(control: &(Mutex<ControlState>, Condvar), was_paused: &mut bool) -> bool {
    let (lock, cvar) = control;
    let Ok(mut guard) = lock.lock() else {
        return false;
    };
    while guard.paused && !guard.stop {
        *was_paused = true;
        let Ok(next) = cvar.wait(guard) else {
            return false;
        };
        guard = next;
    }
    !guard.stop
}

/// Sleeps for `fixed_duration` (or the live configured interval if `None`) unless
/// `stop` becomes true, `paused` flips to true, or the interval changes.
/// Returns `false` only when `stop` is requested.
fn wait_interruptible(
    control: &(Mutex<ControlState>, Condvar),
    fixed_duration: Option<Duration>,
) -> bool {
    let (lock, cvar) = control;
    let Ok(mut guard) = lock.lock() else {
        return false;
    };
    guard.interval_changed = false;

    let duration = fixed_duration.unwrap_or(guard.interval);
    if duration.is_zero() {
        return !guard.stop;
    }

    let start = Instant::now();
    let mut deadline = start + duration;

    while !guard.stop && !guard.paused {
        if fixed_duration.is_none() && guard.interval_changed {
            guard.interval_changed = false;
            deadline = start + guard.interval;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let Ok((next, timeout_res)) = cvar.wait_timeout(guard, deadline - now) else {
            return false;
        };
        guard = next;
        if timeout_res.timed_out() && !guard.interval_changed {
            break;
        }
    }
    !guard.stop
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{CpuMetrics, HardwareSnapshot};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingSource {
        samples: Arc<AtomicUsize>,
        resets: Arc<AtomicUsize>,
    }

    impl TelemetrySource for CountingSource {
        fn sample(&mut self) -> HardwareSnapshot {
            let n = self.samples.fetch_add(1, Ordering::SeqCst) + 1;
            HardwareSnapshot {
                cpu: CpuMetrics {
                    utilization_pct: Some(n as f32),
                    ..Default::default()
                },
                ..Default::default()
            }
        }

        fn reset_baselines(&mut self) {
            self.resets.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn poller_publishes_samples_and_stops_cleanly() {
        let samples = Arc::new(AtomicUsize::new(0));
        let resets = Arc::new(AtomicUsize::new(0));
        let updates = Arc::new(AtomicUsize::new(0));

        let s_clone = Arc::clone(&samples);
        let r_clone = Arc::clone(&resets);
        let u_clone = Arc::clone(&updates);

        let mut poller = TelemetryPoller::spawn_with_warmup(
            move || CountingSource {
                samples: s_clone,
                resets: r_clone,
            },
            Duration::from_millis(250),
            Duration::from_millis(10),
            Duration::from_millis(10),
            move || {
                u_clone.fetch_add(1, Ordering::SeqCst);
            },
        );

        let cache = poller.cache();
        thread::sleep(Duration::from_millis(120));
        let state = cache.snapshot_clone();
        assert!(state.initialized);
        assert!(samples.load(Ordering::SeqCst) >= 1);
        assert!(updates.load(Ordering::SeqCst) >= 1);

        poller.stop();
        let after_stop = samples.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(80));
        assert_eq!(samples.load(Ordering::SeqCst), after_stop);
    }

    #[test]
    fn pause_halts_sampling_and_resume_resets_baselines() {
        let samples = Arc::new(AtomicUsize::new(0));
        let resets = Arc::new(AtomicUsize::new(0));

        let s_clone = Arc::clone(&samples);
        let r_clone = Arc::clone(&resets);

        let mut poller = TelemetryPoller::spawn_with_warmup(
            move || CountingSource {
                samples: s_clone,
                resets: r_clone,
            },
            Duration::from_millis(250),
            Duration::from_millis(10),
            Duration::from_millis(15),
            || {},
        );

        thread::sleep(Duration::from_millis(80));
        assert!(samples.load(Ordering::SeqCst) >= 1);

        poller.pause();
        assert!(poller.is_paused());
        thread::sleep(Duration::from_millis(40));
        let paused_count = samples.load(Ordering::SeqCst);

        thread::sleep(Duration::from_millis(320));
        assert_eq!(
            samples.load(Ordering::SeqCst),
            paused_count,
            "Paused poller must not sample"
        );
        assert_eq!(resets.load(Ordering::SeqCst), 0);

        poller.resume();
        assert!(!poller.is_paused());
        thread::sleep(Duration::from_millis(80));
        assert_eq!(
            resets.load(Ordering::SeqCst),
            1,
            "Resuming must reset differential baselines"
        );
        assert!(
            samples.load(Ordering::SeqCst) > paused_count,
            "Resuming must collect fresh samples"
        );

        poller.stop();
    }
}
