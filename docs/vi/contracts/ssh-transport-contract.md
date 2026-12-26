# Hợp đồng truyền tải SSH và SFTP

[English](../../contracts/ssh-transport-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M1 và M2.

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

## 4. Đặc tả SFTP, chuyển tiếp cổng và chạy batch snippet cho M2

### SFTP dạng pipeline, an toàn đường dẫn và chính sách symlink

`crates/ssh` triển khai `domain::traits::RemoteFileStore` trên `PooledSession::open_subsystem("sftp")` bằng `russh-sftp` để mọi tác vụ SFTP dùng chung kết nối SSH trong bể và `crates/editor` chỉ phụ thuộc vào `crates/domain`.

- Quá trình truyền tệp dạng pipeline dùng kích thước khối `64 KiB`, tối đa `32` yêu cầu khối song song cho mỗi tệp, tối đa `3` tệp truyền đồng thời trong hàng đợi và độ sâu đệ quy thư mục tối đa `64`. Mọi tác vụ truyền đều kiểm tra `CancellationToken` giữa từng khối và xóa sạch tệp tạm dở dang khi lỗi hoặc khi hủy.
- Bộ kiểm tra đường dẫn tải về từ chối tên tệp rỗng, `.`, `..`, ký tự `/` hoặc `\` nhúng bên trong, byte NUL, tên thiết bị dành riêng của Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1` đến `COM9`, `LPT1` đến `LPT9`, và dấu chấm hoặc khoảng trắng ở cuối) cùng mọi đường dẫn ghép thoát khỏi thư mục gốc đích chuẩn hóa (`CVE-2019-6111`).
- Các thao tác đệ quy kiểm tra mục bằng `lstat` và không bao giờ đi theo liên kết tượng trưng (symlink): tải xuống và tải lên đệ quy bỏ qua symlink và ghi nhận `symlinks_skipped` trong báo cáo truyền, xóa đệ quy chỉ gỡ bản thân mục symlink mà không đi vào đích, còn trình duyệt SFTP hiển thị đích symlink để người dùng chủ động điều hướng thủ công.
- Ghi tệp từ xa nguyên tử tạo tệp tạm cùng thư mục (`.torii-tmp-<uuid>`), ghi trọn dữ liệu, giữ nguyên quyền POSIX gốc qua `setstat`, hoán đổi bằng `posix-rename@openssh.com` khi thay thế đích đã tồn tại (chỉ dùng rename SFTP chuẩn khi tạo đường dẫn đích mới; nếu đích đã tồn tại mà máy chủ không hỗ trợ `posix-rename@openssh.com`, hệ thống xóa tệp tạm và trả về `DomainError::AtomicWriteUnavailable` để giao diện hỏi xác nhận ghi tại chỗ), đồng thời dọn tệp tạm khi gặp lỗi hoặc bị hủy. Ghi đè tại chỗ (`write_file_in_place`) chỉ chạy khi bên gọi bật tường minh sau xác nhận của người dùng.

### Chuyển tiếp cổng (-L, -R, -D)

- Mọi quy tắc chuyển tiếp cổng lưu trữ và đang chạy đều mặc định lắng nghe trên `127.0.0.1`; lắng nghe ngoài loopback (như `0.0.0.0` hoặc `::`) bắt buộc có xác nhận tường minh cùng cảnh báo bảo mật nổi bật trên giao diện vì cổng mở không xác thực sẽ phơi bày mạng nội bộ qua SSH ra mạng LAN.
- Chuyển tiếp cục bộ (`-L`) mở cổng TCP cục bộ và tạo một kênh `direct-tcpip` cho mỗi kết nối tới; chuyển tiếp từ xa (`-R`) đăng ký tuyến đến trên bộ phân phối `forwarded-tcpip` của `SshClientHandler`, gửi `tcpip_forward` tới máy chủ, nối kênh từ xa về đích cục bộ và gửi `cancel_tcpip_forward` khi dừng hoặc hủy; chuyển tiếp động (`-D`) chạy máy chủ SOCKS5 `CONNECT` theo RFC 1928 (`NO AUTH`) hỗ trợ địa chỉ IPv4, IPv6 và `DOMAINNAME` qua `direct-tcpip` để phân giải DNS ngay trên máy chủ SSH từ xa.
- `ForwardManager` đăng ký lắng nghe tín hiệu ngắt kết nối của phiên trong bể: khi kết nối SSH nền bị đứt, toàn bộ cổng lắng nghe và luồng đang chạy bị đóng ngay lập tức, chuyển quy tắc sang `Disconnected { reason }`, và chỉ tự khởi động lại các quy tắc bật `auto_start_on_connect` sau khi máy chủ kết nối lại.

### Chạy batch snippet đồng thời

- Mẫu lệnh snippet hỗ trợ biến thay thế `{{var}}` khớp `[A-Za-z0-9_]+` theo một lượt duy nhất; mọi biến đều phải có giá trị trước khi chạy và giá trị thay thế không bao giờ bị quét lại để tránh mở rộng lồng nhau.
- `BatchSnippetRunner` chạy lệnh đã kết xuất trên nhiều máy chủ qua `PooledSession::open_exec` với giới hạn đồng thời mặc định `8`, timeout mặc định `60` giây cho mỗi máy chủ, giới hạn thu thập stdout/stderr `1 MiB` mỗi máy chủ (bật `truncated = true` khi vượt trần) và `CancellationToken` độc lập cho từng máy chủ lẫn cả đợt chạy.
