---
name: Torii
description: Native GPU-accelerated SSH and server operations workspace for Windows and Linux built with Rust, GPUI, and gpui-kit.
colors:
  window-light: "#ECEFF6"
  window-dark: "#16171C"
  surface-light: "#FBFCFE"
  surface-dark: "#23252C"
  surface-elevated-light: "#FFFFFF"
  surface-elevated-dark: "#2C2E37"
  surface-sunken-light: "#E0E4EE"
  surface-sunken-dark: "#101116"
  pill-light: "#F8F9FC"
  pill-dark: "#2A2C35"
  hairline-light: "rgba(18, 22, 38, 0.11)"
  hairline-dark: "rgba(255, 255, 255, 0.12)"
  control-border-light: "rgba(18, 22, 38, 0.24)"
  control-border-dark: "rgba(255, 255, 255, 0.22)"
  ink-primary-light: "#16171D"
  ink-primary-dark: "#F5F6FA"
  ink-secondary-light: "#50535E"
  ink-secondary-dark: "#ACAFBA"
  ink-tertiary-light: "#686C7A"
  ink-tertiary-dark: "#8C909E"
  accent-light: "#4B49C8"
  accent-dark: "#8583FF"
  on-accent-light: "#FFFFFF"
  on-accent-dark: "#121318"
  accent-fill-light: "rgba(75, 73, 200, 0.14)"
  accent-fill-dark: "rgba(133, 131, 255, 0.18)"
  series-secondary-light: "#3B94D6"
  series-secondary-dark: "#6CBCF2"
  series-secondary-fill-light: "rgba(59, 148, 214, 0.18)"
  series-secondary-fill-dark: "rgba(108, 188, 242, 0.16)"
  success-light: "#24A148"
  success-dark: "#34D158"
  success-halo-light: "rgba(36, 161, 72, 0.15)"
  success-halo-dark: "rgba(52, 209, 88, 0.20)"
  warning-light: "#A86400"
  warning-dark: "#FFB340"
  danger-light: "#D93025"
  danger-dark: "#FF6961"
  row-selected-light: "rgba(75, 73, 200, 0.14)"
  row-selected-dark: "rgba(133, 131, 255, 0.20)"
  row-hover-light: "rgba(18, 22, 38, 0.055)"
  row-hover-dark: "rgba(255, 255, 255, 0.07)"
  terminal-bg-light: "#16171A"
  terminal-bg-dark: "#121316"
  terminal-fg: "#E6E7EA"
typography:
  display:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "26px"
    fontWeight: 700
    lineHeight: 1.2
    letterSpacing: "-0.26px"
  metric-xl:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "26px"
    fontWeight: 600
    lineHeight: 1.15
    fontFeature: "tnum"
  metric-md:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "15px"
    fontWeight: 600
    lineHeight: 1.25
    fontFeature: "tnum"
  title:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "13px"
    fontWeight: 600
    lineHeight: 1.35
  body:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.4
  help:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "11px"
    fontWeight: 400
    lineHeight: 1.35
  label:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "11px"
    fontWeight: 500
    lineHeight: 1.2
    letterSpacing: "0.44px"
  axis:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "10px"
    fontWeight: 400
    lineHeight: 1.2
    fontFeature: "tnum"
  code:
    fontFamily: "JetBrains Mono, Cascadia Mono, Consolas, monospace"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.45
rounded:
  xs: "4px"
  sm: "5px"
  md: "7px"
  lg: "10px"
  panel: "14px"
  card: "16px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "20px"
  xxl: "24px"
