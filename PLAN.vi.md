# Kế hoạch thực thi cột mốc M1

[English](PLAN.md) · **Tiếng Việt**

Tệp này theo dõi thứ tự triển khai, bộ thư viện và tiến độ kiểm thử cho riêng cột mốc hiện tại (đóng M0 và hoàn thành M1). Các đặc tả kỹ thuật cố định nằm tại [kiến trúc hệ thống](docs/vi/architecture.md), [lộ trình phát triển](docs/vi/roadmap.md) và ba hợp đồng đã phê duyệt cho M1: [lưu trữ và bí mật](docs/vi/contracts/storage-and-secrets-contract.md), [truyền tải SSH](docs/vi/contracts/ssh-transport-contract.md), [terminal và trình sửa mã](docs/vi/contracts/terminal-and-editor-contract.md). Khi M1 hoàn tất trên cả Windows và Linux CI, tệp này sẽ được thay bằng kế hoạch của M2.

## Quyết định đã chốt cho M1

- Bộ thư viện cốt lõi: `gpui-kit` (GPUI + `gpui-component`), `russh` + `tokio-tungstenite`, `alacritty_terminal`, `rusqlite` (`bundled`) và `keyring`.
- Dự phòng thiếu trình quản lý khóa hệ thống (OS Keyring) trên Linux tối giản: trả về `DomainError::KeyringUnavailable` khi lưu lâu dài, không ghi bản rõ xuống đĩa; hỗ trợ giữ bí mật tạm trong RAM cho phiên hiện tại hoặc xác thực bằng SSH agent.
- Quản lý khóa máy chủ (host key): lưu trong bảng `host_keys` của SQLite với hai dạng mẫu host `exact` và `hashed_hmac_sha1` cùng hai trạng thái `trusted` và `revoked` (hỏi tường minh khi gặp khóa mới, chặn cảnh báo MITM khi khóa đổi, từ chối vô điều kiện khóa bị thu hồi), kèm nhập một chiều từ `~/.ssh/known_hosts` giữ thu hồi đơn điệu cho mục rõ và mục băm `|1|` được hỗ trợ, đồng thời đóng an toàn (fail-closed) khi gặp bất kỳ mẫu `@revoked` chưa hỗ trợ nào (wildcard `*`/`?`, phủ định `!` hoặc hash lỗi).
- Cloudflare Access WebSocket TLS: hỗ trợ đủ cả Service Token và Interactive Browser SSO (theo giao thức CLI edge token transfer của Cloudflare Access gồm `HEAD` với `cf-access-metadata-request: true`, xác minh JWKS, long-poll `login.cloudflareaccess.org/transfer/<pub>` kèm giải mã NaCl box với header `service-public-key` và gửi `Cf-Access-Token` + `Cookie: CF_Authorization=...` khi nâng cấp WebSocket) trong M1.
- Giao diện desktop M1: thanh điều hướng trái (`Home`/Quick Connect, `Servers`/Folders, `Identities`, `Settings`) cùng vùng làm việc đa tab SSH, hỗ trợ đa ngôn ngữ `en` và `vi` ngay từ đầu qua `assets/locales/` và gõ tiếng Việt IME. Chia khung split pane để sang đầu M2.
- Kiểm thử SSH 2 lớp: lớp mặc định dùng loopback mock `russh::server` và cầu nối WebSocket chạy trong `cargo test --workspace` trên cả Windows/Linux CI; lớp tùy chọn dùng `tests/docker/sshd/` để kiểm chứng tương thích OpenSSH thật.

## Danh sách mốc triển khai

