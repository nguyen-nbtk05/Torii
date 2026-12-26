# Hợp đồng terminal và trình sửa mã tích hợp

[English](../../contracts/terminal-and-editor-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M1 và M2 (PTY cục bộ giữ trạng thái Bản nháp tới M3).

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

## 4. Đặc tả trình sửa mã tích hợp cho M2

### Ranh giới lõi tài liệu tách giao diện và widget desktop

`crates/editor` đảm nhiệm bộ đệm văn bản độc lập giao diện, các chốt chặn khi mở tệp, phân loại ngôn ngữ/shebang, mô hình tìm kiếm và luồng lưu ngược SFTP có kiểm chứng thông qua duy nhất `domain::traits::RemoteFileStore` mà không phụ thuộc `crates/ssh` hay GPUI. `apps/desktop` dựng màn hình trình sửa mã tương tác bằng thành phần `InputState::code_editor` và `highlighter` thuần native của `gpui-kit` (đánh số dòng, gấp khối mã, tô màu cú pháp và tìm/thay thế).

- Mở tệp từ xa áp dụng ngưỡng dung lượng mềm mặc định `2 MiB` (trả về `DomainError::RemoteFileTooLarge` để giao diện đề nghị tải về hoặc cho phép mở tường minh) và từ chối tệp nhị phân chứa byte NUL hoặc không phải UTF-8 hợp lệ với `DomainError::BinaryFileUnsupported`.
- Bộ nhận diện ký tự xuống dòng `LineEnding` (`Lf` hoặc `Crlf`) bảo toàn đúng quy ước xuống dòng gốc của tệp khi ghi nội dung đã sửa ngược lên máy chủ từ xa.
- Bộ phân loại ngôn ngữ ánh xạ phần mở rộng phổ biến, tên tệp (`Dockerfile`, `Makefile`) và dòng shebang (`#!/usr/bin/env bash`, `#!/usr/bin/env python3`) sang định danh bộ tô màu của `gpui-kit`.

### Phát hiện xung đột và lưu ngược SFTP có kiểm chứng

- Khi mở tệp, `RemoteDocumentSession` dùng `lstat` để ghi nhận `is_symlink`, kiểm tra kích thước tệp đích bằng `stat` (và áp ngưỡng `max_bytes` ngay trong lúc đọc `read_file_bytes` để symlink trỏ tới tệp vượt ngưỡng không lọt qua chốt chặn), rồi chụp lại mốc `mtime`, kích thước `size`, mã băm SHA-256 và quyền POSIX.
- Trước khi lưu, `RemoteDocumentSession` chạy lại `lstat`. Bất cứ khi nào `mtime` hoặc `size` thay đổi so với mốc mở ban đầu (hoặc `mtime` rơi vào độ mịn dấu thời gian 1 giây của hệ thống tệp), phiên đọc và băm lại tệp từ xa rồi chỉ trả về `DomainError::RemoteConflict` khi mã băm SHA-256 thực sự khác trừ khi người dùng chọn tường minh `ForceOverwrite`; giao diện hiển thị ba lựa chọn `Overwrite remote`, `Reload remote` và `Save as new path`.
- Lệnh lưu mặc định gọi `RemoteFileStore::write_file_atomic` (tệp tạm cùng thư mục `.torii-tmp-<uuid>`, giữ nguyên quyền POSIX, đổi tên nguyên tử qua `posix-rename@openssh.com`). Khi đích mở là liên kết tượng trưng (symlink), thư mục cha không cho phép tạo tệp tạm kề bên, hoặc đích đã tồn tại nằm trên máy chủ thiếu `posix-rename@openssh.com`, luồng lưu trả về `DomainError::AtomicWriteUnavailable` để giao diện hỏi xác nhận tường minh trước khi chuyển sang `write_file_in_place`. Sau khi lưu kiểm chứng thành công, ảnh chụp `mtime`, `size` và SHA-256 được làm mới ngay.

## 5. Các mục thiết kế mở cho M3

- Vòng đời Windows ConPTY và Unix PTY, cách tìm shell mặc định và chuyển tiếp tín hiệu tiến trình (M3).