components:
  button-primary:
    backgroundColor: "{colors.accent-light}"
    textColor: "{colors.on-accent-light}"
    typography: "{typography.body}"
    rounded: "{rounded.md}"
    height: "28px"
    padding: "0 12px"
  button-secondary:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-primary-light}"
    typography: "{typography.body}"
    rounded: "{rounded.md}"
    height: "28px"
    padding: "0 10px"
  card-metric:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-primary-light}"
    rounded: "{rounded.card}"
    padding: "{spacing.lg}"
  card-server:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-primary-light}"
    rounded: "{rounded.lg}"
    height: "96px"
    padding: "12px 14px 8px 14px"
  sidebar-row-selected:
    backgroundColor: "{colors.row-selected-light}"
    textColor: "{colors.ink-primary-light}"
    typography: "{typography.title}"
    rounded: "{rounded.md}"
    height: "28px"
    padding: "0 8px"
  input-field:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-primary-light}"
    typography: "{typography.body}"
    rounded: "{rounded.md}"
    height: "28px"
    padding: "0 8px"
  code-block:
    backgroundColor: "{colors.terminal-bg-light}"
    textColor: "{colors.terminal-fg}"
    typography: "{typography.code}"
    rounded: "{rounded.md}"
    padding: "8px 10px"
  launcher-panel:
    backgroundColor: "{colors.surface-elevated-light}"
    textColor: "{colors.ink-primary-light}"
    rounded: "{rounded.panel}"
    width: "580px"
---

# Design system: Torii

> [!NOTE]
> **Two-phase palette strategy:** During Milestone M5 layout stabilization, Torii adopts a cool-slate + Indigo/Sky baseline palette behind brand-agnostic semantic tokens in `apps/desktop/src/theme/mod.rs` so layout, spacing, density, and interaction craft stabilize cleanly first. After layout stabilization, Torii can swap to a custom brand palette harmonizing with `assets/icons/logo-mark.svg` (or user-selectable UI palettes) by updating one palette definition in `apps/desktop/src/theme/mod.rs` without changing view code.

## Overview

**Creative North Star: "The Precision Operations Deck"**

Torii is an Operate-mode native desktop workbench for engineers managing SSH hosts, SFTP transfers, remote code edits, agentless server telemetry, local shells, and VNC/RDP sessions for hours every day on Windows and Linux. Clarity, scan speed, keyboard ergonomics, and zero visual jitter outrank decorative flair. Every view separates structure cleanly across three calm tonal layers—window canvas (`window`), elevated content containers (`surface`), and recessed control tracks (`surface-sunken`)—so live metrics, terminal output, and file trees remain easy to read at a glance.

Unlike macOS-only translucency apps that rely on system blur materials, Torii renders natively via GPUI and `gpui-kit` with solid, opaque-composited tonal surfaces that stay crisp across Windows Direct3D/Vulkan and Linux Wayland/X11 at any DPI scaling factor. Bilingual English and Vietnamese text (`assets/locales/en.toml` and `assets/locales/vi.toml`) are first-class citizens, so every control reserves balanced horizontal breathing room for Vietnamese diacritics and slightly longer localized strings without awkward truncation.

Key characteristics:

- Strict `4px` spatial rhythm (`4, 8, 12, 16, 20, 24px`) and uniform `28px` height across toolbars, inputs, segmented controls, sidebar rows, and session tabs.
- Brand-agnostic semantic theme tokens (`UiPalette` in `apps/desktop/src/theme/mod.rs`) isolating color values from view components so future palette swaps or multi-palette preferences touch one module.
- Zero-reflow live data discipline: tabular digits (`tnum`), fixed-width numeric columns, opacity-toggled close buttons, and pre-reserved toolbar telemetry slots prevent layout twitching during live ticks.
- Quiet-by-default chrome: active sessions show status indicators only when attention is needed (connecting, reconnecting, unread alert, active transfer/progress, or disconnect).
- KeepAlive page navigation: switching between Workspace and Library views hides or swaps detail views in memory while keeping active SSH, PTY, SFTP, monitor, and remote desktop sessions alive until explicitly closed.

## Colors

The initial baseline palette pairs cool-slate neutrals with a crisp Indigo primary accent and Sky secondary data series, plus three high-contrast semantic status colors tuned separately for Light and Dark modes.

