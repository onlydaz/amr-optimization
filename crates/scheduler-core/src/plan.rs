//! Shared, read-only plan validation and timing. No scheduler or state owner.
use crate::{domain::*, execution, require, validation::get, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_CNC_STOPS: usize = 3;
pub const MAX_LA_VISITS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingContext { pub accept_ms: Millis }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timeline {
    pub duration_ms: Millis,
    pub completion_ms: BTreeMap<Id, Millis>,
    pub stops: Vec<Endpoint>,
}

/// Count useful physical rounds from actual movement steps, never route templates.
/// LOAD counts LA departures with useful cargo, including a useful initial leg
/// when the first action is already outside LA. UNLOAD counts productive LA visits.
/// Sources remain immutable on historical movements, so completed tasks use this too.
pub fn useful_transport_rounds(direction: Direction, movements: &[Movement], steps: &[TransportStep]) -> Result<usize> {
    let by_id: BTreeMap<_, _> = movements.iter().map(|m| (m.workpiece_id.as_str(), m)).collect();
    let mut onboard: BTreeSet<_> = movements.iter().filter(|m| m.batch_id.is_some() && m.initially_onboard())
        .map(|m| m.workpiece_id.as_str()).collect();
    let mut previous: Option<Endpoint> = None;
    let mut unload_visit_counted = false;
    let mut rounds = 0;
    for step in steps {
        let m = by_id.get(step.workpiece_id.as_str()).ok_or_else(|| Error("Unknown round-count movement".into()))?;
        let endpoint = step_endpoint(m, step.placing)?;
        if previous.as_ref() != Some(&endpoint) {
            if direction == Direction::Load && !onboard.is_empty() &&
                (matches!(previous, Some(Endpoint::LoadingArea(_))) ||
                    previous.is_none() && !matches!(endpoint, Endpoint::LoadingArea(_))) {
                rounds += 1;
            }
            unload_visit_counted = false;
            previous = Some(endpoint.clone());
        }
        if m.batch_id.is_some() {
            if direction == Direction::Unload && step.placing && matches!(endpoint, Endpoint::LoadingArea(_)) && !unload_visit_counted {
                rounds += 1;
                unload_visit_counted = true;
            }
            if step.placing { onboard.remove(m.workpiece_id.as_str()); } else { onboard.insert(m.workpiece_id.as_str()); }
        }
    }
    Ok(rounds)
}

/// Useful delivery count of the departure from the current LA. Leading worker
/// pickups/loose returns are not extra rounds; a later LA visit ends this round.
pub(crate) fn departure_useful(p: &TransportPlan) -> usize {
    let by_id: BTreeMap<_, _> = p.movements.iter().map(|m| (m.workpiece_id.as_str(), m)).collect();
    let mut departed = false; let mut useful = 0;
    for step in &p.steps {
        let m = by_id[step.workpiece_id.as_str()];
        let endpoint = if step.placing { m.destination.endpoint() } else { m.source.endpoint() };
        if matches!(endpoint, Some(Endpoint::LoadingArea(_))) {
            if departed { break; }
        } else { departed = true; }
        if step.placing && m.batch_id.is_some() { useful += 1; }
    }
    useful
}

pub fn rounded(duration: Millis, tick: Millis) -> Result<Millis> {
    require(tick > 0, "Tick must be positive")?;
    let ticks = duration / tick + u64::from(duration % tick != 0);
    ticks.checked_mul(tick).ok_or_else(|| Error("Duration overflow".into()))
}

pub fn add_time(now: Millis, duration: Millis) -> Result<Millis> {
    now.checked_add(duration).ok_or_else(|| Error("Time overflow".into()))
}

pub fn amr_idle(s: &State, id: &str) -> bool {
    s.amrs().get(id).map_or(false, |a| a.online && !a.fault && !a.needs_reconciliation &&
        !a.manually_busy && a.endpoint.is_some() &&
        s.active_transport_for_amr(id).is_none())
}

/// Unassigned inventory and untransported members of a LOAD batch may
/// be moved by the operator. CNC results/active task claims remain untouched.
pub fn manual_piece_available(s: &State, id: &str) -> bool {
    if s.tasks().values().any(|t| t.status.active() && matches!(&t.kind, TaskKind::Transport { movements, .. } if movements.iter().any(|m| m.workpiece_id == id && m.stage != MoveStage::Placed))) { return false; }
    s.batch_for_workpiece(id).map_or(true, |(batch_id, b)| b.phase == BatchPhase::Loading && !s.tasks().values().any(|t| t.owns_batch(batch_id)))
}

pub fn manual_loadable_at(s: &State, amr: &str, id: &str) -> bool {
    let area = match &s.amrs()[amr].endpoint { Some(Endpoint::LoadingArea(id)) => id, _ => return false };
    if !matches!(s.workpieces()[id].location.position(), Some(Position::LoadingSlot { area_id, .. }) if area_id == area) || !manual_piece_available(s, id) { return false; }
    s.config().amrs[amr].allow_mixed_payload || s.workpieces().iter().filter(|(_, w)| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr))
        .all(|(other, _)| payload_signature(s, other) == payload_signature(s, id))
}

