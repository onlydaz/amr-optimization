import { useState } from 'react';
import type { Candidate, Snapshot } from './types';
import { Empty, number, Panel, position, Reasons, Search, Status, time } from './ui';

export default function DecisionsView({ snapshot, recordId, onRecord, diagnostics }: {
  snapshot: Snapshot; recordId: number | null; onRecord: (id: number | null) => void; diagnostics: string[];
}) {
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState('all');
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const records = snapshot.report.decision_records;
  const index = recordId == null ? records.length - 1 : recordId - snapshot.trace_offset;
  const record = records[index] ?? records.at(-1);
  const trace = record?.trace;
  const rows = (trace?.candidates ?? []).filter(p => (filter === 'all' || p.readiness === filter) &&
    `${p.amr_id} ${p.services.map(s => `${s.cnc_id} ${s.recipe_id}`).join(' ')} ${p.timeline.stops.map(s => s.id).join(' ')}`.toLowerCase().includes(query.toLowerCase()));
  const selected = rows.find(p => p.candidate_id === selectedId) ?? rows.find(p => p.candidate_id === trace?.selected_candidate_id) ?? rows[0];
  return <Panel title="Nhật ký điều phối" subtitle="Plan-Based Hybrid Scheduling" className="page-panel decisions-page">
    <div className="filter-bar trace-navigation"><select aria-label="Lượt quyết định" value={recordId ?? 'latest'} onChange={e => { onRecord(e.target.value === 'latest' ? null : Number(e.target.value)); setSelectedId(null); }}>
      <option value="latest">Theo dõi lượt mới nhất</option>{records.map((r, i) => <option key={snapshot.trace_offset + i} value={snapshot.trace_offset + i}>#{snapshot.trace_offset + i} · {time(r.trace.at_ms)} · rev {r.trace.revision}{r.attempt?.committed_task_id ? ' · Commit' : ''}</option>)}
    </select><button onClick={() => { const i = records.findLastIndex(r => !!r.attempt?.committed_task_id); if (i >= 0) onRecord(snapshot.trace_offset + i); }}>Commit gần nhất</button></div>
    <details className="reading-guide"><summary>Cách đọc plan</summary><p>Bounded enumeration: mọi singleton, Top-K 12, tối đa 3 CNC và 2 lượt LA. Bounded Bypass trước, rồi lọc W/T ≥ 80% Smax chung cho mọi AMR trong pool đang xét. Xếp U/D giảm, D tăng, W/T giảm, R tăng, J/W tăng, T tăng và ID. Khi bypass ép demand, chỉ dùng pool chứa demand đó. Không bảo đảm tìm mọi plan khả thi.</p><p>U là tổng phôi hữu ích giao trong plan; D đếm lượt hữu ích từ bước vận chuyển thực tế. LOAD đếm lượt rời LA có hàng hữu ích, gồm đoạn đầu đã ở ngoài LA; UNLOAD đếm lượt giao phôi batch về LA. U/D không phải tỷ lệ slot đỉnh. Commit giữ tài nguyên, feedback xác nhận chuyển động.</p></details>
    {diagnostics.length > 0 && <details className="record-rejections"><summary>Thông báo hệ thống</summary>{diagnostics.map(message => <p key={message}>{message}</p>)}</details>}
    {trace ? <>
      <div className="decision-meta"><span>{time(trace.at_ms)} · rev {trace.revision}</span><span>{number(trace.evaluated_plans)} plan qua claims/timing · {number(trace.feasible_plans)} sau exclusion</span><span>Ngưỡng bypass {trace.bypass_threshold}</span><strong>{record?.attempt?.committed_task_id ? `Commit ${record.attempt.committed_task_id}` : record?.attempt?.rejection ? 'Đề xuất bị từ chối' : 'Đề xuất / quan sát'}</strong></div>
      <p className="small-note">Evaluate {number(trace.computation_us / 1000)} ms · Pass {number(record?.scheduling_pass_us == null ? null : record.scheduling_pass_us / 1000)} ms · {trace.descriptor_count} descriptor · {trace.shortlist_count} mục shortlist · {trace.combination_count} tập · {trace.route_attempts} route thử · {trace.omitted_descriptors} mục ngoài shortlist. {trace.search_limited && 'Tìm kiếm có giới hạn; không chứng minh vô nghiệm.'}</p>
      {Object.entries(trace.load_readiness ?? {}).map(([amr, r]) => <p className="small-note" key={amr}>{amr}: tải hữu ích hiện tại {r.q_now}, có thể bổ sung tới {r.q_fill} · {r.waiting ? 'Chờ nạp hữu ích' : 'Không chờ nạp thêm'}</p>)}
      <p className="small-note">{trace.fill_preview_attempts ?? 0} lượt kiểm tra nạp bổ sung; không tham gia Smax, reservation hoặc bypass thực tế.</p>
      {trace.hidden_plans > 0 && <p className="small-note">{number(trace.hidden_plans)} plan ngoài cửa sổ trình bày; mọi plan đã sinh vẫn được đánh giá. Plan thắng luôn được lưu.</p>}
      {record?.attempt?.rejection && <p className="small-note">{record.attempt.rejection}</p>}
      <div className="decision-columns"><div className="candidate-list">
        <div className="filter-bar"><Search value={query} onChange={setQuery} placeholder="Tìm AMR, CNC, recipe, LA…"/><select aria-label="Trạng thái plan" value={filter} onChange={e => setFilter(e.target.value)}><option value="all">Tất cả</option><option value="dispatchable">Có thể thực hiện</option><option value="blocked">Bị loại</option></select></div>
        <div className="table-scroll"><table><thead><tr><th>AMR / tuyến</th><th>U / D · phôi/lượt</th><th>Thời gian T</th><th>W/T / giây</th><th>Trạng thái</th></tr></thead><tbody>{rows.map(p => <tr key={p.candidate_id} tabIndex={0} className={selected?.candidate_id === p.candidate_id ? 'selected-row' : ''} onClick={() => setSelectedId(p.candidate_id)} onKeyDown={e => { if (e.key === 'Enter') setSelectedId(p.candidate_id); }}>
          <td><strong>{p.amr_id}</strong><span className="cell-secondary">{p.timeline.stops.map(s => s.id).join(' → ')}</span>{p.candidate_id === trace.selected_candidate_id && <span className="proposal-label">Đề xuất</span>}</td><td>{p.useful_deliveries} / {p.transport_rounds}<span className="cell-secondary">{number(p.useful_per_round)} phôi/lượt</span></td><td>{time(p.timeline.duration_ms)}</td><td>{(p.score * 1000).toFixed(5)}</td><td><Status value={p.readiness}/>{p.bypass_forced && <span className="aging-label">Bounded Bypass</span>}{p.within_efficiency_budget === false && <span className="cell-secondary">Dưới ngưỡng hiệu quả</span>}</td>
        </tr>)}</tbody></table>{!rows.length && <Empty title="Chưa có plan vận chuyển">Xem lệnh cục bộ và điều kiện bên dưới.</Empty>}</div>
        <details className="record-rejections" open={!rows.length}><summary>Lệnh cục bộ và điều kiện đang chờ</summary><Reasons items={trace.stop_reasons}/>{Object.entries(trace.rejected_plans).map(([reason, count]) => <p key={reason}>{count} lần dựng/kiểm tra route bị loại: {reason}</p>)}<Reasons items={trace.program_changes}/>{trace.cycle_starts.map(c => <div key={c.batch_id}><strong>{c.cnc_id} · {c.batch_id}</strong><Reasons items={c.explanations}/></div>)}{trace.resource_rejections.map((r,i) => <div key={i}><strong>{r.cnc_id} · {r.lot_id} / {r.operation_id}</strong><Reasons items={r.explanations}/></div>)}</details>
      </div><aside className="candidate-inspector">{selected ? <PlanDetail plan={selected}/> : <Empty title="Chọn plan để xem chi tiết"/>}</aside></div>
    </> : <Empty title="Chưa có quyết định">Chạy hoặc Từng bước để quan sát.</Empty>}
  </Panel>;
}

export function PlanDetail({ plan: p }: { plan: Candidate }) {
  const retained = p.retained_workpiece_ids ?? [];
  return <><h3>{p.amr_id} · {p.services.length ? p.direction.toUpperCase() : p.plan.movements.length ? 'Trả phôi dư' : 'Về Loading Area'}</h3><p>{p.timeline.stops.map(s => s.id).join(' → ')}</p>
    {p.plan.return_to && <p className="small-note">Kết thúc tại {p.plan.return_to.id}; thời gian quay về đã tính trong T.</p>}
    <p className="small-note">Giữ onboard sau plan: {retained.length} phôi{retained.length > 0 ? ` · ${retained.join(', ')}` : ''}. Phôi chưa giao không cộng vào U.</p>
    {!!p.plan.membership_changes?.length && <details><summary>Thay thành viên chưa giao: {p.plan.membership_changes.length}</summary>{p.plan.membership_changes.map(c => <p key={`${c.batch_id}:${c.old_workpiece_id}`}>{c.batch_id}: {c.old_workpiece_id} → {c.new_workpiece_id}</p>)}</details>}
    <dl className="properties"><dt>Tổng phôi hữu ích U</dt><dd>{p.useful_deliveries}</dd><dt>Lượt hữu ích D / phôi mỗi lượt</dt><dd>{p.transport_rounds} / {number(p.useful_per_round)}</dd><dt>Phôi dư trả R</dt><dd>{p.loose_returns}</dd><dt>Smax chung (/giây)</dt><dd>{number(p.reference_score == null ? null : p.reference_score * 1000)}</dd><dt>Đạt 80% Smax</dt><dd>{p.within_efficiency_budget == null ? 'Không thuộc pool production đang xét' : p.within_efficiency_budget ? 'Có' : 'Không'}</dd><dt>W / T</dt><dd>{p.total_benefit.toFixed(5)} / {time(p.timeline.duration_ms)}</dd><dt>J</dt><dd>{p.weighted_completion_ms.toFixed(2)} trọng số·ms</dd><dt>Bypass bắt buộc</dt><dd>{p.bypass_forced ? 'Có' : 'Không'}</dd></dl>
    {p.services.map(s => <div className="detail-entry" key={s.batch_id}><strong>{s.cnc_id} · {s.recipe_id}</strong><span>{s.workpiece_ids.length}/{s.batch_size} phôi · share {s.share.toFixed(4)} · w {s.benefit.toFixed(4)}</span><span>Phục vụ ở +{time(s.completion_ms)} · bypass {s.bypass_count}</span><span>{s.direction_complete ? `${p.direction === 'load' ? 'Đủ batch để khởi động' : 'CNC được giải phóng'} ở +${time(s.cnc_ready_ms)}` : 'Phục vụ một phần; CNC chưa đủ điều kiện khởi động/giải phóng'}</span></div>)}
    <details><summary>Thứ tự thao tác và slot dự kiến</summary><ol>{p.plan.steps.map((step,i) => { const m = p.plan.movements.find(m => m.workpiece_id === step.workpiece_id)!; return <li key={i}>{step.placing ? 'Đặt' : 'Lấy'} {step.workpiece_id} · {position(step.placing ? m.destination : m.source)} · AMR slot {m.amr_slot_id}</li>; })}</ol></details>
    <Reasons items={p.explanations}/>
  </>;
}