### Primary

- **Baseline Indigo (`accent`)** — Light `#4B49C8` / Dark `#8583FF`: Primary interactive accent for primary buttons, active sidebar icons, links, keyboard focus rings, primary chart series (CPU User, RAM Used, Network TX, GPU Utilization), and active workspace tool indicators.
- **On Accent (`on-accent`)** — Light `#FFFFFF` (6.80:1 on `#4B49C8`) / Dark `#121318` (5.91:1 on `#8583FF`): High-contrast label and icon ink placed on solid `accent` fills (and any bright solid status fill such as Dark `warning` `#FFB340` or `danger` `#FF6961`), guaranteeing WCAG AA (`>= 4.5:1`) readability for `13px` button and badge labels in both Light and Dark modes.
- **Accent Wash (`accent-fill`)** — Light `rgba(75, 73, 200, 0.14)` / Dark `rgba(133, 131, 255, 0.18)`: Soft translucent wash for sparkline area fills, accented tags, icon tiles, and drag-and-drop split targets.

### Secondary

- **Telemetry Sky (`series-secondary`)** — Light `#3B94D6` / Dark `#6CBCF2`: Secondary chart series engineered for immediate separation from `accent` (CPU System, RAM Cache, Network RX, GPU VRAM, and Quick Connect `Host` tokens).
- **Telemetry Sky Wash (`series-secondary-fill`)** — Light `rgba(59, 148, 214, 0.18)` / Dark `rgba(108, 188, 242, 0.16)`: Area fill under secondary sparklines and area charts.

### Semantic status

- **Connected Emerald (`success`)** — Light `#24A148` / Dark `#34D158` (with `success-halo` `rgba(36, 161, 72, 0.15)` / `rgba(52, 209, 88, 0.20)`): Live SSH/PTY/RDP/VNC connection dot, completed transfer, synced vault state.
- **Load Amber (`warning`)** — Light `#A86400` / Dark `#FFB340`: Resource threshold `>= 75%` (Disks, VRAM, Core tiles), CPU IO wait, reconnecting/checking states, missing identity warning, exposed port-forward bind (`0.0.0.0`) warning.
- **Fault Coral (`danger`)** — Light `#D93025` / Dark `#FF6961`: Resource threshold `>= 90%`, host-key/TLS mismatch errors, connection failures, revoked keys, and destructive actions (`Replace` backup restore, Delete).

### Neutral and surfaces

- **Window Canvas (`window`)** — Light `#ECEFF6` / Dark `#16171C`: Outer shell backdrop behind the sidebar and detail pages.
- **Card Surface (`surface`)** — Light `#FBFCFE` / Dark `#23252C`: Opaque-composited container fill for Monitor cards, Server cards, SFTP/Servers tables, and Editor frames (preserving the soft step above `window` without relying on OS translucency).
- **Elevated Surface (`surface-elevated`)** — Light `#FFFFFF` / Dark `#2C2E37`: Floating overlays such as Command Palette (`Ctrl+K`), New Session launcher (`Ctrl+N`), modals, menus, and dropdown popovers.
- **Sunken Track (`surface-sunken`)** — Light `#E0E4EE` / Dark `#101116`: Recessed tracks for `UsageBar`, RAM Free segment in `SplitBar`, unfilled `CoreTile` wells, `KeyHint` caps, and inline filter bars.
- **Status Pill (`pill`)** — Light `#F8F9FC` / Dark `#2A2C35`: Toolbar status pills (Privacy Redaction banner, sync status badges).
- **Hairline (`hairline`)** — Light `rgba(18, 22, 38, 0.11)` / Dark `rgba(255, 255, 255, 0.12)`: Crisp `1px` dividers, card borders, table separators, and tab cluster outlines.
- **Control Border (`control-border`)** — Light `rgba(18, 22, 38, 0.24)` / Dark `rgba(255, 255, 255, 0.22)`: Visible `1px` strokes for bordered inputs, secondary buttons, outlined legend swatches (RAM Free), and CPU Nice bar segments.
- **Ink Hierarchy:** `ink-primary` (`#16171D` / `#F5F6FA`) for titles, primary values, and active rows; `ink-secondary` (`#50535E` / `#ACAFBA`) for `CapsLabel`, subtitles, help text, and secondary metadata; `ink-tertiary` (`#686C7A` / `#8C909E`) for chart axes, timestamps, offline states, and shortcut hints.
- **Selection and Hover:** `row-selected` (`rgba(75, 73, 200, 0.14)` / `rgba(133, 131, 255, 0.20)`) keeps active sidebar rows and tabs clearly legible even when keyboard focus lives inside a terminal canvas; `row-hover` (`rgba(18, 22, 38, 0.055)` / `rgba(255, 255, 255, 0.07)`) signals pointer affordance without visual heaviness.
- **Terminal Surface (`terminal-bg` / `terminal-fg`)** — Light `#16171A` / Dark `#121316`, foreground `#E6E7EA`: Always dark in both Light and Dark app modes for terminal viewports and snippet `CodeBlock` previews.

