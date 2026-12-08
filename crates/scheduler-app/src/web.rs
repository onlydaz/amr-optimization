//! Localhost adapter. Only `own_simulation` may mutate the live Simulation.
use crate::{RunReport, Simulation, SimulationOptions, Interaction};
use axum::{body::Bytes, extract::{Path, State}, http::{header, StatusCode}, response::{IntoResponse, Response}, routing::{get, post}, Json, Router};
use scheduler_core::{BatchPhase, Configuration, TaskKind, TaskStatus, Feedback};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{collections::BTreeMap, sync::{Arc, OnceLock}, time::Duration};
use tokio::sync::{mpsc, watch};

const DEFAULT_CONFIGURATION: &str = include_str!("../../../config/default.json");
// Presentation retention and request limits, not factory parameters.
const TRACE_WINDOW: usize = 100;
const EVENT_WINDOW: usize = 300;
const RECEIPT_RETENTION: usize = 256;
const RECEIPT_WINDOW: usize = 32;

fn default_configuration() -> Result<Configuration, String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/default.json");
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DEFAULT_CONFIGURATION.to_owned(),
        Err(error) => return Err(format!("Cannot read default configuration: {error}")),
    };
    scheduler_core::parse_configuration(&source).map_err(|e| e.to_string())
}

fn new_simulation(configuration: Configuration, options: SimulationOptions, run_id: String) -> Result<Simulation, String> {
    Simulation::new(configuration, options, run_id).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct Controls { start: bool, pause: bool, resume: bool, step: bool, reset: bool }

#[derive(Serialize)]
struct CncLayout { cavity_ids: std::collections::BTreeSet<String> }
#[derive(Serialize)]
struct AmrLayout { slot_ids: std::collections::BTreeSet<String>, allow_mixed_payload: bool }
#[derive(Serialize)]
struct SnapshotConfig {
    models: BTreeMap<String, scheduler_core::Model>, work_orders: BTreeMap<String, scheduler_core::WorkOrder>,
    lots: BTreeMap<String, scheduler_core::Lot>, recipes: BTreeMap<String, scheduler_core::Recipe>,
    cncs: BTreeMap<String, CncLayout>, amrs: BTreeMap<String, AmrLayout>,
    loading_areas: BTreeMap<String, scheduler_core::LoadingArea>,
}
impl From<scheduler_core::Config> for SnapshotConfig {
    fn from(c: scheduler_core::Config) -> Self {
        Self { models: c.models, work_orders: c.work_orders, lots: c.lots, recipes: c.recipes,
            cncs: c.cncs.into_iter().map(|(id, c)| (id, CncLayout { cavity_ids: c.cavity_ids })).collect(),
            amrs: c.amrs.into_iter().map(|(id, a)| (id, AmrLayout { slot_ids: a.slot_ids, allow_mixed_payload: a.allow_mixed_payload })).collect(),
            loading_areas: c.loading_areas }
    }
}

/// Report carries bounded runtime/logs. Snapshot separately carries the immutable
/// reset baseline for editing, never the live admissions or full metrics history.
#[derive(Serialize)]
struct SnapshotReport {
    run_id: String, status: crate::SimulationStatus, failure: Option<String>, executed_ticks: u64,
    assumptions: Vec<String>, simulation: scheduler_core::SimulationParameters, config: SnapshotConfig,
    motions: BTreeMap<String, crate::Motion>, notice: Option<String>,
    metrics: crate::metrics::Metrics, state: crate::FinalState,
    decision_records: Vec<crate::DecisionRecord>, event_log: Vec<scheduler_core::EventRecord>,
    simulation_events: Vec<crate::SimulationEvent>, dropped_simulation_events: u64,
    pending_events: Vec<crate::PendingEvent>,
}
impl From<RunReport> for SnapshotReport {
    fn from(r: RunReport) -> Self {
        Self { run_id: r.run_id, status: r.status, failure: r.failure, executed_ticks: r.executed_ticks,
            assumptions: r.configuration.assumptions.into_iter().chain(r.options.assumptions).collect(),
            simulation: r.configuration.simulation, config: r.configuration.config.into(),
            motions: r.interactive.motions, notice: r.interactive.notice,
            metrics: r.metrics, state: r.state, decision_records: r.decision_records, event_log: r.event_log,
            simulation_events: r.simulation_events, dropped_simulation_events: r.dropped_simulation_events,
            pending_events: r.pending_events }
    }
}

#[derive(Serialize)]
struct Snapshot {
    api_schema_version: u32,
    snapshot_build_us: u64,
    configuration: Configuration,
    server_id: String,
    version: u64,
    speed: f64,
    auto_running: bool,
    error: Option<String>,
    command_receipts: Vec<CommandReceipt>,
    trace_offset: u64,
    hidden_core_events: usize,
    hidden_simulation_events: usize,
    cnc_progress: BTreeMap<String, Option<f64>>,
    cnc_remaining_ms: BTreeMap<String, Option<u64>>,
    controls: Controls,
    report: SnapshotReport,
}

/// Serialize lazily once per published version; GET/command replies share the same bytes.
struct PublishedSnapshot {
    snapshot: Snapshot,
    receipts: Vec<CommandReceipt>,
    json: OnceLock<Result<(Bytes, u64), String>>,
}
impl PublishedSnapshot {
    fn new(mut snapshot: Snapshot) -> Arc<Self> {
        let receipts = snapshot.command_receipts.clone();
        let skip = snapshot.command_receipts.len().saturating_sub(RECEIPT_WINDOW);
        snapshot.command_receipts.drain(..skip);
        Arc::new(Self { snapshot, receipts, json: OnceLock::new() })
    }
    fn response(&self) -> Result<Response, ApiError> {
        match self.json.get_or_init(|| {
            let started = std::time::Instant::now();
            let result = serde_json::to_vec(&self.snapshot).map(Bytes::from).map_err(|e| e.to_string());
            if started.elapsed().as_millis() >= 1000 {
                eprintln!("Snapshot {} serialization: {} ms", self.snapshot.version, started.elapsed().as_millis());
            }
            result.map(|bytes| (bytes, micros(started.elapsed())))
        }) {
            Ok((bytes, duration)) => {
                let mut response = ([(header::CONTENT_TYPE, "application/json")], bytes.clone()).into_response();
                response.headers_mut().insert("x-snapshot-serialization-us", duration.to_string().parse().expect("numeric header"));
                Ok(response)
            },
            Err(error) => Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, error.clone())),
        }
    }
}

