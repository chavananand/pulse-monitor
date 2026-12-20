//! Load of the busiest single thread on the system.
//!
//! A game limited by one thread can leave total CPU at 60% or less. Per-core load does not
//! show this: Windows moves a busy thread between cores, so a thread running flat out read
//! only 48% on the busiest core. Thread CPU time follows the work wherever it runs.
//!
//! Thread times come from one `NtQuerySystemInformation` call, which opens no handle to any
//! process.

use std::collections::HashMap;
use std::mem::{offset_of, size_of};
use std::time::Instant;

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::STATUS_INFO_LENGTH_MISMATCH;
use windows::Win32::System::WindowsProgramming::{
    SYSTEM_PROCESS_INFORMATION, SYSTEM_THREAD_INFORMATION,
};

/// Spare room for processes and threads started between the size query and the read.
const BUFFER_SLACK: usize = 64 * 1024;

/// Thread ID and creation time: IDs are reused, the pair is not.
type ThreadKey = (usize, i64);
/// Kernel plus user time per thread, in 100 ns units.
type ThreadTimes = HashMap<ThreadKey, i64>;

/// Highest share of one logical processor used by any thread between two captures.
/// Threads missing from `prev` have no baseline and are skipped.
fn busiest_thread(prev: &ThreadTimes, curr: &ThreadTimes, elapsed_100ns: f64) -> Option<f32> {
    if elapsed_100ns <= 0.0 {
        return None;
    }
    curr.iter()
        .filter_map(|(key, time)| Some(time - prev.get(key)?))
        .max()
        .map(|busy| (busy as f64 / elapsed_100ns * 100.0).clamp(0.0, 100.0) as f32)
}

pub struct BusiestThread {
    prev: ThreadTimes,
    curr: ThreadTimes,
    prev_at: Option<Instant>,
    /// Reused query buffer; u64 backing keeps the records 8-byte aligned.
    buf: Vec<u64>,
}

impl BusiestThread {
    /// Captures the first baseline.
    pub fn new() -> Self {
        let mut this = Self {
            prev: ThreadTimes::new(),
            curr: ThreadTimes::new(),
            prev_at: None,
            buf: Vec::new(),
        };
        this.reset_baseline();
        this
    }

    pub fn reset_baseline(&mut self) {
        self.prev_at = None;
        self.sample();
    }

    /// Load since the previous call; `None` without a baseline or if the query fails.
    pub fn sample(&mut self) -> Option<f32> {
        let now = Instant::now();
        if !self.capture() {
            self.prev_at = None;
            return None;
        }
        let load = self.prev_at.and_then(|at| {
            let elapsed = now.duration_since(at).as_nanos() as f64 / 100.0;
            busiest_thread(&self.prev, &self.curr, elapsed)
        });
        std::mem::swap(&mut self.prev, &mut self.curr);
        self.prev_at = Some(now);
        load
    }

    /// Fills `curr` with the CPU time of every thread except the idle process's.
    fn capture(&mut self) -> bool {
        self.curr.clear();
        let Some(len) = self.query() else {
            return false;
        };
        let base = self.buf.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        // Each record is a process header followed by its threads. Bounds are checked
        // against the length the kernel reported.
        while offset + size_of::<SYSTEM_PROCESS_INFORMATION>() <= len {
            unsafe {
                let process = base.add(offset).cast::<SYSTEM_PROCESS_INFORMATION>();
                let next = (*process).NextEntryOffset as usize;
                let is_idle = (*process).UniqueProcessId.0.is_null();
                let first = offset + size_of::<SYSTEM_PROCESS_INFORMATION>();
                let fit = (len - first) / size_of::<SYSTEM_THREAD_INFORMATION>();
                let count = ((*process).NumberOfThreads as usize).min(fit);
                if !is_idle {
                    let threads = base.add(first).cast::<SYSTEM_THREAD_INFORMATION>();
                    for i in 0..count {
                        let thread = &*threads.add(i);
                        // KernelTime, UserTime and CreateTime, unnamed in the public header.
                        let [kernel, user, created] = thread.Reserved1;
                        let id = thread.ClientId.UniqueThread.0 as usize;
                        self.curr.insert((id, created), kernel + user);
                    }
                }
                if next == 0 {
                    break;
                }
                offset += next;
            }
        }
        !self.curr.is_empty()
    }

    /// Reads the process list into `buf`, growing it as needed. Returns the valid length.
    fn query(&mut self) -> Option<usize> {
        const { assert!(offset_of!(SYSTEM_THREAD_INFORMATION, Reserved1) == 0) };
        for _ in 0..4 {
            let mut needed = 0u32;
            let capacity = self.buf.len() * 8;
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buf.as_mut_ptr().cast(),
                    capacity as u32,
                    &mut needed,
                )
            };
            if status.is_ok() {
                return Some((needed as usize).min(capacity));
            }
            if status != STATUS_INFO_LENGTH_MISMATCH {
                return None;
            }
            self.buf
                .resize((needed as usize + BUFFER_SLACK).div_ceil(8), 0);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn takes_highest_thread_and_skips_those_without_baseline() {
        let prev = ThreadTimes::from([((1, 10), 1_000), ((2, 20), 5_000), ((3, 30), 0)]);
        // Thread 3 exited and its ID was reused; thread 4 is new.
        let curr = ThreadTimes::from([
            ((1, 10), 1_900),
            ((2, 20), 5_100),
            ((3, 31), 9_000),
            ((4, 40), 9_000),
        ]);
        assert_eq!(busiest_thread(&prev, &curr, 1_000.0), Some(90.0));
        assert_eq!(busiest_thread(&prev, &curr, 500.0), Some(100.0), "capped");
        assert_eq!(busiest_thread(&prev, &curr, 0.0), None);
        assert_eq!(busiest_thread(&ThreadTimes::new(), &curr, 1_000.0), None);
    }

    /// One thread running flat out must read close to 100%, whichever cores it ran on.
    #[test]
    fn live_spinning_thread_reads_near_full() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let spinner = std::thread::spawn(|| {
            while !STOP.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
        });
        std::thread::sleep(Duration::from_millis(100));
        let mut busiest = BusiestThread::new();
        std::thread::sleep(Duration::from_millis(1000));
        let load = busiest.sample();
        STOP.store(true, Ordering::Relaxed);
        spinner.join().unwrap();
        assert!(load.unwrap() > 80.0, "got {load:?}");
    }

    /// Cost of one poll. Run with `--release --ignored --nocapture`.
    #[test]
    #[ignore]
    fn sample_cost() {
        let mut busiest = BusiestThread::new();
        let start = Instant::now();
        for _ in 0..100 {
            let _ = busiest.sample();
        }
        println!(
            "{:?} per sample, {} threads, {} KB buffer",
            start.elapsed() / 100,
            busiest.prev.len(),
            busiest.buf.len() * 8 / 1024
        );
    }
}
