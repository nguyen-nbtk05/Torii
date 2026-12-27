//! Split non-blocking local PTY session over `portable-pty`.
//!
//! A dedicated blocking reader thread pumps shell output into the bounded
//! terminal queue, a dedicated writer/control thread owns PTY writes, resize,
//! and close, and a blocking `child.wait()` watcher tracks shell termination
//! independently of PTY reader EOF (a background descendant may retain the
//! slave handle).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use bytes::Bytes;
use domain::model::LocalPtyConfig;
use domain::traits::BoxFuture;
use domain::{DomainError, DomainResult};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::emulator::backpressure::OutputSender;

type SharedMaster = Mutex<Option<Box<dyn MasterPty + Send>>>;
type SharedKiller = Mutex<Option<Box<dyn ChildKiller + Send + Sync>>>;

const CLOSE_GRACE_WINDOW: Duration = Duration::from_millis(150);
const FLAG_EXITED: u8 = 0b001;
const FLAG_WRITER_DONE: u8 = 0b010;
const FLAG_READER_DONE: u8 = 0b100;
const FLAG_ALL_CLEANUP: u8 = FLAG_EXITED | FLAG_WRITER_DONE | FLAG_READER_DONE;

struct PtyShared {
    master: SharedMaster,
    killer: SharedKiller,
    #[cfg(unix)]
    child_pid: Option<u32>,
    #[cfg(unix)]
    foreground_pgid: Mutex<Option<i32>>,
    #[cfg(unix)]
    wake_write: Mutex<Option<std::fs::File>>,
    control_tx: Mutex<Option<mpsc::Sender<LocalPtyControl>>>,
    terminated: AtomicBool,
    cleanup_flags: AtomicU8,
    exit_code: Mutex<Option<i32>>,
    error: Mutex<Option<String>>,
    exit_cond: (Mutex<bool>, Condvar),
    exit_notify: tokio::sync::Notify,
    cleanup_notify: tokio::sync::Notify,
}

impl PtyShared {
    fn is_exited(&self) -> bool {
        self.cleanup_flags.load(Ordering::Acquire) & FLAG_EXITED != 0
    }

    fn is_running(&self) -> bool {
        !self.is_exited()
    }

    fn poll_exit_status(&self) -> Option<i32> {
        if !self.is_exited() {
            return None;
        }
        self.exit_code.lock().ok().and_then(|guard| *guard)
    }

    fn is_cleanup_done(&self) -> bool {
        self.cleanup_flags.load(Ordering::Acquire) == FLAG_ALL_CLEANUP
    }

    fn mark_cleanup_flag(&self, bit: u8) {
        if (self.cleanup_flags.fetch_or(bit, Ordering::AcqRel) | bit) == FLAG_ALL_CLEANUP {
            self.cleanup_notify.notify_waiters();
        }
    }

    fn record_error(&self, message: String) {
        if let Ok(mut guard) = self.error.lock() {
            *guard = Some(message);
        }
    }

    fn request_close(&self) {
        if self.terminated.swap(true, Ordering::AcqRel) {
            return;
        }
        #[cfg(unix)]
        if let Ok(mut guard) = self.wake_write.lock() {
            drop(guard.take());
        }
        if let Ok(guard) = self.control_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            drop(tx.send(LocalPtyControl::Close));
        }
    }

    fn close_master_and_kill_child(&self) {
        self.terminated.store(true, Ordering::Release);
        #[cfg(unix)]
        if let Ok(mut guard) = self.wake_write.lock() {
            drop(guard.take());
        }
        #[cfg(unix)]
        let fg_pgid = self
            .foreground_pgid
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Ok(mut guard) = self.master.lock() {
            drop(guard.take());
        }

        // Wait briefly for the child to exit cleanly after EOF/master close before forcing kill.
        if !self.is_exited()
            && let Ok(done) = self.exit_cond.0.lock()
        {
            let _wait_result =
                self.exit_cond
                    .1
                    .wait_timeout_while(done, CLOSE_GRACE_WINDOW, |exited| !*exited);
        }

        if !self.is_exited() {
            #[cfg(unix)]
            {
                if let Some(pid) = self.child_pid
                    && let Ok(pgid) = i32::try_from(pid)
                    && pgid > 0
                {
                    unsafe {
                        libc::kill(-pgid, libc::SIGHUP);
                    }
                    if let Some(fg) = fg_pgid
                        && fg > 0
                        && fg != pgid
                    {
                        unsafe {
                            libc::kill(-fg, libc::SIGHUP);
                        }
                    }
                }
            }
            if let Ok(mut guard) = self.killer.lock()
                && let Some(mut killer) = guard.take()
            {
                match killer.kill() {
                    Ok(()) => {}
                    Err(error) => {
                        if self.is_running() {
                            self.record_error(format!("failed to terminate local shell: {error}"));
                        }
                    }
                }
            }
        }
    }
}

