import type { ReactNode } from 'react';
import type { Batch, Explanation, Piece, Position, Snapshot, Task } from './types';

const labels: Record<string, string> = {
  waiting_for_manual_loading: 'Chờ nạp phôi thủ công',
  manual_loading: 'Chờ nạp tay',
  search_limited: 'Chờ xử lý · tìm kiếm có giới hạn',
  setting_up: 'Đang đổi program', awaiting_setup: 'Chờ đổi program', change_program: 'Đổi program',
  unbatchable_remainder: 'Phần dư không ghép được', waiting_upstream: 'Chờ OP trước', setup_required: 'Cần đổi program',
  ready: 'Sẵn sàng', running: 'Đang chạy', loading: 'Đang nạp', unloading: 'Đang dỡ',
  completed: 'Hoàn tất', closed: 'Đã đóng', cancelled: 'Đã hủy', stopped: 'Đã dừng',
  ready_to_start: 'Chờ khởi động', paused: 'Tạm dừng', complete: 'Hoàn thành', empty: 'Không có phôi',
  blocked: 'Cần xử lý', waiting_for_devices: 'Đang thực hiện', waiting_for_input: 'Chờ phôi mới',
  dispatchable: 'Có thể thực hiện', business_ready: 'Chờ xe', unknown: 'Chưa xác định',
  prepared: 'Đã chuẩn bị', sent: 'Đã gửi', accepted: 'Đã nhận', failed: 'Thất bại',
  pending: 'Chờ kết quả', ok: 'OK', ng: 'NG', hold: 'Hold', rework: 'Rework', scrap: 'Scrap',
  at_source: 'Tại nguồn', picked: 'Đã lấy', placed: 'Đã đặt', load: 'Nạp', unload: 'Dỡ',
  transport: 'Vận chuyển', start_cycle: 'Khởi động CNC', idle: 'Rảnh', selection: 'Scheduler lựa chọn', observation: 'Quan sát State',
  manual: 'Người dùng lựa chọn', exited: 'Đã xuất', busy: 'Đang bận', approaching: 'Đến nguồn',
  picking: 'Lấy phôi', travelling: 'Đang vận chuyển', placing: 'Đặt phôi',
  awaiting_acceptance: 'Chờ nhận lệnh',
  candidate_created: 'Vì sao tạo candidate', matching_recipe: 'Điều kiện ghép phù hợp',
  piece_selected: 'Phôi được chọn', piece_not_selected: 'Phôi không được chọn',
  selected: 'Vì sao được chọn', lower_rank: 'Vì sao xếp sau', ranking_factors: 'Các yếu tố xếp hạng',
  aging_applied: 'Thời gian chờ', waiting_clock_paused: 'Aging tạm dừng',
  insufficient_batch_quantity: 'Không đủ Full Batch', configuration_mismatch: 'Setup không phù hợp',
  cnc_unavailable: 'CNC chưa khả dụng', batch_occupied: 'CNC đang giữ Batch',
  source_unavailable: 'Nguồn chưa sẵn sàng', destination_unavailable: 'Đích chưa sẵn sàng',
  no_compatible_amr: 'Không có AMR phù hợp', waiting_for_amr: 'Chờ AMR',
  physical_state_unknown: 'Cần xác nhận trạng thái vật lý', quality_blocked: 'Chất lượng chưa cho phép',
  workpiece_reserved: 'Phôi đang được giữ', operation_unsupported: 'OP chưa được hỗ trợ',
  no_transport_route: 'Thiếu tuyến vận chuyển', task_in_progress: 'Task đang thực hiện',
  batch_running: 'Batch đang gia công', awaiting_cycle_start: 'Chờ StartCycle',
  execution_validation_rejected: 'Execution từ chối', revalidation_rejected: 'Revalidate từ chối',
  capacity_exceeded: 'Vượt sức chứa', duration_overflow: 'Thời gian vượt giới hạn',
  production_complete: 'Đã hoàn thành inventory', awaiting_feedback: 'Chờ feedback',
  production_blocked: 'Chưa có nhiệm vụ khả thi', no_work: 'Không có phôi',
};
export const label = (value: string) => labels[value] ?? value.replaceAll('_', ' ');
export const number = (value: number | null | undefined) => value == null ? '—' : value.toLocaleString('vi-VN', { maximumFractionDigits: 1 });
export const time = (value: number | null | undefined) => value == null ? '—' : `${number(value / 1000)} s`;
export function clockTime(value: number | null | undefined, roundUp = false) {
  if (value == null) return '—';
  const seconds = (roundUp ? Math.ceil : Math.floor)(Math.max(0, value) / 1000);
  return `${Math.floor(seconds / 60).toString().padStart(2, '0')}:${(seconds % 60).toString().padStart(2, '0')}`;
}
export const activeTask = (status: string) => !['completed', 'failed'].includes(status);
export const activeBatch = (phase: string) => !['closed', 'cancelled'].includes(phase);
/** Backend ownership is authoritative; membership can also include released history. */
export function currentBatch(state: Snapshot['report']['state'], pieceId: string): [string, Batch] | undefined {
  const id = state.current_owners[pieceId];
  return id == null ? undefined : [id, state.batches[id]];
}
export function ownedMembers(state: Snapshot['report']['state'], batchId: string) {
  return state.batches[batchId].members.filter(m => state.current_owners[m.workpiece_id] === batchId);
}
export const taskBatchIds = (task: Task) => task.kind.movements
  ? [...new Set(task.kind.movements.map(m => m.batch_id).filter((id): id is string => id != null))] : task.batch_id ? [task.batch_id] : [];
