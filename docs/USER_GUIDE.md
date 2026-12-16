# Roblox Session Manager — User Guide

## 1. Getting Started

**Roblox Session Manager** is a portable, single-file Windows 10/11 (x64) application (`roblox-session-manager.exe`). No installer, administrator elevation, or account sign-in is required.

1. Run `roblox-session-manager.exe` as your normal Windows user.
2. Launch Roblox however you normally play — from your web browser on `roblox.com`, from the official Roblox Desktop/Microsoft Store app, or using the **Official Launch** bar inside Roblox Session Manager.
3. Active Roblox processes and playable windows appear automatically within 1–3 seconds.

> **Important Security Note:** Roblox Session Manager never asks for your Roblox username, password, or `.ROBLOSECURITY` cookie, and will actively block saving text that looks like a security cookie. Sign-in always stays inside official Roblox applications.

---

## 2. Navigation Pages & Keyboard Shortcuts

Switch pages via the left sidebar or keyboard shortcuts:

- **`Ctrl+1` — Overview**: High-level telemetry cards (Active Sessions, Total Roblox Working Set & Private RAM, Total Roblox CPU & GPU, Manager Footprint), Official Launch bar, live Playable Session cards, and Recent Activity feed.
- **`Ctrl+2` — Sessions**: Full process table (including background updaters/helpers), search box, state/kind filters, sorting, multi-select batch actions (`Tile Selected`, `Trim Selected RAM`, `Minimize/Restore`, `Restore CPU Defaults`, `Close Selected`), and the right-hand **Session Context Inspector** for editing local aliases, groups, notes, window slot order, topmost state, CPU priority/affinity/EcoQoS, and per-session RAM overrides.
- **`Ctrl+3` — Performance**: Live normalized CPU and Working Set history graphs (aggregate + per-session selector), Global CPU Policy editor, Global Working-Set RAM Policy editor, Read-Only Official Roblox Graphics & FPS Inspector, and Before/After Memory-Trimming measurements table.
- **`Ctrl+4` — Window Layouts**: Multi-monitor selector (showing physical bounds, taskbar-safe work area, and DPI scaling %), arrangement modes (`Automatic Grid`, `Custom Rows & Columns`, `Fixed Window Positions`, `Horizontal Strip`, `Vertical Stack`), interactive Work-Area Preview Canvas (click two slots to reorder windows), `Capture Fixed Positions`, `Restore Originals`, and Saved Named Layouts.
- **`Ctrl+5` — Presets**: Reusable workspace profiles bundling session aliases, default group, optional official Place ID / game link, window layout, CPU policy, RAM policy, and monitoring cadence — with Create, Update/Rename, Duplicate, Delete, Restore Defaults, and validated JSON Import/Export.
- **`Ctrl+6` — Activity Logs**: Searchable, severity-filterable local audit trail with one-click shortcut to the local logs folder.
- **`Ctrl+7` — Settings**: Dark/Light theme toggle, active/minimized/idle polling intervals, PDH GPU counter toggle, termination confirmation toggle, default Place ID / game link, and runtime privilege diagnostics.
- **`Ctrl+8` — About**: Version info, host hardware summary, security guarantees, and documented Win32 permissions inventory.
- **`F5`**: Trigger an immediate discovery and counter refresh at any time.

---

## 3. Understanding Safe Resource Management

### Working-Set Trimming vs. Hard RAM Limits
- **Working Set**: Physical RAM pages currently mapped into a Roblox process. Clicking **Trim RAM** (or enabling **Auto-Trim Working Set**) calls Windows' documented `EmptyWorkingSet` API, allowing Windows to reclaim inactive physical pages without crashing the game.
- **Private Committed Bytes**: Memory exclusively allocated by the Roblox engine. Working-set trimming intentionally does **not** destroy private committed memory or impose hard job-object RAM caps, because hard memory caps routinely crash 3D games during asset loading.
- **Built-In Safety Watchdogs**: Automatic trimming enforces a minimum 30-second cooldown, lower-watermark hysteresis, optional suspension while a game window is focused, and automatic policy suspension if a game window becomes `Not Responding` or if 3 consecutive trims reclaim `< 16 MiB` (indicating all pages are actively hot).

### Reversible CPU Controls
- Enable **Adaptive FG / BG** on the **Performance** page to keep your currently focused Roblox window at `Normal` priority while automatically lowering unfocused background windows to `Below Normal` and optional **Windows EcoQoS** efficiency mode.
- Click **Restore CPU** (per-session) or **Restore All Original CPU Settings** (global) at any time to revert processes to their exact initial priority, affinity mask, and QoS state.

---

## 4. Known Official Client Limitations

1. **Concurrent Sessions**: Roblox Session Manager only supports concurrent sessions where the official Roblox client and Windows environment natively permit them (for example, running an official Desktop client alongside a Microsoft Store client, or official developer test clients). It **never** closes `ROBLOX_singletonMutex` or bypasses anti-cheat restrictions. If a second Desktop launch focuses your existing window instead of spawning a new client, the manager detects and explains this official limitation.
2. **Per-Instance External FPS Unlocking**: Modern official Roblox clients natively provide a **Maximum Frame Rate (60–240 FPS)** setting inside the in-game `Esc -> Settings` menu (saved globally in `%LOCALAPPDATA%\Roblox\GlobalBasicSettings_13.xml`). Because Roblox restricted arbitrary FastFlags to an official allowlist and protects client memory with Hyperion anti-cheat, external per-instance FPS memory patching is unsafe and intentionally unsupported. Use the **Performance** page's Read-Only Inspector to check your configured official FPS cap and open the Roblox settings folder.

---

## 5. Configuration & Data Locations

All local data is stored under `%LOCALAPPDATA%\RobloxSessionManager\`:
- `config.json` — Schema-versioned (`v2`) settings and presets (written atomically; corrupted files are backed up automatically to `config.corrupt.<timestamp>.bak`).
- `logs\roblox-session-manager.log` — Local activity log (auto-rotates at 2 MiB).
- `exports\` — Default folder for exported `.json` preset files.

To completely remove Roblox Session Manager, simply delete `roblox-session-manager.exe` and `%LOCALAPPDATA%\RobloxSessionManager\`. No registry keys, drivers, or background services are installed.
