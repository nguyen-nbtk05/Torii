//! Git CLI sync backend (`GIT_TERMINAL_PROMPT=0`, zero libgit2, never force-pushes).

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use domain::model::sync::validate_git_remote;
use domain::model::{PutPrecondition, SyncObject, SyncObjectMeta};
use domain::traits::{BoxFuture, CancellationSignal, SyncBackend};
use domain::{DomainError, DomainResult, SecretString};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::Mutex;
use zeroize::Zeroizing;

use super::{is_loopback_http_url, run_cancellable, validate_remote_key};
use crate::crypto::VAULT_META_KEY;

const MAX_GIT_SYNC_OBJECT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_GIT_PIPE_BYTES: u64 = 16 * 1024 * 1024;
/// Upper bound for one git child process; on expiry the child is terminated and
/// the sync cycle fails with SyncBackend so its locks can be released.
const GIT_PROCESS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// Grace period between the graceful stop request and the hard kill on cancel/timeout.
#[cfg(unix)]
const GIT_TERMINATE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);
/// Age after which a leftover `.git/*.lock` file is considered stale and removable.
const GIT_STALE_LOCK_AGE: std::time::Duration = std::time::Duration::from_secs(60);

/// Configuration for the Git CLI sync backend.
pub struct GitBackendConfig {
    pub remote_url: String,
    pub branch: String,
    pub local_directory: PathBuf,
    pub credential: Option<SecretString>,
}

#[derive(Default)]
struct GitWorkingState {
    tree_synced: bool,
    dirty_batch: bool,
    unpublished_commit: bool,
}

/// Sync backend backed by the system `git` binary operating inside `<data_dir>/sync-git/`.
pub struct GitBackend {
    remote_url: String,
    branch: String,
    local_directory: PathBuf,
    auth_header: Option<(String, SecretString)>,
    state: Mutex<GitWorkingState>,
}

impl GitBackend {
    /// Construct and validate a Git CLI sync backend instance.
    pub fn new(config: GitBackendConfig) -> DomainResult<Self> {
        let trimmed_url = config.remote_url.trim();
        validate_git_remote(trimmed_url, &config.branch)?;
        if config.local_directory.as_os_str().is_empty() {
            return Err(DomainError::Validation(
                "Git local sync directory must not be empty".into(),
            ));
        }
        let auth_header = if let Some(credential) = config.credential {
            let parsed = url::Url::parse(trimmed_url).map_err(|_| {
                DomainError::Validation("Git HTTP credentials require an HTTP(S) remote URL".into())
            })?;
            if !matches!(parsed.scheme(), "http" | "https")
                || parsed.host_str().is_none()
                || (parsed.scheme() == "http" && !is_loopback_http_url(&parsed))
            {
                return Err(DomainError::Validation(
                    "Git credentials require HTTPS (HTTP is allowed on loopback only)".into(),
                ));
            }
            let value = credential.expose_secret();
            let plain = Zeroizing::new(if value.contains(':') {
                value.to_string()
            } else {
                format!("x-access-token:{value}")
            });
            let encoded = Zeroizing::new(STANDARD.encode(plain.as_bytes()));
            let header = SecretString::new(format!("Authorization: Basic {}", encoded.as_str()));
            Some((parsed.origin().ascii_serialization(), header))
        } else {
            None
        };

        Ok(Self {
            remote_url: trimmed_url.to_string(),
            branch: config.branch.trim().to_string(),
            local_directory: config.local_directory,
            auth_header,
            state: Mutex::new(GitWorkingState::default()),
        })
    }

