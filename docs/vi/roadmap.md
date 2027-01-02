# Lộ trình phát triển

[English](../roadmap.md) · **Tiếng Việt**

Torii chia thành sáu cột mốc từ nền móng workspace đến Remote Desktop, đồng bộ, hoàn thiện UI/UX và sẵn sàng phát hành v0.1. Xem [kiến trúc hệ thống](architecture.md) để biết ranh giới crate, [hệ thống thiết kế giao diện desktop](../../DESIGN.md) để xem design tokens cùng quy chuẩn UI, và `docs/vi/contracts/` để đọc các bất biến kỹ thuật dùng chung.

## 1. Tổng quan các cột mốc

| Cột mốc | Trọng tâm | Trạng thái | Kết quả |
| --- | --- | --- | --- |
| M0 | Nền móng workspace, quy tắc, CI và lập kế hoạch kiến trúc | Hoàn thành | Cargo workspace gốc, `AGENTS.md`, bộ `skills/`, công cụ `xtask` kiểm tra chất lượng và CI, workflow GitHub Actions, bộ khung crate và phê duyệt các hợp đồng cho M1 |
| M1 | Lưu trữ lõi, bộ máy SSH và bản MVP terminal GPUI | Hoàn thành | Lưu trữ SQLite + trình quản lý khóa hệ thống (OS Keyring), quản lý máy chủ/thư mục/danh tính, SSH client (TCP, ProxyJump, Cloudflare Access WS, SSH agent) và terminal SSH GPU |
| M2 | Công cụ tác nghiệp hằng ngày | Hoàn thành | Trình quản lý tệp SFTP chống path traversal, trình sửa mã nhẹ tích hợp lưu ngược lên máy chủ, chuyển tiếp cổng (`-L`/`-R`/`-D`) và chạy batch snippet |
| M3 | Giám sát không cần agent và shell cục bộ | Hoàn thành | Giám sát Linux/macOS/GPU NVIDIA không cần agent qua SSH kèm biểu đồ native, cộng hỗ trợ shell cục bộ trên Windows ConPTY và Unix PTY |
| M4 | Remote Desktop và đồng bộ E2EE | Hoàn thành | Phiên VNC và RDP native vẽ trực tiếp trên canvas GPUI, sao lưu/khôi phục mã hóa, kho bí mật cục bộ tùy chọn và đồng bộ mã hóa đầu cuối (E2EE) đa thiết bị qua WebDAV/S3/Git |
| M5 | Hệ thống thiết kế UI/UX, kiểm thử thực chiến và sẵn sàng phát hành | Hoàn thành | Bộ token ngữ nghĩa `DESIGN.md` và hoàn thiện UX desktop (Command Palette, Privacy Redaction, chuyển trang KeepAlive), kiểm thử thực chiến và Docker lab, đóng gói phát hành Windows/Linux (`.zip`, `.AppImage`, `.deb`, `.rpm`, `.tar.gz`) kèm kho APT/RPM có chữ ký GPG và tự động hóa kiểm tra phụ thuộc/bảo mật |

## 2. Cách đọc trạng thái cột mốc

- "Đang thực hiện" nghĩa là đang có công việc triển khai trong kho mã nguồn; chỉ mã đã đưa vào kho kèm bài kiểm thử đạt mới được tính là xong.
- "Dự kiến" nghĩa là đã phác thảo phạm vi và phụ thuộc, đang chờ thiết kế chi tiết và triển khai.
- "Hoàn thành" nghĩa là các bước kiểm tra tự động về định dạng, Clippy lint và chất lượng `xtask` đạt trên CI, bộ biên dịch, kiểm thử đơn vị và giao thức loopback đạt trên cả Linux và Windows CI, giao diện GPU desktop tương tác cùng Docker lab cục bộ tùy chọn được xác minh ngoài môi trường CI không màn hình (headless), đồng thời tài liệu khớp với hành vi thực tế.

## 3. Tiêu chí nghiệm thu từng cột mốc

