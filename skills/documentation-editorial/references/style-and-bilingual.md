# Style, Markdown Conventions, and Bilingual Parity

## Technical Tone and Clarity

Write direct, objective engineering prose appropriate for a systems and desktop software project.

- Lead with concrete behavior, boundaries, invariants, or explicit status (planned vs implemented) instead of promotional filler.
- Eliminate vague superlatives (`"blazingly fast"`, `"seamless"`, `"robust"` without concrete backing), conversational filler, and implementation diaries (`"added in last refactor"`).
- Name the exact architectural layer or component responsible rather than hiding ownership in passive voice.

---

## Markdown Formatting Conventions

These rules apply identically to English and Vietnamese files and are validated by `cargo xtask quality docs`:

- **Single-line physical prose paragraphs:** Write every Markdown prose paragraph on one continuous physical line separated by blank lines. Keep normal multi-line structure for headings, lists, blockquotes, tables, and fenced code blocks.
- **Sentence-case headings:** Capitalize only the first word and proper nouns, protocol names, or exact identifiers. Keep heading counts and nesting levels (`#` through `######`) identical across every EN-VI pair.
- **Tables vs lists:** Use tables when comparing three or more attributes per row; use bullet or numbered lists for flat enumerations or ordered steps.
- **Descriptive link text:** Avoid bare URLs or generic `"here"` links. Inside `docs/vi/`, link to Vietnamese counterparts whenever localized files exist.
- **No consecutive duplicate commands:** Inside fenced shell blocks, avoid duplicate consecutive command lines.
- **No temporary work codes or PR numbers:** Never embed PR numbers, temporary revision suffixes (`V1`), or campaign codes (`CP1`) inside maintained documentation.

---

## Bilingual Synchronization and Contextual Translation

English and Vietnamese documents must convey equivalent technical meaning, structure, status, and limitations without mechanical word-for-word translation.

### Tokens That Must Never Be Translated

- Product and project names (`Torii`, `Rayon`, `GPUI`, `gpui-kit`, `MobaXterm`, `OpenSSH`, `Cloudflare Access`, `SQLite`, `Ghostty`).
- Rust crate names, Cargo commands, module paths, types, traits, and CLI flags (`cargo test`, `cargo xtask quality`, `Result<T, E>`, `ProxyJump`, `SSH_AUTH_SOCK`).
- Protocol names, standards, and canonical wire tokens (`SSH`, `SFTP`, `SOCKS5`, `TLS`, `WebSocket`, `VNC`, `RDP`, `ConPTY`, `PTY`, `OSC 52`, `CVE-2019-6111`).

### Contextual Glossary (English and Vietnamese)

Introduce unfamiliar technical concepts naturally in Vietnamese (optionally keeping the English term in parentheses on first use), then use consistent wording across the document.

| English term and context | Preferred Vietnamese phrasing | Avoid this mechanical error |
| --- | --- | --- |
| `registry` (lookup table of handlers or drivers) | `bộ đăng ký` | `danh mục bộ xử lý` |
| `OS keyring` / `credential store` | `trình quản lý khóa hệ thống (OS Keyring)` | `móc khóa hệ thống` |
| `shell` (interactive command interpreter) | `shell` / `trình bao dòng lệnh (shell)` | `vỏ dòng lệnh` |
| `terminal` (interactive TTY emulator) | `terminal` / `trình giả lập thiết bị đầu cuối (terminal)` | `trạng thái kết thúc` |
| `terminal state` (final lifecycle state of a task) | `trạng thái kết thúc` | `thiết bị đầu cuối` |
| `connection pool` | `bể kết nối dùng chung (connection pool)` | `hồ bơi kết nối` |
| `port forwarding` | `chuyển tiếp cổng (port forwarding)` | `chuyển tiếp cảng` |
| `agentless monitor` | `giám sát máy chủ không cần agent` | `giám sát không đại lý` |
| `framebuffer` | `bộ đệm khung hình (framebuffer)` | `bộ đệm khung cửa sổ` |
| `workspace` (Cargo workspace) | `Cargo workspace` / `không gian làm việc Cargo` | `bàn làm việc` |
| `contract` (shared technical specification) | `hợp đồng kỹ thuật (contract)` | `hợp đồng kinh tế` |
| `end-to-end encrypted sync` | `đồng bộ mã hóa đầu cuối (E2EE)` | `đồng bộ điểm cuối đến điểm cuối` |

---

## Real Formatting and Translation Contrasts (Before and After)

### 1. No PR Numbers in Permanent Documentation

- **Before (rejected):** Merged in PR #42 to add SFTP transfer retries.
- **After:** SFTP transfers retry transient channel errors according to the transport contract.

### 2. Preserve Technical Identifiers in Vietnamese

- **Before (mechanical):** Dùng `móc khóa hệ thống` và `vỏ dòng lệnh` để chạy kiểm tra.
- **After:** Dùng trình quản lý khóa hệ thống (OS Keyring) và shell mặc định để chạy kiểm tra.

### 3. Distinguish Draft Plan vs Implemented Behavior

- **Before (misleading):** Torii supports VNC, RDP, and E2EE sync across Windows and Linux.
- **After:** Torii targets VNC, RDP, and E2EE sync as planned milestones; see the roadmap for current implementation status.
