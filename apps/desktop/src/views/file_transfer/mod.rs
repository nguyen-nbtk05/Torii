//! Termius-inspired dual-pane SFTP file browser (`Local` ↔ `Remote`) with icon-coded entries,
//! human-readable timestamps and POSIX permission strings, chevron breadcrumbs, live filtering,
//! off-UI-thread local filesystem reads, drag-and-drop uploads, and transfer queue submission.

use std::any::Any;
use std::cell::Cell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use domain::model::{RemoteEntry, RemoteEntryKind, RemotePath, ServerId, UiLocale};
use domain::{DomainError, DomainResult};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AppContext, Context, Div, ElementId, Entity, ExternalPaths, InteractiveElement,
    IntoElement, ParentElement, Render, Stateful, StatefulInteractiveElement, Styled, Subscription,
    Window, div, px, relative,
};
use ssh::sftp::{SftpCancellation, TransferEvent, TransferRequest};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::app::i18n::I18n;
use crate::app::state::ToastTone;
use crate::app::transfers::format_transfer_bytes;
use crate::app::workspace::PaneId;
use crate::app::{AppServices, UiEvent};
use crate::components::privacy::{PrivacyRedactionLevel, render_redactable_text};
use crate::components::ui::{ui_button, ui_icon};
use crate::theme::{
    CONTROL_HEIGHT_PX, FONT_AXIS_PX, FONT_BODY_PX, FONT_CODE_PX, FONT_HELP_PX, FONT_LABEL_PX,
    FONT_TITLE_PX, RADIUS_LG, RADIUS_PILL, RADIUS_SM, RADIUS_XS, SPACE_MD, SPACE_SM, SPACE_TIGHT,
    SPACE_XS, UiPalette,
};

const BREADCRUMB_MAX_UNCOLLAPSED_SEGMENTS: usize = 5;
const DUAL_PANE_BREAKPOINT_PX: f32 = 720.0;
const SFTP_ROW_HEIGHT_PX: f32 = 44.0;

/// One clickable segment inside the remote SFTP breadcrumb bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreadcrumbSegment {
    Folder {
        label: String,
        path: RemotePath,
        is_current: bool,
    },
    Ellipsis,
}

/// One clickable segment inside the local filesystem breadcrumb bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalBreadcrumbSegment {
    Folder {
        label: String,
        path: PathBuf,
        is_current: bool,
    },
    Ellipsis,
}

/// Split a remote path into clickable breadcrumb segments, collapsing middle directories
/// into a single `…` segment whenever total depth exceeds 5 segments (`DESIGN.md`).
pub fn build_breadcrumb_segments(path: &RemotePath) -> Vec<BreadcrumbSegment> {
    let raw = path.as_str();
    let is_absolute = path.is_absolute();
    let parts: Vec<&str> = raw
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let mut full: Vec<(String, RemotePath)> = Vec::with_capacity(parts.len() + 1);
    let mut acc = if is_absolute {
        full.push(("/".to_string(), RemotePath::root()));
        RemotePath::root()
    } else {
        let relative_base = RemotePath::new(".").unwrap_or_else(|_| path.clone());
        full.push((".".to_string(), relative_base.clone()));
        relative_base
    };
    for part in parts {
        if let Ok(next) = acc.join(part) {
            full.push((part.to_string(), next.clone()));
            acc = next;
        }
    }
    let total = full.len();
    if total <= BREADCRUMB_MAX_UNCOLLAPSED_SEGMENTS {
        return full
            .into_iter()
            .enumerate()
            .map(|(idx, (label, seg_path))| BreadcrumbSegment::Folder {
                label,
                path: seg_path,
                is_current: idx + 1 == total,
            })
            .collect();
    }

    let mut collapsed = Vec::with_capacity(BREADCRUMB_MAX_UNCOLLAPSED_SEGMENTS);
    if let Some((root_label, root_path)) = full.first().cloned() {
        collapsed.push(BreadcrumbSegment::Folder {
            label: root_label,
            path: root_path,
            is_current: false,
        });
    }
    collapsed.push(BreadcrumbSegment::Ellipsis);
    let tail_start = total.saturating_sub(3);
    for (offset, (label, seg_path)) in full[tail_start..].iter().cloned().enumerate() {
        collapsed.push(BreadcrumbSegment::Folder {
            label,
            path: seg_path,
            is_current: tail_start + offset + 1 == total,
        });
    }
    collapsed
}

/// Split a local filesystem path into clickable breadcrumb segments, collapsing middle
/// directories past 5 levels.
pub fn build_local_breadcrumb_segments(path: &Path) -> Vec<LocalBreadcrumbSegment> {
    let mut full: Vec<(String, PathBuf)> = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => {
                acc.push(prefix.as_os_str());
                let label = prefix.as_os_str().to_string_lossy().into_owned();
                full.push((label, acc.clone()));
            }
            Component::RootDir => {
                acc.push(comp.as_os_str());
                if let Some((last_label, last_path)) = full.last_mut()
                    && !last_label.ends_with(['\\', '/'])
                {
                    *last_path = acc.clone();
                } else {
                    full.push(("/".to_string(), acc.clone()));
                }
            }
            Component::Normal(segment) => {
                acc.push(segment);
                full.push((segment.to_string_lossy().into_owned(), acc.clone()));
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }
    if full.is_empty() {
        full.push((path.display().to_string(), path.to_path_buf()));
    }
    let total = full.len();
    if total <= BREADCRUMB_MAX_UNCOLLAPSED_SEGMENTS {
        return full
            .into_iter()
            .enumerate()
            .map(|(idx, (label, seg_path))| LocalBreadcrumbSegment::Folder {
                label,
                path: seg_path,
                is_current: idx + 1 == total,
            })
            .collect();
    }

    let mut collapsed = Vec::with_capacity(BREADCRUMB_MAX_UNCOLLAPSED_SEGMENTS);
    if let Some((root_label, root_path)) = full.first().cloned() {
        collapsed.push(LocalBreadcrumbSegment::Folder {
            label: root_label,
            path: root_path,
            is_current: false,
        });
    }
    collapsed.push(LocalBreadcrumbSegment::Ellipsis);
    let tail_start = total.saturating_sub(3);
    for (offset, (label, seg_path)) in full[tail_start..].iter().cloned().enumerate() {
        collapsed.push(LocalBreadcrumbSegment::Folder {
            label,
            path: seg_path,
            is_current: tail_start + offset + 1 == total,
        });
    }
    collapsed
}

/// Format a POSIX permission mode alongside its entry kind (`drwxr-xr-x`, `-rw-r--r--`, `lrwxrwxrwx`).
pub fn format_posix_permissions(kind: &RemoteEntryKind, mode: Option<u32>) -> String {
    let Some(bits) = mode else {
        return String::new();
    };
    let type_char = match kind {
        RemoteEntryKind::Directory => 'd',
        RemoteEntryKind::Symlink { .. } => 'l',
        RemoteEntryKind::File => '-',
        RemoteEntryKind::Other => '?',
    };
    let perm = |mask: u32, ch: char| if bits & mask != 0 { ch } else { '-' };
    let mut out = String::with_capacity(10);
    out.push(type_char);
    out.push(perm(0o400, 'r'));
    out.push(perm(0o200, 'w'));
    out.push(if bits & 0o4000 != 0 {
        if bits & 0o100 != 0 { 's' } else { 'S' }
    } else {
        perm(0o100, 'x')
    });
    out.push(perm(0o040, 'r'));
    out.push(perm(0o020, 'w'));
    out.push(if bits & 0o2000 != 0 {
        if bits & 0o010 != 0 { 's' } else { 'S' }
    } else {
        perm(0o010, 'x')
    });
    out.push(perm(0o004, 'r'));
    out.push(perm(0o002, 'w'));
    out.push(if bits & 0o1000 != 0 {
        if bits & 0o001 != 0 { 't' } else { 'T' }
    } else {
        perm(0o001, 'x')
    });
    out
}

/// Format a Unix timestamp in seconds as human-readable `YYYY-MM-DD HH:MM` (UTC).
pub fn format_unix_timestamp(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    let secs_of_day = epoch_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;

    // Howard Hinnant's civil-from-days algorithm converting days since 1970-01-01 to proleptic Gregorian.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalEntry {
    name: String,
    path: PathBuf,
    kind: RemoteEntryKind,
    size: u64,
    mtime_secs: Option<i64>,
    posix_mode: Option<u32>,
    is_hidden: bool,
}

#[cfg(any(windows, test))]
const WINDOWS_FILE_ATTR_HIDDEN: u32 = 0x2;
#[cfg(any(windows, test))]
const WINDOWS_FILE_ATTR_SYSTEM: u32 = 0x4;

#[cfg(any(windows, test))]
fn is_hidden_windows_attributes(attrs: u32) -> bool {
    (attrs & (WINDOWS_FILE_ATTR_HIDDEN | WINDOWS_FILE_ATTR_SYSTEM)) != 0
}

fn is_remote_entry_hidden(name: &str) -> bool {
    name.starts_with('.')
}