fn snapshot(sim: &Simulation, configuration: &Configuration, version: u64, speed: f64, error: Option<String>) -> Snapshot {
    let build_started = std::time::Instant::now();
    let report = sim.report_window(TRACE_WINDOW, EVENT_WINDOW);
    let mut cnc_progress = BTreeMap::new();
    let mut cnc_remaining_ms = BTreeMap::new();
    for (id, runtime) in &report.state.cncs {
        let batch = report.state.batches.iter().find(|(_, b)| {
            report.configuration.config.recipes[&b.recipe_id].cnc_id == *id && !matches!(b.phase, BatchPhase::Closed | BatchPhase::Cancelled)
        });
        let progress = if runtime.needs_reconciliation { None } else if let Some((batch_id, b)) = batch {
            if b.phase == BatchPhase::Running {
                let start = report.state.tasks.values().find(|t| t.batch_id.as_ref() == Some(batch_id) &&
                    matches!(t.kind, TaskKind::StartCycle) && t.status == TaskStatus::Completed).and_then(|t| t.finished_at);
                start.map(|at| ((report.metrics.elapsed_ms.saturating_sub(at)) as f64 /
                    report.configuration.config.recipes[&b.recipe_id].cycle_ms as f64).clamp(0.0, 1.0))
            } else { Some(if matches!(b.phase, BatchPhase::Completed | BatchPhase::Unloading) { 1.0 } else { 0.0 }) }
        } else { Some(0.0) };
        cnc_progress.insert(id.clone(), progress);
        let remaining = if runtime.needs_reconciliation { None } else {
            batch.and_then(|(batch_id, _)| report.pending_events.iter().find_map(|e| match &e.payload {
                crate::ScheduledPayload::Feedback { envelope } if matches!(&envelope.feedback, Feedback::CycleCompleted { batch_id: b, .. } if b == batch_id) => Some(e.due_at.saturating_sub(report.metrics.elapsed_ms)),
                _ => None,
            }))
        };
        cnc_remaining_ms.insert(id.clone(), remaining);
    }
    let cut = sim.retained_decision_count().saturating_sub(TRACE_WINDOW);
    let trace_offset = report.dropped_decision_records + cut as u64;
    let hidden_core_events = sim.state().event_log().len().saturating_sub(EVENT_WINDOW);
    let hidden_simulation_events = sim.retained_simulation_event_count().saturating_sub(EVENT_WINDOW);
    let server_id = report.run_id.rsplit_once('-').map(|(prefix, _)| prefix).unwrap_or(&report.run_id).to_string();
    let running = sim.running();
    let controls = Controls { start: !running && report.executed_ticks == 0 && sim.can_advance(),
        resume: !running && report.executed_ticks > 0 && sim.can_advance(), pause: running,
        step: !running && sim.can_advance(), reset: true };
    let mut next = Snapshot { command_receipts: Vec::new(), api_schema_version: 7, snapshot_build_us: 0, configuration: configuration.clone(), server_id, version, speed, auto_running: running, controls, error, trace_offset,
        hidden_core_events, hidden_simulation_events, cnc_progress, cnc_remaining_ms, report: report.into() };
    next.snapshot_build_us = micros(build_started.elapsed());
    next
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Start, Pause, Resume, Step,
    Reset {
        #[serde(default)] configuration: Option<Configuration> },
    Speed { multiplier: f64 },
    Interact { action: Interaction },
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandRequest { expected_run_id: String, request_id: String, command: Command }
#[derive(Clone, Serialize)]
struct CommandReceipt {
    request_id: String, source_run_id: String, result_run_id: String, version: u64,
    queue_us: u64, execution_us: u64, error: Option<String>,
}
fn micros(duration: Duration) -> u64 { duration.as_micros().min(u64::MAX as u128) as u64 }
#[derive(Debug)]
struct OwnerRequest { request: CommandRequest, queued_at: std::time::Instant }
#[derive(Clone)]
struct Api {
    commands: mpsc::Sender<OwnerRequest>,
    snapshots: watch::Receiver<Arc<PublishedSnapshot>>,
}
type ApiError = (StatusCode, Json<serde_json::Value>);
fn api_error(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(serde_json::json!({ "error": message.into() })))
}

async fn read_snapshot(State(api): State<Api>) -> Result<Response, ApiError> {
    // No simulation method, Scheduler evaluation, clock advance or command here.
    let published = Arc::clone(&*api.snapshots.borrow());
    tokio::task::spawn_blocking(move || published.response()).await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}
/// Reads the Owner's published receipt ledger; never queues or executes work.
async fn command_status(State(api): State<Api>, Path(request_id): Path<String>) -> Json<serde_json::Value> {
    let published = api.snapshots.borrow();
    let receipt = published.receipts.iter().find(|r| r.request_id == request_id);
    Json(serde_json::json!({
        "server_id": published.snapshot.server_id, "version": published.snapshot.version,
        "run_id": published.snapshot.report.run_id,
        "status": if receipt.is_some() { "completed" } else { "unknown" }, "receipt": receipt,
    }))
}

fn json_body<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    let text = std::str::from_utf8(body).map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    scheduler_core::parse_json(text).map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))
}
async fn command(State(api): State<Api>, body: Bytes) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let mut value: serde_json::Value = json_body(&body)?;
    if let Some(configuration) = value.get_mut("command").and_then(|v| v.get_mut("configuration")) {
        if !configuration.is_null() {
            let source = serde_json::to_string(configuration).map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
            let normalized = scheduler_core::parse_configuration(&source).map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
            *configuration = serde_json::to_value(normalized).map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
        }
    }
    let request: CommandRequest = serde_json::from_value(value).map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    if request.request_id.is_empty() || request.request_id.len() > 128 {
        return Err(api_error(StatusCode::BAD_REQUEST, "request_id must contain 1..128 bytes"));
    }
    if request.expected_run_id != api.snapshots.borrow().snapshot.report.run_id {
        return Err(api_error(StatusCode::CONFLICT, "Stale run. Read Snapshot before another command"));
    }
    let request_id = request.request_id.clone();
    api.commands.try_send(OwnerRequest { request, queued_at: std::time::Instant::now() })
        .map_err(|_| api_error(StatusCode::SERVICE_UNAVAILABLE, "Command queue unavailable or full"))?;
    // Acceptance is not execution confirmation. Completion/error is published in
    // command_receipts by the same Owner that applies the command.
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({ "request_id": request_id, "accepted": true }))))
}
async fn controls_config() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "poll_ms":500, "speed_min":0.1, "speed_max":100.0 }))
}

