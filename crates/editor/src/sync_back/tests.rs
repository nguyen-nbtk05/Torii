use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use domain::model::{RemoteEntry, TransferSummary};
use domain::traits::{BoxFuture, TransferObserver};

use crate::DEFAULT_MAX_OPEN_BYTES;

use super::*;

struct Cancellation(bool);

impl CancellationSignal for Cancellation {
    fn is_cancelled(&self) -> bool {
        self.0
    }
    fn cancelled(&self) -> BoxFuture<'_, ()> {
        if self.0 {
            Box::pin(async {})
        } else {
            Box::pin(std::future::pending())
        }
    }
}

const CANCEL: Cancellation = Cancellation(false);

#[derive(Clone)]
struct FileRecord {
    bytes: Vec<u8>,
    mtime: u64,
    mode: u32,
    symlink: bool,
}

#[derive(Default)]
struct FakeState {
    files: BTreeMap<RemotePath, FileRecord>,
    deny_atomic: bool,
    corrupt_write: bool,
    atomic_writes: usize,
    in_place_writes: usize,
    reads: Vec<Option<u64>>,
    ignore_limit: bool,
}

#[derive(Default)]
struct FakeStore(Mutex<FakeState>);

impl FakeStore {
    fn create(&self, path: &RemotePath, bytes: &[u8], mtime: u64, symlink: bool) {
        self.0.lock().unwrap().files.insert(
            path.clone(),
            FileRecord {
                bytes: bytes.to_vec(),
                mtime,
                mode: 0o100640,
                symlink,
            },
        );
    }

    fn current(&self, path: &RemotePath) -> FileRecord {
        self.0.lock().unwrap().files[path].clone()
    }

    fn metadata(&self, path: &RemotePath, follow_link: bool) -> DomainResult<RemoteFileMetadata> {
        let state = self.0.lock().unwrap();
        let file = state
            .files
            .get(path)
            .ok_or_else(|| DomainError::NotFound(path.to_string()))?;
        let is_symlink = !follow_link && file.symlink;
        Ok(RemoteFileMetadata {
            size: if is_symlink {
                4
            } else {
                file.bytes.len() as u64
            },
            mtime_secs: Some(file.mtime),
            posix_mode: Some(if is_symlink { 0o120777 } else { file.mode }),
            is_symlink,
        })
    }

    fn write(
        &self,
        path: &RemotePath,
        bytes: &[u8],
        posix_mode: Option<u32>,
        atomic: bool,
    ) -> DomainResult<()> {
        let mut state = self.0.lock().unwrap();
        if atomic && state.deny_atomic {
            return Err(DomainError::AtomicWriteUnavailable {
                reason: "parent directory is read-only".into(),
            });
        }
        if atomic {
            state.atomic_writes += 1;
        } else {
            state.in_place_writes += 1;
        }
        let corrupt = state.corrupt_write;
        let file = state.files.entry(path.clone()).or_insert(FileRecord {
            bytes: Vec::new(),
            mtime: 0,
            mode: 0o100600,
            symlink: false,
        });
        file.bytes = if corrupt {
            b"corrupted".to_vec()
        } else {
            bytes.to_vec()
        };
        file.mtime += 1;
        if let Some(mode) = posix_mode {
            file.mode = mode;
        }
        Ok(())
    }
}

fn unsupported<'a, T: Send + 'a>() -> BoxFuture<'a, DomainResult<T>> {
    Box::pin(async { Err(DomainError::Validation("not an editor operation".into())) })
}

impl RemoteFileStore for FakeStore {
    fn list_dir<'a>(
        &'a self,
        _: &'a RemotePath,
        _: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<RemoteEntry>>> {
        unsupported()
    }

    fn lstat<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<RemoteFileMetadata>> {
        Box::pin(async move {
            cancel.check()?;
            self.metadata(path, false)
        })
    }

