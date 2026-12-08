use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use std::path::Path;
use vasilka_engine::worker::Request;

use crate::catalog::Wave;

const WAVE: Color32 = Color32::from_rgb(83, 192, 178);
const GRID: Color32 = Color32::from_rgb(58, 68, 78);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Snap {
    Zero,
    #[default]
    Samples,
    Grid,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaveMode {
    #[default]
    Waveform,
    Spectrum,
    Dual,
}

impl WaveMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Waveform => "Waveform",
            Self::Spectrum => "Spectrum",
            Self::Dual => "Dual",
        }
    }

    pub fn spectrum(self) -> bool {
        self != Self::Waveform
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub snap: Snap,
    pub custom_grid: bool,
    pub custom_bpm: u32,
    pub follow: bool,
    pub timestamp: bool,
    pub markers: bool,
    pub beat_grid: bool,
    pub wave_mode: WaveMode,
    pub colors: [[u8; 3]; 5],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            snap: Snap::Samples,
            custom_grid: false,
            custom_bpm: 120,
            follow: true,
            timestamp: true,
            markers: true,
            beat_grid: true,
            wave_mode: WaveMode::Waveform,
            colors: [
                [103, 163, 238],
                [83, 192, 178],
                [142, 139, 232],
                [125, 129, 135],
                [245, 247, 247],
            ],
        }
    }
}

enum Drag {
    Range(u64),
    Cue(u32),
    Loop(u64, bool),
}

pub enum Action {
    None,
    Seek,
    Selection,
    Zoom,
    MoveCue(u32, u64),
    RenameCue(u32),
    SetLoop(u64, u64),
}

#[derive(Default)]
pub struct Timeline {
    pub wave: Option<Wave>,
    pub overview: Option<Wave>,
    pub bpm: Option<f64>,
    pub spectrum: Option<egui::TextureHandle>,
    pub edit_markers: bool,
    pub pending: bool,
    pub error: Option<String>,
    pub cursor: u64,
    pub selection: Option<(u64, u64)>,
    pub view: Option<(u64, u64)>,
    pub samples: bool,
    frames_hint: Option<u64>,
    drag: Option<Drag>,
    moved: Option<u64>,
    overview_anchor: Option<(u64, u64, u64, u8)>,
    cue_menu: Option<u32>,
}

impl Timeline {
    pub fn new(frames_hint: Option<u64>) -> Self {
        Self {
            frames_hint,
            ..Self::default()
        }
    }

    pub fn set_wave(&mut self, wave: Wave) {
        let covered = wave.first == 0
            && (wave.bins.len() / wave.channels.max(1)) as u64 * wave.step >= wave.frames;
        if covered {
            self.overview = Some(wave.clone());
        }
        self.wave = Some(wave);
    }

    pub fn frames(&self) -> u64 {
        self.wave
            .as_ref()
            .map(|wave| wave.frames)
            .filter(|&n| n != 0)
            .or(self.frames_hint)
            .unwrap_or_default()
    }

    pub fn clear_start(&mut self) {
        self.cursor = 0;
        self.selection = None;
    }

