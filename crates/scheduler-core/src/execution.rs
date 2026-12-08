use crate::{domain::*, require, validation::{get, validate_configuration, validate_state}, Error, Result};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyOutcome { Applied, Duplicate }

#[derive(Clone, Copy, Debug)]
pub enum TransportResolution { Resume, Completed, FailedAtSource }

#[derive(Clone, Copy, Debug)]
pub enum CycleResolution { NotStarted, Running, Completed }

/// State Owner admits manual inventory atomically; the reset baseline stays separate.
pub fn admit_workpieces(state: &mut State, area_id: &str, quantity: usize, next_operation: usize, requested_model: Option<&str>) -> Result<()> {
    transaction(state, "workpieces_admitted", area_id, "Confirmed incoming inventory", |s| {
        require(quantity > 0, "Số phôi phải là số nguyên dương")?;
        let area = get(&s.config().loading_areas, area_id, "Loading Area")?;
        let slots: Vec<_> = area.slot_ids.iter().map(|slot_id| Position::LoadingSlot {
            area_id: area_id.into(), slot_id: slot_id.clone(),
        }).filter(|position| s.position_occupant(position).is_none() && s.return_slot_owner(position).is_none()
            && !s.workpieces.values().any(|piece| matches!(&piece.location,
                Location::Unknown { last_confirmed, .. } if last_confirmed == position)))
            .take(quantity).collect();
        require(slots.len() == quantity, "Loading Area không đủ slot trống chưa reservation")?;

        // Reuse the internal Lot. An empty baseline only needs its schema references.
        let (lot_id, order_id, model_id) = if let Some((id, lot)) = s.config().lots.iter().find(|(_, lot)| requested_model.map_or(true, |model| s.config().work_orders[&lot.work_order_id].model_id == model)) {
            (id.clone(), lot.work_order_id.clone(), s.config().work_orders[&lot.work_order_id].model_id.clone())
        } else {
            let model_id = requested_model.map(str::to_owned).or_else(|| s.config().models.keys().next().cloned())
                .ok_or_else(|| Error("Không có routing cho phôi".into()))?;
            get(&s.config().models, &model_id, "model")?;
            let mut serial = 1usize;
            let (order_id, lot_id) = loop {
                let order = format!("WO-internal-{serial}");
                let lot = format!("LOT-internal-{serial}");
                if !s.config().work_orders.contains_key(&order) && !s.config().lots.contains_key(&lot) { break (order, lot); }
                serial = serial.checked_add(1).ok_or_else(|| Error("Internal ID overflow".into()))?;
            };
            s.configuration.config.work_orders.insert(order_id.clone(), WorkOrder { model_id: model_id.clone(), quantity });
            s.configuration.config.lots.insert(lot_id.clone(), Lot { work_order_id: order_id.clone() });
            (lot_id, order_id, model_id)
        };
        require(next_operation < s.config().models[&model_id].routing.len(), "OP tiếp theo không hợp lệ")?;
        // Quantity is internal bookkeeping, not an operator-managed WO workflow.
        let admitted = s.admissions.values().filter(|entry| s.config().lots[&entry.lot_id].work_order_id == order_id).count();
        let total = admitted.checked_add(quantity).ok_or_else(|| Error("Incoming quantity overflow".into()))?;
        let order = s.configuration.config.work_orders.get_mut(&order_id).unwrap();
        order.quantity = order.quantity.max(total);
        let mut serial = s.admissions.len();
        for position in slots {
            let id = loop {
                serial = serial.checked_add(1).ok_or_else(|| Error("Workpiece ID overflow".into()))?;
                let id = format!("w-in-{serial}");
                if !s.admissions.contains_key(&id) { break id; }
            };
            s.admissions.insert(id.clone(), Admission { lot_id: lot_id.clone(), initial_operation: next_operation, admitted_at: s.now_ms });
            s.workpieces.insert(id, Workpiece { lot_id: lot_id.clone(), location: Location::known(position), next_operation, quality: Quality::Ok });
        }
        Ok(())
    })
}

pub fn exit_finished_workpiece(state: &mut State, id: &str) -> Result<()> {
    transaction(state, "workpiece_exited", id, "Finished piece removed; history retained", |s| {
        let w = get(&s.workpieces, id, "workpiece")?;
        let order = &s.config().work_orders[&s.config().lots[&w.lot_id].work_order_id];
        require(w.next_operation == s.config().models[&order.model_id].routing.len() && w.quality == Quality::Ok &&
            matches!(w.location.position(), Some(Position::LoadingSlot { .. })) && s.batch_for_workpiece(id).is_none(), "Exit requires finished OK piece at Loading Area with no Batch claim")?;
        s.workpieces.get_mut(id).unwrap().location = Location::Exited { at_ms: s.now_ms };
        Ok(())
    })
}

pub fn set_amr_busy(state: &mut State, id: &str, busy: bool) -> Result<()> {
    if get(&state.amrs, id, "AMR")?.manually_busy == busy { return Ok(()); }
    transaction(state, "amr_manual_busy", id, "External AMR availability input", |s| {
        require(s.active_transport_for_amr(id).is_none(), "Cannot replace an active Trip with manual Busy")?;
        s.amrs.get_mut(id).ok_or_else(|| Error("Unknown AMR".into()))?.manually_busy = busy;
        Ok(())
    })
}

/// Validate input and build a paused run. No simulator or device command runs here.
pub fn initialize(configuration: Configuration, run_id: Id) -> Result<State> {
    validate_configuration(&configuration)?;
    let cncs = configuration.config.cncs.iter().map(|(id, c)| (id.clone(), CncRuntime {
        production: ProductionState::Ready, setup: c.initial_setup.clone(),
        online: true, alarm: false, interlock: true, needs_reconciliation: false,
    })).collect();
    let amrs = configuration.config.amrs.iter().map(|(id, a)| (id.clone(), AmrRuntime {
        online: true, fault: false, needs_reconciliation: false, manually_busy: false,
        endpoint: a.serves.iter().find(|e| matches!(e, Endpoint::LoadingArea(_))).or_else(|| a.serves.iter().next()).cloned(),
    })).collect();
    let state = State {
        admissions: configuration.workpieces.iter().map(|(id, w)| (id.clone(), Admission {
            lot_id: w.lot_id.clone(), initial_operation: w.next_operation, admitted_at: 0,
        })).collect(),
        workpieces: configuration.workpieces.clone(), configuration, run_id,
        revision: 0, now_ms: 0, mode: RunMode::Paused, loading_mode: LoadingMode::Auto, cncs, amrs,
        batches: BTreeMap::new(), tasks: BTreeMap::new(), cargo_origins: BTreeMap::new(),
        operation_results: Vec::new(), feedback_events: BTreeMap::new(), event_log: Vec::new(),
        unload_history: Default::default(),
    };
    validate_state(&state)?;
    Ok(state)
}

