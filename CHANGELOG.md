# Changelog

All notable changes to **VeloShot** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.9] - 2026-12-15

### Added
- **Compact Floating History Panel (`CarouselStyle::CompactPanel`):** Added a 4th space-saving history presentation mode (**Compact (Floating Panel)** / **Kompakt (Schwebendes Fenster)**) that opens as a compact, movable, resizable floating window with a responsive multi-column thumbnail grid so most of the desktop stays visible while working, featuring direct drag-and-drop file export, double-click to edit, a compact `n / X` counter badge, keyboard navigation, and a pinned two-tone quick-action footer (localized across all 17 languages).

## [0.2.8] - 2026-12-15

### Fixed
- **Native Snap Autostart (`snap userd --autostart`):** Declared `autostart: io.github.konnospb.VeloShot.desktop` in `snap/snapcraft.yaml`, enabled Snap autostart by default on first launch (`$SNAP_USER_DATA/.config/autostart/io.github.konnospb.VeloShot.desktop` with `Exec=veloshot daemon`, respecting explicit user disable via `Hidden=true`), and unlocked the **Start automatically at login** switch in Preferences under Snap confinement.
- **Hardened Cold-Boot `GlobalShortcuts` Portal Rebinding:** Extended startup portal retry backoff from 13.5 s to 62 s and added staggered post-boot settle rebinds (`+12 s` and `+37 s` with session retry) so Snap global shortcuts reliably survive 25–30 s GNOME 50 / `xdg-desktop-portal-gnome` cold-boot timeouts.
- **Prevent Dev Binary Hijack of GNOME Shortcuts:** `ensure_gnome_shortcut_commands_current()` no longer overwrites `/snap/bin/veloshot` bindings or replaces installed GNOME custom keybindings with local Cargo `target/debug` or `target/release` test binaries.

## [0.2.7] - 2026-12-15

### Changed
- **Smart Monitor-Aware Editor Sizing & Auto-Zoom:** Automatically sizes the editor window to the active monitor (up to 90% width × 88% height) and image aspect ratio on launch: large captures zoom out cleanly so the entire screenshot fits without scrollbars, very small snippets auto-upscale in 25% increments up to 300%, the manual zoom range expands to `15%–400%`, and clicking the zoom readout toggles between `100%` and the initial smart-fit zoom.
- **Prominent Carousel Page Counter (`n / X`):** Added a large translucent pill badge (`n / X`) centered prominently above the active preview across all carousel styles and dock positions, keeping dimensions (`W × H`) clean in the bottom-left metadata strip.
- **Animated Top-Right Shrinking Countdown HUD:** Replaced the small centered countdown pill with a click-through transparent corner HUD showing a large bold digit inside a draining circular ring in the top-right corner that smoothly shrinks on every 1-second beat (`1.0x → 0.40x`), paired with a compact clickable **Cancel** chip below.

## [0.2.6] - 2026-12-14

### Changed
- **Enlarged Gaussian Bell-Curve Carousel & 3 Selectable Carousel Styles:** Enlarged the center peak hero in the default **Bell Curve (Gaussian)** carousel (up to `62%` stage width / `90%` height without an artificial upper pixel clamp for crisp HiDPI display) and added a configurable **Carousel Style** preference (localized in all 17 languages) offering **Bell Curve (Gaussian)** (default), **Hero Fly-Out** (frameless GPU fly-out & return-to-tile animation), and **Classic (No Animation)** (minimal static framed preview + strip with zero animations).

## [0.2.5] - 2026-12-13

### Changed
- **Unified Two-Tone UI Polish & Tactile Feedback:** Streamlined editor sidebar and header buttons to compact flat two-tone styling with subtle group dividers and a left accent strip on the active tool, gave the editor canvas a darker atelier backdrop with drop shadow, upgraded zoom/close/settings icons to full duotone SVGs (`jas-zoom-in`, `jas-zoom-out`, `jas-close`), enlarged the carousel dock buttons in a tinted two-tone glass style with emerald checkmark copy micro-feedback, added smooth thumbnail hover-lift & active glow halo, and added subtle keycap shortcut hints (localized in all 17 languages).
- **Branded Camera-Silhouette Tray Icon:** Redesigned the StatusNotifierItem tray icon into a distinctive camera silhouette in a warm amber-orange to coral (`#ff9a3c` → `#e8590c`) gradient with a top viewfinder prism, crisp white aperture lens ring, and bright `#fff7e6` flash dot (with a `#e03131` crimson countdown badge) for immediate panel recognition at 22×22 px and above.