    pub fn request(&self, source: &Path, looping: bool) -> Request {
        let frames = self.frames();
        let selection = self
            .selection
            .filter(|&(start, end)| start < end && end <= frames);
        let embedded = if looping && selection.is_none() {
            self.wave
                .as_ref()
                .and_then(|wave| wave.markers.forward_loop)
                .filter(|&(start, end)| start < end && end <= frames)
        } else {
            None
        };
        let (first, last) = selection.or(embedded).unwrap_or((0, frames));
        let end = (last != 0).then_some(last);
        let minimum = selection.map_or(0, |(start, _)| start);
        let start = if end.is_some_and(|end| self.cursor >= end) {
            first
        } else {
            self.cursor.max(minimum)
        };
        Request {
            file: source.into(),
            start,
            end,
            repeat_from: looping.then_some(first),
            smooth_start: start > 0,
            cache: true,
            skip_silence: false,
            semitones: 0,
            envelopes: None,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rate_hint: Option<u32>,
        playhead: Option<u64>,
        settings: &mut Settings,
        editor: &mut crate::editor::Editor,
        show_controls: bool,
    ) -> Action {
        let frames = self.frames();
        let [
            cue_color,
            selection_color,
            loop_color,
            edge_color,
            playhead_color,
        ] = settings.colors.map(|[r, g, b]| Color32::from_rgb(r, g, b));
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 170.0),
            Sense::click_and_drag(),
        );
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 5.0, Color32::from_rgb(14, 18, 22));
        let view = self.view.unwrap_or((0, frames));
        let mut action = Action::None;
        if settings.follow
            && self.drag.is_none()
            && self.overview_anchor.is_none()
            && let Some(frame) = playhead
            && self.view.is_some()
            && (frame < view.0 || frame >= view.1)
        {
            let width = view.1 - view.0;
            let start = frame
                .saturating_sub(width / 8)
                .min(frames.saturating_sub(width));
            self.view = Some((start, start + width));
            action = Action::Zoom;
        }
        if view.0 >= view.1 {
            let note = self.notice().unwrap_or(if self.pending {
                "Loading waveform…"
            } else {
                "Waveform unavailable"
            });
            paint.text(
                rect.center(),
                Align2::CENTER_CENTER,
                note,
                FontId::proportional(14.0),
                Color32::LIGHT_GRAY,
            );
            return Action::None;
        }
        let rate = self
            .wave
            .as_ref()
            .and_then(|wave| wave.rate)
            .or(rate_hint)
            .unwrap_or(1)
            .max(1);
        let top = Rect::from_min_max(
            rect.min + Vec2::new(0.0, 3.0),
            rect.max - Vec2::new(0.0, 21.0),
        );
        let x = |frame| plot_x(top, view, frame);
        let embedded = self
            .wave
            .as_ref()
            .and_then(|wave| wave.markers.forward_loop);
        let grid = self.bpm.or_else(|| {
            settings
                .custom_grid
                .then_some(f64::from(settings.custom_bpm))
        });
        let pointer = response.interact_pointer_pos().map(|pos| pos.x);
        let nearest = |point: f32| {
            self.wave
                .as_ref()
                .filter(|_| settings.markers)
                .and_then(|wave| {
                    wave.markers
                        .cues
                        .iter()
                        .filter(|cue| (view.0..=view.1).contains(&cue.frame))
                        .filter_map(|cue| {
                            ((x(cue.frame) - point).abs() <= 8.0).then_some((cue.id, cue.frame))
                        })
                        .min_by(|a, b| (x(a.1) - point).abs().total_cmp(&(x(b.1) - point).abs()))
                })
        };
        let snap = |point: f32, use_cue: bool| {
            let frame = pointer_frame(top, view, point);
            if use_cue && let Some((_, frame)) = nearest(point) {
                return frame;
            }
            if settings.snap == Snap::Grid
                && let Some(bpm) = grid.filter(|&bpm| bpm > 0.0)
            {
                let step = f64::from(rate) * 60.0 / bpm / 4.0;
                return (((frame as f64 / step).round() * step).round() as u64).min(frames);
            }
            if settings.snap == Snap::Zero
                && let Some(wave) = self
                    .wave
                    .as_ref()
                    .filter(|wave| wave.channels > 0 && wave.step == 1)
            {
                let radius = u64::from(rate / 50);
                let first = frame.saturating_sub(radius).max(wave.first + 1);
                let last = frame
                    .saturating_add(radius)
                    .min(wave.first + (wave.bins.len() / wave.channels).saturating_sub(1) as u64);
                return (first..=last)
                    .filter(|at| {
                        let i = (*at - wave.first) as usize * wave.channels;
                        (0..wave.channels).all(|ch| {
                            let a = wave.bins[i - wave.channels + ch][0];
                            let b = wave.bins[i + ch][0];
                            a == 0.0 || b == 0.0 || a.is_sign_negative() != b.is_sign_negative()
                        })
                    })
                    .min_by_key(|at| at.abs_diff(frame))
                    .unwrap_or(frame);
            }
            frame
        };
        let envelopes = editor.envelope_mode();
        if !envelopes {
            if response.drag_started_by(egui::PointerButton::Primary)
                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            {
                let point = origin.x;
                self.drag = Some(
                    if self.edit_markers
                        && origin.y <= top.top() + 24.0
                        && let Some((id, _)) = nearest(point)
                    {
                        Drag::Cue(id)
                    } else if self.edit_markers
                        && let Some((a, b)) = embedded
                        && ((x(a) - point).abs() < 6.0 || (x(b) - point).abs() < 6.0)
                        && (view.0..=view.1).contains(&pointer_frame(top, view, point))
                    {
                        if (x(a) - point).abs() < (x(b) - point).abs() {
                            Drag::Loop(b, true)
                        } else {
                            Drag::Loop(a, false)
                        }
                    } else if let Some((a, b)) = self.selection
                        && ((x(a) - point).abs() < 6.0 || (x(b) - point).abs() < 6.0)
                    {
                        Drag::Range(if (x(a) - point).abs() < (x(b) - point).abs() {
                            b
                        } else {
                            a
                        })
                    } else {
                        Drag::Range(snap(point, true))
                    },
                );
            }
            if let (Some(drag), Some(point)) = (&self.drag, pointer) {
                let frame = snap(point, !matches!(drag, Drag::Cue(_)));
                match *drag {
                    Drag::Range(anchor) => {
                        self.selection =
                            (anchor != frame).then_some((anchor.min(frame), anchor.max(frame)))
                    }
                    _ => self.moved = Some(frame),
                }
            }
            if response.drag_stopped_by(egui::PointerButton::Primary) {
                match self.drag.take() {
                    Some(Drag::Range(_)) => {
                        if let Some((start, _)) = self.selection {
                            self.cursor = start;
                            action = Action::Selection;
                        }
                    }
                    Some(Drag::Cue(id)) => {
                        if let Some(frame) = self.moved {
                            action = Action::MoveCue(id, frame.min(frames - 1));
                        }
                    }
                    Some(Drag::Loop(fixed, start)) => {
                        if let Some(frame) = self.moved {
                            let (a, b) = if start {
                                (frame, fixed)
                            } else {
                                (fixed, frame)
                            };
                            if a + 4 <= b {
                                action = Action::SetLoop(a, b);
                            }
                        }
                    }
                    None => {}
                }
                self.moved = None;
            } else if response.double_clicked() {
                if let Some((_, frame)) = pointer.and_then(nearest) {
                    let end = self
                        .wave
                        .as_ref()
                        .and_then(|wave| {
                            wave.markers
                                .cues
                                .iter()
                                .filter(|cue| cue.frame > frame)
                                .map(|cue| cue.frame)
                                .min()
                        })
                        .unwrap_or(frames);
                    self.selection = Some((frame, end));
                    self.cursor = frame;
                    action = Action::Selection;
                } else {
                    self.view = None;
                    action = Action::Zoom;
                }
            } else if response.clicked_by(egui::PointerButton::Secondary)
                && pointer.and_then(nearest).is_none()
            {
                self.selection = None;
                action = Action::Selection;
            } else if response.clicked()
                && let Some(point) = pointer
            {
                self.cursor = snap(point, true);
                self.selection = None;
                action = Action::Seek;
            }
        }
        if !envelopes && response.clicked_by(egui::PointerButton::Secondary) {
            self.cue_menu = pointer.and_then(nearest).map(|(id, _)| id);
        }
        response.context_menu(|ui| {
            if let Some(id) = self.cue_menu.filter(|_| self.edit_markers && !envelopes)
                && ui.button("Rename cue…").clicked()
            {
                action = Action::RenameCue(id);
                ui.close();
            }
            if ui.button("Clear selection").clicked() {
                self.selection = None;
                action = Action::Selection;
                ui.close();
            }
        });
        if response.hovered() {
            let wheel = ui.input(|input| input.smooth_scroll_delta.y);
            if wheel.abs() > 0.1
                && let Some(pos) = ui.input(|input| input.pointer.hover_pos())
            {
                let ratio = f64::from(((pos.x - top.left()) / top.width()).clamp(0.0, 1.0));
                let width = view.1 - view.0;
                let pan = ui.input(|input| input.modifiers.shift);
                let visible = if pan {
                    width
                } else {
                    ((width as f64) * (-f64::from(wheel) / 180.0).exp())
                        .round()
                        .clamp(frames.min(32) as f64, frames as f64) as u64
                };
                let anchor = view.0 + (width as f64 * ratio).round() as u64;
                let start = if pan {
                    view.0
                        .saturating_add_signed((-f64::from(wheel) * width as f64 / 480.0) as i64)
                } else {
                    anchor.saturating_sub((visible as f64 * ratio).round() as u64)
                }
                .min(frames - visible);
                let next = (visible < frames).then_some((start, start + visible));
                if next != self.view {
                    self.view = next;
                    action = Action::Zoom;
                }
            }
        }

        if settings.wave_mode.spectrum()
            && let Some(texture) = &self.spectrum
        {
            let uv = Rect::from_min_max(
                Pos2::new(view.0 as f32 / frames as f32, 0.0),
                Pos2::new(view.1 as f32 / frames as f32, 1.0),
            );
            paint.image(texture.id(), top, uv, Color32::WHITE);
        }
        if settings.beat_grid
            && let Some(bpm) = self.bpm
        {
            tempo_grid(&paint, top, view, rate, bpm, false);
        }
        if settings.custom_grid {
            tempo_grid(
                &paint,
                top,
                view,
                rate,
                f64::from(settings.custom_bpm),
                true,
            );
        }
        let shade = |start, end, color| {
            let a = x(start);
            let b = x(end);
            if a < b {
                paint.rect_filled(
                    Rect::from_min_max(Pos2::new(a, top.top()), Pos2::new(b, top.bottom())),
                    0.0,
                    color,
                );
            }
        };
        if let Some((start, end)) = self
            .wave
            .as_ref()
            .and_then(|wave| wave.markers.forward_loop)
        {
            shade(start, end, loop_color.gamma_multiply(0.22));
        }
        if let Some((start, end)) = self.selection {
            shade(start, end, selection_color.gamma_multiply(0.33));
        }
        let markers = (top.width() / 120.0).floor().max(2.0) as u64;
        for i in 0..=markers {
            let frame = view.0 + ((view.1 - view.0) as u128 * i as u128 / markers as u128) as u64;
            let position = x(frame);
            paint.line_segment(
                [
                    Pos2::new(position, top.top()),
                    Pos2::new(position, top.bottom()),
                ],
                Stroke::new(1.0_f32, GRID),
            );
            let (at, align) = if i == markers {
                (position - 4.0, Align2::RIGHT_TOP)
            } else {
                (position + 4.0, Align2::LEFT_TOP)
            };
            paint.text(
                Pos2::new(at, top.bottom() + 4.0),
                align,
                time(frame, rate, self.samples),
                FontId::monospace(11.0),
                Color32::LIGHT_GRAY,
            );
        }
        if let Some(wave) = &self.wave {
            if wave.channels > 0
                && (settings.wave_mode != WaveMode::Spectrum || self.spectrum.is_none())
            {
                plot_wave(&paint, top, wave, view);
            }
            if let Some((start, end)) = wave.markers.forward_loop {
                line(&paint, top, view, start, loop_color);
                line(&paint, top, view, end, loop_color);
            }
            for cue in wave.markers.cues.iter().filter(|_| settings.markers) {
                let frame = if matches!(self.drag,Some(Drag::Cue(id)) if id==cue.id) {
                    self.moved.unwrap_or(cue.frame)
                } else {
                    cue.frame
                };
                if (view.0..view.1).contains(&frame) {
                    line(&paint, top, view, frame, cue_color);
                    let name = cue.label.as_deref().unwrap_or("Cue");
                    paint.text(
                        Pos2::new((x(frame) + 3.0).min(top.right() - 34.0), top.top() + 3.0),
                        Align2::LEFT_TOP,
                        name,
                        FontId::proportional(11.0),
                        cue_color,
                    );
                }
            }
        }
        line(&paint, top, view, 0, edge_color);
        line(&paint, top, view, frames, edge_color);
        if self.cursor != 0 {
            line(&paint, top, view, self.cursor, selection_color);
        }
        if let Some(frame) = playhead {
            line(&paint, top, view, frame, playhead_color);
            if settings.timestamp && (view.0..=view.1).contains(&frame) {
                let fraction = (frame - view.0) as f32 / (view.1 - view.0) as f32;
                let at = (x(frame) + 5.0 - 88.0 * fraction)
                    .clamp(top.left() + 2.0, (top.right() - 82.0).max(top.left() + 2.0));
                paint.text(
                    Pos2::new(at, top.top() + 19.0),
                    Align2::LEFT_TOP,
                    time(frame, rate, self.samples),
                    FontId::monospace(12.0),
                    playhead_color,
                );
            }
        }
        if let Some(note) = self.notice() {
            paint.text(
                top.center(),
                Align2::CENTER_CENTER,
                note,
                FontId::proportional(13.0),
                Color32::LIGHT_GRAY,
            );
        }
        if envelopes {
            editor.envelope_canvas(ui, top, &response, view, frames);
        }
        response.on_hover_text(
            "Click to audition. Drag to select. Scroll to zoom. Shift+scroll to pan.",
        );
        if show_controls {
            ui.horizontal_wrapped(|ui| {
                ui.label("Snap");
                for (mode, label) in [
                    (Snap::Zero, "Zero"),
                    (Snap::Samples, "Samples"),
                    (Snap::Grid, "Grid"),
                    (Snap::Off, "Off"),
                ] {
                    ui.selectable_value(&mut settings.snap, mode, label);
                }
                ui.checkbox(&mut settings.custom_grid, "Custom grid");
                if settings.custom_grid {
                    let tempo = ui.add(
                        egui::DragValue::new(&mut settings.custom_bpm)
                            .range(1..=999)
                            .suffix(" BPM")
                            .speed(0.3),
                    );
                    if tempo.double_clicked() {
                        settings.custom_bpm = 120;
                    }
                }
            });
        }
        if self.overview_bar(ui, frames) {
            action = Action::Zoom;
        }
        action
    }

    fn overview_bar(&mut self, ui: &mut egui::Ui, frames: u64) -> bool {
        let (bar, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 25.0),
            Sense::click_and_drag(),
        );
        let paint = ui.painter_at(bar);
        paint.rect_filled(bar, 3.0, Color32::from_rgb(18, 23, 29));
        if let Some(overview) = self
            .overview
            .as_ref()
            .filter(|wave| wave.channels > 0 && wave.step > 0)
        {
            plot_wave(&paint, bar, overview, (0, frames));
        }
        let (start, end) = self.view.unwrap_or((0, frames));
        let a = plot_x(bar, (0, frames), start);
        let b = plot_x(bar, (0, frames), end);
        let region = Rect::from_min_max(Pos2::new(a, bar.top()), Pos2::new(b, bar.bottom()));
        paint.rect_filled(region, 2.0, WAVE.gamma_multiply(0.22));
        paint.rect_stroke(
            region,
            2.0,
            Stroke::new(1.0_f32, WAVE),
            egui::StrokeKind::Inside,
        );
        let mut changed = false;
        if response.drag_started()
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        {
            let mode = if (origin.x - a).abs() < 6.0 {
                1
            } else if (origin.x - b).abs() < 6.0 {
                2
            } else if (a..=b).contains(&origin.x) && self.view.is_some() {
                0
            } else {
                3
            };
            self.overview_anchor =
                Some((start, end, pointer_frame(bar, (0, frames), origin.x), mode));
        }
        if let Some((start, end, origin, mode)) = self.overview_anchor
            && let Some(pos) = response.interact_pointer_pos()
        {
            let frame = pointer_frame(bar, (0, frames), pos.x);
            let width = end - start;
            let minimum = frames.min(16);
            let next = match mode {
                1 => (frame.min(end.saturating_sub(minimum)), end),
                2 => (start, frame.max(start + minimum).min(frames)),
                3 if frame >= origin => (
                    origin.min(frames - minimum),
                    frame.max(origin.saturating_add(minimum)).min(frames),
                ),
                3 => (
                    frame.min(frames - minimum),
                    origin.max(frame.saturating_add(minimum)).min(frames),
                ),
                _ => {
                    let at = start
                        .saturating_add_signed(frame as i64 - origin as i64)
                        .min(frames - width);
                    (at, at + width)
                }
            };
            let next = (next != (0, frames)).then_some(next);
            changed = next != self.view;
            self.view = next;
        }
        if response.double_clicked() {
            changed = self.view.take().is_some();
        }
        if response.drag_stopped() {
            self.overview_anchor = None;
        }
        changed
    }

    fn notice(&self) -> Option<&str> {
        if self.pending {
            Some("Loading waveform…")
        } else {
            self.error
                .as_deref()
                .or_else(|| self.wave.as_ref().and_then(|wave| wave.notice.as_deref()))
        }
    }
}