### Named color rules

- **The Palette Portability Rule.** Every color read in `apps/desktop/src/views/` and `apps/desktop/src/components/` MUST come from `UiPalette` semantic methods in `apps/desktop/src/theme/mod.rs`—never raw `rgb(...)` or `rgba(...)` literals—so swapping to a custom brand palette touches one module.
- **The Two-Series Chart Rule.** Any monitor chart uses at most two primary data hues (`accent` + `series-secondary`), reserving `warning` (`>= 75%` / IO wait) and `danger` (`>= 90%`) strictly for threshold and health signals.
- **The Always-Dark Terminal Rule.** Terminal canvases, terminal Find bars, and snippet `CodeBlock` containers remain dark regardless of Light/Dark app theme so ANSI color contrast never breaks.

## Typography

UI font: `Segoe UI` (Windows) or `Inter, Noto Sans` (Linux) for crisp hinting and full precomposed Vietnamese diacritic coverage. Monospace font: `JetBrains Mono` (falling back to `Cascadia Mono`, `Consolas`, or system monospace) for terminals, built-in code editor, `user@host:port`, mount points, network interfaces, process commands, and snippets.

Hierarchy relies on weight contrast, uppercase tracked `CapsLabel` eyebrows, and tabular numerals rather than oversized decorative headings.

### Scale

- **Display / Page Title** (Bold `700`, `26px`, line-height `1.2`, letter-spacing `-0.26px`): One per non-session page (`Home`, `Servers`, `Identities`, `Snippets`, `Port Forward`, `Remote Desktop`, `Settings`), single line with middle truncation.
- **Headline Metric (`metric-xl`)** (Semibold `600`, `26px`, line-height `1.15`, `tnum`): The single hero figure inside a Monitor card, baseline-aligned with a `13px` Medium unit beside it.
- **Sub-Metric and Fact (`metric-md`)** (Semibold `600`, `15px`, line-height `1.25`, `tnum`): Secondary card metrics in `SubMetricRow` and summary facts (`Hostname`, `OS`, `Uptime`, `Address`) under the Monitor title.
- **Title / Strong Body** (Semibold `600`, `13px`, line-height `1.35`): Section headings, `ServerCard` titles, active sidebar items, GPU model headers.
- **Body** (Regular `400`, `13px`, line-height `1.4`): Default UI copy, form labels, table cells, dialog paragraphs, and breadcrumb segments.
- **Help / Secondary Detail** (Regular `400`, `11px`, line-height `1.35`): One-sentence explanations, table secondary captions, and inline validation errors (tinted `danger`).
- **Label (`CapsLabel`)** (Medium `500`, `11px`, UPPERCASE, letter-spacing `+0.44px`): Card headers (`LOAD`, `PROCESSOR`, `MEMORY`), column headers, Quick Connect token tags, and metric eyebrows.
- **Axis / Micro** (Regular `400`, `10px`, line-height `1.2`, `tnum`): Chart peak hints (`peak 14.2 MiB/s`), process `user · PID`, and mini bar readouts.
- **Code** (Regular `400`, `12px`, line-height `1.45`, monospace): Host endpoints, file paths, command previews, and fingerprints.

