# Antigravity Custom Theme Mod — Tawa Rust Edition (Cross-Platform Fork)

A prebuilt dynamic wallpaper, Boot HUD, and frosted-glass UI customizer for **Antigravity** that works **without modifying core application files (`app.asar`)**. This **Tawa Rust Edition** replaces the old Node.js daemon, Python bundler, and VBS scripts with two native cross-platform binaries (`agy-theme` and `agy-theme-daemon`; `.exe` on Windows) featuring ultra-low idle RAM usage and on-demand resource loading (**Lazy HTTP**).

![Antigravity Custom Theme Preview](docs/demo.webp)

---

## One-Prompt AI Install (Windows / Linux / macOS)

Paste this prompt directly into Antigravity (or your coding agent) so it installs, configures auto-start, and verifies everything automatically for your OS:

```text
Clone https://github.com/fahmi0812/Agikit-Thema, read README.md and SKILL.md, and install this custom theme for Antigravity on my current OS:
- On Windows: run `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\install-win.ps1`
- On Linux or macOS: run `bash scripts/install-unix.sh`
Both installers automatically download SHA256-verified prebuilt release binaries (and fall back to `cargo build --release` if needed). After install, tell me how to restart Antigravity for my OS (Windows: System Tray -> Quit then reopen; Linux: close and reopen from launcher or run `antigravity --remote-debugging-port=0`; macOS: Cmd+Q then `open -a Antigravity --args --remote-debugging-port=0`), and once Antigravity is back up, verify with `agy-theme verify`.
```

### Quick Install Matrix

| Platform | Clone & Install Command | First-Time Antigravity Restart |
|---|---|---|
| **Windows (`x86_64`)** | `git clone https://github.com/fahmi0812/Agikit-Thema.git && cd Agikit-Thema && powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\install-win.ps1` | Right-click System Tray icon → **Quit**, then reopen from Start Menu / Desktop |
| **Linux (`x86_64`, `glibc >= 2.35`)** | `git clone https://github.com/fahmi0812/Agikit-Thema.git && cd Agikit-Thema && bash scripts/install-unix.sh` | Close Antigravity and reopen from your app launcher (or run `antigravity --remote-debugging-port=0`) |
| **macOS (`arm64` / `x86_64`)** | `git clone https://github.com/fahmi0812/Agikit-Thema.git && cd Agikit-Thema && bash scripts/install-unix.sh` | Quit (`Cmd+Q`), then run `open -a Antigravity --args --remote-debugging-port=0` |