export const taskAction = (task: Task) => task.kind.kind === 'transport' && task.kind.movements?.length === 0 && task.kind.return_to
  ? 'Về Loading Area' : task.kind.movements?.length && task.kind.movements.every(m => m.batch_id == null)
    ? 'Trả phôi dư' : label(task.kind.direction ?? task.kind.kind);

export function modelColor(snapshot: Snapshot, model: string): string {
  if (Object.keys(snapshot.report.config.models).length === 1) return '#2871c1';
  const palette = ['#2871c1', '#167b80', '#b14f82', '#95652f', '#4956aa', '#667c27'];
  const index = Object.keys(snapshot.report.config.models).sort().indexOf(model);
  return palette[Math.max(0, index) % palette.length];
}

/** Model fill and confirmed routing/quality outline are independent visual channels. */
export function WorkpieceGlyph({ snapshot, piece, id, x, y, radius = 11, selected = false }: {
  snapshot: Snapshot; piece: Piece; id: string; x: number; y: number; radius?: number; selected?: boolean;
}) {
  const c = snapshot.report.config;
  const model = c.work_orders[c.lots[piece.lot_id].work_order_id].model_id;
  const routing = c.models[model].routing;
  const complete = piece.next_operation === routing.length && piece.quality === 'ok';
  const state = ['ng', 'scrap', 'hold', 'rework', 'pending'].includes(piece.quality) ? piece.quality
    : piece.location.certainty === 'unknown' ? 'unknown'
    : complete ? 'complete' : piece.next_operation > 0 ? 'progress' : 'raw';
  const nextOp = routing[piece.next_operation];
  const mark = complete ? '✓' : nextOp && nextOp.length <= 4 ? nextOp : '';
  const description = complete ? 'Hoàn thành toàn bộ quy trình' : `${piece.next_operation}/${routing.length} công đoạn đã đạt${nextOp ? ` · Tiếp theo: ${nextOp}` : ''}`;
  return <g className={`piece-glyph piece-${state}`} transform={`translate(${x},${y})`}>
    <title>{id} · Model {model} · {description} · {label(piece.quality)}</title>
    {selected && <circle r={radius + 5} className="piece-selection"/>}
    <circle r={Math.max(14, radius + 3)} className="piece-hit-target"/>
    <circle r={radius} fill={modelColor(snapshot, model)} className="piece-body"/>
    {radius >= 9 && mark && <text textAnchor="middle" dominantBaseline="central" className="piece-mark" fontSize={complete ? radius * 1.2 : radius * 0.72}>{mark}</text>}
  </g>;
}

