import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent, PointerEvent, ReactNode } from 'react';
import type { Endpoint, Interaction, Piece, Position, Snapshot } from './types';
import InteractionControls, { type Selection } from './InteractionControls';
import AddPiecesModal from './AddPiecesModal';
import { amrDrawingLayout, CycleIndicator, MovingFleet } from './FactoryMotion';
import { useSimulationClock } from './useSimulationClock';
import { activeBatch, activeTask, currentBatch, ownedMembers, Icon, label, modelColor, position, Status, taskAction, time, WorkpieceGlyph } from './ui';

type Node = { x: number; y: number; width: number; height: number };
const floorSpacing = {
  margin: 6, machineGap: 20, machineWidth: 380, machineHeight: 220,
  roadGap: 22, roadPadding: 24, roadVerticalPadding: 12, amrLaneGap: 12,
  roadOverhang: 24, loadingGap: 72,
};
const viewportPadding = 4;
const loadingLayout = {
  width: 280, baseHeight: 162, padding: 20, pitch: 40, slotSize: 34,
  firstSlotY: 94, buttonHeight: 36,
};
const loadingColumns = (width: number) => Math.max(1, Math.floor((width - loadingLayout.padding * 2) / loadingLayout.pitch));
const shorten = (value: string, limit: number) => value.length > limit ? `${value.slice(0, limit - 1)}…` : value;

export function cncStatus(cnc: Snapshot['report']['state']['cncs'][string]) {
  return cnc.needs_reconciliation ? 'unknown' : !cnc.online || cnc.alarm || !cnc.interlock ? 'blocked' : cnc.production;
}
function pieceModel(snapshot: Snapshot, piece: Piece) {
  const c = snapshot.report.config;
  const model = c.work_orders[c.lots[piece.lot_id].work_order_id].model_id;
  return { model, op: c.models[model].routing[piece.next_operation] ?? 'Đã gia công xong' };
}

/** Shared drawing coordinates keep handling animations aligned with the visible slots. */
function cavityLayout(node: Node, count: number) {
  let columns = 1, best = Infinity;
  for (let candidate = 1; candidate <= Math.max(1, count); candidate++) {
    const rows = Math.ceil(Math.max(1, count) / candidate);
    if (candidate < rows) continue;
    const score = Math.abs(candidate / rows - 1.4) + (candidate * rows - count) / Math.max(1, count) * 3;
    if (score < best) { best = score; columns = candidate; }
  }
  const rows = Math.ceil(Math.max(1, count) / columns);
  const pitch = Math.min(38, (node.width - 48) / columns, 85 / rows);
  const radius = pitch * 0.43;
  return { radius, point: (index: number) => ({
    x: node.x + node.width / 2 + (index % columns - (columns - 1) / 2) * pitch,
    y: node.y + 114.5 + (Math.floor(index / columns) - (rows - 1) / 2) * pitch,
  }) };
}
function loadingPoint(node: Node, index: number) {
  const columns = loadingColumns(node.width);
  return { x: node.x + (node.width - (columns - 1) * loadingLayout.pitch) / 2 + index % columns * loadingLayout.pitch,
    y: node.y + loadingLayout.firstSlotY + Math.floor(index / columns) * loadingLayout.pitch };
}