fn is_local_entry_hidden(name: &str, meta: &std::fs::Metadata) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        is_hidden_windows_attributes(meta.file_attributes())
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn discover_windows_drives() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        (b'A'..=b'Z')
            .filter_map(|letter| {
                let candidate = PathBuf::from(format!("{}:\\", letter as char));
                candidate.exists().then_some(candidate)
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn format_drive_label(path: &Path) -> String {
    let raw = path.display().to_string();
    raw.trim_end_matches(['\\', '/']).to_string()
}

fn default_local_start_dir() -> PathBuf {
    if let Some(dirs) = directories::UserDirs::new() {
        return dirs.home_dir().to_path_buf();
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn list_local_dir_blocking(dir: &Path) -> DomainResult<Vec<LocalEntry>> {
    let reader = std::fs::read_dir(dir).map_err(|err| {
        DomainError::Storage(format!("read local directory {}: {err}", dir.display()))
    })?;
    let mut entries = Vec::new();
    for item in reader {
        let Ok(entry) = item else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        let is_hidden = is_local_entry_hidden(&name, &meta);
        let file_type = meta.file_type();
        let kind = if file_type.is_symlink() {
            let target = std::fs::read_link(&path)
                .ok()
                .map(|target| target.display().to_string());
            RemoteEntryKind::Symlink { target }
        } else if file_type.is_dir() {
            RemoteEntryKind::Directory
        } else if file_type.is_file() {
            RemoteEntryKind::File
        } else {
            RemoteEntryKind::Other
        };
        let mtime_secs = meta.modified().ok().and_then(|modified| {
            modified
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|dur| dur.as_secs() as i64)
        });
        #[cfg(unix)]
        let posix_mode = {
            use std::os::unix::fs::PermissionsExt;
            Some(meta.permissions().mode())
        };
        #[cfg(not(unix))]
        let posix_mode = None;
        entries.push(LocalEntry {
            name,
            path,
            kind,
            size: meta.len(),
            mtime_secs,
            posix_mode,
            is_hidden,
        });
    }
    Ok(entries)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Name,
    Modified,
    Size,
    Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePaneTab {
    Local,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteInlineAction {
    NewFolder,
    Rename,
}

enum ViewEvent {
    RemoteListed {
        generation: u64,
        path: RemotePath,
        result: DomainResult<Vec<RemoteEntry>>,
    },
    LocalListed {
        generation: u64,
        path: PathBuf,
        result: DomainResult<Vec<LocalEntry>>,
    },
    LocalDrivesDiscovered(Vec<PathBuf>),
    OpDone {
        refresh_remote: bool,
        refresh_local: bool,
        result: DomainResult<()>,
    },
}

#[derive(Debug, Clone)]
enum SftpDragPayload {
    Local {
        pane_id: PaneId,
        path: PathBuf,
        name: String,
        is_dir: bool,
    },
    Remote {
        pane_id: PaneId,
        entry: RemoteEntry,
    },
}

fn can_drop_on_local_pane(payload: &dyn Any, target_pane: PaneId) -> bool {
    payload.downcast_ref::<SftpDragPayload>().is_some_and(
        |item| matches!(item, SftpDragPayload::Remote { pane_id, .. } if *pane_id == target_pane),
    )
}

fn can_drop_on_remote_pane(payload: &dyn Any, target_pane: PaneId) -> bool {
    payload.is::<ExternalPaths>()
        || payload
            .downcast_ref::<SftpDragPayload>()
            .is_some_and(|item| matches!(item, SftpDragPayload::Local { pane_id, .. } if *pane_id == target_pane))
}

struct SftpDragPreview {
    name: String,
    is_dir: bool,
    is_upload: bool,
}

impl SftpDragPreview {
    fn from_payload(payload: &SftpDragPayload) -> Self {
        match payload {
            SftpDragPayload::Local { name, is_dir, .. } => Self {
                name: name.clone(),
                is_dir: *is_dir,
                is_upload: true,
            },
            SftpDragPayload::Remote { entry, .. } => Self {
                name: entry.name.clone(),
                is_dir: matches!(entry.kind, RemoteEntryKind::Directory),
                is_upload: false,
            },
        }
    }
}

impl Render for SftpDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = UiPalette::of(cx);
        let arrow = if self.is_upload {
            IconName::Upload
        } else {
            IconName::Download
        };
        let kind_icon = if self.is_dir {
            IconName::Folder
        } else {
            IconName::File
        };
        h_flex()
            .px(px(10.0))
            .py(px(6.0))
            .gap(px(6.0))
            .items_center()
            .rounded(px(RADIUS_PILL))
            .bg(palette.surface_elevated)
            .border(px(1.5))
            .border_color(palette.accent)
            .shadow(palette.pill_shadow())
            .child(ui_icon(arrow, 13.0, palette.accent))
            .child(ui_icon(
                kind_icon,
                13.0,
                if self.is_dir {
                    palette.series_secondary
                } else {
                    palette.ink_secondary
                },
            ))
            .child(
                div()
                    .max_w(px(220.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(FONT_BODY_PX - 0.5))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.ink_primary)
                    .child(self.name.clone()),
            )
    }
}

/// Interactive dual-pane SFTP browser (`Local` ↔ `Remote`) bound to one workspace pane and server.
pub struct FileTransferView {
    services: AppServices,
    server_id: ServerId,
    workspace_id: u64,
    pane_id: PaneId,
    remote_label: String,
    privacy_redaction: PrivacyRedactionLevel,
    i18n: I18n,
    synced_locale: UiLocale,
    // Remote pane state
    current_path: RemotePath,
    remote_path_input_dirty: bool,
    remote_history_back: Vec<RemotePath>,
    remote_history_forward: Vec<RemotePath>,
    remote_path_editing: bool,
    path_input: Entity<InputState>,
    remote_filter_input: Entity<InputState>,
    remote_entries: Vec<RemoteEntry>,
    remote_selected: Option<RemotePath>,
    remote_sort_by: SortColumn,
    remote_sort_asc: bool,
    show_hidden_remote: bool,
    remote_loading: bool,
    remote_generation: u64,
    remote_cancel: Option<CancellationToken>,
    pending_delete: Option<RemoteEntry>,
    remote_inline_action: Option<RemoteInlineAction>,
    name_input: Entity<InputState>,
    // Local pane state
    local_path: PathBuf,
    local_history_back: Vec<PathBuf>,
    local_history_forward: Vec<PathBuf>,
    local_path_editing: bool,
    local_path_input: Entity<InputState>,
    local_filter_input: Entity<InputState>,
    local_entries: Vec<LocalEntry>,
    local_selected: Option<PathBuf>,
    local_sort_by: SortColumn,
    local_sort_asc: bool,
    show_hidden_local: bool,
    local_drives: Vec<PathBuf>,
    local_drives_probing: bool,
    local_drive_picker_open: bool,
    local_loading: bool,
    local_generation: u64,
    local_inline_mkdir: bool,
    local_name_input: Entity<InputState>,
    // Responsive dual/single pane switching
    active_mobile_tab: ActivePaneTab,
    last_width: Rc<Cell<f32>>,
    events: mpsc::UnboundedSender<ViewEvent>,
    _subs: Vec<Subscription>,
}

impl FileTransferView {
    /// Construct a new dual-pane SFTP browser pane for `server_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        services: AppServices,
        server_id: ServerId,
        workspace_id: u64,
        pane_id: PaneId,
        remote_label: String,
        privacy_redaction: PrivacyRedactionLevel,
        i18n: I18n,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, mut incoming) = mpsc::unbounded_channel();
        cx.spawn(async move |this, cx| {
            while let Some(event) = incoming.recv().await {
                if this
                    .update(cx, |view, cx| view.handle_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let initial_remote = RemotePath::root();
        let initial_local = default_local_start_dir();

        let path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("/")
                .placeholder(i18n.text("sftp", "path_placeholder").to_string())
        });
        let remote_filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("sftp", "filter_placeholder").to_string())
        });
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("sftp", "name_placeholder").to_string())
        });
        let local_path_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial_local.display().to_string())
                .placeholder(i18n.text("sftp", "local_path_placeholder").to_string())
        });
        let local_filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("sftp", "filter_placeholder").to_string())
        });
        let local_name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n.text("sftp", "name_placeholder").to_string())
        });

        let remote_path_sub =
            cx.subscribe_in(&path_input, window, |view, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = view.path_input.read(cx).value().trim().to_owned();
                    match RemotePath::new(raw) {
                        Ok(path) => {
                            view.remote_path_editing = false;
                            view.navigate_remote(path, true, window, cx);
                        }
                        Err(err) => {
                            view.emit_toast(ToastTone::Error, err.to_string());
                            cx.notify();
                        }
                    }
                }
            });
        let remote_filter_sub = cx.subscribe(&remote_filter_input, |_view, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let remote_name_sub =
            cx.subscribe_in(&name_input, window, |view, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.submit_remote_inline_action(window, cx);
                }
            });
        let local_path_sub = cx.subscribe_in(
            &local_path_input,
            window,
            |view, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = view.local_path_input.read(cx).value().trim().to_owned();
                    if !raw.is_empty() {
                        view.local_path_editing = false;
                        view.navigate_local(PathBuf::from(raw), true, window, cx);
                    }
                }
            },
        );
        let local_filter_sub = cx.subscribe(&local_filter_input, |_view, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let local_name_sub = cx.subscribe_in(
            &local_name_input,
            window,
            |view, _input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.submit_local_mkdir(window, cx);
                }
            },
        );

        let synced_locale = i18n.locale();
        let mut view = Self {
            services,
            server_id,
            workspace_id,
            pane_id,
            remote_label,
            privacy_redaction,
            i18n,
            synced_locale,
            current_path: initial_remote,
            remote_path_input_dirty: false,
            remote_history_back: Vec::new(),
            remote_history_forward: Vec::new(),
            remote_path_editing: false,
            path_input,
            remote_filter_input,
            remote_entries: Vec::new(),
            remote_selected: None,
            remote_sort_by: SortColumn::Name,
            remote_sort_asc: true,
            show_hidden_remote: false,
            remote_loading: false,
            remote_generation: 0,
            remote_cancel: None,
            pending_delete: None,
            remote_inline_action: None,
            name_input,
            local_path: initial_local.clone(),
            local_history_back: Vec::new(),
            local_history_forward: Vec::new(),
            local_path_editing: false,
            local_path_input,
            local_filter_input,
            local_entries: Vec::new(),
            local_selected: None,
            local_sort_by: SortColumn::Name,
            local_sort_asc: true,
            show_hidden_local: false,
            local_drives: Vec::new(),
            local_drives_probing: false,
            local_drive_picker_open: false,
            local_loading: false,
            local_generation: 0,
            local_inline_mkdir: false,
            local_name_input,
            active_mobile_tab: ActivePaneTab::Remote,
            last_width: Rc::new(Cell::new(0.0)),
            events,
            _subs: vec![
                remote_path_sub,
                remote_filter_sub,
                remote_name_sub,
                local_path_sub,
                local_filter_sub,
                local_name_sub,
            ],
        };
        view.load_initial_remote(cx);
        view.navigate_local(initial_local, false, window, cx);
        view.refresh_local_drives();
        view
    }

    fn sync_input_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.synced_locale == self.i18n.locale() {
            return;
        }
        self.synced_locale = self.i18n.locale();
        let path_ph = self.i18n.text("sftp", "path_placeholder").to_string();
        let filter_ph = self.i18n.text("sftp", "filter_placeholder").to_string();
        let name_ph = self.i18n.text("sftp", "name_placeholder").to_string();
        let local_path_ph = self.i18n.text("sftp", "local_path_placeholder").to_string();
        self.path_input
            .update(cx, |i, cx| i.set_placeholder(path_ph, window, cx));
        self.remote_filter_input
            .update(cx, |i, cx| i.set_placeholder(filter_ph.clone(), window, cx));
        self.name_input
            .update(cx, |i, cx| i.set_placeholder(name_ph.clone(), window, cx));
        self.local_path_input
            .update(cx, |i, cx| i.set_placeholder(local_path_ph, window, cx));
        self.local_filter_input
            .update(cx, |i, cx| i.set_placeholder(filter_ph, window, cx));
        self.local_name_input
            .update(cx, |i, cx| i.set_placeholder(name_ph, window, cx));
    }

    /// Refresh localized labels and placeholders after an interface locale switch.
    pub fn set_locale(&mut self, i18n: &I18n, cx: &mut Context<Self>) {
        self.i18n = i18n.clone();
        cx.notify();
    }

    /// Update the active Privacy Redaction level for the remote host badge.
    pub fn set_privacy_redaction(&mut self, level: PrivacyRedactionLevel, cx: &mut Context<Self>) {
        if self.privacy_redaction != level {
            self.privacy_redaction = level;
            cx.notify();
        }
    }

    fn emit_toast(&self, tone: ToastTone, message: String) {
        if self
            .services
            .ui_tx
            .send(UiEvent::StatusToast { tone, message })
            .is_err()
        {
            tracing::debug!("UI channel closed before SFTP status toast was delivered");
        }
    }

    fn handle_event(&mut self, event: ViewEvent, cx: &mut Context<Self>) {
        match event {
            ViewEvent::RemoteListed {
                generation,
                path,
                result,
            } if generation == self.remote_generation => {
                self.remote_loading = false;
                match result {
                    Ok(entries) => {
                        if self.current_path != path {
                            self.current_path = path;
                            self.remote_path_input_dirty = true;
                        }
                        self.remote_entries = entries;
                        self.sort_remote_entries();
                    }
                    Err(err) => self.emit_toast(ToastTone::Error, err.to_string()),
                }
            }
            ViewEvent::RemoteListed { .. } => {}
            ViewEvent::LocalListed {
                generation,
                path,
                result,
            } if generation == self.local_generation => {
                self.local_loading = false;
                match result {
                    Ok(entries) => {
                        self.local_path = path;
                        self.local_entries = entries;
                        self.sort_local_entries();
                    }
                    Err(err) => self.emit_toast(ToastTone::Error, err.to_string()),
                }
            }
            ViewEvent::LocalListed { .. } => {}
            ViewEvent::LocalDrivesDiscovered(drives) => {
                self.local_drives_probing = false;
                self.local_drives = drives;
            }
            ViewEvent::OpDone {
                refresh_remote,
                refresh_local,
                result,
            } => match result {
                Ok(()) => {
                    if refresh_remote {
                        self.refresh_remote(cx);
                    }
                    if refresh_local {
                        self.refresh_local(cx);
                    }
                }
                Err(err) => self.emit_toast(ToastTone::Error, err.to_string()),
            },
        }
        cx.notify();
    }

    /// Resolve the remote user's home directory via `SSH_FXP_REALPATH "."` and load it on startup,
    /// falling back to `/` if the SFTP server does not expose a working directory.
    fn load_initial_remote(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.remote_cancel.take() {
            prev.cancel();
        }
        self.remote_generation = self.remote_generation.saturating_add(1);
        let generation = self.remote_generation;
        let cancel = CancellationToken::new();
        self.remote_cancel = Some(cancel.clone());
        self.remote_loading = true;
        self.remote_selected = None;
        self.pending_delete = None;

        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let mut resolved = RemotePath::root();
            let result = async {
                let store = services
                    .remote_file_store(server_id, cancel.clone())
                    .await?;
                let signal = SftpCancellation(cancel);
                if let Ok(home) = store.home_dir(&signal).await {
                    resolved = home;
                }
                domain::traits::RemoteFileStore::list_dir(&store, &resolved, &signal).await
            }
            .await;
            if events
                .send(ViewEvent::RemoteListed {
                    generation,
                    path: resolved,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP browser closed before initial remote listing arrived");
            }
        });
        cx.notify();
    }

    fn refresh_remote(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.remote_cancel.take() {
            prev.cancel();
        }
        self.remote_generation = self.remote_generation.saturating_add(1);
        let generation = self.remote_generation;
        let cancel = CancellationToken::new();
        self.remote_cancel = Some(cancel.clone());
        self.remote_loading = true;
        self.remote_selected = None;
        self.pending_delete = None;

        let path = self.current_path.clone();
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let store = services
                    .remote_file_store(server_id, cancel.clone())
                    .await?;
                let signal = SftpCancellation(cancel);
                domain::traits::RemoteFileStore::list_dir(&store, &path, &signal).await
            }
            .await;
            if events
                .send(ViewEvent::RemoteListed {
                    generation,
                    path,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP browser closed before remote listing arrived");
            }
        });
        cx.notify();
    }

    fn navigate_remote(
        &mut self,
        path: RemotePath,
        record_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if record_history && path != self.current_path {
            self.remote_history_back.push(self.current_path.clone());
            self.remote_history_forward.clear();
        }
        self.current_path = path.clone();
        self.path_input.update(cx, |input, input_cx| {
            input.set_value(path.as_str(), window, input_cx);
        });
        self.refresh_remote(cx);
    }

    fn remote_go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.remote_history_back.pop() {
            self.remote_history_forward.push(self.current_path.clone());
            self.navigate_remote(prev, false, window, cx);
        }
    }

    fn remote_go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = self.remote_history_forward.pop() {
            self.remote_history_back.push(self.current_path.clone());
            self.navigate_remote(next, false, window, cx);
        }
    }

    fn refresh_local(&mut self, cx: &mut Context<Self>) {
        self.local_generation = self.local_generation.saturating_add(1);
        let generation = self.local_generation;
        self.local_loading = true;
        self.local_selected = None;

        let path = self.local_path.clone();
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            let dir_for_blocking = path.clone();
            let result =
                tokio::task::spawn_blocking(move || list_local_dir_blocking(&dir_for_blocking))
                    .await
                    .unwrap_or_else(|err| {
                        Err(DomainError::Storage(format!("local listing failed: {err}")))
                    });
            if events
                .send(ViewEvent::LocalListed {
                    generation,
                    path,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP browser closed before local listing arrived");
            }
        });
        cx.notify();
    }

    fn refresh_local_drives(&mut self) {
        if self.local_drives_probing {
            return;
        }
        self.local_drives_probing = true;
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            let drives = tokio::task::spawn_blocking(discover_windows_drives)
                .await
                .unwrap_or_default();
            if events
                .send(ViewEvent::LocalDrivesDiscovered(drives))
                .is_err()
            {
                tracing::debug!("SFTP browser closed before local drives arrived");
            }
        });
    }

    fn navigate_local(
        &mut self,
        path: PathBuf,
        record_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if record_history && path != self.local_path {
            self.local_history_back.push(self.local_path.clone());
            self.local_history_forward.clear();
        }
        self.local_path = path.clone();
        self.local_path_input.update(cx, |input, input_cx| {
            input.set_value(path.display().to_string(), window, input_cx);
        });
        self.refresh_local(cx);
    }

    fn local_go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.local_history_back.pop() {
            self.local_history_forward.push(self.local_path.clone());
            self.navigate_local(prev, false, window, cx);
        }
    }

    fn local_go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = self.local_history_forward.pop() {
            self.local_history_back.push(self.local_path.clone());
            self.navigate_local(next, false, window, cx);
        }
    }

    fn sort_remote_entries(&mut self) {
        let asc = self.remote_sort_asc;
        let sort_by = self.remote_sort_by;
        self.remote_entries.sort_by(|left, right| {
            let dir_rank = |kind: &RemoteEntryKind| match kind {
                RemoteEntryKind::Directory => 0u8,
                _ => 1u8,
            };
            let by_type = dir_rank(&left.kind).cmp(&dir_rank(&right.kind));
            if by_type != std::cmp::Ordering::Equal {
                return by_type;
            }
            let ordering = match sort_by {
                SortColumn::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                SortColumn::Modified => left.metadata.mtime_secs.cmp(&right.metadata.mtime_secs),
                SortColumn::Size => left.metadata.size.cmp(&right.metadata.size),
                SortColumn::Kind => entry_kind_rank(&left.kind).cmp(&entry_kind_rank(&right.kind)),
            };
            if asc { ordering } else { ordering.reverse() }
        });
    }

    fn sort_local_entries(&mut self) {
        let asc = self.local_sort_asc;
        let sort_by = self.local_sort_by;
        self.local_entries.sort_by(|left, right| {
            let dir_rank = |kind: &RemoteEntryKind| match kind {
                RemoteEntryKind::Directory => 0u8,
                _ => 1u8,
            };
            let by_type = dir_rank(&left.kind).cmp(&dir_rank(&right.kind));
            if by_type != std::cmp::Ordering::Equal {
                return by_type;
            }
            let ordering = match sort_by {
                SortColumn::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                SortColumn::Modified => left.mtime_secs.cmp(&right.mtime_secs),
                SortColumn::Size => left.size.cmp(&right.size),
                SortColumn::Kind => entry_kind_rank(&left.kind).cmp(&entry_kind_rank(&right.kind)),
            };
            if asc { ordering } else { ordering.reverse() }
        });
    }

    fn toggle_remote_sort(&mut self, column: SortColumn, cx: &mut Context<Self>) {
        if self.remote_sort_by == column {
            self.remote_sort_asc = !self.remote_sort_asc;
        } else {
            self.remote_sort_by = column;
            self.remote_sort_asc = true;
        }
        self.sort_remote_entries();
        cx.notify();
    }

    fn toggle_local_sort(&mut self, column: SortColumn, cx: &mut Context<Self>) {
        if self.local_sort_by == column {
            self.local_sort_asc = !self.local_sort_asc;
        } else {
            self.local_sort_by = column;
            self.local_sort_asc = true;
        }
        self.sort_local_entries();
        cx.notify();
    }

    fn open_remote_entry(
        &mut self,
        entry: &RemoteEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &entry.kind {
            RemoteEntryKind::Directory => {
                self.navigate_remote(entry.path.clone(), true, window, cx);
            }
            RemoteEntryKind::File | RemoteEntryKind::Symlink { .. } => {
                if self
                    .services
                    .ui_tx
                    .send(UiEvent::OpenRemoteEditor {
                        workspace_id: self.workspace_id,
                        pane_id: self.pane_id,
                        path: entry.path.clone(),
                    })
                    .is_err()
                {
                    tracing::debug!("UI channel closed before opening remote editor");
                }
            }
            RemoteEntryKind::Other => {}
        }
    }

    fn open_local_entry(
        &mut self,
        entry: &LocalEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &entry.kind {
            RemoteEntryKind::Directory => {
                self.navigate_local(entry.path.clone(), true, window, cx);
            }
            RemoteEntryKind::File | RemoteEntryKind::Symlink { .. } => {
                self.enqueue_local_upload(entry.path.clone(), cx);
            }
            RemoteEntryKind::Other => {}
        }
    }

    fn enqueue_transfer(
        &mut self,
        request: TransferRequest,
        label: String,
        refresh_remote: bool,
        refresh_local: bool,
        cx: &mut Context<Self>,
    ) {
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let cancel = CancellationToken::new();
                let store = services.remote_file_store(server_id, cancel).await?;
                let (_id, mut rx) = services.transfer_queue.enqueue(store, request)?;
                let ui_tx = services.ui_tx.clone();
                let view_events = events.clone();
                tokio::spawn(async move {
                    while let Some(event) = rx.recv().await {
                        let completed = matches!(event, TransferEvent::Completed { .. });
                        if ui_tx
                            .send(UiEvent::Transfer {
                                label: label.clone(),
                                event,
                            })
                            .is_err()
                        {
                            break;
                        }
                        if completed
                            && view_events
                                .send(ViewEvent::OpDone {
                                    refresh_remote,
                                    refresh_local,
                                    result: Ok(()),
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                });
                Ok(())
            }
            .await;
            if let Err(err) = result
                && events
                    .send(ViewEvent::OpDone {
                        refresh_remote: false,
                        refresh_local: false,
                        result: Err(err),
                    })
                    .is_err()
            {
                tracing::debug!("SFTP view closed before transfer error surfaced");
            }
        });
        cx.notify();
    }

    fn submit_remote_inline_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.remote_inline_action else {
            return;
        };
        let name = self.name_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("sftp", "name_required").into(),
            );
            cx.notify();
            return;
        }
        let target = match self.current_path.join(&name) {
            Ok(path) => path,
            Err(err) => {
                self.emit_toast(ToastTone::Error, err.to_string());
                cx.notify();
                return;
            }
        };
        self.remote_inline_action = None;
        self.name_input.update(cx, |input, input_cx| {
            input.set_value("", window, input_cx);
        });

        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        match action {
            RemoteInlineAction::NewFolder => {
                services.runtime.clone().spawn(async move {
                    let result = async {
                        let cancel = CancellationToken::new();
                        let store = services
                            .remote_file_store(server_id, cancel.clone())
                            .await?;
                        let signal = SftpCancellation(cancel);
                        domain::traits::RemoteFileStore::mkdir(&store, &target, &signal).await
                    }
                    .await;
                    if events
                        .send(ViewEvent::OpDone {
                            refresh_remote: true,
                            refresh_local: false,
                            result,
                        })
                        .is_err()
                    {
                        tracing::debug!("SFTP view closed before mkdir finished");
                    }
                });
            }
            RemoteInlineAction::Rename => {
                let Some(source) = self.remote_selected.clone() else {
                    return;
                };
                services.runtime.clone().spawn(async move {
                    let result = async {
                        let cancel = CancellationToken::new();
                        let store = services
                            .remote_file_store(server_id, cancel.clone())
                            .await?;
                        let signal = SftpCancellation(cancel);
                        domain::traits::RemoteFileStore::rename(&store, &source, &target, &signal)
                            .await
                    }
                    .await;
                    if events
                        .send(ViewEvent::OpDone {
                            refresh_remote: true,
                            refresh_local: false,
                            result,
                        })
                        .is_err()
                    {
                        tracing::debug!("SFTP view closed before rename finished");
                    }
                });
            }
        }
        cx.notify();
    }

    fn submit_local_mkdir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.local_name_input.read(cx).value().trim().to_owned();
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            self.emit_toast(
                ToastTone::Warning,
                self.i18n.text("sftp", "name_required").into(),
            );
            cx.notify();
            return;
        }
        let target = self.local_path.join(name);
        self.local_inline_mkdir = false;
        self.local_name_input.update(cx, |input, input_cx| {
            input.set_value("", window, input_cx);
        });
        let events = self.events.clone();
        self.services.runtime.clone().spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                std::fs::create_dir(&target).map_err(|err| {
                    DomainError::Storage(format!("create local folder {}: {err}", target.display()))
                })
            })
            .await
            .unwrap_or_else(|err| Err(DomainError::Storage(format!("local mkdir failed: {err}"))));
            if events
                .send(ViewEvent::OpDone {
                    refresh_remote: false,
                    refresh_local: true,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP view closed before local mkdir finished");
            }
        });
        cx.notify();
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.pending_delete.take() else {
            return;
        };
        let services = self.services.clone();
        let server_id = self.server_id;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let cancel = CancellationToken::new();
                let store = services
                    .remote_file_store(server_id, cancel.clone())
                    .await?;
                let signal = SftpCancellation(cancel);
                match entry.kind {
                    RemoteEntryKind::Directory => {
                        domain::traits::RemoteFileStore::remove_dir_recursive(
                            &store,
                            &entry.path,
                            &signal,
                        )
                        .await
                        .map(|_| ())
                    }
                    _ => {
                        domain::traits::RemoteFileStore::remove_file(&store, &entry.path, &signal)
                            .await
                    }
                }
            }
            .await;
            if events
                .send(ViewEvent::OpDone {
                    refresh_remote: true,
                    refresh_local: false,
                    result,
                })
                .is_err()
            {
                tracing::debug!("SFTP view closed before delete finished");
            }
        });
        cx.notify();
    }

    fn enqueue_local_upload(&mut self, local: PathBuf, cx: &mut Context<Self>) {
        let target_dir = self.current_path.clone();
        self.enqueue_local_upload_to_dir(local, target_dir, cx);
    }

    fn enqueue_local_upload_to_dir(
        &mut self,
        local: PathBuf,
        target_dir: RemotePath,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = validate_upload_leaf(&target_dir, &local) {
            let (tone, message) = match err {
                DomainError::Validation(_) => (
                    ToastTone::Warning,
                    self.i18n.text("sftp", "local_path_required").to_string(),
                ),
                other => (ToastTone::Error, other.to_string()),
            };
            self.emit_toast(tone, message);
            cx.notify();
            return;
        }
        let services = self.services.clone();
        let server_id = self.server_id;
        let current_dir = target_dir;
        let events = self.events.clone();
        services.runtime.clone().spawn(async move {
            let result = async {
                let is_dir_path = local.clone();
                let is_dir = tokio::task::spawn_blocking(move || is_dir_path.is_dir())
                    .await
                    .map_err(|err| DomainError::Storage(format!("inspect local path: {err}")))?;
                let (request, label) = build_upload_request(&current_dir, local, is_dir)?;
                let cancel = CancellationToken::new();
                let store = services.remote_file_store(server_id, cancel).await?;
                let (_id, mut rx) = services.transfer_queue.enqueue(store, request)?;
                let ui_tx = services.ui_tx.clone();
                let view_events = events.clone();
                tokio::spawn(async move {
                    while let Some(event) = rx.recv().await {
                        let refresh_after = matches!(event, TransferEvent::Completed { .. });
                        if ui_tx
                            .send(UiEvent::Transfer {
                                label: label.clone(),
                                event,
                            })
                            .is_err()
                        {
                            break;
                        }
                        if refresh_after
                            && view_events
                                .send(ViewEvent::OpDone {
                                    refresh_remote: true,
                                    refresh_local: false,
                                    result: Ok(()),
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                });
                Ok(())
            }
            .await;
            if let Err(err) = result
                && events
                    .send(ViewEvent::OpDone {
                        refresh_remote: false,
                        refresh_local: false,
                        result: Err(err),
                    })
                    .is_err()
            {
                tracing::debug!("SFTP view closed before upload error surfaced");
            }
        });
        cx.notify();
    }

    fn handle_dropped_paths_to_dir(
        &mut self,
        paths: &[PathBuf],
        target_dir: RemotePath,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            self.enqueue_local_upload_to_dir(path.clone(), target_dir.clone(), cx);
        }
    }

    fn handle_dropped_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let target_dir = self.current_path.clone();
        self.handle_dropped_paths_to_dir(paths, target_dir, cx);
    }

    fn trigger_download(&mut self, entry: &RemoteEntry, cx: &mut Context<Self>) {
        let target_dir = self.local_path.clone();
        self.trigger_download_to_dir(entry, target_dir, cx);
    }

    fn trigger_download_to_dir(
        &mut self,
        entry: &RemoteEntry,
        local_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let recursive = matches!(entry.kind, RemoteEntryKind::Directory);
        let local = local_dir.join(&entry.name);
        let label = format!("↓ {}", entry.name);
        self.enqueue_transfer(
            TransferRequest::Download {
                remote: entry.path.clone(),
                local,
                recursive,
            },
            label,
            false,
            true,
            cx,
        );
    }

    fn kind_label(&self, kind: &RemoteEntryKind) -> String {
        match kind {
            RemoteEntryKind::Directory => self.i18n.text("sftp", "kind_folder").to_string(),
            RemoteEntryKind::File => self.i18n.text("sftp", "kind_file").to_string(),
            RemoteEntryKind::Symlink { .. } => self.i18n.text("sftp", "kind_symlink").to_string(),
            RemoteEntryKind::Other => self.i18n.text("sftp", "kind_other").to_string(),
        }
    }

    fn render_local_pane(&self, palette: UiPalette, cx: &mut Context<Self>) -> AnyElement {
        let selected_entry = self.local_selected.as_ref().and_then(|sel| {
            self.local_entries
                .iter()
                .find(|entry| &entry.path == sel)
                .cloned()
        });
        let filter = self
            .local_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let can_back = !self.local_history_back.is_empty();
        let can_forward = !self.local_history_forward.is_empty();
        let parent_dir = self.local_path.parent().map(Path::to_path_buf);

        // 1. Pane header: Local badge + compact Filter + New folder + Refresh (never overflows).
        let header = h_flex()
            .w_full()
            .min_w(px(0.0))
            .h(px(42.0))
            .px(px(SPACE_MD))
            .gap(px(SPACE_SM))
            .items_center()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .gap(px(8.0))
                    .items_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(24.0))
                            .h(px(24.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_SM))
                            .bg(palette.series_secondary_fill)
                            .child(ui_icon(IconName::Laptop, 14.0, palette.series_secondary)),
                    )
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(px(FONT_TITLE_PX))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(palette.ink_primary)
                            .child(self.i18n.text("sftp", "local_pane").to_string()),
                    ),
            )
            .child(
                h_flex()
                    .w(px(116.0))
                    .flex_none()
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(8.0))
                    .gap(px(5.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.control_fill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .child(ui_icon(IconName::Search, 12.0, palette.ink_tertiary))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .min_w(px(0.0))
                            .child(Input::new(&self.local_filter_input).appearance(false)),
                    ),
            )
            .child(pane_toggle_icon_button(
                "sftp-local-toggle-hidden",
                if self.show_hidden_local {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                },
                self.show_hidden_local,
                palette,
                cx.listener(|view, _, _, cx| {
                    view.show_hidden_local = !view.show_hidden_local;
                    if !view.show_hidden_local
                        && let Some(sel) = &view.local_selected
                        && view
                            .local_entries
                            .iter()
                            .any(|e| &e.path == sel && e.is_hidden)
                    {
                        view.local_selected = None;
                    }
                    cx.notify();
                }),
            ))
            .child(pane_icon_button(
                "sftp-local-mkdir-toggle",
                IconName::FolderPlus,
                true,
                palette,
                cx.listener(|view, _, window, cx| {
                    view.local_inline_mkdir = !view.local_inline_mkdir;
                    if view.local_inline_mkdir {
                        view.local_name_input.update(cx, |input, input_cx| {
                            input.set_value("", window, input_cx);
                            input.focus(window, input_cx);
                        });
                    }
                    cx.notify();
                }),
            ))
            .child(pane_icon_button(
                "sftp-local-refresh",
                IconName::RefreshCw,
                true,
                palette,
                cx.listener(|view, _, _, cx| {
                    view.refresh_local(cx);
                    view.refresh_local_drives();
                }),
            ));

        let selection_bar = selected_entry.map(|target| {
            let target_path = target.path.clone();
            let target_icon = if matches!(target.kind, RemoteEntryKind::Directory) {
                IconName::Folder
            } else {
                IconName::File
            };
            h_flex()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(36.0))
                .px(px(SPACE_MD))
                .py(px(5.0))
                .gap(px(SPACE_SM))
                .items_center()
                .justify_between()
                .flex_wrap()
                .bg(palette.window)
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    h_flex()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_w(px(80.0))
                        .gap(px(6.0))
                        .items_center()
                        .overflow_hidden()
                        .child(ui_icon(target_icon, 13.0, palette.ink_secondary))
                        .child(
                            div()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font_family("JetBrains Mono")
                                .text_size(px(FONT_CODE_PX - 0.5))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(palette.ink_primary)
                                .child(target.name),
                        ),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap(px(SPACE_XS))
                        .items_center()
                        .child(pane_action_pill(
                            "sftp-local-upload",
                            IconName::Upload,
                            self.i18n.text("sftp", "upload"),
                            true,
                            palette,
                            cx.listener(move |view, _, _, cx| {
                                view.enqueue_local_upload(target_path.clone(), cx);
                            }),
                        ))
                        .child(pane_icon_button(
                            "sftp-local-clear-sel",
                            IconName::X,
                            true,
                            palette,
                            cx.listener(|view, _, _, cx| {
                                view.local_selected = None;
                                cx.notify();
                            }),
                        )),
                )
        });

        // 2. Navigation bar: < > + chevron breadcrumbs (click pencil to edit path directly).
        let nav_bar = if self.local_path_editing {
            h_flex()
                .w_full()
                .min_w(px(0.0))
                .h(px(36.0))
                .px(px(SPACE_SM))
                .gap(px(6.0))
                .items_center()
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .min_w(px(0.0))
                        .child(Input::new(&self.local_path_input)),
                )
                .child(
                    ui_button("sftp-local-path-go")
                        .primary()
                        .label(self.i18n.text("sftp", "go"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            let raw = view.local_path_input.read(cx).value().trim().to_owned();
                            if !raw.is_empty() {
                                view.local_path_editing = false;
                                view.navigate_local(PathBuf::from(raw), true, window, cx);
                            }
                        })),
                )
                .child(pane_icon_button(
                    "sftp-local-path-cancel",
                    IconName::X,
                    true,
                    palette,
                    cx.listener(|view, _, _, cx| {
                        view.local_path_editing = false;
                        cx.notify();
                    }),
                ))
        } else {
            let mut crumbs = h_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .gap(px(2.0))
                .items_center()
                .overflow_hidden();
            for (idx, seg) in build_local_breadcrumb_segments(&self.local_path)
                .into_iter()
                .enumerate()
            {
                if idx > 0 {
                    crumbs =
                        crumbs.child(ui_icon(IconName::ChevronRight, 12.0, palette.ink_tertiary));
                }
                match seg {
                    LocalBreadcrumbSegment::Ellipsis => {
                        crumbs = crumbs.child(
                            div()
                                .px(px(4.0))
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_tertiary)
                                .child("…"),
                        );
                    }
                    LocalBreadcrumbSegment::Folder {
                        label,
                        path,
                        is_current,
                    } => {
                        crumbs = crumbs.child(
                            h_flex()
                                .id(ElementId::Name(format!("sftp-local-crumb-{idx}").into()))
                                .h(px(24.0))
                                .px(px(6.0))
                                .gap(px(5.0))
                                .items_center()
                                .rounded(px(RADIUS_SM))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.row_hover))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.navigate_local(path.clone(), true, window, cx);
                                }))
                                .child(ui_icon(IconName::Folder, 13.0, palette.series_secondary))
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX + 0.5))
                                        .font_weight(if is_current {
                                            gpui_kit::FontWeight::SEMIBOLD
                                        } else {
                                            gpui_kit::FontWeight::NORMAL
                                        })
                                        .text_color(if is_current {
                                            palette.ink_primary
                                        } else {
                                            palette.ink_secondary
                                        })
                                        .whitespace_nowrap()
                                        .child(label),
                                ),
                        );
                    }
                }
            }
            h_flex()
                .w_full()
                .min_w(px(0.0))
                .h(px(36.0))
                .px(px(SPACE_SM))
                .gap(px(4.0))
                .items_center()
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(pane_icon_button(
                    "sftp-local-back",
                    IconName::ChevronLeft,
                    can_back,
                    palette,
                    cx.listener(|view, _, window, cx| view.local_go_back(window, cx)),
                ))
                .child(pane_icon_button(
                    "sftp-local-fwd",
                    IconName::ChevronRight,
                    can_forward,
                    palette,
                    cx.listener(|view, _, window, cx| view.local_go_forward(window, cx)),
                ))
                .when(self.local_drives.len() > 1, |row| {
                    let active_drive = self
                        .local_drives
                        .iter()
                        .find(|drive| self.local_path.starts_with(drive))
                        .map(|drive| format_drive_label(drive))
                        .unwrap_or_else(|| self.i18n.text("sftp", "drives").to_string());
                    let open = self.local_drive_picker_open;
                    row.child(
                        h_flex()
                            .id("sftp-local-drive-toggle")
                            .h(px(24.0))
                            .px(px(SPACE_TIGHT))
                            .gap(px(SPACE_XS))
                            .flex_none()
                            .items_center()
                            .rounded(px(RADIUS_SM))
                            .bg(if open {
                                palette.accent_fill
                            } else {
                                palette.control_fill
                            })
                            .border(px(1.0))
                            .border_color(if open {
                                palette.accent
                            } else {
                                palette.hairline
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.row_hover))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.local_drive_picker_open = !view.local_drive_picker_open;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_AXIS_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(if open {
                                        palette.accent
                                    } else {
                                        palette.ink_primary
                                    })
                                    .child(active_drive),
                            )
                            .child(ui_icon(
                                if open {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                },
                                11.0,
                                if open {
                                    palette.accent
                                } else {
                                    palette.ink_tertiary
                                },
                            )),
                    )
                })
                .child(crumbs)
                .child(pane_icon_button(
                    "sftp-local-edit-path",
                    IconName::Pencil,
                    true,
                    palette,
                    cx.listener(|view, _, window, cx| {
                        view.local_path_editing = true;
                        let current = view.local_path.display().to_string();
                        view.local_path_input.update(cx, |input, input_cx| {
                            input.set_value(current, window, input_cx);
                            input.focus(window, input_cx);
                        });
                        cx.notify();
                    }),
                ))
        };

        let drive_picker_bar =
            (self.local_drive_picker_open && self.local_drives.len() > 1).then(|| {
                let mut strip = h_flex()
                    .w_full()
                    .px(px(SPACE_SM))
                    .py(px(SPACE_XS))
                    .gap(px(SPACE_TIGHT))
                    .items_center()
                    .flex_wrap()
                    .bg(palette.surface_sunken)
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .child(
                        div()
                            .text_size(px(FONT_AXIS_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_tertiary)
                            .child(self.i18n.text("sftp", "drives").to_string()),
                    );
                for (idx, drive) in self.local_drives.iter().enumerate() {
                    let is_current = self.local_path.starts_with(drive);
                    let target = drive.clone();
                    let label = format_drive_label(drive);
                    strip = strip.child(
                        h_flex()
                            .id(ElementId::Name(format!("sftp-local-drive-{idx}").into()))
                            .h(px(22.0))
                            .px(px(SPACE_SM))
                            .items_center()
                            .rounded(px(RADIUS_PILL))
                            .bg(if is_current {
                                palette.accent
                            } else {
                                palette.pill
                            })
                            .border(px(1.0))
                            .border_color(if is_current {
                                palette.accent
                            } else {
                                palette.hairline
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.local_drive_picker_open = false;
                                view.navigate_local(target.clone(), true, window, cx);
                            }))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(FONT_AXIS_PX))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(if is_current {
                                        palette.on_accent
                                    } else {
                                        palette.ink_primary
                                    })
                                    .child(label),
                            ),
                    );
                }
                strip
            });

        // 3. Optional inline mkdir bar.
        let inline_bar = self.local_inline_mkdir.then(|| {
            h_flex()
                .w_full()
                .px(px(SPACE_SM))
                .py(px(6.0))
                .gap(px(6.0))
                .items_center()
                .bg(palette.surface_sunken)
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .min_w(px(0.0))
                        .child(Input::new(&self.local_name_input)),
                )
                .child(
                    ui_button("sftp-local-mkdir-submit")
                        .primary()
                        .label(self.i18n.text("sftp", "new_folder"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.submit_local_mkdir(window, cx);
                        })),
                )
                .child(pane_icon_button(
                    "sftp-local-mkdir-cancel",
                    IconName::X,
                    true,
                    palette,
                    cx.listener(|view, _, _, cx| {
                        view.local_inline_mkdir = false;
                        cx.notify();
                    }),
                ))
        });

        // 4. Table header (`Name`, `Date Modified`, `Size`, `Kind`).
        let table_header = render_table_header(
            "sftp-local",
            self.local_sort_by,
            self.local_sort_asc,
            &self.i18n,
            palette,
            cx.listener(|view, _, _, cx| view.toggle_local_sort(SortColumn::Name, cx)),
            cx.listener(|view, _, _, cx| view.toggle_local_sort(SortColumn::Modified, cx)),
            cx.listener(|view, _, _, cx| view.toggle_local_sort(SortColumn::Size, cx)),
            cx.listener(|view, _, _, cx| view.toggle_local_sort(SortColumn::Kind, cx)),
        );

        // 5. File rows (`..` parent row + filtered local entries).
        let pane_id = self.pane_id;
        let mut list = v_flex().w_full().min_w(px(0.0));
        if let Some(parent) = parent_dir {
            let parent_drop = parent.clone();
            list = list.child(
                h_flex()
                    .id("sftp-local-parent-row")
                    .w_full()
                    .h(px(SFTP_ROW_HEIGHT_PX - 6.0))
                    .px(px(SPACE_MD))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .can_drop(move |payload, _, _| can_drop_on_local_pane(payload, pane_id))
                    .drag_over::<SftpDragPayload>(move |style, _, _, _| {
                        style.bg(palette.accent_fill)
                    })
                    .on_drop::<SftpDragPayload>(cx.listener(
                        move |view, payload: &SftpDragPayload, _, cx| {
                            if let SftpDragPayload::Remote { entry, .. } = payload {
                                cx.stop_propagation();
                                view.trigger_download_to_dir(entry, parent_drop.clone(), cx);
                            }
                        },
                    ))
                    .on_click(
                        cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
                            if event.click_count() >= 2 {
                                view.navigate_local(parent.clone(), true, window, cx);
                            }
                        }),
                    )
                    .child(ui_icon(IconName::Folder, 16.0, palette.series_secondary))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_BODY_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_primary)
                            .child(".."),
                    ),
            );
        }

        if self.local_loading {
            list = list.child(
                div()
                    .p(px(SPACE_MD))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("sftp", "loading").to_string()),
            );
        } else {
            let visible: Vec<&LocalEntry> = self
                .local_entries
                .iter()
                .filter(|entry| {
                    (self.show_hidden_local || !entry.is_hidden)
                        && (filter.is_empty() || entry.name.to_ascii_lowercase().contains(&filter))
                })
                .collect();
            if visible.is_empty() {
                let empty_key = if !filter.is_empty() {
                    "empty_filter"
                } else if !self.local_entries.is_empty() && !self.show_hidden_local {
                    "all_hidden"
                } else {
                    "empty_dir"
                };
                list = list.child(
                    div()
                        .p(px(SPACE_MD))
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(self.i18n.text("sftp", empty_key).to_string()),
                );
            } else {
                for (idx, entry) in visible.into_iter().enumerate() {
                    let is_selected = self.local_selected.as_ref() == Some(&entry.path);
                    let entry_click = entry.clone();
                    let perms = format_posix_permissions(&entry.kind, entry.posix_mode);
                    let mtime = entry
                        .mtime_secs
                        .map_or_else(|| "—".to_string(), format_unix_timestamp);
                    let size = if matches!(entry.kind, RemoteEntryKind::Directory) {
                        "—".to_string()
                    } else {
                        format_transfer_bytes(entry.size)
                    };
                    let kind_text = self.kind_label(&entry.kind);
                    let symlink_badge = match &entry.kind {
                        RemoteEntryKind::Symlink {
                            target: Some(target),
                        } => Some(
                            self.i18n
                                .format("sftp", "symlink_badge", &[("target", target)]),
                        ),
                        _ => None,
                    };

                    let is_dir = matches!(entry.kind, RemoteEntryKind::Directory);
                    let drag_payload = SftpDragPayload::Local {
                        pane_id,
                        path: entry.path.clone(),
                        name: entry.name.clone(),
                        is_dir,
                    };
                    let drop_dir = entry.path.clone();
                    let mut row = render_entry_row(
                        ElementId::Name(format!("sftp-local-row-{idx}").into()),
                        &entry.name,
                        &entry.kind,
                        &perms,
                        symlink_badge.as_deref(),
                        &mtime,
                        &size,
                        &kind_text,
                        is_selected,
                        palette,
                        cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
                            view.local_selected = Some(entry_click.path.clone());
                            if event.click_count() >= 2 {
                                view.open_local_entry(&entry_click, window, cx);
                            } else {
                                cx.notify();
                            }
                        }),
                    )
                    .on_drag(drag_payload, |payload, _offset, _window, cx| {
                        cx.new(|_| SftpDragPreview::from_payload(payload))
                    });
                    if is_dir {
                        row = row
                            .can_drop(move |payload, _, _| can_drop_on_local_pane(payload, pane_id))
                            .drag_over::<SftpDragPayload>(move |style, _, _, _| {
                                style.bg(palette.accent_fill)
                            })
                            .on_drop::<SftpDragPayload>(cx.listener(
                                move |view, payload: &SftpDragPayload, _, cx| {
                                    if let SftpDragPayload::Remote { entry, .. } = payload {
                                        cx.stop_propagation();
                                        view.trigger_download_to_dir(entry, drop_dir.clone(), cx);
                                    }
                                },
                            ));
                    }
                    list = list.child(row);
                }
            }
        }

        v_flex()
            .id("sftp-local-drop-zone")
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden()
            .can_drop(move |payload, _, _| can_drop_on_local_pane(payload, pane_id))
            .drag_over::<SftpDragPayload>(move |style, _, _, _| {
                style.border(px(1.5)).border_color(palette.accent)
            })
            .on_drop::<SftpDragPayload>(cx.listener(|view, payload: &SftpDragPayload, _, cx| {
                if let SftpDragPayload::Remote { entry, .. } = payload {
                    view.trigger_download(entry, cx);
                }
            }))
            .child(header)
            .child(nav_bar)
            .children(drive_picker_bar)
            .children(selection_bar)
            .children(inline_bar)
            .child(table_header)
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .min_w(px(0.0))
                    .child(list)
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }

    fn render_remote_pane(&self, palette: UiPalette, cx: &mut Context<Self>) -> AnyElement {
        let selected_entry = self.remote_selected.as_ref().and_then(|sel| {
            self.remote_entries
                .iter()
                .find(|entry| &entry.path == sel)
                .cloned()
        });
        let filter = self
            .remote_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let can_back = !self.remote_history_back.is_empty();
        let can_forward = !self.remote_history_forward.is_empty();
        let parent_dir = self.current_path.parent();

        // 1. Pane header: Remote host badge + Filter + New folder + Refresh (never overflows).
        let header = h_flex()
            .w_full()
            .min_w(px(0.0))
            .h(px(42.0))
            .px(px(SPACE_MD))
            .gap(px(SPACE_SM))
            .items_center()
            .border_b(px(1.0))
            .border_color(palette.hairline)
            .child(
                h_flex()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .gap(px(8.0))
                    .items_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(24.0))
                            .h(px(24.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(RADIUS_SM))
                            .bg(palette.accent_fill)
                            .child(ui_icon(IconName::Server, 14.0, palette.accent)),
                    )
                    .child(render_redactable_text(
                        &self.remote_label,
                        self.privacy_redaction.hides_addresses(),
                        FONT_TITLE_PX,
                        palette.ink_primary,
                        true,
                        palette,
                    )),
            )
            .child(
                h_flex()
                    .w(px(116.0))
                    .flex_none()
                    .h(px(CONTROL_HEIGHT_PX))
                    .px(px(8.0))
                    .gap(px(5.0))
                    .items_center()
                    .rounded(px(RADIUS_PILL))
                    .bg(palette.control_fill)
                    .border(px(1.0))
                    .border_color(palette.hairline)
                    .child(ui_icon(IconName::Search, 12.0, palette.ink_tertiary))
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_shrink(1.0)
                            .flex_basis(relative(0.0))
                            .min_w(px(0.0))
                            .child(Input::new(&self.remote_filter_input).appearance(false)),
                    ),
            )
            .child(pane_toggle_icon_button(
                "sftp-remote-toggle-hidden",
                if self.show_hidden_remote {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                },
                self.show_hidden_remote,
                palette,
                cx.listener(|view, _, _, cx| {
                    view.show_hidden_remote = !view.show_hidden_remote;
                    if !view.show_hidden_remote
                        && let Some(sel) = &view.remote_selected
                        && view
                            .remote_entries
                            .iter()
                            .any(|e| &e.path == sel && is_remote_entry_hidden(&e.name))
                    {
                        view.remote_selected = None;
                        if view.remote_inline_action == Some(RemoteInlineAction::Rename) {
                            view.remote_inline_action = None;
                        }
                    }
                    cx.notify();
                }),
            ))
            .child(pane_icon_button(
                "sftp-remote-mkdir-toggle",
                IconName::FolderPlus,
                true,
                palette,
                cx.listener(|view, _, window, cx| {
                    view.remote_inline_action =
                        if view.remote_inline_action == Some(RemoteInlineAction::NewFolder) {
                            None
                        } else {
                            view.name_input.update(cx, |input, input_cx| {
                                input.set_value("", window, input_cx);
                                input.focus(window, input_cx);
                            });
                            Some(RemoteInlineAction::NewFolder)
                        };
                    cx.notify();
                }),
            ))
            .child(pane_icon_button(
                "sftp-remote-refresh",
                IconName::RefreshCw,
                true,
                palette,
                cx.listener(|view, _, _, cx| view.refresh_remote(cx)),
            ));

        let selection_bar = selected_entry.map(|target| {
            let can_edit = matches!(
                target.kind,
                RemoteEntryKind::File | RemoteEntryKind::Symlink { .. }
            );
            let target_icon = if matches!(target.kind, RemoteEntryKind::Directory) {
                IconName::Folder
            } else {
                IconName::File
            };
            let edit_target = target.clone();
            let download_target = target.clone();
            let rename_target = target.clone();
            let delete_target = target.clone();
            h_flex()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(36.0))
                .px(px(SPACE_MD))
                .py(px(5.0))
                .gap(px(SPACE_SM))
                .items_center()
                .justify_between()
                .flex_wrap()
                .bg(palette.window)
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    h_flex()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_w(px(80.0))
                        .gap(px(6.0))
                        .items_center()
                        .overflow_hidden()
                        .child(ui_icon(target_icon, 13.0, palette.ink_secondary))
                        .child(
                            div()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font_family("JetBrains Mono")
                                .text_size(px(FONT_CODE_PX - 0.5))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(palette.ink_primary)
                                .child(target.name),
                        ),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap(px(SPACE_XS))
                        .items_center()
                        .when(can_edit, |row| {
                            row.child(pane_action_pill(
                                "sftp-remote-edit",
                                IconName::FileCode,
                                self.i18n.text("sftp", "open_editor"),
                                false,
                                palette,
                                cx.listener(move |view, _, window, cx| {
                                    view.open_remote_entry(&edit_target, window, cx);
                                }),
                            ))
                        })
                        .child(pane_action_pill(
                            "sftp-remote-download",
                            IconName::Download,
                            self.i18n.text("sftp", "download"),
                            true,
                            palette,
                            cx.listener(move |view, _, _, cx| {
                                view.trigger_download(&download_target, cx);
                            }),
                        ))
                        .child(pane_icon_button(
                            "sftp-remote-rename-toggle",
                            IconName::Pencil,
                            true,
                            palette,
                            cx.listener(move |view, _, window, cx| {
                                view.remote_inline_action = Some(RemoteInlineAction::Rename);
                                let current_name = rename_target.name.clone();
                                view.name_input.update(cx, |input, input_cx| {
                                    input.set_value(current_name, window, input_cx);
                                    input.focus(window, input_cx);
                                });
                                cx.notify();
                            }),
                        ))
                        .child(pane_icon_button(
                            "sftp-remote-delete-trigger",
                            IconName::Trash,
                            true,
                            palette,
                            cx.listener(move |view, _, _, cx| {
                                view.pending_delete = Some(delete_target.clone());
                                cx.notify();
                            }),
                        ))
                        .child(pane_icon_button(
                            "sftp-remote-clear-sel",
                            IconName::X,
                            true,
                            palette,
                            cx.listener(|view, _, _, cx| {
                                view.remote_selected = None;
                                cx.notify();
                            }),
                        )),
                )
        });

        // 2. Navigation bar: < > + chevron breadcrumbs (zero duplicate `/ /` separators).
        let nav_bar = if self.remote_path_editing {
            h_flex()
                .w_full()
                .min_w(px(0.0))
                .h(px(36.0))
                .px(px(SPACE_SM))
                .gap(px(6.0))
                .items_center()
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .min_w(px(0.0))
                        .child(Input::new(&self.path_input)),
                )
                .child(
                    ui_button("sftp-remote-path-go")
                        .primary()
                        .label(self.i18n.text("sftp", "go"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            let raw = view.path_input.read(cx).value().trim().to_owned();
                            match RemotePath::new(raw) {
                                Ok(path) => {
                                    view.remote_path_editing = false;
                                    view.navigate_remote(path, true, window, cx);
                                }
                                Err(err) => {
                                    view.emit_toast(ToastTone::Error, err.to_string());
                                    cx.notify();
                                }
                            }
                        })),
                )
                .child(pane_icon_button(
                    "sftp-remote-path-cancel",
                    IconName::X,
                    true,
                    palette,
                    cx.listener(|view, _, _, cx| {
                        view.remote_path_editing = false;
                        cx.notify();
                    }),
                ))
        } else {
            let mut crumbs = h_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .gap(px(2.0))
                .items_center()
                .overflow_hidden();
            for (idx, seg) in build_breadcrumb_segments(&self.current_path)
                .into_iter()
                .enumerate()
            {
                if idx > 0 {
                    crumbs =
                        crumbs.child(ui_icon(IconName::ChevronRight, 12.0, palette.ink_tertiary));
                }
                match seg {
                    BreadcrumbSegment::Ellipsis => {
                        crumbs = crumbs.child(
                            div()
                                .px(px(4.0))
                                .text_size(px(FONT_HELP_PX))
                                .text_color(palette.ink_tertiary)
                                .child("…"),
                        );
                    }
                    BreadcrumbSegment::Folder {
                        label,
                        path,
                        is_current,
                    } => {
                        crumbs = crumbs.child(
                            h_flex()
                                .id(ElementId::Name(format!("sftp-crumb-{idx}").into()))
                                .h(px(24.0))
                                .px(px(6.0))
                                .gap(px(5.0))
                                .items_center()
                                .rounded(px(RADIUS_SM))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.row_hover))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.navigate_remote(path.clone(), true, window, cx);
                                }))
                                .child(ui_icon(IconName::Folder, 13.0, palette.series_secondary))
                                .child(
                                    div()
                                        .text_size(px(FONT_HELP_PX + 0.5))
                                        .font_weight(if is_current {
                                            gpui_kit::FontWeight::SEMIBOLD
                                        } else {
                                            gpui_kit::FontWeight::NORMAL
                                        })
                                        .text_color(if is_current {
                                            palette.ink_primary
                                        } else {
                                            palette.ink_secondary
                                        })
                                        .whitespace_nowrap()
                                        .child(label),
                                ),
                        );
                    }
                }
            }
            h_flex()
                .w_full()
                .min_w(px(0.0))
                .h(px(36.0))
                .px(px(SPACE_SM))
                .gap(px(4.0))
                .items_center()
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(pane_icon_button(
                    "sftp-remote-back",
                    IconName::ChevronLeft,
                    can_back,
                    palette,
                    cx.listener(|view, _, window, cx| view.remote_go_back(window, cx)),
                ))
                .child(pane_icon_button(
                    "sftp-remote-fwd",
                    IconName::ChevronRight,
                    can_forward,
                    palette,
                    cx.listener(|view, _, window, cx| view.remote_go_forward(window, cx)),
                ))
                .child(crumbs)
                .child(pane_icon_button(
                    "sftp-remote-edit-path",
                    IconName::Pencil,
                    true,
                    palette,
                    cx.listener(|view, _, window, cx| {
                        view.remote_path_editing = true;
                        let current = view.current_path.as_str().to_owned();
                        view.path_input.update(cx, |input, input_cx| {
                            input.set_value(current, window, input_cx);
                            input.focus(window, input_cx);
                        });
                        cx.notify();
                    }),
                ))
        };

        // 3. Optional inline mkdir/rename bar + delete confirmation strip.
        let inline_bar = self.remote_inline_action.map(|action| {
            let button_label = match action {
                RemoteInlineAction::NewFolder => self.i18n.text("sftp", "new_folder"),
                RemoteInlineAction::Rename => self.i18n.text("sftp", "rename"),
            };
            h_flex()
                .w_full()
                .px(px(SPACE_SM))
                .py(px(6.0))
                .gap(px(6.0))
                .items_center()
                .bg(palette.surface_sunken)
                .border_b(px(1.0))
                .border_color(palette.hairline)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .min_w(px(0.0))
                        .child(Input::new(&self.name_input)),
                )
                .child(
                    ui_button("sftp-remote-inline-submit")
                        .primary()
                        .label(button_label)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.submit_remote_inline_action(window, cx);
                        })),
                )
                .child(pane_icon_button(
                    "sftp-remote-inline-cancel",
                    IconName::X,
                    true,
                    palette,
                    cx.listener(|view, _, _, cx| {
                        view.remote_inline_action = None;
                        cx.notify();
                    }),
                ))
        });

        let delete_bar = self.pending_delete.clone().map(|pending| {
            let prompt = self
                .i18n
                .format("sftp", "confirm_delete", &[("name", &pending.name)]);
            h_flex()
                .w_full()
                .px(px(SPACE_MD))
                .py(px(6.0))
                .gap(px(8.0))
                .items_center()
                .justify_between()
                .bg(palette.surface_elevated)
                .border_b(px(1.0))
                .border_color(palette.warning)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(FONT_HELP_PX))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(palette.ink_primary)
                        .child(prompt),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap(px(6.0))
                        .child(
                            ui_button("sftp-del-cancel")
                                .ghost()
                                .label(self.i18n.text("common", "cancel"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.pending_delete = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            ui_button("sftp-del-confirm")
                                .danger()
                                .label(self.i18n.text("common", "delete"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.confirm_delete(cx);
                                })),
                        ),
                )
        });

        // 4. Table header (`Name`, `Date Modified`, `Size`, `Kind`).
        let table_header = render_table_header(
            "sftp-remote",
            self.remote_sort_by,
            self.remote_sort_asc,
            &self.i18n,
            palette,
            cx.listener(|view, _, _, cx| view.toggle_remote_sort(SortColumn::Name, cx)),
            cx.listener(|view, _, _, cx| view.toggle_remote_sort(SortColumn::Modified, cx)),
            cx.listener(|view, _, _, cx| view.toggle_remote_sort(SortColumn::Size, cx)),
            cx.listener(|view, _, _, cx| view.toggle_remote_sort(SortColumn::Kind, cx)),
        );

        // 5. File rows (`..` parent row + filtered remote entries).
        let pane_id = self.pane_id;
        let mut list = v_flex().w_full().min_w(px(0.0));
        if let Some(parent) = parent_dir {
            let parent_drop_internal = parent.clone();
            let parent_drop_external = parent.clone();
            list = list.child(
                h_flex()
                    .id("sftp-remote-parent-row")
                    .w_full()
                    .h(px(SFTP_ROW_HEIGHT_PX - 6.0))
                    .px(px(SPACE_MD))
                    .gap(px(SPACE_SM))
                    .items_center()
                    .border_b(px(1.0))
                    .border_color(palette.hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.row_hover))
                    .can_drop(move |payload, _, _| can_drop_on_remote_pane(payload, pane_id))
                    .drag_over::<SftpDragPayload>(move |style, _, _, _| {
                        style.bg(palette.accent_fill)
                    })
                    .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(palette.accent_fill))
                    .on_drop::<SftpDragPayload>(cx.listener(
                        move |view, payload: &SftpDragPayload, _, cx| {
                            if let SftpDragPayload::Local { path, .. } = payload {
                                cx.stop_propagation();
                                view.enqueue_local_upload_to_dir(
                                    path.clone(),
                                    parent_drop_internal.clone(),
                                    cx,
                                );
                            }
                        },
                    ))
                    .on_drop::<ExternalPaths>(cx.listener(
                        move |view, paths: &ExternalPaths, _, cx| {
                            cx.stop_propagation();
                            view.handle_dropped_paths_to_dir(
                                paths.paths(),
                                parent_drop_external.clone(),
                                cx,
                            );
                        },
                    ))
                    .on_click(
                        cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
                            if event.click_count() >= 2 {
                                view.navigate_remote(parent.clone(), true, window, cx);
                            }
                        }),
                    )
                    .child(ui_icon(IconName::Folder, 16.0, palette.series_secondary))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(FONT_BODY_PX))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.ink_primary)
                            .child(".."),
                    ),
            );
        }

        if self.remote_loading {
            list = list.child(
                div()
                    .p(px(SPACE_MD))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_secondary)
                    .child(self.i18n.text("sftp", "loading").to_string()),
            );
        } else {
            let visible: Vec<&RemoteEntry> = self
                .remote_entries
                .iter()
                .filter(|entry| {
                    (self.show_hidden_remote || !is_remote_entry_hidden(&entry.name))
                        && (filter.is_empty() || entry.name.to_ascii_lowercase().contains(&filter))
                })
                .collect();
            if visible.is_empty() {
                let empty_key = if !filter.is_empty() {
                    "empty_filter"
                } else if !self.remote_entries.is_empty() && !self.show_hidden_remote {
                    "all_hidden"
                } else {
                    "empty_dir"
                };
                list = list.child(
                    div()
                        .p(px(SPACE_MD))
                        .text_size(px(FONT_HELP_PX))
                        .text_color(palette.ink_secondary)
                        .child(self.i18n.text("sftp", empty_key).to_string()),
                );
            } else {
                for entry in visible {
                    let is_selected = self.remote_selected.as_ref() == Some(&entry.path);
                    let entry_click = entry.clone();
                    let perms = format_posix_permissions(&entry.kind, entry.metadata.posix_mode);
                    let mtime = entry
                        .metadata
                        .mtime_secs
                        .map_or_else(|| "—".to_string(), |ts| format_unix_timestamp(ts as i64));
                    let size = if matches!(entry.kind, RemoteEntryKind::Directory) {
                        "—".to_string()
                    } else {
                        format_transfer_bytes(entry.metadata.size)
                    };
                    let kind_text = self.kind_label(&entry.kind);
                    let symlink_badge = match &entry.kind {
                        RemoteEntryKind::Symlink {
                            target: Some(target),
                        } => Some(
                            self.i18n
                                .format("sftp", "symlink_badge", &[("target", target)]),
                        ),
                        _ => None,
                    };

                    let is_dir = matches!(entry.kind, RemoteEntryKind::Directory);
                    let drag_payload = SftpDragPayload::Remote {
                        pane_id,
                        entry: entry.clone(),
                    };
                    let drop_remote_internal = entry.path.clone();
                    let drop_remote_external = entry.path.clone();
                    let mut row = render_entry_row(
                        ElementId::Name(format!("sftp-row-{}", entry.path).into()),
                        &entry.name,
                        &entry.kind,
                        &perms,
                        symlink_badge.as_deref(),
                        &mtime,
                        &size,
                        &kind_text,
                        is_selected,
                        palette,
                        cx.listener(move |view, event: &gpui_kit::ClickEvent, window, cx| {
                            view.remote_selected = Some(entry_click.path.clone());
                            if event.click_count() >= 2 {
                                view.open_remote_entry(&entry_click, window, cx);
                            } else {
                                cx.notify();
                            }
                        }),
                    )
                    .on_drag(drag_payload, |payload, _offset, _window, cx| {
                        cx.new(|_| SftpDragPreview::from_payload(payload))
                    });
                    if is_dir {
                        row = row
                            .can_drop(move |payload, _, _| {
                                can_drop_on_remote_pane(payload, pane_id)
                            })
                            .drag_over::<SftpDragPayload>(move |style, _, _, _| {
                                style.bg(palette.accent_fill)
                            })
                            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                                style.bg(palette.accent_fill)
                            })
                            .on_drop::<SftpDragPayload>(cx.listener(
                                move |view, payload: &SftpDragPayload, _, cx| {
                                    if let SftpDragPayload::Local { path, .. } = payload {
                                        cx.stop_propagation();
                                        view.enqueue_local_upload_to_dir(
                                            path.clone(),
                                            drop_remote_internal.clone(),
                                            cx,
                                        );
                                    }
                                },
                            ))
                            .on_drop::<ExternalPaths>(cx.listener(
                                move |view, paths: &ExternalPaths, _, cx| {
                                    cx.stop_propagation();
                                    view.handle_dropped_paths_to_dir(
                                        paths.paths(),
                                        drop_remote_external.clone(),
                                        cx,
                                    );
                                },
                            ));
                    }
                    list = list.child(row);
                }
            }
        }

        v_flex()
            .id("sftp-drop-zone")
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .flex_basis(relative(0.0))
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden()
            .can_drop(move |payload, _, _| can_drop_on_remote_pane(payload, pane_id))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border(px(1.5)).border_color(palette.accent)
            })
            .drag_over::<SftpDragPayload>(move |style, _, _, _| {
                style.border(px(1.5)).border_color(palette.accent)
            })
            .on_drop::<ExternalPaths>(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                view.handle_dropped_paths(paths.paths(), cx);
            }))
            .on_drop::<SftpDragPayload>(cx.listener(|view, payload: &SftpDragPayload, _, cx| {
                if let SftpDragPayload::Local { path, .. } = payload {
                    view.enqueue_local_upload(path.clone(), cx);
                }
            }))
            .child(header)
            .child(nav_bar)
            .children(selection_bar)
            .children(inline_bar)
            .children(delete_bar)
            .child(table_header)
            .child(
                div()
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(relative(0.0))
                    .w_full()
                    .min_w(px(0.0))
                    .child(list)
                    .overflow_y_scrollbar(),
            )
            .into_any_element()
    }
}