/// Actual dispatch source, shared by generation and commit validation.
pub(crate) fn transport_source_allowed(s: &State, amr: &str, direction: Direction, id: &str) -> bool {
    match s.workpieces().get(id).and_then(|w| w.location.position()) {
        Some(Position::AmrSlot { amr_id, .. }) => amr_id == amr,
        Some(Position::LoadingSlot { .. }) => direction == Direction::Load && s.loading_mode() == LoadingMode::Auto,
        Some(Position::CncCavity { .. }) => direction == Direction::Unload,
        _ => false,
    }
}

/// Full-membership sourcing also admits LA stock waiting for the worker.
pub(crate) fn membership_source_allowed(s: &State, amr: Option<&str>, id: &str) -> bool {
    match s.workpieces()[id].location.position() {
        Some(Position::LoadingSlot { .. }) => true,
        Some(Position::AmrSlot { amr_id, .. }) => amr == Some(amr_id.as_str()) && amr_idle(s, amr_id),
        _ => false,
    }
}

pub(crate) fn matches_recipe(s: &State, lot: &str, operation: usize, r: &Recipe) -> bool {
    let model = &s.config().work_orders[&s.config().lots[lot].work_order_id].model_id;
    model == &r.model_id && s.config().models[model].routing.get(operation) == Some(&r.operation_id)
}

/// No speculative state mutation. Both allocation and Execution use these rules.
pub(crate) fn replacement_member(s: &State, amr: &str, change: &MembershipChange) -> Result<BatchMember> {
    let b = get(s.batches(), &change.batch_id, "replacement batch")?;
    require(b.phase == BatchPhase::Loading, "Only a Loading batch accepts replacements")?;
    let old = b.members.iter().find(|m| m.workpiece_id == change.old_workpiece_id)
        .ok_or_else(|| Error("Replacement member is stale".into()))?;
    let original = get(s.workpieces(), &old.workpiece_id, "old member")?;
    require(original.location.position() == Some(&old.return_slot) && original.quality == Quality::Ok &&
        original.next_operation == b.operation_index, "Replace only an equivalent OK member still at its home LA")?;
    require(!s.tasks().values().any(|t| t.status.active() && t.batch_ids().contains(&change.batch_id)), "Replacement batch has an active task")?;
    require(!s.tasks().values().any(|t| matches!(&t.kind, TaskKind::Transport { movements, .. } if movements.iter().any(|m|
        m.batch_id.as_ref() == Some(&change.batch_id) && m.workpiece_id == old.workpiece_id))), "Member has transport history")?;
    require(!s.operation_results().iter().any(|r| r.batch_id == change.batch_id && r.workpiece_id == old.workpiece_id), "Member has cycle history")?;
    let incoming = get(s.workpieces(), &change.new_workpiece_id, "replacement piece")?;
    require(incoming.quality == Quality::Ok && incoming.lot_id == b.lot_id && incoming.next_operation == b.operation_index &&
        matches_recipe(s, &incoming.lot_id, incoming.next_operation, &s.config().recipes[&b.recipe_id]), "Replacement Lot/Model/OP/quality mismatch")?;
    require(matches!(incoming.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr) &&
        s.active_transport_for_amr(amr).is_none() && s.batch_for_workpiece(&change.new_workpiece_id).is_none(), "Replacement is not unclaimed cargo on this AMR")?;
    require(!s.tasks().values().any(|t| t.status.active() && matches!(&t.kind, TaskKind::Transport { movements, .. } if movements.iter().any(|m| m.workpiece_id == change.new_workpiece_id && m.stage != MoveStage::Placed))), "Replacement cargo has an active task")?;
    let home = get(s.cargo_origins(), &change.new_workpiece_id, "replacement cargo origin")?;
    require(home.endpoint() == old.return_slot.endpoint() && matches!(home, Position::LoadingSlot { .. }) &&
        s.return_slot_owner(home) == Some(&change.new_workpiece_id), "Replacement must use its own protected home in the same LA")?;
    Ok(BatchMember { workpiece_id: change.new_workpiece_id.clone(), cavity_id: old.cavity_id.clone(), return_slot: home.clone() })
}

