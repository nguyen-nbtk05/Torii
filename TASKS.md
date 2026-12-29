# Milestone M5 UI/UX polish atomic task ledger

Authoritative companion to [PLAN.md](PLAN.md) ([Tiếng Việt](PLAN.vi.md)) and [DESIGN.md](DESIGN.md). Every task below defines its exact crate and file scope, non-negotiable invariants, failure traps to avoid, and mandatory acceptance tests. Do not check off a task until every invariant and test listed under it is implemented and passing.

## Global M5 UI/UX engineering invariants

- Zero `.unwrap()`, `.expect()`, `panic!`, `todo!`, `unimplemented!`, `println!`, or silent `let _ =` error swallowing in production code outside `#[cfg(test)]`.
- Strict architectural boundaries: do not modify `crates/domain` shared contracts or SQLite schema version 3 during this UI/UX workstream; never introduce blocking filesystem, SQLite, crypto, or network I/O on the GPUI UI thread; keep pure layout/parsing/filtering/redaction logic in deterministic testable helpers.
- Palette portability: zero raw `rgb(...)` or `rgba(...)` literals inside `apps/desktop/src/views/` or `apps/desktop/src/components/`; route every color through `UiPalette` semantic methods in `apps/desktop/src/theme/mod.rs` so future custom brand palettes swap in one file.
- Cross-platform native rendering: zero reliance on OS translucency or blur materials (`NSVisualEffectView`, Acrylic, Mica) for contrast; every surface and text pair must be legible on opaque GPUI fills across Windows and Linux.
- Zero-reflow live updates: enforce tabular numeric layout (`tnum`), fixed right-aligned numeric column widths, width-stable opacity-toggled close icons, and pre-reserved toolbar telemetry slots so live monitor ticks and hover interactions never shift sibling controls.
- Keep `assets/locales/en.toml` and `assets/locales/vi.toml` at 100% key and placeholder parity using natural Vietnamese technical phrasing, ensuring diacritics and longer Vietnamese labels fit cleanly at `940 × 600px`.
- Before committing any checkpoint, pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask quality`, and `cargo test --workspace --all-targets`.

---

## Checkpoint 1 — Close M4 in docs, promote `DESIGN.md`, and publish M5 UI/UX plan

- [x] **1.1 Verify M4 CI on `main`, close M4 and open M5 in bilingual docs, promote `DESIGN.md`, and publish M5 `PLAN.md`, `PLAN.vi.md`, and `TASKS.md`**
  - **Scope:** `docs/roadmap.md`, `docs/vi/roadmap.md`, `docs/architecture.md`, `docs/vi/architecture.md`, `DESIGN.md`, `PLAN.md`, `PLAN.vi.md`, `TASKS.md`, `xtask/src/naming.rs`.
  - **Invariants:** M4 marked `Completed` only after Linux and Windows CI passed on `main`; `xtask/src/naming.rs` recognizes 6/8-digit CSS `#RRGGBB`/`#RRGGBBAA` hex color literals in Markdown while continuing to flag short work codes (`#D01`, `#CP1`); single-line Markdown prose rule, naming policy, and symmetric EN-VI heading structure verified by `cargo xtask quality`.
  - **Acceptance tests:** `cargo fmt --all -- --check`, `cargo clippy -p xtask --all-targets -- -D warnings`, `cargo xtask quality`, and `cargo test -p xtask` pass cleanly.

---

## Checkpoint 2 — Semantic theme engine, hardcoded color elimination, and M4 cleanups

