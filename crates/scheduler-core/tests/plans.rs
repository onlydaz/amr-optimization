//! Written for the user to run; no test/build has been executed during implementation.
use scheduler_core::{*, aging::{self, SchedulerMemory}, decision::DemandKey, plan::{self, TimingContext}, scheduler::{self, ProposalAction, SchedulingPass}};

fn configuration(quantity: usize) -> Configuration {
    let mut c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let keep: Vec<_> = c.workpieces.keys().take(quantity).cloned().collect();
    c.workpieces.retain(|id, _| keep.contains(id)); c
}

#[test]
fn legacy_configuration_migrates_only_known_fields() {
    let mut value: serde_json::Value = serde_json::from_str(include_str!("../../../config/default.json")).unwrap();
    value["schema_version"] = 2.into(); value["simulation"]["max_business_wait_ms"] = 30000.into();
    value["config"]["amrs"]["AMR-1"].as_object_mut().unwrap().remove("allow_mixed_payload");
    let source = serde_json::to_string(&value).unwrap();
    let migrated = parse_configuration(&source).unwrap();
    assert_eq!(migrated.schema_version, 3); assert!(migrated.config.amrs["AMR-1"].allow_mixed_payload);
    value["simulation"]["unknown_policy"] = true.into();
    assert!(parse_configuration(&serde_json::to_string(&value).unwrap()).is_err());
}

fn timing() -> TimingContext { TimingContext { accept_ms: 100 } }
fn evaluate(s: &State, memory: &SchedulerMemory) -> scheduler::Evaluation {
    scheduler::evaluate(s, memory, &SchedulingPass::new(s), timing()).unwrap()
}
fn loading_readiness(s: &State) -> scheduler_core::decision::LoadReadiness {
    evaluate(s, &SchedulerMemory::new(s)).trace.load_readiness.get("AMR-1").cloned().unwrap_or_default()
}

fn planned(s: &State, recipe: &str, ids: &[&str], id: &str) -> PlannedBatch {
    let r = &s.config().recipes[recipe];
    PlannedBatch { batch_id: id.into(), batch: Batch { recipe_id: recipe.into(), lot_id: s.workpieces()[ids[0]].lot_id.clone(), operation_index: 0, phase: BatchPhase::Loading,
        members: ids.iter().zip(&r.cavity_ids).map(|(id, cavity)| BatchMember { workpiece_id: (*id).into(), cavity_id: cavity.clone(), return_slot: s.workpieces()[*id].location.position().unwrap().clone() }).collect() } }
}
fn feedback(s: &mut State, id: &str, f: Feedback) {
    let run_id = s.run_id().to_owned();
    apply_feedback(s, FeedbackEnvelope { run_id, event_id: id.into(), feedback: f }).unwrap();
}

fn finish_transport(s: &mut State, p: &TransportPlan, task: &str, mut observed: impl FnMut(&State, &TransportStep)) {
    mark_sent(s, task).unwrap();
    let accepted_at = s.now_ms()+100;
    advance_clock(s, accepted_at).unwrap();
    feedback(s, &format!("{task}-ack"), Feedback::Accepted { task_id: task.into() });
    for (i, step) in p.steps.iter().enumerate() {
        let m = p.movements.iter().find(|m| m.workpiece_id == step.workpiece_id).unwrap();
        let endpoint = plan::step_endpoint(m, step.placing).unwrap();
        let from = s.amrs()[&p.amr_id].endpoint.clone().unwrap();
        let loaded = s.workpieces().values().any(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == &p.amr_id));
        let travel = plan::travel_ms(s, &p.amr_id, &from, &endpoint, loaded).unwrap();
        let arrival = s.now_ms()+travel; advance_clock(s, arrival).unwrap(); confirm_arrival(s, &p.amr_id, endpoint).unwrap();
        let due = s.now_ms()+plan::rounded(if step.placing { m.place_ms } else { m.pick_ms }, 100).unwrap();
        advance_clock(s, due).unwrap();
        feedback(s, &format!("{task}-step-{i}"), if step.placing { Feedback::Placed { task_id: task.into(), workpiece_id: m.workpiece_id.clone() } } else { Feedback::Picked { task_id: task.into(), workpiece_id: m.workpiece_id.clone() } });
        observed(s, step);
    }
    if let Some(endpoint) = &p.return_to {
        let from = s.amrs()[&p.amr_id].endpoint.clone().unwrap();
        let loaded = s.workpieces().values().any(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == &p.amr_id));
        let due = s.now_ms() + plan::travel_ms(s, &p.amr_id, &from, endpoint, loaded).unwrap();
        advance_clock(s, due).unwrap(); confirm_arrival(s, &p.amr_id, endpoint.clone()).unwrap();
    }
    feedback(s, &format!("{task}-done"), Feedback::TransportCompleted { task_id: task.into() });
}


#[test]
fn per_workpiece_release_survives_next_op_before_old_batch_closes() {
    for mode in [LoadingMode::Auto, LoadingMode::Manual] {
        let (mut s, old, ids) = manual_waiting_with_completed_op1(true);
        set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
        let original = transport_proposal(&s);
        assert_eq!(original.direction, Direction::Unload);
        let history = s.batches()[&old].members.clone();
        let mut partial = original.clone();
        partial.movements.retain(|m| ids[..4].contains(&m.workpiece_id));
        partial.steps.retain(|step| ids[..4].contains(&step.workpiece_id));
        partial.return_to = None;
        prepare_plan(&mut s, "release-four", &partial, timing()).unwrap();
        finish_transport(&mut s, &partial, "release-four", |state, step| {
            if step.placing {
                // Release is visible before TransportCompleted, not just after the trip.
                assert!(state.batch_for_workpiece(&step.workpiece_id).is_none());
            }
        });
        assert_eq!(s.batches()[&old].phase, BatchPhase::Unloading);
        assert!(s.batch_for_workpiece(&ids[4]).is_some());
        let released_at = s.member_released_at(&old, &ids[0]).unwrap();
        let source = history[0].return_slot.clone();
        assert!(s.return_slot_owner(&source).is_none());
        set_loading_mode(&mut s, mode).unwrap();
        if mode == LoadingMode::Manual {
            for (i, id) in ids[..4].iter().enumerate() {
                let from = s.workpieces()[id].location.position().unwrap().clone();
                move_manual_piece(&mut s, "AMR-1", id, &from,
                    &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i+1) }).unwrap();
            }
        }
        let load = transport_proposal(&s);
        assert_eq!(load.direction, Direction::Load);
        assert_eq!(load.movements.len(), 4);
        let new = load.new_batches[0].batch_id.clone();
        assert_eq!(load.new_batches[0].batch.recipe_id, "R2");
        prepare_plan(&mut s, "next-op-load", &load, timing()).unwrap();
        assert_eq!(s.batch_for_workpiece(&ids[0]).unwrap().0, &new);
        assert_eq!(s.return_slot_owner(&source), Some(&new));
        assert!(scheduler_core::execution::plan_batch(&s, "R2", &ids[..4]).is_err());
        finish_transport(&mut s, &load, "next-op-load", |_, _| {});
        prepare_start(&mut s, &new, "next-op-cycle").unwrap();
        mark_sent(&mut s, "next-op-cycle").unwrap();
        feedback(&mut s, "next-op-ack", Feedback::Accepted { task_id: "next-op-cycle".into() });
        feedback(&mut s, "next-op-start", Feedback::CycleStarted { task_id: "next-op-cycle".into() });
        let due = s.now_ms() + 60000;
        advance_clock(&mut s, due).unwrap();
        feedback(&mut s, "next-op-end", Feedback::CycleCompleted { batch_id: new.clone(), start_task_id: "next-op-cycle".into() });
        // OP2 sets current quality Pending; historical OP1 release must stay true.
        assert_eq!(s.workpieces()[&ids[0]].quality, Quality::Pending);
        assert_eq!(s.member_released_at(&old, &ids[0]), Some(released_at));
        for id in &ids[..4] {
            feedback(&mut s, &format!("next-op-ok-{id}"), Feedback::QualityReported {
                batch_id: new.clone(), workpiece_id: id.clone(), quality: Quality::Ok });
        }
        assert_eq!(s.workpieces()[&ids[0]].next_operation, 2);
        let mut rest = original;
        rest.movements.retain(|m| ids[4..].contains(&m.workpiece_id));
        rest.steps.retain(|step| ids[4..].contains(&step.workpiece_id));
        rest.return_to = (mode == LoadingMode::Manual).then(|| Endpoint::LoadingArea("LA-1".into()));
        prepare_plan(&mut s, "old-rest", &rest, timing()).unwrap();
        finish_transport(&mut s, &rest, "old-rest", |_, _| {});
        assert_eq!(s.batches()[&old].phase, BatchPhase::Closed);
        assert_eq!(s.batches()[&old].members, history);
        assert_eq!(s.batch_for_workpiece(&ids[0]).unwrap().0, &new);
        assert!(matches!(s.workpieces()[&ids[0]].location.position(), Some(Position::CncCavity { cnc_id, .. }) if cnc_id == "CNC-2"));
        validate_state(&s).unwrap();
    }
}

#[test]
fn per_workpiece_release_preserves_placed_segments_during_reconciliation() {
    let (mut s, batch, ids) = manual_waiting_with_completed_op1(true);
    set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
    let unload = transport_proposal(&s);
    prepare_plan(&mut s, "partial-unknown", &unload, timing()).unwrap();
    mark_sent(&mut s, "partial-unknown").unwrap();
    feedback(&mut s, "partial-ack", Feedback::Accepted { task_id: "partial-unknown".into() });
    let mut placed = 0;
    for (i, step) in unload.steps.iter().enumerate() {
        let movement = unload.movements.iter().find(|m| m.workpiece_id == step.workpiece_id).unwrap();
        confirm_arrival(&mut s, "AMR-1", plan::step_endpoint(movement, step.placing).unwrap()).unwrap();
        feedback(&mut s, &format!("partial-step-{i}"), if step.placing {
            Feedback::Placed { task_id: "partial-unknown".into(), workpiece_id: step.workpiece_id.clone() }
        } else { Feedback::Picked { task_id: "partial-unknown".into(), workpiece_id: step.workpiece_id.clone() } });
        if step.placing { placed += 1; }
        if placed == 4 { break; }
    }
    let release = s.member_released_at(&batch, &ids[0]).unwrap();
    mark_unknown(&mut s, "partial-unknown", "remaining payload uncertain").unwrap();
    assert!(s.batch_for_workpiece(&ids[0]).is_none());
    assert!(s.workpieces()[&ids[0]].location.position().is_some());
    assert!(matches!(s.workpieces()[&ids[4]].location, Location::Unknown { .. }));
    let positions = unload.movements.iter().filter(|m| ids[4..].contains(&m.workpiece_id))
        .map(|m| (m.workpiece_id.clone(), m.destination.clone())).collect();
    reconcile_transport(&mut s, "partial-unknown", positions, TransportResolution::Completed, "confirmed remaining returns").unwrap();
    assert_eq!(s.member_released_at(&batch, &ids[0]), Some(release));
    assert!(s.member_released_at(&batch, &ids[4]).is_some());
    assert_eq!(s.batches()[&batch].phase, BatchPhase::Closed);
    validate_state(&s).unwrap();
}