## [0.2.4] - 2026-12-13

### Fixed
- **Wayland Activation-Token Forwarding over Snap IPC:** Forwarded `XDG_ACTIVATION_TOKEN` / `DESKTOP_STARTUP_ID` over the Snap-private Unix domain socket (`veloshot.sock`) so Snap CLI / shortcut triggers also raise and focus capture overlays cleanly above active windows.

## [0.2.3] - 2026-12-13

### Added
- **Delayed Screenshot Capture with Live Countdown:** Added full timed-snapshot support (`3 s`, `5 s`, `10 s`, or custom `1..=60 s`) across the system tray submenu, main window `adw::SplitButton` popover, overlay mini-bar, Preferences (`custom_delay_secs` and `delayed_capture_mode`), and CLI/IPC (`veloshot capture --delay <SEC>` / `-d <SEC>`, `--fullscreen` / `-f`, `--region`), featuring a live numeric countdown badge in the top-bar tray icon and a cancelable floating countdown pill (localized in all 17 languages).
- **Editor Text Color Picker for Text & Speech Bubbles:** Added customizable text color selection directly inside the inline text/speech-bubble popover (with live canvas preview when editing existing annotations) and as a contextual **Text Color** swatch picker in the editor bottom style bar, while preserving custom text colors across subsequent background fill changes and adapting drop-shadow contrast for dark text on light backgrounds (localized in all 17 languages).

### Changed
- **Smooth Carousel Preview Transitions:** Replaced the instant `gtk4::Picture` swap in the large carousel preview with a 60+ FPS GPU-composited `PreviewCanvas` (`gtk4::Snapshot` + `ScalingFilter::Trilinear`, proper `measure()` natural sizing, dock axis-only expansion, and asynchronous neighbor preloading) featuring a 340 ms smoothstep crossfade and directional glide/scale transition when browsing between screenshots.

### Fixed
- **True 1:1 Per-Monitor Fullscreen Capture Overlays:** Multi-monitor setups now open one native `fullscreen_on_monitor` overlay per display cropped 1:1 to that monitor's exact portal region — eliminating horizontal/vertical squishing on Wayland — with cross-monitor session closing (`Esc` / right-click / selection), per-monitor hover highlighting, `Enter` for active monitor, and `Shift+Enter` for all monitors combined.
- **Cold-Reboot-Proof `Print` Shortcut on Ubuntu GNOME:** Native host GNOME installs now register `veloshot capture` and `veloshot history` directly via `gsd-media-keys` (`gsettings` `custom-keybindings`) — avoiding the cold-boot race in `xdg-desktop-portal-gnome` / GNOME 50 where `GrabAccelerators` silently returns `action_id = 0` before `gnome-shell` finishes initializing — automatically migrating existing `v0.2.0` portal bindings, syncing custom keybinding executable paths on startup, removing conflicting portal entries, and streamlining native GNOME Preferences to 3 rows with inline apply buttons.
- **Wayland Overlay Focus & Stale-Overlay Cleanup on `Print` Shortcut:** Forwarded the caller's Wayland activation token (`activation-token` / `XDG_ACTIVATION_TOKEN` / `DESKTOP_STARTUP_ID`) asynchronously onto the capture overlay window (`set_startup_id`) and closed any pre-existing capture overlay before opening a new one so `Print` via `gsd-media-keys` reliably raises and focuses the overlay above active windows instead of opening behind them.
- **Wayland Portal `WindowIdentifier`, Focus Waiting & Retry Fallback:** Enabled `ashpd` `gtk4` integration to export real Wayland/X11 parent window handles for Screenshot and `GlobalShortcuts` portal dialogs, waited for active window focus before requesting permission (adding a **Try again** button and main-window fallback when launched without arguments), improved descriptive portal error logging (`Other` / code 2 / `AccessDenied`), and skipped `register_host_app` inside strict Snap confinement to eliminate `Registry.Register` AppArmor denials.
- **Hardened `GlobalShortcuts` Portal for Strict Snap Packages:** Added a 10s post-boot settle re-bind plus automatic `Session::Closed` recovery so Snap builds reliably re-arm `Print` even if autostart races desktop initialization or the portal restarts.
- **Snap App Launcher Integration:** Added `desktop: usr/share/applications/io.github.konnospb.VeloShot.desktop` to `snap/snapcraft.yaml` and rewrote the Snap desktop entry `Icon` to `${SNAP}/meta/gui/icon.svg` so `snapd` exports VeloShot cleanly with its icon into the GNOME App Launcher.
- **Reliable `./install-local.sh` Daemon Restart:** Waits cleanly for the previous `veloshot daemon` process to exit before relaunching and starts the new daemon in a clean user systemd unit (`systemd-run --user`, with `env -u SNAP ...` fallback) so terminals inside Snap IDEs never pollute the daemon environment or race over D-Bus name ownership.

