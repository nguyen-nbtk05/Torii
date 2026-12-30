---
name: Torii
description: Native GPU-accelerated SSH and server operations workspace for Windows and Linux built with Rust, GPUI, gpui-kit, and Lucide icons.
colors:
  window-light: "#E3E4E6"
  window-dark: "#16171B"
  sidebar-light: "#E2E6E9"
  sidebar-dark: "#191B20"
  surface-light: "#F3F3F5"
  surface-dark: "#22242B"
  surface-elevated-light: "#FFFFFF"
  surface-elevated-dark: "#2A2D36"
  surface-sunken-light: "#E4E5E9"
  surface-sunken-dark: "#121318"
  pill-light: "#EFF0F2"
  pill-dark: "#272932"
  control-fill-light: "#E4E5E9"
  control-fill-dark: "#2D303A"
  sub-selected-light: "#D2D3D5"
  sub-selected-dark: "rgba(255, 255, 255, 0.11)"
  hairline-light: "rgba(20, 22, 30, 0.08)"
  hairline-dark: "rgba(255, 255, 255, 0.09)"
  control-border-light: "rgba(20, 22, 30, 0.22)"
  control-border-dark: "rgba(255, 255, 255, 0.22)"
  ink-primary-light: "#18191D"
  ink-primary-dark: "#F4F5F8"
  ink-secondary-light: "#5A5D66"
  ink-secondary-dark: "#A6AAB5"
  ink-tertiary-light: "#8A8D96"
  ink-tertiary-dark: "#747884"
  accent-light: "#4A49C1"
  accent-hover-light: "#3A38B3"
  accent-dark: "#7C7BFF"
  accent-hover-dark: "#6C6AF5"
  on-accent-light: "#FFFFFF"
  on-accent-dark: "#121318"
  accent-muted-light: "#CFCFE8"
  accent-muted-dark: "rgba(124, 123, 255, 0.26)"
  accent-fill-light: "rgba(74, 73, 193, 0.13)"
  accent-fill-dark: "rgba(124, 123, 255, 0.18)"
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
  row-selected-light: "rgba(74, 73, 193, 0.13)"
  row-selected-dark: "rgba(124, 123, 255, 0.20)"
  row-hover-light: "rgba(20, 22, 30, 0.05)"
  row-hover-dark: "rgba(255, 255, 255, 0.06)"
  terminal-bg-light: "#292C33"
  terminal-chrome-light: "#16171B"
  terminal-bg-dark: "#16171B"
  terminal-chrome-dark: "#111216"
  terminal-fg: "#E6E7EA"
typography:
  display:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "26px"
    fontWeight: 700
    lineHeight: 1.2
    letterSpacing: "-0.30px"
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
  nav:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "13.5px"
    fontWeight: 500
    lineHeight: 1.3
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
    fontSize: "10.5px"
    fontWeight: 500
    lineHeight: 1.2
    letterSpacing: "0.48px"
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
  sm: "6px"
  md: "9px"
  lg: "12px"
  panel: "14px"
  card: "16px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "20px"
  xxl: "28px"
components:
  sidebar-row-active:
    backgroundColor: "{colors.accent-light}"
    textColor: "{colors.on-accent-light}"
    typography: "{typography.nav}"
    rounded: "{rounded.md}"
    height: "34px"
    padding: "0 10px"
  floating-pill:
    backgroundColor: "{colors.pill-light}"
    textColor: "{colors.ink-primary-light}"
    typography: "{typography.body}"
    rounded: "9999px"
    height: "32px"
    padding: "0 12px"
  button-primary-pill:
    backgroundColor: "{colors.accent-light}"
    textColor: "{colors.on-accent-light}"
    typography: "{typography.body}"
    rounded: "9999px"
    height: "32px"
    padding: "0 14px"
  card-surface:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-primary-light}"
    rounded: "{rounded.card}"
    padding: "{spacing.lg}"
  card-server-home:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-primary-light}"
    rounded: "{rounded.card}"
    height: "144px"
    padding: "16px"
  card-dashed-new:
    backgroundColor: "transparent"
    textColor: "{colors.ink-secondary-light}"
    rounded: "{rounded.card}"
    height: "144px"
  quick-connect-pill:
    backgroundColor: "{colors.surface-light}"
    textColor: "{colors.ink-primary-light}"
    typography: "{typography.code}"
    rounded: "9999px"
    height: "54px"
    width: "556px"
  keycap:
    backgroundColor: "{colors.surface-elevated-light}"
    textColor: "{colors.ink-primary-light}"
    typography: "{typography.code}"
    rounded: "{rounded.sm}"
    padding: "3px 8px"
  launcher-panel:
    backgroundColor: "{colors.surface-elevated-light}"
    textColor: "{colors.ink-primary-light}"
    rounded: "{rounded.panel}"
    width: "580px"