/// M1 favors simple rollback semantics over an incremental mutation journal.
/// Only State Owner may call these operations. Never hold this transaction over I/O.
fn transaction<T>(state: &mut State, action: &str, subject: &str, detail: &str,
    update: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
    validate_state(state)?;
    let mut next = state.clone();
    let value = update(&mut next)?;
    next.revision = next.revision.checked_add(1).ok_or_else(|| Error("Revision overflow".into()))?;
    require(next.revision < u64::MAX || (action == "mode_changed" && next.mode == RunMode::Paused),
        "Revision exhausted; final revision is reserved for Pause")?;
    next.event_log.push(EventRecord {
        revision: next.revision, at_ms: next.now_ms, action: action.into(),
        subject_id: subject.into(), detail: detail.into(),
    });
    validate_state(&next)?;
    *state = next;
    Ok(value)
}

fn cnc_available(state: &State, cnc_id: &str) -> Result<()> {
    let c = get(&state.cncs, cnc_id, "CNC")?;
    require(c.online && !c.alarm && c.interlock && !c.needs_reconciliation, "CNC unavailable or requires reconciliation")
}

pub(crate) fn setup_matches(state: &State, recipe: &Recipe) -> bool {
    let setup = &state.cncs[&recipe.cnc_id].setup;
    setup.confirmed && setup.program_id == recipe.program_id &&
        setup.program_revision == recipe.program_revision && setup.fixture_id == recipe.fixture_id
}

pub fn program_change_ms(state: &State, recipe: &Recipe) -> Option<Millis> {
    let setup = &state.cncs()[&recipe.cnc_id].setup;
    if !setup.confirmed || setup.fixture_id != recipe.fixture_id { return None; }
    state.config().cncs[&recipe.cnc_id].program_changes.iter().find(|c|
        c.from_program == setup.program_id && c.to_program == recipe.program_id)
        .map(|c| c.duration_ms)
}

pub fn confirm_setup(state: &mut State, cnc_id: &str, recipe_id: &str) -> Result<()> {
    transaction(state, "setup_confirmed", cnc_id, "Operator confirms an empty CNC setup", |s| {
        cnc_available(s, cnc_id)?;
        let recipe = get(&s.config().recipes, recipe_id, "recipe")?.clone();
        require(recipe.cnc_id == cnc_id && s.cncs[cnc_id].production == ProductionState::Ready &&
            s.active_batch_for_cnc(cnc_id).is_none(), "Setup confirmation requires an empty, unreserved CNC")?;
        require(s.config().fixtures[&recipe.fixture_id].cavity_ids.is_subset(&s.config().cncs[cnc_id].cavity_ids), "Confirmed fixture exceeds CNC positions")?;
        s.cncs.get_mut(cnc_id).unwrap().setup = Setup { program_id: recipe.program_id,
            program_revision: recipe.program_revision, fixture_id: recipe.fixture_id, confirmed: true };
        Ok(())
    })
}

pub fn confirm_arrival(state: &mut State, amr_id: &str, endpoint: Endpoint) -> Result<()> {
    transaction(state, "amr_arrived", amr_id, "Confirmed simulation arrival", |s| {
        require(s.config().amrs.get(amr_id).map_or(false, |a| a.serves.contains(&endpoint)), "Unserved endpoint")?;
        let amr = &s.amrs[amr_id];
        require(amr.online && !amr.fault && !amr.needs_reconciliation, "Arrival requires a healthy confirmed AMR")?;
        s.amrs.get_mut(amr_id).unwrap().endpoint = Some(endpoint);
        Ok(())
    })
}

pub fn prepare_program_change(state: &mut State, batch_id: &str, task_id: &str,
    recipe_id: &str, pieces: &[Id]) -> Result<()> {
    transaction(state, "program_change_prepared", task_id, "Full batch reserved; AMR remains free", |s| {
        fresh_task_id(s, task_id)?;
        require(!batch_id.trim().is_empty() && !s.batches.contains_key(batch_id), "Batch ID already used or blank")?;
        let recipe = get(&s.config().recipes, recipe_id, "recipe")?.clone();
        require(program_change_ms(s, &recipe).is_some() && !setup_matches(s, &recipe), "No configured program change")?;
        let mut batch = plan_batch_with_setup(s, recipe_id, pieces, true)?;
        crate::plan::validate_dp(s, &[PlannedBatch { batch_id: batch_id.into(), batch: batch.clone() }])?;
        batch.phase = BatchPhase::AwaitingSetup;
        for member in &batch.members { s.cargo_origins.remove(&member.workpiece_id); }
        s.batches.insert(batch_id.into(), batch);
        s.cncs.get_mut(&recipe.cnc_id).unwrap().production = ProductionState::SettingUp;
        s.tasks.insert(task_id.into(), new_task(s, batch_id, TaskKind::ChangeProgram));
        Ok(())
    })
}

/// Explicit physical confirmation after an ambiguous program command.
pub fn reconcile_program(state: &mut State, task_id: &str, changed: bool, note: &str) -> Result<()> {
    transaction(state, "program_reconciled", task_id, note, |s| {
        require(s.mode == RunMode::Paused && !note.trim().is_empty(), "Program reconciliation needs Pause and a note")?;
        let task = get(&s.tasks, task_id, "program task")?.clone();
        require(task.status == TaskStatus::Unknown && task.kind == TaskKind::ChangeProgram, "No ambiguous program task")?;
        let batch = get(&s.batches, task.local_batch(), "program batch")?.clone();
        let recipe = s.config().recipes[&batch.recipe_id].clone();
        let cnc = &s.cncs[&recipe.cnc_id];
        require(cnc.online && !cnc.alarm && cnc.interlock && cnc.needs_reconciliation && batch.phase == BatchPhase::AwaitingSetup,
            "Restore CNC health before confirming program")?;
        let cnc = s.cncs.get_mut(&recipe.cnc_id).unwrap();
        cnc.needs_reconciliation = false;
        if changed {
            cnc.setup = Setup { program_id: recipe.program_id, program_revision: recipe.program_revision,
                fixture_id: recipe.fixture_id, confirmed: true };
            cnc.production = ProductionState::Loading;
            s.batches.get_mut(task.local_batch()).unwrap().phase = BatchPhase::Loading;
            finish_task(s, task_id, TaskStatus::Completed);
        } else {
            // No material has moved in AwaitingSetup. Release only this batch.
            cnc.production = ProductionState::Ready;
            for member in &batch.members {
                if matches!(s.workpieces[&member.workpiece_id].location.position(), Some(Position::AmrSlot { .. })) { s.cargo_origins.insert(member.workpiece_id.clone(), member.return_slot.clone()); }
            }
            s.batches.get_mut(task.local_batch()).unwrap().phase = BatchPhase::Cancelled;
            finish_task(s, task_id, TaskStatus::Failed);
        }
        s.tasks.get_mut(task_id).unwrap().issue = Some(note.into());
        Ok(())
    })
}

