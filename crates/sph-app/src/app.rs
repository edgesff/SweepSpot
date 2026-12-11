//! App controller: owns the state, wires UI callbacks, runs measurements on worker threads.
//!
//! Threading model: all state lives in `Shared` (Arc<Mutex<State>>) and is only *mutated*
//! on the UI thread. Measurements, re-analysis and room predictions run on spawned threads
//! that own their inputs; they report back with `upgrade_in_event_loop`. The live input meter
//! is fed from audio threads into a lock-light [`InputMeter`] and drained by a UI timer.

use crate::model::{evaluate, link_take, Options, Position, Ranking, Take};
use crate::plot::channel_color;
use crate::session::{self, PositionData, Provenance, SessionFile, TakeData, TakeKind};
use crate::settings::Settings;
use crate::view;
use crate::{AppWindow, HintItem, SpeakerItem, Tip};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use sph_audio::media::{self, PausedMedia};
use sph_audio::{AudioError, DeviceInfo, InputMeter, Monitor, RunOptions};
use sph_core::analysis::{analyze, AnalysisError, AnalysisSettings, Measurement};
use sph_core::assess::{mic_pattern, AssessOptions, MicPoint};
use sph_core::calibration::Calibration;
use sph_core::chain::{device_warnings, evaluate as evaluate_chain, ChainReport};
use sph_core::channels::{default_role, role_label, Role};
use sph_core::insights::ReportOptions;
use sph_core::level::{
    dbfs_to_spl, noise_program, spl_offset_from_reference, spl_offset_from_sens_factor, LevelVerdict, Weighting,
};
use sph_core::plan::{MeasurementPlan, PlanSettings};
use sph_core::preference::TargetCurve;
use sph_core::room::{speed_of_sound, Geometry, Point3, RoomDims};
use sph_core::score::EqPlan;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SMOOTHING: [f64; 4] = [3.0, 6.0, 12.0, 24.0];

pub const INFO: i32 = 0;
pub const OK: i32 = 1;
pub const WARN: i32 = 2;
pub const ERROR: i32 = 3;

/// Length of the level-check noise (it can be stopped earlier).
const NOISE_SECONDS: f64 = 45.0;
/// SPL offset the demo microphone pretends to have (94 dB SPL reads −18 dBFS), so the demo
/// shows dB SPL too.
const DEMO_SPL_OFFSET_DB: f64 = 112.0;
/// Autosave this long after the last change.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(1500);

/// Display state of the live meter (ballistics live here, not in the audio thread).
struct MeterUi {
    level_db: f64,
    hold_db: f64,
    hold_age: f64,
    /// Unweighted mean square, ~0.3 s averaging (dBFS readout, level-check verdict).
    readout_ms: f64,
    /// Weighted mean square, 1 s ("slow") averaging (SPL readout).
    spl_ms: f64,
    /// Highest peak while the test noise plays.
    noise_peak: f64,
    clip: bool,
    silent_for: f64,
    no_data_for: f64,
    last: Instant,
}

impl Default for MeterUi {
    fn default() -> Self {
        Self {
            level_db: -120.0,
            hold_db: -120.0,
            hold_age: 0.0,
            readout_ms: 0.0,
            spl_ms: 0.0,
            noise_peak: 0.0,
            clip: false,
            silent_for: 0.0,
            no_data_for: 0.0,
            last: Instant::now(),
        }
    }
}

/// A listening-area sequence in progress: the remaining mic points of one position.
#[derive(Clone, Debug)]
pub struct Sequence {
    /// Index of the position the points belong to.
    pub position: usize,
    pub points: Vec<MicPoint>,
    /// Index into `points` of the next one to measure.
    pub next: usize,
}

impl Sequence {
    pub fn current(&self) -> Option<&MicPoint> {
        self.points.get(self.next)
    }
}

/// What a measurement run is for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    NewPosition,
    Repeat { position: usize, point: usize },
    Point { position: usize, point: MicPoint },
}

/// Room view state.
#[derive(Default)]
pub struct RoomUi {
    /// What a click on the room view places: 0 the seat, k ≥ 1 the k-th enabled speaker.
    pub place_index: i32,
    /// Which speaker the prediction map moves (index into `view::map_targets`).
    pub map_index: i32,
    /// Last computed map: (position index, take count, map target, options version).
    pub cache_key: Option<(usize, usize, i32, u64)>,
    pub cache: Option<view::RoomPrediction>,
    pub computing: bool,
}

pub struct State {
    pub settings: Settings,
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
    pub input: usize,
    pub output: usize,
    pub output_channels: usize,
    pub enabled: Vec<bool>,
    /// Role of every output channel of the current device.
    pub roles: Vec<Role>,
    /// Timing reference (first enabled speaker if unset or disabled).
    pub reference: Option<usize>,
    pub calibration: Option<Calibration>,
    pub positions: Vec<Position>,
    pub ranking: Ranking,
    pub selected: Option<usize>,
    pub next_position: u32,
    pub busy: bool,
    /// Re-analysing positions on a worker (`positions` is empty meanwhile).
    pub reanalysing: bool,
    pub reanalyse_again: bool,
    /// Bumped whenever options or the calibration change (keys cached assessments).
    pub version: u64,
    pub cancel: Arc<AtomicBool>,
    /// Measurements still to run automatically (`--demo`).
    pub autorun: u32,
    /// Rank positions by one speaker (output channel) instead of the whole position.
    pub focus: Option<usize>,
    pub meter: Arc<InputMeter>,
    monitor: Option<Monitor>,
    meter_ui: MeterUi,
    pub noise_playing: bool,
    pub level_ok: bool,
    /// Speakers the user says they moved for the next position.
    pub moved: BTreeSet<usize>,
    pub sequence: Option<Sequence>,
    /// Players we paused and will resume.
    pub paused: Option<PausedMedia>,
    /// The room as entered (latest layout).
    pub geometry: Option<Geometry>,
    pub chain: Option<ChainReport>,
    pub room: RoomUi,
    pub autosave_due: Option<Instant>,
    pub session_path: Option<PathBuf>,
    /// Started with `--demo`: autosave to the demo file.
    pub demo_session: bool,
}

impl State {
    pub fn options(&self) -> Options {
        let s = &self.settings;
        let target = TargetCurve::harman(s.bass_shelf_db.clamp(0, 10) as f64);
        let eq_plan = EqPlan::from_index(s.eq_plan);
        let smoothing = SMOOTHING[s.smoothing_index.clamp(0, 3) as usize];
        Options {
            report: ReportOptions {
                smoothing,
                speed_of_sound: speed_of_sound(s.temperature_c().unwrap_or(20.0)),
                target,
                eq_plan,
                ..Default::default()
            },
            assess: AssessOptions {
                target,
                eq_plan,
                crossover_hz: s.crossover_hz(),
                align_subs: s.align_subs,
                stereo_angle_deg: None,
                display_smoothing: smoothing,
            },
        }
    }

    pub fn enabled_channels(&self) -> Vec<usize> {
        self.enabled.iter().enumerate().filter(|(_, e)| **e).map(|(i, _)| i).collect()
    }

    /// The measurement order: the timing reference first (never a subwoofer if avoidable).
    pub fn measure_order(&self) -> Vec<usize> {
        let mut list = self.enabled_channels();
        let reference = self.effective_reference();
        if let Some(r) = reference {
            list.retain(|c| *c != r);
            list.insert(0, r);
        }
        list
    }

    pub fn effective_reference(&self) -> Option<usize> {
        let en = self.enabled_channels();
        self.reference
            .filter(|r| en.contains(r))
            .or_else(|| en.iter().copied().find(|c| !self.role(*c).is_sub()))
            .or_else(|| en.first().copied())
    }

    pub fn role(&self, channel: usize) -> Role {
        self.roles.get(channel).copied().unwrap_or_else(|| default_role(channel, self.output_channels))
    }

    pub fn label(&self, channel: usize) -> String {
        role_label(channel, self.output_channels, self.role(channel))
    }

    fn output_id(&self) -> String {
        self.outputs.get(self.output).map(|d| d.id.clone()).unwrap_or_default()
    }

    pub fn is_demo(&self) -> bool {
        self.outputs.get(self.output).is_some_and(|d| d.is_demo())
    }

    pub fn has_sub(&self) -> bool {
        self.enabled_channels().iter().any(|c| self.role(*c).is_sub())
    }

    pub fn mic_points(&self) -> Vec<MicPoint> {
        mic_pattern(self.settings.mic_points(), self.settings.mic_spacing_m())
    }

    /// Mark the session as changed: autosave soon.
    pub fn touch(&mut self) {
        self.autosave_due = Some(Instant::now() + AUTOSAVE_DELAY);
    }

    pub fn session_file(&self) -> SessionFile {
        SessionFile::new(
            self.positions.iter().map(|p| p.to_data()).collect(),
            self.next_position,
            self.calibration.clone(),
            self.geometry.clone(),
        )
    }
}

pub type Shared = Arc<Mutex<State>>;

/// Keeps the state and the timers alive for the lifetime of the window.
pub struct App {
    _shared: Shared,
    _meter_timer: slint::Timer,
    _autosave_timer: slint::Timer,
}

pub fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

pub fn set_status(ui: &AppWindow, kind: i32, text: impl Into<SharedString>) {
    ui.set_status_kind(kind);
    ui.set_status_text(text.into());
}

pub fn hide_tip(ui: &AppWindow) {
    ui.global::<Tip>().set_shown(false);
}

