//! Multi-line and control-character paste protection guard.

const PREVIEW_CHAR_LIMIT: usize = 240;

/// Result of evaluating clipboard text prior to forwarding bytes to a remote shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteDecision {
    Allow,
    PromptRequired {
        line_count: usize,
        preview: String,
        contains_control_chars: bool,
    },
}

/// Inspect pasted text for line breaks or dangerous control bytes when protection is enabled.
pub fn evaluate_paste(text: &str, protection_enabled: bool) -> PasteDecision {
    if !protection_enabled || text.is_empty() {
        return PasteDecision::Allow;
    }

    let has_newline = text.contains('\n') || text.contains('\r');
    let contains_control_chars = text
        .bytes()
        .any(|byte| matches!(byte, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0x7F));

    if !has_newline && !contains_control_chars {
        return PasteDecision::Allow;
    }

    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let line_count = normalized.split('\n').count().max(1);
    let preview: String = normalized.chars().take(PREVIEW_CHAR_LIMIT).collect();

    PasteDecision::PromptRequired {
        line_count,
        preview,
        contains_control_chars,
    }
}

/// Encode pasted text for shell delivery, wrapping in bracketed paste markers when active
/// and repeatedly stripping bracketed-paste escape sequences until convergence to prevent
/// nested breakout payloads (such as `\x1b[20\x1b[201~1~`).
pub fn encode_paste_bytes(text: &str, bracketed_paste_mode: bool) -> Vec<u8> {
    let sanitized = strip_bracketed_paste_markers(text);
    if bracketed_paste_mode {
        let mut bytes = Vec::with_capacity(sanitized.len() + 12);
        bytes.extend_from_slice(b"\x1b[200~");
        bytes.extend_from_slice(sanitized.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
        bytes
    } else {
        sanitized
            .replace("\r\n", "\r")
            .replace('\n', "\r")
            .into_bytes()
    }
}

fn strip_bracketed_paste_markers(text: &str) -> String {
    let mut current = text.to_string();
    loop {
        let next = current.replace("\x1b[201~", "").replace("\x1b[200~", "");
        if next.len() == current.len() {
            return next;
        }
        current = next;
    }
}