---

# Design system: Torii

> [!NOTE]
> **Two-phase palette strategy:** During Milestone M5 layout stabilization, Torii adopts a soft cool-mist paper palette (`#E3E4E6` canvas, `#E2E6E9` sidebar, `#F3F3F5` elevated paper cards, `#4A49C1` Indigo single-focus accent, and `#3B94D6` Telemetry Sky secondary series) isolated behind brand-agnostic semantic tokens in `apps/desktop/src/theme/mod.rs`. After layout stabilization, swapping to a custom brand palette harmonizing with `assets/icons/logo-mark.svg` requires editing only `UiPalette::light()` and `UiPalette::dark()`.

## Overview

**Creative North Star: "Soft Elevated Paper on Cool Mist"**

Torii is a native GPU-accelerated SSH and server operations workbench for Windows and Linux built with Rust, GPUI, `gpui-kit`, and curated Lucide icons. Rather than boxing every element inside heavy gray borders, Torii separates visual hierarchy through gentle luminance steps between the cool-mist window canvas (`window`), quiet sidebar (`sidebar`), floating pill toolbars (`pill`), and soft elevated paper cards (`surface`) lifted by diffuse ambient shadows.

Every screen honors single-focus accent discipline: only one or two primary interactive elements per viewport carry solid Indigo (`accent`), while secondary navigation (`Settings` sub-sidebar), inline table actions, and recessed controls stay calm and neutral. Bilingual English and Vietnamese copy (`assets/locales/en.toml` and `assets/locales/vi.toml`) are first-class citizens across all views at the `940 × 600px` minimum window size and `1040 × 660px` default unmaximized window size.

Key characteristics:

- Shadow-lifted paper cards (`#F3F3F5` Light / `#22242B` Dark, `r=16px`) over a calm cool-mist canvas (`#E3E4E6` Light / `#16171B` Dark) with `1px` inset hairline dividers (`rgba(20, 22, 30, 0.08)` Light / `rgba(255, 255, 255, 0.09)` Dark) and zero zebra striping.
- Top-to-bottom Main Sidebar (`196px` default, collapsible to `56px`) with solid Indigo active pills (`#4A49C1`, white icon/label/count), Indigo-tinted Lucide icons for inactive items, sentence-case `Manage` and `Sessions` headers (`Sessions` hidden when empty), and `Settings` anchored at the bottom.
- Floating `32px` pill top toolbars per page (`+ New Server`, `Privacy`, `Open Terminals...`, seamless `appearance(false)` pill search fields with zero double-border boxes).
- Modal-first CRUD editors: `+ New Server`, `+ Add Identity`, `+ Add Snippet`, `+ Add Rule`, and `+ New Remote Desktop` open clean floating `surface-elevated` overlays so list views remain calm and uncluttered.
- KeepAlive session navigation and zero-reflow live updates (`tnum` tabular digits, fixed numeric widths, opacity-toggled close controls, and zero chart appear-animation replay).

## Colors

All colors flow exclusively through `UiPalette` in `apps/desktop/src/theme/mod.rs`, which also synchronizes `gpui-kit`'s global `ThemeColor` tokens so native buttons, switches, focus rings, and scrollbars match Torii automatically.

### Primary and secondary

- **Indigo Primary (`accent`)** — Light `#4A49C1` (hover `#3A38B3`) / Dark `#7C7BFF` (hover `#6C6AF5`): Solid fill for the active Main Sidebar row, top-bar primary pill (`+ New Server`), `ServerCard` `Connect` pill, enabled switches and sliders, active preview pill, and primary Monitor chart series.
- **On Accent (`on-accent`)** — Light `#FFFFFF` / Dark `#121318`: High-contrast foreground on solid `accent` fills (`>= 4.5:1` WCAG AA), backed by dynamic `ink_on_fill(fill)` contrast selection for every status and threshold fill.
- **Muted Accent (`accent-muted`)** — Light `#CFCFE8` / Dark `rgba(124, 123, 255, 0.26)`: Resting circle tint for the Quick Connect submit arrow before a valid target is typed.
- **Accent Wash (`accent-fill`)** — Light `rgba(74, 73, 193, 0.13)` / Dark `rgba(124, 123, 255, 0.18)`: Soft tint for sparkline fills, badges, and split drag-and-drop snap zones.
- **Telemetry Sky (`series-secondary`)** — Light `#3B94D6` / Dark `#6CBCF2`: Secondary Monitor series (Network RX, RAM Cache, GPU VRAM, and Quick Connect `Host` tokens).

