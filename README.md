# CNC / AMR — Plan-Based Hybrid Scheduling

Factory Simulator để nghiên cứu điều phối CNC/AMR. Rust giữ một State Owner và một main loop; scheduler read-only đề xuất plan; Execution revalidate, commit và cập nhật theo feedback. Frontend React/TypeScript/SVG đọc snapshot.

## Thuật toán hiện tại

Matching → singleton mọi descriptor + ghép Top-K ban đầu **12**, tối đa **3 CNC / 2 lượt LA**, phân bổ lượng xác định theo thứ tự ghé → Full Batch + DP toàn plan → lợi ích/thời gian AMR + Bounded Bypass → chọn cặp AMR–Plan → reservation nguyên tử → execution/feedback → tính lại.

- Một bộ sinh plan dùng cho AMR trống, nạp một phần và payload ngẫu nhiên đã xác nhận.
- Điểm chính `Σw / T`; `w = share × số phôi phục vụ / cỡ batch`. Share dựa trên batch/cycle danh nghĩa theo Model–OP, không cộng trùng recipe trên cùng CNC.
- Plan đơn và ghép cạnh tranh trực tiếp bằng Score; đã bỏ so sánh lịch đi riêng đệ quy. Auto không đòi đầy xe hoặc quay về LA ngầm.
- Bypass tăng khi transport khác commit thành công và nhu cầu có plan hợp lệ trong tập đã sinh. Bắt buộc phục vụ khi `bypass_count >= 2 × N`; N đếm nhu cầu, không đếm recipe/plan. Khóa continuation ổn định qua partial; không khẳng định giới hạn chờ tuyệt đối khi N thay đổi.
- StartCycle và ChangeProgram được xét trước vận chuyển, không giữ AMR và không tăng bypass.
- Trả phôi dư là fallback riêng từng AMR; xe khác còn việc không làm mất fallback này.
- Không giữ pipeline Priority/Greedy/chọn seed rồi Multi-Destination cũ. Top-K = 12 chưa được chứng minh tối ưu; không bảo đảm tìm đủ mọi plan khả thi.

## Auto và Manual Loading

Chọn **Manual** ở hàng cấu hình thứ hai rồi bấm **Bắt đầu** để mô phỏng chạy liên tục. Khi xe rảnh tại LA, kéo từng phôi ngẫu nhiên vào slot xe hoặc click phôi rồi click slot viền xanh. Có thể kéo phôi từ xe về vùng LA hoặc click phôi rồi click LA/slot nguồn để trả. Không có nút mở phiên hay xác nhận nạp.

Mỗi thao tác được backend xác nhận và vị trí hiển thị lấy từ Snapshot. Khi xét LOAD từ LA, xe chờ đủ sức chứa; nếu không còn phôi có thể nạp tại LA sau khi đã nạp phần còn lại, Scheduler xét payload thiếu tải. UNLOAD từ CNC được xét tự động cho AMR rảnh/khỏe kể cả 0/9; payload đã nạp tay vẫn được tính vào sức chứa và giữ đúng reservation. Không ưu tiên UNLOAD tuyệt đối. Không tự lấy thêm phôi LA trong Manual. Scheduler tự chọn CNC, lượng giao, thứ tự, trả dư và LA quay về; thời gian quay về nằm trong Plan/Score. Full batch, DP và reservation vẫn là điều kiện cứng. Batch lớn hơn xe được nạp tiếp bằng tay ở chuyến sau.

**Auto** là mặc định và tự lấy/giao phôi như trước. Đổi chế độ khi không có chuyến vận chuyển đang hoạt động; Reset trở về Auto. Pause giữ phôi đã nạp và không dispatch đến khi Resume/Step. Đã bỏ preview và thao tác chọn CNC đích bằng tay.

API contract 7 trả HTTP 202 khi command vào hàng đợi; kết quả xử lý nằm trong Snapshot của đúng `request_id`. Configuration vẫn là schema 3. Snapshot xuất ownership hiện tại riêng với membership lịch sử: phôi UNLOAD Placed về LA và có kết quả OP OK được nhả riêng để tham gia OP tiếp theo, dù batch cũ còn Unloading. Timeout HTTP giữ 5.000 ms; frontend không tự gửi lại command và khóa thao tác tiếp theo đến khi có kết quả hoặc run/server đổi. Owner giữ 256 biên nhận, Snapshot hiển thị 32; GET /api/commands/{request_id} tra ledger chỉ đọc. Run/server đổi mà chưa có receipt không được coi là thành công.

Mỗi batch vẫn cùng Lot/Model/OP và đủ cavity theo recipe. AMR được chứa nhiều Model/OP theo `allow_mixed_payload`, mặc định bật và ghi rõ là giả định simulator. Chưa cho phép LOAD CNC và UNLOAD CNC trong cùng plan hoặc chuyển phôi trực tiếp CNC→CNC.

## Cấu hình và dữ liệu

`config/default.json` dùng schema 3: 24 phôi PART, OP1→OP2; 4 CNC cavity 6–4–6–4; một AMR 9 slot; một LA 30 slot; cycle danh nghĩa 60 giây. Phân công OP giữ nguyên: CNC-1/3/4 chạy OP1, CNC-2 chạy OP2.

Parser và API Reset chuyển schema 1/2 sang 3; `max_business_wait_ms` cũ được loại trong migration, không còn điều khiển ranking. `cargo_place_ms` tại LA mặc định 1.000 ms/phôi cho trả phôi rời; timing mỗi bước được làm tròn theo tick như simulator.

Editor sửa cấu hình hiện có rồi Áp dụng và Reset. Nhập thêm phôi hỗ trợ chọn Model và OP tiếp theo; không thay baseline Reset. Có thể khai báo nhiều Model/LA trong JSON; editor không bổ sung màn hình tạo mới các thực thể này. Không có feeder liên tục hoặc nghiệp vụ MES/WO/Lot mới.

## Mục tiêu kiểm chứng

Top-K = 12 là giá trị khởi đầu. Mục tiêu p95 toàn scheduling pass release: 4 CNC/1 AMR <10 ms; 4/3 <20 ms; 10/3 <50 ms; 20/5 <100 ms. Chất lượng ca nhỏ: makespan tăng và throughput giảm không quá 5% so revision cũ trên cùng kịch bản chạy được. Chưa xác nhận đạt các ngưỡng này. Full report giữ mẫu thời gian evaluate/pass; web hiển thị số tổng hợp và timing command/Snapshot.

## Chạy và kiểm chứng

**Chưa chạy build, cargo check/test, npm build/typecheck, server, simulation hoặc cài dependency trong lượt triển khai này.** Test đã được viết để người dùng tự chạy. Chưa xác nhận biên dịch, runtime, hiệu năng 20 CNC/5 AMR, makespan hoặc throughput.

Các lệnh khởi động dưới đây chỉ là hướng dẫn cho người dùng:

```powershell
cargo run -p scheduler-app --bin scheduler-web
```

Trong terminal frontend, khi dependency đã có:

```powershell
cd frontend
npm run dev
```

Frontend `http://127.0.0.1:5173`, backend `127.0.0.1:3000`. CLI giữ cú pháp `CONFIG.json MODE COUNT OUTPUT.json`, MODE là ticks/until/step.

Chi tiết: [thuật toán](docs/scheduler.md), [contract](docs/contracts.md), [main loop và kịch bản kiểm chứng](docs/simulation.md).