/// Control messages processed by the dedicated PTY writer thread.
#[derive(Debug)]
pub enum LocalPtyControl {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close,
}

/// Write/control half of a local PTY session; all calls stay non-blocking.
pub struct LocalPtyWriter {
    tx: mpsc::Sender<LocalPtyControl>,
    shared: Arc<PtyShared>,
}

impl Drop for LocalPtyWriter {
    fn drop(&mut self) {
        self.shared.request_close();
    }
}

impl LocalPtyWriter {
    pub fn write_input(&self, bytes: &[u8]) -> DomainResult<()> {
        if self.shared.is_exited() {
            return Err(DomainError::PtyIo("local shell has exited".into()));
        }
        self.tx
            .send(LocalPtyControl::Write(bytes.to_vec()))
            .map_err(|_| DomainError::PtyIo("local PTY writer thread closed".into()))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> DomainResult<()> {
        if cols == 0 || rows == 0 {
            return Err(DomainError::Validation(
                "local PTY dimensions must be non-zero".into(),
            ));
        }
        self.tx
            .send(LocalPtyControl::Resize { cols, rows })
            .map_err(|_| DomainError::PtyIo("local PTY writer thread closed".into()))
    }

    /// Request clean teardown: drop the master side and terminate the shell.
    pub fn close(&self) -> DomainResult<()> {
        self.shared.request_close();
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.shared.is_running()
    }

    pub fn poll_exit_status(&self) -> Option<i32> {
        self.shared.poll_exit_status()
    }
}

/// Read-monitor half of a local PTY session (output itself flows through the
/// bounded queue supplied at spawn time).
pub struct LocalPtyReader {
    shared: Arc<PtyShared>,
}

impl LocalPtyReader {
    pub fn is_running(&self) -> bool {
        self.shared.is_running()
    }

    /// Return the shell exit code once the exit watcher observes termination.
    pub fn poll_exit_status(&self) -> Option<i32> {
        self.shared.poll_exit_status()
    }

    /// Wait asynchronously until the shell process exits without polling timers.
    pub async fn wait_exit(&self) -> Option<i32> {
        loop {
            let notified = self.shared.exit_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.shared.is_exited() {
                return self.poll_exit_status();
            }
            notified.await;
        }
    }

    /// Take the latest recorded PTY error, clearing it from the session.
    pub fn take_error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }
}

/// Split local PTY session: reader monitor plus writer/control handle.
pub struct LocalPtySession {
    reader: LocalPtyReader,
    writer: LocalPtyWriter,
}

impl LocalPtySession {
    /// Spawn a local shell PTY, pumping output into `output`.
    pub fn spawn(config: &LocalPtyConfig, output: OutputSender) -> DomainResult<Self> {
        spawn_local_pty(config, output)
    }

    pub fn split(self) -> (LocalPtyReader, LocalPtyWriter) {
        (self.reader, self.writer)
    }

    pub fn reader(&self) -> &LocalPtyReader {
        &self.reader
    }

    pub fn writer(&self) -> &LocalPtyWriter {
        &self.writer
    }

    pub fn write_input(&self, bytes: &[u8]) -> DomainResult<()> {
        self.writer.write_input(bytes)
    }