- [x] **2.1 Expand `apps/desktop/src/theme/mod.rs` with `UiPalette`, spacing, radius, and typography constants, and raise min window size to `940 × 600px`**
  - **Scope:** `apps/desktop/src/theme/mod.rs`, `apps/desktop/src/main.rs`.
  - **Invariants:**
    - Define `UiPalette` in `apps/desktop/src/theme/mod.rs` exposing every semantic token from `DESIGN.md` for Light and Dark modes (`window`, `surface`, `surface_elevated`, `surface_sunken`, `pill`, `hairline`, `control_border`, `ink_primary`, `ink_secondary`, `ink_tertiary`, `accent`, `on_accent` — Light `#FFFFFF` / Dark `#121318`, `accent_fill`, `series_secondary`, `series_secondary_fill`, `success`, `success_halo`, `warning`, `danger`, `row_selected`, `row_hover`, `terminal_bg`, `terminal_fg`, plus helpers `threshold_color(percent: f64)` returning `danger` at `>= 90.0`, `warning` at `>= 75.0`, and `accent` below, and `ink_on_fill(fill: Hsla) -> Hsla` choosing `#FFFFFF` vs `#121318` by relative luminance for `>= 4.5:1` WCAG AA contrast).
    - Define typed layout constants matching `DESIGN.md`: `CONTROL_HEIGHT_PX = 28.0`, `TOOLBAR_CAPSULE_HEIGHT_PX = 30.0`, `TABLE_ROW_HEIGHT_PX = 40.0`, `SIDEBAR_MIN_PX = 216.0`, `SIDEBAR_DEFAULT_PX = 224.0`, `SIDEBAR_MAX_PX = 280.0`, `WINDOW_MIN_WIDTH_PX = 940.0`, `WINDOW_MIN_HEIGHT_PX = 600.0`, spacing scale (`4, 8, 12, 16, 20, 24`), and radius scale (`4, 5, 7, 10, 14, 16`).
    - Keep `UiPalette` brand-agnostic so swapping Phase-1 baseline Indigo/Sky values to a future custom Torii palette requires editing only `UiPalette::light()` / `UiPalette::dark()`.
    - Update `WindowOptions.window_min_size` in `apps/desktop/src/main.rs` to `Size::new(px(940.0), px(600.0))`.
  - **Acceptance tests:** Unit tests in `apps/desktop/src/theme/mod.rs` verifying Light/Dark palette resolution, `threshold_color` boundary values (`74.9`, `75.0`, `89.9`, `90.0`), `ink_on_fill` WCAG AA (`>= 4.5:1`) contrast ratios for `accent`, `warning`, and `danger` fills in both Light and Dark modes, always-dark `terminal_bg` contrast in both modes, and theme mode resolution.

- [x] **2.2 Replace every hardcoded `rgb(...)` / `rgba(...)` color literal across `apps/desktop/src/views/` and `apps/desktop/src/components/` with `UiPalette` tokens**
  - **Scope:** `apps/desktop/src/components/{sidebar.rs,confirm_dialog.rs,host_key_dialog.rs,paste_confirm_dialog.rs,tls_verify_dialog.rs}`, `apps/desktop/src/views/{home,servers,workspace,terminal,file_transfer,editor,monitor,port_forward,snippets,identities,remote_desktop,settings}/**`.
  - **Invariants:**
    - Eliminate all 65 existing raw `rgb(...)`/`rgba(...)` calls across views and components (except genuine terminal ANSI palette colors emitted by `crates/terminal::TerminalEngine` snapshots in `views/terminal/mod.rs`, which map terminal cell RGB values rather than chrome colors).
    - Apply consistent `surface_elevated` + `hairline` styling to all five security/confirmation modals (`confirm_dialog`, `host_key_dialog`, `paste_confirm_dialog`, `tls_verify_dialog`, plus root-share/replace/rebootstrap prompts) with clear monospace fingerprints and `danger` accent exclusively on destructive actions.
  - **Failure traps to avoid:** Do not break terminal ANSI cell color rendering (`RgbColor` from `TerminalFrameSnapshot`) while removing chrome `rgb(...)` literals; keep terminal canvas and Find bar backgrounds always dark via `palette.terminal_bg`.
  - **Acceptance tests:** Compile and run full `cargo test -p desktop`; add a targeted test or check verifying zero hardcoded chrome `rgb(` / `rgba(` calls remain outside `apps/desktop/src/theme/mod.rs` and terminal cell ANSI conversion.

