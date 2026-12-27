# Kế hoạch thực thi cột mốc M2

[English](PLAN.md) · **Tiếng Việt** · [Danh sách tác vụ chi tiết](TASKS.md)

Tệp này theo dõi trình tự triển khai, các quyết định kiến trúc đã chốt và tiến độ kiểm thử cho cột mốc M2 (công cụ tác nghiệp hằng ngày). Các đặc tả kỹ thuật cố định nằm tại [kiến trúc hệ thống](docs/vi/architecture.md), [lộ trình phát triển](docs/vi/roadmap.md) và ba hợp đồng đã phê duyệt cho M1/M2: [lưu trữ và bí mật](docs/vi/contracts/storage-and-secrets-contract.md), [truyền tải SSH](docs/vi/contracts/ssh-transport-contract.md), [terminal và trình sửa mã](docs/vi/contracts/terminal-and-editor-contract.md). Bất biến chi tiết từng tác vụ, trường hợp biên và kiểm thử bắt buộc nằm trong [TASKS.md](TASKS.md); khi M2 đạt trên cả Windows và Linux CI, cả `PLAN.md` và `TASKS.md` sẽ được thay mới cho M3.

## Quyết định đã chốt cho M2

- Hạ tầng SFTP: dùng `russh-sftp` trên `PooledSession::open_subsystem("sftp")` để triển khai `domain::traits::RemoteFileStore`, giữ `crates/editor` tách biệt hoàn toàn khỏi `crates/ssh`. Truyền tệp dạng pipeline theo khối `64 KiB` với tối đa `32` yêu cầu song song mỗi tệp, tối đa `3` tệp truyền đồng thời trong hàng đợi và độ sâu đệ quy tối đa `64`.
- An toàn path traversal và symlink: từ chối `.`, `..`, ký tự `/` hoặc `\` nhúng bên trong, byte NUL, tên thiết bị dành riêng của Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, dấu chấm/khoảng trắng ở cuối) và mọi đường dẫn thoát khỏi thư mục gốc đích chuẩn hóa (`CVE-2019-6111`). Thao tác đệ quy kiểm tra bằng `lstat` và không đi theo symlink (bỏ qua kèm bộ đếm `symlinks_skipped` khi tải lên/tải xuống đệ quy; chỉ gỡ mục symlink khi xóa đệ quy; hiện nhãn đích symlink để người dùng tự mở thủ công).
- Ranh giới trình sửa mã tích hợp: `crates/editor` đảm nhiệm bộ đệm độc lập giao diện, ngưỡng mở mềm `2 MiB`, chặn tệp nhị phân/NUL, bảo toàn UTF-8 + `Lf`/`Crlf`, nhận diện ngôn ngữ/shebang, mô hình tìm/thay thế và lưu ngược SFTP có kiểm chứng (kiểm tra xung đột qua `mtime`/`size` + SHA-256, ghi nguyên tử qua tệp tạm cùng thư mục `.torii-tmp-<uuid>` giữ quyền POSIX và `posix-rename@openssh.com`, trả về `AtomicWriteUnavailable` với đích đã tồn tại khi máy chủ không hỗ trợ thay thế nguyên tử để giao diện yêu cầu xác nhận tường minh trước khi dùng `write_file_in_place` cho symlink, thư mục cha không ghi được hoặc máy chủ thiếu `posix-rename@openssh.com`). `apps/desktop` dựng giao diện bằng widget `InputState::code_editor` và `highlighter` thuần native của `gpui-kit` (bật các cờ `tree-sitter` / `tree-sitter-*` / `syntect` cần thiết).
- Chuyển tiếp cổng (`-L`, `-R`, `-D`): mặc định lắng nghe trên `127.0.0.1`, yêu cầu xác nhận tường minh kèm cảnh báo bảo mật khi mở ngoài loopback (`0.0.0.0`/`::`); máy chủ SOCKS5 `CONNECT` theo RFC 1928 (`NO AUTH`) hỗ trợ IPv4, IPv6 và phân giải DNS từ xa cho `DOMAINNAME`; tự đóng ngay cổng lắng nghe và chuyển sang `Disconnected { reason }` khi phiên SSH nền bị đứt, kèm tùy chọn lưu `auto_start_on_connect`.
- Chạy batch snippet đồng thời: thay thế biến `{{var}}` một lượt (`[A-Za-z0-9_]+`, hỏi nhập biến một lần kèm bản xem trước lệnh trước khi chạy), bộ chạy `exec` song song nhiều máy chủ (tối đa `8` máy chủ mặc định, timeout `60` giây, trần stdout/stderr `1 MiB` mỗi máy chủ kèm cờ `truncated`, `CancellationToken` riêng từng máy chủ và cả đợt), kèm nút "Gửi tới terminal đang mở" tuân theo cơ chế `paste_protection` từ M1.
- Giao diện workspace và chia khung: nâng cấp `apps/desktop/src/views/workspace/` thành không gian chia khung ngang/dọc linh hoạt (`gpui-kit` `dock`/`resizable`) với thanh chuyển công cụ theo từng máy chủ (**Terminal / SFTP / Editor**, chừa sẵn chỗ cho Monitor M3 và Remote Desktop M4), ngăn kéo Hàng đợi truyền tệp (Transfer Queue) thu gọn ở đáy, nhấp đúp tệp SFTP để mở ngay trong Editor và hai màn hình điều hướng toàn cục cho **Chuyển tiếp cổng** và **Snippet** với đầy đủ bản dịch `en`/`vi`.

## Danh sách mốc triển khai

Mỗi mốc bên dưới tương ứng với các tác vụ nguyên tử trong [TASKS.md](TASKS.md); chỉ đánh dấu hoàn thành một mốc sau khi toàn bộ tác vụ và kiểm thử bắt buộc của mốc đó đều đạt.

- [x] 1. Đóng M1 và công bố kế hoạch M2: xác nhận M1 xanh trên Windows và Linux CI, cập nhật `docs/roadmap.md`, `docs/architecture.md` cùng ba cặp hợp đồng song ngữ để phê duyệt phạm vi M2, và ban hành `PLAN.md`, `PLAN.vi.md` cùng `TASKS.md`.
- [x] 2. Mở rộng hợp đồng `crates/domain` M2 và lược đồ phiên bản 2 trong `crates/storage`: bổ sung mô hình miền M2 (`Snippet`, `PortForwardRule`, các kiểu SFTP), trait `RemoteFileStore`/`SnippetRepository`/`PortForwardRepository`, mã lỗi `DomainError` cho M2, migration SQLite một chiều `PRAGMA user_version = 2` (`snippets`, `port_forwards`), các repository định kiểu và dọn các mục polish nhỏ còn lại từ M1 ghi trong `TASKS.md`.
- [x] 3. Xây dựng `crates/ssh/src/sftp`: triển khai `RemoteFileStore` trên `russh-sftp` với `path_guard` (`CVE-2019-6111` + tên thiết bị Windows), truyền khối pipeline (`64 KiB` / `32` in-flight), hàng đợi giới hạn (`3` tệp đồng thời), thao tác đệ quy theo `lstat` có giới hạn độ sâu, ghi nguyên tử qua tệp tạm kề bên và kiểm thử loopback SFTP.
- [x] 4. Xây dựng `crates/editor`: triển khai bộ đệm tách UI (`Lf`/`Crlf`, ngưỡng mềm `2 MiB`, chặn tệp nhị phân/NUL), bộ phân loại ngôn ngữ theo tên tệp/shebang, mô hình tìm/thay thế, máy trạng thái `RemoteDocumentSession` phát hiện xung đột + lưu ngược nguyên tử/tại chỗ và kiểm thử đơn vị xác định với fake store.
- [x] 5. Xây dựng `crates/ssh/src/forward`: bổ sung bộ định tuyến `forwarded-tcpip` vào `SshClientHandler` và `tcpip_forward`/`cancel_tcpip_forward` vào `PooledSession`, triển khai chuyển tiếp cục bộ `-L`, từ xa `-R`, SOCKS5 động `-D` theo RFC 1928, `ForwardManager` tự thu dọn khi đứt kết nối + `auto_start_on_connect` và kiểm thử loopback.
- [x] 6. Xây dựng `crates/ssh/src/snippet`: triển khai bộ phân tích/kết xuất mẫu `{{var}}` một lượt, bộ chạy đồng thời `BatchSnippetRunner` (`8` luồng, timeout `60` giây, trần đầu ra `1 MiB`, hủy lẻ/hủy cả đợt) cùng kiểm thử đơn vị và kiểm thử `exec` loopback.
- [ ] 7. Xây dựng giao diện M2 trong `apps/desktop` và mở rộng Docker lab: bật các cờ tô màu cú pháp của `gpui-kit`, cập nhật `assets/locales/{en,vi}.toml`, xây dựng workspace chia khung, trình duyệt SFTP + ngăn kéo hàng đợi truyền, màn hình trình sửa mã + hộp thoại xung đột/ghi tại chỗ, màn hình Chuyển tiếp cổng và Snippet, mở rộng `tests/docker/sshd/` + `tests/integration/ssh_docker_lab.rs` và nghiệm thu trên Windows cùng Linux CI (giao diện desktop, kéo-thả tệp tải lên, slot giữ chỗ M3/M4, kiểm thử đơn vị, bản dịch, bản build và cả 3 bài kiểm thử Docker OpenSSH lab thật gồm SFTP ghi nguyên tử, `-L`/`-R`/`-D` cùng batch `exec` đã đạt cục bộ; còn kiểm thử tay giao diện/IME và Windows/Linux CI).

## Cổng kiểm tra cho từng mốc

Chạy đủ bốn lệnh sau từ thư mục gốc trước mỗi lần commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Khi cần kiểm thử bổ sung tương thích SFTP, chuyển tiếp cổng và `exec` với OpenSSH thật trong Docker lab:

```bash
docker compose -f tests/docker/sshd/docker-compose.yml up -d --build
TORII_DOCKER_SSH=1 cargo test -p ssh --test ssh_docker_lab -- --ignored
docker compose -f tests/docker/sshd/docker-compose.yml down -v
```
