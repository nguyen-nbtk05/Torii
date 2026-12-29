# Hợp đồng lưu trữ, bí mật và đồng bộ

[English](../../contracts/storage-and-secrets-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M1, M2 và M4.

## 1. Phạm vi

Hợp đồng này quy định tầng lưu trữ cục bộ (SQLite), trình quản lý khóa hệ thống (OS Keyring), kho bí mật cục bộ tùy chọn cho Linux tối giản, sao lưu cấu hình có mã hóa và tùy chọn đồng bộ mã hóa đầu cuối (E2EE) trên Windows, Linux và macOS.

## 2. Các bất biến cốt lõi

- Dữ liệu cấu trúc (máy chủ, thư mục, danh tính không kèm bí mật, snippet, quy tắc chuyển tiếp cổng, hồ sơ Remote Desktop, host key, tombstone đồng bộ và cài đặt ứng dụng/terminal) nằm trong một cơ sở dữ liệu SQLite có đánh phiên bản và nâng cấp xác định qua `PRAGMA user_version`.
- Mật khẩu, khóa bí mật (private key), passphrase và token bí mật chỉ lưu trong trình quản lý khóa hệ thống (Windows Credential Manager, Linux Secret Service, macOS Keychain) hoặc, khi người dùng chủ động bật trên Linux tối giản không có Secret Service daemon, trong kho bí mật cục bộ mã hóa bằng mật khẩu chính; Torii không bao giờ ghi bí mật thô xuống SQLite, nhật ký hay dữ liệu chẩn đoán lỗi.
- Giá trị bí mật trong bộ nhớ được bọc trong kiểu `SecretString` tự xóa trắng vùng nhớ khi giải phóng, in `[REDACTED]` ở `Debug` và `Display`, và không triển khai `serde::Serialize`.
- Khi phát hiện tệp cơ sở dữ liệu bị hỏng, tầng lưu trữ phải chuyển bản hỏng sang một bên để phục hồi và không bao giờ âm thầm xóa dữ liệu người dùng.
- Khi bật đồng bộ, bản ghi đã xóa vẫn giữ tombstone có thời hạn để các thiết bị ngoại tuyến hợp nhất mà không làm hồi sinh mục đã xóa.
- Đồng bộ mã hóa đầu cuối (E2EE) mã hóa dữ liệu và bí mật ngay phía máy khách trước khi tải lên hạ tầng người dùng tự chọn (WebDAV, kho tương thích S3 hoặc Git), tránh phụ thuộc vào một nhà cung cấp đám mây duy nhất.

## 3. Lược đồ SQLite và vòng đời dữ liệu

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
- Trong bảng `host_keys`, `host_pattern_kind = 'exact'` lưu `host` dạng rõ đã chuẩn hóa cùng `port`, còn `host_pattern_kind = 'hashed_hmac_sha1'` lưu nguyên văn chuỗi OpenSSH `|1|<base64_salt>|<base64_hmac_sha1>` trong cột `host` với `port = 0` (vì OpenSSH mã hóa cổng khác 22 ngay trong chuỗi đích `[host]:port` trước khi băm). Khi `ReplaceStored` thay đổi dấu vân tay tin cậy cho `(host, port, algorithm)`, tầng lưu trữ xóa khóa `trusted` dạng `exact` cũ cùng mọi bản ghi `trusted` dạng `hashed_hmac_sha1` khớp đích đó trong cùng transaction trước khi lưu khóa `trusted` dạng `exact` mới. Nếu định danh khóa thay thế dạng `exact` đã được tin cậy, tầng lưu trữ cập nhật bản ghi hiện có và giữ mã định danh cục bộ của bản ghi đó.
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

### Các bảng của lược đồ phiên bản 3 cho M4

Lược đồ phiên bản 3 (`PRAGMA user_version = 3`) nâng cấp một chiều các cơ sở dữ liệu phiên bản 2 hiện có trong một transaction `BEGIN IMMEDIATE` duy nhất mà không làm mất dữ liệu cũ, bổ sung ba bảng `remote_desktops`, `sync_tombstones` và `sync_state`.

```sql
CREATE TABLE remote_desktops (
    id TEXT PRIMARY KEY,
    server_id TEXT REFERENCES servers(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    protocol TEXT NOT NULL CHECK (protocol IN ('vnc', 'rdp')),
    host TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    username TEXT,
    domain TEXT,
    secret_ref TEXT,
    transport_json TEXT NOT NULL,
    options_json TEXT NOT NULL,
    tls_fingerprint_sha256 TEXT,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE sync_tombstones (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    deleted_at_ms INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    PRIMARY KEY (entity_kind, entity_id)
);

CREATE TABLE sync_state (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX idx_remote_desktops_server_id ON remote_desktops(server_id);
CREATE INDEX idx_sync_tombstones_deleted_at ON sync_tombstones(deleted_at_ms);
```

- `remote_desktops.transport_json` và `remote_desktops.options_json` chỉ chấp nhận các kiểu miền đóng (`RemoteDesktopTransport` và `RemoteDesktopOptions` gắn `#[serde(deny_unknown_fields)]`) và không bao giờ lưu thông tin xác thực thô; mật khẩu chỉ nằm sau khóa tham chiếu `secret_ref` (`SecretKind::RemoteDesktopPassword`).
- Các hàng `app_settings` hiện có tiếp tục dùng giá trị mặc định tương thích ngược cho những cài đặt M4 còn thiếu. Sau migration, SQLite từ chối mọi lần ghi vào hàng `app_settings` thiếu các trường đồng bộ và kho bí mật cục bộ của lược đồ phiên bản 3, kể cả khi tiến trình dùng lược đồ phiên bản 2 đã mở cơ sở dữ liệu từ trước.
- Khi đã cấu hình `device_id` cục bộ, các trigger SQLite ghi nhận việc xóa thực thể có theo dõi đồng bộ vào `sync_tombstones` một cách nguyên tử trong cùng transaction, kể cả khi quy tắc chuyển tiếp cổng bị xóa dây chuyền hoặc host key cũ bị thay thế. Lưu bản ghi có `updated_at_ms` mới hơn sẽ xóa tombstone cũ của cùng `(entity_kind, entity_id)`. Lưu host key đã thu hồi sẽ xóa mọi tombstone của định danh bảo mật ấy. Các tombstone cũ hơn `90` ngày (`7_776_000_000 ms`) chỉ được dọn sau khi mốc `tombstone_horizon_ms` mới đã được công bố trong siêu dữ liệu đúng kho từ xa và lưu vào `sync_state` cục bộ kèm `vault_id` của kho đó để thiết bị ngoại tuyến quá hạn phải khởi tạo lại (rebootstrap) trước khi đẩy thay đổi lên.

## 4. Lưu trữ bí mật và kho cục bộ dự phòng

### Trình quản lý khóa hệ thống và bộ đệm phiên

- `OsKeyringSecretStore` dùng crate `keyring` (`windows-native` trên Windows, Linux Secret Service qua `zbus` thuần Rust khi hỗ trợ và `apple-native` trên macOS) dưới không gian tên dịch vụ `torii` với khóa mục theo mẫu `<secret_kind>:<uuid>`. Các bí mật vượt trần kích thước bản ghi của nền tảng (như khóa bí mật PEM hoặc JWT dài trên Windows Credential Manager) được lưu ở dạng byte UTF-8 thô chia theo mảnh có mã thế hệ (tối đa `64` mảnh × `2.048` byte, tương đương tối đa `131.072` byte) để lỗi ghi đè giữa chừng không làm hỏng bí mật cũ đang hợp lệ; bí mật vượt quá `131.072` byte UTF-8 trả về `DomainError::Validation`.
- Các loại bí mật được hỗ trợ gồm `password`, `private_key_pem`, `key_passphrase`, `cloudflare_service_token_secret`, `cloudflare_jwt`, `remote_desktop_password`, `sync_passphrase` và `sync_backend_secret`.
- Trên môi trường Linux tối giản chưa chạy Secret Service daemon (như GNOME Keyring hoặc KWallet), thao tác lưu bí mật lâu dài trả về lỗi `DomainError::KeyringUnavailable` trừ khi người dùng chủ động bật kho bí mật cục bộ mã hóa. Tầng lưu trữ không bao giờ âm thầm ghi bản rõ xuống đĩa; người dùng có thể giữ bí mật tạm trong `SessionSecretCache` (chỉ nằm trong RAM và tự xóa trắng khi đóng) cho phiên hiện tại hoặc xác thực qua SSH agent hệ thống.

### Kho bí mật cục bộ dùng mật khẩu chính cho Linux tối giản

- `LocalVaultSecretStore` triển khai `domain::traits::SecretStore` như phương án dự phòng chỉ kích hoạt khi người dùng chủ động bật lúc trình quản lý khóa hệ thống không khả dụng hoặc muốn dùng kho cục bộ riêng.
- Bí mật được lưu tại `<data_dir>/vault.enc` với quyền tệp chỉ dành cho chủ sở hữu (`0o600` trên Unix) thông qua cơ chế ghi tệp tạm cùng thư mục, gọi `sync_all` rồi đổi tên nguyên tử.
- Mật khẩu chính do người dùng nhập trực tiếp và không bao giờ lưu trên đĩa; `Argon2id` dẫn xuất khóa 256-bit từ mật khẩu chính cùng muối ngẫu nhiên 16 byte, rồi niêm phong bảng bí mật JSON bằng `XChaCha20-Poly1305` (tạo mới nonce ngẫu nhiên 24 byte cho mọi lần ghi và ràng buộc nguyên văn phần đầu gói làm dữ liệu xác thực đi kèm AAD).
- Khi gọi `lock()`, giải phóng kho hoặc vượt thời gian tự khóa nhàn rỗi đã cấu hình, cả khóa dẫn xuất lẫn bảng bí mật giải mã trong RAM đều bị xóa trắng; mọi lệnh `get`, `set` hay `delete` khi kho đang khóa trả lỗi sạch `DomainError::VaultLocked`.

## 5. Định dạng sao lưu và khôi phục có mã hóa

- Torii xuất và khôi phục tệp sao lưu cấu hình theo định dạng `.torii-backup`. Mọi gói sao lưu đều yêu cầu mật khẩu khác rỗng và được mã hóa ngay phía máy khách bằng `Argon2id` (mặc định khi xuất `m_cost_kib = 65_536`, `t_cost = 3`, `p_cost = 1`, muối ngẫu nhiên 16 byte) và `XChaCha20-Poly1305` (nonce ngẫu nhiên 24 byte) bọc dữ liệu JSON UTF-8 đã nén gzip.
- Phần đầu gói chưa mã hóa (`format = "torii.backup"`, `schema_version = 1`, `created_at_ms`, `includes_secrets`, `compression = "gzip"`, `kdf`, `cipher = "xchacha20poly1305"`, `nonce_base64`) được ràng buộc nguyên văn làm dữ liệu xác thực đi kèm AAD chuẩn hóa. Vì AEAD không thể phân biệt về mặt mật mã giữa sai mật khẩu với chỉnh sửa phần đầu AAD hay bản mã, mọi lỗi xác thực thẻ Poly1305 đều trả về thống nhất `DomainError::BackupAuthenticationFailed`.
- Khi khôi phục, bộ đọc kiểm tra cú pháp phần đầu, `format` và `schema_version` được hỗ trợ, ngưỡng tham số KDF an toàn (`m_cost_kib` trong `16_384..=262_144`, `t_cost` trong `1..=16`, `p_cost` trong `1..=16`, muối 16 byte, nonce 24 byte), tính toàn vẹn gzip, trần giải nén tối đa `64 MiB` (chặn bom giải nén) và lược đồ từng thực thể giải mã trước khi thay đổi dữ liệu, trả về `DomainError::BackupFormatInvalid` cho mọi lỗi cấu trúc, tham số, giải nén hoặc lược đồ.
- Thao tác xuất nhận `BackupExportOptions { include_secrets }`. Khi `include_secrets` là `true`, tầng lưu trữ đọc các bí mật tham chiếu từ `SecretStore` và đóng an toàn (fail-closed) nếu `SecretStore` đang khóa hoặc không khả dụng thay vì âm thầm bỏ sót bí mật. Khi `include_secrets` là `false`, gói sao lưu vẫn mã hóa siêu dữ liệu bằng mật khẩu người dùng nhưng để trống phần giá trị bí mật.
- Thao tác khôi phục giải mã, giải nén và kiểm tra hợp lệ toàn bộ bản ghi trước khi thay đổi SQLite hay `SecretStore`:
  - `BackupRestoreMode::Merge`: cập nhật các bản ghi có `updated_at_ms` mới hơn trong một transaction `BEGIN IMMEDIATE` duy nhất, đồng thời giữ tính đơn điệu thu hồi `HostKeyRecord` (`Revoked` luôn thắng `Trusted` khi đối chiếu theo bộ `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)`).
  - `BackupRestoreMode::Replace`: bảo toàn mọi hàng `HostKeyRecord` cục bộ đang ở trạng thái `TrustState::Revoked` (nâng mọi hàng `Trusted` trùng khớp từ gói sao lưu lên `Revoked` để bản sao lưu cũ không bao giờ âm thầm gỡ thu hồi khóa SSH đã bị thu hồi). Để giữ SQLite và `SecretStore` cùng có thể phục hồi khi gặp sự cố, Replace trước tiên kiểm tra khả năng truy cập `SecretStore` và tạo bản sao dự phòng SQLite (`torii.db.pre-restore.<utc_timestamp>`), ghi trước toàn bộ bí mật khôi phục dưới các khóa tham chiếu `SecretKeyRef` cấp mới trong `SecretStore` mà không ghi đè các tham chiếu đang dùng (xóa sạch các tham chiếu vừa tạo nếu bất kỳ lệnh ghi nào thất bại trước khi chạm SQLite), sau đó commit transaction `BEGIN IMMEDIATE` thay thế bảng SQLite trỏ sang các tham chiếu mới (xóa tham chiếu vừa tạo nếu SQLite lỗi), và cuối cùng mới dọn tối đa các `SecretKeyRef` cũ không còn dùng.

## 6. Đồng bộ đa thiết bị mã hóa đầu cuối (E2EE)

### Mật mã hóa và cấu trúc gói kho đồng bộ

- `crates/sync` sở hữu logic mật mã E2EE thuần túy, bộ hợp nhất xác định và các trình điều khiển backend từ xa, hoàn toàn không phụ thuộc `crates/storage`, `crates/ssh` hay GPUI; `apps/desktop` điều phối việc đọc và áp dụng bản chụp giữa `crates/storage` với `crates/sync`.
- Khi khởi tạo kho đồng bộ, hệ thống ghi `vault.meta.json` chứa `vault_id` là UUID ngẫu nhiên, `salt_base64` 16 byte ngẫu nhiên, tham số `Argon2id` trong ngưỡng an toàn, mốc `tombstone_horizon_ms` (khởi tạo bằng `0` và tăng lên mỗi khi dọn tombstone hết hạn) và một mẫu kiểm chứng canary đã mã hóa. Mỗi chu kỳ đồng bộ dẫn xuất khóa chính 256-bit (`ZeroizeOnDrop`) qua `Argon2id`, dẫn xuất các khóa con tách miền qua HKDF-SHA256 và xác minh mẫu canary trước khi giải mã hay thay đổi dữ liệu cục bộ để sai mật khẩu thất bại nhanh với `DomainError::SyncCrypto`.
- Từng thực thể miền (`folder`, `identity`, `server`, `host_key`, `snippet`, `port_forward`, `remote_desktop`, `settings` và tùy chọn `secret_bundle`) được mã hóa riêng tại `objects/<entity_kind>/<entity_id>.enc` bằng `XChaCha20-Poly1305` với nonce ngẫu nhiên 24 byte mới cho mỗi lần ghi và dữ liệu xác thực đi kèm AAD ràng buộc `vault_id`, `entity_kind`, `entity_id` cùng phiên bản gói để chặn tấn công tráo thực thể hoặc phát lại xuyên kho. Riêng với `host_key`, `<entity_id>` là mã băm SHA-256 dạng thập lục phân viết thường của định danh bảo mật chuẩn `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)` theo đúng thứ tự đó. Mỗi trường có tiền tố độ dài theo byte là số nguyên không dấu 64 bit thứ tự byte lớn trước (big-endian), văn bản dùng UTF-8 và `port` là số nguyên không dấu 16 bit big-endian. Tên host dạng rõ được chuẩn hóa còn chuỗi host đã băm của OpenSSH được giữ nguyên văn.
- Các cài đặt gắn riêng từng máy (`local_shell_program`, cấu hình kho bí mật cục bộ và thiết lập đồng bộ bao gồm `device_id`, tham chiếu bí mật backend, đường dẫn thư mục đồng bộ cục bộ) và danh sách thư mục chia sẻ RDPDR `shared_folders` của hồ sơ `remote_desktop` bị loại trừ khỏi dữ liệu đồng bộ để quá trình đồng bộ giữa Windows và Linux không ghi đè đường dẫn đặc thù hay âm thầm cấp quyền chia sẻ thư mục trên thiết bị khác. Hệ thống chỉ giữ quyền chia sẻ RDPDR cục bộ khi bản sửa hồ sơ đồng bộ vẫn xác định cùng đầu kết nối theo [hợp đồng Remote Desktop](remote-desktop-contract.md).

### Giải quyết xung đột xác định và tombstone

- `merge_snapshots(local, remote, now_ms)` hợp nhất từng thực thể một cách xác định theo `(entity_kind, entity_id)` (trong đó `host_key` dùng định danh tự nhiên chuẩn hóa):
  - Giữa hai bản sửa đang tồn tại, bản có `updated_at_ms` lớn hơn thắng; nếu trùng mốc thời gian, phân định xác định theo thứ tự từ điển của `device_id`.
  - Giữa bản ghi đang tồn tại và tombstone, mốc thời gian lớn hơn thắng (`deleted_at_ms >= updated_at_ms` sẽ xóa thực thể; `updated_at_ms > deleted_at_ms` giữ bản chỉnh sửa mới hơn), ngoại trừ trường hợp thu hồi host key dưới đây.
  - **Bất biến thu hồi host key đơn điệu:** Vì bản ghi `host_key` đồng bộ và áp dụng theo bộ `(host_pattern_kind, host, port, algorithm, fingerprint_sha256)`, bản ghi `HostKeyRecord` ở trạng thái `TrustState::Revoked` luôn ghi đè `TrustState::Trusted` và tombstone cạnh tranh của cùng định danh trên mọi thiết bị bất kể UUID riêng từng máy, `updated_at_ms` hay `device_id`. Khi áp dụng kết quả hợp nhất vào SQLite, tầng lưu trữ đối chiếu trên bộ 5 trường đó và bảo toàn ràng buộc duy nhất một khóa `trusted` cho mỗi `(host_pattern_kind, host, port, algorithm)`. Nếu có nhiều dấu vân tay `trusted` cạnh tranh cho cùng đích, tầng lưu trữ giữ khóa có `last_seen_ms` lớn nhất và khi trùng thời gian, chọn `fingerprint_sha256` lớn hơn theo thứ tự từ điển. Khi hợp nhất qua đồng bộ, hệ thống ghi tombstone cho mỗi bản ghi trusted thua xung đột tại chính mốc `last_seen_ms` của bản ghi đó cùng mã thiết bị cục bộ, còn thao tác xóa hoặc thay thế cục bộ thông thường dùng thời gian thực. Nhờ vậy kết quả hợp nhất không phụ thuộc thứ tự nhận bản ghi và bản sửa mới hơn có thể xóa tombstone xung đột đã lỗi thời.
  - **Tombstone có giới hạn và kiểm soát thiết bị ngoại tuyến quá hạn:** Tombstone cũ hơn `90` ngày (`7_776_000_000 ms`) chỉ bị dọn sau khi cập nhật `tombstone_horizon_ms` mới trong `vault.meta.json`. Mỗi thiết bị lưu mốc `last_sync_at_ms` thành công gần nhất và mốc giới hạn đã xác nhận trong `sync_state` gắn với `vault_id` đã được xác thực. Kho khác bắt đầu với trạng thái tiến độ mới và không được dùng mốc giới hạn của kho trước để dọn tombstone. Nếu thiết bị quay lại với `last_sync_at_ms < vault.tombstone_horizon_ms` (chưa có mốc đồng bộ được tính là `0`), `SyncEngine` từ chối tải ngược bản ghi cũ lên và yêu cầu khởi tạo lại (rebootstrap) từ kho từ xa trước để thiết bị ngoại tuyến lâu ngày không bao giờ làm hồi sinh mục đã xóa. Mốc giới hạn từ xa thấp hơn mốc đã xác nhận cục bộ của cùng kho bị từ chối trước khi công bố dữ liệu. Thao tác nạp lại tường minh yêu cầu kho từ xa đã có siêu dữ liệu được xác thực.

### Các backend đồng bộ và tách rời tầng truyền tải

- Mọi backend đồng bộ triển khai trait an toàn đối tượng `domain::traits::SyncBackend` kèm tín hiệu hủy tường minh, khóa chạy đơn luồng (single-flight), `SyncObjectMeta.etag` và tham số điều kiện ghi `PutPrecondition` (`CreateOnly` hoặc `IfMatch(etag)`) cho `put_object`:
  - **WebDAV (`crates/sync/src/backends/webdav.rs`):** HTTP bất đồng bộ qua `reqwest` (`MKCOL`, `PROPFIND`, `GET`, `PUT` bắt buộc gắn `If-None-Match: *` cho `CreateOnly` và `If-Match` cho `IfMatch(etag)`, `DELETE`) với header xác thực gắn `set_sensitive(true)`.
  - **Kho tương thích S3 (`crates/sync/src/backends/s3.rs`):** HTTP bất đồng bộ qua `reqwest` kết hợp ký AWS Signature Version 4 thuần Rust (`hmac` + `sha2`), hỗ trợ AWS S3, MinIO, Backblaze B2 cùng các dịch vụ tương thích S3 với URL endpoint tùy chọn, vùng (region), bucket, tiền tố đường dẫn, chế độ path-style, liệt kê XML (`list-type=2`), `GET`, `PUT` có điều kiện (`If-None-Match: *` cho `CreateOnly` và `If-Match` cho `IfMatch(etag)`) và `DELETE`.
  - **Thử lại khi gặp xung đột ghi có điều kiện:** Khi WebDAV hoặc S3 trả mã HTTP `412 Precondition Failed` (ánh xạ sang `DomainError::SyncConflict`), `SyncEngine` tự tải lại đối tượng từ xa đã đổi, chạy lại `merge_snapshots` và thử ghi lại có giới hạn (`3` lượt) trước khi báo lỗi `DomainError::SyncConflict`.
  - **Git (`crates/sync/src/backends/git.rs`):** Chạy bất đồng bộ `tokio::process::Command("git")` trong thư mục cô lập `<data_dir>/sync-git/` với `GIT_TERMINAL_PROMPT=0` và không phụ thuộc C libgit2. Chỉ các tệp mã hóa `.enc` và `vault.meta.json` không chứa bí mật được commit; khi kho từ xa đi trước không thể fast-forward, backend tự fetch và chạy lại bộ hợp nhất E2EE xác định trước khi push (không bao giờ dùng `git push --force`), đồng thời không bao giờ truyền bí mật qua tham số dòng lệnh hay ghi nhật ký. Xác thực HTTPS nhận token hoặc `username:password/token` qua tiêu đề giới hạn theo origin. Mỗi lần thử đồng bộ bắt đầu lô mới qua `SyncBackend::begin_batch`, và lỗi hoặc hủy bỏ sẽ giải phóng trạng thái lô đang chờ qua `abort_batch`.
- Đồng bộ nền định kỳ mặc định tắt cho tới khi người dùng cấu hình, chia sẻ khóa đơn luồng với nút **Sync Now** thủ công và hủy sạch khi ứng dụng tắt.