/// Create the state, load settings, discover devices and connect every callback.
/// With `demo_runs`, select the simulated devices and run that many measurements right away.
pub fn setup(ui: &AppWindow, demo_runs: Option<u32>) -> App {
    let settings = Settings::load();
    let calibration = settings.calibration_path.as_deref().and_then(|p| Calibration::load(p).ok());
    let meter = Arc::new(InputMeter::new());
    meter.set_weighting(Weighting::from_index(settings.meter_weighting));
    let state = State {
        settings,
        inputs: Vec::new(),
        outputs: Vec::new(),
        input: 0,
        output: 0,
        output_channels: 2,
        enabled: Vec::new(),
        roles: Vec::new(),
        reference: None,
        calibration,
        positions: Vec::new(),
        ranking: Ranking::default(),
        selected: None,
        next_position: 1,
        busy: false,
        reanalysing: false,
        reanalyse_again: false,
        version: 1,
        cancel: Arc::new(AtomicBool::new(false)),
        autorun: 0,
        focus: None,
        meter,
        monitor: None,
        meter_ui: MeterUi::default(),
        noise_playing: false,
        level_ok: false,
        moved: BTreeSet::new(),
        sequence: None,
        paused: None,
        geometry: None,
        chain: None,
        room: RoomUi::default(),
        autosave_due: None,
        session_path: None,
        demo_session: demo_runs.is_some(),
    };
    let shared: Shared = Arc::new(Mutex::new(state));

    {
        let mut st = shared.lock().unwrap();
        let s = &st.settings;
        ui.set_level_db(s.level_dbfs as f32);
        ui.set_ref_distance(s.ref_distance.clone().into());
        ui.set_smoothing_index(s.smoothing_index.clamp(0, 3));
        ui.set_view_index(s.view_index.clamp(0, 1));
        let split = s.results_split;
        ui.set_results_split(if split.is_finite() { split.clamp(0.15, 0.85) } else { 0.5 });
        ui.set_compare_best(s.compare_best);
        ui.set_theme_mode(s.theme_mode.clamp(0, 2));
        // Before the planner is set up, so it starts in the right units.
        sph_core::units::set_imperial(s.imperial);
        ui.set_imperial(s.imperial);
        ui.global::<crate::Planner>().set_imperial(s.imperial);
        ui.set_app_mode(s.app_mode.clamp(0, 1));
        ui.set_graph_tab(s.graph_tab.clamp(0, 3));
        ui.set_target_mode(s.target_mode.clamp(0, 2));
        ui.set_bass_shelf_index(s.bass_shelf_db.clamp(0, 10));
        ui.set_tf_normalize(s.tf_normalize);
        ui.set_tf_gd_line(s.tf_gd_line);
        ui.set_meter_weighting(s.meter_weighting.clamp(0, 2));
        ui.set_eq_plan_index(s.eq_plan.clamp(0, 2));
        ui.set_crossover_index(s.crossover_index.clamp(0, 4));
        ui.set_align_subs(s.align_subs);
        ui.set_mic_points_index(s.mic_points_index.clamp(0, 2));
        ui.set_mic_spacing_index(s.mic_spacing_index.clamp(0, 2));
        ui.set_temperature(s.temperature.clone().into());
        ui.set_pause_media(s.pause_media);
        ui.set_media_supported(media::supported());
        ui.set_role_names(model(Role::ALL.iter().map(|r| SharedString::from(r.name())).collect()));
        refresh_devices(ui, &mut st);
        push_calibration(ui, &st);
        view::push_all(ui, &st);
    }
    connect(ui, &shared);

    let meter_timer = slint::Timer::default();
    {
        let weak = ui.as_weak();
        let shared = shared.clone();
        meter_timer.start(slint::TimerMode::Repeated, Duration::from_millis(33), move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Ok(mut st) = shared.try_lock() {
                meter_tick(&ui, &mut st);
            }
        });
    }
    let autosave_timer = slint::Timer::default();
    {
        let shared = shared.clone();
        let weak = ui.as_weak();
        autosave_timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), move || {
            let Ok(mut st) = shared.try_lock() else { return };
            if st.autosave_due.is_some_and(|t| Instant::now() >= t) && !st.reanalysing {
                st.autosave_due = None;
                autosave(&st);
                if let Some(ui) = weak.upgrade() {
                    view::push_session_label(&ui, &st);
                }
            }
        });
    }

    if let Some(runs) = demo_runs {
        let mut st = shared.lock().unwrap();
        if let Some(i) = st.inputs.iter().position(|d| d.is_demo()) {
            st.input = i;
        }
        // The 5.1 demo shows everything: subwoofer alignment, roles, receiver settings.
        if let Some(o) = st
            .outputs
            .iter()
            .position(|d| d.id == sph_audio::DEMO_SURROUND_ID)
            .or_else(|| st.outputs.iter().position(|d| d.is_demo()))
        {
            st.output = o;
        }
        ui.set_input_index(st.input as i32);
        ui.set_output_index(st.output as i32);
        output_changed(ui, &mut st);
        restart_monitor(&mut st);
        st.autorun = runs;
        drop(st);
        if runs > 0 {
            schedule_measure(ui, &shared);
        }
    } else {
        restore_autosave(ui, &shared);
    }
    App { _shared: shared, _meter_timer: meter_timer, _autosave_timer: autosave_timer }
}

/// Start a measurement shortly, from the event loop.
fn schedule_measure(ui: &AppWindow, shared: &Shared) {
    let weak = ui.as_weak();
    let shared = shared.clone();
    slint::Timer::single_shot(Duration::from_millis(400), move || {
        if let Some(ui) = weak.upgrade() {
            start_measure(&ui, &shared, false);
        }
    });
}

