import { useState } from 'react';
import type { Snapshot } from './types';
import { activeBatch, activeTask, currentBatch, Empty, label, Panel, position, Search, Status, taskAction, taskBatchIds, time } from './ui';

export default function TrackingView({ snapshot, query, onQuery, tab, onTab }: {
  snapshot: Snapshot; query: string; onQuery: (value: string) => void; tab: string; onTab: (value: string) => void;
}) {
  const [status, setStatus] = useState('all');
  const { state, config } = snapshot.report;
  const matches = (id: string, data: unknown) => `${id} ${JSON.stringify(data)}`.toLowerCase().includes(query.toLowerCase());
  const tabs = [{ id: 'pieces', name: 'Phôi', count: Object.keys(state.workpieces).length },
    { id: 'batches', name: 'Batch', count: Object.keys(state.batches).length },
    { id: 'tasks', name: 'Trip / Task', count: Object.keys(state.tasks).length }];
  const pieceRows = Object.entries(state.workpieces).filter(([id, p]) => {
    const workOrder = config.lots[p.lot_id].work_order_id;
    const model = config.work_orders[workOrder].model_id;
    return matches(id, { ...p, workOrder, model, operation: config.models[model].routing[p.next_operation] }) &&
      (status === 'all' || (status === 'complete' ? p.next_operation === config.models[model].routing.length : status === 'unknown' ? p.location.certainty === 'unknown' : p.next_operation < config.models[model].routing.length));
  });
  const batchRows = Object.entries(state.batches).filter(([id, b]) => matches(id, { ...b, recipe: config.recipes[b.recipe_id] }) && (status === 'all' || (status === 'active' ? activeBatch(b.phase) : !activeBatch(b.phase))));
  const taskRows = Object.entries(state.tasks).filter(([id, t]) => matches(id, { ...t, recipes: taskBatchIds(t).map(id => config.recipes[state.batches[id].recipe_id]) }) && (status === 'all' || (status === 'active' ? activeTask(t.status) : !activeTask(t.status))));
  const count = tab === 'pieces' ? pieceRows.length : tab === 'batches' ? batchRows.length : taskRows.length;
  function changeTab(value: string) { onTab(value); setStatus('all'); }

  return <Panel title="Theo dõi sản xuất" subtitle="Vị trí phôi, tài nguyên Batch và từng chuyến vận chuyển" className="page-panel">
    <div className="tab-bar" role="tablist" aria-label="Nhóm theo dõi">{tabs.map(t => <button key={t.id} role="tab" aria-selected={tab === t.id} className={tab === t.id ? 'active' : ''} onClick={() => changeTab(t.id)}>{t.name}<span>{t.count}</span></button>)}</div>
    <div className="filter-bar"><Search value={query} onChange={onQuery} placeholder="Tìm ID, vị trí, OP…"/><select aria-label="Lọc trạng thái theo dõi" value={status} onChange={e => setStatus(e.target.value)}><option value="all">Tất cả trạng thái</option>{tab === 'pieces' ? <><option value="pending">Chưa qua OP cuối</option><option value="complete">Đã qua OP cuối</option><option value="unknown">Vị trí chưa xác định</option></> : <><option value="active">Đang hoạt động</option><option value="finished">Đã kết thúc</option></>}</select><span className="result-count">{count} kết quả</span>{query && <button className="text-button" onClick={() => onQuery('')}>Xóa tìm kiếm</button>}</div>
    <div className="table-scroll fill"><table>
      {tab === 'pieces' && <><thead><tr><th>Phôi</th><th>Loại / OP tiếp theo</th><th>Vị trí xác nhận</th><th>Điều kiện phôi</th><th>Batch / nguồn được giữ</th></tr></thead><tbody>{pieceRows.map(([id, p]) => {
        const order = config.lots[p.lot_id].work_order_id; const model = config.work_orders[order].model_id;
        const batch = currentBatch(state, id);
        return <tr key={id}><td><strong>{id}</strong></td><td>{model}<span className="cell-secondary">{config.models[model].routing[p.next_operation] ?? 'Đã qua OP cuối'}</span></td><td>{p.location.certainty === 'exited' ? <><Status value="exited"/><span className="cell-secondary">{time(p.location.at_ms)}</span></> : p.location.certainty === 'known' ? position(p.location.position) : <><Status value="unknown"/><span className="cell-secondary">Lần cuối: {position(p.location.last_confirmed)}</span></>}</td><td><Status value={p.quality}/></td><td>{batch?.[0] ?? (state.cargo_origins[id] ? 'Phôi rời trên xe' : '—')}{state.cargo_origins[id] && <span className="cell-secondary">Nguồn giữ: {position(state.cargo_origins[id])}</span>}</td></tr>;
      })}</tbody></>}
      {tab === 'batches' && <><thead><tr><th>Batch</th><th>CNC / Model / OP</th><th>Lot</th><th>Vòng đời</th><th>Full Batch</th><th>Trips</th><th>Thành viên & tài nguyên</th></tr></thead><tbody>{batchRows.map(([id, b]) => {
        const recipe = config.recipes[b.recipe_id];
        return <tr key={id}><td><strong>{id}</strong><span className="cell-secondary">{b.recipe_id}</span></td><td>{recipe.cnc_id}<span className="cell-secondary">{recipe.model_id} / {recipe.operation_id}</span></td><td>{b.lot_id}</td><td><Status value={b.phase}/></td><td>{b.members.length} / {recipe.cavity_ids.length} cavity</td><td>{Object.values(state.tasks).filter(t => taskBatchIds(t).includes(id) && t.kind.kind === 'transport').length}</td><td><details><summary>Xem {b.members.length} phôi</summary>{b.members.map(m => <p key={m.workpiece_id}><strong>{m.workpiece_id}</strong> → {m.cavity_id}<span className="cell-secondary">{state.current_owners[m.workpiece_id] === id ? 'Đang giữ phôi / return slot' : 'Thành viên lịch sử, không giữ phôi / slot'}: {position(m.return_slot)}</span></p>)}</details></td></tr>;
      })}</tbody></>}
      {tab === 'tasks' && <><thead><tr><th>Task / Trip</th><th>Batch / CNC</th><th>AMR / nhiệm vụ</th><th>Trạng thái</th><th>Tạo / hoàn tất</th><th>Nguồn → đích</th></tr></thead><tbody>{taskRows.map(([id, t]) => <tr key={id}><td><strong>{id}</strong><span className="cell-secondary">{label(t.kind.kind)}</span></td><td>{taskBatchIds(t).join(", ")}<span className="cell-secondary">{taskBatchIds(t).map(batch => config.recipes[state.batches[batch].recipe_id].cnc_id).join(" / ")}</span></td><td>{t.kind.amr_id ?? 'Không dùng AMR'}<span className="cell-secondary">{taskAction(t)}</span></td><td><Status value={t.status}/>{t.issue && <span className="cell-secondary error">{t.issue}</span>}</td><td>{time(t.created_at)}<span className="cell-secondary">{time(t.finished_at)}</span></td><td>{t.kind.movements ? <details><summary>{t.kind.movements.length} phôi / Trip</summary>{t.kind.movements.map(m => <p key={m.workpiece_id}><strong>{m.workpiece_id}</strong> · {label(m.stage)}<span className="cell-secondary">{m.batch_id ?? 'Cargo'}: {position(m.source)} → {position(m.destination)}</span><span className="cell-secondary">AMR slot {m.amr_slot_id}</span></p>)}</details> : '—'}</td></tr>)}</tbody></>}
    </table>{count === 0 && <Empty title="Không có kết quả">Điều chỉnh bộ lọc hoặc chạy thêm Tick để có dữ liệu.</Empty>}</div>
    <div className="panel-footnote">Batch giữ lịch sử thành viên; phôi đã trả về LA và có kết quả OK được nhả ownership riêng. CNC chỉ được giải phóng khi UNLOAD đủ batch.</div>
  </Panel>;
}
