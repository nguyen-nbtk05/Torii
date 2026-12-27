# Hợp đồng lưu trữ, bí mật và đồng bộ

[English](../../contracts/storage-and-secrets-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M1 và M2 (định dạng gói sao lưu và chi tiết đồng bộ E2EE giữ trạng thái Bản nháp tới M4).

## 1. Phạm vi

Hợp đồng này quy định tầng lưu trữ cục bộ (SQLite), trình quản lý khóa hệ thống (OS Keyring), sao lưu cấu hình và tùy chọn đồng bộ mã hóa đầu cuối (E2EE) trên Windows, Linux và macOS.

## 2. Các bất biến cốt lõi

- Dữ liệu cấu trúc (máy chủ, thư mục, danh tính không kèm bí mật, snippet, quy tắc chuyển tiếp cổng, host key và cài đặt ứng dụng/terminal) nằm trong một cơ sở dữ liệu SQLite có đánh phiên bản và nâng cấp xác định qua `PRAGMA user_version`.
- Mật khẩu, khóa bí mật (private key), passphrase và token bí mật chỉ lưu trong trình quản lý khóa hệ thống (Windows Credential Manager, Linux Secret Service, macOS Keychain); Torii không bao giờ ghi chúng ở dạng bản rõ vào SQLite, nhật ký hay dữ liệu chẩn đoán lỗi.
- Giá trị bí mật trong bộ nhớ được bọc trong kiểu `SecretString` tự xóa trắng vùng nhớ khi giải phóng, in `[REDACTED]` ở `Debug` và `Display`, và không triển khai `serde::Serialize`.
- Khi phát hiện tệp cơ sở dữ liệu bị hỏng, tầng lưu trữ phải chuyển bản hỏng sang một bên để phục hồi và không bao giờ âm thầm xóa dữ liệu người dùng.
- Khi bật đồng bộ, bản ghi đã xóa vẫn giữ tombstone có thời hạn để các thiết bị ngoại tuyến hợp nhất mà không làm hồi sinh mục đã xóa.
- Đồng bộ mã hóa đầu cuối (E2EE) mã hóa dữ liệu và bí mật ngay phía máy khách trước khi tải lên hạ tầng người dùng tự chọn (WebDAV, kho tương thích S3 hoặc Git), tránh phụ thuộc vào một nhà cung cấp đám mây duy nhất.

## 3. Lược đồ SQLite và vòng đời dữ liệu cho M1 và M2

### Cấu hình cơ sở dữ liệu và phục hồi lỗi

`crates/storage` nhúng sẵn SQLite qua `rusqlite` với cờ `bundled` để bản dựng Windows và Linux không phụ thuộc vào thư viện SQLite của hệ điều hành. Mọi truy vấn SQLite chạy trên một luồng nền riêng phía sau handle bất đồng bộ để luồng giao diện GPUI không bao giờ thực hiện I/O ổ đĩa đồng bộ.

- Mỗi kết nối khi mở đều bật `PRAGMA journal_mode = WAL;`, `PRAGMA foreign_keys = ON;` và `PRAGMA busy_timeout = 5000;`.
- Quá trình nâng cấp lược đồ chạy một chiều trong transaction theo giá trị `PRAGMA user_version`.
- Khi khởi động, tầng lưu trữ kiểm tra phần đầu tệp SQLite và chạy `PRAGMA quick_check;`. Chỉ khi tệp cơ sở dữ liệu bị hỏng (`SQLITE_CORRUPT`, `SQLITE_NOTADB`, phần đầu bị cắt cụt/sai chữ ký hoặc `PRAGMA quick_check;` trả về khác `ok`), tầng lưu trữ mới chuyển từng tệp sang đường dẫn cách ly riêng biệt (`torii.db.corrupt.<utc_timestamp>` cho tệp cơ sở dữ liệu chính cùng các tệp phụ `-wal`, `-shm` và `-journal`), khởi tạo cơ sở dữ liệu mới và trả thông báo phục hồi lên giao diện; các lỗi khóa tạm thời, phân quyền hoặc I/O phải trả lỗi trực tiếp mà không di dời tệp lành.

### Các bảng của lược đồ phiên bản 1

Lược đồ phiên bản 1 bao gồm các thực thể M1 (`folders`, `identities`, `servers`, `host_keys` và `app_settings`). Toàn bộ khóa chính là chuỗi UUID chữ thường chuẩn lưu dưới kiểu `TEXT`, và toàn bộ mốc thời gian là mili-giây Unix UTC lưu dưới kiểu `INTEGER`.

```sql
CREATE TABLE folders (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    parent_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE identities (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    username TEXT NOT NULL,
    auth_method TEXT NOT NULL,
    secret_ref TEXT,
    passphrase_ref TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE servers (
    id TEXT PRIMARY KEY,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    host TEXT NOT NULL,
    port INTEGER NOT NULL DEFAULT 22,
    username TEXT,
    identity_id TEXT REFERENCES identities(id) ON DELETE SET NULL,
    auth_method TEXT,
    secret_ref TEXT,
    passphrase_ref TEXT,
    transport_kind TEXT NOT NULL,
    transport_config_json TEXT NOT NULL,
    keepalive_interval_secs INTEGER NOT NULL DEFAULT 30,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE host_keys (
    id TEXT PRIMARY KEY,
    host_pattern_kind TEXT NOT NULL DEFAULT 'exact' CHECK (host_pattern_kind IN ('exact', 'hashed_hmac_sha1')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    algorithm TEXT NOT NULL,
    public_key_blob BLOB NOT NULL,
    fingerprint_sha256 TEXT NOT NULL,
    trust_state TEXT NOT NULL DEFAULT 'trusted' CHECK (trust_state IN ('trusted', 'revoked')),
    first_seen_ms INTEGER NOT NULL,
    last_seen_ms INTEGER NOT NULL,
    UNIQUE(host_pattern_kind, host, port, algorithm, fingerprint_sha256)
);

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_servers_folder_id ON servers(folder_id);
CREATE INDEX idx_host_keys_host_port ON host_keys(host_pattern_kind, host, port);
CREATE UNIQUE INDEX idx_host_keys_single_trusted
    ON host_keys(host_pattern_kind, host, port, algorithm)
    WHERE trust_state = 'trusted';
```

- `servers.transport_config_json` và `app_settings.value_json` là hai cột cấu hình định kiểu kín không chứa bí mật: tầng repository chỉ nhận các kiểu miền đóng (`TransportKind` chỉ chứa siêu dữ liệu công khai và khóa tham chiếu `SecretKeyRef` như `DirectTcp`, `ProxyJump { jump_server_id }` hoặc `CloudflareAccessWs { hostname, auth_mode, client_id, secret_ref, jwt_ref }`; cùng `AppSettings` và `TerminalSettings`), từ chối ghi JSON tự do và cấm các trường không khai báo hoặc chứa bí mật thô.
- JWT của Interactive SSO được cập nhật nguyên tử bằng thao tác so sánh và ghi có điều kiện trên `TransportKind` đã lưu, chỉ thay đổi khóa tham chiếu JWT và thời hạn. Thao tác `ServerRepository::save` thông thường trên hồ sơ đã tồn tại với cùng hostname Interactive SSO chuẩn hóa sẽ tự động giữ nguyên khóa tham chiếu JWT và thời hạn đang lưu để bản sửa từ UI cũ không khôi phục khóa đã xóa hoặc bỏ mồ côi token mới xoay. Thao tác so sánh và ghi bị từ chối nếu hồ sơ đã bị xóa hoặc cấu hình truyền tải đã thay đổi. Kết nối tạm thời lưu đệm JWT trong RAM, còn thao tác loại bỏ JWT đã lưu phải xóa token trước khi xóa khóa tham chiếu (với bí mật chia mảnh trong keyring, xóa toàn bộ các mảnh trước khi xóa manifest và truyền lỗi xóa mảnh lên trên) để khi OS Keyring gặp lỗi vẫn giữ đủ cả khóa tham chiếu lẫn siêu dữ liệu thế hệ mảnh cho lần thử lại.
- Trong bảng `host_keys`, `host_pattern_kind = 'exact'` lưu `host` dạng rõ đã chuẩn hóa cùng `port`, còn `host_pattern_kind = 'hashed_hmac_sha1'` lưu nguyên văn chuỗi OpenSSH `|1|<base64_salt>|<base64_hmac_sha1>` trong cột `host` với `port = 0` (vì OpenSSH mã hóa cổng khác 22 ngay trong chuỗi đích `[host]:port` trước khi băm). Khi `ReplaceStored` thay thế khóa tin cậy cho `(host, port, algorithm)`, tầng lưu trữ xóa toàn bộ các bản ghi `trusted` cũ khớp đích đó (cả bản ghi `exact` lẫn mọi bản ghi `hashed_hmac_sha1` khớp) trong cùng transaction trước khi chèn bản ghi `trusted` dạng `exact` mới.
- Tính năng nhập một chiều từ `~/.ssh/known_hosts` đọc các mục tên host rõ được hỗ trợ (`hostname`, `[hostname]:port`, danh sách host phân cách bằng dấu phẩy không chứa wildcard hay phủ định) và các mục đã băm HMAC-SHA1 của OpenSSH (`|1|<salt>|<hash>`), tính dấu vân tay SHA-256 và bảo toàn dấu `@revoked` cho cả hai dạng theo tính đơn điệu: bản ghi đã ở trạng thái `revoked` (có sẵn trong SQLite hoặc xuất hiện ở dòng trước) không bao giờ bị hạ xuống `trusted`, còn dòng `@revoked` nâng cấp mọi bản ghi `trusted` khớp sang `revoked`. Nếu bất kỳ dòng `@revoked` nào dùng mẫu host chưa hỗ trợ (bao gồm wildcard `*` hoặc `?`, mẫu phủ định `!`, định dạng băm lạ hoặc sai cú pháp), bộ nhập đóng an toàn (fail-closed) bằng cách hủy giao dịch và trả lỗi thay vì bỏ qua lệnh thu hồi. Các dòng chú thích được bỏ qua, các mục chưa hỗ trợ không phải thu hồi (như `@cert-authority`, mẫu wildcard hay phủ định) được thống kê trong báo cáo nhập, và Torii không bao giờ ghi sửa tệp `~/.ssh/known_hosts`.

### Các bảng của lược đồ phiên bản 2 cho M2

Lược đồ phiên bản 2 (`PRAGMA user_version = 2`) nâng cấp một chiều các cơ sở dữ liệu phiên bản 1 hiện có trong một transaction duy nhất mà không làm mất dữ liệu cũ, bổ sung hai bảng `snippets` và `port_forwards` chỉ lưu siêu dữ liệu định kiểu không chứa bí mật.

```sql
CREATE TABLE snippets (
    id TEXT PRIMARY KEY,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    command TEXT NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE port_forwards (
    id TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('local', 'remote', 'dynamic_socks5')),
    bind_host TEXT NOT NULL DEFAULT '127.0.0.1',
    bind_port INTEGER NOT NULL,
    target_host TEXT,
    target_port INTEGER,
    auto_start_on_connect INTEGER NOT NULL DEFAULT 0 CHECK (auto_start_on_connect IN (0, 1)),
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_snippets_folder_id ON snippets(folder_id);
CREATE INDEX idx_port_forwards_server_id ON port_forwards(server_id);
```

- `snippets.tags_json` chỉ nhận mảng JSON định kiểu `Vec<String>` và từ chối dữ liệu sai cấu trúc; định nghĩa snippet không bao giờ nhúng bí mật thô hay khóa tham chiếu bí mật.
- `port_forwards` ràng buộc đích theo từng loại `kind`: quy tắc `local` và `remote` bắt buộc có `target_host` khác rỗng cùng `target_port` hợp lệ (`1..=65535`), còn quy tắc `dynamic_socks5` lưu `NULL` cho cả `target_host` và `target_port`. Xóa một máy chủ sẽ tự động xóa theo các quy tắc chuyển tiếp cổng thuộc máy chủ đó.

## 4. Lưu trữ bí mật và chính sách dự phòng cho M1 và M2

- `OsKeyringSecretStore` dùng crate `keyring` (`windows-native` trên Windows, Linux Secret Service qua `zbus` thuần Rust khi hỗ trợ và `apple-native` trên macOS) dưới không gian tên dịch vụ `torii` với khóa mục theo mẫu `<secret_kind>:<uuid>`. Các bí mật vượt trần kích thước bản ghi của nền tảng (như khóa bí mật PEM hoặc JWT dài trên Windows Credential Manager) được lưu ở dạng byte UTF-8 thô chia theo mảnh có mã thế hệ (tối đa `64` mảnh × `2.048` byte, tương đương tối đa `131.072` byte) để lỗi ghi đè giữa chừng không làm hỏng bí mật cũ đang hợp lệ; bí mật vượt quá `131.072` byte UTF-8 trả về `DomainError::Validation`.
- Các loại bí mật trong M1 và M2 gồm `password`, `private_key_pem`, `key_passphrase`, `cloudflare_service_token_secret` và `cloudflare_jwt`.
- Trên môi trường Linux tối giản chưa chạy Secret Service daemon (như GNOME Keyring hoặc KWallet), thao tác lưu bí mật lâu dài trả về lỗi `DomainError::KeyringUnavailable`. Tầng lưu trữ không bao giờ âm thầm ghi bản rõ xuống đĩa; người dùng có thể giữ bí mật tạm trong `SessionSecretCache` (chỉ nằm trong RAM và tự xóa trắng khi đóng) cho phiên hiện tại hoặc xác thực qua SSH agent hệ thống.

## 5. Các mục thiết kế mở cho M4

- Định dạng mã hóa gói sao lưu và tùy chọn kho bí mật cục bộ dùng mật khẩu chính cho môi trường Linux tối giản (M4).
- Chính sách giải quyết xung đột, thời hạn giữ tombstone và cấu trúc gói mã hóa phía máy khách cho đồng bộ E2EE đa thiết bị (M4).
