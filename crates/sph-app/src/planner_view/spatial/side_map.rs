use super::*;
use crate::planner_view::render::{
    clarity_db, render_heatmap, render_wave_frame, RampInfo, RenderedHeatmap, WaveField, CVD_PALETTE,
};
use slint::{Timer, TimerMode};
use sph_core::planner::{side_heatmap_on_axis, side_slice_pos, SideAxis};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SIDE_DRAG_CELLS_PER_M: f64 = 6.0;
const SIDE_IDLE_CELLS_PER_M: f64 = 12.0;
const SIDE_SLOW_THRESHOLD: Duration = Duration::from_millis(250);
const SIDE_WAVE_FRAME_MS: u64 = 33;

#[derive(Clone, PartialEq)]
struct Key {
    layout: Layout,
    kind: MapKind,
    axis: SideAxis,
    slice_mm: i32,
    coarse: bool,
}

impl Key {
    fn from_layout(layout: &Layout, kind: MapKind, axis: SideAxis, slice_pos: f64, coarse: bool) -> Self {
        let mut norm = layout.clone();
        // What no map of this kind reads (for the bass maps the floor covering) is no part of
        // the key.
        norm.keep_map_inputs(kind);
        if matches!(kind, MapKind::Seat) {
            let has_active_sub = norm.speakers.iter().any(|s| s.is_active_sub());
            let sub_depends_on_seat = has_active_sub
                && (norm.auto_align_subs
                    || norm.auto_crossover
                    || norm.speakers.iter().filter(|s| s.is_active_sub()).any(|s| s.sub_facing.is_none()));
            if !sub_depends_on_seat {
                match axis {
                    SideAxis::X => norm.seat.y = 0.0,
                    SideAxis::Y => norm.seat.x = 0.0,
                }
                norm.seat.z = 0.0;
            }
        }
        Self { layout: norm, kind, axis, slice_mm: (slice_pos * 1000.0).round() as i32, coarse }
    }
}

/// Whether `a` and `b` share one side-view slice map of `kind` at `x_slice`.
#[cfg(test)]
pub(super) fn same_key(a: &Layout, b: &Layout, kind: MapKind, x_slice: f64) -> bool {
    Key::from_layout(a, kind, SideAxis::X, x_slice, false) == Key::from_layout(b, kind, SideAxis::X, x_slice, false)
}

/// Whether `a` and `b` share one side-view slice map of `kind` on `axis` at `slice_pos`.
#[cfg(test)]
pub(super) fn same_key_on_axis(
    a: &Layout,
    b: &Layout,
    kind: MapKind,
    axis_a: SideAxis,
    axis_b: SideAxis,
    slice_pos: f64,
) -> bool {
    Key::from_layout(a, kind, axis_a, slice_pos, false) == Key::from_layout(b, kind, axis_b, slice_pos, false)
}

struct Job {
    key: Key,
    layout: Layout,
    slice_pos: f64,
    cells_per_m: f64,
    dark: bool,
    cvd: bool,
}

#[derive(Clone, PartialEq)]
struct LegendState {
    caption: String,
    tip: String,
    lo: String,
    hi: String,
}

pub(super) struct SideMap {
    running: bool,
    gen: u64,
    cancel: Arc<AtomicBool>,
    pending: Option<Job>,
    requested_key: Option<Key>,
    last_dark: bool,
    last_cvd: bool,
    last_drag_dur: Duration,
    cached_hm: Option<Heatmap>,
    cached_ramp: Option<RampInfo>,
    cached_wave: Option<WaveField>,
    static_image: Image,
    image: Image,
    wave_timer: Timer,
    wave_start: Instant,
    legend: Option<LegendState>,
}

impl Default for SideMap {
    fn default() -> Self {
        Self {
            running: false,
            gen: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            pending: None,
            requested_key: None,
            last_dark: false,
            last_cvd: false,
            last_drag_dur: Duration::ZERO,
            cached_hm: None,
            cached_ramp: None,
            cached_wave: None,
            static_image: Image::default(),
            image: Image::default(),
            wave_timer: Timer::default(),
            wave_start: Instant::now(),
            legend: None,
        }
    }
}

