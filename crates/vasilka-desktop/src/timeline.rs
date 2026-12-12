use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use std::path::Path;
use vasilka_engine::worker::Request;

use crate::{catalog::Wave, icons::Icon};

const WAVE: Color32 = Color32::from_rgb(154, 168, 186);
const GRID: Color32 = Color32::from_rgb(91, 103, 120);
const CUE_COLOR: [u8; 3] = [62, 165, 255];
const SELECTION_COLOR: [u8; 3] = [176, 142, 255];
const LOOP_COLOR: [u8; 3] = [255, 155, 49];
const PLAYHEAD_COLOR: [u8; 3] = [250, 90, 158];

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

    fn next(self) -> Self {
        match self {
            Self::Waveform => Self::Spectrum,
            Self::Spectrum => Self::Dual,
            Self::Dual => Self::Waveform,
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
                CUE_COLOR,
                SELECTION_COLOR,
                LOOP_COLOR,
                [125, 129, 135],
                PLAYHEAD_COLOR,
            ],
        }
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Range(u64),
    Cue(u32),
    Loop(u64, bool),
}

#[derive(Clone, Copy)]
enum Zoom {
    Fit,
    Selection,
    Start,
    End,
}

pub enum Action {
    None,
    EditTags,
    FlProjectInfo,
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
    pub catalog_sample: bool,
    pub has_fl_project: bool,
    pub pending: bool,
    pub error: Option<String>,
    pub cursor: u64,
    pub selection: Option<(u64, u64)>,
    pub batch_threshold: Option<f32>,
    pub view: Option<(u64, u64)>,
    manual_zoom: bool,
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

