//! UI state for the shared SFTP transfer queue.

use std::time::Instant;

use domain::model::TransferId;
use ssh::sftp::TransferEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferPhase {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl TransferPhase {
    pub fn is_live(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Paused)
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

pub struct TransferRow {
    pub id: TransferId,
    pub label: String,
    pub phase: TransferPhase,
    pub bytes: u64,
    pub total: Option<u64>,
    pub files: u64,
    pub symlinks: u64,
    pub error: Option<String>,
    started: Option<Instant>,
    rate: u64,
}

impl TransferRow {
    pub fn bytes_per_second(&self) -> u64 {
        self.rate
    }
}

/// Truncate long transfer filenames in the middle so both prefix and extension remain readable.
pub fn truncate_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 5 {
        return text.to_string();
    }
    let keep = max_chars - 1;
    let tail = keep / 2;
    let head = keep - tail;
    let mut out = String::with_capacity(text.len());
    for c in &chars[..head] {
        out.push(*c);
    }
    out.push('…');
    for c in &chars[chars.len() - tail..] {
        out.push(*c);
    }
    out
}

/// Format raw transfer byte counts cleanly in binary units (`B`, `KiB`, `MiB`, `GiB`).
pub fn format_transfer_bytes(bytes: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut idx = 0usize;
    while value >= 1024.0 && idx < units.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", units[idx])
    }
}

/// Format a transfer failure while always preserving the underlying diagnosis,
/// adding the remote upload-permission hint only for confirmed remote upload permission failures.
pub fn format_transfer_error_text(
    label: &str,
    error: &str,
    upload_permission_hint: &str,
) -> String {
    let is_upload = label.trim_start().starts_with('↑');
    let lower = error.to_ascii_lowercase();
    let is_local_io = lower.contains("local file transfer");
    let is_remote_upload_permission_denied = is_upload
        && !is_local_io
        && (lower.contains("remote directory denied creation of a sibling temporary file")
            || lower.contains("permission denied"));
    if is_remote_upload_permission_denied {
        format!("{upload_permission_hint} ({error})")
    } else {
        error.to_string()
    }
}

#[derive(Default)]
pub struct TransferDrawer {
    pub open: bool,
    pub rows: Vec<TransferRow>,
}