function floorLayout(cncIds: string[], areaIds: string[], areaSlots: number[], amrCount: number, dockPitch: number) {
  const { margin, machineGap: gap, machineWidth: nodeWidth, machineHeight: nodeHeight, roadGap, roadPadding, roadOverhang, loadingGap } = floorSpacing;
  const areaWidth = loadingLayout.width;
  const machineX = margin + (areaIds.length ? areaWidth + loadingGap : 0) + roadOverhang;
  const half = Math.ceil(cncIds.length / 2);
  const columns = Math.max(1, Math.min(Math.max(half, 1), Math.ceil(Math.sqrt(cncIds.length))));
  const rows = Math.max(1, Math.ceil(half / columns));
  const bankHeight = rows * nodeHeight + (rows - 1) * gap;
  const coreWidth = columns * nodeWidth + (columns - 1) * gap;
  const roadWidth = coreWidth + roadOverhang * 2;
  const dockWidth = 156;
  const dockColumns = Math.max(1, Math.floor((roadWidth - roadPadding * 2) / dockWidth));
  const dockRows = Math.max(1, Math.ceil(amrCount / dockColumns));
  const lanes = Math.max(1, areaIds.length) * dockRows;
  const aisleHeight = lanes * dockPitch - floorSpacing.amrLaneGap + floorSpacing.roadVerticalPadding * 2;
  const areaColumns = loadingColumns(areaWidth);
  const areaHeights = areaSlots.map(count => loadingLayout.baseHeight + Math.ceil(count / areaColumns) * loadingLayout.pitch);
  const areasHeight = areaHeights.reduce((sum, n) => sum + n, 0) + Math.max(0, areaIds.length - 1) * gap;
  const lowerBank = cncIds.length > half;
  const machineHeight = bankHeight * (lowerBank ? 2 : 1) + aisleHeight + roadGap * (lowerBank ? 2 : 1);
  const height = Math.max(machineHeight, areasHeight) + margin * 2;
  const aisleY = (height - machineHeight) / 2 + bankHeight + roadGap + aisleHeight / 2;
  const road = { x: machineX - roadOverhang, y: aisleY - aisleHeight / 2, width: roadWidth, height: aisleHeight };
  const width = road.x + road.width + margin;
  const nodes = new Map<string, Node>();
  cncIds.forEach((id, index) => {
    const bottom = index >= half;
    const slot = bottom ? index - half : index;
    const row = Math.floor(slot / columns);
    nodes.set(`cnc:${id}`, { x: machineX + slot % columns * (nodeWidth + gap),
      y: bottom ? road.y + road.height + roadGap + row * (nodeHeight + gap) : road.y - roadGap - bankHeight + row * (nodeHeight + gap),
      width: nodeWidth, height: nodeHeight });
  });
  let areaY = (height - areasHeight) / 2;
  areaIds.forEach((id, index) => {
    nodes.set(`loading_area:${id}`, { x: margin, y: areaY, width: areaWidth, height: areaHeights[index] });
    areaY += areaHeights[index] + gap;
  });
  return { width, height, aisleY, road, dockColumns, dockRows, dockWidth, lanes, nodes };
}

