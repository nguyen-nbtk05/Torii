# Hợp đồng giám sát máy chủ không cần agent

[English](../../contracts/monitor-contract.md) · **Tiếng Việt**

Trạng thái: Đã phê duyệt cho M3.

## 1. Phạm vi

Hợp đồng này quy định cơ chế thu thập thông số máy chủ Linux và macOS qua SSH mà không cần cài agent, gồm CPU, bộ nhớ RAM, swap, dung lượng ổ đĩa, lưu lượng mạng, tải hệ thống (load average), thời gian hoạt động (uptime), tiến trình tiêu tốn tài nguyên cao nhất, tùy chọn thông số pin hệ thống và tùy chọn thông số GPU NVIDIA.

## 2. Các bất biến cốt lõi

- Giám sát không cài bất kỳ agent nào lên máy chủ mục tiêu và chạy mọi lệnh qua `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` để các shell đăng nhập không theo chuẩn POSIX (như `fish`, `csh` hay `tcsh`) và ngôn ngữ hệ thống khác tiếng Anh không làm lỗi thực thi hay hỏng bộ phân tích.
- Mỗi chu kỳ lấy mẫu gom toàn bộ các phần thông số hệ điều hành cốt lõi trong một kênh exec duy nhất ngăn cách bằng dấu phân cách trọn dòng riêng biệt, còn lệnh kiểm tra GPU (`nvidia-smi`) chạy trên kênh riêng để công cụ GPU chậm hoặc bị treo không làm tắc thông số chính.
- Khi máy chủ không có `nvidia-smi`, bộ giám sát tắt các lượt kiểm tra GPU tiếp theo trong suốt vòng đời kết nối đó; khi kết nối lại thì đặt lại bộ nhớ đệm thông tin tĩnh và mốc bộ đếm cũ.
- Tỷ lệ CPU và tốc độ mạng được tính từ độ chênh lệch bộ đếm giữa hai chu kỳ liên tiếp, không gọi `sleep` trên máy chủ. Chu kỳ đầu tiên chỉ ghi nhận mốc cơ sở và không xuất các chỉ số bằng 0 giả tạo.
- Các bộ phân tích (parser) là hàm thuần túy không giữ trạng thái nhận chuỗi văn bản thô để mọi tình huống biên của Linux, BusyBox, macOS và NVIDIA đều kiểm thử đơn vị xác định được.

## 3. Đặc tả giao thức thu thập, bộ phân tích và lấy mẫu cho M3

### Ranh giới liên crate và thu thập song song hai kênh

`crates/monitor` thực thi lệnh từ xa duy nhất thông qua `domain::traits::CommandRunner` (do `crates/ssh` triển khai trên `PooledSession::open_exec`), nhờ đó tầng giám sát không bao giờ phụ thuộc trực tiếp vào `crates/ssh` hay GPUI và không bao giờ tự đóng kết nối SSH dùng chung đang mượn.

- Mọi lệnh thu thập đều chạy dưới dạng `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` và đóng stdin ngay lập tức (EOF) để các shell đăng nhập không chuẩn POSIX (kể cả `csh`, `tcsh` và `fish`) hay ngôn ngữ hệ thống khác tiếng Anh không làm lỗi cú pháp lệnh, sai định dạng đầu ra hay gây treo kênh.
- Toàn bộ các mục thông số hệ điều hành cốt lõi nằm trong một kênh exec duy nhất, phân tách bởi dấu mốc trọn dòng chính xác `===TORII_SECTION:<name>===` (`platform`, `uptime`, `cpu`, `mem`, `loadavg`, `disks`, `mounts`, `net`, `procs-cpu`, `procs-mem`, `battery`, kèm `hostname` và `os-release` chỉ đọc một lần mỗi kết nối cho tới khi có giá trị khác rỗng). Mọi dòng nhiễu từ shell hoặc MOTD trước dấu mốc đầu tiên đều bị bỏ qua.
- Thông số pin hệ thống tùy chọn được thu thập trong mục `battery` từ `/sys/class/power_supply/*` trên Linux (chỉ lấy nguồn có `type=Battery` đang gắn và bỏ qua pin thiết bị ngoại vi có `scope=Device`) và `pmset -g batt` trên macOS. Các máy chủ không có pin hệ thống trả về danh sách `batteries` rỗng và giao diện desktop ẩn hoàn toàn thẻ Pin thay vì hiển thị số 0 giả hoặc thông báo không khả dụng.
- Thông số GPU chạy trên một tác vụ exec bất đồng bộ độc lập (không bao giờ chặn việc phát kết quả thông số hệ điều hành cốt lõi bằng lệnh `join`) dưới dạng `/usr/bin/env LC_ALL=C LANG=C /bin/sh -c '...'` gọi `nvidia-smi --query-gpu=driver_version,uuid,name,memory.total,memory.used,utilization.gpu,utilization.memory,temperature.gpu,fan.speed --format=csv,noheader,nounits`, xuất dấu hiệu `===TORII_NO_GPU===` khi máy chủ không có `nvidia-smi`. Hệ thống không mở chồng thêm lượt probe GPU mới khi lượt trước còn đang chạy; ngay khi ghi nhận `RemoteOsKind::Darwin` hoặc `===TORII_NO_GPU===`, bộ giám sát ngừng gọi probe GPU cho tới khi `reset_connection()` chạy sau lần kết nối lại; lỗi thực thi tạm thời của `nvidia-smi` được báo tường minh qua `GpuStatus::Error` thay vì biến thành số 0 gây hiểu nhầm.
- Mỗi kênh exec áp dụng giới hạn timeout mỗi vòng là `max(10s, interval * 2)` và giới hạn dung lượng thu thập tổng stdout cộng stderr ở mức `1 MiB` (`1.048.576` byte).

