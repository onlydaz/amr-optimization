import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { Snapshot } from './types';

type ClockAnchor = {
  server: string; run: string; version: number;
  visual: number; wall: number; received: number; backend: number;
  speed: number; running: boolean; stale: boolean; pollMs: number; tickMs: number;
};

/** One monotonic presentation timeline; it never advances backend state. */
function advance(anchor: ClockAnchor, wall: number) {
  const delta = Math.max(0, wall - anchor.wall);
  anchor.wall = Math.max(anchor.wall, wall);
  if (!anchor.running || anchor.stale) return anchor.visual;

  // Allow normal response latency without stopping at every polling boundary.
  // Missing snapshots still bound prediction, and each motion clamps to its due_at.
  const horizon = anchor.pollMs * 2;
  const age = Math.min(horizon, Math.max(0, wall - anchor.received));
  const target = anchor.backend + age * anchor.speed;
  const correctionWindow = Math.max(anchor.pollMs * anchor.speed, anchor.tickMs);
  const rate = anchor.speed * Math.min(1.5, Math.max(0.5, 1 + (target - anchor.visual) / correctionWindow));
  const limit = anchor.backend + horizon * anchor.speed;
  anchor.visual = Math.max(anchor.visual, Math.min(limit, anchor.visual + delta * rate));
  return anchor.visual;
}

export function useSimulationClock(snapshot: Snapshot, stale: boolean, pollMs: number) {
  const [clock, setClock] = useState(snapshot.report.metrics.elapsed_ms);
  const anchor = useRef<ClockAnchor>({
    server: snapshot.server_id, run: snapshot.report.run_id, version: snapshot.version,
    visual: clock, wall: performance.now(), received: performance.now(),
    backend: snapshot.report.metrics.elapsed_ms, speed: snapshot.speed,
    running: snapshot.auto_running, stale, pollMs, tickMs: snapshot.report.simulation.tick_ms,
  });
  const wake = useRef<(() => void) | null>(null);

  useLayoutEffect(() => {
    const current = anchor.current;
    const wall = performance.now();
    const newRun = current.server !== snapshot.server_id || current.run !== snapshot.report.run_id;
    if (!newRun && snapshot.version < current.version) return;
    const reconnecting = current.stale && !stale;
    const wasRunning = current.running;
    advance(current, wall); // Finish the old speed segment before applying a new speed.
    if (newRun || reconnecting) {
      current.visual = snapshot.report.metrics.elapsed_ms;
    } else if (!wasRunning && !snapshot.auto_running) {
      // Explicit single-step updates while paused remain authoritative.
      current.visual = Math.max(current.visual, snapshot.report.metrics.elapsed_ms);
    }
    if (newRun || reconnecting || current.version !== snapshot.version) {
      current.received = wall;
      current.backend = snapshot.report.metrics.elapsed_ms;
    }
    Object.assign(current, {
      server: snapshot.server_id, run: snapshot.report.run_id, version: snapshot.version,
      wall, speed: snapshot.speed, running: snapshot.auto_running, stale, pollMs,
      tickMs: snapshot.report.simulation.tick_ms,
    });
    setClock(current.visual);
    wake.current?.();
  }, [snapshot.server_id, snapshot.report.run_id, snapshot.version,
    snapshot.report.metrics.elapsed_ms, snapshot.report.simulation.tick_ms,
    snapshot.auto_running, snapshot.speed, stale, pollMs]);

  useEffect(() => {
    let frame: number | null = null;
    let disposed = false;
    function schedule() {
      if (!disposed && frame == null && anchor.current.running && !anchor.current.stale) {
        frame = requestAnimationFrame(draw);
      }
    }
    function draw(wall: number) {
      frame = null;
      setClock(advance(anchor.current, wall));
      schedule();
    }
    wake.current = schedule;
    schedule();
    return () => {
      disposed = true;
      wake.current = null;
      if (frame != null) cancelAnimationFrame(frame);
    };
  }, []);

  return clock;
}
