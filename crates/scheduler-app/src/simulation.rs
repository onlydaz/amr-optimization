use crate::{ensure, metrics::{self, Accumulator, Metrics, ServiceWait}, InputAction, Result, SimulationOptions};
use scheduler_core::{
    aging::SchedulerMemory, decision::DecisionTrace,
    execution::{self, ApplyOutcome}, scheduler::{self, ProposalAction, SchedulingPass}, *,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

#[path = "interactive.rs"]
mod interactive;
pub use interactive::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulationStatus { Ready, WaitingForDevices, WaitingForInput, WaitingForManualLoading, SearchLimited, Blocked, Complete, Empty }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TracePurpose { Selection }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub action: String,
    pub committed_task_id: Option<Id>,
    pub rejection: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub purpose: TracePurpose,
    pub trace: Arc<DecisionTrace>,
    pub attempt: Option<AttemptRecord>,
    pub scheduling_pass_us: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimulationEvent {
    pub at_ms: Millis,
    pub scheduled_for_ms: Option<Millis>,
    pub action: String,
    pub subject_id: Id,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduledPayload {
    Input { action: InputAction }, Feedback { envelope: FeedbackEnvelope },
    ArriveSource { task_id: Id }, ArriveDestination { task_id: Id },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEvent {
    pub due_at: Millis,
    pub order: u64,
    pub device_id: Id,
    pub payload: ScheduledPayload,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FinalState {
    pub revision: u64,
    /// Derived current ownership, separate from full historical batch membership.
    pub current_owners: BTreeMap<Id, Id>,
    pub cargo_origins: BTreeMap<Id, Position>,
    pub mode: RunMode,
    pub loading_mode: LoadingMode,
    pub workpieces: BTreeMap<Id, Workpiece>,
    pub cncs: BTreeMap<Id, CncRuntime>,
    pub amrs: BTreeMap<Id, AmrRuntime>,
    pub batches: BTreeMap<Id, Batch>,
    pub tasks: BTreeMap<Id, Task>,
    pub operation_results: Vec<OperationResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunReport {
    pub interactive: InteractiveState,
    pub run_id: Id,
    pub configuration: Configuration,
    pub options: SimulationOptions,
    pub status: SimulationStatus,
    pub failure: Option<String>,
    pub executed_ticks: u64,
    pub metrics: Metrics,
    pub state: FinalState,
    pub scheduler_memory: SchedulerMemory,
    pub decision_records: Vec<DecisionRecord>,
    pub dropped_decision_records: u64,
    pub event_log: Vec<EventRecord>,
    pub simulation_events: Vec<SimulationEvent>,
    pub dropped_simulation_events: u64,
    pub pending_events: Vec<PendingEvent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason { RequestedTicks, TerminalStatus, TickLimit, Failed }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunResult { pub reason: StopReason, pub report: RunReport }

/// A concrete single owner, not an actor, framework, or alternate scheduling engine.
/// Device progress is represented only by future feedback deadlines.
pub struct Simulation {
    interactive: InteractiveState,
    state: State,
    options: SimulationOptions,
    memory: SchedulerMemory,
    pending: BTreeMap<(Millis, u8, Id, u64), PendingEvent>,
    decisions: VecDeque<DecisionRecord>,
    simulation_events: VecDeque<SimulationEvent>,
    dropped_decisions: u64,
    dropped_events: u64,
    metrics: Accumulator,
    next_id: u64,
    ticks: u64,
    started: bool,
    status: SimulationStatus,
    failure: Option<String>,
    planning_dirty: bool,
    search_limited: bool,
    planning_notice: Option<String>,
}

impl Simulation {
    pub fn new(configuration: Configuration, options: SimulationOptions, run_id: Id) -> Result<Self> {
        let settings = InteractiveSettings::for_configuration(&configuration)?;
        Self::with_settings(configuration, options, settings, run_id)
    }

    pub fn with_settings(mut configuration: Configuration, options: SimulationOptions, settings: InteractiveSettings, run_id: Id) -> Result<Self> {
        for (id, simulation) in &settings.amrs {
            if let Some(amr) = configuration.config.amrs.get_mut(id) { amr.empty_travel_ms = simulation.empty_travel_ms; }
        }
        validate_configuration(&configuration)?;
        options.validate(&configuration)?;
        let mut state = execution::initialize(configuration, run_id)?;
        for (id, simulation) in &settings.amrs {
            if state.amrs().get(id).and_then(|a| a.endpoint.as_ref()) != Some(&simulation.initial_endpoint) {
                execution::confirm_arrival(&mut state, id, simulation.initial_endpoint.clone())?;
            }
        }
        let interactive = InteractiveState::new(settings, &state)?;
        let mut simulation = Self {
            interactive,
            memory: SchedulerMemory::new(&state), metrics: Accumulator::new(&state), state,
            options, pending: BTreeMap::new(), decisions: VecDeque::new(),
            simulation_events: VecDeque::new(), dropped_decisions: 0, dropped_events: 0,
            next_id: 0, ticks: 0, started: false, status: SimulationStatus::Ready, failure: None,
            planning_dirty: true, search_limited: false, planning_notice: None,
        };
        for input in simulation.options.inputs.clone() {
            simulation.enqueue(input.at_ms, 0, "input".into(), ScheduledPayload::Input { action: input.action })?;
        }
        Ok(simulation)
    }

    pub fn state(&self) -> &State { &self.state }
    pub fn status(&self) -> SimulationStatus { self.status }
    pub fn failure(&self) -> Option<&str> { self.failure.as_deref() }
    pub fn retained_decision_count(&self) -> usize { self.decisions.len() }
    pub fn retained_simulation_event_count(&self) -> usize { self.simulation_events.len() }

    /// Start/resume without advancing time. Initial inputs at zero run before dispatch.
    pub fn start(&mut self) -> Result<()> {
        let result = self.start_inner();
        self.remember_failure(&result);
        result
    }

    fn start_inner(&mut self) -> Result<()> {
        ensure(self.failure.is_none() && !self.interactive.limit_reached, "Simulation failed or reached its configured budget; inspect report or Reset")?;
        if self.state.mode() != RunMode::Running { execution::set_mode(&mut self.state, RunMode::Running)?; }
        if !self.started {
            self.started = true;
            self.observe()?;
            self.process_due()?;
        }
        self.schedule()?;
        self.update_limits();
        self.refresh_status();
        Ok(())
    }

    pub fn pause(&mut self) -> Result<()> {
        if self.running() {
            execution::set_mode(&mut self.state, RunMode::Paused)?;
            self.memory = scheduler_core::aging::advance_time(&self.state, &self.memory)?;
        }
        self.refresh_status();
        Ok(())
    }

    /// A successful Step advances exactly one configured tick, even while paused.
    pub fn step(&mut self) -> Result<()> {
        let paused = self.state.mode() == RunMode::Paused;
        let mut result = (|| {
            ensure(self.failure.is_none() && !self.interactive.limit_reached, "Simulation failed or reached its configured budget; Reset before continuing")?;
            if !self.started || paused { self.start_inner()?; }
            let tick = self.state.configuration().simulation.tick_ms;
            let next = add_time(self.state.now_ms(), tick)?;
            let next_ticks = self.ticks.checked_add(1).ok_or_else(|| Error("Tick counter overflow".into()))?;
            self.metrics.advance(&self.state, tick);
            execution::advance_clock(&mut self.state, next)?;
            self.ticks = next_ticks;
            // Clock-only metrics never trigger enumeration.
            self.memory = scheduler_core::aging::advance_time(&self.state, &self.memory)?;
            self.metrics.observe(&self.state, &self.memory);
            self.process_due()?;
            self.schedule()?;
            self.update_limits();
            validate_state(&self.state)?;
            self.refresh_status();
            Ok(())
        })();
        // Cleanup also runs on errors; confirmed feedback, claims and clock are retained.
        if (paused || result.is_err()) && self.state.mode() != RunMode::Paused {
            let pause_result = execution::set_mode(&mut self.state, RunMode::Paused);
            match pause_result {
                Ok(()) if result.is_ok() => { result = scheduler_core::aging::advance_time(&self.state, &self.memory).map(|memory| self.memory = memory); }
                Ok(()) => {}
                Err(pause_error) => {
                    result = Err(Error(match result {
                        Err(error) => format!("{error}; failed to pause: {pause_error}"),
                        Ok(()) => pause_error.to_string(),
                    }));
                }
            }
        }
        self.remember_failure(&result);
        if result.is_ok() { self.refresh_status(); }
        result
    }

    /// Fixed horizon: every requested tick runs, including idle/blocked tails.
    pub fn run_ticks(&mut self, count: u64) -> Result<RunResult> {
        self.advance_ticks(count)?;
        Ok(RunResult { reason: StopReason::RequestedTicks, report: self.report() })
    }

    fn advance_ticks(&mut self, count: u64) -> Result<()> {
        self.start()?;
        for _ in 0..count {
            self.step()?;
        }
        Ok(())
    }

    /// Stop only when complete/empty or blocked without future applicable work.
    /// A finite budget protects against a very long, but still live, run.
    pub fn run_until_stopped(&mut self, max_ticks: u64) -> Result<RunResult> {
        self.start()?;
        for _ in 0..max_ticks {
            if self.should_stop_automatic() { break; }
            self.step()?;
        }
        let reason = if self.interactive.limit_reached || !self.should_stop_automatic() { StopReason::TickLimit } else { StopReason::TerminalStatus };
        self.pause()?;
        Ok(RunResult { reason, report: self.report() })
    }

    fn remember_failure<T>(&mut self, result: &Result<T>) {
        if let Err(error) = result {
            if self.failure.is_none() { self.failure = Some(error.to_string()); }
            self.status = SimulationStatus::Blocked;
        }
    }

    pub fn running(&self) -> bool { self.state.mode() == RunMode::Running }

    pub fn can_advance(&self) -> bool {
        self.failure.is_none() && !self.interactive.limit_reached &&
            !matches!(self.status, SimulationStatus::Complete | SimulationStatus::Empty | SimulationStatus::Blocked)
    }

    fn serial(&mut self) -> Result<u64> {
        self.next_id = self.next_id.checked_add(1).ok_or_else(|| Error("Simulation ID counter overflow".into()))?;
        Ok(self.next_id)
    }

    fn id(&mut self, prefix: &str) -> Result<Id> { Ok(format!("{prefix}-{}", self.serial()?)) }

    fn enqueue(&mut self, due_at: Millis, phase: u8, device_id: Id, payload: ScheduledPayload) -> Result<()> {
        let order = self.serial()?;
        self.pending.insert((due_at, phase, device_id.clone(), order), PendingEvent { due_at, order, device_id, payload });
        Ok(())
    }

    fn log(&mut self, due: Option<Millis>, action: &str, subject: &str, detail: String) {
        if self.simulation_events.len() == self.options.max_simulation_events {
            self.simulation_events.pop_front();
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
        self.simulation_events.push_back(SimulationEvent { at_ms: self.state.now_ms(), scheduled_for_ms: due,
            action: action.into(), subject_id: subject.into(), detail });
    }

    fn record_decision(&mut self, purpose: TracePurpose, trace: DecisionTrace) {
        let trace = Arc::new(trace);
        if self.decisions.len() == self.options.max_decision_records {
            self.decisions.pop_front();
            self.dropped_decisions = self.dropped_decisions.saturating_add(1);
        }
        self.decisions.push_back(DecisionRecord { purpose, trace, attempt: None, scheduling_pass_us: None });
    }

    fn attempt(&mut self, action: String, task_id: Option<Id>, rejection: Option<String>) {
        if let Some(last) = self.decisions.back_mut() {
            last.attempt = Some(AttemptRecord { action, committed_task_id: task_id, rejection });
        }
    }

    fn timing(&self) -> scheduler_core::plan::TimingContext { scheduler_core::plan::TimingContext { accept_ms: self.options.accept_ms } }

    fn check_cycle_deadline(&self, batch_id: &str) -> Result<()> {
        let recipe = &self.state.config().recipes[&self.state.batches()[batch_id].recipe_id];
        let mut deadline = self.state.now_ms();
        for duration in [self.options.accept_ms, self.options.start_ms, recipe.cycle_ms] {
            deadline = add_time(deadline, scheduler_core::plan::rounded(duration, self.state.configuration().simulation.tick_ms)?)?;
        }
        Ok(())
    }

    fn observe(&mut self) -> Result<()> {
        self.planning_dirty = true;
        self.search_limited = false;
        self.planning_notice = None;
        self.memory = scheduler::observe(&self.state, &self.memory)?;
        self.metrics.observe(&self.state, &self.memory);
        Ok(())
    }

    /// No feedback, time advancement or external input is processed in this pass.
    fn schedule(&mut self) -> Result<()> {
        if !self.planning_dirty { return Ok(()); }
        let started = std::time::Instant::now();
        let result = self.schedule_inner();
        let duration = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
        self.metrics.record_schedule(duration);
        if let Some(record) = self.decisions.back_mut() { record.scheduling_pass_us = Some(duration); }
        result
    }

    fn schedule_inner(&mut self) -> Result<()> {
        if !self.planning_dirty { return Ok(()); }
        let mut pass = SchedulingPass::new(&self.state);
        loop {
            self.planning_dirty = false;
            let evaluation = scheduler::evaluate(&self.state, &self.memory, &pass, self.timing())?;
            self.metrics.record_evaluate(evaluation.trace.computation_us);
            self.search_limited = evaluation.trace.search_limited && evaluation.proposal.is_none() && evaluation.start_cycles.is_empty();
            let notices: Vec<_> = evaluation.trace.stop_reasons.iter().filter(|r|
                r.subject_id.is_some() || matches!(r.code, scheduler_core::decision::ReasonCode::SearchLimited | scheduler_core::decision::ReasonCode::ProductionBlocked))
                .map(|r| r.detail.clone()).collect();
            self.planning_notice = (!notices.is_empty()).then(|| notices.join(" | "));
            self.memory = evaluation.memory;
            self.metrics.observe(&self.state, &self.memory);
            self.record_decision(TracePurpose::Selection, evaluation.trace);
            if let Some(proposal) = evaluation.start_cycles.first() {
                let task_id = self.id("task")?;
                let result = scheduler::revalidate_start(&self.state, proposal)
                    .and_then(|()| self.check_cycle_deadline(&proposal.batch_id))
                    .and_then(|()| execution::prepare_start(&mut self.state, &proposal.batch_id, &task_id));
                match result {
                    Ok(()) => {
                        self.attempt(format!("start_cycle {}", proposal.batch_id), Some(task_id.clone()), None);
                        self.observe()?;
                        self.handoff(&task_id)?;
                    }
                    Err(error) => {
                        self.attempt(format!("start_cycle {}", proposal.batch_id), None, Some(error.to_string()));
                        pass = pass.exclude_start(proposal, &error.to_string())?;
                    }
                }
                continue;
            }
            let proposal = match evaluation.proposal { Some(proposal) => proposal, None => break };
            let result = self.commit_transport(&proposal);
            match result {
                Ok(_) => {}
                Err(error) => {
                    if self.failure.is_some() { return Err(error); }
                    self.attempt(format!("{:?}", proposal.action), None, Some(error.to_string()));
                    pass = pass.exclude(&proposal, &error.to_string())?;
                }
            }
        }
        Ok(())
    }

    /// One commit path for automatic transport, manual destination choice and setup.
    fn commit_transport(&mut self, proposal: &scheduler::Proposal) -> Result<Id> {
        let timing = self.timing();
        scheduler::revalidate_proposal(&self.state, proposal, timing)?;
        let task_id = self.id("task")?;
        let mut transfers = Vec::new();
        let transport = match &proposal.action {
            ProposalAction::Transport { plan } => {
                let mut actual = plan.clone();
                for planned in &mut actual.new_batches {
                    let old = planned.batch_id.clone();
                    let id = self.id("batch")?;
                    transfers.push((scheduler_core::decision::DemandKey::Material { lot_id: planned.batch.lot_id.clone(), operation_index: planned.batch.operation_index }, scheduler_core::decision::DemandKey::BatchTransport { batch_id: id.clone(), direction: Direction::Load }));
                    planned.batch_id = id.clone();
                    for m in &mut actual.movements { if m.batch_id.as_ref() == Some(&old) { m.batch_id = Some(id.clone()); } }
                }
                execution::prepare_plan(&mut self.state, &task_id, &actual, timing)?;
                true
            }
            ProposalAction::ChangeProgram { recipe_id, workpiece_ids } => {
                let batch_id = self.id("batch")?;
                let w = &self.state.workpieces()[&workpiece_ids[0]];
                transfers.push((scheduler_core::decision::DemandKey::Material { lot_id: w.lot_id.clone(), operation_index: w.next_operation }, scheduler_core::decision::DemandKey::BatchTransport { batch_id: batch_id.clone(), direction: Direction::Load }));
                execution::prepare_program_change(&mut self.state, &batch_id, &task_id, recipe_id, workpiece_ids)?;
                false
            }
        };
        if transport {
            for demand in &proposal.served {
                let record = self.memory.waiting.iter().find(|w| &w.demand == demand);
                self.metrics.served(ServiceWait { demand: demand.clone(), committed_at: self.state.now_ms(), waiting_ms: record.map_or(0, |w| w.accumulated_ms), bypass_forced: record.map_or(false, |w| w.bypass_count >= (proposal.eligible.len() as u64).saturating_mul(2)) });
            }
            self.memory = scheduler_core::aging::committed(&self.memory, self.state.revision(), &proposal.eligible, &proposal.served, &transfers)?;
        } else { scheduler_core::aging::transfer(&mut self.memory, &transfers); }
        self.attempt(format!("{:?}", proposal.action), Some(task_id.clone()), None);
        let progress = self.observe().and_then(|()| self.handoff(&task_id));
        self.remember_failure(&progress);
        progress?;
        Ok(task_id)
    }

    fn handoff(&mut self, task_id: &str) -> Result<()> {
        let due = add_time(self.state.now_ms(), self.options.accept_ms)?;
        execution::mark_sent(&mut self.state, task_id)?;
        if let TaskKind::Transport { amr_id, .. } = self.state.tasks()[task_id].kind.clone() {
            let endpoint = self.interactive.motions[&amr_id].to.clone();
            self.set_motion(&amr_id, Some(task_id), "awaiting_acceptance", endpoint.clone(), endpoint, self.options.accept_ms, None)?;
        }
        self.observe()?;
        self.queue_feedback(due, Feedback::Accepted { task_id: task_id.into() })
    }

    fn queue_feedback(&mut self, due: Millis, feedback: Feedback) -> Result<()> {
        let due = scheduler_core::plan::add_time(self.state.now_ms(), scheduler_core::plan::rounded(due.saturating_sub(self.state.now_ms()), self.state.configuration().simulation.tick_ms)?)?;
        let phase = match &feedback {
            Feedback::Accepted { .. } => 1,
            Feedback::Picked { .. } => 2,
            Feedback::Placed { .. } => 3,
            Feedback::TransportCompleted { .. } => 4,
            Feedback::CycleStarted { .. } => 5,
            Feedback::CycleCompleted { .. } => 6,
            Feedback::QualityReported { .. } => 7,
            Feedback::RejectedBeforeExecution { .. } => 8,
            Feedback::ProgramChanged { .. } => 5,
        };
        let device = match &feedback {
            Feedback::CycleCompleted { batch_id, .. } => self.state.config().recipes[&self.state.batches()[batch_id].recipe_id].cnc_id.clone(),
            Feedback::QualityReported { workpiece_id, .. } => workpiece_id.clone(),
            other => {
                let task = &self.state.tasks()[feedback_task(other).ok_or_else(|| Error("Feedback has no task".into()))?];
                match &task.kind {
                    TaskKind::Transport { amr_id, .. } => amr_id.clone(),
                    TaskKind::StartCycle | TaskKind::ChangeProgram => self.state.config().recipes[&self.state.batches()[task.local_batch()].recipe_id].cnc_id.clone(),
                }
            }
        };
        let envelope = FeedbackEnvelope { run_id: self.state.run_id().into(), event_id: self.id("feedback")?, feedback };
        self.enqueue(due, phase, device, ScheduledPayload::Feedback { envelope })
    }

    fn process_due(&mut self) -> Result<()> {
        // All timed inputs are applied at this tick boundary before device feedback.
        // Same-tick faults therefore take precedence, including on coarse ticks.
        let input_keys: Vec<_> = self.pending.iter().filter_map(|(key, event)|
            (event.due_at <= self.state.now_ms() && matches!(&event.payload, ScheduledPayload::Input { .. })).then(|| key.clone())).collect();
        for key in input_keys {
            let event = self.pending.remove(&key).unwrap();
            if let ScheduledPayload::Input { action } = event.payload {
                let revision = self.state.revision();
                let result = self.apply_input(&action);
                self.log(Some(event.due_at), if result.is_ok() { "input_applied" } else { "input_rejected" }, "input",
                    format!("{action:?}; result={result:?}"));
                // Rejected experiments never relax M1 rules; subsequent configured inputs still run.
                if self.state.revision() != revision { self.observe()?; }
            }
        }
        self.freeze_uncertain_motions();
        loop {
            let key = match self.pending.keys().next().cloned() {
                Some(key) if key.0 <= self.state.now_ms() => key,
                _ => break,
            };
            let event = self.pending.remove(&key).unwrap();
            let envelope = match event.payload {
                ScheduledPayload::Feedback { envelope } => envelope,
                ScheduledPayload::Input { .. } => return Err(Error("Unprocessed due input".into())),
                ScheduledPayload::ArriveSource { task_id } => { self.arrive_source(&task_id)?; continue; }
                ScheduledPayload::ArriveDestination { task_id } => { self.arrive_destination(&task_id)?; continue; }
            };
            if !self.feedback_live(&envelope.feedback) {
                self.log(Some(event.due_at), "feedback_suppressed", &envelope.event_id,
                    format!("No longer applicable; retained physical claims: {:?}", envelope.feedback));
                continue;
            }
            let applied = execution::apply_feedback(&mut self.state, envelope.clone());
            self.log(Some(event.due_at), if applied.is_ok() { "feedback_delivered" } else { "feedback_rejected" },
                &envelope.event_id, format!("{:?}; result={applied:?}", envelope.feedback));
            if applied? == ApplyOutcome::Applied {
                self.observe()?;
                self.follow_feedback(&envelope.feedback)?;
            }
        }
        Ok(())
    }

    fn apply_input(&mut self, action: &InputAction) -> Result<()> {
        match action {
            InputAction::CncHealth { cnc_id, online, alarm, interlock } => execution::set_cnc_health(&mut self.state, cnc_id, *online, *alarm, *interlock),
            InputAction::AmrHealth { amr_id, online, fault } => execution::set_amr_health(&mut self.state, amr_id, *online, *fault),
            InputAction::Hold { workpiece_id, reason } => execution::hold_workpiece(&mut self.state, workpiece_id, reason),
            InputAction::TaskTimeout { task_id, reason } => execution::mark_unknown(&mut self.state, task_id, reason),
            InputAction::DuplicateFeedback { event_id } => {
                let feedback = self.state.feedback_events().get(event_id).cloned()
                    .ok_or_else(|| Error(format!("No accepted feedback with ID {event_id}")))?;
                let envelope = FeedbackEnvelope { run_id: self.state.run_id().into(), event_id: event_id.clone(), feedback };
                ensure(execution::apply_feedback(&mut self.state, envelope)? == ApplyOutcome::Duplicate,
                    "Replay unexpectedly changed business state")
            }
        }
    }

    fn freeze_uncertain_motions(&mut self) {
        let now = self.state.now_ms();
        {
            for (id, motion) in &mut self.interactive.motions {
                let a = &self.state.amrs()[id];
                let uncertain = !a.online || a.fault || a.needs_reconciliation || motion.task_id.as_ref().and_then(|id| self.state.tasks().get(id)).map_or(false, |t| t.status == TaskStatus::Unknown);
                if uncertain && motion.frozen_at.is_none() { motion.frozen_at = Some(now); }
                else if !uncertain { motion.frozen_at = None; }
            }
        }
    }

    fn motion_task_live(&self, id: &str) -> bool {
        self.state.tasks().get(id).map_or(false, |t| t.status == TaskStatus::Accepted && matches!(&t.kind, TaskKind::Transport { amr_id, .. } if {
            let a = &self.state.amrs()[amr_id];
            a.online && !a.fault && !a.needs_reconciliation && t.batch_ids().iter().filter(|id| t.owns_batch(id)).all(|id| {
                let c = &self.state.cncs()[&self.state.config().recipes[&self.state.batches()[id].recipe_id].cnc_id];
                c.online && !c.alarm && c.interlock && !c.needs_reconciliation
            })
        }))
    }

    fn set_motion(&mut self, amr: &str, task: Option<&str>, phase: &str, from: Endpoint, to: Endpoint, duration: Millis, piece: Option<Id>) -> Result<()> {
        let now = self.state.now_ms();
        let duration = scheduler_core::plan::rounded(duration, self.state.configuration().simulation.tick_ms)?;
        let due = add_time(now, duration)?;
        let interactive = &mut self.interactive;
        let motion = Motion { task_id: task.map(String::from), phase: phase.into(), from, to, started_at: now, due_at: due, workpiece_id: piece, frozen_at: None };
        interactive.motions.insert(amr.into(), motion);
        Ok(())
    }

    fn transport(&self, id: &str) -> Result<(Id, Vec<Movement>)> {
        match &self.state.tasks().get(id).ok_or_else(|| Error("Unknown Task".into()))?.kind {
            TaskKind::Transport { amr_id, movements, .. } => Ok((amr_id.clone(), movements.clone())),
            _ => Err(Error("Expected Transport".into())),
        }
    }

    fn begin_pick(&mut self, id: &str, index: usize) -> Result<()> {
        let (amr, moves) = self.transport(id)?;
        let duration = scheduler_core::plan::rounded(moves[index].pick_ms, self.state.configuration().simulation.tick_ms)?;
        let source = moves[index].source.endpoint().ok_or_else(|| Error("Missing source".into()))?;
        self.set_motion(&amr, Some(id), "picking", source.clone(), source, duration, Some(moves[index].workpiece_id.clone()))?;
        self.queue_feedback(add_time(self.state.now_ms(), duration)?, Feedback::Picked { task_id: id.into(), workpiece_id: moves[index].workpiece_id.clone() })
    }

    fn begin_place(&mut self, id: &str, index: usize) -> Result<()> {
        let (amr, moves) = self.transport(id)?;
        let duration = scheduler_core::plan::rounded(moves[index].place_ms, self.state.configuration().simulation.tick_ms)?;
        let target = moves[index].destination.endpoint().ok_or_else(|| Error("Missing destination".into()))?;
        self.set_motion(&amr, Some(id), "placing", target.clone(), target, duration, Some(moves[index].workpiece_id.clone()))?;
        self.queue_feedback(add_time(self.state.now_ms(), duration)?, Feedback::Placed { task_id: id.into(), workpiece_id: moves[index].workpiece_id.clone() })
    }

    fn arrive_source(&mut self, id: &str) -> Result<()> { self.arrive_transport(id) }
    fn arrive_destination(&mut self, id: &str) -> Result<()> { self.arrive_transport(id) }

    fn arrive_transport(&mut self, id: &str) -> Result<()> {
        if self.motion_task_live(id) {
            let (amr, _) = self.transport(id)?;
            let endpoint = self.interactive.motions[&amr].to.clone();
            execution::confirm_arrival(&mut self.state, &amr, endpoint)?;
            self.observe()?;
            self.progress_transport(id)?;
        }
        Ok(())
    }

    fn progress_transport(&mut self, id: &str) -> Result<()> {
        let (amr, moves) = self.transport(id)?;
        let next = match &self.state.tasks()[id].kind {
            TaskKind::Transport { steps, next_step, .. } => steps.get(*next_step).and_then(|step| moves.iter().position(|m| m.workpiece_id == step.workpiece_id).map(|i| (i, step.placing))),
            _ => None,
        };
        if let Some((index, placing)) = next {
            let endpoint = if placing { moves[index].destination.endpoint() } else { moves[index].source.endpoint() }
                .ok_or_else(|| Error("Missing itinerary stop".into()))?;
            let from = self.state.amrs()[&amr].endpoint.clone().ok_or_else(|| Error("Unknown AMR endpoint".into()))?;
            if from != endpoint {
                let loaded = self.state.workpieces().values().any(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == &amr));
                let duration = scheduler_core::plan::travel_ms(&self.state, &amr, &from, &endpoint, loaded)?;
                self.set_motion(&amr, Some(id), if loaded { "travelling" } else { "approaching" }, from, endpoint, duration, None)?;
                let payload = if placing { ScheduledPayload::ArriveDestination { task_id: id.into() } }
                    else { ScheduledPayload::ArriveSource { task_id: id.into() } };
                self.enqueue(add_time(self.state.now_ms(), duration)?, 2, amr, payload)?;
            } else if placing { self.begin_place(id, index)?; }
            else { self.begin_pick(id, index)?; }
        } else {
            let endpoint = self.state.amrs()[&amr].endpoint.clone().ok_or_else(|| Error("Missing final endpoint".into()))?;
            let return_to = match &self.state.tasks()[id].kind { TaskKind::Transport { return_to, .. } => return_to.clone(), _ => None };
            if let Some(target) = return_to.filter(|target| target != &endpoint) {
                let loaded = self.state.workpieces().values().any(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == &amr));
                let duration = scheduler_core::plan::travel_ms(&self.state, &amr, &endpoint, &target, loaded)?;
                self.set_motion(&amr, Some(id), if loaded { "travelling" } else { "approaching" }, endpoint, target, duration, None)?;
                self.enqueue(add_time(self.state.now_ms(), duration)?, 2, amr, ScheduledPayload::ArriveDestination { task_id: id.into() })?;
                return Ok(());
            }
            self.set_motion(&amr, None, "idle", endpoint.clone(), endpoint, 0, None)?;
            self.queue_feedback(self.state.now_ms(), Feedback::TransportCompleted { task_id: id.into() })?;
        }
        Ok(())
    }

    fn motion_feedback(&mut self, feedback: &Feedback) -> Result<bool> {
        match feedback {
            Feedback::Accepted { task_id } if matches!(self.state.tasks()[task_id].kind, TaskKind::Transport { .. }) => self.progress_transport(task_id)?,
            Feedback::Picked { task_id, .. } | Feedback::Placed { task_id, .. } => self.progress_transport(task_id)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Each device progresses from actual delivered feedback time, not wall time.
    /// Only a final acknowledgement may be due now; every new physical step is positive.
    fn follow_feedback(&mut self, feedback: &Feedback) -> Result<()> {
        if self.motion_feedback(feedback)? { return Ok(()); }
        let now = self.state.now_ms();
        match feedback {
            Feedback::Accepted { task_id } => {
                let task = self.state.tasks()[task_id].clone();
                match task.kind {
                    TaskKind::StartCycle => self.queue_feedback(add_time(now, self.options.start_ms)?, Feedback::CycleStarted { task_id: task_id.clone() })?,
                    TaskKind::Transport { .. } => unreachable!("Transport uses motion_feedback"),
                    TaskKind::ChangeProgram => {
                        let recipe = &self.state.config().recipes[&self.state.batches()[task.local_batch()].recipe_id];
                        let duration = execution::program_change_ms(&self.state, recipe).ok_or_else(|| Error("Missing program transition".into()))?;
                        self.queue_feedback(add_time(now, duration)?, Feedback::ProgramChanged { task_id: task_id.clone() })?;
                    }
                }
            }
            Feedback::Picked { .. } | Feedback::Placed { .. } => unreachable!("Transport uses motion_feedback"),
            Feedback::CycleStarted { task_id } => {
                let batch_id = self.state.tasks()[task_id].local_batch().to_owned();
                let cycle_ms = self.state.config().recipes[&self.state.batches()[&batch_id].recipe_id].cycle_ms;
                self.queue_feedback(add_time(now, cycle_ms)?, Feedback::CycleCompleted { batch_id, start_task_id: task_id.clone() })?;
            }
            Feedback::CycleCompleted { batch_id, .. } => {
                let batch = self.state.batches()[batch_id].clone();
                // Resolve the existing core completion gate deterministically. The
                // simulator adds no inspection delay or random quality workflow.
                for member in &batch.members {
                    self.queue_feedback(now, Feedback::QualityReported { batch_id: batch_id.clone(),
                        workpiece_id: member.workpiece_id.clone(), quality: Quality::Ok })?;
                }
            }
            Feedback::ProgramChanged { .. } | Feedback::QualityReported { .. } | Feedback::TransportCompleted { .. } | Feedback::RejectedBeforeExecution { .. } => {}
        }
        Ok(())
    }

    /// A queued event is not evidence that its physical action completed.
    fn feedback_live(&self, feedback: &Feedback) -> bool {
        let known_task = |id: &str, status| self.state.tasks().get(id).map_or(false, |t| t.status == status);
        match feedback {
            Feedback::Accepted { task_id } => known_task(task_id, TaskStatus::Sent),
            Feedback::CycleStarted { task_id } => known_task(task_id, TaskStatus::Accepted),
            Feedback::ProgramChanged { task_id } => known_task(task_id, TaskStatus::Accepted) && {
                let t = &self.state.tasks()[task_id];
                let c = &self.state.cncs()[&self.state.config().recipes[&self.state.batches()[t.local_batch()].recipe_id].cnc_id];
                c.online && !c.alarm && c.interlock && !c.needs_reconciliation
            },
            Feedback::Picked { task_id, workpiece_id } | Feedback::Placed { task_id, workpiece_id } => {
                if !known_task(task_id, TaskStatus::Accepted) { return false; }
                match &self.state.tasks()[task_id].kind {
                    TaskKind::Transport { movements, .. } => movements.iter().any(|m|
                        m.workpiece_id == *workpiece_id && m.stage == if matches!(feedback, Feedback::Picked { .. }) { MoveStage::AtSource } else { MoveStage::Picked }),
                    _ => false,
                }
            }
            Feedback::TransportCompleted { task_id } => known_task(task_id, TaskStatus::Accepted) &&
                matches!(&self.state.tasks()[task_id].kind, TaskKind::Transport { movements, .. } if movements.iter().all(|m| m.stage == MoveStage::Placed)),
            Feedback::CycleCompleted { batch_id, start_task_id } => {
                let batch = match self.state.batches().get(batch_id) { Some(batch) => batch, None => return false };
                let cnc = &self.state.cncs()[&self.state.config().recipes[&batch.recipe_id].cnc_id];
                batch.phase == BatchPhase::Running && known_task(start_task_id, TaskStatus::Completed) &&
                    cnc.online && !cnc.alarm && cnc.interlock && !cnc.needs_reconciliation
            }
            Feedback::QualityReported { batch_id, workpiece_id, .. } => self.state.operation_results().iter().any(|r|
                r.batch_id == *batch_id && r.workpiece_id == *workpiece_id && r.quality == Quality::Pending),
            Feedback::RejectedBeforeExecution { task_id, .. } => known_task(task_id, TaskStatus::Sent) || known_task(task_id, TaskStatus::Accepted),
        }
    }

    fn refresh_status(&mut self) {
        self.status = if self.failure.is_some() { SimulationStatus::Blocked }
        else if metrics::inventory_complete(&self.state) && (self.state.loading_mode() == LoadingMode::Auto || !self.state.tasks().values().any(|t| t.status.active() && matches!(t.kind, TaskKind::Transport { .. }))) { SimulationStatus::Complete }
        else if self.planning_dirty { SimulationStatus::Ready }
        else if self.pending.values().any(|event| match &event.payload {
            ScheduledPayload::Feedback { envelope } => self.feedback_live(&envelope.feedback),
            ScheduledPayload::ArriveSource { task_id } | ScheduledPayload::ArriveDestination { task_id } => self.motion_task_live(task_id),
            _ => false,
        }) { SimulationStatus::WaitingForDevices }
        else if self.pending.values().any(|event| matches!(&event.payload, ScheduledPayload::Input { .. })) { SimulationStatus::WaitingForInput }
        else if self.state.loading_mode() == LoadingMode::Manual && self.decisions.back().map_or(false, |record| record.trace.load_readiness.iter().any(|(id, readiness)| readiness.waiting && scheduler_core::plan::amr_idle(&self.state, id))) { SimulationStatus::WaitingForManualLoading }
        else if self.search_limited { SimulationStatus::SearchLimited }
        else if self.state.workpieces().is_empty() { SimulationStatus::Empty }
        else { SimulationStatus::Blocked };

    }

    pub fn report(&self) -> RunReport {
        self.project_report(usize::MAX, usize::MAX, true)
    }

    /// Slice first, clone second. Decision clones only share immutable trace storage.
    pub fn report_window(&self, trace_limit: usize, event_limit: usize) -> RunReport {
        self.project_report(trace_limit, event_limit, false)
    }

    fn project_report(&self, trace_limit: usize, event_limit: usize, include_metric_history: bool) -> RunReport {
        let trace_skip = self.decisions.len().saturating_sub(trace_limit);
        let simulation_skip = self.simulation_events.len().saturating_sub(event_limit);
        let core_skip = self.state.event_log().len().saturating_sub(event_limit);
        let mut interactive = self.interactive.clone();
        if interactive.notice.is_none() { interactive.notice = self.planning_notice.clone(); }
        RunReport {
            interactive,
            run_id: self.state.run_id().into(), configuration: self.state.configuration().clone(),
            options: self.options.clone(), status: self.status, failure: self.failure.clone(), executed_ticks: self.ticks,
            metrics: if include_metric_history { self.metrics.snapshot(&self.state, &self.memory) }
                else { self.metrics.summary(&self.state, &self.memory) },
            scheduler_memory: self.memory.clone(),
            state: FinalState { revision: self.state.revision(), current_owners: self.state.current_owners(), cargo_origins: self.state.cargo_origins().clone(), mode: self.state.mode(), loading_mode: self.state.loading_mode(),
                workpieces: self.state.workpieces().clone(), cncs: self.state.cncs().clone(), amrs: self.state.amrs().clone(),
                batches: self.state.batches().clone(), tasks: self.state.tasks().clone(), operation_results: self.state.operation_results().to_vec() },
            decision_records: self.decisions.iter().skip(trace_skip).cloned().collect(),
            dropped_decision_records: self.dropped_decisions,
            event_log: self.state.event_log()[core_skip..].to_vec(),
            simulation_events: self.simulation_events.iter().skip(simulation_skip).cloned().collect(),
            dropped_simulation_events: self.dropped_events,
            pending_events: self.pending.values().cloned().collect(),
        }
    }
}

fn add_time(now: Millis, duration: Millis) -> Result<Millis> {
    now.checked_add(duration).ok_or_else(|| Error("Simulation clock/deadline overflow".into()))
}

fn feedback_task(feedback: &Feedback) -> Option<&str> {
    match feedback {
        Feedback::ProgramChanged { task_id } | Feedback::Accepted { task_id } | Feedback::Picked { task_id, .. } |
        Feedback::Placed { task_id, .. } | Feedback::TransportCompleted { task_id } |
        Feedback::CycleStarted { task_id } | Feedback::RejectedBeforeExecution { task_id, .. } => Some(task_id),
        _ => None,
    }
}
