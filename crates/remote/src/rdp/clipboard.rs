//! RDP CLIPRDR virtual channel adapter and UTF-16LE clipboard codec.
//!
//! `crates/remote` deliberately avoids OS clipboard crates; clipboard text flows purely through
//! `RemoteDesktopEvent::ClipboardReceived` and `RemoteDesktopCommand::SendClipboard` capped at
//! 1 MiB of decoded UTF-8 text.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_core::AsAny;
use tokio::sync::mpsc;

use crate::driver::MAX_CLIPBOARD_BYTES;

/// Result of encoding local text into CLIPRDR wire bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpEncodedClipboard {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

/// Truncate UTF-8 text cleanly at `max_bytes` on a scalar character boundary.
fn truncate_utf8_to_bytes(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    (&text[..end], true)
}

/// Encode UTF-8 text into NUL-terminated `CF_UNICODETEXT` (`utf16le`) bytes, bounding decoded text at `max_decoded_bytes`.
pub fn encode_utf16le_clipboard(text: &str, max_decoded_bytes: usize) -> RdpEncodedClipboard {
    let (bounded, truncated) = truncate_utf8_to_bytes(text, max_decoded_bytes);
    let mut bytes = Vec::with_capacity(bounded.len().saturating_mul(2).saturating_add(2));
    for unit in bounded.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    RdpEncodedClipboard { bytes, truncated }
}

/// Decode `CF_UNICODETEXT` (`utf16le`) bytes into UTF-8 text, stopping at the first UTF-16 NUL and capping at `max_decoded_bytes`.
pub fn decode_utf16le_clipboard(raw: &[u8], max_decoded_bytes: usize) -> String {
    let even_len = raw.len() & !1usize;
    let mut units = Vec::with_capacity(even_len / 2);
    for chunk in raw[..even_len].as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*chunk);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    let decoded = String::from_utf16_lossy(&units);
    truncate_utf8_to_bytes(&decoded, max_decoded_bytes)
        .0
        .to_owned()
}

/// Encode UTF-8 text into NUL-terminated legacy `CF_TEXT` bytes (ISO 8859-1 replacement), bounded at `max_decoded_bytes`.
pub fn encode_ansi_clipboard(text: &str, max_decoded_bytes: usize) -> RdpEncodedClipboard {
    let (bounded, truncated) = truncate_utf8_to_bytes(text, max_decoded_bytes);
    let mut bytes = Vec::with_capacity(bounded.len().saturating_add(1));
    for ch in bounded.chars() {
        let code = ch as u32;
        if code <= 0xFF {
            bytes.push(code as u8);
        } else {
            bytes.push(b'?');
        }
    }
    bytes.push(0);
    RdpEncodedClipboard { bytes, truncated }
}

/// Decode NUL-terminated `CF_TEXT` bytes into UTF-8 text bounded at `max_decoded_bytes`.
pub fn decode_ansi_clipboard(raw: &[u8], max_decoded_bytes: usize) -> String {
    let len = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let decoded: String = raw[..len].iter().map(|&byte| byte as char).collect();
    truncate_utf8_to_bytes(&decoded, max_decoded_bytes)
        .0
        .to_owned()
}

/// Internal signals emitted by `ToriiCliprdrBackend` for the RDP session loop to process on the active `CliprdrClient`.
#[derive(Debug)]
pub(crate) enum RdpClipboardAction {
    Ready,
    RequestInitialFormatList,
    InitiatePaste(ClipboardFormatId),
    SubmitFormatData(OwnedFormatDataResponse),
    RemoteTextReceived(String),
    Warning(String),
}

/// Shared local clipboard snapshot owned by the RDP session and read lazily when the remote requests `FormatDataRequest`.
#[derive(Debug, Default, Clone)]
pub(crate) struct SharedLocalClipboard {
    text: Arc<Mutex<Option<String>>>,
}

