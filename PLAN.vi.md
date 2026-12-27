# Kế hoạch thực thi cột mốc M3

[English](PLAN.md) · **Tiếng Việt** · [Danh sách tác vụ chi tiết](TASKS.md)

Tệp này theo dõi trình tự triển khai, các quyết định kiến trúc đã chốt và tiến độ kiểm thử cho cột mốc M3 (giám sát máy chủ không cần agent và shell cục bộ). Các đặc tả kỹ thuật cố định nằm tại [kiến trúc hệ thống](docs/vi/architecture.md), [lộ trình phát triển](docs/vi/roadmap.md), [hợp đồng giám sát máy chủ](docs/vi/contracts/monitor-contract.md) và [hợp đồng terminal và trình sửa mã](docs/vi/contracts/terminal-and-editor-contract.md). Bất biến chi tiết từng tác vụ, trường hợp biên và kiểm thử bắt buộc nằm trong [TASKS.md](TASKS.md); khi M3 đạt trên cả Windows và Linux CI, cả `PLAN.md` và `TASKS.md` sẽ được thay mới cho M4.

## Quyết định đã chốt cho M3

- Phạm vi giám sát không cần agent: hỗ trợ Linux (`/proc` và container BusyBox), macOS (`Darwin`) cùng tùy chọn GPU NVIDIA (`nvidia-smi` trên kênh exec thứ hai tách biệt) ở chế độ chỉ đọc (read-only) trong M3 (bảng tiến trình chuyển đổi sắp xếp theo CPU hoặc bộ nhớ, chưa gửi lệnh dừng tiến trình từ xa). Giữ sẵn biến thể `Windows` trong `RemoteOsKind` để dễ mở rộng sau, còn máy chủ không có POSIX shell trong M3 chuyển gọn sang `MonitorPhase::Unavailable` mà không lặp retry vô ích.
- Tách rời liên crate: `crates/monitor` chạy lệnh từ xa hoàn toàn qua `domain::traits::CommandRunner` (do `crates/ssh` triển khai trên `PooledSession::open_exec`), giúp `crates/monitor` không phụ thuộc vào `crates/ssh` hay GPUI và không bao giờ tự đóng kết nối SSH dùng chung trong bể.
- Chu kỳ lấy mẫu, bộ đệm vòng và giãn nhịp: mặc định `2` giây (chọn nhanh `1s`/`2s`/`5s`/`10s` kèm Tạm dừng/Tiếp tục, lưu trong `AppSettings.monitor` với `#[serde(default)]`); vòng `Baseline` đầu tiên chỉ chờ `1` giây trước khi lấy vòng hai; timeout mỗi kênh `max(10s, interval * 2)` và trần đầu ra `1 MiB`; bộ đệm vòng mặc định `120` mẫu (tùy chỉnh `10..=600`, ~4 phút ở chu kỳ `2s`, không ghi số 0 giả khi lỗi); trạng thái `Checking { since_ms }` khi timeout đơn lẻ giữ nguyên số liệu cũ; giãn nhịp tuyến tính `min(30s, 5s * failures)` khi lỗi tạm thời lặp lại.
- Hạ tầng PTY cục bộ và phát hiện shell: bọc `portable-pty` (`0.9`, giấy phép MIT) trong `crates/terminal/src/pty/` cho cả Windows ConPTY lẫn Unix PTY (`openpty`), tách toàn bộ I/O chặn và thu gom tiến trình con ra khỏi luồng UI GPUI cùng luồng worker Tokio để nối vào hàng đợi đầu ra có giới hạn của M1 (`bounded_output_channel`, `OutputSender`, `OutputReceiver`). Tự động phát hiện shell theo thứ tự ưu tiên (`pwsh.exe` → `powershell.exe` → `cmd.exe`, kèm phát hiện nhanh Git Bash và WSL trên Windows; `$SHELL` → `/bin/bash` → `/bin/zsh` → `/bin/sh` trên Linux/macOS) và hỗ trợ tùy chọn ghi đè `TerminalSettings.local_shell_program` (`#[serde(default)]`).
- Tích hợp giao diện desktop: mở khóa công cụ `PaneTool::Monitor` trong workspace chia khung với biểu đồ GPU thuần native `AreaChart` và `LineChart` của `gpui-kit` (gắn `ElementId` duy nhất và tắt phát lại hoạt ảnh khi cập nhật trực tiếp), đồng thời chạy shell cục bộ chung trong workspace đa tab và chia khung (mở từ nút `Local Shell` ở Sidebar cùng thẻ/hàng Local Machine trên `Home` và `Servers`), tái sử dụng trọn vẹn `TerminalEngine`, `TerminalView`, bộ theme, tìm kiếm scrollback, bảo vệ dán, OSC 52 và bộ gõ tiếng Việt IME với đầy đủ bản dịch `en`/`vi`.

