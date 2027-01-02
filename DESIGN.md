---
name: Torii
description: Native GPU-accelerated SSH and server operations workspace for Windows and Linux built with Rust, GPUI, gpui-kit, and Lucide icons.
colors:
  window-light: "#E8E5E1"
  window-dark: "#141312"
  sidebar-light: "#E5E2DD"
  sidebar-dark: "#191716"
  surface-light: "#F7F5F2"
  surface-dark: "#211F1D"
  surface-elevated-light: "#FFFFFF"
  surface-elevated-dark: "#2B2825"
  surface-sunken-light: "#E6E2DC"
  surface-sunken-dark: "#100F0E"
  pill-light: "#F3F1EE"
  pill-dark: "#262321"
  control-fill-light: "#E9E6E1"
  control-fill-dark: "#2E2A27"
  sub-selected-light: "#D7D3CD"
  sub-selected-dark: "rgba(255, 245, 238, 0.10)"
  hairline-light: "rgba(34, 30, 28, 0.08)"
  hairline-dark: "rgba(255, 245, 238, 0.09)"
  control-border-light: "rgba(34, 30, 28, 0.20)"
  control-border-dark: "rgba(255, 245, 238, 0.22)"
  ink-primary-light: "#1E1A18"
  ink-primary-dark: "#F5F2EE"
  ink-secondary-light: "#5E5752"
  ink-secondary-dark: "#AFA8A2"
  ink-tertiary-light: "#675F59"
  ink-tertiary-dark: "#99918A"
  accent-light: "#D42F1A"
  accent-hover-light: "#B82513"
  accent-dark: "#FF7645"
  accent-hover-dark: "#F25B3A"
  on-accent-light: "#FFFFFF"
  on-accent-dark: "#141312"
  accent-muted-light: "#E8B7AE"
  accent-muted-dark: "rgba(255, 118, 69, 0.28)"
  accent-fill-light: "rgba(212, 47, 26, 0.12)"
  accent-fill-dark: "rgba(255, 118, 69, 0.18)"
  series-secondary-light: "#1F7A8C"
  series-secondary-dark: "#5CC8D7"
  series-secondary-fill-light: "rgba(31, 122, 140, 0.16)"
  series-secondary-fill-dark: "rgba(92, 200, 215, 0.16)"
  success-light: "#248A49"
  success-dark: "#34D158"
  success-halo-light: "rgba(36, 138, 73, 0.15)"
  success-halo-dark: "rgba(52, 209, 88, 0.20)"
  warning-light: "#A66300"
  warning-dark: "#FFB340"
  danger-light: "#B81D24"
  danger-dark: "#FF5449"
  row-selected-light: "rgba(212, 47, 26, 0.12)"
  row-selected-dark: "rgba(255, 118, 69, 0.18)"
  row-hover-light: "rgba(34, 30, 28, 0.05)"
  row-hover-dark: "rgba(255, 245, 238, 0.06)"
  terminal-bg-light: "#1F1C1A"
  terminal-chrome-light: "#141312"
  terminal-bg-dark: "#141312"
  terminal-chrome-dark: "#0E0D0C"
  terminal-fg: "#E6E4E1"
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
    fontSize: "14px"
    fontWeight: 500
    lineHeight: 1.3
  title:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "14px"
    fontWeight: 600
    lineHeight: 1.35
  body:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "13.5px"
    fontWeight: 400
    lineHeight: 1.4
  help:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.35
  label:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "11px"
    fontWeight: 500
    lineHeight: 1.2
    letterSpacing: "0.48px"
  axis:
    fontFamily: "Segoe UI, Inter, Noto Sans, sans-serif"
    fontSize: "10.5px"
    fontWeight: 400
    lineHeight: 1.2
    fontFeature: "tnum"
  code:
    fontFamily: "JetBrains Mono, Cascadia Mono, Consolas, monospace"
    fontSize: "12.5px"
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
  xxs: "2px"
  xs: "4px"
  tight: "6px"
  sm: "8px"
  md: "12px"
  popover: "14px"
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
    height: "156px"
    padding: "16px"
  card-dashed-new:
    backgroundColor: "transparent"
    textColor: "{colors.ink-secondary-light}"
    rounded: "{rounded.card}"
    height: "156px"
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
> **Torii Brand Palette:** Torii harmonizes its desktop UI directly with `assets/icons/logo-mark.svg`, `assets/icons/app-icon.svg`, and the bundled `Torii Light` / `Torii Dark` terminal themes—pairing Japanese Torii Vermilion (`#D42F1A` Light / `#FF7645` Dark) and Kyoto Slate-Teal (`#1F7A8C` / `#5CC8D7`) over warm washi-stone paper (`#E8E5E1` / `#F7F5F2`) and obsidian dark (`#141312` / `#211F1D`) surfaces isolated behind brand-agnostic semantic tokens in `apps/desktop/src/theme/mod.rs`.