#[test]
fn per_workpiece_release_waits_for_matching_ok_and_survives_hold() {
    let (mut s, batch, ids) = completed_op1_for_release(true, 1000, false);
    set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
    let mut partial = transport_proposal(&s);
    partial.movements.retain(|m| ids[..4].contains(&m.workpiece_id));
    partial.steps.retain(|step| ids[..4].contains(&step.workpiece_id));
    partial.return_to = None;
    prepare_plan(&mut s, "pending-return", &partial, timing()).unwrap();
    finish_transport(&mut s, &partial, "pending-return", |_, _| {});
    assert!(s.unload_returned_at(&batch, &ids[0]).is_some());
    assert!(s.member_released_at(&batch, &ids[0]).is_none());
    assert_eq!(s.batch_for_workpiece(&ids[0]).unwrap().0, &batch);
    feedback(&mut s, "late-ok", Feedback::QualityReported {
        batch_id: batch.clone(), workpiece_id: ids[0].clone(), quality: Quality::Ok });
    let release = s.member_released_at(&batch, &ids[0]).unwrap();
    assert!(s.batch_for_workpiece(&ids[0]).is_none());
    assert!(s.member_released_at(&batch, &ids[1]).is_none());
    hold_workpiece(&mut s, &ids[0], "hold after successful OP1 return").unwrap();
    assert_eq!(s.member_released_at(&batch, &ids[0]), Some(release));
    assert!(s.batch_for_workpiece(&ids[0]).is_none());
    assert_eq!(s.batches()[&batch].phase, BatchPhase::Unloading);
    validate_state(&s).unwrap();
}

#[test]
fn whole_plan_dp_blocks_four_plus_four_from_ten() {
    let mut c = configuration(10);
    c.config.recipes.get_mut("R1").unwrap().cavity_ids = ["c1", "c2", "c3", "c4"].into_iter().map(str::to_owned).collect();
    let s = initialize(c, "dp".into()).unwrap();
    let a = planned(&s, "R1", &["w001","w002","w003","w004"], "a");
    let b = planned(&s, "R4", &["w005","w006","w007","w008"], "b");
    assert!(plan::validate_dp(&s, std::slice::from_ref(&a)).is_ok());
    assert!(plan::validate_dp(&s, &[a,b]).is_err());
    assert_eq!(plan::minimum_remainder(7, &[4,6]), 1);
}

#[test]
fn manual_payload_keeps_home_claims_and_never_invents_pick_feedback() {
    let mut s = initialize(configuration(24), "manual".into()).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    for i in 1..=6 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{i}") }).unwrap();
    }
    let revision = s.revision();
    assert!(admit_workpieces(&mut s, "LA-1", 7, 0, None).is_err());
    assert_eq!(revision, s.revision());
    assert!(evaluate(&s, &SchedulerMemory::new(&s)).proposal.is_none());
    set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("expected transport") };
    assert!(p.movements.iter().all(Movement::initially_onboard));
    assert!(p.steps.iter().all(|v| v.placing));
    assert_eq!(s.cargo_origins().len(), 6);
}

#[test]
fn manual_partial_batch_is_refilled_by_the_worker_and_return_time_matches_execution() {
    let mut c = configuration(4);
    c.config.recipes.retain(|id, _| id == "R4");
    c.config.amrs.get_mut("AMR-1").unwrap().slot_ids = ["a1", "a2"].into_iter().map(str::to_owned).collect();
    let mut s = initialize(c, "manual-partial".into()).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    for (id, slot) in [("w001", "a1"), ("w002", "a2")] {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: slot.into() }).unwrap();
    }
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("transport") };
    assert_eq!(p.new_batches[0].batch.members.len(), 4);
    assert_eq!(p.movements.len(), 2);
    assert!(p.movements.iter().all(Movement::initially_onboard));
    let estimated = plan::validate_plan(&s, &p, timing()).unwrap();
    assert_eq!(estimated.stops.last(), p.return_to.as_ref());
    prepare_plan(&mut s, "first", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "first", |_, _| {});
    assert_eq!(s.now_ms(), estimated.duration_ms);
    assert_eq!(s.amrs()["AMR-1"].endpoint, Some(Endpoint::LoadingArea("LA-1".into())));
    assert!(loading_readiness(&s).waiting);
    for (id, slot) in [("w003", "a1"), ("w004", "a2")] {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: slot.into() }).unwrap();
    }
    let next = evaluate(&s, &e.memory);
    let p = match next.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("continuation") };
    assert!(p.new_batches.is_empty());
    assert!(p.movements.iter().all(Movement::initially_onboard));
    prepare_plan(&mut s, "second", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "second", |_, _| {});
    assert_eq!(s.batches().values().next().unwrap().phase, BatchPhase::ReadyToStart);
    validate_state(&s).unwrap();
}

#[test]
fn manual_empty_carrier_at_cnc_gets_an_explicit_return_plan_without_a_pickup() {
    let mut s = initialize(configuration(4), "return".into()).unwrap();
    confirm_arrival(&mut s, "AMR-1", Endpoint::Cnc("CNC-1".into())).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let p = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("return") };
    assert!(p.movements.is_empty()); assert!(p.steps.is_empty()); assert!(p.return_to.is_some());
    let timeline = plan::validate_plan(&s, &p, timing()).unwrap();
    prepare_plan(&mut s, "return", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "return", |_, _| {});
    assert_eq!(s.now_ms(), timeline.duration_ms);
    assert!(s.workpieces().values().all(|w| matches!(w.location.position(), Some(Position::LoadingSlot { .. }))));
}

#[test]
fn bypass_counts_commits_not_ticks_and_survives_material_transfer() {
    let mut s = initialize(configuration(24), "bypass".into()).unwrap();
    let mut memory = evaluate(&s, &SchedulerMemory::new(&s)).memory;
    let key = DemandKey::Material { lot_id: "LOT-1".into(), operation_index: 0 };
    advance_clock(&mut s, 1000).unwrap();
    memory = aging::advance_time(&s, &memory).unwrap();
    assert_eq!(memory.waiting.iter().find(|w| w.demand == key).unwrap().bypass_count, 0);
    memory = aging::committed(&memory, s.revision()+1, std::slice::from_ref(&key), &[], &[]).unwrap();
    memory = aging::committed(&memory, s.revision()+2, std::slice::from_ref(&key), &[], &[]).unwrap();
    let to = DemandKey::BatchTransport { batch_id: "partial".into(), direction: Direction::Load };
    aging::transfer(&mut memory, &[(key, to.clone())]);
    assert_eq!(memory.waiting.iter().find(|w| w.demand == to).unwrap().bypass_count, 2);
    assert!(aging::committed(&memory, s.revision()+2, &[], &[], &[]).is_err());
}

#[test]
fn bypass_is_forced_at_exactly_two_times_unique_demands() {
    let s = initialize(configuration(6), "threshold".into()).unwrap();
    let mut memory = evaluate(&s, &SchedulerMemory::new(&s)).memory;
    for w in &mut memory.waiting { w.bypass_count = 2; }
    let e = evaluate(&s, &memory);
    assert_eq!(e.trace.bypass_threshold, 2);
    let selected = e.trace.candidates.iter().find(|p| Some(&p.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
    assert!(selected.bypass_forced);
}

#[test]
fn cleanup_remains_available_for_its_amr_while_another_amr_can_produce() {
    let mut c = configuration(24);
    c.config.models.insert("OTHER".into(), Model { routing: vec!["OTHER-OP".into()] });
    let amr = c.config.amrs["AMR-1"].clone(); c.config.amrs.insert("AMR-2".into(), amr);
    let other_timings: Vec<_> = c.config.transport_timings.iter().cloned().map(|mut t| { t.amr_id = "AMR-2".into(); t }).collect();
    c.config.transport_timings.extend(other_timings);
    c.config.amrs.get_mut("AMR-1").unwrap().serves.retain(|e| match e { Endpoint::LoadingArea(_) => true, Endpoint::Cnc(id) => id == "CNC-2" });
    // Keep only this carrier's LA ↔ CNC-2 routes; the other carrier keeps all.
    let serves = c.config.amrs["AMR-1"].serves.clone();
    c.config.transport_timings.retain(|t| t.amr_id != "AMR-1" || serves.contains(&t.source) && serves.contains(&t.destination));
    let mut s = initialize(c, "cleanup".into()).unwrap();
    admit_workpieces(&mut s, "LA-1", 1, 0, Some("OTHER")).unwrap();
    let id = s.workpieces().keys().find(|id| id.starts_with("w-in-")).unwrap().clone();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let source = s.workpieces()[&id].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a1".into() }).unwrap();
    set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert!(e.trace.candidates.iter().any(|p| p.amr_id == "AMR-1" && p.services.is_empty()));
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("transport") };
    assert_eq!(p.amr_id, "AMR-2");
    prepare_plan(&mut s, "production", &p, timing()).unwrap();
    let cleanup = match evaluate(&s, &e.memory).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("cleanup") };
    assert_eq!(cleanup.amr_id, "AMR-1");
    assert!(cleanup.movements.iter().all(|m| m.batch_id.is_none()));
}

#[test]
fn change_program_is_proposed_even_when_every_amr_is_busy() {
    let mut c = configuration(24);
    c.config.programs.insert("ALT".into(), Program { revision: "r1".into() });
    c.config.recipes.get_mut("R1").unwrap().program_id = "ALT".into();
    c.config.cncs.get_mut("CNC-1").unwrap().program_changes.push(ProgramChange { from_program: "P1".into(), to_program: "ALT".into(), duration_ms: 500 });
    let mut s = initialize(c, "setup".into()).unwrap();
    set_amr_busy(&mut s, "AMR-1", true).unwrap();
    assert!(matches!(evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action, ProposalAction::ChangeProgram { .. }));
}

