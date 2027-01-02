# Kiến trúc hệ thống

[English](../architecture.md) · **Tiếng Việt**

Torii là ứng dụng desktop SSH và quản trị máy chủ thuần native viết bằng Rust với GPUI và `gpui-kit`. Dự án ưu tiên Windows và Linux trước, đồng thời giữ các crate lõi tương thích với macOS.

## 1. Mục tiêu thiết kế

- Vẽ giao diện desktop trực tiếp trên GPU mà không dùng WebView nhúng hay runtime JavaScript.
- Tách riêng hợp đồng miền nghiệp vụ, tầng lưu trữ, tầng đồng bộ, các bộ máy giao thức và lớp giao diện GPU.
- Dùng chung một bể kết nối SSH đã xác thực cho mỗi máy chủ giữa các kênh terminal, SFTP, giám sát và chuyển tiếp cổng.
- Chỉ lưu bí mật xác thực trong trình quản lý khóa hệ thống (OS Keyring) và không bao giờ ghi mật khẩu hay khóa bí mật vào nhật ký.
- Chạy kiểm thử đơn vị xác định cho mọi crate không dính UI mà không cần kết nối ra máy chủ Internet bên ngoài.
- Đặt tên thư mục, tệp mã nguồn và crate nội bộ theo vai trò kiến trúc để thương hiệu sản phẩm chỉ nằm ở siêu dữ liệu hiển thị và cấu hình tệp thực thi.

## 2. Kiến trúc phân tầng và sơ đồ phụ thuộc crate

```mermaid
flowchart TB
    DESKTOP["apps/desktop (GPUI + gpui-kit)"]

    STORAGE["crates/storage (SQLite, OS Keyring, Sao luu)"]
    SYNC["crates/sync (Dong bo E2EE)"]
    SSH["crates/ssh (SSH, SFTP, ProxyJump, CF WS, -L/-R/-D)"]
    TERM["crates/terminal (Terminal, ConPTY/Unix PTY, Themes)"]
    EDIT["crates/editor (Bo dem, Highlight, Luu nguoc SFTP)"]
    MON["crates/monitor (Giam sat khong agent & Parser)"]
    REMOTE["crates/remote (Trinh dieu khien VNC & RDP)"]

    DOMAIN["crates/domain (Mo hinh thuan, Trait, Kieu loi)"]

    DESKTOP --> STORAGE
    DESKTOP --> SYNC
    DESKTOP --> SSH
    DESKTOP --> TERM
    DESKTOP --> EDIT
    DESKTOP --> MON
    DESKTOP --> REMOTE
    DESKTOP --> DOMAIN

    STORAGE --> DOMAIN
    SYNC --> DOMAIN
    SSH --> DOMAIN
    TERM --> DOMAIN
    EDIT --> DOMAIN
    MON --> DOMAIN
    REMOTE --> DOMAIN
```

Chiều phụ thuộc đi từ trên xuống: từ `apps/desktop` tới các crate thư viện trong `crates/` và dừng tại `crates/domain`. Các tầng thấp không bao giờ phụ thuộc ngược vào giao diện, trạng thái cửa sổ hay lớp điều phối ứng dụng.

Các bất biến phụ thuộc:

- `crates/domain` chứa mô hình miền thuần túy, mã định danh, trait dùng chung và kiểu lỗi có cấu trúc, không kéo các phụ thuộc I/O nặng (`tokio`, SQLite hay GPUI) để từng crate biên dịch và chạy kiểm thử độc lập thật nhanh.
- Các crate ngang hàng trong `crates/` không phụ thuộc trực tiếp vào nhau; mọi tương tác giữa các crate (như `monitor` chạy lệnh SSH hay `editor` lưu tệp từ xa qua SFTP) đi qua trait định nghĩa trong `crates/domain`.
- `apps/desktop` là điểm lắp ghép (composition root) duy nhất nối `storage`, `sync`, `ssh`, `terminal`, `editor`, `monitor` và `remote` vào giao diện desktop GPUI.
- Crate lá lấy tên `crates/domain` thay vì `crates/core` để tránh che bóng (shadow) crate chuẩn `::core` của Rust trong lệnh import và procedural macro.

