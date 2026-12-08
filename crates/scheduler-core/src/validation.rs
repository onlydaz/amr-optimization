use crate::{domain::*, require, Error, Result};
use std::collections::{BTreeMap, BTreeSet};

/// Parse the authoritative DTO and validate its references before initialization.
pub fn parse_configuration(json: &str) -> Result<Configuration> {
    let configuration: Configuration = crate::parse_json(&migrate_configuration(json)?)
        .map_err(|error| Error(format!("Invalid configuration JSON: {error}")))?;
    validate_configuration(&configuration)?;
    Ok(configuration)
}

/// Legacy fields are accepted only by an explicit versioned migration.
fn migrate_configuration(json: &str) -> Result<String> {
    let mut value: serde_json::Value = crate::parse_json(json)?;
    let version = value.get("schema_version").and_then(|v| v.as_u64()).unwrap_or(0);
    require(matches!(version, 1 | 2 | 3), "Unsupported configuration schema version")?;
    if version < 3 {
        if let Some(simulation) = value.get_mut("simulation").and_then(|v| v.as_object_mut()) {
            simulation.remove("max_business_wait_ms");
        }
        value["schema_version"] = 3.into();
        if let Some(assumptions) = value.get_mut("assumptions").and_then(|v| v.as_array_mut()) {
            assumptions.push(format!("Migrated schema {version} to 3: bounded bypass replaces max_business_wait_ms; mixed payload defaults true; cargo placement defaults 1000 ms.").into());
        }
    }
    serde_json::to_string(&value).map_err(|e| Error(e.to_string()))
}

pub(crate) fn get<'a, T>(map: &'a BTreeMap<Id, T>, id: &str, kind: &str) -> Result<&'a T> {
    map.get(id).ok_or_else(|| Error(format!("Unknown {kind}: {id}")))
}

pub(crate) fn valid_position(config: &Config, position: &Position) -> Result<()> {
    let exists = match position {
        Position::LoadingSlot { area_id, slot_id } => get(&config.loading_areas, area_id, "loading area")?.slot_ids.contains(slot_id),
        Position::CncCavity { cnc_id, cavity_id } => get(&config.cncs, cnc_id, "CNC")?.cavity_ids.contains(cavity_id),
        Position::AmrSlot { amr_id, slot_id } => get(&config.amrs, amr_id, "AMR")?.slot_ids.contains(slot_id),
    };
    require(exists, format!("Unknown position: {position:?}"))
}

fn valid_endpoint(config: &Config, endpoint: &Endpoint) -> Result<()> {
    match endpoint {
        Endpoint::Cnc(id) => { get(&config.cncs, id, "CNC")?; }
        Endpoint::LoadingArea(id) => { get(&config.loading_areas, id, "loading area")?; }
    }
    Ok(())
}

fn nonempty_ids<'a>(ids: impl Iterator<Item = &'a Id>) -> Result<()> {
    for id in ids { require(!id.trim().is_empty(), "IDs must not be blank")?; }
    Ok(())
}