fn new_task(state: &State, batch_id: &str, kind: TaskKind) -> Task {
    Task { batch_id: (!batch_id.is_empty()).then(|| batch_id.to_owned()), kind, status: TaskStatus::Prepared,
        created_at: state.now_ms, sent_at: None, accepted_at: None, finished_at: None, issue: None }
}

fn fresh_task_id(state: &State, task_id: &str) -> Result<()> {
    require(!task_id.trim().is_empty() && !state.tasks.contains_key(task_id), "Task ID is blank or already used")
}

fn cavity(recipe: &Recipe, member: &BatchMember) -> Position {
    Position::CncCavity { cnc_id: recipe.cnc_id.clone(), cavity_id: member.cavity_id.clone() }
}

/// Shared read-only business validation; does not reserve or allocate IDs.
pub(crate) fn plan_batch(s: &State, recipe_id: &str, workpiece_ids: &[Id]) -> Result<Batch> {
    plan_batch_with_setup(s, recipe_id, workpiece_ids, false)
}

pub(crate) fn plan_batch_with_setup(s: &State, recipe_id: &str, workpiece_ids: &[Id], allow_change: bool) -> Result<Batch> {
        let recipe = get(&s.config().recipes, recipe_id, "recipe")?;
        cnc_available(s, &recipe.cnc_id)?;
        require(s.cncs[&recipe.cnc_id].production == ProductionState::Ready && s.active_batch_for_cnc(&recipe.cnc_id).is_none(), "CNC still owns a Batch or is not Ready")?;
        require(setup_matches(s, recipe) || (allow_change && program_change_ms(s, recipe).is_some()), "Program/Fixture configuration mismatch")?;
        require(workpiece_ids.len() == recipe.cavity_ids.len(), "Full Batch required")?;
        require(workpiece_ids.iter().collect::<BTreeSet<_>>().len() == workpiece_ids.len(), "Duplicate Batch workpiece")?;
        let mut lot_id: Option<Id> = None;
        let mut operation_index = None;
        let mut members = Vec::new();
        for (piece_id, cavity_id) in workpiece_ids.iter().zip(&recipe.cavity_ids) {
            let piece = get(&s.workpieces, piece_id, "workpiece")?;
            require(piece.quality == Quality::Ok && s.batch_for_workpiece(piece_id).is_none(), "Workpiece is quality-blocked or reserved")?;
            require(crate::plan::matches_recipe(s, &piece.lot_id, piece.next_operation, recipe), "Workpiece Model/OP mismatch")?;
            if let Some(id) = &lot_id { require(*id == piece.lot_id, "Cannot mix Lots or Work Orders")?; }
            if let Some(index) = operation_index { require(index == piece.next_operation, "Cannot mix routing steps")?; }
            lot_id = Some(piece.lot_id.clone());
            operation_index = Some(piece.next_operation);
            let actual = piece.location.position().ok_or_else(|| Error("Workpiece location Unknown".into()))?;
            let source = s.material_home(piece_id).ok_or_else(|| Error("Missing material home".into()))?;
            require(matches!(actual, Position::LoadingSlot { .. } | Position::AmrSlot { .. }), "Invalid LOAD source")?;
            require(s.return_slot_owner(source).map_or(true, |owner| owner == piece_id && s.cargo_origins.contains_key(piece_id)), "Source is reserved")?;
            if let Position::AmrSlot { amr_id, .. } = actual {
                require(s.active_transport_for_amr(amr_id).is_none(), "Payload is being loaded or transported")?;
            }
            let target = Position::CncCavity { cnc_id: recipe.cnc_id.clone(), cavity_id: cavity_id.clone() };
            require(s.position_occupant(&target).is_none(), "Cavity occupied")?;
            // Every member must have a configured return route, including members
            // not on the first Trip. Busy/offline AMRs still represent capability.
            let source_endpoint = source.endpoint().ok_or_else(|| Error("Missing source endpoint".into()))?;
            let cnc_endpoint = Endpoint::Cnc(recipe.cnc_id.clone());
            for (from, to) in [(&source_endpoint, &cnc_endpoint), (&cnc_endpoint, &source_endpoint)] {
                require(s.config().transport_timings.iter().any(|t| &t.source == from && &t.destination == to), "No configured LOAD/return transport route")?;
            }
            members.push(BatchMember { workpiece_id: piece_id.clone(), cavity_id: cavity_id.clone(), return_slot: source.clone() });
        }
        Ok(Batch { recipe_id: recipe_id.into(),
            lot_id: lot_id.ok_or_else(|| Error("Empty Batch".into()))?,
            operation_index: operation_index.ok_or_else(|| Error("Empty Batch".into()))?,
            members, phase: BatchPhase::Loading })
}

pub fn route_timing<'a>(s: &'a State, amr: &str, from: &Endpoint, to: &Endpoint) -> Result<&'a TransportTiming> {
    s.config().transport_timings.iter().find(|t| t.amr_id == amr && &t.source == from && &t.destination == to)
        .ok_or_else(|| Error(format!("Missing directed route {amr}: {from:?} -> {to:?}")))
}

pub fn prepare_plan(state: &mut State, task_id: &str, plan: &TransportPlan, timing: crate::plan::TimingContext) -> Result<()> {
    let detail = format!("Atomic plan, batches, payload and return claims; membership_changes={}",
        serde_json::to_string(&plan.membership_changes).map_err(|e| Error(e.to_string()))?);
    transaction(state, "plan_prepared", task_id, &detail, |s| {
        fresh_task_id(s, task_id)?;
        crate::plan::validate_plan(s, plan, timing)?;
        let updates = crate::plan::replacement_batches(s, &plan.amr_id, &plan.membership_changes)?;
        for change in &plan.membership_changes { s.cargo_origins.remove(&change.new_workpiece_id); }
        for update in updates { s.batches.insert(update.batch_id, update.batch); }
        for planned in &plan.new_batches {
            for m in &planned.batch.members { s.cargo_origins.remove(&m.workpiece_id); }
            let cnc = s.config().recipes[&planned.batch.recipe_id].cnc_id.clone();
            s.cncs.get_mut(&cnc).unwrap().production = ProductionState::Loading;
            s.batches.insert(planned.batch_id.clone(), planned.batch.clone());
        }
        for id in plan.movements.iter().filter_map(|m| m.batch_id.as_ref()).collect::<BTreeSet<_>>() {
            if plan.direction == Direction::Unload {
                let cnc = s.config().recipes[&s.batches[id].recipe_id].cnc_id.clone();
                s.batches.get_mut(id).unwrap().phase = BatchPhase::Unloading;
                s.cncs.get_mut(&cnc).unwrap().production = ProductionState::Unloading;
            }
        }
        let primary = plan.movements.iter().find_map(|m| m.batch_id.as_deref()).unwrap_or("");
        s.tasks.insert(task_id.into(), new_task(s, primary, TaskKind::Transport {
            amr_id: plan.amr_id.clone(), direction: plan.direction, movements: plan.movements.clone(),
            steps: plan.steps.clone(), next_step: 0, return_to: plan.return_to.clone(),
        }));
        Ok(())
    })
}