### Hệ điều hành đích, phạm vi chỉ đọc và dự phòng BusyBox

- M3 hỗ trợ Linux (`/proc` và các container BusyBox), macOS (`Darwin` dùng `sysctl`, `vm_stat`, `df`, `netstat` và `ps` chuẩn BSD) cùng tùy chọn GPU NVIDIA. Giám sát trong M3 chỉ đọc (read-only): danh sách tiến trình hỗ trợ chuyển đổi sắp xếp theo CPU hoặc bộ nhớ mà chưa gửi tín hiệu dừng tiến trình từ xa.
- Các máy chủ không chạy được kịch bản POSIX (như Windows OpenSSH hoặc tài khoản giới hạn `internal-sftp`) chuyển sang trạng thái `MonitorPhase::Unavailable` khi phiên SSH vẫn sống sau vòng đọc lõi rỗng; vòng lặp tự dừng để tránh thử lại vô ích và hiển thị nút Thử lại thủ công. `RemoteOsKind` dành sẵn biến thể `Windows` để có thể bổ sung probe Windows OpenSSH sau này mà không cần sửa parser POSIX hay giao diện desktop.
- Trên container tối giản dùng `ps` của BusyBox không có cột `%CPU` hay `%MEM`, các trường số còn thiếu được giữ là `None` (hiển thị `—` trên giao diện) thay vì bịa số 0, và cả hai danh sách tiến trình theo CPU cùng bộ nhớ đều sắp xếp từ đầu ra `ps` sẵn có. Bộ lọc ổ đĩa bỏ qua các hệ thống tệp ảo (`tmpfs`, `devtmpfs`, `squashfs`, `proc`, `sysfs`) và các điểm gắn `overlay` không phải gốc, nhưng vẫn giữ lại điểm gắn gốc `/` ngay cả khi chạy trên `overlay` trong container. Trên macOS, kích thước trang nhớ của `vm_stat` được phân tích động từ dòng tiêu đề `page size of <bytes> bytes` để cả máy Intel (`4096`) lẫn Apple Silicon (`16384`) đều tính đúng dung lượng RAM.

### Chu kỳ lấy mẫu, bộ đệm vòng và giãn nhịp khi lỗi

- Chu kỳ lấy mẫu mặc định là `2` giây (lưu trong `AppSettings.monitor` với các mức chọn nhanh trên giao diện `1s`, `2s`, `5s`, `10s` kèm nút Tạm dừng và Tiếp tục). Sau vòng `Baseline` đầu tiên, bộ lấy mẫu chỉ chờ `1` giây trước khi đo vòng thứ hai để tỷ lệ CPU và tốc độ mạng thực xuất hiện nhanh mà không cần gọi `sleep` trên máy chủ.
- Phép tính chênh lệch bộ đếm kẹp tỷ lệ sử dụng trong khoảng `0.0..=100.0`, xử lý an toàn trường hợp bộ đếm đặt lại hoặc tràn số bằng phép trừ bão hòa, và ưu tiên khoảng thời gian từ `/proc/uptime` của máy chủ khi có (dự phòng sang đồng hồ đơn điệu `Instant` phía máy khách trên macOS).
- `MonitorRingBuffer` lưu các mẫu hợp lệ theo dung lượng cấu hình `AppSettings.monitor.history_capacity` (mặc định `120`, ~4 phút ở chu kỳ `2` giây, tùy chỉnh trong khoảng `10..=600`) cho CPU%, RAM%, tổng tốc độ mạng RX/TX và hiệu suất từng GPU; các vòng lỗi hoặc timeout không bao giờ chèn điểm 0 giả vào biểu đồ.
- Một lượt timeout đơn lẻ trong khi liên kết SSH vẫn hoạt động sẽ chuyển sang `MonitorPhase::Checking { since_ms }` giữ nguyên số liệu hợp lệ gần nhất; lỗi tạm thời lặp lại chuyển sang `MonitorPhase::Failed` và giãn nhịp tuyến tính theo `min(30s, 5s * failures)`, đặt lại về 0 lỗi ngay khi nhận lại mẫu hợp lệ.
