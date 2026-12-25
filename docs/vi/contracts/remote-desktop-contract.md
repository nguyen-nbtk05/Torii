# Hợp đồng Remote Desktop

[English](../../contracts/remote-desktop-contract.md) · **Tiếng Việt**

Trạng thái: Bản nháp (các trait trình điều khiển VNC/RDP, định dạng điểm ảnh và bảng ánh xạ phím sẽ chốt trước khi triển khai M4).

## 1. Phạm vi

Hợp đồng này quy định các phiên điều khiển màn hình từ xa thuần native trên giao thức mở (VNC và RDP) tích hợp trực tiếp vào ứng dụng desktop GPUI.

## 2. Các bất biến cốt lõi

- Bộ triển khai VNC và RDP nằm sau một giao diện trình điều khiển thống nhất cung cấp các pha vòng đời (đang kết nối, xác thực, đã kết nối, lỗi, đã đóng), siêu dữ liệu màn hình/độ phân giải, cập nhật bộ đệm khung hình (framebuffer) đã giải mã, sự kiện chuột/bàn phím/cuộn và đồng bộ bảng tạm hai chiều.
- Phiên Remote Desktop có thể kết nối trực tiếp qua TCP hoặc đi qua đường hầm chuyển tiếp cổng SSH sẵn có do tầng truyền tải quản lý.
- Giải mã khung hình và I/O mạng chạy tách khỏi luồng giao diện, chuyển bộ đệm hình ảnh đã giải mã sang canvas GPUI mà không chặn thao tác người dùng.
- Các SDK điều khiển từ xa độc quyền chỉ chạy trên nền tảng Apple nằm ngoài phạm vi; tích hợp tập trung vào các chuẩn mở đa nền tảng dùng được trên Windows và Linux.

## 3. Các mục thiết kế mở

- Thương lượng định dạng điểm ảnh, cập nhật vùng thay đổi cục bộ và chiến lược nạp texture GPU trong GPUI.
- Ánh xạ mã phím phần cứng (scancode) và ký hiệu phím giữa Windows, Linux Wayland/X11 với máy chủ đích Linux/Windows/macOS.
- Phạm vi hỗ trợ chọn nhiều màn hình, tự đổi độ phân giải động và chuyển tiếp âm thanh/ổ đĩa trên RDP.
