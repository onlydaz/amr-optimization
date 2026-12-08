import { useEffect, useRef, useState } from 'react';
import type { Recipe, Configuration, Snapshot } from './types';
import { Icon } from './ui';

type Stock = { model: string; area: string; quantity: number };
type ConfigTab = 'cnc' | 'amr' | 'process' | 'timing';
const ids = (prefix: string, count: number) => Array.from({ length: count }, (_, i) => `${prefix}${String(i + 1).padStart(3, '0')}`);
const integer = (value: number) => Number.isSafeInteger(value) && value > 0;

function stockOf(source: Configuration): Stock[] {
  const groups = new Map<string, Stock>();
  for (const piece of Object.values(source.workpieces)) {
    const model = source.config.work_orders[source.config.lots[piece.lot_id].work_order_id].model_id;
    const area = piece.location.position?.area_id ?? Object.keys(source.config.loading_areas)[0];
    const key = JSON.stringify([model, area]);
    const group = groups.get(key) ?? { model, area, quantity: 0 };
    group.quantity++; groups.set(key, group);
  }
  for (const model of Object.keys(source.config.models)) {
    if (![...groups.values()].some(group => group.model === model)) {
      const area = Object.keys(source.config.loading_areas)[0];
      if (area) groups.set(JSON.stringify([model, area]), { model, area, quantity: 0 });
    }
  }
  return [...groups.values()];
}