/// Small proposal-local membership overlay; never clones State or historical tasks.
pub(crate) fn replacement_batches(s: &State, amr: &str, changes: &[MembershipChange]) -> Result<Vec<PlannedBatch>> {
    let mut batches: BTreeMap<Id, Batch> = BTreeMap::new();
    let mut old_ids = BTreeSet::new(); let mut new_ids = BTreeSet::new();
    for change in changes {
        require(old_ids.insert(&change.old_workpiece_id) && new_ids.insert(&change.new_workpiece_id), "Duplicate membership replacement")?;
        let member = replacement_member(s, amr, change)?;
        let b = batches.entry(change.batch_id.clone()).or_insert_with(|| s.batches()[&change.batch_id].clone());
        let slot = b.members.iter_mut().find(|m| m.workpiece_id == change.old_workpiece_id)
            .ok_or_else(|| Error("Overlapping membership replacements".into()))?;
        *slot = member;
    }
    Ok(batches.into_iter().map(|(batch_id, batch)| PlannedBatch { batch_id, batch }).collect())
}

pub fn payload_signature(s: &State, id: &str) -> (Id, usize) {
    let w = &s.workpieces()[id];
    let model = &s.config().work_orders[&s.config().lots[&w.lot_id].work_order_id].model_id;
    (model.clone(), w.next_operation)
}

pub fn validate_payload(s: &State, amr: &str) -> Result<()> {
    if s.config().amrs[amr].allow_mixed_payload { return Ok(()); }
    let signatures: BTreeSet<_> = s.workpieces().iter().filter(|(_, w)|
        matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr))
        .map(|(id, _)| payload_signature(s, id)).collect();
    require(signatures.len() <= 1, "AMR disallows mixed Model/OP payload")
}

pub fn step_endpoint(m: &Movement, placing: bool) -> Result<Endpoint> {
    (if placing { &m.destination } else { &m.source }).endpoint()
        .ok_or_else(|| Error("Handling step needs a physical endpoint".into()))
}

pub fn travel_ms(s: &State, amr: &str, from: &Endpoint, to: &Endpoint, loaded: bool) -> Result<Millis> {
    if from == to { return Ok(0); }
    require(s.config().amrs[amr].serves.contains(from) && s.config().amrs[amr].serves.contains(to), "Unserved endpoint")?;
    let duration = if loaded { execution::route_timing(s, amr, from, to)?.travel_ms }
        else { s.config().amrs[amr].empty_travel_ms };
    rounded(duration, s.configuration().simulation.tick_ms)
}

fn batch<'a>(s: &'a State, id: &str, new: &'a [PlannedBatch]) -> Result<&'a Batch> {
    new.iter().find(|b| b.batch_id == id).map(|b| &b.batch)
        .or_else(|| s.batches().get(id)).ok_or_else(|| Error("Unknown movement batch".into()))
}

pub fn validate_movement(s: &State, amr: &str, direction: Direction, m: &Movement, new: &[PlannedBatch]) -> Result<()> {
    get(s.workpieces(), &m.workpiece_id, "movement piece")?;
    crate::validation::valid_position(s.config(), &m.source)?;
    crate::validation::valid_position(s.config(), &m.destination)?;
    require(s.config().amrs[amr].slot_ids.contains(&m.amr_slot_id), "Unknown carrier slot")?;
    if m.initially_onboard() {
        require(m.source == (Position::AmrSlot { amr_id: amr.into(), slot_id: m.amr_slot_id.clone() }), "Cannot borrow another AMR payload")?;
    }
    if let Some(id) = &m.batch_id {
        let b = batch(s, id, new)?;
        let r = &s.config().recipes[&b.recipe_id];
        let member = b.members.iter().find(|p| p.workpiece_id == m.workpiece_id)
            .ok_or_else(|| Error("Movement outside proposed batch membership".into()))?;
        let cnc = Position::CncCavity { cnc_id: r.cnc_id.clone(), cavity_id: member.cavity_id.clone() };
        let (source, destination) = if direction == Direction::Load { (&member.return_slot, &cnc) } else { (&cnc, &member.return_slot) };
        require((m.initially_onboard() || &m.source == source) && &m.destination == destination, "Movement differs from batch positions")?;
        let timing = execution::route_timing(s, amr, &source.endpoint().unwrap(), &destination.endpoint().unwrap())?;
        require(m.pick_ms == timing.pick_ms && m.place_ms == timing.place_ms, "Handling timing differs from configured route")?;
    } else {
        let area = match &m.destination { Position::LoadingSlot { area_id, .. } => area_id, _ => return Err(Error("Cargo return needs a LA slot".into())) };
        require(m.initially_onboard() && m.pick_ms == 0 && m.place_ms == s.config().loading_areas[area].cargo_place_ms, "Invalid cargo return")?;
    }
    Ok(())
}

