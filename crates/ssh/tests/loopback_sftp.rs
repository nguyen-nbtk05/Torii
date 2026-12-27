//! End-to-end SFTP over a pooled SSH session with a deterministic in-memory server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::model::{
    AuthMethod, HostKeyDecision, HostKeyId, HostKeyPrompt, HostKeyRecord, Identity, IdentityId,
    KeepalivePolicy, RemoteEntryKind, RemotePath, SecretKeyRef, SecretKind, ServerId,
    ServerProfile, TransferId, TransferProgress, TransportKind,
};
use domain::traits::{
    BoxFuture, CancellationSignal, HostKeyRepository, HostKeyVerifier, IdentityRepository,
    RemoteFileStore, SecretStore, ServerRepository, SshSessionHandle, TransferObserver,
};
use domain::{DomainError, DomainResult, SecretString};
use russh::keys::PrivateKey;
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File as Entry, FileAttributes, Handle, Name, OpenFlags, Packet, SftpHandle,
    SftpString, Status, StatusCode, Version,
};
use sha2::{Digest, Sha256};
use ssh::sftp::{SftpCancellation, SftpFileStore, TransferEvent, TransferQueue, TransferRequest};
use ssh::{PoolDependencies, PooledSession, ResolvedAuth, ResolvedCredentials, SessionPool};
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio_util::sync::CancellationToken;

struct EphemeralRepositories;

impl ServerRepository for EphemeralRepositories {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<ServerProfile>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn get<'a>(&'a self, _: ServerId) -> BoxFuture<'a, DomainResult<Option<ServerProfile>>> {
        Box::pin(async { Ok(None) })
    }
    fn save<'a>(&'a self, _: &'a ServerProfile) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _: ServerId) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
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

impl IdentityRepository for EphemeralRepositories {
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

impl SecretStore for EphemeralRepositories {
    fn get<'a>(&'a self, _: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<SecretString>> {
        Box::pin(async { Err(DomainError::SecretNotFound) })
    }
    fn set<'a>(&'a self, _: &'a SecretKeyRef, _: SecretString) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _: &'a SecretKeyRef) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn is_persistent(&self) -> bool {
        false
    }
}

impl HostKeyRepository for EphemeralRepositories {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<HostKeyRecord>>> {
        Box::pin(async { Ok(Vec::new()) })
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
    fn save_trusted<'a>(&'a self, _: &'a HostKeyRecord) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async { Ok(()) })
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

impl HostKeyVerifier for EphemeralRepositories {
    fn verify<'a>(&'a self, _: HostKeyPrompt) -> BoxFuture<'a, DomainResult<HostKeyDecision>> {
        Box::pin(async { Ok(HostKeyDecision::TrustOnce) })
    }
}

#[derive(Clone)]
enum NodeData {
    Directory,
    File(Vec<u8>),
    Symlink(String),
}

#[derive(Clone)]
struct Node {
    data: NodeData,
    permissions: u32,
}

impl Node {
    fn directory(permissions: u32) -> Self {
        Self {
            data: NodeData::Directory,
            permissions: 0o040000 | permissions,
        }
    }
    fn file(bytes: impl Into<Vec<u8>>, permissions: u32) -> Self {
        Self {
            data: NodeData::File(bytes.into()),
            permissions: 0o100000 | permissions,
        }
    }
    fn symlink(target: &str) -> Self {
        Self {
            data: NodeData::Symlink(target.into()),
            permissions: 0o120777,
        }
    }
    fn attrs(&self) -> FileAttributes {
        let size = match &self.data {
            NodeData::Directory => 0,
            NodeData::File(bytes) => bytes.len() as u64,
            NodeData::Symlink(target) => target.len() as u64,
        };
        FileAttributes {
            size: Some(size),
            permissions: Some(self.permissions),
            atime: Some(100),
            mtime: Some(100),
            ..FileAttributes::default()
        }
    }
}

