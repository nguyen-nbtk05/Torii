# Kế hoạch thực thi cột mốc M4

[English](PLAN.md) · **Tiếng Việt** · [Danh sách tác vụ chi tiết](TASKS.md)

Tệp này theo dõi trình tự triển khai, các quyết định kiến trúc đã chốt và tiến độ kiểm thử cho cột mốc M4 (Remote Desktop thuần native, sao lưu/khôi phục có mã hóa, kho bí mật cục bộ cho Linux tối giản và đồng bộ mã hóa đầu cuối E2EE không phụ thuộc nhà cung cấp). Các đặc tả kỹ thuật cố định nằm tại [kiến trúc hệ thống](docs/vi/architecture.md), [lộ trình phát triển](docs/vi/roadmap.md), [hợp đồng Remote Desktop](docs/vi/contracts/remote-desktop-contract.md) và [hợp đồng lưu trữ, bí mật và đồng bộ](docs/vi/contracts/storage-and-secrets-contract.md). Bất biến chi tiết từng tác vụ, trường hợp biên và kiểm thử bắt buộc nằm trong [TASKS.md](TASKS.md).

## Quyết định đã chốt cho M4

- Hạ tầng Remote Desktop thuần native: triển khai VNC (RFB 3.8 qua `vnc-rs`) và RDP (`ironrdp-connector`, `ironrdp-session`, `ironrdp-tokio`, `ironrdp-tls` dùng `rustls-ring`, `ironrdp-graphics`, `ironrdp-cliprdr`, `ironrdp-displaycontrol`, `ironrdp-rdpsnd` + `ironrdp-rdpsnd-native` với `default-features = false`, cùng `ironrdp-rdpdr` + `ironrdp-rdpdr-native`) phía sau một giao diện trình điều khiển thống nhất trong `crates/remote`. Bổ sung `libasound2-dev` vào phụ thuộc apt trên Linux CI cho header ALSA của `cpal` mà không kéo C `cmake`/`libopus`, đồng thời hạ cấp âm thanh an toàn sang `AudioStatus::Unavailable` trên máy không có thiết bị âm thanh.
- Truyền khung hình, an toàn VRAM GPU và tách rời truyền tải: giải mã điểm ảnh tách khỏi luồng giao diện trực tiếp sang `Bgra8` qua hộp thư một khe `LatestFrameMailbox`; canvas GPUI BẮT BUỘC gọi `window.drop_image(previous)` ở mọi lần đổi khung hình và khi đóng khung để tránh rò rỉ VRAM GPU. Giữ `crates/remote` không phụ thuộc `crates/ssh` hay GPUI bằng cách nhận mọi luồng byte bất đồng bộ hoặc đường hầm loopback cục bộ do `apps/desktop` mở trên `SessionPool`.
- Ranh giới bảo mật Remote Desktop: bắt buộc xác minh dấu vân tay SHA-256 chứng chỉ X.509 của máy chủ RDP theo cơ chế TOFU/chặn sai khác (không bao giờ âm thầm bỏ qua sai khác chứng chỉ), giữ chuyển tiếp thư mục cục bộ RDPDR ở chế độ chủ động bật từng hồ sơ và chỉ giữ quyền khi đầu kết nối không đổi, kèm kiểm tra chuẩn hóa và cảnh báo xác nhận thư mục gốc, và chỉ lưu mật khẩu VNC/RDP trong `SecretStore` (`SecretKind::RemoteDesktopPassword`).
- Sao lưu mã hóa và kho bí mật cục bộ cho Linux tối giản: nâng cấp lược đồ SQLite xác định từ `PRAGMA user_version = 2` lên `3` (`remote_desktops`, `sync_tombstones`, `sync_state`). Mã hóa mọi gói `.torii-backup` bằng `Argon2id` + `XChaCha20-Poly1305` (ràng buộc phần đầu làm AAD, mã lỗi thống nhất `BackupAuthenticationFailed` khi sai tag xác thực, ngưỡng KDF an toàn, giới hạn giải nén `64 MiB`, tùy chọn kèm bí mật và hai chế độ khôi phục `Merge`/`Replace` đều bảo toàn thu hồi host key đơn điệu cùng cơ chế ghi bí mật theo ref mới copy-on-write trên `Replace`). Cung cấp tùy chọn bật tường minh `LocalVaultSecretStore` dùng mật khẩu chính (`vault.enc`, `0o600`, ghi nguyên tử, xóa trắng khóa khi khóa/hủy) cho Linux tối giản không chạy Secret Service daemon.
- Đồng bộ đa thiết bị E2EE độc lập nhà cung cấp: giữ `crates/sync` tách hoàn toàn khỏi `crates/storage`, `crates/ssh` và GPUI. Mã hóa từng thực thể `.enc` (`Argon2id` + HKDF-SHA256 + `XChaCha20-Poly1305` + mẫu canary + AAD gắn thực thể), loại trừ cài đặt cục bộ của từng máy (`local_shell_program`, `use_local_vault`, đường dẫn cục bộ/`device_id`) cùng `shared_folders` RDPDR cục bộ, đối chiếu `HostKeyRecord` theo khóa tự nhiên chuẩn hóa với bất biến thu hồi đơn điệu ưu tiên bản ghi thu hồi trước khóa tin cậy và tombstone, bảo vệ dọn tombstone 90 ngày bằng mốc `tombstone_horizon_ms` gắn với `vault_id` và buộc thiết bị ngoại tuyến quá hạn rebootstrap, cưỡng chế ghi có điều kiện (`If-None-Match` / `If-Match`) kèm tải lại và hợp nhất lại khi xung đột trên WebDAV và S3, hỗ trợ WebDAV, kho tương thích S3 (AWS SigV4 thuần Rust trên `reqwest`) và Git (`git` CLI, không dùng libgit2) với cả nút Đồng bộ ngay lẫn đồng bộ nền định kỳ tùy chọn.

