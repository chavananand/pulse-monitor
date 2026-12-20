# Architecture & Stage 1 Evaluation

## 1. Decision Summary

| Area | Choice | Rationale |
| :--- | :--- | :--- |
| **GUI & Windowing** | Native Win32 + Direct2D + DirectWrite (`windows`) | ~5–12 MB RAM, ~1–3 MB binary, 0% idle CPU (`GetMessageW`), native Win11 Acrylic (`DWMWA_SYSTEMBACKDROP_TYPE`), `WS_EX_NOACTIVATE`, and clean `WS_EX_TRANSPARENT` click-through. |
| **CPU Utilization & Clock** | `GetSystemTimes` busy time (utilization) + `NtQuerySystemInformation` thread times (busiest thread) + PDH `% Processor Performance` (clock) | Busy time is what Task Manager has shown since its 2025 change on Windows 11. `% Processor Utility` (its older metric) scales busy time by clock speed, so under turbo it pins at 100% with idle cores left: 78% busy at 1.6x base clock read 126%. The busiest thread exposes single-thread limits that the total hides; per-core load does not, because Windows moves threads between cores (one thread running flat out read 48% on the busiest core). Performance avoids `CallNtPowerInformation` base-clock pinning on Windows 11 HWP/CPPC processors and captures Turbo Boost. |
| **CPU Package Power** | PDH `Energy Meter` counters (Intel RAPL via the Windows Energy Metering Interface), averaged per poll from cumulative energy; hidden if absent | Windows publishes RAPL energy to user mode: no driver, no admin. The ACPI thermal zone is not used: it reports a firmware placeholder, not the CPU. |
| **CPU Temperature** | Hidden by default + optional PawnIO provider (future) | Die temperature lives in MSRs, readable only from kernel mode. WinRing0 is blocked by Windows Defender / HVCI, and admin rights alone do not help; PawnIO can be enabled optionally without compromising default safety. |
| **GPU Telemetry** | `nvml-wrapper` (NVIDIA), ADLX + D3DKMT fallback (AMD / DXGI) | Dynamic DLL loading (`nvml.dll` / `amdadlx64.dll`) with zero driver installation and universal fallback. |
| **GPU Utilization** | PDH `GPU Engine(*)\Utilization Percentage` for the adapter's LUID: per-engine sum over processes, busiest engine wins | Same source and math as Task Manager, and vendor-neutral (NVIDIA, AMD, Intel). NVML's utilization counts any kernel activity in a short window, which at idle clocks shows 40-60% spikes that Task Manager reports as ~1-2%. |
| **Memory** | `GlobalMemoryStatusEx` | Single fast Win32 syscall with negligible overhead. |
| **Settings** | TOML file (`serde` + `toml`) | Simple human-readable config in `%LOCALAPPDATA%\pulse-monitor\config.toml`. |

## 2. Module Boundaries

```text
src/
├── main.rs          # Entry point & lifecycle orchestration
├── hardware/        # Pure OS/SDK metric collectors (no UI or timer logic)
├── monitoring/      # Background poller, MetricCache, fixed-size sparkline history
├── ui/              # Direct2D/DirectWrite rendering, theme tokens, bounded animations
├── settings/        # Config struct & TOML persistence
└── platform/        # Win32 windowing, Acrylic backdrop, tray icon, autostart
```

### Key Architectural Invariants

1. **Hardware isolation:** `hardware/` never depends on `ui/` or `platform/`.
2. **Zero polling on the UI thread:** The UI thread only reads cached `HardwareSnapshot` values and sleeps in `GetMessageW` when idle.
3. **Bounded animations:** Visual easing runs on a short timer (~250–300 ms) only after a metric update or interaction, then stops completely.
4. **Zero-allocation hot path:** Reused handles (PDH query, NVML handle, D2D brushes) and fixed-capacity ring buffers prevent heap churn.
5. **Graceful degradation:** Missing sensors are represented as `Option<T>`. Missing secondary fields are omitted; a missing headline value shows a muted `—`.

## 3. Stage 4 Measured Baseline (Pre-Stage 6 Optimization)

Measured on Windows 11 (Intel Core i5-12400F, NVIDIA RTX 3060 Ti 8GB, 16 GB RAM, 120 DPI) running `target\release\pulse-monitor.exe` over a 15-minute live soak at the default `1500 ms` polling interval:

- **Memory baseline:** **~77 MB initial working set** (`77.06 MB` at `t = 0`, stabilizing near `~84–85 MB` warm before OS working-set trimming to `54.43 MB` at `t = 15 min`; private bytes stabilized flat at `86.60 MB` from minute 7 through minute 15). This baseline reflects D3D11/DXGI/NVIDIA UMD, DirectWrite, NVML, and PDH DLL mappings and will be profiled in Stage 6.
- **Idle CPU:** `0.318%` average system CPU over a 10-minute idle stretch (`22.92 s` across 12 logical cores over `600 s`).
- **UI responsiveness:** `0.06–0.27 ms` `WM_NULL` ping latency (`0.19 ms` during CPU load).
- **Handles / Threads / Exit:** `469 -> 496` handles, `33 -> 26` threads, clean `ExitCode: 0` on `WM_CLOSE` with process/poller fully terminated.
