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
}