fn connect(ui: &AppWindow, shared: &Shared) {
    macro_rules! on {
        ($setter:ident, |$ui:ident, $st:ident $(, $arg:ident : $ty:ty)*| $body:block) => {{
            let weak: Weak<AppWindow> = ui.as_weak();
            let shared = shared.clone();
            ui.$setter(move |$($arg: $ty),*| {
                let Some($ui) = weak.upgrade() else { return };
                #[allow(unused_mut)]
                let mut guard = shared.lock().unwrap();
                let $st: &mut State = &mut guard;
                $body
            });
        }};
    }
    // Callbacks that need the shared handle itself (they start workers).
    macro_rules! on_shared {
        ($setter:ident, |$ui:ident, $sh:ident $(, $arg:ident : $ty:ty)*| $body:block) => {{
            let weak: Weak<AppWindow> = ui.as_weak();
            let shared = shared.clone();
            ui.$setter(move |$($arg: $ty),*| {
                let Some($ui) = weak.upgrade() else { return };
                let $sh = &shared;
                $body
            });
        }};
    }

    on!(on_theme_changed, |ui, st, mode: i32| {
        st.settings.theme_mode = mode.clamp(0, 2);
        st.settings.save();
        st.room.cache_key = None;
        let _ = ui;
    });

    on_shared!(on_units_changed, |ui, sh, imperial: bool| {
        {
            let mut st = sh.lock().unwrap();
            st.settings.imperial = imperial;
            st.settings.save();
        }
        sph_core::units::set_imperial(imperial);
        ui.global::<crate::Planner>().set_imperial(imperial);
        crate::planner_view::refresh_units(&ui);
    });

    on!(on_app_mode_changed, |ui, st, mode: i32| {
        st.settings.app_mode = mode.clamp(0, 1);
        st.settings.save();
        let _ = ui;
    });

    on!(on_results_split_changed, |ui, st| {
        st.settings.results_split = ui.get_results_split();
        st.settings.save();
    });

    on!(on_refresh_devices, |ui, st| {
        refresh_devices(&ui, st);
    });

    on!(on_input_selected, |ui, st, index: i32| {
        st.input = index.max(0) as usize;
        let is_demo = st.inputs.get(st.input).is_some_and(|d| d.is_demo());
        let out_demo = st.is_demo();
        if is_demo != out_demo {
            // Keep demo devices paired.
            st.output = if is_demo {
                st.outputs.iter().position(|d| d.is_demo()).unwrap_or(0)
            } else {
                st.outputs.iter().position(|d| d.is_default).unwrap_or(0)
            };
            ui.set_output_index(st.output as i32);
            output_changed(&ui, st);
        }
        save_devices(st);
        reset_meter(st);
        restart_monitor(st);
        push_setup_warnings(&ui, st);
    });

    on!(on_output_selected, |ui, st, index: i32| {
        st.output = index.max(0) as usize;
        let is_demo = st.is_demo();
        let in_demo = st.inputs.get(st.input).is_some_and(|d| d.is_demo());
        if is_demo != in_demo {
            st.input = if is_demo {
                st.inputs.iter().position(|d| d.is_demo()).unwrap_or(0)
            } else {
                let real: Vec<DeviceInfo> = st.inputs.iter().filter(|d| !d.is_demo()).cloned().collect();
                sph_audio::suggest_microphone(&real)
                    .and_then(|i| st.inputs.iter().position(|d| d.id == real[i].id))
                    .unwrap_or(0)
            };
            ui.set_input_index(st.input as i32);
            reset_meter(st);
            restart_monitor(st);
        }
        output_changed(&ui, st);
        save_devices(st);
        push_setup_warnings(&ui, st);
    });

    {
        let weak = ui.as_weak();
        let shared = shared.clone();
        ui.on_load_calibration(move || {
            let Some(ui) = weak.upgrade() else { return };
            // No lock held while the (modal) dialog is open.
            let picked = rfd::FileDialog::new()
                .set_title("Choose the microphone calibration file (UMIK: use the 90° file)")
                .add_filter("Calibration file", &["txt", "cal", "frd", "csv"])
                .add_filter("All files", &["*"])
                .pick_file();
            let Some(path) = picked else { return };
            let mut st = shared.lock().unwrap();
            match Calibration::load(&path) {
                Ok(cal) => {
                    let spl = if cal.sens_factor_db.is_some() { " The meter now shows dB SPL." } else { "" };
                    let n = st.positions.len();
                    let rescored = if n > 0 {
                        format!(" All {n} position{} re-analysed with it.", if n == 1 { "" } else { "s" })
                    } else {
                        String::new()
                    };
                    set_status(&ui, OK, format!("Calibration loaded: {}.{spl}{rescored}", cal.summary()));
                    st.calibration = Some(cal);
                    st.settings.calibration_path = Some(path);
                    st.settings.save();
                    push_calibration(&ui, &st);
                    drop(st);
                    options_changed(&ui, &shared);
                }
                Err(e) => set_status(&ui, ERROR, format!("Could not use that file: {e}")),
            }
        });
    }

    on_shared!(on_clear_calibration, |ui, shared| {
        {
            let mut st = shared.lock().unwrap();
            st.calibration = None;
            st.settings.calibration_path = None;
            st.settings.save();
            push_calibration(&ui, &st);
            if !st.positions.is_empty() {
                set_status(&ui, INFO, "Calibration removed; every position is re-analysed without it.");
            }
        }
        options_changed(&ui, shared);
    });

    on!(on_speaker_toggled, |ui, st, index: i32, checked: bool| {
        if let Some(e) = st.enabled.get_mut(index.max(0) as usize) {
            *e = checked;
        }
        let id = st.output_id();
        let list = st.enabled_channels();
        st.settings.enabled_channels.insert(id, list);
        st.settings.save();
        push_speakers(&ui, st);
    });

    on_shared!(on_role_changed, |ui, shared, channel: i32, role: i32| {
        let ch = channel.max(0) as usize;
        let role = Role::from_index(role);
        let mut guard = shared.lock().unwrap();
        let st: &mut State = &mut guard;
        if ch < st.roles.len() {
            st.roles[ch] = role;
            let id = st.output_id();
            let defaults: Vec<Role> = (0..st.output_channels).map(|c| default_role(c, st.output_channels)).collect();
            let overrides: BTreeMap<usize, Role> =
                st.roles.iter().enumerate().filter(|(c, r)| **r != defaults[*c]).map(|(c, r)| (c, *r)).collect();
            st.settings.roles.insert(id.clone(), overrides);
            st.settings.save();
            // Earlier takes through this output had the wrong role too: fix them.
            let mut changed = false;
            for p in &mut st.positions {
                for t in &mut p.takes {
                    if t.data.provenance.output_id == id && ch < t.data.roles.len() && t.data.roles[ch] != role {
                        t.data.roles[ch] = role;
                        changed = true;
                    }
                }
            }
            push_speakers(&ui, st);
            if changed {
                st.version += 1;
                st.touch();
                set_status(&ui, INFO, format!("Ch {} is now {}. Positions re-analysed.", ch + 1, role.name()));
                drop(guard);
                options_changed(&ui, shared);
            }
        }
    });

    on!(on_set_reference, |ui, st, channel: i32| {
        let ch = channel.max(0) as usize;
        if st.role(ch).is_sub() {
            set_status(
                &ui,
                WARN,
                "A subwoofer cannot be the timing reference: its arrival time is only known roughly.",
            );
            return;
        }
        st.reference = Some(ch);
        if let Some(e) = st.enabled.get_mut(ch) {
            *e = true;
        }
        let id = st.output_id();
        st.settings.reference.insert(id.clone(), ch);
        let list = st.enabled_channels();
        st.settings.enabled_channels.insert(id, list);
        st.settings.save();
        push_speakers(&ui, st);
    });

    on!(on_ref_distance_edited, |ui, st, text: SharedString| {
        st.settings.ref_distance = text.to_string();
        st.settings.save();
        let _ = ui;
    });

    on!(on_level_changed, |ui, st, value: f32| {
        st.settings.level_dbfs = value.round() as f64;
        st.settings.save();
        push_speakers(&ui, st);
    });

    on!(on_reset_clip, |ui, st| {
        st.meter_ui.clip = false;
        st.meter_ui.hold_db = -120.0;
        ui.set_meter_clip(false);
    });

    on!(on_weighting_changed, |ui, st, index: i32| {
        st.settings.meter_weighting = index.clamp(0, 2);
        st.settings.save();
        st.meter.set_weighting(Weighting::from_index(index));
        // Restart the slow average so the readout doesn't blend two weightings.
        st.meter_ui.spl_ms = 0.0;
        let _ = ui;
    });

    on!(on_calibrate_spl, |ui, st, text: SharedString| {
        let Some(input) = st.inputs.get(st.input).cloned() else { return };
        if input.is_demo() {
            set_status(&ui, WARN, "The demo microphone can't be calibrated.");
            return;
        }
        let Ok(reference) = text.trim().replace(',', ".").parse::<f64>() else {
            set_status(&ui, ERROR, "Type the reference meter's reading in dB, e.g. 42.5.");
            return;
        };
        if !(10.0..=140.0).contains(&reference) {
            set_status(&ui, ERROR, "That reading is outside 10–140 dB SPL. Check the number.");
            return;
        }
        let m = &st.meter_ui;
        if m.spl_ms <= 0.0 || m.no_data_for > 0.6 {
            set_status(&ui, ERROR, "The microphone isn't delivering a signal, so there is nothing to calibrate.");
            return;
        }
        let k = spl_offset_from_reference(ms_to_db(m.spl_ms), reference);
        st.settings.spl_offsets.insert(input.id, k);
        st.settings.save();
        let w = Weighting::from_index(st.settings.meter_weighting).suffix();
        set_status(
            &ui,
            OK,
            format!("SPL calibrated: the meter now reads {reference:.1} dB({w}) here. Saved for this microphone."),
        );
    });

    on!(on_reset_spl_calibration, |ui, st| {
        let Some(id) = st.inputs.get(st.input).map(|d| d.id.clone()) else { return };
        if st.settings.spl_offsets.remove(&id).is_some() {
            st.settings.save();
            let msg = if st.calibration.as_ref().is_some_and(|c| c.sens_factor_db.is_some()) {
                "SPL calibration removed. The meter uses the calibration file's sensitivity again."
            } else {
                "SPL calibration removed."
            };
            set_status(&ui, INFO, msg);
        }
    });

    on_shared!(on_view_changed, |ui, shared| {
        let rescore = {
            let mut st = shared.lock().unwrap();
            let rescore = st.settings.smoothing_index != ui.get_smoothing_index()
                || st.settings.bass_shelf_db != ui.get_bass_shelf_index();
            st.settings.smoothing_index = ui.get_smoothing_index();
            st.settings.view_index = ui.get_view_index();
            st.settings.compare_best = ui.get_compare_best();
            st.settings.graph_tab = ui.get_graph_tab();
            st.settings.target_mode = ui.get_target_mode();
            st.settings.bass_shelf_db = ui.get_bass_shelf_index();
            st.settings.tf_normalize = ui.get_tf_normalize();
            st.settings.tf_gd_line = ui.get_tf_gd_line();
            st.settings.save();
            if !rescore {
                view::push_positions(&ui, &st);
                view::push_results(&ui, &st);
                drop(st);
                view::maybe_compute_room(&ui, shared);
            }
            rescore
        };
        if rescore {
            options_changed(&ui, shared);
        }
    });

    on_shared!(on_analysis_changed, |ui, shared| {
        {
            let mut st = shared.lock().unwrap();
            let s = &mut st.settings;
            s.eq_plan = ui.get_eq_plan_index().clamp(0, 2);
            s.crossover_index = ui.get_crossover_index().clamp(0, 4);
            s.align_subs = ui.get_align_subs();
            s.mic_points_index = ui.get_mic_points_index().clamp(0, 2);
            s.mic_spacing_index = ui.get_mic_spacing_index().clamp(0, 2);
            s.pause_media = ui.get_pause_media();
            st.settings.save();
            push_speakers(&ui, &st);
        }
        options_changed(&ui, shared);
    });

    on_shared!(on_temperature_edited, |ui, shared, text: SharedString| {
        let changed = {
            let mut st = shared.lock().unwrap();
            let before = st.settings.temperature_c();
            st.settings.temperature = text.to_string();
            st.settings.save();
            before != st.settings.temperature_c()
        };
        if changed {
            options_changed(&ui, shared);
        }
    });

    on!(on_focus_changed, |ui, st, index: i32| {
        st.focus = if index <= 0 { None } else { view::all_channels(st).get(index as usize - 1).map(|(ch, _)| *ch) };
        view::push_positions(&ui, st);
        view::push_results(&ui, st);
        if let Some(b) = view::best_index(st) {
            ui.invoke_scroll_positions_to(b as i32);
        }
    });

    on_shared!(on_select_position, |ui, shared, index: i32| {
        {
            let mut st = shared.lock().unwrap();
            if index < 0 || index as usize >= st.positions.len() {
                return;
            }
            st.selected = Some(index as usize);
            view::push_positions(&ui, &st);
            view::push_results(&ui, &st);
            push_speakers(&ui, &st);
        }
        view::maybe_compute_room(&ui, shared);
    });

    on!(on_note_edited, |ui, st, text: SharedString| {
        if let Some(p) = st.selected.and_then(|s| st.positions.get_mut(s)) {
            p.note = text.to_string();
            st.touch();
            view::push_positions(&ui, st);
        }
    });

    on!(on_speaker_note_edited, |ui, st, channel: i32, text: SharedString| {
        if let Some(p) = st.selected.and_then(|s| st.positions.get_mut(s)) {
            p.speaker_notes.insert(channel.max(0) as usize, text.to_string());
            st.touch();
            view::push_positions(&ui, st);
        }
    });

    on!(on_delete_position, |ui, st, index: i32| {
        let i = index.max(0) as usize;
        if i < st.positions.len() && !st.reanalysing {
            let name = st.positions.remove(i).name;
            st.selected = match st.selected {
                _ if st.positions.is_empty() => None,
                Some(s) if s > i => Some(s - 1),
                Some(s) => Some(s.min(st.positions.len() - 1)),
                None => None,
            };
            if let Some(seq) = &mut st.sequence {
                if seq.position == i {
                    st.sequence = None;
                } else if seq.position > i {
                    seq.position -= 1;
                }
            }
            st.room.cache_key = None;
            reevaluate(st);
            st.touch();
            view::push_all(&ui, st);
            set_status(&ui, INFO, format!("{name} deleted."));
        }
    });

    on!(on_moved_toggled, |ui, st, channel: i32| {
        let ch = channel.max(0) as usize;
        if !st.moved.remove(&ch) {
            st.moved.insert(ch);
        }
        push_speakers(&ui, st);
    });

    on!(on_skip_points, |ui, st| {
        if st.sequence.take().is_some() {
            resume_media(st);
            set_status(&ui, INFO, "Remaining mic points skipped. Put the mic back at the seat for the next position.");
            reset_demo_mic(st);
            push_speakers(&ui, st);
        }
    });

    on!(on_cancel, |ui, st| {
        st.cancel.store(true, Ordering::Relaxed);
        set_status(&ui, INFO, "Cancelling…");
    });

    on_shared!(on_measure, |ui, shared| {
        start_measure(&ui, shared, false);
    });
    on_shared!(on_repeat_position, |ui, shared| {
        start_measure(&ui, shared, true);
    });
    on_shared!(on_check_level, |ui, shared| {
        toggle_level_check(&ui, shared);
    });
    on_shared!(on_check_chain, |ui, shared| {
        start_chain_check(&ui, shared);
    });
    on_shared!(on_export_csv, |ui, shared| {
        view::export_csv(&ui, shared);
    });
    on_shared!(on_new_session, |ui, shared| {
        new_session(&ui, shared);
    });
    on_shared!(on_open_session, |ui, shared| {
        open_session(&ui, shared);
    });
    on_shared!(on_save_session, |ui, shared| {
        save_session_as(&ui, shared);
    });

    // ---- Room view ----
    on_shared!(on_room_dims_edited, |ui, shared, w: SharedString, l: SharedString, h: SharedString| {
        {
            let mut st = shared.lock().unwrap();
            let parse = |s: &SharedString| s.trim().replace(',', ".").parse::<f64>().ok();
            let (Some(w), Some(l), Some(h)) = (parse(&w), parse(&l), parse(&h)) else { return };
            let dims = RoomDims { width: w, length: l, height: h };
            if !dims.is_valid() {
                set_status(&ui, WARN, "Room dimensions must be between 1.5 and 40 m.");
                return;
            }
            edit_geometry(&mut st, |g| {
                g.room = dims;
                g.listener = dims.clamp(g.listener, 0.1);
                for p in g.speakers.values_mut() {
                    *p = dims.clamp(*p, 0.05);
                }
            });
            view::push_room(&ui, &st);
        }
        view::maybe_compute_room(&ui, shared);
    });
    on_shared!(on_room_clicked, |ui, shared, fx: f32, fy: f32| {
        {
            let mut st = shared.lock().unwrap();
            let place = st.room.place_index;
            let targets = view::place_targets(&st);
            edit_geometry(&mut st, |g| {
                let p =
                    g.room.clamp(Point3 { x: fx as f64 * g.room.width, y: fy as f64 * g.room.length, z: 1.0 }, 0.05);
                match place {
                    0 => g.listener = Point3 { z: 1.1, ..p },
                    k => {
                        if let Some(&(ch, _)) = targets.get(k as usize - 1) {
                            let z = g.speakers.get(&ch).map_or(1.0, |q| q.z);
                            g.speakers.insert(ch, Point3 { z, ..p });
                        }
                    }
                }
            });
            // Next click places the next item.
            let n = targets.len() as i32 + 1;
            st.room.place_index = (place + 1) % n;
            ui.set_place_index(st.room.place_index);
            view::push_room(&ui, &st);
        }
        view::maybe_compute_room(&ui, shared);
    });
    on!(on_place_changed, |ui, st, index: i32| {
        st.room.place_index = index.max(0);
        let _ = ui;
    });
    on_shared!(on_map_changed, |ui, shared, index: i32| {
        {
            let mut st = shared.lock().unwrap();
            st.room.map_index = index.max(0);
            st.room.cache_key = None;
        }
        view::maybe_compute_room(&ui, shared);
    });
}

