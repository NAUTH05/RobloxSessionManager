# Threat Model (STRIDE & Attack Surface Analysis)

## 1. System Scope & Architectural Decisions

Roblox Session Manager manages local OS processes and top-level windows belonging to official Roblox executables running under the current standard Windows user.

### Comparison Against Legacy Multi-Account Tools

| Threat Vector | Legacy Account Managers / Multi-Instance Hubs | Roblox Session Manager Mitigation |
| :--- | :--- | :--- |
| **Credential Harvesting** | Store `username:password` or `.ROBLOSECURITY` cookies on disk; embed Chromium login scrapers. | **Eliminated by design**: Zero login forms, zero cookie storage, zero browser database access, plus active paste-rejection guards blocking `.ROBLOSECURITY` strings in notes/aliases/links. |
| **Anti-Cheat / Hyperion Violation** | Close or duplicate `ROBLOX_singletonMutex`, inject FPS unlocker DLLs, patch client memory. | **Eliminated by design**: Never opens `PROCESS_VM_*` or `PROCESS_CREATE_THREAD`, never touches singleton handles, and reports official concurrent-instance limits honestly. |
| **Privilege Escalation** | Spawn administrator helper daemons calling undocumented `NtSetSystemInformation` memory-list purges. | **Eliminated by design**: Runs strictly as a standard Windows user using documented `K32EmptyWorkingSet`. |
| **Remote Exfiltration / C2** | Discord bots, webhook screenshot uploaders, silent binary auto-updaters. | **Eliminated by design**: Zero network crates in `Cargo.toml` (enforced by `deny.toml`); no self-updating code. |

---

## 2. STRIDE Matrix

### Spoofing
- **Risk**: OS recycles a closed Roblox PID for `svchost.exe` or another user application right before a priority or terminate call.
- **Control**: Composite `SessionIdentity` (`pid` + `creation_time_100ns` + `exe_path_normalized`) re-verified on live kernel handles immediately prior to every operation (`AppError::PidReused` aborts on mismatch).

### Tampering
- **Risk**: Maliciously crafted `.json` preset file attempts command injection via `game_link`, memory exhaustion via huge file size, or corruption of `config.json` on crash.
- **Control**:
  - `read_bounded_utf8()` rejects files `> 1 MiB` before JSON parsing.
  - `validate_official_roblox_link()` allows only numeric Place IDs, `roblox://` URIs with `[A-Za-z0-9/?&=-_]`, or `https://www.roblox.com/games/...` URLs; blocks `file://`, `javascript:`, UNC paths, quotes, spaces, and CLI flags.
  - Atomic `save_atomic()` writes to a sibling `.tmp` file, calls `File::sync_all()`, and atomically renames over `config.json`.
  - Corrupted configs are automatically quarantined to `config.corrupt.<timestamp>.bak` and replaced with safe defaults.

### Repudiation
- **Risk**: Automated memory trims or CPU policy switches alter client behavior without user visibility.
- **Control**: Bounded 500-entry `ActivityLogger` + 2 MiB rotating local log file (`%LOCALAPPDATA%\RobloxSessionManager\logs\roblox-session-manager.log`) records every policy action, before/after trim measurement, and Win32 error code.

### Information Disclosure
- **Risk**: Preset exports or logs leak credentials or machine secrets.
- **Control**: Zero credentials exist in memory; `contains_credential_or_cookie_material()` rejects accidental secret paste in any user text field; zero network code prevents any external transmission.

### Denial of Service
- **Risk**: Real-time CPU priority starves Windows kernel threads; continuous memory trimming causes page thrashing; idle polling drains laptop battery.
- **Control**: `REALTIME_PRIORITY_CLASS` is unrepresentable; working-set trims enforce hysteresis, `>= 30s` cooldowns, foreground suspension, and responsiveness/low-yield auto-suspension watchdogs; zero-session idle mode closes PDH handles and drops polling frequency.

### Elevation of Privilege
- **Risk**: Running elevated widens attack surface if a user imports untrusted files.
- **Control**: Standard-user execution (`running_as_standard_user` verified and surfaced in UI Settings badge); narrowest per-call Win32 access flags (`PROCESS_QUERY_LIMITED_INFORMATION`, `PROCESS_SET_QUOTA`, `PROCESS_SET_INFORMATION`).
