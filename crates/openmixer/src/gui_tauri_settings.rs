//! The Tauri window's settings host: the same preference edits the GPUI overlay makes (the
//! `om-ui` settings pages over the shared output), saved and pushed into the subsystems as GPUI's
//! `apply_changes` does.

use crate::gui_tauri_devices::Devices;
use crate::gui_tauri_laser::{edit_laser, laser_page, laser_status_dto};
use crate::gui_tauri_timecode::{edit_timecode, timecode_page, timecode_status_dto};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use om_dvs::{CalibrationIssue, Channel, SignalState};
use om_engine::{SyncMode, SyncSettings};
use om_lighting::dmx::{MAX_DMX_FPS, MAX_FIXTURES, MAX_FIXTURE_COUNT, MAX_UNIVERSE};
use om_lighting::{band_label, BAND_COUNT, MAX_LED_COUNT};
use om_ui::main_layout::resolve_density;
use om_ui::preferences::RECORD_FORMATS;
use om_ui::preferences::{
    valid_live_tier, valid_stem_device, AutomixPrefs, DmxPrefs, LibraryPrefs, LightingPrefs,
    LinkPrefs, OscPrefs, Preferences, DVS_DECKS, MAX_BPM_GAP_PERCENT, MAX_CONNECTOR_CLIENTS,
    MAX_DMX_PRIORITY, MAX_DVS_VINYL_SECONDS, MAX_LIGHTING_FPS, MAX_LIGHTING_GAMMA,
    MAX_LIGHTING_SENSITIVITY, MAX_LINK_OFFSET_MS, MAX_OSC_RATE, MAX_VIDEO_FPS, MAX_VIDEO_HEIGHT,
    MAX_VIDEO_OFFSET_SECONDS, MAX_VIDEO_WIDTH, MIN_DMX_FPS, MIN_DVS_VINYL_SECONDS,
    MIN_LIGHTING_FPS, MIN_LIGHTING_GAMMA, MIN_LIGHTING_SENSITIVITY, MIN_OSC_RATE, MIN_VIDEO_FPS,
    MIN_VIDEO_HEIGHT, MIN_VIDEO_WIDTH,
};
use om_ui::settings::{
    length_label, stats_text, sync_mode_label, sync_mode_note, AppearanceSettingsPage,
    AudioSettingsModel, AudioSettingsPage, AutomixSettingsPage, BroadcastSettingsPage,
    ConnectorSettingsPage, DiscordSettingsPage, DmxSettingsPage, DvsSettingsPage, KeepEvent,
    LibrarySettingsPage, LightingSettingsPage, LinkSettingsPage, OscSettingsPage, QueueChoice,
    RecordSettingsPage, SettingsResult, StemsSettingsPage, VideoSettingsPage, BITRATE_CHOICES,
    LENGTH_CHOICES, RECORD_FORMAT_LABELS, STYLE_LABELS, SYNC_MODE_ORDER,
};
use om_ui::theme::{Density, DensityChoice};
use om_ui_tauri::{
    AppearanceChange, AppearancePage, AppearanceResult, AudioChange, AudioDeviceEntry, AudioPage,
    AutomixChange, AutomixPage, BroadcastChange, BroadcastPage, ConnectorChange, ConnectorPage,
    ConnectorStatus, DevicesHost, DiscordChange, DiscordPage, DiscordStatus, DmxChange, DmxLimits,
    DmxPage, DvsChange, DvsIssue, DvsPage, DvsStatus, FormatChoice, KeepChoice, LengthChoice,
    LibraryPrefsChange, LibraryPrefsPage, LightingChange, LightingDiscovery, LightingEffectiveMode,
    LightingFound, LightingLimits, LightingPage, LightingPhase, LightingSearch, LightingSetup,
    LightingStatus, OscChange, OscLimits, OscPage, OutputStatus, QueueSource, RecordChange,
    RecordPage, SettingsHost, ShellTheme, StemsPrefsChange, StemsPrefsPage, SyncChange,
    SyncModeChoice, SyncPage, ThemeChoice, VideoChange, VideoDeckPage, VideoDeckStatus, VideoFeed,
    VideoFrameDto, VideoPage, VideoStatus,
};
use om_ui_tauri::{LaserChange, LaserPage, LaserStatusDto};
use om_ui_tauri::{LinkChange, LinkPage, LinkStatusDto};
use om_ui_tauri::{TimecodeChange, TimecodePage, TimecodeStatusDto};
use openmixer::app_targets::AudioDeviceControl;
use openmixer::audio_settings::SharedOutput;
use openmixer::automix_settings::AppAutomixSettings;
use openmixer::broadcast_service::AppBroadcastHost;
use openmixer::composition::AppComposition;
use openmixer::connector_service::{AppConnectorHost, ConnectorService};
use openmixer::discord_service::{AppDiscordHost, DiscordBotService};
use openmixer::dmx_service::{AppDmxHost, DmxService};
use openmixer::dvs_service::{self, AppDvsHost};
use openmixer::lighting_service::{self, AppLightingHost, LightingService};
use openmixer::link_service::{AppLinkHost, LinkService, LinkStatus};
use openmixer::net_output::NetStatus;
use openmixer::osc_service::{AppOscHost, OscService};
use openmixer::record_service::{default_folder, AppRecordHost};
use openmixer::video_service::VideoService;
use openmixer::video_service::{self, AppVideoHost};
use std::cell::{Cell, RefCell, RefMut};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Longest the window waits for the keychain before showing the Discord page without it.
const TOKEN_READ_WAIT: Duration = Duration::from_millis(500);

/// Holds the settings folder for this run; a second copy is refused rather than overwriting the
/// first copy's preferences.
pub(crate) fn lock_instance(
    prefs_file: &std::path::Path,
) -> Result<Option<om_library::FileLock>, String> {
    om_ui::preferences::lock_instance(prefs_file)
        .map_err(|error| format!("could not lock the settings folder: {error}"))
}

/// The shared composition and where the preferences are saved. The settings pages share one
/// store, and every page edits the composition's own preferences, so a page never saves a section
/// another page changed since it last looked.
pub struct PrefsStore {
    composition: Rc<RefCell<AppComposition>>,
    output: SharedOutput,
    prefs_file: PathBuf,
    /// Why the last save did not happen; `None` once one succeeds.
    save_problem: RefCell<Option<String>>,
}

impl PrefsStore {
    pub fn new(
        composition: Rc<RefCell<AppComposition>>,
        output: SharedOutput,
        prefs_file: PathBuf,
    ) -> Self {
        Self {
            composition,
            output,
            prefs_file,
            save_problem: RefCell::new(None),
        }
    }

    pub fn save_problem(&self) -> Option<String> {
        self.save_problem.borrow().clone()
    }

    /// The folder of the preferences file, where the app's other user files go.
    pub fn folder(&self) -> &Path {
        self.prefs_file.parent().unwrap_or(Path::new("."))
    }

    pub fn composition(&self) -> &Rc<RefCell<AppComposition>> {
        &self.composition
    }

    /// Runs `edit` on the composition's preferences; when it says it changed something, they are
    /// saved and applied.
    pub fn edit_prefs(&self, edit: impl FnOnce(&mut Preferences) -> bool) {
        let mut composition = self.composition.borrow_mut();
        if edit(&mut composition.prefs) {
            self.save_and_apply(&mut composition);
        }
    }

    /// Saves the composition's preferences and pushes the changed sections into the subsystems.
    fn save_and_apply(&self, composition: &mut AppComposition) {
        // The connector may have generated its token since these preferences were loaded.
        let connector = &composition.connector;
        connector.keep_token(&mut composition.prefs.connector);
        let saved = openmixer::wiring::save_prefs(
            &composition.prefs,
            composition.prefs_replaceable,
            &self.prefs_file,
        );
        if let Err(problem) = &saved {
            eprintln!("openmixer: {problem}");
        }
        self.save_problem.replace(saved.err());
        let mut settings = self.output.lock();
        let pairs = settings.pairs();
        let device: &mut dyn AudioDeviceControl = &mut *settings;
        composition.apply_preferences(&pairs, Some(device), None);
    }
}

