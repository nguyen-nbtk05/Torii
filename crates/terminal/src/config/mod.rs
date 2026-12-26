//! Terminal themes, paste protection, and OSC 52 clipboard policy helpers.

pub mod osc52;
pub mod paste_guard;
pub mod theme;

pub use osc52::{MAX_OSC52_DECODED_BYTES, Osc52Action, encode_osc52_response, evaluate_osc52};
pub use paste_guard::{PasteDecision, encode_paste_bytes, evaluate_paste};
pub use theme::{
    BUNDLED_THEMES, RgbColor, TerminalColorScheme, load_bundled_themes, resolve_bundled_theme,
};
