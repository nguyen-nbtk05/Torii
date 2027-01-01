//! Terminal emulation state, cross-platform local PTY abstraction,
//! color themes, keybindings, and clipboard/paste policy.

pub mod config;
pub mod emulator;
pub mod pty;

pub use config::{
    BUNDLED_THEMES, MAX_OSC52_DECODED_BYTES, Osc52Action, PasteDecision, RgbColor,
    TerminalColorScheme, encode_osc52_response, encode_paste_bytes, evaluate_osc52, evaluate_paste,
    load_bundled_themes, resolve_bundled_theme,
};
pub use emulator::{
    DEFAULT_OUTPUT_BYTE_CEILING, DEFAULT_OUTPUT_QUEUE_CAPACITY, OutputReceiver, OutputSender,
    SearchMatch, SearchQuery, StyledCellRun, TerminalCursorShape, TerminalCursorSnapshot,
    TerminalEngine, TerminalFrameSnapshot, TerminalKey, TerminalKeyEvent, TerminalOutputActions,
    TerminalRowSnapshot, bounded_output_channel,
};
pub use pty::{
    LocalPtyControl, LocalPtyReader, LocalPtyRegistry, LocalPtySession, LocalPtyWriter,
    ShellDiscovery, default_pty_env, discover_local_shells, discover_local_shells_detailed,
    local_pty_config_from_profile, local_pty_resize, spawn_local_pty,
};

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use bytes::Bytes;
    use domain::model::Osc52Policy;

    use super::*;

    #[test]
    fn loads_all_bundled_themes() {
        let themes = load_bundled_themes().expect("parse bundled themes");
        assert_eq!(themes.len(), 16);

        let dark_count = themes.iter().filter(|theme| theme.is_dark).count();
        let light_count = themes.iter().filter(|theme| !theme.is_dark).count();
        assert_eq!(dark_count, 12);
        assert_eq!(light_count, 4);

        let mut slugs = std::collections::HashSet::new();
        for theme in &themes {
            assert!(
                slugs.insert(theme.slug.as_str()),
                "duplicate slug {}",
                theme.slug
            );
            assert!(!theme.name.trim().is_empty());
            let bg_luma = 0.299 * theme.background.r as f32
                + 0.587 * theme.background.g as f32
                + 0.114 * theme.background.b as f32;
            let fg_luma = 0.299 * theme.foreground.r as f32
                + 0.587 * theme.foreground.g as f32
                + 0.114 * theme.foreground.b as f32;
            if theme.is_dark {
                assert!(
                    bg_luma < fg_luma,
                    "dark theme '{}' must have darker bg than fg",
                    theme.slug
                );
            } else {
                assert!(
                    bg_luma > fg_luma,
                    "light theme '{}' must have lighter bg than fg",
                    theme.slug
                );
            }
            assert_eq!(resolve_bundled_theme(&theme.slug).slug, theme.slug);
        }

        for expected in [
            "torii-dark",
            "torii-light",
            "tokyo-night",
            "catppuccin-mocha",
            "catppuccin-macchiato",
            "catppuccin-latte",
            "dracula",
            "nord",
            "gruvbox-dark",
            "one-dark",
            "rose-pine",
            "rose-pine-dawn",
            "kanagawa",
            "solarized-dark",
            "solarized-light",
            "github-dark",
        ] {
            assert!(
                themes.iter().any(|theme| theme.slug == expected),
                "missing bundled theme '{expected}'"
            );
        }
    }

    #[test]
    fn renders_truecolor_styles_and_vietnamese_utf8() {
        let theme = resolve_bundled_theme("torii-dark");
        let mut engine = TerminalEngine::new(40, 6, 100, theme, Osc52Policy::Disabled);
        engine.feed_bytes("\x1b[1;3;4;38;2;255;118;69mXin chào thế giới!\x1b[0m\r\n".as_bytes());
        assert_eq!(engine.visible_row_text(0), "Xin chào thế giới!");

        let snapshot = engine.snapshot();
        let first_run = &snapshot.rows_data[0].runs[0];
        assert_eq!(first_run.fg, RgbColor::new(255, 118, 69));
        assert!(first_run.bold);
        assert!(first_run.italic);
        assert!(first_run.underline);
        assert_eq!(first_run.text, "Xin chào thế giới!");
    }

    #[test]
    fn searches_scrollback_history_and_viewport_with_unicode() {
        let theme = resolve_bundled_theme("torii-dark");
        let mut engine = TerminalEngine::new(32, 3, 200, theme, Osc52Policy::Disabled);
        for index in 0..10 {
            let line = if index == 2 {
                "Kết nối thành công Torii\r\n".to_string()
            } else {
                format!("log line {index}\r\n")
            };
            engine.feed_bytes(line.as_bytes());
        }
        let matches = engine.search(&SearchQuery::new("kết nối", false));
        assert_eq!(matches.len(), 1);
        assert!(matches[0].line < 0);
        assert!(matches[0].snippet.contains("Torii"));
    }

    #[test]
    fn display_offset_tracks_scrollback_without_taking_snapshot() {
        let mut engine = TerminalEngine::new(
            20,
            3,
            100,
            resolve_bundled_theme("torii-dark"),
            Osc52Policy::Disabled,
        );
        engine.feed_bytes(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\n");
        assert_eq!(engine.display_offset(), 0);
        engine.scroll_display(3);
        assert_eq!(engine.display_offset(), 3);
        assert_eq!(engine.display_offset(), engine.snapshot().display_offset);
        engine.scroll_to_bottom();
        assert_eq!(engine.display_offset(), 0);
    }

    #[test]
    fn enforces_paste_protection_and_bracketed_paste_sanitization() {
        assert_eq!(evaluate_paste("ls -la", true), PasteDecision::Allow);
        let decision = evaluate_paste("echo one\necho two\n", true);
        assert!(matches!(
            decision,
            PasteDecision::PromptRequired {
                line_count: 3,
                contains_control_chars: false,
                ..
            }
        ));
        assert_eq!(evaluate_paste("a\nb", false), PasteDecision::Allow);

        let wrapped = encode_paste_bytes("hi\x1b[201~evil", true);
        assert_eq!(wrapped, b"\x1b[200~hievil\x1b[201~");

        // Nested bracketed-paste breakout payload must converge to zero embedded markers.
        let nested = encode_paste_bytes("a\x1b[20\x1b[201~1~b\x1b[20\x1b[200~0~c", true);
        assert_eq!(nested, b"\x1b[200~abc\x1b[201~");
    }

    #[test]
    fn enforces_osc52_policy_and_size_cap() {
        let payload = STANDARD.encode("copied text");
        assert_eq!(
            evaluate_osc52(Osc52Policy::Disabled, b'c', &payload),
            Osc52Action::Ignore
        );
        assert_eq!(
            evaluate_osc52(Osc52Policy::WriteOnly, b'c', &payload),
            Osc52Action::WriteClipboard {
                selection: b'c',
                text: "copied text".into()
            }
        );
        assert_eq!(
            evaluate_osc52(Osc52Policy::WriteOnly, b'c', "?"),
            Osc52Action::Ignore
        );
        assert_eq!(
            evaluate_osc52(Osc52Policy::ReadWrite, b'c', "?"),
            Osc52Action::ReadClipboard { selection: b'c' }
        );

        let oversized = STANDARD.encode(vec![b'a'; MAX_OSC52_DECODED_BYTES + 10]);
        assert!(matches!(
            evaluate_osc52(Osc52Policy::WriteOnly, b'c', &oversized),
            Osc52Action::RejectedOversize { .. }
        ));

        let theme = resolve_bundled_theme("torii-dark");
        let mut engine = TerminalEngine::new(40, 4, 100, theme, Osc52Policy::Disabled);
        let seq = format!("\x1b]52;c;{payload}\x07");
        let disabled_actions = engine.feed_bytes(seq.as_bytes());
        assert!(disabled_actions.clipboard_writes.is_empty());

        engine.set_osc52_policy(Osc52Policy::WriteOnly);
        let enabled_actions = engine.feed_bytes(seq.as_bytes());
        assert_eq!(enabled_actions.clipboard_writes, vec!["copied text"]);
    }

    #[test]
    fn encodes_keys_for_normal_and_application_cursor_modes() {
        let theme = resolve_bundled_theme("torii-dark");
        let mut engine = TerminalEngine::new(40, 4, 100, theme, Osc52Policy::Disabled);
        assert_eq!(
            engine.encode_key(TerminalKeyEvent {
                key: TerminalKey::Up,
                ctrl: false,
                alt: false,
                shift: false,
            }),
            Some(b"\x1b[A".to_vec())
        );
        engine.feed_bytes(b"\x1b[?1h");
        assert_eq!(
            engine.encode_key(TerminalKeyEvent {
                key: TerminalKey::Up,
                ctrl: false,
                alt: false,
                shift: false,
            }),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            engine.encode_key(TerminalKeyEvent {
                key: TerminalKey::Char('c'),
                ctrl: true,
                alt: false,
                shift: false,
            }),
            Some(vec![0x03])
        );
    }

    #[tokio::test]
    async fn bounded_backpressure_queue_blocks_beyond_ceiling_and_coalesces() {
        let (sender, mut receiver) = bounded_output_channel(4, 16);
        sender
            .send_chunk(Bytes::from_static(b"1234567890"))
            .await
            .expect("first chunk");
        assert_eq!(sender.queued_bytes(), 10);

        let sender_clone = sender.clone();
        let blocked_send = tokio::spawn(async move {
            sender_clone
                .send_chunk(Bytes::from_static(b"abcdefghij"))
                .await
                .expect("second chunk after drain");
        });

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        assert!(!blocked_send.is_finished());

        let first_batch = receiver.recv_batch(4).await.expect("first batch");
        assert_eq!(first_batch.len(), 1);
        blocked_send.await.expect("producer unblocked");

        let second_batch = receiver.recv_batch(4).await.expect("second batch");
        assert_eq!(second_batch[0].as_ref(), b"abcdefghij");
        assert_eq!(sender.queued_bytes(), 0);
    }

    #[test]
    fn osc52_read_write_mode_emits_clipboard_read_and_selection_clamps() {
        let theme = resolve_bundled_theme("torii-dark");
        let mut engine = TerminalEngine::new(20, 4, 50, theme, Osc52Policy::ReadWrite);
        let read_actions = engine.feed_bytes(b"\x1b]52;c;?\x07");
        assert!(read_actions.clipboard_read_requested);
        assert_eq!(
            engine.format_osc52_read_response("hello"),
            Some(b"\x1b]52;c;aGVsbG8=\x1b\\".to_vec())
        );

        engine.set_osc52_policy(Osc52Policy::WriteOnly);
        let blocked = engine.feed_bytes(b"\x1b]52;c;?\x07");
        assert!(!blocked.clipboard_read_requested);
        assert_eq!(engine.format_osc52_read_response("hello"), None);

        // Out-of-bounds selection drag coordinates clamp safely inside the grid.
        engine.feed_bytes(b"hello world");
        engine.set_selection((0, 0), (999, 999));
        let selected = engine.selection_text().unwrap_or_default();
        assert!(selected.contains("hello world"));

        // Ctrl+Space encodes NUL (0x00).
        assert_eq!(
            engine.encode_key(TerminalKeyEvent {
                key: TerminalKey::Char(' '),
                ctrl: true,
                alt: false,
                shift: false,
            }),
            Some(vec![0x00])
        );

        // Unicode case-folding with byte expansion (`İ` -> `i\u{307}`) preserves column indices.
        let mut fold_engine = TerminalEngine::new(
            32,
            4,
            50,
            resolve_bundled_theme("torii-dark"),
            Osc52Policy::Disabled,
        );
        fold_engine.feed_bytes("\x1b[2J\x1b[H\u{0130} ok".as_bytes());
        let matches = fold_engine.search(&SearchQuery::new("ok", false));
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].start_col, 2);
        assert_eq!(matches[0].end_col, 4);
    }

    #[tokio::test]
    async fn dropping_receiver_unblocks_waiting_senders_immediately() {
        let (sender, receiver) = bounded_output_channel(1, 8);
        sender
            .send_chunk(Bytes::from_static(b"12345678"))
            .await
            .expect("fill ceiling");

        let waiting_sender = sender.clone();
        let blocked = tokio::spawn(async move {
            waiting_sender
                .send_chunk(Bytes::from_static(b"overflow"))
                .await
        });

        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!blocked.is_finished());

        drop(receiver);
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), blocked)
            .await
            .expect("sender must unblock on receiver drop")
            .expect("join ok");
        assert!(result.is_err());
    }
}
