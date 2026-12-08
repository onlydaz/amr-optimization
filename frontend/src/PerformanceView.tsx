import type { Metrics, Snapshot } from './types';
import { number, Status, time } from './ui';

const percent = (value: number | null) => value == null ? '—' : `${(value * 100).toFixed(1)}%`;

export default function PerformanceView({ snapshot }: { snapshot: Snapshot }) {
  const r = snapshot.report, m = r.metrics;
  return <div className="performance-page">
    <h2>Thống kê hiệu suất</h2>
    <p>Hybrid Scheduling · phiên {r.run_id} · thời gian {time(m.elapsed_ms)} · <Status value={r.status}/></p>
    <div className="performance-summary">
      <div>Sản lượng<strong>{number(m.completed_pieces)} / {number(m.inventory)}</strong></div>
      <div>Tỷ lệ hoàn thành<strong>{percent(m.completion_ratio)}</strong></div>
      <div>Throughput<strong>{number(m.throughput_per_hour)} phôi/giờ</strong></div>
      <div>Makespan<strong>{time(m.makespan_ms)}</strong></div>
      <div>Plan transport hoàn tất / đã gửi<strong>{m.completed_trips} / {m.dispatched_trips}</strong></div>
      <div>Phôi hữu ích giao LOAD / UNLOAD<strong>{number(m.useful_load_deliveries)} / {number(m.useful_unload_deliveries)}</strong></div>
      <div>Phôi hữu ích / plan hoàn tất<strong>{number(m.useful_deliveries_per_completed_trip)}</strong></div>
      <div>Lượt vận chuyển hữu ích hoàn tất<strong>{number(m.completed_transport_rounds)}</strong></div>
      <div>Phôi hữu ích / lượt hoàn tất<strong>{number(m.useful_deliveries_per_completed_round)}</strong></div>
      <div>Sử dụng slot hữu ích đỉnh<strong>{percent(m.peak_useful_load_utilization)}</strong></div>
      <div>Phôi dư trả LA<strong>{number(m.loose_returns)}</strong></div>
      <div>Cargo rời onboard<strong>{Object.entries(m.loose_cargo_onboard ?? {}).map(([id, count]) => `${id}: ${count}`).join(' · ')}</strong></div>
      <div>Đổi program<strong>{m.program_changes}</strong></div>
      <div>Chờ trung bình / lâu nhất<strong>{time(m.mean_serviced_wait_ms)} / {time(m.max_observed_wait_ms)}</strong></div>
      <div>Phôi còn lại<strong>{m.remaining_pieces}</strong></div>
      <div>Bypass đang chờ lớn nhất<strong>{m.max_pending_bypass}</strong></div>
    </div>
    <p className="small-note">Một plan có thể có nhiều lượt hữu ích. Phôi/lượt dùng tổng U / tổng D của các plan hoàn tất; cleanup không tăng D. Slot hữu ích đỉnh dùng tổng tải đỉnh / tổng capacity của các plan hoàn tất, gồm cleanup; đây là phép đo riêng, không phải U/D hay trung bình theo thời gian. LOAD/UNLOAD và trả dư chỉ đếm placement xác nhận, kể cả task chưa hoàn tất.</p>
    <p className="small-note">Số liệu của phiên hiện tại. Reset bắt đầu phiên thống kê mới; makespan chỉ có khi toàn bộ phôi đã hoàn tất. Phôi nhập thêm được ghi nhận trong cùng phiên.</p>
    <section className="performance-section"><h3>Thời gian tính toán thực</h3>
      <div className="table-scroll"><table><thead><tr><th>Phạm vi</th><th>Số lần</th><th>Trung bình</th><th>Lớn nhất</th></tr></thead><tbody>
        {([['Evaluate', m.scheduler_evaluate], ['Scheduling pass', m.scheduling_pass]] as const).map(([name, value]) =>
          <tr key={name}><td>{name}</td><td>{number(value.count)}</td><td>{number(value.count ? value.total_us / value.count / 1000 : null)} ms</td><td>{number(value.max_us / 1000)} ms</td></tr>)}
      </tbody></table></div>
      <p className="small-note">Snapshot build: {number(snapshot.snapshot_build_us / 1000)} ms. Serialization xem header x-snapshot-serialization-us. p95 cần tính từ các mẫu đầy đủ của lần kiểm chứng; cửa sổ trace không đại diện toàn phiên. Top-K = 12 là giới hạn ban đầu, chưa được chứng minh tối ưu.</p>
      {snapshot.command_receipts.at(-1) && <p className="small-note">Lệnh gần nhất: queue {number(snapshot.command_receipts.at(-1)!.queue_us / 1000)} ms · execution {number(snapshot.command_receipts.at(-1)!.execution_us / 1000)} ms; chưa bao gồm xuất Snapshot và polling.</p>}
    </section>
    <DeviceMetrics title="CNC" values={m.cnc}/>
    <DeviceMetrics title="AMR" values={m.amr}/>
    <section className="performance-section"><h3>Phôi theo Lot / OP</h3>
      <div className="table-scroll"><table><thead><tr><th>Lot</th><th>OP</th><th>Sẵn sàng</th><th>WIP</th><th>Bị chặn</th><th>Chờ OP trước</th><th>Dư tối thiểu theo cỡ batch</th></tr></thead>
        <tbody>{m.remaining_by_operation.map(row => <tr key={`${row.lot_id}-${row.operation_id}`}><td>{row.lot_id}</td><td>{row.operation_id}</td><td>{row.ready_pieces}</td><td>{row.wip_pieces}</td><td>{row.blocked_pieces}</td><td>{row.upstream_pieces}</td><td>{row.minimum_remainder}</td></tr>)}</tbody></table></div>
      <p className="small-note">Phần dư cộng từ DP của từng nhóm phôi có cùng khả năng phục vụ nguồn, chưa phải phần dư tối ưu khi ghép chéo các nhóm. Không bảo đảm thiết bị và fixture đang sẵn sàng. Xem Decision Trace để biết nguyên nhân chặn thực tế.</p>
    </section>
  </div>;
}

function DeviceMetrics({ title, values }: { title: string; values: Metrics['cnc'] }) {
  return <section className="performance-section"><h3>{title}</h3><div className="table-scroll"><table>
    <thead><tr><th>Thiết bị</th><th>Utilization</th><th>Thời gian bận</th><th>Đổi program</th><th>Unknown</th></tr></thead>
    <tbody>{Object.entries(values).map(([id, metric]) => <tr key={id}><td>{id}</td><td>{percent(metric.utilization)}</td><td>{time(metric.busy_ms)}</td><td>{time(metric.setup_ms)}</td><td>{time(metric.unknown_ms)}</td></tr>)}</tbody>
  </table></div></section>;
}