pub struct TauriSettings {
    store: Rc<PrefsStore>,
    output: SharedOutput,
    mock: bool,
    decks: usize,
    devices: Devices,
    /// The window's logical size, which an `Automatic` density follows.
    window: Cell<(i32, i32)>,
}

impl TauriSettings {
    pub fn new(store: Rc<PrefsStore>, output: SharedOutput, mock: bool, decks: usize) -> Self {
        let devices = Devices::new(Rc::clone(&store));
        Self {
            store,
            output,
            mock,
            decks,
            devices,
            window: Cell::new(crate::gui_tauri::WINDOW_SIZE),
        }
    }

    /// The size the window opens at, until the front end reports the real one.
    pub fn opening_at(self, size: (i32, i32)) -> Self {
        self.window.set(size);
        self
    }

    fn density(&self) -> Density {
        let composition = self.store.composition().borrow();
        let tokens = composition.themes.current();
        resolve_density(composition.prefs.density, tokens, self.window.get())
    }

    fn theme(&self) -> ShellTheme {
        let composition = self.store.composition().borrow();
        crate::gui_tauri::shell_theme(&composition, self.decks, self.window.get())
    }

    fn composition(&self) -> RefMut<'_, AppComposition> {
        self.store.composition().borrow_mut()
    }

    /// Runs `edit` on the composition's own preferences, the one copy every settings page edits, so
    /// a page never saves a section another page changed since it last looked. A change is saved
    /// and applied.
    fn edit(
        &self,
        edit: impl FnOnce(&mut AudioSettingsPage<'_>) -> SettingsResult,
    ) -> Result<(), String> {
        let mut composition = self.composition();
        let mut model = self.output.clone();
        let changed = edit(&mut AudioSettingsPage::new(
            &mut composition.prefs,
            &mut model,
        ))
        .map_err(|e| e.to_string())?;
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(())
    }

    /// The appearance page over the composition's own preferences (see [`Self::edit`]).
    fn edit_appearance(
        &self,
        edit: impl FnOnce(&mut AppearanceSettingsPage<'_>) -> SettingsResult,
    ) -> Result<(), String> {
        let mut composition = self.composition();
        let changed = {
            let c = &mut *composition;
            let mut page = AppearanceSettingsPage::new(&mut c.prefs, &c.themes);
            edit(&mut page).map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(())
    }

    fn appearance_page(&self) -> AppearancePage {
        let composition = self.store.composition().borrow();
        let mut prefs = composition.prefs.clone();
        let theme = prefs.theme.clone();
        let page = AppearanceSettingsPage::new(&mut prefs, &composition.themes);
        AppearancePage {
            themes: page
                .choices()
                .into_iter()
                .map(|(id, name)| ThemeChoice { id, name })
                .collect(),
            theme,
            density: density_name(page.density()).to_owned(),
        }
    }

    fn page(&self) -> AudioPage {
        let mut prefs = self.store.composition().borrow().prefs.clone();
        let mut writer = self.output.clone();
        let page = AudioSettingsPage::new(&mut prefs, &mut writer);
        let model = self.output.clone();
        let stats = self.output.lock().stats();
        AudioPage {
            device_types: model.device_types(),
            device_type: model.device_type(),
            devices: model
                .output_devices()
                .into_iter()
                .map(|d| AudioDeviceEntry {
                    id: d.id,
                    label: d.label,
                })
                .collect(),
            device: model.output_device(),
            sample_rates: model.sample_rates(),
            sample_rate: model.sample_rate(),
            buffer_sizes: model.buffer_sizes(),
            buffer_size: model.buffer_size(),
            pairs: page.pair_labels(),
            master_pair: usize::try_from(page.audio_prefs().master_pair).unwrap_or(0),
            cue_pair: page.shown_cue_pair(),
            stats: stats_text(&stats, ""),
            mock: self.mock,
        }
    }
}

fn density_name(choice: DensityChoice) -> &'static str {
    match choice {
        DensityChoice::Automatic => "automatic",
        DensityChoice::Roomy => "roomy",
        DensityChoice::Compact => "compact",
    }
}

fn density_of(name: &str) -> Result<DensityChoice, String> {
    DensityChoice::ALL
        .into_iter()
        .find(|c| density_name(*c) == name)
        .ok_or_else(|| format!("unknown density '{name}'"))
}

struct Feed(Arc<VideoService>);

/// Outputs with more pixels than this go to the window as I420: as RGBA their bytes alone hold the
/// window below the output rate. Smaller ones keep full colour resolution.
const PLANAR_ABOVE_PIXELS: u32 = 1280 * 720;

impl VideoFeed for Feed {
    fn preview(&self) -> Option<VideoFrameDto> {
        self.0.frame_png().map(|view| VideoFrameDto {
            width: view.width,
            height: view.height,
            frame: view.frame,
            png_base64: STANDARD.encode(view.png),
        })
    }

    fn output_packet(&self, after: u64, planar: bool) -> Vec<u8> {
        let frame = self.0.frame_raw();
        // Convert only a frame the window has not seen.
        let planes = frame
            .as_ref()
            .filter(|(f, n)| planar && *n != after && f.width() * f.height() > PLANAR_ABOVE_PIXELS)
            .and_then(|(f, _)| f.to_i420());
        let view = frame.as_ref().map(|(f, n)| {
            let pixels = planes.as_deref().unwrap_or_else(|| f.data());
            (f.width(), f.height(), *n, pixels)
        });
        om_ui_tauri::video_packet(view, after)
    }

    fn output_choice(&self) -> (String, bool) {
        let prefs = self.0.live_prefs();
        (prefs.output_display, prefs.output_fullscreen)
    }
}

impl SettingsHost for TauriSettings {
    fn appearance(&self) -> AppearancePage {
        self.appearance_page()
    }

    fn change_appearance(&self, change: AppearanceChange) -> Result<AppearanceResult, String> {
        match change {
            AppearanceChange::Theme(id) => self.edit_appearance(|page| page.pick(&id))?,
            AppearanceChange::Density(name) => {
                let choice = density_of(&name)?;
                self.edit_appearance(|page| Ok(page.pick_density(choice)))?;
            }
        }
        let theme = self.theme();
        Ok(AppearanceResult {
            page: self.appearance_page(),
            css: theme.css,
            strip_inks: theme.strip_inks,
        })
    }

    fn window_resized(&self, size: (i32, i32)) -> Option<ShellTheme> {
        let before = self.density();
        self.window.set(size);
        (self.density() != before).then(|| self.theme())
    }

    fn save_notice(&self) -> Option<String> {
        self.store.save_problem()
    }

    fn stems_prefs(&self) -> StemsPrefsPage {
        let stems = &self.store.composition().borrow().prefs.stems;
        StemsPrefsPage {
            max_cache_gb: stems.max_cache_gb,
            max_cache_limit: StemsSettingsPage::MAX_CACHE_GB,
            auto_prepare: stems.auto_prepare,
            auto_load: stems.auto_load,
            live: stems.live,
            device: stems.device.clone(),
            live_tier: stems.live_tier.clone(),
        }
    }

    fn change_stems_prefs(&self, change: StemsPrefsChange) -> Result<StemsPrefsPage, String> {
        let mut composition = self.composition();
        let changed = match change {
            StemsPrefsChange::MaxCacheGb(gb) => {
                let clamped = gb.clamp(1, StemsSettingsPage::MAX_CACHE_GB);
                std::mem::replace(&mut composition.prefs.stems.max_cache_gb, clamped) != clamped
            }
            StemsPrefsChange::AutoPrepare(on) => {
                std::mem::replace(&mut composition.prefs.stems.auto_prepare, on) != on
            }
            StemsPrefsChange::AutoLoad(on) => {
                std::mem::replace(&mut composition.prefs.stems.auto_load, on) != on
            }
            StemsPrefsChange::Live(on) => {
                std::mem::replace(&mut composition.prefs.stems.live, on) != on
            }
            StemsPrefsChange::Device(name) => {
                let device = valid_stem_device(&name)
                    .ok_or_else(|| format!("unknown stems device: {name}"))?;
                std::mem::replace(&mut composition.prefs.stems.device, device.to_owned()) != device
            }
            StemsPrefsChange::LiveTier(tier) => {
                if !valid_live_tier(&tier) {
                    return Err(format!("unknown stems quality: {tier}"));
                }
                std::mem::replace(&mut composition.prefs.stems.live_tier, tier.clone()) != tier
            }
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        drop(composition);
        Ok(self.stems_prefs())
    }

    fn devices(&self) -> Option<&dyn DevicesHost> {
        Some(&self.devices)
    }

    fn audio(&self) -> AudioPage {
        // An interface plugged in since the last visit is listed.
        self.output.lock().refresh();
        self.page()
    }

    fn automix(&self) -> AutomixPage {
        automix_page_of(&self.composition())
    }

    fn automix_prefs(&self) -> AutomixPrefs {
        self.composition().prefs.automix.clone()
    }

    fn change_automix(&self, change: AutomixChange) -> Result<AutomixPage, String> {
        let queue = match &change {
            AutomixChange::Queue(q) => Some(queue_choice(q)?),
            _ => None,
        };
        let mut composition = self.composition();
        let mut control = AppAutomixSettings::new(composition.automix.clone(), None);
        let changed = {
            let mut page = AutomixSettingsPage::new(&mut composition.prefs, &mut control);
            match change {
                AutomixChange::Enabled(on) => page.set_enabled(on),
                AutomixChange::Style(style) => page.set_style(style),
                AutomixChange::LengthBeats(beats) => page.set_length_beats(i64::from(beats)),
                AutomixChange::Queue(_) => {
                    page.set_queue(queue.unwrap_or(QueueChoice::WholeLibrary))
                }
                AutomixChange::Smart(on) => page.set_smart(on),
                AutomixChange::MinBpmGapPercent(p) => page.set_min_bpm_gap_percent(p),
                AutomixChange::AutostartAtEnd(on) => page.set_autostart_at_end(on),
            }
            .map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(automix_page_of(&composition))
    }

    fn record(&self) -> RecordPage {
        record_page(&self.composition().prefs.record)
    }

    fn change_record(&self, change: RecordChange) -> Result<RecordPage, String> {
        let mut composition = self.composition();
        let mut host = AppRecordHost(composition.record.clone());
        let changed = {
            let mut page = RecordSettingsPage::new(&mut composition.prefs, &mut host);
            match change {
                RecordChange::Folder(folder) => page.set_folder(&folder),
                RecordChange::Format(format) => page.set_format(&format),
                RecordChange::StopOnLowDisk(on) => page.set_stop_on_low_disk(on),
            }
            .map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(record_page(&composition.prefs.record))
    }

    fn broadcast(&self) -> BroadcastPage {
        broadcast_page(&self.composition().prefs.broadcast)
    }

    fn change_broadcast(&self, change: BroadcastChange) -> Result<BroadcastPage, String> {
        let mut composition = self.composition();
        let mut host = AppBroadcastHost(composition.broadcast.clone());
        let changed = {
            let mut page = BroadcastSettingsPage::new(&mut composition.prefs, &mut host);
            match change {
                BroadcastChange::Server(v) => page.set_server(&v),
                BroadcastChange::Mount(v) => page.set_mount(&v),
                BroadcastChange::Username(v) => page.set_username(&v),
                BroadcastChange::Password(v) => page.set_password(&v),
                BroadcastChange::Name(v) => page.set_name(&v),
                BroadcastChange::Description(v) => page.set_description(&v),
                BroadcastChange::Genre(v) => page.set_genre(&v),
                BroadcastChange::CertificateFile(v) => page.set_certificate_file(&v),
                BroadcastChange::BitrateKbps(kbps) => page.set_bitrate_kbps(kbps),
            }
            .map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(broadcast_page(&composition.prefs.broadcast))
    }

    fn connector(&self) -> ConnectorPage {
        let composition = self.composition();
        connector_page(&composition.prefs.connector, &composition.connector)
    }

    fn change_connector(&self, change: ConnectorChange) -> Result<ConnectorPage, String> {
        let mut composition = self.composition();
        let mut host = AppConnectorHost(composition.connector.clone());
        let changed = {
            let mut page = ConnectorSettingsPage::new(&mut composition.prefs, &mut host);
            edit_connector(&mut page, change).map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(connector_page(
            &composition.prefs.connector,
            &composition.connector,
        ))
    }

    fn connector_status(&self) -> ConnectorStatus {
        connector_status(&self.composition().connector)
    }

    fn discord(&self) -> DiscordPage {
        let composition = self.composition();
        // The token is read from the keychain the first time the page is asked for.
        composition.discord.load_token(TOKEN_READ_WAIT);
        discord_page(&composition.prefs.discord, &composition.discord)
    }

    fn change_discord(&self, change: DiscordChange) -> Result<DiscordPage, String> {
        let mut composition = self.composition();
        composition.discord.load_token(TOKEN_READ_WAIT);
        let mut host = AppDiscordHost(composition.discord.clone());
        let changed = {
            let mut page = DiscordSettingsPage::new(&mut composition.prefs, &mut host);
            edit_discord(&mut page, change).map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(discord_page(
            &composition.prefs.discord,
            &composition.discord,
        ))
    }

    fn discord_status(&self) -> DiscordStatus {
        discord_status(&self.composition().discord)
    }

    fn dmx(&self) -> DmxPage {
        let composition = self.composition();
        dmx_page(&composition.prefs.dmx, &composition.dmx)
    }

    fn change_dmx(&self, change: DmxChange) -> Result<DmxPage, String> {
        let mut composition = self.composition();
        let mut host = AppDmxHost(composition.dmx.clone());
        let changed = {
            let mut page = DmxSettingsPage::new(&mut composition.prefs, &mut host);
            edit_dmx(&mut page, change).map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(dmx_page(&composition.prefs.dmx, &composition.dmx))
    }

    fn dmx_status(&self) -> OutputStatus {
        output_status(self.composition().dmx.status())
    }

    fn osc(&self) -> OscPage {
        let composition = self.composition();
        osc_page(&composition.prefs.osc, &composition.osc)
    }

    fn change_osc(&self, change: OscChange) -> Result<OscPage, String> {
        let mut composition = self.composition();
        let mut host = AppOscHost(composition.osc.clone());
        let changed = {
            let mut page = OscSettingsPage::new(&mut composition.prefs, &mut host);
            edit_osc(&mut page, change).map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(osc_page(&composition.prefs.osc, &composition.osc))
    }

    fn osc_status(&self) -> OutputStatus {
        output_status(self.composition().osc.status())
    }

    fn link(&self) -> LinkPage {
        let composition = self.composition();
        link_page(&composition.prefs.link, &composition.link)
    }

    fn change_link(&self, change: LinkChange) -> Result<LinkPage, String> {
        let mut composition = self.composition();
        let mut host = AppLinkHost(composition.link.clone());
        let changed = {
            let mut page = LinkSettingsPage::new(&mut composition.prefs, &mut host);
            edit_link(&mut page, change).map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(link_page(&composition.prefs.link, &composition.link))
    }

    fn link_status(&self) -> LinkStatusDto {
        link_status_dto(self.composition().link.status())
    }

    fn lighting(&self) -> LightingPage {
        let composition = self.composition();
        lighting_page(&composition.prefs.lighting, &composition.lighting)
    }

    fn change_lighting(&self, change: LightingChange) -> Result<LightingPage, String> {
        let mut composition = self.composition();
        let mut host = AppLightingHost(composition.lighting.clone());
        let changed = {
            let mut page = LightingSettingsPage::new(&mut composition.prefs, &mut host);
            edit_lighting(&mut page, change).map_err(|e| e.to_string())?
        };
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(lighting_page(
            &composition.prefs.lighting,
            &composition.lighting,
        ))
    }

    fn lighting_status(&self) -> LightingStatus {
        lighting_status_dto(self.composition().lighting.status())
    }

    fn setup_lighting_audio_sync(&self) -> Result<LightingStatus, String> {
        let service = self.composition().lighting.clone();
        service.start_setup_audio_sync()?;
        Ok(lighting_status_dto(service.status()))
    }

    fn discover_lighting(&self) -> LightingStatus {
        let service = self.composition().lighting.clone();
        service.start_discovery();
        lighting_status_dto(service.status())
    }

    fn timecode(&self) -> TimecodePage {
        timecode_page(&self.composition(), self.decks)
    }

    fn change_timecode(&self, change: TimecodeChange) -> Result<TimecodePage, String> {
        let mut composition = self.composition();
        if edit_timecode(&mut composition, change)? {
            self.store.save_and_apply(&mut composition);
        }
        Ok(timecode_page(&composition, self.decks))
    }

    fn timecode_status(&self) -> TimecodeStatusDto {
        timecode_status_dto(self.composition().timecode.status())
    }

    fn laser(&self) -> LaserPage {
        laser_page(&self.composition())
    }

    fn change_laser(&self, change: LaserChange) -> Result<LaserPage, String> {
        let mut composition = self.composition();
        if edit_laser(&mut composition, change)? {
            self.store.save_and_apply(&mut composition);
        }
        Ok(laser_page(&composition))
    }

    fn laser_status(&self) -> LaserStatusDto {
        laser_status_dto(self.composition().laser.status())
    }

    fn dvs(&self) -> DvsPage {
        let composition = self.composition();
        dvs_page(&composition.dvs.live_prefs(), self.decks)
    }

    fn change_dvs(&self, change: DvsChange) -> Result<DvsPage, String> {
        let mut composition = self.composition();
        let service = composition.dvs.clone();
        let mut host = AppDvsHost(service.clone());
        let changed = {
            let mut page = DvsSettingsPage::new(&mut composition.prefs, &mut host);
            match &change {
                DvsChange::Enabled(v) => page.set_enabled(*v),
                DvsChange::Mode(v) => page.set_mode(v),
                DvsChange::Deck(v) => page.set_deck(*v),
                DvsChange::InputDevice(v) => page.set_input_device(v),
                DvsChange::InputPair(v) => page.set_input_pair(*v),
                DvsChange::VinylLengthSeconds(v) => page.set_vinyl_length_seconds(*v),
                DvsChange::LatencyOffsetMs(v) => page.set_latency_offset_ms(*v),
            }
            .map_err(|e| e.to_string())?
        };
        // The toggle and the mode show what is in force, which a controller may have switched
        // away from the stored value, so they apply even when nothing stored changed.
        match change {
            DvsChange::Enabled(v) => service.set_enabled(v),
            DvsChange::Mode(_) => service.set_mode(composition.prefs.dvs.mode()),
            _ => {}
        }
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(dvs_page(&service.live_prefs(), self.decks))
    }

    fn dvs_status(&self) -> DvsStatus {
        dvs_status_dto(&self.composition().dvs.status())
    }

    fn dvs_devices(&self) -> Vec<String> {
        if self.mock {
            return Vec::new();
        }
        om_audio::input_device_names().unwrap_or_else(|error| {
            tracing::warn!(%error, "listing audio inputs");
            Vec::new()
        })
    }

    fn video(&self) -> VideoPage {
        video_page(&self.composition().video.live_prefs())
    }

    fn change_video(&self, change: VideoChange) -> Result<VideoPage, String> {
        let mut composition = self.composition();
        let service = composition.video.clone();
        if change == VideoChange::Reload {
            service.reload();
            return Ok(video_page(&service.live_prefs()));
        }
        let mut host = AppVideoHost(service.clone());
        let changed = {
            let mut page = VideoSettingsPage::new(&mut composition.prefs, &mut host);
            match &change {
                VideoChange::Enabled(v) => page.set_enabled(*v),
                VideoChange::DeckPath { deck, path } => page.set_deck_path(*deck, path),
                VideoChange::DeckOffsetSeconds { deck, seconds } => {
                    page.set_deck_offset_seconds(*deck, *seconds)
                }
                VideoChange::LoopClips(v) => page.set_loop_clips(*v),
                VideoChange::Width(v) => page.set_width(*v),
                VideoChange::Height(v) => page.set_height(*v),
                VideoChange::Fps(v) => page.set_fps(*v),
                VideoChange::OutputDisplay(v) => page.set_output_display(v),
                VideoChange::OutputFullscreen(v) => page.set_output_fullscreen(*v),
                VideoChange::Reload => Ok(false),
            }
            .map_err(|e| e.to_string())?
        };
        // The toggle shows what is in force, which a controller may have switched away from the
        // stored value, so it applies even when nothing stored changed.
        if let VideoChange::Enabled(v) = change {
            service.set_enabled(v);
        }
        if changed {
            self.store.save_and_apply(&mut composition);
        }
        Ok(video_page(&service.live_prefs()))
    }

    fn video_status(&self) -> VideoStatus {
        video_status_dto(&self.composition().video.status())
    }

    fn video_feed(&self) -> Arc<dyn VideoFeed> {
        Arc::new(Feed(self.composition().video.clone()))
    }

    fn library_prefs(&self) -> LibraryPrefsPage {
        library_page(&self.composition().prefs.library)
    }

    fn change_library_prefs(&self, change: LibraryPrefsChange) -> LibraryPrefsPage {
        self.store.edit_prefs(|prefs| {
            let before = prefs.library.clone();
            match change {
                LibraryPrefsChange::ScanOnStart(on) => prefs.library.scan_on_start = on,
                LibraryPrefsChange::ScanIntervalMinutes(minutes) => {
                    prefs.library.scan_interval_minutes =
                        minutes.clamp(1, LibrarySettingsPage::MAX_INTERVAL_MINUTES);
                }
                LibraryPrefsChange::AutoGain(on) => prefs.library.auto_gain = on,
            }
            prefs.library != before
        });
        self.library_prefs()
    }

    fn sync(&self) -> SyncPage {
        sync_page(&self.composition().engine.sync().settings())
    }

    fn change_sync(&self, change: SyncChange) -> Result<SyncPage, String> {
        let mut composition = self.composition();
        let mut settings = composition.engine.sync().settings();
        edit_sync(&mut settings, &change)?;
        composition.engine.sync().set_settings(settings);
        if composition.prefs.sync != settings {
            composition.prefs.sync = settings;
            self.store.save_and_apply(&mut composition);
        }
        Ok(sync_page(&settings))
    }

    fn change_audio(&self, change: AudioChange) -> Result<AudioPage, String> {
        self.edit(|page| match change {
            AudioChange::DeviceType(t) => page.set_device_type(&t),
            AudioChange::Device(d) => page.set_output_device(&d),
            AudioChange::SampleRate(r) => page.set_sample_rate(r),
            AudioChange::BufferSize(b) => page.set_buffer_size(b),
            AudioChange::MasterPair(p) => page.set_master_pair(p),
            AudioChange::CuePair(p) => page.set_cue_pair(p),
        })?;
        Ok(self.page())
    }
}

/// The Automix page's data for the stored settings.
fn library_page(library: &LibraryPrefs) -> LibraryPrefsPage {
    LibraryPrefsPage {
        scan_on_start: library.scan_on_start,
        scan_interval_minutes: library.scan_interval_minutes,
        max_interval_minutes: LibrarySettingsPage::MAX_INTERVAL_MINUTES,
        auto_gain: library.auto_gain,
    }
}

fn automix_page_of(composition: &AppComposition) -> AutomixPage {
    let running = composition.automix.control().is_enabled();
    automix_page(&composition.prefs.automix, running)
}

/// The Automix page: the stored settings, and whether automix runs now.
fn automix_page(a: &AutomixPrefs, running: bool) -> AutomixPage {
    let queue = if a.queue_search {
        QueueSource {
            kind: "search".to_owned(),
            playlist: 0,
        }
    } else if a.queue_playlist > 0 {
        QueueSource {
            kind: "playlist".to_owned(),
            playlist: a.queue_playlist,
        }
    } else {
        QueueSource {
            kind: "library".to_owned(),
            playlist: 0,
        }
    };
    AutomixPage {
        enabled: running,
        style: a.style,
        styles: STYLE_LABELS.iter().map(|s| (*s).to_owned()).collect(),
        length_beats: a.length_beats,
        lengths: LENGTH_CHOICES
            .iter()
            .map(|&beats| LengthChoice {
                beats,
                label: length_label(beats),
            })
            .collect(),
        queue,
        smart: a.smart,
        min_bpm_gap_percent: a.min_bpm_gap_percent,
        max_bpm_gap_percent: MAX_BPM_GAP_PERCENT as i32,
        autostart_at_end: a.autostart_at_end,
    }
}

/// The queue source an edit names.
fn queue_choice(q: &QueueSource) -> Result<QueueChoice, String> {
    match q.kind.as_str() {
        "library" => Ok(QueueChoice::WholeLibrary),
        "search" => Ok(QueueChoice::CurrentSearch),
        "playlist" if q.playlist > 0 => Ok(QueueChoice::Playlist(q.playlist)),
        "playlist" => Err("pick a playlist".to_owned()),
        other => Err(format!("unknown queue source '{other}'")),
    }
}

/// Makes one Sync page edit; an unknown mode or event is refused and changes nothing.
fn edit_sync(settings: &mut SyncSettings, change: &SyncChange) -> Result<(), String> {
    match change {
        SyncChange::Mode(id) => {
            settings.mode =
                SyncMode::from_id(id).ok_or_else(|| format!("unknown sync mode '{id}'"))?;
        }
        SyncChange::Keep { id, on } => {
            KeepEvent::from_id(id)
                .ok_or_else(|| format!("unknown sync setting '{id}'"))?
                .set(settings, *on);
        }
    }
    Ok(())
}

/// The Sync page's data for the settings in use.
fn sync_page(s: &SyncSettings) -> SyncPage {
    SyncPage {
        mode: s.mode.id().to_owned(),
        modes: SYNC_MODE_ORDER
            .iter()
            .map(|&mode| SyncModeChoice {
                id: mode.id().to_owned(),
                label: sync_mode_label(mode).to_owned(),
                note: sync_mode_note(mode).to_owned(),
            })
            .collect(),
        keep: KeepEvent::ALL
            .iter()
            .map(|event| KeepChoice {
                id: event.id().to_owned(),
                label: event.label().to_owned(),
                on: event.is_kept(s),
            })
            .collect(),
    }
}

fn dvs_page(d: &om_ui::preferences::DvsPrefs, decks: usize) -> DvsPage {
    DvsPage {
        enabled: d.enabled,
        mode: d.mode().as_str().to_owned(),
        deck: d.deck,
        decks: decks.min(usize::from(DVS_DECKS)) as u8,
        input_device: d.input_device.clone(),
        input_pair: d.input_pair,
        input_pairs: om_ui::preferences::DVS_INPUT_PAIRS,
        vinyl_length_seconds: d.vinyl_length_seconds,
        vinyl_min_seconds: MIN_DVS_VINYL_SECONDS,
        export_sample_rates: om_ui::settings::EXPORT_SAMPLE_RATES.to_vec(),
        latency_offset_ms: d.latency_offset_ms,
        latency_min_ms: om_ui::preferences::MIN_DVS_LATENCY_MS,
        latency_max_ms: om_ui::preferences::MAX_DVS_LATENCY_MS,
        vinyl_max_seconds: MAX_DVS_VINYL_SECONDS,
    }
}

fn video_page(v: &om_ui::preferences::VideoPrefs) -> VideoPage {
    VideoPage {
        enabled: v.enabled,
        decks: v
            .decks
            .iter()
            .map(|d| VideoDeckPage {
                path: d.path.clone(),
                offset_seconds: d.offset_seconds,
            })
            .collect(),
        loop_clips: v.loop_clips,
        width: v.width,
        height: v.height,
        fps: v.fps,
        output_display: v.output_display.clone(),
        output_fullscreen: v.output_fullscreen,
        max_offset_seconds: MAX_VIDEO_OFFSET_SECONDS,
        min_width: MIN_VIDEO_WIDTH,
        max_width: MAX_VIDEO_WIDTH,
        min_height: MIN_VIDEO_HEIGHT,
        max_height: MAX_VIDEO_HEIGHT,
        min_fps: MIN_VIDEO_FPS,
        max_fps: MAX_VIDEO_FPS,
    }
}

fn video_status_dto(s: &video_service::VideoStatus) -> VideoStatus {
    let deck = |d: &video_service::VideoDeckStatus| VideoDeckStatus {
        path: d.path.clone(),
        ready: d.ready,
        state: d.state.name().to_owned(),
        error: d.error.clone(),
    };
    VideoStatus {
        enabled: s.enabled,
        running: s.running,
        frames_rendered: s.frames_rendered,
        width: s.width,
        height: s.height,
        fps: s.fps,
        decks: s.decks.iter().map(deck).collect(),
        hint: s.hint.clone(),
    }
}

fn dvs_status_dto(s: &dvs_service::DvsStatus) -> DvsStatus {
    let state = match s.state {
        SignalState::NoSignal => "noSignal",
        SignalState::Stopped => "stopped",
        SignalState::Unreadable => "unreadable",
        SignalState::Acquiring => "acquiring",
        SignalState::Locked => "locked",
    };
    DvsStatus {
        enabled: s.enabled,
        mode: s.mode.as_str().to_owned(),
        mode_value: s.mode.index(),
        deck: s.deck,
        state: state.to_owned(),
        locked: s.locked,
        speed: s.speed,
        position_seconds: s.position_s,
        remaining_seconds: s.remaining_s,
        input_device: s.input.clone(),
        error: s.error.clone(),
        issues: s.issues.iter().map(|&i| dvs_issue(i)).collect(),
    }
}

fn dvs_issue(issue: CalibrationIssue) -> DvsIssue {
    let code = match issue {
        CalibrationIssue::NoSignal(Channel::Left) => "noSignalLeft",
        CalibrationIssue::NoSignal(Channel::Right) => "noSignalRight",
        CalibrationIssue::LowSignal(Channel::Left) => "lowSignalLeft",
        CalibrationIssue::LowSignal(Channel::Right) => "lowSignalRight",
        CalibrationIssue::Clipping => "clipping",
        CalibrationIssue::InsufficientHeadroom => "headroom",
        CalibrationIssue::MonoSignal => "mono",
        CalibrationIssue::LeftRightSwapped => "swapped",
        CalibrationIssue::InvertedChannel => "inverted",
        CalibrationIssue::LowFrequencyInterference => "lowFrequency",
        CalibrationIssue::ExcessiveNoise => "noise",
        CalibrationIssue::InvalidSignal => "invalid",
    };
    DvsIssue {
        code: code.to_owned(),
        hint: issue.hint().to_owned(),
    }
}

/// The Broadcast page's data for the stored settings; the password itself is not sent.
fn broadcast_page(b: &om_ui::preferences::BroadcastPrefs) -> BroadcastPage {
    BroadcastPage {
        server: b.server.clone(),
        mount: b.mount.clone(),
        username: b.username.clone(),
        has_password: !b.password.is_empty(),
        name: b.name.clone(),
        description: b.description.clone(),
        genre: b.genre.clone(),
        certificate_file: b.certificate_file.clone(),
        bitrate_kbps: b.bitrate_kbps,
        bitrates: BITRATE_CHOICES.to_vec(),
        problem: b.problem().unwrap_or_default(),
    }
}

fn edit_connector(
    page: &mut ConnectorSettingsPage<'_>,
    change: ConnectorChange,
) -> SettingsResult<bool> {
    match change {
        ConnectorChange::Enable(on) => page.set_enabled(on),
        ConnectorChange::Host(host) => page.set_host(&host),
        ConnectorChange::Port(port) => page.set_port(port),
        ConnectorChange::MaxClients(clients) => page.set_max_clients(clients),
        ConnectorChange::RotateToken => page.rotate_token(),
    }
}

/// The Connector page: the stored settings, with the switch and the token as the service has them.
fn connector_page(
    prefs: &om_ui::preferences::ConnectorPrefs,
    service: &ConnectorService,
) -> ConnectorPage {
    let mut token = service.token();
    if token.is_empty() {
        token.clone_from(&prefs.token);
    }
    ConnectorPage {
        enabled: service.is_enabled(),
        host: prefs.host.clone(),
        port: prefs.port,
        max_clients: prefs.max_clients,
        max_clients_limit: MAX_CONNECTOR_CLIENTS,
        token,
        status: connector_status(service),
    }
}

fn connector_status(service: &ConnectorService) -> ConnectorStatus {
    let idle = ConnectorStatus {
        enabled: service.is_enabled(),
        busy: service.is_busy(),
        last_error: service.last_error(),
        ..ConnectorStatus::default()
    };
    let Some(live) = service.status() else {
        return idle;
    };
    ConnectorStatus {
        running: true,
        addr: live.addr.to_string(),
        exposed: !live.addr.ip().is_loopback(),
        clients: live.clients as u64,
        audio_clients: live.audio_clients as u64,
        video_clients: live.video_clients as u64,
        audio_drops: live.audio_drops,
        video_drops: live.video_drops,
        client_drops: live.client_drops,
        ring_drops: live.ring_drops,
        uptime_ms: live.uptime_ms,
        ..idle
    }
}

fn edit_discord(page: &mut DiscordSettingsPage<'_>, change: DiscordChange) -> SettingsResult<bool> {
    match change {
        DiscordChange::Enable(on) => page.set_enabled(on),
        DiscordChange::Consent(accepted) => page.set_consent(accepted),
        DiscordChange::VoiceChannel(id) => page.set_voice_channel(&id),
        DiscordChange::AnnounceChannel(id) => page.set_announce_channel(&id),
        DiscordChange::SaveToken(token) => page.save_token(&token),
        DiscordChange::ClearToken => page.clear_token(),
    }
}

/// The Discord page: the stored settings, with the switch and token state as the service has them.
fn discord_page(
    prefs: &om_ui::preferences::DiscordPrefs,
    service: &DiscordBotService,
) -> DiscordPage {
    DiscordPage {
        enabled: service.is_enabled(),
        consent: prefs.consent,
        voice_channel_id: prefs.voice_channel_id.clone(),
        announce_channel_id: prefs.announce_channel_id.clone(),
        token_present: service.has_token(),
        invite_url: service.invite_url(),
        status: discord_status(service),
    }
}

fn discord_status(service: &DiscordBotService) -> DiscordStatus {
    let live = service.status();
    DiscordStatus {
        enabled: live.enabled,
        running: live.running,
        busy: live.busy,
        phase: live.phase.as_str().to_owned(),
        message: live.message,
        last_error: live.last_error,
    }
}

fn edit_dmx(page: &mut DmxSettingsPage<'_>, change: DmxChange) -> SettingsResult<bool> {
    use DmxChange as C;
    match change {
        C::Enable { value } => page.set_enabled(value),
        C::Protocol { value } => page.set_protocol(value),
        C::Host { value } => page.set_host(&value),
        C::Multicast { value } => page.set_multicast(value),
        C::Priority { value } => page.set_priority(value),
        C::Fps { value } => page.set_fps(value),
        C::Brightness { value } => page.set_brightness(value),
        C::Sensitivity { value } => page.set_sensitivity(value),
        C::AutoGain { value } => page.set_auto_gain(value),
        C::MaxFlashes { value } => page.set_max_flashes(value),
        C::DeckColor { index, value } => page.set_deck_color(index, &value),
        C::Fixtures { value } => page.set_fixtures(value),
    }
}

fn edit_osc(page: &mut OscSettingsPage<'_>, change: OscChange) -> SettingsResult<bool> {
    use OscChange as C;
    match change {
        C::Enable { value } => page.set_enabled(value),
        C::Host { value } => page.set_host(&value),
        C::Port { value } => page.set_port(value),
        C::Rate { value } => page.set_rate(value),
    }
}

fn edit_link(page: &mut LinkSettingsPage<'_>, change: LinkChange) -> SettingsResult<bool> {
    match change {
        LinkChange::Enable { value } => page.set_enabled(value),
        LinkChange::Offset { value } => page.set_offset_ms(value),
    }
}

/// The Link page: the stored settings, with the switch as the service has it.
fn link_page(l: &LinkPrefs, service: &LinkService) -> LinkPage {
    LinkPage {
        enabled: service.is_enabled(),
        offset_ms: l.offset_ms,
        max_offset_ms: MAX_LINK_OFFSET_MS,
        status: link_status_dto(service.status()),
    }
}

fn link_status_dto(s: LinkStatus) -> LinkStatusDto {
    LinkStatusDto {
        running: s.running,
        peers: s.peers,
        bpm: s.bpm,
        deck: s.deck,
        error: s.error,
    }
}

/// The DMX page: the stored settings, with the switch as the service has it.
fn dmx_page(d: &DmxPrefs, service: &DmxService) -> DmxPage {
    DmxPage {
        enabled: service.is_enabled(),
        protocol: d.protocol,
        host: d.host.clone(),
        multicast: d.multicast,
        priority: d.priority,
        fps: d.fps,
        brightness: d.brightness,
        sensitivity: d.sensitivity,
        auto_gain: d.auto_gain,
        max_flashes: d.max_flashes,
        deck_colors: d
            .deck_colors
            .iter()
            .map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
            .collect(),
        fixtures: d.fixtures.clone(),
        limits: DmxLimits {
            max_fixtures: MAX_FIXTURES as u32,
            max_universe: MAX_UNIVERSE,
            max_count: MAX_FIXTURE_COUNT,
            min_fps: MIN_DMX_FPS,
            max_fps: MAX_DMX_FPS,
            max_priority: MAX_DMX_PRIORITY,
            min_sensitivity: MIN_LIGHTING_SENSITIVITY,
            max_sensitivity: MAX_LIGHTING_SENSITIVITY,
            min_flashes: om_lighting::MIN_FLASHES,
            max_flashes: om_lighting::MAX_FLASHES,
        },
        status: output_status(service.status()),
    }
}

fn osc_page(o: &OscPrefs, service: &OscService) -> OscPage {
    OscPage {
        enabled: service.is_enabled(),
        host: o.host.clone(),
        port: o.port,
        rate: o.rate,
        limits: OscLimits {
            min_rate: MIN_OSC_RATE,
            max_rate: MAX_OSC_RATE,
        },
        status: output_status(service.status()),
    }
}

fn output_status(s: NetStatus) -> OutputStatus {
    OutputStatus {
        running: s.running,
        packets: s.packets,
        error: s.error,
    }
}

fn edit_lighting(
    page: &mut LightingSettingsPage<'_>,
    change: LightingChange,
) -> SettingsResult<bool> {
    use LightingChange as C;
    match change {
        C::Enable { value } => page.set_enabled(value),
        C::Host { value } => page.set_host(&value),
        C::DdpPort { value } => page.set_ddp_port(value),
        C::SyncPort { value } => page.set_sync_port(value),
        C::Mode { value } => page.set_mode(value),
        C::Pattern { value } => page.set_pattern(value),
        C::LedCount { value } => page.set_led_count(value),
        C::Brightness { value } => page.set_brightness(value),
        C::Fps { value } => page.set_fps(value),
        C::Gamma { value } => page.set_gamma(value),
        C::Sensitivity { value } => page.set_sensitivity(value),
        C::AutoGain { value } => page.set_auto_gain(value),
        C::MaxFlashes { value } => page.set_max_flashes(value),
        C::SyncMulticast { value } => page.set_sync_multicast(value),
        C::Mirror { value } => page.set_mirror(value),
        C::Reverse { value } => page.set_reverse(value),
        C::ManualSpectrum { value } => page.set_manual_spectrum(value),
        C::BandLevel { index, value } => page.set_band_level(index, value),
        C::BandColor { index, value } => page.set_band_color(index, &value),
    }
}

/// The Lighting page: the stored settings, with the switch as the service has it.
fn lighting_page(l: &LightingPrefs, service: &LightingService) -> LightingPage {
    LightingPage {
        enabled: service.is_enabled(),
        host: l.host.clone(),
        ddp_port: l.ddp_port,
        sync_port: l.sync_port,
        mode: l.mode,
        pattern: l.pattern,
        led_count: l.led_count,
        brightness: l.brightness,
        fps: l.fps,
        gamma: l.gamma,
        sensitivity: l.sensitivity,
        auto_gain: l.auto_gain,
        max_flashes: l.max_flashes,
        sync_multicast: l.sync_multicast,
        mirror: l.mirror,
        reverse: l.reverse,
        manual_spectrum: l.manual_spectrum,
        band_levels: l.band_levels.to_vec(),
        band_colors: l
            .band_colors
            .iter()
            .map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
            .collect(),
        band_labels: (0..BAND_COUNT).map(band_label).collect(),
        limits: LightingLimits {
            max_leds: MAX_LED_COUNT,
            min_fps: MIN_LIGHTING_FPS,
            max_fps: MAX_LIGHTING_FPS,
            min_gamma: MIN_LIGHTING_GAMMA,
            max_gamma: MAX_LIGHTING_GAMMA,
            min_sensitivity: MIN_LIGHTING_SENSITIVITY,
            max_sensitivity: MAX_LIGHTING_SENSITIVITY,
            min_flashes: om_lighting::MIN_FLASHES,
            max_flashes: om_lighting::MAX_FLASHES,
            band_count: BAND_COUNT,
        },
        status: lighting_status_dto(service.status()),
    }
}

fn lighting_status_dto(s: lighting_service::LightingStatus) -> LightingStatus {
    use lighting_service::{
        EffectiveLightingMode as Mode, LightingPhase as Phase, LightingSetupState as Setup,
    };
    LightingStatus {
        phase: match s.phase {
            Phase::Stopped => LightingPhase::Stopped,
            Phase::Starting => LightingPhase::Starting,
            Phase::Streaming => LightingPhase::Streaming,
            Phase::Failed => LightingPhase::Failed,
        },
        effective_mode: match s.effective_mode {
            Mode::Off => LightingEffectiveMode::Off,
            Mode::WledEffects => LightingEffectiveMode::WledEffects,
            Mode::Pixels => LightingEffectiveMode::Pixels,
        },
        device_name: s.device_name,
        firmware: s.firmware,
        device_leds: s.device_leds,
        reachable: s.reachable,
        audio_sync_ready: s.audio_sync_ready,
        live: s.live,
        live_mode: s.live_mode,
        live_source: s.live_source,
        frames_sent: s.frames_sent,
        last_error: s.last_error,
        setup: match s.setup {
            Setup::Idle => LightingSetup::Idle,
            Setup::Running => LightingSetup::Running,
            Setup::Succeeded => LightingSetup::Succeeded,
            Setup::Failed => LightingSetup::Failed,
        },
        band_levels: s.band_levels.to_vec(),
        level: s.level,
        discovery: lighting_discovery_dto(s.discovery),
    }
}

fn lighting_discovery_dto(d: lighting_service::LightingDiscovery) -> LightingDiscovery {
    use lighting_service::DiscoveryState as State;
    LightingDiscovery {
        state: match d.state {
            State::Idle => LightingSearch::Idle,
            State::Searching => LightingSearch::Searching,
            State::Done => LightingSearch::Done,
            State::Failed => LightingSearch::Failed,
        },
        devices: d
            .devices
            .into_iter()
            .map(|d| LightingFound {
                name: d.name,
                host: d.host,
            })
            .collect(),
        error: d.error,
    }
}

/// The Recording page's data for the stored settings.
fn record_page(r: &om_ui::preferences::RecordPrefs) -> RecordPage {
    RecordPage {
        folder: r.folder.clone(),
        default_folder: default_folder().to_string_lossy().into_owned(),
        format: r.format.clone(),
        formats: RECORD_FORMATS
            .iter()
            .zip(RECORD_FORMAT_LABELS)
            .map(|(id, label)| FormatChoice {
                id: (*id).to_owned(),
                label: label.to_owned(),
            })
            .collect(),
        stop_on_low_disk: r.stop_on_low_disk,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openmixer::connector_service::DeckTracks;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn the_queue_source_names_map_to_choices() {
        let q = |kind: &str, playlist| QueueSource {
            kind: kind.to_owned(),
            playlist,
        };
        assert_eq!(
            queue_choice(&q("library", 0)),
            Ok(QueueChoice::WholeLibrary)
        );
        assert_eq!(
            queue_choice(&q("search", 0)),
            Ok(QueueChoice::CurrentSearch)
        );
        assert_eq!(
            queue_choice(&q("playlist", 7)),
            Ok(QueueChoice::Playlist(7))
        );
        assert!(queue_choice(&q("playlist", 0)).is_err());
        assert!(queue_choice(&q("radio", 0)).is_err());
    }

    #[test]
    fn the_automix_page_reads_the_stored_queue_and_lengths() {
        let mut prefs = AutomixPrefs {
            queue_playlist: 4,
            ..AutomixPrefs::default()
        };
        let page = automix_page(&prefs, true);
        assert!(page.enabled, "the page shows the running state");
        assert!(!automix_page(&prefs, false).enabled);
        assert_eq!(
            (page.queue.kind.as_str(), page.queue.playlist),
            ("playlist", 4)
        );
        prefs.queue_search = true;
        assert_eq!(
            automix_page(&prefs, false).queue.kind,
            "search",
            "the search wins"
        );
        assert_eq!(page.styles.len(), 6);
        assert_eq!(page.lengths[0].label, "Auto");
    }

    #[test]
    fn a_sync_edit_changes_one_setting_and_an_unknown_one_none() {
        let mut s = SyncSettings::default();
        let keep = |id: &str| SyncChange::Keep {
            id: id.to_owned(),
            on: false,
        };
        edit_sync(&mut s, &SyncChange::Mode("phrase".into())).unwrap();
        edit_sync(&mut s, &keep("jump")).unwrap();
        let page = sync_page(&s);
        assert_eq!(page.mode, "phrase");
        let on: Vec<bool> = page.keep.iter().map(|k| k.on).collect();
        assert_eq!(on, [true, false, true]);
        let before = s;
        assert!(edit_sync(&mut s, &SyncChange::Mode("warp".into())).is_err());
        assert!(edit_sync(&mut s, &keep("reverse")).is_err());
        assert_eq!(s, before);
    }

    #[test]
    fn the_broadcast_page_never_carries_the_password_and_says_why_it_cannot_start() {
        let mut b = om_ui::preferences::BroadcastPrefs {
            password: "hunter2".to_owned(),
            ..Default::default()
        };
        let page = broadcast_page(&b);
        assert!(page.has_password && !page.problem.is_empty());
        assert!(!format!("{page:?}").contains("hunter2"));
        b.server = "http://localhost:8000".to_owned();
        assert_eq!(broadcast_page(&b).problem, "");
    }

    #[test]
    fn the_connector_page_follows_the_service_and_debug_hides_the_token() {
        let (engine, _audio) = om_engine::DjEngine::new(2);
        let engine = Arc::new(engine);
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let prefs = om_ui::preferences::ConnectorPrefs {
            port: free.local_addr().unwrap().port(),
            ..Default::default()
        };
        drop(free);
        let tracks = Arc::<DeckTracks>::default().lookup();
        let feed = engine.connector_audio();
        let service = ConnectorService::new(feed, engine, tracks, Arc::new(|| None), &prefs);

        let off = connector_page(&prefs, &service);
        assert!(!off.enabled && !off.status.running);
        assert_eq!((off.token.as_str(), off.status.addr.as_str()), ("", ""));
        assert_eq!(off.max_clients_limit, MAX_CONNECTOR_CLIENTS);

        service.set_enabled(true);
        assert!(service.wait_settled(Duration::from_secs(20)));
        let on = connector_page(&prefs, &service);
        assert!(on.enabled && on.status.running && !on.status.exposed);
        assert_eq!(on.status.addr, format!("127.0.0.1:{}", prefs.port));
        assert!(!on.token.is_empty());
        assert!(!format!("{on:?}").contains(&on.token));
        service.shutdown();
    }

    #[test]
    fn the_discord_page_tells_whether_a_token_is_stored_and_never_what_it_is() {
        const TOKEN: &str = "MTIzNDU2Nzg5MDEyMzQ1Njc4.GaBcDe.sig";
        let (engine, _audio) = om_engine::DjEngine::new(2);
        let engine = Arc::new(engine);
        let tracks = Arc::<DeckTracks>::default().lookup();
        let feed = engine.connector_audio();
        let connector =
            ConnectorService::new(feed, engine, tracks, Arc::new(|| None), &Default::default());
        let mut prefs = Preferences::default();
        let service = DiscordBotService::in_memory(connector, &prefs.discord);
        let mut host = AppDiscordHost(service.clone());
        let mut page = DiscordSettingsPage::new(&mut prefs, &mut host);

        assert!(!discord_page(page.settings(), &service).token_present);
        let save = DiscordChange::SaveToken(TOKEN.into());
        assert!(!edit_discord(&mut page, save).unwrap());
        assert!(service.wait_settled(Duration::from_secs(20)));
        assert!(edit_discord(&mut page, DiscordChange::Consent(true)).unwrap());

        let shown = discord_page(page.settings(), &service);
        assert!(shown.token_present && shown.consent && !shown.enabled);
        assert_eq!(shown.status.phase, "off");
        assert!(shown
            .invite_url
            .as_deref()
            .unwrap()
            .contains("client_id=123"));
        assert!(!format!("{shown:?}").contains(TOKEN));
        let refused = edit_discord(&mut page, DiscordChange::Enable(true)).unwrap_err();
        assert_eq!(refused.to_string(), "enter a voice channel ID");
    }

    #[test]
    fn the_lighting_page_follows_the_edits_and_nothing_runs_while_off() {
        let (engine, _audio) = om_engine::DjEngine::new(2);
        let mut prefs = Preferences::default();
        let service = LightingService::new(engine.lighting_audio(), &prefs.lighting);
        let mut host = AppLightingHost(service.clone());
        let mut page = LightingSettingsPage::new(&mut prefs, &mut host);

        let color = LightingChange::BandColor {
            index: 2,
            value: "#0aBcFf".into(),
        };
        assert!(edit_lighting(&mut page, color).unwrap());
        let level = LightingChange::BandLevel {
            index: 15,
            value: 255,
        };
        assert!(edit_lighting(&mut page, level).unwrap());
        let on = LightingChange::Enable { value: true };
        assert!(edit_lighting(&mut page, on).is_err(), "no host yet");

        let shown = lighting_page(page.settings(), &service);
        assert!(!shown.enabled);
        assert_eq!(shown.band_colors[2], "#0abcff");
        assert_eq!(shown.band_levels[15], 255);
        assert_eq!(shown.band_colors.len(), shown.limits.band_count);
        assert_eq!(shown.band_labels.len(), shown.limits.band_count);
        assert_eq!(shown.status.phase, LightingPhase::Stopped);
        assert_eq!(shown.status.effective_mode, LightingEffectiveMode::Off);
    }

    #[test]
    fn the_lighting_status_carries_how_far_the_setup_got() {
        use lighting_service::LightingSetupState as State;
        for (setup, shown) in [
            (State::Idle, LightingSetup::Idle),
            (State::Running, LightingSetup::Running),
            (State::Succeeded, LightingSetup::Succeeded),
            (State::Failed, LightingSetup::Failed),
        ] {
            let status = lighting_service::LightingStatus {
                setup,
                ..Default::default()
            };
            assert_eq!(lighting_status_dto(status).setup, shown);
        }
    }

    // `outputs.test.ts` checks the TypeScript interfaces against the same files.
    #[test]
    fn the_output_pages_send_the_fields_the_web_reads() {
        let (engine, _audio) = om_engine::DjEngine::new(2);
        let engine = Arc::new(engine);
        let prefs = Preferences::default();
        let dmx = DmxService::new(Arc::clone(&engine), &prefs.dmx);
        let link = LinkService::new(Arc::clone(&engine), &prefs.link);
        let osc = OscService::new(engine, Arc::<DeckTracks>::default().lookup(), &prefs.osc);
        let fixture = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(
            serde_json::to_value(dmx_page(&prefs.dmx, &dmx)).unwrap(),
            fixture(include_str!("../../../fixtures/ui-bridge/dmx-page.json"))
        );
        assert_eq!(
            serde_json::to_value(osc_page(&prefs.osc, &osc)).unwrap(),
            fixture(include_str!("../../../fixtures/ui-bridge/osc-page.json"))
        );
        assert_eq!(
            serde_json::to_value(link_page(&prefs.link, &link)).unwrap(),
            fixture(include_str!("../../../fixtures/ui-bridge/link-page.json"))
        );
    }

    #[test]
    fn every_dmx_edit_lands_in_its_own_setting() {
        use om_lighting::dmx::{DmxProtocol, Fixture};
        use DmxChange as C;
        let (engine, _audio) = om_engine::DjEngine::new(2);
        let mut prefs = Preferences::default();
        let service = DmxService::new(Arc::new(engine), &prefs.dmx);
        let mut host = AppDmxHost(service.clone());
        let mut page = DmxSettingsPage::new(&mut prefs, &mut host);
        let fixtures = vec![Fixture {
            universe: 4,
            ..Fixture::default()
        }];
        for change in [
            C::Protocol {
                value: DmxProtocol::Sacn,
            },
            C::Host {
                value: "127.0.0.1:1".into(),
            },
            C::Multicast { value: false },
            C::Priority { value: 7 },
            C::Fps { value: 8 },
            C::Brightness { value: 9 },
            C::Sensitivity { value: 50 },
            C::AutoGain { value: false },
            C::DeckColor {
                index: 3,
                value: "#010203".into(),
            },
            C::Fixtures {
                value: fixtures.clone(),
            },
            C::Enable { value: true },
        ] {
            assert!(edit_dmx(&mut page, change.clone()).unwrap(), "{change:?}");
        }
        let shown = dmx_page(&prefs.dmx, &service);
        assert!(shown.enabled && shown.status.running);
        assert_eq!(shown.protocol, DmxProtocol::Sacn);
        assert_eq!(
            (shown.host.as_str(), shown.multicast),
            ("127.0.0.1:1", false)
        );
        assert_eq!((shown.priority, shown.fps, shown.brightness), (7, 8, 9));
        assert_eq!((shown.sensitivity, shown.auto_gain), (50, false));
        assert_eq!(shown.deck_colors[3], "#010203");
        assert_eq!(shown.fixtures, fixtures);
        service.shutdown();
    }

    #[test]
    fn every_osc_edit_lands_in_its_own_setting() {
        use OscChange as C;
        let (engine, _audio) = om_engine::DjEngine::new(2);
        let mut prefs = Preferences::default();
        let tracks = Arc::<DeckTracks>::default();
        let service = OscService::new(Arc::new(engine), tracks.lookup(), &prefs.osc);
        let mut host = AppOscHost(service.clone());
        let mut page = OscSettingsPage::new(&mut prefs, &mut host);
        for change in [
            C::Host {
                value: "localhost".into(),
            },
            C::Port { value: 1 },
            C::Rate { value: 2 },
            C::Enable { value: true },
        ] {
            assert!(edit_osc(&mut page, change.clone()).unwrap(), "{change:?}");
        }
        let shown = osc_page(&prefs.osc, &service);
        assert!(shown.enabled && shown.status.running);
        assert_eq!(
            (shown.host.as_str(), shown.port, shown.rate),
            ("localhost", 1, 2)
        );
        let off = C::Enable { value: false };
        let mut page = OscSettingsPage::new(&mut prefs, &mut host);
        assert!(edit_osc(&mut page, off).unwrap());
        assert!(!osc_page(&prefs.osc, &service).status.running);
        service.shutdown();
    }

    #[test]
    fn every_link_edit_lands_in_its_own_setting() {
        let (engine, _audio) = om_engine::DjEngine::new(2);
        let mut prefs = Preferences::default();
        let service =
            LinkService::with_session(Arc::new(engine), &prefs.link, om_link::LinkOutput::offline);
        let mut host = AppLinkHost(service.clone());
        let mut page = LinkSettingsPage::new(&mut prefs, &mut host);
        for change in [
            LinkChange::Offset { value: -20 },
            LinkChange::Enable { value: true },
        ] {
            assert!(edit_link(&mut page, change.clone()).unwrap(), "{change:?}");
        }
        assert!(edit_link(&mut page, LinkChange::Offset { value: 501 }).is_err());
        let shown = link_page(&prefs.link, &service);
        assert!(shown.enabled && shown.status.running);
        assert_eq!(shown.offset_ms, -20);
        service.shutdown();
        assert!(!link_page(&prefs.link, &service).status.running);
    }

    #[test]
    fn the_record_page_offers_every_stored_format_with_its_label() {
        let page = record_page(&om_ui::preferences::RecordPrefs::default());
        assert_eq!(page.formats.len(), RECORD_FORMATS.len());
        assert_eq!(page.formats[0].label, "16-bit");
        assert!(page.formats.iter().any(|f| f.id == page.format));
    }
}