#[test]
fn execution_timeline_matches_rounded_estimate_and_duplicate_feedback_is_idempotent() {
    let mut c = configuration(6);
    c.config.recipes.retain(|id,_| id == "R1");
    for t in &mut c.config.transport_timings { t.pick_ms = 151; t.place_ms = 251; t.travel_ms = 1051; }
    let mut s = initialize(c, "timeline".into()).unwrap();
    let p = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("transport") };
    let estimated = plan::validate_plan(&s, &p, timing()).unwrap();
    prepare_plan(&mut s, "task", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "task", |_,_| {});
    assert_eq!(s.now_ms(), estimated.duration_ms);
    let duplicate = FeedbackEnvelope { run_id: s.run_id().into(), event_id: "task-done".into(), feedback: Feedback::TransportCompleted { task_id: "task".into() } };
    assert_eq!(apply_feedback(&mut s, duplicate).unwrap(), ApplyOutcome::Duplicate);
    validate_state(&s).unwrap();
}

#[test]
fn mixed_payload_disabled_rolls_back_a_different_operation() {
    let mut c = configuration(1); c.config.amrs.get_mut("AMR-1").unwrap().allow_mixed_payload = false;
    let mut s = initialize(c, "mix".into()).unwrap();
    admit_workpieces(&mut s, "LA-1", 1, 1, None).unwrap();
    let other = s.workpieces().keys().find(|id| id.starts_with("w-in-")).unwrap().clone();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let source = s.workpieces()["w001"].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", "w001", &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a1".into() }).unwrap();
    let source = s.workpieces()[&other].location.position().unwrap().clone(); let revision = s.revision();
    assert!(move_manual_piece(&mut s, "AMR-1", &other, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a2".into() }).is_err());
    assert_eq!(s.revision(), revision); assert_eq!(s.workpieces()[&other].location.position(), Some(&source));
}

#[test]
fn partial_trips_keep_the_demand_key_counter_and_one_benefit_budget() {
    let mut c = configuration(6); c.config.recipes.retain(|id,_| id == "R1");
    c.config.amrs.get_mut("AMR-1").unwrap().slot_ids.retain(|id| ["a1","a2","a3","a4"].contains(&id.as_str()));
    let mut s = initialize(c, "partial".into()).unwrap();
    let mut memory = evaluate(&s, &SchedulerMemory::new(&s)).memory;
    memory.waiting[0].bypass_count = 2;
    let first = evaluate(&s, &memory);
    let first_trace = first.trace.candidates.iter().find(|p| Some(&p.candidate_id) == first.trace.selected_candidate_id.as_ref()).unwrap();
    let first_benefit = first_trace.total_benefit;
    assert!(!first_trace.services[0].direction_complete);
    let proposal = first.proposal.unwrap();
    let p = match &proposal.action { ProposalAction::Transport { plan } => plan.clone(), _ => panic!("transport") };
    let child = DemandKey::BatchTransport { batch_id: p.new_batches[0].batch_id.clone(), direction: Direction::Load };
    prepare_plan(&mut s, "partial-1", &p, timing()).unwrap();
    memory = aging::committed(&first.memory, s.revision(), &proposal.eligible, &proposal.served, &[(proposal.served[0].clone(), child.clone())]).unwrap();
    memory = scheduler::observe(&s, &memory).unwrap();
    finish_transport(&mut s, &p, "partial-1", |_,_| {});
    memory = scheduler::observe(&s, &memory).unwrap();
    assert_eq!(memory.waiting.iter().find(|r| r.demand == child).unwrap().bypass_count, 2);
    let second = evaluate(&s, &memory);
    let second_trace = second.trace.candidates.iter().find(|p| Some(&p.candidate_id) == second.trace.selected_candidate_id.as_ref()).unwrap();
    assert!(second_trace.services[0].direction_complete);
    assert!((first_benefit + second_trace.total_benefit - 1.0).abs() < 1e-12);
    assert!(second.proposal.as_ref().unwrap().served.contains(&child));
}

#[test]
fn unload_releases_cnc_only_after_return_placements() {
    let mut c = configuration(6); c.config.recipes.retain(|id,_| id == "R1");
    let mut s = initialize(c, "unload".into()).unwrap();
    let load = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("load") };
    let batch = load.new_batches[0].batch_id.clone();
    prepare_plan(&mut s, "load", &load, timing()).unwrap(); finish_transport(&mut s, &load, "load", |_,_| {});
    prepare_start(&mut s, &batch, "cycle").unwrap(); mark_sent(&mut s, "cycle").unwrap();
    feedback(&mut s, "cycle-ack", Feedback::Accepted { task_id: "cycle".into() });
    feedback(&mut s, "cycle-start", Feedback::CycleStarted { task_id: "cycle".into() });
    let completed_at = s.now_ms()+60000; advance_clock(&mut s, completed_at).unwrap();
    feedback(&mut s, "cycle-end", Feedback::CycleCompleted { batch_id: batch.clone(), start_task_id: "cycle".into() });
    let ids: Vec<_> = s.batches()[&batch].members.iter().map(|m| m.workpiece_id.clone()).collect();
    for id in ids { feedback(&mut s, &format!("quality-{id}"), Feedback::QualityReported { batch_id: batch.clone(), workpiece_id: id, quality: Quality::Ok }); }
    let unload = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("unload") };
    assert_eq!(unload.direction, Direction::Unload);
    prepare_plan(&mut s, "unload", &unload, timing()).unwrap();
    finish_transport(&mut s, &unload, "unload", |s, step| {
        if !step.placing { assert_ne!(s.cncs()["CNC-1"].production, ProductionState::Ready); }
    });
    assert_eq!(s.batches()[&batch].phase, BatchPhase::Closed);
    assert_eq!(s.cncs()["CNC-1"].production, ProductionState::Ready);
}


#[test]
fn dp_blocks_six_from_eight_but_accepts_existing_remainder() {
    let s = initialize(configuration(8), "dp-eight".into()).unwrap();
    let batch = planned(&s, "R1", &["w001", "w002", "w003", "w004", "w005", "w006"], "six");
    assert!(plan::validate_dp(&s, &[batch]).is_err());
    let s = initialize(configuration(7), "dp-seven".into()).unwrap();
    let batch = planned(&s, "R1", &["w001", "w002", "w003", "w004", "w005", "w006"], "six");
    assert!(plan::validate_dp(&s, &[batch]).is_ok());
}

#[test]
fn manual_full_payload_with_no_matching_recipe_has_an_explicit_reason() {
    let mut c = configuration(9);
    c.config.recipes.retain(|_, r| r.operation_id == "OP2");
    let mut s = initialize(c, "full-blocked".into()).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    for i in 1..=9 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{i}") }).unwrap();
    }
    assert!(!loading_readiness(&s).waiting);
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert!(e.trace.stop_reasons.iter().any(|r| r.subject_id.as_deref() == Some("AMR-1") && r.detail.contains("9/9")));
    assert!(e.trace.resource_rejections.iter().any(|r| r.explanations.iter().any(|e| e.code == decision::ReasonCode::OperationUnsupported)));
    // Cleanup is allowed, but cannot invent a new production batch.
    if let Some(p) = e.proposal {
        if let ProposalAction::Transport { plan } = p.action { assert!(plan.new_batches.is_empty()); }
    }
}

#[test]
fn proposal_revalidation_detects_revision_change_without_changing_claims() {
    let mut s = initialize(configuration(24), "revision".into()).unwrap();
    let proposal = evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap();
    advance_clock(&mut s, 100).unwrap();
    assert!(scheduler::revalidate_proposal(&s, &proposal, timing()).is_err());
    assert!(s.tasks().is_empty()); assert!(s.batches().is_empty());
}


#[test]
fn manual_nine_mixed_operation_pieces_dispatch_without_automatic_la_pickups() {
    let mut s = initialize(configuration(5), "random-nine".into()).unwrap();
    admit_workpieces(&mut s, "LA-1", 4, 1, None).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let ids: Vec<_> = s.workpieces().keys().cloned().collect();
    for (i, id) in ids.iter().enumerate() {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", 9-i) }).unwrap();
    }
    assert!(!loading_readiness(&s).waiting);
    let evaluation = evaluate(&s, &SchedulerMemory::new(&s));
    let selected = evaluation.trace.candidates.iter().find(|p| Some(&p.candidate_id) == evaluation.trace.selected_candidate_id.as_ref()).unwrap();
    assert!(!selected.services.is_empty());
    let p = match evaluation.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("production transport") };
    assert!(p.return_to.is_some());
    assert!(p.movements.iter().all(Movement::initially_onboard));
    assert!(p.steps.iter().all(|step| step.placing));
    for b in &p.new_batches { assert_eq!(b.batch.members.len(), s.config().recipes[&b.batch.recipe_id].cavity_ids.len()); }
    assert!(plan::validate_plan(&s, &p, timing()).is_ok());
}

#[test]
fn manual_default_recipes_can_deliver_five_op1_plus_four_op2_from_real_payload() {
    let mut c = configuration(20);
    // Keep default capacities/recipes, make the extra CNC stop inexpensive so
    // this regression checks useful-load selection inside the efficiency floor.
    for route in &mut c.config.transport_timings {
        route.pick_ms = 1; route.place_ms = 1;
        if matches!(route.source, Endpoint::Cnc(_)) && matches!(route.destination, Endpoint::Cnc(_)) { route.travel_ms = 1; }
    }
    let mut s = initialize(c, "manual-useful-nine".into()).unwrap();
    admit_workpieces(&mut s, "LA-1", 4, 1, None).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let mut ids: Vec<_> = s.workpieces().iter().filter(|(_, w)| w.next_operation == 0).take(5).map(|(id, _)| id.clone()).collect();
    ids.extend(s.workpieces().iter().filter(|(_, w)| w.next_operation == 1).map(|(id, _)| id.clone()));
    for (i, id) in ids.iter().enumerate() {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", 9-i) }).unwrap();
    }
    let evaluation = evaluate(&s, &SchedulerMemory::new(&s));
    let winner = evaluation.trace.candidates.iter().find(|c| Some(&c.candidate_id) == evaluation.trace.selected_candidate_id.as_ref()).unwrap();
    assert_eq!(winner.within_efficiency_budget, Some(true));
    assert!(winner.plan.movements.iter().all(Movement::initially_onboard));
    assert!(winner.plan.steps.iter().all(|step| step.placing));
    assert!(winner.plan.return_to.is_some());
    assert_eq!(winner.useful_deliveries, ids.len());
    assert_eq!(winner.transport_rounds, 1);
    assert_eq!(winner.useful_per_round, Some(ids.len() as f64));
    assert_eq!(winner.loose_returns, 0);
    plan::validate_plan(&s, &winner.plan, timing()).unwrap();
}