impl SharedLocalClipboard {
    pub(crate) fn set_text(&self, next: String) -> bool {
        let (bounded, truncated) = truncate_utf8_to_bytes(&next, MAX_CLIPBOARD_BYTES);
        let owned = bounded.to_owned();
        match self.text.lock() {
            Ok(mut guard) => *guard = Some(owned),
            Err(poisoned) => *poisoned.into_inner() = Some(owned),
        }
        truncated
    }

    fn take_snapshot(&self) -> Option<String> {
        match self.text.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

/// In-memory IronRDP `CliprdrBackend` forwarding text formats between the session channel and Torii events.
#[derive(Debug)]
pub(crate) struct ToriiCliprdrBackend {
    local: SharedLocalClipboard,
    action_tx: mpsc::UnboundedSender<RdpClipboardAction>,
    pending_requested_formats: VecDeque<ClipboardFormatId>,
    temp_dir: String,
    start_instant: std::time::Instant,
}

impl ToriiCliprdrBackend {
    pub(crate) fn new(
        local: SharedLocalClipboard,
        action_tx: mpsc::UnboundedSender<RdpClipboardAction>,
    ) -> Self {
        Self {
            local,
            action_tx,
            pending_requested_formats: VecDeque::new(),
            temp_dir: std::env::temp_dir().to_string_lossy().into_owned(),
            start_instant: std::time::Instant::now(),
        }
    }

    fn emit(&self, action: RdpClipboardAction) {
        if self.action_tx.send(action).is_err() {
            tracing::debug!("RDP clipboard action receiver dropped");
        }
    }
}

impl AsAny for ToriiCliprdrBackend {
    fn as_any(&self) -> &dyn core::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}

impl CliprdrBackend for ToriiCliprdrBackend {
    fn max_message_size(&self) -> Option<usize> {
        Some(MAX_CLIPBOARD_BYTES.saturating_mul(2).saturating_add(4096))
    }

    fn temporary_directory(&self) -> &str {
        &self.temp_dir
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::USE_LONG_FORMAT_NAMES
    }

    fn on_ready(&mut self) {
        self.emit(RdpClipboardAction::Ready);
    }

    fn on_request_format_list(&mut self) {
        self.emit(RdpClipboardAction::RequestInitialFormatList);
    }

    fn on_process_negotiated_capabilities(
        &mut self,
        _capabilities: ClipboardGeneralCapabilityFlags,
    ) {
    }

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        let chosen = available_formats
            .iter()
            .find(|fmt| fmt.id == ClipboardFormatId::CF_UNICODETEXT)
            .or_else(|| {
                available_formats
                    .iter()
                    .find(|fmt| fmt.id == ClipboardFormatId::CF_TEXT)
            });

        if let Some(fmt) = chosen {
            self.pending_requested_formats.push_back(fmt.id);
            self.emit(RdpClipboardAction::InitiatePaste(fmt.id));
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        let Some(text) = self.local.take_snapshot() else {
            self.emit(RdpClipboardAction::SubmitFormatData(
                OwnedFormatDataResponse::new_error(),
            ));
            return;
        };

        let response = match request.format {
            ClipboardFormatId::CF_UNICODETEXT => {
                let encoded = encode_utf16le_clipboard(&text, MAX_CLIPBOARD_BYTES);
                if encoded.truncated {
                    self.emit(RdpClipboardAction::Warning(
                        "RDP clipboard payload exceeded 1 MiB limit and was truncated".into(),
                    ));
                }
                OwnedFormatDataResponse::new_data(encoded.bytes)
            }
            ClipboardFormatId::CF_TEXT => {
                let encoded = encode_ansi_clipboard(&text, MAX_CLIPBOARD_BYTES);
                OwnedFormatDataResponse::new_data(encoded.bytes)
            }
            _ => OwnedFormatDataResponse::new_error(),
        };
        self.emit(RdpClipboardAction::SubmitFormatData(response));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let requested = self.pending_requested_formats.pop_front();
        if response.is_error() {
            return;
        }
        let text = match requested {
            Some(ClipboardFormatId::CF_TEXT) => {
                decode_ansi_clipboard(response.data(), MAX_CLIPBOARD_BYTES)
            }
            _ => decode_utf16le_clipboard(response.data(), MAX_CLIPBOARD_BYTES),
        };
        self.emit(RdpClipboardAction::RemoteTextReceived(text));
    }

    fn on_file_contents_request(&mut self, _request: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _data_id: LockDataId) {}

    fn on_unlock(&mut self, _data_id: LockDataId) {}

    fn now_ms(&self) -> u64 {
        u64::try_from(self.start_instant.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16le_clipboard_codec_round_trips_unicode_nul_and_1mib_cap() {
        let sample = "Xin chào Torii 🚀\r\nLine two";
        let encoded = encode_utf16le_clipboard(sample, MAX_CLIPBOARD_BYTES);
        assert!(!encoded.truncated);
        assert!(encoded.bytes.ends_with(&[0x00, 0x00]));
        assert_eq!(
            decode_utf16le_clipboard(&encoded.bytes, MAX_CLIPBOARD_BYTES),
            sample
        );

        // Decodes cleanly up to the first UTF-16 NUL and tolerates trailing odd byte.
        let mut with_extra = encode_utf16le_clipboard("first", MAX_CLIPBOARD_BYTES).bytes;
        with_extra
            .extend_from_slice(&encode_utf16le_clipboard("ignored", MAX_CLIPBOARD_BYTES).bytes);
        with_extra.push(0xAA);
        assert_eq!(
            decode_utf16le_clipboard(&with_extra, MAX_CLIPBOARD_BYTES),
            "first"
        );

        // Strict 1 MiB cap on decoded UTF-8 bytes without splitting multi-byte chars.
        let oversized = "é".repeat(MAX_CLIPBOARD_BYTES);
        let capped = encode_utf16le_clipboard(&oversized, MAX_CLIPBOARD_BYTES);
        assert!(capped.truncated);
        let decoded = decode_utf16le_clipboard(&capped.bytes, MAX_CLIPBOARD_BYTES);
        assert!(decoded.len() <= MAX_CLIPBOARD_BYTES);
        assert!(decoded.chars().all(|ch| ch == 'é'));
    }

    #[test]
    fn ansi_clipboard_codec_replaces_non_latin_and_caps_at_1mib() {
        let encoded = encode_ansi_clipboard("ok 🚀", MAX_CLIPBOARD_BYTES);
        assert!(!encoded.truncated);
        assert_eq!(
            decode_ansi_clipboard(&encoded.bytes, MAX_CLIPBOARD_BYTES),
            "ok ?"
        );
    }

    #[test]
    fn queued_format_requests_stay_fifo_even_when_error_response_arrives() {
        let shared = SharedLocalClipboard::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut backend = ToriiCliprdrBackend::new(shared, tx);

        backend.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_TEXT)]);
        backend.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
        assert!(matches!(
            rx.try_recv(),
            Ok(RdpClipboardAction::InitiatePaste(id)) if id == ClipboardFormatId::CF_TEXT
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(RdpClipboardAction::InitiatePaste(id)) if id == ClipboardFormatId::CF_UNICODETEXT
        ));

        // First response errors -> must consume CF_TEXT from the front so the second decodes as UTF-16LE.
        backend.on_format_data_response(FormatDataResponse::new_error());
        assert!(rx.try_recv().is_err());

        let utf16 = encode_utf16le_clipboard("héllo", MAX_CLIPBOARD_BYTES).bytes;
        let data_resp = FormatDataResponse::new_data(&utf16);
        backend.on_format_data_response(data_resp);
        assert!(matches!(
            rx.try_recv(),
            Ok(RdpClipboardAction::RemoteTextReceived(text)) if text == "héllo"
        ));
    }
}
