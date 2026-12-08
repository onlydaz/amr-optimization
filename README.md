# CNC / AMR Optimization Simulator

Ứng dụng mô phỏng nhà máy CNC/AMR nhằm nghiên cứu và đánh giá thuật toán tối ưu lập lịch sản xuất, vận chuyển phôi và sử dụng tài nguyên.

## 1. Công nghệ

- **Backend:** Rust, Tokio, Axum.
- **Frontend:** React, TypeScript, Vite, SVG.

## 2. Thuật toán

**Plan-Based Hybrid Scheduling**

| Kỹ thuật | Mục đích |
|---|---|
| Rule-Based & Matching | Ghép phôi với CNC phù hợp |
| Full Batch & Dynamic Programming | Gom batch, hạn chế phôi dư |
| Top-K & Bounded Enumeration | Giới hạn không gian tìm kiếm |
| Flexible Batch Membership | Xử lý phôi nạp ngẫu nhiên |
| Useful Load Readiness | Xuất phát theo nhu cầu thực tế |
| Conditional Cargo Retention | Tối ưu giữ hoặc trả phôi |
| Bounded Bypass | Hạn chế nhu cầu chờ quá lâu |
| Weighted Score (W/T) & U/D | Tối ưu hiệu quả vận chuyển |
| Reservation | Tránh tranh chấp tài nguyên |

Luồng xử lý: Input → Matching → Plan Generation → Filtering → Ranking → Reservation → Execution → Feedback.

## 3. Chức năng

- Mô phỏng CNC, AMR và Loading Area theo thời gian thực.
- Hỗ trợ Auto và Manual Loading dùng chung thuật toán.
- Cấu hình số lượng thiết bị, cavity, OP, Program và thời gian xử lý.
- Theo dõi Decision Trace, makespan, throughput và utilization.

## 4. Cấu hình mặc định

| Thông số | Giá trị |
|---|---|
| CNC | 4 máy |
| AMR | 1 xe, 9 slot |
| Loading Area | 30 slot |
| Phôi | 24 |
| Công đoạn | OP1 → OP2 |
| Cycle time | 60 giây |

## 5. Khởi động

Yêu cầu: Rust, Cargo và Node.js.

**Backend**

```bash
cargo run --release -p scheduler-app --bin scheduler-web
```

**Frontend**

```bash
cd frontend
npm install
npm run dev
```

Truy cập: http://127.0.0.1:5173

Backend API: http://127.0.0.1:3000

## 6. Tài liệu

- [Thuật toán](docs/scheduler.md)
- [Mô phỏng](docs/simulation.md)
- [Data & API Contract](docs/contracts.md)

Dự án phục vụ nghiên cứu và mô phỏng thuật toán, chưa tích hợp thiết bị CNC/AMR thực tế.