### Named typography rules

- **The Tabular Digits Rule.** Every dynamic percentage, transfer rate, byte size, row count, and uptime uses monospace digits (`tnum`) and fixed right-aligned column widths so live refreshes never shift text horizontally.
- **The One-XL-Per-Card Rule.** Each Monitor card answers one question with one `26px` headline metric; all breakdown metrics step down to `15px` (`metric-md`) separated by `20px` vertical breathing room.

## Layout

Torii uses a persistent two-column desktop shell (collapsible Sidebar plus flexible Detail Stage) built on a strict `4px` spatial grid (`4, 8, 12, 16, 20, 24px`).

### Shell and breakpoint geometry

- **Minimum main window:** `940 × 600px` (prevents toolbar clipping and split-pane cramping).
- **Sidebar column:** `min 216px / default 224px / max 280px`, collapsible via `Ctrl+B` or the sidebar toggle button.
- **Uniform control height:** `28px` across buttons, inputs, segmented controls, sidebar rows, card headers, and standalone session tabs.
- **Table row height:** `40px` standard (`minHeight 32px` for two-line server name cells).
- **PageCanvas margins:** `24px` horizontal padding, `12px` top padding, `24px` bottom padding, and `24px` vertical gap between `PageTitle` and page body.
- **Responsive card grids:** Compute column counts deterministically from measured container width (`floor((width + gap) / (min_card_width + gap))`), with `ServerCard` `minWidth = 290px`, `height = 96px`, `gap = 12px`.
- **Monitor Dashboard breakpoint:** `>= 760px` renders 2 columns (`16px` gap: Left = `Load -> Processor -> Memory -> Disks`; Right = `[Receive | Transmit] -> Network -> Top Processes -> Graphics`); `< 760px` stacks into 1 column.
- **Settings layout:** Dedicated in-app split layout (`min 720 × 480px` content area) with a `220px` category sidebar (`General`, `Terminal`, `Monitor`, `Backup & Vault`, `E2EE Sync`, `Shortcuts`, `About`) plus top inline search filter.

## Elevation and depth

Torii uses crisp tonal layering plus `1px` hairline borders rather than OS-dependent window blur, keeping identical visual clarity across Windows 10/11, Ubuntu GNOME/Wayland, KDE, and X11.

### Surface and shadow vocabulary

- **Window canvas (`window`):** Flat cool-slate canvas (`#ECEFF6` / `#16171C`) anchoring the shell.
- **Card and table containers (`surface`):** Solid lifted surface (`#FBFCFE` / `#23252C`) framed by a `1px` `hairline` border plus a subtle `1px` inner top edge (`rgba(255, 255, 255, 0.65)` Light / `rgba(255, 255, 255, 0.06)` Dark) and soft ambient shadow (`0 4px 12px rgba(0, 0, 0, 0.05)` Light / `0 4px 12px rgba(0, 0, 0, 0.22)` Dark).
- **Interactive card hover:** Border shifts to `accent` at `42%` opacity with a subtle `0 6px 14px rgba(75, 73, 200, 0.10)` halo without shifting sibling layout frames.
- **Floating overlays (`surface-elevated`):** Command Palette (`Ctrl+K`), New Session (`Ctrl+N`), modals, and context menus use `#FFFFFF` / `#2C2E37`, `1px` `hairline` border, and deep ambient shadow (`0 12px 28px rgba(0, 0, 0, 0.26)`).
- **Recessed tracks (`surface-sunken`):** Inset tracks (`UsageBar`, `CoreTile`, filter inputs, `KeyHint`) sit flat with zero shadow.
- **Motion discipline:** `160ms` snappy transitions for hover, focus, and tab highlights; `240–280ms` ease-out for bar updates and drawer slides; live monitor charts disable appear-animation replay on ticks so charts never flicker.