    async fn run_git(
        &self,
        cwd: &Path,
        args: &[&str],
        with_auth: bool,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<(i32, String, String)> {
        cancel.check()?;
        let mut cmd = Command::new("git");
        cmd.args([
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "core.symlinks=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.excludesFile=",
            "-c",
            "core.quotepath=false",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "http.followRedirects=false",
        ])
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if upper.starts_with("GIT_TRACE")
                || matches!(
                    upper.as_str(),
                    "GIT_CURL_VERBOSE"
                        | "GIT_CONFIG_COUNT"
                        | "GIT_CONFIG_PARAMETERS"
                        | "GIT_DIR"
                        | "GIT_WORK_TREE"
                        | "GIT_COMMON_DIR"
                        | "GIT_INDEX_FILE"
                )
            {
                cmd.env_remove(name);
            }
        }
        if with_auth && let Some((origin, header)) = &self.auth_header {
            cmd.env("GIT_CONFIG_COUNT", "4")
                .env("GIT_CONFIG_KEY_0", "credential.helper")
                .env("GIT_CONFIG_VALUE_0", "")
                .env("GIT_CONFIG_KEY_1", format!("http.{origin}/.extraHeader"))
                .env("GIT_CONFIG_VALUE_1", header.expose_secret())
                .env(
                    "GIT_CONFIG_KEY_2",
                    format!("http.{origin}/.followRedirects"),
                )
                .env("GIT_CONFIG_VALUE_2", "false")
                .env("GIT_CONFIG_KEY_3", format!("credential.{origin}/.helper"))
                .env("GIT_CONFIG_VALUE_3", "");
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| DomainError::SyncBackend(format!("failed to execute git CLI: {err}")))?;

        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| DomainError::SyncBackend("git stdout pipe missing".into()))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| DomainError::SyncBackend("git stderr pipe missing".into()))?;
        let wait_fut = async {
            tokio::try_join!(
                child.wait(),
                read_git_pipe(stdout_pipe),
                read_git_pipe(stderr_pipe)
            )
        };
        let (status, out_bytes, err_bytes) = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                terminate_git_child(&mut child).await;
                return Err(DomainError::Cancelled);
            }
            _ = tokio::time::sleep(GIT_PROCESS_TIMEOUT) => {
                terminate_git_child(&mut child).await;
                return Err(DomainError::SyncBackend(format!(
                    "git command timed out after {}s",
                    GIT_PROCESS_TIMEOUT.as_secs()
                )));
            }
            result = wait_fut => result.map_err(|err| DomainError::SyncBackend(format!("git process or pipe failed: {err}")))?,
        };
        let code = status.code().unwrap_or(-1);
        let stdout = String::from_utf8(out_bytes)
            .map_err(|_| DomainError::SyncBackend("git stdout is not UTF-8".into()))?;
        let err_bytes = Zeroizing::new(err_bytes);
        let raw_stderr = Zeroizing::new(String::from_utf8_lossy(&err_bytes).into_owned());
        let mut stderr = raw_stderr
            .lines()
            .filter(|line| !line.to_ascii_lowercase().contains("authorization:"))
            .collect::<Vec<_>>()
            .join("\n");
        if let Some((_, header)) = &self.auth_header
            && let Some(encoded) = header.expose_secret().strip_prefix("Authorization: Basic ")
        {
            stderr = stderr.replace(encoded, "[redacted]");
        }
        Ok((code, stdout, stderr))
    }

    async fn run_git_checked(
        &self,
        cwd: &Path,
        args: &[&str],
        with_auth: bool,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<String> {
        let (code, stdout, stderr) = self.run_git(cwd, args, with_auth, cancel).await?;
        if code != 0 {
            return Err(DomainError::SyncBackend(format!(
                "git {} exited with code {code}: {}",
                args.first().copied().unwrap_or("command"),
                stderr.trim()
            )));
        }
        Ok(stdout)
    }

    async fn ensure_repo_initialized(&self, cancel: &dyn CancellationSignal) -> DomainResult<()> {
        tokio::fs::create_dir_all(&self.local_directory)
            .await
            .map_err(|err| {
                DomainError::SyncBackend(format!(
                    "failed to create Git sync directory '{}': {err}",
                    self.local_directory.display()
                ))
            })?;

        let git_dir = self.local_directory.join(".git");
        let root_meta = tokio::fs::symlink_metadata(&self.local_directory)
            .await
            .map_err(|err| {
                DomainError::SyncBackend(format!("inspect Git sync directory: {err}"))
            })?;
        if !root_meta.is_dir() || root_meta.file_type().is_symlink() {
            return Err(DomainError::Validation(
                "Git sync directory must be a real directory".into(),
            ));
        }
        let initialized = match tokio::fs::symlink_metadata(&git_dir).await {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => true,
            Ok(_) => {
                return Err(DomainError::Validation(
                    "Git sync repository must have a real .git directory".into(),
                ));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => false,
            Err(err) => {
                return Err(DomainError::SyncBackend(format!(
                    "inspect Git directory: {err}"
                )));
            }
        };
        if !initialized {
            let mut entries = tokio::fs::read_dir(&self.local_directory)
                .await
                .map_err(|err| {
                    DomainError::SyncBackend(format!("inspect new Git sync directory: {err}"))
                })?;
            if entries
                .next_entry()
                .await
                .map_err(|err| {
                    DomainError::SyncBackend(format!("inspect new Git sync directory: {err}"))
                })?
                .is_some()
            {
                return Err(DomainError::Validation(
                    "new Git sync directory must be empty".into(),
                ));
            }
            self.run_git_checked(&self.local_directory, &["init"], false, cancel)
                .await?;
            let head_ref = format!("refs/heads/{}", self.branch);
            self.run_git_checked(
                &self.local_directory,
                &["symbolic-ref", "HEAD", &head_ref],
                false,
                cancel,
            )
            .await?;
            self.run_git_checked(
                &self.local_directory,
                &["remote", "add", "origin", &self.remote_url],
                false,
                cancel,
            )
            .await?;
        } else {
            self.verify_sync_repository(cancel).await?;
            // Ownership verified; clear long-stale locks before any config write
            // below (set-url/add/sync.workspace) so a leftover config.lock from a
            // killed predecessor cannot block every cycle forever. Every caller
            // holds the state mutex, so no in-process operation uses the repo now.
            remove_stale_git_lock_files(&self.local_directory, std::time::SystemTime::now());
            let (code, _, _) = self
                .run_git(
                    &self.local_directory,
                    &["remote", "set-url", "origin", &self.remote_url],
                    false,
                    cancel,
                )
                .await?;
            if code != 0 {
                self.run_git_checked(
                    &self.local_directory,
                    &["remote", "add", "origin", &self.remote_url],
                    false,
                    cancel,
                )
                .await?;
            }
        }
        self.ensure_git_identity_configured(cancel).await?;
        self.run_git_checked(
            &self.local_directory,
            &["config", "--local", "sync.workspace", "true"],
            false,
            cancel,
        )
        .await?;
        Ok(())
    }

    async fn verify_sync_repository(&self, cancel: &dyn CancellationSignal) -> DomainResult<()> {
        let (code, marker, _) = self
            .run_git(
                &self.local_directory,
                &["config", "--local", "--get", "sync.workspace"],
                false,
                cancel,
            )
            .await?;
        if code == 0 && marker.trim() == "true" {
            return Ok(());
        }
        // Existing sync directories created by earlier builds have this local identity.
        let (name_code, name, _) = self
            .run_git(
                &self.local_directory,
                &["config", "--local", "--get", "user.name"],
                false,
                cancel,
            )
            .await?;
        let (email_code, email, _) = self
            .run_git(
                &self.local_directory,
                &["config", "--local", "--get", "user.email"],
                false,
                cancel,
            )
            .await?;
        if name_code == 0
            && email_code == 0
            && name.trim() == "Torii Sync"
            && email.trim() == "sync@torii.local"
        {
            return Ok(());
        }
        // An initialization interrupted before recording identity/ownership can be retried if
        // it has no working-tree data or refs to overwrite.
        let (refs_code, refs, _) = self
            .run_git(&self.local_directory, &["for-each-ref"], false, cancel)
            .await?;
        if refs_code == 0 && refs.trim().is_empty() {
            let mut entries = tokio::fs::read_dir(&self.local_directory)
                .await
                .map_err(|err| {
                    DomainError::SyncBackend(format!(
                        "inspect incomplete Git sync directory: {err}"
                    ))
                })?;
            let mut empty = true;
            while let Some(entry) = entries.next_entry().await.map_err(|err| {
                DomainError::SyncBackend(format!("inspect incomplete Git sync directory: {err}"))
            })? {
                empty &= entry.file_name() == ".git";
            }
            if empty {
                return Ok(());
            }
        }
        Err(DomainError::Validation(
            "Git sync requires an isolated sync repository or empty directory".into(),
        ))
    }

    async fn ensure_git_identity_configured(
        &self,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        let (name_code, name_out, _) = self
            .run_git(
                &self.local_directory,
                &["config", "--local", "--get", "user.name"],
                false,
                cancel,
            )
            .await?;
        if name_code != 0 || name_out.trim().is_empty() {
            self.run_git_checked(
                &self.local_directory,
                &["config", "--local", "user.name", "Torii Sync"],
                false,
                cancel,
            )
            .await?;
        }
        let (email_code, email_out, _) = self
            .run_git(
                &self.local_directory,
                &["config", "--local", "--get", "user.email"],
                false,
                cancel,
            )
            .await?;
        if email_code != 0 || email_out.trim().is_empty() {
            self.run_git_checked(
                &self.local_directory,
                &["config", "--local", "user.email", "sync@torii.local"],
                false,
                cancel,
            )
            .await?;
        }
        Ok(())
    }

    async fn sync_working_tree_from_remote(
        &self,
        state: &mut GitWorkingState,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        *state = GitWorkingState::default();
        self.ensure_repo_initialized(cancel).await?;
        self.run_git_checked(
            &self.local_directory,
            &["fetch", "--prune", "origin"],
            true,
            cancel,
        )
        .await?;

        let remote_ref = format!("refs/remotes/origin/{}", self.branch);
        let (has_remote_branch, _, _) = self
            .run_git(
                &self.local_directory,
                &["rev-parse", "--verify", &remote_ref],
                false,
                cancel,
            )
            .await?;

        if has_remote_branch == 0 {
            self.run_git_checked(
                &self.local_directory,
                &["checkout", "-f", "-B", &self.branch, &remote_ref],
                false,
                cancel,
            )
            .await?;
        } else {
            let head_ref = format!("refs/heads/{}", self.branch);
            self.run_git_checked(
                &self.local_directory,
                &["symbolic-ref", "HEAD", &head_ref],
                false,
                cancel,
            )
            .await?;
            let (has_head, _, _) = self
                .run_git(
                    &self.local_directory,
                    &["rev-parse", "--verify", "HEAD"],
                    false,
                    cancel,
                )
                .await?;
            if has_head == 0 {
                // Remote branch is unborn while a local commit remains; rewind HEAD and index cleanly.
                self.run_git_checked(
                    &self.local_directory,
                    &["update-ref", "-d", "HEAD"],
                    false,
                    cancel,
                )
                .await?;
            }
            self.run_git_checked(
                &self.local_directory,
                &["read-tree", "--empty"],
                false,
                cancel,
            )
            .await?;
        }
        self.run_git_checked(&self.local_directory, &["clean", "-fdx"], false, cancel)
            .await?;
        state.tree_synced = true;
        state.dirty_batch = false;
        state.unpublished_commit = false;
        Ok(())
    }

    async fn ensure_ready_for_read(
        &self,
        state: &mut GitWorkingState,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        cancel.check()?;
        if !state.tree_synced && !state.dirty_batch && !state.unpublished_commit {
            self.sync_working_tree_from_remote(state, cancel).await?;
        }
        Ok(())
    }

    async fn discard_uncommitted_batch(
        &self,
        state: &mut GitWorkingState,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<()> {
        self.sync_working_tree_from_remote(state, cancel).await
    }

    async fn resolve_safe_path(&self, key: &str) -> DomainResult<(String, PathBuf)> {
        let clean = validate_remote_key(key)?;
        let allowed = is_encrypted_path(clean);
        if !allowed {
            return Err(DomainError::Validation(format!(
                "Git backend refuses unencrypted path '{key}'"
            )));
        }
        let root = self.local_directory.clone();
        let owned = clean.to_string();
        let path = tokio::task::spawn_blocking(move || verify_git_sync_path_safe(&root, &owned))
            .await
            .map_err(|err| DomainError::SyncBackend(format!("inspect Git path task: {err}")))??;
        Ok((clean.to_string(), path))
    }

    async fn head_matches_remote_branch(
        &self,
        cancel: &dyn CancellationSignal,
    ) -> DomainResult<bool> {
        let (head_code, head_sha, _) = self
            .run_git(
                &self.local_directory,
                &["rev-parse", "--verify", "HEAD"],
                false,
                cancel,
            )
            .await?;
        if head_code != 0 {
            return Ok(true);
        }
        let remote_ref = format!("refs/remotes/origin/{}", self.branch);
        let (remote_code, remote_sha, _) = self
            .run_git(
                &self.local_directory,
                &["rev-parse", "--verify", &remote_ref],
                false,
                cancel,
            )
            .await?;
        Ok(remote_code == 0 && head_sha.trim() == remote_sha.trim())
    }
}

impl SyncBackend for GitBackend {
    fn begin_batch<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            *self.state.lock().await = GitWorkingState::default();
            cancel.check()
        })
    }

    fn abort_batch(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            *self.state.lock().await = GitWorkingState::default();
        })
    }

    fn test_connection<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            let _guard = self.state.lock().await;
            tokio::fs::create_dir_all(&self.local_directory)
                .await
                .map_err(|err| {
                    DomainError::SyncBackend(format!("failed to prepare Git sync directory: {err}"))
                })?;
            let _refs = self
                .run_git_checked(
                    &self.local_directory,
                    &["ls-remote", "--heads", "--", &self.remote_url],
                    true,
                    cancel,
                )
                .await?;
            Ok(())
        })
    }

    fn list_objects<'a>(
        &'a self,
        prefix: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Vec<SyncObjectMeta>>> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            self.ensure_ready_for_read(&mut state, cancel).await?;
            let root = self.local_directory.clone();
            let prefix_owned = prefix.trim_start_matches('/').to_string();
            let metas = run_cancellable(cancel, async move {
                tokio::task::spawn_blocking(move || scan_git_working_tree(&root, &prefix_owned))
                    .await
                    .map_err(|err| DomainError::SyncBackend(format!("scan task failed: {err}")))?
            })
            .await?;
            Ok(metas)
        })
    }

    fn get_object<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<Option<SyncObject>>> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            self.ensure_ready_for_read(&mut state, cancel).await?;
            let (clean_key, path) = self.resolve_safe_path(key).await?;
            let contents = match read_verified_git_object(&path, &clean_key).await? {
                Some(bytes) => bytes,
                None => return Ok(None),
            };
            let etag = sha256_etag(&contents);
            Ok(Some(SyncObject {
                meta: SyncObjectMeta {
                    key: clean_key,
                    etag,
                    size_bytes: contents.len() as u64,
                    modified_at_ms: None,
                },
                contents,
            }))
        })
    }

    fn put_object<'a>(
        &'a self,
        key: &'a str,
        contents: &'a [u8],
        precondition: PutPrecondition,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<SyncObjectMeta>> {
        Box::pin(async move {
            if contents.len() as u64 > MAX_GIT_SYNC_OBJECT_BYTES {
                return Err(DomainError::SyncBackend(format!(
                    "Git sync object '{key}' exceeds maximum write size ({} bytes)",
                    MAX_GIT_SYNC_OBJECT_BYTES
                )));
            }
            let mut state = self.state.lock().await;
            self.ensure_ready_for_read(&mut state, cancel).await?;
            let (clean_key, path) = self.resolve_safe_path(key).await?;

            let existing_bytes = read_verified_git_object(&path, &clean_key).await?;

            match &precondition {
                PutPrecondition::CreateOnly if existing_bytes.is_some() => {
                    self.discard_uncommitted_batch(&mut state, cancel).await?;
                    return Err(DomainError::SyncConflict(format!(
                        "Git sync object '{clean_key}' already exists"
                    )));
                }
                PutPrecondition::IfMatch(expected_etag) => {
                    let matches = existing_bytes
                        .as_deref()
                        .is_some_and(|bytes| sha256_etag(bytes) == *expected_etag);
                    if !matches {
                        self.discard_uncommitted_batch(&mut state, cancel).await?;
                        return Err(DomainError::SyncConflict(format!(
                            "Git sync object '{clean_key}' ETag mismatch"
                        )));
                    }
                }
                PutPrecondition::CreateOnly => {}
            }

            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|err| {
                    DomainError::SyncBackend(format!("create Git sync object directory: {err}"))
                })?;
            }
            tokio::fs::write(&path, contents).await.map_err(|err| {
                DomainError::SyncBackend(format!("write Git sync object '{clean_key}': {err}"))
            })?;
            state.dirty_batch = true;

            Ok(SyncObjectMeta {
                key: clean_key,
                etag: sha256_etag(contents),
                size_bytes: contents.len() as u64,
                modified_at_ms: None,
            })
        })
    }

    fn delete_object<'a>(
        &'a self,
        key: &'a str,
        etag: &'a str,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            if etag.trim().is_empty() {
                return Err(DomainError::SyncBackend(
                    "Git conditional DELETE requires an ETag".into(),
                ));
            }
            let mut state = self.state.lock().await;
            self.ensure_ready_for_read(&mut state, cancel).await?;
            let (clean_key, path) = self.resolve_safe_path(key).await?;
            let existing = read_verified_git_object(&path, &clean_key).await?;
            if existing.is_none() {
                return Ok(());
            }
            if existing
                .as_deref()
                .is_some_and(|bytes| sha256_etag(bytes) != etag)
            {
                self.discard_uncommitted_batch(&mut state, cancel).await?;
                return Err(DomainError::SyncConflict(format!(
                    "Git conditional delete mismatch for '{clean_key}'"
                )));
            }
            tokio::fs::remove_file(&path).await.map_err(|err| {
                DomainError::SyncBackend(format!("remove Git sync object '{clean_key}': {err}"))
            })?;
            state.dirty_batch = true;
            Ok(())
        })
    }

    fn commit_batch<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            let result = async {
            cancel.check()?;
            if !state.dirty_batch && !state.unpublished_commit {
                state.tree_synced = false;
                return Ok(());
            }

            if state.dirty_batch {
                let status_out = self
                    .run_git_checked(
                        &self.local_directory,
                        &["status", "--porcelain=v1", "-z", "-uall", "--ignored"],
                        false,
                        cancel,
                    )
                    .await?;
                if let Err(err) = validate_git_status(&status_out) {
                    self.discard_uncommitted_batch(&mut state, cancel).await?;
                    return Err(err);
                }

                self.run_git_checked(
                    &self.local_directory,
                    &["add", "-A", "-f", "--", "."],
                    false,
                    cancel,
                )
                .await?;
                let (diff_code, _, diff_err) = self
                    .run_git(
                        &self.local_directory,
                        &["diff", "--cached", "--quiet"],
                        false,
                        cancel,
                    )
                    .await?;
                match diff_code {
                    0 => {
                        state.dirty_batch = false;
                        if !state.unpublished_commit
                            && self.head_matches_remote_branch(cancel).await?
                        {
                            state.tree_synced = false;
                            return Ok(());
                        }
                        state.unpublished_commit = true;
                    }
                    1 => {
                        self.run_git_checked(
                            &self.local_directory,
                            &["commit", "--no-verify", "--no-gpg-sign", "-m", "torii: encrypted sync update"],
                            false,
                            cancel,
                        )
                        .await?;
                        state.dirty_batch = false;
                        state.unpublished_commit = true;
                    }
                    _ => {
                        return Err(DomainError::SyncBackend(format!(
                            "git diff --cached check failed: {}",
                            diff_err.trim()
                        )));
                    }
                }
            }

            let refspec = format!("HEAD:refs/heads/{}", self.branch);
            let (push_code, _, push_err) = self
                .run_git(
                    &self.local_directory,
                    &["push", "origin", &refspec],
                    true,
                    cancel,
                )
                .await?;
            if push_code != 0 {
                let lower = push_err.to_ascii_lowercase();
                let is_conflict = lower.contains("non-fast-forward")
                    || lower.contains("fetch first")
                    || lower.contains("rejected")
                    || lower.contains("failed to push some refs");
                if let Err(reset_err) = self.sync_working_tree_from_remote(&mut state, cancel).await
                {
                    tracing::warn!(error = %reset_err, "failed to reset Git sync tree after rejected push");
                    state.tree_synced = false;
                }
                if is_conflict {
                    return Err(DomainError::SyncConflict(
                        "git remote advanced concurrently; fetch and re-merge required".into(),
                    ));
                }
                return Err(DomainError::SyncBackend(format!(
                    "git push failed: {}",
                    push_err.trim()
                )));
            }

            Ok(())
            }.await;
            *state = GitWorkingState::default();
            result
        })
    }
}

