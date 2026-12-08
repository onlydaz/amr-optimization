use scheduler_core::{aging::SchedulerMemory, decision::DemandKey, *};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Wall-clock computation only; never contributes to simulated elapsed time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ComputationTime {
    pub count: u64, pub total_us: u64, pub max_us: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples_us: Vec<u64>,
}

impl ComputationTime {
    pub(crate) fn record(&mut self, duration_us: u64) {
        self.count = self.count.saturating_add(1);
        self.total_us = self.total_us.saturating_add(duration_us);
        self.max_us = self.max_us.max(duration_us);
        self.samples_us.push(duration_us);
    }
    fn project(&self, include_history: bool) -> Self {
        Self { count: self.count, total_us: self.total_us, max_us: self.max_us,
            samples_us: if include_history { self.samples_us.clone() } else { Vec::new() } }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceUtilization {
    pub busy_ms: Millis,
    pub unknown_ms: Millis,
    pub utilization: Option<f64>,
    pub setup_ms: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemainingInventory {
    pub lot_id: Id,
    pub operation_id: Id,
    pub ready_pieces: usize,
    pub wip_pieces: usize,
    pub blocked_pieces: usize,
    pub upstream_pieces: usize,
    pub minimum_remainder: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServiceWait {
    pub demand: DemandKey,
    pub committed_at: Millis,
    pub waiting_ms: Millis,
    pub bypass_forced: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub scheduler_evaluate: ComputationTime,
    pub scheduling_pass: ComputationTime,
    pub completion_ratio: Option<f64>,
    pub remaining_pieces: usize,
    pub remaining_by_operation: Vec<RemainingInventory>,
    pub dispatched_trips: usize,
    pub completed_trips: usize,
    #[serde(default)]
    pub useful_load_deliveries: usize,
    #[serde(default)]
    pub useful_unload_deliveries: usize,
    #[serde(default)]
    pub loose_returns: usize,
    /// Current unbatched payload with protected cargo homes; a gauge, not deliveries.
    #[serde(default)]
    pub loose_cargo_onboard: BTreeMap<Id, usize>,
    #[serde(default)]
    pub useful_deliveries_per_completed_trip: Option<f64>,
    #[serde(default)]
    pub completed_transport_rounds: usize,
    #[serde(default)]
    pub useful_deliveries_per_completed_round: Option<f64>,
    /// Capacity-weighted peak useful occupancy over completed trips, not U/capacity.
    #[serde(default)]
    pub peak_useful_load_utilization: Option<f64>,
    pub completed_stops: usize,
    pub program_changes: usize,
    pub admitted_pieces: usize,
    pub active_pieces: usize,
    pub exited_pieces: usize,
    pub history_included: bool,
    pub elapsed_ms: Millis,
    pub inventory: usize,
    pub completed_pieces: usize,
    pub waiting_pieces: usize,
    pub wip_pieces: usize,
    pub quality_blocked_pieces: usize,
    pub unknown_location_pieces: usize,
    pub placed_movements: usize,
    pub completed_tasks: usize,
    pub completed_batches: usize,
    pub throughput_per_hour: Option<f64>,
    pub makespan_ms: Option<Millis>,
    pub cnc: BTreeMap<Id, DeviceUtilization>,
    pub amr: BTreeMap<Id, DeviceUtilization>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub serviced_waits: Vec<ServiceWait>,
    pub mean_serviced_wait_ms: Option<f64>,
    pub max_observed_wait_ms: Millis,
    pub max_pending_bypass: u64,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub pending_waits: Vec<decision::WaitingRecord>,
}

#[derive(Clone, Debug)]
pub(crate) struct Accumulator {
    evaluate_time: ComputationTime,
    pass_time: ComputationTime,
    cnc: BTreeMap<Id, (Millis, Millis)>,
    amr: BTreeMap<Id, (Millis, Millis)>,
    waits: Vec<ServiceWait>,
    max_wait: Millis,
    first_complete: Option<Millis>,
    setup: BTreeMap<Id, Millis>,
}

pub(crate) fn piece_complete(state: &State, id: &str, piece: &Workpiece) -> bool {
    if matches!(piece.location, Location::Exited { .. }) { return true; }
    let order = &state.config().work_orders[&state.config().lots[&piece.lot_id].work_order_id];
    piece.next_operation == state.config().models[&order.model_id].routing.len() &&
        piece.quality == Quality::Ok && matches!(piece.location.position(), Some(Position::LoadingSlot { .. })) &&
        state.batch_for_workpiece(id).is_none()
}

pub(crate) fn inventory_complete(state: &State) -> bool {
    !state.workpieces().is_empty() && state.workpieces().iter().all(|(id, piece)| piece_complete(state, id, piece))
}

/// Reconstruct confirmed completed trips using immutable sources and ordered steps.
/// Retained cargo and loose returns occupy real slots but are not useful deliveries.
fn peak_useful_slots(movements: &[Movement], steps: &[TransportStep]) -> usize {
    let useful: BTreeMap<_, _> = movements.iter().filter(|m| m.batch_id.is_some())
        .map(|m| (m.workpiece_id.as_str(), m)).collect();
    let mut onboard = useful.values().filter(|m| m.initially_onboard()).count();
    let mut peak = onboard;
    for step in steps {
        if useful.contains_key(step.workpiece_id.as_str()) {
            if step.placing { onboard -= 1; } else { onboard += 1; }
            peak = peak.max(onboard);
        }
    }
    peak
}

impl Accumulator {
    pub fn new(state: &State) -> Self {
        Self { evaluate_time: ComputationTime::default(), pass_time: ComputationTime::default(), cnc: state.cncs().keys().map(|id| (id.clone(), (0, 0))).collect(),
            amr: state.amrs().keys().map(|id| (id.clone(), (0, 0))).collect(),
            waits: Vec::new(), max_wait: 0, first_complete: None, setup: BTreeMap::new() }
    }

    /// Integrate the previously observed state over [now, next tick).
    pub fn advance(&mut self, state: &State, delta: Millis) {
        for (id, cnc) in state.cncs() {
            let (busy, unknown) = self.cnc.get_mut(id).unwrap();
            if cnc.needs_reconciliation { *unknown += delta; }
            else if cnc.production == ProductionState::Running { *busy += delta; }
            else if cnc.production == ProductionState::SettingUp { *self.setup.entry(id.clone()).or_default() += delta; }
        }
        for (id, amr) in state.amrs() {
            let (busy, unknown) = self.amr.get_mut(id).unwrap();
            if amr.needs_reconciliation { *unknown += delta; }
            else if state.active_transport_for_amr(id).map_or(false, |(_, task)| task.status == TaskStatus::Accepted) { *busy += delta; }
        }
    }

    pub fn observe(&mut self, state: &State, memory: &SchedulerMemory) {
        for record in &memory.waiting { self.max_wait = self.max_wait.max(record.accumulated_ms); }
        if inventory_complete(state) {
            if self.first_complete.is_none() { self.first_complete = Some(state.now_ms()); }
        } else {
            // Manual admission may reopen inventory after an earlier completion.
            self.first_complete = None;
        }
    }

    pub fn record_evaluate(&mut self, duration_us: u64) { self.evaluate_time.record(duration_us); }
    pub fn record_schedule(&mut self, duration_us: u64) { self.pass_time.record(duration_us); }

    pub fn served(&mut self, record: ServiceWait) { self.waits.push(record); }

    pub fn snapshot(&self, state: &State, memory: &SchedulerMemory) -> Metrics {
        self.project(state, memory, true)
    }

    /// Keep all aggregate calculations, without cloning histories unused by Web.
    pub fn summary(&self, state: &State, memory: &SchedulerMemory) -> Metrics {
        self.project(state, memory, false)
    }

    fn project(&self, state: &State, memory: &SchedulerMemory, include_history: bool) -> Metrics {
        let elapsed = state.now_ms();
        // Count current claims once; released membership in older batches is history.
        let owners = state.current_owners();
        let completed = state.workpieces().iter().filter(|(id, w)| piece_complete(state, id, w)).count();
        let duration = |map: &BTreeMap<Id, (Millis, Millis)>| -> BTreeMap<Id, DeviceUtilization> { map.iter().map(|(id, (busy, unknown))|
            (id.clone(), DeviceUtilization { busy_ms: *busy, unknown_ms: *unknown,
                utilization: (elapsed > 0).then(|| *busy as f64 / elapsed as f64), setup_ms: 0 })).collect() };
        let total_wait: u128 = self.waits.iter().map(|r| u128::from(r.waiting_ms)).sum();
        let mut cnc = duration(&self.cnc);
        for (id, device) in &mut cnc { device.setup_ms = self.setup.get(id).copied().unwrap_or(0); }
        let mut remaining_by_operation = Vec::new();
        for (lot_id, lot) in &state.config().lots {
            let model = &state.config().models[&state.config().work_orders[&lot.work_order_id].model_id];
            for (index, op) in model.routing.iter().enumerate() {
                let current: Vec<_> = state.workpieces().iter().filter(|(_, w)| &w.lot_id == lot_id && w.next_operation == index && !matches!(w.location, Location::Exited { .. })).collect();
                if current.is_empty() { continue; }
                let ready_pieces = current.iter().filter(|(id, w)| w.quality == Quality::Ok && !owners.contains_key(*id) && matches!(w.location.position(), Some(Position::LoadingSlot { .. } | Position::AmrSlot { .. }))).count();
                let wip_pieces = current.iter().filter(|(id, _)| owners.contains_key(*id)).count();
                let blocked_pieces = current.iter().filter(|(_, w)| w.quality != Quality::Ok || matches!(w.location, Location::Unknown { .. })).count();
                let upstream_pieces = state.workpieces().values().filter(|w| &w.lot_id == lot_id && w.next_operation < index && matches!(w.quality, Quality::Ok | Quality::Pending)).count();
                let minimum_remainder = plan::batch_quantity_options(state, lot_id, index).iter()
                    .map(|(members, sizes)| plan::minimum_remainder(members.len(), sizes)).sum();
                remaining_by_operation.push(RemainingInventory { lot_id: lot_id.clone(), operation_id: op.clone(), ready_pieces, wip_pieces, blocked_pieces,
                    upstream_pieces, minimum_remainder });
            }
        }
        let mut dispatched_trips = 0;
        let mut completed_trips = 0;
        let mut useful_load_deliveries = 0;
        let mut useful_unload_deliveries = 0;
        let mut loose_returns = 0;
        let mut completed_useful = 0;
        let mut completed_transport_rounds = 0;
        let mut peak_slots = 0u128;
        let mut capacity_slots = 0u128;
        for task in state.tasks().values() {
            if let TaskKind::Transport { amr_id, direction, movements, steps, .. } = &task.kind {
                dispatched_trips += usize::from(task.sent_at.is_some());
                let useful = movements.iter().filter(|m| m.stage == MoveStage::Placed && m.batch_id.is_some()).count();
                match direction {
                    Direction::Load => useful_load_deliveries += useful,
                    Direction::Unload => useful_unload_deliveries += useful,
                }
                loose_returns += movements.iter().filter(|m| m.stage == MoveStage::Placed && m.batch_id.is_none()).count();
                if task.status == TaskStatus::Completed {
                    completed_trips += 1;
                    completed_useful += useful;
                    completed_transport_rounds += plan::useful_transport_rounds(*direction, movements, steps)
                        .expect("Completed transport has validated movements and steps");
                    peak_slots += peak_useful_slots(movements, steps) as u128;
                    capacity_slots += state.config().amrs[amr_id].slot_ids.len() as u128;
                }
            }
        }
        Metrics {
            scheduler_evaluate: self.evaluate_time.project(include_history), scheduling_pass: self.pass_time.project(include_history),
            completion_ratio: (!state.admissions().is_empty()).then(|| completed as f64 / state.admissions().len() as f64),
            remaining_pieces: state.admissions().len().saturating_sub(completed),
            remaining_by_operation,
            dispatched_trips, completed_trips, useful_load_deliveries, useful_unload_deliveries, loose_returns,
            loose_cargo_onboard: state.amrs().keys().map(|amr| (amr.clone(), state.cargo_origins().keys().filter(|id|
                matches!(state.workpieces()[*id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).count())).collect(),
            useful_deliveries_per_completed_trip: (completed_trips > 0).then(|| completed_useful as f64 / completed_trips as f64),
            completed_transport_rounds,
            useful_deliveries_per_completed_round: (completed_transport_rounds > 0).then(|| completed_useful as f64 / completed_transport_rounds as f64),
            peak_useful_load_utilization: (capacity_slots > 0).then(|| peak_slots as f64 / capacity_slots as f64),
            completed_stops: state.tasks().values().map(|t| match &t.kind {
                TaskKind::Transport { movements, .. } => t.batch_ids().iter().filter(|id| movements.iter().filter(|m| m.batch_id.as_ref() == Some(*id)).all(|m| m.stage == MoveStage::Placed)).count(),
                _ => 0,
            }).sum(),
            program_changes: state.tasks().values().filter(|t| t.status == TaskStatus::Completed && t.kind == TaskKind::ChangeProgram).count(),
            admitted_pieces: state.admissions().len(),
            active_pieces: state.workpieces().values().filter(|w| !matches!(w.location, Location::Exited { .. })).count(),
            exited_pieces: state.workpieces().values().filter(|w| matches!(w.location, Location::Exited { .. })).count(),
            history_included: include_history,
            elapsed_ms: elapsed, inventory: state.workpieces().len(), completed_pieces: completed,
            waiting_pieces: state.workpieces().iter().filter(|(id, w)| w.quality == Quality::Ok &&
                matches!(w.location.position(), Some(Position::LoadingSlot { .. } | Position::AmrSlot { .. })) &&
                !owners.contains_key(*id) && !piece_complete(state, id, w)).count(),
            wip_pieces: owners.len(),
            quality_blocked_pieces: state.workpieces().values().filter(|w| w.quality != Quality::Ok).count(),
            unknown_location_pieces: state.workpieces().values().filter(|w| matches!(w.location, Location::Unknown { .. })).count(),
            placed_movements: state.feedback_events().values().filter(|f| matches!(f, Feedback::Placed { .. })).count(),
            completed_tasks: state.tasks().values().filter(|t| t.status == TaskStatus::Completed).count(),
            completed_batches: state.batches().values().filter(|b| b.phase == BatchPhase::Closed).count(),
            throughput_per_hour: (elapsed > 0).then(|| completed as f64 * 3_600_000.0 / elapsed as f64),
            makespan_ms: if inventory_complete(state) { self.first_complete } else { None },
            cnc, amr: duration(&self.amr),
            serviced_waits: if include_history { self.waits.clone() } else { Vec::new() },
            mean_serviced_wait_ms: (!self.waits.is_empty()).then(|| total_wait as f64 / self.waits.len() as f64),
            max_observed_wait_ms: self.max_wait, max_pending_bypass: memory.waiting.iter().map(|w| w.bypass_count).max().unwrap_or(0),
            pending_waits: if include_history { memory.waiting.clone() } else { Vec::new() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movement(id: &str, onboard: bool, batch: bool) -> Movement {
        Movement {
            batch_id: batch.then(|| "batch".into()), workpiece_id: id.into(),
            source: if onboard { Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: id.into() } }
                else { Position::LoadingSlot { area_id: "LA-1".into(), slot_id: id.into() } },
            destination: Position::CncCavity { cnc_id: "CNC-1".into(), cavity_id: id.into() },
            amr_slot_id: id.into(), stage: MoveStage::Placed, placed_at: Some(100), pick_ms: 100, place_ms: 100,
        }
    }

    #[test]
    fn slot_reuse_separates_useful_delivery_count_from_peak_occupancy() {
        let movements = vec![movement("one", false, true), movement("two", false, true), movement("three", false, true)];
        let steps: Vec<_> = [("one", false), ("two", false), ("one", true), ("two", true), ("three", false), ("three", true)]
            .into_iter().map(|(id, placing)| TransportStep { workpiece_id: id.into(), placing }).collect();
        assert_eq!(movements.len(), 3);
        assert_eq!(peak_useful_slots(&movements, &steps), 2);
    }

    #[test]
    fn manual_payload_is_initially_onboard_and_loose_returns_are_not_useful() {
        let movements = vec![movement("useful", true, true), movement("return", true, false)];
        let steps = vec![TransportStep { workpiece_id: "return".into(), placing: true }, TransportStep { workpiece_id: "useful".into(), placing: true }];
        assert_eq!(peak_useful_slots(&movements, &steps), 1);
        assert_eq!(peak_useful_slots(&[], &[]), 0);
    }

    #[test]
    fn fresh_run_and_summary_have_no_confirmed_transport_statistics() {
        let c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let state = scheduler_core::execution::initialize(c, "metrics-empty".into()).unwrap();
        let memory = SchedulerMemory::new(&state);
        let accumulator = Accumulator::new(&state);
        let full = accumulator.snapshot(&state, &memory);
        let summary = accumulator.summary(&state, &memory);
        assert_eq!(full.useful_load_deliveries, 0);
        assert_eq!(full.useful_unload_deliveries, 0);
        assert_eq!(full.loose_returns, 0);
        assert_eq!(full.useful_deliveries_per_completed_trip, None);
        assert_eq!(full.completed_transport_rounds, 0);
        assert_eq!(full.useful_deliveries_per_completed_round, None);
        assert_eq!(full.peak_useful_load_utilization, None);
        assert_eq!(full.useful_load_deliveries, summary.useful_load_deliveries);
        assert_eq!(full.peak_useful_load_utilization, summary.peak_useful_load_utilization);
    }

    #[test]
    fn loose_onboard_cargo_is_a_gauge_not_a_delivery_or_return() {
        let c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let mut state = scheduler_core::execution::initialize(c.clone(), "cargo-gauge".into()).unwrap();
        scheduler_core::execution::set_loading_mode(&mut state, LoadingMode::Manual).unwrap();
        for i in 1..=2 {
            let id = format!("w{i:03}"); let source = state.workpieces()[&id].location.position().unwrap().clone();
            scheduler_core::execution::move_manual_piece(&mut state, "AMR-1", &id, &source,
                &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{i}") }).unwrap();
        }
        let memory = SchedulerMemory::new(&state);
        let accumulator = Accumulator::new(&state);
        let full = accumulator.snapshot(&state, &memory);
        let summary = accumulator.summary(&state, &memory);
        assert_eq!(full.loose_cargo_onboard["AMR-1"], 2);
        assert_eq!(full.loose_cargo_onboard, summary.loose_cargo_onboard);
        assert_eq!(full.useful_load_deliveries, 0);
        assert_eq!(full.loose_returns, 0);
        let fresh = scheduler_core::execution::initialize(c, "cargo-reset".into()).unwrap();
        assert_eq!(Accumulator::new(&fresh).snapshot(&fresh, &SchedulerMemory::new(&fresh)).loose_cargo_onboard["AMR-1"], 0);
    }
}
