# Hợp đồng giám sát máy chủ không cần agent

[English](../../contracts/monitor-contract.md) · **Tiếng Việt**

Trạng thái: Bản nháp (cú pháp lệnh thu thập chi tiết, kiểu dữ liệu parser và chu kỳ lấy mẫu sẽ chốt trước khi triển khai M3).

## 1. Phạm vi

Hợp đồng này quy định cơ chế thu thập thông số máy chủ Linux và macOS qua SSH mà không cần cài agent, gồm CPU, bộ nhớ RAM, swap, dung lượng ổ đĩa, lưu lượng mạng, tải hệ thống (load average), thời gian hoạt động (uptime), tiến trình tiêu tốn tài nguyên cao nhất và tùy chọn thông số GPU NVIDIA.

## 2. Các bất biến cốt lõi

- Giám sát không cài bất kỳ agent nào lên máy chủ mục tiêu và chạy mọi lệnh với `LC_ALL=C` cùng `LANG=C` qua `/usr/bin/env /bin/sh -c '...'` để các shell đăng nhập không theo chuẩn POSIX (như `fish` hay `csh`) và ngôn ngữ hệ thống khác tiếng Anh không làm hỏng bộ phân tích.
- Mỗi chu kỳ lấy mẫu gom toàn bộ các phần thông số hệ điều hành cốt lõi trong một kênh exec duy nhất ngăn cách bằng dấu phân cách trọn dòng riêng biệt, còn lệnh kiểm tra GPU (`nvidia-smi`) chạy trên kênh riêng để công cụ GPU chậm hoặc bị treo không làm tắc thông số chính.
- Khi máy chủ không có `nvidia-smi`, bộ giám sát tắt các lượt kiểm tra GPU tiếp theo trong suốt vòng đời kết nối đó; khi kết nối lại thì đặt lại bộ nhớ đệm thông tin tĩnh và mốc bộ đếm cũ.
- Tỷ lệ CPU và tốc độ mạng được tính từ độ chênh lệch bộ đếm giữa hai chu kỳ liên tiếp, không gọi `sleep` trên máy chủ. Chu kỳ đầu tiên chỉ ghi nhận mốc cơ sở và không xuất các chỉ số bằng 0 giả tạo.
- Các bộ phân tích (parser) là hàm thuần túy không giữ trạng thái nhận chuỗi văn bản thô để mọi tình huống biên của Linux, BusyBox, macOS và NVIDIA đều kiểm thử đơn vị xác định được.

## 3. Các mục thiết kế mở

- Cú pháp dấu phân cách mục cụ thể, giới hạn timeout cho từng kênh lệnh và chiến lược giãn nhịp khi gặp lỗi SSH tạm thời.
- Dung lượng bộ đệm vòng lưu lịch sử cho biểu đồ GPUI và khả năng hỗ trợ thêm máy chủ Windows SSH.
- Quy tắc phân tích dự phòng danh sách tiến trình trên các container tối giản dùng `ps` của BusyBox.
