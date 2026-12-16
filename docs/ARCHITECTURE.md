# System Architecture

## 1. Layered Design Overview

Roblox Session Manager enforces strict unidirectional boundaries between **Presentation (`ui/`)**, **Application Services (`src/app`, `sessions`, `monitoring`, `memory`, `cpu`, `window_manager`, `profiles`, `config`)**, **Domain & Security Guards (`src/domain`, `src/security`)**, and **Isolated Win32 Platform FFI (`src/platform/windows`)**.

```mermaid
flowchart TD
    SlintUI["Slint UI Event Loop (Main Thread)\n8 Pages • Dark/Light Themes • SVG Sparklines"]
    CmdChan["Unbounded MPSC UiCommand Channel"]
    SnapInvoke["slint::invoke_from_event_loop(UiSnapshot)"]

    subgraph Worker["Dedicated Background Tokio Coordinator Thread"]
        Coord["AppCoordinator"]
        Sess["SessionRegistry\n(Discovery, Restart Inheritance, Search/Sort)"]
        Mon["PerformanceMonitor\n(Normalized CPU%, RAM, Adaptive Cadence)"]
        Mem["MemoryOptimizer\n(Hysteresis, Cooldowns, Watchdogs)"]
        Cpu["CpuResourceManager\n(Priority, Affinity, EcoQoS, Baselines)"]
        WinLayout["WindowLayoutEngine\n(Multi-Monitor rcWork, Mixed-DPI Grid)"]
        Presets["PresetManager & ConfigStore\n(Schema v2, Atomic Persistence)"]
    end

    Trait["PlatformBackend Trait"]
    Win32["WindowsPlatformBackend\n(Isolated unsafe windows-rs FFI)"]
    Mock["MockPlatformBackend\n(Deterministic Unit & Integration Test Harness)"]

    SlintUI -->|"Non-blocking UiCommand"| CmdChan --> Coord
    Coord -->|"Immutable UiSnapshot"| SnapInvoke --> SlintUI
    Coord --> Sess
    Coord --> Mon
    Coord --> Mem
    Coord --> Cpu
    Coord --> WinLayout
    Coord --> Presets
    Sess & Mon & Mem & Cpu & WinLayout --> Trait
    Trait --> Win32
    Trait --> Mock
```

---

## 2. Key Engineering Invariants

### 2.1 Composite `SessionIdentity` & TOCTOU PID-Reuse Defense
Windows aggressively recycles 32-bit process IDs (`DWORD`) once all handles to an exited process close. Relying on `pid: u32` alone introduces a dangerous Time-of-Check to Time-of-Use (TOCTOU) race where a priority change, working-set trim, or termination signal could hit a newly spawned system process.

To eliminate this class of bugs:
1. Every tracked process is identified by `SessionIdentity { pid, creation_time_100ns, exe_path_normalized }`.
2. Before **every** Win32 mutation (`K32EmptyWorkingSet`, `SetPriorityClass`, `SetProcessAffinityMask`, `SetProcessInformation`, `TerminateProcess`), `verify_and_open_process()` in `src/platform/windows/handle.rs`:
   - Opens the target PID with `PROCESS_QUERY_LIMITED_INFORMATION`.
   - Reads `GetProcessTimes` creation `FILETIME` and `QueryFullProcessImageNameW`.
   - Compares both against `expected` and re-runs `classify_roblox_executable()`.
   - Opens the least-privilege operational handle (`PROCESS_SET_QUOTA` or `PROCESS_SET_INFORMATION`) and **re-verifies `GetProcessTimes` on the second handle** before returning `ScopedHandle`.

### 2.2 Non-Blocking UI Thread & Adaptive Background Polling
- **Zero UI-Thread Blocking**: The Slint GUI thread never enumerates processes, queries PDH GPU counters, calls `SetWindowPos`, or writes files. A dedicated background thread running a Tokio event loop executes `tokio::select!` between incoming `UiCommand`s (giving immediate sub-10ms user feedback) and the adaptive background timer.
- **Three-Tier Adaptive Cadence**:
  - **Active (`1500 ms` default)**: Full discovery, process/self counters, PDH GPU utilization, CPU policy reconciliation, and guarded auto-trim evaluation.
  - **Minimized (`5000 ms` default)**: Pauses PDH GPU queries and reduces sampling rate while the manager window is minimized.
  - **Zero-Session Idle (`3500 ms` default)**: Calls `notify_zero_sessions()` to close PDH query handles (`PdhCloseQuery`) and skips expensive sampling until a Roblox process appears.

### 2.3 Guarded Working-Set Hysteresis & Watchdogs
Working-set trimming (`K32EmptyWorkingSet`) moves inactive physical pages to the Windows standby/modified lists; it is **not** a hard virtual commit cap (`PrivateUsage` remains owned by the game). To prevent page-fault thrashing:
1. **Minimum Cooldown**: Clamped to `>= 30s` (`90s` default) for automatic policies, plus a `5s` manual anti-spam guard.
2. **Dual-Watermark Hysteresis**: After an auto-trim at `threshold_mb` (e.g., `1400 MiB`), the session's hysteresis latch disarms until working set either falls below `rearm_below_mb` (e.g., `1100 MiB`) or surges past `threshold_mb + 256 MiB` after `2x cooldown`.
3. **Foreground Protection**: Optionally skips auto-trimming on the currently focused game window.
4. **Instability Auto-Suspension**: Automatically suspends a session's auto-trim policy and alerts the user via a warning banner if:
   - The session window becomes `Not Responding` (`IsHungAppWindow`), or
   - Three consecutive automatic trims each reclaim `< 16 MiB` (indicating pages are actively hot and trimming would only induce page-fault stutter).

### 2.4 Multi-Monitor Taskbar-Safe & Mixed-DPI Window Engine
1. Startup invokes `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`.
2. `EnumDisplayMonitors` + `GetMonitorInfoW` + `GetDpiForMonitor(MDT_EFFECTIVE_DPI)` collects physical pixel coordinates for both `rcMonitor` and `rcWork` (which automatically excludes the Windows taskbar regardless of dock edge or DPI).
3. Logical spacing, margins, and fixed dimensions are scaled proportionally by `(px * monitor_dpi + 48) / 96` and clamped strictly inside `rcWork`.
4. All tiling calls pass `SWP_NOACTIVATE | SWP_NOSENDCHANGING` so windows resize cleanly without stealing keyboard/mouse focus.
5. Disconnected target displays automatically fall back to the primary monitor work area with a user notification.
