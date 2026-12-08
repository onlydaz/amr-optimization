//! Pure demand history, wait metrics and commit-counted bounded bypass.
use crate::{decision::{DemandKey, WaitingRecord}, domain::{Id, Millis, State}, require, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerMemory {
    pub run_id: Id,
    pub observed_at: Millis,
    pub observed_revision: u64,
    /// Vec keeps the JSON representation valid (enum keys cannot be JSON object keys).
    pub waiting: Vec<WaitingRecord>,
    pub last_counted_commit_revision: u64,
}

impl SchedulerMemory {
    pub fn new(state: &State) -> Self {
        Self { run_id: state.run_id().into(), observed_at: state.now_ms(),
            observed_revision: state.revision(), waiting: Vec::new(), last_counted_commit_revision: 0 }
    }
}

pub(crate) struct DemandObservation {
    pub key: DemandKey,
    pub business_ready: bool,
    pub commit_generation: u64,
}

/// Observation at t applies the previous readiness to [last_t, t), then records
/// the new readiness. The owner must observe every business transition boundary.
pub(crate) fn observe(state: &State, previous: &SchedulerMemory,
    demands: &[DemandObservation]) -> Result<SchedulerMemory> {
    require(previous.run_id == state.run_id(), "Reset SchedulerMemory for a new run")?;
    require(previous.observed_at <= state.now_ms() && previous.observed_revision <= state.revision(), "Scheduler observation cannot go backwards")?;
    let mut seen = BTreeSet::new();
    for record in &previous.waiting {
        require(seen.insert(&record.demand), "Duplicate waiting demand in SchedulerMemory")?;
        require(record.first_business_ready_at <= previous.observed_at, "Waiting start is in the future")?;
        if let Some(since) = record.business_ready_since {
            require(since >= record.first_business_ready_at && since <= previous.observed_at, "Invalid business-ready interval")?;
        }
    }
    let elapsed = state.now_ms() - previous.observed_at;
    let mut waiting = Vec::new();
    for demand in demands {
        let old = previous.waiting.iter().find(|r| r.demand == demand.key && r.commit_generation == demand.commit_generation);
        let record = match old {
            Some(old) => {
                let mut record = old.clone();
                if old.business_ready_since.is_some() {
                    record.accumulated_ms = record.accumulated_ms.checked_add(elapsed)
                        .ok_or_else(|| Error("Waiting duration overflow".into()))?;
                }
                record.business_ready_since = if demand.business_ready {
                    Some(old.business_ready_since.unwrap_or(state.now_ms()))
                } else { None };
                Some(record)
            }
            None if demand.business_ready => Some(WaitingRecord {
                demand: demand.key.clone(), first_business_ready_at: state.now_ms(),
                accumulated_ms: 0, business_ready_since: Some(state.now_ms()),
                commit_generation: demand.commit_generation, bypass_count: 0,
            }),
            None => None,
        };
        if let Some(record) = record { waiting.push(record); }
    }
    waiting.sort_by(|a, b| a.demand.cmp(&b.demand));
    Ok(SchedulerMemory { run_id: state.run_id().into(), observed_at: state.now_ms(),
        observed_revision: state.revision(), waiting, last_counted_commit_revision: previous.last_counted_commit_revision })
}

/// Clock-only observation updates metrics, never enumerates or increments bypass.
pub fn advance_time(state: &State, memory: &SchedulerMemory) -> Result<SchedulerMemory> {
    let demands: Vec<_> = memory.waiting.iter().map(|w| DemandObservation {
        key: w.demand.clone(), business_ready: w.business_ready_since.is_some(), commit_generation: w.commit_generation,
    }).collect();
    observe(state, memory, &demands)
}

/// Called exactly once after Execution commits. Local commands never call this.
pub fn committed(previous: &SchedulerMemory, revision: u64, eligible: &[DemandKey], served: &[DemandKey], transfers: &[(DemandKey, DemandKey)]) -> Result<SchedulerMemory> {
    require(revision > previous.last_counted_commit_revision, "Commit already counted")?;
    let mut next = previous.clone();
    for record in &mut next.waiting {
        if eligible.contains(&record.demand) && !served.contains(&record.demand) {
            record.bypass_count = record.bypass_count.checked_add(1).ok_or_else(|| Error("Bypass count overflow".into()))?;
        }
    }
    transfer(&mut next, transfers);
    next.last_counted_commit_revision = revision;
    Ok(next)
}

/// Setup may transfer a material episode without counting a transport bypass.
pub fn transfer(memory: &mut SchedulerMemory, transfers: &[(DemandKey, DemandKey)]) {
    for (from, to) in transfers {
        if let Some(old) = memory.waiting.iter().find(|r| &r.demand == from).cloned() {
            let mut record = old; record.demand = to.clone(); record.commit_generation = 0;
            if !memory.waiting.iter().any(|r| r.demand == record.demand) { memory.waiting.push(record); }
        }
    }
    memory.waiting.sort_by(|a, b| a.demand.cmp(&b.demand));
}