/** Edits only a draft baseline. The existing Reset endpoint validates and replaces the run. */
export default function ConfigurationEditor({ source, disabled, onApply, loadingMode, loadingDisabled, onLoadingMode }: {
  loadingMode: 'auto' | 'manual'; loadingDisabled: boolean;
  onLoadingMode: (mode: 'auto' | 'manual') => Promise<Snapshot | null>;
  source: Configuration; disabled: boolean; onApply: (configuration: Configuration) => Promise<Snapshot | null>;
}) {
  const [draft, setDraft] = useState(() => structuredClone(source));
  const [stock, setStock] = useState(() => stockOf(source));
  const [error, setError] = useState('');
  const [routeDefaults, setRouteDefaults] = useState({ travel_ms: 10000, pick_ms: 1000, place_ms: 1000 });
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<ConfigTab>('cnc');
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (open) {
      if (!dialog.current?.open) dialog.current?.showModal();
    } else dialog.current?.close();
  }, [open]);
  function fillRoutes(config: Configuration['config']) {
    for (const [amr_id, amr] of Object.entries(config.amrs)) {
      for (const source of amr.serves) for (const destination of amr.serves) {
        if (source.kind === destination.kind && source.id === destination.id) continue;
        if (!config.transport_timings.some(t => t.amr_id === amr_id && t.source.kind === source.kind && t.source.id === source.id && t.destination.kind === destination.kind && t.destination.id === destination.id)) {
          config.transport_timings.push({ amr_id, source: { ...source }, destination: { ...destination }, ...routeDefaults });
        }
      }
    }
  }
  const c = draft.config;
  function change(edit: (next: Configuration) => void) {
    setDraft(previous => { const next = structuredClone(previous); edit(next); return next; });
    setError('');
  }
  function resize(kind: 'cncs' | 'amrs', count: number) {
    if (!integer(count) || count > (kind === 'cncs' ? 64 : 16)) return;
    change(next => {
      const config = next.config;
      const existing = Object.keys(config[kind]);
      const template = existing[0];
      if (!template) return;
      if (kind === 'cncs') {
        for (const id of existing.slice(count)) {
          delete config.cncs[id];
          for (const [key, recipe] of Object.entries(config.recipes)) if (recipe.cnc_id === id) delete config.recipes[key];
          config.transport_timings = config.transport_timings.filter(t => !(t.source.kind === 'cnc' && t.source.id === id) && !(t.destination.kind === 'cnc' && t.destination.id === id));
          for (const amr of Object.values(config.amrs)) amr.serves = amr.serves.filter(e => !(e.kind === 'cnc' && e.id === id));
        }
        let serial = 1;
        while (Object.keys(config.cncs).length < count) {
          const id = `CNC-${serial++}`;
          if (config.cncs[id]) continue;
          config.cncs[id] = structuredClone(config.cncs[template]);
          Object.values(config.recipes).filter(r => r.cnc_id === template).forEach((r, index) => {
            config.recipes[`recipe-${id}-${index}`] = { ...structuredClone(r), cnc_id: id };
          });
          const timings = config.transport_timings.filter(t => (t.source.kind === 'cnc' && t.source.id === template) || (t.destination.kind === 'cnc' && t.destination.id === template));
          config.transport_timings.push(...timings.map(t => ({ ...structuredClone(t),
            source: t.source.kind === 'cnc' && t.source.id === template ? { kind: 'cnc' as const, id } : { ...t.source },
            destination: t.destination.kind === 'cnc' && t.destination.id === template ? { kind: 'cnc' as const, id } : { ...t.destination },
          })));
          for (const amr of Object.values(config.amrs)) amr.serves.push({ kind: 'cnc', id });
        }
      } else {
        for (const id of existing.slice(count)) {
          delete config.amrs[id];
          config.transport_timings = config.transport_timings.filter(t => t.amr_id !== id);
        }
        let serial = 1;
        while (Object.keys(config.amrs).length < count) {
          const id = `AMR-${serial++}`;
          if (config.amrs[id]) continue;
          config.amrs[id] = { ...structuredClone(config.amrs[template]), slot_ids: ids('a', 9) };
          config.transport_timings.push(...config.transport_timings.filter(t => t.amr_id === template).map(t => ({ ...structuredClone(t), amr_id: id })));
        }
      }
      config.transport_timings = config.transport_timings.filter(t => !(t.source.kind === t.destination.kind && t.source.id === t.destination.id));
      fillRoutes(config);
      next.schema_version = 3;
    });
  }
  function recipeEdit(next: Configuration, id: string, patch: Partial<Recipe>) {
    const recipe = next.config.recipes[id];
    const machine = next.config.cncs[recipe.cnc_id];
    const active = machine.initial_setup.program_id === recipe.program_id && machine.initial_setup.fixture_id === recipe.fixture_id &&
      Object.values(next.config.recipes).filter(r => r.cnc_id === recipe.cnc_id && r.program_id === recipe.program_id && r.fixture_id === recipe.fixture_id).length === 1;
    Object.assign(recipe, patch);
    next.config.programs[recipe.program_id] ??= { revision: 'r1' };
    recipe.program_revision = next.config.programs[recipe.program_id].revision;
    if (active) machine.initial_setup = { program_id: recipe.program_id, program_revision: recipe.program_revision, fixture_id: recipe.fixture_id, confirmed: true };
  }
  function setCavities(id: string, count: number) {
    if (!integer(count) || count > 64) return;
    change(n => {
      const cavities = ids('c', count), fixture = `fixture-${id}`;
      n.config.cncs[id].cavity_ids = cavities;
      n.config.fixtures[fixture] = { cavity_ids: [...cavities] };
      n.config.cncs[id].initial_setup.fixture_id = fixture;
      for (const recipe of Object.values(n.config.recipes).filter(r => r.cnc_id === id)) {
        recipe.cavity_ids = [...cavities]; recipe.fixture_id = fixture;
      }
    });
  }
  function setQuantity(index: number, quantity: number) {
    setStock(previous => previous.map((group, i) => i === index ? { ...group, quantity } : group));
    setError('');
  }
  function activeRecipe(id: string) {
    const setup = c.cncs[id].initial_setup;
    const recipes = Object.entries(c.recipes).filter(([, recipe]) => recipe.cnc_id === id);
    return recipes.find(([, recipe]) => recipe.program_id === setup.program_id && recipe.fixture_id === setup.fixture_id) ?? recipes[0];
  }
  function removeRecipe(key: string) {
    change(n => {
      const recipe = n.config.recipes[key], machine = n.config.cncs[recipe.cnc_id];
      const remaining = Object.entries(n.config.recipes).filter(([id, r]) => id !== key && r.cnc_id === recipe.cnc_id);
      if (!remaining.length) return;
      if (activeRecipe(recipe.cnc_id)?.[0] === key) {
        const other = remaining[0][1];
        machine.initial_setup = { program_id: other.program_id, program_revision: other.program_revision, fixture_id: other.fixture_id, confirmed: true };
      }
      delete n.config.recipes[key];
    });
  }
  async function apply() {
    if (disabled) return;
    setError('');
    const next = structuredClone(draft);
    next.schema_version = 3;
    next.workpieces = {}; next.config.work_orders = {}; next.config.lots = {};
    const used: Record<string, number> = {};
    let serial = 1;
    for (const [index, group] of stock.entries()) {
      if (!Number.isSafeInteger(group.quantity) || group.quantity < 0) { setError('Số phôi ban đầu phải là số nguyên không âm.'); return; }
      const area = next.config.loading_areas[group.area];
      if (!area || !next.config.models[group.model]) { setError('Chọn loại phôi và khu chứa hợp lệ.'); return; }
      const start = used[group.area] ?? 0;
      if (start + group.quantity > area.slot_ids.length) { setError(`Số phôi ban đầu vượt sức chứa ${group.area}.`); return; }
      if (!group.quantity) continue;
      const order = `WO-config-${index + 1}`, lot = `LOT-config-${index + 1}`;
      next.config.work_orders[order] = { model_id: group.model, quantity: group.quantity };
      next.config.lots[lot] = { work_order_id: order };
      for (const slot of area.slot_ids.slice(start, start + group.quantity)) {
        next.workpieces[`w${String(serial++).padStart(3, '0')}`] = { lot_id: lot, quality: 'ok', next_operation: 0,
          location: { certainty: 'known', position: { kind: 'loading_slot', area_id: group.area, slot_id: slot } } };
      }
      used[group.area] = start + group.quantity;
    }
    const programs = new Set([...Object.values(next.config.recipes).map(r => r.program_id), ...Object.values(next.config.cncs).map(m => m.initial_setup.program_id),
      ...Object.values(next.config.cncs).flatMap(m => (m.program_changes ?? []).flatMap(t => [t.from_program, t.to_program]))]);
    const fixtures = new Set([...Object.values(next.config.recipes).map(r => r.fixture_id), ...Object.values(next.config.cncs).map(m => m.initial_setup.fixture_id)]);
    next.config.programs = Object.fromEntries(Object.entries(next.config.programs).filter(([id]) => programs.has(id)));
    next.config.fixtures = Object.fromEntries(Object.entries(next.config.fixtures).filter(([id]) => fixtures.has(id)));
    next.assumptions = [
      'Thông số mô phỏng do người dùng cấu hình; chưa được xác minh từ nhà máy thực tế.',
      `${Object.keys(next.config.cncs).length} CNC, ${Object.keys(next.config.amrs).length} AMR, ${Object.keys(next.workpieces).length} phôi ban đầu; sức chứa khu nạp độc lập với số phôi.`,
      'Full Batch cùng Lot/OP; đổi program theo cấu hình, không tự đổi fixture.',
      'Scheduler dùng bounded enumeration, Top-K ban đầu 12, tối đa 3 CNC và 2 lượt LA; đánh giá lợi ích/thời gian và bounded bypass. Không mô phỏng va chạm vật lý.',
    ];
    const result = await onApply(next);
    if (!result) setError('Chưa áp dụng được cấu hình. Kiểm tra giá trị hoặc xem Nhật ký điều phối.');
  }
  function recipeCells(key: string, recipe: Recipe) {
    return <>
      <td><select aria-label={`OP ${recipe.cnc_id} ${key}`} value={recipe.operation_id} onChange={e => change(n => recipeEdit(n, key, { operation_id: e.target.value }))}>
        {!c.models[recipe.model_id]?.routing.includes(recipe.operation_id) && <option>{recipe.operation_id}</option>}
        {c.models[recipe.model_id]?.routing.map((op, index) => <option key={index}>{op}</option>)}
      </select></td>
      <td><input aria-label={`Program ${recipe.cnc_id} ${key}`} required value={recipe.program_id} onChange={e => change(n => recipeEdit(n, key, { program_id: e.target.value.trim() }))}/></td>
      <td><input aria-label={`Gia công ${recipe.cnc_id} ${key}, giây`} type="number" min={0.001} step={0.001} required value={recipe.cycle_ms / 1000} onChange={e => change(n => recipeEdit(n, key, { cycle_ms: Math.round(Number(e.target.value) * 1000) }))}/></td>
    </>;
  }
  const tabs: { id: ConfigTab; name: string }[] = [
    { id: 'cnc', name: 'CNC' }, { id: 'amr', name: 'AMR' }, { id: 'process', name: 'Quy trình' }, { id: 'timing', name: 'Timing' },
  ];
  return <>
    <form className="configuration-form configuration-editor" onSubmit={e => { e.preventDefault(); void apply(); }}>
      <fieldset disabled={disabled} className="configuration-bar">
        <label>Số CNC<input type="number" min={1} max={64} required value={Object.keys(c.cncs).length} onChange={e => resize('cncs', Number(e.target.value))}/></label>
        <label>Số AMR<input type="number" min={1} max={16} required value={Object.keys(c.amrs).length} onChange={e => resize('amrs', Number(e.target.value))}/></label>
        {stock.map((group, index) => <label key={index}>Phôi ban đầu{stock.length > 1 ? ` · ${group.model} / ${group.area}` : ''}
          <input type="number" min={0} max={2000} required value={group.quantity} onChange={e => setQuantity(index, Number(e.target.value))}/>
        </label>)}
        {Object.entries(c.loading_areas).map(([id, area]) => <label key={id}>Slot {id}<input type="number" min={1} max={2000} required value={area.slot_ids.length} onChange={e => {
          const count = Number(e.target.value); if (integer(count) && count <= 2000) change(n => { n.config.loading_areas[id].slot_ids = ids('s', count); });
        }}/></label>)}
        <label>Nạp phôi<select aria-label="Chế độ nạp phôi" value={loadingMode} disabled={loadingDisabled}
          onChange={e => void onLoadingMode(e.target.value as 'auto' | 'manual')}>
          <option value="auto">Auto</option><option value="manual">Manual</option>
        </select></label>
        <button type="button" onClick={() => setOpen(true)}>Cấu hình chi tiết</button>
        <button className="primary">Áp dụng và Reset</button>
      </fieldset>
      {!open && error && <p className="config-error" role="alert">{error}</p>}
    </form>
    <dialog ref={dialog} className="configuration-dialog configuration-form" aria-labelledby="configuration-title" onClose={() => setOpen(false)} onCancel={() => setOpen(false)} onClick={e => { if (e.target === e.currentTarget) setOpen(false); }}>
      {open && <form onSubmit={e => { e.preventDefault(); void apply(); }}>
        <header className="configuration-heading"><div><h2 id="configuration-title">Cấu hình mô phỏng</h2><p className="small-note">Áp dụng tạo phiên mới với số phôi ban đầu. Reset dùng cấu hình đã áp dụng.</p></div>
          <button type="button" className="icon-button" aria-label="Đóng cấu hình mô phỏng" onClick={() => setOpen(false)}><Icon name="close" size={20}/></button>
        </header>
        <div className="tab-bar" role="tablist" aria-label="Nhóm cấu hình">{tabs.map((item, index) => <button key={item.id} id={`config-tab-${item.id}`} type="button" role="tab" aria-selected={tab === item.id} aria-controls="config-panel" tabIndex={tab === item.id ? 0 : -1} className={tab === item.id ? 'active' : ''} onClick={() => setTab(item.id)} onKeyDown={e => {
          const next = e.key === 'ArrowRight' ? (index + 1) % tabs.length : e.key === 'ArrowLeft' ? (index + tabs.length - 1) % tabs.length : e.key === 'Home' ? 0 : e.key === 'End' ? tabs.length - 1 : null;
          if (next != null) { e.preventDefault(); setTab(tabs[next].id); document.getElementById(`config-tab-${tabs[next].id}`)?.focus(); }
        }}>{item.name}</button>)}</div>
        <div className="configuration-body" id="config-panel" role="tabpanel" aria-labelledby={`config-tab-${tab}`}>
        <fieldset disabled={disabled} className="configuration-fields">
          {tab === 'cnc' && <>
            <div className="table-scroll"><table className="config-table"><thead><tr><th>CNC</th><th>Cavity</th><th>OP</th><th>Program</th><th>Gia công (giây)</th></tr></thead><tbody>
              {Object.entries(c.cncs).map(([id, machine]) => {
                const active = activeRecipe(id);
                return <tr key={id}><th scope="row">{id}</th><td><input aria-label={`Cavity ${id}`} type="number" min={1} max={64} required value={machine.cavity_ids.length} onChange={e => setCavities(id, Number(e.target.value))}/></td>
                  {active ? recipeCells(...active) : <td colSpan={3}>Chưa có recipe</td>}
                </tr>;
              })}
            </tbody></table></div>
            <p className="small-note">OP, program và thời gian hiển thị theo setup ban đầu. Đổi cavity cập nhật toàn bộ recipe và fixture của máy trong cấu hình mới.</p>
            <details className="config-advanced"><summary>Nâng cao: công đoạn hỗ trợ, setup và chuyển program</summary>
              <h3>Công đoạn hỗ trợ</h3>
              <div className="table-scroll"><table className="config-table"><thead><tr><th>CNC / Loại phôi</th><th>OP</th><th>Program</th><th>Gia công (giây)</th><th></th></tr></thead><tbody>
                {Object.entries(c.recipes).map(([key, recipe]) => <tr key={key}><th scope="row">{recipe.cnc_id} / {recipe.model_id}</th>{recipeCells(key, recipe)}<td>
                  <button type="button" disabled={Object.values(c.recipes).filter(r => r.cnc_id === recipe.cnc_id).length <= 1} onClick={() => removeRecipe(key)}>Bỏ</button>
                </td></tr>)}
              </tbody></table></div>
              <h3>Setup ban đầu</h3>
              <div className="table-scroll"><table className="config-table"><thead><tr><th>CNC</th><th>Setup</th><th>Thao tác</th></tr></thead><tbody>
                {Object.entries(c.cncs).map(([id, machine]) => {
                  const recipes = Object.entries(c.recipes).filter(([, recipe]) => recipe.cnc_id === id);
                  return <tr key={id}><th scope="row">{id}</th><td><select aria-label={`Setup ban đầu ${id}`} value={activeRecipe(id)?.[0] ?? ''} onChange={e => change(n => {
                    const recipe = n.config.recipes[e.target.value];
                    n.config.cncs[id].initial_setup = { program_id: recipe.program_id, program_revision: recipe.program_revision, fixture_id: recipe.fixture_id, confirmed: true };
                  })}>{recipes.map(([key, recipe]) => <option key={key} value={key}>{recipe.model_id} / {recipe.operation_id} / {recipe.program_id}</option>)}</select></td><td><div className="action-buttons">
                    <button type="button" disabled={!recipes.length} onClick={() => change(n => {
                      let serial = 1; while (n.config.recipes[`recipe-${id}-${serial}`]) serial++;
                      n.config.recipes[`recipe-${id}-${serial}`] = structuredClone(recipes[0][1]);
                    })}>Thêm công đoạn</button>
                    <button type="button" onClick={() => change(n => {
                      const programs = [...new Set(recipes.map(([, recipe]) => recipe.program_id))];
                      n.config.cncs[id].program_changes ??= [];
                      n.config.cncs[id].program_changes.push({ from_program: machine.initial_setup.program_id, to_program: programs.find(program => program !== machine.initial_setup.program_id) ?? machine.initial_setup.program_id, duration_ms: 5000 });
                    })}>Thêm chuyển program</button>
                  </div></td></tr>;
                })}
              </tbody></table></div>
              <h3>Chuyển program</h3>
              <div className="table-scroll"><table className="config-table"><thead><tr><th>CNC</th><th>Từ program</th><th>Đến program</th><th>Giây</th><th></th></tr></thead><tbody>
                {Object.entries(c.cncs).flatMap(([id, machine]) => (machine.program_changes ?? []).map((transition, index) => <tr key={`${id}-${index}`}><th scope="row">{id}</th>
                  {(['from_program', 'to_program'] as const).map(field => <td key={field}><select aria-label={`${id} ${field} ${index + 1}`} value={transition[field]} onChange={e => change(n => { n.config.cncs[id].program_changes[index][field] = e.target.value; })}>{Object.keys(c.programs).map(program => <option key={program}>{program}</option>)}</select></td>)}
                  <td><input aria-label={`Thời gian chuyển program ${id} ${index + 1}, giây`} type="number" min={0.001} step={0.001} required value={transition.duration_ms / 1000} onChange={e => change(n => { n.config.cncs[id].program_changes[index].duration_ms = Math.round(Number(e.target.value) * 1000); })}/></td>
                  <td><button type="button" onClick={() => change(n => { n.config.cncs[id].program_changes.splice(index, 1); })}>Bỏ</button></td>
                </tr>))}
              </tbody></table></div>
              <p className="small-note">Khai báo từng chiều chuyển program. Chỉ đổi khi máy trống và cùng fixture phù hợp.</p>
            </details>
          </>}
          {tab === 'amr' && <div className="table-scroll"><table className="config-table"><thead><tr><th>AMR</th><th>Sức chứa (phôi)</th><th>Chạy rỗng tới nguồn (giây)</th><th>Payload nhiều Model/OP</th></tr></thead><tbody>
            {Object.entries(c.amrs).map(([id, amr]) => <tr key={id}><th scope="row">{id}</th>
              <td><input aria-label={`Sức chứa ${id}`} type="number" min={1} max={64} required value={amr.slot_ids.length} onChange={e => { const count = Number(e.target.value); if (integer(count) && count <= 64) change(n => { n.config.amrs[id].slot_ids = ids('a', count); }); }}/></td>
              <td><input aria-label={`Chạy rỗng ${id}, giây`} type="number" min={0.001} step={0.001} required value={amr.empty_travel_ms / 1000} onChange={e => change(n => { n.config.amrs[id].empty_travel_ms = Math.round(Number(e.target.value) * 1000); })}/></td>
              <td><input aria-label={`Payload nhiều Model/OP ${id}`} type="checkbox" checked={amr.allow_mixed_payload} onChange={e => change(n => { n.config.amrs[id].allow_mixed_payload = e.target.checked; })}/></td>
            </tr>)}
          </tbody></table></div>}
          {tab === 'process' && <>
            <h3>Trả phôi dư</h3>
            {Object.entries(c.loading_areas).map(([id, area]) => <label key={id}>Đặt phôi dư tại {id} (giây/phôi)<input type="number" min={0.001} step={0.001} value={area.cargo_place_ms / 1000} onChange={e => change(n => { n.config.loading_areas[id].cargo_place_ms = Math.round(Number(e.target.value) * 1000); })}/></label>)}
            <h3>Phôi ban đầu</h3>
            <p className="small-note">Thay đổi lượng phôi tại Loading Area cho phiên mới, sau đó chọn Áp dụng và Reset.</p>
            <div className="table-scroll"><table className="config-table"><thead><tr><th>Loại phôi</th><th>Loading Area</th><th>Số phôi ban đầu</th></tr></thead><tbody>
              {stock.map((group, index) => <tr key={index}><th scope="row">{group.model}</th>
                <td><select aria-label={`Loading Area cho ${group.model} nhóm ${index + 1}`} value={group.area} onChange={e => { setStock(previous => previous.map((g, i) => i === index ? { ...g, area: e.target.value } : g)); setError(''); }}>{Object.keys(c.loading_areas).map(area => <option key={area}>{area}</option>)}</select></td>
                <td><input aria-label={`Số phôi ban đầu ${group.model} tại ${group.area}`} type="number" min={0} max={2000} required value={group.quantity} onChange={e => setQuantity(index, Number(e.target.value))}/></td>
              </tr>)}
            </tbody></table></div>
            <h3>Quy trình gia công</h3>
            <div className="table-scroll"><table className="config-table"><thead><tr><th>Loại phôi</th><th>OP theo thứ tự</th></tr></thead><tbody>
              {Object.entries(c.models).map(([model, data]) => <tr key={model}><th scope="row">{model}</th><td><input aria-label={`Quy trình ${model}`} required defaultValue={data.routing.join(', ')} onBlur={e => {
                const routing = e.target.value.split(',').map(value => value.trim()).filter(Boolean);
                change(n => { n.config.models[model].routing = routing; });
              }}/></td></tr>)}
            </tbody></table></div>
            <p className="small-note">Nhập OP ngăn cách bằng dấu phẩy, theo thứ tự gia công.</p>
          </>}
          {tab === 'timing' && <>
            <div className="table-scroll"><table className="config-table"><thead><tr><th>AMR</th><th>Tuyến</th><th>Di chuyển (giây)</th><th>Lấy/phôi (giây)</th><th>Đặt/phôi (giây)</th></tr></thead><tbody>
              {c.transport_timings.map((timing, index) => <tr key={index}><th scope="row">{timing.amr_id}</th><td>{timing.source.id} → {timing.destination.id}</td>
                {(['travel_ms', 'pick_ms', 'place_ms'] as const).map(field => <td key={field}><input aria-label={`${timing.amr_id} ${timing.source.id} đến ${timing.destination.id}, ${field}, giây`} type="number" min={0.001} step={0.001} required value={timing[field] / 1000} onChange={e => change(n => { n.config.transport_timings[index][field] = Math.round(Number(e.target.value) * 1000); })}/></td>)}
              </tr>)}
            </tbody></table></div>
            <details className="config-advanced"><summary>Nâng cao: tạo tuyến còn thiếu</summary>
              <div className="config-timing-defaults">{(['travel_ms', 'pick_ms', 'place_ms'] as const).map((field, index) => <label key={field}>{['Di chuyển', 'Lấy/phôi', 'Đặt/phôi'][index]} (giây)<input type="number" min={0.001} step={0.001} required value={routeDefaults[field] / 1000} onChange={e => setRouteDefaults(previous => ({ ...previous, [field]: Math.round(Number(e.target.value) * 1000) }))}/></label>)}</div>
              <button type="button" onClick={() => change(n => { fillRoutes(n.config); n.schema_version = 3; })}>Tạo tuyến còn thiếu</button>
              <p className="small-note">Dùng các giá trị trên cho tuyến mới và thiết bị mới; giữ nguyên tuyến đã có.</p>
            </details>
          </>}
        </fieldset>
        </div>
        <footer className="configuration-footer">
          {error && <p className="config-error" role="alert">{error}</p>}
          <button type="button" onClick={() => setOpen(false)}>Đóng</button>
          <button className="primary" disabled={disabled}>Áp dụng và Reset</button>
        </footer>
      </form>}
    </dialog>
  </>;
}