- [x] **2.3 Resolve the three carry-over correctness cleanups from M4 review**
  - **Scope:** `apps/desktop/src/app/security_actions.rs`, `apps/desktop/src/views/remote_desktop/mod.rs`, `crates/remote/src/vnc/mod.rs`.
  - **Invariants:**
    - In `apps/desktop/src/app/security_actions.rs` (`handle_delete_remote_desktop`): acquire `services.settings_lock.lock().await` before deleting the profile, look up the authoritative current `secret_ref` directly from `services.remote_desktops.get(profile_id)` inside the lock (instead of trusting a stale UI snapshot), delete the profile and associated secret consistently, and reload UI profiles cleanly.
    - In `apps/desktop/src/views/remote_desktop/mod.rs` (`confirm_approved_share_connect`): verify `self.select_profile(approved_profile.id, cx)` (or check locked-profile eligibility so a locked pane never connects to a different profile) before invoking `self.start_session(approved_profile, cx)`, surfacing a clear warning if selection is rejected.
    - In `crates/remote/src/vnc/mod.rs`: remove the dead `saw_framebuffer_event` local variable and `let _ = saw_framebuffer_event;` statement cleanly while keeping the existing `refresh_due` logic intact.
  - **Acceptance tests:** Unit tests covering locked-pane rejection in `confirm_approved_share_connect`, fresh `secret_ref` cleanup during concurrent delete/save in `apps/desktop`, and existing VNC loopback tests passing cleanly with zero Clippy warnings.

---

## Checkpoint 3 — Three-zone Sidebar, Command Palette, New Session launcher, and Privacy Redaction

- [x] **3.1 Upgrade `apps/desktop/src/components/sidebar.rs` to the three-zone layout with host-grouped Open Sessions and Closed Tab Undo**
  - **Scope:** `apps/desktop/src/components/sidebar.rs`, `apps/desktop/src/app/state.rs`, `apps/desktop/src/app/mod.rs`.
  - **Invariants:**
    - Zone 1 (Top quick bar): `28px` row containing the Command Palette trigger (`Ctrl+K` hint) and `+` New Session trigger (`Ctrl+N` hint), plus sidebar collapse toggle (`Ctrl+B`).
    - Zone 2 (Scrollable Open Sessions): group active workspaces by host/target with **Local Machine always pinned first** when open. Visually join split-pane siblings under a host using a `1.5px` left `SplitBracket`. Keep row-end status indicators quiet by default (empty when healthy idle; show spinner/orange alert/progress/disconnect mark only when active attention is needed), keep row `×` close button width-stable via opacity on hover, and show `Ctrl+1..9` shortcut badges when holding `Ctrl`.
    - Zone 3 (Collapsible bottom Library + Footer): render `Home`, `Servers`, `Identities`, `Snippets`, `Port Forward`, and `Remote Desktop` with live item counts; clicking the Library header toggles between full rows and a compact icon strip. Below Library, render a Footer showing compact live E2EE Sync state, Local Vault lock/unlock quick action, and the Settings gear button.
    - Closed Tab Undo: push closed workspace metadata onto a bounded undo stack in `AppState` and display a floating dismissible undo notice (anchored above Library, or bottom-left of Detail when Sidebar is collapsed) allowing one-click reopen of the last closed session.
  - **Acceptance tests:** Unit tests in `apps/desktop/src/app/state.rs` (or `sidebar.rs`) verifying host grouping order (`Local Machine` pinned first), Library compact-mode toggle persistence in UI state, quiet status mapping (`Connected` -> quiet, `Connecting`/`Error`/`Disconnected` -> indicator), and bounded Closed Tab Undo push/pop/reopen semantics.

