# Hướng dẫn đóng góp cho Torii

[English](CONTRIBUTING.md) · **Tiếng Việt**

Mọi báo lỗi, cập nhật tài liệu và pull request đều được hoan nghênh. Hãy đọc trước [kiến trúc hệ thống](docs/vi/architecture.md), [lộ trình phát triển](docs/vi/roadmap.md) và [quy tắc kho mã nguồn](AGENTS.md) trước khi thực hiện thay đổi mang tính cấu trúc.

## 1. Yêu cầu môi trường và cài đặt cục bộ

Cần cài đặt Git và bộ công cụ Rust hỗ trợ Edition 2024 cùng hai thành phần `rustfmt` và `clippy`.

Clone kho mã nguồn và kiểm tra trạng thái nền ban đầu trên máy cục bộ:

```bash
git clone https://github.com/nguyen-nbtk05/Torii.git
cd Torii
cargo xtask quality
cargo test --workspace --all-targets
```

## 2. Quy ước nhánh và pull request

Mọi pull request đều nhắm vào nhánh `main`, mỗi nhánh tập trung vào một phạm vi thay đổi mạch lạc.

- Đặt tên nhánh theo tiền tố nghiệp vụ: `feat/<feature>`, `fix/<bug>`, `refactor/<scope>`, `test/<scope>` hoặc `docs/<scope>`.
- Tách riêng các thay đổi hợp đồng dùng chung (`docs/contracts/`, `docs/vi/contracts/`, `crates/domain/` và `xtask/policy.toml`) thành pull request độc lập thay vì gộp chung vào nhánh tính năng không liên quan.
- Rebase lên nhánh `main` mới nhất trước khi mở hoặc cập nhật pull request, và xóa nhánh tính năng sau khi đã merge.

## 3. Quy chuẩn mã nguồn và bảo mật

- Giữ đúng chiều phụ thuộc đi xuống (`apps/desktop` tới `crates/*` tới `crates/domain`). Các crate ngang hàng trong `crates/` không được phụ thuộc trực tiếp vào nhau; mọi tương tác liên crate phải nối qua trait trong `crates/domain`.
- Trả về lỗi có kiểu `Result<T, E>` kèm ngữ cảnh rõ ràng. Tránh dùng `.unwrap()` và `.expect()` ngoài bài kiểm thử hoặc bất biến đã chứng minh tĩnh, và không âm thầm bỏ qua lỗi I/O.
- Không bao giờ ghi nhật ký, in ra màn hình, tuần tự hóa hay commit mật khẩu thô, khóa bí mật, passphrase hay token Cloudflare Access. Bí mật chỉ lưu qua trình quản lý khóa hệ thống (OS Keyring) hoặc gói đồng bộ đã mã hóa.
- Giữ kiểm thử đơn vị chạy xác định bằng dữ liệu giả trong bộ nhớ, máy chủ giả lập loopback hoặc Docker lab cục bộ có kiểm soát trong `tests/docker/`. Kiểm thử không bao giờ được kết nối ra máy chủ Internet bên ngoài.
- Đặt tên module, crate và định danh theo vai trò kiến trúc. Không gắn tiền tố thương hiệu hay tên sản phẩm trước thư mục, tệp mã nguồn hoặc crate nội bộ, và không dùng mã phiên bản tạm hay hậu tố số đếm tùy ý.

## 4. Tài liệu và đồng bộ song ngữ

- Giữ các cặp tài liệu tiếng Anh và tiếng Việt đồng bộ về nội dung, phạm vi và cấu trúc cấp tiêu đề.
- Viết mỗi đoạn văn xuôi Markdown trên một dòng vật lý liên tục ngăn cách bằng dòng trống, đồng thời giữ định dạng nhiều dòng tiêu chuẩn cho tiêu đề, danh sách, bảng, trích dẫn và khối mã.
- Tuân theo [hướng dẫn biên tập tài liệu](skills/documentation-editorial/SKILL.md) khi chỉnh sửa tài liệu duy trì.

## 5. Bộ kiểm tra bắt buộc trước khi gửi

Chạy đủ bốn lệnh sau từ thư mục gốc và xác nhận mã thoát đều bằng `0` trước khi push:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace --all-targets
```

Pull request cần vượt qua đủ bốn job GitHub Actions (`Code Quality`, `Linux Tests`, `Windows Tests` và `PR checks`) trước khi merge.

## 6. Báo lỗi và lỗ hổng bảo mật

Mở GitHub Issue khi báo lỗi hoặc đề xuất tính năng, kèm thông tin hệ điều hành, các bước tái hiện và nhật ký liên quan đã xóa sạch mọi dữ liệu nhạy cảm.

Không công khai lỗ hổng bảo mật (như rò rỉ bí mật xác thực, vượt qua bước kiểm tra host key hay lỗ hổng thoát thư mục SFTP) trên issue công khai. Hãy báo cáo riêng tư thông qua GitHub Security Advisories của kho mã nguồn.
