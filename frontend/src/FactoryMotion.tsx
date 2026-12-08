import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { ComponentProps } from 'react';
import type { Endpoint, Position, Snapshot } from './types';
import { amrDisplay, clockTime, label, WorkpieceGlyph } from './ui';

type Point = { x: number; y: number };
type Road = Point & { width: number; height: number };
const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));

// Only nearby SVG footprints affect Y. Stationary vehicles are placed first so
// passing traffic cannot move an idle vehicle. X always comes from its own route.
function fleetOffsets(vehicles: { id: string; center: Point; width: number; height: number; minY: number; maxY: number; priority: number; startedAt: number }[], maxShift: number) {
  const placed: { x: number; y: number; width: number; height: number }[] = [];
  const offsets: Record<string, number> = {};
  const ordered = [...vehicles].sort((a, b) => a.priority - b.priority || a.startedAt - b.startedAt);
  for (const vehicle of ordered) {
    let y = vehicle.center.y;
    const minY = Math.max(vehicle.minY, vehicle.center.y - maxShift);
    const maxY = Math.min(vehicle.maxY, vehicle.center.y + maxShift);
    const nearby = placed.filter(other => Math.abs(other.x - vehicle.center.x) < (vehicle.width + other.width) / 2 + maxShift);
    for (const other of nearby) {
      const spacing = (vehicle.height + other.height) / 2 + 4;
      if (vehicle.priority === 0 || Math.abs(y - other.y) >= spacing) continue;
      const above = clamp(other.y - spacing, minY, maxY), below = clamp(other.y + spacing, minY, maxY);
      y = Math.abs(above - other.y) >= Math.abs(below - other.y) ? above : below;
    }
    offsets[vehicle.id] = y - vehicle.center.y;
    placed.push({ x: vehicle.center.x, y, width: vehicle.width, height: vehicle.height });
  }
  return offsets;
}

function useFleetOffsets(target: Record<string, number>) {
  const [offsets, setOffsets] = useState(target);
  const current = useRef(offsets);
  const latest = useRef(target);
  const wake = useRef<(() => void) | null>(null);
  useLayoutEffect(() => {
    latest.current = target;
    if (Object.keys(current.current).length !== Object.keys(target).length
      || Object.entries(target).some(([id, offset]) => current.current[id] !== offset)) wake.current?.();
  }, [target]);
  useEffect(() => {
    let frame: number | null = null;
    let last = performance.now();
    function schedule() {
      if (frame == null) {
        last = performance.now();
        frame = requestAnimationFrame(draw);
      }
    }
    function draw(now: number) {
      frame = null;
      const blend = 1 - Math.exp(-(now - last) / 100);
      last = now;
      let moving = false;
      const next: Record<string, number> = {};
      for (const [id, destination] of Object.entries(latest.current)) {
        const previous = current.current[id] ?? destination;
        const delta = destination - previous;
        next[id] = Math.abs(delta) < 0.1 ? destination : previous + delta * blend;
        moving ||= next[id] !== destination;
      }
      current.current = next;
      setOffsets(next);
      if (moving) frame = requestAnimationFrame(draw);
    }
    wake.current = schedule;
    schedule();
    return () => {
      wake.current = null;
      if (frame != null) cancelAnimationFrame(frame);
    };
  }, []);
  return offsets;
}

export function amrDrawingLayout(slotCount: number) {
  const columns = Math.max(1, Math.min(4, Math.ceil(Math.sqrt(slotCount))));
  const pitch = 28;
  const bodyHeight = Math.max(80, 48 + Math.ceil(slotCount / columns) * pitch);
  // Reserve one caption line (20px) and its 4px gap below the unchanged chassis.
  const footprintHeight = bodyHeight + 20 + 4;
  return { columns, pitch, bodyHeight, centerY: footprintHeight / 2 - 34, footprintHeight };
}

function routePoint(from: Point, to: Point, aisle: number, progress: number): Point {
  if (from.x === to.x && from.y === to.y) return from;
  const points = [from, { x: from.x, y: aisle }, { x: to.x, y: aisle }, to];
  const lengths = points.slice(1).map((p, i) => Math.abs(p.x - points[i].x) + Math.abs(p.y - points[i].y));
  let distance = Math.min(1, Math.max(0, progress)) * lengths.reduce((sum, n) => sum + n, 0);
  for (let i = 0; i < lengths.length; i++) {
    if (distance <= lengths[i] && lengths[i] > 0) {
      const t = distance / lengths[i]; return { x: points[i].x + (points[i + 1].x - points[i].x) * t, y: points[i].y + (points[i + 1].y - points[i].y) * t };
    }
    distance -= lengths[i];
  }
  return to;
}

