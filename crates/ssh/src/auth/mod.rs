//! SSH authentication coordination (password, OpenSSH private key, SSH agent)
//! and pre-authentication host-key verification.

pub mod agent;
pub mod cloudflare_sso;
pub mod host_key;

use std::sync::Arc;

use domain::model::{AuthMethod, ServerProfile};
use domain::traits::{IdentityRepository, SecretStore};
use domain::{DomainError, DomainResult, SecretString};
use russh::client::Handle;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, decode_secret_key};

use crate::transport::SshClientHandler;

/// In-memory resolved credentials for authenticating one SSH handshake.
#[derive(Clone)]
pub enum ResolvedAuth {
    Password(SecretString),
    PrivateKey {
        pem: SecretString,
        passphrase: Option<SecretString>,
    },
    SshAgent,
}

/// Complete resolved username and authentication material for a server connection.
#[derive(Clone)]
pub struct ResolvedCredentials {
    pub username: String,
    pub auth: ResolvedAuth,
}

/// Resolve a server profile's effective username and secret material from repositories
/// and the secret store (preferring inline profile overrides over reusable identities).
pub async fn resolve_credentials(
    server: &ServerProfile,
    identities: &dyn IdentityRepository,
    secrets: &dyn SecretStore,
) -> DomainResult<ResolvedCredentials> {
    let identity =
        match server.identity_id {
            Some(id) => Some(identities.get(id).await?.ok_or_else(|| {
                DomainError::NotFound(format!("referenced identity {id} not found"))
            })?),
            None => None,
        };

    let username = server
        .username
        .clone()
        .or_else(|| identity.as_ref().map(|item| item.username.clone()))
        .ok_or_else(|| DomainError::Validation("SSH username is required".into()))?;
    if username.trim().is_empty() {
        return Err(DomainError::Validation(
            "SSH username must not be empty".into(),
        ));
    }

    let auth_method = server
        .auth_method
        .or_else(|| identity.as_ref().map(|item| item.auth_method))
        .unwrap_or(AuthMethod::SshAgent);

    let using_inline_secret = server.secret_ref.is_some();
    let secret_ref = server
        .secret_ref
        .clone()
        .or_else(|| identity.as_ref().and_then(|item| item.secret_ref.clone()));
    let passphrase_ref = if using_inline_secret {
        server.passphrase_ref.clone()
    } else {
        server.passphrase_ref.clone().or_else(|| {
            identity
                .as_ref()
                .and_then(|item| item.passphrase_ref.clone())
        })
    };

    let auth = match auth_method {
        AuthMethod::Password => {
            let reference = secret_ref.ok_or(DomainError::SecretNotFound)?;
            let password = secrets.get(&reference).await?;
            ResolvedAuth::Password(password)
        }
        AuthMethod::PrivateKey => {
            let key_ref = secret_ref.ok_or(DomainError::SecretNotFound)?;
            let pem = secrets.get(&key_ref).await?;
            let passphrase = match passphrase_ref {
                Some(ref_key) => Some(secrets.get(&ref_key).await?),
                None => None,
            };
            ResolvedAuth::PrivateKey { pem, passphrase }
        }
        AuthMethod::SshAgent => ResolvedAuth::SshAgent,
    };

    Ok(ResolvedCredentials { username, auth })
}

/// Authenticate an already key-verified SSH handle using resolved credentials.
pub async fn authenticate_session(
    handle: &mut Handle<SshClientHandler>,
    credentials: &ResolvedCredentials,
) -> DomainResult<()> {
    match &credentials.auth {
        ResolvedAuth::Password(password) => {
            let result = handle
                .authenticate_password(&credentials.username, password.expose_secret())
                .await
                .map_err(|err| DomainError::AuthFailed(format!("password auth failed: {err}")))?;
            if result.success() {
                Ok(())
            } else {
                Err(DomainError::AuthFailed(
                    "server rejected username or password".into(),
                ))
            }
        }
        ResolvedAuth::PrivateKey { pem, passphrase } => {
            let key = decode_secret_key(
                pem.expose_secret(),
                passphrase.as_ref().map(SecretString::expose_secret),
            )
            .map_err(|err| {
                DomainError::AuthFailed(format!("failed to decode private key: {err}"))
            })?;
            let hash_alg = if key.algorithm().is_rsa() {
                resolve_rsa_hash_alg(handle).await
            } else {
                None
            };
            let key_with_hash = PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg);
            let result = handle
                .authenticate_publickey(&credentials.username, key_with_hash)
                .await
                .map_err(|err| DomainError::AuthFailed(format!("public-key auth failed: {err}")))?;
            if result.success() {
                Ok(())
            } else {
                Err(DomainError::AuthFailed(
                    "server rejected presented private key".into(),
                ))
            }
        }
        ResolvedAuth::SshAgent => {
            agent::authenticate_with_system_agent(handle, &credentials.username).await
        }
    }
}

/// Resolve the server-negotiated RSA signature hash algorithm without overriding
/// an explicit legacy `ssh-rsa` (`Ok(Some(None))`) response.
pub(crate) async fn resolve_rsa_hash_alg(handle: &mut Handle<SshClientHandler>) -> Option<HashAlg> {
    match handle.best_supported_rsa_hash().await {
        Ok(Some(server_choice)) => server_choice,
        Ok(None) => Some(HashAlg::Sha256),
        Err(err) => {
            tracing::debug!(error = %err, "failed to negotiate RSA hash algorithm");
            Some(HashAlg::Sha256)
        }
    }
}