- [x] **3.2 Build global Command Palette (`Ctrl+K` / `Ctrl+Shift+P`) and New Session launcher (`Ctrl+N`)**
  - **Scope:** `apps/desktop/src/components/command_palette.rs`, `apps/desktop/src/components/mod.rs`, `apps/desktop/src/app/state.rs`, `apps/desktop/src/app/mod.rs`.
  - **Invariants:**
    - Floating centered `surface_elevated` panel (`580px` wide for Command Palette, `480px` for New Session, `r=14px`, `8px` top inset) with a `46px` borderless search input, `1px` `hairline`, scrollable grouped results (`maxHeight 400px`), `1px` `hairline`, and `32px` keyboard-hint footer (`Enter Run`, `Ctrl+Enter SFTP`, `Alt+Enter Monitor`, `Esc Close`).
    - Pure fuzzy/substring matcher searching Open Sessions, Saved Servers, Remote Desktop profiles, Snippets, Navigation/App Commands (including Privacy Redaction toggle, Light/Dark theme switch, Sync Now, Lock Vault), and direct Quick Connect commands (`ssh user@host -p 2222`) when the query parses as an endpoint.
    - Hovering or selecting a Saved Server row exposes trailing instant tool buttons (`SFTP`, `Monitor`, `Remote Desktop`) without shifting row text.
    - Executing any workspace action closes the overlay and returns keyboard focus immediately to the target pane.
  - **Acceptance tests:** Pure unit tests for query ranking, grouping order, Quick Connect fallback detection, keyboard navigation wrap-around (`Up`/`Down`/`Enter`/`Ctrl+Enter`/`Alt+Enter`/`Esc`), and Privacy Redaction compliance when rendering matched server addresses.

- [x] **3.3 Implement three-level Privacy Redaction (`Show Everything`, `Hide Addresses`, `Hide Names & Addresses`)**
  - **Scope:** `apps/desktop/src/components/privacy.rs`, `apps/desktop/src/components/mod.rs`, `apps/desktop/src/app/state.rs`, `apps/desktop/src/app/mod.rs`, and call sites in `sidebar`, `home`, `servers`, `workspace`, `monitor`, and `remote_desktop`.
  - **Invariants:**
    - Define `PrivacyRedactionLevel::{Off, HideAddresses, HideNamesAndAddresses}` in UI state (default `Off`), cycleable from Servers toolbar, Command Palette, and Settings.
    - Provide `RedactableText` rendering helper displaying either real text or a neutral `11px`-tall `r=4px` `surface_sunken` pill sized to avoid row-height or column reflow.
    - Render a dismissible pill-shaped `RedactionBanner` when active, showing current level and quick one-click disable.
    - Mask hostnames, IP addresses, and `user@host:port` strings in `HideAddresses`; additionally mask server display names and remote desktop profile names in `HideNamesAndAddresses`. Never mutate underlying stored domain models or clipboard/SSH connection targets—redaction is strictly presentation-layer.
  - **Acceptance tests:** Pure unit tests covering all three `PrivacyRedactionLevel` states for host/address/name masking, proving underlying `ServerProfile` / `RemoteDesktopProfile` fields remain untouched.

---

## Checkpoint 4 — Home Quick Connect hero and Servers view redesign

