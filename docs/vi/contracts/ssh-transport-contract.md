# Hợp đồng truyền tải SSH và SFTP

[English](../../contracts/ssh-transport-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M1 (kích thước khối SFTP, chuyển tiếp cổng và hạn mức batch snippet giữ trạng thái Bản nháp cho tới M2).

## 1. Phạm vi

Hợp đồng này quy định kết nối máy khách SSH, phương thức xác thực, lớp truyền tải, bể kết nối dùng chung, thao tác tệp SFTP và chuyển tiếp cổng (`-L`, `-R`, `-D`).

## 2. Các bất biến cốt lõi

- Các phương thức truyền tải được hỗ trợ gồm TCP trực tiếp, `ProxyJump` qua máy chủ trung gian (`direct-tcpip`) và SSH trên WebSocket TLS cho Cloudflare Access mà không cần cài tệp thực thi `cloudflared`.
- Xác thực hỗ trợ mật khẩu, khóa bí mật định dạng OpenSSH (gồm khóa có mã hóa và các thuật toán RSA/Ed25519) cùng SSH agent hệ thống (named pipe của OpenSSH trên Windows và Unix domain socket `SSH_AUTH_SOCK` trên Linux/macOS) mà không rút khóa bí mật khỏi agent.
- Kiểm tra khóa máy chủ (host key) chạy trước khi gửi thông tin xác thực. Khóa mới hoặc khóa bị thay đổi không bao giờ được tự động chấp nhận mà phải có xác nhận tường minh theo chính sách người dùng.
- Một kết nối SSH dùng chung cho mỗi máy chủ ghép kênh cho shell, lệnh exec, SFTP, giám sát và chuyển tiếp cổng; thành phần mượn kênh không bao giờ tự đóng kết nối nền dùng chung.
- Truyền tệp SFTP gửi song song nhiều khối dữ liệu theo pipeline để tăng tốc độ, cho phép hủy tác vụ giữa các khối và từ chối tên tệp từ xa chứa `.`, `..` hoặc thoát khỏi thư mục đích (`CVE-2019-6111`).
- Gói giữ kết nối (keepalive) phát hiện kết nối chết trong khoảng thời gian giới hạn và đóng toàn bộ chuỗi jump-host phụ thuộc khi đóng hoặc hủy phiên.

## 3. Đặc tả truyền tải, xác thực và bể kết nối cho M1

### Phương thức truyền tải, timeout và hủy tác vụ

`crates/ssh` triển khai SSH bất đồng bộ trên Tokio bằng `russh`, truyền `CancellationToken` xuyên suốt các bước kết nối TCP, nâng cấp WebSocket, bắt tay SSH, xác thực và mở kênh.

- Hạn mức mặc định gồm 15 giây cho kết nối TCP hoặc WebSocket, 15 giây cho bắt tay SSH, chu kỳ keepalive 30 giây và 3 lần mất phản hồi keepalive liên tiếp trước khi đánh dấu phiên đã đứt.
- `ProxyJump` phân giải chuỗi máy chủ trung gian đệ quy qua `ServerRepository`, chặn vòng lặp bằng `DomainError::ProxyJumpCycle`, mượn hoặc mở kết nối bastion qua `SessionPool`, mở kênh `direct-tcpip` tới chặng kế tiếp và giải phóng toàn bộ chặng phụ thuộc khi đóng hoặc hủy phiên.
- `SessionPool` giữ một phiên đã xác thực cho mỗi `ServerId` và cấp handle `PooledSession` để mở kênh shell tương tác (`open_shell` kèm kích thước PTY và `TERM`). Việc đóng một kênh hay giải phóng `PooledSession` không bao giờ đóng kết nối nền dùng chung khi vẫn còn thành phần khác đang sử dụng.

### Xác minh host key và phương thức xác thực

- Kiểm tra host key chạy trong `check_server_key` trước khi gửi bất kỳ dữ liệu xác thực nào. Tra cứu kiểm tra trong `HostKeyRepository` cả bản ghi chính xác theo `(host, port, algorithm)` lẫn bản ghi `host_pattern_kind = 'hashed_hmac_sha1'` có HMAC-SHA1 khớp chuỗi đích chuẩn OpenSSH (`host` với cổng `22`, `[host]:port` với cổng khác) của `algorithm`, rồi so sánh dấu vân tay SHA-256.
- Khóa máy chủ đã bị thu hồi (`trust_state = 'revoked'`, bao gồm cả mục `@revoked` dạng rõ và dạng băm nhập từ OpenSSH) được kiểm tra trước tiên và từ chối vô điều kiện với `DomainError::HostKeyRevoked`, không bao giờ hiện tùy chọn `TrustAndSave` hay `TrustOnce`.
- Khóa máy chủ chưa từng thấy sẽ gọi `HostKeyVerifier` và chỉ tiếp tục khi nhận `TrustAndSave` (lưu vào SQLite) hoặc `TrustOnce` (giữ trong RAM cho lần chạy hiện tại); `Reject` dừng kết nối với `DomainError::HostKeyRejected`.
- Khóa máy chủ bị thay đổi sẽ chặn tự động kết nối với `HostKeyCheckResult::Mismatch`, hiển thị cả dấu vân tay SHA-256 đã lưu và dấu vân tay mới nhận, và chỉ tiếp tục khi người dùng xác nhận tường minh `ReplaceStored` (xóa đồng thời trong cùng transaction toàn bộ bản ghi `trusted` cũ dạng `exact` và `hashed_hmac_sha1` khớp host, cổng và thuật toán trước khi lưu khóa mới).
- Xác thực qua SSH agent hệ thống kết nối tới `\\.\pipe\openssh-ssh-agent` bằng named pipe của Tokio trên Windows và tới `SSH_AUTH_SOCK` bằng Unix domain socket trên Linux và macOS, ủy quyền ký trực tiếp mà không đọc khóa bí mật.

### Cloudflare Access qua WebSocket TLS

- `WebSocketStreamAdapter` chuyển đổi khung nhị phân WebSocket của `tokio-tungstenite` thành `tokio::io::AsyncRead` và `tokio::io::AsyncWrite` để `russh::client::connect_stream` chạy trực tiếp trên `wss://<hostname>` mà không cần gọi `cloudflared`.
- Chế độ Service Token gắn cặp header `CF-Access-Client-Id` và `CF-Access-Client-Secret` (lấy từ `SecretStore`) vào yêu cầu nâng cấp HTTP WebSocket.
- Chế độ Interactive Browser SSO dùng giao thức CLI edge token transfer của Cloudflare Access: client gửi yêu cầu `HEAD` không chuyển hướng tới `https://<hostname>` kèm header `cf-access-metadata-request: true`, xác minh JWT trong header `cf-access-metadata` qua JWKS của Cloudflare Access (`https://<auth_domain>/cdn-cgi/access/certs`) để lấy miền xác thực Access, `aud` và cờ FedRAMP, sinh cặp khóa tạm NaCl box (X25519) từ CSPRNG của hệ điều hành (không bao giờ lưu ra đĩa), mã hóa khóa công khai 32 byte bằng `base64url`, gọi mở trình duyệt hệ thống qua trait `UrlLauncher` tới `/cdn-cgi/access/cli?edge_token_transfer=true&send_org_token=true&aud=<aud>&token=<base64url_client_pub>&redirect_url=<...>`, long-poll tới `GET https://login.cloudflareaccess.org/transfer/<base64url_client_pub>` (hoặc `https://login.fed.cloudflareaccess.org/transfer/<base64url_client_pub>` với miền FedRAMP) trong giới hạn timeout và `CancellationToken` cho tới khi HTTP 200 trả về thân bản mã hóa standard base64 (gồm 24 byte nonce đứng đầu kèm bản mã NaCl box) cùng khóa công khai 32 byte mã hóa `base64url` của dịch vụ trong header phản hồi `service-public-key`, giải mã base64 cả hai giá trị, kiểm tra độ dài khóa và nonce, giải mã cục bộ bằng NaCl box với khóa bí mật tạm và `service-public-key`, phân tích JSON envelope sau giải mã (`{"app_token": "...", "org_token": "..."}`), chọn trường `app_token` khác rỗng (bỏ qua `org_token` trong M1), xác minh chữ ký của `app_token` qua JWKS của Access cùng các claim `aud` khớp ứng dụng và `exp` còn hạn, bọc `app_token` trong `SecretString` (lưu đệm trong RAM hoặc OS Keyring dưới loại `cloudflare_jwt` kèm thời hạn) và gửi trong yêu cầu nâng cấp WebSocket `wss://<hostname>` qua `Cf-Access-Token: <jwt>` cùng `Cookie: CF_Authorization=<jwt>`.

## 4. Các mục thiết kế mở cho M2

- Kích thước khối SFTP cụ thể, giới hạn cửa sổ yêu cầu song song và giới hạn độ sâu đệ quy thư mục.
- Vòng đời cổng lắng nghe cho chuyển tiếp cổng Local (`-L`), Remote (`-R`), Dynamic SOCKS5 (`-D`) và giới hạn đồng thời khi chạy batch snippet.