pub fn validate_configuration(configuration: &Configuration) -> Result<()> {
    require(configuration.schema_version == 3, "Unsupported configuration schema version")?;
    require(configuration.simulation.tick_ms > 0, "tick_ms must be positive")?;
    let c = &configuration.config;
    nonempty_ids(c.models.keys().chain(c.work_orders.keys()).chain(c.lots.keys())
        .chain(c.programs.keys()).chain(c.fixtures.keys()).chain(c.recipes.keys())
        .chain(c.cncs.keys()).chain(c.amrs.keys()).chain(c.loading_areas.keys())
        .chain(configuration.workpieces.keys()))?;
    for model in c.models.values() {
        require(!model.routing.is_empty(), "Routing must contain an OP")?;
        nonempty_ids(model.routing.iter())?;
        require(model.routing.iter().collect::<BTreeSet<_>>().len() == model.routing.len(), "OP IDs must be unique within a routing")?;
    }
    for order in c.work_orders.values() {
        get(&c.models, &order.model_id, "model")?;
        require(order.quantity > 0, "Work order quantity must be positive")?;
    }
    for lot in c.lots.values() { get(&c.work_orders, &lot.work_order_id, "work order")?; }
    for program in c.programs.values() { require(!program.revision.trim().is_empty(), "Program revision must not be blank")?; }
    for fixture in c.fixtures.values() {
        require(!fixture.cavity_ids.is_empty(), "Fixture must have cavities")?;
        nonempty_ids(fixture.cavity_ids.iter())?;
    }
    for cnc in c.cncs.values() {
        require(!cnc.cavity_ids.is_empty(), "CNC must have cavities")?;
        nonempty_ids(cnc.cavity_ids.iter())?;
        let mut changes = BTreeSet::new();
        for change in &cnc.program_changes {
            get(&c.programs, &change.from_program, "source program")?;
            get(&c.programs, &change.to_program, "target program")?;
            require(configuration.schema_version >= 2 && change.duration_ms > 0 && change.from_program != change.to_program &&
                changes.insert((&change.from_program, &change.to_program)), "Invalid or duplicate program transition")?;
        }
        let program = get(&c.programs, &cnc.initial_setup.program_id, "program")?;
        require(program.revision == cnc.initial_setup.program_revision, "Initial program revision mismatch")?;
        let fixture = get(&c.fixtures, &cnc.initial_setup.fixture_id, "fixture")?;
        require(fixture.cavity_ids.is_subset(&cnc.cavity_ids), "Fixture positions exceed CNC positions")?;
    }
    for recipe in c.recipes.values() {
        let cnc = get(&c.cncs, &recipe.cnc_id, "CNC")?;
        let model = get(&c.models, &recipe.model_id, "model")?;
        require(model.routing.contains(&recipe.operation_id), "Recipe OP is not in routing")?;
        let program = get(&c.programs, &recipe.program_id, "program")?;
        require(program.revision == recipe.program_revision, "Recipe program revision mismatch")?;
        let fixture = get(&c.fixtures, &recipe.fixture_id, "fixture")?;
        require(!recipe.cavity_ids.is_empty(), "Recipe needs at least one cavity")?;
        require(recipe.cavity_ids.is_subset(&fixture.cavity_ids) && recipe.cavity_ids.is_subset(&cnc.cavity_ids), "Recipe cavity mismatch")?;
        require(recipe.cycle_ms > 0, "Cycle duration must be positive")?;
    }
    for amr in c.amrs.values() {
        require(amr.empty_travel_ms > 0, "Empty travel duration must be positive")?;
        require(!amr.slot_ids.is_empty(), "AMR must have payload slots")?;
        nonempty_ids(amr.slot_ids.iter())?;
        for endpoint in &amr.serves { valid_endpoint(c, endpoint)?; }
    }
    for area in c.loading_areas.values() { nonempty_ids(area.slot_ids.iter())?; require(area.cargo_place_ms > 0, "Cargo placement duration must be positive")?; }
    let mut timing_keys = BTreeSet::new();
    for timing in &c.transport_timings {
        let amr = get(&c.amrs, &timing.amr_id, "AMR")?;
        valid_endpoint(c, &timing.source)?;
        valid_endpoint(c, &timing.destination)?;
        require(amr.serves.contains(&timing.source) && amr.serves.contains(&timing.destination), "AMR does not serve timing endpoints")?;
        require(timing.source != timing.destination && (configuration.schema_version >= 2 || matches!((&timing.source, &timing.destination),
            (Endpoint::Cnc(_), Endpoint::LoadingArea(_)) | (Endpoint::LoadingArea(_), Endpoint::Cnc(_)))), "Invalid directed transport endpoints")?;
        require(timing.travel_ms > 0 && timing.pick_ms > 0 && timing.place_ms > 0, "Transport durations must be positive")?;
        require(timing_keys.insert((&timing.amr_id, &timing.source, &timing.destination)), "Duplicate transport timing")?;
    }
    let mut occupied = BTreeSet::new();
    let mut order_counts: BTreeMap<&Id, usize> = BTreeMap::new();
    for piece in configuration.workpieces.values() {
        let lot = get(&c.lots, &piece.lot_id, "lot")?;
        let order = get(&c.work_orders, &lot.work_order_id, "work order")?;
        let model = get(&c.models, &order.model_id, "model")?;
        require(piece.next_operation <= model.routing.len(), "Initial routing progress out of range")?;
        let position = piece.location.position().ok_or_else(|| Error("Initial position must be known".into()))?;
        require(matches!(position, Position::LoadingSlot { .. }), "Initial phoi must be in loading slots")?;
        valid_position(c, position)?;
        require(occupied.insert(position), "Initial positions overlap")?;
        *order_counts.entry(&lot.work_order_id).or_default() += 1;
    }
    for (order_id, count) in order_counts {
        require(count <= c.work_orders[order_id].quantity, "Initial quantity exceeds work order")?;
    }
    Ok(())
}

