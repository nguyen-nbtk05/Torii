//! Layer 2 opt-in agentless-monitor test against the Docker OpenSSH lab.
//!
//! Wired through the `desktop` composition root (`apps/desktop/Cargo.toml`)
//! because it exercises `monitor` + `ssh` together, which sibling-crate
//! isolation forbids in either crate alone.
//!
//! Run explicitly when the local Docker lab is up:
//! `TORII_DOCKER_SSH=1 cargo test -p desktop --test monitor_docker_lab -- --ignored`

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use domain::model::{
    AuthMethod, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, Identity, IdentityId,
    KeepalivePolicy, SecretKeyRef, SecretKind, ServerId, ServerProfile, TransportKind,
};
use domain::traits::{
    BoxFuture, CommandRunner, HostKeyRepository, HostKeyVerifier, IdentityRepository, SecretStore,
    ServerRepository,
};
use domain::{DomainError, DomainResult, SecretString};
use monitor::{CancellationHandle, MonitorSampler, SamplerRound};
use ssh::{PoolDependencies, PooledCommandRunner, SessionPool};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct LabStores {
    servers: RwLock<HashMap<ServerId, ServerProfile>>,
    secrets: RwLock<HashMap<String, SecretString>>,
    host_keys: RwLock<Vec<HostKeyRecord>>,
}

impl ServerRepository for LabStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<ServerProfile>>> {
        Box::pin(async move { Ok(self.servers.read().await.values().cloned().collect()) })
    }
    fn get<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<Option<ServerProfile>>> {
        Box::pin(async move { Ok(self.servers.read().await.get(&id).cloned()) })
    }
    fn save<'a>(&'a self, server: &'a ServerProfile) -> BoxFuture<'a, DomainResult<()>> {
        let server = server.clone();
        Box::pin(async move {
            self.servers.write().await.insert(server.id, server);
            Ok(())
        })
    }
    fn delete<'a>(&'a self, id: ServerId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            self.servers.write().await.remove(&id);
            Ok(())
        })
    }
    fn compare_and_set_cloudflare_jwt<'a>(
        &'a self,
        _: ServerId,
        _: &'a TransportKind,
        _: Option<SecretKeyRef>,
        _: Option<i64>,
    ) -> BoxFuture<'a, DomainResult<bool>> {
        Box::pin(async { Ok(false) })
    }
}

impl IdentityRepository for LabStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Identity>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn get<'a>(&'a self, _: IdentityId) -> BoxFuture<'a, DomainResult<Option<Identity>>> {
        Box::pin(async { Ok(None) })
    }
    fn save<'a>(&'a self, _: &'a Identity) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _: IdentityId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

impl SecretStore for LabStores {
    fn get<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            self.secrets
                .read()
                .await
                .get(&key)
                .cloned()
                .ok_or(DomainError::SecretNotFound)
        })
    }
    fn set<'a>(
        &'a self,
        reference: &'a SecretKeyRef,
        value: SecretString,
    ) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            self.secrets.write().await.insert(key, value);
            Ok(())
        })
    }
    fn delete<'a>(&'a self, reference: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        let key = reference.as_key_string();
        Box::pin(async move {
            self.secrets.write().await.remove(&key);
            Ok(())
        })
    }
    fn is_persistent(&self) -> bool {
        false
    }
}

impl HostKeyRepository for LabStores {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async { Ok(self.host_keys.read().await.clone()) })
    }
    fn find_exact<'a>(
        &'a self,
        _: &'a str,
        _: u16,
        _: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn list_hashed_by_algorithm<'a>(
        &'a self,
        _: &'a str,
    ) -> BoxFuture<'a, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn save_trusted<'a>(&'a self, record: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        let record = record.clone();
        Box::pin(async move {
            self.host_keys.write().await.push(record);
            Ok(())
        })
    }
    fn replace_trusted_for_target<'a>(
        &'a self,
        _: &'a HostKeyRecord,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn save_revoked<'a>(&'a self, _: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _: HostKeyId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
}