pub fn validate_step_history(moves: &[Movement], steps: &[TransportStep], cursor: usize) -> Result<()> {
    require(cursor <= steps.len(), "Invalid transport cursor")?;
    let mut stages: BTreeMap<_, _> = moves.iter().map(|m| (m.workpiece_id.clone(), m.initial_stage())).collect();
    for (i, step) in steps.iter().enumerate() {
        let stage = stages.get_mut(&step.workpiece_id).ok_or_else(|| Error("Step references unknown move".into()))?;
        require(*stage == if step.placing { MoveStage::Picked } else { MoveStage::AtSource }, "Invalid step order")?;
        *stage = if step.placing { MoveStage::Placed } else { MoveStage::Picked };
        if i + 1 == cursor {
            for m in moves { require(stages[&m.workpiece_id] == m.stage, "Cursor/stage mismatch")?; }
        }
    }
    require(stages.values().all(|v| *v == MoveStage::Placed), "Plan leaves an unresolved move")?;
    if cursor == 0 { require(moves.iter().all(|m| m.stage == m.initial_stage()), "Initial stage mismatch")?; }
    Ok(())
}

/// Occupancy projection only: never clones State, tasks, events or feedback history.
pub fn timeline(s: &State, p: &TransportPlan, timing: TimingContext) -> Result<Timeline> {
    timeline_cached(s, p, timing, &TimelineContext::new(s))
}

pub(crate) struct TimelineContext {
    occupancy: BTreeMap<Position, Id>,
    timings: BTreeMap<(Id, Endpoint, Endpoint), Millis>,
}
impl TimelineContext {
    pub(crate) fn new(s: &State) -> Self {
        let occupancy = s.workpieces().iter().filter_map(|(id, w)| {
            let position = match &w.location { Location::Known { position } => Some(position),
                Location::Unknown { last_confirmed, .. } => Some(last_confirmed), _ => None };
            position.map(|v| (v.clone(), id.clone()))
        }).collect();
        let timings = s.config().transport_timings.iter().map(|t| ((t.amr_id.clone(), t.source.clone(), t.destination.clone()), t.travel_ms)).collect();
        Self { occupancy, timings }
    }
    fn travel(&self, s: &State, amr: &str, from: &Endpoint, to: &Endpoint, loaded: bool) -> Result<Millis> {
        if from == to { return Ok(0); }
        let config = &s.config().amrs[amr];
        require(config.serves.contains(from) && config.serves.contains(to), "Unserved endpoint")?;
        let duration = if loaded { *self.timings.get(&(amr.into(), from.clone(), to.clone()))
            .ok_or_else(|| Error(format!("Missing directed route {amr}: {from:?} -> {to:?}")))? }
            else { config.empty_travel_ms };
        rounded(duration, s.configuration().simulation.tick_ms)
    }
}

pub(crate) fn timeline_cached(s: &State, p: &TransportPlan, timing: TimingContext, context: &TimelineContext) -> Result<Timeline> {
    timeline_projected(s, p, timing, context, false)
}

/// Preview only: leading worker pickups project occupancy before departure,
/// without adding worker handling time or fictitious transport LA visits.
pub(crate) fn fill_timeline_cached(s: &State, p: &TransportPlan, timing: TimingContext, context: &TimelineContext) -> Result<Timeline> {
    timeline_projected(s, p, timing, context, true)
}

