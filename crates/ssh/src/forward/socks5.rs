//! RFC 1928 SOCKS5 CONNECT with remote DNS and bounded handshake time.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use domain::{DomainError, DomainResult};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use super::pipe_stream;
use crate::pool::PooledSession;

const SOCKS_VERSION: u8 = 5;
const SOCKS_NO_AUTH: u8 = 0;
const SOCKS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) async fn serve(
    mut stream: TcpStream,
    session: &PooledSession,
    cancel: CancellationToken,
) -> DomainResult<()> {
    let (host, port) = tokio::select! {
        _ = cancel.cancelled() => return Err(DomainError::Cancelled),
        request = tokio::time::timeout(SOCKS_HANDSHAKE_TIMEOUT, negotiate(&mut stream)) => request.map_err(|_| DomainError::Timeout("SOCKS5 handshake timed out".into()))??,
    };
    let channel = match session
        .open_direct_tcpip_with_cancel(&host, port, SOCKS_HANDSHAKE_TIMEOUT, cancel.clone())
        .await
    {
        Ok(channel) => channel,
        Err(error) => {
            if !cancel.is_cancelled()
                && let Err(reply_error) =
                    tokio::time::timeout(SOCKS_HANDSHAKE_TIMEOUT, send_reply(&mut stream, 4))
                        .await
                        .map_err(|_| DomainError::Timeout("SOCKS5 reply timed out".into()))
                        .and_then(|result| result)
            {
                tracing::debug!(%reply_error, "failed to send SOCKS5 connection failure");
            }
            return Err(error);
        }
    };
    let channel_stream = channel.into_stream();
    tokio::select! {
        _ = cancel.cancelled() => return Err(DomainError::Cancelled),
        reply = tokio::time::timeout(SOCKS_HANDSHAKE_TIMEOUT, send_reply(&mut stream, 0)) => reply.map_err(|_| DomainError::Timeout("SOCKS5 reply timed out".into()))??,
    }
    pipe_stream(stream, channel_stream, &cancel).await
}

async fn negotiate<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
) -> DomainResult<(String, u16)> {
    let mut greeting = [0; 2];
    stream
        .read_exact(&mut greeting)
        .await
        .map_err(protocol_io)?;
    let mut methods = vec![0; usize::from(greeting[1])];
    if greeting[0] != SOCKS_VERSION {
        stream
            .write_all(&[SOCKS_VERSION, 0xff])
            .await
            .map_err(protocol_io)?;
        finish_rejection(stream).await;
        return Err(DomainError::Socks5Protocol(
            "unsupported SOCKS version".into(),
        ));
    }
    stream.read_exact(&mut methods).await.map_err(protocol_io)?;
    if !methods.contains(&SOCKS_NO_AUTH) {
        stream
            .write_all(&[SOCKS_VERSION, 0xff])
            .await
            .map_err(protocol_io)?;
        finish_rejection(stream).await;
        return Err(DomainError::Socks5Protocol(
            "SOCKS5 NO AUTH method is required".into(),
        ));
    }
    stream
        .write_all(&[SOCKS_VERSION, SOCKS_NO_AUTH])
        .await
        .map_err(protocol_io)?;
    let mut request = [0; 4];
    stream.read_exact(&mut request).await.map_err(protocol_io)?;
    if request[0] != SOCKS_VERSION || request[2] != 0 {
        send_reply(stream, 1).await?;
        finish_rejection(stream).await;
        return Err(DomainError::Socks5Protocol(
            "invalid SOCKS5 request header".into(),
        ));
    }
    if request[1] != 1 {
        send_reply(stream, 7).await?;
        finish_rejection(stream).await;
        return Err(DomainError::Socks5Protocol(
            "only SOCKS5 CONNECT is supported".into(),
        ));
    }
    let host = match request[3] {
        1 => {
            let mut octets = [0; 4];
            stream.read_exact(&mut octets).await.map_err(protocol_io)?;
            Ipv4Addr::from(octets).to_string()
        }
        3 => {
            let length = usize::from(stream.read_u8().await.map_err(protocol_io)?);
            let mut domain = vec![0; length];
            stream.read_exact(&mut domain).await.map_err(protocol_io)?;
            match String::from_utf8(domain) {
                Ok(domain) if !domain.is_empty() && !domain.contains('\0') => domain,
                _ => {
                    send_reply(stream, 8).await?;
                    finish_rejection(stream).await;
                    return Err(DomainError::Socks5Protocol(
                        "invalid SOCKS5 domain name".into(),
                    ));
                }
            }
        }
        4 => {
            let mut octets = [0; 16];
            stream.read_exact(&mut octets).await.map_err(protocol_io)?;
            Ipv6Addr::from(octets).to_string()
        }
        _ => {
            send_reply(stream, 8).await?;
            finish_rejection(stream).await;
            return Err(DomainError::Socks5Protocol(
                "unsupported SOCKS5 address type".into(),
            ));
        }
    };
    let port = stream.read_u16().await.map_err(protocol_io)?;
    if port == 0 {
        send_reply(stream, 1).await?;
        finish_rejection(stream).await;
        return Err(DomainError::Socks5Protocol(
            "SOCKS5 destination port cannot be zero".into(),
        ));
    }
    Ok((host, port))
}

async fn send_reply<S: AsyncWrite + Unpin>(stream: &mut S, code: u8) -> DomainResult<()> {
    // The SSH server opens the destination TCP socket, whose local address is not available.
    stream
        .write_all(&[SOCKS_VERSION, code, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .map_err(protocol_io)
}

async fn finish_rejection<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S) {
    if let Err(error) = stream.flush().await {
        tracing::debug!(%error, "failed to flush SOCKS5 rejection reply");
    }
    if let Err(error) = stream.shutdown().await {
        tracing::debug!(%error, "failed to shut down rejected SOCKS5 stream");
        return;
    }
    // Drain unread trailing client bytes briefly so Windows sends FIN instead of RST
    // after delivering the rejection reply.
    let mut discard = [0u8; 64];
    if tokio::time::timeout(Duration::from_millis(50), stream.read(&mut discard))
        .await
        .is_err()
    {
        tracing::debug!("SOCKS5 rejection drain window elapsed");
    }
}

fn protocol_io(error: std::io::Error) -> DomainError {
    DomainError::Socks5Protocol(error.to_string())
}