impl Render for FileTransferView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_input_placeholders(window, cx);
        if self.remote_path_input_dirty && !self.remote_path_editing {
            self.remote_path_input_dirty = false;
            let current = self.current_path.as_str().to_string();
            self.path_input.update(cx, |input, input_cx| {
                input.set_value(current, window, input_cx)
            });
        }
        let palette = UiPalette::of(cx);
        let measured = self.last_width.get();
        let effective_width = if measured > 0.0 {
            measured
        } else {
            f32::from(window.viewport_size().width)
        };
        let dual_pane = effective_width >= DUAL_PANE_BREAKPOINT_PX;

        let body: AnyElement = if dual_pane {
            let local_pane = self.render_local_pane(palette, cx);
            let remote_pane = self.render_remote_pane(palette, cx);
            h_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .rounded(px(RADIUS_LG))
                .bg(palette.surface)
                .border(px(1.0))
                .border_color(palette.hairline)
                .overflow_hidden()
                .child(local_pane)
                .child(div().w(px(1.0)).h_full().flex_none().bg(palette.hairline))
                .child(remote_pane)
                .into_any_element()
        } else {
            let active_pane = match self.active_mobile_tab {
                ActivePaneTab::Local => self.render_local_pane(palette, cx),
                ActivePaneTab::Remote => self.render_remote_pane(palette, cx),
            };
            let tab_bar = h_flex()
                .gap(px(SPACE_XS))
                .items_center()
                .child(
                    ui_button("sftp-tab-local")
                        .label(self.i18n.text("sftp", "local_pane"))
                        .when(
                            self.active_mobile_tab == ActivePaneTab::Local,
                            ButtonVariants::primary,
                        )
                        .when(
                            self.active_mobile_tab != ActivePaneTab::Local,
                            ButtonVariants::ghost,
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.active_mobile_tab = ActivePaneTab::Local;
                            cx.notify();
                        })),
                )
                .child(
                    ui_button("sftp-tab-remote")
                        .label(self.i18n.text("sftp", "remote_pane"))
                        .when(
                            self.active_mobile_tab == ActivePaneTab::Remote,
                            ButtonVariants::primary,
                        )
                        .when(
                            self.active_mobile_tab != ActivePaneTab::Remote,
                            ButtonVariants::ghost,
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.active_mobile_tab = ActivePaneTab::Remote;
                            cx.notify();
                        })),
                );
            v_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .gap(px(SPACE_SM))
                .child(tab_bar)
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_shrink(1.0)
                        .flex_basis(relative(0.0))
                        .w_full()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .rounded(px(RADIUS_LG))
                        .bg(palette.surface)
                        .border(px(1.0))
                        .border_color(palette.hairline)
                        .overflow_hidden()
                        .child(active_pane),
                )
                .into_any_element()
        };

        let width_cell = self.last_width.clone();
        let view_weak = cx.entity().downgrade();
        v_flex()
            .size_full()
            .min_w(px(0.0))
            .p(px(SPACE_SM))
            .gap(px(SPACE_XS))
            .bg(palette.window)
            .overflow_hidden()
            .on_children_prepainted(move |children_bounds, window, _cx| {
                if let Some(bounds) = children_bounds.first() {
                    let next = f32::from(bounds.size.width);
                    if next > 0.0 {
                        let prev_dual = width_cell.get() >= DUAL_PANE_BREAKPOINT_PX;
                        width_cell.set(next);
                        if (next >= DUAL_PANE_BREAKPOINT_PX) != prev_dual {
                            let weak = view_weak.clone();
                            window.on_next_frame(move |_window, cx| {
                                drop(weak.update(cx, |_view, view_cx| view_cx.notify()));
                            });
                        }
                    }
                }
            })
            .child(body)
            .child(
                div()
                    .px(px(4.0))
                    .text_size(px(FONT_HELP_PX))
                    .text_color(palette.ink_tertiary)
                    .child(self.i18n.text("sftp", "drop_hint").to_string()),
            )
    }
}

