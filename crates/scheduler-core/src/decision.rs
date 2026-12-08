//! Serializable explanations and stable waiting-demand identities.
use crate::domain::{Direction, Id, Millis};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DemandKey {
    Material { lot_id: Id, operation_index: usize },
    BatchTransport { batch_id: Id, direction: Direction },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingRecord {
    pub demand: DemandKey,
    pub first_business_ready_at: Millis,
    pub accumulated_ms: Millis,
    pub business_ready_since: Option<Millis>,
    /// Number of committed matching Batches at the time this episode was observed.
    /// Material keeps a stable key but must not inherit a previous Batch's Aging.
    pub commit_generation: u64,
    pub bypass_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness { Blocked, BusinessReady, Dispatchable }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    UnbatchableRemainder, WaitingUpstream, SetupRequired,
    InsufficientBatchQuantity, QualityBlocked, ConfigurationMismatch,
    CncUnavailable, BatchOccupied, SourceUnavailable, DestinationUnavailable,
    NoCompatibleAmr, WaitingForAmr, PhysicalStateUnknown,
    CapacityExceeded, RevalidationRejected, Selected, LowerRank,
    CandidateCreated, MatchingRecipe, PieceSelected, PieceNotSelected,
    WorkpieceReserved, OperationUnsupported, NoTransportRoute,
    TaskInProgress, BatchRunning, AwaitingCycleStart,
    RankingFactors, DurationOverflow, ExecutionValidationRejected,
    ProductionComplete, AwaitingFeedback, ProductionBlocked, NoWork, SearchLimited,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explanation {
    pub code: ReasonCode,
    pub subject_id: Option<Id>,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServiceTrace {
    pub demand: DemandKey,
    pub batch_id: Id,
    pub recipe_id: Id,
    pub cnc_id: Id,
    pub workpiece_ids: Vec<Id>,
    pub batch_size: usize,
    pub share: f64,
    pub benefit: f64,
    pub completion_ms: Millis,
    pub direction_complete: bool,
    pub cnc_ready_ms: Option<Millis>,
    pub bypass_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateTrace {
    pub candidate_id: Id,
    pub readiness: Readiness,
    pub amr_id: Id,
    pub direction: crate::domain::Direction,
    pub services: Vec<ServiceTrace>,
    pub plan: crate::domain::TransportPlan,
    pub timeline: crate::plan::Timeline,
    pub total_benefit: f64,
    pub score: f64,
    pub weighted_completion_ms: f64,
    #[serde(default)]
    pub useful_deliveries: usize,
    #[serde(default)]
    pub loose_returns: usize,
    #[serde(default)]
    pub transport_rounds: usize,
    #[serde(default)]
    pub useful_per_round: Option<f64>,
    /// Actual initial payload still onboard at the proposed end, never part of U.
    #[serde(default)]
    pub retained_workpiece_ids: Vec<Id>,
    #[serde(default)]
    pub reference_score: Option<f64>,
    #[serde(default)]
    pub within_efficiency_budget: Option<bool>,
    pub bypass_forced: bool,
    pub excluded_in_pass: bool,
    pub explanations: Vec<Explanation>,
}

/// Snapshot-local loading advice, never a material reservation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadReadiness {
    pub q_now: usize,
    pub q_fill: usize,
    pub waiting: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionTrace {
    pub run_id: Id,
    pub revision: u64,
    pub at_ms: Millis,
    pub selected_candidate_id: Option<Id>,
    pub candidates: Vec<CandidateTrace>,
    pub evaluated_plans: u64,
    pub feasible_plans: u64,
    pub hidden_plans: u64,
    pub rejected_plans: std::collections::BTreeMap<String, u64>,
    pub bypass_threshold: u64,
    pub computation_us: u64,
    pub descriptor_count: u64,
    pub shortlist_count: u64,
    pub combination_count: u64,
    pub route_attempts: u64,
    #[serde(default)]
    pub fill_preview_attempts: u64,
    #[serde(default)]
    pub load_readiness: std::collections::BTreeMap<Id, LoadReadiness>,
    pub search_limited: bool,
    pub omitted_descriptors: u64,
    pub stop_reasons: Vec<Explanation>,
    pub resource_rejections: Vec<ResourceRejection>,
    pub cycle_starts: Vec<CycleStartTrace>,
    pub program_changes: Vec<Explanation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceRejection {
    pub lot_id: Id,
    pub operation_id: Id,
    pub cnc_id: Option<Id>,
    pub explanations: Vec<Explanation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleStartTrace {
    pub batch_id: Id,
    pub cnc_id: Id,
    pub dispatchable: bool,
    pub explanations: Vec<Explanation>,
}
