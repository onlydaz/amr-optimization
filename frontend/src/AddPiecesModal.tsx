import { useEffect, useRef, useState } from 'react';
import type { Interaction, Snapshot } from './types';
import { ownedMembers, Icon } from './ui';

export default function AddPiecesModal({ snapshot, areaId, disabled, send, onClose }: {
  snapshot: Snapshot; areaId: string; disabled: boolean;
  send: (action: Interaction) => Promise<Snapshot | null>; onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const sending = useRef(false);
  const [quantity, setQuantity] = useState(1);
  const [operation, setOperation] = useState(0);
  const [failed, setFailed] = useState(false);
  const { config, state } = snapshot.report;
  // Same internal material/routing choice as the admission transaction.
  const lot = config.lots[Object.keys(config.lots).sort()[0]];
  const initialModelId = lot ? config.work_orders[lot.work_order_id].model_id : Object.keys(config.models).sort()[0];
  const [modelId, setModelId] = useState(initialModelId);
  const routing = config.models[modelId]?.routing ?? [];
  const unavailable = new Set<string>();
  for (const piece of Object.values(state.workpieces)) {
    const position = piece.location.position ?? piece.location.last_confirmed;
    if (position?.kind === 'loading_slot' && position.area_id === areaId && position.slot_id) unavailable.add(position.slot_id);
  }
  for (const home of Object.values(state.cargo_origins)) { if (home.area_id === areaId && home.slot_id) unavailable.add(home.slot_id); }
  for (const batchId of Object.keys(state.batches)) {
    for (const member of ownedMembers(state, batchId)) {
      if (member.return_slot.area_id === areaId && member.return_slot.slot_id) unavailable.add(member.return_slot.slot_id);
    }
  }
  const available = config.loading_areas[areaId].slot_ids.filter(slot => !unavailable.has(slot)).length;
  useEffect(() => { if (!dialog.current?.open) dialog.current?.showModal(); }, []);

  async function submit() {
    if (disabled || sending.current) return;
    sending.current = true;
    setFailed(false);
    try {
      const result = await send({ kind: 'add_pieces', area_id: areaId, quantity, next_operation: operation, model_id: modelId });
      if (result) onClose();
      else setFailed(true);
    } finally { sending.current = false; }
  }
  return <dialog ref={dialog} className="add-pieces-dialog configuration-form" aria-labelledby="add-pieces-title" onClose={onClose}>
    <form onSubmit={event => { event.preventDefault(); void submit(); }}>
      <header className="configuration-heading"><h2 id="add-pieces-title">Thêm phôi vào {areaId}</h2>
        <button type="button" className="icon-button" aria-label="Đóng" onClick={onClose}><Icon name="close" size={20}/></button>
      </header>
      <div className="configuration-body"><fieldset className="configuration-fields" disabled={disabled}>
        <p className="small-note">{modelId} · {available} chỗ trống. Sức chứa được kiểm tra lại khi thêm.</p>
        <label>Model<select value={modelId} onChange={e => { setModelId(e.target.value); setOperation(0); }}>{Object.keys(config.models).map(id => <option key={id}>{id}</option>)}</select></label>
        <label>Số lượng<input autoFocus type="number" min={1} max={available} step={1} required value={quantity} onChange={event => { setQuantity(Number(event.target.value)); setFailed(false); }}/></label>
        <label>OP tiếp theo<select required value={operation} onChange={event => { setOperation(Number(event.target.value)); setFailed(false); }}>
          {routing.map((op, index) => <option key={index} value={index}>{index + 1}. {op}</option>)}
        </select></label>
        {failed && <p className="config-error" role="alert">Chưa thêm được phôi. Kiểm tra số chỗ trống hoặc xem Nhật ký điều phối.</p>}
      </fieldset></div>
      <footer className="configuration-footer"><button type="button" onClick={onClose}>Đóng</button>
        <button className="primary" disabled={disabled || available === 0 || !routing.length}>Thêm phôi</button>
      </footer>
    </form>
  </dialog>;
}