> **Upstream Credits & License (MIT):**
> - Cross-platform & optimized fork maintained at [fahmi0812/Agikit-Thema](https://github.com/fahmi0812/Agikit-Thema) (MIT License), forked from [tarsisius-nanda/antigravity-custom-theme-mod](https://github.com/tarsisius-nanda/antigravity-custom-theme-mod)
> - Forked and adapted from [furinamikuvn/antigravity-custom-theme-mod](https://github.com/furinamikuvn/antigravity-custom-theme-mod) (MIT License)
> - Originally based on [giakiet22102006/antigravity-custom-theme-skill](https://github.com/giakiet22102006/antigravity-custom-theme-skill) (MIT License)
>
> **Performance & Cross-Platform Enhancements in `fahmi0812/Agikit-Thema`:**
> - **Cross-Platform Installers & Hardening (`src/installer.rs`, `src/paths.rs`, `src/sys.rs`, `scripts/`):** Fail-closed `SHA256SUMS.txt` binary verification with automatic `cargo build --release` fallback, Linux user-scoped `.desktop` copy-override + XDG `systemd --user` + `XDG_CONFIG_HOME`/Snap `DevToolsActivePort` discovery, macOS `launchctl bootout`/`bootstrap` LaunchAgent + XML-safe plist generation, Unix `SIGHUP` ignore & PID overflow guards, and English `agy-theme.bat`.
> - **Rust Daemon, Config & WebSocket (`src/ws.rs`, `src/config.rs`, `src/daemon.rs`):** 4 KiB buffered WebSocket frame reads with read-timeout state tracking, serialized atomic config updates (`CONFIG_LOCK` + unique temp files + corrupt-file protection + dirty-only writes), and shared `Arc<String>` single-escape CDP payload broadcast on hot-reload.
> - **Rust HTTP Media Server (`src/media.rs`):** RFC 9110 `ETag` / `304 Not Modified` validation, strict `immutable` caching for versioned `dist/` lazy bundles, lightweight `MAX_CONCURRENT_CONNS = 32` concurrency cap (`503` backpressure), 2-pass size-bucketed media dedup (skipping MD5 for unique file sizes), deferred-delete lazy MD5, and single-buffer 64 KiB file streaming.
> - **Electron JS Runtime (`engine/core.js`, `engine/studio.js`, `engine/boot.js`, `engine/reveal.js`):** Split dynamic slider `<style>` sheet with rAF-coalesced slider fast-path, `0` `:has()` / `0` live `backdrop-filter: blur(...)` / `0` `will-change: transform`, Agy-owned MutationObserver filtering & cached DOM/greeting refs, deterministic `<video>` decoder & `AudioContext` teardown, and `document.hidden` short-circuiting during sketch reveal.
>
> **Enhancements inherited from `tarsisius-nanda/antigravity-custom-theme-mod`:**
> - **Full English UI:** Translated the Custom Theme Studio modal and Boot HUD sequences into English.
> - **Instant ON / OFF Toggle:** Added a one-click `ON` / `OFF` pill in the left sidebar and a master switch in Custom Theme Studio so you can revert to the default Antigravity UI anytime while preserving all presets and settings.
> - **Antigravity v44+ Sidebar Compatibility:** Updated sidebar button injection to anchor cleanly under `Plugins` / `Automations` as well as `Customizations`.

---

## Architecture Overview

The system operates with two decoupled layers to remain resilient across Antigravity updates:

1. **Rust Background Daemon & Local HTTP Media Server (`src/daemon.rs`, `src/media.rs`, `agy-theme-daemon` / `agy-theme-daemon.exe`):**
   - Compiled natively for Windows (`windows_subsystem = "windows"` — zero console windows), Linux (`systemd --user`, `SIG_IGN` on `SIGHUP`, detached process group), and macOS (`LaunchAgent`), requiring **no Node.js, Python, or `wscript.exe`** at runtime.
   - Automatically detects Antigravity's `DevToolsActivePort` (including `AGY_PORT_FILE`, `XDG_CONFIG_HOME`, Snap, macOS `Application Support`, and Windows `%APPDATA%`), attaches only to valid UI pages (`https://127.0.0.1:*`, `workbench`, `launchpad`), and ignores local dev servers (`http://127.0.0.1:*`).
   - Enables `Page.setBypassCSP({ enabled: true })`, omits `Runtime.enable` to minimize V8 heap retention, and cleans up old `Page.removeScriptToEvaluateOnNewDocument` hooks before reloading.
   - Runs a pure-Rust HTTP Media Server (`std::net::TcpListener`) on `127.0.0.1:47821` (configurable via `AGY_MEDIA_PORT`) serving `/assets/*`, `/user_media/*`, and `/engine/*` in 64 KiB streams with `ETag`/`304`, `Range 206` video seeking, `/user_media_list`, `POST /upload` (64 KiB streaming MD5 deduplication), and `POST /delete_media`.
   - Watches `dist/theme_payload.js` by `(modified, len)` for instant hot-reload and persists settings atomically to `theme_config.json` via `Runtime.addBinding` (`agySaveThemeConfig`), syncing across open windows.

2. **Runtime Theme Engine (`engine/core.js`, `engine/studio.js`, `engine/boot.js`, `engine/reveal.js`) & Lazy HTTP Builder (`src/builder.rs`):**
   - `agy-theme build` compiles `themes/themes.json` + `engine/core.js` into a compact `dist/theme_payload.js` while keeping wallpapers, MP4 videos, starfield images, Mali WOFF2 fonts, and voice files served lazily over local HTTP.
   - Maintains **0 global `:has()`** selectors, **0 global live `backdrop-filter: blur(...)`** rules, and **0 `will-change: transform`** rules, using `ResizeObserver`, LRU-managed `blob:` URLs, automatic `<video>` pause on `document.hidden`, and offscreen canvas pre-baked glass blur (`syncPrebakedGlass`).

---

## Key Features

- **Instant ON / OFF Toggle:** Switch between your custom theme and the stock Antigravity UI anytime from the sidebar `ON`/`OFF` pill or the Studio header switch without losing your saved configuration.
- **Separate Static Image & Live Video Modes:** Manage uploaded static images and video backgrounds separately with previews and one-click library deletion.
- **Built-in Presets:** Includes `Gemini-chan Live` (`themes/assets/wallpapergeminichan.mp4`), `Furina Live` (`themes/assets/furina-bg.mp4`), `WLOP Cosmic`, and `Midnight Obsidian`.
- **Sketch → Bloom Reveal:** Extracts contours directly from the active video frame or wallpaper with multi-channel edge detection and smooth curve rendering.
- **Boot HUD Sequence:** Starfield startup sequence with optional Arisu-Tawa voice clips, toggleable or replayable anytime from Custom Theme Studio.
- **Custom Greetings:** Display custom rotating greetings on empty conversation screens with bundled offline Mali fonts.
- **Task Completion Voice:** Supports multiple audio files (`.mp3`, `.wav`, `.ogg`, `.m4a`, `.aac`, `.flac`), playing a random clip when an agent task completes and disposing the audio object immediately afterward.
- **Chat & Avatar Customization:** Customize the composer frame, user chat bubbles, User/Agent avatars (auto-compressed to WebP), background dimming, and frosted glass blur intensity.

---

## Requirements

- **Antigravity** running with a CDP debugging port (`DevToolsActivePort`; `install` automatically patches `--remote-debugging-port=0` onto Windows `.lnk` shortcuts and Linux user `.desktop` copy-overrides).
- **Runtime (Windows / Linux / macOS):** Only the compiled release binaries (`agy-theme` + `agy-theme-daemon`; `.exe` on Windows) — **no Node.js or Python required at runtime**.
- **Building from source (optional / fallback):** Rust toolchain (`cargo` / `rustc`) + platform C linker (`build-essential` / `gcc` on Linux, Xcode Command Line Tools on macOS, MSVC or GNU toolchain on Windows).

---

## Installation & Usage

### Windows (`x86_64`)

1. **Automated Install (Recommended — downloads SHA256-verified prebuilt binaries, falls back to `cargo build --release`):**

```powershell
git clone https://github.com/fahmi0812/Agikit-Thema.git
cd Agikit-Thema
powershell -NoProfile -ExecutionPolicy Bypass -File ".\scripts\install-win.ps1"
```

Useful installer flags:
- Re-download latest verified release binaries: `powershell -NoProfile -ExecutionPolicy Bypass -File ".\scripts\install-win.ps1" -Update`
- Force local build from source: `powershell -NoProfile -ExecutionPolicy Bypass -File ".\scripts\install-win.ps1" -FromSource`
- Interactive Windows CLI launcher menu: double-click or run `.\agy-theme.bat` (or `.\agy-theme.bat install`).

2. **Manual SHA256-Verified Download (Optional):**

```powershell
New-Item -ItemType Directory -Force -Path ".\target\release" | Out-Null
$base = "https://github.com/fahmi0812/Agikit-Thema/releases/latest/download"
Invoke-WebRequest -Uri "$base/SHA256SUMS.txt" -OutFile ".\target\release\SHA256SUMS.txt" -UseBasicParsing
Invoke-WebRequest -Uri "$base/agy-theme-windows-x86_64.exe" -OutFile ".\target\release\agy-theme.exe" -UseBasicParsing
Invoke-WebRequest -Uri "$base/agy-theme-daemon-windows-x86_64.exe" -OutFile ".\target\release\agy-theme-daemon.exe" -UseBasicParsing
Get-FileHash ".\target\release\agy-theme.exe", ".\target\release\agy-theme-daemon.exe" -Algorithm SHA256
# Verify hashes against .\target\release\SHA256SUMS.txt before running:
.\target\release\agy-theme.exe install
```

3. **Restart Antigravity & Verify:**
   - **Quit Antigravity completely** (right-click the System Tray icon → **Quit**) and reopen it from your Desktop or Start Menu so `--remote-debugging-port=0` takes effect.
   - Check status and live injection:

```powershell
.\target\release\agy-theme.exe status
.\target\release\agy-theme.exe verify
.\target\release\agy-theme.exe themes
```

---

### Linux (Pop!_OS 22.04+, Ubuntu 22.04+, Debian 12+, Fedora 36+, Arch)

Prebuilt binaries target `x86_64` Linux (`glibc >= 2.35`). Older distros or `ARM64` (`aarch64`) automatically fall back to `cargo build --release`.

1. **Automated Install:**

```bash
git clone https://github.com/fahmi0812/Agikit-Thema.git
cd Agikit-Thema
bash scripts/install-unix.sh
```

What `install` does on Linux:
- Downloads and verifies `agy-theme-linux-x86_64` & `agy-theme-daemon-linux-x86_64` against `SHA256SUMS.txt` (or builds via `cargo build --release` if unavailable).
- Registers and starts the user systemd unit at `${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/antigravity-custom-theme.service`.
- Creates a **user-scoped `.desktop` copy-override** in `${XDG_DATA_HOME:-$HOME/.local/share}/applications/` (no `sudo`/root required) adding `--remote-debugging-port=0` while never overwriting existing custom `.desktop` files you maintain manually.

Useful installer flags:
- Update to latest verified prebuilt binaries: `bash scripts/install-unix.sh --update`
- Force local build from source: `bash scripts/install-unix.sh --from-source`
- Run foreground without systemd: `bash scripts/install-unix.sh --foreground`

2. **Restart Antigravity & Verify:**
   - Close Antigravity completely and reopen it from your application launcher, or launch from terminal:

```bash
antigravity --remote-debugging-port=0
```

   - For Flatpak, AppImage, or custom profile directories where `DevToolsActivePort` lives outside `${XDG_CONFIG_HOME:-$HOME/.config}/antigravity` or Snap, point the daemon to it via:

```bash
export AGY_PORT_FILE="/path/to/DevToolsActivePort"
```

   - Verify live CDP injection:

```bash
./target/release/agy-theme status
./target/release/agy-theme verify
./target/release/agy-theme themes
```

---

### macOS (Apple Silicon `arm64` & Intel `x86_64`, macOS 11+)

1. **Automated Install:**

```bash
git clone https://github.com/fahmi0812/Agikit-Thema.git
cd Agikit-Thema
bash scripts/install-unix.sh
```

What `install` does on macOS:
- Downloads and verifies `agy-theme-macos-arm64` or `agy-theme-macos-x86_64` (and matching daemon) against `SHA256SUMS.txt`, removes `com.apple.quarantine`, or falls back to `cargo build --release`.
- Installs and loads `~/Library/LaunchAgents/io.antigravity.custom-theme.plist` via `launchctl bootout` / `launchctl bootstrap`.
- Useful flags: `bash scripts/install-unix.sh --update` or `bash scripts/install-unix.sh --from-source`.
- *(If you download binaries manually via a web browser instead of `scripts/install-unix.sh`, clear Gatekeeper quarantine first: `xattr -d com.apple.quarantine target/release/agy-theme target/release/agy-theme-daemon`.)*

2. **Restart Antigravity & Verify:**
   - Quit Antigravity (`Cmd+Q`), then launch with remote debugging enabled:

```bash
open -a Antigravity --args --remote-debugging-port=0
```

   - Check status and live CDP injection:

```bash
./target/release/agy-theme status
./target/release/agy-theme verify
./target/release/agy-theme themes
```

---

### Expected `verify` Output

A healthy `verify` run outputs `PASS` with `themeActive: true`, `hasSelectorCount: 0`, `hasLiveBlurRule: false`, `settingsTriggerPresent: true`, and `composerPresent: true`. Click **Custom theme** in the left sidebar to open Custom Theme Studio, or click the **`ON` / `OFF`** pill on that row to toggle back to the default UI anytime.

---

## Uninstall

Stops the background daemon, removes auto-start services, and restores the stock UI on all open Antigravity windows:

- **Windows:**
  ```powershell
  .\target\release\agy-theme.exe uninstall
  ```
  *(To also remove `--remote-debugging-port=0` from your `Antigravity.lnk` shortcuts, clear it manually from the shortcut Properties.)*

- **Linux:**
  ```bash
  ./target/release/agy-theme uninstall
  ```
  *(Stops and disables `systemd --user` unit and automatically removes only the `.desktop` copy-overrides in `~/.local/share/applications/` tagged as managed by `agy-theme`, leaving your own custom `.desktop` files untouched.)*

- **macOS:**
  ```bash
  ./target/release/agy-theme uninstall
  ```
  *(Runs `launchctl bootout` on `~/Library/LaunchAgents/io.antigravity.custom-theme.plist` and removes the plist.)*

---

## Directory Structure

```text
.
├── .github/workflows/
│   ├── ci.yml                 # Cross-platform CI matrix (Linux, macOS, Windows: clippy, tests, JS syntax)
│   └── release.yml            # Multi-OS release build & SHA256SUMS.txt publisher
├── src/
│   ├── lib.rs                 # Core library & UTC timestamp helper
│   ├── main.rs                # agy-theme CLI (build, daemon, start, stop, status, install, uninstall, verify, themes)
│   ├── bin/daemon.rs          # Silent background binary agy-theme-daemon
│   ├── builder.rs             # Lazy HTTP payload compiler (themes.json + core.js -> dist/theme_payload.js)
│   ├── media.rs               # Pure-Rust HTTP Media Server (ETag/304, Range 206, 64 KiB streaming MD5 upload, delete_media)
│   ├── daemon.rs              # CDP session manager, file watcher (mtime, size), Arc hot-reload broadcast
│   ├── cdp.rs                 # HTTP /json, Antigravity target filter, evaluate_once, verify_live
│   ├── ws.rs                  # Pure-Rust RFC 6455 WebSocket client (4 KiB buffered reads)
│   ├── config.rs              # Serialized atomic theme_config.json read/merge & daemon.log rotation
│   ├── installer.rs           # Windows Task Scheduler / .lnk, macOS LaunchAgent, Linux systemd & .desktop copy-override
│   ├── md5.rs                 # Streaming RFC 1321 MD5
│   ├── paths.rs               # Root, XDG/Snap/macOS/Windows DevToolsActivePort & sibling binary discovery
│   └── sys.rs                 # Win32 / Unix PID guards, SIGHUP ignore, memory stats, working-set trim, detached spawn
├── tests/
│   └── integration_tests.rs   # CLI, Lazy HTTP builder, HTTP ETag/Range/upload/delete, CDP, config/MD5, installer SHA256 tests
├── engine/
│   ├── core.js                # Runtime theme engine, ON/OFF toggle, dynamic slider sheet & metrics
│   ├── studio.js              # Custom Theme Studio modal UI
│   ├── boot.js                # Starfield Boot HUD sequence
│   └── reveal.js              # Sketch -> Bloom canvas reveal
├── scripts/
│   ├── install-win.ps1        # Windows installer wrapper (SHA256-verified prebuilt + cargo fallback)
│   └── install-unix.sh        # Linux / macOS installer wrapper (SHA256-verified prebuilt + cargo fallback)
├── themes/
│   ├── themes.json            # 4 built-in theme presets
│   ├── assets/                # Videos, posters, Mali WOFF2 fonts, and default voice assets
│   └── user_media/            # User-uploaded media
├── docs/
│   └── demo.webp              # Preview animation
├── references/
│   └── theme-schema.md        # themes.json schema reference
├── agy-theme.bat              # Interactive English Windows CLI launcher
├── Cargo.toml                 # Crate definition & release profile
├── SKILL.md                   # Skill specification
└── LICENSE                    # MIT License
```