struct Fixture {
    nodes: HashMap<String, Node>,
    posix_rename: bool,
    failing_write: bool,
    cancel_on_write: Option<CancellationToken>,
    malicious_entry: Option<String>,
    read_gate: Option<Arc<Semaphore>>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            nodes: HashMap::from([(String::from("/"), Node::directory(0o755))]),
            posix_rename: true,
            failing_write: false,
            cancel_on_write: None,
            malicious_entry: None,
            read_gate: None,
        }
    }
}

impl Fixture {
    fn lookup(&self, path: &str, follow: bool) -> Result<(String, &Node), StatusCode> {
        let mut current = path.to_owned();
        for _ in 0..64 {
            let node = self.nodes.get(&current).ok_or(StatusCode::NoSuchFile)?;
            match &node.data {
                NodeData::Symlink(target) if follow => current = target.clone(),
                _ => return Ok((current, node)),
            }
        }
        Err(StatusCode::Failure)
    }

    fn parent_writable(&self, path: &str) -> Result<(), StatusCode> {
        let parent = path
            .rsplit_once('/')
            .map(|(parent, _)| if parent.is_empty() { "/" } else { parent })
            .ok_or(StatusCode::NoSuchFile)?;
        let (_, node) = self.lookup(parent, true)?;
        if !matches!(node.data, NodeData::Directory) {
            return Err(StatusCode::Failure);
        }
        if node.permissions & 0o200 == 0 {
            return Err(StatusCode::PermissionDenied);
        }
        Ok(())
    }

    fn rename(&mut self, old: &str, new: &str, replace: bool) -> Result<(), StatusCode> {
        self.parent_writable(old)?;
        self.parent_writable(new)?;
        if !replace && self.nodes.contains_key(new) {
            return Err(StatusCode::Failure);
        }
        let node = self.nodes.remove(old).ok_or(StatusCode::NoSuchFile)?;
        self.nodes.insert(new.into(), node);
        Ok(())
    }
}

fn path(text: &SftpString) -> Result<String, StatusCode> {
    let value = text.to_str().map_err(|_| StatusCode::BadMessage)?;
    let value = if value.starts_with('/') {
        value.to_owned()
    } else {
        format!("/{value}")
    };
    RemotePath::new(value)
        .map(|path| path.to_string())
        .map_err(|_| StatusCode::BadMessage)
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "OK".into(),
        language_tag: "en-US".into(),
    }
}

struct OpenHandle {
    path: String,
    directory_read: bool,
}

struct SftpHandler {
    fixture: Arc<AsyncMutex<Fixture>>,
    handles: HashMap<SftpHandle, OpenHandle>,
    next_handle: u64,
}

impl SftpHandler {
    fn handle(&mut self, id: u32, path: String) -> Handle {
        self.next_handle += 1;
        let handle: SftpHandle = self.next_handle.to_be_bytes().to_vec().into();
        self.handles.insert(
            handle.clone(),
            OpenHandle {
                path,
                directory_read: false,
            },
        );
        Handle { id, handle }
    }

    fn handle_path(&self, handle: &SftpHandle) -> Result<String, StatusCode> {
        self.handles
            .get(handle)
            .map(|entry| entry.path.clone())
            .ok_or(StatusCode::Failure)
    }
}