## [0.2.0] - 2026-12-06

### Added
- **Live-Growing & Shrinking Transparent Editor Canvas:** Moving or drawing annotations beyond the screenshot edges now dynamically expands (and shrinks back) the virtual canvas live during drag, renders a light/dark gray transparency checkerboard behind the canvas with a subtle screenshot outline, and preserves true alpha transparency on copy/export.
- **Wayland `GlobalShortcuts` Portal Integration:** Registered host app identity (`ashpd::register_host_app`) and added a native `org.freedesktop.portal.GlobalShortcuts` listener plus interactive "Configure in Portal" action in Preferences so global shortcuts work reliably across Wayland desktops and strict Snap packages (localized in all 17 languages).

### Changed
- **Minimum Editor Window Size:** Enforced icon-size-aware minimum editor window dimensions so all sidebar tools and bottom-bar zoom/action buttons stay visible even on tiny screenshots.
- **Portal-First Keyboard Shortcuts UI:** Streamlined Preferences → Keyboard Shortcuts into a clean 1–2 row Portal-first flow on Wayland desktops (showing active portal bindings live, opening the system dialog via a single **Configure…** button, automatically cleaning duplicate legacy GNOME `custom-keybindings`, and keeping manual shortcut fields only as a fallback when no portal is available).
- **Minimalist 2-Color Tray Icon:** Simplified the top-bar tray emblem in `src/tray.rs` to a flat GNOME Blue rounded square with bold white viewfinder corner brackets (removing gradients, the inner aperture ring, and accent dot) for crisp legibility at small panel sizes.
- **Editor Bottom Color & Style Bar:** Moved the editor color palette (left-aligned), stroke/fill/frame/transform controls, and zoom controls (right-aligned) into a clean bottom bar below the canvas, leaving a single uncluttered `HeaderBar` at the top and showing the pixelation strength control contextually only when Pixelate (`9`) is active or selected.
- **Trunk-based workflow:** Removed the long-lived `develop` branch; short-lived branches are merged into `main` via Pull Request. CI now runs once per PR (`pull_request` into `main`) and on `push` to `main`, and Dependabot targets `main`.

### Fixed
- **Editor Left Tool Sidebar Styling:** Removed unintended horizontal `.linked` styling from the vertical tool sidebar so the Pointer/Select button and all other tool buttons share identical rounded styling.
- **Post-Login `GlobalShortcuts` Portal Re-arming:** Persisted portal-configured state (`portal_shortcuts_configured`) and read saved GNOME portal bindings directly so `BindShortcuts` silently re-arms `Print` on daemon startup/reboot even though fresh `xdg-desktop-portal-gnome` sessions return empty `ListShortcuts`, with login retry backoff and live `ShortcutsChanged` sync.
- **Preferences Window on Wayland:** Replaced the parentless `adw::PreferencesDialog` with a singleton-guarded `adw::ApplicationWindow` (`ToolbarView` + `HeaderBar` + `ToastOverlay`), fixing opening Preferences directly from the tray menu or CLI when no other VeloShot window is open.
- **Host vs. Snap Detection:** `is_running_in_snap()` now verifies `SNAP_NAME` and executable path so host binaries launched from Snap terminals/IDEs no longer misread inherited `$SNAP` environment variables (ensuring `veloshot quit`, autostart, and D-Bus forwarding work reliably).

