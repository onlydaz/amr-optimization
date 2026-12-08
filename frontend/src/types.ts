export interface Endpoint { kind: 'cnc' | 'loading_area'; id: string }
export interface Motion {
  task_id: string | null; phase: string; from: Endpoint; to: Endpoint;
  started_at: number; due_at: number; workpiece_id: string | null; frozen_at: number | null;
}
export type InputAction =
  | { kind: 'cnc_health'; cnc_id: string; online: boolean; alarm: boolean; interlock: boolean }
  | { kind: 'amr_health'; amr_id: string; online: boolean; fault: boolean }
  | { kind: 'hold'; workpiece_id: string; reason: string }
  | { kind: 'task_timeout'; task_id: string; reason: string }
  | { kind: 'duplicate_feedback'; event_id: string };
export type Interaction =
  | { kind: 'input'; action: InputAction }
  | { kind: 'add_pieces'; area_id: string; quantity: number; next_operation: number; model_id?: string }
  | { kind: 'set_loading_mode'; mode: 'auto' | 'manual' }
  | { kind: 'move_manual_piece'; amr_id: string; workpiece_id: string; source: Position; destination: Position }
  | { kind: 'confirm_setup'; cnc_id: string; recipe_id: string }
  | { kind: 'amr_busy'; amr_id: string; busy: boolean };
export type Position = { kind: string; area_id?: string; slot_id?: string; cnc_id?: string; cavity_id?: string; amr_id?: string };
export interface Piece { lot_id: string; next_operation: number; quality: string; location: { certainty: string; position?: Position; last_confirmed?: Position; task_id?: string; at_ms?: number } }
export interface Recipe { cnc_id: string; model_id: string; operation_id: string; program_id: string; program_revision: string; fixture_id: string; cavity_ids: string[]; cycle_ms: number }
export interface Setup { program_id: string; program_revision: string; fixture_id: string; confirmed: boolean }
export interface Cnc { production: string; setup: Setup; online: boolean; alarm: boolean; interlock: boolean; needs_reconciliation: boolean }
export interface Batch { recipe_id: string; lot_id: string; operation_index: number; phase: string; members: { workpiece_id: string; cavity_id: string; return_slot: Position }[] }
export interface Movement { batch_id: string | null; workpiece_id: string; source: Position; destination: Position; amr_slot_id: string; stage: string; placed_at: number | null; pick_ms: number; place_ms: number }
export interface Task { batch_id: string | null; kind: { kind: string; amr_id?: string; direction?: string; movements?: Movement[]; steps?: TransportStep[]; next_step?: number; return_to?: Endpoint | null }; status: string; created_at: number; sent_at: number | null; accepted_at: number | null; finished_at: number | null; issue: string | null }
export interface Explanation { code: string; subject_id: string | null; detail: string }
export interface TransportStep { workpiece_id: string; placing: boolean }
export interface TransportPlan { amr_id: string; direction: 'load' | 'unload'; new_batches: { batch_id: string; batch: Batch }[]; membership_changes: { batch_id: string; old_workpiece_id: string; new_workpiece_id: string }[]; movements: Movement[]; steps: TransportStep[]; return_to: Endpoint | null }
export interface Candidate {
  candidate_id: string; readiness: string; amr_id: string; direction: string;
  services: { demand: unknown; batch_id: string; recipe_id: string; cnc_id: string; workpiece_ids: string[]; batch_size: number; share: number; benefit: number; completion_ms: number; direction_complete: boolean; cnc_ready_ms: number | null; bypass_count: number }[];
  plan: TransportPlan; timeline: { duration_ms: number; completion_ms: Record<string, number>; stops: Endpoint[] };
  total_benefit: number; score: number; weighted_completion_ms: number;
  useful_deliveries: number; loose_returns: number;
  transport_rounds: number; useful_per_round: number | null;
  retained_workpiece_ids: string[];
  reference_score: number | null; within_efficiency_budget: boolean | null;
  bypass_forced: boolean; excluded_in_pass: boolean; explanations: Explanation[];
}
export interface DecisionTrace {
  computation_us: number; descriptor_count: number; shortlist_count: number; combination_count: number;
  route_attempts: number; fill_preview_attempts: number;
  load_readiness: Record<string, { q_now: number; q_fill: number; waiting: boolean }>;
  search_limited: boolean; omitted_descriptors: number;
  run_id: string; revision: number; at_ms: number; candidates: Candidate[]; selected_candidate_id: string | null;
  evaluated_plans: number; feasible_plans: number; hidden_plans: number; rejected_plans: Record<string, number>; bypass_threshold: number;
  stop_reasons: Explanation[]; resource_rejections: { lot_id: string; operation_id: string; cnc_id: string | null; explanations: Explanation[] }[];
  cycle_starts: { batch_id: string; cnc_id: string; dispatchable: boolean; explanations: Explanation[] }[]; program_changes: Explanation[];
}
export interface Decision { scheduling_pass_us: number | null; purpose: string; trace: DecisionTrace; attempt: { action: string; committed_task_id: string | null; rejection: string | null } | null }
export interface ComputationTime { count: number; total_us: number; max_us: number; samples_us?: number[] }
export interface Metrics {
  useful_load_deliveries: number; useful_unload_deliveries: number; loose_returns: number;
  loose_cargo_onboard: Record<string, number>;
  useful_deliveries_per_completed_trip: number | null; peak_useful_load_utilization: number | null;
  completed_transport_rounds: number; useful_deliveries_per_completed_round: number | null;
  scheduler_evaluate: ComputationTime; scheduling_pass: ComputationTime;
  completion_ratio: number | null; remaining_pieces: number; dispatched_trips: number; completed_trips: number; completed_stops: number; program_changes: number;
  remaining_by_operation: { lot_id: string; operation_id: string; ready_pieces: number; wip_pieces: number; blocked_pieces: number; upstream_pieces: number; minimum_remainder: number }[]; admitted_pieces: number; active_pieces: number; exited_pieces: number; history_included: boolean; elapsed_ms: number; inventory: number; completed_pieces: number; waiting_pieces: number; wip_pieces: number; quality_blocked_pieces: number; unknown_location_pieces: number; placed_movements: number; completed_tasks: number; completed_batches: number; throughput_per_hour: number | null; makespan_ms: number | null; mean_serviced_wait_ms: number | null; max_observed_wait_ms: number; max_pending_bypass: number; cnc: Record<string, { busy_ms: number; unknown_ms: number; setup_ms: number; utilization: number | null }>; amr: Record<string, { busy_ms: number; unknown_ms: number; setup_ms: number; utilization: number | null }> }