impl russh_sftp::server::Handler for SftpHandler {
    type Error = StatusCode;
    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        if self.fixture.lock().await.posix_rename {
            version
                .extensions
                .insert("posix-rename@openssh.com".into(), "1".into());
        }
        Ok(version)
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut filename = path(&filename)?;
        {
            let mut fixture = self.fixture.lock().await;
            let exists = fixture.nodes.contains_key(&filename);
            if exists && flags.contains(OpenFlags::EXCLUDE) {
                return Err(StatusCode::Failure);
            }
            if !exists {
                if !flags.contains(OpenFlags::CREATE) {
                    return Err(StatusCode::NoSuchFile);
                }
                fixture.parent_writable(&filename)?;
                fixture.nodes.insert(
                    filename.clone(),
                    Node::file(Vec::new(), attrs.permissions.unwrap_or(0o644)),
                );
            } else {
                filename = fixture.lookup(&filename, true)?.0;
            }
            let node = fixture
                .nodes
                .get_mut(&filename)
                .ok_or(StatusCode::NoSuchFile)?;
            if flags.contains(OpenFlags::WRITE) && node.permissions & 0o200 == 0 {
                return Err(StatusCode::PermissionDenied);
            }
            if let NodeData::File(content) = &mut node.data {
                if flags.contains(OpenFlags::TRUNCATE) {
                    content.clear();
                }
            } else {
                return Err(StatusCode::Failure);
            }
        }
        Ok(self.handle(id, filename))
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        if self.handles.remove(&handle).is_none() {
            return Err(StatusCode::Failure);
        }
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let filename = self.handle_path(&handle)?;
        let gate = self.fixture.lock().await.read_gate.clone();
        if let Some(gate) = gate {
            gate.acquire()
                .await
                .map_err(|_| StatusCode::Failure)?
                .forget();
        }
        let fixture = self.fixture.lock().await;
        let node = fixture.nodes.get(&filename).ok_or(StatusCode::NoSuchFile)?;
        let NodeData::File(bytes) = &node.data else {
            return Err(StatusCode::Failure);
        };
        let offset = usize::try_from(offset).map_err(|_| StatusCode::Failure)?;
        if offset >= bytes.len() {
            return Err(StatusCode::Eof);
        }
        let end = offset.saturating_add(len as usize).min(bytes.len());
        Ok(Data {
            id,
            data: bytes[offset..end].to_vec(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let filename = self.handle_path(&handle)?;
        let mut fixture = self.fixture.lock().await;
        if filename.contains(".torii-tmp-") && fixture.failing_write {
            return Err(StatusCode::Failure);
        }
        let node = fixture
            .nodes
            .get_mut(&filename)
            .ok_or(StatusCode::NoSuchFile)?;
        let NodeData::File(bytes) = &mut node.data else {
            return Err(StatusCode::Failure);
        };
        let offset = usize::try_from(offset).map_err(|_| StatusCode::Failure)?;
        let end = offset.checked_add(data.len()).ok_or(StatusCode::Failure)?;
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        bytes[offset..end].copy_from_slice(&data);
        if let Some(cancel) = fixture.cancel_on_write.take() {
            cancel.cancel();
        }
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, filename: SftpString) -> Result<Attrs, Self::Error> {
        let fixture = self.fixture.lock().await;
        Ok(Attrs {
            id,
            attrs: fixture.lookup(&path(&filename)?, false)?.1.attrs(),
        })
    }

    async fn stat(&mut self, id: u32, filename: SftpString) -> Result<Attrs, Self::Error> {
        let fixture = self.fixture.lock().await;
        Ok(Attrs {
            id,
            attrs: fixture.lookup(&path(&filename)?, true)?.1.attrs(),
        })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        self.stat(id, self.handle_path(&handle)?.into()).await
    }

    async fn setstat(
        &mut self,
        id: u32,
        filename: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let mut fixture = self.fixture.lock().await;
        let node = fixture
            .nodes
            .get_mut(&path(&filename)?)
            .ok_or(StatusCode::NoSuchFile)?;
        if let Some(mode) = attrs.permissions {
            node.permissions = (node.permissions & 0o170000) | (mode & 0o7777);
        }
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, filename: SftpString) -> Result<Handle, Self::Error> {
        let filename = {
            let fixture = self.fixture.lock().await;
            let (filename, node) = fixture.lookup(&path(&filename)?, true)?;
            if !matches!(node.data, NodeData::Directory) {
                return Err(StatusCode::Failure);
            }
            filename
        };
        Ok(self.handle(id, filename))
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let opened = self.handles.get_mut(&handle).ok_or(StatusCode::Failure)?;
        if opened.directory_read {
            return Err(StatusCode::Eof);
        }
        opened.directory_read = true;
        let fixture = self.fixture.lock().await;
        if opened.path == "/malicious"
            && let Some(name) = &fixture.malicious_entry
        {
            return Ok(Name {
                id,
                files: vec![Entry::dummy(name.as_str())],
            });
        }
        let parent = RemotePath::new(&opened.path).unwrap();
        let mut files = Vec::new();
        for (name, node) in &fixture.nodes {
            let child = RemotePath::new(name).unwrap();
            if child.parent().as_ref() == Some(&parent) {
                files.push(Entry::new(child.file_name().unwrap(), node.attrs()));
            }
        }
        Ok(Name { id, files })
    }

    async fn realpath(&mut self, id: u32, filename: SftpString) -> Result<Name, Self::Error> {
        Ok(Name {
            id,
            files: vec![Entry::dummy(path(&filename)?)],
        })
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        let filename = path(&filename)?;
        let mut fixture = self.fixture.lock().await;
        fixture.parent_writable(&filename)?;
        let node = fixture.nodes.get(&filename).ok_or(StatusCode::NoSuchFile)?;
        if matches!(node.data, NodeData::Directory) {
            return Err(StatusCode::Failure);
        }
        fixture.nodes.remove(&filename);
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        filename: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let filename = path(&filename)?;
        let mut fixture = self.fixture.lock().await;
        fixture.parent_writable(&filename)?;
        if fixture.nodes.contains_key(&filename) {
            return Err(StatusCode::Failure);
        }
        fixture.nodes.insert(
            filename,
            Node::directory(attrs.permissions.unwrap_or(0o755)),
        );
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        let filename = path(&filename)?;
        let mut fixture = self.fixture.lock().await;
        fixture.parent_writable(&filename)?;
        let node = fixture.nodes.get(&filename).ok_or(StatusCode::NoSuchFile)?;
        if !matches!(node.data, NodeData::Directory)
            || fixture
                .nodes
                .keys()
                .any(|name| name.starts_with(&format!("{filename}/")))
        {
            return Err(StatusCode::Failure);
        }
        fixture.nodes.remove(&filename);
        Ok(ok(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        old: SftpString,
        new: SftpString,
    ) -> Result<Status, Self::Error> {
        self.fixture
            .lock()
            .await
            .rename(&path(&old)?, &path(&new)?, false)?;
        Ok(ok(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        if request != "posix-rename@openssh.com" {
            return Err(StatusCode::OpUnsupported);
        }
        fn read_string(data: &mut &[u8]) -> Result<SftpString, StatusCode> {
            let (length, rest) = data.split_at_checked(4).ok_or(StatusCode::BadMessage)?;
            let length =
                u32::from_be_bytes(length.try_into().map_err(|_| StatusCode::BadMessage)?) as usize;
            let (value, rest) = rest
                .split_at_checked(length)
                .ok_or(StatusCode::BadMessage)?;
            *data = rest;
            Ok(value.to_vec().into())
        }
        let mut input = data.as_slice();
        let old = read_string(&mut input)?;
        let new = read_string(&mut input)?;
        self.fixture
            .lock()
            .await
            .rename(&path(&old)?, &path(&new)?, true)?;
        Ok(Packet::Status(ok(id)))
    }

    async fn readlink(&mut self, id: u32, filename: SftpString) -> Result<Name, Self::Error> {
        let fixture = self.fixture.lock().await;
        let node = fixture.lookup(&path(&filename)?, false)?.1;
        let NodeData::Symlink(target) = &node.data else {
            return Err(StatusCode::Failure);
        };
        Ok(Name {
            id,
            files: vec![Entry::dummy(target.as_str())],
        })
    }
}

struct SshHandler {
    fixture: Arc<AsyncMutex<Fixture>>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl server::Handler for SshHandler {
    type Error = russh::Error;
    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == "tester" && password == "fixture" {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::Reject {
                proceed_with_methods: None,
                partial_success: false,
            })
        }
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp"
            && let Some(channel) = self.channels.remove(&id)
        {
            session.channel_success(id)?;
            russh_sftp::server::run(
                channel.into_stream(),
                SftpHandler {
                    fixture: self.fixture.clone(),
                    handles: HashMap::new(),
                    next_handle: 0,
                },
            )
            .await;
        } else {
            session.channel_failure(id)?;
        }
        Ok(())
    }
    async fn channel_eof(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.close(id)?;
        Ok(())
    }
}

struct Harness {
    fixture: Arc<AsyncMutex<Fixture>>,
    pool: SessionPool,
    session: PooledSession,
    store: SftpFileStore,
}

impl Harness {
    async fn new(fixture: Fixture) -> Self {
        let fixture = Arc::new(AsyncMutex::new(fixture));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = Arc::new(server::Config {
            keys: vec![PrivateKey::from(
                russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[42; 32]),
            )],
            inactivity_timeout: Some(Duration::from_secs(60)),
            ..Default::default()
        });
        let handler = SshHandler {
            fixture: fixture.clone(),
            channels: HashMap::new(),
        };
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let session = server::run_stream(config, stream, handler).await.unwrap();
            session.await.unwrap();
        });
        let repositories = Arc::new(EphemeralRepositories);
        let pool = SessionPool::new(PoolDependencies::new(
            repositories.clone(),
            repositories.clone(),
            repositories.clone(),
            repositories.clone(),
            repositories,
        ));
        let profile = ServerProfile {
            id: ServerId::generate(),
            folder_id: None,
            name: "SFTP fixture".into(),
            host: addr.ip().to_string(),
            port: addr.port(),
            username: Some("tester".into()),
            identity_id: None,
            auth_method: Some(AuthMethod::Password),
            secret_ref: Some(SecretKeyRef::generate(SecretKind::Password)),
            passphrase_ref: None,
            transport: TransportKind::DirectTcp,
            keepalive: KeepalivePolicy::default(),
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let credentials = ResolvedCredentials {
            username: "tester".into(),
            auth: ResolvedAuth::Password(SecretString::new("fixture")),
        };
        let session = pool
            .connect_ephemeral(&profile, &credentials, CancellationToken::new())
            .await
            .unwrap();
        let store = SftpFileStore::open(&session, CancellationToken::new())
            .await
            .unwrap();
        Self {
            fixture,
            pool,
            session,
            store,
        }
    }

    async fn assert_no_temps(&self) {
        assert!(
            self.fixture
                .lock()
                .await
                .nodes
                .keys()
                .all(|name| !name.contains(".torii-tmp-"))
        );
    }

    async fn shutdown(self) {
        self.pool.shutdown().await;
    }
}

struct Observer {
    id: TransferId,
    updates: Mutex<Vec<TransferProgress>>,
    cancel_after: Option<(u64, CancellationToken)>,
}

impl Observer {
    fn new() -> Self {
        Self {
            id: TransferId::generate(),
            updates: Mutex::new(Vec::new()),
            cancel_after: None,
        }
    }
    fn assert_monotonic(&self) {
        assert!(
            self.updates
                .lock()
                .unwrap()
                .windows(2)
                .all(
                    |pair| pair[0].bytes_transferred <= pair[1].bytes_transferred
                        && pair[0].files_completed <= pair[1].files_completed
                )
        );
    }
}

impl TransferObserver for Observer {
    fn transfer_id(&self) -> TransferId {
        self.id
    }
    fn progress(&self, update: TransferProgress) {
        if let Some((threshold, cancel)) = &self.cancel_after
            && update.bytes_transferred >= *threshold
        {
            cancel.cancel();
        }
        self.updates.lock().unwrap().push(update);
    }
    fn wait_ready<'a>(
        &'a self,
        cancel: &'a dyn CancellationSignal,
    ) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move { cancel.check() })
    }
}

