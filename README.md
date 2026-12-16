# Roblox Session Manager

**Lightweight, local-only, native Rust + Slint desktop manager for official Roblox sessions, multi-monitor window layouts, real-time telemetry, and safe resource optimization on Windows 10 & Windows 11 (x64).**

> **Zero Credentials • Zero Cookies • Zero Anti-Cheat Tampering • Zero Network Telemetry • Standard Windows User**

---

## Why Roblox Session Manager?

Traditional multi-account hubs often bundle credential databases, `.ROBLOSECURITY` cookie importers, browser scrapers, elevated kernel/undocumented memory cleaners, singleton mutex killers, input macros, and external Discord webhooks — creating severe credential-theft and account-moderation risks.

**Roblox Session Manager** takes a fundamentally different, security-first engineering approach:

- **No Login Data Ever Touches This App**: Authentication stays 100% inside the official Roblox application or your normal web browser. Even accidental pasting of `.ROBLOSECURITY` cookies or bearer tokens into notes, aliases, or links is actively detected and blocked.
- **Composite PID-Reuse Protection**: Every process action re-verifies `(PID + Process Creation Timestamp + Normalized Executable Path)` on live Win32 handles before executing, preventing stale PID-reuse bugs.
- **Zero Memory / Binary / Anti-Cheat Tampering**: Never opens `PROCESS_VM_READ`, `PROCESS_VM_WRITE`, or `PROCESS_CREATE_THREAD`; never injects DLLs or modifies singleton mutexes.
- **Local-Only Binary**: Compiled with **zero** HTTP, WebSocket, or remote updater crates (enforced via [`deny.toml`](deny.toml)).
- **Tiny Footprint**: ~`87 ms` GUI window startup, ~`30.7 MiB` GUI working set, and ~`0.09%` settled CPU usage while actively monitoring live Roblox processes on Windows 11.

---

## Core Capabilities

### 1. Session Discovery & Lifecycle Management
- Automatic discovery of official Desktop (`RobloxPlayerBeta.exe`) and Microsoft Store (`Windows10Universal.exe`) playable sessions, cleanly separated from background updaters and crash-handler helpers.
- Automatic detection of newly opened sessions, closed sessions, stale PID references, and **process restarts** (inheriting local aliases, groups, notes, and policies).
- Local session aliases, groups, notes, optional window title labeling (`[Alias] - Roblox`) with one-click title restoration, search, filtering, sorting, and batch operations.
- Official `roblox://` URI protocol launching with honest detection and explanation of official concurrent-client singleton limits.

### 2. Real-Time Performance Monitoring
- Per-session and aggregate **logical-core-normalized CPU%**, **Working Set RAM**, **Private Committed Bytes**, **Windows PDH GPU Engine utilization** (displaying `"Unavailable"` cleanly whenever unprimed or unsupported rather than fabricated estimates), **uptime**, **priority**, **EcoQoS status**, and **`IsHungAppWindow` responsiveness**.
- Separate display of aggregate Roblox resource usage vs. the manager's own CPU and RAM footprint.
- Adaptive three-tier polling (Active / Minimized / Zero-Session Idle with automatic `PdhCloseQuery` hibernation).

### 3. Safe RAM & Reversible CPU Resource Optimization
- **Guarded Working-Set Trimming**: Manual and optional soft-threshold automatic working-set trimming via documented `K32EmptyWorkingSet`, reporting exact before/after physical RAM deltas while distinguishing unchanged private committed memory. Protected by dual-watermark hysteresis, `>= 30s` cooldowns, active-foreground suspension, and automatic suspension watchdogs on `Not Responding` windows or low-yield (`< 16 MiB`) hot working sets.
- **Reversible CPU Profiles**: Process priorities (`Idle` through `High`; `Realtime` permanently excluded), validated processor affinity masks (`All Cores`, `Physical/Even`, `Half Cores`), adaptive Foreground/Background switching, Windows 10/11 **EcoQoS (`ProcessPowerThrottling`)** efficiency mode, and one-click restoration of original OS baselines.
- **Official Graphics & FPS Read-Only Inspector**: Displays configured `FramerateCap` and `SavedQualityLevel` from `%LOCALAPPDATA%\Roblox\GlobalBasicSettings_13.xml` plus allowlisted FastFlag counts, with one-click Explorer access and transparent security boundary explanations.

### 4. Multi-Monitor & Mixed-DPI Window Layouts + Presets
- Per-Monitor-V2 DPI-aware tiling (`Automatic Grid`, `Custom Rows & Columns`, `Fixed Window Positions`, `Horizontal Strip`, `Vertical Stack`) strictly confined inside taskbar-safe `MONITORINFO.rcWork`.
- Interactive visual work-area preview canvas with slot reordering, live position capture, saved named layouts, always-on-top controls, focus-safe batch minimize/restore (`SWP_NOACTIVATE`), and graceful primary-monitor fallback on display disconnection.
- Full **Presets** lifecycle (Create, Rename/Update, Duplicate, Delete, Restore Defaults, and schema-validated JSON Import/Export) backed by atomic writes (`write .tmp -> sync_all -> rename`), schema v1->v2 migration, and automatic `.corrupt.<timestamp>.bak` recovery.

---

## Reproducible Build Instructions

### Prerequisites
- **OS**: Windows 10 x64 or Windows 11 x64
- **Toolchain**: Rust stable (`1.82+`, tested on `rustc 1.100.1`) with either `x86_64-pc-windows-msvc` or `x86_64-pc-windows-gnu` (64-bit UCRT MinGW-w64)

### Build, Lint, Test & Package

```powershell
# 1. Verify formatting and strict Clippy lints
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings

# 2. Run all unit, mock-backend, and Windows integration tests
cargo test --locked

# 3. Build optimized portable release executable
cargo build --locked --release

# 4. Verify SHA-256 checksum
Get-FileHash target\release\roblox-session-manager.exe -Algorithm SHA256
```

The portable executable is produced at `target\release\roblox-session-manager.exe` (requires no installer and runs as a standard Windows user).

---

## Release Artifact Integrity

Current build checksum (also recorded in [`SHA256SUMS.txt`](SHA256SUMS.txt)):

```text
c7c0f7b80a8895065cee6610c94b72952b2fff4f794402d1fce923e9f6f2779a  roblox-session-manager.exe
```

---

## Documentation Index

- [System Architecture](docs/ARCHITECTURE.md)
- [STRIDE Threat Model](docs/THREAT_MODEL.md)
- [Security Policy & Win32 Access Rights Audit](SECURITY.md)
- [User Guide](docs/USER_GUIDE.md)
- [Measured Windows 11 Benchmarks](docs/BENCHMARKS.md)
- [Dependency License Inventory](docs/LICENSES.md)
- [Changelog](CHANGELOG.md)

---

## License & Disclaimer

Released under the [MIT License](LICENSE) (see [`docs/LICENSES.md`](docs/LICENSES.md) for third-party dependency terms including Slint). Independent clean-room project; not affiliated with, maintained by, or endorsed by Roblox Corporation.