### Named elevation rules

- **The Flat-By-Default Rule.** Rows, inputs, and tracks stay flat without shadows; only floating cards, interactive hover states, toasts, and modal panels carry shadow depth.
- **The No-OS-Blur Dependency Rule.** Never rely on Acrylic, Mica, or Vibrancy for contrast; every foreground/background pair must meet WCAG AA readability on solid GPUI surfaces alone.

## Shapes

Consistent progressive corner radii communicate containment hierarchy—outer frames round softly while nested controls tighten proportionally:

- **Micro (`2px` / `4px`):** `8×8px` chart legend swatches (`2px`), `KeyHint` keycaps (`4px`), `RedactableText` privacy pills (`4px`).
- **Small (`5px`):** Tags/chips (`h=20px`), `SplitBar` segments, hover plate on icon buttons.
- **Medium (`7px`):** Sidebar selected rows, Launcher rows, inputs, primary/secondary buttons, `CodeBlock`, Remote Desktop stage frame.
- **Large (`10px`):** `ServerCard`, table containers (`Servers`, `SFTP`, `Port Forward`, `Snippets`), empty-state cards, `Undo` toast notices, split drag-and-drop snap overlays.
- **Panel (`14px`):** Floating Command Palette (`580px`) and New Session (`480px`) overlays.
- **Card (`16px`):** Large Monitor dashboard cards and Settings grouped sections.
- **Pill (`9999px`):** Quick Connect hero input (`h=48px`), Session Tabs (`h=28px`), grouped toolbar capsules (`h=30px`), toolbar search field (`h=28px`), `UsageBar` (`h=6px`), and Privacy Redaction status banner.

## Components

### Sidebar and session tree

The sidebar has three anchored zones: (1) a top quick bar (`Ctrl+K` Command Palette + `+` New Session), (2) scrollable **Open Sessions** grouped by Host with **Local Machine always pinned first**, split-pane siblings visually joined by a `1.5px` left `SplitBracket`, and quiet status slots (empty when healthy; spinner, orange alert, progress indicator, or disconnect mark only when notable; `×` on hover; `Ctrl+1..9` shortcut badge when holding `Ctrl`), and (3) a fixed bottom **Library** (`Home`, `Servers`, `Identities`, `Snippets`, `Port Forward`, `Remote Desktop`—header click toggles between full rows with counts and a compact icon strip) above a **Footer** showing live E2EE Sync status, Local Vault lock status, and the Settings gear button. A floating **Closed Tab Undo** notice anchors cleanly above the Library (or bottom-left of the detail stage when the sidebar is collapsed).

### Workspace tabs, KeepAlive navigation, and 5-tool toolbar

- **KeepAlive page switching:** Navigating from `Workspace` to `Home`, `Servers`, `Identities`, `Snippets`, `Port Forward`, `Remote Desktop`, or `Settings` swaps the active detail view without tearing down open SSH channels, local PTYs, SFTP views, monitor controllers, or remote desktop sessions. Session teardown occurs only on explicit close (`×`, `Ctrl+W`, disconnect, or application shutdown).
- **Session tab strip:** When the sidebar is collapsed (or when always-show session tabs is enabled), a horizontal `SessionTabStrip` renders capsule tabs (`h=28px`) for open workspaces; split-group tabs nest inside one bordered capsule with a compact split-orientation switcher pill. Tab `×` buttons stay mounted with opacity toggling so tabs never shift width on hover.
- **5-tool toolbar capsules:** Remote workspace panes expose all five tools (**Terminal · SFTP · Editor · Monitor · Remote Desktop**) via compact `30px` grouped toolbar capsules (`[Tool Switcher]`, `[Split Right | Split Down]`, `[Snippets | Find]`, `[More]`), while Local Machine panes hide SSH-only tools (`SFTP`, `Editor`, `Monitor`).
- **Inline load strip:** When Monitor is active for the focused host, the Terminal toolbar shows a pre-measured zero-jitter inline load strip (`CPU 12%  Mem 45%  ↓ 1.2 MiB/s`).
- **Drag-and-drop split snap overlay:** Dragging a session tab or pane edge onto the workspace stage previews left/right/top/bottom split targets using `accent-fill` and `10px` radius before committing the split.