    pub fn resize(&self, cols: u16, rows: u16) -> DomainResult<()> {
        self.writer.resize(cols, rows)
    }

    pub fn close(&self) -> DomainResult<()> {
        self.writer.close()
    }

    pub fn poll_exit_status(&self) -> Option<i32> {
        self.reader.poll_exit_status()
    }

    pub fn is_running(&self) -> bool {
        self.reader.is_running()
    }
}

/// Registry tracking active local PTY sessions for bounded shutdown reaping.
#[derive(Clone, Default)]
pub struct LocalPtyRegistry {
    sessions: Arc<Mutex<HashMap<u64, Arc<PtyShared>>>>,
    next_id: Arc<AtomicU64>,
    shutting_down: Arc<AtomicBool>,
}

impl LocalPtyRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawn a local PTY session and register its handle for shutdown reaping.
    pub fn spawn(
        &self,
        config: &LocalPtyConfig,
        output: OutputSender,
    ) -> DomainResult<LocalPtySession> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(DomainError::Cancelled);
        }
        let session = spawn_local_pty(config, output)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut guard) = self.sessions.lock() {
            if self.shutting_down.load(Ordering::Acquire) {
                drop(guard);
                session.reader.shared.request_close();
                return Err(DomainError::Cancelled);
            }
            guard.retain(|_, shared| !shared.is_cleanup_done());
            guard.insert(id, session.reader.shared.clone());
        }
        Ok(session)
    }

    /// Close all active local PTY sessions and wait up to `timeout` for
    /// child reaping and reader/writer teardown to finish.
    pub async fn shutdown(&self, timeout: Duration) {
        self.shutting_down.store(true, Ordering::Release);
        let handles: Vec<Arc<PtyShared>> = match self.sessions.lock() {
            Ok(mut guard) => guard.drain().map(|(_, shared)| shared).collect(),
            Err(_) => return,
        };
        for shared in &handles {
            shared.request_close();
        }
        let deadline = tokio::time::Instant::now() + timeout;
        for shared in handles {
            loop {
                let notified = shared.cleanup_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if shared.is_cleanup_done() {
                    break;
                }
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return;
                }
                if tokio::time::timeout(remaining, notified).await.is_err() {
                    return;
                }
            }
        }
    }
}

struct ThreadWaker(std::thread::Thread);

impl std::task::Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F>(future: F) -> F::Output
where
    F: std::future::Future,
{
    let waker = std::task::Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            std::task::Poll::Ready(value) => return value,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}

fn send_chunk_blocking(
    sender: &OutputSender,
    chunk: Bytes,
    runtime: &Option<tokio::runtime::Handle>,
) -> DomainResult<()> {
    match runtime {
        Some(handle) => handle.block_on(sender.send_chunk(chunk)),
        None => block_on(sender.send_chunk(chunk)),
    }
}

fn reap_on_spawn_failure(mut child: Box<dyn Child + Send + Sync>) {
    drop(child.kill());
    drop(child.wait());
}

