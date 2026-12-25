# Hợp đồng terminal và trình sửa mã tích hợp

[English](../../contracts/terminal-and-editor-contract.md) · **Tiếng Việt**

Trạng thái: Bản nháp (các trait backend terminal, định dạng phím tắt và trạng thái đồng bộ trình sửa mã sẽ chốt trước khi triển khai M1 và M2).

## 1. Phạm vi

Hợp đồng này quy định phiên terminal render GPU (qua SSH và PTY cục bộ) cùng trình sửa mã nhẹ tích hợp sẵn cho thao tác sửa nhanh và lưu ngược qua SFTP.

## 2. Các bất biến cốt lõi

- Trình giả lập terminal chạy thuần native trên GPUI không qua WebView hay cầu nối JavaScript, tách riêng lớp truyền tải luồng byte (kênh SSH hoặc PTY cục bộ) khỏi trạng thái lưới ký tự terminal.
- Phiên shell cục bộ đặt Windows ConPTY và Unix PTY sau một giao diện đa nền tảng duy nhất với ngữ nghĩa rõ ràng cho đổi kích thước, kết thúc luồng (EOF) và dọn tiến trình con.
- Cơ chế kiểm soát áp lực ngược (backpressure) cho đầu ra terminal giới hạn mức tăng bộ nhớ khi máy chủ in dữ liệu lớn mà không làm nghẽn thao tác gõ phím hay vòng vẽ giao diện.
- Khi được bật, tính năng bảo vệ dán (paste protection) xác nhận trước khi gửi văn bản nhiều dòng, và quyền đọc/ghi bảng tạm qua OSC 52 tuân theo cài đặt tường minh của người dùng.
- Trình sửa mã tích hợp mở tệp SFTP từ xa theo yêu cầu với tô màu cú pháp, đánh số dòng, tìm/thay thế, theo dõi trạng thái chưa lưu và lưu ngược có kiểm chứng lên máy chủ mà không nạp môi trường IDE nặng.

## 3. Các mục thiết kế mở

- Lựa chọn cụ thể cho lõi VTE/lưới ký tự terminal, xử lý font dự phòng/bộ gõ tiếng Việt (IME) trên Windows và Linux cùng định dạng nhập theme.
- Ngưỡng dung lượng tệp tối đa cho phép mở trực tiếp trong trình sửa mã thay vì đề nghị tải về.
- Cách xử lý xung đột khi tệp trên máy chủ bị thay đổi trước lúc người dùng lưu ngược qua SFTP.