fn tempo_grid(
    paint: &egui::Painter,
    rect: Rect,
    view: (u64, u64),
    rate: u32,
    bpm: f64,
    custom: bool,
) {
    if !bpm.is_finite() || !(1.0..=999.0).contains(&bpm) {
        return;
    }
    let step = f64::from(rate) * 60.0 / bpm / 4.0;
    let per_pixel = rect.width() * step as f32 / (view.1 - view.0) as f32;
    let multiplier: u32 = if per_pixel >= 9.0 {
        1
    } else if per_pixel >= 2.0 {
        4
    } else if per_pixel >= 0.5 {
        16
    } else {
        64
    };
    let spacing = step * f64::from(multiplier);
    let first = (view.0 as f64 / spacing).ceil() as u64;
    let last = (view.1 as f64 / spacing).floor() as u64;
    for index in (first..=last).take(1000) {
        let division = index * u64::from(multiplier);
        let frame = (index as f64 * spacing).round() as u64;
        let x = plot_x(rect, view, frame);
        let strong = division.is_multiple_of(64);
        let color = if custom {
            WAVE.gamma_multiply(if strong { 0.72 } else { 0.25 })
        } else {
            GRID.gamma_multiply(if strong {
                1.0
            } else if division.is_multiple_of(4) {
                0.68
            } else {
                0.42
            })
        };
        paint.vline(
            x,
            rect.y_range(),
            Stroke::new(if strong { 1.6_f32 } else { 1.0_f32 }, color),
        );
        if strong && division > 0 && per_pixel * 64.0 >= 40.0 {
            paint.text(
                Pos2::new(x + 3.0, rect.bottom() - 3.0),
                Align2::LEFT_BOTTOM,
                format!("{}", division / 16),
                FontId::monospace(10.0),
                color,
            );
        }
    }
}

