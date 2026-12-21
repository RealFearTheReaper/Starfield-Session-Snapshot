# Changelog

All notable changes to Starfield Session Snapshot are documented in this file.

## [v0.3.0] - 2026-12-20

### Added
- **Quiet GitHub Releases Update Checker (`sf-snapshot-core`, `sf-snapshot`):** Added an opt-out 24-hour startup and manual update checker using synchronous `ureq` (`rustls` + `gzip`) with persistent `If-None-Match` ETag caching (`update_state.json`), a zero-rate-limit `HEAD /releases/latest` redirect fallback on HTTP `403`/`429`, pure-Rust SemVer comparison, OS release-archive matching, and zero telemetry.
- **Low-Noise Update UX & Verified Timestamp Provenance (`sf-snapshot`):** Added an **UPDATES** card in **Setup & Paths** (startup opt-out toggle, manual **Check for Updates Now** with a live 60-second anti-spam countdown, `Up to date` verified local/UTC timestamp badge, and skipped-version reset), a status-bar `Update vX.Y.Z` pill, a dismissible **Update Available** release-notes modal with direct browser download and **Skip This Version**, and a diff-cached tray menu action while preserving `0%` CPU minimized tray idle (`Duration::MAX`).

### Fixed
- **Ephemeral Status-Bar Toast & Tray Restore State Hygiene (`sf-snapshot`):** Replaced the static `status_toast` string with a TTL- and sequence-tracked `StatusToast` so background completions (`push_log`), cooldown expirations, and close-to-tray / tray-restore cycles clear transient banners cleanly instead of shadowing live status messages.

## [v0.2.3] - 2026-12-17

### Fixed
- **Session Card Button Hover & Click Handling (`sf-snapshot`):** Replaced post-`Frame` `card_resp.interact(egui::Sense::click())` with `UiBuilder::new().sense(egui::Sense::click())` so session cards no longer intercept hover, tooltips, or clicks on `Export .zip`, `Open`, `Attach Media...`, `Pin`, and `Delete` under `egui 0.38.1`. Added a headless `egui::Context` pointer-click regression test (`test_session_card_buttons_receive_clicks_without_card_stealing`).
- **Windows Compiler Warning (`sf-snapshot`):** Gated `candidate_matches_target` in `watcher.rs` with `#[cfg(any(not(windows), test))]` to silence the Windows non-test `dead_code` warning.

## [v0.2.2] - 2026-12-16

### Added
- **Multi-Manifest Vortex Discovery (`sf-snapshot-core`):** Discovers and merges all `vortex.deployment*.json` manifests across game root and `Data/` with merged mod/file counts, `deploymentMethod`, and per-file `vortex_mod` provenance.
- **Expanded Environment & Diff Parity (`sf-snapshot-core`):** Captures `Data/*.ba2` archives, game-root loader/proxy/upscaler DLLs with PE `FileVersion`, Address Library `versionlib-*.bin` files, redacted `Starfield.ini` and `Data/SFSE/sfse.ini`, layered `StarfieldEngineFixesCustom.ini` and generic SFSE `*Custom*`/`*User*` overrides, recursive `Data/SFSE/Plugins/` scanning with compact redacted INI/TOML settings, and expanded tracked loose asset folders (`Geometries`, `Materials`, `Vis`, `Seq`, `LODSettings`).

### Changed
- **Upgraded `eframe` `0.38.1` & Zero-Wakeup Tray Idle (`sf-snapshot`):** Upgraded `eframe` from `0.31` to `0.38.1` onto `App::logic` + `App::ui`, skipping UI rendering and repaints when hidden in the tray, relaxing visible idle polling to `2000 ms`, adding event-driven watcher wakeups, deduplicating tray menu updates, and switching Windows process polling to `ProcessRefreshKind::nothing()`.
- **Canonical Repository Metadata:** Updated repository links and macOS LaunchAgent identifier to `RealFearTheReaper/Starfield-Session-Snapshot`.

