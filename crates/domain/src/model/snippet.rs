//! Saved command snippets and their single-pass placeholder grammar.

use serde::{Deserialize, Serialize};

use crate::model::{FolderId, SnippetId};
use crate::{DomainError, DomainResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snippet {
    pub id: SnippetId,
    pub folder_id: Option<FolderId>,
    pub name: String,
    pub description: String,
    pub command: String,
    pub tags: Vec<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl Snippet {
    pub fn validate(&self) -> DomainResult<()> {
        if self.name.trim().is_empty() || self.command.trim().is_empty() {
            return Err(DomainError::Validation(
                "snippet name and command must not be empty".into(),
            ));
        }
        extract_placeholders(&self.command)?;
        Ok(())
    }
}

/// Walk placeholders in source order, returning their byte ranges and names.
/// Values can be substituted using these ranges without re-scanning the result.
pub fn placeholder_spans(command: &str) -> DomainResult<Vec<(std::ops::Range<usize>, &str)>> {
    let mut spans = Vec::new();
    let mut offset = 0;
    while let Some(start) = command[offset..].find("{{") {
        let start = offset + start;
        let value_start = start + 2;
        let end = command[value_start..]
            .find("}}")
            .ok_or_else(|| DomainError::Validation("unclosed snippet placeholder".into()))?
            + value_start;
        let name = &command[value_start..end];
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(DomainError::Validation(
                "invalid snippet placeholder name".into(),
            ));
        }
        offset = end + 2;
        spans.push((start..offset, name));
    }
    Ok(spans)
}

/// Extract distinct variable names in their first occurrence order.
pub fn extract_placeholders(command: &str) -> DomainResult<Vec<String>> {
    let mut seen = std::collections::HashSet::new();
    Ok(placeholder_spans(command)?
        .into_iter()
        .filter_map(|(_, name)| seen.insert(name).then(|| name.to_owned()))
        .collect())
}

/// State of one server's execution in a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchExecutionStatus {
    Pending,
    Running,
    Completed { exit_code: Option<u32> },
    Failed { error: DomainError },
    TimedOut,
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_unique_placeholders_in_order() {
        assert_eq!(
            extract_placeholders("echo {{host}} {{PORT_0}} {{host}}").unwrap(),
            ["host", "PORT_0"]
        );
        assert!(extract_placeholders("echo {literal}").unwrap().is_empty());
        let source = "echo Việt {{host}}";
        let spans = placeholder_spans(source).unwrap();
        assert_eq!(&source[spans[0].0.clone()], "{{host}}");
    }

    #[test]
    fn rejects_invalid_placeholders() {
        for input in [
            "{{", "{{host", "{{}}", "{{{a}}}", "{{a-b}}", "{{a b}}", "{{đ}}", "{{a{{b}}",
        ] {
            assert!(extract_placeholders(input).is_err(), "accepted {input}");
        }
    }

    #[test]
    fn validates_snippet_fields() {
        let mut snippet = Snippet {
            id: SnippetId::generate(),
            folder_id: None,
            name: "Test".into(),
            description: String::new(),
            command: "echo {{value}}".into(),
            tags: vec![],
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        assert!(snippet.validate().is_ok());
        snippet.command = " ".into();
        assert!(snippet.validate().is_err());
        snippet.command = "echo {{}}".into();
        assert!(snippet.validate().is_err());
        snippet.command = "echo hello".into();
        snippet.name.clear();
        assert!(snippet.validate().is_err());
    }
}