pub fn set_loading_mode(state: &mut State, mode: LoadingMode) -> Result<()> {
    if state.loading_mode() == mode { return Ok(()); }
    transaction(state, "loading_mode_changed", "factory", "Change LA loading policy between transport tasks", |s| {
        require(!s.tasks().values().any(|t| t.status.active() && matches!(t.kind, TaskKind::Transport { .. })), "Wait for active transports before changing loading mode")?;
        s.loading_mode = mode;
        Ok(())
    })
}

pub fn move_manual_piece(state: &mut State, amr_id: &str, piece_id: &str, source: &Position, destination: &Position) -> Result<()> {
    transaction(state, "manual_piece_confirmed", piece_id, "Operator confirms actual LA/carrier transfer", |s| {
        require(s.loading_mode() == LoadingMode::Manual, "Select Manual loading mode first")?;
        let amr = get(&s.amrs, amr_id, "AMR")?;
        require(amr.online && !amr.fault && !amr.needs_reconciliation && !amr.manually_busy && s.active_transport_for_amr(amr_id).is_none(), "AMR unavailable for manual loading")?;
        let area = match &amr.endpoint { Some(Endpoint::LoadingArea(id)) => id.clone(), _ => return Err(Error("AMR is not at LA".into())) };
        crate::validation::valid_position(s.config(), source)?;
        crate::validation::valid_position(s.config(), destination)?;
        require(crate::plan::manual_piece_available(s, piece_id) && s.workpieces.get(piece_id).and_then(|w| w.location.position()) == Some(source) && s.position_occupant(destination).is_none(), "Manual source/destination is stale or reserved")?;
        let fixed_home = s.batch_for_workpiece(piece_id).and_then(|(_, b)| b.members.iter().find(|m| m.workpiece_id == piece_id)).map(|m| m.return_slot.clone());
        match (source, destination) {
            (Position::LoadingSlot { area_id, .. }, Position::AmrSlot { amr_id: carrier, .. }) => {
                require(area_id == &area && carrier == amr_id && (fixed_home.as_ref() == Some(source) || s.return_slot_owner(source).is_none()), "Manual pickup must use this LA and an unreserved source")?;
                if fixed_home.is_none() { s.cargo_origins.insert(piece_id.into(), source.clone()); }
            }
            (Position::AmrSlot { amr_id: carrier, .. }, Position::LoadingSlot { area_id, .. }) => {
                require(carrier == amr_id && area_id == &area && fixed_home.as_ref().or_else(|| s.cargo_origins.get(piece_id)) == Some(destination), "Return only to the reserved original slot at this LA")?;
                s.cargo_origins.remove(piece_id);
            }
            _ => return Err(Error("Manual transfer must be LA ↔ AMR".into())),
        }
        s.workpieces.get_mut(piece_id).unwrap().location = Location::known(destination.clone());
        crate::plan::validate_payload(s, amr_id)
    })
}

pub fn prepare_start(state: &mut State, batch_id: &str, task_id: &str) -> Result<()> {
    transaction(state, "start_prepared", task_id, "StartCycle committed without an AMR", |s| {
        fresh_task_id(s, task_id)?;
        check_start(s, batch_id)?;
        let task = new_task(s, batch_id, TaskKind::StartCycle);
        s.tasks.insert(task_id.into(), task);
        Ok(())
    })
}

pub(crate) fn check_start(s: &State, batch_id: &str) -> Result<()> {
        let batch = get(&s.batches, batch_id, "batch")?;
        let recipe = &s.config().recipes[&batch.recipe_id];
        cnc_available(s, &recipe.cnc_id)?;
        require(batch.phase == BatchPhase::ReadyToStart, "Batch is not fully loaded")?;
        require(!s.tasks.values().any(|t| t.owns_batch(batch_id)), "Batch has unresolved Tasks")?;
        require(setup_matches(s, recipe), "Configuration mismatch")?;
        for member in &batch.members {
            let w = &s.workpieces[&member.workpiece_id];
            require(w.location.position() == Some(&cavity(recipe, member)) && w.quality == Quality::Ok && w.next_operation == batch.operation_index, "Start requires all eligible pieces in cavities")?;
        }
        Ok(())
}

/// This marks handoff to the adapter, not device acceptance or physical movement.
pub fn mark_sent(state: &mut State, task_id: &str) -> Result<()> {
    transaction(state, "task_sent", task_id, "Adapter handoff; physical positions unchanged", |s| {
        let task = get(&s.tasks, task_id, "task")?.clone();
        require(task.status == TaskStatus::Prepared, "Only Prepared Task can be sent")?;
        for batch_id in task.batch_ids() {
            let batch = &s.batches[&batch_id];
            cnc_available(s, &s.config().recipes[&batch.recipe_id].cnc_id)?;
        }
        if let TaskKind::Transport { amr_id, .. } = &task.kind {
            let amr = &s.amrs[amr_id];
            require(amr.online && !amr.fault && !amr.needs_reconciliation, "AMR unavailable before handoff")?;
        }
        let now = s.now_ms;
        let t = s.tasks.get_mut(task_id).unwrap();
        t.status = TaskStatus::Sent;
        t.sent_at = Some(now);
        Ok(())
    })
}

/// Duplicate event IDs are idempotent; reusing an ID with a different payload fails.
pub fn apply_feedback(state: &mut State, event: FeedbackEnvelope) -> Result<ApplyOutcome> {
    require(event.run_id == state.run_id, "Feedback belongs to a different run")?;
    require(!event.event_id.trim().is_empty(), "Feedback event ID must not be blank")?;
    if let Some(previous) = state.feedback_events.get(&event.event_id) {
        require(*previous == event.feedback, "Feedback ID reused with different payload")?;
        return Ok(ApplyOutcome::Duplicate);
    }
    transaction(state, "feedback_applied", &event.event_id, &format!("{:?}", event.feedback), |s| {
        feedback_inner(s, &event.feedback)?;
        s.feedback_events.insert(event.event_id.clone(), event.feedback.clone());
        Ok(ApplyOutcome::Applied)
    })
}