export default function FactoryView({ snapshot, onTrack, onInteract, disabled, stale, pollMs, footerActions }: {
  snapshot: Snapshot; onTrack: (query: string, tab: string) => void;
  onInteract: (action: Interaction) => Promise<Snapshot | null>; disabled: boolean; stale: boolean; pollMs: number;
  footerActions: ReactNode;
}) {
  const [selection, setSelection] = useState<Selection | null>(null);
  const [admissionArea, setAdmissionArea] = useState<string | null>(null);
  const [zoom, setZoom] = useState<number | null>(null);
  const [selectedPieces, setSelectedPieces] = useState<string[]>([]);
  const [bounds, setBounds] = useState({ width: 0, height: 0 });
  const viewport = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number; left: number; top: number } | null>(null);
  const pieceDrag = useRef<{ id: string; x: number; y: number; moved: boolean } | null>(null);
  const suppressPieceClick = useRef(false);
  const { state, config } = snapshot.report;
  const cncIds = Object.keys(state.cncs), amrIds = Object.keys(state.amrs), areaIds = Object.keys(config.loading_areas);
  const areaSlots = areaIds.map(id => config.loading_areas[id].slot_ids.length);
  const vehicleHeight = Math.max(amrDrawingLayout(0).footprintHeight,
    ...amrIds.map(id => amrDrawingLayout(config.amrs[id].slot_ids.length).footprintHeight));
  const dockPitch = vehicleHeight + floorSpacing.amrLaneGap;
  const layout = useMemo(() => floorLayout(cncIds, areaIds, areaSlots, amrIds.length, dockPitch),
    [cncIds.join('\0'), areaIds.join('\0'), areaSlots.join(','), amrIds.length, dockPitch]);
  const inset = viewportPadding * 2;
  const fit = Math.min(Math.max(1, bounds.width - inset) / layout.width,
    Math.max(1, bounds.height - inset) / layout.height);
  const scale = zoom ?? fit;
  const canPan = layout.width * scale + inset > bounds.width + 1 || layout.height * scale + inset > bounds.height + 1;
  const pieces = Object.entries(state.workpieces);
  const trips = Object.entries(state.tasks).filter(([, t]) => t.kind.kind === 'transport' && activeTask(t.status));
  const clock = useSimulationClock(snapshot, stale, pollMs);
  const manual = state.loading_mode === 'manual';
  const batchFor = (id: string) => currentBatch(state, id);
  const homeFor = (id: string) => state.cargo_origins[id] ?? batchFor(id)?.[1].members.find(m => m.workpiece_id === id)?.return_slot;
  const pieceAvailable = (id: string) => {
    const batch = batchFor(id);
    return (!batch || batch[1].phase === 'loading') && !Object.values(state.tasks).some(t => activeTask(t.status) &&
      (t.kind.kind !== 'transport' ? !!batch && t.batch_id === batch[0]
        : t.kind.movements?.some(m => m.stage !== 'placed' && (m.workpiece_id === id || (!!batch && m.batch_id === batch[0])))));
  };
  const positionKey = (p: Position) => `${p.kind}:${p.area_id ?? p.amr_id}:${p.slot_id}`;
  const homes = new Set(Object.keys(state.batches).flatMap(id => ownedMembers(state, id).map(m => positionKey(m.return_slot))));
  Object.values(state.cargo_origins).forEach(home => homes.add(positionKey(home)));
  const atPosition = (a: Position, b: Position) => a.kind === b.kind && a.area_id === b.area_id && a.amr_id === b.amr_id && a.slot_id === b.slot_id;
  const occupied = (destination: Position) => pieces.some(([, p]) => p.location.certainty !== 'exited' && [p.location.position, p.location.last_confirmed].some(v => v && atPosition(v, destination)));
  const loadingAvailable = (id: string) => {
    const a = state.amrs[id];
    return a.online && !a.fault && !a.needs_reconciliation && !a.manually_busy && a.endpoint?.kind === 'loading_area' && !Object.values(state.tasks).some(t => t.kind.amr_id === id && activeTask(t.status));
  };
  function transferAmr(id: string, destination: Position) {
    const source = state.workpieces[id]?.location;
    if (disabled || !manual || source?.certainty !== 'known' || !source.position || !pieceAvailable(id) || occupied(destination)) return null;
    const from = source.position;
    const amrId = destination.kind === 'amr_slot' ? destination.amr_id : from.kind === 'amr_slot' ? from.amr_id : undefined;
    if (!amrId || !loadingAvailable(amrId)) return null;
    const area = state.amrs[amrId].endpoint!.id;
    if (from.kind === 'amr_slot') {
      const home = homeFor(id);
      return destination.kind === 'loading_slot' && destination.area_id === area && home && atPosition(home, destination) ? amrId : null;
    }
    if (from.kind !== 'loading_slot' || from.area_id !== area || destination.kind !== 'amr_slot' || (homes.has(positionKey(from)) && !atPosition(homeFor(id) ?? { kind: 'none' }, from))) return null;
    if (!config.amrs[amrId].allow_mixed_payload) {
      const signature = pieceModel(snapshot, state.workpieces[id]);
      if (pieces.some(([, p]) => p.location.certainty === 'known' && p.location.position?.amr_id === amrId && (pieceModel(snapshot, p).model !== signature.model || p.next_operation !== state.workpieces[id].next_operation))) return null;
    }
    return amrId;
  }
  async function transfer(id: string, destination: Position) {
    const amrId = transferAmr(id, destination);
    if (!amrId) return;
    const source = state.workpieces[id].location.position!;
    if (await onInteract({ kind: 'move_manual_piece', amr_id: amrId, workpiece_id: id, source, destination })) setSelectedPieces([]);
  }
  function choosePiece(id: string) {
    if (suppressPieceClick.current) { suppressPieceClick.current = false; return; }
    if (manual) setSelectedPieces(old => old[0] === id ? [] : [id]);
    else choose('piece', id);
  }
  function pieceEvents(id: string) {
    const source = state.workpieces[id]?.location;
    const movable = !disabled && manual && pieceAvailable(id) && source?.certainty === 'known' && (source.position?.kind === 'loading_slot' || source.position?.kind === 'amr_slot');
    return {
      onPointerDown: (e: PointerEvent<SVGGElement>) => {
        if (!movable || e.button !== 0) return;
        e.stopPropagation(); suppressPieceClick.current = false;
        pieceDrag.current = { id, x: e.clientX, y: e.clientY, moved: false };
        e.currentTarget.setPointerCapture(e.pointerId);
      },
      onPointerMove: (e: PointerEvent<SVGGElement>) => {
        const moving = pieceDrag.current;
        if (moving && !moving.moved && Math.hypot(e.clientX - moving.x, e.clientY - moving.y) > 4) { moving.moved = true; setSelectedPieces([id]); }
      },
      onPointerUp: (e: PointerEvent<SVGGElement>) => {
        const moving = pieceDrag.current; pieceDrag.current = null;
        if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
        if (!moving?.moved) return;
        e.stopPropagation(); suppressPieceClick.current = true;
        setTimeout(() => { suppressPieceClick.current = false; }, 0);
        const target = document.elementFromPoint(e.clientX, e.clientY)?.closest('[data-manual-destination], [data-manual-return-area]');
        const destination = target?.getAttribute('data-manual-destination');
        if (destination) void transfer(moving.id, JSON.parse(destination) as Position);
        else {
          const home = homeFor(moving.id);
          if (home && home.area_id === target?.getAttribute('data-manual-return-area')) void transfer(moving.id, home);
        }
      },
      onPointerCancel: () => { pieceDrag.current = null; },
    };
  }
  const validDestination = (destination: Position) => selectedPieces.length === 1 && !!transferAmr(selectedPieces[0], destination);
  function destinationEvents(destination: Position) {
    const valid = validDestination(destination);
    return {
      'data-manual-destination': JSON.stringify(destination), role: 'button', tabIndex: valid ? 0 : -1,
      'aria-label': position(destination), 'aria-disabled': !valid,
      onClick: (e: MouseEvent<SVGElement>) => { e.stopPropagation(); if (valid) void transfer(selectedPieces[0], destination); },
      onKeyDown: (e: KeyboardEvent<SVGElement>) => { if (valid && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); e.stopPropagation(); void transfer(selectedPieces[0], destination); } },
    };
  }

  useLayoutEffect(() => {
    const element = viewport.current;
    if (!element) return;
    let previousWidth = 0, previousHeight = 0;
    const update = () => {
      // Observe the actual viewport, independent of SVG size and zoom scrollbars.
      const { width, height } = element.getBoundingClientRect();
      if (width === previousWidth && height === previousHeight) return;
      previousWidth = width; previousHeight = height;
      setBounds({ width, height });
      setZoom(null);
      element.scrollTo({ left: 0, top: 0 });
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  function choose(kind: Selection['kind'], id: string) {
    setZoom(null);
    viewport.current?.scrollTo({ left: 0, top: 0 });
    setSelection({ kind, id });
    setSelectedPieces(kind === 'piece' ? [id] : []);
  }
  function nodeFor(p: Position) {
    return layout.nodes.get(p.kind === 'cnc_cavity' ? `cnc:${p.cnc_id}` : `loading_area:${p.area_id}`);
  }
  function endpointPoint(endpoint: Endpoint, amrId: string) {
    const node = layout.nodes.get(`${endpoint.kind}:${endpoint.id}`);
    if (!node) return { x: 20, y: layout.aisleY };
    if (endpoint.kind === 'loading_area') {
      const index = amrIds.indexOf(amrId);
      const lane = areaIds.indexOf(endpoint.id) * layout.dockRows + Math.floor(index / layout.dockColumns);
      return { x: layout.road.x + floorSpacing.roadPadding + layout.dockWidth / 2 + index % layout.dockColumns * layout.dockWidth,
        y: layout.aisleY + (lane - (layout.lanes - 1) / 2) * dockPitch };
    }
    return { x: node.x + node.width / 2, y: layout.aisleY };
  }
  function positionPoint(p: Position) {
    const node = nodeFor(p);
    if (!node) return null;
    if (p.kind === 'cnc_cavity') {
      const cavities = config.cncs[p.cnc_id!].cavity_ids;
      return cavityLayout(node, cavities.length).point(cavities.indexOf(p.cavity_id!));
    }
    if (p.kind === 'loading_slot') return loadingPoint(node, config.loading_areas[p.area_id!].slot_ids.indexOf(p.slot_id!));
    return null;
  }
  function pieceToken(id: string, x: number, y: number, radius = 11) {
    if (Object.values(snapshot.report.motions).some(m => m.phase === 'picking' && m.workpiece_id === id)) return null;
    const piece = state.workpieces[id];
    return <g key={id} {...pieceEvents(id)} role="button" tabIndex={0} className="workpiece-token" aria-label={`Phôi ${id}, ${label(piece.quality)}`}
      onClick={e => { e.stopPropagation(); choosePiece(id); }} onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); e.stopPropagation(); choosePiece(id); } }}>
      <WorkpieceGlyph snapshot={snapshot} piece={piece} id={id} x={x} y={y} radius={radius} selected={selectedPieces.includes(id)}/>
    </g>;
  }
  const isSelected = (kind: string, id: string) => selection?.kind === kind && selection.id === id;
  const activate = (kind: Selection['kind'], id: string) => ({
    role: 'button', tabIndex: 0, onClick: () => choose(kind, id),
    onKeyDown: (e: KeyboardEvent<SVGGElement>) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); choose(kind, id); } },
  });

  return <div className={`factory-workspace ${selection ? 'has-drawer' : ''}`}>
    <div className={`floor-viewport ${canPan ? 'can-pan' : ''}`} ref={viewport} tabIndex={0} aria-label="Bố trí thiết bị"
      onPointerDown={e => {
        if (!canPan || e.button !== 0 || (e.target as Element).closest('[role="button"]')) return;
        drag.current = { x: e.clientX, y: e.clientY, left: e.currentTarget.scrollLeft, top: e.currentTarget.scrollTop };
        e.currentTarget.setPointerCapture(e.pointerId);
      }} onPointerMove={e => {
        if (!drag.current) return;
        e.currentTarget.scrollLeft = drag.current.left - e.clientX + drag.current.x;
        e.currentTarget.scrollTop = drag.current.top - e.clientY + drag.current.y;
      }} onPointerUp={e => { drag.current = null; if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId); }}
      onPointerCancel={() => { drag.current = null; }}>
      <div className="floor-drawing" style={{ padding: viewportPadding, width: Math.max(bounds.width, layout.width * scale + inset), height: Math.max(bounds.height, layout.height * scale + inset) }}>
        <svg className="floor-svg" viewBox={`0 0 ${layout.width} ${layout.height}`} preserveAspectRatio="xMidYMid meet" width={layout.width * scale} height={layout.height * scale} role="group" aria-label="Bố trí thiết bị">
          <defs>
            <pattern id="floor-grid" width="24" height="24" patternUnits="userSpaceOnUse"><circle cx="1" cy="1" r="0.7" fill="#d5d7dc"/></pattern>
            <linearGradient id="machine-metal" x2="0" y2="1"><stop stopColor="#ffffff"/><stop offset="1" stopColor="#e1e3e7"/></linearGradient>
          </defs>
          <rect width={layout.width} height={layout.height} fill="url(#floor-grid)"/>
          <rect {...layout.road} rx="16" className="transport-aisle"/>
          <path d={`M${layout.road.x + floorSpacing.roadPadding} ${layout.aisleY}H${layout.road.x + layout.road.width - floorSpacing.roadPadding}`} className="aisle-marking"/>
          {trips.filter(([, task]) => selection && (selection.id === task.kind.amr_id || task.kind.movements?.some(m => m.source.cnc_id === selection.id || m.destination.cnc_id === selection.id))).map(([id, task]) => {
            const motion = snapshot.report.motions[task.kind.amr_id ?? ''];
            if (!motion) return null;
            const from = layout.nodes.get(`${motion.from.kind}:${motion.from.id}`), to = layout.nodes.get(`${motion.to.kind}:${motion.to.id}`);
            return from && to ? <path key={id} className={`trip-path ${task.status === 'unknown' ? 'uncertain' : ''}`} d={`M${from.x + from.width / 2} ${from.y + from.height / 2}V${layout.aisleY}H${to.x + to.width / 2}V${to.y + to.height / 2}`}/> : null;
          })}
          {areaIds.map(id => {
            const node = layout.nodes.get(`loading_area:${id}`)!;
            const inventory = pieces.filter(([, p]) => p.location.certainty === 'known' && p.location.position?.area_id === id);
            const home = selectedPieces.length === 1 ? homeFor(selectedPieces[0]) : undefined;
            const returning = !!home && home.area_id === id && validDestination(home);
            return <g key={id} {...activate('loading_area', id)} data-manual-return-area={id}
              onClick={() => { if (returning && home) void transfer(selectedPieces[0], home); else choose('loading_area', id); }}
              onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); if (returning && home) void transfer(selectedPieces[0], home); else choose('loading_area', id); } }}
              className={`floor-area ${returning ? 'manual-return-valid' : ''} ${isSelected('loading_area', id) ? 'selected' : ''}`} aria-label={`${id}, ${inventory.length} phôi`}>
              <rect {...node} rx="10" className="loading-rack"/>
              <text x={node.x + loadingLayout.padding} y={node.y + 32} className="node-title">{id}</text>
              <text x={node.x + loadingLayout.padding} y={node.y + 56} className="node-caption">{inventory.length}/{config.loading_areas[id].slot_ids.length} phôi</text>
              {config.loading_areas[id].slot_ids.map((slot, index) => {
                const point = loadingPoint(node, index);
                const piece = inventory.find(([, p]) => p.location.position?.slot_id === slot);
                const reserved = Object.keys(state.batches).some(batchId => ownedMembers(state, batchId).some(m => m.return_slot.area_id === id && m.return_slot.slot_id === slot)) || Object.values(state.cargo_origins).some(p => p.area_id === id && p.slot_id === slot);
                const destination: Position = { kind: 'loading_slot', area_id: id, slot_id: slot };
                return <g key={slot}><rect {...destinationEvents(destination)} x={point.x - loadingLayout.slotSize / 2} y={point.y - loadingLayout.slotSize / 2} width={loadingLayout.slotSize} height={loadingLayout.slotSize} rx="4" className={`loading-slot ${reserved ? 'reserved' : ''} ${piece ? 'occupied' : ''} ${validDestination(destination) ? 'manual-valid' : ''}`}/>{piece && pieceToken(piece[0], point.x, point.y)}</g>;
              })}
              <g role="button" tabIndex={disabled ? -1 : 0} aria-label={`Thêm phôi vào ${id}`} aria-disabled={disabled} className={`add-pieces ${disabled ? 'disabled' : ''}`}
                onClick={e => { e.stopPropagation(); if (!disabled) setAdmissionArea(id); }}
                onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); e.stopPropagation(); if (!disabled) setAdmissionArea(id); } }}>
                <title>Thêm phôi trực tiếp vào {id} trong phiên hiện tại</title>
                <rect x={node.x + loadingLayout.padding} y={node.y + node.height - loadingLayout.padding - loadingLayout.buttonHeight} width={node.width - loadingLayout.padding * 2} height={loadingLayout.buttonHeight} rx="6"/>
                <text x={node.x + node.width / 2} y={node.y + node.height - loadingLayout.padding - loadingLayout.buttonHeight / 2} dominantBaseline="central" textAnchor="middle">+ Thêm phôi</text>
              </g>
            </g>;
          })}
          {cncIds.map(id => {
            const node = layout.nodes.get(`cnc:${id}`)!;
            const cnc = state.cncs[id], status = cncStatus(cnc);
            const batch = Object.values(state.batches).find(b => activeBatch(b.phase) && config.recipes[b.recipe_id].cnc_id === id);
            const recipe = batch ? config.recipes[batch.recipe_id] : null;
            const operations = [...new Set(Object.values(config.recipes).filter(r => r.cnc_id === id).map(r => r.operation_id))];
            const cavities = config.cncs[id].cavity_ids;
            const cavityGrid = cavityLayout(node, cavities.length);
            const occupants = pieces.filter(([, p]) => p.location.certainty === 'known' && p.location.position?.cnc_id === id);
            return <g key={id} {...activate('cnc', id)} className={`floor-machine machine-${status} ${isSelected('cnc', id) ? 'selected' : ''}`} aria-label={`${id}, ${label(status)}`}>
              <path d={`M${node.x + 10} ${node.y}H${node.x + node.width - 10}L${node.x + node.width} ${node.y + 12}V${node.y + node.height}H${node.x}V${node.y + 12}Z`} className="machine-body"/>
              <text x={node.x + 18} y={node.y + 27} className="node-title">{shorten(id, 20)}</text>
              <text x={node.x + node.width - 18} y={node.y + 27} textAnchor="end" className="node-operation">{recipe?.operation_id ?? operations.join(' / ')}</text>
              <circle cx={node.x + 21} cy={node.y + 45} r="3.5" className="machine-led"/><text x={node.x + 31} y={node.y + 49} className="node-status">{label(status)}</text>
              <rect x={node.x + 14} y={node.y + 62} width={node.width - 28} height="105" rx="5" className="machine-window"/>
              {cavities.map((cavity, index) => {
                const point = cavityGrid.point(index);
                return <circle key={cavity} cx={point.x} cy={point.y} r={cavityGrid.radius} className={`cavity-slot ${batch?.members.some(m => m.cavity_id === cavity) ? 'reserved' : ''}`}/>;
              })}
              {occupants.map(([pieceId, p]) => { const point = cavityGrid.point(cavities.indexOf(p.location.position!.cavity_id!)); return pieceToken(pieceId, point.x, point.y, Math.min(11, cavityGrid.radius * 0.78)); })}
              <CycleIndicator snapshot={snapshot} id={id} x={node.x + 18} y={node.y + 197} width={node.width - 36} cycleMs={recipe?.cycle_ms} clock={clock}/>
            </g>;
          })}
          <MovingFleet key={`${snapshot.server_id}:${snapshot.report.run_id}`} snapshot={snapshot} clock={clock} endpoint={endpointPoint} positionPoint={positionPoint} aisle={layout.aisleY} road={layout.road}
            selected={selection?.kind === 'amr' ? selection.id : undefined} selectedPieces={selectedPieces} onChoose={id => choose('amr', id)} onPiece={choosePiece}
            pieceEvents={pieceEvents} destinationEvents={destinationEvents} validDestination={validDestination}/>
        </svg>
      </div>
    </div>
    <div className="floor-legend" aria-label="Chú thích phôi và chi tiết mô phỏng">
      <span className="legend-models">{Object.keys(config.models).length === 1 ? <><i style={{ background: modelColor(snapshot, Object.keys(config.models)[0]) }}/>Phôi</> : <>Màu phôi: {Object.keys(config.models).map(model => <span key={model}><i style={{ background: modelColor(snapshot, model) }}/>{model}</span>)}</>}</span>
      <span className="legend-states">Viền: {[
        ['raw', 'Thô'], ['progress', 'Đã qua OP'], ['complete', 'Xong toàn bộ'], ['ng', 'NG'], ['hold', 'Hold'], ['pending', 'Chờ kết quả'], ['rework', 'Làm lại'], ['scrap', 'Loại bỏ'], ['unknown', 'Chưa xác định'],
      ].filter(([state]) => ['raw', 'progress', 'complete'].includes(state) || pieces.some(([, piece]) => piece.quality === state || piece.location.certainty === state)).map(([state, name]) => <span key={state} className={`piece-${state}`}><i/>{name}</span>)}</span>
      <span className="legend-slots"><i/>Trống <i className="reserved"/>Giữ chỗ</span>
      {selectedPieces.length > 0 && <span className="manual-selection">{selectedPieces[0]}<button className="text-button" onClick={() => setSelectedPieces([])}>Bỏ chọn</button></span>}
      {footerActions}
    </div>

    {(cncIds.length > 4 || amrIds.length > 1 || zoom != null) && <div className="zoom-controls">
      <button className="icon-button" aria-label="Thu nhỏ" onClick={() => setZoom(Math.max(0.1, scale / 1.25))}><Icon name="minus" size={16}/></button>
      <button className="icon-button" aria-label="Phóng to" onClick={() => setZoom(Math.min(4, scale * 1.25))}><Icon name="plus" size={16}/></button>
      <button className="text-button" onClick={() => { setZoom(null); viewport.current?.scrollTo({ left: 0, top: 0 }); }}>Vừa màn hình</button>
    </div>}
    {selection && <aside className="device-drawer" aria-label="Chi tiết đối tượng"><div className="drawer-heading"><h2>{selection.id}</h2><button className="icon-button" aria-label="Đóng chi tiết" onClick={() => { setSelection(null); setZoom(null); viewport.current?.scrollTo({ left: 0, top: 0 }); }}><Icon name="close" size={16}/></button></div>
      {selection.kind !== 'loading_area' && <InteractionControls key={`${selection.kind}-${selection.id}`} snapshot={snapshot} selection={selection} disabled={disabled} send={onInteract}/>}
      {selection.kind !== 'piece' && <DeviceInspector snapshot={snapshot} selection={selection} onTrack={onTrack}/>}
    </aside>}
    {admissionArea && <AddPiecesModal key={admissionArea} snapshot={snapshot} areaId={admissionArea} disabled={disabled} send={onInteract} onClose={() => setAdmissionArea(null)}/>}
  </div>;
}


