//! OSC 52 clipboard policy enforcement and payload size validation.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use domain::model::Osc52Policy;

/// Maximum decoded OSC 52 clipboard write size allowed (1 MiB per contract).
pub const MAX_OSC52_DECODED_BYTES: usize = 1_048_576;

/// Action emitted after validating a remote OSC 52 clipboard request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Osc52Action {
    Ignore,
    WriteClipboard { selection: u8, text: String },
    ReadClipboard { selection: u8 },
    RejectedOversize { decoded_len: usize },
    RejectedInvalidEncoding,
}

/// Enforce [`Osc52Policy`] and size limits on a decoded OSC 52 sequence.
pub fn evaluate_osc52(policy: Osc52Policy, selection: u8, payload: &str) -> Osc52Action {
    if policy == Osc52Policy::Disabled {
        return Osc52Action::Ignore;
    }

    if payload == "?" {
        return match policy {
            Osc52Policy::ReadWrite => Osc52Action::ReadClipboard { selection },
            Osc52Policy::Disabled | Osc52Policy::WriteOnly => Osc52Action::Ignore,
        };
    }

    let compact: String = payload
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    // Upper-bound decoded size check before allocating the output buffer.
    let estimated_max = (compact.len() / 4).saturating_mul(3).saturating_add(3);
    if estimated_max > MAX_OSC52_DECODED_BYTES + 3 {
        return Osc52Action::RejectedOversize {
            decoded_len: estimated_max,
        };
    }

    let Ok(decoded) = STANDARD.decode(&compact) else {
        return Osc52Action::RejectedInvalidEncoding;
    };
    if decoded.len() > MAX_OSC52_DECODED_BYTES {
        return Osc52Action::RejectedOversize {
            decoded_len: decoded.len(),
        };
    }

    let text = String::from_utf8_lossy(&decoded).into_owned();
    Osc52Action::WriteClipboard { selection, text }
}

/// Format an OSC 52 clipboard response carrying local clipboard contents.
pub fn encode_osc52_response(selection: u8, text: &str) -> Vec<u8> {
    let encoded = STANDARD.encode(text.as_bytes());
    format!("\x1b]52;{};{}\x1b\\", selection as char, encoded).into_bytes()
}