    pub fn for_preview(&self, wave: Wave, aligned: bool) -> Self {
        let mut preview = Self::new(Some(wave.frames));
        if aligned {
            preview.view = self.view;
            preview.selection = self.selection;
            preview.manual_zoom = self.manual_zoom;
        }
        preview.bpm = self.bpm;
        preview.set_wave(wave);
        preview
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

    pub fn resume_follow(&mut self) {
        self.manual_zoom = false;
    }

    fn zoom(&mut self, zoom: Zoom) -> bool {
        let frames = self.frames();
        if frames == 0 {
            return false;
        }
        let selection = self
            .selection
            .filter(|&(start, end)| start < end && end <= frames);
        let next = match zoom {
            Zoom::Fit => None,
            Zoom::Selection => match selection {
                Some((start, end)) => (start != 0 || end != frames).then_some((start, end)),
                None => return false,
            },
            Zoom::Start | Zoom::End => {
                let (start, end) = selection.unwrap_or((0, frames));
                let current = self.view.map_or(frames, |(left, right)| right - left);
                let width = ((end - start) / 4).max(32).min(current).clamp(1, frames);
                let edge = if matches!(zoom, Zoom::Start) {
                    start
                } else {
                    end
                };
                let left = edge.saturating_sub(width / 2).min(frames - width);
                (width < frames).then_some((left, left + width))
            }
        };
        let changed = next != self.view;
        self.view = next;
        self.manual_zoom = true;
        changed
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

    pub fn chromatic_request(&self, source: &Path, looping: bool, semitones: i8) -> Request {
        let mut request = self.request(source, looping);
        request.start = self
            .selection
            .filter(|&(first, end)| first < end && end <= self.frames())
            .map(|(first, _)| first)
            .or(request.repeat_from)
            .unwrap_or(0);
        request.semitones = semitones;
        request.smooth_start = true;
        request
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rate_hint: Option<u32>,
        playhead: Option<u64>,
        settings: &mut Settings,
        editor: &mut crate::editor::Editor,
        toolbar: crate::catalog::Toolbar,
    ) -> Action {
        let frames = self.frames();
        let [
            cue_color,
            selection_color,
            loop_color,
            edge_color,
            playhead_color,
        ] = settings
            .colors
            .map(|rgb| marker_color(rgb, ui.visuals().dark_mode));
        let dark = ui.visuals().dark_mode;
        let background = if dark {
            Color32::from_rgb(18, 24, 34)
        } else {
            Color32::from_rgb(245, 248, 252)
        };
        let wave_color = if dark {
            WAVE
        } else {
            Color32::from_rgb(79, 91, 113)
        };
        let separate_grid =
            toolbar.timeline && settings.custom_grid && ui.available_width() < 365.0;
        let separate_zoom = toolbar.timeline
            && ui.available_width()
                < if settings.custom_grid && !separate_grid {
                    455.0
                } else {
                    360.0
                };
        let controls = if toolbar.timeline || toolbar.waveform {
            2.0 * ui.spacing().item_spacing.y
                + ui.spacing().interact_size.y.max(24.0)
                + (usize::from(separate_zoom) + usize::from(separate_grid)) as f32
                    * (ui.spacing().interact_size.y.max(24.0) + ui.spacing().item_spacing.y)
        } else {
            ui.spacing().item_spacing.y
        };
        let canvas_height = (ui.available_height() - controls - 29.0).max(72.0);
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), canvas_height),
            Sense::click_and_drag(),
        );
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 5.0, background);
        let mut view = self.view.unwrap_or((0, frames));
        let mut action = Action::None;
        if settings.follow
            && !self.manual_zoom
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
            view = (start, start + width);
            self.view = Some(view);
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
            self.controls(ui, settings, toolbar, separate_zoom, separate_grid);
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
        let embedded = editor.pending_loop().or_else(|| {
            self.wave
                .as_ref()
                .and_then(|wave| wave.markers.forward_loop)
        });
        let grid = if settings.custom_grid {
            Some(f64::from(settings.custom_bpm))
        } else {
            self.bpm.filter(|_| settings.beat_grid)
        }
        .filter(|bpm| (1.0..=999.0).contains(bpm));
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
        let envelopes = self.edit_markers && editor.envelope_mode();
        let movable_markers = self.edit_markers && editor.can_edit_markers();
        if !envelopes {
            let handle = |pos: Pos2| {
                let edge = |(a, b): (u64, u64)| {
                    [a, b]
                        .into_iter()
                        .enumerate()
                        .filter(|&(_, frame)| (view.0..=view.1).contains(&frame))
                        .map(|(index, frame)| (index, (x(frame) - pos.x).abs()))
                        .filter(|&(_, distance)| distance <= 7.0)
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(index, _)| (if index == 0 { b } else { a }, index == 0))
                };
                if movable_markers
                    && pos.y <= top.top() + 24.0
                    && let Some((id, _)) = nearest(pos.x)
                {
                    return Some(Drag::Cue(id));
                }
                let loop_edge = if movable_markers {
                    embedded.and_then(edge)
                } else {
                    None
                };
                let selection_edge = self.selection.and_then(edge);
                match (loop_edge, selection_edge) {
                    (Some((fixed, start)), None) => Some(Drag::Loop(fixed, start)),
                    (Some((fixed, start)), Some(_)) if pos.y < top.center().y => {
                        Some(Drag::Loop(fixed, start))
                    }
                    (_, Some((fixed, _))) => Some(Drag::Range(fixed)),
                    _ => None,
                }
            };
            if self.drag.is_some() && response.dragged()
                || response.hover_pos().and_then(handle).is_some()
            {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if response.drag_started_by(egui::PointerButton::Primary)
                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            {
                self.drag =
                    Some(handle(origin).unwrap_or_else(|| Drag::Range(snap(origin.x, true))));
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
                        if let Some((a, b)) = self
                            .moved
                            .and_then(|frame| dragged_loop(fixed, start, frame, frames))
                        {
                            action = Action::SetLoop(a, b);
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
            if self.edit_markers
                && editor.tab() == crate::editor::Tab::Noise
                && let Some((start, end)) = self.selection
                && ui
                    .add_enabled(
                        end - start >= 32 && !editor.busy,
                        egui::Button::new("Use selection as noise profile"),
                    )
                    .clicked()
            {
                editor.use_noise_profile(start, end, rate);
                ui.close();
            }
            if self.catalog_sample && ui.button("Edit tags").clicked() {
                action = Action::EditTags;
                ui.close();
            }
            if self.has_fl_project && ui.button("Show FL project info").clicked() {
                action = Action::FlProjectInfo;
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
        if let Some(bpm) = grid {
            let color = match (settings.custom_grid, dark) {
                (true, true) => Color32::from_rgb(157, 145, 207),
                (true, false) => Color32::from_rgb(117, 100, 160),
                _ => GRID,
            };
            tempo_grid(&paint, top, view, rate, bpm, color);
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
        let painted_loop = match (self.drag, self.moved) {
            (Some(Drag::Loop(fixed, start)), Some(frame)) => {
                dragged_loop(fixed, start, frame, frames).or(embedded)
            }
            _ => embedded,
        };
        if let Some((start, end)) = self.selection {
            shade(start, end, selection_color.gamma_multiply(0.21));
        }
        if let Some((start, end)) = painted_loop {
            shade(start, end, loop_color.gamma_multiply(0.23));
        }
        let profile_color = if dark {
            Color32::from_rgb(72, 218, 223)
        } else {
            Color32::from_rgb(0, 115, 128)
        };
        let noise = self
            .edit_markers
            .then(|| editor.noise_profile(rate))
            .flatten();
        if let Some((start, end)) = noise {
            shade(start, end, profile_color.gamma_multiply(0.23));
        }
        let markers = (top.width() / 120.0).floor().max(2.0) as u64;
        let short_scale = (view.1 - view.0) < u64::from(rate) * 2;
        let ruler_color = ui.visuals().weak_text_color();
        for i in 0..=markers {
            let frame = view.0 + ((view.1 - view.0) as u128 * i as u128 / markers as u128) as u64;
            let position = x(frame);
            if grid.is_none() {
                paint.vline(
                    position,
                    top.y_range(),
                    Stroke::new(1.0_f32, ruler_color.gamma_multiply(0.32)),
                );
            }
            let (at, align) = if i == markers {
                (position - 4.0, Align2::RIGHT_TOP)
            } else {
                (position + 4.0, Align2::LEFT_TOP)
            };
            paint.text(
                Pos2::new(at, top.bottom() + 4.0),
                align,
                time(frame, rate, short_scale),
                FontId::monospace(11.0),
                ruler_color,
            );
        }
        if let Some(wave) = &self.wave
            && wave.channels > 0
            && (settings.wave_mode != WaveMode::Spectrum || self.spectrum.is_none())
        {
            plot_wave(
                &paint,
                top,
                wave,
                view,
                wave_color,
                painted_loop.map(|(start, end)| (start, end, loop_color)),
            );
        }
        if let Some((start, end)) = painted_loop {
            let overlap = editor.loop_overlap(start, end, rate);
            if overlap > 0 {
                for (first, last, rising) in
                    [(start, start + overlap, true), (end - overlap, end, false)]
                {
                    if first >= view.1 || last <= view.0 {
                        continue;
                    }
                    let points = (0..=24)
                        .map(|step| {
                            let phase = step as f32 / 24.0;
                            let frame = first as f64 + (last - first) as f64 * f64::from(phase);
                            let px = top.left()
                                + top.width()
                                    * ((frame - view.0 as f64) / (view.1 - view.0) as f64) as f32;
                            let mix = if rising { phase } else { 1.0 - phase };
                            Pos2::new(px, top.top() + 10.0 + (1.0 - mix) * (top.height() * 0.30))
                        })
                        .collect();
                    let overlay = paint.with_clip_rect(top);
                    overlay.add(egui::Shape::line(points, Stroke::new(2.0_f32, loop_color)));
                }
            }
        }
        if let Some((start, end)) = noise {
            for frame in [start, end] {
                boundary(&paint, top, view, frame, profile_color, 1.5, background);
            }
            if start < view.1 && end > view.0 {
                marker_label(
                    &paint,
                    top,
                    Pos2::new(x(start), top.top() + 43.0),
                    "Noise profile",
                    profile_color,
                    background,
                );
            }
        }
        if self.edit_markers || self.batch_threshold.is_some() {
            let stroke = if dark {
                Color32::from_rgb(255, 115, 111)
            } else {
                Color32::from_rgb(182, 38, 63)
            };
            let tracks = self
                .wave
                .as_ref()
                .map_or(1, |wave| wave.channels.clamp(1, 8));
            let editor_thresholds = editor.threshold_lines().filter(|_| self.edit_markers);
            for (index, (db, label)) in self
                .batch_threshold
                .map(|db| (db, "Batch trim"))
                .into_iter()
                .chain(editor_thresholds)
                .enumerate()
            {
                draw_threshold(&paint, top, tracks, db, stroke, 0.46);
                let y = top.bottom() - 6.0 - (index + 1) as f32 * 15.0;
                if y >= top.top() {
                    marker_label(
                        &paint,
                        top,
                        Pos2::new(top.right() - 4.0, y),
                        &format!("{label} {db:.1} dBFS"),
                        stroke,
                        background,
                    );
                }
            }
        }
        boundary(&paint, top, view, 0, edge_color, 1.0, background);
        boundary(&paint, top, view, frames, edge_color, 1.0, background);
        if let Some((start, end)) = self.selection {
            for frame in [start, end] {
                if (view.0..=view.1).contains(&frame) {
                    boundary(&paint, top, view, frame, selection_color, 2.0, background);
                    let left =
                        (x(frame) - 4.0).clamp(top.left(), (top.right() - 8.0).max(top.left()));
                    paint.rect_filled(
                        Rect::from_min_size(
                            Pos2::new(left, top.bottom() - 9.0),
                            Vec2::new(8.0, 9.0),
                        ),
                        1.0,
                        selection_color,
                    );
                }
            }
            if (x(end) - x(start)).abs() >= 66.0 {
                marker_label(
                    &paint,
                    top,
                    Pos2::new(x(start) + 6.0, top.bottom() - 17.0),
                    "Selection",
                    selection_color,
                    background,
                );
            }
        }
        if let Some((start, end)) = painted_loop {
            for (frame, text) in [(start, "Loop in"), (end, "Loop out")] {
                if (view.0..=view.1).contains(&frame) {
                    boundary(&paint, top, view, frame, loop_color, 2.5, background);
                    let label_x = if frame == start {
                        x(frame) + 3.0
                    } else {
                        x(frame) - 52.0
                    };
                    marker_label(
                        &paint,
                        top,
                        Pos2::new(label_x, top.top() + 25.0),
                        text,
                        loop_color,
                        background,
                    );
                }
            }
        }
        if let Some(wave) = &self.wave {
            for cue in wave.markers.cues.iter().filter(|_| settings.markers) {
                let frame = if matches!(self.drag,Some(Drag::Cue(id)) if id==cue.id) {
                    self.moved.unwrap_or(cue.frame)
                } else {
                    cue.frame
                };
                if (view.0..view.1).contains(&frame) {
                    let cue_x = x(frame);
                    for y in (0..top.height() as usize).step_by(9) {
                        let from = top.top() + y as f32;
                        let to = (from + 5.0).min(top.bottom());
                        paint.line_segment(
                            [Pos2::new(cue_x, from), Pos2::new(cue_x, to)],
                            (3.5, background),
                        );
                        paint.line_segment(
                            [Pos2::new(cue_x, from), Pos2::new(cue_x, to)],
                            (1.8, cue_color),
                        );
                    }
                    marker_label(
                        &paint,
                        top,
                        Pos2::new(cue_x + 3.0, top.top() + 2.0),
                        cue.label
                            .as_deref()
                            .filter(|label| !label.is_empty())
                            .unwrap_or("Cue"),
                        cue_color,
                        background,
                    );
                }
            }
        }
        if self.cursor != 0 && self.selection.is_none() {
            boundary(
                &paint,
                top,
                view,
                self.cursor,
                selection_color,
                1.5,
                background,
            );
        }
        if let Some(frame) = playhead.filter(|frame| (view.0..=view.1).contains(frame)) {
            let play_x = x(frame);
            boundary(&paint, top, view, frame, playhead_color, 2.3, background);
            paint.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(play_x - 5.0, top.top()),
                    Pos2::new(play_x + 5.0, top.top()),
                    Pos2::new(play_x, top.top() + 8.0),
                ],
                playhead_color,
                Stroke::new(1.0_f32, background),
            ));
            if settings.timestamp {
                marker_label(
                    &paint,
                    top,
                    Pos2::new(play_x + 4.0, top.top() + 44.0),
                    &time(frame, rate, short_scale),
                    playhead_color,
                    background,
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
        if self.controls(ui, settings, toolbar, separate_zoom, separate_grid) {
            action = Action::Zoom;
        }
        if self.overview_bar(ui, frames) {
            action = Action::Zoom;
        }
        action
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        toolbar: crate::catalog::Toolbar,
        separate_zoom: bool,
        separate_grid: bool,
    ) -> bool {
        if !toolbar.timeline && !toolbar.waveform {
            return false;
        }
        let compact = ui.available_width() < 395.0;
        let mut zoomed = false;
        ui.horizontal(|ui| {
            if toolbar.waveform {
                let mode = settings.wave_mode;
                let next = mode.next();
                if ui
                    .button(mode.label())
                    .on_hover_text(format!("Switch to {}", next.label()))
                    .clicked()
                {
                    settings.wave_mode = next;
                }
            }
            if toolbar.timeline {
                ui.weak("Snap");
                let label = match settings.snap {
                    Snap::Zero => "Zero",
                    Snap::Samples => "Samples",
                    Snap::Grid => "Grid",
                    Snap::Off => "Off",
                };
                egui::ComboBox::from_id_salt("timeline-snap")
                    .width(if compact { 70.0 } else { 100.0 })
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        for (mode, label) in [
                            (Snap::Zero, "Zero crossing"),
                            (Snap::Samples, "Samples"),
                            (Snap::Grid, "Grid"),
                            (Snap::Off, "Off"),
                        ] {
                            ui.selectable_value(&mut settings.snap, mode, label);
                        }
                    });
                ui.checkbox(
                    &mut settings.custom_grid,
                    if compact { "Grid" } else { "Custom grid" },
                )
                .on_hover_text("Custom grid");
                if settings.custom_grid && !separate_grid {
                    grid_controls(ui, settings);
                }
                if !separate_zoom {
                    zoomed = self.zoom_controls(ui);
                }
            }
        });
        if separate_grid && settings.custom_grid {
            ui.horizontal(|ui| grid_controls(ui, settings));
        }
        if separate_zoom {
            zoomed = self.zoom_controls(ui);
        }
        zoomed
    }

    fn zoom_controls(&mut self, ui: &mut egui::Ui) -> bool {
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 24.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let mut changed = false;
                for (icon, label, action) in [
                    (Icon::ZoomEnd, "Zoom to end", Zoom::End),
                    (Icon::ZoomStart, "Zoom to start", Zoom::Start),
                    (Icon::ZoomSelection, "Zoom to selection", Zoom::Selection),
                    (Icon::ZoomFit, "Auto fit", Zoom::Fit),
                ] {
                    let enabled = self.frames() > 0
                        && (!matches!(action, Zoom::Selection) || self.selection.is_some());
                    let button = ui
                        .add_enabled_ui(enabled, |ui| {
                            icon.interact(ui, label, false, Vec2::splat(24.0), Sense::click())
                        })
                        .inner
                        .on_hover_text(label)
                        .on_disabled_hover_text(label);
                    if button.clicked() {
                        changed |= self.zoom(action);
                    }
                }
                changed
            },
        )
        .inner
    }

    fn overview_bar(&mut self, ui: &mut egui::Ui, frames: u64) -> bool {
        let (bar, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 25.0),
            Sense::click_and_drag(),
        );
        let paint = ui.painter_at(bar);
        paint.rect_filled(bar, 3.0, ui.visuals().extreme_bg_color);
        if let Some(overview) = self
            .overview
            .as_ref()
            .filter(|wave| wave.channels > 0 && wave.step > 0)
        {
            let color = if ui.visuals().dark_mode {
                WAVE
            } else {
                Color32::from_rgb(79, 91, 113)
            };
            plot_wave(&paint, bar, overview, (0, frames), color, None);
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
        if response
            .hover_pos()
            .is_some_and(|p| (p.x - a).abs() < 6.0 || (p.x - b).abs() < 6.0)
            || self
                .overview_anchor
                .is_some_and(|(_, _, _, mode)| matches!(mode, 1 | 2))
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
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

fn grid_controls(ui: &mut egui::Ui, settings: &mut Settings) {
    if ui
        .add(
            egui::DragValue::new(&mut settings.custom_bpm)
                .range(1..=999)
                .suffix(" BPM")
                .speed(0.3),
        )
        .double_clicked()
    {
        settings.custom_bpm = 120;
    }
}

pub(crate) fn draw_threshold(
    paint: &egui::Painter,
    rect: Rect,
    tracks: usize,
    db: f32,
    color: Color32,
    scale: f32,
) {
    let height = rect.height() / tracks as f32;
    let delta = 10.0_f32.powf(db / 20.0) * height * scale;
    for channel in 0..tracks {
        let center = rect.top() + height * (channel as f32 + 0.5);
        for y in [center - delta, center + delta] {
            paint.hline(rect.x_range(), y, Stroke::new(1.0_f32, color));
        }
    }
}

fn tempo_grid(
    paint: &egui::Painter,
    rect: Rect,
    view: (u64, u64),
    rate: u32,
    bpm: f64,
    color: Color32,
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
        let color = color.gamma_multiply(if strong {
            0.86
        } else if division.is_multiple_of(4) {
            0.49
        } else {
            0.26
        });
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

fn plot_wave(
    paint: &egui::Painter,
    rect: Rect,
    wave: &Wave,
    view: (u64, u64),
    color: Color32,
    loop_span: Option<(u64, u64, Color32)>,
) {
    let tracks = wave.channels.min(8);
    let height = rect.height() / tracks as f32;
    let first = view.0.saturating_sub(wave.first) / wave.step;
    let end = view.1.saturating_sub(wave.first).div_ceil(wave.step);
    let end = end.min((wave.bins.len() / wave.channels) as u64);
    for channel in 0..tracks {
        let mid = rect.top() + height * (channel as f32 + 0.5);
        paint.line_segment(
            [Pos2::new(rect.left(), mid), Pos2::new(rect.right(), mid)],
            Stroke::new(1.0_f32, GRID.gamma_multiply(0.46)),
        );
        let amplitude = height * 0.46;
        let y = |value: f32| mid - value.clamp(-1.0, 1.0) * amplitude;
        let mut prior = None;
        for bin in first..end {
            let frame = wave.first + bin * wave.step;
            let color = loop_span
                .filter(|&(start, end, _)| (start..end).contains(&frame))
                .map_or(color, |(_, _, color)| color);
            let center = plot_x(rect, view, frame + wave.step / 2);
            let [low, high] = wave.bins[bin as usize * wave.channels + channel];
            if wave.step == 1 {
                let current = Pos2::new(center, y(low));
                if let Some(previous) = prior {
                    paint.line_segment([previous, current], Stroke::new(1.0_f32, color));
                }
                prior = Some(current);
            } else {
                let left = plot_x(rect, view, frame);
                let right = plot_x(rect, view, frame + wave.step).max(left + 0.8);
                let top = y(high);
                paint.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(left, top),
                        Pos2::new(right, y(low).max(top + 1.0)),
                    ),
                    0.0,
                    color,
                );
            }
        }
    }
}