fn remote(path: &str) -> RemotePath {
    RemotePath::new(path).unwrap()
}
fn signal() -> SftpCancellation {
    SftpCancellation(CancellationToken::new())
}

#[tokio::test]
async fn core_listing_symlink_metadata_and_atomic_save() {
    let mut fixture = Fixture::default();
    fixture
        .nodes
        .insert("/file.txt".into(), Node::file(b"old".to_vec(), 0o644));
    fixture
        .nodes
        .insert("/link".into(), Node::symlink("/file.txt"));
    fixture
        .nodes
        .insert("/readonly".into(), Node::directory(0o555));
    fixture
        .nodes
        .insert("/readonly/file".into(), Node::file(b"old".to_vec(), 0o644));
    let harness = Harness::new(fixture).await;
    let cancel = signal();
    let entries = harness.store.list_dir(&remote("/"), &cancel).await.unwrap();
    assert!(entries.iter().any(|entry| entry.name == "link"
        && entry.kind
            == RemoteEntryKind::Symlink {
                target: Some("/file.txt".into())
            }));
    assert!(
        harness
            .store
            .lstat(&remote("/link"), &cancel)
            .await
            .unwrap()
            .is_symlink
    );
    assert!(
        !harness
            .store
            .stat(&remote("/link"), &cancel)
            .await
            .unwrap()
            .is_symlink
    );
    assert!(matches!(
        harness
            .store
            .read_file_bytes(&remote("/link"), Some(2), &cancel)
            .await,
        Err(DomainError::RemoteFileTooLarge { .. })
    ));
    harness
        .store
        .write_file_atomic(&remote("/file.txt"), b"updated", Some(0o644), &cancel)
        .await
        .unwrap();
    assert_eq!(
        harness
            .store
            .read_file_bytes(&remote("/link"), Some(10), &cancel)
            .await
            .unwrap(),
        b"updated"
    );
    assert_eq!(
        harness
            .store
            .stat(&remote("/file.txt"), &cancel)
            .await
            .unwrap()
            .posix_mode
            .unwrap()
            & 0o777,
        0o644
    );
    assert!(matches!(
        harness
            .store
            .write_file_atomic(&remote("/link"), b"bad", None, &cancel)
            .await,
        Err(DomainError::AtomicWriteUnavailable { .. })
    ));
    assert!(matches!(
        harness
            .store
            .write_file_atomic(&remote("/readonly/file"), b"bad", None, &cancel)
            .await,
        Err(DomainError::AtomicWriteUnavailable { .. })
    ));
    harness
        .store
        .write_file_in_place(&remote("/readonly/file"), b"explicit", &cancel)
        .await
        .unwrap();
    assert_eq!(
        harness
            .store
            .read_file_bytes(&remote("/readonly/file"), None, &cancel)
            .await
            .unwrap(),
        b"explicit"
    );
    harness
        .store
        .write_file_atomic(&remote("/new"), b"new", None, &cancel)
        .await
        .unwrap();
    harness
        .store
        .rename(&remote("/new"), &remote("/renamed"), &cancel)
        .await
        .unwrap();
    harness
        .store
        .remove_file(&remote("/renamed"), &cancel)
        .await
        .unwrap();
    harness.assert_no_temps().await;
    let other_store = SftpFileStore::open(&harness.session, CancellationToken::new())
        .await
        .unwrap();
    drop(other_store);
    assert!(harness.session.is_alive());
    harness.shutdown().await;
}