### Semantic status

- **Connected Emerald (`success`)** — Light `#24A148` / Dark `#34D158`: Live session dots, synced indicators, and completed transfers.
- **Load Amber (`warning`)** — Light `#A86400` / Dark `#FFB340`: Threshold `>= 75%`, reconnecting/checking states, missing identity warnings, and exposed non-loopback port forwards.
- **Fault Coral (`danger`)** — Light `#D93025` / Dark `#FF6961`: Threshold `>= 90%`, host-key/TLS mismatch errors, connection faults, and destructive actions (`Delete`, `Replace`).

### Neutral surfaces and inks

- **Window Canvas (`window`)** — Light `#E3E4E6` / Dark `#16171B`: Calm cool-mist backdrop behind cards and Settings sub-sidebar.
- **Main Sidebar (`sidebar`)** — Light `#E2E6E9` / Dark `#191B20`: Subtle cool tint separating the left navigation rail without heavy vertical rules.
- **Paper Card Surface (`surface`)** — Light `#F3F3F5` / Dark `#22242B`: Elevated fill for `ServerCard`, the single-card `Servers` table, `Snippets` cards, Monitor cards, and Settings section cards.
- **Elevated Overlay (`surface-elevated`)** — Light `#FFFFFF` / Dark `#2A2D36`: Floating Command Palette, CRUD editor modals, Batch Execution modal, security dialogs, and elevated keycaps (`#FEFFFF` Light).
- **Floating Pill (`pill`) & Control Fill (`control-fill`)** — Light `#EFF0F2` / `#E4E5E9`, Dark `#272932` / `#2D303A`: Top-bar floating capsules, recessed pill search inputs, dropdown pills, and secondary action pills (`Files`, `Monitor`, table `Connect`).
- **Sub-Sidebar Selected (`sub-selected`)** — Light `#D2D3D5` / Dark `rgba(255, 255, 255, 0.11)`: Neutral active pill in the Settings secondary sidebar paired with an `accent`-tinted `14px` icon so it never competes with the solid Indigo `Settings` button in the Main Sidebar.
- **Hairline (`hairline`)** — Light `rgba(20, 22, 30, 0.08)` / Dark `rgba(255, 255, 255, 0.09)`: Crisp `1px` inset row separators inside cards.
- **Ink Hierarchy:** `ink-primary` (`#18191D` / `#F4F5F8`), `ink-secondary` (`#5A5D66` / `#A6AAB5`), and `ink-tertiary` (`#8A8D96` / `#747884`).
- **Terminal Surface (`terminal-bg` / `terminal-chrome` / `terminal-fg`)** — Always dark (`#292C33` / `#16171B` Light, `#16171B` / `#111216` Dark, foreground `#E6E7EA`) for terminal viewports, Find bars, Settings terminal preview, and snippet code blocks.

### Named color rules

- **The Palette Portability Rule.** Every color read in `apps/desktop/src/views/`, `apps/desktop/src/components/`, and `apps/desktop/src/app/` MUST come from `UiPalette` in `apps/desktop/src/theme/mod.rs`—never raw `rgb(...)` or `rgba(...)` literals.
- **The Single-Focus Accent Rule.** Solid Indigo `accent` is reserved for primary navigation selection in the Main Sidebar, primary call-to-action pills (`+ New Server`, card `Connect`), active toggles/sliders, and primary chart series.
- **The Always-Dark Terminal Rule.** Terminal canvases, terminal Find bars, Settings live terminal previews, and snippet code previews stay dark in both Light and Dark modes.

## Typography

UI font: `Segoe UI` (Windows) or `Inter, Noto Sans` (Linux). Monospace font: `JetBrains Mono` (falling back to `Cascadia Mono`, `Consolas`, or system monospace) for endpoints, Quick Connect, terminal output, editor buffers, keycaps, and tabular metrics.