fn dragged_loop(fixed: u64, start: bool, frame: u64, frames: u64) -> Option<(u64, u64)> {
    if start && fixed >= 4 {
        Some((frame.min(fixed - 4), fixed))
    } else if !start && fixed.saturating_add(4) <= frames {
        Some((fixed, frame.clamp(fixed + 4, frames)))
    } else {
        None
    }
}

fn marker_color(rgb: [u8; 3], dark: bool) -> Color32 {
    let rgb = match (rgb, dark) {
        ([103, 163, 238], _) => CUE_COLOR,
        ([83, 192, 178] | [28, 206, 160], _) => SELECTION_COLOR,
        ([142, 139, 232], _) => LOOP_COLOR,
        ([245, 247, 247], _) => PLAYHEAD_COLOR,
        _ => rgb,
    };
    let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    // Keep saved colors but adapt their brightness to the waveform surface.
    let brightness = 0.213 * rgb[0] as f32 + 0.715 * rgb[1] as f32 + 0.072 * rgb[2] as f32;
    if dark && brightness < 116.0 {
        color.lerp_to_gamma(Color32::WHITE, (116.0 - brightness) / (255.0 - brightness))
    } else if !dark && brightness > 112.0 {
        Color32::BLACK.lerp_to_gamma(color, 112.0 / brightness)
    } else {
        color
    }
}

