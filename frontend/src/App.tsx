import { useEffect, useState } from 'react';
import type { Configuration } from './types';
import ConfigurationEditor from './ConfigurationEditor';
import DecisionsView from './DecisionsView';
import EventsView from './EventsView';
import FactoryView, { cncStatus } from './FactoryView';
import PerformanceView from './PerformanceView';
import TrackingView from './TrackingView';
import { clockTime, Icon, number } from './ui';
import { useSimulation } from './useSimulation';

type DetailTab = 'decisions' | 'tracking' | 'events';

export default function App() {
  const [page, setPage] = useState('simulation');
  const api = useSimulation();
  const { snapshot, settings } = api;
  const [detailTab, setDetailTab] = useState<DetailTab>('decisions');
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [traceId, setTraceId] = useState<number | null>(null);
  const [trackingQuery, setTrackingQuery] = useState('');
  const [trackingTab, setTrackingTab] = useState('pieces');

  useEffect(() => {
    setTraceId(null); setTrackingQuery(''); setTrackingTab('pieces'); setDetailsOpen(false);
  }, [snapshot?.report.run_id]);

  if (!snapshot || !settings) return <div className="startup">
    <Icon name="factory" size={36}/><h1>Mô phỏng nhà máy</h1>
    <p>{api.error || api.connectionError || 'Đang kết nối…'}</p>
  </div>;

  const r = snapshot.report;
  const disabled = api.busy || !api.connected || api.stale;
  const controls = snapshot.controls;
  const runningCncs = Object.values(r.state.cncs).filter(c => cncStatus(c) === 'running').length;
  const speeds = [0.5, 1, 2, 5, 10].filter(speed => speed >= settings.speed_min && speed <= settings.speed_max);
  const showError = api.error || api.connectionError || snapshot.error || r.failure;
  const diagnostics = [...new Set([api.error, api.connectionError, snapshot.error, r.failure, r.notice].filter((message): message is string => !!message))];

  function openTracking(query: string, tab: string) {
    setTrackingQuery(query); setTrackingTab(tab); setDetailTab('tracking'); setDetailsOpen(true);
  }
  async function reset(configuration?: Configuration) {
    if (disabled || !controls.reset) return null;
    return api.send({ kind: 'reset', configuration });
  }

  return <main className="factory-app">
    <header className="app-header">
      <div className="app-name"><Icon name="factory" size={24}/><h1>CNC / AMR</h1></div>
      <nav className="main-tabs" aria-label="Trang chính">
        <button aria-current={page === 'simulation' ? 'page' : undefined} className={page === 'simulation' ? 'active' : ''} onClick={() => setPage('simulation')}>Mô phỏng</button>
        <button aria-current={page === 'statistics' ? 'page' : undefined} className={page === 'statistics' ? 'active' : ''} onClick={() => setPage('statistics')}>Thống kê hiệu suất</button>
      </nav>
      {page === 'simulation' && <p className="current-activity" role="status"><i className={snapshot.auto_running ? 'live' : ''}/><span>{api.busy ? 'Đang xử lý…' : r.status === 'complete' ? 'Hoàn thành' : snapshot.auto_running ? 'Đang chạy' : 'Đã dừng'}</span></p>}
      <span className={`connection ${api.connected && !api.stale ? 'connected' : ''}`} role="status"><i/>{!api.connected ? 'Mất kết nối' : api.stale ? 'Đang chờ dữ liệu' : 'Đã kết nối'}</span>
    </header>
    {showError && <div className="notice error" role="alert"><span>{api.connectionError ? 'Mất kết nối máy chủ.' : api.error ? 'Không thực hiện được thao tác.' : 'Mô phỏng gặp sự cố.'}</span><button className="text-button" onClick={() => { setPage('simulation'); setDetailTab('decisions'); setDetailsOpen(true); }}>Xem chi tiết</button>{api.error && <button className="icon-button" aria-label="Đóng thông báo" onClick={api.clearError}><Icon name="close" size={16}/></button>}</div>}

    {page === 'simulation' ? <>
      <div className="simulation-toolbar" aria-label="Điều khiển mô phỏng">
        <div className="toolbar-controls">
          <button className="primary start-button" disabled={disabled || !(controls.pause || controls.start || controls.resume)} onClick={() => void api.send({ kind: controls.pause ? 'pause' : controls.start ? 'start' : 'resume' })}>
            <Icon name={controls.pause ? 'pause' : 'play'} size={17}/>{controls.pause ? 'Tạm dừng' : controls.start ? 'Bắt đầu' : 'Tiếp tục'}
          </button>
          <button disabled={disabled || !controls.reset} onClick={() => void reset()}><Icon name="reset" size={16}/>Reset</button>
          <label className="speed-control">Tốc độ<select aria-label="Tốc độ mô phỏng" value={snapshot.speed} disabled={disabled} onChange={e => void api.send({ kind: 'speed', multiplier: Number(e.target.value) })}>
            {!speeds.includes(snapshot.speed) && <option value={snapshot.speed}>{snapshot.speed}×</option>}{speeds.map(speed => <option key={speed} value={speed}>{speed}×</option>)}
          </select></label>
          <span className="simulation-time" aria-label="Thời gian mô phỏng, phút:giây">{clockTime(r.metrics.elapsed_ms)}</span>
        </div>
        <div className="toolbar-summary">
          <div className="production-counts">
            <span>Máy đang chạy <strong>{runningCncs}</strong></span>
            <span>Phôi đang chờ <strong>{number(r.metrics.waiting_pieces)}</strong></span>
            <span>Hoàn thành <strong>{number(r.metrics.completed_pieces)}</strong></span>
          </div>
          <button disabled={disabled || !controls.step} onClick={() => void api.send({ kind: 'step' })}><Icon name="step" size={16}/>Từng bước</button>
        </div>
      </div>
      <ConfigurationEditor key={`${snapshot.server_id}-${r.run_id}`} source={snapshot.configuration} disabled={disabled || !controls.reset} onApply={configuration => reset(configuration)} loadingMode={r.state.loading_mode}
        loadingDisabled={disabled || Object.values(r.state.tasks).some(t => t.kind.kind === 'transport' && !['completed', 'failed'].includes(t.status))}
        onLoadingMode={mode => api.send({ kind: 'interact', action: { kind: 'set_loading_mode', mode } })}/>
      <div className={`simulation-workspace ${detailsOpen ? 'details-open' : ''}`}>
        <div className="simulation-floor"><FactoryView key={`${snapshot.server_id}-${r.run_id}`} snapshot={snapshot} onTrack={openTracking} onInteract={action => api.send({ kind: 'interact', action })} disabled={disabled} stale={api.stale || !api.connected} pollMs={settings.poll_ms}
          footerActions={<button className="text-button details-toggle" aria-expanded={detailsOpen} onClick={() => setDetailsOpen(!detailsOpen)}><Icon name="chevron" size={14}/>{detailsOpen ? 'Thu gọn' : 'Chi tiết'}</button>}/></div>
        {detailsOpen && <section className="simulation-details" aria-label="Chi tiết mô phỏng">
          <div className="detail-tabs">
            <div role="tablist" aria-label="Nội dung chi tiết">{[
              { id: 'decisions' as const, name: 'Nhật ký điều phối' }, { id: 'tracking' as const, name: 'Theo dõi phôi' }, { id: 'events' as const, name: 'Sự kiện' },
            ].map(tab => <button key={tab.id} role="tab" aria-selected={detailTab === tab.id} onClick={() => setDetailTab(tab.id)}>{tab.name}</button>)}</div>
          </div>
          <div className="detail-content" role="tabpanel">
            {detailTab === 'decisions' && <DecisionsView key={r.run_id} snapshot={snapshot} recordId={traceId} onRecord={setTraceId} diagnostics={diagnostics}/>}
            {detailTab === 'tracking' && <TrackingView key={`${r.run_id}-${trackingTab}`} snapshot={snapshot} query={trackingQuery} onQuery={setTrackingQuery} tab={trackingTab} onTab={setTrackingTab}/>}
            {detailTab === 'events' && <EventsView key={r.run_id} snapshot={snapshot}/>}
          </div>
        </section>}
      </div>
    </> : <section className="statistics-workspace"><PerformanceView snapshot={snapshot}/></section>}
  </main>;
}