- **Display / Page Title** (Bold `700`, `26px`, tracking `-0.3px`): Used once per management/settings page (`Servers`, `Identities`, `Snippets`, `Port Forwards`, `Remote Desktop`, Settings detail titles); omitted on `Home` where the Quick Connect hero leads directly.
- **Quick Connect Hero** (Monospace `16px`): Large borderless input text (`user@host:22`) centered inside the `54px` pill.
- **Headline Metric (`metric-xl`)** (Semibold `600`, `26px`, `tnum`): One primary figure per Monitor card.
- **Sidebar Nav** (Medium `500` / Semibold `600` active, `13.5px`): Left navigation labels paired with `16px` Lucide icons.
- **Title / Row Primary** (Semibold `600`, `13px`): Card titles, server names, and Settings row titles.
- **Body / Controls** (Regular `400` / Medium `500`, `12.5–13px`): Table cells, pill buttons, and Settings controls.
- **Help / Subtitle** (Regular `400`, `11px`, `ink-secondary`): One-line Settings descriptions and secondary server notes.
- **Eyebrow / Table Header (`CapsLabel`)** (Medium `500`, `10.5px`, UPPERCASE, tracking `+0.48px`): Placed outside above Settings cards (`FONT`, `CLIPBOARD`), on `Servers` column headers (`NAME`, `ADDRESS`), and on `ServerCard` metadata labels (`LAST USED`, `IDENTITY`).
- **Group Label** (Medium `500`, `11px`, sentence case, `ink-tertiary`): Used for sidebar groups (`Manage`, `Sessions`, `Torii`, `Terminal`) and inline folder group headers inside the `Servers` table (`CI`, `Home Lab`, `Production`).

## Layout

Torii uses a persistent collapsible Main Sidebar plus flexible Detail Stage with generous breathing room (`28px` horizontal page padding) and soft floating `32px` top pill bars.

- **Window dimensions:** Minimum `940 × 600px`; default unmaximized `1040 × 660px` centered so the full workbench fits comfortably on 1080p high-DPI (`125%`–`150%`) displays.
- **Main Sidebar:** `196px` default (`56px` collapsed via `PanelLeft` button or `Ctrl+B`), `34px` rows (`r=9px`, `px=10px`).
- **Top Floating Pill Bar:** `44px` band sharing the `window` backdrop, holding `32px` rounded-pill clusters (`Privacy | Open Terminals...`, `+ New Server`, `Search` pill, Settings `< >` / `Reset` / `Preview`).
- **Home view:** Two clean states—when no servers are saved, centers a white `68×68px` rounded-`16px` Torii emblem card, `54px` Quick Connect pill (`maxWidth 556px`), smart `"Did you mean ...?"` suggestion slot, single `Open Local Terminal` pill, and subtle version footer; when servers exist, anchors the Quick Connect pill near the top above a responsive `3`-column `ServerCard` grid (`minWidth 260px`, `h=144px`, `gap=16px`, `r=16px`) finishing with a dashed-border `+ New Server` ghost card.
- **Servers view:** Single elevated `r=16px` paper table card grouping servers under inline folder headers (`CI`, `Home Lab`, `Production`) with right-aligned folder counts, `52px` two-line rows, flat `Files` / `Monitor` text actions, and a soft pill `Connect` button (accented on hover); Local Shell launches cleanly from `Open Terminals...` in the top pill bar.
- **Snippets view:** Top title + `+ Add Snippet` / `Search` pill bar above a `3`-column `r=16px` card grid previewing `3–4` lines of monospace code per snippet, plus a centered **Parallel Batch Execution Modal** displaying an Indigo progress bar and side-by-side server output columns.
- **Settings view:** Three-column shell keeping the Main Sidebar (`Settings` solid Indigo at bottom), a borderless `188px` Sub-Sidebar (`Torii`: General, Backup & Vault, E2EE Sync, Monitor; `Terminal`: Text, Colors, Behavior & Shell, Keyboard; `About`) with neutral `#D2D3D5` active pills and Indigo-tinted active icons, and a scrollable Detail column of `r=16px` paper cards with inset `1px` hairlines, live `Colors` terminal playground + theme preview grid, and elevated `Keycap` shortcut rows.
- **Monitor Dashboard breakpoint:** `>= 760px` renders 2 columns (`16px` gap) with `CoreTile` 8/16 grids (`75%`/`90%` thresholds, WCAG AA ink above `70%`), `15%` peak headroom two-series charts, compact 3-line Multi-GPU blocks, and right-aligned tabular process columns.

## Elevation and depth

Torii achieves depth natively in GPUI across Windows and Linux using multi-layer opaque `BoxShadow` stacks without depending on OS translucency or blur APIs:

