# Hợp đồng lưu trữ, bí mật và đồng bộ

[English](../../contracts/storage-and-secrets-contract.md) · **Tiếng Việt**

Trạng thái: Bản nháp (lược đồ SQLite chi tiết và quy tắc migration sẽ chốt trước khi triển khai M1; định dạng đồng bộ chốt trước M4).

## 1. Phạm vi

Hợp đồng này quy định tầng lưu trữ cục bộ (SQLite), trình quản lý khóa hệ thống (OS Keyring), sao lưu cấu hình và tùy chọn đồng bộ mã hóa đầu cuối (E2EE) trên Windows, Linux và macOS.

## 2. Các bất biến cốt lõi

- Dữ liệu cấu trúc (máy chủ, thư mục, danh tính không kèm bí mật, snippet, quy tắc chuyển tiếp cổng, host key và cài đặt ứng dụng/terminal) nằm trong một cơ sở dữ liệu SQLite có đánh phiên bản và nâng cấp xác định qua `PRAGMA user_version`.
- Mật khẩu, khóa bí mật (private key), passphrase và token bí mật chỉ lưu trong trình quản lý khóa hệ thống (Windows Credential Manager, Linux Secret Service, macOS Keychain); Torii không bao giờ ghi chúng ở dạng bản rõ vào SQLite, nhật ký hay dữ liệu chẩn đoán lỗi.
- Khi phát hiện tệp cơ sở dữ liệu bị hỏng, tầng lưu trữ phải chuyển bản hỏng sang một bên để phục hồi và không bao giờ âm thầm xóa dữ liệu người dùng.
- Khi bật đồng bộ, bản ghi đã xóa vẫn giữ tombstone có thời hạn để các thiết bị ngoại tuyến hợp nhất mà không làm hồi sinh mục đã xóa.
- Đồng bộ mã hóa đầu cuối (E2EE) mã hóa dữ liệu và bí mật ngay phía máy khách trước khi tải lên hạ tầng người dùng tự chọn (WebDAV, kho tương thích S3 hoặc Git), tránh phụ thuộc vào một nhà cung cấp đám mây duy nhất.

## 3. Các mục thiết kế mở

- Lược đồ bảng SQLite chi tiết, kiểu khóa chính (`UUID`) và chiến lược đánh chỉ mục.
- Hành vi dự phòng cho trình quản lý khóa trên môi trường Linux tối giản không chạy sẵn Secret Service daemon.
- Định dạng mã hóa gói sao lưu và chính sách giải quyết xung đột khi nhiều thiết bị sửa đồng thời.