fn timeline_projected(s: &State, p: &TransportPlan, timing: TimingContext, context: &TimelineContext, worker_loading: bool) -> Result<Timeline> {
    require(timing.accept_ms > 0, "ACK duration must be positive")?;
    validate_step_history(&p.movements, &p.steps, 0)?;
    let amr = get(&s.config().amrs, &p.amr_id, "AMR")?;
    let mut occupancy = context.occupancy.clone();
    let mut at = s.amrs()[&p.amr_id].endpoint.clone().ok_or_else(|| Error("Unknown AMR endpoint".into()))?;
    let mut elapsed = rounded(timing.accept_ms, s.configuration().simulation.tick_ms)?;
    let mut completion_ms = BTreeMap::new();
    let mut stops = Vec::new();
    let mut loading_prefix = worker_loading;
    for step in &p.steps {
        loading_prefix &= !step.placing;
        let m = p.movements.iter().find(|m| m.workpiece_id == step.workpiece_id).ok_or_else(|| Error("Unknown step move".into()))?;
        let endpoint = step_endpoint(m, step.placing)?;
        let loaded = occupancy.keys().any(|v| matches!(v, Position::AmrSlot { amr_id, .. } if amr_id == &p.amr_id));
        elapsed = add_time(elapsed, context.travel(s, &p.amr_id, &at, &endpoint, loaded)?)?;
        if !loading_prefix && stops.last() != Some(&endpoint) { stops.push(endpoint.clone()); }
        at = endpoint;
        let carrier = Position::AmrSlot { amr_id: p.amr_id.clone(), slot_id: m.amr_slot_id.clone() };
        let (source, target) = if step.placing { (&carrier, &m.destination) } else { (&m.source, &carrier) };
        require(occupancy.get(source) == Some(&m.workpiece_id) && !occupancy.contains_key(target), "Projected source/target unavailable")?;
        occupancy.remove(source);
        occupancy.insert(target.clone(), m.workpiece_id.clone());
        if !amr.allow_mixed_payload {
            let types: BTreeSet<_> = occupancy.iter().filter(|(v, _)| matches!(v, Position::AmrSlot { amr_id, .. } if amr_id == &p.amr_id)).map(|(_, id)| payload_signature(s, id)).collect();
            require(types.len() <= 1, "Projected mixed payload prohibited")?;
        }
        if !loading_prefix {
            elapsed = add_time(elapsed, rounded(if step.placing { m.place_ms } else { m.pick_ms }, s.configuration().simulation.tick_ms)?)?;
        }
        if step.placing { if let Some(id) = &m.batch_id { completion_ms.insert(id.clone(), elapsed); } }
    }
    if let Some(endpoint) = &p.return_to {
        require(matches!(endpoint, Endpoint::LoadingArea(_)) && amr.serves.contains(endpoint), "Return endpoint must be a served LA")?;
        let loaded = occupancy.keys().any(|position| matches!(position, Position::AmrSlot { amr_id, .. } if amr_id == &p.amr_id));
        elapsed = add_time(elapsed, context.travel(s, &p.amr_id, &at, endpoint, loaded)?)?;
        if stops.last() != Some(endpoint) { stops.push(endpoint.clone()); }
    }
    let cnc_stops: Vec<_> = stops.iter().filter(|s| matches!(s, Endpoint::Cnc(_))).collect();
    require(cnc_stops.len() <= MAX_CNC_STOPS && cnc_stops.iter().collect::<BTreeSet<_>>().len() == cnc_stops.len(), "CNC visit bound exceeded")?;
    require(stops.iter().filter(|s| matches!(s, Endpoint::LoadingArea(_))).count() <= MAX_LA_VISITS, "LA visit bound exceeded")?;
    add_time(s.now_ms(), elapsed)?;
    Ok(Timeline { duration_ms: elapsed, completion_ms, stops })
}

/// Checks independent of visit order and slot assignment for offboard pickups.
pub(crate) fn validate_claims(s: &State, p: &TransportPlan) -> Result<()> {
    validate_claims_cached(s, p, &mut DpCache::default())
}

pub(crate) fn validate_claims_cached(s: &State, p: &TransportPlan, dp: &mut DpCache) -> Result<()> {
    validate_claims_projected(s, p, dp, false)
}

/// Never called by Execution. The only extra sources are leading worker loads
/// from this LA into currently empty slots; all other business checks are shared.
pub(crate) fn validate_fill_claims_cached(s: &State, p: &TransportPlan, dp: &mut DpCache) -> Result<()> {
    require(s.loading_mode() == LoadingMode::Manual && p.direction == Direction::Load, "Worker fill preview only")?;
    let prefix = p.steps.iter().take_while(|step| !step.placing).count();
    let occupied = s.workpieces().values().filter(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == &p.amr_id)).count();
    require(prefix > 0 && prefix <= s.config().amrs[&p.amr_id].slot_ids.len() - occupied &&
        p.steps.iter().skip(prefix).all(|step| step.placing), "Preview must only add cargo to initially empty slots")?;
    for step in p.steps.iter().take(prefix) {
        require(manual_loadable_at(s, &p.amr_id, &step.workpiece_id) && s.workpieces()[&step.workpiece_id].quality == Quality::Ok, "Preview source is not loadable here")?;
    }
    validate_claims_projected(s, p, dp, true)
}