## Danh sách mốc triển khai

Mỗi mốc bên dưới tương ứng với các tác vụ nguyên tử trong [TASKS.md](TASKS.md); chỉ đánh dấu hoàn thành một mốc sau khi toàn bộ tác vụ và kiểm thử bắt buộc của mốc đó đều đạt.

- [x] 1. Đóng M3 và công bố kế hoạch M4: đồng bộ M3 đã merge về `main`, cập nhật M3 sang Hoàn thành và M4 sang Đang thực hiện trong `docs/roadmap.md` và `docs/architecture.md`, phê duyệt hợp đồng M4 song ngữ cho Remote Desktop và lưu trữ/sao lưu/đồng bộ, cập nhật `xtask/src/naming.rs` cho các chuẩn giao thức/mật mã/điểm ảnh của M4, và ban hành `PLAN.md`, `PLAN.vi.md` cùng `TASKS.md`.
- [x] 2. Xây dựng hợp đồng `crates/domain` M4 và lược đồ SQLite phiên bản 3 trong `crates/storage`: bổ sung `RemoteDesktopProfile`/`RemoteInputEvent`, `SyncConfig`/`SyncTombstone`/`SyncSnapshot`, `BackupRestoreMode`/`BackupExportOptions`, `RemoteDesktopId`/`SyncVaultId` cùng các loại `SecretKind` mới, trait `SyncBackend` và các repository mới, trường cài đặt đồng bộ/kho cục bộ tương thích ngược trên `AppSettings` (`#[serde(default)]`), các mã lỗi `DomainError` M4 và migration SQLite một chiều lên phiên bản 3 có theo dõi tombstone cùng bảo vệ trước lần ghi cài đặt kiểu cũ.
- [x] 3. Xây dựng sao lưu/khôi phục mã hóa và kho bí mật cục bộ trong `crates/storage`: triển khai gói `.torii-backup` (`Argon2id` + `XChaCha20-Poly1305` + gzip + AAD + chặn DoS KDF/dung lượng + khôi phục `Merge`/`Replace`) và kho mật khẩu chính tùy chọn `LocalVaultSecretStore` (`vault.enc`, `0o600`, ghi nguyên tử, xóa trắng khi khóa/hủy, tự khóa nhàn rỗi).
- [x] 4. Xây dựng bộ máy E2EE và các backend WebDAV, S3, Git trong `crates/sync`: triển khai mẫu canary + mật mã `XChaCha20-Poly1305` theo từng thực thể, bộ hợp nhất hai chiều xác định `merge_snapshots` kèm tombstone 90 ngày và thu hồi host key đơn điệu, các backend WebDAV và S3 AWS SigV4 thuần Rust có kiểm thử loopback, backend Git CLI kiểm thử trên bare repo cục bộ, cùng `SyncEngine` chạy đơn luồng.
- [x] 5. Xây dựng trình điều khiển thống nhất, ánh xạ phím và VNC (RFB 3.8) trong `crates/remote`: triển khai `RemoteDesktopDriver`, `LatestFrameMailbox` (`Bgra8`), bảng `keymap.rs` ánh xạ X11 KeySym cùng scancode RDP đa nền tảng và trình điều khiển `vnc-rs` trên TCP trực tiếp hoặc đường hầm SSH kèm kiểm thử loopback RFB 3.8.
- [x] 6. Xây dựng RDP thuần native (IronRDP) trong `crates/remote` và bổ sung phụ thuộc âm thanh Linux CI: thêm `libasound2-dev` vào `.github/workflows/test.yml`, triển khai IronRDP dùng `rustls-ring`, CredSSP/NLA, xác minh dấu vân tay TLS SHA-256 TOFU/chặn sai khác, đổi kích thước động `ironrdp-displaycontrol`, bảng tạm `ironrdp-cliprdr`, âm thanh thuần Rust `ironrdp-rdpsnd-native` hạ cấp an toàn trên máy không thiết bị âm thanh và chia sẻ thư mục cục bộ tùy chọn `ironrdp-rdpdr-native`.
- [ ] 7. Xây dựng giao diện M4, bản dịch và Docker lab trong `apps/desktop`: cập nhật `assets/locales/{en,vi}.toml`, mở khóa `PaneTool::RemoteDesktop` (canvas `RenderImage` BGRA8 kèm `window.drop_image` chống rò VRAM, chế độ `Fit`/`1:1`, thanh công cụ, nối đường hầm SSH), dựng màn hình Sao lưu/Khôi phục, Kho cục bộ và Đồng bộ E2EE trong Settings kèm dọn tài nguyên khi thoát ứng dụng, và bổ sung Docker lab VNC/RDP `127.0.0.1` tùy chọn nối qua `apps/desktop`.

## Cổng kiểm tra cho từng mốc

Chạy đủ bốn lệnh sau từ thư mục gốc trước mỗi lần commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Khi Checkpoint 7 bổ sung `tests/integration/remote_docker_lab.rs`, chạy tùy chọn Docker lab sau để kiểm chứng phiên VNC/RDP thật cục bộ:

```bash
docker compose -f tests/docker/vnc/docker-compose.yml up -d --build
TORII_DOCKER_REMOTE=1 cargo test -p desktop --test remote_docker_lab -- --ignored
docker compose -f tests/docker/vnc/docker-compose.yml down -v
```
