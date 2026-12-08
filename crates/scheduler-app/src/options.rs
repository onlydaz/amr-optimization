use crate::{ensure, Result};
use scheduler_core::{Id, Millis, Configuration};
use serde::{Deserialize, Serialize};

/// Explicit simulator assumptions, kept separate from the M0 production Configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationOptions {
    pub assumptions: Vec<String>,
    pub accept_ms: Millis,
    pub start_ms: Millis,
    pub max_decision_records: usize,
    pub max_simulation_events: usize,
    pub inputs: Vec<TimedInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimedInput { pub at_ms: Millis, pub action: InputAction }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputAction {
    CncHealth { cnc_id: Id, online: bool, alarm: bool, interlock: bool },
    AmrHealth { amr_id: Id, online: bool, fault: bool },
    Hold { workpiece_id: Id, reason: String },
    TaskTimeout { task_id: Id, reason: String },
    DuplicateFeedback { event_id: Id },
}

impl Default for SimulationOptions {
    fn default() -> Self {
        Self { assumptions: vec!["Simulation timings are assumptions, not verified factory parameters".into()],
            accept_ms: 100, start_ms: 100,
            max_decision_records: 200, max_simulation_events: 10000,
            inputs: Vec::new() }
    }
}

impl SimulationOptions {
    pub fn validate(&self, configuration: &Configuration) -> Result<()> {
        ensure(self.accept_ms > 0 && self.start_ms > 0,
            "Simulator acknowledgement/start durations must be positive")?;
        ensure(self.max_decision_records > 0 && self.max_simulation_events > 0, "Log retention limits must be positive")?;
        for input in &self.inputs {
            match &input.action {
                InputAction::CncHealth { cnc_id, .. } => ensure(configuration.config.cncs.contains_key(cnc_id), format!("Unknown injected CNC {cnc_id}"))?,
                InputAction::AmrHealth { amr_id, .. } => ensure(configuration.config.amrs.contains_key(amr_id), format!("Unknown injected AMR {amr_id}"))?,
                InputAction::Hold { workpiece_id, reason } => {
                    ensure(configuration.workpieces.contains_key(workpiece_id), "Unknown Hold workpiece")?;
                    ensure(!reason.trim().is_empty(), "Hold needs a reason")?;
                }
                InputAction::TaskTimeout { task_id, reason } => ensure(!task_id.trim().is_empty() && !reason.trim().is_empty(), "Timeout needs Task ID and reason")?,
                InputAction::DuplicateFeedback { event_id } => ensure(!event_id.trim().is_empty(), "Duplicate feedback needs an event ID")?,
            }
        }
        Ok(())
    }

}
