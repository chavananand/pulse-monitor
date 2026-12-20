# Pulse Monitor

A minimal, low-overhead Windows 11 desktop performance widget built in Rust.

## Vision

- **Minimalist & modern:** Compact floating glass widget (280–340 px wide) inspired by clean macOS system monitors.
- **Ultra-lightweight:** Built directly on Win32, Direct2D, and DirectWrite via the `windows` crate—targeting ~5–12 MB RAM and ~0% idle CPU.
- **No bloat:** No Electron/WebView2, no accounts, no telemetry, no ads, no database.
- **Honest telemetry:** Hides a reading when its sensor is unavailable rather than fabricating values.

## Technology Stack

- **Language:** Rust
- **UI & Desktop Shell:** Native Win32 + Direct2D + DirectWrite + Windows 11 DWM Acrylic (`windows` crate)
- **Hardware Monitoring:**
  - **CPU:** `GetSystemTimes` (utilization, matches current Task Manager) + `NtQuerySystemInformation` (busiest thread) + PDH `% Processor Performance` (boost clock) + PDH `Energy Meter` RAPL counters (package power, no driver or admin) + optional PawnIO provider (temperature)
  - **GPU:** `nvml-wrapper` (NVIDIA), ADLX + D3DKMT fallback (AMD / generic)
  - **Memory:** `GlobalMemoryStatusEx`
- **Configuration:** `%LOCALAPPDATA%\pulse-monitor\config.toml` (`serde` + `toml`)

## Roadmap

- [x] **Stage 1:** Evaluate stack, define architecture, initialize repository
- [x] **Stage 2:** Build visual widget with mock hardware data (compact & expanded views, glass styling)
- [x] **Stage 3:** Implement CPU, RAM, and GPU hardware monitoring providers
- [x] **Stage 4:** Integrate real hardware readings into the UI via decoupled polling cache
- [x] **Stage 5:** Desktop behavior & settings (tray icon, click-through, opacity, autostart, position persistence)
- [ ] **Stage 6:** Profile CPU/RAM usage, optimize, and package

## Development

```powershell
cargo check
cargo test
```

See [docs/architecture.md](docs/architecture.md) for detailed Stage 1 design decisions.

## Privacy

Pulse Monitor runs locally on your PC with no accounts, no analytics, and no telemetry.

- Hardware metrics (CPU, GPU, RAM) are read locally and never leave your device.
- Weather is optional and disabled by default. When enabled for a city you choose, only that city's coordinates are sent to [Open-Meteo](https://open-meteo.com) every 30 minutes to fetch current conditions.
- Preferences are stored locally in `%LOCALAPPDATA%\pulse-monitor\config.toml`.