## [0.1.2] - 2026-11-28

### Fixed
- **Snap Strict-Confinement Startup:** Under strict Snap confinement, use `NON_UNIQUE` `GApplication` mode and forward single-instance CLI commands over a Snap-private Unix-domain socket (`$XDG_RUNTIME_DIR/snap.<instance>/veloshot.sock`) instead of claiming a custom session D-Bus service name blocked by AppArmor.
- **Permission Dialog Auto-Sizing:** Replaced fixed-height `StatusPage` sizing in the GNOME screenshot permission dialog with content-driven layout so the Close button is never clipped.

## [0.1.1] - 2026-11-28

### Added
- **Start automatically at login:** New toggle in Preferences (`~/.config/autostart/io.github.konnospb.VeloShot.desktop`, localized in all 17 languages) and default XDG autostart setup in `install-local.sh` (opt-out via `--no-autostart`).
- **CI, Release & Snap Store Automation:** GitHub Actions CI (`rustfmt`, `clippy`, `test`, `build`), automated `v*` release workflow, Snapcraft `core24` build & Snap Store publish workflow, Dependabot, issue/PR templates, and community documentation (`SECURITY.md`, `CONTRIBUTING.md`, `CHANGELOG.md`).

### Changed
- **Cleaner App & Tray Icons:** Simplified the scalable app icon, symbolic icon, and top-bar tray icon to a bold, full-bleed rounded square with crisp viewfinder brackets and centered aperture ring for sharper legibility at small panel sizes.

### Fixed
- **Wayland Portal Permission Flow:** Removed the unintended fallback to GNOME's interactive screenshot tool and instead briefly focus a VeloShot permission window when GNOME requires focus for the one-time system access dialog (showing a clear notice with Close button if permission is denied).
- **Headless `veloshot quit`:** Forward `quit` over GIO D-Bus without initializing GTK4/Libadwaita/GL or spawning the tray service, preventing teardown segmentation faults during `./install-local.sh`.

## [0.1.0] - 2026-11-27

### Added
- **Wayland Region Capture & Floating Mini-Bar:** GPU-rendered fullscreen overlay via `xdg-desktop-portal` (`ashpd`) with 6× live zoom loupe, monitor picker with hover highlight, window picker, 3s/5s capture timers, and movable mini-bar.
- **Interactive 60+ FPS Carousel History:** Large live preview with 60% translucent maximized backdrop, configurable placement (**Top**, **Bottom**, **Center**), keyboard/scroll navigation, and spring-animated **Top ↔ Bottom** FLIP toggle (`F` / `Tab`).
- **Built-in Annotation Editor:** Select/Move (`V`), Rectangle (`1`), Arrow (`2`), Ellipse (`3`), Highlighter (`4`), Freehand (`5`), Numbered Steps (`6`), Text (`7`), Speech Bubble with centered text & auto canvas expansion (`8`), Pixelate (`9`), Spotlight (`0`), Crop (`C`), background fills, 90° rotation & horizontal flip, 10 Beautify gradient frame presets, scalable icon sizes, Undo/Redo, zoom, and Wayland auto-copy.
- **Offline OCR (Optional):** Tesseract text recognition tailored dynamically to all 17 supported UI languages (`tesseract-ocr-<code> + eng`) with one-click installer and setup guide in Preferences.
- **17 European Languages:** Runtime localization with `Auto (System)` detection and instant in-place switching in Preferences.
- **Desktop Integration & Packaging:** Automatic shortcut setup for **GNOME**, **KDE Plasma**, **XFCE**, and **Sway**, PNG/JPEG export with date-first filename patterns, `install-local.sh`, Snap metadata, and bilingual documentation.