impl SideMap {
    pub(super) fn clear(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.gen = self.gen.wrapping_add(1);
        self.pending = None;
        self.requested_key = None;
        self.wave_timer.stop();
        self.cached_hm = None;
        self.cached_ramp = None;
        self.cached_wave = None;
        self.static_image = Image::default();
        self.image = Image::default();
    }

    pub(super) fn deactivate(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.pending = None;
        self.wave_timer.stop();
        if self.running {
            self.gen = self.gen.wrapping_add(1);
            self.requested_key = None;
        }
    }

    pub(super) fn image(&self) -> Image {
        self.image.clone()
    }

    pub(super) fn sync(&mut self, ui: &AppWindow, c: &Controller, axis: SideAxis, coarse: bool) -> Option<f64> {
        self.sync_at(ui, c, axis, None, false, coarse)
    }

    pub(super) fn sync_at(
        &mut self,
        ui: &AppWindow,
        c: &Controller,
        axis: SideAxis,
        custom_pos: Option<f64>,
        for_3d: bool,
        coarse: bool,
    ) -> Option<f64> {
        let Some(kind) = c.current_map_kind() else {
            self.clear();
            if !for_3d {
                let caption = if c.map_mode == 1 && c.layout.speakers.is_empty() {
                    "Add a speaker to see its vertical map"
                } else if c.map_mode == 3 && c.layout.speakers.is_empty() {
                    "Add a speaker to see vertical clarity"
                } else {
                    ""
                };
                self.apply_legend(
                    ui,
                    LegendState { caption: caption.into(), tip: caption.into(), lo: String::new(), hi: String::new() },
                );
            }
            return None;
        };

        let room = c.layout.room;
        let max_coord = match axis {
            SideAxis::X => room.width,
            SideAxis::Y => room.length,
        };
        let slice_pos = custom_pos
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.05, (max_coord - 0.05).max(0.05)))
            .unwrap_or_else(|| side_slice_pos(&c.layout, kind, axis));
        let dark = ui.get_is_dark();
        let cvd = CVD_PALETTE.load(Ordering::Relaxed);
        let key = Key::from_layout(&c.layout, kind, axis, slice_pos, coarse);

        if self.requested_key.as_ref() != Some(&key) {
            let cells_per_m = if coarse || self.last_drag_dur > SIDE_SLOW_THRESHOLD {
                SIDE_DRAG_CELLS_PER_M
            } else {
                SIDE_IDLE_CELLS_PER_M
            };
            let job = Job { key: key.clone(), layout: c.layout.clone(), slice_pos, cells_per_m, dark, cvd };
            let force_cancel = !coarse;
            self.requested_key = Some(key);
            self.last_dark = dark;
            self.last_cvd = cvd;
            if self.running {
                if force_cancel {
                    self.cancel.store(true, Ordering::Relaxed);
                    self.gen = self.gen.wrapping_add(1);
                }
                self.pending = Some(job);
            } else {
                self.launch(ui.as_weak(), job);
            }
        } else if dark != self.last_dark || cvd != self.last_cvd {
            self.last_dark = dark;
            self.last_cvd = cvd;
            if let Some(hm) = &self.cached_hm {
                let rendered = render_heatmap(hm, dark);
                self.cached_ramp = Some(rendered.ramp);
                self.cached_wave = rendered.wave;
                self.static_image = Image::from_rgba8(rendered.buffer);
                if !(matches!(kind, MapKind::Frequency { .. }) && c.wave_playing) {
                    self.image = self.static_image.clone();
                }
            }
        }

        let want_wave = matches!(kind, MapKind::Frequency { .. }) && c.wave_playing && self.cached_wave.is_some();
        if want_wave {
            if !self.wave_timer.running() {
                self.wave_start = Instant::now();
                if let Some(field) = &self.cached_wave {
                    self.image = Image::from_rgba8(render_wave_frame(field, 0.0, dark));
                }
                self.start_wave_timer(ui.as_weak());
            }
        } else {
            if self.wave_timer.running() {
                self.wave_timer.stop();
            }
            if self.static_image.size().width > 1 && self.image != self.static_image {
                self.image = self.static_image.clone();
            }
        }

        if !for_3d {
            let ramp = self.cached_ramp.filter(|_| self.cached_hm.as_ref().is_some_and(|h| same_kind(h.kind, kind)));
            self.apply_legend(ui, build_legend(&c.layout, kind, axis, slice_pos, ramp));
        }
        Some(slice_pos)
    }

    fn launch(&mut self, ui_weak: Weak<AppWindow>, job: Job) {
        self.gen = self.gen.wrapping_add(1);
        let generation = self.gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.running = true;
        self.pending = None;
        let was_coarse = job.key.coarse;
        let dark = job.dark;
        let cvd = job.cvd;
        std::thread::spawn(move || {
            sph_core::threads::lower_current_thread_priority();
            let t0 = Instant::now();
            let res =
                side_heatmap_on_axis(&job.layout, job.key.kind, job.key.axis, job.slice_pos, job.cells_per_m, &cancel);
            let elapsed = t0.elapsed();
            let rendered = res.map(|hm| {
                let img = render_heatmap(&hm, dark);
                (hm, img)
            });
            let _ = ui_weak.upgrade_in_event_loop(move |ui| {
                with_state(|state_rc| {
                    on_finished(&ui, state_rc, generation, was_coarse, (dark, cvd), elapsed, rendered);
                });
            });
        });
    }

    fn start_wave_timer(&mut self, ui_weak: Weak<AppWindow>) {
        self.wave_timer.start(TimerMode::Repeated, Duration::from_millis(SIDE_WAVE_FRAME_MS), move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            with_state(|state_rc| {
                let v = ui.global::<RoomView>();
                let p = ui.global::<Planner>();
                let side_active = v.get_mode() == 2;
                let slice_3d_active = v.get_mode() == 1 && v.get_map_3d_style() == 1 && v.get_slice_x_enabled();
                let active = ui.get_app_mode() == 0
                    && !ui.window().is_minimized()
                    && (side_active || slice_3d_active)
                    && v.get_layer() == v.get_map_layer()
                    && p.get_map_mode() == 2
                    && p.get_wave_playing();
                let mut state = state_rc.borrow_mut();
                if !active {
                    state.side_map.wave_timer.stop();
                    return;
                }
                let dark = ui.get_is_dark();
                let t = state.side_map.wave_start.elapsed().as_secs_f64();
                if let Some(field) = &state.side_map.cached_wave {
                    state.side_map.image = Image::from_rgba8(render_wave_frame(field, t, dark));
                    ui.window().request_redraw();
                }
            });
        });
    }

    fn apply_legend(&mut self, ui: &AppWindow, next: LegendState) {
        if self.legend.as_ref() == Some(&next) {
            return;
        }
        let v = ui.global::<RoomView>();
        v.set_side_caption(next.caption.clone().into());
        v.set_side_tip(next.tip.clone().into());
        v.set_side_lo_label(next.lo.clone().into());
        v.set_side_hi_label(next.hi.clone().into());
        self.legend = Some(next);
    }
}