- [x] **4.1 Redesign Home view with Quick Connect OpenSSH command parser, live token pills, recent chips, and deterministic `ServerCard` grid**
  - **Scope:** `apps/desktop/src/views/home/mod.rs`, `apps/desktop/src/views/home/quick_connect.rs` (or cohesive submodule), `apps/desktop/src/app/mod.rs`, `apps/desktop/src/app/state.rs`.
  - **Invariants:**
    - Pure `parse_quick_connect_input(input: &str) -> Option<ParsedQuickConnect>` supporting: `ssh user@host -p 2222`, `ssh -p 2222 user@host`, `ssh host`, `user@host:2222`, `user@[::1]:2222`, `host:2222`, and bare `host` (rejecting empty/whitespace-only or invalid port `0` / `> 65535`, preserving existing ProxyJump and Cloudflare Access WebSocket TLS options in an expandable transport drawer).
    - Render centered Torii mark (`72px`), capsule Quick Connect input (`maxWidth 560px`, `h=48px`, `1.5px` `accent` focus ring, `32px` circular connect trigger), fixed `28px` feedback row showing live parsed `User` (`accent`), `Host` (`series_secondary`), and `Port` (`ink_secondary`) token pills (or `Open Local Shell` button when empty), recent Quick Connect command chips (`maxWidth 640px`), Attention section (e.g., missing identity or recovery notice), and responsive `ServerCard` grid.
    - Compute grid column count deterministically from container width (`compute_grid_columns(width_px, 290.0, 12.0)` -> `>= 1`). Each `ServerCard` (`h=96px`, `r=10px`, `surface` + `hairline`) displays name + small `success` `StatusDot` only when connected, monospace redactable `user@host:port`, quick tool icons (`28×24px`, primary tool in `accent`), and either live mini `CPU`/`Mem` bars (`4px` height, `maxWidth 160px`) when a Monitor controller has a sample for that host, folder badge, or relative last-used timestamp.
  - **Acceptance tests:** Comprehensive unit tests for `parse_quick_connect_input` (IPv4, IPv6 brackets, `ssh` flags before/after target, port bounds, malformed inputs) and `compute_grid_columns` across narrow (`600px`), medium (`940px`), and wide (`1600px`) widths.

- [x] **4.2 Upgrade Servers view with `28px` toolbar, protocol filter, `List / Cards` switch, pinned Local Machine row, and stripe-free table**
  - **Scope:** `apps/desktop/src/views/servers/mod.rs`, `apps/desktop/src/app/state.rs`, `apps/desktop/src/app/mod.rs`.
  - **Invariants:**
    - Add a single compact `28px` toolbar housing `All / SSH / Remote Desktop` segmented filter, Privacy Redaction pill button, `List / Cards` layout switch, and `+ Add` button.
    - Keep `Local Machine` pinned cleanly at the top of the list/grid with instant Local Shell launch and shell selector.
    - Render `List` mode as a clean stripe-free table (`40px` row height, `1px` `hairline` dividers, `row_hover` plate, zero zebra striping) and `Cards` mode reusing the deterministic `ServerCard` grid helper; preserve folder filtering, rename/delete guards, and existing Add/Edit server form semantics.
  - **Acceptance tests:** Unit tests for combined folder + protocol (`All / SSH / Remote Desktop`) + search filtering and view-mode switching state.

---

## Checkpoint 5 — Workspace KeepAlive switching, SessionTabStrip, split overlays, and Terminal polish

- [x] **5.1 Enforce KeepAlive page-switch vs session-close separation and add conditional horizontal `SessionTabStrip`**
  - **Scope:** `apps/desktop/src/views/workspace/mod.rs`, `apps/desktop/src/app/mod.rs`, `apps/desktop/src/app/state.rs`, `apps/desktop/src/app/workspace.rs`.
  - **Invariants:**
    - Audit every `NavSection` transition in `apps/desktop/src/app/mod.rs` to guarantee switching away from `NavSection::Workspace` preserves all open `TerminalTab`, `FileTransferView`, `RemoteEditorView`, `MonitorView`, and `RemoteDesktopView` entities and background SSH/PTY/monitor/remote-desktop handles untouched; switching back restores the exact active workspace and focused pane.
    - Render horizontal `SessionTabStrip` (`h=28px` capsule tabs) when the sidebar is collapsed or when the user enables always-show session tabs; visually group split panes belonging to the active workspace inside one bordered capsule with a compact split-axis toggle pill.
    - Keep every tab's `×` close button mounted at fixed width and toggle opacity on hover so tab widths never jump.
  - **Acceptance tests:** Unit tests verifying `NavSection` round-trips retain open workspace layouts and active pane IDs without closing any tab or pane, and verifying split-group tab presentation state.