#[tokio::test]
async fn atomic_failure_cancel_and_unsupported_extension_leave_original_intact() {
    let mut fixture = Fixture {
        posix_rename: false,
        ..Fixture::default()
    };
    fixture
        .nodes
        .insert("/file".into(), Node::file(b"old".to_vec(), 0o644));
    let harness = Harness::new(fixture).await;
    assert!(matches!(
        harness
            .store
            .write_file_atomic(&remote("/file"), b"updated", None, &signal())
            .await,
        Err(DomainError::AtomicWriteUnavailable { .. })
    ));
    harness.assert_no_temps().await;
    harness.fixture.lock().await.failing_write = true;
    assert!(
        harness
            .store
            .write_file_atomic(&remote("/file"), b"error", None, &signal())
            .await
            .is_err()
    );
    harness.assert_no_temps().await;
    let canceled = CancellationToken::new();
    {
        let mut fixture = harness.fixture.lock().await;
        fixture.failing_write = false;
        fixture.cancel_on_write = Some(canceled.clone());
    }
    let result = harness
        .store
        .write_file_atomic(
            &remote("/file"),
            &vec![7; 256 * 1024],
            None,
            &SftpCancellation(canceled),
        )
        .await;
    assert_eq!(result, Err(DomainError::Cancelled));
    harness.assert_no_temps().await;
    assert_eq!(
        harness
            .store
            .read_file_bytes(&remote("/file"), None, &signal())
            .await
            .unwrap(),
        b"old"
    );
    harness.shutdown().await;
}

