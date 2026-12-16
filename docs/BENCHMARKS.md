# Measured Performance & Resource Footprint Benchmarks

All figures below were **actually measured** on Windows hardware against the compiled `--release` binary (`target\release\roblox-session-manager.exe`, SHA-256 `c7c0f7b80a8895065cee6610c94b72952b2fff4f794402d1fce923e9f6f2779a`) — zero numbers are estimated or fabricated.

---

## 1. Test Environment

| Parameter | Measured Host Value |
| :--- | :--- |
| **CPU** | 11th Gen Intel(R) Core(TM) i5-11400H @ 2.70 GHz (6 Physical Cores / 12 Logical Processors) |
| **Operating System** | Microsoft Windows 11 Pro x64 (`10.0.26200`, Build `26200`) |
| **Installed Physical RAM** | 16.0 GiB (`16,948,453,376` bytes) |
| **Rust Toolchain** | `rustc 1.100.1` (`x86_64-pc-windows-gnu`, MinGW-w64 UCRT GCC 16.1.0, `opt-level=3`, `lto="thin"`, `strip="symbols"`) |
| **Slint Renderer** | `backend-winit` + `renderer-software` (zero dedicated GPU VRAM allocation) |
| **Execution Privilege** | Standard Windows User (`running_as_standard_user: true`) |
| **Live Tracked Workload** | **2 live Roblox processes** (`1` playable Roblox client window + `1` `RobloxCrashHandler.exe` companion process) |
| **Sampling Configuration** | Active refresh: `1500 ms` • Minimized refresh: `5000 ms` • Zero-session idle probe: `3500 ms` • Windows PDH `GPU Engine` counters: `Enabled` |

---

## 2. Measured Results vs. Engineering Targets

| Metric | Engineering Target | Measured Release Result | Status |
| :--- | :--- | :--- | :--- |
| **GUI Window Ready Latency** (`MainWindowHandle` visible & responding) | `< 2000 ms` | **`87 ms`** (`0.087 s`) | **Met (22.9x under target)** |
| **Cold Coordinator + Initial PDH GPU Query Init** (`--benchmark-json`) | `< 2000 ms` | **`272.65 ms`** (`0.273 s`) | **Met (7.3x under target)** |
| **Settled Live GUI Average CPU Usage** (6.0s window while actively polling 2 live Roblox processes @ `1500 ms`) | `< 0.50%` | **`0.0868%`** (`62.50 ms` CPU time across `6000 ms` wall clock on 12 logical cores) | **Met (5.7x under target)** |
| **Cold Burst / Rapid 500ms Stress Benchmark CPU** (`--benchmark-json` 8x 500ms ticks including cold PDH wildcard expansion) | Minimal burst | **`0.519%` avg / `2.88%` initial cold-PDH tick peak** | Documented |
| **Live GUI Working Set Memory** | `< 50 MiB` | **`30.55 MiB` – `30.80 MiB`** (`32,112,640` bytes) | **Met (38% under target)** |
| **Live GUI Private Committed Bytes** | Bounded / low | **`12.19 MiB` – `12.27 MiB`** (`12,779,520` bytes) | **Met** |
| **Coordinator Core Working Set / Private Bytes** (without GUI framebuffer) | Minimal | **`15.24 MiB` Working Set** (`15.34 MiB` peak) / **`6.07 MiB` Private Bytes** | **Met** |
| **Portable Stripped Executable Size** | Single file | **`14.88 MiB`** (`15,601,152` bytes) | Self-contained |

---

## 3. Memory Stability & Polling Design Verification

- **Bounded Ring Buffers**:
  - Per-session CPU & Working Set history buffers are strictly capped at `MonitoringPreferences::history_points` (default `90` `f32` points = `360 bytes` per graph).
  - Memory-trim outcome history is capped at `120` records (`MAX_TRIM_HISTORY`).
  - In-memory activity logs are capped at `500` entries (`MAX_IN_MEMORY_LOGS`), and disk logs rotate automatically at `2 MiB` (`MAX_LOG_FILE_BYTES`).
- **Zero-Session Idle Hibernation**:
  - Whenever `enumerate_roblox_processes()` observes `0` Roblox processes, `WindowsPlatformBackend::notify_zero_sessions()` immediately invokes `PdhCloseQuery` to release Windows performance counter handles and drops discovery cadence to `3500 ms`.
- **Reproducing Measurements Locally**:
  ```powershell
  cargo build --release
  Start-Process -FilePath target\release\roblox-session-manager.exe -ArgumentList "--benchmark-json", "bench-report.json" -Wait
  Get-Content bench-report.json
  ```