fn validate_claims_projected(s: &State, p: &TransportPlan, dp: &mut DpCache, worker_loading: bool) -> Result<()> {
    require(amr_idle(s, &p.amr_id), "AMR unavailable or reserved")?;
    require(!p.movements.is_empty() || s.loading_mode() == LoadingMode::Manual && !matches!(s.amrs()[&p.amr_id].endpoint, Some(Endpoint::LoadingArea(_))) && p.return_to.as_ref().map_or(false, |end| matches!(end, Endpoint::LoadingArea(_)) && s.amrs()[&p.amr_id].endpoint.as_ref() != Some(end)), "Empty plan without a return journey")?;
    let updated = replacement_batches(s, &p.amr_id, &p.membership_changes)?;
    require(p.membership_changes.is_empty() || p.direction == Direction::Load, "Only LOAD can replace membership")?;
    let mut projected = p.new_batches.clone(); projected.extend(updated.iter().cloned());
    let released: BTreeSet<_> = p.membership_changes.iter().map(|c| &c.old_workpiece_id).collect();
    require(p.new_batches.iter().all(|b| !updated.iter().any(|u| u.batch_id == b.batch_id) &&
        b.batch.members.iter().all(|m| !released.contains(&m.workpiece_id))), "Released membership is available only in the next snapshot")?;
    let mut pieces: BTreeSet<Id> = updated.iter().flat_map(|b| b.batch.members.iter().map(|m| m.workpiece_id.clone())).collect();
    let mut cncs = BTreeSet::new();
    let mut homes = BTreeSet::new();
    let mut new_ids = BTreeSet::new();
    for b in &p.new_batches {
        require(!b.batch_id.is_empty() && !s.batches().contains_key(&b.batch_id) && new_ids.insert(b.batch_id.clone()), "Invalid new batch ID")?;
        let ids: Vec<_> = b.batch.members.iter().map(|m| m.workpiece_id.clone()).collect();
        require(execution::plan_batch(s, &b.batch.recipe_id, &ids)? == b.batch, "New batch differs from confirmed inventory")?;
        require(cncs.insert(s.config().recipes[&b.batch.recipe_id].cnc_id.clone()), "Two new batches target one CNC")?;
        for m in &b.batch.members { require(pieces.insert(m.workpiece_id.clone()) && homes.insert(m.return_slot.clone()), "Overlapping new batch claims")?; }
    }
    // Replacements exchange equal OK quantities within the same Lot/OP/home
    // capability group. New-batch DP sees the same Q; released IDs cannot be
    // allocated again in this plan and incoming IDs are already in `pieces`.
    dp.validate(s, &p.new_batches)?;
    let mut moved = BTreeSet::new();
    for m in &p.movements {
        validate_movement(s, &p.amr_id, p.direction, m, &projected)?;
        require((transport_source_allowed(s, &p.amr_id, p.direction, &m.workpiece_id) ||
            worker_loading && manual_loadable_at(s, &p.amr_id, &m.workpiece_id)) && !released.contains(&m.workpiece_id), "Movement source is not dispatchable")?;
        require(m.placed_at.is_none(), "Proposed movement already has a placement timestamp")?;
        require(moved.insert(&m.workpiece_id) && s.workpieces()[&m.workpiece_id].location.position() == Some(&m.source), "Duplicate move or source changed")?;
        require(!s.tasks().values().any(|t| t.status.active() && matches!(&t.kind, TaskKind::Transport { movements, .. } if movements.iter().any(|v| v.workpiece_id == m.workpiece_id && v.stage != MoveStage::Placed))), "Piece already has a transport claim")?;
        if let Some(id) = &m.batch_id {
            let b = batch(s, id, &projected)?;
            require(p.new_batches.iter().any(|new| &new.batch_id == id) ||
                s.member_released_at(id, &m.workpiece_id).is_none(), "Historical member cannot be transported again by its old batch")?;
            require(p.direction != Direction::Unload || s.unload_returned_at(id, &m.workpiece_id).is_none(),
                "UNLOAD member already returned")?;
            let r = &s.config().recipes[&b.recipe_id];
            let c = &s.cncs()[&r.cnc_id];
            require(c.online && !c.alarm && c.interlock && !c.needs_reconciliation && execution::setup_matches(s, r), "CNC/setup unavailable")?;
            require(!s.tasks().values().any(|t| t.owns_batch(id)), "Batch has an unresolved task")?;
            require(if p.direction == Direction::Load { b.phase == BatchPhase::Loading } else { matches!(b.phase, BatchPhase::Completed | BatchPhase::Unloading) }, "Wrong transport phase")?;
            if p.direction == Direction::Load { let w = &s.workpieces()[&m.workpiece_id]; require(w.quality == Quality::Ok && w.next_operation == b.operation_index, "LOAD member blocked")?; }
        } else {
            require(!pieces.contains(&m.workpiece_id) && s.batch_for_workpiece(&m.workpiece_id).is_none() && s.cargo_origins().get(&m.workpiece_id) == Some(&m.destination), "Cargo return lacks its original reserved home or belongs to a new batch")?;
        }
    }
    require(p.membership_changes.iter().all(|c| p.movements.iter().any(|m| m.batch_id.as_ref() == Some(&c.batch_id) &&
        m.workpiece_id == c.new_workpiece_id) && p.steps.iter().any(|step| step.placing && step.workpiece_id == c.new_workpiece_id)),
        "Replacement must be delivered in this plan")?;
    require(p.new_batches.iter().all(|b| p.movements.iter().any(|m| m.batch_id.as_ref() == Some(&b.batch_id))), "Cannot reserve an unserved new batch")?;
    Ok(())
}