/// Change the room geometry: the selected position's snapshot (all its takes) and the
/// session's current layout.
fn edit_geometry(st: &mut State, f: impl Fn(&mut Geometry)) {
    let base = view::current_geometry(st).unwrap_or_else(|| default_geometry(st));
    let mut g = base;
    f(&mut g);
    if let Some(p) = st.selected.and_then(|s| st.positions.get_mut(s)) {
        for t in &mut p.takes {
            t.data.geometry = Some(g.clone());
        }
        p.force_reassess();
    }
    st.geometry = Some(g);
    st.room.cache_key = None;
    reevaluate(st);
    st.touch();
}

/// A starting point for the room editor: a 4.5 × 6 × 2.6 m room, speakers at the front.
pub fn default_geometry(st: &State) -> Geometry {
    let room = RoomDims { width: 4.5, length: 6.0, height: 2.6 };
    let listener = Point3::new(2.25, 3.4, 1.1);
    let mut speakers = BTreeMap::new();
    for ch in st.enabled_channels() {
        let p = match st.role(ch) {
            Role::Left => Point3::new(1.2, 1.0, 1.0),
            Role::Right => Point3::new(3.3, 1.0, 1.0),
            Role::Center => Point3::new(2.25, 0.8, 0.8),
            Role::Sub => Point3::new(0.6, 0.5, 0.3),
            Role::SurroundLeft => Point3::new(0.35, 3.6, 1.2),
            Role::SurroundRight => Point3::new(4.15, 3.6, 1.2),
            Role::RearLeft => Point3::new(1.5, 5.6, 1.2),
            Role::RearRight => Point3::new(3.0, 5.6, 1.2),
            Role::Other => Point3::new(2.25, 1.0, 1.0),
        };
        speakers.insert(ch, p);
    }
    Geometry { room, listener, speakers }
}

// ------------------------------------------------------------------------------------------
// Devices
// ------------------------------------------------------------------------------------------

fn refresh_devices(ui: &AppWindow, st: &mut State) {
    st.monitor = None;
    st.inputs = sph_audio::list_devices(true);
    st.outputs = sph_audio::list_devices(false);
    let saved_in = st.settings.input_id.clone();
    let saved_out = st.settings.output_id.clone();
    st.input = saved_in
        .and_then(|id| st.inputs.iter().position(|d| d.id == id))
        .or_else(|| sph_audio::suggest_microphone(&st.inputs))
        .unwrap_or(0);
    st.output = saved_out
        .and_then(|id| st.outputs.iter().position(|d| d.id == id))
        .or_else(|| st.outputs.iter().position(|d| d.is_default))
        .unwrap_or(0);
    // Demo devices only make sense together.
    let in_demo = st.inputs.get(st.input).is_some_and(|d| d.is_demo());
    if in_demo && !st.is_demo() {
        st.output = st.outputs.iter().position(|d| d.is_demo()).unwrap_or(st.output);
    }

    ui.set_input_devices(model(st.inputs.iter().map(|d| SharedString::from(d.display_name())).collect()));
    ui.set_output_devices(model(st.outputs.iter().map(|d| SharedString::from(d.display_name())).collect()));
    ui.set_input_index(st.input as i32);
    ui.set_output_index(st.output as i32);
    output_changed(ui, st);
    reset_meter(st);
    restart_monitor(st);
    push_setup_warnings(ui, st);

    let real_inputs = st.inputs.iter().filter(|d| !d.is_demo()).count();
    let mic = st.inputs.get(st.input).map(|d| d.name.clone()).unwrap_or_default();
    if real_inputs == 0 {
        set_status(ui, WARN, "No microphone found. Plug in your USB mic and press Refresh, or try the Demo devices.");
    } else if st.inputs.get(st.input).is_some_and(|d| d.is_demo()) {
        set_status(ui, INFO, "Demo mode: measurements use a simulated room.");
    } else {
        let umik = mic.to_ascii_lowercase().contains("umik");
        set_status(
            ui,
            if umik { OK } else { INFO },
            if umik { format!("Found {mic}. Ready.") } else { format!("Microphone: {mic}. Ready.") },
        );
    }
}

fn output_changed(ui: &AppWindow, st: &mut State) {
    let id = st.output_id();
    st.output_channels = match sph_audio::output_format(&id) {
        Ok(f) => f.channels as usize,
        Err(e) => {
            set_status(ui, WARN, format!("Output device problem: {e}"));
            st.outputs.get(st.output).map_or(2, |d| d.channels as usize)
        }
    }
    .clamp(1, 32);
    let saved = st.settings.enabled_channels.get(&id).cloned();
    let n = st.output_channels;
    st.enabled = (0..n)
        .map(|ch| match &saved {
            Some(list) => list.contains(&ch),
            // The 5.1 demo starts with everything on; real devices with the front pair.
            None => sph_audio::is_demo_id(&id) || ch < 2,
        })
        .collect();
    let overrides = st.settings.roles.get(&id).cloned().unwrap_or_default();
    st.roles = sph_core::channels::roles_for(n, &overrides);
    st.reference = st.settings.reference.get(&id).copied().filter(|c| *c < n);
    st.moved.clear();
    push_speakers(ui, st);
}

fn save_devices(st: &mut State) {
    st.settings.input_id = st.inputs.get(st.input).map(|d| d.id.clone());
    st.settings.output_id = st.outputs.get(st.output).map(|d| d.id.clone());
    st.settings.save();
}

fn push_setup_warnings(ui: &AppWindow, st: &State) {
    let o = st.outputs.get(st.output).map(|d| d.name.clone()).unwrap_or_default();
    let i = st.inputs.get(st.input).map(|d| d.name.clone()).unwrap_or_default();
    let list: Vec<HintItem> = if st.is_demo() {
        Vec::new()
    } else {
        device_warnings(&o, &i).into_iter().map(|t| HintItem { kind: 4, text: t.into() }).collect()
    };
    ui.set_setup_warnings(model(list));
}

// ------------------------------------------------------------------------------------------
// Live input meter
// ------------------------------------------------------------------------------------------

/// (Re)start the idle input monitor on the selected microphone. Never while busy: then the
/// measurement's own recording stream feeds the meter.
fn restart_monitor(st: &mut State) {
    st.monitor = None;
    if st.busy {
        return;
    }
    if let Some(dev) = st.inputs.get(st.input) {
        st.monitor = Some(Monitor::start(&dev.id, st.meter.clone()));
    }
}

