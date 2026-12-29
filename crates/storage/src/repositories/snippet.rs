//! SQLite persistence for validated command snippets.

use domain::DomainResult;
use domain::model::{Snippet, SnippetId};
use domain::traits::{BoxFuture, SnippetRepository};
use rusqlite::{OptionalExtension, Row, params};

use super::{map_sql_err, parse_optional_id, parse_required_id};
use crate::db::StorageHandle;

const SELECT_SNIPPET: &str = "SELECT id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms FROM snippets";

#[derive(Clone)]
pub struct SqliteSnippetRepository {
    handle: StorageHandle,
}

impl SqliteSnippetRepository {
    pub fn new(handle: StorageHandle) -> Self {
        Self { handle }
    }
}

pub(crate) fn read_snippet(row: &Row<'_>) -> rusqlite::Result<Snippet> {
    let tags_json: String = row.get(5)?;
    let tags = serde_json::from_str::<Vec<String>>(&tags_json).map_err(|err| {
        let error = domain::DomainError::Validation(format!(
            "snippet tags_json must be a JSON array of strings (line {}, column {})",
            err.line(),
            err.column()
        ));
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let snippet = Snippet {
        id: parse_required_id(row.get(0)?)?,
        folder_id: parse_optional_id(row.get(1)?)?,
        name: row.get(2)?,
        description: row.get(3)?,
        command: row.get(4)?,
        tags,
        created_at_ms: row.get(6)?,
        updated_at_ms: row.get(7)?,
    };
    snippet.validate().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(snippet)
}

impl SnippetRepository for SqliteSnippetRepository {
    fn list(&self) -> BoxFuture<'_, DomainResult<Vec<Snippet>>> {
        Box::pin(async move {
            self.handle
                .with_connection(|conn| {
                    let mut statement = conn
                        .prepare(&format!("{SELECT_SNIPPET} ORDER BY name, id"))
                        .map_err(|err| map_sql_err("prepare snippet list", err))?;
                    statement
                        .query_map([], read_snippet)
                        .map_err(|err| map_sql_err("query snippets", err))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(|err| map_sql_err("read snippets", err))
                })
                .await
        })
    }

    fn get(&self, id: SnippetId) -> BoxFuture<'_, DomainResult<Option<Snippet>>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    conn.query_row(
                        &format!("{SELECT_SNIPPET} WHERE id = ?1"),
                        params![id.as_canonical_string()],
                        read_snippet,
                    )
                    .optional()
                    .map_err(|err| map_sql_err("get snippet", err))
                })
                .await
        })
    }

    fn save<'a>(&'a self, snippet: &'a Snippet) -> BoxFuture<'a, DomainResult<()>> {
        Box::pin(async move {
            snippet.validate()?;
            let snippet = snippet.clone();
            self.handle.with_connection(move |conn| {
                let tags_json = serde_json::to_string(&snippet.tags).map_err(|err| {
                    domain::DomainError::Storage(format!("serialize snippet tags: {err}"))
                })?;
                conn.execute(
                    "INSERT INTO snippets (id, folder_id, name, description, command, tags_json, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(id) DO UPDATE SET folder_id = excluded.folder_id, name = excluded.name,
                         description = excluded.description, command = excluded.command,
                         tags_json = excluded.tags_json, updated_at_ms = excluded.updated_at_ms",
                    params![snippet.id.as_canonical_string(), snippet.folder_id.map(|id| id.as_canonical_string()), snippet.name, snippet.description, snippet.command, tags_json, snippet.created_at_ms, snippet.updated_at_ms],
                ).map_err(|err| map_sql_err("save snippet", err))?;
                Ok(())
            }).await
        })
    }

    fn delete(&self, id: SnippetId) -> BoxFuture<'_, DomainResult<()>> {
        Box::pin(async move {
            self.handle
                .with_connection(move |conn| {
                    conn.execute(
                        "DELETE FROM snippets WHERE id = ?1",
                        params![id.as_canonical_string()],
                    )
                    .map_err(|err| map_sql_err("delete snippet", err))?;
                    Ok(())
                })
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use domain::model::{Folder, FolderId};
    use domain::traits::FolderRepository;

    use super::*;
    use crate::SqliteFolderRepository;

    #[tokio::test]
    async fn snippet_crud_folder_deletion_and_strict_load_validation() {
        let handle = StorageHandle::open_in_memory().unwrap();
        let repository = SqliteSnippetRepository::new(handle.clone());
        let folders = SqliteFolderRepository::new(handle.clone());
        let folder = Folder {
            id: FolderId::generate(),
            name: "Operations".into(),
            parent_id: None,
            sort_order: 0,
            created_at_ms: 10,
            updated_at_ms: 10,
        };
        folders.save(&folder).await.unwrap();
        let mut snippet = Snippet {
            id: SnippetId::generate(),
            folder_id: Some(folder.id),
            name: "Check".into(),
            description: "Check logs".into(),
            command: "journalctl -u {{service}}".into(),
            tags: vec!["log".into(), "tiếng Việt".into()],
            created_at_ms: 20,
            updated_at_ms: 20,
        };
        repository.save(&snippet).await.unwrap();
        assert_eq!(repository.list().await.unwrap(), [snippet.clone()]);
        snippet.name = "Check service".into();
        snippet.updated_at_ms = 30;
        repository.save(&snippet).await.unwrap();
        assert_eq!(
            repository.get(snippet.id).await.unwrap(),
            Some(snippet.clone())
        );
        folders.delete(folder.id).await.unwrap();
        snippet.folder_id = None;
        let detached = repository.get(snippet.id).await.unwrap().unwrap();
        assert!(detached.updated_at_ms > snippet.updated_at_ms);
        snippet.updated_at_ms = detached.updated_at_ms;
        assert_eq!(
            repository.get(snippet.id).await.unwrap(),
            Some(snippet.clone())
        );

        let mut invalid = snippet.clone();
        invalid.command = "{{}}".into();
        assert!(repository.save(&invalid).await.is_err());
        assert_eq!(
            repository.get(snippet.id).await.unwrap(),
            Some(snippet.clone())
        );

        for bad_json in ["{", "{}", "null", "[1]", "[\"valid\", false]"] {
            handle
                .with_connection(move |conn| {
                    conn.execute("UPDATE snippets SET tags_json = ?1", [bad_json])
                        .map_err(|err| map_sql_err("inject tags", err))?;
                    Ok(())
                })
                .await
                .unwrap();
            assert!(repository.get(snippet.id).await.is_err());
            assert!(repository.list().await.is_err());
        }
        repository.save(&snippet).await.unwrap();
        handle
            .with_connection(|conn| {
                conn.execute("UPDATE snippets SET command = '{{}}'", [])
                    .map_err(|err| map_sql_err("inject command", err))?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(repository.get(snippet.id).await.is_err());
        repository.delete(snippet.id).await.unwrap();
        assert!(repository.get(snippet.id).await.unwrap().is_none());
    }
}