fn marker_label(
    paint: &egui::Painter,
    rect: Rect,
    pos: Pos2,
    label: &str,
    color: Color32,
    background: Color32,
) {
    let galley = paint.layout(
        label.to_owned(),
        FontId::proportional(11.0),
        color,
        rect.width().max(12.0) - 10.0,
    );
    let at = Pos2::new(
        pos.x.clamp(
            rect.left() + 3.0,
            (rect.right() - galley.size().x - 3.0).max(rect.left() + 3.0),
        ),
        pos.y,
    );
    paint.rect_filled(
        Rect::from_min_size(at, galley.size()).expand2(Vec2::new(3.0, 1.0)),
        2.0,
        background,
    );
    paint.galley(at, galley, color);
}

fn boundary(
    paint: &egui::Painter,
    rect: Rect,
    view: (u64, u64),
    frame: u64,
    color: Color32,
    width: f32,
    background: Color32,
) {
    if (view.0..=view.1).contains(&frame) {
        let x = plot_x(rect, view, frame);
        paint.vline(x, rect.y_range(), (width + 2.0, background));
        paint.vline(x, rect.y_range(), (width, color));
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

fn time(frame: u64, rate: u32, short_scale: bool) -> String {
    let seconds = frame as f64 / f64::from(rate);
    if short_scale {
        format!("{}:{:06.3}", frame / u64::from(rate) / 60, seconds % 60.0)
    } else {
        clock(seconds)
    }
}

pub fn clock(seconds: f64) -> String {
    let tenths = (seconds * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

#[cfg(test)]
mod tests {

    #[test]
    fn chromatic_note_restarts_the_selected_range_at_its_lower_edge() {
        let mut timeline = Timeline::new(Some(800));
        timeline.cursor = 280;
        timeline.selection = Some((120, 400));
        let path = Path::new("sample.wav");
        let pitch = timeline.chromatic_request(path, true, 12);
        assert_eq!(
            (pitch.start, pitch.end, pitch.repeat_from),
            (120, Some(400), Some(120))
        );
        assert_eq!(pitch.semitones, 12);

        timeline.selection = None;
        let unpitched = timeline.chromatic_request(path, false, 0);
        assert_eq!(
            (unpitched.start, unpitched.end, unpitched.repeat_from),
            (0, Some(800), None)
        );
        assert!(unpitched.smooth_start);
    }

    use super::*;

    #[test]
    fn waveform_draws_one_active_grid() {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        let temp = tempfile::tempdir().unwrap();
        let mut editor = crate::editor::Editor::spawn(temp.path().join("catalog.sqlite"), &ctx);
        let mut timeline = Timeline::new(Some(32000));
        timeline.bpm = Some(106.0);
        let mut settings = Settings::default();
        let ruler = ctx.style().visuals.weak_text_color().gamma_multiply(0.32);
        let beat = GRID.gamma_multiply(0.26);
        let custom = Color32::from_rgb(157, 145, 207).gamma_multiply(0.26);
        for (custom_grid, beat_grid, expected) in [
            (false, true, [false, true, false]),
            (true, true, [false, false, true]),
            (false, false, [true, false, false]),
        ] {
            settings.custom_grid = custom_grid;
            settings.beat_grid = beat_grid;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 340.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        timeline.show(
                            ui,
                            Some(16000),
                            None,
                            &mut settings,
                            &mut editor,
                            Default::default(),
                        );
                    });
                },
            );
            let visible = [ruler, beat, custom].map(|color| {
                output.shapes.iter().any(|shape| {
                    matches!(&shape.shape,
                        egui::Shape::LineSegment { points: [a, b], stroke }
                        if a.x == b.x && (a.y - b.y).abs() > 20.0 && stroke.color == color
                    )
                })
            });
            assert_eq!(visible, expected);
        }
    }

    #[test]
    fn zoom_controls_fit_and_focus_source_ranges_without_editing_them() {
        let mut timeline = Timeline::new(Some(8000));
        assert!(!timeline.zoom(Zoom::Selection));
        assert!(timeline.zoom(Zoom::Start));
        assert_eq!(timeline.view, Some((0, 2000)));
        assert!(timeline.zoom(Zoom::End));
        assert_eq!(timeline.view, Some((6000, 8000)));

        timeline.selection = Some((2600, 4200));
        timeline.cursor = 3000;
        assert!(timeline.zoom(Zoom::Selection));
        assert_eq!(timeline.view, timeline.selection);
        assert!(timeline.zoom(Zoom::Start));
        assert_eq!(timeline.view, Some((2400, 2800)));
        assert!(timeline.zoom(Zoom::End));
        assert_eq!(timeline.view, Some((4000, 4400)));
        assert!(timeline.zoom(Zoom::Fit));
        assert_eq!(timeline.view, None);
        assert_eq!(timeline.selection, Some((2600, 4200)));
        assert_eq!(timeline.cursor, 3000);
        assert!(timeline.manual_zoom);
        timeline.resume_follow();
        assert!(!timeline.manual_zoom);
    }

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