fn plot_wave(paint: &egui::Painter, rect: Rect, wave: &Wave, view: (u64, u64)) {
    let tracks = wave.channels.min(8);
    let height = rect.height() / tracks as f32;
    let first = view.0.saturating_sub(wave.first) / wave.step;
    let end = view.1.saturating_sub(wave.first).div_ceil(wave.step);
    let end = end.min((wave.bins.len() / wave.channels) as u64);
    for channel in 0..tracks {
        let mid = rect.top() + height * (channel as f32 + 0.5);
        paint.line_segment(
            [Pos2::new(rect.left(), mid), Pos2::new(rect.right(), mid)],
            Stroke::new(1.0_f32, GRID),
        );
        let amplitude = height * 0.46;
        let y = |value: f32| mid - value.clamp(-1.0, 1.0) * amplitude;
        let mut prior = None;
        for bin in first..end {
            let frame = wave.first + bin * wave.step;
            let center = plot_x(rect, view, frame + wave.step / 2);
            let [low, high] = wave.bins[bin as usize * wave.channels + channel];
            if wave.step == 1 {
                let current = Pos2::new(center, y(low));
                if let Some(previous) = prior {
                    paint.line_segment([previous, current], Stroke::new(1.0_f32, WAVE));
                }
                prior = Some(current);
            } else {
                let top = y(high);
                paint.line_segment(
                    [
                        Pos2::new(center, top),
                        Pos2::new(center, y(low).max(top + 1.0)),
                    ],
                    Stroke::new(1.0_f32, WAVE),
                );
            }
        }
    }
}