fn reset_meter(st: &mut State) {
    let _ = st.meter.take();
    st.meter.set_error(None);
    st.meter_ui = MeterUi::default();
}

/// Where the SPL readout's offset comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SplSource {
    Demo,
    /// The user's own calibration against a reference meter.
    User,
    /// The calibration file's "Sens Factor".
    File,
}

/// SPL offset (dB SPL = RMS dBFS + offset) for the selected microphone, if known.
fn spl_offset(st: &State) -> Option<(f64, SplSource)> {
    let input = st.inputs.get(st.input)?;
    if input.is_demo() {
        return Some((DEMO_SPL_OFFSET_DB, SplSource::Demo));
    }
    if let Some(&k) = st.settings.spl_offsets.get(&input.id) {
        return Some((k, SplSource::User));
    }
    st.calibration.as_ref().and_then(|c| c.sens_factor_db).map(|s| (spl_offset_from_sens_factor(s), SplSource::File))
}

fn ms_to_db(ms: f64) -> f64 {
    10.0 * ms.max(1e-14).log10()
}

fn meter_tick(ui: &AppWindow, st: &mut State) {
    let r = st.meter.take();
    let error = st.meter.error();
    let spl = spl_offset(st);
    let sens = spl.map(|(k, _)| k);
    let noise = st.noise_playing;
    let m = &mut st.meter_ui;
    let now = Instant::now();
    let dt = now.duration_since(m.last).as_secs_f64().clamp(0.001, 0.5);
    m.last = now;

    if r.frames > 0 {
        m.no_data_for = 0.0;
        let db = ms_to_db(r.mean_square);
        // Fast attack, 24 dB/s release.
        m.level_db = if db > m.level_db { db } else { (m.level_db - 24.0 * dt).max(db) };
        let peak_db = 20.0 * (r.peak.max(1e-7) as f64).log10();
        if peak_db >= m.hold_db {
            m.hold_db = peak_db;
            m.hold_age = 0.0;
        } else {
            m.hold_age += dt;
            if m.hold_age > 1.5 {
                m.hold_db = (m.hold_db - 20.0 * dt).max(peak_db);
            }
        }
        let a_fast = 1.0 - (-dt / 0.3).exp();
        let a_slow = 1.0 - (-dt / 1.0).exp();
        m.readout_ms =
            if m.readout_ms <= 0.0 { r.mean_square } else { m.readout_ms + (r.mean_square - m.readout_ms) * a_fast };
        m.spl_ms = if m.spl_ms <= 0.0 {
            r.weighted_mean_square
        } else {
            m.spl_ms + (r.weighted_mean_square - m.spl_ms) * a_slow
        };
        if r.clipped > 0 {
            m.clip = true;
        }
        if noise {
            m.noise_peak = m.noise_peak.max(r.peak as f64);
        }
        if db < -100.0 {
            m.silent_for += dt;
        } else {
            m.silent_for = 0.0;
        }
    } else {
        m.no_data_for += dt;
        m.level_db -= 24.0 * dt;
        m.hold_db -= 20.0 * dt;
    }
    let active = m.no_data_for < 0.6 && error.is_none();
    let readout_db = ms_to_db(m.readout_ms);
    let (readout, unit) = match sens {
        Some(s) if active => {
            let w = Weighting::from_index(st.settings.meter_weighting).suffix();
            let demo = if spl.is_some_and(|(_, src)| src == SplSource::Demo) { " (demo)" } else { "" };
            (format!("{:.1}", dbfs_to_spl(ms_to_db(m.spl_ms), s)), format!("dB SPL · {w}{demo}"))
        }
        _ if active => (format!("{readout_db:.1}"), "dBFS RMS".to_string()),
        _ => ("–".to_string(), String::new()),
    };
    let (kind, status) = if let Some(e) = &error {
        (ERROR, format!("Microphone error: {e}"))
    } else if !active && !st.busy {
        (
            WARN,
            "Waiting for the microphone… If this stays, check that it is plugged in and not used by another app."
                .to_string(),
        )
    } else if m.clip {
        (
            ERROR,
            "Clipping! The mic signal reached full scale. Turn the volume down, then click the red dot.".to_string(),
        )
    } else if m.silent_for > 2.0 {
        (WARN, "No signal: the mic delivers pure silence. Is it muted, or is the wrong device selected?".to_string())
    } else if sens.is_none() && active && !noise && !st.busy {
        (INFO, "Mic is live. Load a UMIK calibration file or calibrate SPL to read dB SPL.".to_string())
    } else {
        (INFO, String::new())
    };
    let mic_ok = active && m.silent_for < 2.0;

    // Level-check verdict while the noise plays.
    let verdict = noise.then(|| {
        let peak_db = 20.0 * m.noise_peak.max(1e-9).log10();
        LevelVerdict::from_levels(readout_db, peak_db)
    });

    ui.set_meter_level_db(m.level_db as f32);
    ui.set_meter_hold_db(m.hold_db as f32);
    ui.set_meter_clip(m.clip);
    ui.set_meter_active(active);
    ui.set_meter_readout(readout.into());
    ui.set_meter_unit(unit.into());
    ui.set_meter_has_spl(sens.is_some());
    ui.set_spl_user_calibrated(spl.is_some_and(|(_, src)| src == SplSource::User));
    ui.set_spl_can_calibrate(active && !st.inputs.get(st.input).is_some_and(|d| d.is_demo()));
    ui.set_meter_status(status.into());
    ui.set_meter_status_kind(kind);
    ui.set_mic_ok(mic_ok);
    if let Some(v) = verdict {
        show_verdict(ui, v, readout_db, sens);
        if v.is_ok() {
            st.level_ok = true;
            ui.set_level_ok(true);
        }
    }
}

fn show_verdict(ui: &AppWindow, v: LevelVerdict, rms_dbfs: f64, spl_offset: Option<f64>) {
    let kind = match v {
        LevelVerdict::Good => OK,
        LevelVerdict::Low | LevelVerdict::TooLoud => WARN,
        LevelVerdict::TooQuiet | LevelVerdict::Clipping => ERROR,
    };
    let at = match spl_offset {
        Some(k) => format!(" ({:.0} dB SPL at the mic)", dbfs_to_spl(rms_dbfs, k)),
        None => format!(" ({rms_dbfs:.0} dBFS at the mic)"),
    };
    ui.set_level_verdict(format!("{}{at}", v.message()).into());
    ui.set_level_verdict_kind(kind);
}

// ------------------------------------------------------------------------------------------
// Setup panel
// ------------------------------------------------------------------------------------------

pub fn push_speakers(ui: &AppWindow, st: &State) {
    let reference = st.effective_reference();
    let items: Vec<SpeakerItem> = (0..st.output_channels)
        .map(|ch| SpeakerItem {
            // The role is in the picker next to it.
            name: format!("Ch {}", ch + 1).into(),
            checked: st.enabled.get(ch).copied().unwrap_or(false),
            is_ref: reference == Some(ch),
            color: channel_color(ch),
            role_index: st.role(ch).index() as i32,
        })
        .collect();
    ui.set_speakers(model(items));
    ui.set_has_sub(st.has_sub());
    ui.set_noise_speaker(reference.map(|c| st.label(c)).unwrap_or_default().into());

    // Moved chips for the next position (only once there is something to compare with).
    let moved: Vec<SpeakerItem> = if st.positions.is_empty() || st.sequence.is_some() {
        Vec::new()
    } else {
        st.enabled_channels()
            .into_iter()
            .map(|ch| SpeakerItem {
                name: st.role(ch).short().into(),
                checked: st.moved.contains(&ch),
                is_ref: reference == Some(ch),
                color: channel_color(ch),
                role_index: ch as i32,
            })
            .collect()
    };
    ui.set_moved_chips(model(moved));

    let order = st.measure_order();
    let settings = PlanSettings { level_dbfs: st.settings.level_dbfs, ..Default::default() };
    let secs = MeasurementPlan::new(48_000, &order, &settings).map(|p| p.duration_s() + 2.0).unwrap_or(0.0);
    let names: Vec<String> = order.iter().map(|&c| st.role(c).short().to_string()).collect();
    let who = if names.len() <= 4 { names.join(", ") } else { format!("{} speakers", names.len()) };
    let points = st.settings.mic_points();
    let (title, detail, prompt) = match &st.sequence {
        Some(seq) => {
            let p = seq.current().copied().unwrap_or(seq.points[0]);
            let name = st.positions.get(seq.position).map_or("", |p| p.name.as_str());
            (
                format!("Measure point {} of {} · {name}", seq.next + 1, seq.points.len()),
                format!("about {secs:.0} s · mic {}", p.label),
                mic_prompt(&p, st.is_demo()),
            )
        }
        None if order.is_empty() => {
            (format!("Measure Position {}", st.next_position), "Tick at least one speaker".to_string(), String::new())
        }
        None => {
            let area = if points > 1 { format!(" · then {} more mic points", points - 1) } else { String::new() };
            (
                format!("Measure Position {}", st.next_position),
                format!("about {secs:.0} s · {who}{area}"),
                String::new(),
            )
        }
    };
    ui.set_measure_title(title.into());
    ui.set_measure_detail(detail.into());
    ui.set_sequence_active(st.sequence.is_some());
    ui.set_sequence_prompt(prompt.into());
    let repeat = st.selected.and_then(|s| st.positions.get(s));
    ui.set_can_repeat(repeat.is_some() && st.sequence.is_none());
    ui.set_repeat_label(repeat.map_or(String::new(), |p| format!("Repeat {}", p.name)).into());
}

