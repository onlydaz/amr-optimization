//! These scenarios are authored only; the user controls when to execute them.
use scheduler_app::{Simulation, SimulationOptions, Interaction};
use scheduler_core::{parse_configuration, Position};

#[test]
fn useful_transport_metrics_follow_placements_and_ignore_duplicate_feedback() {
    use scheduler_core::{Feedback, MoveStage, TaskKind};
    let mut c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let keep: Vec<_> = c.workpieces.keys().take(4).cloned().collect();
    c.workpieces.retain(|id, _| keep.contains(id));
    c.config.recipes.retain(|id, _| id == "R4");
    let mut sim = Simulation::new(c.clone(), SimulationOptions::default(), "transport-metrics".into()).unwrap();
    sim.start().unwrap();
    assert_eq!(sim.report().metrics.useful_load_deliveries, 0);
    for _ in 0..1000 {
        sim.step().unwrap();
        let confirmed: usize = sim.state().tasks().values().map(|task| match &task.kind {
            TaskKind::Transport { movements, .. } => movements.iter().filter(|m| m.stage == MoveStage::Placed && m.batch_id.is_some()).count(),
            _ => 0,
        }).sum();
        assert_eq!(sim.report().metrics.useful_load_deliveries, confirmed);
        if sim.report().metrics.completed_trips > 0 { break; }
    }
    sim.pause().unwrap();
    let before = sim.report().metrics;
    assert_eq!(before.completed_trips, 1);
    assert_eq!(before.useful_load_deliveries, 4);
    assert_eq!(before.useful_unload_deliveries, 0);
    assert_eq!(before.loose_returns, 0);
    assert_eq!(before.useful_deliveries_per_completed_trip, Some(4.0));
    assert_eq!(before.completed_transport_rounds, 1);
    assert_eq!(before.useful_deliveries_per_completed_round, Some(4.0));
    assert_eq!(before.peak_useful_load_utilization, Some(4.0 / 9.0));
    let event_id = sim.state().feedback_events().iter().find(|(_, f)| matches!(f, Feedback::Placed { .. })).unwrap().0.clone();
    sim.interact(Interaction::Input { action: scheduler_app::InputAction::DuplicateFeedback { event_id } }).unwrap();
    let after = sim.report_window(100, 300).metrics;
    assert_eq!(after.useful_load_deliveries, before.useful_load_deliveries);
    assert_eq!(after.useful_deliveries_per_completed_trip, before.useful_deliveries_per_completed_trip);
    assert_eq!(after.completed_transport_rounds, before.completed_transport_rounds);
    assert_eq!(after.useful_deliveries_per_completed_round, before.useful_deliveries_per_completed_round);
    assert_eq!(after.peak_useful_load_utilization, before.peak_useful_load_utilization);
    let fresh = Simulation::new(c, SimulationOptions::default(), "transport-metrics-reset".into()).unwrap().report().metrics;
    assert_eq!(fresh.useful_load_deliveries, 0);
    assert_eq!(fresh.completed_transport_rounds, 0);
    assert_eq!(fresh.useful_deliveries_per_completed_round, None);
    assert_eq!(fresh.peak_useful_load_utilization, None);
}

#[test]
fn clock_only_ticks_do_not_create_decisions() {
    let c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let mut sim = Simulation::new(c, SimulationOptions::default(), "clock".into()).unwrap();
    sim.start().unwrap(); sim.step().unwrap(); // ACK at 100 ms starts the first pick.
    let count = sim.retained_decision_count();
    for _ in 0..5 { sim.step().unwrap(); }
    assert_eq!(sim.retained_decision_count(), count);
}

fn load(sim: &mut Simulation, id: &str, slot: &str) {
    let source = sim.state().workpieces()[id].location.position().unwrap().clone();
    sim.interact(Interaction::MoveManualPiece { amr_id: "AMR-1".into(), workpiece_id: id.into(), source,
        destination: Position::AmrSlot { amr_id: "AMR-1".into(), slot_id: slot.into() } }).unwrap();
}

#[test]
fn manual_initial_default_waits_for_nine_useful_pieces_and_never_picks_from_la() {
    let c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let mut sim = Simulation::new(c, SimulationOptions::default(), "manual".into()).unwrap();
    sim.interact(Interaction::SetLoadingMode { mode: scheduler_core::LoadingMode::Manual }).unwrap();
    sim.start().unwrap();
    assert!(sim.running()); assert!(sim.state().tasks().is_empty());
    for i in 1..=8 { load(&mut sim, &format!("w{i:03}"), &format!("a{i}")); sim.step().unwrap(); assert!(sim.state().tasks().is_empty()); }
    let count = sim.retained_decision_count();
    load(&mut sim, "w009", "a9");
    assert_eq!(sim.retained_decision_count(), count); // Edit acknowledgement does not enumerate.
    sim.step().unwrap();
    let task = sim.state().tasks().values().find(|t| matches!(t.kind, scheduler_core::TaskKind::Transport { .. })).unwrap();
    if let scheduler_core::TaskKind::Transport { movements, return_to, .. } = &task.kind {
        assert!(movements.iter().all(|m| !matches!(m.source, Position::LoadingSlot { .. })));
        assert!(return_to.is_some());
    }
}