### Command Palette (`Ctrl+K`) and New Session (`Ctrl+N`)

- Floating centered panel (`580px` wide for Command Palette, `480px` for New Session) anchored near the top of the window (`8px` top inset) with a `46px` borderless search input, `Hairline`, grouped scrollable results (`maxHeight 400px`) covering Open Sessions, Saved Servers, Remote Desktop profiles, Quick Connect commands, Snippets, and App Commands, `Hairline`, and a `32px` keyboard-hint footer (`Enter Run`, `Ctrl+Enter SFTP`, `Alt+Enter Monitor`, `Esc Close`).
- Hovering or selecting a server row replaces its trailing address with instant tool icon buttons (`SFTP`, `Monitor`, `Remote Desktop`).

### Home and Quick Connect hero

- Centered vertical stack: Torii mark (`72px`) -> Capsule Quick Connect bar (`maxWidth 560px`, `h=48px`, `1.5px` `accent` border when focused, `32px` circular connect button on trailing edge) -> Fixed `28px` feedback row showing live parsed `User` (`accent`), `Host` (`series-secondary`), and `Port` (`ink-secondary`) token pills (or `Open Local Shell` button when empty) -> Recent command chips (`maxWidth 640px`) -> Attention section -> Deterministic `ServerCard` grid.
- The Quick Connect bar accepts both full OpenSSH-style commands (`ssh user@host -p 2222`, `ssh -p 2222 user@host`), shorthand endpoints (`user@host:2222`, `host`), and expanded transport options (ProxyJump and Cloudflare Access WebSocket TLS) with live parsing feedback before connect.

### Server card and Servers view

- `ServerCard` (`minWidth 290px`, `h=96px`, `r=10px`): Name plus small green `StatusDot` when connected, monospace `user@host:port`, and a bottom row pairing quick tool buttons (`28×24px` each, primary tool in `accent`) with either live mini `CPU`/`Mem` bars (`4px` height, `maxWidth 160px`) when monitored, folder badge, missing-identity warning, or relative last-used timestamp.
- `ServersView` pairs a `28px` view bar (`All / SSH / Remote Desktop` filter + Privacy Redaction pill + `List / Cards` toggle), pinned `Local Machine` row, and a clean stripe-free table or card grid with folder organization.

### Monitor dashboard cards

- Each card uses `CardHead` (`CapsLabel` + at most one segmented picker or peak hint) -> one `MetricView.xl` -> visual bar/chart (`6px` `UsageBar`, `20px` `SplitBar`, `CoreTile` 8/16-column grid selecting WCAG AA contrasting label ink `#FFFFFF` or `#121318` from the active `accent`/`warning`/`danger` fill luminance above `70%`, or `Sparkline`/`AreaChart` filling `42%` of `200px` `Receive`/`Transmit` cards with `15%` peak headroom) -> `SubMetricRow` or `LegendItem` footer.
- `ProcessesCard` aligns `CPU` (`52px`) and `Memory` (`72px`) columns right, bolds the sorted column in `ink-primary`, hides `user · PID` gracefully on narrow widths, and shows `—` for absent BusyBox fields.
- `GraphicsCard` renders per-GPU `GPU` (`accent`) and `VRAM` (`series-secondary`) thresholded bars (`75%` warning / `90%` danger), fan/temp/driver metadata, and surfaces unavailable or failed GPU probes explicitly per `docs/contracts/monitor-contract.md`.

