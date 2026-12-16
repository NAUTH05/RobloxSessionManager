# Changelog

All notable changes to **Roblox Session Manager** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] - 2026-12-17

### Added
- **Zero-Credential Local Architecture**: Native Rust + Slint + `windows-rs` Windows 10/11 (x64) desktop application with zero authentication collection, zero browser access, zero anti-cheat/memory tampering, and zero outbound network dependencies.
- **Composite Session Discovery & Lifecycle Tracking**:
  - Automatic detection of official Desktop (`RobloxPlayerBeta.exe`) and Microsoft Store (`Windows10Universal.exe`) playable sessions plus background helper/updater classification.
  - Composite `(PID, Creation Timestamp, Normalized Executable Path)` identity verification before every Win32 operation to defeat PID-reuse races.
  - Automatic detection of newly opened sessions, closed sessions, stale references, and process restarts with automatic alias/group/policy inheritance.
  - Local session aliases, groups, notes, safe window title labeling (`SetWindowTextW`) with original title restoration, search, filtering, and multi-column sorting.
  - Official `roblox://` URI launching with honest concurrent-session singleton enforcement detection and guidance.
- **Real-Time Performance Monitoring**:
  - Logical-processor-normalized per-session and aggregate CPU%, Working Set physical RAM, Private Committed bytes, uptime, priority, EcoQoS status, window visibility, and `IsHungAppWindow` responsiveness.
  - Off-UI-thread Windows PDH `GPU Engine` utilization sampling that automatically closes handles and hibernates when zero Roblox sessions are running.
  - Separate tracking of aggregate Roblox resource consumption vs. the manager's own CPU and memory footprint.
  - Configurable active, minimized, and zero-session idle polling intervals.
- **Guarded Working-Set RAM Optimization**:
  - Manual per-session, selected-batch, and global working-set trimming via documented `K32EmptyWorkingSet` with before/after measurements and unchanged private-byte reporting.
  - Automatic soft-threshold trimming protected by lower-watermark hysteresis, `>= 30s` minimum cooldowns, optional foreground-session suspension, and instability watchdogs (auto-suspending on `Not Responding` windows or consecutive `< 16 MiB` low-yield trims).
- **Reversible CPU Resource Controls**:
  - Safe process priority management (`Idle`, `Below Normal`, `Normal`, `Above Normal`, `High`; `Realtime` permanently excluded).
  - Validated CPU processor affinity masks and presets (`All Cores`, `Physical/Even Cores`, `Half Cores`).
  - Adaptive foreground/background priority switching, Windows 10/11 EcoQoS (`ProcessPowerThrottling`) background efficiency mode, and one-click restoration of original OS baselines.
- **Multi-Monitor Mixed-DPI Window Layout Engine**:
  - Per-Monitor-V2 DPI-aware layouts (`Automatic Grid`, `Custom Rows & Columns`, `Fixed Window Positions`, `Horizontal Strip`, `Vertical Stack`) confined strictly to taskbar-safe `MONITORINFO.rcWork`.
  - Interactive visual work-area preview canvas with slot reordering, live window position capture, saved named layouts, always-on-top controls, batch minimize/restore without focus stealing, and automatic primary-monitor fallback on display disconnection.
- **Official Graphics & FPS Read-Only Inspector**:
  - Transparent read-only inspection of `GlobalBasicSettings_13.xml` (`FramerateCap`, `SavedQualityLevel`, `Fullscreen`) and allowlisted `ClientAppSettings.json` FastFlags, with one-click folder shortcut and clear security boundary guidance.
- **Presets & Schema-Versioned Atomic Configuration**:
  - Full Preset CRUD (create, rename, update, duplicate, delete, restore defaults) and validated JSON import/export (`<= 1 MiB` DoS cap, credential paste rejection, URI allowlist validation).
  - Atomic configuration writes (`write .tmp -> sync_all -> rename`), v1-to-v2 schema migration, and automatic `.corrupt.<timestamp>.bak` quarantine recovery.
- **8-Page Modern Desktop UI**:
  - `Overview`, `Sessions`, `Performance`, `Window Layouts`, `Presets`, `Activity Logs`, `Settings`, and `About` pages with Dark (restrained blue accent) and Light themes, SVG history sparklines, and `Ctrl+1..8` / `F5` keyboard shortcuts.