fn entry_kind_rank(kind: &RemoteEntryKind) -> u8 {
    match kind {
        RemoteEntryKind::Directory => 0,
        RemoteEntryKind::Symlink { .. } => 1,
        RemoteEntryKind::File => 2,
        RemoteEntryKind::Other => 3,
    }
}

fn pane_toggle_icon_button(
    id: &'static str,
    icon: IconName,
    active: bool,
    palette: UiPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .w(px(26.0))
        .h(px(26.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .when(active, |el| el.bg(palette.accent_fill))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.row_hover))
        .on_click(on_click)
        .child(ui_icon(
            icon,
            13.0,
            if active {
                palette.accent
            } else {
                palette.ink_secondary
            },
        ))
        .into_any_element()
}

fn pane_icon_button(
    id: &'static str,
    icon: IconName,
    enabled: bool,
    palette: UiPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let mut btn = div()
        .id(id)
        .w(px(26.0))
        .h(px(26.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_SM))
        .child(ui_icon(
            icon,
            13.0,
            if enabled {
                palette.ink_secondary
            } else {
                palette.ink_tertiary.opacity(0.45)
            },
        ));
    if enabled {
        btn = btn
            .cursor_pointer()
            .hover(move |s| s.bg(palette.row_hover))
            .on_click(on_click);
    }
    btn.into_any_element()
}

