//! Validate remote entry names before mapping them to local file paths.

use std::fs;
use std::path::{Component, Path, PathBuf};

use domain::{DomainError, DomainResult};

/// Apply portable filename rules, including Windows devices and alternate data streams.
pub fn validate_entry_name(name: &str) -> DomainResult<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        })
        || reserved
    {
        return Err(DomainError::PathTraversalRejected(name.into()));
    }
    Ok(())
}

/// Resolve a relative destination beneath an existing, caller-selected local root.
/// Inspect every existing component without following symbolic links. New directory
/// components remain lexical children of the last verified directory.
pub fn resolve_local_destination(root: &Path, relative: &Path) -> DomainResult<PathBuf> {
    let canonical_root = fs::canonicalize(root).map_err(|err| {
        DomainError::Storage(format!("resolve local root '{}': {err}", root.display()))
    })?;
    if !canonical_root.is_dir() {
        return Err(DomainError::PathTraversalRejected(
            root.display().to_string(),
        ));
    }
    let mut destination = canonical_root.clone();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(DomainError::PathTraversalRejected(
                relative.display().to_string(),
            ));
        };
        let name = name
            .to_str()
            .ok_or_else(|| DomainError::PathTraversalRejected(relative.display().to_string()))?;
        validate_entry_name(name)?;
        destination.push(name);
        match fs::symlink_metadata(&destination) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink()
                    || (components.peek().is_some() && !metadata.is_dir())
                {
                    return Err(DomainError::PathTraversalRejected(
                        destination.display().to_string(),
                    ));
                }
                let canonical = fs::canonicalize(&destination).map_err(|err| {
                    DomainError::Storage(format!(
                        "resolve local destination '{}': {err}",
                        destination.display()
                    ))
                })?;
                if !canonical.starts_with(&canonical_root) || canonical == canonical_root {
                    return Err(DomainError::PathTraversalRejected(
                        destination.display().to_string(),
                    ));
                }
                destination = canonical;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(DomainError::Storage(format!(
                    "inspect local destination '{}': {err}",
                    destination.display()
                )));
            }
        }
    }
    if destination == canonical_root || !destination.starts_with(&canonical_root) {
        return Err(DomainError::PathTraversalRejected(
            relative.display().to_string(),
        ));
    }
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nonportable_or_escaping_entry_names() {
        for name in [
            "",
            ".",
            "..",
            "../etc/passwd",
            "..\\evil",
            "a/b",
            "a\\b",
            "\0",
            "a\0b",
            "CON",
            "con.txt",
            "CON .txt",
            "LPT1",
            "com9.log",
            "PRN",
            "AUX",
            "NUL",
            "foo. ",
            "foo.",
            "file:stream",
            "C:drive",
        ] {
            assert!(
                matches!(
                    validate_entry_name(name),
                    Err(DomainError::PathTraversalRejected(_))
                ),
                "accepted {name:?}"
            );
        }
        for name in [
            "đọc.txt",
            "thư mục",
            "文件",
            ".gitignore",
            "COM10.txt",
            "report 2026.md",
        ] {
            assert!(validate_entry_name(name).is_ok(), "rejected {name}");
        }
    }

    #[test]
    fn resolves_new_children_and_rejects_escape() {
        let root = tempfile::tempdir().unwrap();
        let path = resolve_local_destination(root.path(), Path::new("mới/đọc.txt")).unwrap();
        assert_eq!(
            path,
            fs::canonicalize(root.path()).unwrap().join("mới/đọc.txt")
        );
        assert!(resolve_local_destination(root.path(), Path::new("../escape")).is_err());
        assert!(resolve_local_destination(root.path(), Path::new("CON")).is_err());
        assert!(resolve_local_destination(root.path(), Path::new("")).is_err());
    }

    #[test]
    fn rejects_local_symlink_escape() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = root.path().join("linked");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_dir(outside.path(), &link) {
            // Windows requires Developer Mode or privileges for symlink creation.
            assert!(matches!(error.raw_os_error(), Some(1314 | 5)));
            return;
        }
        assert!(matches!(
            resolve_local_destination(root.path(), Path::new("linked/escape")),
            Err(DomainError::PathTraversalRejected(_))
        ));
        assert!(!outside.path().join("escape").exists());
    }
}
