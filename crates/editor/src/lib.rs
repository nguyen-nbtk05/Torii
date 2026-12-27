//! Lightweight built-in code editor core for remote SFTP and local file editing.

pub mod buffer;
pub mod highlight;
pub mod search;
pub mod sync_back;

pub use buffer::{DEFAULT_MAX_OPEN_BYTES, LineEnding, TextBuffer};
pub use highlight::detect_language;
pub use search::{SearchDirection, SearchQuery, find_matches, find_next, replace_all};
pub use sync_back::{ConflictPolicy, RemoteBaseline, RemoteDocumentSession, WriteMode};