pub fn validate_plan(s: &State, p: &TransportPlan, timing: TimingContext) -> Result<Timeline> {
    validate_claims(s, p)?;
    require(s.loading_mode() != LoadingMode::Manual || p.return_to.is_some(), "Manual plan must return to LA")?;
    timeline(s, p, timing)
}

pub fn minimum_remainder(quantity: usize, sizes: &[usize]) -> usize {
    let mut reachable = vec![false; quantity + 1];
    reachable[0] = true;
    for n in 1..=quantity { reachable[n] = sizes.iter().any(|b| *b > 0 && *b <= n && reachable[n-b]); }
    (0..=quantity).find(|r| reachable[quantity-*r]).unwrap_or(quantity)
}

fn has_route(s: &State, from: &Endpoint, to: &Endpoint) -> bool {
    s.config().transport_timings.iter().any(|t| &t.source == from && &t.destination == to)
}

pub fn batch_quantity_options(state: &State, lot: &str, index: usize) -> Vec<(Vec<Id>, Vec<usize>)> {
    let order = &state.config().work_orders[&state.config().lots[lot].work_order_id];
    let operation = &state.config().models[&order.model_id].routing[index];
    let recipes: Vec<_> = state.config().recipes.iter().filter(|(_, r)| r.model_id == order.model_id && &r.operation_id == operation &&
        (execution::setup_matches(state, r) || execution::program_change_ms(state, r).is_some()) && {
            let c = &state.cncs()[&r.cnc_id]; c.online && !c.alarm && c.interlock && !c.needs_reconciliation
        }).collect();
    let mut groups: BTreeMap<Vec<Id>, Vec<Id>> = BTreeMap::new();
    for (id, piece) in state.workpieces() {
        if piece.lot_id != lot || piece.next_operation > index || !matches!(piece.quality, Quality::Ok | Quality::Pending) ||
            matches!(piece.location, Location::Exited { .. } | Location::Unknown { .. }) { continue; }
        let batch = state.batch_for_workpiece(id).map(|(_, b)| b);
        if batch.map_or(false, |b| b.operation_index >= index) { continue; }
        let source = match batch { Some(b) => b.members.iter().find(|m| m.workpiece_id == *id).and_then(|m| m.return_slot.endpoint()),
            None => state.material_home(id).and_then(Position::endpoint) };
        let source = match source { Some(v @ Endpoint::LoadingArea(_)) => v, _ => continue };
        let capable = recipes.iter().filter(|(_, r)| { let cnc = Endpoint::Cnc(r.cnc_id.clone()); has_route(state, &source, &cnc) && has_route(state, &cnc, &source) })
            .map(|(id, _)| (*id).clone()).collect();
        groups.entry(capable).or_default().push(id.clone());
    }
    groups.into_iter().map(|(recipes, members)| {
        let sizes: BTreeSet<_> = recipes.iter().map(|id| state.config().recipes[id].cavity_ids.len()).collect();
        (members, sizes.into_iter().collect())
    }).collect()
}

/// Snapshot-local tables. A failed subset never forbids evaluating a superset.
#[derive(Default)]
pub(crate) struct DpCache {
    groups: BTreeMap<(Id, usize), Vec<(Vec<Id>, Vec<usize>)>>,
}

impl DpCache {
    pub(crate) fn validate(&mut self, s: &State, batches: &[PlannedBatch]) -> Result<()> {
        let keys: BTreeSet<_> = batches.iter().map(|b| (b.batch.lot_id.clone(), b.batch.operation_index)).collect();
        for key in keys {
            let groups = self.groups.entry(key.clone()).or_insert_with(|| {
                batch_quantity_options(s, &key.0, key.1).into_iter().map(|(members, sizes)| {
                    let mut reachable = vec![false; members.len() + 1];
                    let mut remainder = vec![0; members.len() + 1];
                    reachable[0] = true;
                    let mut last = 0;
                    for n in 1..=members.len() {
                        reachable[n] = sizes.iter().any(|b| *b > 0 && *b <= n && reachable[n-b]);
                        if reachable[n] { last = n; }
                        remainder[n] = n-last;
                    }
                    (members, remainder)
                }).collect()
            });
            let chosen: BTreeSet<_> = batches.iter().filter(|b| b.batch.lot_id == key.0 && b.batch.operation_index == key.1)
                .flat_map(|b| b.batch.members.iter().map(|m| &m.workpiece_id)).collect();
            let mut before = 0;
            let mut after = 0;
            for (members, remainder) in groups {
                let allocated = members.iter().filter(|id| chosen.contains(id)).count();
                before += remainder[members.len()];
                after += remainder[members.len()-allocated];
            }
            require(after <= before, "Whole-plan DP increases unbatchable remainder")?;
        }
        Ok(())
    }
}