fn feedback_inner(s: &mut State, feedback: &Feedback) -> Result<()> {
    match feedback {
        Feedback::Accepted { task_id } => {
            let now = s.now_ms;
            let task = s.tasks.get_mut(task_id).ok_or_else(|| Error("Unknown Task".into()))?;
            require(task.status == TaskStatus::Sent, "Accepted requires Sent")?;
            task.status = TaskStatus::Accepted;
            task.accepted_at = Some(now);
        }
        Feedback::Picked { task_id, workpiece_id } => move_feedback(s, task_id, workpiece_id, false)?,
        Feedback::Placed { task_id, workpiece_id } => move_feedback(s, task_id, workpiece_id, true)?,
        Feedback::TransportCompleted { task_id } => {
            let task = get(&s.tasks, task_id, "task")?.clone();
            require(task.status == TaskStatus::Accepted, "Task completion requires Accepted")?;
            let movements = match &task.kind {
                TaskKind::Transport { movements, .. } => movements,
                _ => return Err(Error("Not a transport Task".into())),
            };
            require(movements.iter().all(|m| m.stage == MoveStage::Placed), "Not all placements confirmed")?;
            if let TaskKind::Transport { amr_id, return_to: Some(endpoint), .. } = &task.kind {
                require(s.amrs[amr_id].endpoint.as_ref() == Some(endpoint), "Return arrival not confirmed")?;
            }
            finish_task(s, task_id, TaskStatus::Completed);
            for batch_id in task.batch_ids() { refresh_batch(s, &batch_id)?; }
        }
        Feedback::ProgramChanged { task_id } => {
            let task = get(&s.tasks, task_id, "program task")?.clone();
            require(task.kind == TaskKind::ChangeProgram && task.status == TaskStatus::Accepted, "ProgramChanged needs Accepted task")?;
            let batch = &s.batches[task.local_batch()];
            require(batch.phase == BatchPhase::AwaitingSetup, "Batch is not waiting for program")?;
            let recipe = s.config().recipes[&batch.recipe_id].clone();
            cnc_available(s, &recipe.cnc_id)?;
            require(program_change_ms(s, &recipe).is_some(), "Program transition no longer allowed")?;
            let cnc = s.cncs.get_mut(&recipe.cnc_id).unwrap();
            cnc.setup.program_id = recipe.program_id;
            cnc.setup.program_revision = recipe.program_revision;
            cnc.production = ProductionState::Loading;
            s.batches.get_mut(task.local_batch()).unwrap().phase = BatchPhase::Loading;
            finish_task(s, task_id, TaskStatus::Completed);
        }
        Feedback::CycleStarted { task_id } => {
            let task = get(&s.tasks, task_id, "task")?.clone();
            require(task.kind == TaskKind::StartCycle && task.status == TaskStatus::Accepted, "CycleStarted requires Accepted StartCycle")?;
            start_cycle(s, task.local_batch())?;
            finish_task(s, task_id, TaskStatus::Completed);
        }
        Feedback::CycleCompleted { batch_id, start_task_id } => {
            let task = get(&s.tasks, start_task_id, "start task")?;
            require(task.batch_id.as_ref() == Some(batch_id) && task.kind == TaskKind::StartCycle && task.status == TaskStatus::Completed, "CycleCompleted does not match confirmed cycle start")?;
            let recipe = &s.config().recipes[&s.batches.get(batch_id).ok_or_else(|| Error("Unknown Batch".into()))?.recipe_id];
            cnc_available(s, &recipe.cnc_id)?;
            complete_cycle(s, batch_id)?;
        }
        Feedback::QualityReported { batch_id, workpiece_id, quality } => {
            require(*quality != Quality::Pending, "Quality report must resolve Pending")?;
            let batch = get(&s.batches, batch_id, "batch")?.clone();
            require(matches!(batch.phase, BatchPhase::Completed | BatchPhase::Unloading | BatchPhase::Closed), "Quality before cycle completion")?;
            let result = s.operation_results.iter_mut().find(|r| r.batch_id == *batch_id && r.workpiece_id == *workpiece_id).ok_or_else(|| Error("Missing OP result".into()))?;
            require(result.quality == Quality::Pending && result.confirmed_at.is_none(), "Quality already resolved; edits/rework are outside M1")?;
            let piece = s.workpieces.get_mut(workpiece_id).ok_or_else(|| Error("Unknown workpiece".into()))?;
            require(piece.next_operation == batch.operation_index, "Quality does not match next OP")?;
            result.quality = *quality;
            result.confirmed_at = Some(s.now_ms);
            piece.quality = *quality;
            if *quality == Quality::Ok { piece.next_operation += 1; }
            s.invalidate_unload_history();
        }
        Feedback::RejectedBeforeExecution { task_id, reason } => {
            require(!reason.trim().is_empty(), "Rejection needs a reason")?;
            let task = get(&s.tasks, task_id, "task")?.clone();
            require(matches!(task.status, TaskStatus::Sent | TaskStatus::Accepted), "Rejection requires a dispatched, known Task")?;
            if let TaskKind::Transport { movements, .. } = &task.kind {
                require(movements.iter().all(|m| m.stage == m.initial_stage() && s.workpieces[&m.workpiece_id].location.position() == Some(&m.source)), "Cannot reject a moved/unknown payload as unexecuted")?;
            }
            finish_task(s, task_id, TaskStatus::Failed);
            s.tasks.get_mut(task_id).unwrap().issue = Some(reason.clone());
        }
    }
    Ok(())
}