#[tokio::test]
async fn large_transfer_sha_parity_and_cancel_cleans_partial_local_file() {
    let harness = Harness::new(Fixture::default()).await;
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("source.bin");
    let target = local.path().join("target.bin");
    let bytes: Vec<u8> = (0..4 * 1024 * 1024)
        .map(|offset| (offset % 251) as u8)
        .collect();
    tokio::fs::write(&source, &bytes).await.unwrap();
    let upload = Observer::new();
    let download = Observer::new();
    assert_eq!(
        harness
            .store
            .upload_file(&source, &remote("/large"), &upload, &signal())
            .await
            .unwrap()
            .bytes_transferred,
        bytes.len() as u64
    );
    assert_eq!(
        harness
            .store
            .download_file(&remote("/large"), &target, &download, &signal())
            .await
            .unwrap()
            .bytes_transferred,
        bytes.len() as u64
    );
    assert_eq!(
        Sha256::digest(tokio::fs::read(&target).await.unwrap()),
        Sha256::digest(&bytes)
    );
    upload.assert_monotonic();
    download.assert_monotonic();
    let canceled = CancellationToken::new();
    let partial = local.path().join("partial.bin");
    let cancel_observer = Observer {
        cancel_after: Some((128 * 1024, canceled.clone())),
        ..Observer::new()
    };
    assert_eq!(
        harness
            .store
            .download_file(
                &remote("/large"),
                &partial,
                &cancel_observer,
                &SftpCancellation(canceled)
            )
            .await,
        Err(DomainError::Cancelled)
    );
    assert!(!partial.exists());
    assert!(std::fs::read_dir(local.path()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".torii-tmp-")
    }));
    harness.shutdown().await;
}

