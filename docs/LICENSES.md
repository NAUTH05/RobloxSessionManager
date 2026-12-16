# Dependency License & Supply-Chain Inventory

All direct dependencies of **Roblox Session Manager** were audited via `cargo metadata --format-version 1` and `Cargo.lock` (`537` total resolved packages; `0` packages missing SPDX license metadata; `0` HTTP, WebSocket, browser-database, or remote-telemetry crates).

---

## 1. Direct Dependencies

| Crate | Resolved Version | SPDX License Expression | Purpose in Application |
| :--- | :--- | :--- | :--- |
| `chrono` | `0.4.46` | `MIT OR Apache-2.0` | UTC & local timestamps for session uptime, trim records, and rotating activity logs (`default-features = false`, `clock`, `std`, `serde`). |
| `serde` | `1.0.230` | `MIT OR Apache-2.0` | Typed serialization/deserialization for schema-versioned `AppConfig` and `SessionPreset` envelopes. |
| `serde_json` | `1.0.157` | `MIT OR Apache-2.0` | Local JSON configuration and validated preset import/export parsing. |
| `slint` | `1.19.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | Native desktop GUI toolkit using `backend-winit` + `renderer-software` (zero Chromium/WebView2, zero GPU VRAM bloat). |
| `slint-build` | `1.19.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | Compile-time `.slint` UI compiler in `build.rs`. |
| `thiserror` | `2.0.21` | `MIT OR Apache-2.0` | Ergonomic `Display` / `Error` implementations for actionable `AppError` variants. |
| `tokio` | `1.54.2` | `MIT` | Background coordinator timer & unbounded MPSC UI command channel (`default-features = false`; **`net` feature disabled**). |
| `tracing` | `0.1.45` | `MIT` | Structured diagnostic and audit instrumentation macros. |
| `tracing-subscriber` | `0.3.24` | `MIT` | Local console/file log formatting and `EnvFilter` level control. |
| `uuid` | `1.29.3` | `Apache-2.0 OR MIT` | Collision-free UUIDv4 identifiers for newly created, duplicated, and imported session presets. |
| `windows` | `0.58.0` *(+ `0.62.2` transitive via `winit`/`slint`)* | `MIT OR Apache-2.0` | Official Microsoft Rust bindings for documented Win32 process, memory, PDH performance counter, DPI, monitor, and window APIs. |

---

## 2. Supply-Chain & Licensing Notes

- **Slint Licensing**: Slint provides dual/triple licensing (`GPL-3.0-only`, `LicenseRef-Slint-Royalty-free-2.0` for free desktop/embedded distribution with attribution, or commercial `LicenseRef-Slint-Software-3.0`). See [Slint Licensing](https://slint.dev/pricing) when redistributing binaries under royalty-free desktop terms vs. GPL-3.0.
- **Zero Network Crates Policy**: `deny.toml` enforces compile-time bans against `reqwest`, `hyper`, `ureq`, `curl`, `isahc`, `surf`, `tungstenite`, `tokio-tungstenite`, and `rusqlite`.
- **Reproducible Lockfile**: `Cargo.lock` is committed to the repository and verified with `--locked` in `.github/workflows/release.yml`.
