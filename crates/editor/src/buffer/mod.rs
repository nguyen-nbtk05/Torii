//! Text buffer, undo/redo history, dirty-state tracking, and line-ending handling.

use std::collections::VecDeque;

use domain::{DomainError, DomainResult};

/// Default remote-open soft limit. Passing `None` represents an explicit override.
pub const DEFAULT_MAX_OPEN_BYTES: u64 = 2 * 1024 * 1024;
const MAX_HISTORY_BYTES: usize = 8 * 1024 * 1024;
const MAX_HISTORY_ENTRIES: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
        }
    }

    /// Choose the dominant newline style. Equal counts favor the first newline.
    pub fn detect(text: &str) -> Self {
        let mut lf = 0;
        let mut crlf = 0;
        let mut first = None;
        for (offset, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                if offset > 0 && text.as_bytes()[offset - 1] == b'\r' {
                    crlf += 1;
                    first.get_or_insert(Self::Crlf);
                } else {
                    lf += 1;
                    first.get_or_insert(Self::Lf);
                }
            }
        }
        if crlf > lf {
            Self::Crlf
        } else if lf > crlf {
            Self::Lf
        } else {
            first.unwrap_or(Self::Lf)
        }
    }
}

pub(crate) fn validate_file_size(size_bytes: u64, max_bytes: Option<u64>) -> DomainResult<()> {
    if let Some(limit_bytes) = max_bytes
        && size_bytes > limit_bytes
    {
        return Err(DomainError::RemoteFileTooLarge {
            size_bytes,
            limit_bytes,
        });
    }
    Ok(())
}

fn validate_text(text: &str) -> DomainResult<()> {
    if text.contains('\0') {
        return Err(DomainError::BinaryFileUnsupported);
    }
    Ok(())
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[derive(Clone, Default)]
struct History {
    entries: VecDeque<String>,
    bytes: usize,
}

impl History {
    fn push(&mut self, text: String) {
        while self.entries.len() >= MAX_HISTORY_ENTRIES
            || self.bytes.saturating_add(text.len()) > MAX_HISTORY_BYTES
        {
            if let Some(oldest) = self.entries.pop_front() {
                self.bytes -= oldest.len();
            } else {
                // A very large explicit-open document exceeds the history budget.
                return;
            }
        }
        self.bytes += text.len();
        self.entries.push_back(text);
    }

    fn pop(&mut self) -> Option<String> {
        let text = self.entries.pop_back()?;
        self.bytes -= text.len();
        Some(text)
    }
}

/// An editable UTF-8 buffer, with LF-normalized widget text and bounded history.
#[derive(Clone)]
pub struct TextBuffer {
    text: String,
    saved_text: String,
    line_ending: LineEnding,
    generation: u64,
    saved_generation: u64,
    undo: History,
    redo: History,
}

// Remote files can contain confidential material. Debug output excludes their contents.
impl std::fmt::Debug for TextBuffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TextBuffer")
            .field("bytes", &self.text.len())
            .field("line_ending", &self.line_ending)
            .field("generation", &self.generation)
            .field("saved_generation", &self.saved_generation)
            .field("dirty", &self.is_dirty())
            .finish_non_exhaustive()
    }
}

impl TextBuffer {
    pub fn open(bytes: &[u8]) -> DomainResult<Self> {
        Self::from_bytes(bytes, Some(DEFAULT_MAX_OPEN_BYTES))
    }