### SFTP, built-in Editor, and Remote Desktop views

- **SFTP (`FileTransferView`):** `FolderBreadcrumb` (`h=24px` segments, collapsing middle folders to `…` past 5 levels, bold current folder) + stripe-free file table + `TransferCard` drawer (`CapsLabel`, middle-truncated filename, `"3 of 12 · 4.2 MiB/s"`, `Cancel` button, `4px` `accent` bar).
- **Built-in Editor (`RemoteEditorView`):** Single `surface` card container with a `36px` file tab strip (`h=26px` tabs, `maxWidth 180px`, `7px` dirty dot morphing into `×` on hover), `Hairline`, syntax-highlighted code area, `Hairline`, and bottom status line (language, line/col, line ending, dirty state). Opening Editor directly on a server automatically initializes or reuses the pooled SFTP context for that host so browsing or opening files works without first visiting the SFTP tab.
- **Remote Desktop (`RemoteDesktopView`):** Full-height stage framed with `7px` radius and `1px` `hairline` border, topped by a single compact `28px` session control strip (`Fit / 1:1`, `Ctrl+Alt+Del`, Clipboard, Dynamic Resize, Audio Mute, Shared Folders status badge, Fullscreen, Disconnect/Reconnect).

### Privacy Redaction and security modals

- Three-level toggle (`Show Everything`, `Hide Addresses`, `Hide Names & Addresses`) masking sensitive hostnames, IPs, and server names in place with `11px`-tall `r=4px` neutral pills without reflowing rows, paired with a dismissible `RedactionBanner` pill.
- Host-key mismatch, RDP TLS fingerprint TOFU/mismatch, exposed port-forward bind, RDPDR root-folder share, stale-device sync rebootstrap, and destructive Backup `Replace` prompts render as focused `surface-elevated` modals with clear monospace fingerprints and explicit non-default destructive confirmations.

### Settings, backup, local vault, and E2EE sync forms

- Grouped card sections (`CapsLabel` above `surface` card with `Hairline`-separated `40px` rows), inline `28px` inputs, masked secret fields cleared immediately after save, category sidebar + top inline search filter, and explicit inline status badges for Backup export/restore (`Merge` vs `Replace`), Headless Local Vault lock/unlock state, and E2EE Sync (`WebDAV` / `S3` / `Git`, Test Connection, Sync Now, last-sync report).

## Do's and don'ts

### Do

- Route every UI color through `apps/desktop/src/theme/mod.rs` semantic tokens so future custom palettes swap cleanly in one module.
- Enforce `28px` control height, `4px` spacing multiples, and `tnum` tabular numerals across all toolbars, forms, tables, and live metrics.
- Keep tab close buttons, server tool slots, and toolbar telemetry strips width-stable so hover and live updates never shift adjacent controls.
- Keep open sessions alive during page switches (`KeepAlive`) and return keyboard focus immediately to the active terminal pane after sidebar selection, command palette execution, or snippet insertion.
- Verify every view in both Light and Dark modes and both English (`en.toml`) and Vietnamese (`vi.toml`) at the `940 × 600px` minimum window size.

### Don't

- Hardcode hex/RGBA color literals or OS-specific blur assumptions (`NSVisualEffectView`, Acrylic/Mica contrast dependencies) inside `apps/desktop/src/views/` or `apps/desktop/src/components/`.
- Add green status dots to healthy idle rows in the sidebar—reserve row-end status indicators strictly for active transitions or attention states.
- Enable zebra-striping on `Servers`, `SFTP`, `Snippets`, or `Port Forward` tables; rely on clean spacing, `hairline` dividers, and `row-hover`.
- Replay chart entrance animations on live 1s–10s monitor ticks or re-trigger card stagger animations when scrolling lists.
- Put raw passwords, private keys, or sync passphrases into unmasked inputs, logs, or non-zeroized state buffers.