fn move_feedback(s: &mut State, task_id: &str, piece_id: &str, place: bool) -> Result<()> {
    let task = get(&s.tasks, task_id, "task")?.clone();
    require(task.status == TaskStatus::Accepted, "Movement requires Accepted task")?;
    let (amr_id, movements, steps, cursor) = match &task.kind {
        TaskKind::Transport { amr_id, movements, steps, next_step, .. } => (amr_id, movements, steps, *next_step),
        _ => return Err(Error("Expected transport".into())),
    };
    let step = steps.get(cursor).ok_or_else(|| Error("No pending step".into()))?;
    require(step.workpiece_id == piece_id && step.placing == place, "Movement violates plan step order")?;
    let movement = movements.iter().find(|m| m.workpiece_id == piece_id).ok_or_else(|| Error("Unknown movement".into()))?;
    if let Some(batch_id) = &movement.batch_id { cnc_available(s, &s.config().recipes[&s.batches[batch_id].recipe_id].cnc_id)?; }
    let amr = &s.amrs[amr_id];
    require(amr.online && !amr.fault && !amr.needs_reconciliation && amr.endpoint == Some(crate::plan::step_endpoint(movement, place)?), "AMR unavailable or not at handling endpoint")?;
    let carrier = Position::AmrSlot { amr_id: amr_id.clone(), slot_id: movement.amr_slot_id.clone() };
    let (stage, source, target, next) = if place { (MoveStage::Picked, carrier, movement.destination.clone(), MoveStage::Placed) }
        else { (MoveStage::AtSource, movement.source.clone(), carrier, MoveStage::Picked) };
    require(movement.stage == stage && s.workpieces[piece_id].location.position() == Some(&source) && s.position_occupant(&target).is_none(), "Movement source/stage/target mismatch")?;
    s.workpieces.get_mut(piece_id).unwrap().location = Location::known(target);
    if let TaskKind::Transport { movements, next_step, .. } = &mut s.tasks.get_mut(task_id).unwrap().kind {
        let stored = movements.iter_mut().find(|m| m.workpiece_id == piece_id).unwrap();
        stored.stage = next;
        if place { stored.placed_at = Some(s.now_ms); }
        *next_step += 1;
    }
    if place {
        s.invalidate_unload_history();
        if let Some(id) = &movement.batch_id { refresh_batch(s, id)?; }
        else { s.cargo_origins.remove(piece_id); }
    }
    Ok(())
}

fn finish_task(s: &mut State, task_id: &str, status: TaskStatus) {
    let task = s.tasks.get_mut(task_id).unwrap();
    task.status = status;
    task.finished_at = Some(s.now_ms);
}

fn refresh_batch(s: &mut State, batch_id: &str) -> Result<()> {
    let batch = get(&s.batches, batch_id, "batch")?.clone();
    if s.tasks.values().any(|t| t.owns_batch(batch_id)) { return Ok(()); }
    let recipe = &s.config().recipes[&batch.recipe_id];
    let cnc_id = recipe.cnc_id.clone();
    if batch.phase == BatchPhase::Loading && batch.members.iter().all(|m| s.workpieces[&m.workpiece_id].location.position() == Some(&cavity(recipe, m))) {
        s.batches.get_mut(batch_id).unwrap().phase = BatchPhase::ReadyToStart;
    } else if batch.phase == BatchPhase::Unloading && batch.members.iter().all(|m|
        s.unload_returned_at(batch_id, &m.workpiece_id).is_some()) {
        s.batches.get_mut(batch_id).unwrap().phase = BatchPhase::Closed;
        s.cncs.get_mut(&cnc_id).unwrap().production = ProductionState::Ready;
    }
    Ok(())
}

fn start_cycle(s: &mut State, batch_id: &str) -> Result<()> {
    let batch = get(&s.batches, batch_id, "batch")?.clone();
    require(batch.phase == BatchPhase::ReadyToStart, "Batch is not ready to start")?;
    let recipe = s.config().recipes[&batch.recipe_id].clone();
    cnc_available(s, &recipe.cnc_id)?;
    for m in &batch.members {
        let piece = &s.workpieces[&m.workpiece_id];
        require(piece.location.position() == Some(&cavity(&recipe, m)) && piece.quality == Quality::Ok && piece.next_operation == batch.operation_index, "Cycle start has invalid payload")?;
    }
    s.batches.get_mut(batch_id).unwrap().phase = BatchPhase::Running;
    s.cncs.get_mut(&recipe.cnc_id).unwrap().production = ProductionState::Running;
    Ok(())
}

fn complete_cycle(s: &mut State, batch_id: &str) -> Result<()> {
    let batch = get(&s.batches, batch_id, "batch")?.clone();
    require(batch.phase == BatchPhase::Running, "Cycle completion requires Running Batch")?;
    let cnc_id = s.config().recipes[&batch.recipe_id].cnc_id.clone();
    for member in &batch.members {
        require(!s.operation_results.iter().any(|r| r.batch_id == batch_id && r.workpiece_id == member.workpiece_id), "Cycle result already recorded")?;
        s.workpieces.get_mut(&member.workpiece_id).unwrap().quality = Quality::Pending;
        s.operation_results.push(OperationResult { batch_id: batch_id.into(), workpiece_id: member.workpiece_id.clone(), operation_index: batch.operation_index, quality: Quality::Pending, completed_at: s.now_ms, confirmed_at: None });
    }
    s.batches.get_mut(batch_id).unwrap().phase = BatchPhase::Completed;
    s.invalidate_unload_history();
    s.cncs.get_mut(&cnc_id).unwrap().production = ProductionState::Completed;
    Ok(())
}

pub fn set_mode(state: &mut State, mode: RunMode) -> Result<()> {
    transaction(state, "mode_changed", "run", &format!("{mode:?}"), |s| { s.mode = mode; Ok(()) })
}

/// Called by the future simulation clock, including Step while paused.
pub fn advance_clock(state: &mut State, to_ms: Millis) -> Result<()> {
    require(to_ms >= state.now_ms, "Clock cannot go backwards")?;
    if to_ms == state.now_ms { return Ok(()); }
    let revision = state.revision.checked_add(1).ok_or_else(|| Error("Revision overflow".into()))?;
    require(revision < u64::MAX, "Revision exhausted; final revision is reserved for Pause")?;
    state.now_ms = to_ms;
    state.revision = revision;
    Ok(())
}

/// Block a not-yet-transported piece without rewriting its previous OP results.
/// Releasing Hold or authorizing rework is intentionally not implemented in M1.
pub fn hold_workpiece(state: &mut State, workpiece_id: &str, reason: &str) -> Result<()> {
    transaction(state, "workpiece_held", workpiece_id, reason, |s| {
        require(!reason.trim().is_empty(), "Hold needs a reason")?;
        let piece = get(&s.workpieces, workpiece_id, "workpiece")?;
        require(piece.quality == Quality::Ok && matches!(piece.location.position(), Some(Position::LoadingSlot { .. })), "Hold requires an OK piece at a loading slot")?;
        require(!s.tasks.values().any(|t| t.status.active() && matches!(&t.kind, TaskKind::Transport { movements, .. } if movements.iter().any(|m| m.workpiece_id == workpiece_id && m.stage != MoveStage::Placed))), "Resolve or cancel the piece's active Trip before Hold")?;
        if let Some((_, batch)) = s.batch_for_workpiece(workpiece_id) {
            require(batch.phase == BatchPhase::Loading, "Cannot Hold a piece inside an executing cycle")?;
        }
        s.workpieces.get_mut(workpiece_id).unwrap().quality = Quality::Hold;
        Ok(())
    })
}