#[test]
fn second_carrier_claim_cannot_commit_the_same_plan_and_failure_is_atomic() {
    let mut s = initialize(configuration(24), "claims".into()).unwrap();
    let p = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("production") };
    prepare_plan(&mut s, "first-claim", &p, timing()).unwrap();
    let revision = s.revision(); let batches = s.batches().clone();
    assert!(prepare_plan(&mut s, "duplicate-claim", &p, timing()).is_err());
    assert_eq!(s.revision(), revision); assert_eq!(s.batches(), &batches);
    assert_eq!(s.tasks().len(), 1);
}

#[test]
fn absolute_deadline_and_duration_overflow_reject_dispatch() {
    assert!(plan::rounded(u64::MAX, 100).is_err());
    assert!(plan::add_time(u64::MAX-1, 2).is_err());
    let mut s = initialize(configuration(6), "overflow".into()).unwrap();
    advance_clock(&mut s, u64::MAX-1).unwrap();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert!(e.proposal.is_none());
    assert!(e.trace.rejected_plans.keys().any(|why| why.contains("overflow")));
}


// Completed OP1 remains on CNC-1; raw stock is still available at LA, so a
// Manual carrier there is deliberately not ready for a LOAD departure.
fn manual_waiting_with_completed_op1(mixed: bool) -> (State, Id, Vec<Id>) {
    manual_waiting_with_completed_op1_with_loading_cost(mixed, 1000)
}

fn manual_waiting_with_completed_op1_with_loading_cost(mixed: bool, cargo_place_ms: Millis) -> (State, Id, Vec<Id>) {
    completed_op1_for_release(mixed, cargo_place_ms, true)
}

fn completed_op1_for_release(mixed: bool, cargo_place_ms: Millis, report_ok: bool) -> (State, Id, Vec<Id>) {
    let mut c = configuration(24);
    c.config.loading_areas.get_mut("LA-1").unwrap().cargo_place_ms = cargo_place_ms;
    c.config.recipes.retain(|id, _| id == "R1" || id == "R2");
    c.config.amrs.get_mut("AMR-1").unwrap().allow_mixed_payload = mixed;
    let mut s = initialize(c, "manual-unload".into()).unwrap();
    let p = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action {
        ProposalAction::Transport { plan } => plan, _ => panic!("OP1 LOAD"),
    };
    let batch = p.new_batches[0].batch_id.clone();
    prepare_plan(&mut s, "op1-load", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "op1-load", |_, _| {});
    prepare_start(&mut s, &batch, "op1-cycle").unwrap(); mark_sent(&mut s, "op1-cycle").unwrap();
    feedback(&mut s, "op1-ack", Feedback::Accepted { task_id: "op1-cycle".into() });
    feedback(&mut s, "op1-start", Feedback::CycleStarted { task_id: "op1-cycle".into() });
    let due = s.now_ms()+60000; advance_clock(&mut s, due).unwrap();
    feedback(&mut s, "op1-done", Feedback::CycleCompleted { batch_id: batch.clone(), start_task_id: "op1-cycle".into() });
    let ids: Vec<_> = s.batches()[&batch].members.iter().map(|m| m.workpiece_id.clone()).collect();
    if report_ok {
        for id in &ids {
            feedback(&mut s, &format!("op1-ok-{id}"), Feedback::QualityReported { batch_id: batch.clone(), workpiece_id: id.clone(), quality: Quality::Ok });
        }
    }
    confirm_arrival(&mut s, "AMR-1", Endpoint::LoadingArea("LA-1".into())).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    assert_eq!(loading_readiness(&s).q_now, 0);
    assert_eq!(s.cncs()["CNC-2"].production, ProductionState::Ready);
    (s, batch, ids)
}

#[test]
fn manual_empty_at_la_unloads_completed_cnc_while_load_waits() {
    let (mut s, batch, ids) = manual_waiting_with_completed_op1(true);
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let demand = DemandKey::BatchTransport { batch_id: batch.clone(), direction: Direction::Unload };
    let proposal = e.proposal.unwrap();
    assert!(proposal.eligible.contains(&demand));
    let p = match proposal.action { ProposalAction::Transport { plan } => plan, _ => panic!("UNLOAD") };
    assert_eq!(p.direction, Direction::Unload);
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.as_ref() == Some(&batch)).count(), 6);
    assert_eq!(plan::useful_transport_rounds(p.direction, &p.movements, &p.steps).unwrap(), 1);
    assert!(!e.trace.stop_reasons.iter().any(|r| r.subject_id.as_deref() == Some("AMR-1") && r.code == decision::ReasonCode::WaitingForAmr));
    assert_eq!(p.return_to, Some(Endpoint::LoadingArea("LA-1".into())));
    // Exercise the final Execution validator too, not just candidate generation.
    prepare_plan(&mut s, "manual-unload", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "manual-unload", |_, _| {});
    assert_eq!(s.batches()[&batch].phase, BatchPhase::Closed);
    assert_eq!(s.cncs()["CNC-1"].production, ProductionState::Ready);
    for id in ids {
        assert_eq!(s.workpieces()[&id].next_operation, 1);
        assert!(matches!(s.workpieces()[&id].location.position(), Some(Position::LoadingSlot { .. })));
    }
    validate_state(&s).unwrap();
}

#[test]
fn manual_unload_preserves_hand_loaded_cargo_and_checks_every_slot_with_mixed_on_or_off() {
    for mixed in [true, false] {
        let (mut s, batch, _) = manual_waiting_with_completed_op1(mixed);
        let mut originals = std::collections::BTreeMap::new();
        for i in 7..=14 {
            let id = format!("w{i:03}"); let home = s.workpieces()[&id].location.position().unwrap().clone();
            move_manual_piece(&mut s, "AMR-1", &id, &home, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i-6) }).unwrap();
            originals.insert(id, home);
        }
        assert_eq!(loading_readiness(&s).q_now, 0); // No currently receivable LOAD; UNLOAD stays eligible at 8/9.
        let e = evaluate(&s, &SchedulerMemory::new(&s));
        let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("UNLOAD") };
        assert_eq!(p.direction, Direction::Unload);
        assert_eq!(plan::useful_transport_rounds(p.direction, &p.movements, &p.steps).unwrap(), 1);
        assert!(p.new_batches.is_empty());
        assert!(p.movements.iter().all(|m| !matches!(m.source, Position::LoadingSlot { .. })));
        assert!(p.movements.iter().any(|m| m.batch_id.as_ref() == Some(&batch)));
        let mut slots: std::collections::BTreeMap<_, _> = s.workpieces().iter().filter_map(|(id, w)| match w.location.position() {
            Some(Position::AmrSlot { amr_id, slot_id }) if amr_id == "AMR-1" => Some((slot_id.clone(), id.clone())), _ => None,
        }).collect();
        for step in &p.steps {
            let m = p.movements.iter().find(|m| m.workpiece_id == step.workpiece_id).unwrap();
            if step.placing { assert_eq!(slots.remove(&m.amr_slot_id), Some(m.workpiece_id.clone())); }
            else { assert!(slots.insert(m.amr_slot_id.clone(), m.workpiece_id.clone()).is_none()); }
            assert!(slots.len() <= 9);
            if !mixed {
                let signatures: std::collections::BTreeSet<_> = slots.values().map(|id| plan::payload_signature(&s, id)).collect();
                assert!(signatures.len() <= 1);
            }
        }
        prepare_plan(&mut s, "cargo-unload", &p, timing()).unwrap();
        finish_transport(&mut s, &p, "cargo-unload", |_, _| {});
        for (id, home) in originals {
            let location = s.workpieces()[&id].location.position().unwrap();
            assert_eq!(s.workpieces()[&id].next_operation, 0);
            if matches!(location, Position::AmrSlot { .. }) { assert_eq!(s.cargo_origins().get(&id), Some(&home)); }
            else { assert_eq!(location, &home); }
        }
        validate_state(&s).unwrap();
    }
}

// Test-only economics make retention beneficial; production timing is unchanged.
fn manual_seven_with_two_future_op2() -> (State, Vec<Id>) {
    let mut c = configuration(20);
    c.config.loading_areas.get_mut("LA-1").unwrap().cargo_place_ms = 20_000;
    for t in &mut c.config.transport_timings {
        if matches!(t.source, Endpoint::Cnc(_)) && matches!(t.destination, Endpoint::Cnc(_)) { t.travel_ms = 1000; }
    }
    let mut s = initialize(c, "retain-seven".into()).unwrap();
    admit_workpieces(&mut s, "LA-1", 8, 1, None).unwrap();
    let initial = evaluate(&s, &SchedulerMemory::new(&s));
    let p = initial.trace.candidates.iter().find(|c| c.plan.new_batches.len() == 1 &&
        c.plan.new_batches[0].batch.recipe_id == "R2").unwrap().plan.clone();
    assert_eq!(p.new_batches.len(), 1);
    assert_eq!(p.new_batches[0].batch.recipe_id, "R2");
    let batch = p.new_batches[0].batch_id.clone();
    prepare_plan(&mut s, "future-op2-load", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "future-op2-load", |_, _| {});
    prepare_start(&mut s, &batch, "future-op2-cycle").unwrap();
    mark_sent(&mut s, "future-op2-cycle").unwrap();
    feedback(&mut s, "future-op2-ack", Feedback::Accepted { task_id: "future-op2-cycle".into() });
    feedback(&mut s, "future-op2-start", Feedback::CycleStarted { task_id: "future-op2-cycle".into() });
    confirm_arrival(&mut s, "AMR-1", Endpoint::LoadingArea("LA-1".into())).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let mut ids: Vec<_> = s.workpieces().iter().filter(|(_, w)| w.next_operation == 0).take(7).map(|(id, _)| id.clone()).collect();
    let retained: Vec<_> = s.workpieces().iter().filter(|(_, w)| w.next_operation == 1 &&
        matches!(w.location.position(), Some(Position::LoadingSlot { .. }))).take(2).map(|(id, _)| id.clone()).collect();
    ids.extend(retained.clone());
    for (i, id) in ids.iter().enumerate() {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i+1) }).unwrap();
    }
    (s, retained)
}

