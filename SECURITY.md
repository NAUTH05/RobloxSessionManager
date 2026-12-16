# Security Policy & Access-Right Audit

## 1. Security Philosophy

**Roblox Session Manager** is engineered from the ground up around **zero credential handling**, **zero anti-cheat/client tampering**, **zero outbound network connectivity**, and **standard-user least privilege**.

### Non-Negotiable Prohibitions Enforced in Code & Build Policy

Roblox Session Manager **NEVER**:

1. Requests, stores, imports, or transmits Roblox usernames, passwords, `.ROBLOSECURITY` cookies, OAuth tokens, or authentication tickets.
2. Reads browser SQLite cookie databases, DPAPI vaults, or Chrome DevTools Protocol endpoints.
3. Injects DLLs, hooks APIs, reads or writes Roblox process memory (`PROCESS_VM_READ` / `PROCESS_VM_WRITE` / `PROCESS_VM_OPERATION` are never requested), or modifies Roblox executables.
4. Tampers with `ROBLOX_singletonMutex`, `ROBLOX_singletonEvent`, or Hyperion anti-cheat handles.
5. Sets `REALTIME_PRIORITY_CLASS` (unrepresentable in `CpuPriorityClass`) or modifies non-Roblox system processes.
6. Modifies Windows Defender settings, creates hidden scheduled tasks, registry Run keys, or background services.
7. Downloads remote code, auto-replaces its own executable, or sends telemetry, crash reports, Discord webhooks, or screenshots externally.

All user authentication occurs exclusively inside the official Roblox client or the user's normal web browser.

---

## 2. Documented Win32 Process & Window Access Rights

Every OS handle is opened transiently via RAII (`ScopedHandle` in `src/platform/windows/handle.rs`) with the narrowest documented Windows access flag required for that exact operation, and closed immediately on scope exit:

| Subsystem | Win32 APIs Invoked | Exact Requested Access Right | Purpose & Guardrail |
| :--- | :--- | :--- | :--- |
| **Process Enumeration** | `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)`, `Process32FirstW`, `Process32NextW` | Kernel snapshot (read-only, standard user) | Pre-filters `szExeFile` by official Roblox executable basename before opening any process handle, leaving unrelated OS processes untouched. |
| **Composite Identity & Telemetry** | `OpenProcess`, `GetProcessTimes`, `QueryFullProcessImageNameW`, `K32GetProcessMemoryInfo`, `GetPriorityClass`, `GetProcessAffinityMask` | `PROCESS_QUERY_LIMITED_INFORMATION` (`0x1000`) *(and `PROCESS_QUERY_INFORMATION` strictly for affinity mask query)* | Verifies `(PID + Creation Timestamp + Normalized Executable Path)` to defeat Windows PID-reuse races and collects CPU/RAM metrics. |
| **GPU Utilization** | `PdhOpenQueryW`, `PdhAddEnglishCounterW`, `PdhCollectQueryData`, `PdhGetFormattedCounterArrayW`, `PdhCloseQuery` | Standard user PDH performance counters (`\GPU Engine(*)\Utilization Percentage`) | Read-only GPU utilization matching Task Manager; handle is closed (`PdhCloseQuery`) whenever zero Roblox processes are running. |
| **Working-Set RAM Trim** | `OpenProcess`, `K32EmptyWorkingSet` | `PROCESS_QUERY_LIMITED_INFORMATION \| PROCESS_SET_QUOTA` (`0x1100`) | Releases inactive physical pages from the verified Roblox working set without imposing destructive hard commit limits. Protected by hysteresis, `>= 30s` cooldown, and responsiveness watchdogs. |
| **CPU Priority, Affinity & EcoQoS** | `OpenProcess`, `SetPriorityClass`, `SetProcessAffinityMask`, `SetProcessInformation(ProcessPowerThrottling)` | `PROCESS_QUERY_LIMITED_INFORMATION \| PROCESS_SET_INFORMATION` (`0x1200`) | Applies reversible `Idle..=High` priority, non-zero affinity masks, and Windows EcoQoS efficiency mode; baseline is captured on discovery for one-click restoration. |
| **Process Termination** | `PostMessageW(WM_CLOSE)`, `OpenProcess` + `TerminateProcess` | `WM_CLOSE` (no process handle); `PROCESS_QUERY_LIMITED_INFORMATION \| PROCESS_TERMINATE` (`0x1001`) only on explicit user force-end confirmation | Prefers graceful `WM_CLOSE`; force termination requires user confirmation modal and re-verifies composite process identity immediately before `TerminateProcess`. |
| **Window & Display Layout** | `SetProcessDpiAwarenessContext`, `EnumDisplayMonitors`, `GetMonitorInfoW`, `GetDpiForMonitor`, `EnumWindows`, `GetWindowThreadProcessId`, `IsHungAppWindow`, `SetWindowPos`, `ShowWindow`, `SetWindowTextW` | Standard user desktop HWND operations | Tiles windows inside taskbar-safe `MONITORINFO.rcWork` with `SWP_NOACTIVATE` so background operations never steal foreground focus. |
| **Official URI Launch** | `ShellExecuteW("open", "roblox://...")` | Standard Windows URI protocol dispatch | Passes strictly validated `roblox://` experience URIs (free of quotes, flags, spaces, or auth tokens) to the OS-registered official Roblox handler. |

