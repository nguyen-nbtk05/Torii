<div align="center">

<img src="assets/icons/app-icon.svg" alt="Torii" width="112" height="112" />

# Torii

</div>

[English](README.md) · **Tiếng Việt**

Torii là ứng dụng desktop đa nền tảng cho SSH và quản trị máy chủ, xây dựng bằng Rust với GPUI và `gpui-kit`. Ứng dụng dựng giao diện trực tiếp trên GPU, không dùng WebView nhúng hay runtime JavaScript.

## Cài đặt

Bản dựng sẵn được phát hành trên [GitHub Releases](https://github.com/nguyen-nbtk05/Torii/releases), đi kèm kho APT và RPM có chữ ký GPG trên [GitHub Pages](https://nguyen-nbtk05.github.io/Torii/) để cập nhật trực tiếp qua `apt upgrade` hoặc `dnf upgrade`.

### Debian và Ubuntu (APT)

Thêm khóa ký GPG và nguồn APT (yêu cầu `amd64` với `glibc` từ 2.39 trở lên, như Debian 13+ và Ubuntu 24.04+):

```bash
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://nguyen-nbtk05.github.io/Torii/pubkey.gpg | sudo gpg --dearmor --yes -o /etc/apt/keyrings/torii.gpg && sudo chmod a+r /etc/apt/keyrings/torii.gpg
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/torii.gpg] https://nguyen-nbtk05.github.io/Torii/apt stable main" | sudo tee /etc/apt/sources.list.d/torii.list > /dev/null
sudo apt update && sudo apt install torii
```

### Fedora và RHEL (DNF / RPM)

Nhập khóa GPG và lưu tệp `torii.repo` vào `/etc/yum.repos.d/` (yêu cầu `x86_64` với `glibc` từ 2.39 trở lên, như Fedora 40+ và RHEL 10+):

```bash
sudo rpm --import https://nguyen-nbtk05.github.io/Torii/pubkey.gpg
sudo curl -fsSL https://nguyen-nbtk05.github.io/Torii/rpm/torii.repo -o /etc/yum.repos.d/torii.repo
sudo dnf install torii
```

### Gói độc lập và Windows

Tải bộ cài Windows 64-bit (`-setup.exe`), bản `.zip` portable cho Windows, hoặc các gói Linux (`.AppImage`, `.deb`, `.rpm`, `.tar.gz`) từ [GitHub Releases](https://github.com/nguyen-nbtk05/Torii/releases), rồi kiểm tra mã băm bằng `SHA256SUMS.txt`.

Bản dựng Linux biên dịch trên Ubuntu 24.04 (yêu cầu `glibc` 2.39 trở lên) và cần driver GPU hỗ trợ Vulkan, Fontconfig cùng thư viện Wayland hoặc X11 (gói `.deb` và `.rpm` tự kéo các phụ thuộc này khi cài). Trên Windows, máy cần cài sẵn Microsoft Visual C++ Redistributable 64-bit.

## Biên dịch từ mã nguồn

Cần có Git và bộ công cụ Rust hỗ trợ Edition 2024 cùng `rustfmt` và `clippy`.

Chạy bộ kiểm tra workspace từ thư mục gốc dự án:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Lệnh `cargo xtask quality` chạy thuần Rust để kiểm tra quy ước đặt tên, liên kết và đối chiếu cấu trúc tiêu đề giữa bản tiếng Anh và tiếng Việt.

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