## 3. Trách nhiệm các tầng và crate

| Crate hoặc tầng | Trách nhiệm | Hợp đồng kỹ thuật |
| --- | --- | --- |
| `crates/domain` | Mô hình miền thuần túy (máy chủ, thư mục, danh tính, snippet, quy tắc chuyển tiếp cổng, host key, hồ sơ Remote Desktop, cài đặt, sao lưu, đồng bộ), trait dùng chung và kiểu lỗi miền có cấu trúc | Hợp đồng dùng chung cho toàn bộ các tầng |
| `crates/storage` | Lưu trữ SQLite cục bộ (migration qua `PRAGMA user_version`, phục hồi khi hỏng DB), lưu bí mật qua trình quản lý khóa hệ thống (OS Keyring), kho truy vấn và sao lưu/khôi phục có mã hóa | [Hợp đồng lưu trữ và bí mật](contracts/storage-and-secrets-contract.md) |
| `crates/sync` | Đồng bộ mã hóa đầu cuối (E2EE) độc lập: mã hóa phía máy khách, hợp nhất tombstone và các backend do người dùng chọn (WebDAV, kho tương thích S3, Git) | [Hợp đồng lưu trữ và bí mật](contracts/storage-and-secrets-contract.md) |
| `crates/ssh` | TCP trực tiếp, ProxyJump (`direct-tcpip`), Cloudflare Access qua WebSocket TLS, xác thực SSH agent, kiểm tra host key, bể kết nối dùng chung, pipeline SFTP, chuyển tiếp cổng (`-L`/`-R`/`-D`) và chạy batch snippet | [Hợp đồng truyền tải SSH](contracts/ssh-transport-contract.md) |
| `crates/terminal` | Trạng thái lưới ký tự terminal, tìm kiếm scrollback, kiểm soát áp lực ngược, trừu tượng hóa Windows ConPTY / Unix PTY, bảng màu, phím tắt, bảo vệ dán và kiểm soát OSC 52 | [Hợp đồng terminal và trình sửa mã](contracts/terminal-and-editor-contract.md) |
| `crates/editor` | Lõi trình sửa mã nhẹ tích hợp: bộ đệm văn bản, undo/redo, tô màu cú pháp bằng Tree-sitter, tìm/thay thế và luồng lưu ngược có kiểm chứng qua SFTP | [Hợp đồng terminal và trình sửa mã](contracts/terminal-and-editor-contract.md) |
| `crates/monitor` | Lệnh thu thập POSIX shell không cần agent (`LC_ALL=C`), probe `nvidia-smi` tách riêng, bộ phân tích thuần túy cho Linux/BusyBox/macOS/GPU và bộ lấy mẫu tính chênh lệch bộ đếm | [Hợp đồng giám sát máy chủ](contracts/monitor-contract.md) |
| `crates/remote` | Trait trình điều khiển Remote Desktop thống nhất, ánh xạ phím đa nền tảng và các trình điều khiển phiên VNC cùng RDP thuần native | [Hợp đồng Remote Desktop](contracts/remote-desktop-contract.md) |
| `apps/desktop` | Ứng dụng desktop GPUI + `gpui-kit`: cửa sổ, trạng thái toàn cục, design tokens, widget nội bộ tái sử dụng, các màn hình tính năng và lớp keo tối thiểu cho Windows/Linux | Điểm lắp ghép tích hợp toàn bộ hợp đồng |

## 4. Cấu trúc thư mục workspace

Workspace dùng bố cục monorepo 2 tầng tách ứng dụng thực thi (`apps/`) khỏi các crate thư viện (`crates/`), đi kèm tài nguyên dùng chung (`assets/`), kiểm thử tích hợp và Docker lab (`tests/`), tài liệu song ngữ (`docs/`), kỹ năng cho agent (`skills/`) và công cụ thuần Rust (`xtask/`). Tên thư mục, tệp mã nguồn và crate nội bộ không gắn tiền tố thương hiệu hay tên sản phẩm.

