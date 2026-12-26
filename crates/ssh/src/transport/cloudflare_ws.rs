//! WebSocket TLS transport adapter running `russh` directly over binary WebSocket
//! frames (`wss://<hostname>`) without requiring an external `cloudflared` binary.

use std::io;
use std::pin::Pin;
use std::sync::Once;
use std::task::{Context, Poll};
use std::time::Duration;

use domain::{DomainError, DomainResult, SecretString};
use futures_util::{Sink, Stream};
use http::Uri;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::ClientRequestBuilder;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

/// Install the `ring`-backed `rustls` crypto provider once per process.
///
/// Uses `ring` consistently across Windows and Linux to avoid requiring `NASM`
/// for `aws-lc-sys` builds.
#[allow(deprecated)]
pub fn ensure_rustls_ring_provider() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        drop(rustls::crypto::ring::default_provider().install_default());
    });
}

/// Build HTTP upgrade headers for Cloudflare Access Service Token authentication.
pub fn build_service_token_headers(
    client_id: &str,
    client_secret: &SecretString,
) -> Vec<(String, String)> {
    vec![
        ("CF-Access-Client-Id".to_string(), client_id.to_string()),
        (
            "CF-Access-Client-Secret".to_string(),
            client_secret.expose_secret().to_string(),
        ),
    ]
}

/// Build HTTP upgrade headers carrying a validated Cloudflare Access application JWT.
pub fn build_jwt_headers(jwt: &SecretString) -> Vec<(String, String)> {
    let token = jwt.expose_secret();
    vec![
        ("Cf-Access-Token".to_string(), token.to_string()),
        ("Cookie".to_string(), format!("CF_Authorization={token}")),
    ]
}

/// Connect to `wss://<hostname>` with custom HTTP upgrade headers, timeout, and cancellation.
pub async fn connect_cloudflare_ws(
    hostname: &str,
    headers: &[(String, String)],
    timeout: Duration,
    cancel: CancellationToken,
) -> DomainResult<WebSocketStreamAdapter<MaybeTlsStream<TcpStream>>> {
    let trimmed = hostname.trim();
    if trimmed.is_empty() || trimmed.contains("://") || trimmed.contains('/') {
        return Err(DomainError::Validation(
            "Cloudflare Access hostname must be a bare host name".into(),
        ));
    }
    let ws_url = format!("wss://{trimmed}");
    connect_ws_url(&ws_url, headers, timeout, cancel).await
}

/// Connect to an explicit WebSocket URL (`wss://` in production, `ws://127.0.0.1` in tests).
pub async fn connect_ws_url(
    ws_url: &str,
    headers: &[(String, String)],
    timeout: Duration,
    cancel: CancellationToken,
) -> DomainResult<WebSocketStreamAdapter<MaybeTlsStream<TcpStream>>> {
    ensure_rustls_ring_provider();
    let uri: Uri = ws_url.parse().map_err(|err| {
        DomainError::Validation(format!("invalid WebSocket URL '{ws_url}': {err}"))
    })?;

    let mut request = ClientRequestBuilder::new(uri);
    for (name, value) in headers {
        request = request.with_header(name.clone(), value.clone());
    }

    tokio::select! {
        _ = cancel.cancelled() => Err(DomainError::Cancelled),
        result = tokio::time::timeout(timeout, connect_async(request)) => {
            match result {
                Ok(Ok((stream, _response))) => Ok(WebSocketStreamAdapter::new(stream)),
                Ok(Err(WsError::Http(response))) => {
                    let status = response.status();
                    if status == http::StatusCode::UNAUTHORIZED
                        || status == http::StatusCode::FORBIDDEN
                        || status.is_redirection()
                    {
                        Err(DomainError::CloudflareAuthFailed(format!(
                            "Cloudflare Access rejected WebSocket upgrade with HTTP {status}"
                        )))
                    } else {
                        Err(DomainError::Transport(format!(
                            "WebSocket upgrade failed with HTTP {status}"
                        )))
                    }
                }
                Ok(Err(err)) => Err(DomainError::Transport(format!(
                    "WebSocket connection to '{ws_url}' failed: {err}"
                ))),
                Err(_) => Err(DomainError::Timeout(format!(
                    "WebSocket connection to '{ws_url}' exceeded {}s",
                    timeout.as_secs()
                ))),
            }
        }
    }
}

/// Adapter exposing a `tokio-tungstenite` binary WebSocket stream as `AsyncRead + AsyncWrite`.
pub struct WebSocketStreamAdapter<S> {
    ws: WebSocketStream<S>,
    read_buffer: Vec<u8>,
    read_offset: usize,
    needs_flush: bool,
    pending_pong: Option<Vec<u8>>,
    eof: bool,
}