---

## 3. Filesystem & Network Footprint Audit

- **Network Footprint**: **Zero.** No HTTP, TLS, socket, or webhook libraries are compiled into the application (enforced by `deny.toml`, which explicitly bans `reqwest`, `hyper`, `ureq`, `curl`, `tungstenite`, and `rusqlite`, and `tokio` is compiled without the `net` feature).
- **Local Filesystem Access**:
  - Read/Write (User Data): `%LOCALAPPDATA%\RobloxSessionManager\config.json` (atomic `.tmp` + `sync_all` + `rename`, bounded to `<= 1 MiB`), `%LOCALAPPDATA%\RobloxSessionManager\logs\roblox-session-manager.log` (capped at `2 MiB` with `.log.1` single-file rotation), and user-triggered JSON preset exports in `%LOCALAPPDATA%\RobloxSessionManager\exports\`.
  - Read-Only (Official Installation Detection): `%LOCALAPPDATA%\Roblox\Versions\`, `%LOCALAPPDATA%\Roblox\GlobalBasicSettings_13.xml`, and `%LOCALAPPDATA%\Packages\ROBLOXCORPORATION.ROBLOX*` solely to detect installation presence and display read-only `FramerateCap` / `SavedQualityLevel` status.
  - **Never Accessed**: Browser profiles (`Chrome`, `Edge`, `Firefox`, `Brave`, `Opera`), Windows Credential Manager, `%LOCALAPPDATA%\Roblox\LocalStorage` cookies/tokens, or system directories.

---

## 4. `unsafe` Rust Isolation Policy

All `unsafe` blocks in the entire repository are confined strictly to `src/platform/windows/` (`handle.rs`, `process.rs`, `gpu.rs`, `window.rs`, `install.rs`, `mod.rs`). Every `unsafe` block carries an explicit `// SAFETY:` invariant justification verifying pointer validity, struct `cbSize` / `dwSize` initialization, alignment, buffer bounds, and RAII handle cleanup. All application logic (`domain`, `security`, `config`, `profiles`, `sessions`, `monitoring`, `memory`, `cpu`, `window_manager`, `app`, `ui`) contains **zero `unsafe` code**.

---

## 5. Reporting a Vulnerability

If you discover a security bug (such as a PID-reuse race, preset deserialization bypass, URI validation flaw, or dependency advisory):

1. Do **not** include any personal Roblox cookies or account data in bug reports.
2. Open a private GitHub Security Advisory on the repository (or contact the maintainers via the repository's security contact) with reproduction steps, affected version, and Windows build number.
3. Maintainers aim to acknowledge reports within 48 hours and publish a verified patch release with SHA-256 checksums.
