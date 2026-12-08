//! One deterministic, read-only plan scheduler. Execution owns all mutations.
use crate::{aging::{self, DemandObservation, SchedulerMemory}, decision::*, domain::*, execution, plan::{self, TimingContext, Timeline}, require, Error, Result};
use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, collections::{BTreeMap, BTreeSet}};

const TRACE_PLANS: usize = 32;
/// Initial search width, not a measured optimal value.
pub const TOP_K: usize = 12;
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProposalKey { pub plan_id: Id }
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProposalAction { Transport { plan: TransportPlan }, ChangeProgram { recipe_id: Id, workpiece_ids: Vec<Id> } }
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal { pub run_id: Id, pub source_revision: u64, pub key: ProposalKey, pub action: ProposalAction, pub served: Vec<DemandKey>, pub eligible: Vec<DemandKey> }
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartCycleProposal { pub run_id: Id, pub source_revision: u64, pub batch_id: Id }
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulingPass { pub run_id: Id, pub started_revision: u64, pub at_ms: Millis, pub excluded: BTreeMap<ProposalKey, String>, pub excluded_starts: BTreeMap<Id, String> }
impl SchedulingPass {
    pub fn new(s: &State) -> Self { Self { run_id: s.run_id().into(), started_revision: s.revision(), at_ms: s.now_ms(), excluded: BTreeMap::new(), excluded_starts: BTreeMap::new() } }
    pub fn exclude(&self, p: &Proposal, reason: &str) -> Result<Self> {
        require(!reason.is_empty() && !self.excluded.contains_key(&p.key), "Repeated proposal rejection")?;
        let mut next = self.clone(); next.excluded.insert(p.key.clone(), reason.into()); Ok(next)
    }
    pub fn exclude_start(&self, p: &StartCycleProposal, reason: &str) -> Result<Self> {
        require(!reason.is_empty() && !self.excluded_starts.contains_key(&p.batch_id), "Repeated local start rejection")?;
        let mut next = self.clone(); next.excluded_starts.insert(p.batch_id.clone(), reason.into()); Ok(next)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Evaluation { pub proposal: Option<Proposal>, pub start_cycles: Vec<StartCycleProposal>, pub memory: SchedulerMemory, pub trace: DecisionTrace }
fn reason(code: ReasonCode, detail: impl Into<String>) -> Explanation { Explanation { code, subject_id: None, detail: detail.into() } }
fn material_key(b: &Batch) -> DemandKey { DemandKey::Material { lot_id: b.lot_id.clone(), operation_index: b.operation_index } }
fn batch_key(id: &str, direction: Direction) -> DemandKey { DemandKey::BatchTransport { batch_id: id.into(), direction } }
fn plan_id(p: &TransportPlan) -> Result<Id> {
    // Source/home/timing are fixed by this snapshot; avoid copying the entire
    // serialized plan into every trace key. Preserve quantities, members and slots.
    let batches: Vec<_> = p.new_batches.iter().map(|b| &b.batch_id).collect();
    let moves: Vec<_> = p.movements.iter().map(|m| (&m.batch_id, &m.workpiece_id, &m.amr_slot_id)).collect();
    serde_json::to_string(&(&p.amr_id, p.direction, batches, &p.membership_changes, moves, &p.steps, &p.return_to)).map_err(|e| Error(e.to_string()))
}
fn temporary_batch(s: &State, recipe: &str, members: &[Id]) -> Id {
    let mut id = format!("proposal:{}", serde_json::to_string(&(recipe, members)).unwrap_or_default());
    while s.batches().contains_key(&id) { id.push('_'); } id
}
pub fn share(s: &State, recipe: &Recipe) -> f64 {
    let mut capacity: BTreeMap<&Id, f64> = BTreeMap::new();
    for r in s.config().recipes.values().filter(|r| r.model_id == recipe.model_id && r.operation_id == recipe.operation_id) {
        let rate = r.cavity_ids.len() as f64 / r.cycle_ms as f64;
        capacity.entry(&r.cnc_id).and_modify(|v| *v = v.max(rate)).or_insert(rate);
    }
    (recipe.cavity_ids.len() as f64 / recipe.cycle_ms as f64) / capacity.values().sum::<f64>()
}
fn local_program_duration(s: &State, r: &Recipe, timing: TimingContext) -> Option<Millis> {
    let tick = s.configuration().simulation.tick_ms;
    let duration = plan::add_time(plan::rounded(timing.accept_ms, tick).ok()?, plan::rounded(execution::program_change_ms(s,r)?, tick).ok()?).ok()?;
    plan::add_time(s.now_ms(), duration).ok()?;
    Some(duration)
}

/// Indexes belong to a single immutable decision snapshot, never to the owner.
struct Inventory {
    ready: BTreeMap<Id, Millis>,
    owned: BTreeSet<Id>,
    homes: BTreeMap<Id, Position>,
    active_cncs: BTreeSet<Id>,
    idle: BTreeSet<Id>,
    fill_sources: BTreeMap<Id, BTreeSet<Id>>,
    routes: BTreeSet<(Endpoint, Endpoint)>,
    materials: BTreeMap<(Id, usize), Vec<Id>>,
    shares: BTreeMap<Id, f64>,
    timeline: plan::TimelineContext,
    /// Future matching pools include busy healthy CNCs, never unadmitted stock.
    future_loads: BTreeMap<Id, Vec<(Id, Vec<Id>)>>,
}
impl Inventory {
    fn new(s: &State) -> Self {
        let owned: BTreeSet<_> = s.batches().iter().filter(|(_, b)| b.phase.active())
            .flat_map(|(id, b)| b.members.iter().filter(move |m| s.owns_member(id, m)).map(|m| m.workpiece_id.clone())).collect();
        let mut homes: BTreeMap<_, _> = s.workpieces().iter().filter_map(|(id, w)|
            w.location.position().filter(|p| matches!(p, Position::LoadingSlot { .. })).map(|p| (id.clone(), p.clone()))).collect();
        homes.extend(s.cargo_origins().iter().map(|(id, p)| (id.clone(), p.clone())));
        let mut active_cncs = BTreeSet::new();
        for (id, b) in s.batches().iter().filter(|(_, b)| b.phase.active()) {
            active_cncs.insert(s.config().recipes[&b.recipe_id].cnc_id.clone());
            homes.extend(b.members.iter().filter(|m| s.owns_member(id, m)).map(|m| (m.workpiece_id.clone(), m.return_slot.clone())));
        }
        let idle = s.amrs().keys().filter(|id| plan::amr_idle(s, id)).cloned().collect();
        let fill_sources = s.amrs().keys().filter_map(|amr| {
            if s.loading_mode() != LoadingMode::Manual || !plan::amr_idle(s, amr) ||
                !matches!(s.amrs()[amr].endpoint, Some(Endpoint::LoadingArea(_))) { return None; }
            let occupied = s.workpieces().values().filter(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).count();
            if occupied >= s.config().amrs[amr].slot_ids.len() { return None; }
            let ids: BTreeSet<_> = s.workpieces().keys().filter(|id| s.workpieces()[*id].quality == Quality::Ok &&
                plan::manual_loadable_at(s, amr, id)).cloned().collect();
            (!ids.is_empty()).then(|| (amr.clone(), ids))
        }).collect();
        let routes = s.config().transport_timings.iter().map(|t| (t.source.clone(), t.destination.clone())).collect();
        let mut ready: BTreeMap<_, _> = s.admissions().iter().map(|(id, a)| (id.clone(), a.admitted_at)).collect();
        for r in s.operation_results().iter().filter(|r| r.quality == Quality::Ok) {
            if let Some(at) = r.confirmed_at { ready.entry(r.workpiece_id.clone()).and_modify(|v| *v = (*v).max(at)); }
        }
        for t in s.tasks().values() {
            if let TaskKind::Transport { direction: Direction::Unload, movements, .. } = &t.kind {
                for m in movements {
                    if let Some(at) = m.batch_id.as_ref().and_then(|id| s.member_released_at(id, &m.workpiece_id)) {
                        ready.entry(m.workpiece_id.clone()).and_modify(|v| *v = (*v).max(at));
                    }
                }
            }
        }
        let mut materials: BTreeMap<_, Vec<Id>> = BTreeMap::new();
        for (id, w) in s.workpieces() {
            if !owned.contains(id) && w.quality == Quality::Ok && matches!(w.location.position(), Some(Position::LoadingSlot { .. } | Position::AmrSlot { .. })) {
                materials.entry((w.lot_id.clone(), w.next_operation)).or_default().push(id.clone());
            }
        }
        for ids in materials.values_mut() { ids.sort_by_key(|id| (ready[id], id.clone())); }
        let shares = s.config().recipes.iter().map(|(id, r)| (id.clone(), share(s, r))).collect();
        let mut index = Self { ready, owned, homes, active_cncs, idle, fill_sources, routes, materials, shares,
            timeline: plan::TimelineContext::new(s), future_loads: BTreeMap::new() };
        // Snapshot-local only. No claims or speculative State mutation.
        for (amr, config) in &s.config().amrs {
            if !s.cargo_origins().keys().any(|id|
                matches!(s.workpieces()[id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)) { continue; }
            let mut options = Vec::new();
            for (recipe_id, r) in &s.config().recipes {
                let cnc = &s.cncs()[&r.cnc_id];
                let endpoint = Endpoint::Cnc(r.cnc_id.clone());
                if !config.serves.contains(&endpoint) || !cnc.online || cnc.alarm || !cnc.interlock || cnc.needs_reconciliation ||
                    !(execution::setup_matches(s, r) || execution::program_change_ms(s, r).is_some()) { continue; }
                for ((lot, op), ids) in &index.materials {
                    if !plan::matches_recipe(s, lot, *op, r) { continue; }
                    let pool: Vec<_> = ids.iter().filter(|id| {
                        let source = s.workpieces()[*id].location.position().unwrap();
                        let own = matches!(source, Position::LoadingSlot { .. }) ||
                            matches!(source, Position::AmrSlot { amr_id, .. } if amr_id == amr);
                        own && index.homes.get(*id).and_then(Position::endpoint).map_or(false, |home|
                            config.serves.contains(&home) && s.config().transport_timings.iter().any(|t|
                                &t.amr_id == amr && t.source == home && t.destination == endpoint) &&
                            s.config().transport_timings.iter().any(|t| &t.amr_id == amr && t.source == endpoint && t.destination == home))
                    }).cloned().collect();
                    if pool.len() >= r.cavity_ids.len() { options.push((recipe_id.clone(), pool)); }
                }
            }
            index.future_loads.insert(amr.clone(), options);
        }
        index
    }
}

#[derive(Clone, Copy)]
enum CargoPolicy { Conditional, ReturnAll }

fn retainable_after_replacements(s: &State, amr: &str, reserved: &BTreeSet<Id>, index: &Inventory, changes: &[MembershipChange]) -> BTreeSet<Id> {
    let loose: BTreeSet<_> = s.cargo_origins().keys().filter(|id| !reserved.contains(*id) &&
        matches!(s.workpieces()[*id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).cloned().collect();
    if loose.is_empty() { return loose; }
    let mut keep = BTreeSet::new();
    if let Some(options) = index.future_loads.get(amr) {
        for (recipe, pool) in options {
            let released = changes.iter().filter(|c| pool.contains(&c.new_workpiece_id)).count();
            if pool.iter().filter(|id| !reserved.contains(*id)).count() + released >= s.config().recipes[recipe].cavity_ids.len() {
                keep.extend(pool.iter().filter(|id| loose.contains(*id)).cloned());
            }
        }
    }
    keep
}

#[derive(Clone)]
struct Job {
    id: Id, batch: Batch, fresh: bool, direction: Direction,
    available: Vec<Id>, pool: Vec<Id>, changes: Vec<MembershipChange>,
}
impl Job {
    fn demand(&self) -> DemandKey { if self.fresh { material_key(&self.batch) } else { batch_key(&self.id, self.direction) } }
    fn cnc<'a>(&self, s: &'a State) -> &'a Id { &s.config().recipes[&self.batch.recipe_id].cnc_id }
}

fn new_jobs(s: &State, amr: Option<&str>, allow_setup: bool, index: &Inventory) -> Vec<Job> {
    if s.loading_mode() == LoadingMode::Manual && amr.is_none() { return Vec::new(); }
    let mut jobs = Vec::new();
    for (recipe_id, r) in &s.config().recipes {
        let c = &s.cncs()[&r.cnc_id];
        if !c.online || c.alarm || !c.interlock || c.needs_reconciliation || c.production != ProductionState::Ready ||
            index.active_cncs.contains(&r.cnc_id) ||
            !(execution::setup_matches(s, r) || allow_setup && execution::program_change_ms(s, r).is_some()) { continue; }
        for ((lot, op), ids) in &index.materials {
            if !plan::matches_recipe(s, lot, *op, r) { continue; }
            let mut pool: Vec<_> = ids.iter().filter(|id| {
                let allowed = plan::membership_source_allowed(s, amr, id);
                let home = index.homes.get(*id).and_then(Position::endpoint);
                allowed && home.map_or(false, |home| {
                    let cnc = Endpoint::Cnc(r.cnc_id.clone());
                    index.routes.contains(&(home.clone(), cnc.clone())) && index.routes.contains(&(cnc, home))
                })
            }).cloned().collect();
            pool.sort_by_key(|id| (!matches!(s.workpieces()[id].location.position(), Some(Position::AmrSlot { .. })), index.ready[id], id.clone()));
            if pool.len() < r.cavity_ids.len() { continue; }
            let members: Vec<_> = pool.iter().take(r.cavity_ids.len()).cloned().collect();
            if let Ok(batch) = execution::plan_batch_with_setup(s, recipe_id, &members, allow_setup) {
                let available: Vec<_> = members.iter().filter(|id| amr.map_or(s.loading_mode() == LoadingMode::Auto,
                    |amr| plan::transport_source_allowed(s, amr, Direction::Load, id))).cloned().collect();
                let can_fill = amr.and_then(|id| index.fill_sources.get(id)).map_or(false, |ids| pool.iter().any(|id| ids.contains(id)));
                if !available.is_empty() || can_fill { jobs.push(Job { id: temporary_batch(s, recipe_id, &members), batch, fresh: true, direction: Direction::Load, available, pool, changes: Vec::new() }); }
            }
        }
    }
    jobs
}

fn existing_jobs(s: &State, amr: &str, index: &Inventory) -> Vec<Job> {
    let mut jobs = Vec::new();
    for (id, b) in s.batches().iter().filter(|(_, b)| b.phase.active()) {
        let direction = match b.phase { BatchPhase::Loading => Direction::Load, BatchPhase::Completed | BatchPhase::Unloading => Direction::Unload, _ => continue };
        let r = &s.config().recipes[&b.recipe_id]; let c = &s.cncs()[&r.cnc_id];
        if !c.online || c.alarm || !c.interlock || c.needs_reconciliation || !execution::setup_matches(s, r) || s.tasks().values().any(|t| t.owns_batch(id)) { continue; }
        let available = available_members(s, amr, id, b, direction);
        let job = Job { id: id.clone(), batch: b.clone(), fresh: false, direction, pool: Vec::new(), available, changes: Vec::new() };
        let job = allocate_continuation(s, amr, &job, &BTreeSet::new(), index);
        let can_fill = direction == Direction::Load && index.fill_sources.get(amr).map_or(false, |ids| job.batch.members.iter().any(|m| ids.contains(&m.workpiece_id)));
        if !job.available.is_empty() || can_fill { jobs.push(job); }
    }
    jobs
}

fn available_members(s: &State, amr: &str, batch_id: &str, b: &Batch, direction: Direction) -> Vec<Id> {
    let r = &s.config().recipes[&b.recipe_id];
    b.members.iter().filter(|m| {
        if direction == Direction::Unload && s.unload_returned_at(batch_id, &m.workpiece_id).is_some() { return false; }
        let w = &s.workpieces()[&m.workpiece_id];
        let cavity = Position::CncCavity { cnc_id: r.cnc_id.clone(), cavity_id: m.cavity_id.clone() };
        let target = if direction == Direction::Load { &cavity } else { &m.return_slot };
        w.location.position() != Some(target) &&
            (direction != Direction::Load || w.quality == Quality::Ok && w.next_operation == b.operation_index) &&
            plan::transport_source_allowed(s, amr, direction, &m.workpiece_id)
    }).map(|m| m.workpiece_id.clone()).collect()
}

fn allocate(s: &State, amr: &str, job: &Job, reserved: &BTreeSet<Id>, stops: &[Endpoint], index: &Inventory) -> Option<Job> {
    if !job.fresh { return Some(allocate_continuation(s, amr, job, reserved, index)); }
    let mut pool: Vec<_> = job.pool.iter().filter(|id| !reserved.contains(*id)).cloned().collect();
    pool.sort_by_key(|id| {
        let source = s.workpieces()[id].location.position().unwrap();
        let order = source.endpoint().and_then(|e| stops.iter().position(|v| v == &e)).unwrap_or(usize::MAX);
        (!matches!(source, Position::AmrSlot { .. }), order, index.ready[id], id.clone())
    });
    let count = job.batch.members.len();
    if pool.len() < count { return None; }
    let members: Vec<_> = pool.into_iter().take(count).collect();
    let batch = execution::plan_batch(s, &job.batch.recipe_id, &members).ok()?;
    let available = members.into_iter().filter(|id| plan::transport_source_allowed(s, amr, Direction::Load, id)).collect();
    Some(Job { id: temporary_batch(s, &job.batch.recipe_id, &batch.members.iter().map(|m| m.workpiece_id.clone()).collect::<Vec<_>>()), batch, available, ..job.clone() })
}

/// One canonical continuation allocation for both loading modes. Never swaps
/// existing onboard members or historical members; replacements are delivered now.
fn allocate_continuation(s: &State, amr: &str, job: &Job, reserved: &BTreeSet<Id>, index: &Inventory) -> Job {
    if job.direction != Direction::Load { return job.clone(); }
    let mut next = job.clone();
    next.batch = s.batches()[&job.id].clone();
    next.changes.clear();
    let mut used = reserved.clone();
    let pool: Vec<_> = index.materials.get(&(next.batch.lot_id.clone(), next.batch.operation_index)).into_iter().flatten()
        .filter(|id| matches!(s.workpieces()[*id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).collect();
    for member in &mut next.batch.members {
        for &id in &pool {
            if used.contains(id) { continue; }
            let change = MembershipChange { batch_id: job.id.clone(), old_workpiece_id: member.workpiece_id.clone(), new_workpiece_id: id.clone() };
            if let Ok(replacement) = plan::replacement_member(s, amr, &change) {
                *member = replacement;
                used.insert(id.clone()); next.changes.push(change);
                break;
            }
        }
    }
    next.available = available_members(s, amr, &job.id, &next.batch, Direction::Load);
    next
}

#[derive(Default)]
struct SearchStats {
    descriptors: u64, shortlist: u64, combinations: u64, routes: u64,
    omitted: u64, limited: bool, rejected: BTreeMap<String, u64>,
    fill_attempts: u64, fills: BTreeMap<Id, BTreeMap<usize, f64>>,
}
impl SearchStats {
    fn reject(&mut self, error: impl ToString) { *self.rejected.entry(error.to_string()).or_default() += 1; }
}

/// Enumerate only stop orders: at most 3 distinct CNCs and 2 LA visits.
fn stop_orders(cncs: &[Endpoint], areas: &[Endpoint], manual: bool, visit: &mut dyn FnMut(&[Endpoint])) {
    fn walk(cncs: &[Endpoint], areas: &[Endpoint], manual: bool, stops: &mut Vec<Endpoint>, used: &mut BTreeSet<Endpoint>, la: usize, visit: &mut dyn FnMut(&[Endpoint])) {
        if used.len() == cncs.len() && !stops.is_empty() && (!manual || matches!(stops.last(), Some(Endpoint::LoadingArea(_)))) { visit(stops); }
        if stops.len() == cncs.len() + plan::MAX_LA_VISITS { return; }
        for cnc in cncs {
            if used.insert(cnc.clone()) {
                stops.push(cnc.clone()); walk(cncs, areas, manual, stops, used, la, visit); stops.pop(); used.remove(cnc);
            }
        }
        if la < plan::MAX_LA_VISITS {
            for area in areas {
                if stops.last() == Some(area) { continue; }
                stops.push(area.clone()); walk(cncs, areas, manual, stops, used, la+1, visit); stops.pop();
            }
        }
    }
    walk(cncs, areas, manual, &mut Vec::new(), &mut BTreeSet::new(), 0, visit);
}

/// One maximal, canonical allocation for this visit order; no quantity DFS.
fn construct(s: &State, amr: &str, selected: &[Job], stops: &[Endpoint], index: &Inventory, policy: CargoPolicy, fill: bool) -> Result<TransportPlan> {
    let mut jobs = Vec::new();
    let mut reserved = BTreeSet::new();
    // Allocate scarce full memberships first, independently of delivery order.
    // Continuations keep delivered/history members and bind replacements before new batches.
    let mut allocation: Vec<_> = selected.iter().collect();
    let priority = |job: &Job| {
        let slack = if job.fresh { job.pool.len().saturating_sub(job.batch.members.len()) } else { 0 };
        let pool = if job.fresh { &job.pool } else { &job.available };
        let onboard = pool.iter().filter(|id|
            matches!(s.workpieces()[*id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).count().min(job.batch.members.len());
        let stop = stops.iter().position(|e| e == &Endpoint::Cnc(job.cnc(s).clone())).unwrap_or(usize::MAX);
        (slack, std::cmp::Reverse(onboard), stop, job.id.clone())
    };
    allocation.sort_by_cached_key(|job| priority(job));
    for job in allocation {
        let mut next = allocate(s, amr, job, &reserved, stops, index).ok_or_else(|| Error("Insufficient disjoint full-batch material".into()))?;
        if fill {
            let sources = &index.fill_sources[amr];
            next.available = next.batch.members.iter().filter(|m| sources.contains(&m.workpiece_id) ||
                plan::transport_source_allowed(s, amr, Direction::Load, &m.workpiece_id)).map(|m| m.workpiece_id.clone()).collect();
        }
        for member in &next.batch.members {
            if next.fresh || s.owns_member(&next.id, member) {
                require(reserved.insert(member.workpiece_id.clone()), "Overlapping batch members")?;
            }
        }
        jobs.push(next);
    }
    // Cleanup is independent of the Manual LOAD departure gate.
    let direction = jobs.first().map_or(Direction::Unload, |j| j.direction);
    let changes: Vec<_> = jobs.iter().flat_map(|j| j.changes.iter().cloned()).collect();
    let retainable = retainable_after_replacements(s, amr, &reserved, index, &changes);
    let mut moves = Vec::new();
    for job in &jobs { moves.extend(movements(s, amr, job, &job.available)?); }
    for (id, home) in s.cargo_origins() {
        if !reserved.contains(id) && !index.owned.contains(id) &&
            matches!(s.workpieces()[id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr) &&
            home.endpoint().map_or(false, |e| stops.contains(&e)) { moves.push(return_move(s, id)); }
    }
    let mut stages: Vec<_> = moves.iter().map(Movement::initial_stage).collect();
    let mut occupied: BTreeMap<Id, Id> = s.workpieces().iter().filter_map(|(id, w)| match w.location.position() {
        Some(Position::AmrSlot { amr_id, slot_id }) if amr_id == amr => Some((slot_id.clone(), id.clone())), _ => None,
    }).collect();
    let config = &s.config().amrs[amr];
    let mut steps = Vec::new();
    if fill {
        // Readiness projection only. Add worker-loadable batch members to the
        // slots empty NOW, before any return or travel. Execution never sees it.
        let sources = &index.fill_sources[amr];
        let mut pickup: Vec<_> = moves.iter().enumerate().filter(|(_, m)| m.batch_id.is_some() && sources.contains(&m.workpiece_id)).map(|(i, _)| i).collect();
        pickup.sort_by_key(|i| (stops.iter().position(|e| Some(e) == moves[*i].destination.endpoint().as_ref()).unwrap_or(usize::MAX),
            index.ready[&moves[*i].workpiece_id], moves[*i].workpiece_id.clone()));
        for i in pickup {
            if !config.allow_mixed_payload && occupied.values().any(|id| plan::payload_signature(s, id) != plan::payload_signature(s, &moves[i].workpiece_id)) { continue; }
            let slot = match config.slot_ids.iter().find(|slot| !occupied.contains_key(*slot)) { Some(slot) => slot.clone(), None => break };
            occupied.insert(slot.clone(), moves[i].workpiece_id.clone()); moves[i].amr_slot_id = slot;
            stages[i] = MoveStage::Picked;
            steps.push(TransportStep { workpiece_id: moves[i].workpiece_id.clone(), placing: false });
        }
        require(!steps.is_empty(), "No useful worker top-up")?;
    }
    for (stop_index, endpoint) in stops.iter().enumerate() {
        // Batch placements and unusable loose cargo are never deferred.
        for (i, m) in moves.iter().enumerate() {
            if stages[i] == MoveStage::Picked && m.destination.endpoint().as_ref() == Some(endpoint) &&
                (m.batch_id.is_some() || matches!(policy, CargoPolicy::ReturnAll) || !retainable.contains(&m.workpiece_id)) {
                occupied.remove(&m.amr_slot_id); stages[i] = MoveStage::Placed;
                steps.push(TransportStep { workpiece_id: m.workpiece_id.clone(), placing: true });
            }
        }
        if matches!(policy, CargoPolicy::Conditional) && matches!(endpoint, Endpoint::LoadingArea(_)) && !jobs.is_empty() {
            let remaining = &stops[stop_index+1..];
            let segment = remaining.iter().position(|e| matches!(e, Endpoint::LoadingArea(_))).unwrap_or(remaining.len());
            let upcoming: Vec<_> = moves.iter().enumerate().filter(|(i, m)| stages[*i] == MoveStage::AtSource && m.batch_id.is_some() &&
                if direction == Direction::Unload {
                    m.source.endpoint().map_or(false, |e| remaining[..segment].contains(&e)) &&
                        m.destination.endpoint().map_or(false, |e| remaining.contains(&e))
                } else {
                    plan::transport_source_allowed(s, amr, direction, &m.workpiece_id) && m.source.endpoint().as_ref() == Some(endpoint) &&
                        m.destination.endpoint().and_then(|e| remaining.iter().position(|v| v == &e))
                            .map_or(false, |target| !remaining[..target].contains(endpoint))
                }).map(|(_, m)| m).collect();
            let wanted = upcoming.len().min(config.slot_ids.len());
            // One canonical release order, never subsets/per-ID retention branches.
            for (i, m) in moves.iter().enumerate() {
                if m.batch_id.is_none() && stages[i] == MoveStage::Picked && m.destination.endpoint().as_ref() == Some(endpoint) {
                    let incompatible = !config.allow_mixed_payload && upcoming.iter().any(|next|
                        plan::payload_signature(s, &next.workpiece_id) != plan::payload_signature(s, &m.workpiece_id));
                    if incompatible || config.slot_ids.len() - occupied.len() < wanted {
                        occupied.remove(&m.amr_slot_id); stages[i] = MoveStage::Placed;
                        steps.push(TransportStep { workpiece_id: m.workpiece_id.clone(), placing: true });
                    }
                }
            }
        }
        let mut pickup: Vec<_> = moves.iter().enumerate().filter(|(i, m)| stages[*i] == MoveStage::AtSource && m.source.endpoint().as_ref() == Some(endpoint)).map(|(i, _)| i).collect();
        pickup.sort_by_key(|i| {
            let target = moves[*i].destination.endpoint().unwrap();
            (stops[stop_index+1..].iter().position(|e| e == &target).unwrap_or(usize::MAX), index.ready[&moves[*i].workpiece_id], moves[*i].workpiece_id.clone())
        });
        for i in pickup {
            if !plan::transport_source_allowed(s, amr, direction, &moves[i].workpiece_id) { continue; }
            let destination = moves[i].destination.endpoint().unwrap();
            let remaining = &stops[stop_index+1..];
            let target = match remaining.iter().position(|e| e == &destination) { Some(i) => i, None => continue };
            // Defer a pickup available at this same LA before the delivery.
            // Different-source LA visits can still collect one batch in stages.
            if matches!(endpoint, Endpoint::LoadingArea(_)) && remaining[..target].contains(endpoint) { continue; }
            let id = &moves[i].workpiece_id;
            if !config.allow_mixed_payload && occupied.values().any(|other| plan::payload_signature(s, other) != plan::payload_signature(s, id)) { continue; }
            let slot = match config.slot_ids.iter().find(|slot| !occupied.contains_key(*slot)) { Some(v) => v.clone(), None => break };
            occupied.insert(slot.clone(), id.clone()); moves[i].amr_slot_id = slot;
            stages[i] = MoveStage::Picked;
            steps.push(TransportStep { workpiece_id: moves[i].workpiece_id.clone(), placing: false });
        }
    }
    require(moves.iter().zip(&stages).all(|(m, stage)| *stage != MoveStage::Picked || m.initially_onboard()), "Route leaves picked material without a destination")?;
    let movements: Vec<_> = moves.into_iter().zip(stages).filter_map(|(m, stage)| (stage == MoveStage::Placed).then_some(m)).collect();
    if !jobs.is_empty() {
        require(s.cargo_origins().keys().filter(|id| !reserved.contains(*id) &&
            matches!(s.workpieces()[*id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr))
            .all(|id| retainable.contains(id) || movements.iter().any(|m| &m.workpiece_id == id)),
            "Unusable loose cargo needs a home return before production")?;
    }
    require(jobs.iter().all(|j| movements.iter().any(|m| m.batch_id.as_ref() == Some(&j.id))), "Route cannot serve every selected CNC with current capacity/payload")?;
    let return_to = if s.loading_mode() == LoadingMode::Manual { stops.last().cloned() } else { None };
    let plan = TransportPlan { amr_id: amr.into(), direction, membership_changes: changes, new_batches: jobs.into_iter().filter(|j| j.fresh).map(|j| PlannedBatch { batch_id: j.id, batch: j.batch }).collect(), movements, steps, return_to };
    Ok(plan)
}

fn visit_jobs(s: &State, amr: &str, jobs: &[Job], timing: TimingContext, index: &Inventory, dp: &mut plan::DpCache, stats: &mut SearchStats, visit: &mut dyn FnMut(TransportPlan, Timeline)) {
    stats.combinations += 1;
    let cncs: Vec<_> = jobs.iter().map(|j| Endpoint::Cnc(j.cnc(s).clone())).collect();
    let mut areas = BTreeSet::new();
    for j in jobs {
        for id in j.available.iter().chain(j.pool.iter()) {
            if let Some(home) = index.homes.get(id).and_then(Position::endpoint) { areas.insert(home); }
        }
    }
    for (id, home) in s.cargo_origins() {
        if matches!(s.workpieces()[id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr) {
            if let Some(home) = home.endpoint() { areas.insert(home); }
        }
    }
    if s.loading_mode() == LoadingMode::Manual { areas.extend(s.config().amrs[amr].serves.iter().filter(|e| matches!(e, Endpoint::LoadingArea(_))).cloned()); }
    let areas: Vec<_> = areas.into_iter().filter(|e| s.config().amrs[amr].serves.contains(e)).collect();
    // Duplicate physical plans from empty/no-op stops are discarded per combination.
    let mut seen = BTreeSet::new();
    let has_loose = s.cargo_origins().keys().any(|id|
        matches!(s.workpieces()[id].location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr));
    stop_orders(&cncs, &areas, s.loading_mode() == LoadingMode::Manual, &mut |stops| {
        // Cleanup must not reposition an operator's waiting carrier to another LA.
        if jobs.is_empty() && s.loading_mode() == LoadingMode::Manual {
            if let Some(current @ Endpoint::LoadingArea(_)) = s.amrs()[amr].endpoint.as_ref() {
                if stops.last() != Some(current) { return; }
            }
        }
        stats.routes += 1;
        let policies: &[CargoPolicy] = if has_loose && !jobs.is_empty() {
            &[CargoPolicy::Conditional, CargoPolicy::ReturnAll]
        } else { &[CargoPolicy::Conditional] };
        for policy in policies {
            match construct(s, amr, jobs, stops, index, *policy, false).and_then(|p| {
                let id = plan_id(&p)?;
                if !seen.insert(id) { return Ok(None); }
                plan::validate_claims_cached(s, &p, dp)?;
                let timeline = plan::timeline_cached(s, &p, timing, &index.timeline)?;
                Ok(Some((p, timeline)))
            }) {
                Ok(Some((p, t))) => visit(p, t), Ok(None) => {}, Err(error) => stats.reject(error),
            }
            if jobs.first().map_or(false, |j| j.direction == Direction::Load) && index.fill_sources.get(amr).map_or(false, |ids|
                jobs.iter().any(|j| j.pool.iter().any(|id| ids.contains(id)) || j.batch.members.iter().any(|m| ids.contains(&m.workpiece_id)))) {
                stats.fill_attempts += 1;
                let projected = construct(s, amr, jobs, stops, index, *policy, true).and_then(|p| {
                    if !seen.insert(format!("fill:{}", plan_id(&p)?)) { return Ok(None); }
                    plan::validate_fill_claims_cached(s, &p, dp)?;
                    let t = plan::fill_timeline_cached(s, &p, timing, &index.timeline)?;
                    Ok(Some((p, t)))
                });
                // Preview failures are not rejected actual production plans.
                if let Ok(Some((p, t))) = projected {
                    let q = plan::departure_useful(&p);
                    let w: f64 = services(s, &p, &t, &SchedulerMemory::new(s), &index.shares).iter().map(|v| v.benefit).sum();
                    let score = w / t.duration_ms as f64;
                    stats.fills.entry(amr.into()).or_default().entry(q).and_modify(|old| *old = old.max(score)).or_insert(score);
                }
            }
        }
    });
}

fn shortlist(s: &State, amr: &str, timing: TimingContext, jobs: &[Job], index: &Inventory, memory: &SchedulerMemory) -> Vec<usize> {
    let priorities: Vec<_> = jobs.iter().map(|job| {
        let bypass = memory.waiting.iter().find(|w| w.demand == job.demand()).map_or(0, |w| w.bypass_count);
        let quantity = job.available.len().min(s.config().amrs[amr].slot_ids.len());
        let cnc = Endpoint::Cnc(job.cnc(s).clone());
        let duration = s.config().transport_timings.iter().filter(|t| t.amr_id == amr &&
            if job.direction == Direction::Load { t.destination == cnc } else { t.source == cnc })
            .map(|t| t.travel_ms as f64 + quantity as f64 * (t.pick_ms as f64 + t.place_ms as f64))
            .min_by(f64::total_cmp).unwrap_or(f64::MAX);
        let score = index.shares[&job.batch.recipe_id] * quantity as f64 / job.batch.members.len() as f64 / (timing.accept_ms as f64 + duration);
        (bypass, quantity, score)
    }).collect();
    let mut order: Vec<_> = (0..jobs.len()).collect();
    order.sort_by(|a, b| priorities[*b].0.cmp(&priorities[*a].0)
        .then_with(|| priorities[*b].1.cmp(&priorities[*a].1))
        .then_with(|| priorities[*b].2.total_cmp(&priorities[*a].2)).then_with(|| jobs[*a].id.cmp(&jobs[*b].id)));
    let mut chosen = Vec::new(); let mut cncs = BTreeSet::new();
    for i in &order { if cncs.insert(jobs[*i].cnc(s).clone()) { chosen.push(*i); if chosen.len() == TOP_K { break; } } }
    for i in order { if chosen.len() == TOP_K { break; } if !chosen.contains(&i) { chosen.push(i); } }
    chosen
}

fn enumerate_amr(s: &State, amr: &str, timing: TimingContext, index: &Inventory, memory: &SchedulerMemory, dp: &mut plan::DpCache, stats: &mut SearchStats, visit: &mut dyn FnMut(TransportPlan, Timeline)) {
    let mut jobs = new_jobs(s, Some(amr), false, index); jobs.extend(existing_jobs(s, amr, index));
    stats.descriptors += jobs.len() as u64;
    // Canonical source/quantity selection intentionally limits the search even below K.
    stats.limited |= !jobs.is_empty();
    let mut protected: Option<(u64, DemandKey, usize)> = None;
    for (i, job) in jobs.iter().enumerate() {
        visit_jobs(s, amr, std::slice::from_ref(job), timing, index, dp, stats, &mut |p, t| {
            let demand = job.demand();
            let count = memory.waiting.iter().find(|w| w.demand == demand).map_or(0, |w| w.bypass_count);
            if protected.as_ref().map_or(true, |(old_count, old_key, _)| count > *old_count || count == *old_count && demand < *old_key) {
                protected = Some((count, demand, i));
            }
            visit(p, t);
        });
    }
    let mut chosen = shortlist(s, amr, timing, &jobs, index, memory);
    if let Some((_, _, i)) = protected {
        if !chosen.contains(&i) {
            if chosen.len() == TOP_K { chosen.pop(); }
            chosen.push(i);
        }
    }
    stats.shortlist += chosen.len() as u64; stats.omitted += jobs.len().saturating_sub(chosen.len()) as u64;
    for a in 0..chosen.len() {
        for b in a+1..chosen.len() {
            let first = &jobs[chosen[a]]; let second = &jobs[chosen[b]];
            if first.cnc(s) == second.cnc(s) || first.direction != second.direction { continue; }
            visit_jobs(s, amr, &[first.clone(), second.clone()], timing, index, dp, stats, visit);
            for c in b+1..chosen.len() {
                let third = &jobs[chosen[c]];
                if third.cnc(s) == first.cnc(s) || third.cnc(s) == second.cnc(s) || third.direction != first.direction { continue; }
                visit_jobs(s, amr, &[first.clone(), second.clone(), third.clone()], timing, index, dp, stats, visit);
            }
        }
    }
    // Cleanup returns only unusable loose cargo; useful waiting payload stays onboard.
    // Like UNLOAD, invalid-cargo cleanup is independent of the Manual LOAD gate.
    visit_jobs(s, amr, &[], timing, index, dp, stats, visit);
}

fn movements(s: &State, amr: &str, job: &Job, ids: &[Id]) -> Result<Vec<Movement>> {
    let r = &s.config().recipes[&job.batch.recipe_id]; let mut moves = Vec::new();
    for id in ids {
        let member = job.batch.members.iter().find(|m| &m.workpiece_id == id).ok_or_else(|| Error("Member missing".into()))?;
        let cavity = Position::CncCavity { cnc_id: r.cnc_id.clone(), cavity_id: member.cavity_id.clone() };
        let (from, to) = if job.direction == Direction::Load { (&member.return_slot, &cavity) } else { (&cavity, &member.return_slot) };
        let t = execution::route_timing(s, amr, &from.endpoint().unwrap(), &to.endpoint().unwrap())?;
        let source = s.workpieces()[id].location.position().ok_or_else(|| Error("Unknown source".into()))?.clone();
        let slot = match &source { Position::AmrSlot { amr_id, slot_id } if amr_id == amr => slot_id.clone(), Position::AmrSlot { .. } => return Err(Error("Foreign payload".into())), _ => s.config().amrs[amr].slot_ids.first().unwrap().clone() };
        let stage = if matches!(source, Position::AmrSlot { .. }) { MoveStage::Picked } else { MoveStage::AtSource };
        moves.push(Movement { batch_id: Some(job.id.clone()), workpiece_id: id.clone(), source, destination: to.clone(), amr_slot_id: slot, stage, placed_at: None, pick_ms: t.pick_ms, place_ms: t.place_ms });
    } Ok(moves)
}
fn return_move(s: &State, id: &str) -> Movement {
    let source = s.workpieces()[id].location.position().unwrap().clone();
    let slot = match &source { Position::AmrSlot { slot_id, .. } => slot_id.clone(), _ => unreachable!() };
    let destination = s.cargo_origins()[id].clone();
    let area = match &destination { Position::LoadingSlot { area_id, .. } => area_id, _ => unreachable!() };
    let place_ms = s.config().loading_areas[area].cargo_place_ms;
    Movement { batch_id: None, workpiece_id: id.into(), source, destination, amr_slot_id: slot, stage: MoveStage::Picked, placed_at: None, pick_ms: 0, place_ms }
}

fn services(s: &State, p: &TransportPlan, t: &Timeline, memory: &SchedulerMemory, shares: &BTreeMap<Id, f64>) -> Vec<ServiceTrace> {
    let ids: BTreeSet<_> = p.movements.iter().filter_map(|m| m.batch_id.as_ref()).collect();
    ids.into_iter().map(|id| {
        let fresh = p.new_batches.iter().find(|v| &v.batch_id == id);
        let b = fresh.map(|v| &v.batch).unwrap_or_else(|| &s.batches()[id]);
        let r = &s.config().recipes[&b.recipe_id];
        let demand = if fresh.is_some() { material_key(b) } else { batch_key(id, p.direction) };
        let pieces: Vec<_> = p.movements.iter().filter(|m| m.batch_id.as_ref() == Some(id)).map(|m| m.workpiece_id.clone()).collect();
        let share = shares[&b.recipe_id];
        let remaining = b.members.iter().filter(|m| {
            if p.direction == Direction::Unload { return s.unload_returned_at(id, &m.workpiece_id).is_none(); }
            let target = Position::CncCavity { cnc_id: r.cnc_id.clone(), cavity_id: m.cavity_id.clone() };
            s.workpieces()[&m.workpiece_id].location.position() != Some(&target)
        }).count();
        let complete = pieces.len() == remaining;
        ServiceTrace { bypass_count: memory.waiting.iter().find(|w| w.demand == demand).map_or(0, |w| w.bypass_count), demand, batch_id: id.clone(), recipe_id: b.recipe_id.clone(), cnc_id: r.cnc_id.clone(), benefit: share * pieces.len() as f64 / b.members.len() as f64, share, batch_size: b.members.len(), workpiece_ids: pieces, completion_ms: t.completion_ms[id], direction_complete: complete, cnc_ready_ms: complete.then_some(t.completion_ms[id]) }
    }).collect()
}

pub fn observe(s: &State, memory: &SchedulerMemory) -> Result<SchedulerMemory> {
    let mut observations: BTreeMap<DemandKey, DemandObservation> = BTreeMap::new();
    for (id, b) in s.batches().iter().filter(|(_, b)| b.phase.active()) {
        let direction = match b.phase { BatchPhase::AwaitingSetup | BatchPhase::Loading => Direction::Load, BatchPhase::Completed | BatchPhase::Unloading => Direction::Unload, _ => continue };
        let r = &s.config().recipes[&b.recipe_id]; let c = &s.cncs()[&r.cnc_id];
        let ready = b.phase != BatchPhase::AwaitingSetup && c.online && !c.alarm && c.interlock && !c.needs_reconciliation && !s.tasks().values().any(|t| t.owns_batch(id));
        let key = batch_key(id, direction);
        observations.insert(key.clone(), DemandObservation { key, business_ready: ready, commit_generation: 0 });
    }
    for (id, w) in s.workpieces().iter().filter(|(id, _)| s.batch_for_workpiece(id).is_none()) {
        if w.quality != Quality::Ok || s.material_home(id).is_none() { continue; }
        let model = &s.config().work_orders[&s.config().lots[&w.lot_id].work_order_id].model_id;
        if w.next_operation >= s.config().models[model].routing.len() { continue; }
        let key = DemandKey::Material { lot_id: w.lot_id.clone(), operation_index: w.next_operation };
        let generation = s.batches().values().filter(|b| b.lot_id == w.lot_id && b.operation_index == w.next_operation).count() as u64;
        observations.entry(key.clone()).or_insert(DemandObservation { key, business_ready: false, commit_generation: generation });
    }
    // Readiness here is a cheap business observation, not proof of dispatch.
    // Exact eligibility and bypass accounting come from validated generated plans.
    let ready: BTreeSet<_> = memory.waiting.iter().filter(|w| w.business_ready_since.is_some()).map(|w| &w.demand).collect();
    for observation in observations.values_mut() {
        if matches!(observation.key, DemandKey::Material { .. }) {
            observation.business_ready = ready.contains(&observation.key);
        }
    }
    aging::observe(s, memory, &observations.into_values().collect::<Vec<_>>())
}

fn diagnostics(s: &State) -> Vec<ResourceRejection> {
    let mut result = Vec::new();
    let materials: BTreeSet<_> = s.workpieces().values().filter_map(|w| {
        let model = &s.config().work_orders[&s.config().lots[&w.lot_id].work_order_id].model_id;
        s.config().models[model].routing.get(w.next_operation).map(|op| (w.lot_id.clone(), model.clone(), op.clone(), w.next_operation))
    }).collect();
    for (lot, model, op, index) in materials {
        for (cnc, c) in s.cncs() {
            let recipes: Vec<_> = s.config().recipes.values().filter(|r| r.cnc_id == *cnc && r.model_id == model && r.operation_id == op).collect();
            let mut explanations = Vec::new();
            if recipes.is_empty() { explanations.push(reason(ReasonCode::OperationUnsupported, "No matching Model/OP recipe")); }
            if !c.online || c.alarm || !c.interlock || c.needs_reconciliation { explanations.push(reason(ReasonCode::CncUnavailable, "Health/interlock/reconciliation blocks this CNC")); }
            if s.active_batch_for_cnc(cnc).is_some() { explanations.push(reason(ReasonCode::BatchOccupied, "CNC already owns a batch; fixed members and phase apply")); }
            let count = s.workpieces().iter().filter(|(id,w)| w.lot_id == lot && w.next_operation == index && w.quality == Quality::Ok && s.batch_for_workpiece(id).is_none() && s.material_home(id).is_some() && w.location.position().is_some()).count();
            if recipes.iter().all(|r| count < r.cavity_ids.len()) && !recipes.is_empty() { explanations.push(reason(ReasonCode::InsufficientBatchQuantity, format!("{count} unreserved OK pieces; recipes require {:?}", recipes.iter().map(|r| r.cavity_ids.len()).collect::<Vec<_>>()))); }
            if !recipes.is_empty() && recipes.iter().all(|r| !execution::setup_matches(s,r) && execution::program_change_ms(s,r).is_none()) { explanations.push(reason(ReasonCode::ConfigurationMismatch, "No matching setup or declared program transition")); }
            if !explanations.is_empty() { result.push(ResourceRejection { lot_id: lot.clone(), operation_id: op.clone(), cnc_id: Some(cnc.clone()), explanations }); }
        }
    }
    result
}
fn mean_completion(p: &CandidateTrace) -> f64 {
    p.weighted_completion_ms / p.total_benefit.max(f64::MIN_POSITIVE)
}

/// Production order after the active pool's common efficiency floor.
fn compare_production(a: &CandidateTrace, b: &CandidateTrace) -> Ordering {
    // Exact U/D comparison; productive candidates always have D > 0.
    ((b.useful_deliveries as u128) * (a.transport_rounds as u128))
        .cmp(&((a.useful_deliveries as u128) * (b.transport_rounds as u128)))
        .then_with(|| a.transport_rounds.cmp(&b.transport_rounds))
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| a.loose_returns.cmp(&b.loose_returns))
        .then_with(|| mean_completion(a).total_cmp(&mean_completion(b)))
        .then_with(|| a.timeline.duration_ms.cmp(&b.timeline.duration_ms))
        .then_with(|| a.candidate_id.cmp(&b.candidate_id))
}

fn compare_cleanup(a: &CandidateTrace, b: &CandidateTrace) -> Ordering {
    let rate = |p: &CandidateTrace| p.loose_returns as f64 / p.timeline.duration_ms as f64;
    rate(b).total_cmp(&rate(a)).then_with(|| a.timeline.duration_ms.cmp(&b.timeline.duration_ms))
        .then_with(|| a.candidate_id.cmp(&b.candidate_id))
}

const MIN_RELATIVE_EFFICIENCY: f64 = 0.8;
fn within_efficiency_budget(score: f64, reference: f64) -> bool {
    score.total_cmp(&(reference * MIN_RELATIVE_EFFICIENCY)) != Ordering::Less
}

/// Common Smax across all AMRs and the best representative per (U,D).
/// Within a bucket, score is the first differing ranking key, so discarded plans
/// cannot become winners after a later anchor raises the efficiency floor.
#[derive(Default)]
struct ProductionPool {
    reference_score: Option<f64>,
    representatives: BTreeMap<(usize, usize), CandidateTrace>,
}
impl ProductionPool {
    fn insert(&mut self, candidate: &CandidateTrace) {
        debug_assert!(candidate.useful_deliveries > 0 && candidate.transport_rounds > 0);
        if self.reference_score.map_or(true, |old| candidate.score.total_cmp(&old) == Ordering::Greater) {
            self.reference_score = Some(candidate.score);
        }
        let key = (candidate.useful_deliveries, candidate.transport_rounds);
        if self.representatives.get(&key).map_or(true, |old| compare_production(candidate, old) == Ordering::Less) {
            self.representatives.insert(key, candidate.clone());
        }
    }

    fn annotate(&self, candidate: &mut CandidateTrace) {
        if let Some(reference) = self.reference_score {
            candidate.reference_score = Some(reference);
            candidate.within_efficiency_budget = Some(within_efficiency_budget(candidate.score, reference));
        }
    }

    fn best(&self) -> Option<CandidateTrace> {
        let reference = self.reference_score?;
        let mut winner = self.representatives.values()
            .filter(|p| within_efficiency_budget(p.score, reference))
            .min_by(|a, b| compare_production(a, b))?.clone();
        self.annotate(&mut winner);
        Some(winner)
    }
}


fn elapsed_us(start: std::time::Instant) -> u64 { start.elapsed().as_micros().min(u64::MAX as u128) as u64 }

pub fn evaluate(s: &State, previous: &SchedulerMemory, pass: &SchedulingPass, timing: TimingContext) -> Result<Evaluation> {
    let started = std::time::Instant::now();
    require(pass.run_id == s.run_id() && pass.at_ms == s.now_ms() && pass.started_revision <= s.revision(), "Stale scheduling pass")?;
    let mut memory = observe(s, previous)?;
    let index = Inventory::new(s);
    let mut dp = plan::DpCache::default();
    let mut trace = DecisionTrace {
        run_id: s.run_id().into(), revision: s.revision(), at_ms: s.now_ms(), selected_candidate_id: None,
        candidates: Vec::new(), evaluated_plans: 0, feasible_plans: 0, hidden_plans: 0, rejected_plans: BTreeMap::new(),
        bypass_threshold: 0, computation_us: 0, descriptor_count: 0, shortlist_count: 0, combination_count: 0,
        route_attempts: 0, fill_preview_attempts: 0, load_readiness: BTreeMap::new(), search_limited: false, omitted_descriptors: 0,
        stop_reasons: Vec::new(), resource_rejections: diagnostics(s), cycle_starts: Vec::new(), program_changes: Vec::new(),
    };
    let mut starts = Vec::new();
    for (id, b) in s.batches().iter().filter(|(_, b)| b.phase == BatchPhase::ReadyToStart) {
        let result = execution::check_start(s, id);
        let dispatchable = result.is_ok() && !pass.excluded_starts.contains_key(id);
        trace.cycle_starts.push(CycleStartTrace {
            batch_id: id.clone(), cnc_id: s.config().recipes[&b.recipe_id].cnc_id.clone(), dispatchable,
            explanations: vec![reason(ReasonCode::AwaitingCycleStart, if dispatchable { "Full batch; local StartCycle".into() }
                else { result.err().map_or("Excluded this pass".into(), |e| e.to_string()) })],
        });
        if dispatchable { starts.push(StartCycleProposal { run_id: s.run_id().into(), source_revision: s.revision(), batch_id: id.clone() }); }
    }
    if !starts.is_empty() {
        trace.computation_us = elapsed_us(started);
        return Ok(Evaluation { proposal: None, start_cycles: starts, memory, trace });
    }
    // Local setup still reserves a complete batch, never an AMR.
    let mut setups = new_jobs(s, None, true, &index);
    for id in &index.idle { setups.extend(new_jobs(s, Some(id), true, &index)); }
    setups.retain(|j| !j.available.is_empty() && !execution::setup_matches(s, &s.config().recipes[&j.batch.recipe_id]) &&
        local_program_duration(s, &s.config().recipes[&j.batch.recipe_id], timing).is_some() &&
        dp.validate(s, &[PlannedBatch { batch_id: j.id.clone(), batch: j.batch.clone() }]).is_ok());
    setups.sort_by(|a, b| {
        let rate = |j: &Job| index.shares[&j.batch.recipe_id] / local_program_duration(s, &s.config().recipes[&j.batch.recipe_id], timing).unwrap() as f64;
        rate(b).total_cmp(&rate(a)).then_with(|| a.id.cmp(&b.id))
    });
    let setup = setups.into_iter().find_map(|j| {
        let action = ProposalAction::ChangeProgram { recipe_id: j.batch.recipe_id.clone(), workpiece_ids: j.batch.members.iter().map(|m| m.workpiece_id.clone()).collect() };
        let key = ProposalKey { plan_id: serde_json::to_string(&action).ok()? };
        (!pass.excluded.contains_key(&key)).then(|| Proposal { run_id: s.run_id().into(), source_revision: s.revision(), key, action, served: vec![j.demand()], eligible: Vec::new() })
    });
    if let Some(proposal) = setup {
        trace.program_changes.push(reason(ReasonCode::SetupRequired, "Local program change before transport allocation"));
        trace.computation_us = elapsed_us(started);
        return Ok(Evaluation { proposal: Some(proposal), start_cycles: starts, memory, trace });
    }
    let idle: Vec<_> = index.idle.iter().cloned().collect();
    let mut production = ProductionPool::default();
    let mut by_demand: BTreeMap<DemandKey, ProductionPool> = BTreeMap::new();
    let mut cleanup: BTreeMap<Id, CandidateTrace> = BTreeMap::new();
    let mut productive = BTreeSet::new();
    let mut stats = SearchStats::default();
    for amr in &idle {
        let mut actual_load = (0usize, 0.0_f64);
        let mut load_production = ProductionPool::default();
        let mut load_demands: BTreeMap<DemandKey, ProductionPool> = BTreeMap::new();
        enumerate_amr(s, amr, timing, &index, &memory, &mut dp, &mut stats, &mut |p, t| {
            trace.evaluated_plans += 1;
            let id = match plan_id(&p) { Ok(id) => id, Err(_) => return };
            let excluded = pass.excluded.get(&ProposalKey { plan_id: id.clone() });
            let sv = services(s, &p, &t, &memory, &index.shares);
            let w: f64 = sv.iter().map(|v| v.benefit).sum();
            let j: f64 = sv.iter().map(|v| v.benefit * v.completion_ms as f64).sum();
            let useful_deliveries = p.movements.iter().filter(|m| m.batch_id.is_some()).count();
            let loose_returns = p.movements.len() - useful_deliveries;
            let transport_rounds = match plan::useful_transport_rounds(p.direction, &p.movements, &p.steps) {
                Ok(d) if useful_deliveries == 0 || d > 0 => d,
                result => {
                    let error = result.err().map_or("Production plan requires D > 0".into(), |e| e.to_string());
                    *trace.rejected_plans.entry(error).or_default() += 1;
                    return;
                }
            };
            let useful_per_round = (transport_rounds > 0).then(|| useful_deliveries as f64 / transport_rounds as f64);
            let delivered: BTreeSet<_> = p.movements.iter().map(|m| m.workpiece_id.as_str()).collect();
            let retained_workpiece_ids: Vec<_> = s.workpieces().iter().filter(|(id, w)| !delivered.contains(id.as_str()) &&
                matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).map(|(id, _)| id.clone()).collect();
            let mut explanations = vec![reason(ReasonCode::RankingFactors, format!("Whole-plan DP passed; U={useful_deliveries}; D={transport_rounds}; R={loose_returns}; retained={}; W={w}; T={} ms; J={j}; bounded enumeration K={TOP_K}", retained_workpiece_ids.len(), t.duration_ms))];
            if let Some(error) = excluded { explanations.push(reason(ReasonCode::RevalidationRejected, error.clone())); }
            let candidate = CandidateTrace {
                candidate_id: id, readiness: if excluded.is_none() { Readiness::Dispatchable } else { Readiness::Blocked },
                amr_id: amr.clone(), direction: p.direction, services: sv, plan: p, timeline: t.clone(),
                total_benefit: w, score: w / t.duration_ms as f64, weighted_completion_ms: j,
                useful_deliveries, loose_returns, transport_rounds, useful_per_round, retained_workpiece_ids, reference_score: None, within_efficiency_budget: None,
                bypass_forced: false, excluded_in_pass: excluded.is_some(), explanations,
            };
            if excluded.is_none() {
                trace.feasible_plans += 1;
                if candidate.services.is_empty() {
                    if cleanup.get(amr).map_or(true, |old| compare_cleanup(&candidate, old) == Ordering::Less) { cleanup.insert(amr.clone(), candidate.clone()); }
                } else if candidate.direction == Direction::Load && s.loading_mode() == LoadingMode::Manual &&
                    matches!(s.amrs()[amr].endpoint, Some(Endpoint::LoadingArea(_))) {
                    actual_load.0 = actual_load.0.max(plan::departure_useful(&candidate.plan));
                    actual_load.1 = actual_load.1.max(candidate.score);
                    load_production.insert(&candidate);
                    for demand in candidate.services.iter().map(|v| v.demand.clone()).collect::<BTreeSet<_>>() {
                        load_demands.entry(demand).or_default().insert(&candidate);
                    }
                } else {
                    productive.insert(amr.clone());
                    production.insert(&candidate);
                    let demands: BTreeSet<_> = candidate.services.iter().map(|v| v.demand.clone()).collect();
                    for demand in demands {
                        by_demand.entry(demand).or_default().insert(&candidate);
                    }
                }
            }
            if trace.candidates.len() < TRACE_PLANS { trace.candidates.push(candidate); } else { trace.hidden_plans += 1; }
        });
        if s.loading_mode() != LoadingMode::Manual || !matches!(s.amrs()[amr].endpoint, Some(Endpoint::LoadingArea(_))) { continue; }
        let (q_now, actual_score) = actual_load;
        let fills = stats.fills.get(amr);
        // This local efficiency reference is loading advice only; never Smax of
        // the real production pool, eligibility, N or bypass history.
        let reference = fills.into_iter().flat_map(|m| m.values()).copied().fold(actual_score, f64::max);
        let q_fill = fills.into_iter().flat_map(|m| m.iter()).filter(|(_, score)| within_efficiency_budget(**score, reference)).map(|(q, _)| *q).max().unwrap_or(0).max(q_now);
        let waiting = q_fill > q_now;
        trace.load_readiness.insert(amr.clone(), LoadReadiness { q_now, q_fill, waiting });
        if !waiting && !load_production.representatives.is_empty() {
            productive.insert(amr.clone());
            for candidate in load_production.representatives.values() { production.insert(candidate); }
            for (demand, pool) in load_demands {
                for candidate in pool.representatives.values() { by_demand.entry(demand.clone()).or_default().insert(candidate); }
            }
        }
    }
    for candidate in &mut trace.candidates {
        if candidate.direction == Direction::Load && !candidate.services.is_empty() && !candidate.excluded_in_pass &&
            trace.load_readiness.get(&candidate.amr_id).map_or(false, |r| r.waiting) {
            candidate.readiness = Readiness::BusinessReady;
            candidate.explanations.push(reason(ReasonCode::WaitingForAmr, "Waiting for useful worker loading at the current LA"));
        }
    }
    trace.fill_preview_attempts = stats.fill_attempts;
    trace.descriptor_count = stats.descriptors;
    trace.shortlist_count = stats.shortlist;
    trace.combination_count = stats.combinations;
    trace.route_attempts = stats.routes;
    trace.omitted_descriptors = stats.omitted;
    trace.search_limited = stats.limited;
    for (error, count) in stats.rejected { *trace.rejected_plans.entry(error).or_default() += count; }
    let eligible: Vec<_> = by_demand.keys().cloned().collect();
    for record in &mut memory.waiting {
        record.business_ready_since = if eligible.contains(&record.demand) { Some(record.business_ready_since.unwrap_or(s.now_ms())) } else { None };
    }
    for key in &eligible {
        if !memory.waiting.iter().any(|w| &w.demand == key) {
            let generation = match key { DemandKey::Material { lot_id, operation_index } => s.batches().values().filter(|b| &b.lot_id == lot_id && b.operation_index == *operation_index).count() as u64, _ => 0 };
            memory.waiting.push(WaitingRecord { demand: key.clone(), first_business_ready_at: s.now_ms(), accumulated_ms: 0, business_ready_since: Some(s.now_ms()), commit_generation: generation, bypass_count: 0 });
        }
    }
    let threshold = (eligible.len() as u64).saturating_mul(2);
    trace.bypass_threshold = threshold;
    let forced = memory.waiting.iter().filter(|w| by_demand.contains_key(&w.demand) && w.bypass_count >= threshold)
        .max_by(|a, b| a.bypass_count.cmp(&b.bypass_count).then_with(|| b.demand.cmp(&a.demand))).map(|w| w.demand.clone());
    let pool = forced.as_ref().and_then(|key| by_demand.get(key)).unwrap_or(&production);
    for candidate in &mut trace.candidates {
        candidate.bypass_forced = forced.as_ref().map_or(false, |key| candidate.services.iter().any(|v| &v.demand == key));
        if !candidate.services.is_empty() && (forced.is_none() || candidate.bypass_forced) {
            pool.annotate(candidate);
        }
    }
    let mut best = pool.best();
    if best.is_none() {
        best = cleanup.into_iter().filter(|(amr, _)| !productive.contains(amr)).map(|(_, p)| p).min_by(compare_cleanup);
    }
    let proposal = best.map(|mut winner| {
        winner.bypass_forced = forced.as_ref().map_or(false, |key| winner.services.iter().any(|v| &v.demand == key));
        winner.explanations.push(reason(ReasonCode::Selected, if let Some(reference) = winner.reference_score {
            format!("Bounded bypass first; W/T >= 80% of common pool Smax={reference}; U/D desc; D asc; W/T desc; R asc; J/W asc; T asc; stable ID")
        } else { "No production plan; cleanup by returns/time, duration and stable ID".into() }));
        trace.selected_candidate_id = Some(winner.candidate_id.clone());
        if let Some(row) = trace.candidates.iter_mut().find(|v| v.candidate_id == winner.candidate_id) { *row = winner.clone(); }
        else { if trace.candidates.len() == TRACE_PLANS { trace.candidates.pop(); } trace.candidates.push(winner.clone()); }
        Proposal { run_id: s.run_id().into(), source_revision: s.revision(), key: ProposalKey { plan_id: winner.candidate_id },
            action: ProposalAction::Transport { plan: winner.plan }, served: winner.services.into_iter().map(|v| v.demand).collect(), eligible }
    });
    if s.loading_mode() == LoadingMode::Manual {
        for (amr, runtime) in s.amrs() {
            if productive.contains(amr) { continue; }
            if s.active_transport_for_amr(amr).is_some() && runtime.online && !runtime.fault && !runtime.needs_reconciliation { continue; }
            let count = s.workpieces().values().filter(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).count();
            let detail = if !plan::amr_idle(s, amr) {
                format!("Manual {count}/{}: AMR chưa khả dụng; online={}, fault={}, busy={}, reconciliation={}, endpoint={:?}. Kiểm tra task/claims và trạng thái vật lý trước khi dispatch.",
                    s.config().amrs[amr].slot_ids.len(), runtime.online, runtime.fault, runtime.manually_busy, runtime.needs_reconciliation, runtime.endpoint)
            } else if trace.load_readiness.get(amr).map_or(false, |r| r.waiting) {
                format!("Manual {count}/{}: chờ nạp thêm phôi hữu ích tại LA hiện tại.", s.config().amrs[amr].slot_ids.len())
            } else {
                let payload_lots: BTreeSet<_> = s.workpieces().values().filter(|w|
                    matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)).map(|w| &w.lot_id).collect();
                let mut payload: BTreeMap<(Id, usize, String), usize> = BTreeMap::new();
                for w in s.workpieces().values().filter(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == amr)) {
                    *payload.entry((w.lot_id.clone(), w.next_operation, format!("{:?}", w.quality))).or_default() += 1;
                }
                let payload = payload.into_iter().map(|((lot, op, quality), n)| format!("{lot}/OP-index {op}/{quality}: {n}")).collect::<Vec<_>>().join(", ");
                let blocked = trace.resource_rejections.iter().filter(|r| payload_lots.contains(&r.lot_id))
                    .flat_map(|r| r.explanations.iter().map(move |e| format!("{} / {}: {}", r.lot_id, r.cnc_id.as_deref().unwrap_or("CNC"), e.detail)))
                    .take(6).collect::<Vec<_>>().join("; ");
                let rejected = trace.rejected_plans.iter().map(|(why, n)| format!("{why} ({n})")).take(6).collect::<Vec<_>>().join("; ");
                format!("Manual {count}/{} tại {:?}: chưa có plan sản xuất trong tập tìm kiếm xác định. Kiểm tra Full Batch, Lot/OP, setup/health, DP, route và claims. {}{}", s.config().amrs[amr].slot_ids.len(), runtime.endpoint,
                    if trace.search_limited { "Search limited; chưa chứng minh vô nghiệm. " } else { "" }, format!("Payload [{payload}]. {blocked}; {rejected}"))
            };
            trace.stop_reasons.push(Explanation { code: if !plan::amr_idle(s, amr) { ReasonCode::NoCompatibleAmr } else if trace.load_readiness.get(amr).map_or(false, |r| r.waiting) { ReasonCode::WaitingForAmr } else { ReasonCode::SearchLimited }, subject_id: Some(amr.clone()), detail });
        }
    }
    if proposal.is_none() {
        let code = if s.tasks().values().any(|t| t.status == TaskStatus::Unknown) { ReasonCode::PhysicalStateUnknown }
            else if s.tasks().values().any(|t| t.status.active()) { ReasonCode::AwaitingFeedback }
            else if s.batches().values().any(|b| b.phase == BatchPhase::Running) { ReasonCode::BatchRunning }
            else if s.workpieces().is_empty() { ReasonCode::NoWork }
            else if trace.search_limited { ReasonCode::SearchLimited } else { ReasonCode::ProductionBlocked };
        trace.stop_reasons.push(reason(code, "No generated feasible transport; inspect per-AMR reasons, resource diagnostics and rejection counts"));
    }
    trace.computation_us = elapsed_us(started);
    Ok(Evaluation { proposal, start_cycles: starts, memory, trace })
}

pub fn revalidate_proposal(s: &State, p: &Proposal, timing: TimingContext) -> Result<()> {
    require(p.run_id == s.run_id() && p.source_revision == s.revision(), "Stale proposal")?;
    match &p.action {
        ProposalAction::Transport { plan } => { plan::validate_plan(s, plan, timing)?; }
        ProposalAction::ChangeProgram { recipe_id, workpiece_ids } => {
            let b = execution::plan_batch_with_setup(s, recipe_id, workpiece_ids, true)?;
            require(!execution::setup_matches(s, &s.config().recipes[recipe_id]), "Program already matches")?;
            require(local_program_duration(s, &s.config().recipes[recipe_id], timing).is_some(), "Program timing overflow")?;
            plan::validate_dp(s, &[PlannedBatch { batch_id: temporary_batch(s, recipe_id, workpiece_ids), batch: b }])?;
        }
    } Ok(())
}
pub fn revalidate_start(s: &State, p: &StartCycleProposal) -> Result<()> {
    require(p.run_id == s.run_id() && p.source_revision == s.revision(), "Stale cycle start")?;
    execution::check_start(s, &p.batch_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Policy fixtures are separate from real inventory/route regression cases.
    fn ranked(id: &str, useful: usize, rounds: usize, score: f64) -> CandidateTrace {
        CandidateTrace {
            candidate_id: id.into(), readiness: Readiness::Dispatchable, amr_id: "AMR-1".into(), direction: Direction::Load,
            services: Vec::new(),
            plan: TransportPlan { amr_id: "AMR-1".into(), direction: Direction::Load, new_batches: Vec::new(), membership_changes: Vec::new(), movements: Vec::new(), steps: Vec::new(), return_to: None },
            timeline: Timeline { duration_ms: 100, completion_ms: BTreeMap::new(), stops: Vec::new() },
            total_benefit: score * 100.0, score, weighted_completion_ms: score * 10_000.0,
            useful_deliveries: useful, transport_rounds: rounds, useful_per_round: Some(useful as f64 / rounds as f64),
            retained_workpiece_ids: Vec::new(),
            loose_returns: 0, reference_score: None, within_efficiency_budget: None,
            bypass_forced: false, excluded_in_pass: false, explanations: Vec::new(),
        }
    }

    #[test]
    fn efficiency_boundary_is_inclusive_and_one_float_below_is_excluded() {
        let mut pool = ProductionPool::default();
        pool.insert(&ranked("nine-below", 9, 1, f64::from_bits(0.8_f64.to_bits() - 1)));
        pool.insert(&ranked("six-anchor", 6, 1, 1.0));
        assert_eq!(pool.best().unwrap().candidate_id, "six-anchor");
        pool.insert(&ranked("nine-boundary", 9, 1, 0.8));
        let winner = pool.best().unwrap();
        assert_eq!(winner.candidate_id, "nine-boundary");
        assert_eq!(winner.reference_score, Some(1.0));
        assert_eq!(winner.within_efficiency_budget, Some(true));
    }

    #[test]
    fn late_anchor_filters_representatives_independently_of_insertion_order() {
        let candidates = [ranked("old-anchor", 6, 1, 1.0), ranked("large", 9, 1, 0.9), ranked("new-anchor", 4, 1, 2.0)];
        for order in [[0, 1, 2], [2, 1, 0]] {
            let mut pool = ProductionPool::default();
            for i in order { pool.insert(&candidates[i]); }
            assert_eq!(pool.best().unwrap().candidate_id, "new-anchor");
        }
    }

    #[test]
    fn useful_per_round_beats_total_quantity_and_equal_ratio_prefers_fewer_rounds() {
        let mut pool = ProductionPool::default();
        pool.insert(&ranked("twelve-two-rounds", 12, 2, 1.0));
        pool.insert(&ranked("fifteen-two-rounds", 15, 2, 0.95));
        pool.insert(&ranked("nine-one-round", 9, 1, 0.85));
        assert_eq!(pool.best().unwrap().candidate_id, "nine-one-round");
        assert_eq!(compare_production(&ranked("one", 6, 1, 0.8), &ranked("two", 12, 2, 1.0)), Ordering::Less);
    }

    #[test]
    fn same_bucket_keeps_highest_efficiency_even_when_slower() {
        let mut pool = ProductionPool::default();
        pool.insert(&ranked("fast-low-benefit", 9, 1, 1.0));
        let mut slower = ranked("slow-high-benefit", 9, 1, 1.6);
        slower.timeline.duration_ms = 200;
        slower.total_benefit = slower.score * 200.0;
        slower.weighted_completion_ms = slower.total_benefit * 200.0;
        pool.insert(&slower);
        pool.insert(&ranked("late-anchor", 6, 1, 2.0));
        assert_eq!(pool.best().unwrap().candidate_id, "slow-high-benefit");
        assert_eq!(pool.representatives.len(), 2);
    }

    #[test]
    fn efficiency_anchor_is_common_across_amrs_and_bypass_has_its_own_pool() {
        let fast = ranked("normal", 6, 1, 1.0);
        let mut overdue = ranked("overdue-other-amr", 9, 1, 0.79);
        overdue.amr_id = "AMR-2".into(); overdue.plan.amr_id = "AMR-2".into();
        let mut normal = ProductionPool::default();
        let mut forced = ProductionPool::default();
        normal.insert(&fast); normal.insert(&overdue); forced.insert(&overdue);
        assert_eq!(normal.best().unwrap().candidate_id, "normal");
        assert_eq!(forced.best().unwrap().candidate_id, "overdue-other-amr");
        let mut other = ranked("same-bucket-better-score", 9, 1, 0.8);
        other.amr_id = "AMR-2".into(); other.plan.amr_id = "AMR-2".into();
        normal.insert(&other);
        assert_eq!(normal.best().unwrap().candidate_id, "same-bucket-better-score");
    }

    #[test]
    fn default_snapshot_prefers_nine_in_one_round_over_six_and_two_round_plans() {
        let c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let s = execution::initialize(c, "default-nine".into()).unwrap();
        let evaluation = evaluate(&s, &SchedulerMemory::new(&s), &SchedulingPass::new(&s), TimingContext { accept_ms: 100 }).unwrap();
        let winner = evaluation.trace.candidates.iter().find(|p| Some(&p.candidate_id) == evaluation.trace.selected_candidate_id.as_ref()).unwrap();
        assert_eq!(winner.useful_deliveries, 9);
        assert_eq!(winner.transport_rounds, 1);
        assert_eq!(winner.useful_per_round, Some(9.0));
        assert_eq!(winner.timeline.duration_ms, 38_100);
        assert_eq!(winner.within_efficiency_budget, Some(true));
        assert!((winner.reference_score.unwrap() - 0.375 / 22_100.0).abs() < 1e-15);
        assert!(evaluation.trace.candidates.iter().any(|p| p.useful_deliveries == 6 && p.transport_rounds == 1));
        plan::validate_plan(&s, &winner.plan, TimingContext { accept_ms: 100 }).unwrap();
    }

    #[test]
    fn retention_never_borrows_material_carried_by_another_amr() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let keep: Vec<_> = c.workpieces.keys().take(6).cloned().collect();
        c.workpieces.retain(|id, _| keep.contains(id));
        c.config.recipes.retain(|id, _| id == "R1");
        let carrier = c.config.amrs["AMR-1"].clone();
        c.config.amrs.insert("AMR-2".into(), carrier);
        let routes: Vec<_> = c.config.transport_timings.iter().cloned().map(|mut t| { t.amr_id = "AMR-2".into(); t }).collect();
        c.config.transport_timings.extend(routes);
        let mut s = execution::initialize(c, "retained-foreign".into()).unwrap();
        execution::set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
        for (i, id) in keep.iter().enumerate() {
            let amr = if i < 2 { "AMR-1" } else { "AMR-2" };
            let source = s.workpieces()[id].location.position().unwrap().clone();
            execution::move_manual_piece(&mut s, amr, id, &source, &Position::AmrSlot { amr_id: amr.into(), slot_id: format!("a{}", i+1) }).unwrap();
        }
        let index = Inventory::new(&s);
        assert!(retainable_after_replacements(&s, "AMR-1", &BTreeSet::new(), &index, &[]).is_empty());
        assert!(retainable_after_replacements(&s, "AMR-2", &BTreeSet::new(), &index, &[]).is_empty());
        crate::validation::validate_state(&s).unwrap();
    }

    #[test]
    fn retention_matches_known_full_membership_across_served_loading_areas() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let keep: Vec<_> = c.workpieces.keys().take(6).cloned().collect();
        c.workpieces.retain(|id, _| keep.contains(id));
        c.config.recipes.retain(|id, _| id == "R1");
        c.config.loading_areas.insert("LA-2".into(), LoadingArea { slot_ids: (1..=4).map(|i| format!("t{i}")).collect(), cargo_place_ms: 1000 });
        for (i, id) in keep.iter().skip(2).enumerate() {
            c.workpieces.get_mut(id).unwrap().location = Location::known(Position::LoadingSlot { area_id: "LA-2".into(), slot_id: format!("t{}", i+1) });
        }
        let la2 = Endpoint::LoadingArea("LA-2".into());
        let cnc = Endpoint::Cnc("CNC-1".into());
        c.config.amrs.get_mut("AMR-1").unwrap().serves.insert(la2.clone());
        for (source, destination) in [(la2.clone(), cnc.clone()), (cnc, la2)] {
            c.config.transport_timings.push(TransportTiming { amr_id: "AMR-1".into(), source, destination, travel_ms: 1000, pick_ms: 1000, place_ms: 1000 });
        }
        let mut s = execution::initialize(c, "retained-homes".into()).unwrap();
        execution::set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
        for (i, id) in keep.iter().take(2).enumerate() {
            let source = s.workpieces()[id].location.position().unwrap().clone();
            execution::move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i+1) }).unwrap();
        }
        let index = Inventory::new(&s);
        assert_eq!(retainable_after_replacements(&s, "AMR-1", &BTreeSet::new(), &index, &[]).len(), 2);
        let unavailable: BTreeSet<_> = keep.iter().skip(2).cloned().collect();
        assert!(retainable_after_replacements(&s, "AMR-1", &unavailable, &index, &[]).is_empty());
        crate::validation::validate_state(&s).unwrap();
    }

    #[test]
    fn real_multi_amr_evaluation_uses_one_common_efficiency_floor() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let carrier = c.config.amrs["AMR-1"].clone();
        c.config.amrs.insert("AMR-2".into(), carrier);
        let routes: Vec<_> = c.config.transport_timings.iter().cloned().map(|mut t| {
            t.amr_id = "AMR-2".into(); t.travel_ms *= 100; t.pick_ms *= 100; t.place_ms *= 100; t
        }).collect();
        c.config.transport_timings.extend(routes);
        let s = execution::initialize(c, "common-floor".into()).unwrap();
        let e = evaluate(&s, &SchedulerMemory::new(&s), &SchedulingPass::new(&s), TimingContext { accept_ms: 100 }).unwrap();
        let winner = e.trace.candidates.iter().find(|p| Some(&p.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
        assert_eq!(winner.amr_id, "AMR-1");
        let slow: Vec<_> = e.trace.candidates.iter().filter(|p| p.amr_id == "AMR-2").collect();
        assert!(!slow.is_empty());
        for p in slow {
            assert_eq!(p.reference_score, winner.reference_score);
            assert_eq!(p.within_efficiency_budget, Some(false));
        }
    }

    #[test]
    fn bypass_keeps_below_floor_demands_eligible_and_recomputes_smax_in_forced_pool() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let keep: Vec<_> = c.workpieces.keys().take(20).cloned().collect();
        c.workpieces.retain(|id, _| keep.contains(id));
        let mut s = execution::initialize(c, "below-floor-bypass".into()).unwrap();
        execution::admit_workpieces(&mut s, "LA-1", 4, 1, None).unwrap();
        let timing = TimingContext { accept_ms: 100 };
        let normal = evaluate(&s, &SchedulerMemory::new(&s), &SchedulingPass::new(&s), timing).unwrap();
        let key = DemandKey::Material { lot_id: "LOT-1".into(), operation_index: 0 };
        let proposal = normal.proposal.as_ref().unwrap();
        assert!(proposal.eligible.contains(&key));
        assert_eq!(normal.trace.bypass_threshold, 4);
        let normal_winner = normal.trace.candidates.iter().find(|p| Some(&p.candidate_id) == normal.trace.selected_candidate_id.as_ref()).unwrap();
        assert!(!normal_winner.services.iter().any(|v| v.demand == key));
        let global_reference = normal_winner.reference_score.unwrap();
        let mut memory = normal.memory;
        memory.waiting.iter_mut().find(|w| w.demand == key).unwrap().bypass_count = 4;
        let forced = evaluate(&s, &memory, &SchedulingPass::new(&s), timing).unwrap();
        let winner = forced.trace.candidates.iter().find(|p| Some(&p.candidate_id) == forced.trace.selected_candidate_id.as_ref()).unwrap();
        assert!(winner.bypass_forced);
        assert!(winner.services.iter().any(|v| v.demand == key));
        assert_eq!(winner.within_efficiency_budget, Some(true));
        assert!(winner.reference_score.unwrap() < MIN_RELATIVE_EFFICIENCY * global_reference);
        assert!(winner.score < MIN_RELATIVE_EFFICIENCY * global_reference);
    }

    #[test]
    fn auto_six_plus_partial_uses_configured_capacity_and_claims_full_batches() {
        for capacity in [7, 9] {
            let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
            c.config.amrs.get_mut("AMR-1").unwrap().slot_ids.truncate(capacity);
            let s = execution::initialize(c, "capacity".into()).unwrap();
            let index = Inventory::new(&s);
            let selected: Vec<_> = new_jobs(&s, Some("AMR-1"), false, &index).into_iter()
                .filter(|j| ["R1", "R3"].contains(&j.batch.recipe_id.as_str())).collect();
            let stops = [Endpoint::LoadingArea("LA-1".into()), Endpoint::Cnc("CNC-1".into()), Endpoint::Cnc("CNC-3".into())];
            let p = construct(&s, "AMR-1", &selected, &stops, &index, CargoPolicy::ReturnAll, false).unwrap();
            assert_eq!(p.movements.len(), capacity);
            assert_eq!(p.new_batches.iter().map(|b| b.batch.members.len()).sum::<usize>(), 12);
            let quantities: Vec<_> = ["CNC-1", "CNC-3"].iter().map(|cnc| p.movements.iter()
                .filter(|m| m.destination.endpoint() == Some(Endpoint::Cnc((*cnc).into()))).count()).collect();
            assert_eq!(quantities, vec![6, capacity - 6]);
            plan::validate_plan(&s, &p, TimingContext { accept_ms: 100 }).unwrap();
        }
    }

    #[test]
    fn scarce_membership_is_allocated_before_the_first_delivery_destination() {
        let c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let s = execution::initialize(c, "scarce".into()).unwrap();
        let index = Inventory::new(&s);
        let mut selected: Vec<_> = new_jobs(&s, Some("AMR-1"), false, &index).into_iter()
            .filter(|j| ["R1", "R4"].contains(&j.batch.recipe_id.as_str())).collect();
        let scarce = selected.iter_mut().find(|j| j.batch.recipe_id == "R4").unwrap();
        scarce.pool.truncate(4);
        let expected = scarce.pool.clone();
        let stops = [Endpoint::LoadingArea("LA-1".into()), Endpoint::Cnc("CNC-1".into()), Endpoint::Cnc("CNC-4".into())];
        let p = construct(&s, "AMR-1", &selected, &stops, &index, CargoPolicy::ReturnAll, false).unwrap();
        let batch = &p.new_batches.iter().find(|b| b.batch.recipe_id == "R4").unwrap().batch;
        assert_eq!(batch.members.iter().map(|m| m.workpiece_id.clone()).collect::<Vec<_>>(), expected);
        assert_eq!(p.movements.len(), 9);
        plan::validate_plan(&s, &p, TimingContext { accept_ms: 100 }).unwrap();
    }

    #[test]
    fn three_four_piece_batches_can_use_four_plus_four_plus_one_slots() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        for id in ["R1", "R3"] { c.config.recipes.get_mut(id).unwrap().cavity_ids.truncate(4); }
        let s = execution::initialize(c, "four-four-one".into()).unwrap();
        let index = Inventory::new(&s);
        let selected = new_jobs(&s, Some("AMR-1"), false, &index);
        let stops = [Endpoint::LoadingArea("LA-1".into()), Endpoint::Cnc("CNC-1".into()), Endpoint::Cnc("CNC-3".into()), Endpoint::Cnc("CNC-4".into())];
        let p = construct(&s, "AMR-1", &selected, &stops, &index, CargoPolicy::ReturnAll, false).unwrap();
        let quantities: Vec<_> = stops[1..].iter().map(|cnc| p.movements.iter().filter(|m| m.destination.endpoint().as_ref() == Some(cnc)).count()).collect();
        assert_eq!(quantities, vec![4, 4, 1]);
        assert_eq!(p.new_batches.iter().map(|b| b.batch.members.len()).sum::<usize>(), 12);
        plan::validate_plan(&s, &p, TimingContext { accept_ms: 100 }).unwrap();
    }

    #[test]
    fn excluded_winner_is_removed_from_anchors_and_bypass_eligibility() {
        let c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let s = execution::initialize(c, "exclude".into()).unwrap();
        let memory = SchedulerMemory::new(&s);
        let timing = TimingContext { accept_ms: 100 };
        let pass = SchedulingPass::new(&s);
        let first = evaluate(&s, &memory, &pass, timing).unwrap().proposal.unwrap();
        let pass = pass.exclude(&first, "regression exclusion").unwrap();
        let next = evaluate(&s, &memory, &pass, timing).unwrap();
        assert_ne!(next.proposal.as_ref().unwrap().key, first.key);
        let winner = next.trace.candidates.iter().find(|c| Some(&c.candidate_id) == next.trace.selected_candidate_id.as_ref()).unwrap();
        assert!(!winner.excluded_in_pass);
        assert_eq!(winner.within_efficiency_budget, Some(true));
    }
    fn enumerate(s: &State, amr: &str, timing: TimingContext, visit: &mut dyn FnMut(TransportPlan, Timeline)) {
        let index = Inventory::new(s);
        let mut dp = plan::DpCache::default();
        let memory = SchedulerMemory::new(s);
        let mut stats = SearchStats::default();
        enumerate_amr(s, amr, timing, &index, &memory, &mut dp, &mut stats, visit);
    }
    #[test]
    fn enumerates_four_plus_four_without_a_six_piece_seed_and_both_orders() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let keep: Vec<_> = c.workpieces.keys().take(8).cloned().collect();
        c.workpieces.retain(|id,_| keep.contains(id));
        c.config.recipes.get_mut("R3").unwrap().cavity_ids = ["c1","c2","c3","c4"].into_iter().map(str::to_owned).collect();
        let s = execution::initialize(c, "enumerate".into()).unwrap();
        let mut orders = BTreeSet::new();
        enumerate(&s, "AMR-1", TimingContext { accept_ms: 100 }, &mut |p,t| {
            if p.new_batches.len() == 2 && p.movements.len() == 8 && p.new_batches.iter().all(|b| b.batch.members.len() == 4) && plan::validate_plan(&s,&p,TimingContext { accept_ms:100 }).is_ok() {
                orders.insert(t.stops.into_iter().filter_map(|e| match e { Endpoint::Cnc(id) => Some(id), _ => None }).collect::<Vec<_>>());
            }
        });
        assert!(orders.contains(&vec!["CNC-3".to_owned(), "CNC-4".to_owned()]));
        assert!(orders.contains(&vec!["CNC-4".to_owned(), "CNC-3".to_owned()]));
    }
    #[test]
    fn equivalent_ids_are_not_permuted() {
        let c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let s = execution::initialize(c, "fifo".into()).unwrap();
        let index = Inventory::new(&s);
        let jobs = new_jobs(&s, Some("AMR-1"), false, &index);
        let first = jobs.iter().find(|j| j.batch.recipe_id == "R1").unwrap();
        assert_eq!(first.batch.members.iter().map(|m| m.workpiece_id.as_str()).collect::<Vec<_>>(),
            vec!["w001", "w002", "w003", "w004", "w005", "w006"]);
    }
    #[test]
    fn random_full_payload_uses_the_same_generator_and_both_destination_orders() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let keep: Vec<_> = c.workpieces.keys().take(5).cloned().collect();
        c.workpieces.retain(|id,_| keep.contains(id));
        c.config.recipes.get_mut("R3").unwrap().cavity_ids = ["c1","c2","c3","c4"].into_iter().map(str::to_owned).collect();
        let mut s = execution::initialize(c, "random".into()).unwrap();
        execution::admit_workpieces(&mut s, "LA-1", 4, 1, None).unwrap();
        execution::set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
        let ids: Vec<_> = s.workpieces().keys().cloned().collect();
        for (i,id) in ids.iter().enumerate() {
            let source = s.workpieces()[id].location.position().unwrap().clone();
            execution::move_manual_piece(&mut s, "AMR-1", id, &source,
                &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i+1) }).unwrap();
        }
        execution::set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
        let mut orders = BTreeSet::new();
        enumerate(&s, "AMR-1", TimingContext { accept_ms:100 }, &mut |p,t| {
            if p.movements.iter().filter(|m| m.batch_id.is_some()).count() == 8 && p.movements.iter().all(Movement::initially_onboard) &&
                p.new_batches.len() == 2 && p.new_batches.iter().all(|b| ["R2", "R3"].contains(&b.batch.recipe_id.as_str())) &&
                plan::validate_plan(&s,&p,TimingContext { accept_ms:100 }).is_ok() {
                orders.insert(t.stops.into_iter().filter(|e| matches!(e, Endpoint::Cnc(_))).collect::<Vec<_>>());
            }
        });
        assert!(orders.contains(&vec![Endpoint::Cnc("CNC-2".into()), Endpoint::Cnc("CNC-3".into())]));
        assert!(orders.contains(&vec![Endpoint::Cnc("CNC-3".into()), Endpoint::Cnc("CNC-2".into())]));
    }
    #[test]
    fn one_batch_can_collect_from_two_loading_areas_in_either_order() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let keep: Vec<_> = c.workpieces.keys().take(4).cloned().collect();
        c.workpieces.retain(|id,_| keep.contains(id));
        c.config.recipes.retain(|id,_| id == "R1");
        c.config.recipes.get_mut("R1").unwrap().cavity_ids = ["c1","c2","c3","c4"].into_iter().map(str::to_owned).collect();
        c.config.loading_areas.insert("LA-2".into(), LoadingArea { slot_ids: ["t1","t2"].into_iter().map(str::to_owned).collect(), cargo_place_ms:1000 });
        for (id,slot) in [("w003","t1"),("w004","t2")] { c.workpieces.get_mut(id).unwrap().location = Location::known(Position::LoadingSlot { area_id:"LA-2".into(), slot_id:slot.into() }); }
        c.config.amrs.get_mut("AMR-1").unwrap().serves.insert(Endpoint::LoadingArea("LA-2".into()));
        let la1 = Endpoint::LoadingArea("LA-1".into()); let la2 = Endpoint::LoadingArea("LA-2".into()); let cnc = Endpoint::Cnc("CNC-1".into());
        for (source,destination) in [(la1.clone(),la2.clone()),(la2.clone(),la1.clone()),(la2.clone(),cnc.clone()),(cnc.clone(),la2.clone())] {
            c.config.transport_timings.push(TransportTiming { amr_id:"AMR-1".into(), source, destination, travel_ms:1000, pick_ms:1000, place_ms:1000 });
        }
        let s = execution::initialize(c, "two-la".into()).unwrap();
        let mut orders = BTreeSet::new();
        enumerate(&s,"AMR-1",TimingContext { accept_ms:100 },&mut |p,t| {
            if p.movements.len() == 4 && plan::validate_plan(&s,&p,TimingContext { accept_ms:100 }).is_ok() { orders.insert(t.stops); }
        });
        assert!(orders.contains(&vec![la1.clone(),la2.clone(),cnc.clone()]));
        assert!(orders.contains(&vec![la2,la1,cnc]));
    }

    #[test]
    fn all_singletons_survive_top_k_and_bypass_still_forces() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let machine = c.config.cncs["CNC-4"].clone();
        let recipe = c.config.recipes["R4"].clone();
        c.config.cncs.clear(); c.config.recipes.clear(); c.config.transport_timings.clear();
        let la = Endpoint::LoadingArea("LA-1".into());
        c.config.amrs.get_mut("AMR-1").unwrap().serves = [la.clone()].into_iter().collect();
        for n in 0..20 {
            let id = format!("CNC-{n:02}"); let endpoint = Endpoint::Cnc(id.clone());
            c.config.cncs.insert(id.clone(), machine.clone());
            c.config.recipes.insert(format!("R-{n:02}"), Recipe { cnc_id: id, ..recipe.clone() });
            c.config.amrs.get_mut("AMR-1").unwrap().serves.insert(endpoint.clone());
        }
        let endpoints: Vec<_> = c.config.amrs["AMR-1"].serves.iter().cloned().collect();
        for from in &endpoints { for to in &endpoints { if from != to {
            c.config.transport_timings.push(TransportTiming { amr_id: "AMR-1".into(), source: from.clone(), destination: to.clone(), travel_ms: 1000, pick_ms: 100, place_ms: 100 });
        } } }
        let s = execution::initialize(c, "twenty".into()).unwrap();
        let index = Inventory::new(&s);
        let mut memory = SchedulerMemory::new(&s);
        // Give this demand a real episode through evaluation, then force bypass.
        let evaluated = evaluate(&s, &memory, &SchedulingPass::new(&s), TimingContext { accept_ms: 100 }).unwrap();
        memory = evaluated.memory;
        for w in &mut memory.waiting { w.bypass_count = 2; }
        let mut stats = SearchStats::default();
        let mut dp = plan::DpCache::default();
        let mut singletons = BTreeSet::new();
        enumerate_amr(&s, "AMR-1", TimingContext { accept_ms: 100 }, &index, &memory, &mut dp, &mut stats, &mut |p, _| {
            if p.new_batches.len() == 1 { singletons.insert(s.config().recipes[&p.new_batches[0].batch.recipe_id].cnc_id.clone()); }
        });
        assert_eq!(singletons.len(), 20);
        assert_eq!(stats.shortlist, TOP_K as u64);
        assert_eq!(stats.omitted, 8);
        let forced = evaluate(&s, &memory, &SchedulingPass::new(&s), TimingContext { accept_ms: 100 }).unwrap();
        assert!(forced.trace.candidates.iter().any(|p| Some(&p.candidate_id) == forced.trace.selected_candidate_id.as_ref() && p.bypass_forced));
    }

    #[test]
    fn two_la_visits_can_transport_more_than_peak_payload() {
        let c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let s = execution::initialize(c, "peak".into()).unwrap();
        let mut found = false;
        enumerate(&s, "AMR-1", TimingContext { accept_ms: 100 }, &mut |p, t| {
            if p.movements.len() > s.config().amrs["AMR-1"].slot_ids.len() {
                assert!(plan::validate_plan(&s, &p, TimingContext { accept_ms: 100 }).is_ok());
                assert_eq!(t.stops.iter().filter(|e| matches!(e, Endpoint::LoadingArea(_))).count(), 2);
                assert_eq!(plan::useful_transport_rounds(p.direction, &p.movements, &p.steps).unwrap(), 2);
                found = true;
            }
        });
        assert!(found);
    }

    #[test]
    fn worker_preview_has_no_pick_time_and_cannot_be_committed() {
        let mut c = crate::parse_configuration(include_str!("../../../config/default.json")).unwrap();
        let ids: BTreeSet<_> = c.workpieces.keys().take(8).cloned().collect();
        c.workpieces.retain(|id, _| ids.contains(id));
        let mut s = execution::initialize(c, "preview-only".into()).unwrap();
        execution::set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
        for i in 1..=3 {
            let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
            execution::move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{i}") }).unwrap();
        }
        let index = Inventory::new(&s);
        let job = new_jobs(&s, Some("AMR-1"), false, &index).into_iter().find(|j| j.batch.recipe_id == "R4").unwrap();
        let stops = [Endpoint::Cnc("CNC-4".into()), Endpoint::LoadingArea("LA-1".into())];
        let p = construct(&s, "AMR-1", &[job], &stops, &index, CargoPolicy::Conditional, true).unwrap();
        plan::validate_fill_claims_cached(&s, &p, &mut plan::DpCache::default()).unwrap();
        let t = plan::fill_timeline_cached(&s, &p, TimingContext { accept_ms: 100 }, &index.timeline).unwrap();
        assert_eq!(t.duration_ms, 16_800);
        assert_eq!(t.stops, stops);
        assert_eq!(plan::departure_useful(&p), 4);
        let before = format!("{s:?}");
        assert!(execution::prepare_plan(&mut s, "cannot-commit-preview", &p, TimingContext { accept_ms: 100 }).is_err());
        assert_eq!(format!("{s:?}"), before);
    }

}