#[tokio::test]
async fn recursive_walk_rejects_malicious_names_and_depth_preserves_symlink_target() {
    let mut fixture = Fixture::default();
    fixture
        .nodes
        .insert("/outside".into(), Node::file(b"untouched".to_vec(), 0o644));
    fixture.nodes.insert("/tree".into(), Node::directory(0o755));
    fixture
        .nodes
        .insert("/tree/inside".into(), Node::file(b"inside".to_vec(), 0o644));
    fixture
        .nodes
        .insert("/tree/link".into(), Node::symlink("/outside"));
    fixture
        .nodes
        .insert("/malicious".into(), Node::directory(0o755));
    let mut deep = String::from("/deep");
    fixture.nodes.insert(deep.clone(), Node::directory(0o755));
    for _ in 0..65 {
        deep.push_str("/child");
        fixture.nodes.insert(deep.clone(), Node::directory(0o755));
    }
    let harness = Harness::new(fixture).await;
    let local = tempfile::tempdir().unwrap();
    let tree = local.path().join("tree");
    let summary = harness
        .store
        .download_recursive(&remote("/tree"), &tree, &Observer::new(), &signal())
        .await
        .unwrap();
    assert_eq!(summary.symlinks_skipped, 1);
    assert_eq!(summary.files_completed, 1);
    assert!(!tree.join("link").exists());
    assert_eq!(
        tokio::fs::read(tree.join("inside")).await.unwrap(),
        b"inside"
    );
    harness
        .store
        .remove_dir_recursive(&remote("/tree"), &signal())
        .await
        .unwrap();
    assert_eq!(
        harness
            .store
            .read_file_bytes(&remote("/outside"), None, &signal())
            .await
            .unwrap(),
        b"untouched"
    );
    assert!(matches!(
        harness.store.lstat(&remote("/tree"), &signal()).await,
        Err(DomainError::NotFound(_))
    ));
    for name in ["../escape", "..\\escape", "CON"] {
        harness.fixture.lock().await.malicious_entry = Some(name.into());
        let dest = local.path().join("malicious");
        assert!(matches!(
            harness
                .store
                .download_recursive(&remote("/malicious"), &dest, &Observer::new(), &signal())
                .await,
            Err(DomainError::PathTraversalRejected(_))
        ));
        assert!(!dest.exists());
        assert!(!local.path().join("escape").exists());
    }
    assert!(matches!(
        harness
            .store
            .download_recursive(
                &remote("/deep"),
                &local.path().join("deep"),
                &Observer::new(),
                &signal()
            )
            .await,
        Err(DomainError::Validation(_))
    ));
    // Upload recursive skips symlinks wherever symlink creation is supported on the host.
    let link = tree.join("local-link");
    #[cfg(unix)]
    let link_created = std::os::unix::fs::symlink(tree.join("inside"), &link).is_ok();
    #[cfg(windows)]
    let link_created = std::os::windows::fs::symlink_file(tree.join("inside"), &link).is_ok();
    let summary = harness
        .store
        .upload_recursive(&tree, &remote("/uploaded"), &Observer::new(), &signal())
        .await
        .unwrap();
    assert_eq!(summary.symlinks_skipped, u64::from(link_created));
    assert_eq!(summary.files_completed, 1);
    harness.shutdown().await;
}

