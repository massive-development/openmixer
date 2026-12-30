//! The Tauri window's header host: the Automix strip, the latency readout, the loudness meter and
//! the Record button read the services through it, and its presses go to the same ids the old GPUI header used (`automix.start | skip |
//! cancel`, `record.toggle`). The Off | On switch and the length chip are edits of the Automix
//! settings, so they go through the settings host (`gui_tauri_settings`), which owns the one copy
//! of the preferences.

use om_core::{
    AutomixSnapshot, BroadcastSnapshot, ParameterRouter, ParameterTarget, RecordSnapshot,
};
use om_engine::{DjEngine, LoudnessReading};
use om_ui::settings::AudioStats;
use om_ui_tauri::{AutomixAction, HeaderHost};
use openmixer::audio_settings::SharedOutput;
use openmixer::automix_service::AutomixShared;
use openmixer::broadcast_service::BroadcastService;
use openmixer::laser_service::{LaserPhase, LaserService};
use openmixer::plugin_slots::PluginHealth;
use openmixer::record_service::RecordService;
use std::sync::Arc;

pub struct TauriHeader {
    engine: Arc<DjEngine>,
    router: Arc<ParameterRouter>,
    automix: Arc<AutomixShared>,
    record: Arc<RecordService>,
    broadcast: Arc<BroadcastService>,
    laser: Arc<LaserService>,
    output: SharedOutput,
    plugins: Arc<PluginHealth>,
}

impl TauriHeader {
    /// Also starts the loudness meter, which is off until something shows it.
    pub fn new(
        engine: Arc<DjEngine>,
        router: Arc<ParameterRouter>,
        automix: Arc<AutomixShared>,
        record: Arc<RecordService>,
        broadcast: Arc<BroadcastService>,
        laser: Arc<LaserService>,
        output: SharedOutput,
    ) -> Self {
        if let Err(error) = engine.loudness().enable() {
            tracing::warn!(%error, "loudness meter not started");
        }
        Self {
            engine,
            router,
            automix,
            record,
            broadcast,
            laser,
            output,
            plugins: Arc::default(),
        }
    }

    /// Adds a plugin that stopped or cannot keep up to the notice.
    pub fn watching(mut self, plugins: Arc<PluginHealth>) -> Self {
        self.plugins = plugins;
        self
    }
}

impl HeaderHost for TauriHeader {
    fn automix(&self) -> AutomixSnapshot {
        self.automix.snapshot()
    }

    fn record(&self) -> (RecordSnapshot, String) {
        (self.engine.snapshot().record, self.record.last_error())
    }

    fn press_automix(&self, action: AutomixAction) {
        let _ = self.router.set_parameter(action.id(), 1.0);
    }

    fn choose_next(&self, track_id: Option<i64>) {
        self.automix.choose_next(track_id);
    }

    fn toggle_record(&self) {
        let _ = self.router.set_parameter("record.toggle", 1.0);
    }

    fn broadcast(&self) -> (BroadcastSnapshot, String) {
        (
            self.engine.snapshot().broadcast,
            self.broadcast.last_error(),
        )
    }

    fn toggle_broadcast(&self) {
        let _ = self.router.set_parameter("broadcast.toggle", 1.0);
    }

    fn audio(&self) -> AudioStats {
        self.output.lock().stats()
    }

    fn audio_notice(&self) -> Option<String> {
        let output = self.output.lock().notice();
        output.or_else(|| self.plugins.notice())
    }

    fn loudness(&self) -> LoudnessReading {
        self.engine.loudness().reading()
    }

    fn laser_armed(&self) -> bool {
        matches!(
            self.laser.status().phase,
            LaserPhase::Armed | LaserPhase::Connecting
        )
    }

    fn disarm_laser(&self) {
        let _ = self.router.set_parameter("laser.disarm", 1.0);
    }

    fn shut_down_laser(&self) {
        self.laser.shutdown();
    }

    fn reset_loudness(&self) {
        self.engine.loudness().reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::Namespace;
    use om_laser::Dac;
    use om_ui::preferences::LaserPrefs;
    use openmixer::startup::mock_output;

    /// A DAC that takes frames and drives nothing.
    struct Silent;

    impl Dac for Silent {
        fn send(&mut self, _frame: &[om_laser::Point]) -> Result<(), om_laser::LaserError> {
            std::thread::sleep(std::time::Duration::from_millis(1));
            Ok(())
        }

        fn close(&mut self) {}
    }

    fn header() -> TauriHeader {
        let (engine, _audio) = DjEngine::new(2);
        let engine = Arc::new(engine);
        let router = Arc::new(ParameterRouter::new());
        let automix = AutomixShared::new();
        router.register_typed(Namespace::Automix, automix.control());
        let record = RecordService::new(engine.recorder_handle(), &Default::default());
        router.register_typed(Namespace::Record, record.clone());
        let broadcast = BroadcastService::new(engine.broadcast_handle(), &Default::default());
        router.register_typed(Namespace::Broadcast, broadcast.clone());
        let level = openmixer::laser_level::engine_level(&engine);
        let laser = LaserService::new(level, &Default::default());
        router.register_typed(Namespace::Laser, laser.clone());
        TauriHeader::new(
            engine,
            router,
            automix,
            record,
            broadcast,
            laser,
            mock_output(),
        )
    }

    #[test]
    fn the_badge_disarms_through_the_control_id() {
        let header = header();
        header
            .laser
            .set_connector(Arc::new(|_, _| Ok(Box::new(Silent) as Box<dyn Dac>)));
        header.laser.set_prefs(&LaserPrefs {
            host: "dac".into(),
            ..LaserPrefs::default()
        });
        header.laser.arm(true).unwrap();
        assert!(header.laser_armed());
        header.disarm_laser();
        let done = om_testing::wait::wait_until(
            std::time::Duration::from_secs(3),
            om_testing::wait::DEFAULT_POLL,
            || !header.laser_armed(),
        );
        assert!(done);
    }

    #[test]
    fn a_press_without_a_library_is_routed_and_harmless() {
        let header = header();
        for action in [
            AutomixAction::Start,
            AutomixAction::Skip,
            AutomixAction::Cancel,
        ] {
            header.press_automix(action);
        }
        assert!(!header.automix().enabled);
        assert!(!header.record().0.recording);
    }

    #[test]
    fn the_loudness_meter_runs_and_the_readout_follows_the_device() {
        let header = header();
        assert!(header.engine.loudness().is_enabled());
        assert_eq!(header.loudness().frames_measured, 0);
        header.reset_loudness();
        assert!(header.audio().output_path_ms() > 0.0);
    }

    #[test]
    fn the_snapshots_follow_the_services() {
        let header = header();
        header.automix.control().set_enabled(true);
        header.automix.control().set_enabled(false);
        assert!(!header.automix().enabled);
        assert_eq!(header.record().1, "");
        assert_eq!(header.broadcast().1, "");
    }

    #[test]
    fn the_on_air_button_without_a_server_says_why_and_stays_off() {
        let header = header();
        header.toggle_broadcast();
        let (snapshot, error) = header.broadcast();
        assert!(!snapshot.live && !snapshot.connecting);
        assert!(error.contains("Settings"), "{error}");
    }
}
