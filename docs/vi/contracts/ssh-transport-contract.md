# Hợp đồng truyền tải SSH và SFTP

[English](../../contracts/ssh-transport-contract.md) · **Tiếng Việt**

Trạng thái: Bản nháp (các trait Rust cụ thể, kiểu lỗi và hạn mức timeout/thử lại sẽ chốt trước khi triển khai M1).

## 1. Phạm vi

Hợp đồng này quy định kết nối máy khách SSH, phương thức xác thực, lớp truyền tải, bể kết nối dùng chung, thao tác tệp SFTP và chuyển tiếp cổng (`-L`, `-R`, `-D`).

## 2. Các bất biến cốt lõi

- Các phương thức truyền tải được hỗ trợ gồm TCP trực tiếp, `ProxyJump` qua máy chủ trung gian (`direct-tcpip`) và SSH trên WebSocket TLS cho Cloudflare Access mà không cần cài tệp thực thi `cloudflared`.
- Xác thực hỗ trợ mật khẩu, khóa bí mật định dạng OpenSSH (gồm khóa có mã hóa và các thuật toán RSA/Ed25519) cùng SSH agent hệ thống (named pipe của OpenSSH trên Windows và Unix domain socket `SSH_AUTH_SOCK` trên Linux/macOS) mà không rút khóa bí mật khỏi agent.
- Kiểm tra khóa máy chủ (host key) chạy trước khi gửi thông tin xác thực. Khóa mới hoặc khóa bị thay đổi không bao giờ được tự động chấp nhận mà phải có xác nhận tường minh theo chính sách người dùng.
- Một kết nối SSH dùng chung cho mỗi máy chủ ghép kênh cho shell, lệnh exec, SFTP, giám sát và chuyển tiếp cổng; thành phần mượn kênh không bao giờ tự đóng kết nối nền dùng chung.
- Truyền tệp SFTP gửi song song nhiều khối dữ liệu theo pipeline để tăng tốc độ, cho phép hủy tác vụ giữa các khối và từ chối tên tệp từ xa chứa `.`, `..` hoặc thoát khỏi thư mục đích (`CVE-2019-6111`).
- Gói giữ kết nối (keepalive) phát hiện kết nối chết trong khoảng thời gian giới hạn và đóng toàn bộ chuỗi jump-host phụ thuộc khi đóng hoặc hủy phiên.

## 3. Các mục thiết kế mở

- Thiết kế lớp trừu tượng bất đồng bộ cho thư viện SSH/SFTP và ranh giới cancellation token.
- Luồng đăng nhập Cloudflare Access SSO tương tác (mở trình duyệt mặc định của hệ điều hành kèm cổng lắng nghe loopback) song song với header service-token.
- Kích thước khối SFTP cụ thể, giới hạn cửa sổ yêu cầu song song và giới hạn độ sâu đệ quy thư mục.