- [x] **5.2 Upgrade pane toolbars to `30px` grouped capsules, add zero-jitter inline `ServerLoad` strip, dark Find bar, split snap overlay, and Editor auto-SFTP init**
  - **Scope:** `apps/desktop/src/views/workspace/mod.rs`, `apps/desktop/src/views/terminal/mod.rs`, `apps/desktop/src/views/editor/mod.rs`, `apps/desktop/src/app/workflow.rs`, `apps/desktop/src/app/mod.rs`.
  - **Invariants:**
    - Organize each pane header into compact `30px` grouped toolbar capsules (`[Tool Switcher]`, `[Split Right | Split Down]`, `[Snippets | Find]`, `[More / Close]`), hiding SSH-only tools (`SFTP`, `Editor`, `Monitor`) on Local Machine panes.
    - When a Monitor controller has a live sample for the focused remote server, display a fixed-width zero-jitter inline `ServerLoad` strip (`CPU XX%  Mem XX%  ↓ X.X MiB/s`) using `tnum` digits and `threshold_color` on the Terminal pane toolbar.
    - Style the Terminal scrollback Find bar strictly with dark terminal tokens (`terminal_bg`, `terminal_fg`, `accent` match highlight) in both Light and Dark app modes.
    - Add an interactive split-target overlay (`accent_fill`, `r=10px`) when dragging or initiating pane split placement (Left / Right / Top / Bottom) and ensure switching a pane directly to `PaneTool::Editor` automatically ensures/initializes the pooled `SftpFileStore` context for that server so the user can browse/open/save files without visiting `PaneTool::Sftp` first.
  - **Acceptance tests:** Unit tests for inline `ServerLoad` formatting stability (fixed-width output across 0%–100% and B/s–GiB/s ranges), split-direction target mapping, and `PaneTool::Editor` direct-open initialization without prior `PaneTool::Sftp` activation.

---

## Checkpoint 6 — Feature views alignment (`Monitor`, `SFTP`, `Editor`, `Remote Desktop`, `Settings`) and EN/VI localization

- [ ] **6.1 Polish Monitor dashboard cards (`CoreTile` grid, `75%/90%` thresholds, two-series charts, tabular processes, GPU cards)**
  - **Scope:** `apps/desktop/src/views/monitor/mod.rs`.
  - **Invariants:**
    - Enforce `DESIGN.md` card layout (`r=16px`, `surface`, `hairline`, `16px` padding, `CardHead` `CapsLabel` + single control/peak hint, one `26px` `metric_xl` per card, `20px` gap to `15px` `SubMetricRow`).
    - Enforce two-series chart palette (`accent` + `series_secondary`) with `15%` peak headroom on Receive/Transmit sparklines/area charts and zero appear-animation replay on live ticks.
    - Upgrade per-core view to a clean `CoreTile` grid (8 columns for `<= 16` cores, 16 columns for `> 16` cores), tinting bars with `warning` at `>= 75%` and `danger` at `>= 90%`, and selecting contrasting tile text ink via `palette.ink_on_fill(fill)` when fill `> 70%` so `accent`, `warning`, and `danger` fills all meet WCAG AA (`>= 4.5:1`) in both Light and Dark modes.
    - Enforce right-aligned fixed-width tabular columns (`CPU` `52px`, `Memory` `72px`) in `ProcessesCard`, bolding the active sort column in `ink_primary`, gracefully eliding `user · PID` on narrow panes, and keeping BusyBox missing-field `—` placeholders and structured `GpuStatus::Unavailable`/`Error` messaging intact.
  - **Acceptance tests:** Unit tests for `CoreTile` column calculation (`4`, `8`, `16`, `32` cores), high-fill label contrast selection (`> 70%`) verifying WCAG AA (`>= 4.5:1`) contrast across Light and Dark `accent`, `warning`, and `danger` fills, `15%` chart peak headroom calculation, and `75%`/`90%` threshold mapping.