pub fn validate_state(state: &State) -> Result<()> {
    validate_configuration(&state.configuration)?;
    require(!state.run_id.trim().is_empty(), "Run ID must not be blank")?;
    let c = state.config();
    require(state.cncs.keys().eq(c.cncs.keys()) && state.amrs.keys().eq(c.amrs.keys()), "Runtime device inventory mismatch")?;
    for (id, cnc) in &state.cncs {
        let program = get(&c.programs, &cnc.setup.program_id, "runtime program")?;
        let fixture = get(&c.fixtures, &cnc.setup.fixture_id, "runtime fixture")?;
        require(program.revision == cnc.setup.program_revision && fixture.cavity_ids.is_subset(&c.cncs[id].cavity_ids), "Runtime setup exceeds CNC capabilities")?;
    }
    for (id, amr) in &state.amrs {
        if let Some(endpoint) = &amr.endpoint { require(c.amrs[id].serves.contains(endpoint), "AMR confirmed endpoint is unserved")?; }
    }
    require(state.workpieces.keys().eq(state.admissions.keys()), "Inventory must match the immutable admission ledger")?;
    for (id, initial) in &state.configuration.workpieces {
        let admission = get(&state.admissions, id, "initial admission")?;
        require(admission.lot_id == initial.lot_id && admission.initial_operation == initial.next_operation && admission.admitted_at == 0, "Initial admission changed")?;
    }
    let mut admitted_by_order: BTreeMap<&Id, usize> = BTreeMap::new();
    for (id, admission) in &state.admissions {
        require(!id.trim().is_empty() && admission.admitted_at <= state.now_ms, "Invalid admission ID/time")?;
        let lot = get(&c.lots, &admission.lot_id, "admitted lot")?;
        let order = get(&c.work_orders, &lot.work_order_id, "admitted work order")?;
        require(admission.initial_operation <= c.models[&order.model_id].routing.len(), "Admission OP out of range")?;
        *admitted_by_order.entry(&lot.work_order_id).or_default() += 1;
    }
    for (order, count) in admitted_by_order { require(count <= c.work_orders[order].quantity, "Admitted quantity exceeds Work Order, including exited pieces")?; }

    let mut occupancy = BTreeMap::new();
    for (id, piece) in &state.workpieces {
        let lot = get(&c.lots, &piece.lot_id, "lot")?;
        let order = get(&c.work_orders, &lot.work_order_id, "work order")?;
        let model = get(&c.models, &order.model_id, "model")?;
        require(piece.lot_id == state.admissions[id].lot_id, "Workpiece lot is immutable")?;
        require(piece.next_operation <= model.routing.len(), "Routing progress out of range")?;
        match &piece.location {
            Location::Exited { at_ms } => {
                require(*at_ms >= state.admissions[id].admitted_at && *at_ms <= state.now_ms, "Invalid exit timestamp")?;
                require(piece.next_operation == model.routing.len() && piece.quality == Quality::Ok && state.batch_for_workpiece(id).is_none(), "Exited piece must be complete, OK and unreserved")?;
            }
            Location::Known { position } => {
                valid_position(c, position)?;
                require(occupancy.insert(position.clone(), id.clone()).is_none(), "Two pieces occupy one position")?;
            }
            Location::Unknown { last_confirmed, task_id } => {
                valid_position(c, last_confirmed)?;
                let task = get(&state.tasks, task_id, "unknown transport task")?;
                require(task.status == TaskStatus::Unknown, "Unknown location must belong to unresolved Task")?;
                require(matches!(&task.kind, TaskKind::Transport { movements, .. } if movements.iter().any(|m| m.workpiece_id == *id && m.stage != MoveStage::Placed)), "Unknown workpiece not in unresolved move")?;
            }
        }
    }

    let mut cnc_owners = BTreeSet::new();
    let mut piece_owners = BTreeSet::new();
    let mut return_owners = BTreeSet::new();
    for (batch_id, batch) in &state.batches {
        let recipe = get(&c.recipes, &batch.recipe_id, "recipe")?;
        let lot = get(&c.lots, &batch.lot_id, "lot")?;
        let order = get(&c.work_orders, &lot.work_order_id, "work order")?;
        let model = get(&c.models, &order.model_id, "model")?;
        require(recipe.model_id == order.model_id, "Batch model mismatch")?;
        require(model.routing.get(batch.operation_index) == Some(&recipe.operation_id), "Batch OP mismatch")?;
        require(batch.members.len() == recipe.cavity_ids.len(), "Batch must fill required cavities")?;
        let mut cavities = BTreeSet::new();
        let mut members = BTreeSet::new();
        let mut slots = BTreeSet::new();
        for member in &batch.members {
            let piece = get(&state.workpieces, &member.workpiece_id, "workpiece")?;
            require(piece.lot_id == batch.lot_id, "Mixed Lot batch")?;
            require(members.insert(&member.workpiece_id) && cavities.insert(member.cavity_id.clone()) && slots.insert(&member.return_slot), "Duplicate Batch member/cavity/return slot")?;
            valid_position(c, &member.return_slot)?;
            require(matches!(&member.return_slot, Position::LoadingSlot { .. }), "Return target must be a loading slot")?;
            if state.member_released_at(batch_id, &member.workpiece_id).is_some() {
                require(matches!(batch.phase, BatchPhase::Unloading | BatchPhase::Closed), "Released member has invalid batch phase")?;
                require(piece.next_operation > batch.operation_index, "Released member lacks routing progress")?;
            }
            if state.owns_member(batch_id, member) {
                require(piece_owners.insert(member.workpiece_id.clone()), "Workpiece held by two batches")?;
                require(return_owners.insert(member.return_slot.clone()), "Return slot held by two batches")?;
                require(piece.next_operation >= batch.operation_index && piece.next_operation <= batch.operation_index + 1, "Active Batch progress mismatch")?;
                let cavity = Position::CncCavity { cnc_id: recipe.cnc_id.clone(), cavity_id: member.cavity_id.clone() };
                if let Some(other) = occupancy.get(&member.return_slot) { require(other == &member.workpiece_id, "Reserved return slot occupied by another piece")?; }
                if let Some(other) = occupancy.get(&cavity) { require(other == &member.workpiece_id, "Reserved cavity occupied by another piece")?; }
                if let Some(position) = piece.location.position() {
                    let on_transport = state.tasks.values().any(|task| task.owns_batch(batch_id) &&
                        matches!(&task.kind, TaskKind::Transport { amr_id, movements, .. } if movements.iter().any(|m|
                            m.workpiece_id == member.workpiece_id && *position == (Position::AmrSlot { amr_id: amr_id.clone(), slot_id: m.amr_slot_id.clone() }))));
                    require(*position == member.return_slot || *position == cavity || on_transport || matches!(position, Position::AmrSlot { .. }), "Batch member outside its owned positions")?;
                }
            }
        }
        require(cavities == recipe.cavity_ids, "Batch cavity set differs from recipe")?;
        if batch.phase == BatchPhase::Closed {
            require(batch.members.iter().all(|m| state.unload_returned_at(batch_id, &m.workpiece_id).is_some()),
                "Closed batch lacks confirmed UNLOAD history")?;
        }
        if batch.phase.active() {
            require(cnc_owners.insert(recipe.cnc_id.clone()), "CNC held by two batches")?;
            let runtime = get(&state.cncs, &recipe.cnc_id, "CNC runtime")?;
            let expected = match batch.phase {
                BatchPhase::AwaitingSetup => ProductionState::SettingUp,
                BatchPhase::Loading | BatchPhase::ReadyToStart => ProductionState::Loading,
                BatchPhase::Running => ProductionState::Running,
                BatchPhase::Completed => ProductionState::Completed,
                BatchPhase::Unloading => ProductionState::Unloading,
                _ => unreachable!(),
            };
            require(runtime.production == expected || (runtime.needs_reconciliation && runtime.production == ProductionState::Stopped), "CNC production and Batch phase disagree")?;
            require(batch.phase == BatchPhase::AwaitingSetup || (runtime.setup.confirmed && runtime.setup.program_id == recipe.program_id && runtime.setup.program_revision == recipe.program_revision && runtime.setup.fixture_id == recipe.fixture_id), "Active batch setup mismatch")?;
            if batch.phase == BatchPhase::AwaitingSetup {
                require(crate::execution::program_change_ms(state, recipe).is_some() && batch.members.iter().all(|m| matches!(state.workpieces[&m.workpiece_id].location.position(), Some(Position::LoadingSlot { .. } | Position::AmrSlot { .. }))), "Invalid batch waiting for setup")?;
            }
            if matches!(batch.phase, BatchPhase::ReadyToStart | BatchPhase::Running | BatchPhase::Completed) {
                for m in &batch.members {
                    let cavity = Position::CncCavity { cnc_id: recipe.cnc_id.clone(), cavity_id: m.cavity_id.clone() };
                    let piece = &state.workpieces[&m.workpiece_id];
                    require(piece.location.position() == Some(&cavity) || matches!(&piece.location, Location::Unknown { .. }), "Full Batch phase requires all pieces in CNC")?;
                }
            }
        }
    }

    for (id, home) in &state.cargo_origins {
        let piece = get(&state.workpieces, id, "cargo piece")?;
        valid_position(c, home)?;
        require(matches!(home, Position::LoadingSlot { .. }) && !piece_owners.contains(id) && return_owners.insert(home.clone()), "Invalid or overlapping cargo home")?;
        require(occupancy.get(home).map_or(true, |other| other == id), "Cargo home occupied by another piece")?;
        require(matches!(piece.location, Location::Unknown { .. }) || matches!(piece.location.position(), Some(Position::AmrSlot { .. })), "Cargo origin without onboard material")?;
    }
    for id in state.amrs.keys() {
        crate::plan::validate_payload(state, id)?;
    }
    let mut busy_amrs = BTreeSet::new();
    let mut busy_cncs = BTreeSet::new();
    let mut active_moves = BTreeSet::new();
    for (task_id, task) in &state.tasks {
        if let Some(id) = &task.batch_id { get(&state.batches, id, "primary task batch")?; }
        else { require(matches!(task.kind, TaskKind::Transport { .. }), "Local task needs a batch")?; }
        require(task.created_at <= state.now_ms, "Task time is in future")?;
        for batch_id in task.batch_ids() {
            let batch = get(&state.batches, &batch_id, "task batch")?;
            if task.owns_batch(&batch_id) {
                require(batch.phase.active(), "Unresolved segment belongs to closed batch")?;
                let cnc = &c.recipes[&batch.recipe_id].cnc_id;
                require(busy_cncs.insert(cnc.clone()), "CNC has concurrent unresolved Tasks")?;
            }
        }
        match &task.kind {
            TaskKind::Transport { amr_id, direction, movements, steps, next_step, return_to } => {
                let amr = get(&c.amrs, amr_id, "AMR")?;
                if let Some(endpoint) = return_to { require(matches!(endpoint, Endpoint::LoadingArea(_)) && amr.serves.contains(endpoint), "Invalid task return LA")?; }
                require((!movements.is_empty() || return_to.is_some()) && *next_step <= steps.len(), "Invalid transport steps")?;
                let mut move_ids = BTreeSet::new();
                for movement in movements {
                    require(move_ids.insert(&movement.workpiece_id) && amr.slot_ids.contains(&movement.amr_slot_id), "Duplicate move or unknown carrier slot")?;
                    require((movement.stage == MoveStage::Placed) == movement.placed_at.is_some() && movement.placed_at.map_or(true, |at| at >= task.created_at && at <= state.now_ms), "Invalid placement timestamp")?;
                    crate::plan::validate_movement(state, amr_id, *direction, movement, &[])?;
                    if task.status.active() && movement.stage != MoveStage::Placed {
                        require(active_moves.insert(&movement.workpiece_id), "Concurrent workpiece movements")?;
                        if let Some(batch_id) = &movement.batch_id {
                            require(state.batch_for_workpiece(&movement.workpiece_id).map(|(id, _)| id) == Some(batch_id),
                                "Unresolved movement does not own its workpiece")?;
                        }
                        let expected = if movement.stage == MoveStage::AtSource { movement.source.clone() }
                            else { Position::AmrSlot { amr_id: amr_id.clone(), slot_id: movement.amr_slot_id.clone() } };
                        match &state.workpieces[&movement.workpiece_id].location {
                            Location::Known { position } => require(*position == expected, "Transport stage/location mismatch")?,
                            Location::Unknown { task_id: owner, .. } => require(owner == task_id && task.status == TaskStatus::Unknown, "Unknown transport owner mismatch")?,
                            _ => return Err(Error("Unresolved movement references exited piece".into())),
                        }
                    }
                }
                crate::plan::validate_step_history(movements, steps, *next_step)?;
                if task.status.active() { require(busy_amrs.insert(amr_id), "AMR has concurrent transport Tasks")?; }
                if task.status == TaskStatus::Completed { require(*next_step == steps.len() && movements.iter().all(|m| m.stage == MoveStage::Placed), "Incomplete transport")?; }
                if task.status == TaskStatus::Failed { require(*next_step == 0 && movements.iter().all(|m| m.stage == m.initial_stage()), "Failed transport has unresolved moves")?; }
            }
            TaskKind::StartCycle => {}
            TaskKind::ChangeProgram => {
                if task.status.active() { require(state.batches[task.local_batch()].phase == BatchPhase::AwaitingSetup, "Program task phase mismatch")?; }
            }
        }
    }
    for (id, piece) in &state.workpieces {
        if matches!(piece.location.position(), Some(Position::CncCavity { .. } | Position::AmrSlot { .. })) {
            require(piece_owners.contains(id) || (matches!(piece.location.position(), Some(Position::AmrSlot { .. })) && state.cargo_origins.contains_key(id)), "Piece on device has no Batch or cargo origin")?;
        }
    }
    for (id, runtime) in &state.cncs {
        if !cnc_owners.contains(id) { require(matches!(runtime.production, ProductionState::Ready | ProductionState::Stopped), "Occupied CNC state without Batch")?; }
    }
    let mut result_keys = BTreeSet::new();
    for result in &state.operation_results {
        let batch = get(&state.batches, &result.batch_id, "result batch")?;
        require(result_keys.insert((&result.batch_id, &result.workpiece_id)), "Duplicate operation result")?;
        require(result.operation_index == batch.operation_index && batch.members.iter().any(|m| m.workpiece_id == result.workpiece_id), "Result not in Batch OP")?;
        require(matches!(batch.phase, BatchPhase::Completed | BatchPhase::Unloading | BatchPhase::Closed), "Result exists before cycle completion")?;
        require((result.quality == Quality::Pending) == result.confirmed_at.is_none(), "Result confirmation/quality mismatch")?;
        require(result.completed_at <= state.now_ms && result.confirmed_at.map_or(true, |t| t >= result.completed_at && t <= state.now_ms), "Invalid result timestamps")?;
    }
    for (batch_id, batch) in &state.batches {
        if matches!(batch.phase, BatchPhase::Completed | BatchPhase::Unloading | BatchPhase::Closed) {
            require(state.operation_results.iter().filter(|r| r.batch_id == *batch_id).count() == batch.members.len(), "Completed cycle needs a result for every member")?;
        }
    }
    for (id, piece) in &state.workpieces {
        let initial = state.admissions[id].initial_operation;
        let mut ok_steps: Vec<_> = state.operation_results.iter().filter(|r| r.workpiece_id == *id && r.quality == Quality::Ok).map(|r| r.operation_index).collect();
        ok_steps.sort_unstable();
        for (offset, index) in ok_steps.iter().enumerate() {
            require(initial.checked_add(offset) == Some(*index), "OK history skips or repeats an OP")?;
        }
        require(initial.checked_add(ok_steps.len()) == Some(piece.next_operation), "Routing progress differs from confirmed OK history")?;
    }
    Ok(())
}