#[test]
fn manual_delivers_seven_retains_two_and_worker_can_refill_seven_slots() {
    let (mut s, retained) = manual_seven_with_two_future_op2();
    let homes: Vec<_> = retained.iter().map(|id| s.cargo_origins()[id].clone()).collect();
    let evaluation = evaluate(&s, &SchedulerMemory::new(&s));
    let winner = evaluation.trace.candidates.iter().find(|c| Some(&c.candidate_id) == evaluation.trace.selected_candidate_id.as_ref()).unwrap();
    assert_eq!(winner.useful_deliveries, 7);
    assert_eq!(winner.loose_returns, 0);
    assert_eq!(winner.retained_workpiece_ids, retained);
    let p = winner.plan.clone();
    assert!(p.steps.iter().all(|step| step.placing));
    assert_eq!(p.return_to, Some(Endpoint::LoadingArea("LA-1".into())));
    let timeline = plan::validate_plan(&s, &p, timing()).unwrap();
    let start = s.now_ms();
    prepare_plan(&mut s, "retain-load", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "retain-load", |_, _| {});
    assert_eq!(s.now_ms()-start, timeline.duration_ms); // Return travels loaded.
    for (id, home) in retained.iter().zip(&homes) {
        assert!(matches!(s.workpieces()[id].location.position(), Some(Position::AmrSlot { .. })));
        assert_eq!(s.cargo_origins().get(id), Some(home));
        assert_eq!(s.return_slot_owner(home), Some(id));
    }
    assert_eq!(s.cargo_origins().len(), 2);
    assert!(evaluate(&s, &evaluation.memory).proposal.is_none()); // No cleanup that returns useful held cargo.
    let refill: Vec<_> = s.workpieces().iter().filter(|(_, w)| w.next_operation == 0 &&
        matches!(w.location.position(), Some(Position::LoadingSlot { .. }))).take(7).map(|(id, _)| id.clone()).collect();
    assert_eq!(refill.len(), 7);
    for (i, id) in refill.iter().enumerate() {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i+1) }).unwrap();
    }
    assert_eq!(s.workpieces().values().filter(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == "AMR-1")).count(), 9);
    assert!(!loading_readiness(&s).waiting);
    validate_state(&s).unwrap();
}

#[test]
fn retained_two_allow_unload_six_without_returning_retained_payload() {
    let (mut s, batch, _) = manual_waiting_with_completed_op1_with_loading_cost(true, 20_000);
    let mut retained = Vec::new();
    for i in 7..=8 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i-6) }).unwrap();
        retained.push(id);
    }
    let before = s.cargo_origins().clone();
    assert_eq!(loading_readiness(&s).q_now, 0);
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("unload") };
    assert_eq!(p.direction, Direction::Unload);
    assert_eq!(p.movements.len(), 6);
    assert!(p.movements.iter().all(|m| m.batch_id.as_ref() == Some(&batch)));
    prepare_plan(&mut s, "retained-unload", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "retained-unload", |_, _| {});
    assert_eq!(s.batches()[&batch].phase, BatchPhase::Closed);
    assert_eq!(s.cargo_origins(), &before);
    for id in retained { assert!(matches!(s.workpieces()[&id].location.position(), Some(Position::AmrSlot { .. }))); }
    // LA still has loadable stock: waiting for the worker does not trigger cleanup loops.
    for _ in 0..3 { assert!(evaluate(&s, &e.memory).proposal.is_none()); }
    validate_state(&s).unwrap();
}

#[test]
fn unload_capacity_deficit_returns_only_the_required_loose_cargo() {
    let (mut s, batch, _) = manual_waiting_with_completed_op1_with_loading_cost(true, 20_000);
    for i in 7..=14 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i-6) }).unwrap();
    }
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("unload") };
    assert_eq!(p.direction, Direction::Unload);
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.is_some()).count(), 6);
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.is_none()).count(), 5); // 9 - 8 free, need 6.
    prepare_plan(&mut s, "capacity-release", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "capacity-release", |state, _| {
        assert!(state.workpieces().values().filter(|w| matches!(w.location.position(), Some(Position::AmrSlot { amr_id, .. }) if amr_id == "AMR-1")).count() <= state.config().amrs["AMR-1"].slot_ids.len());
    });
    assert_eq!(s.cargo_origins().len(), 3);
    assert_eq!(s.batches()[&batch].phase, BatchPhase::Closed);
    validate_state(&s).unwrap();
}

#[test]
fn unload_releases_incompatible_retained_cargo_when_mixed_payload_is_disabled() {
    let (mut s, batch, _) = manual_waiting_with_completed_op1_with_loading_cost(false, 20_000);
    for i in 7..=8 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i-6) }).unwrap();
    }
    assert_eq!(loading_readiness(&s).q_now, 0);
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("unload") };
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.is_none()).count(), 2);
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.as_ref() == Some(&batch)).count(), 6);
    prepare_plan(&mut s, "mixed-release", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "mixed-release", |_, _| {});
    assert!(s.cargo_origins().is_empty());
    validate_state(&s).unwrap();
}

#[test]
fn returning_useful_cargo_can_win_when_loaded_travel_is_more_expensive() {
    // Default timings: returning two at LA costs less than carrying them to the CNC.
    let (mut s, batch, _) = manual_waiting_with_completed_op1(true);
    for i in 7..=8 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", i-6) }).unwrap();
    }
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let winner = e.trace.candidates.iter().find(|c| Some(&c.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
    assert_eq!(winner.plan.direction, Direction::Unload);
    assert_eq!(winner.useful_deliveries, 6);
    assert_eq!(winner.loose_returns, 2);
    assert!(winner.retained_workpiece_ids.is_empty());
    assert!(e.trace.candidates.iter().any(|c| c.loose_returns == 0 && c.useful_deliveries == 6 && c.retained_workpiece_ids.len() == 2));
    prepare_plan(&mut s, "return-wins", &winner.plan, timing()).unwrap();
    finish_transport(&mut s, &winner.plan, "return-wins", |_, _| {});
    assert_eq!(s.batches()[&batch].phase, BatchPhase::Closed);
    assert!(s.cargo_origins().is_empty());
    validate_state(&s).unwrap();
}

#[test]
fn cargo_without_future_capability_is_returned_even_while_manual_load_waits() {
    let mut s = initialize(configuration(24), "unusable-cargo".into()).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let source = s.workpieces()["w001"].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", "w001", &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a1".into() }).unwrap();
    for id in ["CNC-1", "CNC-3", "CNC-4"] { set_cnc_health(&mut s, id, false, false, true).unwrap(); }
    assert_eq!(loading_readiness(&s).q_now, 0);
    let p = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("cleanup") };
    assert!(p.new_batches.is_empty()); assert_eq!(p.movements.len(), 1); assert!(p.movements[0].batch_id.is_none());
    prepare_plan(&mut s, "unusable-return", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "unusable-return", |_, _| {});
    assert!(s.cargo_origins().is_empty());
    assert_eq!(s.workpieces()["w001"].location.position(), Some(&source));
    assert!(evaluate(&s, &SchedulerMemory::new(&s)).proposal.is_none());
    validate_state(&s).unwrap();
}

#[test]
fn invalid_quality_cargo_is_not_retained_or_counted_as_useful() {
    let mut s = initialize(configuration(24), "bad-cargo".into()).unwrap();
    hold_workpiece(&mut s, "w001", "test hold").unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let source = s.workpieces()["w001"].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", "w001", &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a1".into() }).unwrap();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let winner = e.trace.candidates.iter().find(|c| Some(&c.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
    assert_eq!(winner.useful_deliveries, 0);
    assert_eq!(winner.loose_returns, 1);
    assert!(winner.retained_workpiece_ids.is_empty());
    prepare_plan(&mut s, "bad-return", &winner.plan, timing()).unwrap();
    finish_transport(&mut s, &winner.plan, "bad-return", |_, _| {});
    assert_eq!(s.workpieces()["w001"].quality, Quality::Hold);
    assert!(s.cargo_origins().is_empty());
    validate_state(&s).unwrap();
}

#[test]
fn retained_origins_survive_fault_reconciliation_and_mode_changes_and_reset_clears_them() {
    let (mut s, retained) = manual_seven_with_two_future_op2();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("load") };
    prepare_plan(&mut s, "retained-fault", &p, timing()).unwrap();
    let origins = s.cargo_origins().clone();
    assert_eq!(origins.len(), retained.len());
    mark_sent(&mut s, "retained-fault").unwrap();
    mark_unknown(&mut s, "retained-fault", "unknown before first step").unwrap();
    assert!(s.amrs()["AMR-1"].needs_reconciliation);
    assert!(set_loading_mode(&mut s, LoadingMode::Auto).is_err());
    assert_eq!(s.cargo_origins(), &origins);
    for id in &retained { assert!(matches!(s.workpieces()[id].location.position(), Some(Position::AmrSlot { .. }))); }
    let positions = p.movements.iter().map(|m| (m.workpiece_id.clone(), m.source.clone())).collect();
    reconcile_transport(&mut s, "retained-fault", positions, TransportResolution::FailedAtSource, "confirmed no movement").unwrap();
    confirm_amr(&mut s, "AMR-1", "confirmed retained payload").unwrap();
    set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    assert_eq!(s.cargo_origins(), &origins);
    validate_state(&s).unwrap();
    let reset = initialize(s.configuration().clone(), "retained-reset".into()).unwrap();
    assert!(reset.cargo_origins().is_empty());
    assert!(reset.tasks().is_empty()); assert!(reset.batches().is_empty());
    assert_eq!(reset.loading_mode(), LoadingMode::Auto);
}

// Default timing and recipes; the first Manual trip delivers 6 + 3.
fn partial_default_batch(c: Configuration) -> (State, Id) {
    let mut s = initialize(c, "flexible-membership".into()).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    for i in 1..=9 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{i}") }).unwrap();
    }
    let p = match evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("initial LOAD") };
    let batch = p.new_batches.iter().find(|b| b.batch.recipe_id == "R3").unwrap().batch_id.clone();
    let first = p.new_batches.iter().find(|b| b.batch.recipe_id == "R1").unwrap().batch_id.clone();
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.as_ref() == Some(&batch)).count(), 3);
    prepare_plan(&mut s, "first-nine", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "first-nine", |_, _| {});
    prepare_start(&mut s, &first, "first-cycle").unwrap(); mark_sent(&mut s, "first-cycle").unwrap();
    feedback(&mut s, "first-cycle-ack", Feedback::Accepted { task_id: "first-cycle".into() });
    feedback(&mut s, "first-cycle-start", Feedback::CycleStarted { task_id: "first-cycle".into() });
    (s, batch)
}

