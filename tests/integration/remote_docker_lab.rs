//! Layer 2 opt-in VNC and RDP integration tests against local Docker containers.
//!
//! Wired through the `desktop` composition root (`apps/desktop/Cargo.toml`) so
//! workspace crates remain cleanly isolated.
//!
//! Run explicitly when the local Docker VNC/RDP labs are running:
//! `TORII_DOCKER_REMOTE=1 cargo test -p desktop --test remote_docker_lab -- --ignored`

use std::sync::Arc;
use std::time::Duration;

use domain::SecretString;
use domain::model::{
    FramebufferFormat, PointerButton, RemoteDesktopId, RemoteDesktopOptions, RemoteDesktopPhase,
    RemoteDesktopProfile, RemoteDesktopProtocol, RemoteDesktopTransport, RemoteInputEvent,
    TlsTrustDecision,
};
use remote::{
    FrameBuffer, RdpDriver, RemoteDesktopConnectionConfig, RemoteDesktopDriver, RemoteDesktopEvent,
    TlsTrustVerifier, VncDriver,
};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

fn docker_remote_enabled() -> bool {
    std::env::var("TORII_DOCKER_REMOTE").as_deref() == Ok("1")
}

#[tokio::test]
#[ignore = "requires local Docker VNC lab on 127.0.0.1:5901 (set TORII_DOCKER_REMOTE=1)"]
async fn vnc_driver_connects_receives_bgra_framebuffer_sends_input_and_disconnects() {
    if !docker_remote_enabled() {
        return;
    }

    let profile = RemoteDesktopProfile {
        id: RemoteDesktopId::generate(),
        server_id: None,
        name: "Docker VNC Lab".into(),
        protocol: RemoteDesktopProtocol::Vnc,
        host: "127.0.0.1".into(),
        port: 5901,
        username: None,
        domain: None,
        secret_ref: None,
        transport: RemoteDesktopTransport::DirectTcp,
        options: RemoteDesktopOptions {
            enable_clipboard: true,
            enable_audio: false,
            enable_dynamic_resize: false,
            shared_folders: Vec::new(),
        },
        tls_fingerprint_sha256: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };

    let cancel = CancellationToken::new();
    let stream = TcpStream::connect(("127.0.0.1", 5901))
        .await
        .expect("connect to local Docker VNC container");
    let (handle, mut events) = VncDriver::new()
        .connect_stream(
            Box::new(stream),
            RemoteDesktopConnectionConfig {
                profile,
                password: Some(SecretString::new("torii-vnc")),
                connect_timeout: Duration::from_secs(10),
                tls_verifier: None,
            },
            cancel.clone(),
        )
        .await
        .expect("VNC handshake");

    let mailbox = handle.frame_mailbox().clone();
    let frame = tokio::time::timeout(Duration::from_secs(10), mailbox.wait_take(&cancel))
        .await
        .expect("timed out awaiting VNC frame")
        .expect("VNC mailbox closed before frame arrived");
    assert_eq!(frame.format, FramebufferFormat::Bgra8);
    assert!(frame.width > 0 && frame.height > 0);
    assert!(frame.bgra.iter().any(|&b| b != 0));

    handle
        .send_input(RemoteInputEvent::PointerMove { x: 100, y: 100 })
        .expect("send pointer move");
    handle
        .send_input(RemoteInputEvent::PointerButton {
            x: 100,
            y: 100,
            button: PointerButton::Left,
            pressed: true,
        })
        .expect("send click down");
    handle
        .send_input(RemoteInputEvent::PointerButton {
            x: 100,
            y: 100,
            button: PointerButton::Left,
            pressed: false,
        })
        .expect("send click up");

    handle.disconnect();
    let mut closed = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
        if matches!(ev, RemoteDesktopEvent::Closed) {
            closed = true;
            break;
        }
    }
    assert!(closed, "VNC session must emit Closed after disconnect");
}

#[tokio::test]
#[ignore = "requires local Docker RDP lab on 127.0.0.1:13389 (set TORII_DOCKER_REMOTE=1)"]
async fn rdp_driver_connects_verifies_tofu_receives_bgra_framebuffer_sends_input_and_disconnects() {
    if !docker_remote_enabled() {
        return;
    }

    let profile = RemoteDesktopProfile {
        id: RemoteDesktopId::generate(),
        server_id: None,
        name: "Docker RDP Lab".into(),
        protocol: RemoteDesktopProtocol::Rdp,
        host: "127.0.0.1".into(),
        port: 13389,
        username: Some("labuser".into()),
        domain: None,
        secret_ref: None,
        transport: RemoteDesktopTransport::DirectTcp,
        options: RemoteDesktopOptions {
            enable_clipboard: true,
            enable_audio: false,
            enable_dynamic_resize: true,
            shared_folders: Vec::new(),
        },
        tls_fingerprint_sha256: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };

    let verifier: TlsTrustVerifier =
        Arc::new(|_info| Box::pin(async { TlsTrustDecision::TrustAndSave }));
    let cancel = CancellationToken::new();
    let stream = TcpStream::connect(("127.0.0.1", 13389))
        .await
        .expect("connect to local Docker RDP container");
    let (handle, mut events) = RdpDriver::new()
        .connect_stream(
            Box::new(stream),
            RemoteDesktopConnectionConfig {
                profile,
                password: Some(SecretString::new("torii-lab-password")),
                connect_timeout: Duration::from_secs(15),
                tls_verifier: Some(verifier),
            },
            cancel.clone(),
        )
        .await
        .expect("RDP NLA/TLS handshake");

    let mut learned_tls = false;
    let mut connected = false;
    let mut latest_frame: Option<FrameBuffer> = None;
    let frame = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(frame) = handle.frame_mailbox().try_take() {
                latest_frame = Some(frame);
            }
            if learned_tls && connected && latest_frame.is_some() {
                return latest_frame.take();
            }
            match events.recv().await {
                Some(RemoteDesktopEvent::TlsFingerprintLearned(_)) => learned_tls = true,
                Some(RemoteDesktopEvent::PhaseChanged(RemoteDesktopPhase::Connected)) => {
                    connected = true;
                }
                Some(RemoteDesktopEvent::FrameAvailable) => {
                    if let Some(frame) = handle.frame_mailbox().try_take() {
                        latest_frame = Some(frame);
                    }
                }
                Some(RemoteDesktopEvent::Failed(reason)) => panic!("RDP failed: {reason}"),
                Some(RemoteDesktopEvent::Closed) | None => return None,
                _ => {}
            }
        }
    })
    .await
    .expect("timed out awaiting RDP initial frame")
    .expect("RDP stream closed before delivering frame");

    assert!(learned_tls, "TOFU must learn xrdp certificate fingerprint");
    assert!(connected, "RDP driver must emit Connected");
    assert_eq!(frame.format, FramebufferFormat::Bgra8);
    assert!(frame.width > 0 && frame.height > 0);
    assert!(frame.bgra.iter().any(|&b| b != 0));

    handle
        .send_input(RemoteInputEvent::Key {
            logical_key: "space".into(),
            physical_code: None,
            pressed: true,
        })
        .expect("send key down");
    handle
        .send_input(RemoteInputEvent::Key {
            logical_key: "space".into(),
            physical_code: None,
            pressed: false,
        })
        .expect("send key up");

    handle.disconnect();
    let mut closed = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
        if matches!(ev, RemoteDesktopEvent::Closed) {
            closed = true;
            break;
        }
    }
    assert!(closed, "RDP session must emit Closed after disconnect");
}
