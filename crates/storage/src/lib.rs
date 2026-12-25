//! Local SQLite persistence, OS keyring secret storage, repositories,
//! and encrypted backup/restore.

use domain as _;

pub mod backup;
pub mod db;
pub mod keyring;
pub mod repositories;