fn random_second_payload(s: &mut State) {
    for (slot, i) in [10,13,14,15,16,17,18,19,20].into_iter().enumerate() {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", slot+1) }).unwrap();
    }
}

fn transport_proposal(s: &State) -> TransportPlan {
    match evaluate(s, &SchedulerMemory::new(s)).proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("transport") }
}

#[test]
fn random_payload_replaces_only_missing_members_and_delivers_seven_in_both_modes() {
    for mode in [LoadingMode::Manual, LoadingMode::Auto] {
        let (mut s, batch) = partial_default_batch(configuration(24));
        random_second_payload(&mut s);
        set_loading_mode(&mut s, mode).unwrap();
        let original = s.batches()[&batch].clone(); let before = format!("{s:?}");
        let e = evaluate(&s, &SchedulerMemory::new(&s));
        let p = match e.proposal.as_ref().unwrap().action.clone() { ProposalAction::Transport { plan } => plan, _ => panic!("LOAD") };
        assert_eq!(format!("{s:?}"), before); // Scheduler only proposes.
        assert_eq!(p.membership_changes.len(), 2);
        assert_eq!(p.membership_changes.iter().map(|c| (c.old_workpiece_id.as_str(), c.new_workpiece_id.as_str())).collect::<Vec<_>>(), [("w011","w013"),("w012","w014")]);
        assert_eq!(p.movements.iter().filter(|m| m.batch_id.as_ref() == Some(&batch)).count(), 3);
        assert_eq!(p.movements.iter().filter(|m| m.batch_id.is_some()).count(), 7);
        assert_eq!(plan::useful_transport_rounds(p.direction, &p.movements, &p.steps).unwrap(), 1);
        assert!(p.steps.iter().all(|step| step.placing));
        if mode == LoadingMode::Manual {
            let winner = e.trace.candidates.iter().find(|c| Some(&c.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
            assert_eq!(winner.loose_returns, 2); assert_eq!(winner.timeline.duration_ms, 31_300);
        }
        prepare_plan(&mut s, "flexible-seven", &p, timing()).unwrap();
        assert_eq!(s.batches()[&batch].members.len(), original.members.len());
        for change in &p.membership_changes {
            let old = original.members.iter().find(|m| m.workpiece_id == change.old_workpiece_id).unwrap();
            let new = s.batches()[&batch].members.iter().find(|m| m.workpiece_id == change.new_workpiece_id).unwrap();
            assert_eq!(new.cavity_id, old.cavity_id);
            assert!(s.batch_for_workpiece(&change.old_workpiece_id).is_none());
            assert_eq!(s.return_slot_owner(&old.return_slot), None);
            assert_eq!(s.workpieces()[&change.old_workpiece_id].location.position(), Some(&old.return_slot));
            assert!(!s.cargo_origins().contains_key(&change.new_workpiece_id));
            assert_eq!(s.return_slot_owner(&new.return_slot), Some(&batch));
        }
        // Both released IDs are back in the free DP pool; incoming IDs are not counted twice.
        let free: Vec<_> = plan::batch_quantity_options(&s, "LOT-1", 0).into_iter().flat_map(|(ids, _)| ids).collect();
        assert_eq!(free.len(), 8);
        assert!(free.contains(&"w011".into()) && free.contains(&"w012".into()));
        assert!(!free.contains(&"w013".into()) && !free.contains(&"w014".into()));
        finish_transport(&mut s, &p, "flexible-seven", |_, _| {});
        assert_eq!(s.batches()[&batch].phase, BatchPhase::ReadyToStart);
        for member in original.members.iter().take(3) {
            assert_eq!(s.workpieces()[&member.workpiece_id].location.position(), Some(&Position::CncCavity { cnc_id: "CNC-3".into(), cavity_id: member.cavity_id.clone() }));
        }
        assert!(s.event_log().iter().any(|event| event.action == "plan_prepared" && event.detail.contains("w011") && event.detail.contains("w013")));
        validate_state(&s).unwrap();
    }
}

#[test]
fn invalid_membership_proposals_leave_the_entire_state_unchanged() {
    let (mut s, _) = partial_default_batch(configuration(24)); random_second_payload(&mut s);
    let p = transport_proposal(&s);
    for failure in 0..5 {
        let mut invalid = p.clone();
        match failure {
            0 => invalid.membership_changes.push(invalid.membership_changes[0].clone()),
            1 => invalid.membership_changes[0].old_workpiece_id = "w007".into(), // Already in CNC.
            2 => invalid.membership_changes[0].new_workpiece_id = "w010".into(), // Already claimed.
            3 => invalid.membership_changes[0].new_workpiece_id = "w021".into(), // Still at LA.
            _ => {
                let id = invalid.membership_changes[0].new_workpiece_id.clone();
                invalid.movements.retain(|m| m.workpiece_id != id);
                invalid.steps.retain(|step| step.workpiece_id != id);
            }
        }
        let before = format!("{s:?}");
        assert!(prepare_plan(&mut s, "invalid-replacement", &invalid, timing()).is_err());
        assert_eq!(format!("{s:?}"), before);
    }
    prepare_plan(&mut s, "valid-replacement", &p, timing()).unwrap();
    let before = format!("{s:?}");
    assert!(prepare_plan(&mut s, "competing-replacement", &p, timing()).is_err());
    assert_eq!(format!("{s:?}"), before);
}

#[test]
fn failed_transport_history_prevents_replacing_that_member() {
    let (mut s, batch) = partial_default_batch(configuration(24));
    set_loading_mode(&mut s, LoadingMode::Auto).unwrap();
    let member = s.batches()[&batch].members.iter().find(|m| m.workpiece_id == "w011").unwrap().clone();
    let p = TransportPlan { amr_id: "AMR-1".into(), direction: Direction::Load, new_batches: Vec::new(), membership_changes: Vec::new(),
        movements: vec![Movement { batch_id: Some(batch.clone()), workpiece_id: "w011".into(), source: member.return_slot,
            destination: Position::CncCavity { cnc_id: "CNC-3".into(), cavity_id: member.cavity_id }, amr_slot_id: "a1".into(),
            stage: MoveStage::AtSource, placed_at: None, pick_ms: 1000, place_ms: 1000 }],
        steps: vec![TransportStep { workpiece_id: "w011".into(), placing: false }, TransportStep { workpiece_id: "w011".into(), placing: true }], return_to: None };
    prepare_plan(&mut s, "failed-member", &p, timing()).unwrap(); mark_sent(&mut s, "failed-member").unwrap();
    feedback(&mut s, "failed-member-reject", Feedback::RejectedBeforeExecution { task_id: "failed-member".into(), reason: "no movement".into() });
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap(); random_second_payload(&mut s);
    let p = transport_proposal(&s);
    assert_eq!(p.membership_changes.len(), 1);
    assert_eq!(p.membership_changes[0].old_workpiece_id, "w012");
    prepare_plan(&mut s, "after-failure", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "after-failure", |_, _| {});
    assert!(s.batches()[&batch].members.iter().any(|m| m.workpiece_id == "w011"));
    validate_state(&s).unwrap(); // Historical movement still validates against the original member.
}

#[test]
fn replacement_fault_reconciliation_preserves_committed_membership_and_origins() {
    let (mut s, batch) = partial_default_batch(configuration(24)); random_second_payload(&mut s);
    let p = transport_proposal(&s);
    prepare_plan(&mut s, "replacement-fault", &p, timing()).unwrap();
    let members = s.batches()[&batch].members.clone(); let origins = s.cargo_origins().clone();
    mark_sent(&mut s, "replacement-fault").unwrap();
    mark_unknown(&mut s, "replacement-fault", "uncertain before execution").unwrap();
    let positions = p.movements.iter().map(|m| (m.workpiece_id.clone(), m.source.clone())).collect();
    reconcile_transport(&mut s, "replacement-fault", positions, TransportResolution::FailedAtSource, "no execution confirmed").unwrap();
    confirm_amr(&mut s, "AMR-1", "payload confirmed").unwrap();
    assert_eq!(s.batches()[&batch].members, members);
    assert_eq!(s.cargo_origins(), &origins);
    assert!(s.batch_for_workpiece("w011").is_none());
    assert!(s.batches()[&batch].members.iter().any(|m| m.workpiece_id == "w013"));
    validate_state(&s).unwrap();
}

#[test]
fn replacements_keep_bypass_identity_and_retention_uses_released_stock() {
    let (mut s, batch) = partial_default_batch(configuration(24)); random_second_payload(&mut s);
    let demand = DemandKey::BatchTransport { batch_id: batch.clone(), direction: Direction::Load };
    let mut memory = evaluate(&s, &SchedulerMemory::new(&s)).memory;
    memory.waiting.iter_mut().find(|w| w.demand == demand).unwrap().bypass_count = 10;
    let e = evaluate(&s, &memory);
    let winner = e.trace.candidates.iter().find(|c| Some(&c.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
    assert!(winner.bypass_forced);
    assert!(winner.services.iter().any(|service| service.batch_id == batch));
    // Six IDs remain in the original free pool after claims, plus two released
    // IDs: matching must not lose those two or count incoming members twice.
    assert!(e.trace.candidates.iter().any(|c| c.useful_deliveries == 7 && c.loose_returns == 0 &&
        c.retained_workpiece_ids.len() == 2 && c.plan.membership_changes.len() == 2));
    let proposal = e.proposal.unwrap();
    let p = match &proposal.action { ProposalAction::Transport { plan } => plan, _ => panic!("LOAD") };
    prepare_plan(&mut s, "bypass-replacement", p, timing()).unwrap();
    let after = aging::committed(&e.memory, s.revision(), &proposal.eligible, &proposal.served, &[]).unwrap();
    assert_eq!(after.waiting.iter().find(|w| w.demand == demand).unwrap().bypass_count, 10);
    assert_eq!(s.batches()[&batch].members.len(), 6);
}

#[test]
fn replacement_cannot_borrow_another_amrs_payload_and_stale_proposals_are_rejected() {
    let mut c = configuration(24);
    c.config.amrs.insert("AMR-2".into(), c.config.amrs["AMR-1"].clone());
    let routes: Vec<_> = c.config.transport_timings.iter().cloned().map(|mut t| { t.amr_id = "AMR-2".into(); t }).collect();
    c.config.transport_timings.extend(routes);
    let (mut s, _) = partial_default_batch(c); random_second_payload(&mut s);
    let proposal = evaluate(&s, &SchedulerMemory::new(&s)).proposal.unwrap();
    let home = s.cargo_origins()["w013"].clone();
    let source = s.workpieces()["w013"].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", "w013", &source, &home).unwrap();
    move_manual_piece(&mut s, "AMR-2", "w013", &home, &Position::AmrSlot { amr_id: "AMR-2".into(), slot_id: "a1".into() }).unwrap();
    assert!(scheduler::revalidate_proposal(&s, &proposal, timing()).is_err());
    let source = s.workpieces()["w021"].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", "w021", &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a2".into() }).unwrap();
    let mut p = transport_proposal(&s);
    assert!(p.membership_changes.iter().all(|c| c.new_workpiece_id != "w013"));
    p.membership_changes[0].new_workpiece_id = "w013".into();
    let before = format!("{s:?}");
    assert!(prepare_plan(&mut s, "foreign-payload", &p, timing()).is_err());
    assert_eq!(format!("{s:?}"), before);
    validate_state(&s).unwrap();
}

#[test]
fn replacement_rejects_different_home_area_and_quality_blocked_old_member() {
    let mut c = configuration(24);
    c.config.loading_areas.insert("LA-2".into(), LoadingArea { slot_ids: ["s1".into()].into_iter().collect(), cargo_place_ms: 1000 });
    c.config.work_orders.get_mut("WO-1").unwrap().quantity = 25;
    let mut extra = c.workpieces["w013"].clone();
    extra.location = Location::known(Position::LoadingSlot { area_id: "LA-2".into(), slot_id: "s1".into() });
    c.workpieces.insert("w025".into(), extra);
    let la2 = Endpoint::LoadingArea("LA-2".into());
    c.config.amrs.get_mut("AMR-1").unwrap().serves.insert(la2.clone());
    for (source, destination) in [(la2.clone(), Endpoint::Cnc("CNC-3".into())), (Endpoint::Cnc("CNC-3".into()), la2.clone())] {
        c.config.transport_timings.push(TransportTiming { amr_id: "AMR-1".into(), source, destination, travel_ms: 1000, pick_ms: 1000, place_ms: 1000 });
    }
    let (mut s, _) = partial_default_batch(c);
    confirm_arrival(&mut s, "AMR-1", la2).unwrap();
    let source = s.workpieces()["w025"].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", "w025", &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a9".into() }).unwrap();
    confirm_arrival(&mut s, "AMR-1", Endpoint::LoadingArea("LA-1".into())).unwrap();
    for (slot, i) in [10,13,14,15,16,17,18,19].into_iter().enumerate() {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", slot+1) }).unwrap();
    }
    let mut p = transport_proposal(&s);
    assert!(p.membership_changes.iter().all(|c| c.new_workpiece_id != "w025"));
    p.membership_changes[0].new_workpiece_id = "w025".into();
    let before = format!("{s:?}");
    assert!(prepare_plan(&mut s, "cross-home", &p, timing()).is_err());
    assert_eq!(format!("{s:?}"), before);

    let (mut s, _) = partial_default_batch(configuration(24));
    hold_workpiece(&mut s, "w011", "quality blocked old member").unwrap();
    random_second_payload(&mut s);
    let p = transport_proposal(&s);
    assert!(p.membership_changes.iter().all(|c| c.old_workpiece_id != "w011"));
    validate_state(&s).unwrap();
}

