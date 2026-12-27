//! Local PTY shell profile and spawn configuration models.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::DomainError;

/// Discovered local shell family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalShellKind {
    PowerShellCore,
    WindowsPowerShell,
    Cmd,
    GitBash,
    Wsl,
    Bash,
    Zsh,
    Fish,
    Sh,
    Custom,
}

/// One discovered or custom local shell executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalShellProfile {
    pub kind: LocalShellKind,
    pub display_name: String,
    pub program: String,
    pub args: Vec<String>,
}

/// Spawn configuration for a local PTY session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalPtyConfig {
    pub program: String,
    pub args: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    pub working_dir: Option<String>,
    pub env: BTreeMap<String, String>,
}

fn contains_nul(value: &str) -> bool {
    value.as_bytes().contains(&0)
}

impl LocalPtyConfig {
    /// Reject empty program, zero dimensions, or NUL bytes in any spawn field.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.program.trim().is_empty() {
            return Err(DomainError::Validation(
                "local PTY program must not be empty".into(),
            ));
        }
        if contains_nul(&self.program) {
            return Err(DomainError::Validation(
                "local PTY program must not contain NUL bytes".into(),
            ));
        }
        if self.cols == 0 || self.rows == 0 {
            return Err(DomainError::Validation(
                "local PTY dimensions must be non-zero".into(),
            ));
        }
        if self.args.iter().any(|arg| contains_nul(arg)) {
            return Err(DomainError::Validation(
                "local PTY arguments must not contain NUL bytes".into(),
            ));
        }
        if self
            .working_dir
            .as_deref()
            .is_some_and(|dir| dir.trim().is_empty() || contains_nul(dir))
        {
            return Err(DomainError::Validation(
                "local PTY working directory must be non-empty and free of NUL bytes".into(),
            ));
        }
        if self.env.iter().any(|(key, value)| {
            key.trim().is_empty() || key.contains('=') || contains_nul(key) || contains_nul(value)
        }) {
            return Err(DomainError::Validation(
                "local PTY environment keys must be non-empty without '=' or NUL bytes".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::traits::CommandRunner;
    use std::sync::Arc;
    use std::time::Duration;

    fn config() -> LocalPtyConfig {
        LocalPtyConfig {
            program: "/bin/sh".into(),
            args: Vec::new(),
            cols: 80,
            rows: 24,
            working_dir: None,
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn validates_pty_config() {
        assert!(config().validate().is_ok());
        let mut empty = config();
        empty.program = "  ".into();
        assert!(empty.validate().is_err());
        let mut zero = config();
        zero.cols = 0;
        assert!(zero.validate().is_err());
        let mut zero_rows = config();
        zero_rows.rows = 0;
        assert!(zero_rows.validate().is_err());
        let mut nul_program = config();
        nul_program.program = "sh\0x".into();
        assert!(nul_program.validate().is_err());
        let mut nul_arg = config();
        nul_arg.args = vec!["a\0b".into()];
        assert!(nul_arg.validate().is_err());
        let mut nul_env = config();
        nul_env.env.insert("K".into(), "v\0".into());
        assert!(nul_env.validate().is_err());
        let mut empty_env_key = config();
        empty_env_key.env.insert(" ".into(), "value".into());
        assert!(empty_env_key.validate().is_err());
        let mut eq_env_key = config();
        eq_env_key.env.insert("A=B".into(), "value".into());
        assert!(eq_env_key.validate().is_err());
        let mut blank_cwd = config();
        blank_cwd.working_dir = Some("   ".into());
        assert!(blank_cwd.validate().is_err());
    }

    #[test]
    fn command_runner_trait_is_object_safe() {
        struct Runner;
        impl CommandRunner for Runner {
            fn run_command<'a>(
                &'a self,
                _command: &'a str,
                _timeout: Duration,
                _max_output_bytes: usize,
                _cancel: &'a dyn crate::traits::CancellationSignal,
            ) -> crate::traits::BoxFuture<'a, crate::DomainResult<crate::traits::CommandOutput>>
            {
                Box::pin(async { Ok(crate::traits::CommandOutput::default()) })
            }
            fn is_alive(&self) -> bool {
                true
            }
        }
        let runner: Arc<dyn CommandRunner> = Arc::new(Runner);
        assert!(runner.is_alive());
    }
}
