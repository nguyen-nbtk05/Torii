//! Split non-blocking local PTY session over `portable-pty`.
//!
//! A dedicated blocking reader thread pumps shell output into the bounded
//! terminal queue, a dedicated writer/control thread owns PTY writes, resize,
//! and close, and a child-exit watcher tracks shell termination independently
//! of PTY reader EOF (a background descendant may retain the slave handle).

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use bytes::Bytes;
use domain::model::LocalPtyConfig;
use domain::traits::BoxFuture;
use domain::{DomainError, DomainResult};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, SlavePty, native_pty_system};

use crate::emulator::backpressure::OutputSender;

type SharedMaster = Mutex<Option<Box<dyn MasterPty + Send>>>;
type SharedChild = Mutex<Option<Box<dyn Child + Send + Sync>>>;

struct PtyShared {
    master: SharedMaster,
    // Retained only on Windows: ConPTY needs the slave handle alive in the
    // parent for the pseudo-console to stay attached. Unix drops it at spawn.
    slave: Mutex<Option<Box<dyn SlavePty + Send>>>,
    child: SharedChild,
    exited: AtomicBool,
    terminated: AtomicBool,
    exit_code: Mutex<Option<i32>>,
    error: Mutex<Option<String>>,
}

impl PtyShared {
    fn is_running(&self) -> bool {
        !self.exited.load(Ordering::Acquire)
    }

    fn poll_exit_status(&self) -> Option<i32> {
        if !self.exited.load(Ordering::Acquire) {
            return None;
        }
        self.exit_code.lock().ok().and_then(|guard| *guard)
    }

    fn record_error(&self, message: String) {
        if let Ok(mut guard) = self.error.lock() {
            *guard = Some(message);
        }
    }

    fn close_master_and_kill_child(&self) {
        self.terminated.store(true, Ordering::Release);
        if let Ok(mut guard) = self.master.lock() {
            let dropped = guard.take();
            drop(dropped);
        }
        if let Ok(mut guard) = self.slave.lock() {
            let dropped = guard.take();
            drop(dropped);
        }
        if let Ok(mut guard) = self.child.lock()
            && let Some(child) = guard.as_mut()
        {
            match child.kill() {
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

impl LocalPtyWriter {
    pub fn write_input(&self, bytes: &[u8]) -> DomainResult<()> {
        if self.shared.exited.load(Ordering::Acquire) {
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
        if self.shared.terminated.load(Ordering::Acquire) {
            return Ok(());
        }
        drop(self.tx.send(LocalPtyControl::Close));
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

    pub fn take_error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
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

/// Spawn a local shell behind a cross-platform PTY pair.
///
/// The slave handle is dropped immediately in the parent after spawning the
/// child so the parent never holds the slave open.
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
    #[cfg(unix)]
    drop(slave);
    #[cfg(not(unix))]
    let retained_slave = Some(slave);

    let reader = master.try_clone_reader().map_err(|error| {
        DomainError::PtySpawnFailed(format!("failed to clone PTY reader: {error}"))
    })?;
    let mut writer = master.take_writer().map_err(|error| {
        DomainError::PtySpawnFailed(format!("failed to take PTY writer: {error}"))
    })?;

    #[cfg(unix)]
    let retained_slave: Option<Box<dyn SlavePty + Send>> = None;
    let shared = Arc::new(PtyShared {
        master: Mutex::new(Some(master)),
        slave: Mutex::new(retained_slave),
        child: Mutex::new(Some(child)),
        exited: AtomicBool::new(false),
        terminated: AtomicBool::new(false),
        exit_code: Mutex::new(None),
        error: Mutex::new(None),
    });

    // Reader thread: pump bounded chunks into the terminal output queue.
    {
        let shared_reader = shared.clone();
        std::thread::spawn(move || {
            let mut reader = reader;
            let mut buffer = [0u8; 16 * 1024];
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
                        if shared_reader.is_running() {
                            shared_reader.record_error(format!("local PTY read failed: {error}"));
                        }
                        break;
                    }
                }
            }
        });
    }

    // Exit watcher thread: poll try_wait so shell exit is detected even when a
    // background descendant keeps the PTY slave (and reader) open.
    {
        let shared_watcher = shared.clone();
        std::thread::spawn(move || {
            loop {
                let mut observed: Option<Option<i32>> = None;
                if let Ok(mut guard) = shared_watcher.child.lock() {
                    match guard.as_mut() {
                        Some(child) => match child.try_wait() {
                            Ok(Some(status)) => {
                                observed = Some(Some(status.exit_code() as i32));
                            }
                            Ok(None) => {}
                            Err(_) => {
                                observed = Some(None);
                            }
                        },
                        None => {
                            observed = Some(None);
                        }
                    }
                    if observed.is_some() {
                        let _unused = guard.take();
                    }
                }
                if let Some(code) = observed {
                    if let Ok(mut slot) = shared_watcher.exit_code.lock() {
                        *slot = code;
                    }
                    shared_watcher.exited.store(true, Ordering::Release);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
    }

    // Writer/control thread: owns writes, resize, and close sequencing.
    let (control_tx, control_rx) = mpsc::channel::<LocalPtyControl>();
    {
        let shared_writer = shared.clone();
        std::thread::spawn(move || {
            while let Ok(control) = control_rx.recv() {
                match control {
                    LocalPtyControl::Write(bytes) => {
                        if let Err(error) = writer.write_all(&bytes).and_then(|()| writer.flush()) {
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
                                Some(master) => master.resize(size).err(),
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
            shared_writer.close_master_and_kill_child();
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
    use std::time::Duration;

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

    fn wait_exit(reader: &LocalPtyReader, timeout: Duration) -> Option<i32> {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if let Some(code) = reader.poll_exit_status() {
                return Some(code);
            }
            if !reader.is_running() {
                return reader.poll_exit_status();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        reader.poll_exit_status()
    }

    #[tokio::test]
    async fn spawn_shell_echoes_output_and_exits_cleanly() {
        #[cfg(windows)]
        let config = config_for(
            "powershell.exe",
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Write-Output torii-pty-ok".to_string(),
            ],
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
        let code = wait_exit(&reader, Duration::from_secs(5)).expect("shell exit observed");
        assert_eq!(code, 0);
        drop(writer.close());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_exit_detected_while_descendant_retains_slave() {
        let args = vec![
            "-c".to_string(),
            "(sleep 2 >/dev/null 2>&1 &); printf torii-pty-ok".to_string(),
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
        let started = std::time::Instant::now();
        let code = wait_exit(&reader, Duration::from_millis(1500)).expect("prompt exit detection");
        assert_eq!(code, 0);
        assert!(started.elapsed() < Duration::from_millis(1500));
        drop(writer.close());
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

        let started = std::time::Instant::now();
        writer.close().expect("close");
        let code = wait_exit(&reader, Duration::from_secs(2));
        assert!(
            code.is_some(),
            "long-running shell must terminate within 2s"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