## Danh sách mốc triển khai

Mỗi mốc bên dưới tương ứng với các tác vụ nguyên tử trong [TASKS.md](TASKS.md); chỉ đánh dấu hoàn thành một mốc sau khi toàn bộ tác vụ và kiểm thử bắt buộc của mốc đó đều đạt.

- [x] 1. Đóng M2 và công bố kế hoạch M3: đồng bộ M2 đã merge về `main`, cập nhật M2 sang Hoàn thành và M3 sang Đang thực hiện trong `docs/roadmap.md` và `docs/architecture.md`, phê duyệt hợp đồng M3 song ngữ cho giám sát và PTY cục bộ, và ban hành `PLAN.md`, `PLAN.vi.md` cùng `TASKS.md`.
- [ ] 2. Mở rộng hợp đồng `crates/domain` cho M3: bổ sung các mô hình `MonitorSample`/`MonitorPhase`/`GpuStatus`/`RemoteOsKind`, `LocalShellProfile`/`LocalPtyConfig`, trait `CommandRunner` an toàn đối tượng, cài đặt tương thích ngược `MonitorSettings` cùng `TerminalSettings.local_shell_program` (`#[serde(default)]`) và các mã lỗi `DomainError` cho M3.
- [ ] 3. Xây dựng bộ chuyển đổi `CommandRunner` trong `crates/ssh`: triển khai `PooledCommandRunner` trên `PooledSession::open_exec` có đóng stdin EOF ngay, giới hạn thu thập `1 MiB`, dọn kênh khi hủy/timeout, phát hiện đứt kết nối và kiểm thử loopback song song hai kênh.
- [ ] 4. Xây dựng `crates/monitor`: triển khai lệnh thu thập POSIX `LC_ALL=C` một kênh và probe `nvidia-smi` tách kênh, các bộ phân tích thuần túy cho Linux `/proc`, BusyBox `ps`/`df`, macOS `Darwin` (kích thước trang `vm_stat` động) và CSV NVIDIA, kèm `MonitorSampler`, `MonitorRingBuffer` (`120` mẫu), `MonitorController` và bộ kiểm thử fixture.
- [ ] 5. Xây dựng `crates/terminal/src/pty`: tích hợp `portable-pty` với bộ phát hiện shell đa nền tảng (`pwsh`/PowerShell/CMD/Git Bash/WSL trên Windows; `$SHELL`/Bash/Zsh/sh trên Unix), `LocalPtySession` tách đầu đọc/ghi không chặn (`LocalPtyReader`/`LocalPtyWriter`), đổi kích thước, EOF, thu gom tiến trình con sạch và kiểm thử PTY đa nền tảng.
- [ ] 6. Xây dựng giao diện M3 trong `apps/desktop` và kiểm thử Docker lab: cập nhật `assets/locales/{en,vi}.toml`, dựng bảng điều khiển biểu đồ GPU `views/monitor/`, mở khóa `PaneTool::Monitor`, tích hợp thẻ/hàng Local Machine và shell cục bộ chia khung `WorkspaceTabTarget::Local`, bổ sung cài đặt Monitor/Local Shell trong Settings, bổ sung `tests/integration/monitor_docker_lab.rs` (gắn qua điểm lắp ghép `desktop` để giữ ranh giới crate sạch) và nghiệm thu trên Windows cùng Linux CI.

## Cổng kiểm tra cho từng mốc

Chạy đủ bốn lệnh sau từ thư mục gốc trước mỗi lần commit:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Khi Checkpoint 6 bổ sung `tests/integration/monitor_docker_lab.rs`, chạy tùy chọn Docker lab sau để kiểm chứng giám sát Linux thật qua OpenSSH:

```bash
docker compose -f tests/docker/sshd/docker-compose.yml up -d --build
TORII_DOCKER_SSH=1 cargo test -p desktop --test monitor_docker_lab -- --ignored
docker compose -f tests/docker/sshd/docker-compose.yml down -v
```