### M0: Nền móng và quy tắc vận hành

- Cargo workspace gốc, `.gitignore`, `AGENTS.md`, `skills/`, công cụ kiểm tra `xtask` và `.github/workflows/test.yml` đều chạy đạt ở máy cục bộ và trên CI.
- Bố cục crate và các hợp đồng M1 dùng chung trong `docs/vi/contracts/` được rà soát và phê duyệt trước khi bắt đầu triển khai M1.

### M1: Lưu trữ lõi và bản MVP terminal SSH

- Hồ sơ máy chủ, thư mục và danh tính lưu trong SQLite, còn bí mật nằm tách biệt trong trình quản lý khóa hệ thống (OS Keyring).
- Xác thực SSH hỗ trợ mật khẩu, khóa bí mật (private key) và SSH agent, kèm xác minh host key tường minh và bể kết nối dùng chung.
- Cửa sổ GPUI hiển thị và vận hành terminal SSH tương tác trên cả Windows và Linux.

### M2: SFTP, trình sửa mã tích hợp, chuyển tiếp cổng và snippet

- Duyệt thư mục, tải lên/tải xuống/xóa đệ quy qua SFTP, theo dõi tiến độ, hủy tác vụ và chặn path traversal vượt qua kiểm thử đơn vị và kiểm thử với `sshd` cục bộ.
- Trình sửa mã tích hợp mở tệp từ xa từ SFTP, tô màu cú pháp và ghi thay đổi ngược lên máy chủ qua SFTP khi lưu.
- Chuyển tiếp cổng Local (`-L`), Remote (`-R`), Dynamic SOCKS5 (`-D`) và chạy batch snippet hoạt động trên bể kết nối SSH dùng chung.

### M3: Giám sát không cần agent và PTY cục bộ

- Lệnh giám sát chạy trong một lượt gọi POSIX shell duy nhất mỗi chu kỳ (tách riêng lệnh kiểm tra GPU sang kênh khác) và phân tích chính xác thông số Linux, macOS và NVIDIA.
- Shell cục bộ chạy qua Windows ConPTY và Unix PTY, xử lý đúng thay đổi kích thước cửa sổ và tín hiệu tiến trình.

### M4: Remote Desktop và đồng bộ E2EE

- Trình điều khiển VNC và RDP truyền khung hình lên canvas GPUI kèm bàn phím, chuột và bảng tạm hai chiều.
- Sao lưu/khôi phục và đồng bộ mã hóa đầu cuối (E2EE) chạy trên hạ tầng người dùng tự chọn mà không bị ràng buộc vào một nhà cung cấp đám mây duy nhất.

### M5: Hệ thống thiết kế UI/UX, kiểm thử thực chiến và sẵn sàng phát hành

- `apps/desktop` định tuyến toàn bộ màu sắc, khoảng cách, kiểu chữ và bo góc qua các token ngữ nghĩa trong `apps/desktop/src/theme/mod.rs` khớp với `DESIGN.md`, hoàn thiện Command Palette, Privacy Redaction và cơ chế chuyển trang KeepAlive, đồng thời vượt qua kiểm tra chế độ Sáng/Tối và tiếng Anh/tiếng Việt ở kích thước cửa sổ tối thiểu `940 × 600px`.
- Các luồng tương tác thực tế gồm SSH, SFTP, trình sửa mã tích hợp, giám sát, PTY cục bộ, VNC/RDP, sao lưu/khôi phục, kho bí mật cục bộ và đồng bộ E2EE vượt qua đợt tự dùng thực chiến và xác minh trên Docker lab cục bộ có kiểm soát ở cả Windows và Linux.
- Quy trình phát hành tự động xuất bản gói cài đặt Windows và Linux có thể kiểm chứng kèm mã băm checksum và kho APT/RPM có chữ ký GPG, đi cùng Dependabot, bước kiểm tra CI `cargo-audit`/`cargo-deny` và tài liệu `SECURITY.md`.