/// Timeout is uncertainty, not evidence that the device did nothing.
pub fn mark_unknown(state: &mut State, task_id: &str, reason: &str) -> Result<()> {
    transaction(state, "task_unknown", task_id, reason, |s| unknown_inner(s, task_id, reason))
}

fn unknown_inner(s: &mut State, task_id: &str, reason: &str) -> Result<()> {
    require(!reason.trim().is_empty(), "Unknown status needs a reason")?;
    let task = get(&s.tasks, task_id, "task")?.clone();
    require(matches!(task.status, TaskStatus::Sent | TaskStatus::Accepted | TaskStatus::Unknown), "Only dispatched unresolved Task can become Unknown")?;
    if let TaskKind::Transport { amr_id, movements, .. } = &task.kind {
        for movement in movements.iter().filter(|m| m.stage != MoveStage::Placed) {
            let piece = s.workpieces.get_mut(&movement.workpiece_id).unwrap();
            if let Some(position) = piece.location.position().cloned() {
                piece.location = Location::Unknown { last_confirmed: position, task_id: task_id.into() };
            }
        }
        s.amrs.get_mut(amr_id).unwrap().needs_reconciliation = true;
    }
    for batch_id in task.batch_ids().iter().filter(|id| task.owns_batch(id)) {
        let cnc_id = s.config().recipes[&s.batches[batch_id].recipe_id].cnc_id.clone();
        s.cncs.get_mut(&cnc_id).unwrap().needs_reconciliation = true;
    }
    let task = s.tasks.get_mut(task_id).unwrap();
    task.status = TaskStatus::Unknown;
    task.issue = Some(reason.into());
    Ok(())
}

pub fn set_amr_health(state: &mut State, amr_id: &str, online: bool, fault: bool) -> Result<()> {
    let current = get(&state.amrs, amr_id, "AMR")?;
    if current.online == online && current.fault == fault { return Ok(()); }
    transaction(state, "amr_health", amr_id, &format!("online={online}, fault={fault}"), |s| {
        get(&s.amrs, amr_id, "AMR")?;
        let active = s.active_transport_for_amr(amr_id).map(|(id, task)| (id.clone(), task.status));
        let amr = s.amrs.get_mut(amr_id).unwrap();
        amr.online = online;
        amr.fault = fault;
        if !online || fault {
            if let Some((task_id, status)) = active {
                if status != TaskStatus::Prepared { unknown_inner(s, &task_id, "AMR disconnected/fault during dispatched Trip")?; }
            }
        }
        Ok(())
    })
}

pub fn set_cnc_health(state: &mut State, cnc_id: &str, online: bool, alarm: bool, interlock: bool) -> Result<()> {
    let current = get(&state.cncs, cnc_id, "CNC")?;
    if current.online == online && current.alarm == alarm && current.interlock == interlock { return Ok(()); }
    transaction(state, "cnc_health", cnc_id, &format!("online={online}, alarm={alarm}, interlock={interlock}"), |s| {
        get(&s.cncs, cnc_id, "CNC")?;
        let batch_id = s.active_batch_for_cnc(cnc_id).map(|(id, _)| id.clone());
        let cnc = s.cncs.get_mut(cnc_id).unwrap();
        cnc.online = online;
        cnc.alarm = alarm;
        cnc.interlock = interlock;
        if !online || alarm || !interlock {
            if let Some(batch_id) = batch_id {
                s.cncs.get_mut(cnc_id).unwrap().needs_reconciliation = true;
                let tasks: Vec<_> = s.tasks.iter().filter(|(_, t)| t.owns_batch(&batch_id) && matches!(t.status, TaskStatus::Sent | TaskStatus::Accepted)).map(|(id, _)| id.clone()).collect();
                for task_id in tasks { unknown_inner(s, &task_id, "CNC condition changed during dispatched Task")?; }
            }
        }
        Ok(())
    })
}

pub fn cancel_prepared_task(state: &mut State, task_id: &str) -> Result<()> {
    transaction(state, "prepared_task_cancelled", task_id, "No command was dispatched", |s| {
        require(get(&s.tasks, task_id, "task")?.status == TaskStatus::Prepared, "Only undispatched Task may be cancelled directly")?;
        finish_task(s, task_id, TaskStatus::Failed);
        Ok(())
    })
}

pub fn cancel_unstarted_batch(state: &mut State, batch_id: &str) -> Result<()> {
    transaction(state, "batch_cancelled", batch_id, "No Task was dispatched; all members at source", |s| {
        let batch = get(&s.batches, batch_id, "batch")?.clone();
        require(matches!(batch.phase, BatchPhase::Loading | BatchPhase::AwaitingSetup), "Only undispatched Batch may be cancelled")?;
        require(!s.tasks.values().any(|t| t.batch_ids().contains(batch_id) && t.sent_at.is_some()), "Batch has dispatch history; reconciliation is required")?;
        require(batch.members.iter().all(|m| s.workpieces[&m.workpiece_id].location.position() == Some(&m.return_slot)), "Batch has moved payload")?;
        let task_ids: Vec<_> = s.tasks.iter().filter(|(_, t)| t.owns_batch(batch_id)).map(|(id, _)| id.clone()).collect();
        for id in task_ids { finish_task(s, &id, TaskStatus::Failed); }
        s.batches.get_mut(batch_id).unwrap().phase = BatchPhase::Cancelled;
        let cnc_id = s.config().recipes[&batch.recipe_id].cnc_id.clone();
        s.cncs.get_mut(&cnc_id).unwrap().production = ProductionState::Ready;
        Ok(())
    })
}