impl TransferDrawer {
    pub fn apply(&mut self, label: String, event: TransferEvent) {
        let id = match &event {
            TransferEvent::Queued { id }
            | TransferEvent::Running { id }
            | TransferEvent::Paused { id }
            | TransferEvent::Completed { id, .. }
            | TransferEvent::Failed { id, .. }
            | TransferEvent::Cancelled { id } => *id,
            TransferEvent::Progress(progress) => progress.id,
        };
        if !self.rows.iter().any(|row| row.id == id) {
            self.rows.push(TransferRow {
                id,
                label,
                phase: TransferPhase::Queued,
                bytes: 0,
                total: None,
                files: 0,
                symlinks: 0,
                error: None,
                started: None,
                rate: 0,
            });
            self.open = true;
        }
        let Some(row) = self.rows.iter_mut().find(|row| row.id == id) else {
            return;
        };
        match event {
            TransferEvent::Queued { .. } => row.phase = TransferPhase::Queued,
            TransferEvent::Running { .. } => {
                row.phase = TransferPhase::Running;
                row.started.get_or_insert_with(Instant::now);
            }
            TransferEvent::Paused { .. } => row.phase = TransferPhase::Paused,
            TransferEvent::Progress(progress) => {
                row.bytes = progress.bytes_transferred;
                row.total = progress.total_bytes;
                row.files = progress.files_completed;
                row.symlinks = progress.symlinks_skipped;
                if let Some(start) = row.started {
                    row.rate = (row.bytes as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64;
                }
            }
            TransferEvent::Completed { summary, .. } => {
                row.phase = TransferPhase::Completed;
                row.bytes = summary.bytes_transferred;
                row.files = summary.files_completed;
                row.symlinks = summary.symlinks_skipped;
            }
            TransferEvent::Failed { error, .. } => {
                row.phase = TransferPhase::Failed;
                row.error = Some(error.to_string());
            }
            TransferEvent::Cancelled { .. } => row.phase = TransferPhase::Cancelled,
        }
    }

    /// Remove completed, failed, and cancelled transfer rows while retaining live transfers.
    pub fn clear_finished(&mut self) {
        self.rows.retain(|row| row.phase.is_live());
        if self.rows.is_empty() {
            self.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_truncation_preserves_prefix_extension_and_unicode_boundaries() {
        assert_eq!(truncate_middle("short.txt", 20), "short.txt");
        let truncated = truncate_middle("production-database-snapshot-2026-12-29.tar.zst", 24);
        assert_eq!(truncated.chars().count(), 24);
        assert!(truncated.contains('…'));
        assert!(truncated.starts_with("production"));
        assert!(truncated.ends_with(".tar.zst"));

        let unicode = truncate_middle("báo-cáo-tài-chính-quý-4-năm-2026.xlsx", 18);
        assert_eq!(unicode.chars().count(), 18);
        assert!(unicode.ends_with(".xlsx"));

        assert_eq!(format_transfer_bytes(512), "512 B");
        assert_eq!(format_transfer_bytes(1536), "1.5 KiB");
        assert_eq!(format_transfer_bytes(2 * 1024 * 1024), "2.0 MiB");
    }

    #[test]
    fn clear_finished_removes_settled_rows_and_closes_drawer_when_empty() {
        let mut drawer = TransferDrawer::default();
        let active_id = TransferId::generate();
        let done_id = TransferId::generate();
        drawer.apply(
            "upload.bin".into(),
            TransferEvent::Running { id: active_id },
        );
        drawer.apply("notes.txt".into(), TransferEvent::Running { id: done_id });
        drawer.apply("notes.txt".into(), TransferEvent::Cancelled { id: done_id });
        assert!(drawer.open);
        assert_eq!(drawer.rows.len(), 2);

        drawer.clear_finished();
        assert!(drawer.open);
        assert_eq!(drawer.rows.len(), 1);
        assert_eq!(drawer.rows[0].id, active_id);

        drawer.apply(
            "upload.bin".into(),
            TransferEvent::Cancelled { id: active_id },
        );
        drawer.clear_finished();
        assert!(!drawer.open);
        assert!(drawer.rows.is_empty());
    }

    #[test]
    fn transfer_error_preserves_diagnosis_and_scopes_permission_hint_to_remote_uploads() {
        let hint = "Upload denied: no write permission in this remote directory.";

        // Confirmed remote upload permission failures keep the original error alongside the hint.
        let sibling_denied = "atomic write unavailable: remote directory denied creation of a sibling temporary file";
        let formatted_sibling = format_transfer_error_text("↑ app.conf", sibling_denied, hint);
        assert!(formatted_sibling.contains(hint));
        assert!(formatted_sibling.contains(sibling_denied));

        let sftp_denied = "SFTP protocol error: Permission denied";
        let formatted_sftp = format_transfer_error_text("↑ app.conf", sftp_denied, hint);
        assert!(formatted_sftp.contains(hint));
        assert!(formatted_sftp.contains(sftp_denied));

        // Non-permission AtomicWriteUnavailable reasons must not be mislabeled as permission errors.
        let no_posix_rename = "atomic write unavailable: server lacks posix-rename@openssh.com";
        assert_eq!(
            format_transfer_error_text("↑ app.conf", no_posix_rename, hint),
            no_posix_rename
        );

        let symlink_dest =
            "atomic write unavailable: destination is a symbolic link or non-regular file";
        assert_eq!(
            format_transfer_error_text("↑ app.conf", symlink_dest, hint),
            symlink_dest
        );

        // Local download/upload filesystem permission errors must keep their original message.
        let local_denied = "local file transfer: Permission denied (os error 13)";
        assert_eq!(
            format_transfer_error_text("↓ backup.tar", local_denied, hint),
            local_denied
        );
        assert_eq!(
            format_transfer_error_text("↑ local.txt", local_denied, hint),
            local_denied
        );
    }
}
