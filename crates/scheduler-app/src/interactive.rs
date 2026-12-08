//! Device settings and operator inputs. Device phases live in Simulation.
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmrSimulation { pub initial_endpoint: Endpoint, pub empty_travel_ms: Millis }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractiveSettings {
    pub amrs: BTreeMap<Id, AmrSimulation>,
    pub max_ticks: u64, pub max_core_events: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Motion {
    pub task_id: Option<Id>, pub phase: String,
    pub from: Endpoint, pub to: Endpoint, pub started_at: Millis, pub due_at: Millis,
    pub workpiece_id: Option<Id>,
    pub frozen_at: Option<Millis>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InteractiveState {
    pub settings: InteractiveSettings, pub motions: BTreeMap<Id, Motion>,
    pub limit_reached: bool, pub notice: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Interaction {
    Input { action: InputAction },
    ConfirmSetup { cnc_id: Id, recipe_id: Id },
    AmrBusy { amr_id: Id, busy: bool },
    AddPieces { area_id: Id, quantity: usize, next_operation: usize, #[serde(default)] model_id: Option<Id> },
    SetLoadingMode { mode: LoadingMode },
    MoveManualPiece { amr_id: Id, workpiece_id: Id, source: Position, destination: Position },
}

impl InteractiveSettings {
    pub fn for_configuration(configuration: &Configuration) -> Result<Self> {
        validate_configuration(configuration)?;
        let amrs = configuration.config.amrs.iter().map(|(id, a)| {
            let endpoint = a.serves.iter().find(|e| matches!(e, Endpoint::LoadingArea(_)))
                .or_else(|| a.serves.iter().next()).ok_or_else(|| Error("AMR has no served endpoint".into()))?;
            Ok((id.clone(), AmrSimulation { initial_endpoint: endpoint.clone(), empty_travel_ms: a.empty_travel_ms }))
        }).collect::<Result<BTreeMap<_, _>>>()?;
        Ok(Self { amrs, max_ticks: 100000, max_core_events: 100000 })
    }
}

impl InteractiveState {
    pub(super) fn new(settings: InteractiveSettings, state: &State) -> Result<Self> {
        ensure(settings.max_ticks > 0 && settings.max_core_events > 0,
            "Invalid simulation history limits")?;
        ensure(settings.amrs.keys().eq(state.amrs().keys()), "Configure endpoints for every AMR")?;
        for (id, a) in &settings.amrs {
            ensure(a.empty_travel_ms > 0 && state.config().amrs[id].serves.contains(&a.initial_endpoint), "Invalid initial AMR endpoint/empty travel time")?;
        }
        let now = state.now_ms();
        let motions = settings.amrs.iter().map(|(id, a)| (id.clone(), Motion { task_id: None,
            phase: "idle".into(), from: a.initial_endpoint.clone(), to: a.initial_endpoint.clone(),
            started_at: now, due_at: now, workpiece_id: None, frozen_at: None })).collect();
        Ok(Self { settings, motions, limit_reached: false, notice: None })
    }
}

impl Simulation {
    pub fn should_stop_automatic(&self) -> bool {
        self.failure.is_some() || self.interactive.limit_reached ||
            matches!(self.status, SimulationStatus::Complete | SimulationStatus::Empty | SimulationStatus::Blocked)
    }

    pub(super) fn update_limits(&mut self) {
        let settings = &self.interactive.settings;
        let limit = self.ticks >= settings.max_ticks || self.state.event_log().len() >= settings.max_core_events;
        if limit {
            let i = &mut self.interactive; i.limit_reached = true;
            i.notice = Some("Đã chạm giới hạn thời gian/lịch sử. Tạm dừng để bảo vệ bộ nhớ; không xóa lịch sử hoặc reservation.".into());
        }
    }

    pub fn interact(&mut self, action: Interaction) -> Result<()> {
        self.update_limits();
        ensure(self.failure.is_none() && !self.interactive.limit_reached, "Phiên mô phỏng đã lỗi hoặc chạm giới hạn thời gian/lịch sử. Cần Reset trước khi thao tác tiếp.")?;
        let detail = format!("{action:?}");
        let admitted = matches!(&action, Interaction::AddPieces { .. });
        let loading_edit = matches!(&action, Interaction::SetLoadingMode { .. } | Interaction::MoveManualPiece { .. });
        let revision = self.state.revision();
        let result = self.interact_inner(action);
        if result.is_err() && self.state.revision() != revision { self.remember_failure(&result); }
        self.log(None, if result.is_ok() { "manual_applied" } else { "manual_rejected" }, "operator", format!("{detail}; result={result:?}"));
        result?;
        let progress = (|| {
            self.freeze_uncertain_motions();
            if self.state.revision() != revision { self.observe()?; }
            // Acknowledge physical edits before searching production plans. Auto
            // evaluates the dirty snapshot at the next tick; paused stays paused.
            if self.running() && !admitted && !loading_edit { self.schedule()?; }
            self.update_limits();
            validate_state(&self.state)?;
            self.refresh_status();
            Ok(())
        })();
        self.remember_failure(&progress);
        progress
    }

    fn interact_inner(&mut self, action: Interaction) -> Result<()> {
        match action {
            Interaction::Input { action } => self.apply_input(&action),
            Interaction::ConfirmSetup { cnc_id, recipe_id } => execution::confirm_setup(&mut self.state, &cnc_id, &recipe_id),
            Interaction::AmrBusy { amr_id, busy } => execution::set_amr_busy(&mut self.state, &amr_id, busy),
            Interaction::AddPieces { area_id, quantity, next_operation, model_id } => execution::admit_workpieces(&mut self.state, &area_id, quantity, next_operation, model_id.as_deref()),
            Interaction::SetLoadingMode { mode } => execution::set_loading_mode(&mut self.state, mode),
            Interaction::MoveManualPiece { amr_id, workpiece_id, source, destination } => execution::move_manual_piece(&mut self.state, &amr_id, &workpiece_id, &source, &destination),
        }
    }

}