fn tick_interval(sim: &Simulation, speed: f64) -> Duration {
    Duration::from_secs_f64((sim.state().configuration().simulation.tick_ms as f64 / speed / 1000.0).max(0.001))
}

async fn own_simulation(mut sim: Simulation, mut requests: mpsc::Receiver<OwnerRequest>, snapshots: watch::Sender<Arc<PublishedSnapshot>>) {
    let mut configuration = sim.state().configuration().clone();
    let server_id = sim.state().run_id().rsplit_once('-').expect("web run ID has a sequence").0.to_string();
    let mut speed = 1.0;
    let mut version = 0u64;
    let mut run_number = 1u64;
    let mut deadline = tokio::time::Instant::now();
    let mut receipts: Vec<CommandReceipt> = Vec::new();
    loop {
        tokio::select! {
            // Once due, a Tick wins over command traffic. No accumulated catch-up burst.
            biased;
            _ = tokio::time::sleep_until(deadline), if sim.running() => {
                let result = sim.step();
                let mut error = result.err().map(|e| e.to_string());
                if error.is_some() || sim.should_stop_automatic() {
                    if let Err(e) = sim.pause() { error.get_or_insert_with(|| e.to_string()); }
                }
                version += 1;
                let mut next = snapshot(&sim, &configuration, version, speed, error);
                next.command_receipts = receipts.clone();
                snapshots.send_replace(PublishedSnapshot::new(next));
                deadline = tokio::time::Instant::now() + tick_interval(&sim, speed);
            }
            request = requests.recv() => {
                let Some(OwnerRequest { request, queued_at }) = request else { break };
                // Duplicate IDs never execute again while their receipt is retained.
                if receipts.iter().any(|r| r.request_id == request.request_id) { continue; }
                let queue_us = micros(queued_at.elapsed());
                let queue_ms = queue_us / 1000;
                let started_at = std::time::Instant::now();
                let request_id = request.request_id;
                let source_run_id = request.expected_run_id.clone();
                let result: Result<(), String> = (|| {
                    if request.expected_run_id != sim.state().run_id() {
                        return Err("Stale run. Refresh Snapshot before sending another command".into());
                    }
                    match request.command {
                        Command::Start | Command::Resume => {
                            if !sim.can_advance() { return Err("Inspect production status or Reset before continuing".into()); }
                            if !sim.running() {
                                sim.start().map_err(|e| e.to_string())?;
                                deadline = tokio::time::Instant::now() + tick_interval(&sim, speed);
                            }
                        }
                        Command::Pause => { sim.pause().map_err(|e| e.to_string())?; }
                        Command::Step => {
                            if sim.running() { return Err("Pause before Step".into()); }
                            if !sim.can_advance() { return Err("Inspect production status or Reset before Step".into()); }
                            sim.step().map_err(|e| e.to_string())?;
                        }
                        Command::Reset { configuration: custom } => {
                            let next_number = run_number.checked_add(1).ok_or("Run counter overflow")?;
                            let data = custom.unwrap_or_else(|| configuration.clone());
                            let replacement = new_simulation(data.clone(), SimulationOptions::default(), format!("{server_id}-{next_number}"))?;
                            configuration = data;
                            sim = replacement; run_number = next_number;
                        }
                        Command::Speed { multiplier } => {
                            if !multiplier.is_finite() || !(0.1..=100.0).contains(&multiplier) { return Err("Speed must be 0.1..100".into()); }
                            speed = multiplier;
                            if sim.running() { deadline = tokio::time::Instant::now() + tick_interval(&sim, speed); }
                        }
                        Command::Interact { action } => { sim.interact(action).map_err(|e| e.to_string())?; }
                    }
                    if sim.should_stop_automatic() && sim.running() { sim.pause().map_err(|e| e.to_string())?; }
                    Ok(())
                })();
                // A rejected API command must not pause a healthy running simulation.
                if result.is_err() && sim.failure().is_some() {
                    let _ = sim.pause();
                }
                version += 1;
                let error = result.as_ref().err().cloned();
                if queue_ms >= 1000 || started_at.elapsed().as_millis() >= 1000 {
                    eprintln!("Command {request_id}: queue={queue_ms} ms; execution={} ms", started_at.elapsed().as_millis());
                }
                if receipts.len() == RECEIPT_RETENTION { receipts.remove(0); }
                receipts.push(CommandReceipt { request_id, source_run_id, result_run_id: sim.state().run_id().into(), version,
                    queue_us, execution_us: micros(started_at.elapsed()), error: error.clone() });
                let mut next = snapshot(&sim, &configuration, version, speed, error);
                next.command_receipts = receipts.clone();
                let next = PublishedSnapshot::new(next);
                snapshots.send_replace(next);
            }
        }

    }
}

pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let data = default_configuration().map_err(std::io::Error::other)?;
    let sim = new_simulation(data.clone(), SimulationOptions::default(), format!("web-{epoch}-1")).map_err(std::io::Error::other)?;
    let initial = PublishedSnapshot::new(snapshot(&sim, &data, 0, 1.0, None));
    let (publish, snapshots) = watch::channel(initial);
    let (commands, receive) = mpsc::channel(32);
    // Keep the single Simulation owner separate from async HTTP workers.
    // The Simulation still has exactly one owner and commands remain serialized.
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || runtime.block_on(own_simulation(sim, receive, publish)));
    let app = Router::new().route("/api/controls", get(controls_config)).route("/api/snapshot", get(read_snapshot))
        .route("/api/commands", post(command)).route("/api/commands/{request_id}", get(command_status)).with_state(Api { commands, snapshots });
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 3000)).await?;
    println!("Scheduler REST: http://127.0.0.1:3000/api/snapshot (paused; polling never advances time)");
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queue_acceptance_does_not_wait_for_owner_or_scheduler() {
        let data = scheduler_core::parse_configuration(DEFAULT_CONFIGURATION).unwrap();
        let sim = new_simulation(data.clone(), SimulationOptions::default(), "web-test-1".into()).unwrap();
        let initial = PublishedSnapshot::new(snapshot(&sim, &data, 0, 1.0, None));
        let (_publish, snapshots) = watch::channel(initial);
        let (commands, mut receive) = mpsc::channel(1);
        let api = Api { commands, snapshots };
        let body = Bytes::from_static(br#"{"expected_run_id":"web-test-1","request_id":"request-1","command":{"kind":"start"}}"#);
        // The receiver is deliberately not processing commands.
        let (status, Json(ack)) = tokio::time::timeout(Duration::from_millis(100), command(State(api), body)).await.unwrap().unwrap();
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(ack["request_id"], "request-1");
        assert_eq!(receive.try_recv().unwrap().request.request_id, "request-1");
        assert!(!sim.running());
    }

    fn owner_fixture() -> (Simulation, mpsc::Sender<OwnerRequest>, mpsc::Receiver<OwnerRequest>, watch::Sender<Arc<PublishedSnapshot>>, watch::Receiver<Arc<PublishedSnapshot>>) {
        let data = scheduler_core::parse_configuration(DEFAULT_CONFIGURATION).unwrap();
        let sim = new_simulation(data.clone(), SimulationOptions::default(), "web-test-1".into()).unwrap();
        let initial = PublishedSnapshot::new(snapshot(&sim, &data, 0, 1.0, None));
        let (publish, snapshots) = watch::channel(initial);
        let (commands, receive) = mpsc::channel(32);
        (sim, commands, receive, publish, snapshots)
    }

    #[tokio::test]
    async fn queued_old_run_is_rejected_after_reset_and_receipt_names_both_runs() {
        let (sim, commands, receive, publish, snapshots) = owner_fixture();
        for (id, command) in [("reset", Command::Reset { configuration: None }), ("old-start", Command::Start)] {
            commands.try_send(OwnerRequest { request: CommandRequest { expected_run_id: "web-test-1".into(), request_id: id.into(), command }, queued_at: std::time::Instant::now() }).unwrap();
        }
        drop(commands);
        own_simulation(sim, receive, publish).await;
        let published = snapshots.borrow();
        assert_eq!(published.snapshot.report.run_id, "web-test-2");
        assert_eq!(published.snapshot.version, 2);
        assert!(!published.snapshot.auto_running);
        let reset = &published.receipts[0];
        assert_eq!(reset.source_run_id, "web-test-1");
        assert_eq!(reset.result_run_id, "web-test-2");
        assert_eq!(reset.version, 1);
        assert!(reset.error.is_none());
        assert!(published.receipts[1].error.as_ref().unwrap().contains("Stale run"));
    }

    #[tokio::test]
    async fn duplicate_reset_id_does_not_create_another_run() {
        let (sim, commands, receive, publish, snapshots) = owner_fixture();
        for _ in 0..2 {
            commands.try_send(OwnerRequest { request: CommandRequest {
                expected_run_id: "web-test-1".into(), request_id: "same-reset".into(), command: Command::Reset { configuration: None },
            }, queued_at: std::time::Instant::now() }).unwrap();
        }
        drop(commands);
        own_simulation(sim, receive, publish).await;
        assert_eq!(snapshots.borrow().snapshot.report.run_id, "web-test-2");
        assert_eq!(snapshots.borrow().receipts.len(), 1);
    }

    #[tokio::test]
    async fn status_reads_receipts_outside_snapshot_window_without_running_scheduler() {
        let (sim, commands, _receive, publish, snapshots) = owner_fixture();
        let data = sim.state().configuration().clone();
        let mut next = snapshot(&sim, &data, 40, 1.0, None);
        next.command_receipts = (0..40).map(|i| CommandReceipt {
            request_id: format!("request-{i}"), source_run_id: "web-test-1".into(), result_run_id: "web-test-1".into(),
            version: i+1, queue_us: 0, execution_us: 0, error: None,
        }).collect();
        publish.send_replace(PublishedSnapshot::new(next));
        assert_eq!(snapshots.borrow().snapshot.command_receipts.len(), RECEIPT_WINDOW);
        let api = Api { commands, snapshots };
        let Json(found) = command_status(State(api.clone()), Path("request-0".into())).await;
        assert_eq!(found["status"], "completed");
        let Json(missing) = command_status(State(api.clone()), Path("not-recorded".into())).await;
        assert_eq!(missing["status"], "unknown");
        let response = read_snapshot(State(api.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key("x-snapshot-serialization-us"));
        assert_eq!(api.snapshots.borrow().snapshot.version, 40);
        assert_eq!(sim.retained_decision_count(), 0);
    }

    #[tokio::test]
    async fn admission_rejects_stale_run_without_enqueuing() {
        let (_sim, commands, mut receive, _publish, snapshots) = owner_fixture();
        let api = Api { commands, snapshots };
        let body = Bytes::from_static(br#"{"expected_run_id":"web-test-0","request_id":"stale","command":{"kind":"start"}}"#);
        let (status, _) = command(State(api), body).await.unwrap_err();
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(receive.try_recv().is_err());
    }

}