/// Ask a git child to stop gracefully first (SIGTERM on Unix, where git can
/// release its index/refs locks cleanly), wait a short grace period, and only
/// then hard-kill it. Windows has no graceful std equivalent, so kill directly.
async fn terminate_git_child(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            // SAFETY: pid comes from the still-running child we just spawned.
            let signalled = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } == 0;
            if signalled
                && tokio::time::timeout(GIT_TERMINATE_GRACE, child.wait())
                    .await
                    .is_ok()
            {
                return;
            }
        }
    }
    if let Err(kill_err) = child.kill().await {
        tracing::debug!(error = %kill_err, "failed to kill git process");
    }
}

/// Remove leftover git lock files older than [`GIT_STALE_LOCK_AGE`]. Callers must
/// already hold the backend state mutex (so no sibling operation in this process
/// is using the repository) and have verified repository ownership.
fn remove_stale_git_lock_files(root: &Path, now: std::time::SystemTime) {
    let git_dir = root.join(".git");
    for name in ["index.lock", "HEAD.lock", "config.lock", "packed-refs.lock"] {
        let lock_path = git_dir.join(name);
        let Ok(metadata) = std::fs::metadata(&lock_path) else {
            continue;
        };
        let stale = metadata.modified().is_ok_and(|modified| {
            now.duration_since(modified)
                .is_ok_and(|age| age >= GIT_STALE_LOCK_AGE)
        });
        if stale && let Err(err) = std::fs::remove_file(&lock_path) {
            tracing::debug!(error = %err, lock = %lock_path.display(), "failed to remove stale git lock file");
        }
    }
}