impl<S> WebSocketStreamAdapter<S> {
    pub fn new(ws: WebSocketStream<S>) -> Self {
        Self {
            ws,
            read_buffer: Vec::new(),
            read_offset: 0,
            needs_flush: false,
            pending_pong: None,
            eof: false,
        }
    }
}

impl<S> WebSocketStreamAdapter<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn drive_pending_outbound(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> io::Result<bool> {
        if let Some(payload) = self.pending_pong.take() {
            match Pin::new(&mut self.ws).poll_ready(cx) {
                Poll::Ready(Ok(())) => {
                    Pin::new(&mut self.ws)
                        .start_send(Message::Pong(payload.into()))
                        .map_err(|err| io::Error::new(io::ErrorKind::BrokenPipe, err))?;
                    self.needs_flush = true;
                }
                Poll::Ready(Err(err)) => {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, err));
                }
                Poll::Pending => {
                    self.pending_pong = Some(payload);
                    return Ok(false);
                }
            }
        }
        if self.needs_flush {
            match Pin::new(&mut self.ws).poll_flush(cx) {
                Poll::Ready(Ok(())) => self.needs_flush = false,
                Poll::Ready(Err(err)) => {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, err));
                }
                Poll::Pending => return Ok(false),
            }
        }
        Ok(true)
    }
}

impl<S> AsyncRead for WebSocketStreamAdapter<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Err(err) = self.as_mut().drive_pending_outbound(cx) {
            return Poll::Ready(Err(err));
        }

        loop {
            if self.read_offset < self.read_buffer.len() {
                let remaining = &self.read_buffer[self.read_offset..];
                let to_copy = remaining.len().min(buf.remaining());
                buf.put_slice(&remaining[..to_copy]);
                self.read_offset += to_copy;
                if self.read_offset == self.read_buffer.len() {
                    self.read_buffer.clear();
                    self.read_offset = 0;
                }
                return Poll::Ready(Ok(()));
            }
            if self.eof {
                return Poll::Ready(Ok(()));
            }

            match Pin::new(&mut self.ws).poll_next(cx) {
                Poll::Ready(Some(Ok(Message::Binary(payload)))) => {
                    if payload.is_empty() {
                        continue;
                    }
                    self.read_buffer = payload.to_vec();
                    self.read_offset = 0;
                }
                Poll::Ready(Some(Ok(Message::Ping(payload)))) => {
                    self.pending_pong = Some(payload.to_vec());
                    if let Err(err) = self.as_mut().drive_pending_outbound(cx) {
                        return Poll::Ready(Err(err));
                    }
                    continue;
                }
                Poll::Ready(Some(Ok(Message::Pong(_)))) => {
                    continue;
                }
                Poll::Ready(Some(Ok(Message::Close(_)))) | Poll::Ready(None) => {
                    self.eof = true;
                    return Poll::Ready(Ok(()));
                }
                Poll::Ready(Some(Ok(Message::Frame(_)))) => {
                    continue;
                }
                Poll::Ready(Some(Ok(Message::Text(_)))) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected text frame on SSH WebSocket stream",
                    )));
                }
                Poll::Ready(Some(Err(err))) => {
                    self.eof = true;
                    return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err)));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl<S> AsyncWrite for WebSocketStreamAdapter<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.as_mut().drive_pending_outbound(cx) {
            Ok(true) => {}
            Ok(false) => return Poll::Pending,
            Err(err) => return Poll::Ready(Err(err)),
        }
        match Pin::new(&mut self.ws).poll_ready(cx) {
            Poll::Ready(Ok(())) => {
                let message = Message::Binary(buf.to_vec().into());
                Pin::new(&mut self.ws)
                    .start_send(message)
                    .map_err(|err| io::Error::new(io::ErrorKind::BrokenPipe, err))?;
                // Flush eagerly so protocols that write a banner and immediately await a reply
                // (like SSH over WebSocket) never stall waiting for an explicit flush call.
                match Pin::new(&mut self.ws).poll_flush(cx) {
                    Poll::Ready(Ok(())) => self.needs_flush = false,
                    Poll::Ready(Err(err)) => {
                        return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err)));
                    }
                    Poll::Pending => self.needs_flush = true,
                }
                Poll::Ready(Ok(buf.len()))
            }
            Poll::Ready(Err(err)) => {
                Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err)))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.ws).poll_flush(cx) {
            Poll::Ready(Ok(())) => {
                self.needs_flush = false;
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(err)) => {
                Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, err)))
            }
            Poll::Pending => {
                self.needs_flush = true;
                Poll::Pending
            }
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.ws)
            .poll_close(cx)
            .map_err(|err| io::Error::new(io::ErrorKind::BrokenPipe, err))
    }
}