## Overview

**Creative North Star: "Warm Washi Paper & Torii Vermilion"**

Torii is a native GPU-accelerated SSH and server operations workbench for Windows and Linux built with Rust, GPUI, `gpui-kit`, and curated Lucide icons. Rather than boxing every element inside heavy dark borders, Torii separates visual hierarchy through gentle luminance steps between the warm mineral window canvas (`window`), quiet sidebar (`sidebar`), floating pill toolbars (`pill`), and soft elevated washi paper cards (`surface`) lifted by diffuse ambient shadows.

Every screen honors single-focus accent discipline: only one or two primary interactive elements per viewport carry solid Torii Vermilion (`accent`), while secondary navigation (`Settings` sub-sidebar), inline table actions, and recessed controls stay calm and neutral. Bilingual English and Vietnamese copy (`assets/locales/en.toml` and `assets/locales/vi.toml`) are first-class citizens across all views at the `940 × 600px` minimum window size and `1040 × 660px` default unmaximized window size.

Key characteristics:

- Shadow-lifted paper cards (`#F7F5F2` Light / `#211F1D` Dark, `r=16px`) over a calm warm-stone canvas (`#E8E5E1` Light / `#141312` Dark) with `1px` inset hairline dividers (`rgba(34, 30, 28, 0.08)` Light / `rgba(255, 245, 238, 0.09)` Dark) and zero zebra striping.
- Top-to-bottom Main Sidebar (`196px` default, drag-resizable `176–320px`, collapsible to `56px`) with solid Vermilion active pills (`#D42F1A` Light / `#FF7645` Dark), Vermilion-tinted Lucide icons for inactive items, sentence-case `Manage` and `Sessions` headers (`Sessions` hidden when empty), and `Settings` anchored at the bottom.
- Floating `32px` pill top toolbars aligned inside a uniform `52px` header band (`PAGE_PADDING_X_PX = 20px` flush with page cards below) with seamless `appearance(false)` pill search fields and zero double-border boxes.
- Modal-first CRUD editors and bottom-right auto-dismissing severity toasts (green/amber/red/vermilion) so list views remain calm and never shift vertically.
- KeepAlive session navigation and zero-reflow live updates (`tnum` tabular digits, fixed numeric widths, opacity-toggled close controls, and zero chart appear-animation replay).

## Colors

All colors flow exclusively through `UiPalette` in `apps/desktop/src/theme/mod.rs`, which also synchronizes `gpui-kit`'s global `ThemeColor` and derived `ThemeTokens` via `Theme::update(...)` so native buttons, switches, focus rings, inputs, and scrollbars match Torii automatically.

### Primary and secondary

- **Torii Vermilion (`accent`)** — Light `#D42F1A` (hover `#B82513`, exact `logo-mark.svg` pillar) / Dark `#FF7645` (hover `#F25B3A`, exact `logo-mark.svg` lintel and `torii-dark.toml` cursor): Solid fill for the active Main Sidebar row, top-bar primary pill (`+ New Server`), `ServerCard` `Connect` pill, enabled switches and sliders, active preview pill, and primary Monitor chart series.
- **On Accent (`on-accent`)** — Light `#FFFFFF` (`4.99:1` WCAG AA on `#D42F1A`) / Dark `#141312` (`7.08:1` WCAG AAA on `#FF7645`), backed by dynamic `ink_on_fill(fill)` contrast selection for every status and threshold fill.
- **Muted Accent (`accent-muted`)** — Light `#E8B7AE` / Dark `rgba(255, 118, 69, 0.28)`: Resting circle tint for the Quick Connect submit arrow before a valid target is typed.
- **Accent Wash (`accent-fill`)** — Light `rgba(212, 47, 26, 0.12)` / Dark `rgba(255, 118, 69, 0.18)`: Soft tint for sparkline fills, badges, and split drag-and-drop snap zones.
- **Kyoto Slate-Teal (`series-secondary`)** — Light `#1F7A8C` / Dark `#5CC8D7`: Secondary Monitor series (Network RX, RAM Cache, GPU VRAM, and Quick Connect `Host` tokens).

