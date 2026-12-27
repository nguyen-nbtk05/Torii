# Hợp đồng terminal và trình sửa mã tích hợp

[English](../../contracts/terminal-and-editor-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M1, M2 và M3.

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

## 5. Đặc tả shell PTY cục bộ cho M3

### Hạ tầng PTY đa nền tảng và ranh giới luồng

`crates/terminal/src/pty/` bọc `portable-pty` sau một lớp trừu tượng PTY cục bộ tách khỏi giao diện, hỗ trợ cả Windows ConPTY lẫn Unix PTY (`openpty` trên Linux và macOS) trong khi giữ `crates/terminal` hoàn toàn không phụ thuộc vào GPUI.

- Khởi chạy shell cục bộ mở cặp PTY native theo kích thước khung nhìn ban đầu `(cols, rows)`, truyền biến môi trường `TERM=xterm-256color` và `COLORTERM=truecolor`, rồi giải phóng ngay handle đầu slave ở tiến trình cha để tiến trình cha không giữ mở slave. Vì tiến trình con chạy nền vẫn có thể kế thừa và giữ mở handle slave sau khi shell thoát, vòng đời phiên theo dõi sự kiện kết thúc tiến trình shell độc lập (luồng chờ `child.wait()`) thay vì chỉ dựa vào EOF của luồng đọc PTY, báo trạng thái thoát rõ ràng và đóng đầu master (hoặc dừng tiến trình còn giữ handle khi người dùng đóng tab).
- Mọi thao tác chặn `Read`, `Write`, `resize`, `kill` và `wait` của PTY đều chạy trên các luồng blocking chuyên biệt nối qua kênh Tokio và hàng đợi đầu ra có giới hạn của M1 (`bounded_output_channel`, `OutputSender` và `OutputReceiver`), không bao giờ chạy trên luồng giao diện GPUI hay luồng worker bất đồng bộ, giúp đầu ra cục bộ lớn không bao giờ làm đơ `Ctrl+C`, đổi kích thước hay đóng tab.
- Đóng tab terminal cục bộ hoặc thoát Torii thu dọn phiên PTY gọn gàng: giải phóng đầu master, dừng tiến trình con còn chạy sau khoảng chờ ngắn và thu gom trạng thái kết thúc ngoài luồng UI để không sót tiến trình zombie trên Unix hay tiến trình shell mồ côi trên Windows.

### Phát hiện shell, tích hợp workspace và cài đặt

- Cơ chế phát hiện shell mặc định kiểm tra các shell đã cài mà không khởi chạy tiến trình con gây chậm: trên Windows ưu tiên theo thứ tự `pwsh.exe` (PowerShell Core), `powershell.exe` (Windows PowerShell) và `cmd.exe`, kèm tùy chọn phát hiện nhanh Git Bash và WSL (`wsl.exe`); trên Linux và macOS theo thứ tự `$SHELL` (khi có quyền thực thi), `/bin/bash`, `/bin/zsh` và `/bin/sh`.
- Người dùng có thể thiết lập đường dẫn shell mặc định tùy chọn (`TerminalSettings.local_shell_program`, mặc định `None` với `#[serde(default)]` để nạp tương thích ngược cài đặt SQLite cũ). Các giá trị sai cú pháp (chuỗi toàn khoảng trắng hoặc chứa byte NUL) bị từ chối ngay tại `TerminalSettings::validate()`, còn đường dẫn hợp lệ về cú pháp nhưng không tồn tại hoặc không có quyền thực thi trên máy hiện tại sẽ tự dự phòng sang shell hệ thống trong bước phát hiện shell kèm thông báo rõ ràng.
- Shell cục bộ mở ngay trong vùng làm việc đa tab và chia khung dùng chung cạnh các phiên SSH từ xa, tái sử dụng trọn vẹn `TerminalEngine`, `TerminalView`, bộ theme, tìm kiếm scrollback, bảo vệ dán, kiểm soát OSC 52 và bộ gõ tiếng Việt IME, đồng thời ẩn các công cụ chỉ dành cho SSH (`SFTP`, `Monitor`, `Editor` từ xa).
