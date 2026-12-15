# VeloShot

[![CI](https://github.com/KonnosPB/VeloShot/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/KonnosPB/VeloShot/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

![VeloShot Banner](data/branding/store-banner.png)

[Deutsch](#deutsch) · [English](#english)

---

## Deutsch

Ein schnelles, flüssiges Screenshot-Werkzeug in **Rust** mit **GTK4 + Libadwaita**, speziell entwickelt für **Ubuntu Wayland (GNOME)** — inklusive automatischer Tastenkürzel-Erkennung für **GNOME**, **KDE Plasma**, **XFCE** und **Sway**.

### Screenshots

**Annotations-Editor**

![VeloShot Annotations-Editor](docs/screenshots/VeloShot-Editor.png)

**Verlaufs-Karussell**

![VeloShot Verlaufs-Karussell](docs/screenshots/VeloShot-History.png)

### Funktionen

- **Präzise 1:1-Bereichsaufnahme pro Monitor & schwebende Mini-Leiste:** GPU-gerenderte Vollbild-Overlays über `xdg-desktop-portal` (`ashpd`) öffnen sich **nativ 1:1 auf jedem Monitor** (ohne Quetschen auf Multi-Monitor-Setups) mit Vollbild-Fadenkreuz, **6×-Live-Lupe** und transparenter Mini-Leiste (**Auswahl**, **Monitor-Auswahl** mit Live-Hervorhebung, **Fenster** über GNOME-Portal, **3s/5s/10s- & benutzerdefinierter Timer** sowie **Oben/Unten-Wechsel**), die beim Ziehen automatisch ausgeblendet wird.
- **Zeitverzögerte Aufnahme mit Live-Countdown:** Startbar über das **Tray-Untermenü**, das **Hauptfenster** (Split-Button mit `3 s` / `5 s` / `10 s` sowie frei wählbarer Dauer `1..=60 s`), die **Overlay-Mini-Leiste** oder per **CLI** (`--delay` / `-d`). Zeigt einen **Live-Countdown direkt im Tray-Icon** sowie eine große, animierte **Countdown-Ziffer oben rechts** mit schrumpfendem Sekunden-Beat, Ringanzeige und Klick-Durchlässigkeit (`Esc` oder Klick auf Tray/Abbrechen) und unterstützt wahlweise das **1:1-Auswahl-Overlay** oder **direkte Vollbild-Aufnahme** (`--fullscreen`).
- **Interaktives 60+ FPS Verlaufs-Karussell (4 wählbare Stile):** Konfigurierbarer **Karussell-Stil** in den Einstellungen: **Gauß-Glocke** *(Standard — großzügige zentrale GPU-Vorschau am Glockengipfel mit stufenlos verkleinerten Nachbarn links und rechts)*, **Herausfliegen** *(Hero-Morph-Animation aus dem Miniatur-Streifen in die Mitte und zurück in die Kachel)*, **Klassisch (Ohne Animation)** *(schlichter Vorschaubereich + Streifen ohne Übergangsanimationen)* oder **Kompakt (Schwebendes Fenster)** *(platzsparendes, frei verschiebbares und skalierbares Miniatur-Raster, das den Großteil des Bildschirms sichtbar lässt — inkl. Drag-and-Drop-Export direkt in andere Apps, Doppelklick zum Bearbeiten und Schnellaktions-Leiste)*. In den drei Vollbild-Modi mit **5 % transparentem Außenrand**, prominenter **Seitenanzeige (`n / X`) zentral über dem Bild**, Datum und Abmessungen kompakt unten links, großen **zweifarbigen Glas-Aktionsbuttons** mit „Kopiert!“-Häkchen-Feedback, **Hover-Lift & Fokus-Halo**, dezenten **Tastenkürzel-Hinweisen**, Oben/Unten-Wechsel (`F`/`Tab`) und flüssiger Steuerung per Tastatur, Mausrad oder Trackpad. Konfigurierbare Position: **Oben**, **Unten** oder **Zentral**.
- **Integrierter Annotations- & Bearbeitungs-Editor:**
  - **Auswählen & Verschieben** (`V`, `Entf` zum Löschen, Doppelklick auf Text/Sprechblase zum direkten Nachbearbeiten)
  - **Rechteck** (`1`), **Pfeil** (`2`), **Kreis / Ellipse** (`3`), **Textmarker** (`4`), **Freihand** (`5`), **Nummerierte Schritte 1-2-3** (`6`)
  - **Text** (`7`), **Sprechblase** (`8`), **Verpixeln / Schwärzen** (`9`), **Fokus / Spotlight** (`0`), **Zuschneiden / Crop** (`C`)
  - **Hintergrundfüllungen** für Formen/Text/Sprechblasen, eigene **Textfarbe** für Text & Sprechblasen (direkt im Text-Popover sowie kontextuell in der unteren Stilleiste), **90°-Drehung & Spiegeln**, **Beautify-Rahmen** (Farbverlauf, abgerundete Ecken, Schlagschatten) sowie optionale **Offline-Texterkennung (OCR)** per `tesseract` direkt in die Zwischenablage
  - **Dynamisch mitwachsende & schrumpfende Zeichenfläche:** Werden Elemente über den Screenshot-Rand hinaus gezogen oder platziert, wächst der Bereich live mit **Schachbrett-Transparenzhintergrund** mit (und schrumpft beim Zurückziehen oder Löschen wieder sauber zusammen); Export/Zwischenablage erhalten echte Transparenz
  - **Aufgeräumte Editor-Oberfläche:** Eine klare obere Titel-/Aktionsleiste, eine **gruppierte linke Werkzeugleiste** mit kompakten **Zweifarben-Buttons**, dunkle Atelier-Zeichenbühne mit Schlagschatten, eine **untere Stil- & Farbleiste** (Farbpalette linksbündig, Linien-/Schriftstärke, kontextuelle Verpixelungsstärke nur bei aktivem Werkzeug, Füllung, Rahmen, Drehen/Spiegeln sowie Duotone-Zoom `-`/`100%`/`+` rechtsbündig) und iconabhängige Mindestfenstergröße auch bei sehr kleinen Screenshots
  - **Intelligente Fenstergröße & automatischer Start-Zoom:** Öffnet den Editor monitorabhängig (bis zu 90 % Breite / 88 % Höhe) passgenau zum Seitenverhältnis: Große Aufnahmen werden automatisch ohne Scrollbalken auf den sichtbaren Bereich herunterskaliert (`15 %–100 %`), während sehr kleine Ausschnitte automatisch in sauberen 25 %-Schritten (bis `300 %`) vergrößert werden. Ein Klick auf die Zoom-Anzeige wechselt bequem zwischen `100 %` und dem optimalen Start-Zoom.
  - **Skalierbare Icon- & Button-Größen** (**Klein**, **Mittel**, **Groß**), **Auto-Copy** in die Wayland-Zwischenablage, **Zoom** (`Strg+Mausrad` / `-`, `100%`, `+` von `15 %–400 %`), **Rückgängig/Wiederholen** (`Strg+Z` / `Strg+Y`), Kopieren (`Strg+C`) und Exportieren (`Strg+S`).
- **Einstellungen, Export & 17 europäische Sprachen:**
  - **Sprachen:** **Automatisch (Systemsprache)** plus **17 europäische Sprachen** (`English`, `Deutsch`, `Ελληνικά`, `Français`, `Español`, `Nederlands`, `Italiano`, `Português`, `Polski`, `Svenska`, `Dansk`, `Norsk`, `Suomi`, `Čeština`, `Magyar`, `Română`, `Українська`) mit sofortigem Live-Wechsel in den Einstellungen.
  - **Export & Dateinamen:** Wahl zwischen **PNG (Verlustfrei)** und **JPEG (Kleinere Datei)** (mit automatischem Alpha-Blending auf Weiß), Standard-Dateinamensmuster `<year>-<month>-<day>_<hour>-<minute>-<second>_Screenshot` (weitere Platzhalter: `<width>`, `<height>`), Standardordner (`~/Bilder/VeloShot` bzw. `~/Pictures/VeloShot`) und Verlaufs-Limit (`1..=200`).
  - **Desktop-Tastenkürzel & Autostart:** Native **GNOME**-Installationen (Ubuntu 24.04–26.04+) nutzen direkt GNOME `gsd-media-keys` (`gsettings`) für absolut neustartsichere `Druck`-Auslösung; für **KDE Plasma**, **XFCE** und **Sway** stehen eigene Integrationen bereit, und im strikten **Snap-Paket** kommt das **Wayland-`GlobalShortcuts`-Portal** mit gehärtetem 60-Sek.-Boot-Retry und gestaffeltem Settle-Rebind sowie nativem **Snap-Autostart** (`snap userd --autostart`, standardmäßig beim ersten Start aktiviert und in den Einstellungen schaltbar) zum Einsatz (im Snap-Modus bitte den GNOME-Standard-Screenshot einmalig unter *Einstellungen → Tastatur* von `Druck` lösen). Inkl. komfortablem Schalter für die `Druck`-Taste und **Autostart beim Anmelden**.

### Systemvoraussetzungen (Ubuntu)

Für den Build aus den Quellen werden GTK4- und Libadwaita-Header benötigt (`tesseract-ocr` ist optional für OCR):

```bash
sudo apt update && sudo apt install -y libgtk-4-dev libadwaita-1-dev
# Optional für Offline-OCR (beliebige unterstützte Sprache über tesseract-ocr-<code>, z. B. deu, eng, ell, fra, spa …):
sudo apt install -y tesseract-ocr tesseract-ocr-eng tesseract-ocr-deu
```

### Build & lokale Installation

```bash
cargo test
cargo build --release
./install-local.sh              # Baut Release, beendet alten Daemon, installiert nach ~/.local & startet neu
```

Weitere Optionen für [`install-local.sh`](install-local.sh):

```bash
./install-local.sh --skip-build   # Vorhandene target/release/veloshot ohne Neubau installieren
./install-local.sh --symlink      # ~/.local/bin/veloshot auf target/release/veloshot verlinken
./install-local.sh --no-autostart # Ohne XDG-Autostart-Eintrag installieren
```

### CLI-Befehle

```bash
veloshot           # Bereichsaufnahme direkt starten + Tray-Icon aktiv halten
veloshot capture                    # Bereichsaufnahme sofort starten
veloshot capture --delay 5          # Verzögerte Aufnahme mit 5s-Countdown starten
veloshot capture -d 5 --fullscreen  # Nach 5s direkt Vollbild aufnehmen
veloshot history   # Verlaufs-Karussell öffnen
veloshot window    # Hauptfenster öffnen
veloshot settings  # Einstellungen öffnen
veloshot daemon    # Hintergrunddienst (Tray-Icon) still starten
veloshot quit      # Laufende Hintergrundinstanz sauber beenden
veloshot --log     # GLib/GTK-Warnungen nach ~/.local/state/veloshot/app.log schreiben (oder VELOSHOT_LOG=1)
veloshot --help    # Hilfe anzeigen
```

### Tastenkürzel in der App

- **Aufnahme-Overlay:** Ziehen zum Auswählen, `Enter` für den aktiven Monitor, `Umschalt+Enter` für alle Monitore gemeinsam, `Esc` oder Rechtsklick zum Abbrechen.
- **Karussell:** `Links`/`Rechts` (oder `Hoch`/`Runter`) navigieren, `Enter` / `Strg+C` kopieren, `E` im Editor öffnen, `Strg+S` speichern, `Entf` löschen, `N` neue Aufnahme, `,` Einstellungen, `Esc` schließen.
- **Editor:** `V` Auswählen/Verschieben (`Entf` löscht), `1` Rechteck, `2` Pfeil, `3` Ellipse, `4` Textmarker, `5` Freihand, `6` Schritte (1-2-3), `7` Text, `8` Sprechblase, `9` Verpixeln, `0` Spotlight, `C` Zuschneiden, `Strg+Mausrad` Zoom, `Strg+Z` / `Strg+Y` Rückgängig/Wiederholen, `Strg+C` Kopieren, `Strg+S` Exportieren, `Esc` Schließen.

### Snap-Paket & Branding-Assets

```bash
snapcraft pack
```

- **App-Icon (SVG):** `data/icons/hicolor/scalable/apps/io.github.konnospb.VeloShot.svg`
- **Symbolisches Icon:** `data/icons/hicolor/symbolic/apps/io.github.konnospb.VeloShot-symbolic.svg`
- **Logo & Store-Banner:** `data/branding/logo.png`, `data/branding/store-banner.png`

---

## English

A fast, fluid screenshot tool written in **Rust** with **GTK4 + Libadwaita**, specifically designed for **Ubuntu Wayland (GNOME)** — with automatic shortcut setup for **GNOME**, **KDE Plasma**, **XFCE**, and **Sway**.

### Screenshots

**Annotation Editor**

![VeloShot Annotation Editor](docs/screenshots/VeloShot-Editor.png)

**Carousel History**

![VeloShot Carousel History](docs/screenshots/VeloShot-History.png)

### Features

- **Precision 1:1 Per-Monitor Capture & Floating Mini-Bar:** GPU-rendered fullscreen overlays via `xdg-desktop-portal` (`ashpd`) open **natively 1:1 on each monitor** (no multi-monitor squishing) with full-screen crosshair, **6× live zoom loupe**, and a translucent floating mini-bar (**Selection**, per-**Monitor** picker with live hover highlight, **Window** via GNOME portal, **3s/5s/10s & custom timer**, and **Top/Bottom** flip) that auto-fades while dragging.
- **Delayed Screenshot Capture with Live Countdown:** Triggerable from the **tray submenu**, **main window** (SplitButton with `3 s` / `5 s` / `10 s` presets plus custom `1..=60 s` duration), **overlay mini-bar**, or **CLI** (`--delay` / `-d`). Displays a **live countdown badge in the top-bar tray icon** alongside a large animated **top-right shrinking countdown HUD** with circular ring and click-through behavior (`Esc` or click tray/Cancel), and supports either opening the **1:1 region overlay** or capturing **fullscreen directly** (`--fullscreen`).
- **Interactive 60+ FPS Carousel History (4 Selectable Styles):** Configurable **Carousel Style** in Preferences: **Bell Curve (Gaussian)** *(default — generous centered GPU peak hero flanked by gracefully tapering neighbors along a Gaussian arch)*, **Hero Fly-Out** *(frameless GPU Hero-Morph lifting from the dock thumbnail to center and flying back into its tile)*, **Classic (No Animation)** *(minimal framed preview + strip with zero animations)*, or **Compact (Floating Panel)** *(a space-saving, movable and resizable thumbnail grid window that keeps most of the desktop visible, complete with direct drag-and-drop file export into other apps, double-click to edit, and a quick-action footer)*. In the three fullscreen modes with a **5% translucent outer border**, prominent **`n / X` page counter centered above the image**, date and dimensions neatly grouped at the bottom-left, larger **two-tone glass action buttons** with emerald copy checkmark feedback, smooth thumbnail **hover-lift & active glow halo**, subtle **keycap shortcut hints**, top/bottom dock flip (`F`/`Tab`), and smooth keyboard/wheel/trackpad browsing. Configurable placement: **Top**, **Bottom**, or **Center**.
- **Built-in Annotation & Manipulation Studio:**
  - **Select & Move** (`V`, `Delete` to remove selected object, double-click Text/Speech Bubble for inline editing)
  - **Rectangle** (`1`), **Arrow** (`2`), **Circle / Ellipse** (`3`), **Highlighter** (`4`), **Freehand** (`5`), **Numbered Steps 1-2-3** (`6`)
  - **Text** (`7`), **Speech Bubble** (`8`), **Pixelate / Redact** (`9`), **Spotlight** (`0`), **Crop** (`C`)
  - **Background Fills** for shapes/text/bubbles, customizable **Text Color** for Text & Speech Bubbles (in the inline text popover and contextually in the bottom style bar), **Rotate 90° & Flip**, **Beautify Frame** (gradient backdrop, rounded corners, drop shadow), and optional offline **OCR** (`tesseract` text extraction to clipboard)
  - **Live-Growing & Shrinking Transparent Canvas:** Dragging or placing annotations outside the screenshot edge dynamically expands the canvas live with a **checkerboard transparency background** (and shrinks back automatically when moved inward or deleted), exporting true alpha transparency
  - **Clean Editor Layout:** Single top header bar for actions/title paired with a **grouped left tool sidebar** using compact **two-tone buttons**, a dark atelier canvas backdrop with drop shadow, a **bottom color, style & zoom bar** (left-aligned color palette, stroke/font size, contextual pixelation strength shown only when Pixelate is active, fill, Beautify frame, rotate/flip, and right-aligned duotone zoom `-`/`100%`/`+`) plus icon-size-aware minimum window size so controls never clip on tiny captures
  - **Smart Window Sizing & Automatic Initial Zoom:** Opens the editor sized cleanly to the active monitor (up to 90% width / 88% height) and image aspect ratio: large captures automatically fit inside the viewport without scrollbars (`15%–100%`), while very small snippets are automatically magnified in crisp 25% steps (up to `300%`) for comfortable annotation. Clicking the zoom badge toggles between `100%` and the smart-fit zoom.
  - **Scalable Icon & Button Sizes** (**Small**, **Medium**, **Large**), **Auto-copy to Wayland Clipboard**, **Zoom** (`Ctrl+Scroll` / `-`, `100%`, `+` across `15%–400%`), **Undo/Redo** (`Ctrl+Z` / `Ctrl+Y`), clipboard copy (`Ctrl+C`), and export (`Ctrl+S`).
- **Preferences, Export & 17 European Languages:**
  - **Languages:** **Auto (System Locale)** plus **17 European languages** (`English`, `Deutsch`, `Ελληνικά`, `Français`, `Español`, `Nederlands`, `Italiano`, `Português`, `Polski`, `Svenska`, `Dansk`, `Norsk`, `Suomi`, `Čeština`, `Magyar`, `Română`, `Українська`) with instant live switching in Preferences.
  - **Export & Naming:** Choose between **PNG (Lossless)** and **JPEG (Smaller file)** (with automatic alpha compositing onto white), date-first default filename pattern `<year>-<month>-<day>_<hour>-<minute>-<second>_Screenshot` (plus `<width>`, `<height>`), custom save folder (defaults to `~/Pictures/VeloShot` / `~/Bilder/VeloShot`), and history limit (`1..=200`).
  - **Desktop Shortcuts & Autostart:** Native **GNOME** installs (Ubuntu 24.04–26.04+) directly use GNOME `gsd-media-keys` (`gsettings`) for cold-reboot-proof `Print` triggering; dedicated integrations support **KDE Plasma**, **XFCE**, and **Sway**, while strict **Snap** packages use the **Wayland `GlobalShortcuts` portal** with hardened 60-second boot retries, staggered post-boot settle re-binding, and native **Snap autostart** (`snap userd --autostart`, enabled automatically on first launch and toggleable in Preferences; in Snap mode, unbind GNOME's default `Print` screenshot shortcut once in *Settings → Keyboard*). Includes a one-click `Print` key redirect toggle and **Start automatically at login**.

### System Prerequisites (Ubuntu)

GTK4 and Libadwaita development headers are required to build from source (`tesseract-ocr` is optional for editor OCR):

```bash
sudo apt update && sudo apt install -y libgtk-4-dev libadwaita-1-dev
# Optional offline OCR support (any supported language via tesseract-ocr-<code>, e.g. eng, deu, ell, fra, spa …):
sudo apt install -y tesseract-ocr tesseract-ocr-eng tesseract-ocr-deu
```

### Build & Local Desktop Installation

```bash
cargo test
cargo build --release
./install-local.sh              # Builds release, stops old daemon, installs to ~/.local & restarts daemon
```

Additional flags for [`install-local.sh`](install-local.sh):

```bash
./install-local.sh --skip-build   # Install existing target/release/veloshot without rebuilding
./install-local.sh --symlink      # Symlink ~/.local/bin/veloshot to target/release/veloshot
./install-local.sh --no-autostart # Skip installing the XDG autostart entry
```

### CLI Commands

```bash
veloshot           # Start region capture directly + keep tray active
veloshot capture                    # Start region capture immediately
veloshot capture --delay 5          # Start delayed capture with 5s live countdown
veloshot capture -d 5 --fullscreen  # Capture fullscreen directly after 5s countdown
veloshot history   # Open carousel history
veloshot window    # Open main hub window
veloshot settings  # Open preferences dialog
veloshot daemon    # Start tray icon quietly in background
veloshot quit      # Stop running background instance cleanly
veloshot --log     # Write GLib/GTK warnings to ~/.local/state/veloshot/app.log (or VELOSHOT_LOG=1)
veloshot --help    # Show CLI help
```

### Keyboard Shortcuts Inside the App

- **Capture Overlay:** Drag to select, `Enter` for the active monitor, `Shift+Enter` for all monitors combined, `Esc` or right-click to cancel.
- **Carousel:** `Left`/`Right` (or `Up`/`Down`) to navigate, `Enter` / `Ctrl+C` to copy, `E` to edit, `Ctrl+S` to save, `Delete` to remove, `N` for new capture, `,` for settings, `Esc` to close.
- **Editor:** `V` Select/Move (`Delete` remove), `1` Rectangle, `2` Arrow, `3` Ellipse, `4` Highlighter, `5` Freehand, `6` Step Badges (1-2-3), `7` Text, `8` Speech Bubble, `9` Pixelate/Blur, `0` Spotlight, `C` Crop, `Ctrl+Scroll` Zoom, `Ctrl+Z` / `Ctrl+Y` Undo/Redo, `Ctrl+C` Copy, `Ctrl+S` Export, `Esc` Close.

### Snap Packaging & Branding Assets

```bash
snapcraft pack
```

- **App Icon (SVG):** `data/icons/hicolor/scalable/apps/io.github.konnospb.VeloShot.svg`
- **Symbolic Icon:** `data/icons/hicolor/symbolic/apps/io.github.konnospb.VeloShot-symbolic.svg`
- **Logo & Store Banner:** `data/branding/logo.png`, `data/branding/store-banner.png`

---

## License / Lizenz

Licensed under the [MIT License](LICENSE).
