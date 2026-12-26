//! Cross-platform SSH agent client (Windows OpenSSH named pipe and Unix `SSH_AUTH_SOCK`).

use domain::{DomainError, DomainResult};
use russh::client::Handle;
use russh::keys::HashAlg;
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;

use crate::transport::ToriiClientHandler;

/// Default Windows OpenSSH authentication agent named pipe path.
#[cfg(windows)]
pub const WINDOWS_SSH_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Attempt SSH agent public-key authentication without ever extracting private keys.
pub async fn authenticate_with_system_agent(
    handle: &mut Handle<ToriiClientHandler>,
    username: &str,
) -> DomainResult<()> {
    let mut agent = connect_system_agent().await?;
    let identities = agent
        .request_identities()
        .await
        .map_err(|err| DomainError::AuthFailed(format!("failed to list SSH agent keys: {err}")))?;

    if identities.is_empty() {
        return Err(DomainError::AuthFailed(
            "system SSH agent has no loaded identities".into(),
        ));
    }

    for identity in identities {
        let public_key = match identity {
            AgentIdentity::PublicKey { key, .. } => key,
            AgentIdentity::Certificate { .. } => continue,
        };
        let hash_alg = if public_key.algorithm().is_rsa() {
            handle
                .best_supported_rsa_hash()
                .await
                .ok()
                .flatten()
                .flatten()
                .or(Some(HashAlg::Sha256))
        } else {
            None
        };
        match handle
            .authenticate_publickey_with(username, public_key, hash_alg, &mut agent)
            .await
        {
            Ok(result) if result.success() => return Ok(()),
            Ok(_) => continue,
            Err(err) => {
                return Err(DomainError::AuthFailed(format!(
                    "SSH agent authentication failed: {err}"
                )));
            }
        }
    }

    Err(DomainError::AuthFailed(
        "no SSH agent identity was accepted by the server".into(),
    ))
}

#[cfg(windows)]
async fn connect_system_agent()
-> DomainResult<AgentClient<tokio::net::windows::named_pipe::NamedPipeClient>> {
    AgentClient::connect_named_pipe(WINDOWS_SSH_AGENT_PIPE)
        .await
        .map_err(|err| {
            DomainError::AuthFailed(format!(
                "failed to connect to Windows OpenSSH agent pipe '{WINDOWS_SSH_AGENT_PIPE}': {err}"
            ))
        })
}

#[cfg(unix)]
async fn connect_system_agent() -> DomainResult<AgentClient<tokio::net::UnixStream>> {
    AgentClient::connect_env().await.map_err(|err| {
        DomainError::AuthFailed(format!(
            "failed to connect to Unix SSH agent via SSH_AUTH_SOCK: {err}"
        ))
    })
}

#[cfg(not(any(windows, unix)))]
async fn connect_system_agent() -> DomainResult<()> {
    Err(DomainError::AuthFailed(
        "SSH agent authentication is not supported on this platform".into(),
    ))
}