#[tokio::test]
async fn queue_enforces_three_active_jobs_and_cancel_wakes_paused_or_pending_jobs() {
    let gate = Arc::new(Semaphore::new(0));
    let mut fixture = Fixture {
        read_gate: Some(gate.clone()),
        ..Fixture::default()
    };
    fixture
        .nodes
        .insert("/file".into(), Node::file(vec![42; 1024], 0o644));
    let harness = Harness::new(fixture).await;
    let local = tempfile::tempdir().unwrap();
    let queue = TransferQueue::new();
    let mut jobs = Vec::new();
    for index in 0..4 {
        jobs.push(
            queue
                .enqueue(
                    harness.store.clone(),
                    TransferRequest::Download {
                        remote: remote("/file"),
                        local: local.path().join(format!("file-{index}")),
                        recursive: false,
                    },
                )
                .unwrap(),
        );
    }
    for (_, receiver) in &mut jobs[..3] {
        assert!(matches!(
            receiver.recv().await.unwrap(),
            TransferEvent::Queued { .. }
        ));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), receiver.recv())
                .await
                .unwrap()
                .unwrap(),
            TransferEvent::Running { .. }
        ));
    }
    assert!(matches!(
        jobs[3].1.recv().await.unwrap(),
        TransferEvent::Queued { .. }
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), jobs[3].1.recv())
            .await
            .is_err()
    );
    queue.cancel(jobs[3].0).unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), jobs[3].1.recv())
            .await
            .unwrap()
            .unwrap(),
        TransferEvent::Cancelled { .. }
    ));
    queue.pause(jobs[0].0).unwrap();
    queue.cancel(jobs[0].0).unwrap();
    gate.add_permits(256);
    for (index, (_, receiver)) in jobs[..3].iter_mut().enumerate() {
        let mut saw_terminal = false;
        while let Some(event) = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
            .await
            .unwrap()
        {
            match event {
                TransferEvent::Cancelled { .. } => {
                    assert_eq!(index, 0);
                    saw_terminal = true;
                    break;
                }
                TransferEvent::Completed { .. } => {
                    assert_ne!(index, 0);
                    saw_terminal = true;
                    break;
                }
                TransferEvent::Failed { error, .. } => panic!("transfer failed: {error}"),
                _ => {}
            }
        }
        assert!(
            saw_terminal,
            "event channel closed before terminal event for job {index}"
        );
    }
    assert!(!local.path().join("file-0").exists());
    assert!(local.path().join("file-1").exists());
    assert!(local.path().join("file-2").exists());
    harness.shutdown().await;
}