    fn stat<'a>(
        &'a self,
        path: &'a RemotePath,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<RemoteFileMetadata>> {
        Box::pin(async move {
            cancel.check()?;
            self.metadata(path, true)
        })
    }

    fn read_file_bytes<'a>(
        &'a self,
        path: &'a RemotePath,
        max_bytes: Option<u64>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<u8>>> {
        Box::pin(async move {
            cancel.check()?;
            let mut state = self.0.lock().unwrap();
            state.reads.push(max_bytes);
            let file = state
                .files
                .get(path)
                .ok_or_else(|| DomainError::NotFound(path.to_string()))?;
            if !state.ignore_limit {
                validate_file_size(file.bytes.len() as u64, max_bytes)?;
            }
            Ok(file.bytes.clone())
        })
    }

    fn write_file_atomic<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        posix_mode: Option<u32>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            cancel.check()?;
            self.write(path, contents, posix_mode, true)
        })
    }

    fn write_file_create_new<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        posix_mode: Option<u32>,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            cancel.check()?;
            if self.0.lock().unwrap().files.contains_key(path) {
                return Err(DomainError::Conflict(format!(
                    "remote destination '{path}' already exists"
                )));
            }
            self.write(path, contents, posix_mode, true)
        })
    }

    fn write_file_in_place<'a>(
        &'a self,
        path: &'a RemotePath,
        contents: &'a [u8],
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            cancel.check()?;
            self.write(path, contents, None, false)
        })
    }

    fn download_file<'a>(
        &'a self,
        _: &'a RemotePath,
        _: &'a Path,
        _: &'a dyn TransferObserver,
        _: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>> {
        unsupported()
    }
    fn upload_file<'a>(
        &'a self,
        _: &'a Path,
        _: &'a RemotePath,
        _: &'a dyn TransferObserver,
        _: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>> {
        unsupported()
    }
    fn mkdir<'a>(
        &'a self,
        _: &'a RemotePath,
        _: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        unsupported()
    }
    fn rename<'a>(
        &'a self,
        _: &'a RemotePath,
        _: &'a RemotePath,
        _: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        unsupported()
    }
    fn remove_file<'a>(
        &'a self,
        _: &'a RemotePath,
        _: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        unsupported()
    }
    fn remove_dir_recursive<'a>(
        &'a self,
        _: &'a RemotePath,
        _: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<TransferSummary>> {
        unsupported()
    }
}

async fn open_fixture(symlink: bool) -> (FakeStore, RemoteDocumentSession) {
    let store = FakeStore::default();
    let path = RemotePath::new("/conf/settings.toml").unwrap();
    store.create(&path, b"old\r\n", 10, symlink);
    let session = RemoteDocumentSession::open(&store, path, Some(DEFAULT_MAX_OPEN_BYTES), &CANCEL)
        .await
        .unwrap();
    (store, session)
}

#[tokio::test]
async fn verified_save_preserves_line_endings_mode_and_refreshes_baseline() {
    let (store, mut session) = open_fixture(false).await;
    assert_eq!(session.language(), "toml");
    assert_eq!(session.buffer().text(), "old\n");
    let initial_generation = session.buffer().generation();
    session
        .save(
            &store,
            "new\n",
            ConflictPolicy::Check,
            WriteMode::AtomicDefault,
            &CANCEL,
        )
        .await
        .unwrap();
    assert_eq!(store.current(session.path()).bytes, b"new\r\n");
    assert_eq!(store.current(session.path()).mode, 0o100640);
    assert_eq!(session.baseline().mtime_secs, Some(11));
    assert_eq!(session.baseline().size, 5);
    assert_eq!(session.baseline().sha256, digest(b"new\r\n"));
    assert!(!session.buffer().is_dirty());
    assert!(session.buffer().saved_generation() > initial_generation);
    assert_eq!(store.0.lock().unwrap().atomic_writes, 1);
}

#[tokio::test]
async fn detects_conflict_with_changed_or_same_second_mtime_and_forces_explicitly() {
    for mtime in [10, 20] {
        let (store, mut session) = open_fixture(false).await;
        store.create(session.path(), b"alt\r\n", mtime, false);
        let error = session
            .save(
                &store,
                "new\n",
                ConflictPolicy::Check,
                WriteMode::AtomicDefault,
                &CANCEL,
            )
            .await
            .unwrap_err();
        assert_eq!(
            error,
            DomainError::RemoteConflict {
                expected_sha256: digest(b"old\r\n"),
                actual_sha256: digest(b"alt\r\n")
            }
        );
        assert!(session.buffer().is_dirty());
        assert_eq!(store.0.lock().unwrap().atomic_writes, 0);
        session
            .save(
                &store,
                "new\n",
                ConflictPolicy::ForceOverwrite,
                WriteMode::AtomicDefault,
                &CANCEL,
            )
            .await
            .unwrap();
        assert_eq!(store.current(session.path()).bytes, b"new\r\n");
    }
}

#[tokio::test]
async fn changed_metadata_with_equal_content_is_not_a_conflict() {
    let (store, mut session) = open_fixture(false).await;
    store.create(session.path(), b"old\r\n", 50, false);
    session
        .save(
            &store,
            "new\n",
            ConflictPolicy::Check,
            WriteMode::AtomicDefault,
            &CANCEL,
        )
        .await
        .unwrap();
    assert_eq!(session.baseline().mtime_secs, Some(51));
}

#[tokio::test]
async fn symlink_and_read_only_parent_require_confirmed_in_place_write() {
    for symlink in [true, false] {
        let (store, mut session) = open_fixture(symlink).await;
        store.0.lock().unwrap().deny_atomic = !symlink;
        let error = session
            .save(
                &store,
                "new\n",
                ConflictPolicy::Check,
                WriteMode::AtomicDefault,
                &CANCEL,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, DomainError::AtomicWriteUnavailable { .. }));
        assert!(session.buffer().is_dirty());
        assert_eq!(store.0.lock().unwrap().in_place_writes, 0);
        session
            .save(
                &store,
                "new\n",
                ConflictPolicy::Check,
                WriteMode::InPlaceConfirmed,
                &CANCEL,
            )
            .await
            .unwrap();
        assert_eq!(store.current(session.path()).bytes, b"new\r\n");
        assert_eq!(store.current(session.path()).symlink, symlink);
        assert_eq!(store.0.lock().unwrap().in_place_writes, 1);
        assert!(!session.buffer().is_dirty());
    }
}