### Fixed
- **Vortex `My Games\Data` Junction Deduplication (`sf-snapshot-core`):** Canonicalizes `Documents/My Games/Starfield/Data` read-only against `<GameRoot>/Data` to skip duplicate NTFS junction/symlink walks and preserve 1x loose-asset counts and `GameData` source attribution.
- **Windows Tray CPU Spin & Black-Window Restore (`sf-snapshot`):** Fixed close-to-tray `ControlFlow::Poll` CPU spin and the `--minimized` / tray-restore solid-black client area bug via Frame-1 hide suppression, OS activation/restore reconciliation, post-show repaint bursts, and `BG_CANVAS` clear color.
- **Linux/Proton Process Detection (`sf-snapshot`):** Enabled cached `cmdline` refresh (`UpdateKind::OnlyIfNotSet`) on non-Windows targets for reliable `wine64-preloader` detection of `Starfield.exe`.

## [v0.2.1] - 2026-12-12

### Added
- **Full `Papyrus.0.log` Capture (`sf-snapshot-core`, `sf-snapshot`):** Added `capture_full_papyrus_log` (default `true`, backward-compatible with existing `config.toml` files) and a **Setup & Paths** toggle (`Capture full Papyrus.0.log (alongside digest)`). Fresh logs are copied to `logs/Papyrus.0.log` alongside `papyrus_digest.md` with a line-aligned `50 MB` safety cap, manifest truncation notes, always-on secret redaction, and `.zip` export inclusion.
- **Intact Structured `.jsonl` Telemetry Capture (`sf-snapshot-core`):** Structured `.jsonl` logs under `SFSE\Logs\` (including `RuntimeInspector_*.jsonl`) and plugin/mod log folders now bypass the `256 KB` text tail cap, using a line-boundary-safe `16 MB` ceiling with always-on secret redaction, JSON-safe username scrubbing during `.zip` export, and full bundle inclusion.
- **Session Telemetry Indicators & Wide Desktop Inspector (`sf-snapshot`):** Added quiet session-card indicators (`Full Papyrus`, `.jsonl` file counts, and `Capped` notices), watcher completion summaries for full Papyrus and `.jsonl` telemetry, a wide-window (`>= 1060px`) **Session Inspector** side pane, and `Up`/`Down`/`Enter`/`Esc` keyboard navigation in **Sessions**.

### Changed
- **Responsive Multi-Viewport Desktop Layouts (`sf-snapshot`):** Upgraded **Setup & Paths**, **Media Helper**, and **Storage & Privacy** to balanced 2-column desktop layouts at wide widths (`1280x800`), flattened nested list-item boxes into unified recessed lists, anchored **Collect Now** and **Bundle Latest (.zip)** cleanly in the top bar, switched numeric controls to monospace tabular numerals, and raised status-bar typography to `11.5px`.

### Fixed
- **Actionable Error Recovery & Modal Polish (`sf-snapshot`):** Added an inline error banner with **Open Setup**, **Retry**, and **Dismiss** controls (plus a clickable `Error · Check Setup` status pill) when collection fails, added recovery actions to the **Snapshot Failed** modal without allowing error suppression, eliminated mid-date session ID wrapping in confirmation/summary modals, hid the empty-state filter bar, tightened `720x540` vertical spacing so **Log Capture** renders unclipped, and fixed the custom redaction tooltip placeholder (`<REDACTED>`).

## [v0.2.0] - 2026-12-10

### Added
- **Widened SFSE & Mod Log Capture (`sf-snapshot-core`):** Added SFSE loader error extraction, recursive `Data\SFSE\Plugins` log collection, game-root and generic mod logs, Papyrus user logs, console history, `256 KB` log tail capping, `jsonl`/`csv` bundle inclusion, and `sfse_loader.log` mtime session anchoring with 7 new unit tests.
- **Sessions Quick-Filter & Shortcuts:** Added 1-click filter chips (`All`, `Pinned`, `Crashes`, `ZIP`), live mono summary strip, `Ctrl+F` filter focus shortcut, and offline `egui-wgpu` headless screenshot audit harness (`ui_audit.rs`).

### Fixed
- **Desktop UI/UX Polish (`sf-snapshot`):** Replaced missing-glyph status dots with vector-painted `draw_status_dot` indicators, fixed `720x540` top-bar and session-card badge/MB overlaps with fixed `76px` tabular columns and height-bounded RTL rows, expanded crushed `Setup & Paths` inputs to full card width, locked opaque modal surfaces with `alpha=178` scrims and safe `Cancel` focus in `DeleteConfirmState`, and cleared 18 pre-existing clippy warnings.
## [v0.1.2] - 2026-12-05

### Added
- Contextual tooltips across all tabs, toolbar buttons, settings, disabled controls, and modals (with keyboard shortcut hints and full-path hover previews).
- Custom Starfield-inspired space-navy dark theme (`egui::Visuals`) with clear surface elevation, cyan primary actions, amber warnings, and subtle danger styling.
- Destructive **Delete Session Permanently?** confirmation modal with dimmed backdrop and `Escape` dismissal across all modals.
- In-app **Pause / Resume** watcher toggle, colored status indicator dot, **Open Folder** button, and live session filter box on the **Sessions** tab.
- **Extra Custom Redaction Terms** list display with per-term removal and `Enter`-to-submit support (also added to **Optional Companion Processes**).
- Per-path **Reset to Auto (`×`)** buttons in **Setup & Paths** and keyboard shortcuts (`Ctrl+1..4`, `Ctrl+Shift+C`, `Ctrl+E`, `Ctrl+O`, `Ctrl+P`, `Ctrl+R`/`F5`, `Esc`).

### Fixed
- Removed the obsolete **Include media in ZIP** checkbox on the **Sessions** tab (replaced by the safe unchecked-by-default export media picker) and persisted the **Scrub OS username paths in ZIP** toggle to `config.toml`.
- Aligned all settings forms in **Setup & Paths**, **Media Helper**, and **Storage & Privacy** using `egui::Grid` and wrapped every tab in `ScrollArea::vertical()` so nothing clips at smaller window heights.
- Unified top-bar **Collect Now** with the tray collection popup and disabled it while a collection is running to prevent overlapping runs.
- Upgraded the **Sessions** empty state into a centered callout card and disabled **Bundle Latest (.zip)** when no active sessions exist.

## [v0.1.1] - 2026-12-05

### Added
- **Browse...** file picker button next to **Optional Companion Processes** in **Setup & Paths** so users can select an `.exe` directly without typing paths or process names manually.

### Fixed
- Companion process detection now normalizes full file paths (e.g., `C:\...\Helper.exe`) to executable names automatically so both browsed/pasted paths and bare process names match running processes reliably.

## [v0.1.0] - 2026-12-04

### Added
- Cross-platform Rust core (`sf-snapshot-core`) supporting Windows, Linux/SteamOS (Proton), and macOS (Wine/CrossOver).
- Auto-discovery for Steam (`libraryfolders.vdf`), Xbox Game Pass, Proton prefixes (`1716740`), Mod Organizer 2 (including USVFS virtual layer reconstruction after game exit), Vortex, and direct installs.
- Pure-Rust PE `FileVersion` / `ProductVersion` reader for `Starfield.exe` and SFSE DLLs across all operating systems.
- Freshness-guarded Papyrus log deduplicator (`[HH:MM:SS]` and `[MM/DD/YYYY - HH:MM:SSAM/PM]`, stack-frame attribution, VM freeze/thaw counts, stack-dump tallies).
- Hash-fingerprinted environment snapshots (`env_snapshots/`) and UTC-normalized `env_diff.json`.
- `StarfieldEngineFixes.ini` crash log discovery with benign `CrashHandler installed`-only `_crash.log` filtering.
- Tool-agnostic media helper matching screenshots and clips by session timestamp window, with optional FFmpeg clip slicing and manual GUI attachment.
- Persistent system-tray icon and lightweight `egui` GUI (Sessions, Setup & Paths, Media Helper, Storage & Privacy).
- Three-tier retention manager (active count/age, auto-archive to `archive/*.zip`, auto-delete by count/age/disk cap, Pin protection, orphan snapshot GC).
- Always-on secret/token redaction, opt-in local snapshot username scrubbing, and default-on username scrubbing for shareable `.zip` bundles.
- Headless CLI (`--collect`, `--zip-latest`, `--init`, `--watch`, `--wrap -- %command%`) and native OS autostart registration.