export function MovingFleet({ snapshot, clock, endpoint, positionPoint, aisle, road, selected, selectedPieces, onChoose, onPiece, pieceEvents, destinationEvents, validDestination }: {
  snapshot: Snapshot; clock: number; endpoint: (endpoint: Endpoint, amrId: string) => Point; positionPoint: (p: Position) => Point | null;
  aisle: number; road: Road; selected: string | undefined; selectedPieces: string[]; onChoose: (id: string) => void; onPiece: (id: string) => void;
  pieceEvents: (id: string) => ComponentProps<'g'>;
  destinationEvents: (destination: Position) => ComponentProps<'rect'> & { 'data-manual-destination': string };
  validDestination: (destination: Position) => boolean;
}) {
  const pieces = Object.entries(snapshot.report.state.workpieces);
  const motions = Object.entries(snapshot.report.motions);
  const padding = 8;
  const maxHeight = Math.max(amrDrawingLayout(0).footprintHeight,
    ...motions.map(([id]) => amrDrawingLayout(snapshot.report.config.amrs[id].slot_ids.length).footprintHeight));
  // Stable for a configured fleet: proximity never resizes another vehicle.
  const scale = Math.min(1, 1 / Math.sqrt(Math.max(1, motions.length)),
    (road.width - padding * 2) / 156, (road.height - padding * 2) / maxHeight);
  const maxShift = 24 * scale;
  const vehicles = motions.map(([id, motion]) => {
    const from = endpoint(motion.from, id), to = endpoint(motion.to, id);
    const t = Math.min(1, Math.max(0, motion.due_at > motion.started_at ? ((motion.frozen_at ?? clock) - motion.started_at) / (motion.due_at - motion.started_at) : 1));
    const routeCenter = routePoint(from, to, aisle, t);
    const drawing = amrDrawingLayout(snapshot.report.config.amrs[id].slot_ids.length);
    const width = 156 * scale, height = drawing.footprintHeight * scale;
    const minY = road.y + padding + height / 2, maxY = road.y + road.height - padding - height / 2;
    const center = { x: clamp(routeCenter.x, road.x + padding + width / 2, road.x + road.width - padding - width / 2),
      y: clamp(routeCenter.y, minY, maxY) };
    const moving = motion.frozen_at == null && (motion.phase === 'travelling' || motion.phase === 'approaching');
    // Idle anchors precede handling/frozen vehicles, then passing traffic.
    const priority = motion.phase === 'idle' ? 0 : moving ? 2 : 1;
    return { id, motion, t, center, drawing, width, height, minY, maxY, priority, startedAt: motion.started_at };
  });
  const targets = fleetOffsets(vehicles, maxShift);
  const offsets = useFleetOffsets(targets);
  return <g className="moving-fleet">{vehicles.map(({ id, motion, t, center, drawing, minY, maxY }) => {
    const { status, caption } = amrDisplay(snapshot, id);
    const cargo = pieces.filter(([, p]) => p.location.certainty === 'known' && p.location.position?.amr_id === id);
    const slots = snapshot.report.config.amrs[id].slot_ids;
    const { columns, pitch, bodyHeight, centerY } = drawing;
    const vehicleName = status === 'manual_loading' ? id : `${id} · ${cargo.length}/${slots.length}`;
    // Use the animated SVG center for both chassis and handling coordinates.
    const point = { x: center.x, y: clamp(center.y + (offsets[id] ?? targets[id]), minY, maxY) - centerY * scale };
    const slotPoint = (slot: string) => {
      const index = slots.indexOf(slot);
      return { x: (index % columns - (columns - 1) / 2) * pitch, y: 12 + Math.floor(index / columns) * pitch };
    };
    const task = motion.task_id ? snapshot.report.state.tasks[motion.task_id] : undefined;
    const move = task?.kind.movements?.find(m => m.workpiece_id === motion.workpiece_id);
    const handling = move && (motion.phase === 'picking' || motion.phase === 'placing') ? move : undefined;
    const handlingPoint = handling ? positionPoint(motion.phase === 'picking' ? handling.source : handling.destination) : null;
    const handlingSlot = handling ? slotPoint(handling.amr_slot_id) : null;
    const handlingLocal = handlingPoint ? { x: (handlingPoint.x - point.x) / scale, y: (handlingPoint.y - point.y) / scale } : null;
    const handlingStart = handlingLocal && handlingSlot ? (motion.phase === 'picking' ? handlingLocal : handlingSlot) : null;
    const handlingEnd = handlingLocal && handlingSlot ? (motion.phase === 'picking' ? handlingSlot : handlingLocal) : null;
    return <g key={id} transform={`translate(${point.x},${point.y}) scale(${scale})`} className={`mobile-amr amr-${status} ${selected === id ? 'selected' : ''}`}
      role="button" tabIndex={0} aria-label={`${id}, ${caption}, tải ${cargo.length}/${slots.length}`} onClick={() => onChoose(id)} onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); onChoose(id); } }}>
      <title>{id} · Tải hiện tại: {cargo.length}/{slots.length}</title>
      <ellipse cx="0" cy={bodyHeight - 28} rx="66" ry="7" className="vehicle-shadow"/>
      <rect x="-66" y="-22" width="12" height="22" rx="4" className="amr-wheel"/><rect x="54" y="-22" width="12" height="22" rx="4" className="amr-wheel"/>
      <rect x="-66" y={bodyHeight - 62} width="12" height="22" rx="4" className="amr-wheel"/><rect x="54" y={bodyHeight - 62} width="12" height="22" rx="4" className="amr-wheel"/>
      <rect x="-60" y="-34" width="120" height={bodyHeight} rx="16" className="amr-body"/>
      <rect x="-55" y="-4" width="110" height={bodyHeight - 40} rx="5" className="amr-tray"/>
      <circle cx="47" cy="-18" r="3" className="vehicle-led"/>
      <text x="-5" y="-15" textAnchor="middle" textLength={Math.min(110, vehicleName.length * 7.5)} lengthAdjust="spacingAndGlyphs" className="vehicle-name">{vehicleName}</text>
      {slots.map(slot => {
        const p = slotPoint(slot);
        const destination: Position = { kind: 'amr_slot', amr_id: id, slot_id: slot };
        return <rect key={slot} {...destinationEvents(destination)} x={p.x - 12} y={p.y - 12} width="24" height="24" rx="4" className={`amr-slot ${validDestination(destination) ? 'manual-valid' : ''}`}/>;
      })}
      {cargo.filter(([pieceId]) => !handlingPoint || pieceId !== handling?.workpiece_id).map(([pieceId, p]) => <g key={pieceId} {...pieceEvents(pieceId)} className="workpiece-token" role="button" tabIndex={0} aria-label={`Phôi ${pieceId}`} onClick={e => { e.stopPropagation(); onPiece(pieceId); }} onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); e.stopPropagation(); onPiece(pieceId); } }}>
        <WorkpieceGlyph snapshot={snapshot} piece={p} id={pieceId} x={slotPoint(p.location.position!.slot_id!).x} y={slotPoint(p.location.position!.slot_id!).y} selected={selectedPieces.includes(pieceId)}/>
      </g>)}
      {handling && handlingStart && handlingEnd && <g className="workpiece-token handling" role="button" tabIndex={0} aria-label={`Phôi ${handling.workpiece_id}, ${label(motion.phase)}`} onClick={e => { e.stopPropagation(); onPiece(handling.workpiece_id); }} onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); e.stopPropagation(); onPiece(handling.workpiece_id); } }}>
        <WorkpieceGlyph snapshot={snapshot} piece={snapshot.report.state.workpieces[handling.workpiece_id]} id={handling.workpiece_id} x={handlingStart.x + (handlingEnd.x - handlingStart.x) * t} y={handlingStart.y + (handlingEnd.y - handlingStart.y) * t} selected={selectedPieces.includes(handling.workpiece_id)}/>
      </g>}
      <text x="0" y={bodyHeight - 19} textAnchor="middle" textLength={Math.min(150, caption.length * 6)} lengthAdjust="spacingAndGlyphs" className="vehicle-caption">{caption}</text>
    </g>;
  })}</g>;
}

export function CycleIndicator({ snapshot, id, x, y, width, cycleMs, clock }: {
  snapshot: Snapshot; id: string; x: number; y: number; width: number; cycleMs: number | undefined; clock: number;
}) {
  const remaining = snapshot.cnc_remaining_ms[id];
  const cnc = snapshot.report.state.cncs[id];
  const running = cnc.production === 'running' && !cnc.needs_reconciliation && remaining != null;
  const left = running ? Math.max(0, remaining - (clock - snapshot.report.metrics.elapsed_ms)) : null;
  const progress = running && cycleMs ? Math.min(1, Math.max(0, 1 - left! / cycleMs)) : snapshot.cnc_progress[id];
  return <g>{left != null && <text x={x + width / 2} y={y} textAnchor="middle" className="machine-timer">{left === 0 ? 'Chờ xác nhận' : clockTime(left, true)}</text>}
    <rect x={x} y={y + 10} width={width} height="4" rx="2" className="node-progress-track"/>
    <rect x={x} y={y + 10} width={width * (progress ?? 0)} height="4" rx="2" className="node-progress-value"/>
  </g>;
}