async fn read_git_pipe(pipe: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(MAX_GIT_PIPE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_GIT_PIPE_BYTES {
        return Err(io::Error::other("git process output exceeded 16 MiB"));
    }
    Ok(bytes)
}

fn is_encrypted_path(path: &str) -> bool {
    validate_remote_key(path).ok() == Some(path)
        && !path.contains(':')
        && !path
            .split('/')
            .any(|part| part.eq_ignore_ascii_case(".git") || part.ends_with(['.', ' ']))
        && (path == VAULT_META_KEY || (path.starts_with("objects/") && path.ends_with(".enc")))
}

fn validate_git_status(status: &str) -> DomainResult<()> {
    if !status.is_empty() && !status.ends_with('\0') {
        return Err(DomainError::SyncBackend(
            "incomplete git status output".into(),
        ));
    }
    let mut entries = status.split_terminator('\0');
    let validate = |path: &str| -> DomainResult<()> {
        if !is_encrypted_path(path) {
            return Err(DomainError::SyncBackend(format!(
                "refusing to commit unencrypted path '{path}' in sync Git repo"
            )));
        }
        Ok(())
    };
    while let Some(entry) = entries.next() {
        let bytes = entry.as_bytes();
        if bytes.len() < 4 || bytes[2] != b' ' || !entry.is_char_boundary(3) {
            return Err(DomainError::SyncBackend(
                "malformed git status entry".into(),
            ));
        }
        validate(&entry[3..])?;
        if bytes[..2].iter().any(|byte| matches!(byte, b'R' | b'C')) {
            let source = entries
                .next()
                .ok_or_else(|| DomainError::SyncBackend("missing git rename source".into()))?;
            validate(source)?;
        }
    }
    Ok(())
}

fn verify_git_sync_path_safe(root: &Path, clean_key: &str) -> DomainResult<PathBuf> {
    let root_meta = std::fs::symlink_metadata(root)
        .map_err(|err| DomainError::SyncBackend(format!("inspect Git sync root: {err}")))?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(DomainError::SyncBackend(
            "Git sync directory must be a non-symlink directory".into(),
        ));
    }

    let segments: Vec<&str> = clean_key.split('/').collect();
    let mut probe = root.to_path_buf();
    for (idx, segment) in segments.iter().enumerate() {
        probe.push(segment);
        match std::fs::symlink_metadata(&probe) {
            Ok(meta) => {
                let ft = meta.file_type();
                if ft.is_symlink() {
                    return Err(DomainError::SyncBackend(format!(
                        "refusing symlink path '{}' in Git sync repository",
                        clean_key
                    )));
                }
                let is_leaf = idx + 1 == segments.len();
                if is_leaf {
                    if !ft.is_file() {
                        return Err(DomainError::SyncBackend(format!(
                            "Git sync object '{clean_key}' is not a regular file"
                        )));
                    }
                    if meta.len() > MAX_GIT_SYNC_OBJECT_BYTES {
                        return Err(DomainError::SyncBackend(format!(
                            "Git sync object '{clean_key}' exceeds maximum size ({} bytes)",
                            MAX_GIT_SYNC_OBJECT_BYTES
                        )));
                    }
                } else if !ft.is_dir() {
                    return Err(DomainError::SyncBackend(format!(
                        "Git sync parent segment '{segment}' for '{clean_key}' is not a directory"
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(DomainError::SyncBackend(format!(
                    "failed to inspect Git sync path '{clean_key}': {err}"
                )));
            }
        }
    }
    let mut full_path = root.to_path_buf();
    for segment in segments {
        full_path.push(segment);
    }
    Ok(full_path)
}

async fn read_verified_git_object(path: &Path, clean_key: &str) -> DomainResult<Option<Vec<u8>>> {
    let meta = match tokio::fs::symlink_metadata(path).await {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(DomainError::SyncBackend(format!(
                "failed to stat Git sync object '{clean_key}': {err}"
            )));
        }
    };
    let ft = meta.file_type();
    if ft.is_symlink() || !ft.is_file() {
        return Err(DomainError::SyncBackend(format!(
            "refusing non-regular or symlink Git sync object '{clean_key}'"
        )));
    }
    if meta.len() > MAX_GIT_SYNC_OBJECT_BYTES {
        return Err(DomainError::SyncBackend(format!(
            "Git sync object '{clean_key}' exceeds maximum read size ({} bytes)",
            MAX_GIT_SYNC_OBJECT_BYTES
        )));
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await
        .map_err(|err| {
            DomainError::SyncBackend(format!("open Git sync object '{clean_key}': {err}"))
        })?
        .take(MAX_GIT_SYNC_OBJECT_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|err| {
            DomainError::SyncBackend(format!(
                "failed to read Git sync object '{clean_key}': {err}"
            ))
        })?;
    if bytes.len() as u64 > MAX_GIT_SYNC_OBJECT_BYTES {
        return Err(DomainError::SyncBackend(format!(
            "Git sync object '{clean_key}' grew past maximum read size"
        )));
    }
    Ok(Some(bytes))
}

fn sha256_etag(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn scan_git_working_tree(root: &Path, prefix: &str) -> DomainResult<Vec<SyncObjectMeta>> {
    let mut out = Vec::new();
    collect_files_recursive(root, root, prefix, &mut out)?;
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    prefix: &str,
    out: &mut Vec<SyncObjectMeta>,
) -> DomainResult<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(DomainError::SyncBackend(format!(
                "failed to read sync directory '{}': {err}",
                dir.display()
            )));
        }
    };

    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            DomainError::SyncBackend(format!("failed to iterate sync directory: {err}"))
        })?;
        let path = entry.path();
        let file_name = entry.file_name();
        if file_name == ".git" {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            DomainError::SyncBackend(format!("failed to inspect sync entry type: {err}"))
        })?;
        if file_type.is_symlink() {
            return Err(DomainError::SyncBackend(format!(
                "refusing symlink entry '{}'",
                path.display()
            )));
        }
        if file_type.is_dir() {
            collect_files_recursive(root, &path, prefix, out)?;
        } else if file_type.is_file() {
            let meta = std::fs::symlink_metadata(&path).map_err(|err| {
                DomainError::SyncBackend(format!("stat sync file '{}': {err}", path.display()))
            })?;
            if meta.len() > MAX_GIT_SYNC_OBJECT_BYTES {
                return Err(DomainError::SyncBackend(format!(
                    "Git sync object '{}' exceeds maximum size ({} bytes)",
                    path.display(),
                    MAX_GIT_SYNC_OBJECT_BYTES
                )));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|err| DomainError::SyncBackend(format!("relative path failed: {err}")))?;
            let rel_str = rel
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let allowed = is_encrypted_path(&rel_str);
            if !allowed {
                continue;
            }
            if !prefix.is_empty() && !rel_str.starts_with(prefix) {
                continue;
            }
            let mut bytes = Vec::new();
            use std::io::Read as _;
            std::fs::File::open(&path)
                .map_err(|err| {
                    DomainError::SyncBackend(format!("open sync file '{rel_str}': {err}"))
                })?
                .take(MAX_GIT_SYNC_OBJECT_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|err| {
                    DomainError::SyncBackend(format!("read sync file '{rel_str}': {err}"))
                })?;
            if bytes.len() as u64 > MAX_GIT_SYNC_OBJECT_BYTES {
                return Err(DomainError::SyncBackend(
                    "Git sync object grew past maximum size".into(),
                ));
            }
            out.push(SyncObjectMeta {
                key: rel_str,
                etag: sha256_etag(&bytes),
                size_bytes: bytes.len() as u64,
                modified_at_ms: None,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command as StdCommand;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::SyncCancellation;
    use crate::crypto::{
        entity_object_key, init_vault_metadata, open_sync_record, seal_sync_record,
    };
    use crate::engine::SyncEngine;
    use domain::model::{
        Folder, FolderId, SyncEntityKind, SyncPayload, SyncRecord, SyncSnapshot, SyncState,
    };

    fn init_bare_repo(path: &Path) {
        let out = StdCommand::new("git")
            .args(["init", "--bare"])
            .arg(path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git init --bare failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn stale_git_lock_files_are_removed_only_when_aged() {
        let dir = tempfile::tempdir().unwrap();
        let git_dir = dir.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let lock = git_dir.join("index.lock");
        std::fs::write(&lock, b"").unwrap();
        let now = std::time::SystemTime::now();
        remove_stale_git_lock_files(dir.path(), now);
        assert!(lock.exists(), "a fresh lock file must be retained");
        remove_stale_git_lock_files(
            dir.path(),
            now + GIT_STALE_LOCK_AGE + std::time::Duration::from_secs(1),
        );
        assert!(!lock.exists(), "an aged lock file must be removed");
    }

    #[test]
    fn porcelain_status_rejects_plaintext_and_both_rename_paths() {
        assert!(validate_git_status("?? objects/folder/key.enc\0").is_ok());
        assert!(validate_git_status("!! objects/folder/key.enc\0").is_ok());
        assert!(validate_git_status("R  objects/folder/new.enc\0objects/folder/old.enc\0").is_ok());
        for status in [
            "!! plaintext-notes.txt\0",
            "?? plaintext -> objects/folder/key.enc\0",
            "R  objects/folder/new.enc\0password.txt\0",
            "R  objects/folder/new.enc\0",
            "?? objects/folder/key.enc",
        ] {
            assert!(validate_git_status(status).is_err());
        }
    }

    #[test]
    fn http_credentials_are_origin_scoped_and_custom_username_is_supported() {
        let backend = GitBackend::new(GitBackendConfig {
            remote_url: "https://git.example.invalid:8443/repo.git".into(),
            branch: "main".into(),
            local_directory: PathBuf::from("sync"),
            credential: Some(SecretString::new("alice:fixture")),
        })
        .unwrap();
        let (origin, header) = backend.auth_header.unwrap();
        assert_eq!(origin, "https://git.example.invalid:8443");
        assert_eq!(
            STANDARD
                .decode(
                    header
                        .expose_secret()
                        .strip_prefix("Authorization: Basic ")
                        .unwrap()
                )
                .unwrap(),
            b"alice:fixture"
        );
        for remote in [
            "https://alice:secret@example.invalid/repo.git",
            "ext::command",
            "alice:secret@host:repo.git",
        ] {
            assert!(
                GitBackend::new(GitBackendConfig {
                    remote_url: remote.into(),
                    branch: "main".into(),
                    local_directory: PathBuf::from("sync"),
                    credential: None
                })
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn abandoned_batch_is_discarded_before_the_next_attempt() {
        let bare = tempdir().unwrap();
        init_bare_repo(bare.path());
        let dir = tempdir().unwrap();
        let url = url::Url::from_file_path(bare.path()).unwrap().to_string();
        let backend = GitBackend::new(GitBackendConfig {
            remote_url: url,
            branch: "main".into(),
            local_directory: dir.path().to_path_buf(),
            credential: None,
        })
        .unwrap();
        let cancel = SyncCancellation(CancellationToken::new());
        let object = "objects/folder/fixture.enc";
        backend.begin_batch(&cancel).await.unwrap();
        backend
            .put_object(object, b"abandoned", PutPrecondition::CreateOnly, &cancel)
            .await
            .unwrap();
        backend.abort_batch().await;
        backend.begin_batch(&cancel).await.unwrap();
        assert!(backend.get_object(object, &cancel).await.unwrap().is_none());
        assert!(matches!(
            backend.delete_object(object, "", &cancel).await,
            Err(DomainError::SyncBackend(_))
        ));
    }

    #[tokio::test]
    async fn git_bare_repo_multi_device_converges_handles_non_ff_and_leaks_zero_plaintext() {
        let bare = tempdir().unwrap();
        init_bare_repo(bare.path());
        let remote_url = url::Url::from_file_path(bare.path()).unwrap().to_string();

        let alpha_dir = tempdir().unwrap();
        let bravo_dir = tempdir().unwrap();
        let cancel = SyncCancellation(CancellationToken::new());

        let alpha_backend = GitBackend::new(GitBackendConfig {
            remote_url: remote_url.clone(),
            branch: "main".into(),
            local_directory: alpha_dir.path().to_path_buf(),
            credential: None,
        })
        .unwrap();
        let bravo_backend = GitBackend::new(GitBackendConfig {
            remote_url,
            branch: "main".into(),
            local_directory: bravo_dir.path().to_path_buf(),
            credential: None,
        })
        .unwrap();

        alpha_backend.test_connection(&cancel).await.unwrap();
        let passphrase = SecretString::new("git-e2ee-passphrase");
        let engine_alpha = SyncEngine::new();
        let engine_bravo = SyncEngine::new();

        let folder_alpha_id = FolderId::generate();
        let folder_bravo_id = FolderId::generate();
        let snapshot_alpha = SyncSnapshot {
            records: vec![SyncRecord {
                payload: SyncPayload::Folder(Folder {
                    id: folder_alpha_id,
                    name: "SecretAlphaServerName".into(),
                    parent_id: None,
                    sort_order: 1,
                    created_at_ms: 10,
                    updated_at_ms: 100,
                }),
                updated_at_ms: 100,
                device_id: "alpha".into(),
            }],
            tombstones: vec![],
            state: None,
        };

        let plan_alpha_init = engine_alpha
            .sync_once(&alpha_backend, &snapshot_alpha, &passphrase, 100, &cancel)
            .await
            .unwrap();
        let vault_id = plan_alpha_init.state.vault_id;

        // Bravo pulls initial vault + Alpha folder.
        let plan_bravo_init = engine_bravo
            .sync_once(
                &bravo_backend,
                &SyncSnapshot::default(),
                &passphrase,
                150,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(plan_bravo_init.local_upserts.len(), 1);

        // Concurrent updates:
        // Simulate Bravo starting a batch at older remote commit BEFORE Alpha pushes C2!
        let (meta, vault_key) = init_vault_metadata(passphrase.clone()).await.unwrap();
        let _ = (meta, vault_key);
        let obj_bytes_alpha = alpha_backend
            .get_object("vault.meta.json", &cancel)
            .await
            .unwrap()
            .unwrap();
        let (vault_meta, opened_key) =
            crate::crypto::open_vault_metadata(passphrase.clone(), &obj_bytes_alpha.contents)
                .await
                .unwrap();

        // Bravo writes a direct change into its checked-out working tree WITHOUT committing yet.
        let _bravo_list = bravo_backend
            .list_objects("objects/", &cancel)
            .await
            .unwrap();
        let bravo_folder = SyncRecord {
            payload: SyncPayload::Folder(Folder {
                id: folder_bravo_id,
                name: "SecretBravoFolderName".into(),
                parent_id: None,
                sort_order: 2,
                created_at_ms: 20,
                updated_at_ms: 220,
            }),
            updated_at_ms: 220,
            device_id: "bravo".into(),
        };
        let sealed_bravo =
            seal_sync_record(&opened_key, vault_meta.vault_id, &bravo_folder).unwrap();
        bravo_backend
            .put_object(
                &entity_object_key(
                    SyncEntityKind::Folder,
                    &folder_bravo_id.as_canonical_string(),
                ),
                &sealed_bravo,
                PutPrecondition::CreateOnly,
                &cancel,
            )
            .await
            .unwrap();

        // Alpha concurrently commits and pushes a newer edit on `folder_alpha`!
        let snapshot_alpha_next = SyncSnapshot {
            records: vec![SyncRecord {
                payload: SyncPayload::Folder(Folder {
                    id: folder_alpha_id,
                    name: "AlphaUpdatedName".into(),
                    parent_id: None,
                    sort_order: 1,
                    created_at_ms: 10,
                    updated_at_ms: 250,
                }),
                updated_at_ms: 250,
                device_id: "alpha".into(),
            }],
            tombstones: vec![],
            state: Some(SyncState {
                vault_id,
                last_sync_at_ms: Some(100),
                tombstone_horizon_ms: 0,
            }),
        };
        engine_alpha
            .sync_once(
                &alpha_backend,
                &snapshot_alpha_next,
                &passphrase,
                250,
                &cancel,
            )
            .await
            .unwrap();

        // Bravo's pending push now hits non-fast-forward rejection -> resets cleanly and returns SyncConflict!
        assert!(matches!(
            bravo_backend.commit_batch(&cancel).await,
            Err(DomainError::SyncConflict(_))
        ));

        // Now Bravo runs SyncEngine::sync_once with its local folder -> refetches AlphaUpdatedName and converges!
        let snapshot_bravo = SyncSnapshot {
            records: vec![bravo_folder, plan_bravo_init.local_upserts[0].clone()],
            tombstones: vec![],
            state: Some(plan_bravo_init.state),
        };
        let plan_bravo_converge = engine_bravo
            .sync_once(&bravo_backend, &snapshot_bravo, &passphrase, 300, &cancel)
            .await
            .unwrap();
        assert!(plan_bravo_converge.local_upserts.iter().any(
            |rec| matches!(&rec.payload, SyncPayload::Folder(f) if f.name == "AlphaUpdatedName")
        ));

        // Alpha syncs again and observes Bravo's folder cleanly.
        let plan_alpha_final = engine_alpha
            .sync_once(
                &alpha_backend,
                &SyncSnapshot {
                    records: snapshot_alpha_next.records,
                    tombstones: vec![],
                    state: Some(SyncState {
                        vault_id,
                        last_sync_at_ms: Some(250),
                        tombstone_horizon_ms: 0,
                    }),
                },
                &passphrase,
                350,
                &cancel,
            )
            .await
            .unwrap();
        assert!(
            plan_alpha_final
                .local_upserts
                .iter()
                .any(|rec| matches!(&rec.payload, SyncPayload::Folder(f) if f.name == "SecretBravoFolderName"))
        );

        // Inspect Git history & blobs in the bare repository: ZERO plaintext folder names exist in Git!
        let log_out = StdCommand::new("git")
            .args([
                "--git-dir",
                &bare.path().to_string_lossy(),
                "log",
                "--all",
                "-p",
            ])
            .output()
            .unwrap();
        assert!(log_out.status.success());
        let diff_text = String::from_utf8_lossy(&log_out.stdout);
        assert!(!diff_text.contains("SecretAlphaServerName"));
        assert!(!diff_text.contains("AlphaUpdatedName"));
        assert!(!diff_text.contains("SecretBravoFolderName"));

        // Verify decryption directly from an archived Git object file.
        let raw_bravo_obj = alpha_backend
            .get_object(
                &entity_object_key(
                    SyncEntityKind::Folder,
                    &folder_bravo_id.as_canonical_string(),
                ),
                &cancel,
            )
            .await
            .unwrap()
            .unwrap();
        let decrypted = open_sync_record(
            &opened_key,
            vault_id,
            SyncEntityKind::Folder,
            &folder_bravo_id.as_canonical_string(),
            &raw_bravo_obj.contents,
        )
        .unwrap();
        assert!(
            matches!(decrypted.payload, SyncPayload::Folder(f) if f.name == "SecretBravoFolderName")
        );
    }

    #[tokio::test]
    async fn git_validates_urls_discards_tracked_edits_and_honors_early_cancel() {
        assert!(
            GitBackend::new(GitBackendConfig {
                remote_url: "--upload-pack=evil".into(),
                branch: "main".into(),
                local_directory: PathBuf::from("sync-git"),
                credential: None,
            })
            .is_err()
        );

        assert!(
            GitBackend::new(GitBackendConfig {
                remote_url: "http://git.example.com/repo.git".into(),
                branch: "main".into(),
                local_directory: PathBuf::from("sync-git"),
                credential: Some(SecretString::new("token")),
            })
            .is_err()
        );

        let bare = tempdir().unwrap();
        init_bare_repo(bare.path());
        let remote_url = url::Url::from_file_path(bare.path()).unwrap().to_string();

        let work = tempdir().unwrap();
        let backend = GitBackend::new(GitBackendConfig {
            remote_url,
            branch: "main".into(),
            local_directory: work.path().to_path_buf(),
            credential: None,
        })
        .unwrap();
        let active_cancel = SyncCancellation(CancellationToken::new());
        let first = backend
            .put_object(
                VAULT_META_KEY,
                b"v1",
                PutPrecondition::CreateOnly,
                &active_cancel,
            )
            .await
            .unwrap();
        backend.commit_batch(&active_cancel).await.unwrap();

        // Overwrite tracked object, then trigger a conflict that discards uncommitted edits.
        backend
            .put_object(
                VAULT_META_KEY,
                b"dirty-uncommitted",
                PutPrecondition::IfMatch(first.etag.clone()),
                &active_cancel,
            )
            .await
            .unwrap();
        assert!(matches!(
            backend
                .put_object(
                    VAULT_META_KEY,
                    b"conflict",
                    PutPrecondition::IfMatch("wrong-etag".into()),
                    &active_cancel,
                )
                .await,
            Err(DomainError::SyncConflict(_))
        ));
        let restored = backend
            .get_object(VAULT_META_KEY, &active_cancel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.contents, b"v1");

        // Pre-cancelled signal fails fast even on cached/empty commit_batch paths.
        let cancelled_token = CancellationToken::new();
        cancelled_token.cancel();
        let cancelled = SyncCancellation(cancelled_token);
        assert!(matches!(
            backend.get_object(VAULT_META_KEY, &cancelled).await,
            Err(DomainError::Cancelled)
        ));
        assert!(matches!(
            backend.commit_batch(&cancelled).await,
            Err(DomainError::Cancelled)
        ));

        // Oversized writes are rejected before mutating the working tree.
        let oversized = vec![0u8; (MAX_GIT_SYNC_OBJECT_BYTES as usize) + 1];
        assert!(matches!(
            backend
                .put_object(
                    "objects/folder/too-big.enc",
                    &oversized,
                    PutPrecondition::CreateOnly,
                    &active_cancel,
                )
                .await,
            Err(DomainError::SyncBackend(_))
        ));
    }
}