#[test]
fn manual_depleted_la_releases_partial_payload_on_next_tick_without_confirmation() {
    let mut c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let keep: Vec<_> = c.workpieces.keys().take(4).cloned().collect(); c.workpieces.retain(|id, _| keep.contains(id));
    let mut sim = Simulation::new(c, SimulationOptions::default(), "depleted".into()).unwrap();
    sim.interact(Interaction::SetLoadingMode { mode: scheduler_core::LoadingMode::Manual }).unwrap();
    sim.start().unwrap();
    for (i, id) in keep.iter().enumerate() { load(&mut sim, id, &format!("a{}", i+1)); }
    assert!(sim.state().tasks().is_empty());
    sim.step().unwrap(); assert!(!sim.state().tasks().is_empty());
}

#[test]
fn manual_loading_while_paused_never_dispatches_until_resume() {
    let mut c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let keep: Vec<_> = c.workpieces.keys().take(4).cloned().collect(); c.workpieces.retain(|id, _| keep.contains(id));
    let mut sim = Simulation::new(c, SimulationOptions::default(), "paused".into()).unwrap();
    sim.interact(Interaction::SetLoadingMode { mode: scheduler_core::LoadingMode::Manual }).unwrap();
    for (i,id) in keep.iter().enumerate() { load(&mut sim, id, &format!("a{}", i+1)); }
    assert!(!sim.running()); assert!(sim.state().tasks().is_empty());
    sim.start().unwrap(); assert!(!sim.state().tasks().is_empty());
}


#[test]
fn computation_samples_are_separate_from_simulated_clock() {
    let c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let mut sim = Simulation::new(c, SimulationOptions::default(), "timing".into()).unwrap();
    sim.start().unwrap();
    let report = sim.report();
    assert_eq!(report.metrics.elapsed_ms, 0);
    assert!(report.metrics.scheduler_evaluate.count > 0);
    assert_eq!(report.metrics.scheduling_pass.count, 1);
    assert_eq!(report.metrics.scheduler_evaluate.samples_us.len() as u64, report.metrics.scheduler_evaluate.count);
    assert!(sim.report_window(100, 300).metrics.scheduler_evaluate.samples_us.is_empty());
    assert!(report.decision_records.last().unwrap().scheduling_pass_us.is_some());
    sim.step().unwrap(); // Acceptance feedback changes the business state.
    let before = sim.report().metrics.scheduler_evaluate.count;
    for _ in 0..5 { sim.step().unwrap(); }
    assert_eq!(sim.report().metrics.scheduler_evaluate.count, before);
}

#[test]
fn search_limited_wait_does_not_enumerate_again_on_clock_only_ticks() {
    let mut c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    let keep: Vec<_> = c.workpieces.keys().take(8).cloned().collect(); c.workpieces.retain(|id, _| keep.contains(id));
    c.config.recipes.retain(|id, _| id == "R1");
    let carrier = c.config.amrs["AMR-1"].clone();
    c.config.amrs.insert("AMR-2".into(), carrier);
    // Future capability remains, but the only free AMR has no transport timings.
    for t in &mut c.config.transport_timings { t.amr_id = "AMR-2".into(); }
    let mut sim = Simulation::new(c, SimulationOptions::default(), "limited".into()).unwrap();
    sim.interact(Interaction::AmrBusy { amr_id: "AMR-2".into(), busy: true }).unwrap();
    sim.start().unwrap();
    assert_eq!(sim.status(), scheduler_app::SimulationStatus::SearchLimited);
    assert!(sim.report().interactive.notice.is_some());
    let count = sim.retained_decision_count();
    for _ in 0..5 { sim.step().unwrap(); }
    assert_eq!(sim.retained_decision_count(), count);
}


#[test]
fn manual_clock_dispatches_unload_from_empty_la_carrier_after_cycle_completes() {
    use scheduler_core::{BatchPhase, Direction, LoadingMode, TaskKind};
    let mut c = parse_configuration(include_str!("../../../config/default.json")).unwrap();
    c.config.recipes.retain(|id, _| id == "R1" || id == "R2");
    let mut sim = Simulation::new(c, SimulationOptions::default(), "manual-recovery".into()).unwrap();
    sim.start().unwrap();
    let mut running = false;
    for _ in 0..1000 {
        sim.step().unwrap();
        if sim.state().batches().values().any(|b| b.phase == BatchPhase::Running) {
            running = true; break;
        }
    }
    assert!(running);
    // No transport is active; Manual returns the empty carrier to LA while OP1 runs.
    sim.interact(Interaction::SetLoadingMode { mode: LoadingMode::Manual }).unwrap();
    let mut at_la = false;
    let mut unloaded = false;
    for _ in 0..1000 {
        sim.step().unwrap();
        at_la |= matches!(sim.state().amrs()["AMR-1"].endpoint, Some(scheduler_core::Endpoint::LoadingArea(_)));
        if sim.state().tasks().values().any(|t| matches!(&t.kind, TaskKind::Transport { direction: Direction::Unload, .. }) && t.status.active()) {
            assert!(at_la);
            assert!(!scheduler_core::plan::amr_idle(sim.state(), "AMR-1"));
            assert_eq!(sim.status(), scheduler_app::SimulationStatus::WaitingForDevices);
            unloaded = true; break;
        }
    }
    assert!(unloaded, "Manual must automatically recover completed CNC material without filling a LOAD payload");
}