#[tokio::test]
async fn reload_and_save_as_switch_baselines_only_after_success() {
    let (store, mut session) = open_fixture(false).await;
    let previous = session.path().clone();
    session.buffer_mut().set_text("unsaved").unwrap();
    let prior_generation = session.buffer().generation();
    store.create(&previous, b"remote\r\n", 30, false);
    session.reload(&store, &CANCEL).await.unwrap();
    assert_eq!(session.buffer().text(), "remote\n");
    assert!(!session.buffer().is_dirty());
    assert!(session.buffer().generation() > prior_generation);
    let destination = RemotePath::new("/conf/test.json").unwrap();
    session
        .save_as(&store, destination.clone(), "{}\n", &CANCEL)
        .await
        .unwrap();
    assert_eq!(session.path(), &destination);
    assert_eq!(session.language(), "json");
    assert_eq!(store.current(&previous).bytes, b"remote\r\n");
    assert_eq!(store.current(&destination).bytes, b"{}\r\n");
    assert!(!session.buffer().is_dirty());
    assert!(matches!(
        session
            .save_as(&store, previous.clone(), "bad", &CANCEL)
            .await,
        Err(DomainError::Conflict(_))
    ));
    assert_eq!(session.path(), &destination);
    assert_eq!(store.current(&previous).bytes, b"remote\r\n");
}

#[tokio::test]
async fn oversized_symlink_checks_target_and_read_limit_with_override() {
    let store = FakeStore::default();
    let path = RemotePath::new("/link").unwrap();
    let oversized = vec![b'x'; DEFAULT_MAX_OPEN_BYTES as usize + 1];
    store.create(&path, &oversized, 10, true);
    assert!(matches!(
        RemoteDocumentSession::open(&store, path.clone(), Some(DEFAULT_MAX_OPEN_BYTES), &CANCEL)
            .await,
        Err(DomainError::RemoteFileTooLarge { .. })
    ));
    assert!(store.0.lock().unwrap().reads.is_empty());
    assert!(
        RemoteDocumentSession::open(&store, path, None, &CANCEL)
            .await
            .is_ok()
    );
    assert_eq!(store.0.lock().unwrap().reads, [None]);
    let (store, session) = open_fixture(false).await;
    assert_eq!(
        store.0.lock().unwrap().reads,
        [Some(DEFAULT_MAX_OPEN_BYTES)]
    );
    assert_eq!(session.baseline().size, 5);
}

#[tokio::test]
async fn failed_verification_and_cancellation_leave_dirty_buffer_and_old_baseline() {
    let (store, mut session) = open_fixture(false).await;
    let previous = session.baseline().clone();
    store.0.lock().unwrap().corrupt_write = true;
    assert!(matches!(
        session
            .save(
                &store,
                "new\n",
                ConflictPolicy::Check,
                WriteMode::AtomicDefault,
                &CANCEL
            )
            .await,
        Err(DomainError::RemoteConflict { .. })
    ));
    assert!(session.buffer().is_dirty());
    assert_eq!(session.baseline(), &previous);
    assert_eq!(
        session
            .save(
                &store,
                "other",
                ConflictPolicy::ForceOverwrite,
                WriteMode::AtomicDefault,
                &Cancellation(true)
            )
            .await,
        Err(DomainError::Cancelled)
    );
    assert_eq!(session.buffer().text(), "other");
    assert_eq!(store.0.lock().unwrap().atomic_writes, 1);
}

#[tokio::test]
async fn save_as_uses_create_only_and_oversized_remote_surfaces_conflict() {
    let (store, mut session) = open_fixture(false).await;
    let dest = RemotePath::new("/tmp/concurrent.txt").unwrap();
    store.create(&dest, b"existing", 2, false);
    assert!(matches!(
        session.save_as(&store, dest.clone(), "mine", &CANCEL).await,
        Err(DomainError::Conflict(_))
    ));
    assert_eq!(store.current(&dest).bytes, b"existing");

    let oversized = vec![b'z'; DEFAULT_MAX_OPEN_BYTES as usize + 1];
    store.create(session.path(), &oversized, 99, false);
    assert!(matches!(
        session
            .save(
                &store,
                "local-edit",
                ConflictPolicy::Check,
                WriteMode::AtomicDefault,
                &CANCEL
            )
            .await,
        Err(DomainError::RemoteConflict { .. })
    ));
    assert!(session.buffer().is_dirty());
}