export interface CommandReceipt {
  request_id: string; source_run_id: string; result_run_id: string; version: number;
  queue_us: number; execution_us: number; error: string | null;
}
export interface CommandStatus {
  server_id: string; version: number; run_id: string; status: 'completed' | 'unknown'; receipt: CommandReceipt | null;
}
export interface Snapshot {
  snapshot_build_us: number;
  command_receipts: CommandReceipt[];
  api_schema_version: number;
  configuration: Configuration;
  server_id: string; version: number; speed: number; auto_running: boolean; error: string | null;
  controls: { start: boolean; pause: boolean; resume: boolean; step: boolean; reset: boolean };
  trace_offset: number; hidden_core_events: number; hidden_simulation_events: number; cnc_progress: Record<string, number | null>; cnc_remaining_ms: Record<string, number | null>;
  report: {
    motions: Record<string, Motion>; notice: string | null;
    run_id: string; status: 'ready' | 'waiting_for_devices' | 'waiting_for_input' | 'waiting_for_manual_loading' | 'search_limited' | 'blocked' | 'complete' | 'empty'; failure: string | null; executed_ticks: number; metrics: Metrics;
    assumptions: string[]; simulation: { tick_ms: number; seed: number }; config: {
      models: Record<string, { routing: string[] }>; work_orders: Record<string, { model_id: string; quantity: number }>;
      lots: Record<string, { work_order_id: string }>; recipes: Record<string, Recipe>;
      cncs: Record<string, { cavity_ids: string[] }>; amrs: Record<string, { slot_ids: string[]; allow_mixed_payload: boolean }>;
      loading_areas: Record<string, { slot_ids: string[]; cargo_place_ms: number }>;
    };
    state: {
      current_owners: Record<string, string>;
      cargo_origins: Record<string, Position>;
      revision: number; mode: string; loading_mode: 'auto' | 'manual'; workpieces: Record<string, Piece>; cncs: Record<string, Cnc>;
      amrs: Record<string, { online: boolean; fault: boolean; needs_reconciliation: boolean; manually_busy: boolean; endpoint: Endpoint | null }>;
      batches: Record<string, Batch>; tasks: Record<string, Task>;
      operation_results: { batch_id: string; workpiece_id: string; operation_index: number; quality: string; completed_at: number; confirmed_at: number | null }[];
    };
    decision_records: Decision[]; dropped_simulation_events: number;
    event_log: { revision: number; at_ms: number; action: string; subject_id: string | null; detail: string }[];
    simulation_events: { at_ms: number; scheduled_for_ms: number | null; action: string; subject_id: string; detail: string }[];
    pending_events: { due_at: number; device_id: string; payload: unknown }[];
  };
}
export interface ControlSettings { poll_ms: number; speed_min: number; speed_max: number }
export interface Configuration {
  schema_version: number; assumptions: string[]; simulation: Snapshot['report']['simulation'];
  config: Omit<Snapshot['report']['config'], 'cncs' | 'amrs'> & {
    programs: Record<string, { revision: string }>;
    fixtures: Record<string, { cavity_ids: string[] }>;
    cncs: Record<string, { cavity_ids: string[]; initial_setup: Setup; program_changes: { from_program: string; to_program: string; duration_ms: number }[] }>;
    amrs: Record<string, { slot_ids: string[]; serves: Endpoint[]; empty_travel_ms: number; allow_mixed_payload: boolean }>;
    transport_timings: { amr_id: string; source: Endpoint; destination: Endpoint; travel_ms: number; pick_ms: number; place_ms: number }[];
  };
  workpieces: Record<string, Piece>;
}
export type Command = { kind: 'start' | 'pause' | 'resume' | 'step' } | { kind: 'reset'; configuration?: Configuration } | { kind: 'speed'; multiplier: number } | { kind: 'interact'; action: Interaction };