pub fn validate_dp(s: &State, batches: &[PlannedBatch]) -> Result<()> {
    DpCache::default().validate(s, batches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn la(id: &str) -> Position { Position::LoadingSlot { area_id: id.into(), slot_id: "slot".into() } }
    fn cnc(id: &str) -> Position { Position::CncCavity { cnc_id: id.into(), cavity_id: "cavity".into() } }
    fn carrier(id: &str) -> Position { Position::AmrSlot { amr_id: "AMR".into(), slot_id: id.into() } }
    fn movement(id: &str, source: Position, destination: Position, batched: bool) -> Movement {
        Movement { batch_id: batched.then(|| "batch".into()), workpiece_id: id.into(), source, destination,
            amr_slot_id: id.into(), stage: MoveStage::Placed, placed_at: Some(100), pick_ms: 1, place_ms: 1 }
    }
    fn steps(entries: &[(&str, bool)]) -> Vec<TransportStep> {
        entries.iter().map(|(id, placing)| TransportStep { workpiece_id: (*id).into(), placing: *placing }).collect()
    }

    #[test]
    fn load_counts_departures_not_cnc_stops_and_repeated_source_la_counts_twice() {
        let moves = [movement("a", la("LA-1"), cnc("CNC-1"), true), movement("b", la("LA-1"), cnc("CNC-3"), true)];
        let one = steps(&[("a", false), ("b", false), ("a", true), ("b", true)]);
        let two = steps(&[("a", false), ("a", true), ("b", false), ("b", true)]);
        assert_eq!(useful_transport_rounds(Direction::Load, &moves, &one).unwrap(), 1);
        assert_eq!(useful_transport_rounds(Direction::Load, &moves, &two).unwrap(), 2);
    }

    #[test]
    fn collecting_from_two_las_counts_both_useful_departures() {
        let moves = [movement("a", la("LA-1"), cnc("CNC-1"), true), movement("b", la("LA-2"), cnc("CNC-1"), true)];
        let route = steps(&[("a", false), ("b", false), ("a", true), ("b", true)]);
        assert_eq!(useful_transport_rounds(Direction::Load, &moves, &route).unwrap(), 2);
    }

    #[test]
    fn manual_onboard_load_has_one_round_even_if_loose_cargo_is_returned_first() {
        let moves = [movement("a", carrier("a"), cnc("CNC-1"), true), movement("r", carrier("r"), la("LA-1"), false)];
        assert_eq!(useful_transport_rounds(Direction::Load, &moves, &steps(&[("r", true), ("a", true)])).unwrap(), 1);
        assert_eq!(useful_transport_rounds(Direction::Load, &moves[..1], &steps(&[("a", true)])).unwrap(), 1);
        assert_eq!(useful_transport_rounds(Direction::Load, &moves[1..], &steps(&[("r", true)])).unwrap(), 0);
        assert_eq!(useful_transport_rounds(Direction::Load, &[], &[]).unwrap(), 0);
    }

    #[test]
    fn useful_initial_leg_outside_la_and_later_refill_are_two_rounds() {
        let moves = [movement("a", carrier("a"), cnc("CNC-1"), true), movement("b", la("LA-1"), cnc("CNC-3"), true)];
        assert_eq!(useful_transport_rounds(Direction::Load, &moves, &steps(&[("a", true), ("b", false), ("b", true)])).unwrap(), 2);
    }

    #[test]
    fn unload_counts_productive_la_visits_not_pickups_or_loose_returns() {
        let mut moves = vec![movement("r", carrier("r"), la("LA-1"), false),
            movement("a", cnc("CNC-1"), la("LA-1"), true), movement("b", cnc("CNC-3"), la("LA-1"), true)];
        let route = steps(&[("r", true), ("a", false), ("b", false), ("a", true), ("b", true)]);
        assert_eq!(useful_transport_rounds(Direction::Unload, &moves, &route).unwrap(), 1);
        moves[2].destination = la("LA-2");
        assert_eq!(useful_transport_rounds(Direction::Unload, &moves, &route).unwrap(), 2);
        let onboard = [movement("a", carrier("a"), la("LA-1"), true)];
        assert_eq!(useful_transport_rounds(Direction::Unload, &onboard, &steps(&[("a", true)])).unwrap(), 1);
    }
}