/// Reconciliation is an operator assertion, not a timeout recovery shortcut.
/// Each confirmation must name every move and stay within its source/carrier/target.
pub fn reconcile_transport(state: &mut State, task_id: &str,
    positions: BTreeMap<Id, Position>, resolution: TransportResolution, note: &str) -> Result<()> {
    transaction(state, "transport_reconciled", task_id, note, |s| {
        require(s.mode == RunMode::Paused, "Reconciliation requires Pause")?;
        require(!note.trim().is_empty(), "Reconciliation needs an operator note")?;
        let task = get(&s.tasks, task_id, "task")?.clone();
        require(task.status == TaskStatus::Unknown, "Only Unknown Task needs transport reconciliation")?;
        let (amr_id, mut movements) = match task.kind.clone() {
            TaskKind::Transport { amr_id, movements, .. } => (amr_id, movements),
            _ => return Err(Error("Not a transport Task".into())),
        };
        require(positions.len() == movements.iter().filter(|m| m.stage != MoveStage::Placed).count(), "Confirm every unresolved move only; completed segments are historical")?;
        for m in movements.iter_mut().filter(|m| m.stage != MoveStage::Placed) {
            let position = positions.get(&m.workpiece_id).ok_or_else(|| Error("Missing confirmed position".into()))?;
            let carrier = Position::AmrSlot { amr_id: amr_id.clone(), slot_id: m.amr_slot_id.clone() };
            let stage = if *position == carrier { MoveStage::Picked }
                else if *position == m.source { MoveStage::AtSource }
                else if *position == m.destination { MoveStage::Placed }
                else { return Err(Error("Position outside the Trip; physical corrective moves are outside M1".into())); };
            let ordinal = |stage| match stage { MoveStage::AtSource => 0, MoveStage::Picked => 1, MoveStage::Placed => 2 };
            require(ordinal(stage) >= ordinal(m.stage), "Cannot undo a previously confirmed physical step")?;
            m.stage = stage;
            if m.batch_id.is_none() && stage == MoveStage::Placed { s.cargo_origins.remove(&m.workpiece_id); }
            if stage == MoveStage::Placed { m.placed_at = Some(s.now_ms); }
            s.workpieces.get_mut(&m.workpiece_id).unwrap().location = Location::known(position.clone());
        }
        match resolution {
            TransportResolution::Completed => require(movements.iter().all(|m| m.stage == MoveStage::Placed), "Completed reconciliation requires all destinations")?,
            TransportResolution::FailedAtSource => require(movements.iter().all(|m| m.stage == m.initial_stage()), "Failed-at-source requires proof of no execution")?,
            TransportResolution::Resume => {}
        }
        if matches!(resolution, TransportResolution::Completed) {
            if let TaskKind::Transport { return_to: Some(endpoint), .. } = &task.kind {
                require(s.amrs[&amr_id].endpoint.as_ref() == Some(endpoint), "Confirm return arrival before completing reconciliation")?;
            }
        }
        let t = s.tasks.get_mut(task_id).unwrap();
        if let TaskKind::Transport { movements: stored, steps, next_step, .. } = &mut t.kind {
            let cursor = (0..=steps.len()).find(|cursor| crate::plan::validate_step_history(&movements, steps, *cursor).is_ok())
                .ok_or_else(|| Error("Confirmed positions violate plan order".into()))?;
            *next_step = cursor;
            *stored = movements;
        }
        t.issue = Some(note.into());
        match resolution {
            TransportResolution::Resume => {
                t.status = TaskStatus::Accepted;
                if t.accepted_at.is_none() { t.accepted_at = Some(s.now_ms); }
            }
            TransportResolution::Completed => finish_task(s, task_id, TaskStatus::Completed),
            TransportResolution::FailedAtSource => finish_task(s, task_id, TaskStatus::Failed),
        }
        s.invalidate_unload_history();
        for batch_id in task.batch_ids() { refresh_batch(s, &batch_id)?; }
        // Device certainty flags deliberately remain set until confirmed separately.
        Ok(())
    })
}

/// Resolve an ambiguous start command or a disconnected running cycle.
pub fn reconcile_cycle(state: &mut State, batch_id: &str, task_id: &str,
    resolution: CycleResolution, note: &str) -> Result<()> {
    transaction(state, "cycle_reconciled", batch_id, note, |s| {
        require(s.mode == RunMode::Paused && !note.trim().is_empty(), "Cycle reconciliation needs Pause and an operator note")?;
        let batch = get(&s.batches, batch_id, "batch")?.clone();
        let task = get(&s.tasks, task_id, "start task")?.clone();
        require(task.batch_id.as_deref() == Some(batch_id) && task.kind == TaskKind::StartCycle, "Start Task does not belong to Batch")?;
        let cnc_id = s.config().recipes[&batch.recipe_id].cnc_id.clone();
        let cnc = &s.cncs[&cnc_id];
        require(cnc.online && !cnc.alarm && cnc.interlock && cnc.needs_reconciliation, "CNC must be restored and require reconciliation")?;
        require((task.status == TaskStatus::Unknown && batch.phase == BatchPhase::ReadyToStart) ||
            (task.status == TaskStatus::Completed && batch.phase == BatchPhase::Running), "No ambiguous start/running cycle to reconcile")?;
        s.cncs.get_mut(&cnc_id).unwrap().needs_reconciliation = false;
        match resolution {
            CycleResolution::NotStarted => {
                require(batch.phase == BatchPhase::ReadyToStart && task.status == TaskStatus::Unknown, "Cannot undo a confirmed cycle start")?;
                finish_task(s, task_id, TaskStatus::Failed);
            }
            CycleResolution::Running | CycleResolution::Completed => {
                if batch.phase == BatchPhase::ReadyToStart { start_cycle(s, batch_id)?; }
                // A confirmed start is historical fact, not a new start on reconciliation.
                if task.status != TaskStatus::Completed { finish_task(s, task_id, TaskStatus::Completed); }
                if matches!(resolution, CycleResolution::Completed) { complete_cycle(s, batch_id)?; }
            }
        }
        s.tasks.get_mut(task_id).unwrap().issue = Some(note.into());
        Ok(())
    })
}

pub fn confirm_amr(state: &mut State, amr_id: &str, note: &str) -> Result<()> {
    transaction(state, "amr_confirmed", amr_id, note, |s| {
        require(s.mode == RunMode::Paused && !note.trim().is_empty(), "Confirmation requires Pause and a note")?;
        let amr = get(&s.amrs, amr_id, "AMR")?;
        require(amr.online && !amr.fault, "AMR is still unavailable")?;
        require(!s.tasks.values().any(|t| t.status == TaskStatus::Unknown && matches!(&t.kind, TaskKind::Transport { amr_id: id, .. } if id == amr_id)), "Resolve Unknown Task first")?;
        s.amrs.get_mut(amr_id).unwrap().needs_reconciliation = false;
        Ok(())
    })
}

/// The operator explicitly confirms the recorded phase; it cannot be changed here.
pub fn confirm_cnc(state: &mut State, cnc_id: &str, confirmed: ProductionState, note: &str) -> Result<()> {
    transaction(state, "cnc_confirmed", cnc_id, note, |s| {
        require(s.mode == RunMode::Paused && !note.trim().is_empty(), "Confirmation requires Pause and a note")?;
        let cnc = get(&s.cncs, cnc_id, "CNC")?;
        require(cnc.online && !cnc.alarm && cnc.interlock && cnc.production == confirmed, "CNC health/confirmed phase mismatch")?;
        if let Some((batch_id, _)) = s.active_batch_for_cnc(cnc_id) {
            require(!s.tasks.values().any(|t| t.owns_batch(batch_id) && t.status == TaskStatus::Unknown), "Resolve Unknown Tasks first")?;
        }
        s.cncs.get_mut(cnc_id).unwrap().needs_reconciliation = false;
        Ok(())
    })
}