fn on_finished(
    ui: &AppWindow,
    state_rc: &Rc<RefCell<State>>,
    generation: u64,
    was_coarse: bool,
    (job_dark, job_cvd): (bool, bool),
    elapsed: Duration,
    result: Option<(Heatmap, RenderedHeatmap)>,
) {
    let dark = ui.get_is_dark();
    let cvd = CVD_PALETTE.load(Ordering::Relaxed);
    let v = ui.global::<RoomView>();
    let p = ui.global::<Planner>();
    let side_active = v.get_mode() == 2;
    let slice_3d_active = v.get_mode() == 1 && v.get_map_3d_style() == 1 && v.get_slice_x_enabled();
    let active = ui.get_app_mode() == 0
        && !ui.window().is_minimized()
        && (side_active || slice_3d_active)
        && v.get_layer() == v.get_map_layer();
    let wave_playing = active && p.get_wave_playing() && p.get_map_mode() == 2;
    let mut state = state_rc.borrow_mut();
    let sm = &mut state.side_map;
    sm.running = false;
    if was_coarse && result.is_some() {
        sm.last_drag_dur = elapsed;
    }

    let mut need_redraw = false;
    if generation == sm.gen {
        if let Some((hm, rendered)) = result {
            let rendered = if job_dark == dark && job_cvd == cvd { rendered } else { render_heatmap(&hm, dark) };
            sm.last_dark = dark;
            sm.last_cvd = cvd;
            let is_freq = matches!(hm.kind, MapKind::Frequency { .. });
            sm.cached_ramp = Some(rendered.ramp);
            sm.cached_wave = rendered.wave;
            sm.cached_hm = Some(hm);
            sm.static_image = Image::from_rgba8(rendered.buffer);
            if is_freq && wave_playing {
                if let Some(field) = &sm.cached_wave {
                    let t = sm.wave_start.elapsed().as_secs_f64();
                    sm.image = Image::from_rgba8(render_wave_frame(field, t, dark));
                } else {
                    sm.image = sm.static_image.clone();
                }
                if !sm.wave_timer.running() {
                    sm.start_wave_timer(ui.as_weak());
                }
            } else {
                sm.image = sm.static_image.clone();
            }
            need_redraw = true;
        }
    }

    if let Some(next) = sm.pending.take() {
        sm.launch(ui.as_weak(), next);
    }
    drop(state);
    if need_redraw {
        ui.window().request_redraw();
    }
}