function DeviceInspector({ snapshot, selection, onTrack }: {
  snapshot: Snapshot; selection: Selection; onTrack: (query: string, tab: string) => void;
}) {
  const { state, config } = snapshot.report;
  const { kind, id } = selection;
  const pieces = Object.entries(state.workpieces);
  let content;
  if (kind === 'cnc') {
    const cnc = state.cncs[id];
    if (!cnc) return null;
    const batch = Object.entries(state.batches).find(([, b]) => activeBatch(b.phase) && config.recipes[b.recipe_id].cnc_id === id);
    const recipe = batch ? config.recipes[batch[1].recipe_id] : null;
    const recipes = Object.entries(config.recipes).filter(([, r]) => r.cnc_id === id);
    content = <><Status value={cncStatus(cnc)}/><dl className="properties"><dt>Model / OP</dt><dd>{recipe ? `${recipe.model_id} / ${recipe.operation_id}` : 'Chưa có Batch'}</dd><dt>Program</dt><dd>{cnc.setup.program_id} / {cnc.setup.program_revision}</dd><dt>Fixture</dt><dd>{cnc.setup.fixture_id}</dd><dt>Setup</dt><dd>{cnc.setup.confirmed ? 'Đã xác nhận' : 'Chưa xác nhận'}</dd><dt>Batch</dt><dd>{batch?.[0] ?? '—'}</dd><dt>Chu kỳ</dt><dd>{time(recipe?.cycle_ms)}</dd></dl>
      <h4>Cavity & phôi</h4><div className="cavity-list">{config.cncs[id].cavity_ids.map(cavity => {
        const piece = pieces.find(([, p]) => p.location.certainty === 'known' && p.location.position?.cnc_id === id && p.location.position.cavity_id === cavity);
        const member = batch?.[1].members.find(m => m.cavity_id === cavity);
        return <div key={cavity}><code>{cavity}</code><span>{piece?.[0] ?? 'Chưa có phôi xác nhận'}</span>{piece ? <Status value={piece[1].quality}/> : member ? <span className="reservation-label">Đã giữ</span> : null}</div>;
      })}</div><details><summary>Recipe hỗ trợ ({recipes.length})</summary>{recipes.map(([key, r]) => <div className="detail-entry" key={key}><strong>{r.model_id} / {r.operation_id}</strong><span>{key} · {r.cavity_ids.length} cavity · {time(r.cycle_ms)}</span></div>)}</details>
      {batch && <button className="text-button" onClick={() => onTrack(batch[0], 'batches')}>Theo dõi {batch[0]}<Icon name="arrow" size={14}/></button>}</>;
  } else if (kind === 'amr') {
    const amr = state.amrs[id];
    if (!amr) return null;
    const task = Object.entries(state.tasks).find(([, t]) => t.kind.amr_id === id && activeTask(t.status));
    const cargo = pieces.filter(([, p]) => p.location.certainty === 'known' && p.location.position?.amr_id === id);
    const motion = snapshot.report.motions[id];
    content = <><dl className="properties"><dt>Tải hiện tại</dt><dd>{cargo.length} / {config.amrs[id].slot_ids.length}</dd><dt>Task</dt><dd>{task?.[0] ?? 'Chưa có Task'}</dd><dt>Batch</dt><dd>{task?.[1].batch_id ?? '—'}</dd><dt>Nhiệm vụ</dt><dd>{task ? taskAction(task[1]) : '—'}</dd><dt>Vị trí logic</dt><dd>{motion ? `${motion.from.id} → ${motion.to.id} · ${label(motion.phase)}` : '—'}</dd><dt>Đích hiện tại</dt><dd>{motion?.to.id ?? '—'}</dd></dl>
      <h4>Khoang chở phôi</h4><div className="payload-slots">{config.amrs[id].slot_ids.map(slot => <div key={slot}><code>{slot}</code><span>{cargo.find(([, p]) => p.location.position?.slot_id === slot)?.[0] ?? 'Trống / chưa xác nhận'}</span></div>)}</div>
      <h4>Nguồn → đích</h4>{task?.[1].kind.movements?.map(m => <div className="detail-entry" key={m.workpiece_id}><strong>{m.workpiece_id} <Status value={m.stage}/></strong><span>{position(m.source)} → {position(m.destination)}</span></div>)}
      {task && <button className="text-button" onClick={() => onTrack(task[0], 'tasks')}>Theo dõi Task<Icon name="arrow" size={14}/></button>}</>;
  } else {
    const area = config.loading_areas[id];
    if (!area) return null;
    const inventory = pieces.filter(([, p]) => p.location.certainty === 'known' && p.location.position?.area_id === id);
    const groups = new Map<string, number>();
    inventory.forEach(([, piece]) => {
      const { model, op } = pieceModel(snapshot, piece), key = `${model} / ${op}`;
      groups.set(key, (groups.get(key) ?? 0) + 1);
    });
    const reserved = new Set(Object.keys(state.batches)
      .flatMap(batchId => ownedMembers(state, batchId).filter(member => member.return_slot.area_id === id).map(member => member.return_slot.slot_id)));
    for (const home of Object.values(state.cargo_origins)) {
      if (home.area_id === id && home.slot_id) reserved.add(home.slot_id);
    }
    content = <><dl className="properties"><dt>Phôi / slot</dt><dd>{inventory.length} / {area.slot_ids.length}</dd><dt>Slot giữ để về</dt><dd>{reserved.size}</dd></dl>
      {inventory.length > 0 && <table><thead><tr><th>Loại / OP tiếp</th><th>Phôi</th></tr></thead><tbody>{[...groups].map(([key, count]) => <tr key={key}><td>{key}</td><td>{count}</td></tr>)}</tbody></table>}
      <button className="text-button" onClick={() => onTrack(id, 'pieces')}>Mở danh sách phôi<Icon name="arrow" size={14}/></button></>;
  }
  return <section className="panel device-inspector">{content}</section>;
}

