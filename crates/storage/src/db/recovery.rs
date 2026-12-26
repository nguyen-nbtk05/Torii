//! SQLite startup integrity verification and corruption quarantine recovery.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use domain::{DomainError, DomainResult};
use rusqlite::{Connection, Error as SqliteError, ErrorCode, OpenFlags};

use crate::db::migrations::run_migrations;

const SQLITE_MAGIC_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// Notice returned when a corrupt SQLite file was quarantined on startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseRecoveryNotice {
    pub quarantine_path: PathBuf,
    pub sidecar_paths: Vec<PathBuf>,
}

/// Apply required runtime PRAGMAs to every opened SQLite connection.
pub fn configure_connection(connection: &Connection, enable_wal: bool) -> rusqlite::Result<()> {
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.pragma_update(None, "busy_timeout", 5000)?;
    if enable_wal {
        let _: String = connection.query_row("PRAGMA journal_mode = WAL;", [], |row| row.get(0))?;
    }
    Ok(())
}

enum OpenCheckError {
    Corrupted(String),
    Fatal(String),
}

fn classify_sqlite_error(err: SqliteError) -> OpenCheckError {
    match &err {
        SqliteError::SqliteFailure(ffi, _)
            if matches!(
                ffi.code,
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
            ) =>
        {
            OpenCheckError::Corrupted(err.to_string())
        }
        _ => OpenCheckError::Fatal(err.to_string()),
    }
}

/// Open, configure, integrity-check, and migrate a file-backed SQLite database.
///
/// Only quarantines an existing database when actual corruption is confirmed
/// (truncated or invalid SQLite header magic, `SQLITE_CORRUPT`/`SQLITE_NOTADB`,
/// or `PRAGMA quick_check` reporting errors). Lock, permission, and I/O errors
/// are returned directly without moving user files.
pub fn open_and_verify(path: &Path) -> DomainResult<(Connection, Option<DatabaseRecoveryNotice>)> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            DomainError::Storage(format!(
                "failed to create database directory '{}': {err}",
                parent.display()
            ))
        })?;
    }

    let existed = path.exists();
    match try_open_checked(path) {
        Ok(mut connection) => {
            run_migrations(&mut connection)?;
            Ok((connection, None))
        }
        Err(OpenCheckError::Corrupted(err)) if existed => {
            let notice = quarantine_artifacts(path, &err)?;
            let mut connection = open_fresh_file(path)?;
            run_migrations(&mut connection)?;
            Ok((connection, Some(notice)))
        }
        Err(OpenCheckError::Corrupted(err)) | Err(OpenCheckError::Fatal(err)) => {
            Err(DomainError::Storage(format!(
                "failed to open database '{}': {err}",
                path.display()
            )))
        }
    }
}

fn try_open_checked(path: &Path) -> Result<Connection, OpenCheckError> {
    if path.exists() {
        let metadata = fs::metadata(path).map_err(|err| OpenCheckError::Fatal(err.to_string()))?;
        if !metadata.is_file() {
            return Err(OpenCheckError::Fatal(
                "database path is not a regular file".into(),
            ));
        }
        if metadata.len() > 0 {
            if metadata.len() < 16 {
                return Err(OpenCheckError::Corrupted(
                    "database file is truncated below SQLite header size".into(),
                ));
            }
            let mut header = [0u8; 16];
            let mut file =
                File::open(path).map_err(|err| OpenCheckError::Fatal(err.to_string()))?;
            file.read_exact(&mut header)
                .map_err(|err| OpenCheckError::Fatal(err.to_string()))?;
            if &header != SQLITE_MAGIC_HEADER {
                return Err(OpenCheckError::Corrupted(
                    "database file does not start with SQLite magic header".into(),
                ));
            }
            drop(file);
        }
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_URI;
    let connection = Connection::open_with_flags(path, flags).map_err(classify_sqlite_error)?;
    configure_connection(&connection, true).map_err(classify_sqlite_error)?;

    let mut statement = connection
        .prepare("PRAGMA quick_check;")
        .map_err(classify_sqlite_error)?;
    let results: Vec<String> = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(classify_sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(classify_sqlite_error)?;
    drop(statement);

    if results.len() == 1 && results[0].eq_ignore_ascii_case("ok") {
        Ok(connection)
    } else {
        Err(OpenCheckError::Corrupted(format!(
            "PRAGMA quick_check reported: {}",
            results.join("; ")
        )))
    }
}

fn open_fresh_file(path: &Path) -> DomainResult<Connection> {
    let connection = Connection::open(path).map_err(|err| {
        DomainError::Storage(format!(
            "failed to initialize fresh database '{}': {err}",
            path.display()
        ))
    })?;
    configure_connection(&connection, true).map_err(|err| {
        DomainError::Storage(format!(
            "failed to configure fresh database '{}': {err}",
            path.display()
        ))
    })?;
    Ok(connection)
}

fn quarantine_artifacts(path: &Path, reason: &str) -> DomainResult<DatabaseRecoveryNotice> {
    let timestamp = format_utc_timestamp(SystemTime::now());
    let file_name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| OsString::from("torii.db"));
    let parent = path.parent().unwrap_or_else(|| Path::new("."));

    let mut base_name = file_name.clone();
    base_name.push(format!(".corrupt.{timestamp}"));
    let mut quarantine_path = parent.join(&base_name);
    let mut collision_suffix = 1u32;
    while quarantine_path.exists() {
        let mut unique_name = file_name.clone();
        unique_name.push(format!(".corrupt.{timestamp}.{collision_suffix}"));
        quarantine_path = parent.join(unique_name);
        collision_suffix = collision_suffix.saturating_add(1);
    }

    fs::rename(path, &quarantine_path).map_err(|err| {
        DomainError::Storage(format!(
            "failed to quarantine corrupted database '{}' ({reason}): {err}",
            path.display()
        ))
    })?;

    let mut sidecar_paths = Vec::new();
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar_source_name = path.as_os_str().to_os_string();
        sidecar_source_name.push(suffix);
        let sidecar_source = PathBuf::from(sidecar_source_name);
        if sidecar_source.exists() {
            let mut sidecar_dest_name = quarantine_path.as_os_str().to_os_string();
            sidecar_dest_name.push(suffix);
            let sidecar_dest = PathBuf::from(sidecar_dest_name);
            fs::rename(&sidecar_source, &sidecar_dest).map_err(|err| {
                DomainError::Storage(format!(
                    "failed to quarantine sidecar '{}' ({reason}): {err}",
                    sidecar_source.display()
                ))
            })?;
            sidecar_paths.push(sidecar_dest);
        }
    }

    Ok(DatabaseRecoveryNotice {
        quarantine_path,
        sidecar_paths,
    })
}

/// Format a `SystemTime` as a compact filesystem-safe UTC timestamp (`YYYYMMDDTHHMMSS.mmmZ`).
pub fn format_utc_timestamp(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = duration.as_secs() as i64;
    let millis = duration.subsec_millis();
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}.{millis:03}Z")
}

/// Convert days since Unix epoch (1970-01-01) into Gregorian `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    if month <= 2 {
        year += 1;
    }
    (year, month as u32, day as u32)
}