- [x] 1. Đóng M0 và lập kế hoạch M1: phê duyệt phần M1 của 3 cặp hợp đồng song ngữ, chuyển M0 sang Hoàn thành và M1 sang Đang thực hiện trên lộ trình, tạo tệp `PLAN.md` và `PLAN.vi.md`.
- [x] 2. Lõi `crates/domain`: xây dựng mô hình miền (`ServerProfile`, `Folder`, `Identity`, `HostKeyRecord`, `AppSettings`, `TerminalSettings`), kiểu `SecretString` tự xóa trắng và ẩn khỏi nhật ký, hệ thống `DomainError` và các trait liên crate (`SecretStore`, các repository, `HostKeyVerifier`, handle phiên SSH).
- [x] 3. Tầng `crates/storage`: triển khai SQLite `rusqlite` (`bundled`) chạy trên luồng nền riêng, migration `PRAGMA user_version = 1` với các cột JSON định kiểu kín không chứa bí mật, phát hiện và cách ly tệp hỏng sang các đường dẫn riêng biệt `torii.db.corrupt.<utc_timestamp>` (`-wal`, `-shm`), `OsKeyringSecretStore` + `SessionSecretCache`, CRUD repository (gồm `ReplaceStored` xóa đồng thời khóa cũ dạng `exact` lẫn `hashed_hmac_sha1`) và bộ nhập một chiều `~/.ssh/known_hosts` giữ thu hồi đơn điệu, đóng an toàn (fail-closed) với mọi mẫu `@revoked` chưa hỗ trợ (wildcard, phủ định hoặc sai định dạng).
- [x] 4. Tầng `crates/ssh` (TCP, ProxyJump, Agent, Pool và kiểm thử): triển khai kết nối TCP trực tiếp, `ProxyJump` qua `direct-tcpip` có chặn vòng lặp, xác thực mật khẩu/khóa OpenSSH/SSH agent (named pipe Windows và `SSH_AUTH_SOCK` Unix), xác minh host key trước khi gửi bí mật (đối chiếu cả mục rõ lẫn mục băm và chặn khóa bị thu hồi), `SessionPool` + keepalive, kiểm thử loopback `russh::server` và Docker lab `tests/docker/sshd/`.
- [x] 5. Tầng `crates/ssh` (Cloudflare Access WebSocket TLS): xây dựng `WebSocketStreamAdapter` trên `tokio-tungstenite`, xác thực Service Token, luồng Interactive Browser SSO theo giao thức CLI edge token transfer của Cloudflare Access (`HEAD` metadata + xác minh JWKS + long-poll `login.cloudflareaccess.org/transfer/<pub>` + giải mã NaCl box với `service-public-key` + `Cf-Access-Token` và `Cookie: CF_Authorization=...`) và kiểm thử loopback WebSocket-to-SSH.
- [ ] 6. Lõi `crates/terminal`: tích hợp `alacritty_terminal` tách khỏi UI, xuất khung hình `TerminalFrameSnapshot` hỗ trợ màu 24-bit, kiểm soát áp lực ngược kênh có giới hạn, tìm kiếm scrollback, bảo vệ dán nhiều dòng, chính sách OSC 52 và các bộ theme TOML trong `assets/themes/`.
- [ ] 7. Ứng dụng `apps/desktop` và CI: bổ sung gói thư viện hệ thống Linux cho `gpui-kit` trong `.github/workflows/test.yml`, nạp bản dịch `assets/locales/{en,vi}.toml`, cầu nối runtime Tokio, các màn hình `home`, `servers`, `identities`, `workspace`, `terminal` (kèm IME tiếng Việt), `settings`, hộp thoại xác minh host key/bảo vệ dán và nghiệm thu trên Windows cùng Linux.

## Cổng kiểm tra cho từng mốc

Chạy đủ bốn lệnh sau từ thư mục gốc trước mỗi lần commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Khi cần kiểm thử bổ sung với OpenSSH thật trong Docker lab (từ bước 4 trở đi):

```bash
docker compose -f tests/docker/sshd/docker-compose.yml up -d --build
TORII_DOCKER_SSH=1 cargo test --test ssh_docker_lab -- --ignored
docker compose -f tests/docker/sshd/docker-compose.yml down -v
```