struct TrustOnceVerifier;

impl HostKeyVerifier for TrustOnceVerifier {
    fn verify<'a>(&'a self, _: HostKeyPrompt) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
        Box::pin(async { Ok(HostKeyDecision::TrustOnce) })
    }
}

#[tokio::test]
#[ignore = "requires local Docker OpenSSH lab (set TORII_DOCKER_SSH=1)"]
async fn monitor_sampler_reads_linux_metrics_from_docker_openssh() {
    if std::env::var("TORII_DOCKER_SSH").as_deref() != Ok("1") {
        return;
    }

    let stores = Arc::new(LabStores::default());
    let password_ref = SecretKeyRef::generate(SecretKind::Password);
    stores
        .set(&password_ref, SecretString::new("torii-lab-password"))
        .await
        .expect("store lab password");
    let bastion = ServerProfile {
        id: ServerId::generate(),
        folder_id: None,
        name: "Lab Bastion".into(),
        host: "127.0.0.1".into(),
        port: 2221,
        username: Some("labuser".into()),
        identity_id: None,
        auth_method: Some(AuthMethod::Password),
        secret_ref: Some(password_ref),
        passphrase_ref: None,
        transport: TransportKind::DirectTcp,
        keepalive: KeepalivePolicy::default(),
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    ServerRepository::save(stores.as_ref(), &bastion)
        .await
        .expect("save bastion");

    let pool = SessionPool::new(PoolDependencies::new(
        stores.clone(),
        stores.clone(),
        stores.clone(),
        stores.clone(),
        Arc::new(TrustOnceVerifier),
    ));
    let session = pool
        .acquire(bastion.id, CancellationToken::new())
        .await
        .expect("connect to Docker OpenSSH");
    let runner: Arc<dyn CommandRunner> = Arc::new(PooledCommandRunner::new(session));
    let mut sampler = MonitorSampler::new(runner);
    let cancel = CancellationHandle::new();

    let baseline = sampler.sample_once(&cancel).await.expect("baseline round");
    assert!(
        matches!(baseline, SamplerRound::Baseline),
        "first round must be Baseline, got {baseline:?}"
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    let status = sampler.sample_once(&cancel).await.expect("status round");
    let SamplerRound::Status(sample) = status else {
        panic!("second round must be Status, got {status:?}");
    };
    assert!(
        !sample.system.hostname.is_empty(),
        "hostname must be probed"
    );
    assert!(
        !sample.system.os_release.is_empty(),
        "OS release must be probed"
    );
    assert!(
        (0.0..=100.0).contains(&sample.cpu.total_percent),
        "CPU percent out of range: {}",
        sample.cpu.total_percent
    );
    assert!(sample.memory.total_kib > 0, "memory total must be positive");
    assert!(!sample.disks.is_empty(), "root disk must be reported");
    assert!(
        sample.disks.iter().any(|disk| disk.mount_point == "/"),
        "root mount must be preserved: {:?}",
        sample
            .disks
            .iter()
            .map(|d| d.mount_point.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        !sample.network.is_empty(),
        "at least one interface expected"
    );
    assert!(
        !sample.processes.by_cpu.is_empty() || !sample.processes.by_memory.is_empty(),
        "top processes must be reported"
    );

    // The lab container has no nvidia-smi: GPU probing must disable itself.
    let mut gpu_unavailable = matches!(sampler.latest_gpu(), domain::model::GpuStatus::Unavailable);
    for _ in 0..4 {
        if gpu_unavailable {
            break;
        }
        match sampler.sample_once(&cancel).await {
            Ok(SamplerRound::Status(later)) => {
                gpu_unavailable = matches!(later.gpu, domain::model::GpuStatus::Unavailable);
            }
            Ok(_) => {}
            Err(error) => panic!("follow-up sampler round failed: {error}"),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gpu_unavailable, "GPU status must settle to Unavailable");
    assert!(
        !sampler.gpu_probes_enabled(),
        "GPU probes must stay disabled"
    );

    pool.shutdown().await;
}