- **Paper cards (`card_shadow`):** Subtle dual ambient + contact shadow (`0 6px 18px rgba(18, 22, 38, 0.06)` + `0 1px 3px rgba(18, 22, 38, 0.04)` Light; deeper `0.26`/`0.16` Dark).
- **Floating top pills (`pill_shadow`):** Crisp low-lift shadow (`0 2px 8px rgba(18, 22, 38, 0.06)` Light; `0.22` Dark).
- **Quick Connect hero (`hero_shadow`):** Elevated focus shadow (`0 10px 26px rgba(18, 22, 38, 0.09)` + `0 2px 6px rgba(18, 22, 38, 0.05)` Light; `0.32` Dark).
- **Floating modals and Command Palette (`modal_shadow`):** Deep separation shadow (`0 18px 42px rgba(0, 0, 0, 0.24)` Light / `0.48` Dark) over a soft `modal_scrim`.
- **Keycaps (`keycap_shadow`):** Tight `1px` tactile edge shadow (`0 1px 2px rgba(18, 22, 38, 0.12)`).

## Motion and animation

All animations live behind `apps/desktop/src/theme/motion.rs` using GPUI's native `AnimationExt` and `SpringAnimation` primitives, which honor `App::reduce_motion()` automatically and stop scheduling frames as soon as motion settles:

- **Single-layer page arrival (`160ms`, `cubic-bezier(0.22, 1.0, 0.36, 1.0)`):** Switching top-level navigation pages or Settings sub-categories glides the active stage in with a `5px` upward settle and `0 -> 1` fade without staggering individual cards or re-triggering on scroll.
- **Floating modals and Command Palette (`160ms`):** Scrim backdrops cross-fade in while dialog panels and the Command Palette settle smoothly over `8–10px`.
- **Structural spring (`response 0.28s`, `damping 0.86`):** Collapsing and expanding the Main Sidebar (`196px <-> 56px`) runs on a velocity-preserving damped spring (`with_spring`), paired with a `260ms` upward glide on the `Closed Tab Undo` toast.
- **Ambient Home aurora & starlight (`60 FPS`):** On the empty Home canvas, three wide analytical Gaussian pastel washes (Indigo, Telemetry Sky, and soft Rose) sit behind 18 delicate saturated accent sparks (`2.4–6.5px`) with subtle luminous halos drifting radially over a seamless `720s` loop, freezing automatically under `Reduce Motion` and unmounting immediately when leaving empty Home.
- **Zero-flicker telemetry meters (`response 0.28s`, critically damped `1.0`):** Monitor `UsageBar`, `SplitBar`, `CoreTile`, GPU meters, and `ServerCard` mini bars smoothly retarget across live samples without overshooting or replaying on initial mount, while `AreaChart` and `LineChart` keep `.appear(false)`.

## Interaction and iconography

- **Curated Lucide icons:** Embedded selectively via `gpui_kit::assets::icon_assets!` composed with `gpui_kit::assets::Assets` plus Torii's native `logo-mark.svg`, keeping binary overhead minimal while giving every sidebar item, pill button, card action, and Settings sub-category a crisp `14–16px` vector icon.
- **Borderless pill inputs:** Every search field and Quick Connect bar uses `Input::appearance(false)` inside a single pill container so nested rectangular input boxes never appear.
- **KeepAlive & modals:** Switching pages never tears down active SSH, PTY, SFTP, Monitor, or Remote Desktop handles; CRUD forms open as dismissible floating modals (`Esc` or backdrop click closes cleanly).
- **Drag and drop:** Supports external file/folder drop onto SFTP panes, interactive 4-edge (`Left`/`Right`/`Top`/`Bottom`) split snap overlays in Workspace, and folder reassignment on Servers.

## Do's and don'ts

### Do

- Route every UI color through `UiPalette` in `apps/desktop/src/theme/mod.rs` and synchronize `gpui-kit` global theme colors on mode switches.
- Use `Input::appearance(false)` whenever embedding an input inside a rounded pill or custom container.
- Lift cards with `card_shadow` on the cool-mist `window` canvas and keep internal dividers inset from card corners.
- Keep `Sessions` hidden in the sidebar until at least one workspace tab is open, and render `+ New Server` as both a top-right Indigo pill and a dashed ghost card at the end of the Home grid.
- Verify Light and Dark modes plus English and Vietnamese localization at `940 × 600px` and `1040 × 660px`.

### Don't

- Render rectangular bordered inputs inside pill containers (double-border boxes).
- Put heavy dark borders around every button or use zebra striping on `Servers`, `SFTP`, `Port Forward`, or `Snippets` tables.
- Leave empty placeholder text in the sidebar when no sessions are open or clutter `Home` with multiple unrequested local-shell buttons.
- Hardcode raw `rgb(...)` or `rgba(...)` literals outside `apps/desktop/src/theme/mod.rs`.
- Put raw secrets in unmasked fields, logs, or non-zeroized buffers.