#[cfg(unix)]
fn create_wakeup_pipe() -> std::io::Result<(std::fs::File, std::fs::File)> {
    use std::os::fd::FromRawFd;

    let mut fds = [-1 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let read_file = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let write_file = unsafe { std::fs::File::from_raw_fd(fds[1]) };
    for fd in [fds[0], fds[1]] {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags != -1 {
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
    Ok((read_file, write_file))
}

#[cfg(unix)]
fn clone_unix_master_reader(master: &dyn MasterPty) -> DomainResult<std::fs::File> {
    use std::os::fd::BorrowedFd;

    let raw_fd = master
        .as_raw_fd()
        .ok_or_else(|| DomainError::PtySpawnFailed("PTY master has no file descriptor".into()))?;
    let owned = unsafe { BorrowedFd::borrow_raw(raw_fd) }
        .try_clone_to_owned()
        .map_err(|error| {
            DomainError::PtySpawnFailed(format!("failed to dup PTY reader: {error}"))
        })?;
    Ok(std::fs::File::from(owned))
}

/// Spawn a local shell behind a cross-platform PTY pair.
///
/// The slave handle is dropped immediately in the parent after spawning the
/// child on all platforms so the parent never retains the slave open.
pub fn spawn_local_pty(
    config: &LocalPtyConfig,
    output: OutputSender,
) -> DomainResult<LocalPtySession> {
    config.validate().map_err(|error| match error {
        DomainError::Validation(message) => DomainError::PtySpawnFailed(message),
        other => other,
    })?;
    let runtime = tokio::runtime::Handle::try_current().ok();

    let pair = native_pty_system()
        .openpty(PtySize {
            rows: config.rows,
            cols: config.cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| DomainError::PtySpawnFailed(format!("failed to open PTY: {error}")))?;

    let mut command = CommandBuilder::new(&config.program);
    command.args(&config.args);
    if let Some(working_dir) = &config.working_dir {
        command.cwd(working_dir);
    }
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    for (key, value) in &config.env {
        command.env(key, value);
    }

    let portable_pty::PtyPair { master, slave } = pair;
    let child = slave.spawn_command(command).map_err(|error| {
        DomainError::PtySpawnFailed(format!("failed to spawn local shell: {error}"))
    })?;
    drop(slave);

    let killer = child.clone_killer();
    #[cfg(unix)]
    let child_pid = child.process_id();
    #[cfg(unix)]
    let initial_fg_pgid = master.process_group_leader();

    #[cfg(unix)]
    let (mut pty_reader, wake_read, wake_write) = match clone_unix_master_reader(master.as_ref()) {
        Ok(file) => match create_wakeup_pipe() {
            Ok((read_end, write_end)) => (file, read_end, write_end),
            Err(error) => {
                drop(file);
                drop(master);
                reap_on_spawn_failure(child);
                return Err(DomainError::PtySpawnFailed(format!(
                    "failed to open PTY wakeup pipe: {error}"
                )));
            }
        },
        Err(error) => {
            drop(master);
            reap_on_spawn_failure(child);
            return Err(error);
        }
    };
    #[cfg(not(unix))]
    let mut reader = match master.try_clone_reader() {
        Ok(reader) => reader,
        Err(error) => {
            drop(master);
            reap_on_spawn_failure(child);
            return Err(DomainError::PtySpawnFailed(format!(
                "failed to clone PTY reader: {error}"
            )));
        }
    };

    let writer = match master.take_writer() {
        Ok(writer) => writer,
        Err(error) => {
            drop(master);
            reap_on_spawn_failure(child);
            return Err(DomainError::PtySpawnFailed(format!(
                "failed to take PTY writer: {error}"
            )));
        }
    };

    let (control_tx, control_rx) = mpsc::channel::<LocalPtyControl>();
    let shared = Arc::new(PtyShared {
        master: Mutex::new(Some(master)),
        killer: Mutex::new(Some(killer)),
        #[cfg(unix)]
        child_pid,
        #[cfg(unix)]
        foreground_pgid: Mutex::new(initial_fg_pgid),
        #[cfg(unix)]
        wake_write: Mutex::new(Some(wake_write)),
        control_tx: Mutex::new(Some(control_tx.clone())),
        terminated: AtomicBool::new(false),
        cleanup_flags: AtomicU8::new(0),
        exit_code: Mutex::new(None),
        error: Mutex::new(None),
        exit_cond: (Mutex::new(false), Condvar::new()),
        exit_notify: tokio::sync::Notify::new(),
        cleanup_notify: tokio::sync::Notify::new(),
    });

    // Reader thread: pump bounded chunks into the terminal output queue.
    {
        let shared_reader = shared.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 16 * 1024];
            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd;
                let mut poll_fds = [
                    libc::pollfd {
                        fd: pty_reader.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_read.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                loop {
                    if shared_reader.terminated.load(Ordering::Acquire) {
                        break;
                    }
                    poll_fds[0].revents = 0;
                    poll_fds[1].revents = 0;
                    let ready = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, -1) };
                    if ready < 0 {
                        let error = std::io::Error::last_os_error();
                        if error.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        if shared_reader.is_running()
                            && !shared_reader.terminated.load(Ordering::Acquire)
                        {
                            shared_reader.record_error(format!("local PTY poll failed: {error}"));
                        }
                        break;
                    }
                    if poll_fds[1].revents != 0 || shared_reader.terminated.load(Ordering::Acquire)
                    {
                        break;
                    }
                    if poll_fds[0].revents != 0 {
                        match pty_reader.read(&mut buffer) {
                            Ok(0) => break,
                            Ok(count) => {
                                let chunk = Bytes::copy_from_slice(&buffer[..count]);
                                if send_chunk_blocking(&output, chunk, &runtime).is_err() {
                                    break;
                                }
                            }
                            Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                                continue;
                            }
                            Err(error) => {
                                if shared_reader.is_running()
                                    && !shared_reader.terminated.load(Ordering::Acquire)
                                {
                                    shared_reader
                                        .record_error(format!("local PTY read failed: {error}"));
                                }
                                break;
                            }
                        }
                    }
                }
                drop(pty_reader);
                drop(wake_read);
            }
            #[cfg(not(unix))]
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        let chunk = Bytes::copy_from_slice(&buffer[..count]);
                        if send_chunk_blocking(&output, chunk, &runtime).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        if shared_reader.is_running()
                            && !shared_reader.terminated.load(Ordering::Acquire)
                        {
                            shared_reader.record_error(format!("local PTY read failed: {error}"));
                        }
                        break;
                    }
                }
            }
            shared_reader.mark_cleanup_flag(FLAG_READER_DONE);
        });
    }

    // Exit watcher thread: block on `child.wait()` so shell exit is detected
    // promptly and reaped cleanly even when a descendant retains the slave PTY.
    {
        let shared_watcher = shared.clone();
        std::thread::spawn(move || {
            let mut child = child;
            let code = match child.wait() {
                Ok(status) => Some(status.exit_code() as i32),
                Err(error) => {
                    shared_watcher.record_error(format!("local PTY wait failed: {error}"));
                    None
                }
            };
            if let Ok(mut slot) = shared_watcher.exit_code.lock() {
                *slot = code;
            }
            if let Ok(mut guard) = shared_watcher.killer.lock() {
                drop(guard.take());
            }
            shared_watcher.mark_cleanup_flag(FLAG_EXITED);
            if let Ok(mut done) = shared_watcher.exit_cond.0.lock() {
                *done = true;
                shared_watcher.exit_cond.1.notify_all();
            }
            shared_watcher.exit_notify.notify_waiters();
        });
    }

    // Writer/control thread: owns writes, resize, and close sequencing.
    {
        let shared_writer = shared.clone();
        std::thread::spawn(move || {
            let mut writer_slot = Some(writer);
            while let Ok(control) = control_rx.recv() {
                match control {
                    LocalPtyControl::Write(bytes) => {
                        if let Some(active_writer) = writer_slot.as_mut()
                            && let Err(error) = active_writer
                                .write_all(&bytes)
                                .and_then(|()| active_writer.flush())
                        {
                            shared_writer.record_error(format!("local PTY write failed: {error}"));
                            break;
                        }
                    }
                    LocalPtyControl::Resize { cols, rows } => {
                        let size = PtySize {
                            rows,
                            cols,
                            pixel_width: 0,
                            pixel_height: 0,
                        };
                        let failed = match shared_writer.master.lock() {
                            Ok(guard) => match guard.as_ref() {
                                Some(master) => {
                                    #[cfg(unix)]
                                    if let Some(fg) = master.process_group_leader()
                                        && let Ok(mut slot) = shared_writer.foreground_pgid.lock()
                                    {
                                        *slot = Some(fg);
                                    }
                                    master.resize(size).err()
                                }
                                None => None,
                            },
                            Err(_) => None,
                        };
                        if let Some(error) = failed {
                            shared_writer.record_error(format!("local PTY resize failed: {error}"));
                        }
                    }
                    LocalPtyControl::Close => break,
                }
            }
            // Drop the writer before dropping master so no dup master fd survives close.
            drop(writer_slot.take());
            shared_writer.close_master_and_kill_child();
            if let Ok(mut guard) = shared_writer.control_tx.lock() {
                drop(guard.take());
            }
            shared_writer.mark_cleanup_flag(FLAG_WRITER_DONE);
        });
    }

    Ok(LocalPtySession {
        reader: LocalPtyReader {
            shared: shared.clone(),
        },
        writer: LocalPtyWriter {
            tx: control_tx,
            shared,
        },
    })
}