fn pane_action_pill(
    id: &'static str,
    icon: IconName,
    label: &str,
    primary: bool,
    palette: UiPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    h_flex()
        .id(id)
        .h(px(26.0))
        .px(px(9.0))
        .gap(px(4.0))
        .flex_none()
        .items_center()
        .rounded(px(RADIUS_PILL))
        .bg(if primary {
            palette.accent
        } else {
            palette.control_fill
        })
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if primary {
                palette.accent_hover
            } else {
                palette.row_hover
            })
        })
        .on_click(on_click)
        .child(ui_icon(
            icon,
            12.0,
            if primary {
                palette.on_accent
            } else {
                palette.ink_primary
            },
        ))
        .child(
            div()
                .text_size(px(FONT_HELP_PX))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(if primary {
                    palette.on_accent
                } else {
                    palette.ink_primary
                })
                .whitespace_nowrap()
                .child(label.to_string()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_table_header(
    prefix: &'static str,
    sort_by: SortColumn,
    sort_asc: bool,
    i18n: &I18n,
    palette: UiPalette,
    on_sort_name: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
    on_sort_modified: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
    on_sort_size: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
    on_sort_kind: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let sort_arrow = if sort_asc { "↑" } else { "↓" };
    let header_label = |label: &str, active: bool| -> AnyElement {
        h_flex()
            .gap(px(3.0))
            .items_center()
            .child(div().child(label.to_string()))
            .when(active, |row| {
                row.child(
                    div()
                        .text_size(px(FONT_AXIS_PX))
                        .text_color(palette.accent)
                        .child(sort_arrow),
                )
            })
            .into_any_element()
    };

    h_flex()
        .w_full()
        .min_w(px(0.0))
        .h(px(30.0))
        .px(px(SPACE_MD))
        .gap(px(SPACE_SM))
        .items_center()
        .bg(palette.surface_sunken)
        .border_b(px(1.0))
        .border_color(palette.hairline)
        .child(
            div()
                .id(ElementId::Name(format!("{prefix}-sort-name").into()))
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .cursor_pointer()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(if sort_by == SortColumn::Name {
                    gpui_kit::FontWeight::BOLD
                } else {
                    gpui_kit::FontWeight::MEDIUM
                })
                .text_color(if sort_by == SortColumn::Name {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .hover(move |s| s.text_color(palette.ink_primary))
                .on_click(on_sort_name)
                .child(header_label(
                    i18n.text("sftp", "col_name"),
                    sort_by == SortColumn::Name,
                )),
        )
        .child(
            div()
                .id(ElementId::Name(format!("{prefix}-sort-modified").into()))
                .w(px(116.0))
                .flex_none()
                .cursor_pointer()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(if sort_by == SortColumn::Modified {
                    gpui_kit::FontWeight::BOLD
                } else {
                    gpui_kit::FontWeight::MEDIUM
                })
                .text_color(if sort_by == SortColumn::Modified {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .hover(move |s| s.text_color(palette.ink_primary))
                .on_click(on_sort_modified)
                .child(header_label(
                    i18n.text("sftp", "col_modified"),
                    sort_by == SortColumn::Modified,
                )),
        )
        .child(
            div()
                .id(ElementId::Name(format!("{prefix}-sort-size").into()))
                .w(px(66.0))
                .flex_none()
                .flex()
                .justify_end()
                .cursor_pointer()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(if sort_by == SortColumn::Size {
                    gpui_kit::FontWeight::BOLD
                } else {
                    gpui_kit::FontWeight::MEDIUM
                })
                .text_color(if sort_by == SortColumn::Size {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .hover(move |s| s.text_color(palette.ink_primary))
                .on_click(on_sort_size)
                .child(header_label(
                    i18n.text("sftp", "col_size"),
                    sort_by == SortColumn::Size,
                )),
        )
        .child(
            div()
                .id(ElementId::Name(format!("{prefix}-sort-kind").into()))
                .w(px(56.0))
                .flex_none()
                .flex()
                .justify_end()
                .cursor_pointer()
                .text_size(px(FONT_LABEL_PX))
                .font_weight(if sort_by == SortColumn::Kind {
                    gpui_kit::FontWeight::BOLD
                } else {
                    gpui_kit::FontWeight::MEDIUM
                })
                .text_color(if sort_by == SortColumn::Kind {
                    palette.ink_primary
                } else {
                    palette.ink_secondary
                })
                .hover(move |s| s.text_color(palette.ink_primary))
                .on_click(on_sort_kind)
                .child(header_label(
                    i18n.text("sftp", "col_kind"),
                    sort_by == SortColumn::Kind,
                )),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_entry_row(
    id: ElementId,
    name: &str,
    kind: &RemoteEntryKind,
    perms: &str,
    symlink_badge: Option<&str>,
    mtime: &str,
    size: &str,
    kind_text: &str,
    is_selected: bool,
    palette: UiPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> Stateful<Div> {
    let is_dir = matches!(kind, RemoteEntryKind::Directory);
    let (icon_name, icon_color) = match kind {
        RemoteEntryKind::Directory => (IconName::Folder, palette.series_secondary),
        RemoteEntryKind::Symlink { .. } => (IconName::Link, palette.warning),
        RemoteEntryKind::File => (IconName::File, palette.ink_secondary),
        RemoteEntryKind::Other => (IconName::File, palette.ink_tertiary),
    };

    let title_line = h_flex()
        .w_full()
        .min_w(px(0.0))
        .items_center()
        .overflow_hidden()
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(px(FONT_BODY_PX - 0.5))
                .line_height(relative(1.3))
                .font_weight(if is_dir {
                    gpui_kit::FontWeight::SEMIBOLD
                } else {
                    gpui_kit::FontWeight::NORMAL
                })
                .text_color(palette.ink_primary)
                .child(name.to_string()),
        );

    let mut name_col = v_flex()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(relative(0.0))
        .min_w(px(0.0))
        .overflow_hidden()
        .gap(px(1.0))
        .child(title_line);

    if !perms.is_empty() || symlink_badge.is_some() {
        let mut meta_line = h_flex()
            .w_full()
            .min_w(px(0.0))
            .gap(px(SPACE_TIGHT))
            .items_center()
            .overflow_hidden();
        if !perms.is_empty() {
            meta_line = meta_line.child(
                div()
                    .flex_none()
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_AXIS_PX))
                    .text_color(palette.ink_tertiary)
                    .child(perms.to_string()),
            );
        }
        if let Some(badge) = symlink_badge {
            meta_line = meta_line.child(
                div()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .max_w_full()
                    .px(px(SPACE_XS))
                    .rounded(px(RADIUS_XS))
                    .bg(palette.accent_fill)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .font_family("JetBrains Mono")
                    .text_size(px(FONT_AXIS_PX))
                    .text_color(palette.accent)
                    .child(badge.to_string()),
            );
        }
        name_col = name_col.child(meta_line);
    }

    h_flex()
        .id(id)
        .w_full()
        .min_w(px(0.0))
        .h(px(SFTP_ROW_HEIGHT_PX))
        .px(px(SPACE_MD))
        .gap(px(SPACE_SM))
        .items_center()
        .border_b(px(1.0))
        .border_color(palette.hairline)
        .when(is_selected, |el| el.bg(palette.row_selected))
        .hover(move |s| {
            if is_selected {
                s
            } else {
                s.bg(palette.row_hover)
            }
        })
        .cursor_pointer()
        .on_click(on_click)
        .child(
            h_flex()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(relative(0.0))
                .min_w(px(0.0))
                .gap(px(8.0))
                .items_center()
                .overflow_hidden()
                .child(ui_icon(icon_name, 16.0, icon_color))
                .child(name_col),
        )
        .child(
            div()
                .w(px(116.0))
                .flex_none()
                .font_family("JetBrains Mono")
                .text_size(px(FONT_CODE_PX - 1.0))
                .text_color(palette.ink_secondary)
                .whitespace_nowrap()
                .child(mtime.to_string()),
        )
        .child(
            div()
                .w(px(66.0))
                .flex_none()
                .flex()
                .justify_end()
                .font_family("JetBrains Mono")
                .text_size(px(FONT_CODE_PX - 1.0))
                .text_color(palette.ink_secondary)
                .whitespace_nowrap()
                .child(size.to_string()),
        )
        .child(
            div()
                .w(px(56.0))
                .flex_none()
                .flex()
                .justify_end()
                .text_size(px(FONT_HELP_PX))
                .text_color(palette.ink_tertiary)
                .whitespace_nowrap()
                .child(kind_text.to_string()),
        )
}

fn validate_upload_leaf(
    current_dir: &RemotePath,
    local: &Path,
) -> DomainResult<(String, RemotePath)> {
    let name = local
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| DomainError::Validation("missing local file name".into()))?;
    let remote = current_dir.join(name)?;
    Ok((name.to_owned(), remote))
}

fn build_upload_request(
    current_dir: &RemotePath,
    local: PathBuf,
    is_dir: bool,
) -> DomainResult<(TransferRequest, String)> {
    let (name, remote) = validate_upload_leaf(current_dir, &local)?;
    let label = format!("↑ {name}");
    Ok((
        TransferRequest::Upload {
            local,
            remote,
            recursive: is_dir,
        },
        label,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_upload_request_maps_files_folders_and_unicode_names() {
        let root = RemotePath::new("/").unwrap();
        let (file_req, file_label) =
            build_upload_request(&root, PathBuf::from("notes.txt"), false).unwrap();
        assert_eq!(file_label, "↑ notes.txt");
        match file_req {
            TransferRequest::Upload {
                remote, recursive, ..
            } => {
                assert_eq!(remote.as_str(), "/notes.txt");
                assert!(!recursive);
            }
            other => panic!("unexpected transfer request: {other:?}"),
        }

        let nested = RemotePath::new("/srv/app").unwrap();
        let (dir_req, dir_label) =
            build_upload_request(&nested, PathBuf::from("báo-cáo"), true).unwrap();
        assert_eq!(dir_label, "↑ báo-cáo");
        match dir_req {
            TransferRequest::Upload {
                remote, recursive, ..
            } => {
                assert_eq!(remote.as_str(), "/srv/app/báo-cáo");
                assert!(recursive);
            }
            other => panic!("unexpected transfer request: {other:?}"),
        }
    }

    #[test]
    fn build_upload_request_rejects_paths_without_leaf_name() {
        let root = RemotePath::new("/").unwrap();
        for invalid in ["", "/", "..", "."] {
            assert!(
                build_upload_request(&root, PathBuf::from(invalid), false).is_err(),
                "expected error for {invalid:?}"
            );
        }
    }

    #[test]
    fn breadcrumb_segments_preserve_up_to_five_and_collapse_middle_beyond_five() {
        let root_segs = build_breadcrumb_segments(&RemotePath::root());
        assert_eq!(
            root_segs,
            vec![BreadcrumbSegment::Folder {
                label: "/".into(),
                path: RemotePath::root(),
                is_current: true,
            }]
        );

        let shallow = build_breadcrumb_segments(&RemotePath::new("/var/log/nginx/sites").unwrap());
        assert_eq!(shallow.len(), 5);
        assert!(!shallow.contains(&BreadcrumbSegment::Ellipsis));
        assert!(matches!(
            shallow.last(),
            Some(BreadcrumbSegment::Folder {
                label,
                is_current: true,
                ..
            }) if label == "sites"
        ));

        let deep = build_breadcrumb_segments(
            &RemotePath::new("/srv/apps/torii/releases/current/config").unwrap(),
        );
        assert_eq!(deep.len(), 5);
        assert_eq!(deep[1], BreadcrumbSegment::Ellipsis);
        assert!(matches!(
            &deep[0],
            BreadcrumbSegment::Folder {
                label,
                is_current: false,
                ..
            } if label == "/"
        ));
        assert!(matches!(
            &deep[2],
            BreadcrumbSegment::Folder { label, .. } if label == "releases"
        ));
        assert!(matches!(
            &deep[4],
            BreadcrumbSegment::Folder {
                label,
                is_current: true,
                ..
            } if label == "config"
        ));

        let rel = build_breadcrumb_segments(&RemotePath::new("logs/app").unwrap());
        assert_eq!(
            rel,
            vec![
                BreadcrumbSegment::Folder {
                    label: ".".into(),
                    path: RemotePath::new(".").unwrap(),
                    is_current: false,
                },
                BreadcrumbSegment::Folder {
                    label: "logs".into(),
                    path: RemotePath::new("logs").unwrap(),
                    is_current: false,
                },
                BreadcrumbSegment::Folder {
                    label: "app".into(),
                    path: RemotePath::new("logs/app").unwrap(),
                    is_current: true,
                },
            ]
        );
    }

    #[test]
    fn posix_permissions_and_timestamps_format_human_readably() {
        assert_eq!(
            format_posix_permissions(&RemoteEntryKind::Directory, Some(0o755)),
            "drwxr-xr-x"
        );
        assert_eq!(
            format_posix_permissions(&RemoteEntryKind::Directory, Some(0o700)),
            "drwx------"
        );
        assert_eq!(
            format_posix_permissions(&RemoteEntryKind::File, Some(0o644)),
            "-rw-r--r--"
        );
        assert_eq!(
            format_posix_permissions(&RemoteEntryKind::Symlink { target: None }, Some(0o777)),
            "lrwxrwxrwx"
        );
        assert_eq!(format_posix_permissions(&RemoteEntryKind::File, None), "");

        assert_eq!(format_unix_timestamp(0), "1970-01-01 00:00");
        assert_eq!(format_unix_timestamp(1_709_164_800), "2024-02-29 00:00");
        assert_eq!(format_unix_timestamp(1_798_818_498), "2027-01-01 15:48");
    }

    #[test]
    fn local_breadcrumb_segments_collapse_deep_paths() {
        let deep = PathBuf::from("/home/nora/projects/torii/apps/desktop");
        let segs = build_local_breadcrumb_segments(&deep);
        assert_eq!(segs.len(), 5);
        assert_eq!(segs[1], LocalBreadcrumbSegment::Ellipsis);
        assert!(matches!(
            segs.last(),
            Some(LocalBreadcrumbSegment::Folder {
                label,
                is_current: true,
                ..
            }) if label == "desktop"
        ));
    }

    #[test]
    fn drag_drop_predicates_accept_only_opposite_pane_or_external_paths() {
        let local_item = SftpDragPayload::Local {
            pane_id: 7,
            path: PathBuf::from("/tmp/sample.txt"),
            name: "sample.txt".into(),
            is_dir: false,
        };
        let remote_item = SftpDragPayload::Remote {
            pane_id: 7,
            entry: RemoteEntry {
                name: "readme.md".into(),
                path: RemotePath::new("/home/nora/readme.md").expect("valid remote path"),
                kind: RemoteEntryKind::File,
                metadata: domain::model::RemoteFileMetadata {
                    size: 128,
                    mtime_secs: None,
                    posix_mode: Some(0o644),
                    is_symlink: false,
                },
            },
        };
        let other_pane_local = SftpDragPayload::Local {
            pane_id: 99,
            path: PathBuf::from("/tmp/other.txt"),
            name: "other.txt".into(),
            is_dir: false,
        };

        assert!(can_drop_on_remote_pane(&local_item, 7));
        assert!(!can_drop_on_local_pane(&local_item, 7));
        assert!(!can_drop_on_remote_pane(&other_pane_local, 7));

        assert!(can_drop_on_local_pane(&remote_item, 7));
        assert!(!can_drop_on_remote_pane(&remote_item, 7));
        assert!(!can_drop_on_local_pane(&remote_item, 99));
    }

    #[test]
    fn hidden_entry_detection_filters_dotfiles_and_windows_system_flags() {
        assert!(is_remote_entry_hidden(".bashrc"));
        assert!(is_remote_entry_hidden(".config"));
        assert!(!is_remote_entry_hidden("Documents"));

        assert!(is_hidden_windows_attributes(WINDOWS_FILE_ATTR_HIDDEN));
        assert!(is_hidden_windows_attributes(WINDOWS_FILE_ATTR_SYSTEM));
        assert!(is_hidden_windows_attributes(
            WINDOWS_FILE_ATTR_HIDDEN | WINDOWS_FILE_ATTR_SYSTEM | 0x20
        ));
        assert!(!is_hidden_windows_attributes(0x20)); // ARCHIVE only

        assert_eq!(format_drive_label(Path::new(r"C:\")), "C:");
        assert_eq!(format_drive_label(Path::new("D:/")), "D:");
    }
}