fn mic_prompt(p: &MicPoint, demo: bool) -> String {
    let how = if p.index == 0 {
        "Put the mic back at the seat".to_string()
    } else {
        let d = (p.dx_m.abs().max(p.dy_m.abs()) * 100.0).round();
        let dir = match p.index {
            1 => "to the LEFT of the seat",
            2 => "to the RIGHT of the seat",
            3 => "in FRONT of the seat (toward the speakers)",
            _ => "BEHIND the seat",
        };
        format!("Move the mic {d:.0} cm {dir}, same height, still pointing up")
    };
    if demo {
        format!("{how}. (Demo: the simulated mic moves by itself.) Then press Measure.")
    } else {
        format!("{how}. Then press Measure.")
    }
}

fn push_calibration(ui: &AppWindow, st: &State) {
    match &st.calibration {
        Some(c) => {
            ui.set_calibration_loaded(true);
            let sens = c.sens_factor_db.map(|s| format!(" · sens {s:+.2} dB")).unwrap_or_default();
            ui.set_calibration_label(format!("{}{sens}", c.summary()).into());
        }
        None => {
            ui.set_calibration_loaded(false);
            ui.set_calibration_label("Still fine for comparing positions.".into());
        }
    }
}

// ------------------------------------------------------------------------------------------
// Re-analysis
// ------------------------------------------------------------------------------------------

/// Re-assess (cheap: cached per position) and rank.
pub fn reevaluate(st: &mut State) {
    let opts = st.options();
    let cal = st.calibration.clone();
    let v = st.version;
    st.ranking = evaluate(&mut st.positions, cal.as_ref(), &opts, v);
}

/// Options or calibration changed: rebuild every take's report on a worker, then re-rank.
fn options_changed(ui: &AppWindow, shared: &Shared) {
    let mut st = shared.lock().unwrap();
    st.version += 1;
    st.room.cache_key = None;
    if st.positions.is_empty() {
        drop(st);
        let st = shared.lock().unwrap();
        push_speakers(ui, &st);
        view::push_all(ui, &st);
        return;
    }
    if st.reanalysing {
        st.reanalyse_again = true;
        return;
    }
    if st.busy {
        // A measurement is running: re-analyse when it finishes.
        st.reanalyse_again = true;
        return;
    }
    st.reanalysing = true;
    st.busy = true;
    ui.set_busy(true);
    ui.set_reanalysing(true);
    let positions = std::mem::take(&mut st.positions);
    let opts = st.options();
    let cal = st.calibration.clone();
    let version = st.version;
    drop(st);
    let weak = ui.as_weak();
    let shared = shared.clone();
    std::thread::spawn(move || {
        let mut positions = positions;
        for p in &mut positions {
            for t in &mut p.takes {
                t.rebuild(cal.as_ref(), &opts);
            }
            p.invalidate_caches();
        }
        // Links and carried distances depend on the speed of sound and the calibration.
        relink(&mut positions, cal.as_ref(), &opts);
        let ranking = evaluate(&mut positions, cal.as_ref(), &opts, version);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let again = {
                let mut st = shared.lock().unwrap();
                st.positions = positions;
                st.ranking = ranking;
                st.reanalysing = false;
                st.busy = false;
                ui.set_busy(false);
                ui.set_reanalysing(false);
                if st.version != version {
                    st.reanalyse_again = true;
                }
                view::push_all(&ui, &st);
                push_speakers(&ui, &st);
                std::mem::take(&mut st.reanalyse_again)
            };
            if again {
                options_changed(&ui, &shared);
            } else {
                view::maybe_compute_room(&ui, &shared);
            }
        });
    });
}

/// Recompute every take's link (and carried distances) in session order.
fn relink(positions: &mut [Position], cal: Option<&Calibration>, opts: &Options) {
    for i in 0..positions.len() {
        for k in 0..positions[i].takes.len() {
            let prev = previous_for(positions, i, k);
            let (before, rest) = positions.split_at_mut(i);
            let (pos_takes_before, pos_takes_rest) = rest[0].takes.split_at_mut(k);
            let prev_take: Option<&Take> = match prev {
                Some((pi, pk)) if pi < i => before.get(pi).and_then(|p| p.takes.get(pk)),
                Some((pi, pk)) if pi == i && pk < k => pos_takes_before.get(pk),
                _ => None,
            };
            let t = &mut pos_takes_rest[0];
            t.link = None;
            if t.data.ref_distance_m.is_none() {
                t.distances.clear();
            }
            link_take(t, prev_take, cal, opts);
        }
    }
}

/// What take `k` of position `i` is compared with: for a new placement, the previous position's
/// take at the same mic point; for a repeat, the first take at the same point.
fn previous_for(positions: &[Position], i: usize, k: usize) -> Option<(usize, usize)> {
    let t = &positions[i].takes[k];
    match t.data.kind {
        TakeKind::Repeat => positions[i].takes[..k].iter().position(|x| x.data.point == t.data.point).map(|j| (i, j)),
        TakeKind::New => (0..i)
            .rev()
            .find_map(|pi| positions[pi].takes.iter().position(|x| x.data.point == t.data.point).map(|j| (pi, j))),
        TakeKind::Point => None,
    }
}

// ------------------------------------------------------------------------------------------
// Measuring
// ------------------------------------------------------------------------------------------

/// Everything a worker needs, collected on the UI thread.
struct Job {
    input_id: String,
    output_id: String,
    input_name: String,
    output_name: String,
    sample_rate: u32,
    channel_count: usize,
    speakers: Vec<usize>,
    cancel: Arc<AtomicBool>,
    meter: Arc<InputMeter>,
    /// Pause other players first (and keep them paused).
    pause_media: bool,
}

fn prepare_job(ui: &AppWindow, st: &mut State) -> Option<Job> {
    if st.busy {
        return None;
    }
    let speakers = st.measure_order();
    if speakers.is_empty() {
        set_status(ui, ERROR, "Tick at least one speaker to measure.");
        return None;
    }
    let (Some(input), Some(output)) = (st.inputs.get(st.input), st.outputs.get(st.output)) else {
        set_status(ui, ERROR, "Choose a microphone and an output device first.");
        return None;
    };
    let format = match sph_audio::output_format(&output.id) {
        Ok(f) => f,
        Err(e) => {
            set_status(ui, ERROR, e.to_string());
            return None;
        }
    };
    if let Some(&ch) = speakers.iter().find(|&&c| c >= format.channels as usize) {
        set_status(ui, ERROR, format!("The output device has no channel {}. Press Refresh.", ch + 1));
        return None;
    }
    let job = Job {
        input_id: input.id.clone(),
        output_id: output.id.clone(),
        input_name: input.name.clone(),
        output_name: output.name.clone(),
        sample_rate: format.sample_rate,
        channel_count: format.channels as usize,
        speakers,
        cancel: Arc::new(AtomicBool::new(false)),
        meter: st.meter.clone(),
        pause_media: st.settings.pause_media && st.paused.is_none() && !output.is_demo(),
    };
    // The run's own recording stream feeds the meter from now on.
    st.monitor = None;
    st.busy = true;
    st.cancel = job.cancel.clone();
    ui.set_busy(true);
    ui.set_progress(0.0);
    Some(job)
}

/// Back to idle after a run: clear the busy flags and restart the idle monitor.
fn finish_job(ui: &AppWindow, st: &mut State) {
    st.busy = false;
    st.noise_playing = false;
    ui.set_busy(false);
    ui.set_measuring(false);
    ui.set_noise_playing(false);
    restart_monitor(st);
}

/// Resume the players we paused (on a worker: the calls can block briefly).
fn resume_media(st: &mut State) {
    if let Some(p) = st.paused.take() {
        std::thread::spawn(move || {
            let _ = p.resume();
        });
    }
}

fn reset_demo_mic(st: &State) {
    if st.is_demo() {
        sph_audio::demo::set_mic_offset(0.0, 0.0);
    }
}

/// Throttled progress reporter for the worker thread.
fn progress_reporter(weak: Weak<AppWindow>) -> impl FnMut(f32) {
    let mut last = Instant::now() - Duration::from_secs(1);
    move |p: f32| {
        if last.elapsed() >= Duration::from_millis(50) || p >= 1.0 {
            last = Instant::now();
            let _ = weak.upgrade_in_event_loop(move |ui| ui.set_progress(p));
        }
    }
}

fn audio_error_text(e: &AudioError) -> (i32, String) {
    match e {
        AudioError::Cancelled => (WARN, "Cancelled.".to_string()),
        other => (ERROR, other.to_string()),
    }
}

fn analysis_error_text(e: &AnalysisError, label: impl Fn(usize) -> String) -> String {
    match e {
        AnalysisError::SpeakerNotDetected { channel } => format!(
            "No sweep was heard from {}. Check that it is connected, switched on and loud enough, \
             and that the right output device is selected.",
            label(*channel)
        ),
        other => format!("Measurement failed: {other}."),
    }
}