fn same_kind(a: MapKind, b: MapKind) -> bool {
    matches!(
        (a, b),
        (MapKind::Seat, MapKind::Seat)
            | (MapKind::Speaker { .. }, MapKind::Speaker { .. })
            | (MapKind::Frequency { .. }, MapKind::Frequency { .. })
            | (MapKind::Clarity, MapKind::Clarity)
    )
}

fn build_legend(layout: &Layout, kind: MapKind, axis: SideAxis, slice_pos: f64, ramp: Option<RampInfo>) -> LegendState {
    let ax = match axis {
        SideAxis::X => "X",
        SideAxis::Y => "Y",
    };
    let pos = units::short(slice_pos);
    match kind {
        MapKind::Frequency { hz } => LegendState {
            caption: format!("Slice {ax} {pos} · {:.0} Hz", hz),
            tip: format!("Standing waves at {:.0} Hz in the vertical slice at {ax} {pos}", hz),
            lo: "−12 dB".into(),
            hi: "+12 dB".into(),
        },
        MapKind::Clarity => {
            let (lo, hi) = match ramp.filter(|r| r.has_data) {
                Some(r) => {
                    (format!("{} dB", signed_db(clarity_db(r.lo))), format!("{} dB", signed_db(clarity_db(r.hi))))
                }
                None => (String::new(), String::new()),
            };
            LegendState {
                caption: format!("Clarity C50 · {ax} {pos}"),
                tip: format!("Mid-band clarity C50 in the vertical slice at {ax} {pos}"),
                lo,
                hi,
            }
        }
        MapKind::Seat => {
            let (lo, hi) = match ramp.filter(|r| r.has_data) {
                Some(r) => (
                    format!("{:.0}", (r.lo * 100.0).clamp(0.0, 100.0)),
                    format!("{:.0}", (r.hi * 100.0).clamp(0.0, 100.0)),
                ),
                None => (String::new(), String::new()),
            };
            LegendState {
                caption: format!("Slice {ax} {pos} · P5–P95"),
                tip: format!("Relative vertical seat map at {ax} {pos} · 5th–95th percentiles"),
                lo,
                hi,
            }
        }
        MapKind::Speaker { index, mirror } => {
            let name = layout.speaker_display_name(index);
            let mirrored = mirror && layout.mirror_of(index).is_some();
            let (lo, hi) = match ramp.filter(|r| r.has_data) {
                Some(r) => (
                    format!("{:.0}", (r.lo * 100.0).clamp(0.0, 100.0)),
                    format!("{:.0}", (r.hi * 100.0).clamp(0.0, 100.0)),
                ),
                None => (String::new(), String::new()),
            };
            LegendState {
                caption: format!("Slice {ax} {pos} · P5–P95"),
                tip: format!(
                    "Relative vertical map for {name}{} at {ax} {pos} · 5th–95th percentiles",
                    if mirrored { " (mirrored)" } else { "" }
                ),
                lo,
                hi,
            }
        }
    }
}
