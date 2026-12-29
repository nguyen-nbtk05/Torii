//! Local SQLite persistence, OS keyring secret storage, repositories,
//! and encrypted backup/restore.

pub mod backup;
pub(crate) mod crypto;
pub mod db;
pub mod keyring;
pub mod repositories;
pub mod sync_store;

pub use backup::{export_backup, export_backup_to_file, restore_backup, restore_backup_from_file};
pub use db::{DatabaseRecoveryNotice, StorageHandle};
pub use keyring::{
    CompositeSecretStore, KEYRING_SERVICE_NAME, LOCAL_VAULT_FILE_NAME, LocalVaultSecretStore,
    OsKeyringSecretStore, SessionSecretCache,
};
pub use repositories::known_hosts::{
    compute_sha256_fingerprint, encode_hashed_host, import_known_hosts, import_known_hosts_file,
    matches_hashed_host, parse_hashed_host_token,
};
pub use repositories::{
    SqliteFolderRepository, SqliteHostKeyRepository, SqliteIdentityRepository,
    SqlitePortForwardRepository, SqliteRemoteDesktopRepository, SqliteServerRepository,
    SqliteSettingsRepository, SqliteSnippetRepository, SqliteSyncStateRepository,
    SqliteSyncTombstoneRepository,
};
pub use sync_store::{
    LocalSyncBaseline, apply_remote_sync_changes, apply_remote_sync_changes_if_unchanged,
    collect_local_sync_baseline, collect_local_sync_snapshot,
    collect_local_sync_snapshot_with_baseline,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use domain::model::{
        AppSettings, AuthMethod, Folder, FolderId, HostKeyId, HostKeyRecord, HostPatternKind,
        Identity, IdentityId, KeepalivePolicy, Osc52Policy, SecretKeyRef, SecretKind, ServerId,
        ServerProfile, TerminalSettings, TransportKind, TrustState, UiLocale, UiThemeMode,
    };
    use domain::traits::{
        BoxFuture, FolderRepository, HostKeyRepository, IdentityRepository, SecretStore,
        ServerRepository, SettingsRepository,
    };
    use domain::{DomainError, DomainResult, SecretString};
    use tempfile::tempdir;

    use super::*;

    struct UnavailableKeyring;

    impl SecretStore for UnavailableKeyring {
        fn get<'a>(
            &'a self,
            _reference: &'a SecretKeyRef,
        ) -> BoxFuture<'a, DomainResult<SecretString>> {
            Box::pin(async { Err(DomainError::KeyringUnavailable) })
        }

        fn set<'a>(
            &'a self,
            _reference: &'a SecretKeyRef,
            _value: SecretString,
        ) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Err(DomainError::KeyringUnavailable) })
        }

        fn delete<'a>(&'a self, _reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
            Box::pin(async { Err(DomainError::KeyringUnavailable) })
        }

        fn is_persistent(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn migrates_and_quarantines_corrupted_database_with_sidecars() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("torii.db");
        let wal_path = dir.path().join("torii.db-wal");
        let shm_path = dir.path().join("torii.db-shm");
        fs::write(&db_path, b"not-a-valid-sqlite-database").expect("write corrupt db");
        fs::write(&wal_path, b"corrupt-wal").expect("write wal");
        fs::write(&shm_path, b"corrupt-shm").expect("write shm");

        let (handle, notice) = StorageHandle::open(&db_path).expect("recover db");
        let notice = notice.expect("expected recovery notice");
        assert!(notice.quarantine_path.exists());
        assert_eq!(
            fs::read(&notice.quarantine_path).expect("read quarantine"),
            b"not-a-valid-sqlite-database"
        );
        assert_eq!(notice.sidecar_paths.len(), 2);
        for sidecar in &notice.sidecar_paths {
            assert!(sidecar.exists());
        }

        let version: i64 = handle
            .with_connection(|conn| {
                conn.query_row("PRAGMA user_version;", [], |row| row.get(0))
                    .map_err(|err| DomainError::Storage(err.to_string()))
            })
            .await
            .expect("query user_version");
        assert_eq!(version, db::migrations::SCHEMA_VERSION);
    }

    #[tokio::test]
    async fn crud_repositories_round_trip_and_reject_corrupt_json() {
        let handle = StorageHandle::open_in_memory().expect("open memory db");
        let folders = SqliteFolderRepository::new(handle.clone());
        let identities = SqliteIdentityRepository::new(handle.clone());
        let servers = SqliteServerRepository::new(handle.clone());
        let settings_repo = SqliteSettingsRepository::new(handle.clone());

        let folder = Folder {
            id: FolderId::generate(),
            name: "Production".into(),
            parent_id: None,
            sort_order: 1,
            created_at_ms: 10,
            updated_at_ms: 10,
        };
        folders.save(&folder).await.expect("save folder");
        assert_eq!(folders.list().await.expect("list folders").len(), 1);

        let identity = Identity {
            id: IdentityId::generate(),
            name: "Deploy Key".into(),
            username: "deploy".into(),
            auth_method: AuthMethod::PrivateKey,
            secret_ref: Some(SecretKeyRef::generate(SecretKind::PrivateKeyPem)),
            passphrase_ref: Some(SecretKeyRef::generate(SecretKind::KeyPassphrase)),
            created_at_ms: 20,
            updated_at_ms: 20,
        };
        identities.save(&identity).await.expect("save identity");
        assert_eq!(
            identities
                .get(identity.id)
                .await
                .expect("get identity")
                .expect("present"),
            identity
        );

        let server = ServerProfile {
            id: ServerId::generate(),
            folder_id: Some(folder.id),
            name: "Edge Node".into(),
            host: "edge.internal".into(),
            port: 2222,
            username: Some("admin".into()),
            identity_id: Some(identity.id),
            auth_method: Some(AuthMethod::Password),
            secret_ref: Some(SecretKeyRef::generate(SecretKind::Password)),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 30,
            updated_at_ms: 30,
        };
        servers.save(&server).await.expect("save server");
        let loaded = servers
            .get(server.id)
            .await
            .expect("get server")
            .expect("server present");
        assert_eq!(loaded, server);

        // Corrupt JSON with an injected secret field must fail deserialization.
        handle
            .with_connection(move |conn| {
                conn.execute(
                    "UPDATE servers SET transport_config_json = ?1 WHERE id = ?2",
                    rusqlite::params![
                        r#"{"kind":"direct_tcp","password":"leaked"}"#,
                        server.id.as_canonical_string()
                    ],
                )
                .map_err(|err| DomainError::Storage(err.to_string()))?;
                Ok(())
            })
            .await
            .expect("inject bad json");
        assert!(servers.list().await.is_err());

        let settings = AppSettings {
            ui_locale: UiLocale::Vi,
            ui_theme: UiThemeMode::Dark,
            terminal: TerminalSettings {
                osc52_policy: Osc52Policy::WriteOnly,
                ..TerminalSettings::default()
            },
            ..AppSettings::default()
        };
        settings_repo.save(&settings).await.expect("save settings");
        assert_eq!(settings_repo.load().await.expect("load settings"), settings);
    }

    #[tokio::test]
    async fn composite_secret_store_propagates_keyring_unavailable_without_silent_downgrade() {
        let store =
            CompositeSecretStore::new(Arc::new(UnavailableKeyring), SessionSecretCache::new());
        let secret_ref = SecretKeyRef::generate(SecretKind::Password);

        let persistent_err = store
            .set_persistent(&secret_ref, SecretString::new("alpha"))
            .await
            .expect_err("must surface KeyringUnavailable");
        assert_eq!(persistent_err, DomainError::KeyringUnavailable);

        store
            .set_session_only(&secret_ref, SecretString::new("ephemeral"))
            .expect("session save succeeds");
        let loaded = store.get(&secret_ref).await.expect("session lookup");
        assert_eq!(loaded.expose_secret(), "ephemeral");
    }

    #[tokio::test]
    async fn known_hosts_import_handles_exact_hashed_revoked_and_fail_closed() {
        let handle = StorageHandle::open_in_memory().expect("memory db");
        let host_keys = SqliteHostKeyRepository::new(handle.clone());

        let primary_blob = b"primary-ed25519-key-material";
        let revoked_blob = b"revoked-ed25519-key-material";
        let replacement_blob = b"replacement-ed25519-key-material";
        let hashed_token =
            encode_hashed_host("[bastion.internal]:2222", b"0123456789abcdef0123").expect("hash");

        let content = format!(
            "# comment line\n\
             alpha.internal,beta.internal ssh-ed25519 {}\n\
             {hashed_token} ssh-ed25519 {}\n\
             @cert-authority *.internal ssh-ed25519 {}\n\
             *.wildcard.internal ssh-ed25519 {}\n\
             @revoked bastion.internal ssh-ed25519 {}\n\
             @revoked {hashed_token} ssh-ed25519 {}\n\
             bastion.internal ssh-ed25519 {}\n",
            STANDARD.encode(primary_blob),
            STANDARD.encode(primary_blob),
            STANDARD.encode(primary_blob),
            STANDARD.encode(primary_blob),
            STANDARD.encode(revoked_blob),
            STANDARD.encode(primary_blob),
            STANDARD.encode(revoked_blob),
        );

        let summary = import_known_hosts(&handle, &content, 100)
            .await
            .expect("import known_hosts");
        assert_eq!(summary.imported, 3); // alpha, beta, hashed bastion:2222
        assert_eq!(summary.revoked, 2); // exact bastion + hashed upgrade
        assert_eq!(summary.skipped_comments, 1);
        assert_eq!(summary.skipped_unsupported, 2); // @cert-authority + wildcard
        assert_eq!(summary.skipped_existing, 1); // monotonic: bastion revoked key not downgraded

        // Hashed entry was upgraded monotonically to revoked.
        let hashed_rows = host_keys
            .list_hashed_by_algorithm("ssh-ed25519")
            .await
            .expect("list hashed");
        assert_eq!(hashed_rows.len(), 1);
        assert_eq!(hashed_rows[0].trust_state, TrustState::Revoked);

        // Fail closed on unsupported @revoked wildcard pattern without mutating DB.
        let count_before = host_keys.list().await.expect("list before").len();
        let bad_revocation = format!(
            "gamma.internal ssh-ed25519 {}\n\
             @revoked *.evil.internal ssh-ed25519 {}\n",
            STANDARD.encode(replacement_blob),
            STANDARD.encode(revoked_blob),
        );
        let rollback_err = import_known_hosts(&handle, &bad_revocation, 200)
            .await
            .expect_err("must fail closed");
        assert!(matches!(rollback_err, DomainError::Validation(_)));
        assert_eq!(
            host_keys.list().await.expect("list after").len(),
            count_before
        );

        // ReplaceStored removes both exact and matching hashed trusted rows atomically.
        let salt = b"fedcba9876543210abcd";
        let trusted_hash = encode_hashed_host("replace.internal", salt).expect("hash");
        let trusted_import = format!(
            "replace.internal ssh-ed25519 {}\n\
             {trusted_hash} ssh-ed25519 {}\n",
            STANDARD.encode(primary_blob),
            STANDARD.encode(primary_blob),
        );
        import_known_hosts(&handle, &trusted_import, 300)
            .await
            .expect("import trusted pair");

        let replacement = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "replace.internal".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: replacement_blob.to_vec(),
            fingerprint_sha256: compute_sha256_fingerprint(replacement_blob),
            trust_state: TrustState::Trusted,
            first_seen_ms: 400,
            last_seen_ms: 400,
        };
        host_keys
            .replace_trusted_for_target(&replacement)
            .await
            .expect("replace trusted");

        let exact_after = host_keys
            .find_exact("replace.internal", 22, "ssh-ed25519")
            .await
            .expect("find exact");
        assert_eq!(exact_after.len(), 1);
        assert_eq!(
            exact_after[0].fingerprint_sha256,
            replacement.fingerprint_sha256
        );

        let hashed_after = host_keys
            .list_hashed_by_algorithm("ssh-ed25519")
            .await
            .expect("list hashed after replace");
        for row in hashed_after {
            assert!(
                !matches_hashed_host(&row.host, "replace.internal").expect("match hash"),
                "trusted hashed entry must be removed by ReplaceStored"
            );
        }
    }

    #[tokio::test]
    async fn known_hosts_file_import_preserves_source_and_reports_read_error() {
        let handle = StorageHandle::open_in_memory().expect("memory db");
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("known_hosts");
        let content = format!(
            "node.internal ssh-ed25519 {}\n",
            STANDARD.encode(b"fixture-host-key")
        );
        fs::write(&path, &content).expect("write test source");
        let summary = import_known_hosts_file(&handle, &path, 10)
            .await
            .expect("import file");
        assert_eq!(summary.imported, 1);
        assert_eq!(fs::read_to_string(&path).expect("read source"), content);
        assert!(matches!(
            import_known_hosts_file(&handle, &dir.path().join("missing"), 10).await,
            Err(DomainError::Storage(_))
        ));
    }

    #[tokio::test]
    async fn cloudflare_jwt_metadata_update_preserves_server_edits_and_deletions() {
        use domain::model::CloudflareAuthMode;
        let handle = StorageHandle::open_in_memory().unwrap();
        let servers = SqliteServerRepository::new(handle);
        let mut profile = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "Before".into(),
            host: "example.internal".into(),
            port: 22,
            username: None,
            identity_id: None,
            auth_method: None,
            secret_ref: None,
            passphrase_ref: None,
            transport: TransportKind::CloudflareAccessWs {
                hostname: "ssh.example.internal".into(),
                auth: CloudflareAuthMode::InteractiveSso {
                    jwt_ref: None,
                    jwt_expires_at_ms: None,
                },
            },
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        servers.save(&profile).await.unwrap();
        let expected = profile.transport.clone();
        profile.name = "Edited".into();
        profile.updated_at_ms = 2;
        servers.save(&profile).await.unwrap();
        let reference = SecretKeyRef::generate(SecretKind::CloudflareJwt);
        assert!(
            servers
                .compare_and_set_cloudflare_jwt(
                    profile.id,
                    &expected,
                    Some(reference.clone()),
                    Some(100)
                )
                .await
                .unwrap()
        );
        let loaded = servers.get(profile.id).await.unwrap().unwrap();
        assert_eq!(loaded.name, "Edited");
        assert_eq!(loaded.updated_at_ms, 2);
        assert_eq!(
            loaded.transport,
            expected
                .with_cloudflare_jwt(Some(reference.clone()), Some(100))
                .unwrap()
        );
        // Ordinary save with stale JWT metadata for the same SSO hostname preserves the rotated pair.
        let mut stale_edit = profile.clone();
        stale_edit.name = "EditedAgain".into();
        stale_edit.transport = expected.clone();
        servers.save(&stale_edit).await.unwrap();
        let after_stale_save = servers.get(profile.id).await.unwrap().unwrap();
        assert_eq!(after_stale_save.name, "EditedAgain");
        assert_eq!(
            after_stale_save.transport,
            expected
                .with_cloudflare_jwt(Some(reference), Some(100))
                .unwrap()
        );
        assert!(
            !servers
                .compare_and_set_cloudflare_jwt(profile.id, &expected, None, None)
                .await
                .unwrap()
        );
        servers.delete(profile.id).await.unwrap();
        assert!(
            !servers
                .compare_and_set_cloudflare_jwt(profile.id, &loaded.transport, None, None)
                .await
                .unwrap()
        );
        assert!(servers.get(profile.id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn known_hosts_handles_case_insensitive_revoked_negation_ipv6_and_cross_save_revoked() {
        let handle = StorageHandle::open_in_memory().expect("memory db");
        let host_keys = SqliteHostKeyRepository::new(handle.clone());

        let key_blob = b"ed25519-key-material-for-edge-cases";
        let fp = compute_sha256_fingerprint(key_blob);
        let hashed_target =
            encode_hashed_host("dual.internal", b"11223344556677889900").expect("hash");

        // Case-insensitive @REVOKED, bare IPv6 `::1`, and negated sibling line skipping.
        let content = format!(
            "allowed.internal,!blocked.internal ssh-ed25519 {}\n\
             ::1 ssh-ed25519 {}\n\
             @REVOKED ::1 ssh-ed25519 {}\n\
             dual.internal ssh-ed25519 {}\n\
             {hashed_target} ssh-ed25519 {}\n",
            STANDARD.encode(key_blob),
            STANDARD.encode(key_blob),
            STANDARD.encode(key_blob),
            STANDARD.encode(key_blob),
            STANDARD.encode(key_blob),
        );
        let summary = import_known_hosts(&handle, &content, 500)
            .await
            .expect("import edge cases");
        assert_eq!(summary.skipped_unsupported, 1);
        assert_eq!(summary.revoked, 1);
        assert!(
            host_keys
                .find_exact("allowed.internal", 22, "ssh-ed25519")
                .await
                .expect("query allowed")
                .is_empty(),
            "line containing negation must not import positive sibling"
        );
        let ipv6_rows = host_keys
            .find_exact("::1", 22, "ssh-ed25519")
            .await
            .expect("query ipv6");
        assert_eq!(ipv6_rows.len(), 1);
        assert_eq!(ipv6_rows[0].trust_state, TrustState::Revoked);

        // Saving an exact revoked row when BOTH exact and hashed rows already exist as trusted
        // must upgrade both rows to revoked.
        let exact_revoked = HostKeyRecord {
            id: HostKeyId::generate(),
            host_pattern_kind: HostPatternKind::Exact,
            host: "dual.internal".into(),
            port: 22,
            algorithm: "ssh-ed25519".into(),
            public_key_blob: key_blob.to_vec(),
            fingerprint_sha256: fp.clone(),
            trust_state: TrustState::Revoked,
            first_seen_ms: 600,
            last_seen_ms: 600,
        };
        host_keys
            .save_revoked(&exact_revoked)
            .await
            .expect("save exact revoked");
        for row in host_keys.list().await.expect("list after save_revoked") {
            if row.host == "dual.internal" || row.host == hashed_target {
                assert_eq!(row.trust_state, TrustState::Revoked);
            }
        }
    }

    #[tokio::test]
    async fn database_recovery_quarantines_corrupt_journal_and_preserves_valid_db() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("torii.db");
        let journal_path = dir.path().join("torii.db-journal");
        fs::write(&db_path, b"tiny").expect("write truncated db");
        fs::write(&journal_path, b"corrupt-journal").expect("write journal");

        let (_handle, notice) = StorageHandle::open(&db_path).expect("recover truncated");
        let notice = notice.expect("notice expected");
        assert_eq!(notice.sidecar_paths.len(), 1);
        assert!(notice.sidecar_paths[0].exists());

        // Passing a directory path produces a non-corruption Fatal error and does not rename it.
        let dir_db = dir.path().join("directory-not-file.db");
        fs::create_dir(&dir_db).expect("create dir");
        assert!(StorageHandle::open(&dir_db).is_err());
        assert!(dir_db.exists());
    }

    #[tokio::test]
    async fn composite_secret_store_clears_stale_session_cache_and_handles_headless_delete() {
        struct MemoryPersistent(SessionSecretCache);
        impl SecretStore for MemoryPersistent {
            fn get<'a>(
                &'a self,
                reference: &'a SecretKeyRef,
            ) -> BoxFuture<'a, DomainResult<SecretString>> {
                self.0.get(reference)
            }
            fn set<'a>(
                &'a self,
                reference: &'a SecretKeyRef,
                value: SecretString,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.0.set(reference, value)
            }
            fn delete<'a>(
                &'a self,
                reference: &'a SecretKeyRef,
            ) -> BoxFuture<'a, DomainResult<()>> {
                self.0.delete(reference)
            }
            fn is_persistent(&self) -> bool {
                true
            }
        }

        let reference = SecretKeyRef::generate(SecretKind::Password);
        let store = CompositeSecretStore::new(
            Arc::new(MemoryPersistent(SessionSecretCache::new())),
            SessionSecretCache::new(),
        );
        store
            .set_session_only(&reference, SecretString::new("old-temp"))
            .expect("session set");
        store
            .set_persistent(&reference, SecretString::new("new-persistent"))
            .await
            .expect("persistent set");
        assert_eq!(
            store.get(&reference).await.expect("get").expose_secret(),
            "new-persistent"
        );

        let headless_store =
            CompositeSecretStore::new(Arc::new(UnavailableKeyring), SessionSecretCache::new());
        headless_store
            .set_session_only(&reference, SecretString::new("session-only"))
            .expect("session set");
        headless_store
            .delete(&reference)
            .await
            .expect("deleting session-only secret succeeds without keyring");

        let directory = tempdir().unwrap();
        let locked_vault = CompositeSecretStore::new(
            Arc::new(LocalVaultSecretStore::in_data_dir(directory.path())),
            SessionSecretCache::new(),
        );
        locked_vault
            .set_session_only(&reference, SecretString::new("session-only"))
            .unwrap();
        assert!(locked_vault.delete(&reference).await.is_ok());
        assert!(matches!(
            locked_vault.delete(&reference).await,
            Err(DomainError::VaultLocked)
        ));
    }

    #[test]
    fn keyring_chunking_preserves_old_secret_on_failure_and_handles_prefix_collision() {
        use std::collections::HashMap;
        use std::sync::Mutex;
        use zeroize::Zeroizing;

        struct FakeRawBackend {
            entries: Mutex<HashMap<String, Vec<u8>>>,
            fail_on_write_contains: Mutex<Option<String>>,
            fail_on_write_exact: Mutex<Option<String>>,
        }

        impl keyring::RawKeyringBackend for FakeRawBackend {
            fn read_bytes(&self, key: &str) -> DomainResult<Option<Vec<u8>>> {
                Ok(self.entries.lock().expect("lock").get(key).cloned())
            }

            fn write_bytes(&self, key: &str, bytes: &[u8]) -> DomainResult<()> {
                if self.fail_on_write_exact.lock().expect("lock").as_deref() == Some(key) {
                    return Err(DomainError::KeyringUnavailable);
                }
                if let Some(needle) = self.fail_on_write_contains.lock().expect("lock").as_deref()
                    && key.contains(needle)
                {
                    return Err(DomainError::KeyringUnavailable);
                }
                self.entries
                    .lock()
                    .expect("lock")
                    .insert(key.to_string(), bytes.to_vec());
                Ok(())
            }

            fn delete_key(&self, key: &str) -> DomainResult<()> {
                self.entries.lock().expect("lock").remove(key);
                Ok(())
            }
        }

        let backend = FakeRawBackend {
            entries: Mutex::new(HashMap::new()),
            fail_on_write_contains: Mutex::new(None),
            fail_on_write_exact: Mutex::new(None),
        };
        let key = "private_key_pem:test-rsa";

        // Large payload (> 2048 bytes) round-trips across multiple chunks.
        let original = "A".repeat(4500);
        keyring::write_chunked_secret_with_backend(
            &backend,
            key,
            Zeroizing::new(original.as_bytes().to_vec()),
        )
        .expect("write initial chunked secret");
        assert_eq!(
            keyring::read_chunked_secret_with_backend(&backend, key)
                .expect("read initial secret")
                .expose_secret(),
            original
        );

        // Simulated mid-overwrite failure must NOT destroy the previous generation.
        *backend.fail_on_write_contains.lock().expect("lock") = Some(":1".into());
        let replacement = "B".repeat(4500);
        let overwrite_err = keyring::write_chunked_secret_with_backend(
            &backend,
            key,
            Zeroizing::new(replacement.as_bytes().to_vec()),
        )
        .expect_err("simulated failure");
        assert_eq!(overwrite_err, DomainError::KeyringUnavailable);
        assert_eq!(
            keyring::read_chunked_secret_with_backend(&backend, key)
                .expect("old secret preserved")
                .expose_secret(),
            original
        );
        *backend.fail_on_write_contains.lock().expect("lock") = None;

        assert_eq!(backend.entries.lock().expect("lock").len(), 4);

        // Replacing a multi-chunk secret with a short value removes all old chunks.
        let short = "short-fixture";
        keyring::write_chunked_secret_with_backend(
            &backend,
            key,
            Zeroizing::new(short.as_bytes().to_vec()),
        )
        .expect("shrink secret");
        assert_eq!(backend.entries.lock().expect("lock").len(), 1);
        assert_eq!(
            keyring::read_chunked_secret_with_backend(&backend, key)
                .expect("read short secret")
                .expose_secret(),
            short
        );

        // A failed manifest commit must clean all new chunks and leave the short value intact.
        *backend.fail_on_write_exact.lock().expect("lock") = Some(key.into());
        assert_eq!(
            keyring::write_chunked_secret_with_backend(
                &backend,
                key,
                Zeroizing::new(replacement.as_bytes().to_vec())
            )
            .expect_err("manifest write fails"),
            DomainError::KeyringUnavailable
        );
        assert_eq!(backend.entries.lock().expect("lock").len(), 1);
        assert_eq!(
            keyring::read_chunked_secret_with_backend(&backend, key)
                .expect("read old short secret")
                .expose_secret(),
            short
        );
        *backend.fail_on_write_exact.lock().expect("lock") = None;

        // Growing from a short secret succeeds, and an oversized overwrite preserves it.
        keyring::write_chunked_secret_with_backend(
            &backend,
            key,
            Zeroizing::new(replacement.as_bytes().to_vec()),
        )
        .expect("grow secret");
        assert_eq!(backend.entries.lock().expect("lock").len(), 4);
        assert_eq!(
            keyring::read_chunked_secret_with_backend(&backend, key)
                .expect("read grown secret")
                .expose_secret(),
            replacement
        );
        let oversized = Zeroizing::new(vec![b'X'; 64 * 2048 + 1]);
        assert!(matches!(
            keyring::write_chunked_secret_with_backend(&backend, key, oversized),
            Err(DomainError::Validation(_))
        ));
        assert_eq!(backend.entries.lock().expect("lock").len(), 4);
        assert_eq!(
            keyring::read_chunked_secret_with_backend(&backend, key)
                .expect("read preserved secret")
                .expose_secret(),
            replacement
        );

        // Short plaintext starting with the manifest prefix must round-trip without error.
        let tricky = "__torii_chunked__:gen:fake:99";
        keyring::write_chunked_secret_with_backend(
            &backend,
            key,
            Zeroizing::new(tricky.as_bytes().to_vec()),
        )
        .expect("write prefix-colliding secret");
        assert_eq!(
            keyring::read_chunked_secret_with_backend(&backend, key)
                .expect("read prefix-colliding secret")
                .expose_secret(),
            tricky
        );

        // Delete removes base manifest and all chunk entries.
        keyring::delete_chunked_secret_with_backend(&backend, key).expect("delete secret");
        assert!(backend.entries.lock().expect("lock").is_empty());

        // Failing chunk deletion keeps the manifest so a retry can still clean up all chunks.
        let retry_secret = "R".repeat(4500);
        keyring::write_chunked_secret_with_backend(
            &backend,
            key,
            Zeroizing::new(retry_secret.as_bytes().to_vec()),
        )
        .expect("write secret for delete retry test");
        struct FailDeleteBackend<'a> {
            inner: &'a FakeRawBackend,
            fail_chunks: bool,
        }
        impl<'a> keyring::RawKeyringBackend for FailDeleteBackend<'a> {
            fn read_bytes(&self, k: &str) -> DomainResult<Option<Vec<u8>>> {
                self.inner.read_bytes(k)
            }
            fn write_bytes(&self, k: &str, b: &[u8]) -> DomainResult<()> {
                self.inner.write_bytes(k, b)
            }
            fn delete_key(&self, k: &str) -> DomainResult<()> {
                if self.fail_chunks && k.contains(":chunk:") {
                    return Err(DomainError::KeyringUnavailable);
                }
                self.inner.delete_key(k)
            }
        }
        let fail_backend = FailDeleteBackend {
            inner: &backend,
            fail_chunks: true,
        };
        assert_eq!(
            keyring::delete_chunked_secret_with_backend(&fail_backend, key)
                .expect_err("chunk delete failure must propagate"),
            DomainError::KeyringUnavailable
        );
        assert!(
            backend.entries.lock().expect("lock").contains_key(key),
            "manifest must remain when chunk deletion fails"
        );
        let ok_backend = FailDeleteBackend {
            inner: &backend,
            fail_chunks: false,
        };
        keyring::delete_chunked_secret_with_backend(&ok_backend, key)
            .expect("retry delete succeeds");
        assert!(backend.entries.lock().expect("lock").is_empty());
    }
}