- [ ] **6.2 Polish SFTP (`FolderBreadcrumb` + `TransferCard`), Built-in Editor (`7px` dirty-dot-to-`×` tab morph), and Remote Desktop framed stage**
  - **Scope:** `apps/desktop/src/views/file_transfer/mod.rs`, `apps/desktop/src/app/transfers.rs`, `apps/desktop/src/views/editor/mod.rs`, `apps/desktop/src/views/remote_desktop/mod.rs`, `apps/desktop/src/views/remote_desktop/profile_panel.rs`.
  - **Invariants:**
    - **SFTP:** Add clickable `FolderBreadcrumb` (`h=24px` segments, collapsing middle segments to `…` when path depth exceeds 5, bold current directory), stripe-free `40px` file table, and `TransferCard` layout (`CapsLabel`, middle-truncated filename, `"X of Y · rate"`, `Cancel`, `4px` `accent` bar).
    - **Editor:** Frame editor inside a single `surface` card with `36px` file tab strip (`h=26px` tabs, `maxWidth 180px`, `7px` dirty indicator dot morphing into `×` on hover without width jump), `1px` `hairline` dividers, and crisp bottom status bar (language, cursor line/col, line ending, dirty state).
    - **Remote Desktop:** Frame canvas inside a `7px`-radius `1px`-`hairline` stage topped by one compact `28px` session control strip (`Fit / 1:1`, `Ctrl+Alt+Del`, Clipboard, Dynamic Resize, Audio Mute, Shared Folders status badge, Fullscreen, Disconnect/Reconnect) while preserving `window.drop_image(previous)` VRAM safety and all TLS/RDPDR security invariants.
  - **Acceptance tests:** Unit tests for `FolderBreadcrumb` segment collapsing (`<= 5` segments vs `> 5` segments, root `/`, nested paths), middle filename truncation helper, and existing SFTP/editor/remote-desktop tests passing cleanly.

- [ ] **6.3 Upgrade Settings view with `220px` category sidebar, inline search filter, and grouped card sections, and synchronize `en.toml` / `vi.toml`**
  - **Scope:** `apps/desktop/src/views/settings/mod.rs`, `apps/desktop/src/views/settings/security_sync_cards.rs`, `apps/desktop/src/views/port_forward/mod.rs`, `apps/desktop/src/views/snippets/mod.rs`, `apps/desktop/src/views/identities/mod.rs`, `assets/locales/en.toml`, `assets/locales/vi.toml`.
  - **Invariants:**
    - Organize Settings into a `220px` category sidebar (`General`, `Terminal`, `Monitor`, `Backup & Vault`, `E2EE Sync`, `Shortcuts`, `About`) plus a top `28px` inline search filter filtering visible sections/rows live across both English and Vietnamese labels.
    - Render each section with `CapsLabel` above a `r=16px` `surface` card with `Hairline`-separated `40px` rows and `28px` controls; keep all secret inputs masked and cleared immediately after save.
    - Apply stripe-free `r=10px` `surface` tables, `28px` controls, and dark `CodeBlock` snippet previews to `Port Forward`, `Snippets`, and `Identities`.
    - Add every new UI label, tooltip, shortcut hint, Privacy Redaction string, and Settings category string to both `assets/locales/en.toml` and `assets/locales/vi.toml` with 100% key and placeholder parity.
  - **Acceptance tests:** Unit tests for Settings inline search filtering across EN and VI queries, existing `i18n` key/placeholder parity test passing 100%, and full workspace verification gates (`fmt`, `clippy`, `xtask quality`, `test --workspace --all-targets`) passing cleanly.