### Semantic status

- **Connected Emerald (`success`)** — Light `#248A49` / Dark `#34D158`: Live session dots, synced indicators, success toasts, and completed transfers.
- **Load Amber (`warning`)** — Light `#A66300` / Dark `#FFB340`: Threshold `>= 75%`, reconnecting/checking states, missing identity warnings, warning toasts, and exposed non-loopback port forwards.
- **Fault Crimson (`danger`)** — Light `#B81D24` / Dark `#FF5449`: Threshold `>= 90%`, host-key/TLS mismatch errors, connection faults, error toasts, and destructive actions (`Delete`, `Replace`).

### Neutral surfaces and inks

- **Window Canvas (`window`)** — Light `#E8E5E1` / Dark `#141312`: Calm warm-stone / obsidian backdrop behind cards and Settings sub-sidebar.
- **Main Sidebar (`sidebar`)** — Light `#E5E2DD` / Dark `#191716`: Subtle tonal step separating the left navigation rail without heavy vertical rules.
- **Paper Card Surface (`surface`)** — Light `#F7F5F2` / Dark `#211F1D`: Elevated fill for `ServerCard`, the single-card `Servers` table, `Snippets` cards, Monitor cards, and Settings section cards.
- **Elevated Overlay (`surface-elevated`)** — Light `#FFFFFF` / Dark `#2B2825`: Floating Command Palette, CRUD editor modals, Batch Execution modal, security dialogs, status toasts, modal inputs, and elevated keycaps.
- **Floating Pill (`pill`) & Control Fill (`control-fill`)** — Light `#F3F1EE` / `#E9E6E1`, Dark `#262321` / `#2E2A27`: Top-bar floating capsules, recessed pill search inputs, dropdown pills, and secondary action pills (`Files`, `Monitor`, table `Connect`).
- **Sub-Sidebar Selected (`sub-selected`)** — Light `#D7D3CD` / Dark `rgba(255, 245, 238, 0.10)`: Neutral active pill in the Settings secondary sidebar paired with an `accent`-tinted `14px` icon so it never competes with the solid Vermilion `Settings` button in the Main Sidebar.
- **Hairline (`hairline`)** — Light `rgba(34, 30, 28, 0.08)` / Dark `rgba(255, 245, 238, 0.09)`: Crisp `1px` inset row separators inside cards.
- **Ink Hierarchy:** `ink-primary` (`#1E1A18` / `#F5F2EE`), `ink-secondary` (`#5E5752` / `#AFA8A2`), and `ink-tertiary` (`#675F59` / `#99918A`, all `>= 4.5:1` WCAG AA across neutral surfaces).
- **Terminal Surface (`terminal-bg` / `terminal-chrome` / `terminal-fg`)** — Always dark (`#1F1C1A` / `#141312` Light, `#141312` / `#0E0D0C` Dark, foreground `#E6E4E1`) for terminal viewports, Find bars, Settings terminal preview, and snippet code blocks.

### Named color rules

- **The Palette Portability Rule.** Every color read in `apps/desktop/src/views/`, `apps/desktop/src/components/`, and `apps/desktop/src/app/` MUST come from `UiPalette` in `apps/desktop/src/theme/mod.rs`—never raw `rgb(...)` or `rgba(...)` literals.
- **The Single-Focus Accent Rule.** Solid Torii Vermilion `accent` is reserved for primary navigation selection in the Main Sidebar, primary call-to-action pills (`+ New Server`, card `Connect`), active toggles/sliders, and primary chart series.
- **The Always-Dark Terminal Rule.** Terminal canvases, terminal Find bars, Settings live terminal previews, and snippet code previews stay dark in both Light and Dark modes.

## Typography

UI font: `Segoe UI` (Windows) or `Inter, Noto Sans` (Linux). Monospace font: `JetBrains Mono` (falling back to `Cascadia Mono`, `Consolas`, or system monospace) for endpoints, Quick Connect, terminal output, editor buffers, keycaps, and tabular metrics.

