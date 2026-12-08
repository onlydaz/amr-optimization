import { useState } from 'react';
import type { Snapshot } from './types';
import { Empty, Panel, Search, time } from './ui';

export default function EventsView({ snapshot }: { snapshot: Snapshot }) {
  const [tab, setTab] = useState('execution');
  const [query, setQuery] = useState('');
  const [action, setAction] = useState('all');
  const r = snapshot.report;
  const rows = tab === 'execution' ? r.event_log.map(e => ({ ...e, due: null as number | null, revision: e.revision }))
    : tab === 'feedback' ? r.simulation_events.map(e => ({ ...e, due: e.scheduled_for_ms, revision: null as number | null }))
    : r.pending_events.map((e, i) => ({ at_ms: e.due_at, due: e.due_at, revision: null as number | null,
      action: 'pending', subject_id: e.device_id, detail: JSON.stringify(e.payload), key: i }));
  const actions = [...new Set(rows.map(e => e.action))].sort();
  const visible = rows.filter(e => (action === 'all' || e.action === action) && `${e.action} ${e.subject_id} ${e.detail}`.toLowerCase().includes(query.toLowerCase()));
  const displayed = tab === 'pending' ? visible : [...visible].reverse();
  const outside = tab === 'execution' ? snapshot.hidden_core_events : tab === 'feedback' ? snapshot.hidden_simulation_events + r.dropped_simulation_events : 0;
  function changeTab(value: string) { setTab(value); setAction('all'); }

  return <Panel title="Nhật ký sự kiện" subtitle="Dấu vết Execution và feedback theo thời gian mô phỏng" className="page-panel">
    <div className="tab-bar" role="tablist" aria-label="Loại nhật ký">{[['execution', 'Execution', r.event_log.length], ['feedback', 'Feedback / input', r.simulation_events.length], ['pending', 'Đang chờ', r.pending_events.length]].map(([id, title, count]) =>
      <button key={id} role="tab" aria-selected={tab === id} className={tab === id ? 'active' : ''} onClick={() => changeTab(String(id))}>{title}<span>{count}</span></button>)}</div>
    <div className="filter-bar"><Search value={query} onChange={setQuery} placeholder="Tìm Task, thiết bị hoặc nội dung…"/><select aria-label="Lọc hành động" value={action} onChange={e => setAction(e.target.value)}><option value="all">Tất cả hành động</option>{actions.map(value => <option key={value} value={value}>{value}</option>)}</select><span className="result-count">{displayed.length} sự kiện</span><span className="muted push-right">{tab === 'pending' ? 'Deadline tăng dần' : 'Mới nhất trước'}</span></div>
    <div className="table-scroll fill"><table className="event-table"><thead><tr><th>{tab === 'pending' ? 'Deadline' : 'Thời gian ảo'}</th>{tab === 'execution' ? <th>Revision</th> : <th>Dự kiến</th>}<th>Hành động</th><th>Đối tượng</th><th>Nội dung</th></tr></thead><tbody>{displayed.map((e, index) => <tr key={`${e.at_ms}-${e.action}-${e.subject_id}-${index}`}>
      <td className="numeric">{time(e.at_ms)}</td><td>{tab === 'execution' ? e.revision : time(e.due)}</td><td><code>{e.action}</code></td><td>{e.subject_id ?? '—'}</td><td><details className="event-detail"><summary>{e.detail}</summary><pre>{e.detail}</pre></details></td>
    </tr>)}</tbody></table>{!displayed.length && <Empty title="Chưa có sự kiện phù hợp">Thử đổi bộ lọc hoặc chạy mô phỏng để quan sát sự kiện.</Empty>}</div>
    <div className="panel-footnote">{outside > 0 ? `${outside} sự kiện trước cửa sổ hiển thị. ` : ''}{tab === 'pending' ? 'Deadline là lịch dự kiến, chưa xác nhận hành động vật lý đã hoàn tất.' : 'Nhấn Tạm dừng để đọc ổn định. Mở nội dung một hàng để xem toàn bộ thông tin.'}</div>
  </Panel>;
}