```text
.
├── Cargo.toml                       # Cargo workspace gốc (resolver = "3", edition = "2024")
├── Cargo.lock                       # Khóa phiên bản phụ thuộc cho ứng dụng desktop
├── .gitignore
├── AGENTS.md                        # Quy tắc kho mã nguồn và quy trình làm việc của agent
├── DESIGN.md                        # Hệ thống thiết kế giao diện desktop, design tokens và quy tắc tương tác
├── .cargo/
│   └── config.toml                  # Alias `cargo xtask`
├── .github/
│   ├── dependabot.yml               # Tự động cập nhật phụ thuộc theo nhóm (Cargo, Actions, Docker)
│   └── workflows/
│       └── test.yml                 # Các job CI: code-quality, linux-tests, windows-tests, pr-checks
│
├── apps/                            # Các ứng dụng thực thi (runnable binaries)
│   └── desktop/                     # Ứng dụng desktop GPU native (GPUI + gpui-kit)
│       ├── Cargo.toml               # Package `desktop`; tên tệp thực thi đặt tại [[bin]]
│       └── src/
│           ├── main.rs              # Điểm khởi chạy runtime bất đồng bộ và cửa sổ GPUI
│           ├── app/                 # Trạng thái toàn cục, hành động phím tắt, điều phối phiên
│           ├── theme/               # Design tokens và theme Sáng/Tối nối với gpui-kit
│           ├── components/          # Widget giao diện tái sử dụng nội bộ (dock, split pane, hộp thoại)
│           ├── views/               # Các màn hình tính năng:
│           │   ├── home/            # Trang chủ và Quick Connect
│           │   ├── servers/         # Cây danh sách máy chủ và thư mục
│           │   ├── workspace/       # Cửa sổ phiên máy chủ với thanh chuyển 5 công cụ
│           │   ├── terminal/        # Màn hình terminal GPU
│           │   ├── file_transfer/   # Trình duyệt tệp và hàng đợi truyền SFTP
│           │   ├── editor/          # Màn hình trình sửa mã nhẹ tích hợp
│           │   ├── monitor/         # Biểu đồ giám sát máy chủ và danh sách tiến trình
│           │   ├── remote_desktop/  # Vùng vẽ VNC / RDP và thanh công cụ nhập liệu
│           │   ├── identities/      # Quản lý danh tính dùng chung và SSH key
│           │   ├── port_forward/    # Quản lý quy tắc chuyển tiếp cổng (-L / -R / -D)
│           │   ├── snippets/        # Quản lý và chạy Batch Snippets
│           │   └── settings/        # Cài đặt ứng dụng, terminal, sao lưu và đồng bộ
│           └── platform/            # Lớp keo tối thiểu theo hệ điều hành
│               ├── windows.rs       # Hỗ trợ cửa sổ, khay hệ thống và bảng tạm Windows
│               └── linux.rs         # Hỗ trợ Wayland/X11, khay hệ thống và desktop Linux
│
├── crates/                          # Các thư viện miền, lưu trữ, đồng bộ và giao thức
│   ├── domain/                      # Hợp đồng lõi tầng 0: mô hình, trait và kiểu lỗi
│   │   └── src/
│   │       ├── model/               # Server, Folder, Identity, Snippet, PortForward, HostKey, Settings
│   │       ├── error.rs             # Hệ thống kiểu lỗi miền có cấu trúc
│   │       └── traits/              # SecretStore, CommandRunner, RemoteFileStore, SyncBackend
│   ├── storage/                     # Lưu trữ SQLite, OS Keyring và sao lưu cục bộ
│   │   └── src/
│   │       ├── db/                  # Kết nối SQLite, migration và phục hồi khi hỏng DB
│   │       ├── keyring/             # Windows Credential Manager, Linux Secret Service, macOS Keychain
│   │       ├── repositories/        # Truy vấn lưu trữ định kiểu cho từng thực thể miền
│   │       └── backup/              # Xuất và khôi phục bản sao lưu mã hóa
│   ├── sync/                        # Đồng bộ mã hóa đầu cuối (E2EE) đa thiết bị độc lập
│   │   └── src/
│   │       ├── crypto/              # Mã hóa AEAD phía máy khách và dẫn xuất khóa
│   │       ├── merge/               # Theo dõi tombstone và giải quyết xung đột
│   │       └── backends/            # Các backend WebDAV, kho tương thích S3 và Git
│   ├── ssh/                         # SSH, SFTP, ProxyJump, Cloudflare Access WS và chuyển tiếp cổng
│   │   └── src/
│   │       ├── transport/           # TCP trực tiếp, ProxyJump, Cloudflare Access WebSocket TLS
│   │       ├── auth/                # Mật khẩu, khóa bí mật OpenSSH, SSH Agent, xác minh HostKey
│   │       ├── pool/                # Bể kết nối SSH dùng chung và giám sát keepalive
│   │       ├── sftp/                # Thao tác SFTP dạng pipeline và chặn path traversal
│   │       ├── forward/             # Chuyển tiếp cổng Local (-L), Remote (-R), Dynamic SOCKS5 (-D)
│   │       └── snippet/             # Bộ chạy batch snippet đồng thời
│   ├── terminal/                    # Giả lập terminal và PTY cục bộ
│   │   └── src/
│   │       ├── emulator/            # Lưới ký tự terminal, tìm kiếm scrollback, kiểm soát áp lực ngược
│   │       ├── pty/                 # PTY cục bộ đa nền tảng (Windows ConPTY / Unix PTY)
│   │       └── config/              # Theme màu, font, phím tắt, bảo vệ dán và OSC 52
│   ├── editor/                      # Lõi trình sửa mã nhẹ cho tệp từ xa và cục bộ
│   │   └── src/
│   │       ├── buffer/              # Bộ đệm văn bản, undo/redo, theo dõi thay đổi, ký tự xuống dòng
│   │       ├── highlight/           # Tô màu cú pháp bằng Tree-sitter
│   │       ├── search/              # Tìm kiếm và thay thế
│   │       └── sync_back/           # Điều phối mở tệp từ xa và lưu ngược có kiểm chứng
│   ├── monitor/                     # Giám sát máy chủ không cần agent qua SSH
│   │   └── src/
│   │       ├── probes/              # Lệnh POSIX shell 1 dòng (LC_ALL=C) và lệnh kiểm tra GPU
│   │       ├── parsers/             # Bộ phân tích thuần túy cho Linux /proc, BusyBox, Darwin và NVIDIA
│   │       └── sampler.rs           # Tính tốc độ theo độ chênh lệch bộ đếm và bộ đệm vòng lịch sử
│   └── remote/                      # Trình điều khiển Remote Desktop thuần native
│       └── src/
│           ├── driver.rs            # Trait thống nhất cho vòng đời, framebuffer, nhập liệu và bảng tạm
│           ├── keymap.rs            # Ánh xạ mã phím phần cứng và ký hiệu phím đa nền tảng
│           ├── vnc/                 # Trình điều khiển VNC (TCP trực tiếp hoặc qua đường hầm SSH)
│           └── rdp/                 # Trình điều khiển RDP
│
├── assets/                          # Tài nguyên ứng dụng đóng gói dùng chung
│   ├── icons/                       # Biểu tượng ứng dụng (.ico, .png, .svg)
│   ├── themes/                      # Bộ theme màu terminal đóng gói mặc định
│   └── locales/                     # Danh mục bản dịch giao diện ứng dụng (en, vi)
│
├── tests/                           # Kiểm thử tích hợp workspace, fixtures đóng băng và Docker lab
│   ├── fixtures/                    # Dữ liệu kiểm thử bất biến (bảo vệ bởi xtask/policy.toml)
│   ├── docker/                      # Môi trường container cục bộ có kiểm soát (sshd, VNC, RDP)
│   └── integration/                 # Bộ kiểm thử liên crate đầu-cuối
│
├── docs/                            # Tài liệu kỹ thuật tiếng Anh, hợp đồng và bản tiếng Việt (docs/vi/)
├── skills/                          # Kỹ năng quy trình cho AI agent
└── xtask/                           # Công cụ kiểm tra chất lượng và hỗ trợ CI thuần Rust
```

