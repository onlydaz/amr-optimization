import type { Interaction, Snapshot } from './types';
import { position, Status } from './ui';

export type Selection = { kind: 'cnc' | 'amr' | 'loading_area' | 'piece'; id: string };

export default function InteractionControls({ snapshot, selection, disabled, send }: {
  snapshot: Snapshot; selection: Selection; disabled: boolean;
  send: (action: Interaction) => Promise<Snapshot | null>;
}) {
  const { state, config } = snapshot.report;
  const { kind, id } = selection;
  const input = (action: Interaction) => void send(action);
  const piece = kind === 'piece' ? state.workpieces[id] : undefined;
  const pieceModel = piece ? config.work_orders[config.lots[piece.lot_id].work_order_id].model_id : null;
  const uncertain = kind === 'cnc' ? state.cncs[id].needs_reconciliation : kind === 'amr' ? state.amrs[id].needs_reconciliation : false;

  return <div className="interaction-controls">
    {kind === 'cnc' && <>
      <details><summary>Xác nhận setup khi CNC trống</summary>
        <p className="small-note">Chỉ dùng khi đã xác nhận program và fixture thực tế. CNC không được giữ batch hoặc task.</p>
        {Object.entries(config.recipes).filter(([, r]) => r.cnc_id === id).map(([recipeId, recipe]) => <button key={recipeId} disabled={disabled || state.cncs[id].production !== 'ready' || uncertain}
          onClick={() => input({ kind: 'confirm_setup', cnc_id: id, recipe_id: recipeId })}>{recipe.operation_id} / {recipe.program_id} / {recipe.fixture_id}</button>)}
      </details>
      <details><summary>Mô phỏng sự cố</summary><div className="action-buttons">
        <button disabled={disabled} onClick={() => input({ kind: 'input', action: { kind: 'cnc_health', cnc_id: id, online: true, alarm: true, interlock: false } })}>Dừng máy</button>
        <button disabled={disabled} onClick={() => input({ kind: 'input', action: { kind: 'cnc_health', cnc_id: id, online: false, alarm: false, interlock: true } })}>Ngắt kết nối</button>
        <button disabled={disabled} onClick={() => input({ kind: 'input', action: { kind: 'cnc_health', cnc_id: id, online: true, alarm: false, interlock: true } })}>Khôi phục tín hiệu</button>
      </div></details>
    </>}
    {kind === 'amr' && <>
      <button disabled={disabled} onClick={() => input({ kind: 'amr_busy', amr_id: id, busy: !state.amrs[id].manually_busy })}>{state.amrs[id].manually_busy ? 'Cho xe sẵn sàng' : 'Cho xe bận'}</button>
      <details><summary>Mô phỏng sự cố</summary><div className="action-buttons">
        <button disabled={disabled} onClick={() => input({ kind: 'input', action: { kind: 'amr_health', amr_id: id, online: false, fault: true } })}>Ngắt kết nối / báo lỗi</button>
        <button disabled={disabled} onClick={() => input({ kind: 'input', action: { kind: 'amr_health', amr_id: id, online: true, fault: false } })}>Khôi phục tín hiệu</button>
      </div></details>
    </>}
    {piece && pieceModel && <>
      <Status value={piece.quality}/>
      <dl className="properties"><dt>Loại phôi</dt><dd>{pieceModel}</dd><dt>Công đoạn tiếp</dt><dd>{config.models[pieceModel].routing[piece.next_operation] ?? 'Đã gia công xong'}</dd>
        <dt>Vị trí</dt><dd>{piece.location.certainty === 'exited' ? 'Đã xuất' : piece.location.certainty === 'known' ? position(piece.location.position) : 'Chưa xác định'}</dd></dl>
      <p className="small-note">Chọn máy trên sơ đồ để yêu cầu chuyển phôi.</p>
      <details><summary>Thông tin kỹ thuật</summary><dl className="properties"><dt>Lô</dt><dd>{piece.lot_id}</dd><dt>Vị trí lần cuối</dt><dd>{position(piece.location.position ?? piece.location.last_confirmed)}</dd></dl></details>
    </>}
    {uncertain && <p className="small-note">Cần đối chiếu thiết bị trước khi chạy tiếp. Có thể Reset để bắt đầu lại.</p>}
  </div>;
}
