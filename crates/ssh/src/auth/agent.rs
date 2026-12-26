//! Cross-platform SSH agent client (Windows OpenSSH named pipe and Unix `SSH_AUTH_SOCK`).

use domain::{DomainError, DomainResult};
use russh::client::Handle;
use russh::keys::agent::AgentIdentity;
#[cfg(any(windows, unix))]
use russh::keys::agent::client::AgentClient;

use crate::auth::resolve_rsa_hash_alg;
use crate::transport::SshClientHandler;

/// Default Windows OpenSSH authentication agent named pipe path.
#[cfg(windows)]
pub const WINDOWS_SSH_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Attempt SSH agent public-key authentication without ever extracting private keys.
#[cfg(any(windows, unix))]
pub async fn authenticate_with_system_agent(
    handle: &mut Handle<SshClientHandler>,
    username: &str,
) -> DomainResult<()> {
    let mut agent = connect_system_agent().await?;
    authenticate_with_agent_client(handle, username, &mut agent).await
}

/// Attempt SSH agent authentication over an already connected `AgentClient` stream.
pub async fn authenticate_with_agent_client<S>(
    handle: &mut Handle<SshClientHandler>,
    username: &str,
    agent: &mut russh::keys::agent::client::AgentClient<S>,
) -> DomainResult<()>
where
    S: russh::keys::agent::client::AgentStream + Send + Unpin,
{
    let identities = agent
        .request_identities()
        .await
        .map_err(|err| DomainError::AuthFailed(format!("failed to list SSH agent keys: {err}")))?;

    if identities.is_empty() {
        return Err(DomainError::AuthFailed(
            "system SSH agent has no loaded identities".into(),
        ));
    }

    let has_rsa = identities.iter().any(|identity| {
        matches!(
            identity,
            AgentIdentity::PublicKey { key, .. } if key.algorithm().is_rsa()
        )
    });
    let cached_rsa_hash = if has_rsa {
        resolve_rsa_hash_alg(handle).await
    } else {
        None
    };

    for identity in identities {
        let public_key = match identity {
            AgentIdentity::PublicKey { key, .. } => key,
            AgentIdentity::Certificate { .. } => continue,
        };
        let hash_alg = if public_key.algorithm().is_rsa() {
            cached_rsa_hash
        } else {
            None
        };
        match handle
            .authenticate_publickey_with(username, public_key, hash_alg, agent)
            .await
        {
            Ok(result) if result.success() => return Ok(()),
            Ok(_) => continue,
            Err(err) => {
                tracing::warn!(error = %err, "SSH agent identity signing failed; trying next key");
                continue;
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
pub async fn authenticate_with_system_agent(
    _handle: &mut Handle<SshClientHandler>,
    _username: &str,
) -> DomainResult<()> {
    Err(DomainError::AuthFailed(
        "SSH agent authentication is not supported on this platform".into(),
    ))
}