    pub fn from_bytes(bytes: &[u8], max_bytes: Option<u64>) -> DomainResult<Self> {
        validate_file_size(bytes.len() as u64, max_bytes)?;
        let original =
            std::str::from_utf8(bytes).map_err(|_| DomainError::BinaryFileUnsupported)?;
        validate_text(original)?;
        let line_ending = LineEnding::detect(original);
        let text = normalize(original);
        Ok(Self {
            saved_text: text.clone(),
            text,
            line_ending,
            generation: 0,
            saved_generation: 0,
            undo: History::default(),
            redo: History::default(),
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.saved_text
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn saved_generation(&self) -> u64 {
        self.saved_generation
    }

    pub fn set_text(&mut self, text: &str) -> DomainResult<()> {
        validate_text(text)?;
        let normalized = normalize(text);
        if self.text == normalized {
            return Ok(());
        }
        self.undo
            .push(std::mem::replace(&mut self.text, normalized));
        self.redo = History::default();
        self.generation = self.generation.saturating_add(1);
        Ok(())
    }

    pub fn undo(&mut self) -> bool {
        let Some(text) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.text, text));
        self.generation = self.generation.saturating_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(text) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.text, text));
        self.generation = self.generation.saturating_add(1);
        true
    }

    /// Serialize according to the original newline convention.
    pub fn to_bytes(&self) -> Vec<u8> {
        match self.line_ending {
            LineEnding::Lf => self.text.as_bytes().to_vec(),
            LineEnding::Crlf => self.text.replace('\n', "\r\n").into_bytes(),
        }
    }

    /// Record the current state after a successful, verified save.
    pub fn mark_saved(&mut self) {
        self.saved_text.clone_from(&self.text);
        self.saved_generation = self.generation;
    }

    pub(crate) fn continue_generation_after(&mut self, previous: u64) {
        self.generation = previous.saturating_add(1);
        self.saved_generation = self.generation;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_rejects_binary_invalid_utf8_and_oversized_files() {
        assert_eq!(
            TextBuffer::open(b"abc\0abc").unwrap_err(),
            DomainError::BinaryFileUnsupported
        );
        assert_eq!(
            TextBuffer::open(&[0xff]).unwrap_err(),
            DomainError::BinaryFileUnsupported
        );
        let oversized = vec![b'a'; DEFAULT_MAX_OPEN_BYTES as usize + 1];
        assert_eq!(
            TextBuffer::open(&oversized).unwrap_err(),
            DomainError::RemoteFileTooLarge {
                size_bytes: DEFAULT_MAX_OPEN_BYTES + 1,
                limit_bytes: DEFAULT_MAX_OPEN_BYTES,
            }
        );
        assert!(TextBuffer::from_bytes(&oversized, None).is_ok());
        assert!(TextBuffer::open(&oversized[..DEFAULT_MAX_OPEN_BYTES as usize]).is_ok());
    }

    #[test]
    fn preserves_deterministic_lf_and_crlf_conventions() {
        for (bytes, normalized, expected) in [
            (
                "xin chào\nhello\n".as_bytes(),
                "xin chào\nhello\n",
                LineEnding::Lf,
            ),
            (
                "xin chào\r\nhello\r\n".as_bytes(),
                "xin chào\nhello\n",
                LineEnding::Crlf,
            ),
            (b"", "", LineEnding::Lf),
        ] {
            let buffer = TextBuffer::open(bytes).unwrap();
            assert_eq!(buffer.line_ending(), expected);
            assert_eq!(buffer.text(), normalized);
            assert_eq!(buffer.to_bytes(), bytes);
        }
        let mut mixed = TextBuffer::open(b"a\r\nb\nc\r\n").unwrap();
        mixed.set_text("x\ny\r\nz").unwrap();
        assert_eq!(mixed.to_bytes(), b"x\r\ny\r\nz");
        assert_eq!(LineEnding::detect("a\nb\r\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("a\r\nb\n"), LineEnding::Crlf);
    }

    #[test]
    fn dirty_state_and_generations_follow_undo_and_save() {
        let mut buffer = TextBuffer::open(b"old").unwrap();
        buffer.set_text("new").unwrap();
        assert!(buffer.is_dirty());
        assert_eq!(buffer.generation(), 1);
        assert_eq!(buffer.saved_generation(), 0);
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "old");
        assert!(!buffer.is_dirty());
        assert!(buffer.redo());
        buffer.mark_saved();
        assert!(!buffer.is_dirty());
        assert_eq!(buffer.saved_generation(), buffer.generation());
        assert!(buffer.undo());
        assert!(buffer.is_dirty());
        assert!(buffer.redo());
        assert!(!buffer.is_dirty());
        assert!(buffer.set_text("invalid\0").is_err());
        assert_eq!(buffer.text(), "new");
    }
}
