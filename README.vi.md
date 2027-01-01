<div align="center">

<img src="assets/icons/app-icon.svg" alt="Torii" width="112" height="112" />

# Torii

</div>

[English](README.md) · **Tiếng Việt**

Torii là ứng dụng desktop đa nền tảng cho SSH và quản trị máy chủ, xây dựng bằng Rust với GPUI và `gpui-kit`. Ứng dụng dựng giao diện trực tiếp trên GPU, không dùng WebView nhúng hay runtime JavaScript.

## Biên dịch từ mã nguồn

Cần có Git và bộ công cụ Rust hỗ trợ Edition 2024 cùng `rustfmt` và `clippy`.

Chạy bộ kiểm tra workspace từ thư mục gốc của kho mã nguồn:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Lệnh `cargo xtask quality` chạy thuần Rust để kiểm tra quy ước đặt tên, liên kết và sự khớp cấu trúc tiêu đề giữa bản tiếng Anh và tiếng Việt.

Bản phát hành portable cho Windows yêu cầu máy đã cài bản 64-bit của Microsoft Visual C++ Redistributable nếu hệ thống chưa có sẵn.

## Tài liệu

| Chủ đề | Tài liệu |
| --- | --- |
| Cấu trúc workspace và quy tắc phụ thuộc crate | [Kiến trúc hệ thống](docs/vi/architecture.md) |
| Thứ tự cột mốc và tiêu chí nghiệm thu | [Lộ trình phát triển](docs/vi/roadmap.md) |
| Lưu trữ SQLite cục bộ, OS Keyring, sao lưu và đồng bộ E2EE | [Hợp đồng lưu trữ và bí mật](docs/vi/contracts/storage-and-secrets-contract.md) |
| Truyền tải SSH, xác thực, bể kết nối, SFTP và chuyển tiếp cổng | [Hợp đồng truyền tải SSH](docs/vi/contracts/ssh-transport-contract.md) |
| Lệnh giám sát SSH không cần agent và phân tích thông số | [Hợp đồng giám sát máy chủ](docs/vi/contracts/monitor-contract.md) |
| Giả lập terminal, PTY cục bộ và trình sửa mã tích hợp | [Hợp đồng terminal và trình sửa mã](docs/vi/contracts/terminal-and-editor-contract.md) |
| Trình điều khiển phiên VNC và RDP | [Hợp đồng Remote Desktop](docs/vi/contracts/remote-desktop-contract.md) |
| Quy tắc nhánh, kiểm thử và viết mã | [Hướng dẫn vận hành dự án](AGENTS.md) |
| Quy trình đóng góp và kiểm tra pull request | [Hướng dẫn đóng góp](CONTRIBUTING.vi.md) |
| Báo cáo lỗ hổng và ranh giới bảo mật | [Chính sách bảo mật](SECURITY.md) |

## Giấy phép

Giấy phép MIT, xem [LICENSE](LICENSE) và [Cargo.toml](Cargo.toml).