/// Measure: the next mic point of a running sequence, a repeat of the selected position
/// (`repeat`), or a new position.
fn start_measure(ui: &AppWindow, shared: &Shared, repeat: bool) {
    let (job, plan, kind, template, cal, opts) = {
        let mut st = shared.lock().unwrap();
        if st.noise_playing || st.reanalysing {
            return;
        }
        let kind = match (&st.sequence, repeat) {
            (Some(seq), _) => match seq.current() {
                Some(p) => Kind::Point { position: seq.position, point: *p },
                None => {
                    st.sequence = None;
                    Kind::NewPosition
                }
            },
            (None, true) => match st.selected.filter(|s| *s < st.positions.len()) {
                Some(s) => Kind::Repeat { position: s, point: st.positions[s].main().data.point },
                None => return,
            },
            (None, false) => Kind::NewPosition,
        };
        // A repeat or another point re-measures exactly the speakers of that position.
        let template = match kind {
            Kind::Repeat { position, .. } | Kind::Point { position, .. } => {
                Some(st.positions[position].main().data.clone())
            }
            Kind::NewPosition => None,
        };
        let Some(mut job) = prepare_job(ui, &mut st) else { return };
        if let Some(t) = &template {
            let order: Vec<usize> = t.measurement.speakers.iter().map(|s| s.channel).collect();
            if order.iter().any(|c| *c >= job.channel_count) {
                finish_job(ui, &mut st);
                set_status(ui, ERROR, "That position used channels this output device does not have.");
                return;
            }
            job.speakers = order;
        }
        // The demo room follows what the user says.
        if st.is_demo() {
            match kind {
                Kind::NewPosition => {
                    let mut moved: Vec<usize> = st.moved.iter().copied().collect();
                    if moved.is_empty() && st.autorun > 0 && !st.positions.is_empty() {
                        // `--demo`: move one speaker per run, in turn.
                        let en = st.enabled_channels();
                        moved = vec![en[st.positions.len() % en.len()]];
                        st.moved = moved.iter().copied().collect();
                    }
                    if !st.positions.is_empty() {
                        sph_audio::demo::move_speakers(&moved);
                    }
                    sph_audio::demo::set_mic_offset(0.0, 0.0);
                }
                Kind::Repeat { point, .. } => {
                    let p = mic_pattern(5, st.settings.mic_spacing_m());
                    let p = p.get(point).copied().unwrap_or(p[0]);
                    sph_audio::demo::set_mic_offset(p.dx_m, p.dy_m);
                }
                Kind::Point { point, .. } => sph_audio::demo::set_mic_offset(point.dx_m, point.dy_m),
            }
        }
        let settings = PlanSettings { level_dbfs: st.settings.level_dbfs, ..Default::default() };
        match MeasurementPlan::new(job.sample_rate, &job.speakers, &settings) {
            Ok(plan) => (job, plan, kind, template, st.calibration.clone(), st.options()),
            Err(e) => {
                finish_job(ui, &mut st);
                set_status(ui, ERROR, e.to_string());
                return;
            }
        }
    };
    ui.set_measuring(true);
    let what = match kind {
        Kind::NewPosition => {
            format!("{} speaker{}", job.speakers.len(), if job.speakers.len() == 1 { "" } else { "s" })
        }
        Kind::Repeat { .. } => "the same position again".to_string(),
        Kind::Point { point, .. } => format!("mic point {}", point.label),
    };
    set_status(ui, INFO, format!("Measuring {what}… keep the room quiet (about {:.0} s).", plan.duration_s() + 2.0));
    let weak = ui.as_weak();
    let shared = shared.clone();
    std::thread::spawn(move || {
        let paused = job.pause_media.then(media::pause_others);
        if let Some(p) = paused.as_ref().filter(|p| !p.is_empty()) {
            let names = p.names().join(", ");
            let _ = weak.upgrade_in_event_loop(move |ui| {
                set_status(&ui, INFO, format!("Paused {names} for the measurement. Measuring…"))
            });
        }
        let program = Arc::new(plan.program());
        let mut progress = progress_reporter(weak.clone());
        let options = RunOptions { meter: Some(job.meter.clone()), demo_realtime: false };
        let geometry_demo = sph_audio::is_demo_id(&job.output_id).then(sph_audio::demo::geometry);
        let result: Result<(Measurement, Vec<String>), (i32, String)> = sph_audio::play_and_record_with(
            &job.input_id,
            &job.output_id,
            program,
            &mut progress,
            &job.cancel,
            &options,
        )
        .map_err(|e| audio_error_text(&e))
        .and_then(|cap| {
            let _ = weak.upgrade_in_event_loop(|ui| set_status(&ui, INFO, "Analyzing…"));
            let mut notes = Vec::new();
            if cap.overflowed {
                notes.push("Some audio was lost while recording (computer too busy).".to_string());
            }
            if cap.xruns > 0 {
                notes.push(format!("{} audio dropout(s) occurred; consider measuring again.", cap.xruns));
            }
            let n = job.channel_count;
            analyze(&cap.samples, cap.input_rate, &plan, &AnalysisSettings::default())
                .map(|m| (m, notes))
                .map_err(|e| (ERROR, analysis_error_text(&e, |c| sph_core::channels::channel_label(c, n))))
        });
        // Build the take here, off the UI thread (reports and single-take scores take a moment).
        let built = result;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let mut guard = shared.lock().unwrap();
            let st: &mut State = &mut guard;
            finish_job(&ui, st);
            if let Some(p) = paused {
                match &mut st.paused {
                    Some(prev) => prev.absorb(p),
                    None => st.paused = Some(p),
                }
            }
            match built {
                Ok((measurement, notes)) => {
                    let data = TakeData {
                        kind: match kind {
                            Kind::NewPosition => TakeKind::New,
                            Kind::Repeat { .. } => TakeKind::Repeat,
                            Kind::Point { .. } => TakeKind::Point,
                        },
                        point: match kind {
                            Kind::NewPosition => 0,
                            Kind::Repeat { point, .. } => point,
                            Kind::Point { point, .. } => point.index,
                        },
                        channel_count: job.channel_count,
                        roles: template.as_ref().map_or_else(|| st.roles.clone(), |t| t.roles.clone()),
                        moved: match kind {
                            Kind::NewPosition if !st.positions.is_empty() && !st.moved.is_empty() => {
                                Some(st.moved.iter().copied().collect())
                            }
                            _ => None,
                        },
                        ref_distance_m: match kind {
                            Kind::NewPosition => st
                                .settings
                                .ref_distance
                                .trim()
                                .replace(',', ".")
                                .parse::<f64>()
                                .ok()
                                .filter(|d| *d > 0.1 && *d < 100.0),
                            _ => template.as_ref().and_then(|t| t.ref_distance_m),
                        },
                        geometry: geometry_demo.or_else(|| match kind {
                            Kind::NewPosition => st.geometry.clone(),
                            _ => template.as_ref().and_then(|t| t.geometry.clone()),
                        }),
                        provenance: Provenance {
                            unix_time: Provenance::now(),
                            app_version: env!("CARGO_PKG_VERSION").to_string(),
                            input_id: job.input_id.clone(),
                            input_name: job.input_name.clone(),
                            output_id: job.output_id.clone(),
                            output_name: job.output_name.clone(),
                            level_dbfs: st.settings.level_dbfs,
                            calibration: cal.as_ref().map(|c| (c.fingerprint(), c.summary())),
                            temperature_c: st.settings.temperature_c(),
                        },
                        measurement,
                    };
                    let mut take = Take::new(data, cal.as_ref(), &opts);
                    take.report.warnings.extend(notes);
                    if st.is_demo() {
                        st.geometry = take.data.geometry.clone();
                    }
                    add_take(&ui, st, kind, take, cal.as_ref(), &opts);
                    let again = std::mem::take(&mut st.reanalyse_again);
                    // Next step of an automatic demo run.
                    let next_auto = st.autorun > 0 && st.sequence.is_none();
                    if next_auto {
                        st.autorun = st.autorun.saturating_sub(1);
                    }
                    let continue_auto = (st.autorun > 0) || (st.sequence.is_some() && st.autorun > 0);
                    let seq_auto = st.sequence.is_some() && st.is_demo() && st.autorun > 0;
                    drop(guard);
                    if again {
                        options_changed(&ui, &shared);
                    }
                    if continue_auto || seq_auto {
                        schedule_measure(&ui, &shared);
                    }
                    view::maybe_compute_room(&ui, &shared);
                }
                Err((kind, msg)) => {
                    st.autorun = 0;
                    if st.sequence.is_none() {
                        resume_media(st);
                    }
                    set_status(&ui, kind, msg);
                    let again = std::mem::take(&mut st.reanalyse_again);
                    drop(guard);
                    if again {
                        options_changed(&ui, &shared);
                    }
                }
            }
        });
    });
}

/// Put a fresh take where it belongs, link it, re-rank and tell the user what happened.
fn add_take(ui: &AppWindow, st: &mut State, kind: Kind, mut take: Take, cal: Option<&Calibration>, opts: &Options) {
    let idx = match kind {
        Kind::NewPosition => {
            let prev = st.positions.iter().rev().find_map(|p| p.takes.iter().find(|t| t.data.point == take.data.point));
            link_take(&mut take, prev, cal, opts);
            let name = format!("Position {}", st.next_position);
            st.next_position += 1;
            st.positions.push(Position::new(name, take));
            st.moved.clear();
            let idx = st.positions.len() - 1;
            let points = st.mic_points();
            st.sequence = (points.len() > 1).then_some(Sequence { position: idx, points, next: 1 });
            idx
        }
        Kind::Repeat { position, .. } => {
            let p = &mut st.positions[position];
            let first = p.takes.iter().find(|t| t.data.point == take.data.point);
            link_take(&mut take, first, cal, opts);
            p.takes.push(take);
            position
        }
        Kind::Point { position, .. } => {
            st.positions[position].takes.push(take);
            if let Some(seq) = &mut st.sequence {
                seq.next += 1;
                if seq.next >= seq.points.len() {
                    st.sequence = None;
                }
            }
            position
        }
    };
    if st.sequence.is_none() {
        resume_media(st);
        reset_demo_mic(st);
    }
    let before_best = st.ranking.ranked.as_ref().map(|r| r.leader);
    reevaluate(st);
    st.selected = Some(idx);
    st.room.cache_key = None;
    st.touch();
    view::push_all(ui, st);
    push_speakers(ui, st);
    ui.invoke_scroll_positions_to(idx as i32);
    if matches!(kind, Kind::NewPosition) {
        ui.invoke_focus_note();
    }
    set_status(ui, OK, view::measurement_summary(st, idx, kind_label(kind), before_best));
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::NewPosition => "new",
        Kind::Repeat { .. } => "repeat",
        Kind::Point { .. } => "point",
    }
}