- **Display / Page Title** (Bold `700`, `26px`, tracking `-0.3px`): Used once per management/settings page (`Servers`, `Identities`, `Snippets`, `Port Forwards`, `Remote Desktop`, Settings detail titles); omitted on `Home` where the Quick Connect hero leads directly.
- **Quick Connect Hero** (Monospace `16px`): Large borderless input text (`user@host:22`) centered inside the `54px` pill.
- **Headline Metric (`metric-xl`)** (Semibold `600`, `26px`, `tnum`): One primary figure per Monitor card.
- **Sidebar Nav** (Medium `500` / Semibold `600` active, `13.5px`): Left navigation labels paired with `16px` Lucide icons.
- **Title / Row Primary** (Semibold `600`, `14px`): Card titles, server names, and Settings row titles.
- **Body / Controls** (Regular `400` / Medium `500`, `13.5px`): Table cells, pill buttons, and Settings controls.
- **Help / Subtitle** (Regular `400`, `12px`, `ink-secondary`): One-line Settings descriptions and secondary server notes.
- **Eyebrow / Table Header (`CapsLabel`)** (Medium `500`, `11px`, UPPERCASE, tracking `+0.48px`): Placed outside above Settings cards (`FONT`, `CLIPBOARD`), on `Servers` column headers (`NAME`, `ADDRESS`), and on `ServerCard` metadata labels (`LAST USED`, `IDENTITY`).
- **Group Label** (Medium `500`, `11px`, sentence case, `ink-tertiary`): Used for sidebar groups (`Manage`, `Sessions`, `Torii`, `Terminal`) and inline folder group headers inside the `Servers` table (`CI`, `Home Lab`, `Production`).

## Layout

Torii uses a persistent collapsible Main Sidebar plus flexible Detail Stage with balanced breathing room (`20px` horizontal page padding) and soft floating `32px` top pill bars.

- **Window dimensions:** Minimum `940 × 600px`; default unmaximized `1040 × 660px` centered so the full workbench fits comfortably on 1080p high-DPI (`125%`–`150%`) displays.
- **Main Sidebar:** `196px` default (drag-resizable `176–320px`, collapsed `56px` via `PanelLeft` button or `Ctrl+B`), `34px` rows (`r=9px`, `px=10px`). Active `Sessions` automatically elevate above `Manage` whenever open workspaces exist.
- **Top Floating Pill Bar:** `52px` uniform header band sharing the `window` backdrop, holding `32px` rounded-pill clusters (`Privacy | Open Terminals...`, `+ New Server`, `Search` pill, Settings `< >` / `Reset` / `Preview`).
- **Home view:** Two clean states—when no servers are saved, centers a white `68×68px` rounded-`16px` Torii emblem card, `54px` Quick Connect pill (`maxWidth 556px`), smart `"Did you mean ...?"` suggestion slot, single `Open Local Terminal` pill, and subtle version footer; when servers exist, anchors the Quick Connect pill near the top above a responsive `3`-column `ServerCard` grid (`minWidth 260px`, `h=156px`, `gap=12px`, `r=16px`, fitting 3 columns cleanly at `1040px`) finishing with a dashed-border `+ New Server` ghost card.
- **Servers view:** Single elevated `r=16px` paper table card grouping servers under inline folder headers (`CI`, `Home Lab`, `Production`) with right-aligned folder counts, `48px` two-line rows, flat `Files` / `Monitor` text actions, and a soft pill `Connect` button (accented on hover); Local Shell launches cleanly from `Open Terminals...` in the top pill bar.
- **Snippets view:** Top title + `+ Add Snippet` / `Search` pill bar above a `3`-column `r=16px` card grid previewing `3–4` lines of monospace code per snippet, plus a centered **Parallel Batch Execution Modal** displaying a Vermilion progress bar and side-by-side server output columns.
- **Settings view:** Three-column shell keeping the Main Sidebar (`Settings` solid Vermilion at bottom), a borderless `212px` Sub-Sidebar (`Torii`: General, Backup & Vault, E2EE Sync, Monitor; `Terminal`: Text, Colors, Behavior & Shell, Keyboard; `About`) with neutral `sub-selected` (`#D7D3CD` / `rgba(255,245,238,0.10)`) active pills and Vermilion-tinted active icons, and a scrollable Detail column of `r=16px` paper cards with inset `1px` hairlines, live `Colors` terminal playground + theme preview grid, and elevated `Keycap` shortcut rows.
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
- **Structural spring (`response 0.28s`, `damping 0.86`):** Collapsing and expanding the Main Sidebar (`width <-> 56px`) or resetting its drag-resized width (`176–320px`) runs on a velocity-preserving damped spring (`with_spring`), paired with a `260ms` upward glide on floating bottom toasts.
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
