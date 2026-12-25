# Hợp đồng terminal và trình sửa mã tích hợp

[English](../../contracts/terminal-and-editor-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho phạm vi terminal M1 (chi tiết trình sửa mã tích hợp giữ trạng thái Bản nháp tới M2; PTY cục bộ giữ trạng thái Bản nháp tới M3).

## 1. Phạm vi

Hợp đồng này quy định phiên terminal render GPU (qua SSH và PTY cục bộ) cùng trình sửa mã nhẹ tích hợp sẵn cho thao tác sửa nhanh và lưu ngược qua SFTP.

## 2. Các bất biến cốt lõi

- Trình giả lập terminal chạy thuần native trên GPUI không qua WebView hay cầu nối JavaScript, tách riêng lớp truyền tải luồng byte (kênh SSH hoặc PTY cục bộ) khỏi trạng thái lưới ký tự terminal.
- Phiên shell cục bộ đặt Windows ConPTY và Unix PTY sau một giao diện đa nền tảng duy nhất với ngữ nghĩa rõ ràng cho đổi kích thước, kết thúc luồng (EOF) và dọn tiến trình con.
- Cơ chế kiểm soát áp lực ngược (backpressure) cho đầu ra terminal giới hạn mức tăng bộ nhớ khi máy chủ in dữ liệu lớn mà không làm nghẽn thao tác gõ phím hay vòng vẽ giao diện.
- Khi được bật, tính năng bảo vệ dán (paste protection) xác nhận trước khi gửi văn bản nhiều dòng, và quyền đọc/ghi bảng tạm qua OSC 52 tuân theo cài đặt tường minh của người dùng.
- Trình sửa mã tích hợp mở tệp SFTP từ xa theo yêu cầu với tô màu cú pháp, đánh số dòng, tìm/thay thế, theo dõi trạng thái chưa lưu và lưu ngược có kiểm chứng lên máy chủ mà không nạp môi trường IDE nặng.

## 3. Đặc tả lõi terminal cho M1

### Ranh giới lõi, áp lực ngược và nhập liệu

`crates/terminal` bọc `alacritty_terminal` làm bộ máy lưới ký tự VT/ANSI tách khỏi giao diện và không phụ thuộc vào GPUI, nhờ đó các chuyển trạng thái terminal, tìm kiếm và chính sách dán đều kiểm thử đơn vị độc lập được.

- `TerminalEngine` cung cấp `feed_bytes`, `resize`, `search`, `encode_key` và `snapshot`, xuất ra khung hình bất biến `TerminalFrameSnapshot` (các dòng hiển thị kèm đoạn ký tự màu RGB 24-bit, thuộc tính đậm/nghiêng/gạch chân/đảo màu, vị trí cùng hình dáng con trỏ, vùng chọn và độ lệch scrollback) để `apps/desktop` vẽ lên GPU.
- Luồng dữ liệu từ kênh shell SSH đi qua kênh có giới hạn `tokio::sync::mpsc` (sức chứa mặc định 256 khối) kèm thông báo gộp khung vẽ để dữ liệu in tốc độ cao không làm phình bộ nhớ hay nghẽn phím gõ.
- Bộ đệm scrollback mặc định giữ 10.000 dòng (tùy chỉnh trong `TerminalSettings`), hỗ trợ tìm kiếm xuôi và ngược trên cả lịch sử cuộn lẫn vùng hiển thị.
- Màn hình terminal GPUI trong `apps/desktop` triển khai cơ chế nhập liệu IME qua `InputHandler` của GPUI để bộ gõ tiếng Việt (Telex/VNI) và ký tự UTF-8 đa byte hoạt động chính xác trên Windows và Linux.

### Theme màu, bảo vệ dán và OSC 52

- Các bảng màu terminal đóng gói sẵn nằm ở định dạng TOML trong `assets/themes/`, khai báo 16 màu ANSI cùng màu chữ mặc định, màu nền, con trỏ và vùng chọn.
- Khi bật `paste_protection`, thao tác dán nội dung có chứa `\n` hoặc `\r` sẽ hiện hộp thoại xác nhận kèm số dòng và đoạn xem trước trước khi gửi byte sang shell từ xa.
- `Osc52Policy` hỗ trợ ba mức: `disabled` (mặc định), `write_only` (cho phép máy chủ ghi vào bảng tạm cục bộ với giới hạn giải mã tối đa 1 MiB) và `read_write` (chỉ bật khi người dùng chủ động cho phép đọc bảng tạm).

## 4. Các mục thiết kế mở cho M2 và M3

- Ngưỡng dung lượng tệp tối đa cho phép mở trực tiếp tệp SFTP trong trình sửa mã thay vì đề nghị tải về (M2).
- Cách xử lý xung đột khi tệp trên máy chủ bị thay đổi trước lúc lưu ngược qua SFTP (M2).
- Vòng đời Windows ConPTY và Unix PTY, cách tìm shell mặc định và chuyển tiếp tín hiệu tiến trình (M3).
