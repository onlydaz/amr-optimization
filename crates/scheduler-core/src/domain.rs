use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

pub type Id = String;
pub type Millis = u64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub routing: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkOrder {
    pub model_id: Id,
    pub quantity: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lot {
    pub work_order_id: Id,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    pub cavity_ids: BTreeSet<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub program_id: Id,
    pub program_revision: String,
    pub fixture_id: Id,
    pub confirmed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub cnc_id: Id,
    pub model_id: Id,
    pub operation_id: Id,
    pub program_id: Id,
    pub program_revision: String,
    pub fixture_id: Id,
    pub cavity_ids: BTreeSet<Id>,
    pub cycle_ms: Millis,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CncConfig {
    pub cavity_ids: BTreeSet<Id>,
    pub initial_setup: Setup,
    #[serde(default)]
    pub program_changes: Vec<ProgramChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramChange {
    pub from_program: Id,
    pub to_program: Id,
    pub duration_ms: Millis,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Endpoint { Cnc(Id), LoadingArea(Id) }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmrConfig {
    pub slot_ids: BTreeSet<Id>,
    pub serves: BTreeSet<Endpoint>,
    #[serde(default = "default_empty_travel")]
    pub empty_travel_ms: Millis,
    #[serde(default = "default_true")]
    pub allow_mixed_payload: bool,
}

fn default_empty_travel() -> Millis { 1200 }
fn default_true() -> bool { true }
fn default_cargo_place() -> Millis { 1000 }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadingArea {
    pub slot_ids: BTreeSet<Id>,
    #[serde(default = "default_cargo_place")]
    pub cargo_place_ms: Millis,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransportTiming {
    pub amr_id: Id,
    pub source: Endpoint,
    pub destination: Endpoint,
    pub travel_ms: Millis,
    pub pick_ms: Millis,
    pub place_ms: Millis,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub models: BTreeMap<Id, Model>,
    pub work_orders: BTreeMap<Id, WorkOrder>,
    pub lots: BTreeMap<Id, Lot>,
    pub programs: BTreeMap<Id, Program>,
    pub fixtures: BTreeMap<Id, Fixture>,
    pub recipes: BTreeMap<Id, Recipe>,
    pub cncs: BTreeMap<Id, CncConfig>,
    pub amrs: BTreeMap<Id, AmrConfig>,
    pub loading_areas: BTreeMap<Id, LoadingArea>,
    pub transport_timings: Vec<TransportTiming>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Position {
    LoadingSlot { area_id: Id, slot_id: Id },
    CncCavity { cnc_id: Id, cavity_id: Id },
    AmrSlot { amr_id: Id, slot_id: Id },
}

impl Position {
    pub fn endpoint(&self) -> Option<Endpoint> {
        match self {
            Self::LoadingSlot { area_id, .. } => Some(Endpoint::LoadingArea(area_id.clone())),
            Self::CncCavity { cnc_id, .. } => Some(Endpoint::Cnc(cnc_id.clone())),
            Self::AmrSlot { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "certainty", rename_all = "snake_case")]
pub enum Location {
    Known { position: Position },
    Unknown { last_confirmed: Position, task_id: Id },
    Exited { at_ms: Millis },
}

impl Location {
    pub fn known(position: Position) -> Self { Self::Known { position } }
    pub fn position(&self) -> Option<&Position> {
        match self {
            Self::Known { position } => Some(position),
            Self::Unknown { .. } | Self::Exited { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality { Pending, Ok, Ng, Hold, Rework, Scrap }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workpiece {
    pub lot_id: Id,
    pub location: Location,
    /// Index of the next routing step. Routing length means all OPs passed.
    pub next_operation: usize,
    pub quality: Quality,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationParameters {
    pub tick_ms: Millis,
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub schema_version: u32,
    /// Labels simulation assumptions; these are not verified factory parameters.
    pub assumptions: Vec<String>,
    pub simulation: SimulationParameters,
    pub config: Config,
    pub workpieces: BTreeMap<Id, Workpiece>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionState { Ready, SettingUp, Loading, Running, Completed, Unloading, Stopped }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CncRuntime {
    pub production: ProductionState,
    pub setup: Setup,
    pub online: bool,
    pub alarm: bool,
    pub interlock: bool,
    pub needs_reconciliation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmrRuntime {
    pub online: bool,
    pub fault: bool,
    pub needs_reconciliation: bool,
    pub manually_busy: bool,
    pub endpoint: Option<Endpoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchPhase { AwaitingSetup, Loading, ReadyToStart, Running, Completed, Unloading, Closed, Cancelled }

impl BatchPhase {
    pub fn active(self) -> bool { !matches!(self, Self::Closed | Self::Cancelled) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchMember {
    pub workpiece_id: Id,
    pub cavity_id: Id,
    pub return_slot: Position,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub recipe_id: Id,
    pub lot_id: Id,
    pub operation_index: usize,
    pub members: Vec<BatchMember>,
    pub phase: BatchPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction { Load, Unload }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveStage { AtSource, Picked, Placed }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    pub batch_id: Option<Id>,
    pub workpiece_id: Id,
    pub source: Position,
    pub destination: Position,
    pub amr_slot_id: Id,
    pub stage: MoveStage,
    pub placed_at: Option<Millis>,
    pub pick_ms: Millis,
    pub place_ms: Millis,
}

impl Movement {
    pub fn initially_onboard(&self) -> bool { matches!(self.source, Position::AmrSlot { .. }) }
    pub fn initial_stage(&self) -> MoveStage { if self.initially_onboard() { MoveStage::Picked } else { MoveStage::AtSource } }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportStep { pub workpiece_id: Id, pub placing: bool }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedBatch { pub batch_id: Id, pub batch: Batch }

/// A proposed one-for-one replacement; cavity comes from the old member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembershipChange {
    pub batch_id: Id,
    pub old_workpiece_id: Id,
    pub new_workpiece_id: Id,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportPlan {
    pub amr_id: Id,
    pub direction: Direction,
    pub new_batches: Vec<PlannedBatch>,
    #[serde(default)]
    pub membership_changes: Vec<MembershipChange>,
    pub movements: Vec<Movement>,
    pub steps: Vec<TransportStep>,
    pub return_to: Option<Endpoint>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskKind {
    Transport { amr_id: Id, direction: Direction, movements: Vec<Movement>, steps: Vec<TransportStep>, next_step: usize, return_to: Option<Endpoint> },
    StartCycle,
    ChangeProgram,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus { Prepared, Sent, Accepted, Completed, Failed, Unknown }

impl TaskStatus {
    pub fn active(self) -> bool { !matches!(self, Self::Completed | Self::Failed) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Primary batch for display and local CNC commands. Transport ownership is
    /// determined by movement.batch_id, never by this compatibility field.
    pub batch_id: Option<Id>,
    pub kind: TaskKind,
    pub status: TaskStatus,
    pub created_at: Millis,
    pub sent_at: Option<Millis>,
    pub accepted_at: Option<Millis>,
    pub finished_at: Option<Millis>,
    pub issue: Option<String>,
}

impl Task {
    pub fn owns_batch(&self, batch_id: &str) -> bool {
        self.status.active() && match &self.kind {
            TaskKind::Transport { movements, .. } => movements.iter().any(|m|
                m.batch_id.as_deref() == Some(batch_id) && m.stage != MoveStage::Placed),
            _ => self.batch_id.as_deref() == Some(batch_id),
        }
    }

    pub fn batch_ids(&self) -> BTreeSet<Id> {
        match &self.kind {
            TaskKind::Transport { movements, .. } => movements.iter().filter_map(|m| m.batch_id.clone()).collect(),
            _ => self.batch_id.iter().cloned().collect(),
        }
    }
    pub fn local_batch(&self) -> &str { self.batch_id.as_deref().unwrap_or("") }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationResult {
    pub batch_id: Id,
    pub workpiece_id: Id,
    pub operation_index: usize,
    pub quality: Quality,
    pub completed_at: Millis,
    pub confirmed_at: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Feedback {
    Accepted { task_id: Id },
    Picked { task_id: Id, workpiece_id: Id },
    Placed { task_id: Id, workpiece_id: Id },
    TransportCompleted { task_id: Id },
    ProgramChanged { task_id: Id },
    CycleStarted { task_id: Id },
    CycleCompleted { batch_id: Id, start_task_id: Id },
    QualityReported { batch_id: Id, workpiece_id: Id, quality: Quality },
    /// Device explicitly attests that no execution/pickup occurred.
    RejectedBeforeExecution { task_id: Id, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackEnvelope {
    pub run_id: Id,
    pub event_id: Id,
    pub feedback: Feedback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode { Paused, Running }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    pub revision: u64,
    pub at_ms: Millis,
    pub action: String,
    pub subject_id: Id,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadingMode { Auto, Manual }

/// Only the future State Owner may mutate this value. Snapshots are read-only.
#[derive(Clone, Debug)]
pub struct State {
    pub(crate) configuration: Configuration,
    pub(crate) run_id: Id,
    pub(crate) revision: u64,
    pub(crate) now_ms: Millis,
    pub(crate) mode: RunMode,
    pub(crate) loading_mode: LoadingMode,
    pub(crate) workpieces: BTreeMap<Id, Workpiece>,
    pub(crate) admissions: BTreeMap<Id, Admission>,
    pub(crate) cncs: BTreeMap<Id, CncRuntime>,
    pub(crate) amrs: BTreeMap<Id, AmrRuntime>,
    pub(crate) batches: BTreeMap<Id, Batch>,
    pub(crate) tasks: BTreeMap<Id, Task>,
    pub(crate) operation_results: Vec<OperationResult>,
    pub(crate) feedback_events: BTreeMap<Id, Feedback>,
    pub(crate) event_log: Vec<EventRecord>,
    pub(crate) cargo_origins: BTreeMap<Id, Position>,
    /// Derived from immutable receipts/results, never serialized or authoritative.
    /// Shared by all read-only candidate checks; Execution invalidates on history changes.
    pub(crate) unload_history: OnceLock<Arc<UnloadHistory>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct UnloadHistory {
    returned: BTreeMap<Id, BTreeMap<Id, Millis>>,
    released: BTreeMap<Id, BTreeMap<Id, Millis>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Admission {
    pub lot_id: Id,
    pub initial_operation: usize,
    pub admitted_at: Millis,
}

impl State {
    pub(crate) fn invalidate_unload_history(&mut self) { let _ = self.unload_history.take(); }

    fn unload_history(&self) -> &UnloadHistory {
        self.unload_history.get_or_init(|| {
            let mut history = UnloadHistory::default();
            for task in self.tasks.values() {
                if let TaskKind::Transport { direction: Direction::Unload, movements, .. } = &task.kind {
                    for movement in movements {
                        if movement.stage != MoveStage::Placed { continue; }
                        let Some(at) = movement.placed_at else { continue; };
                        let Some(batch_id) = &movement.batch_id else { continue; };
                        let Some(batch) = self.batches.get(batch_id) else { continue; };
                        if !batch.members.iter().any(|m| m.workpiece_id == movement.workpiece_id &&
                            m.return_slot == movement.destination) { continue; }
                        history.returned.entry(batch_id.clone()).or_default()
                            .entry(movement.workpiece_id.clone()).and_modify(|old| *old = (*old).min(at)).or_insert(at);
                    }
                }
            }
            for result in &self.operation_results {
                if result.quality != Quality::Ok { continue; }
                let Some(confirmed) = result.confirmed_at else { continue; };
                let Some(batch) = self.batches.get(&result.batch_id) else { continue; };
                if result.operation_index != batch.operation_index { continue; }
                if let Some(at) = history.returned.get(&result.batch_id).and_then(|m| m.get(&result.workpiece_id)) {
                    history.released.entry(result.batch_id.clone()).or_default()
                        .insert(result.workpiece_id.clone(), confirmed.max(*at));
                }
            }
            Arc::new(history)
        })
    }

    /// Historical delivery proof remains true after a later OP moves the piece elsewhere.
    pub fn unload_returned_at(&self, batch_id: &str, workpiece_id: &str) -> Option<Millis> {
        self.unload_history().returned.get(batch_id)?.get(workpiece_id).copied()
    }
    pub fn member_released_at(&self, batch_id: &str, workpiece_id: &str) -> Option<Millis> {
        self.unload_history().released.get(batch_id)?.get(workpiece_id).copied()
    }
    pub fn owns_member(&self, batch_id: &str, member: &BatchMember) -> bool {
        self.batches.get(batch_id).map_or(false, |b| b.phase.active()) &&
            self.member_released_at(batch_id, &member.workpiece_id).is_none()
    }
    pub fn configuration(&self) -> &Configuration { &self.configuration }
    pub fn run_id(&self) -> &str { &self.run_id }
    pub fn revision(&self) -> u64 { self.revision }
    pub fn now_ms(&self) -> Millis { self.now_ms }
    pub fn mode(&self) -> RunMode { self.mode }
    pub fn loading_mode(&self) -> LoadingMode { self.loading_mode }
    pub fn workpieces(&self) -> &BTreeMap<Id, Workpiece> { &self.workpieces }
    pub fn admissions(&self) -> &BTreeMap<Id, Admission> { &self.admissions }
    pub fn cncs(&self) -> &BTreeMap<Id, CncRuntime> { &self.cncs }
    pub fn amrs(&self) -> &BTreeMap<Id, AmrRuntime> { &self.amrs }
    pub fn batches(&self) -> &BTreeMap<Id, Batch> { &self.batches }
    pub fn tasks(&self) -> &BTreeMap<Id, Task> { &self.tasks }
    pub fn operation_results(&self) -> &[OperationResult] { &self.operation_results }
    pub fn feedback_events(&self) -> &BTreeMap<Id, Feedback> { &self.feedback_events }
    pub fn event_log(&self) -> &[EventRecord] { &self.event_log }
    pub fn cargo_origins(&self) -> &BTreeMap<Id, Position> { &self.cargo_origins }
    pub fn material_home(&self, id: &str) -> Option<&Position> {
        self.cargo_origins.get(id).or_else(|| self.batch_for_workpiece(id).and_then(|(_, b)| b.members.iter().find(|m| m.workpiece_id == id).map(|m| &m.return_slot)))
            .or_else(|| self.workpieces.get(id)?.location.position()
            .filter(|p| matches!(p, Position::LoadingSlot { .. })))
    }
    pub fn config(&self) -> &Config { &self.configuration.config }
    pub fn active_batch_for_cnc(&self, cnc_id: &str) -> Option<(&Id, &Batch)> {
        self.batches.iter().find(|(_, b)| b.phase.active() && self.config().recipes[&b.recipe_id].cnc_id == cnc_id)
    }
    pub fn batch_for_workpiece(&self, workpiece_id: &str) -> Option<(&Id, &Batch)> {
        self.batches.iter().find(|(id, b)| b.phase.active() && b.members.iter().any(|m|
            m.workpiece_id == workpiece_id && self.owns_member(id, m)))
    }
    /// Snapshot projection of current claims; membership remains the historical record.
    pub fn current_owners(&self) -> BTreeMap<Id, Id> {
        self.batches.iter().filter(|(_, b)| b.phase.active()).flat_map(|(id, b)|
            b.members.iter().filter(move |m| self.owns_member(id, m))
                .map(move |m| (m.workpiece_id.clone(), id.clone()))).collect()
    }
    pub fn active_transport_for_amr(&self, amr_id: &str) -> Option<(&Id, &Task)> {
        self.tasks.iter().find(|(_, t)| t.status.active() && matches!(&t.kind, TaskKind::Transport { amr_id: id, .. } if id == amr_id))
    }
    pub fn position_occupant(&self, position: &Position) -> Option<&Id> {
        self.workpieces.iter().find_map(|(id, w)| (w.location.position() == Some(position)).then_some(id))
    }
    pub fn return_slot_owner(&self, position: &Position) -> Option<&Id> {
        self.batches.iter().find_map(|(id, b)| (b.phase.active() && b.members.iter().any(|m|
            &m.return_slot == position && self.owns_member(id, m))).then_some(id))
            .or_else(|| self.cargo_origins.iter().find_map(|(id, p)| (p == position).then_some(id)))
    }
}