/// Start or stop the level-check noise. While it plays, the meter shows the level at the
/// mic and a verdict; the user turns the amplifier volume until it is in the green zone.
fn toggle_level_check(ui: &AppWindow, shared: &Shared) {
    let (job, level, label) = {
        let mut st = shared.lock().unwrap();
        if st.noise_playing {
            st.cancel.store(true, Ordering::Relaxed);
            return;
        }
        let Some(job) = prepare_job(ui, &mut st) else { return };
        st.noise_playing = true;
        st.meter_ui.noise_peak = 0.0;
        st.meter_ui.clip = false;
        let label = st.label(job.speakers[0]);
        (job, st.settings.level_dbfs, label)
    };
    ui.set_noise_playing(true);
    ui.set_level_verdict("Listening…".into());
    ui.set_level_verdict_kind(INFO);
    let channel = job.speakers[0];
    set_status(
        ui,
        INFO,
        format!("Playing test noise on {label}. Turn your amplifier's volume until the meter sits in the green zone."),
    );
    let weak = ui.as_weak();
    let shared = shared.clone();
    std::thread::spawn(move || {
        let paused = job.pause_media.then(media::pause_others);
        let program = Arc::new(noise_program(job.sample_rate, channel, level, NOISE_SECONDS, 0x1E5E1));
        let mut progress = progress_reporter(weak.clone());
        let options = RunOptions { meter: Some(job.meter.clone()), demo_realtime: true };
        let result = sph_audio::play_and_record_with(
            &job.input_id,
            &job.output_id,
            program,
            &mut progress,
            &job.cancel,
            &options,
        );
        if let Some(p) = paused {
            let _ = p.resume();
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let mut st = shared.lock().unwrap();
            finish_job(&ui, &mut st);
            match result {
                Ok(_) | Err(AudioError::Cancelled) => {
                    let msg = if st.level_ok {
                        "Level set. Leave the volume where it is for all measurements, then press Measure."
                    } else {
                        "Test noise stopped."
                    };
                    set_status(&ui, if st.level_ok { OK } else { INFO }, msg);
                }
                Err(e) => {
                    let (kind, msg) = audio_error_text(&e);
                    ui.set_level_verdict("".into());
                    set_status(&ui, kind, msg);
                }
            }
        });
    });
}

/// Play the reference speaker at three levels and check the chain is linear.
fn start_chain_check(ui: &AppWindow, shared: &Shared) {
    let (job, plan, label, cal) = {
        let mut st = shared.lock().unwrap();
        if st.noise_playing || st.reanalysing {
            return;
        }
        let Some(job) = prepare_job(ui, &mut st) else { return };
        let reference = job.speakers[0];
        let settings = PlanSettings { level_dbfs: st.settings.level_dbfs, ..Default::default() };
        let plan = MeasurementPlan::chain_check(job.sample_rate, reference, &settings, &[-10.0, -20.0]);
        (job, plan, st.label(reference), st.calibration.clone())
    };
    ui.set_measuring(true);
    set_status(
        ui,
        INFO,
        format!(
            "Checking the signal chain on {label}: the same sweep at three levels (about {:.0} s)…",
            plan.duration_s() + 2.0
        ),
    );
    let weak = ui.as_weak();
    let shared = shared.clone();
    std::thread::spawn(move || {
        let paused = job.pause_media.then(media::pause_others);
        let program = Arc::new(plan.program());
        let mut progress = progress_reporter(weak.clone());
        let options = RunOptions { meter: Some(job.meter.clone()), demo_realtime: false };
        let result = sph_audio::play_and_record_with(
            &job.input_id,
            &job.output_id,
            program,
            &mut progress,
            &job.cancel,
            &options,
        )
        .map_err(|e| audio_error_text(&e))
        .and_then(|cap| {
            analyze(&cap.samples, cap.input_rate, &plan, &AnalysisSettings::default())
                .map_err(|e| (ERROR, format!("Chain check failed: {e}.")))
        })
        .map(|m| evaluate_chain(&m, cal.as_ref()));
        if let Some(p) = paused {
            let _ = p.resume();
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let mut st = shared.lock().unwrap();
            finish_job(&ui, &mut st);
            match result {
                Ok(Some(report)) => {
                    let (kind, msg) = if report.ok {
                        (
                            OK,
                            "Signal chain OK: same response at every level, no compression, low distortion."
                                .to_string(),
                        )
                    } else {
                        (WARN, format!("Signal chain: {} problem(s) found, see Set the volume.", report.problems.len()))
                    };
                    st.chain = Some(report);
                    view::push_chain(&ui, &st);
                    set_status(&ui, kind, msg);
                }
                Ok(None) => set_status(&ui, ERROR, "Chain check: the reference speaker was not heard."),
                Err((kind, msg)) => set_status(&ui, kind, msg),
            }
        });
    });
}

// ------------------------------------------------------------------------------------------
// Sessions
// ------------------------------------------------------------------------------------------

fn autosave(st: &State) {
    let Some(path) = session::autosave_path(st.demo_session) else { return };
    if st.positions.is_empty() {
        return;
    }
    let _ = session::save(&path, &st.session_file());
    if let Some(p) = &st.session_path {
        let _ = session::save(p, &st.session_file());
    }
}

/// Load the last session at start-up.
fn restore_autosave(ui: &AppWindow, shared: &Shared) {
    let Some(path) = session::autosave_path(false).filter(|p| p.exists()) else { return };
    match session::load(&path) {
        Ok(file) if !file.positions.is_empty() => install_session(ui, shared, file, None, true),
        Ok(_) => {}
        Err(e) => set_status(ui, WARN, format!("Could not restore the last session: {e}")),
    }
}

/// Replace the current positions with a loaded session (reports are rebuilt on a worker).
fn install_session(ui: &AppWindow, shared: &Shared, file: SessionFile, path: Option<PathBuf>, restored: bool) {
    let (opts, version) = {
        let mut st = shared.lock().unwrap();
        if st.busy {
            set_status(ui, WARN, "Wait for the current measurement to finish.");
            return;
        }
        st.busy = true;
        st.reanalysing = true;
        st.version += 1;
        ui.set_busy(true);
        ui.set_reanalysing(true);
        st.positions.clear();
        st.sequence = None;
        st.selected = None;
        st.room = RoomUi::default();
        st.session_path = path.clone();
        st.next_position = file.next_position.max(file.positions.len() as u32 + 1);
        st.geometry = file.geometry.clone();
        // The session's calibration wins (its numbers were made with it); a different file
        // loaded in the app is mentioned, not silently applied.
        if let Some(c) = &file.calibration {
            if st.calibration.as_ref().map(|x| x.fingerprint()) != Some(c.fingerprint()) {
                st.calibration = Some(c.clone());
                push_calibration(ui, &st);
            }
        }
        (st.options(), st.version)
    };
    let cal = shared.lock().unwrap().calibration.clone();
    set_status(ui, INFO, format!("Opening the session ({} takes)…", file.take_count()));
    let weak = ui.as_weak();
    let shared = shared.clone();
    std::thread::spawn(move || {
        let mut positions: Vec<Position> = file
            .positions
            .into_iter()
            .filter_map(|d: PositionData| Position::from_data(d, cal.as_ref(), &opts))
            .collect();
        relink(&mut positions, cal.as_ref(), &opts);
        let ranking = evaluate(&mut positions, cal.as_ref(), &opts, version);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let mut st = shared.lock().unwrap();
            let n = positions.len();
            st.positions = positions;
            st.ranking = ranking;
            st.selected = st.ranking.ranked.as_ref().map(|r| r.leader).or(n.checked_sub(1));
            st.busy = false;
            st.reanalysing = false;
            ui.set_busy(false);
            ui.set_reanalysing(false);
            view::push_all(&ui, &st);
            push_speakers(&ui, &st);
            let what = if restored { "Restored your last session" } else { "Session opened" };
            set_status(&ui, OK, format!("{what}: {n} position{}.", if n == 1 { "" } else { "s" }));
            if let Some(s) = st.selected {
                ui.invoke_scroll_positions_to(s as i32);
            }
            drop(st);
            view::maybe_compute_room(&ui, &shared);
        });
    });
}

fn new_session(ui: &AppWindow, shared: &Shared) {
    let mut st = shared.lock().unwrap();
    if st.busy {
        return;
    }
    if !st.positions.is_empty() {
        autosave(&st);
        session::archive_autosave(st.demo_session);
    }
    st.positions.clear();
    st.ranking = Ranking::default();
    st.selected = None;
    st.focus = None;
    st.sequence = None;
    st.moved.clear();
    st.next_position = 1;
    st.session_path = None;
    st.room = RoomUi::default();
    st.autosave_due = None;
    resume_media(&mut st);
    if st.is_demo() {
        sph_audio::demo::reset(0xD3E0_0000 + Provenance::now() % 1000);
        st.geometry = None;
    }
    ui.set_focus_index(0);
    view::push_all(ui, &st);
    push_speakers(ui, &st);
    set_status(ui, INFO, "New session. (The previous one was kept as a backup.)");
}

fn open_session(ui: &AppWindow, shared: &Shared) {
    let picked = rfd::FileDialog::new()
        .set_title("Open a session")
        .add_filter("SweepSpot session", &[session::EXTENSION])
        .add_filter("All files", &["*"])
        .pick_file();
    let Some(path) = picked else { return };
    match session::load(&path) {
        Ok(file) => install_session(ui, shared, file, Some(path), false),
        Err(e) => set_status(ui, ERROR, format!("Could not open that session: {e}")),
    }
}

fn save_session_as(ui: &AppWindow, shared: &Shared) {
    let file = {
        let st = shared.lock().unwrap();
        if st.positions.is_empty() {
            set_status(ui, INFO, "Nothing to save yet.");
            return;
        }
        st.session_file()
    };
    let Some(path) = rfd::FileDialog::new()
        .set_title("Save the session")
        .set_file_name(format!("speaker-positions.{}", session::EXTENSION))
        .add_filter("SweepSpot session", &[session::EXTENSION])
        .save_file()
    else {
        return;
    };
    match session::save(&path, &file) {
        Ok(()) => {
            let mut st = shared.lock().unwrap();
            st.session_path = Some(path.clone());
            view::push_session_label(ui, &st);
            let mut msg = format!("Saved {}.", path.display());
            let _ = write!(msg, " Further changes are saved to it automatically.");
            set_status(ui, OK, msg);
        }
        Err(e) => set_status(ui, ERROR, format!("Could not save: {e}")),
    }
}
