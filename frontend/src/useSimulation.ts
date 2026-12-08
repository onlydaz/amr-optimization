import { useEffect, useRef, useState } from 'react';
import type { ControlSettings, Command, CommandReceipt, CommandStatus, Snapshot } from './types';

const REQUEST_TIMEOUT_MS = 5000;
const STALE_AFTER_MS = 2000;
class RequestTimeout extends Error {}
class HttpError extends Error { constructor(message: string, readonly status: number) { super(message); } }

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const controller = new AbortController();
  const cancel = () => controller.abort();
  if (init?.signal?.aborted) cancel();
  else init?.signal?.addEventListener('abort', cancel, { once: true });
  let timedOut = false;
  const timer = setTimeout(() => { timedOut = true; controller.abort(); }, REQUEST_TIMEOUT_MS);
  try {
    const response = await fetch(`/api/${path}`, { cache: 'no-store', ...init, signal: controller.signal,
      headers: { 'Content-Type': 'application/json', ...init?.headers } });
    if (!response.ok) {
      const body = await response.json().catch(() => ({}));
      throw new HttpError(body.error ?? `HTTP ${response.status}`, response.status);
    }
    return await response.json() as T;
  } catch (error) {
    if (timedOut) throw new RequestTimeout(`Request timeout (${REQUEST_TIMEOUT_MS} ms). ${init?.method === 'POST'
      ? 'Chưa rõ kết quả lệnh; đang chờ biên nhận, không gửi lại.' : 'Dữ liệu đang hiển thị có thể đã cũ.'}`);
    throw error;
  } finally {
    clearTimeout(timer);
    init?.signal?.removeEventListener('abort', cancel);
  }
}