Kiểm thử và tài nguyên đóng gói được chia theo phạm vi:

- Kiểm thử đơn vị (unit test) nằm trong từng crate cạnh các module cần kiểm chứng để chạy độc lập nhanh.
- Tài nguyên đóng gói dùng chung (biểu tượng, bộ theme terminal mặc định và bản dịch UI) đặt trong `assets/` ở thư mục gốc.
- Kiểm thử tích hợp liên crate, bộ dữ liệu mẫu bất biến (`tests/fixtures/`) và môi trường Docker lab cục bộ (`tests/docker/`) đặt trong `tests/` ở thư mục gốc.

## 5. Trạng thái kho mã nguồn hiện tại

Các cột mốc từ M0 đến M5 đã hoàn thành với các bước kiểm tra tự động về định dạng, Clippy lint, chất lượng `xtask` và bảo mật `cargo-audit`/`cargo-deny` đạt trên CI cùng bộ biên dịch, kiểm thử đơn vị và giao thức loopback đạt trên cả Linux và Windows CI không màn hình (còn hiển thị cửa sổ GPUI tương tác và Docker OpenSSH, VNC, RDP lab cục bộ tùy chọn được xác minh cục bộ): `crates/domain` (mô hình và trait cốt lõi, tác nghiệp, giám sát, PTY cục bộ, Remote Desktop, sao lưu và đồng bộ E2EE), `crates/storage` (lược đồ SQLite phiên bản 3, cách ly tệp hỏng, chia mảnh trình quản lý khóa hệ thống (OS Keyring), kho bí mật cục bộ tùy chọn bảo vệ bằng Master Password, xuất/khôi phục bản sao lưu mã hóa `.torii-backup`, bộ nhập `known_hosts` và các repository thực thể/tombstone/trạng thái đồng bộ), `crates/sync` (mã hóa AEAD phía máy khách, sentinel canary, bộ hợp nhất tombstone xác định và các backend WebDAV, S3 dùng AWS SigV4 thuần Rust và Git CLI), `crates/ssh` (TCP trực tiếp, `ProxyJump`, SSH agent, xác minh host key, Cloudflare Access WebSocket TLS, bể kết nối dùng chung, `CommandRunner` trên bể kết nối, SFTP dạng pipeline, chuyển tiếp cổng `-L`/`-R`/`-D`, chạy batch snippet đồng thời), `crates/terminal` (lõi `alacritty_terminal` tách giao diện, kiểm soát áp lực ngược, tìm kiếm, bảo vệ dán, OSC 52, bộ theme đóng gói và shell cục bộ đa nền tảng Windows ConPTY cùng Unix PTY), `crates/editor` (bộ đệm văn bản tách UI, nhận diện ngôn ngữ, tìm/thay thế, lưu ngược SFTP có kiểm chứng), `crates/monitor` (lệnh thu thập POSIX `LC_ALL=C` và probe `nvidia-smi` tách kênh, bộ phân tích thuần túy cho Linux/BusyBox/macOS/NVIDIA, bộ lấy mẫu chênh lệch bộ đếm, bộ đệm vòng lịch sử và bộ điều khiển bất đồng bộ), `crates/remote` (trait trình điều khiển Remote Desktop thống nhất, hộp thư khung hình `Bgra8` đơn khe, ánh xạ phím đa nền tảng, trình điều khiển VNC RFB 3.8 native và trình điều khiển IronRDP native có NLA, xác minh TLS SHA-256 TOFU, đổi kích thước động, bảng tạm, âm thanh thuần Rust và chia sẻ thư mục tùy chọn) cùng ứng dụng desktop `apps/desktop` viết bằng GPUI + `gpui-kit` tích hợp đủ các màn hình tính năng, bộ token thiết kế ngữ nghĩa khớp với [hệ thống thiết kế giao diện desktop](../../DESIGN.md), Command Palette, Privacy Redaction, bản dịch `en`/`vi` và bộ gõ IME. Quy trình đóng gói phát hành tự động tạo các gói kiểm chứng được gồm `.zip` cho Windows cùng `.AppImage`, `.deb`, `.rpm` và `.tar.gz` cho Linux kèm `SHA256SUMS.txt` và kho APT/RPM tĩnh có chữ ký GPG trên GitHub Pages; xem [lộ trình phát triển](roadmap.md) để theo dõi tiêu chí từng cột mốc.