/// Async `TerminalResize`-style helper kept for callers that prefer futures.
pub fn local_pty_resize<'a>(
    writer: &'a LocalPtyWriter,
    cols: u16,
    rows: u16,
) -> BoxFuture<'a, DomainResult<()>> {
    Box::pin(async move { writer.resize(cols, rows) })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use domain::model::LocalPtyConfig;

    use super::*;
    use crate::bounded_output_channel;
    use crate::emulator::backpressure::{
        DEFAULT_OUTPUT_BYTE_CEILING, DEFAULT_OUTPUT_QUEUE_CAPACITY,
    };

    fn shell_config(args: Vec<String>) -> LocalPtyConfig {
        #[cfg(windows)]
        let program = "cmd.exe";
        #[cfg(not(windows))]
        let program = "/bin/sh";
        config_for(program, args)
    }

    fn config_for(program: &str, args: Vec<String>) -> LocalPtyConfig {
        LocalPtyConfig {
            program: program.into(),
            args,
            cols: 80,
            rows: 24,
            working_dir: None,
            env: Default::default(),
        }
    }

    async fn collect_until(
        receiver: &mut crate::emulator::backpressure::OutputReceiver,
        needle: &[u8],
        timeout: Duration,
        writer: Option<&LocalPtyWriter>,
    ) -> Vec<u8> {
        let mut collected = Vec::new();
        let mut cursor_responded = false;
        let deadline = tokio::time::Instant::now() + timeout;
        while !collected.windows(needle.len()).any(|w| w == needle) {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, receiver.recv_batch(64)).await {
                Ok(Some(batch)) => {
                    for chunk in batch {
                        collected.extend_from_slice(&chunk);
                    }
                    // ConPTY shells may wait for a cursor-position report
                    // (ESC[6n) before producing output; the desktop engine
                    // answers this via pty_writes, the test answers directly.
                    if !cursor_responded
                        && collected.windows(4).any(|w| w == b"\x1b[6n")
                        && let Some(writer) = writer
                    {
                        cursor_responded = true;
                        drop(writer.write_input(b"\x1b[1;1R"));
                    }
                }
                _ => break,
            }
        }
        collected
    }

    async fn wait_for_cleanup(reader: &LocalPtyReader, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = reader.shared.cleanup_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if reader.shared.is_cleanup_done() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return false;
            }
        }
    }

    #[tokio::test]
    async fn spawn_shell_echoes_output_and_exits_cleanly() {
        #[cfg(windows)]
        let config = config_for(
            "cmd.exe",
            vec!["/C".to_string(), "echo torii-pty-ok".to_string()],
        );
        #[cfg(not(windows))]
        let config = shell_config(vec!["-c".to_string(), "printf torii-pty-ok".to_string()]);
        let (sender, mut receiver) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        let session = spawn_local_pty(&config, sender).expect("spawn local PTY");
        let (reader, writer) = session.split();
        let collected = collect_until(
            &mut receiver,
            b"torii-pty-ok",
            Duration::from_secs(5),
            Some(&writer),
        )
        .await;
        assert!(
            collected
                .windows(b"torii-pty-ok".len())
                .any(|w| w == b"torii-pty-ok"),
            "expected echoed output, got {:?}",
            String::from_utf8_lossy(&collected)
        );
        let code = tokio::time::timeout(Duration::from_secs(5), reader.wait_exit())
            .await
            .expect("shell exit observed")
            .expect("exit code");
        assert_eq!(code, 0);
        drop(writer.close());
        assert!(wait_for_cleanup(&reader, Duration::from_secs(2)).await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_exit_detected_while_descendant_retains_slave() {
        // Keep stdout/stderr attached to the slave PTY so `sleep 5` retains open slave fds.
        let args = vec![
            "-c".to_string(),
            "sleep 5 & printf torii-pty-ok".to_string(),
        ];
        let (sender, mut receiver) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        let session = spawn_local_pty(&shell_config(args), sender).expect("spawn local PTY");
        let (reader, writer) = session.split();
        let collected = collect_until(
            &mut receiver,
            b"torii-pty-ok",
            Duration::from_secs(5),
            Some(&writer),
        )
        .await;
        assert!(
            collected
                .windows(b"torii-pty-ok".len())
                .any(|w| w == b"torii-pty-ok"),
            "expected echoed output"
        );
        let started = Instant::now();
        let code = tokio::time::timeout(Duration::from_millis(1500), reader.wait_exit())
            .await
            .expect("prompt exit detection")
            .expect("exit code");
        assert_eq!(code, 0);
        assert!(started.elapsed() < Duration::from_millis(1500));

        // Closing the PTY must release the reader thread promptly without waiting 5s on the descendant.
        let close_started = Instant::now();
        writer.close().expect("close");
        assert!(
            wait_for_cleanup(&reader, Duration::from_secs(2)).await,
            "PTY reader/writer threads must shut down promptly"
        );
        assert!(close_started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn resize_live_pty_and_close_terminates_long_running_shell() {
        #[cfg(windows)]
        let args = vec!["/C".to_string(), "ping -n 30 127.0.0.1 >nul".to_string()];
        #[cfg(not(windows))]
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let (sender, _receiver) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        let session = spawn_local_pty(&shell_config(args), sender).expect("spawn local PTY");
        let (reader, writer) = session.split();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(reader.is_running());
        writer.resize(120, 40).expect("resize live PTY");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(reader.is_running());

        let started = Instant::now();
        writer.close().expect("close");
        let code = tokio::time::timeout(Duration::from_secs(2), reader.wait_exit())
            .await
            .expect("long-running shell must terminate within 2s");
        assert!(code.is_some(), "reaped exit status expected");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(wait_for_cleanup(&reader, Duration::from_secs(2)).await);
    }

    #[tokio::test]
    async fn registry_shutdown_terminates_and_reaps_active_shells() {
        #[cfg(windows)]
        let args = vec!["/C".to_string(), "ping -n 30 127.0.0.1 >nul".to_string()];
        #[cfg(not(windows))]
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let registry = LocalPtyRegistry::new();
        let (sender, _receiver) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        let session = registry
            .spawn(&shell_config(args), sender)
            .expect("spawn via registry");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(session.is_running());

        let started = Instant::now();
        registry.shutdown(Duration::from_secs(2)).await;
        assert!(!session.is_running());
        assert!(started.elapsed() < Duration::from_secs(2));

        let (rejected_tx, _rejected_rx) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        assert!(matches!(
            registry.spawn(&shell_config(Vec::new()), rejected_tx),
            Err(DomainError::Cancelled)
        ));
    }

    #[test]
    fn take_error_consumes_recorded_error_once() {
        let (sender, _receiver) =
            bounded_output_channel(DEFAULT_OUTPUT_QUEUE_CAPACITY, DEFAULT_OUTPUT_BYTE_CEILING);
        #[cfg(windows)]
        let cfg = config_for("cmd.exe", vec!["/C".into(), "echo ok".into()]);
        #[cfg(not(windows))]
        let cfg = config_for("/bin/sh", vec!["-c".into(), "echo ok".into()]);
        let session = spawn_local_pty(&cfg, sender).expect("spawn");
        let (reader, writer) = session.split();
        reader.shared.record_error("sample failure".into());
        assert_eq!(reader.take_error().as_deref(), Some("sample failure"));
        assert_eq!(reader.take_error(), None);
        drop(writer.close());
    }
}