/** REST transport and view state only. Polling never issues a simulation command. */
export function useSimulation() {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [settings, setSettings] = useState<ControlSettings | null>(null);
  const [error, setError] = useState('');
  const [connectionError, setConnectionError] = useState('');
  const [connected, setConnected] = useState(false);
  const [stale, setStale] = useState(true);
  const [busy, setBusy] = useState(false);
  const [pendingLabel, setPendingLabel] = useState('');
  const latest = useRef<Snapshot | null>(null);
  const retiredServers = useRef(new Set<string>());
  const pendingCommand = useRef<{
    id: string; runId: string; serverId: string; started: number;
    resolve: (value: Snapshot | null) => void;
  } | null>(null);
  const lastSnapshotAt = useRef(0);
  const receiptLookup = useRef(false);

  function finish(receipt: CommandReceipt | null, next: Snapshot, message = '') {
    const pending = pendingCommand.current;
    if (!pending) return;
    if (receipt && (receipt.request_id !== pending.id || receipt.source_run_id !== pending.runId ||
      pending.serverId !== next.server_id || receipt.version > next.version)) return;
    pendingCommand.current = null;
    setBusy(false); setPendingLabel('');
    const sameResult = receipt?.result_run_id === next.report.run_id;
    const success = !!receipt && !receipt.error && sameResult;
    pending.resolve(success ? next : null);
    setError(receipt?.error ?? (message || (!sameResult ? 'Phiên đã thay đổi; kết quả lệnh chưa xác nhận trong Snapshot hiện tại. Không gửi lại lệnh cũ.' : '')));
  }

  function accept(next: Snapshot) {
    if (next.api_schema_version !== 7) throw new Error('Backend/frontend cần cùng API contract version 7. Khởi động lại backend đã cập nhật.');
    if (retiredServers.current.has(next.server_id)) return false;
    const old = latest.current;
    if (old?.server_id === next.server_id && next.version < old.version) return false;
    if (old && old.server_id !== next.server_id) retiredServers.current.add(old.server_id);
    latest.current = next;
    if (!old || old.server_id !== next.server_id || next.version > old.version) setSnapshot(next);
    const pending = pendingCommand.current;
    if (pending) {
      if (pending.serverId !== next.server_id) {
        finish(null, next, 'Backend đã khởi động lại; kết quả lệnh cũ chưa xác nhận. Kiểm tra Snapshot trước khi thao tác tiếp.');
      } else {
        const receipt = next.command_receipts.find(r => r.request_id === pending.id);
        if (receipt) finish(receipt, next);
      }
    }
    lastSnapshotAt.current = performance.now();
    setStale(false);
    return true;
  }

  async function inspectPending(signal: AbortSignal) {
    const pending = pendingCommand.current;
    const next = latest.current;
    if (!pending || !next || (performance.now() - pending.started < 1000 && pending.runId === next.report.run_id)) return;
    const status = await request<CommandStatus>(`commands/${encodeURIComponent(pending.id)}`, { signal });
    const observed = latest.current;
    if (signal.aborted || !observed || pendingCommand.current?.id !== pending.id || status.server_id !== observed.server_id) return;
    if (status.version > observed.version) {
      const fresh = await request<Snapshot>('snapshot', { signal });
      if (signal.aborted) return;
      accept(fresh);
    }
    const current = latest.current;
    if (!current || current.server_id !== pending.serverId || pendingCommand.current?.id !== pending.id) return;
    if (status.receipt) finish(status.receipt, current);
    else if (pending.runId !== current.report.run_id) {
      // A queued old-run command cannot mutate the new run: the Owner checks again.
      finish(null, current, 'Phiên đã thay đổi; không tìm thấy biên nhận của lệnh cũ. Không tự gửi lại.');
    } else if (performance.now() - pending.started >= REQUEST_TIMEOUT_MS) {
      setPendingLabel('Chưa rõ kết quả lệnh; đang tra biên nhận, không gửi lại.');
    }
  }

  useEffect(() => {
    const abort = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let disposed = false;
    let pollMs = 500;
    let loadedSettings: ControlSettings | null = null;
    const freshness = setInterval(() => {
      if (lastSnapshotAt.current === 0 || performance.now() - lastSnapshotAt.current > STALE_AFTER_MS) setStale(true);
    }, 250);
    async function poll() {
      try {
        const [next, nextSettings] = await Promise.all([
          request<Snapshot>('snapshot', { signal: abort.signal }),
          loadedSettings ? Promise.resolve(loadedSettings) : request<ControlSettings>('controls', { signal: abort.signal }),
        ]);
        if (disposed) return;
        const newServer = latest.current?.server_id !== next.server_id;
        if (accept(next)) {
          loadedSettings = newServer ? null : nextSettings;
          setSettings(nextSettings); pollMs = nextSettings.poll_ms;
          setConnected(true); setConnectionError('');
          if (!receiptLookup.current) {
            receiptLookup.current = true;
            void inspectPending(abort.signal).catch(e => {
              if (!disposed && pendingCommand.current) setError(`Chưa tra được biên nhận: ${String(e)}. Không gửi lại lệnh.`);
            }).finally(() => { receiptLookup.current = false; });
          }
        }
      } catch (e) {
        if (!disposed) { setConnected(false); setStale(true); setConnectionError(String(e)); }
      }
      if (!disposed) timer = setTimeout(poll, pollMs);
    }
    void poll();
    return () => {
      disposed = true; abort.abort(); clearTimeout(timer); clearInterval(freshness);
      // No state updates during teardown and no abandoned caller promises.
      pendingCommand.current?.resolve(null); pendingCommand.current = null;
    };
  }, []);

  async function send(command: Command): Promise<Snapshot | null> {
    const current = latest.current;
    if (!current || pendingCommand.current || performance.now() - lastSnapshotAt.current > STALE_AFTER_MS) return null;
    const requestId = crypto.randomUUID();
    let resolveResult!: (value: Snapshot | null) => void;
    const completed = new Promise<Snapshot | null>(resolve => { resolveResult = resolve; });
    pendingCommand.current = { id: requestId, runId: current.report.run_id, serverId: current.server_id,
      started: performance.now(), resolve: resolveResult };
    setBusy(true); setError('');
    setPendingLabel(`Đang chờ backend xác nhận ${command.kind}…`);
    try {
      await request<{ request_id: string; accepted: boolean }>('commands', { method: 'POST',
        body: JSON.stringify({ expected_run_id: current.report.run_id, request_id: requestId, command }) });
      return await completed;
    } catch (e) {
      // A receipt can arrive before a delayed POST response. Never overwrite it.
      if (pendingCommand.current?.id !== requestId) return await completed;
      if (e instanceof HttpError) {
        pendingCommand.current.resolve(null); pendingCommand.current = null;
        setBusy(false); setPendingLabel(''); setError(String(e));
        if (e.status === 409) {
          setStale(true);
          try { accept(await request<Snapshot>('snapshot')); } catch (refreshError) { setConnectionError(String(refreshError)); }
        }
      } else {
        setError(`${String(e)}. Kết quả chưa xác nhận; đang tra biên nhận, không gửi lại lệnh.`);
      }
      return null;
    }
  }
  return { snapshot, settings, error, connectionError, connected, stale, busy, pendingLabel, send, clearError: () => setError('') };
}
