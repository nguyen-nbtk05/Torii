# Hợp đồng Remote Desktop

[English](../../contracts/remote-desktop-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M4.

## 1. Phạm vi

Hợp đồng này đặc tả các phiên điều khiển màn hình từ xa thuần native trên giao thức mở (VNC theo chuẩn RFB 3.8 và RDP qua IronRDP) hiển thị trực tiếp trong workspace GPUI trên Windows và Linux, đồng thời giữ các crate giao thức tương thích với macOS.

## 2. Các bất biến cốt lõi

- Bộ triển khai VNC và RDP nằm sau một giao diện trình điều khiển thống nhất trong `crates/remote`, cung cấp các pha vòng đời (`Connecting`, `Authenticating`, `Connected`, `Reconnecting`, `Failed`, `Closed`), siêu dữ liệu kích thước màn hình, cập nhật bộ đệm khung hình (framebuffer) định dạng `Bgra8`, sự kiện chuột/bàn phím/cuộn, tổ hợp `Ctrl+Alt+Del`, điều khiển tắt/bật âm thanh và đồng bộ bảng tạm hai chiều.
- Phiên Remote Desktop có thể kết nối trực tiếp qua TCP (`RemoteDesktopTransport::DirectTcp`) hoặc đi qua đường hầm của một máy chủ SSH sẵn có (`RemoteDesktopTransport::SshTunnel { server_id }`) do `apps/desktop` lắp ghép mà không tạo bất kỳ phụ thuộc nào từ `crates/remote` sang `crates/ssh` hay GPUI.
- Giải mã khung hình, bắt tay TLS/NLA, phát âm thanh, chuyển tiếp thư mục và I/O mạng chạy hoàn toàn tách khỏi luồng giao diện GPUI, chuyển khung hình đã giải mã qua hộp thư một khe để các khung hình vẽ chậm không làm phình bộ nhớ bộ giải mã vô hạn.
- Các SDK điều khiển từ xa độc quyền chỉ chạy trên nền tảng Apple nằm ngoài phạm vi; tích hợp tập trung vào chuẩn mở đa nền tảng dùng được trên Windows và Linux.

## 3. Kiến trúc trình điều khiển, hộp thư framebuffer và bộ nhớ GPU

- `crates/remote` cung cấp `FrameBuffer` (`width`, `height`, mảng byte đóng gói `bgra: Vec<u8>` theo `FramebufferFormat::Bgra8`, bộ đếm đơn điệu `generation: u64` và vùng thay đổi cục bộ tùy chọn) đi cùng hộp thư một khe có giới hạn `LatestFrameMailbox`. Mỗi khung hình mới ghi đè khung hình cũ chưa kịp vẽ và đánh thức giao diện một lần để giữ mượt ở mức 15–60 FPS mà không tích tụ hàng đợi bộ nhớ.
- Bộ giải mã chuyển dữ liệu điểm ảnh sang `Bgra8` ngay trên tác vụ nền để canvas GPUI dựng `gpui::RenderImage` trực tiếp mà không phải hoán đổi kênh màu trên luồng giao diện (`DecodedImage` của IronRDP xuất trực tiếp định dạng `PixelFormat::BgrA32`).
- **Bất biến giải phóng VRAM GPU:** `gpui::RenderImage` nạp texture vào sprite atlas của cửa sổ theo `ImageId`. Canvas Remote Desktop trên desktop BẮT BUỘC gọi `window.drop_image(previous)` mỗi khi thay bằng `Arc<RenderImage>` mới hơn cũng như khi đóng khung hoặc hủy view để truyền hình liên tục không rò rỉ VRAM GPU.
- `RemoteDesktopSessionHandle` cung cấp các thao tác điều khiển không chặn (`send_input`, `send_clipboard`, `send_ctrl_alt_del`, `request_resize`, `set_audio_muted`, `request_refresh` và `disconnect`) kèm cơ chế hủy tường minh để đóng khung hoặc thoát Torii thu dọn gọn socket và tác vụ nền mà không đóng bể kết nối SSH dùng chung đang mượn.

## 4. Ánh xạ nhập liệu và tỉ lệ hiển thị

- `crates/remote/src/keymap.rs` cung cấp bảng ánh xạ phím đa nền tảng xác định, chuyển đổi tên phím logic và mã phím vật lý sang cả X11 KeySym (`u32`, cho sự kiện phím RFB của VNC) lẫn mã phím phần cứng AT Set 1 / RDP kèm cờ phím mở rộng (`(u8, bool)`, cho đầu vào FastPath của RDP), hỗ trợ đầy đủ phím bổ trợ, phím chức năng (`F1`–`F12`), mũi tên, cụm điều hướng, `Ctrl+Alt+Del` và nhánh dự phòng Unicode (`0x0100_0000 | codepoint` cho VNC; `UnicodeKeyboardEvent` cho RDP).
- Canvas desktop hỗ trợ cả chế độ `Fit` (co giãn giữ tỉ lệ kèm viền đen và ánh xạ ngược chính xác tọa độ chuột trong biên màn hình từ xa) lẫn `1:1` (điểm ảnh gốc có thanh cuộn), nhận tiêu điểm bàn phím và sự kiện chuột/cuộn sạch sẽ mà không chiếm đoạt phím tắt toàn cục của workspace ngoài ý muốn.

## 5. Đặc tả giao thức VNC (RFB 3.8)

- `crates/remote/src/vnc/` bọc `vnc-rs` trên mọi luồng bất đồng bộ `AsyncRead + AsyncWrite + Unpin + Send + 'static` do lớp gọi cung cấp kèm giới hạn thời gian kết nối và tín hiệu hủy tường minh.
- Thương lượng định dạng điểm ảnh và mã hóa RFB 3.8 (`Raw`, `CopyRect`, `ZRLE` và `Tight` khi được hỗ trợ), hỗ trợ xác thực `None` và mật khẩu `VncAuth` (truyền mật khẩu tuyệt đối qua `SecretString`), duy trì bề mặt framebuffer cập nhật tăng dần sang `Bgra8`, xử lý đổi kích thước màn hình cùng yêu cầu làm tươi toàn khung, và đồng bộ văn bản bảng tạm RFB hai chiều với trần nghiêm ngặt `1 MiB`: cut-text chuẩn gốc RFB 3.8 quy định ISO 8859-1 (Latin-1). Với API chuỗi hiện tại của `vnc-rs`, văn bản chiều đi ở chế độ cơ bản chỉ hỗ trợ ASCII và thay thế tường minh các ký tự khác, kể cả byte Latin-1 `0x80..=0xFF`. Văn bản chiều vào đã được trình điều khiển giải mã và được cắt theo ranh giới ký tự UTF-8. Trao đổi bảng tạm UTF-8 kích hoạt khi thương lượng thành công Extended Clipboard.

## 6. Đặc tả giao thức RDP (IronRDP)

- `crates/remote/src/rdp/` bọc `ironrdp-connector`, `ironrdp-session`, `ironrdp-tokio`, `ironrdp-tls` (`rustls-ring`, không phụ thuộc OpenSSL), `ironrdp-graphics`, `ironrdp-cliprdr`, `ironrdp-displaycontrol`, `ironrdp-rdpsnd`, `ironrdp-rdpsnd-native`, `ironrdp-rdpdr` và `ironrdp-rdpdr-native` trên mọi luồng byte bất đồng bộ do lớp gọi truyền vào.
- Hỗ trợ xác thực TLS và CredSSP/NLA (`username`, `domain` tùy chọn và mật khẩu `SecretString`) và đẩy `DecodedImage` (`PixelFormat::BgrA32`) thẳng vào `LatestFrameMailbox`.
- **Đổi độ phân giải động (`ironrdp-displaycontrol`):** Khi bật `enable_dynamic_resize`, lưu các giới hạn `MaxNumMonitors`, `MaxMonitorAreaFactorA` và `MaxMonitorAreaFactorB` từ `DISPLAYCONTROL_CAPS_PDU` của máy chủ. Thay đổi kích thước khung nhìn được lọc rung (`>= 200 ms`), chuẩn hóa bề rộng chẵn trong giới hạn từng trục RDP (`200..=8192`) và ràng buộc tổng diện tích không vượt ngưỡng máy chủ quảng bá (`MaxNumMonitors * MaxMonitorAreaFactorA * MaxMonitorAreaFactorB`) bằng cách thu nhỏ giữ tỉ lệ khung hình (hoặc từ chối kèm lý do rõ ràng nếu giới hạn không đủ cho kích thước tối thiểu).
- **Bảng tạm hai chiều (`ironrdp-cliprdr`):** Chuyển đổi định dạng văn bản UTF-16LE / UTF-8 qua `RemoteDesktopEvent::ClipboardReceived` và `send_clipboard` với trần giải mã nghiêm ngặt `1 MiB`; `crates/remote` không bao giờ gọi trực tiếp API bảng tạm của hệ điều hành.
- **Phát âm thanh (`ironrdp-rdpsnd` + `ironrdp-rdpsnd-native`):** Biên dịch với `default-features = false` (phát PCM/ADPCM thuần Rust qua `cpal`, yêu cầu `libasound2-dev` trên Linux CI mà không cần C `cmake` hay `libopus`). Tuân thủ nút tắt/mở tiếng trực tiếp; khi tắt âm thanh hoặc máy không có thiết bị âm thanh (như Linux không màn hình hay CI), quá trình khởi tạo hạ cấp tường minh sang `AudioStatus::Unavailable { reason }` thay vì làm sập phiên RDP.
- **Chuyển tiếp thư mục cục bộ tùy chọn (`ironrdp-rdpdr` + `ironrdp-rdpdr-native`):** Chỉ bật khi người dùng chủ động chọn theo từng hồ sơ (`shared_folders` mặc định rỗng). Trước khi gắn từng `SharedFolderRule`, `crates/remote` kiểm tra tên chia sẻ khác rỗng, không chứa ký tự phân tách đường dẫn hay byte NUL và xác nhận thư mục đích tồn tại chuẩn hóa; thư mục thiếu hiển thị cảnh báo tường minh theo từng mục thay vì chặn đăng nhập, chia sẻ thư mục gốc hệ thống tệp (`/`, `C:\`) bắt buộc cảnh báo xác nhận tường minh trên giao diện, cờ `read_only = true` cưỡng chế quyền chỉ đọc ở các thao tác được hỗ trợ, và `shared_folders` luôn mang tính cục bộ theo máy (bị loại trừ khỏi đồng bộ E2EE đa thiết bị để không âm thầm mang quyền chia sẻ hay đường dẫn sang máy khác). Khi áp dụng bản sửa hồ sơ đồng bộ, hệ thống chỉ giữ quyền chia sẻ cục bộ nếu vẫn là cùng hồ sơ và cùng đầu kết nối RDP. Thay đổi giao thức, host, cổng, máy chủ liên kết, phương thức truyền tải, tên người dùng, miền hoặc dấu vân tay TLS đã lưu sẽ xóa quyền chia sẻ và cần người dùng cấp quyền lại trên máy cục bộ.

## 7. Bảo mật, xác minh TLS và tách rời tầng truyền tải

- **Xác minh chứng chỉ TLS của RDP:** Torii không bao giờ âm thầm bỏ qua sai khác chứng chỉ máy chủ. Trong lúc bắt tay TLS, `crates/remote` tính dấu vân tay SHA-256 chứng chỉ X.509 của máy chủ, đối chiếu với `RemoteDesktopProfile.tls_fingerprint_sha256`, yêu cầu xác nhận tin cậy lần đầu (TOFU) tường minh qua callback bất đồng bộ khi chưa có dấu vân tay lưu sẵn, và chặn an toàn bằng `DomainError::RemoteDesktopTlsMismatch` khi dấu vân tay đã lưu thay đổi. Màn hình sửa hồ sơ hiển thị dấu vân tay đã lưu và cho phép người dùng chủ động xóa, thu hồi quyền chia sẻ thư mục cục bộ khi lưu trước khi xác minh TOFU lần nữa. Thời hạn kết nối mạng không tính thời gian chờ người dùng xác nhận.
- **Cách ly thông tin xác thực:** Mật khẩu VNC và RDP chỉ lưu dưới loại `SecretKind::RemoteDesktopPassword` trong `SecretStore` (hoặc `SessionSecretCache` cho phiên tạm), ẩn ký tự trên ô nhập liệu, xóa bộ đệm nhập sau khi lưu và không bao giờ ghi xuống SQLite hay nhật ký.
- **Tách rời đường hầm SSH:** Khi cấu hình `RemoteDesktopTransport::SshTunnel { server_id }`, `apps/desktop` mượn bể kết nối SSH dùng chung (hoặc mở đường hầm loopback tạm trỏ tới `host:port` từ xa của hồ sơ), truyền luồng byte hoặc socket loopback cho `crates/remote` và chỉ thu hồi kênh đường hầm đó khi đóng khung Remote Desktop. Nếu `server_id` tham chiếu không còn tồn tại, kết nối trả lỗi sạch `DomainError::NotFound`.

## 8. Yêu cầu kiểm thử

- Kiểm thử đơn vị xác định trong `crates/remote` bao phủ bảng `keymap` cho X11 KeySym và scancode RDP, cơ chế ghi đè khung cũ của `LatestFrameMailbox`, máy chủ giả lập RFB 3.8 loopback kiểm chứng bắt tay/xác thực/framebuffer/nhập liệu/bảng tạm Latin-1/hủy phiên, xác minh dấu vân tay TLS của RDP (khớp, hỏi TOFU, chặn sai khác), giới hạn từng trục cùng diện tích `DISPLAYCONTROL_CAPS_PDU` và lọc rung Display Control, bộ mã hóa `utf16le` cùng trần `1 MiB` của CLIPRDR, hạ cấp an toàn RDPSND trên môi trường không âm thanh và kiểm tra hợp lệ thư mục chia sẻ RDPDR.
- Kiểm thử đơn vị phía desktop xác minh chuyển đổi công cụ `PaneTool::RemoteDesktop` trong workspace và phép ánh xạ ngược tọa độ chuột `Fit`/`1:1`.
- Bộ kiểm thử Docker VNC/RDP cục bộ tùy chọn (`tests/docker/vnc/`, `tests/docker/rdp/`, `tests/integration/remote_docker_lab.rs`) chỉ gắn chặt vào `127.0.0.1` và giữ `#[ignore]` khi chạy CI không màn hình.
