# Architecture & Stage 1 Evaluation

## 1. Decision Summary

| Area | Choice | Rationale |
| :--- | :--- | :--- |
| **GUI & Windowing** | Native Win32 + Direct2D + DirectWrite (`windows`) | ~5–12 MB RAM, ~1–3 MB binary, 0% idle CPU (`GetMessageW`), native Win11 Acrylic (`DWMWA_SYSTEMBACKDROP_TYPE`), `WS_EX_NOACTIVATE`, and clean `WS_EX_TRANSPARENT` click-through. |
| **CPU Utilization & Clock** | `GetSystemTimes` + PDH `% Processor Performance` | Avoids `CallNtPowerInformation` base-clock pinning on Windows 11 HWP/CPPC processors; accurately captures Turbo Boost. |
| **CPU Temp & Package Power** | Driverless user-mode default (`N/A` if ACPI WMI absent) + optional PawnIO provider (Stage 3) | WinRing0 is blocked by Windows Defender / HVCI. Pure user-mode cannot read MSRs directly; PawnIO can be enabled optionally without compromising default safety. |
| **GPU Telemetry** | `nvml-wrapper` (NVIDIA), ADLX + D3DKMT fallback (AMD / DXGI) | Dynamic DLL loading (`nvml.dll` / `amdadlx64.dll`) with zero driver installation and universal fallback. |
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
5. **Graceful degradation:** Missing sensors are represented as `Option<T>` and rendered as `N/A`.