fn line(paint: &egui::Painter, rect: Rect, view: (u64, u64), frame: u64, color: Color32) {
    if (view.0..=view.1).contains(&frame) {
        let x = plot_x(rect, view, frame);
        paint.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, color),
        );
    }
}

fn plot_x(rect: Rect, view: (u64, u64), frame: u64) -> f32 {
    let fraction = (frame.clamp(view.0, view.1) - view.0) as f64 / (view.1 - view.0) as f64;
    rect.left() + rect.width() * fraction as f32
}

fn pointer_frame(rect: Rect, view: (u64, u64), x: f32) -> u64 {
    let ratio = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
    view.0 + ((view.1 - view.0) as f64 * f64::from(ratio)).round() as u64
}

fn time(frame: u64, rate: u32, samples: bool) -> String {
    if samples {
        frame.to_string()
    } else {
        clock(frame as f64 / f64::from(rate))
    }
}

pub fn clock(seconds: f64) -> String {
    let tenths = (seconds * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_playback_start_uses_frame_zero_and_keeps_the_view() {
        let mut timeline = Timeline::new(Some(1600));
        timeline.view = Some((500, 1400));
        timeline.selection = Some((620, 950));
        timeline.cursor = 700;
        let path = Path::new("sample.wav");
        assert_eq!(timeline.request(path, false).start, 700);
        timeline.clear_start();
        let request = timeline.request(path, false);
        assert_eq!((request.start, request.end), (0, Some(1600)));
        assert_eq!(timeline.view, Some((500, 1400)));
        assert_eq!(timeline.selection, None);
    }

    #[test]
    fn pointer_and_playhead_share_source_frames_after_zoom() {
        let rect = Rect::from_min_size(Pos2::new(200.0, 40.0), Vec2::new(800.0, 120.0));
        let view = (3_600_000, 3_600_800);
        assert_eq!(pointer_frame(rect, view, 400.0), 3_600_200);
        assert_eq!(plot_x(rect, view, 3_600_200), 400.0);
        assert_eq!(pointer_frame(rect, view, 0.0), view.0);
        assert_eq!(pointer_frame(rect, view, 2_000.0), view.1);
    }
}
