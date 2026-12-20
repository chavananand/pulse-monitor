//! Stage 3 live hardware probe against actual CPU, GPU, and RAM.
//!
//! Run with: `cargo run --example probe`

#[allow(dead_code)]
#[path = "../src/hardware/mod.rs"]
mod hardware;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hardware::{HardwareSnapshot, SystemTelemetrySource, TelemetrySource};

fn fmt_opt<T: std::fmt::Display>(val: Option<T>, suffix: &str) -> String {
    match val {
        Some(v) => format!("{v}{suffix}"),
        None => "N/A".to_string(),
    }
}

fn print_snapshot(label: &str, s: &HardwareSnapshot) {
    println!("=== {label} ===");
    println!(
        "CPU : {} | util={} | busiest thread={} | clock={} | temp={} | power={}",
        s.cpu.name.as_deref().unwrap_or("N/A"),
        fmt_opt(s.cpu.utilization_pct.map(|v| format!("{v:.1}")), "%"),
        fmt_opt(s.cpu.busiest_thread_pct.map(|v| format!("{v:.1}")), "%"),
        fmt_opt(s.cpu.clock_mhz, " MHz"),
        fmt_opt(s.cpu.temperature_c.map(|v| format!("{v:.1}")), " C"),
        fmt_opt(s.cpu.power_watts.map(|v| format!("{v:.1}")), " W"),
    );
    println!(
        "GPU : {} | util={} | temp={} | vram={}/{} | clock={} | power={}",
        s.gpu.name.as_deref().unwrap_or("N/A"),
        fmt_opt(s.gpu.utilization_pct.map(|v| format!("{v:.1}")), "%"),
        fmt_opt(s.gpu.temperature_c.map(|v| format!("{v:.1}")), " C"),
        fmt_opt(s.gpu.vram_used_mb, " MB"),
        fmt_opt(s.gpu.vram_total_mb, " MB"),
        fmt_opt(s.gpu.clock_mhz, " MHz"),
        fmt_opt(s.gpu.power_watts.map(|v| format!("{v:.1}")), " W"),
    );
    println!(
        "RAM : util={} | used={} / {}",
        fmt_opt(s.memory.utilization_pct.map(|v| format!("{v:.1}")), "%"),
        fmt_opt(s.memory.used_mb, " MB"),
        fmt_opt(s.memory.total_mb, " MB"),
    );
}

fn main() {
    let mut source = SystemTelemetrySource::new();

    // Baseline idle sample
    std::thread::sleep(Duration::from_millis(800));
    let idle = source.sample();
    print_snapshot("Idle Baseline", &idle);

    // Generate multi-core CPU load briefly and verify utilization rises
    let stop = Arc::new(AtomicBool::new(false));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let stop_flag = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut acc: u64 = 1;
                while !stop_flag.load(Ordering::Relaxed) {
                    acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
                    std::hint::black_box(acc);
                }
            })
        })
        .collect();

    std::thread::sleep(Duration::from_millis(900));
    let under_load = source.sample();
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        let _ = t.join();
    }
    print_snapshot("Under CPU Load (4 worker threads)", &under_load);

    std::thread::sleep(Duration::from_millis(800));
    let post_load = source.sample();
    print_snapshot("Post-Load Recovery", &post_load);
}
