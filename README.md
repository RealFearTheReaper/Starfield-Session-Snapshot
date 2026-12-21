<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/workflow-dark.svg">
  <img alt="Starfield Session Snapshot automatic exit capture and privacy-scrubbed bundle workflow" src="assets/workflow-light.svg" width="100%">
</picture>

# Starfield Session Snapshot

A lightweight, cross-platform desktop tray app that saves compact troubleshooting snapshots every time Starfield closes. It captures clean exits, `Alt+F4`, console `qqq`, and crashes to desktop (CTDs). Works with any Starfield setup—including Mod Organizer 2, Vortex, Creations, Xbox Game Pass, or manual installs.

## Features

- **Cross-platform native binary:** Single Rust executable with zero runtime dependencies for Windows, Linux/SteamOS (Steam Deck / Proton), and macOS (CrossOver / Whisky).
- **Works with any mod setup:** Supports **Mod Organizer 2** (reconstructs your virtual `Data` layer from `ModOrganizer.ini`, `modlist.txt`, profile INIs/plugins, and `overwrite/` even after USVFS unmounts), **Vortex** (multi-manifest `vortex.deployment*.json` discovery, file-to-mod provenance, and read-only NTFS junction deduplication), **Creations**, **Xbox Game Pass**, and **manual installs**.
- **Quiet system tray & GUI:** Runs silently in the background with one-click **Bundle Latest Session (.zip)**, **Collect Snapshot Now**, and a 4-tab settings and session manager.
- **Non-intrusive update checks:** Checks GitHub Releases at most once every 24 hours with ETag caching and zero telemetry (opt-out anytime in **Setup & Paths**), showing verified status timestamps, release notes previews, and one-click browser downloads without background CPU drain.
- **Deduplicated runtime telemetry:**
  - Freshness-guarded Papyrus digest (`[Papyrus] bEnableLogging=1` check, stack-frame script attribution, VM freeze/thaw counts, stack-dump tallies).
  - Hash-fingerprinted environment snapshots (`env_snapshots/`) and UTC-normalized `env_diff.json` tracking plugins, `.ba2` archives, game-root loader/upscaler DLLs, Address Library bins, layered custom INI/TOML settings, SFSE DLLs, and tracked loose files.
  - `StarfieldEngineFixes.ini` crash log discovery with automatic filtering of benign `CrashHandler installed`-only `_crash.log` files.
- **Tool-agnostic media helper:** Links screenshots and clips captured during your session from Steam, Xbox Game Bar, NVIDIA ShadowPlay, AMD ReLive, OBS, ShareX, or any custom folder. Optional FFmpeg slicing runs only if FFmpeg is already installed.
- **Built-in storage cleanup:** Handles automatic archiving (`archive/*.zip`), age/count/disk-cap pruning, session pinning, and orphan environment-snapshot cleanup.
- **Privacy and share-safe bundles:** Always redacts API keys and tokens. Local snapshots keep full paths by default (with an optional scrub toggle), while one-click `.zip` bundles replace your OS username with `<USER>` for safe Discord or Nexus sharing.

## Quick Start

1. Download the release archive for your OS from [GitHub Releases](https://github.com/RealFearTheReaper/Starfield-Session-Snapshot/releases) (or Nexus Mods) and extract `sf-snapshot`.
2. Launch `sf-snapshot`. It auto-detects your Starfield install, mod manager, and capture folders.
3. Check your paths in **Setup & Paths**, optionally enable **Start automatically on OS login**, and close the window to keep it in the system tray.
4. Play Starfield normally. When you exit, a compact snapshot is saved automatically. Click the tray icon and choose **Bundle Latest Session (.zip)** whenever you want to share a session.

## Headless CLI & Steam Deck Launch Wrapper

```bash
# Auto-detect paths and create config.toml
sf-snapshot --init

# Collect a snapshot immediately
sf-snapshot --collect --force

# Export a privacy-scrubbed .zip of your latest session
sf-snapshot --zip-latest

# Steam Launch Options (zero background daemon — runs right after Starfield exits)
/path/to/sf-snapshot --wrap -- %command%
```

## Security & Antivirus Transparency

Newly built unsigned executables can trigger heuristic antivirus warnings on Nexus Mods. Every release is kept verifiable:

- Release binaries are compiled strictly in public **GitHub Actions** workflows (never packed with UPX or obfuscated).
- Every release ships with `SHA256SUMS.txt` and GitHub build provenance attestations.
- The app never spawns hidden PowerShell or `cmd.exe` shells. Windows login autostart uses the standard per-user `HKCU\...\Run` registry key.

## Building from Source

```bash
# Linux (Debian/Ubuntu) GUI/tray build dependencies:
sudo apt-get install -y pkg-config libgtk-3-dev libayatana-appindicator3-dev libxdo-dev

cargo test --workspace
cargo build --release
```

## License

MIT — see [LICENSE](LICENSE).