/** Presentation only: task direction and confirmed payload remain backend-owned. */
export function amrDisplay(snapshot: Snapshot, id: string): { status: string; caption: string } {
  const { state, config, motions, decision_records, status: simulationStatus } = snapshot.report;
  const amr = state.amrs[id], motion = motions[id];
  const task = Object.values(state.tasks).find(t => t.kind.amr_id === id && activeTask(t.status));
  if (amr.needs_reconciliation || task?.status === 'unknown' || motion?.frozen_at != null) return { status: 'unknown', caption: 'Cần xác nhận vị trí' };
  if (!amr.online) return { status: 'blocked', caption: 'Mất kết nối' };
  if (amr.fault) return { status: 'blocked', caption: 'Xe gặp sự cố' };
  if (amr.manually_busy) return { status: 'busy', caption: 'Đang bận' };
  if (task) {
    const returning = task.kind.return_to && task.kind.movements?.every(m => m.stage === 'placed');
    if (returning) return { status: 'travelling', caption: 'Đang về LA' };
    if (motion?.phase === 'picking' || motion?.phase === 'placing') {
      return { status: motion.phase, caption: task.kind.direction === 'unload' ? 'Đang thu hồi phôi' : 'Đang giao phôi' };
    }
    return { status: 'travelling', caption: 'Đang vận chuyển' };
  }
  const cargo = Object.values(state.workpieces).filter(w => w.location.certainty === 'known' && w.location.position?.amr_id === id);
  const capacity = config.amrs[id].slot_ids.length;
  const trace = decision_records.at(-1)?.trace;
  if (state.loading_mode === 'manual' && amr.endpoint?.kind === 'loading_area' && simulationStatus !== 'complete') {
    if (cargo.length < capacity && (simulationStatus === 'waiting_for_manual_loading' || trace?.stop_reasons.some(r => r.subject_id === id && r.code === 'waiting_for_amr'))) {
      return { status: 'manual_loading', caption: `Chờ nạp phôi (${cargo.length}/${capacity})` };
    }
    if (cargo.length === capacity && trace?.stop_reasons.some(r => r.subject_id === id && ['search_limited', 'production_blocked'].includes(r.code))) {
      // Summarize only a consistent, relevant structured diagnosis. Keep mixed
      // or unclassified rejection details in Decision Trace rather than guessing.
      const reasons = trace.resource_rejections.filter(r => cargo.some(w => w.lot_id === r.lot_id &&
        config.models[config.work_orders[config.lots[w.lot_id].work_order_id].model_id].routing[w.next_operation] === r.operation_id))
        .flatMap(r => r.explanations.map(e => e.code));
      const captions: Record<string, string> = {
        insufficient_batch_quantity: 'Chưa đủ phôi cùng lô', configuration_mismatch: 'Cần xác nhận thiết lập',
        setup_required: 'Chờ thiết lập máy', cnc_unavailable: 'Chờ máy sẵn sàng', batch_occupied: 'Chờ máy trống',
        no_transport_route: 'Chưa có tuyến phù hợp', quality_blocked: 'Chờ xử lý chất lượng',
        workpiece_reserved: 'Phôi đang được giữ', physical_state_unknown: 'Cần xác nhận vị trí',
      };
      const code = reasons.length && reasons.every(r => r === reasons[0]) ? reasons[0] : '';
      return { status: 'idle', caption: captions[code] ?? 'Chưa có phương án phù hợp' };
    }
  }
  return { status: 'idle', caption: 'Rảnh' };
}
export function position(p?: Position): string {
  if (!p) return '—';
  if (p.kind === 'cnc_cavity') return `${p.cnc_id} / ${p.cavity_id}`;
  if (p.kind === 'amr_slot') return `${p.amr_id} / ${p.slot_id}`;
  return `${p.area_id} / ${p.slot_id}`;
}
export function tone(value: string) {
  if (['blocked', 'failed', 'unknown', 'stopped', 'ng', 'scrap'].includes(value)) return 'danger';
  if (['loading', 'unloading', 'business_ready', 'pending', 'hold', 'busy', 'waiting_for_devices', 'waiting_for_input'].includes(value)) return 'warning';
  if (['running', 'sent', 'accepted', 'picked', 'selection', 'awaiting_acceptance', 'approaching', 'picking', 'travelling', 'placing'].includes(value)) return 'info';
  if (['ready', 'idle', 'dispatchable', 'ok', 'completed', 'closed', 'complete', 'placed', 'exited'].includes(value)) return 'success';
  return 'neutral';
}
export function Status({ value, children }: { value: string; children?: ReactNode }) {
  return <span className={`status tone-${tone(value)}`}><i />{children ?? label(value)}</span>;
}
export function Panel({ title, subtitle, tools, children, className = '' }: {
  title: string; subtitle?: string; tools?: ReactNode; children: ReactNode; className?: string;
}) {
  return <section className={`panel ${className}`}>
    <div className="panel-heading"><div><h2>{title}</h2>{subtitle && <p>{subtitle}</p>}</div>{tools}</div>
    {children}
  </section>;
}
export function Empty({ title = 'Chưa có dữ liệu', children }: { title?: string; children?: ReactNode }) {
  return <div className="empty-state"><Icon name="layers" size={26}/><strong>{title}</strong>{children && <p>{children}</p>}</div>;
}
export function Reasons({ items }: { items: Explanation[] }) {
  return <ul className="reasons">{items.map((item, index) => <li key={`${item.code}-${index}`}>
    <div><strong>{label(item.code)}</strong>{item.subject_id && <code>{item.subject_id}</code>}</div>
    <p>{item.detail}</p>
  </li>)}</ul>;
}
export function Search({ value, onChange, placeholder = 'Tìm kiếm…' }: { value: string; onChange: (value: string) => void; placeholder?: string }) {
  return <label className="search"><Icon name="search" size={16}/><input aria-label={placeholder} value={value} onChange={e => onChange(e.target.value)} placeholder={placeholder}/></label>;
}
const paths = {
  factory: 'M3 21V9l6 3V6l6 3V3h6v18H3Z M7 16h1m4 0h1m4 0h1M7 19h1m4 0h1m4 0h1',
  layers: 'm12 3 9 5-9 5-9-5 9-5Zm-9 9 9 5 9-5M3 16l9 5 9-5',
  play: 'm8 5 11 7-11 7V5Z', pause: 'M8 5v14M16 5v14', step: 'm5 5 10 7-10 7V5Zm14 0v14',
  reset: 'M3 10a9 9 0 1 1 2 8M3 4v6h6', chevron: 'm9 5 7 7-7 7', arrow: 'M4 12h16m-6-6 6 6-6 6',
  search: 'M10 17a7 7 0 1 0 0-14 7 7 0 0 0 0 14Zm5-2 6 6',
  close: 'm6 6 12 12M6 18 18 6', info: 'M12 8h.01M12 11v6M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20Z',
  plus: 'M12 5v14M5 12h14', minus: 'M5 12h14',
  settings: 'M4 6h16M4 12h16M4 18h16M8 3v6m8 0v6M10 15v6',
} as const;
type IconName = keyof typeof paths;
export function Icon({ name, size = 18 }: { name: IconName; size?: number }) {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={paths[name]}/></svg>;
}