#[test]
fn replacement_matching_rejects_bad_quality_and_other_operation_onboard() {
    for other_operation in [false, true] {
        let (mut s, _) = partial_default_batch(configuration(24));
        let incoming = if other_operation {
            admit_workpieces(&mut s, "LA-1", 4, 1, None).unwrap();
            s.workpieces().iter().find(|(_, w)| w.next_operation == 1).unwrap().0.clone()
        } else {
            hold_workpiece(&mut s, "w013", "incoming Hold").unwrap();
            "w013".into()
        };
        // One invalid incoming piece plus eight valid pieces, all physically onboard.
        let ids: Vec<Id> = [10,14,15,16,17,18,19,20].into_iter().map(|i| format!("w{i:03}")).chain([incoming.clone()]).collect();
        for (slot, id) in ids.iter().enumerate() {
            let source = s.workpieces()[id].location.position().unwrap().clone();
            move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", slot+1) }).unwrap();
        }
        let mut p = transport_proposal(&s);
        assert!(p.membership_changes.iter().all(|c| c.new_workpiece_id != incoming));
        p.membership_changes[0].new_workpiece_id = incoming;
        let before = format!("{s:?}");
        assert!(prepare_plan(&mut s, "bad-incoming", &p, timing()).is_err());
        assert_eq!(format!("{s:?}"), before);
        validate_state(&s).unwrap();
    }
}

#[test]
fn replacement_matching_never_crosses_lot_or_model() {
    for different_model in [false, true] {
        let mut c = configuration(24);
        let order_id = if different_model {
            c.config.models.insert("OTHER".into(), c.config.models["PART"].clone());
            c.config.work_orders.insert("WO-2".into(), WorkOrder { model_id: "OTHER".into(), quantity: 1 });
            "WO-2"
        } else { "WO-1" };
        c.config.lots.insert("LOT-2".into(), Lot { work_order_id: order_id.into() });
        c.workpieces.get_mut("w013").unwrap().lot_id = "LOT-2".into();
        let (mut s, _) = partial_default_batch(c); random_second_payload(&mut s);
        let mut p = transport_proposal(&s);
        assert!(p.membership_changes.iter().all(|c| c.new_workpiece_id != "w013"));
        p.membership_changes[0].new_workpiece_id = "w013".into();
        let before = format!("{s:?}");
        assert!(prepare_plan(&mut s, "wrong-lot-model", &p, timing()).is_err());
        assert_eq!(format!("{s:?}"), before);
        validate_state(&s).unwrap();
    }
}

fn load_second_prefix(s: &mut State, quantity: usize) {
    for (slot, i) in [10,13,14,15,16,17,18,19,20].into_iter().take(quantity).enumerate() {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", slot+1) }).unwrap();
    }
}

#[test]
fn useful_readiness_waits_at_three_and_six_then_dispatches_seven_without_returns() {
    for quantity in [3,6,7] {
        let (mut s, batch) = partial_default_batch(configuration(24));
        load_second_prefix(&mut s, quantity);
        let before = format!("{s:?}");
        let e = evaluate(&s, &SchedulerMemory::new(&s));
        assert_eq!(format!("{s:?}"), before);
        let readiness = &e.trace.load_readiness["AMR-1"];
        assert_eq!(readiness.q_now, quantity);
        assert_eq!(readiness.q_fill, 7);
        assert_eq!(readiness.waiting, quantity < 7);
        assert!(e.trace.fill_preview_attempts > 0);
        assert!(e.trace.candidates.iter().all(|c| c.plan.steps.iter().all(|step| step.placing)));
        assert!(e.trace.candidates.iter().all(|c| c.plan.movements.iter().all(Movement::initially_onboard)));
        if quantity < 7 {
            assert!(e.proposal.is_none());
            assert_eq!(e.trace.bypass_threshold, 0); // No hypothetical or waiting LOAD eligibility.
            assert!(e.trace.candidates.iter().all(|c| c.reference_score.is_none()));
        } else {
            let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("LOAD") };
            assert_eq!(p.movements.len(), 7);
            assert!(p.movements.iter().all(|m| m.batch_id.is_some()));
            assert_eq!(p.membership_changes.len(), 2);
            assert_eq!(plan::validate_plan(&s, &p, timing()).unwrap().duration_ms, 29_300);
            prepare_plan(&mut s, "useful-seven", &p, timing()).unwrap();
            finish_transport(&mut s, &p, "useful-seven", |_, _| {});
            assert_eq!(s.batches()[&batch].phase, BatchPhase::ReadyToStart);
            assert!(s.cargo_origins().is_empty());
            validate_state(&s).unwrap();
        }
    }
}

#[test]
fn useful_readiness_does_not_depart_at_seven_when_nine_can_be_useful() {
    let mut s = initialize(configuration(24), "fill-nine".into()).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    for i in 1..=7 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{i}") }).unwrap();
    }
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert_eq!(e.trace.load_readiness["AMR-1"].q_now, 7);
    assert_eq!(e.trace.load_readiness["AMR-1"].q_fill, 9);
    assert!(e.trace.load_readiness["AMR-1"].waiting);
    assert!(e.proposal.is_none());
    assert!(s.batches().is_empty() && s.tasks().is_empty());
}

#[test]
fn useful_readiness_recomputes_current_receiving_demand_after_health_changes() {
    let (mut s, _) = partial_default_batch(configuration(24)); load_second_prefix(&mut s, 3);
    assert!(loading_readiness(&s).waiting);
    set_cnc_health(&mut s, "CNC-4", false, false, true).unwrap();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert_eq!(e.trace.load_readiness["AMR-1"].q_fill, 3);
    assert!(!e.trace.load_readiness["AMR-1"].waiting);
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("LOAD") };
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.is_some()).count(), 3);
    assert!(s.workpieces().values().any(|w| matches!(w.location.position(), Some(Position::LoadingSlot { .. }))));
    set_cnc_health(&mut s, "CNC-4", true, false, true).unwrap();
    assert_eq!(loading_readiness(&s).q_fill, 7);
    assert!(loading_readiness(&s).waiting);
}

#[test]
fn useful_readiness_respects_whole_batch_dp_instead_of_counting_free_cavities() {
    let mut s = initialize(configuration(8), "fill-dp".into()).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    for i in 1..=3 {
        let id = format!("w{i:03}"); let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{i}") }).unwrap();
    }
    assert_eq!(loading_readiness(&s).q_fill, 4); // Opening 6 from Q=8 fails DP.
    assert!(loading_readiness(&s).waiting);
    let source = s.workpieces()["w004"].location.position().unwrap().clone();
    move_manual_piece(&mut s, "AMR-1", "w004", &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: "a4".into() }).unwrap();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert_eq!(e.trace.load_readiness["AMR-1"].q_now, 4);
    assert!(!e.trace.load_readiness["AMR-1"].waiting);
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("LOAD") };
    assert_eq!(p.new_batches[0].batch.recipe_id, "R4");
    assert_eq!(p.movements.len(), 4);
}

#[test]
fn retained_cargo_uses_real_slots_but_not_useful_delivery_count() {
    let (mut s, retained) = manual_seven_with_two_future_op2();
    // Leave three useful OP1 plus two retained OP2 whose CNC is Running.
    for i in 4..=7 {
        let id = format!("w{i:03}"); let home = s.cargo_origins()[&id].clone();
        let source = s.workpieces()[&id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", &id, &source, &home).unwrap();
    }
    let before = s.cargo_origins().clone();
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert_eq!(e.trace.load_readiness["AMR-1"].q_now, 3);
    assert_eq!(e.trace.load_readiness["AMR-1"].q_fill, 7); // Only four slots free.
    assert!(e.trace.load_readiness["AMR-1"].waiting);
    assert_eq!(s.cargo_origins(), &before);
    for id in retained { assert!(s.cargo_origins().contains_key(&id)); }
}

#[test]
fn mixed_operation_loading_waits_for_the_missing_useful_operation() {
    let mut s = initialize(configuration(6), "fill-mixed".into()).unwrap();
    admit_workpieces(&mut s, "LA-1", 4, 1, None).unwrap();
    set_loading_mode(&mut s, LoadingMode::Manual).unwrap();
    let mut ids: Vec<_> = s.workpieces().iter().filter(|(_, w)| w.next_operation == 0).take(5).map(|(id, _)| id.clone()).collect();
    let op2: Vec<_> = s.workpieces().iter().filter(|(_, w)| w.next_operation == 1).map(|(id, _)| id.clone()).collect();
    ids.extend(op2.iter().take(2).cloned());
    for (slot, id) in ids.iter().enumerate() {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", slot+1) }).unwrap();
    }
    assert_eq!(loading_readiness(&s).q_now, 7);
    assert_eq!(loading_readiness(&s).q_fill, 9);
    assert!(loading_readiness(&s).waiting);
    for (slot, id) in op2.iter().skip(2).enumerate() {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", slot+8) }).unwrap();
    }
    let p = transport_proposal(&s);
    assert_eq!(p.movements.iter().filter(|m| m.batch_id.is_some()).count(), 9);
    assert!(p.steps.iter().all(|step| step.placing));
}

#[test]
fn fill_previews_on_another_amr_do_not_change_real_smax_eligibility_or_claims() {
    let mut c = configuration(24);
    c.config.amrs.insert("AMR-2".into(), c.config.amrs["AMR-1"].clone());
    let routes: Vec<_> = c.config.transport_timings.iter().cloned().map(|mut t| { t.amr_id = "AMR-2".into(); t }).collect();
    c.config.transport_timings.extend(routes);
    let (mut s, _) = partial_default_batch(c); load_second_prefix(&mut s, 7);
    let before = format!("{s:?}");
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert_eq!(format!("{s:?}"), before);
    assert!(e.trace.load_readiness["AMR-2"].waiting);
    let winner = e.trace.candidates.iter().find(|c| Some(&c.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
    assert_eq!(winner.amr_id, "AMR-1");
    assert!((winner.reference_score.unwrap() - 0.4375 / 29_300.0).abs() < 1e-15);
    assert_eq!(e.proposal.as_ref().unwrap().eligible.len(), 2);
    assert_eq!(e.trace.bypass_threshold, 4);
    assert!(e.trace.candidates.iter().all(|c| c.amr_id != "AMR-2"));
}

#[test]
fn worker_readiness_never_uses_stock_from_another_loading_area() {
    let mut c = configuration(24);
    let slots: std::collections::BTreeSet<_> = (15..=24).map(|i| format!("s{i:03}")).collect();
    c.config.loading_areas.insert("LA-2".into(), LoadingArea { slot_ids: slots, cargo_place_ms: 1000 });
    for i in 15..=24 {
        c.workpieces.get_mut(&format!("w{i:03}")).unwrap().location = Location::known(Position::LoadingSlot { area_id: "LA-2".into(), slot_id: format!("s{i:03}") });
    }
    let la2 = Endpoint::LoadingArea("LA-2".into());
    c.config.amrs.get_mut("AMR-1").unwrap().serves.insert(la2.clone());
    for i in 1..=4 {
        let cnc = Endpoint::Cnc(format!("CNC-{i}"));
        for (source, destination) in [(la2.clone(), cnc.clone()), (cnc, la2.clone())] {
            c.config.transport_timings.push(TransportTiming { amr_id: "AMR-1".into(), source, destination, travel_ms: 10_000, pick_ms: 1000, place_ms: 1000 });
        }
    }
    let (mut s, _) = partial_default_batch(c); load_second_prefix(&mut s, 3);
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert_eq!(e.trace.load_readiness["AMR-1"].q_now, 3);
    assert_eq!(e.trace.load_readiness["AMR-1"].q_fill, 3);
    assert!(!e.trace.load_readiness["AMR-1"].waiting);
    assert!(e.proposal.is_some());
}

#[test]
fn inefficient_extra_cnc_does_not_force_worker_to_fill_unused_slots() {
    let mut c = configuration(24);
    // Test-only travel makes the third CNC an unattractive top-up destination.
    for t in &mut c.config.transport_timings {
        if t.source == Endpoint::Cnc("CNC-2".into()) || t.destination == Endpoint::Cnc("CNC-2".into()) { t.travel_ms = 1_000_000; }
    }
    let (mut s, _) = partial_default_batch(c);
    admit_workpieces(&mut s, "LA-1", 4, 1, None).unwrap();
    load_second_prefix(&mut s, 7);
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert!(e.trace.fill_preview_attempts > 0);
    assert_eq!(e.trace.load_readiness["AMR-1"].q_fill, 7);
    assert!(!e.trace.load_readiness["AMR-1"].waiting);
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("LOAD") };
    assert_eq!(p.movements.len(), 7);
}

#[test]
fn useful_readiness_preserves_flexible_batch_demand_and_bounded_bypass() {
    let (mut s, batch) = partial_default_batch(configuration(24)); load_second_prefix(&mut s, 7);
    let demand = DemandKey::BatchTransport { batch_id: batch.clone(), direction: Direction::Load };
    let mut memory = evaluate(&s, &SchedulerMemory::new(&s)).memory;
    memory.waiting.iter_mut().find(|w| w.demand == demand).unwrap().bypass_count = 10;
    let e = evaluate(&s, &memory);
    let selected = e.trace.candidates.iter().find(|c| Some(&c.candidate_id) == e.trace.selected_candidate_id.as_ref()).unwrap();
    assert!(selected.bypass_forced);
    assert_eq!(selected.useful_deliveries, 7);
    assert_eq!(selected.plan.membership_changes.len(), 2);
    assert!(selected.services.iter().any(|service| service.batch_id == batch));
    let proposal = e.proposal.unwrap();
    let p = match &proposal.action { ProposalAction::Transport { plan } => plan, _ => panic!("LOAD") };
    prepare_plan(&mut s, "seven-bypass", p, timing()).unwrap();
    let after = aging::committed(&e.memory, s.revision(), &proposal.eligible, &proposal.served, &[]).unwrap();
    assert_eq!(after.waiting.iter().find(|w| w.demand == demand).unwrap().bypass_count, 10);
}

#[test]
fn invalid_mixed_model_cleanup_is_allowed_while_useful_loading_waits() {
    let mut c = configuration(24);
    c.config.models.insert("OTHER".into(), c.config.models["PART"].clone());
    c.config.work_orders.insert("WO-OTHER".into(), WorkOrder { model_id: "OTHER".into(), quantity: 2 });
    c.config.lots.insert("LOT-OTHER".into(), Lot { work_order_id: "WO-OTHER".into() });
    let (mut s, _) = partial_default_batch(c); load_second_prefix(&mut s, 3);
    admit_workpieces(&mut s, "LA-1", 2, 0, Some("OTHER")).unwrap();
    let others: Vec<_> = s.workpieces().iter().filter(|(_, w)| w.lot_id == "LOT-OTHER").map(|(id, _)| id.clone()).collect();
    for (slot, id) in others.iter().enumerate() {
        let source = s.workpieces()[id].location.position().unwrap().clone();
        move_manual_piece(&mut s, "AMR-1", id, &source, &Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: format!("a{}", slot+4) }).unwrap();
    }
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert!(e.trace.load_readiness["AMR-1"].waiting);
    let p = match e.proposal.unwrap().action { ProposalAction::Transport { plan } => plan, _ => panic!("cleanup") };
    assert_eq!(p.movements.len(), 2);
    assert!(p.movements.iter().all(|m| m.batch_id.is_none() && others.contains(&m.workpiece_id)));
    prepare_plan(&mut s, "invalid-model-return", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "invalid-model-return", |_, _| {});
    validate_state(&s).unwrap();
}

#[test]
fn unload_dispatches_even_when_useful_load_readiness_is_waiting() {
    let (mut s, _) = partial_default_batch(configuration(24));
    let first = s.batches().iter().find(|(_, b)| b.recipe_id == "R1").unwrap().0.clone();
    let due = s.now_ms() + 60_000; advance_clock(&mut s, due).unwrap();
    feedback(&mut s, "useful-first-done", Feedback::CycleCompleted { batch_id: first.clone(), start_task_id: "first-cycle".into() });
    let members = s.batches()[&first].members.clone();
    for member in members {
        feedback(&mut s, &format!("useful-quality-{}", member.workpiece_id), Feedback::QualityReported {
            batch_id: first.clone(), workpiece_id: member.workpiece_id, quality: Quality::Ok });
    }
    let e = evaluate(&s, &SchedulerMemory::new(&s));
    assert!(e.trace.load_readiness["AMR-1"].waiting);
    let proposal = e.proposal.unwrap();
    assert_eq!(proposal.eligible, [DemandKey::BatchTransport { batch_id: first.clone(), direction: Direction::Unload }]);
    let p = match proposal.action { ProposalAction::Transport { plan } => plan, _ => panic!("UNLOAD") };
    assert_eq!(p.direction, Direction::Unload);
    assert_eq!(p.movements.len(), 6);
    prepare_plan(&mut s, "useful-unload", &p, timing()).unwrap();
    finish_transport(&mut s, &p, "useful-unload", |_, _| {});
    assert_eq!(s.batches()[&first].phase, BatchPhase::Closed);
    validate_state(&s).unwrap();
}
