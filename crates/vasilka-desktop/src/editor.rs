use std::{
    collections::VecDeque,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use vasilka_catalog::{Catalog, Result, save_wav};
use vasilka_media::{
    Band, Clip, Cue, Effect, Encoding, EnvelopePoint, Envelopes, Filter, envelope_segment,
    response_db, shared_crossing,
};

use crate::{catalog::Wave, icons::Icon};
use vasilka_engine::worker::LiveEnvelopes;

mod recovery;
pub use recovery::Choice as DraftChoice;
use recovery::{Checkpoint, CheckpointKey, Journal, Position};

#[derive(Clone, Debug)]
enum Edit {
    Cut,
    Copy,
    Paste,
    Delete,
    Crop,
    Reverse,
    Effect(Effect),
    Channels(usize),
    Loop,
    ClearLoop,
    Crossfade(f32),
    AddCue(u64, String),
    ChangeCue(u32, Option<(u64, String)>),
}

impl Edit {
    fn name(&self) -> &'static str {
        match self {
            Self::Cut => "Cut",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::Delete => "Delete",
            Self::Crop => "Trim selection",
            Self::Reverse => "Reverse",
            Self::Channels(_) => "Convert channels",
            Self::Effect(effect) => effect_name(effect),
            Self::Loop => "Set loop",
            Self::ClearLoop => "Clear loop",
            Self::Crossfade(_) => "Loop crossfade",
            Self::AddCue(..) | Self::ChangeCue(..) => "Cue",
        }
    }

    fn needs_selection(&self) -> bool {
        matches!(
            self,
            Self::Cut | Self::Copy | Self::Delete | Self::Crop | Self::Effect(Effect::Silence)
        )
    }
}

fn effect_name(effect: &Effect) -> &'static str {
    match effect {
        Effect::Gain(_) => "Gain",
        Effect::Envelopes(_) => "Envelopes",
        Effect::Normalize(_) => "Normalize",
        Effect::FadeIn => "Fade in",
        Effect::FadeOut => "Fade out",
        Effect::Polarity => "Reverse polarity",
        Effect::Silence => "Clear to silence",
        Effect::Swap => "Swap channels",
        Effect::Dc => "Remove DC",
        Effect::Gate(_) => "Gate",
        Effect::TrimSilence(_) => "Trim silence",
        Effect::Eq(..) => "Filters & EQ",
        Effect::Noise { .. } => "Noise reduction",
        Effect::Dynamics { .. } => "Compressor / limiter",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct MacroStep {
    kind: usize,
    enabled: bool,
    value: f32,
    frequency: f32,
    q: f32,
    ratio: f32,
    release_ms: f32,
    squash: f32,
    limiter: bool,
    auto: bool,
    fade_ms: f32,
    free_mix: bool,
}

impl Default for MacroStep {
    fn default() -> Self {
        Self {
            kind: 0,
            enabled: true,
            value: -1.0,
            frequency: 1000.0,
            q: 0.707,
            ratio: 4.0,
            release_ms: 65.0,
            squash: 0.0,
            limiter: true,
            auto: true,
            fade_ms: 0.0,
            free_mix: false,
        }
    }
}

impl MacroStep {
    fn effect(&self, oversampling: u32) -> Effect {
        let v = self.value;
        match self.kind {
            0 => Effect::Normalize(v),
            1 => Effect::Gain(v),
            2..=4 => Effect::Eq(
                vec![Band {
                    kind: [Filter::HighPass, Filter::LowPass, Filter::Bell][self.kind - 2],
                    enabled: true,
                    hz: if self.kind == 4 { self.frequency } else { v },
                    db: if self.kind == 4 { v } else { 0.0 },
                    q: self.q,
                }],
                oversampling,
            ),
            5 => Effect::Gate(v),
            6 => Effect::TrimSilence(v),
            7 => Effect::FadeIn,
            8 => Effect::FadeOut,
            9 => Effect::Dynamics {
                threshold: v,
                ratio: self.ratio,
                release_ms: self.release_ms,
                squash: self.squash,
                limiter: self.limiter,
                auto: self.auto,
            },
            _ => Effect::Polarity,
        }
    }
}

#[derive(Clone)]
struct LoopCrossfade {
    ms: f32,
    clip: Arc<Clip>,
    file: Arc<tempfile::NamedTempFile>,
    repeat_from: u64,
}

#[derive(Clone)]
struct Snapshot {
    clip: Arc<Clip>,
    file: Option<Arc<tempfile::NamedTempFile>>,
    crossfade: Option<LoopCrossfade>,
    edits: Arc<Vec<Value>>,
}

impl Snapshot {
    fn new(clip: Clip) -> Self {
        Self {
            clip: Arc::new(clip),
            file: None,
            crossfade: None,
            edits: Arc::default(),
        }
    }

    fn working_path<'a>(&'a self, original: &'a Path) -> &'a Path {
        self.crossfade.as_ref().map_or_else(
            || self.file.as_ref().map_or(original, |file| file.path()),
            |crossfade| crossfade.file.path(),
        )
    }

    fn audible(&self) -> &Arc<Clip> {
        self.crossfade
            .as_ref()
            .map_or(&self.clip, |crossfade| &crossfade.clip)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Tools,
    Crop,
    Loop,
    Eq,
    Noise,
    Dynamics,
    Macro,
    Envelopes,
}

impl Tab {
    pub const ALL: [Self; 8] = [
        Self::Tools,
        Self::Crop,
        Self::Loop,
        Self::Eq,
        Self::Noise,
        Self::Dynamics,
        Self::Macro,
        Self::Envelopes,
    ];

    pub fn control(self) -> (Icon, &'static str) {
        match self {
            Self::Tools => (Icon::Edit, "Edit operations"),
            Self::Crop => (Icon::Crop, "Crop & level"),
            Self::Loop => (Icon::Fade, "Loop & fades"),
            Self::Eq => (Icon::Equalizer, "Filters & EQ"),
            Self::Noise => (Icon::Noise, "Noise reduction"),
            Self::Dynamics => (Icon::Dynamics, "Compressor / limiter"),
            Self::Macro => (Icon::Macro, "Macro"),
            Self::Envelopes => (Icon::Envelopes, "Envelopes"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Output {
    encoding: Encoding,
    rate: u32,
    channels: usize,
    midi: Option<u32>,
    bpm: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct RenderRecipe {
    crop: Option<Option<(u64, u64)>>,
    snap_zero: bool,
    gain: f32,
    normalize: Option<f32>,
    dc: bool,
    envelopes: Envelopes,
    filters: Vec<Band>,
    oversampling: u32,
    noise: Option<NoiseProfile>,
    fades: Option<(f32, f32)>,
    crossfade: Option<f32>,
    #[serde(default)]
    applied_crossfade: Option<f32>,
    #[serde(default)]
    dynamics: Option<MacroStep>,
    #[serde(default)]
    macro_steps: Vec<MacroStep>,
    #[serde(default)]
    free: Vec<EnvelopePoint>,
    #[serde(default)]
    mix: MixTargets,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct MixTargets {
    eq: bool,
    dynamics: bool,
}

fn mix_curve(enabled: bool, curve: &[EnvelopePoint]) -> &[EnvelopePoint] {
    if enabled { curve } else { &[] }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct NoiseProfile {
    start: f64,
    width: f64,
    reduction: f32,
    sensitivity: f32,
}

#[derive(Clone, Copy, Debug, Default)]
enum Commit {
    #[default]
    None,
    LoopBounds,
    ApplyCrossfade,
    ClearLoop,
    Recipe,
}

impl Edit {
    fn commit(&self) -> Commit {
        match self {
            Self::Loop => Commit::LoopBounds,
            Self::Crossfade(_) => Commit::ApplyCrossfade,
            Self::ClearLoop => Commit::ClearLoop,
            _ => Commit::None,
        }
    }
}

enum Work {
    Load(PathBuf, Option<(u64, u64)>),
    Edit(Snapshot, Option<Arc<Clip>>, Option<(u64, u64)>, Edit, bool),
    View(Arc<Clip>, Option<(u64, u64)>, Option<PathBuf>),
    Preview(Arc<Clip>, Box<RenderRecipe>, Output),
    Save {
        snapshot: Snapshot,
        source: PathBuf,
        target: PathBuf,
        range: Option<(u64, u64)>,
        output: Output,
        recipe: Box<RenderRecipe>,
        rendered: Option<Arc<Clip>>,
        version: bool,
        drag: bool,
    },
    Spectrum(Arc<Clip>, Option<PathBuf>),
    Checkpoint(Box<Checkpoint>),
    ClearCheckpoint,
    ListDrafts,
    RestoreDraft(String),
    DiscardDraft(String),
    Flush(Sender<()>),
}

#[derive(Clone, Copy)]
enum WorkKind {
    Editor,
    View,
    Recovery,
}

enum Done {
    Loaded(Snapshot, Wave, bool),
    Edited(
        Option<Snapshot>,
        Option<Box<Wave>>,
        Option<Arc<Clip>>,
        bool,
        Commit,
    ),
    Viewed(Wave, Option<PathBuf>),
    Rendered(Box<Rendered>),
    Saved(PathBuf, bool, bool),
    Spectrum(egui::ColorImage, Option<PathBuf>),
    DraftChoices(Vec<DraftChoice>),
    Restored {
        draft: Snapshot,
        wave: Wave,
        source: PathBuf,
        recipe: Box<RenderRecipe>,
        output: Output,
        position: Position,
        changed_source: bool,
    },
    Checkpointed,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorSettings {
    folder: Option<PathBuf>,
    macros: Vec<MacroStep>,
    oversampling: u32,
    smooth: Option<bool>,
}

pub enum Update {
    Loaded(Wave, bool),
    Wave(Wave, bool),
    View(Wave, bool),
    Spectrum(egui::ColorImage, bool),
    Played,
    Saved(PathBuf, bool),
    DragReady(PathBuf, bool),
    DraftsAvailable(usize),
    Recovered(PathBuf, Wave, Option<(u64, u64)>, u64, bool),
    Error(String),
}

struct Rendered {
    recipe: RenderRecipe,
    output: Output,
    clip: Arc<Clip>,
    wave: Wave,
    file: Arc<tempfile::NamedTempFile>,
}

#[derive(Default)]
pub struct Actions {
    pub stop: bool,
    pub play_preview: bool,
    pub stop_playback: bool,
    pub drag: Option<PathBuf>,
    pub selection: Option<(u64, u64)>,
}

struct SeamDrag {
    origin: egui::Pos2,
    bounds: (u64, u64),
    frames_per_point: f32,
}

pub struct Editor {
    tx: Sender<(u64, Work)>,
    rx: Receiver<(u64, Result<Done>, WorkKind)>,
    pub source: Option<PathBuf>,
    draft: Option<Snapshot>,
    saved: Option<Arc<Clip>>,
    saved_recipe: RenderRecipe,
    saved_output: Option<Output>,
    preview_active: bool,
    rendered: Option<Box<Rendered>>,
    clipboard: Option<Arc<Clip>>,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    retired: VecDeque<Arc<tempfile::NamedTempFile>>,
    sequence: u64,
    pub busy: bool,
    viewing: bool,
    asking: bool,
    smooth: bool,
    drag_file: Option<PathBuf>,
    drag_recipe: RenderRecipe,
    drag_continuation: bool,
    drag_output: Option<Output>,
    drag_range: Option<(u64, u64)>,
    envelopes: Envelopes,
    live_envelopes: Arc<LiveEnvelopes>,
    envelope_kind: usize,
    envelope_point: Option<usize>,
    envelope_bend: Option<usize>,
    cue_dialog: Option<(u32, u64, String)>,
    envelope_slide: bool,
    ghost_envelopes: bool,
    free: Vec<EnvelopePoint>,
    mix: MixTargets,
    seam: bool,
    seam_ms: f32,
    seam_drag: Option<SeamDrag>,
    pending_loop: Option<(u64, u64)>,
    tap_tempo: Vec<std::time::Instant>,
    tap_value: Option<f64>,
    tab: Tab,
    version_folder: Option<PathBuf>,
    default_versions: PathBuf,
    encoding: Encoding,
    output_rate: u32,
    output_channels: usize,
    midi: i32,
    bpm: f64,
    crop: bool,
    crop_bounds: Option<(u64, u64)>,
    snap_zero: bool,
    target_db: f32,
    gain: f32,
    normalize: bool,
    dc: bool,
    threshold: f32,
    fade_ms: f32,
    fade_out_ms: f32,
    crossfade_ms: f32,
    stage_fades: bool,
    stage_crossfade: bool,
    bands: Vec<Band>,
    band: usize,
    band_drag: Option<usize>,
    oversampling: u32,
    profile_start: f64,
    profile_width: f64,
    stage_dynamics: bool,
    stage_macro: bool,
    reduction: f32,
    stage_noise: bool,
    sensitivity: f32,
    compressor_threshold: f32,
    ratio: f32,
    release: f32,
    squash: f32,
    limiter: bool,
    auto_level: bool,
    macro_steps: Vec<MacroStep>,
    macro_kind: usize,
    cue_name: String,
    pub recovery_choices: Vec<DraftChoice>,
    recovery_key: Option<CheckpointKey>,
    recovery_updated: Option<Instant>,
    recovered_original_changed: bool,
}

fn default_bands() -> Vec<Band> {
    [
        (Filter::HighPass, 40.0),
        (Filter::Bell, 180.0),
        (Filter::Bell, 1000.0),
        (Filter::Bell, 5500.0),
        (Filter::LowPass, 14000.0),
    ]
    .into_iter()
    .map(|(kind, hz)| Band {
        kind,
        hz,
        enabled: false,
        db: 0.0,
        q: 0.707,
    })
    .collect()
}

fn default_compressor() -> MacroStep {
    MacroStep {
        kind: 9,
        value: -12.0,
        ..MacroStep::default()
    }
}

impl Editor {
    pub fn spawn(db: PathBuf, ctx: &egui::Context) -> Self {
        let (tx, work) = mpsc::channel();
        let (out, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let recovery = db.clone();
        thread::spawn(move || {
            let catalog = Catalog::new(db);
            let mut journal = Journal::new(catalog.path());
            while let Ok((sequence, command)) = work.recv() {
                let kind = match command {
                    Work::View(..) => WorkKind::View,
                    Work::Checkpoint(..)
                    | Work::ClearCheckpoint
                    | Work::ListDrafts
                    | Work::DiscardDraft(..)
                    | Work::Flush(..) => WorkKind::Recovery,
                    _ => WorkKind::Editor,
                };
                let result = execute(&catalog, &mut journal, sequence, command);
                if matches!(result, Ok(Done::Checkpointed)) {
                    continue;
                }
                if out.send((sequence, result, kind)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            tx,
            rx,
            source: None,
            draft: None,
            saved: None,
            saved_recipe: RenderRecipe::default(),
            saved_output: None,
            preview_active: false,
            rendered: None,
            clipboard: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            retired: VecDeque::new(),
            sequence: 0,
            busy: false,
            viewing: false,
            asking: false,
            smooth: true,
            drag_file: None,
            drag_recipe: RenderRecipe::default(),
            drag_continuation: false,
            drag_output: None,
            drag_range: None,
            envelopes: Default::default(),
            live_envelopes: Arc::default(),
            envelope_kind: 0,
            envelope_point: None,
            envelope_bend: None,
            cue_dialog: None,
            envelope_slide: false,
            ghost_envelopes: false,
            free: Vec::new(),
            mix: MixTargets::default(),
            seam: true,
            seam_ms: 10.0,
            seam_drag: None,
            pending_loop: None,
            tap_tempo: Vec::new(),
            tap_value: None,
            tab: Tab::Tools,
            version_folder: None,
            default_versions: recovery.with_file_name("versions"),
            encoding: Encoding::Pcm24,
            output_rate: 0,
            output_channels: 0,
            midi: -1,
            bpm: 0.0,
            crop: false,
            crop_bounds: None,
            snap_zero: false,
            target_db: -1.0,
            gain: 0.0,
            normalize: false,
            dc: false,
            threshold: -60.0,
            fade_ms: 5.0,
            fade_out_ms: 5.0,
            crossfade_ms: 5.0,
            stage_fades: false,
            stage_crossfade: false,
            bands: default_bands(),
            band: 2,
            band_drag: None,
            oversampling: 4,
            profile_start: 0.0,
            profile_width: 0.15,
            stage_dynamics: false,
            stage_macro: false,
            reduction: 12.0,
            stage_noise: false,
            sensitivity: 1.0,
            compressor_threshold: -12.0,
            ratio: 4.0,
            release: 65.0,
            squash: 0.0,
            limiter: true,
            auto_level: true,
            macro_steps: Vec::new(),
            macro_kind: 0,
            cue_name: String::new(),
            recovery_choices: Vec::new(),
            recovery_key: None,
            recovery_updated: None,
            recovered_original_changed: false,
        }
    }

    fn submit(&mut self, work: Work) {
        self.busy = self.tx.send((self.sequence, work)).is_ok();
    }

    pub fn load(&mut self, path: PathBuf) {
        self.load_for_edit(path, None);
    }

    pub fn load_for_edit(&mut self, path: PathBuf, selection: Option<(u64, u64)>) {
        self.reset();
        self.source = Some(path.clone());
        self.submit(Work::Load(path, selection));
    }

    pub fn refresh_recovery(&self) {
        let _ = self.tx.send((self.sequence, Work::ListDrafts));
    }

    pub fn recover_draft(&mut self, id: String) {
        if !self.busy && !self.dirty() {
            self.reset();
            self.submit(Work::RestoreDraft(id));
        }
    }

    pub fn discard_draft(&self, id: String) {
        let _ = self.tx.send((self.sequence, Work::DiscardDraft(id)));
    }

    pub fn checkpoint(&mut self, selection: Option<(u64, u64)>, cursor: u64, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        if !self.dirty() {
            self.clear_recovery();
            return;
        }
        let (Some(draft), Some(source)) = (&self.draft, &self.source) else {
            return;
        };
        let frames = draft.clip.frames() as u64;
        let key = CheckpointKey {
            pcm: Arc::downgrade(&draft.clip),
            recipe: self.recipe(),
            output: self.output(),
            position: Position {
                selection: selection.filter(|&(start, end)| start < end && end <= frames),
                cursor: cursor.min(frames),
            },
        };
        if self.recovery_key.as_ref() == Some(&key) {
            return;
        }
        let now = Instant::now();
        if let Some(at) = self.recovery_updated
            && !ctx.input(|input| input.viewport().close_requested())
        {
            let wait = (at + Duration::from_millis(350)).saturating_duration_since(now);
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
                return;
            }
        }
        let checkpoint = Checkpoint {
            source: source.clone(),
            file: draft.file.clone(),
            edits: draft.edits.clone(),
            recipe: key.recipe.clone(),
            output: key.output,
            position: key.position,
        };
        if self
            .tx
            .send((self.sequence, Work::Checkpoint(Box::new(checkpoint))))
            .is_ok()
        {
            self.recovery_key = Some(key);
            self.recovery_updated = Some(now);
        }
    }

    fn clear_recovery(&mut self) {
        if self.recovery_key.take().is_some() {
            let _ = self.tx.send((self.sequence, Work::ClearCheckpoint));
        }
        self.recovery_updated = None;
    }

    pub fn flush_recovery(&self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send((self.sequence, Work::Flush(tx))).is_ok() {
            let _ = rx.recv_timeout(Duration::from_millis(750));
        }
    }

    pub fn reset(&mut self) {
        self.clear_recovery();
        self.sequence += 1;
        self.busy = false;
        self.viewing = false;
        self.source = None;
        self.release();
        for snapshot in std::mem::take(&mut self.undo) {
            self.retire(snapshot);
        }
        for snapshot in std::mem::take(&mut self.redo) {
            self.retire(snapshot);
        }
        if let Some(snapshot) = self.draft.take() {
            self.retire(snapshot);
        }
        self.saved = None;
        self.saved_output = None;
        self.saved_recipe = RenderRecipe::default();
        self.invalidate_render();
        self.drag_continuation = false;
        self.clear_staged(Commit::Recipe);
        self.output_rate = 0;
        self.output_channels = 0;
        self.drag_file = None;
        self.envelope_point = None;
        self.envelope_bend = None;
        self.cue_dialog = None;
        self.seam = true;
        self.seam_ms = 10.0;
        self.seam_drag = None;
        self.pending_loop = None;
        self.tap_tempo.clear();
        self.tap_value = None;
        self.midi = -1;
        self.bpm = 0.0;
        self.recovered_original_changed = false;
    }

    fn retire(&mut self, snapshot: Snapshot) {
        self.retired
            .extend(snapshot.crossfade.map(|fade| fade.file).or(snapshot.file));
        self.prune_temporary_files();
    }

    fn invalidate_render(&mut self) {
        if let Some(rendered) = self.rendered.take() {
            self.retired.push_back(rendered.file);
            self.prune_temporary_files();
        }
        self.drag_file = None;
    }

    fn prune_temporary_files(&mut self) {
        while self.retired.len() > 8 {
            self.retired.pop_front();
        }
    }

    pub fn dirty(&self) -> bool {
        self.draft.as_ref().is_some_and(|draft| {
            self.saved
                .as_ref()
                .is_none_or(|saved| !Arc::ptr_eq(saved, &draft.clip))
                || self.saved_output != Some(self.output())
                || self.saved_recipe != self.recipe()
        })
    }

    pub fn active(&self) -> bool {
        self.draft.is_some()
    }

    pub fn live_envelopes(&self) -> Option<Arc<LiveEnvelopes>> {
        (self.active() && !self.preview_active).then(|| self.live_envelopes.clone())
    }

    pub fn set_snap_zero(&mut self, active: bool) {
        self.snap_zero = active;
    }

    fn recipe(&self) -> RenderRecipe {
        let filters: Vec<_> = self
            .bands
            .iter()
            .copied()
            .filter(|band| band.enabled)
            .collect();
        RenderRecipe {
            crop: self.crop.then_some(self.crop_bounds).flatten().map(Some),
            snap_zero: self.crop && self.crop_bounds.is_some() && self.snap_zero,
            gain: self.gain,
            normalize: self.normalize.then_some(self.target_db),
            dc: self.dc,
            envelopes: self.envelopes.clone(),
            oversampling: if filters.is_empty() {
                0
            } else {
                self.oversampling
            },
            filters,
            noise: self.stage_noise.then_some(NoiseProfile {
                start: self.profile_start,
                width: self.profile_width,
                reduction: self.reduction,
                sensitivity: self.sensitivity,
            }),
            fades: self.stage_fades.then_some((self.fade_ms, self.fade_out_ms)),
            crossfade: self.stage_crossfade.then_some(self.crossfade_ms),
            applied_crossfade: self
                .draft
                .as_ref()
                .and_then(|draft| draft.crossfade.as_ref())
                .map(|fade| fade.ms),
            dynamics: self.stage_dynamics.then(|| self.compressor()),
            macro_steps: if self.stage_macro && self.macro_steps.iter().any(|step| step.enabled) {
                self.macro_steps.clone()
            } else {
                Vec::new()
            },
            free: self.free.clone(),
            mix: self.mix.clone(),
        }
    }

    fn clear_staged(&mut self, commit: Commit) {
        if matches!(
            commit,
            Commit::ClearLoop | Commit::ApplyCrossfade | Commit::Recipe
        ) {
            self.stage_crossfade = false;
        }
        if matches!(commit, Commit::ClearLoop | Commit::Recipe) {
            self.crossfade_ms = 0.0;
        }
        if matches!(commit, Commit::Recipe) {
            self.crop = false;
            self.crop_bounds = None;
            self.normalize = false;
            self.target_db = -1.0;
            self.gain = 0.0;
            self.dc = false;
            self.envelopes = Default::default();
            self.live_envelopes.set(&self.envelopes);
            self.free.clear();
            self.mix = MixTargets::default();
            self.bands = default_bands();
            self.band = 2;
            self.band_drag = None;
            self.stage_noise = false;
            self.profile_start = 0.0;
            self.profile_width = 0.0;
            self.reduction = 12.0;
            self.sensitivity = 1.0;
            self.stage_dynamics = false;
            self.restore_compressor(&default_compressor());
            self.stage_macro = false;
            self.stage_fades = false;
            self.fade_ms = 0.0;
            self.fade_out_ms = 0.0;
            self.threshold = -60.0;
            self.output_rate = 0;
            self.output_channels = 0;
        }
    }

    fn compressor(&self) -> MacroStep {
        MacroStep {
            value: self.compressor_threshold,
            ratio: self.ratio,
            release_ms: self.release,
            squash: self.squash,
            limiter: self.limiter,
            auto: self.auto_level,
            kind: 9,
            ..MacroStep::default()
        }
    }

    fn restore_compressor(&mut self, settings: &MacroStep) {
        self.compressor_threshold = settings.value;
        self.ratio = settings.ratio;
        self.release = settings.release_ms;
        self.squash = settings.squash;
        self.limiter = settings.limiter;
        self.auto_level = settings.auto;
    }

    fn restore_recipe(&mut self, recipe: RenderRecipe, output: Output) {
        self.clear_staged(Commit::Recipe);
        self.crop = recipe.crop.is_some();
        self.crop_bounds = recipe.crop.flatten();
        self.snap_zero = recipe.snap_zero;
        self.normalize = recipe.normalize.is_some();
        self.target_db = recipe.normalize.unwrap_or(-1.0);
        self.gain = recipe.gain;
        self.dc = recipe.dc;
        self.envelopes = recipe.envelopes;
        self.free = recipe.free;
        self.mix = recipe.mix;
        if let Some(settings) = recipe.dynamics {
            self.stage_dynamics = true;
            self.restore_compressor(&settings);
        }
        if !recipe.macro_steps.is_empty() {
            self.stage_macro = true;
            self.macro_steps = recipe.macro_steps;
        }
        self.live_envelopes.set(&self.envelopes);
        if [1, 2, 4, 8].contains(&recipe.oversampling) {
            self.oversampling = recipe.oversampling;
        }
        for filter in recipe.filters {
            if let Some(band) = self
                .bands
                .iter_mut()
                .find(|band| !band.enabled && band.kind == filter.kind)
            {
                *band = filter;
            }
        }
        if let Some(noise) = recipe.noise {
            self.stage_noise = true;
            self.profile_start = noise.start;
            self.profile_width = noise.width;
            self.reduction = noise.reduction;
            self.sensitivity = noise.sensitivity;
        }
        if let Some((fade_in, fade_out)) = recipe.fades {
            self.stage_fades = true;
            self.fade_ms = fade_in;
            self.fade_out_ms = fade_out;
        }
        self.stage_crossfade = recipe.crossfade.is_some();
        if let Some(overlap) = recipe.crossfade.or(recipe.applied_crossfade) {
            self.crossfade_ms = overlap;
        }
        self.encoding = output.encoding;
        self.output_rate = output.rate;
        self.output_channels = output.channels;
        self.midi = output.midi.map_or(-1, |note| note as i32);
        self.bpm = output.bpm.unwrap_or_default();
    }

    pub fn path(&self) -> Option<&Path> {
        let source = self.source.as_deref()?;
        if self.preview_active
            && let Some(rendered) = &self.rendered
        {
            return Some(rendered.file.path());
        }
        Some(
            self.draft
                .as_ref()
                .map_or(source, |draft| draft.working_path(source)),
        )
    }

    fn display_clip(&self) -> Option<(Arc<Clip>, Option<PathBuf>)> {
        if let Some(rendered) = self.rendered.as_ref().filter(|_| self.preview_active) {
            return Some((rendered.clip.clone(), Some(rendered.file.path().to_owned())));
        }
        let draft = self.draft.as_ref()?;
        Some((draft.audible().clone(), None))
    }

    pub fn preview_wave(&self) -> Option<&Wave> {
        self.rendered
            .as_ref()
            .filter(|_| self.preview_active)
            .map(|rendered| &rendered.wave)
    }

    fn accepts_display(&self, preview: Option<&Path>) -> bool {
        preview.is_none() || self.preview_active && self.path() == preview
    }

    pub fn spectrum(&mut self) {
        if !self.busy
            && let Some((clip, preview)) = self.display_clip()
        {
            self.submit(Work::Spectrum(clip, preview));
        }
    }

    pub fn move_cue(&mut self, id: u32, frame: u64) {
        if let Some(cue) = self
            .draft
            .as_ref()
            .and_then(|draft| draft.clip.markers.cues.iter().find(|cue| cue.id == id))
        {
            self.edit(
                Edit::ChangeCue(id, Some((frame, cue.label.clone().unwrap_or_default()))),
                None,
            );
        }
    }

    pub fn loop_bounds(&mut self, first: u64, end: u64) {
        if !self.busy && !self.preview_active {
            self.pending_loop = Some((first, end));
            self.edit(Edit::Loop, Some((first, end)));
        }
    }

    pub fn pending_loop(&self) -> Option<(u64, u64)> {
        self.pending_loop
    }

    pub fn can_edit_markers(&self) -> bool {
        self.active() && !self.busy && !self.preview_active
    }

    pub fn adjust_loop_audition(&self, request: &mut vasilka_engine::worker::Request) {
        if !self.preview_active
            && let Some(draft) = &self.draft
            && let Some(fade) = &draft.crossfade
            && let Some((start, end)) = draft.clip.markers.forward_loop
            && request.repeat_from == Some(start)
            && request.end == Some(end)
        {
            request.repeat_from = Some(fade.repeat_from);
        }
    }

    pub fn view(&mut self, range: Option<(u64, u64)>) {
        if !self.busy
            && !self.viewing
            && let Some((clip, preview)) = self.display_clip()
        {
            self.viewing = self
                .tx
                .send((self.sequence, Work::View(clip, range, preview)))
                .is_ok();
        }
    }

    pub fn release(&mut self) -> bool {
        std::mem::take(&mut self.preview_active)
    }

    fn edit(&mut self, edit: Edit, selection: Option<(u64, u64)>) {
        if self.busy || self.preview_active || edit.needs_selection() && selection.is_none() {
            return;
        }
        if let Some(draft) = self.draft.clone() {
            self.submit(Work::Edit(
                draft,
                self.clipboard.clone(),
                selection,
                edit,
                self.smooth,
            ));
        }
    }

    fn start_preview(&mut self, recipe: RenderRecipe, output: Output) -> bool {
        if self
            .rendered
            .as_ref()
            .is_some_and(|cached| cached.recipe == recipe && cached.output == output)
        {
            self.preview_active = true;
            return true;
        }
        if let Some(draft) = &self.draft {
            self.submit(Work::Preview(draft.clip.clone(), Box::new(recipe), output));
        }
        false
    }

    fn replace(&mut self, draft: Snapshot) {
        self.invalidate_render();
        if let Some(old) = self.draft.replace(draft) {
            self.undo.push_back(old);
        }
        for old in std::mem::take(&mut self.redo) {
            self.retire(old);
        }
        while self.undo.len() > 16
            || self.undo.len() > 1
                && self
                    .undo
                    .iter()
                    .map(|old| {
                        (old.clip.data.len()
                            + old
                                .crossfade
                                .as_ref()
                                .map_or(0, |fade| fade.clip.data.len()))
                            * 4
                    })
                    .sum::<usize>()
                    > 512 * 1024 * 1024
        {
            if let Some(old) = self.undo.pop_front() {
                self.retire(old);
            }
        }
        self.drag_file = None;
        self.crossfade_ms = self
            .draft
            .as_ref()
            .and_then(|draft| draft.crossfade.as_ref())
            .map_or(0.0, |fade| fade.ms);
    }

    fn undo(&mut self, redo: bool) {
        if self.busy || self.preview_active {
            return;
        }
        let next = if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        };
        if let Some(next) = next {
            self.invalidate_render();
            if let Some(current) = self.draft.replace(next) {
                if redo {
                    self.undo.push_back(current);
                } else {
                    self.redo.push(current);
                }
            }
            self.drag_file = None;
            self.crossfade_ms = self
                .draft
                .as_ref()
                .and_then(|draft| draft.crossfade.as_ref())
                .map_or(0.0, |fade| fade.ms);
            self.view(None);
        }
    }

    pub fn poll(&mut self) -> Vec<Update> {
        let mut updates = Vec::new();
        while let Ok((sequence, result, kind)) = self.rx.try_recv() {
            if sequence != self.sequence && !matches!(result, Ok(Done::DraftChoices(_))) {
                continue;
            }
            match kind {
                WorkKind::Editor => self.busy = false,
                WorkKind::View => self.viewing = false,
                WorkKind::Recovery => {}
            }
            match result {
                Ok(Done::Loaded(draft, wave, region)) => {
                    self.midi = draft.clip.markers.unity_midi.map_or(-1, |note| note as i32);
                    self.saved = (!region).then(|| draft.clip.clone());
                    self.draft = Some(draft);
                    self.saved_recipe = self.recipe();
                    self.saved_output = Some(self.output());
                    updates.push(Update::Loaded(wave, region));
                }
                Ok(Done::Edited(draft, wave, clipboard, changed_time, commit)) => {
                    if clipboard.is_some() {
                        self.clipboard = clipboard;
                    }
                    if let (Some(draft), Some(wave)) = (draft, wave) {
                        if matches!(commit, Commit::LoopBounds) {
                            self.pending_loop = None;
                        }
                        self.clear_staged(commit);
                        if changed_time {
                            self.stage_noise = false;
                            self.profile_width = 0.0;
                            self.crop = false;
                            self.crop_bounds = None;
                        }
                        self.replace(draft);
                        updates.push(Update::Wave(*wave, changed_time));
                    }
                }
                Ok(Done::Rendered(rendered)) => {
                    if let Some(previous) = self.rendered.replace(rendered) {
                        self.retired.push_back(previous.file);
                        self.prune_temporary_files();
                    }
                    self.preview_active = true;
                    updates.push(Update::Played);
                }
                Ok(Done::Viewed(wave, preview)) if self.accepts_display(preview.as_deref()) => {
                    updates.push(Update::View(wave, preview.is_some()));
                }
                Ok(Done::Spectrum(image, preview)) if self.accepts_display(preview.as_deref()) => {
                    updates.push(Update::Spectrum(image, preview.is_some()));
                }
                Ok(Done::Viewed(..) | Done::Spectrum(..)) => {}
                Ok(Done::Saved(path, version, drag)) => {
                    if drag {
                        self.drag_file = Some(path.clone());
                        updates.push(Update::DragReady(
                            path,
                            std::mem::take(&mut self.drag_continuation),
                        ));
                    } else {
                        self.saved = self.draft.as_ref().map(|draft| draft.clip.clone());
                        self.saved_recipe = self.recipe();
                        self.saved_output = Some(self.output());
                        updates.push(Update::Saved(path, version));
                    }
                }
                Ok(Done::DraftChoices(choices)) => {
                    if choices.len() > self.recovery_choices.len() {
                        updates.push(Update::DraftsAvailable(choices.len()));
                    }
                    self.recovery_choices = choices;
                }
                Ok(Done::Restored {
                    draft,
                    wave,
                    source,
                    recipe,
                    output,
                    position,
                    changed_source,
                }) => {
                    self.restore_recipe(*recipe, output);
                    self.recovery_key = Some(CheckpointKey {
                        pcm: Arc::downgrade(&draft.clip),
                        recipe: self.recipe(),
                        output,
                        position,
                    });
                    self.recovered_original_changed = changed_source;
                    self.source = Some(source.clone());
                    self.saved = None;
                    self.draft = Some(draft);
                    self.refresh_recovery();
                    updates.push(Update::Recovered(
                        source,
                        wave,
                        position.selection,
                        position.cursor,
                        changed_source,
                    ));
                }
                Ok(Done::Checkpointed) => {}
                Err(error) => {
                    if matches!(kind, WorkKind::Recovery) {
                        updates.push(Update::Error(format!("Draft recovery · {error}")));
                    } else {
                        if self.draft.is_none() {
                            self.source = None;
                        }
                        self.drag_continuation = false;
                        self.pending_loop = None;
                        updates.push(Update::Error(error.to_string()));
                    }
                }
            }
        }
        updates
    }

    pub fn can_save_version(&self) -> bool {
        self.draft.is_some() && !self.busy && !self.recovered_original_changed
    }

    pub fn save_version(&mut self) -> bool {
        if !self.can_save_version() {
            return false;
        }
        let folder = self
            .version_folder
            .clone()
            .unwrap_or_else(|| self.default_versions.clone());
        self.save(folder, None, true, false);
        self.busy
    }

    fn output(&self) -> Output {
        Output {
            encoding: self.encoding,
            rate: self.output_rate,
            channels: self.output_channels,
            midi: u32::try_from(self.midi).ok(),
            bpm: (self.bpm > 0.0).then_some(self.bpm),
        }
    }

    fn save(&mut self, target: PathBuf, range: Option<(u64, u64)>, version: bool, drag: bool) {
        if self.busy {
            return;
        }
        if let (Some(snapshot), Some(source)) = (self.draft.clone(), self.source.clone()) {
            let recipe = self.recipe();
            let output = self.output();
            let rendered = self
                .rendered
                .as_ref()
                .filter(|cached| {
                    range.is_none() && cached.recipe == recipe && cached.output == output
                })
                .map(|cached| cached.clip.clone());
            self.submit(Work::Save {
                snapshot,
                source,
                target,
                range,
                output,
                recipe: Box::new(recipe),
                rendered,
                version,
                drag,
            });
        }
    }

    pub fn preview_request(&self, looping: bool) -> Option<vasilka_engine::worker::Request> {
        let clip = &self.rendered.as_ref().filter(|_| self.preview_active)?.clip;
        let region = looping.then_some(clip.markers.forward_loop).flatten();
        let (start, end) = region.unwrap_or((0, clip.frames() as u64));
        Some(vasilka_engine::worker::Request {
            file: self.path()?.to_owned(),
            start,
            end: Some(end),
            repeat_from: looping.then_some(start),
            smooth_start: false,
            cache: true,
            skip_silence: false,
            semitones: 0,
            envelopes: None,
        })
    }

    pub fn preview_aligns_with_source(&self) -> bool {
        !self.preview_active
            || self
                .rendered
                .as_ref()
                .zip(self.draft.as_ref())
                .is_some_and(|(rendered, draft)| {
                    rendered.clip.rate == draft.clip.rate
                        && rendered.clip.frames() == draft.clip.frames()
                })
    }

    pub fn shortcut(
        &mut self,
        ctx: &egui::Context,
        bindings: &crate::shortcuts::Shortcuts,
        selection: &mut Option<(u64, u64)>,
    ) -> bool {
        if self.draft.is_none() || ctx.wants_keyboard_input() {
            return false;
        }
        let key = |key, ctrl, shift| bindings.hit(ctx, "Sample View", key, ctrl, shift, false);
        if key(egui::Key::Z, true, false) {
            self.undo(false);
        } else if key(egui::Key::Z, true, true) {
            self.undo(true);
        } else if key(egui::Key::S, true, false) {
            self.save_version();
        } else if key(egui::Key::A, true, false) {
            *selection = self
                .draft
                .as_ref()
                .map(|draft| (0, draft.clip.frames() as u64));
        } else if let Some(edit) = [
            (egui::Key::C, Edit::Copy),
            (egui::Key::X, Edit::Cut),
            (egui::Key::V, Edit::Paste),
        ]
        .into_iter()
        .find_map(|(button, edit)| key(button, true, false).then_some(edit))
        {
            self.edit(edit, *selection);
        } else if key(egui::Key::Delete, false, false) {
            self.edit(Edit::Delete, *selection);
        } else {
            return false;
        }
        true
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn select_tab(&mut self, tab: Tab) -> bool {
        if self.tab == tab {
            return false;
        }
        self.tab = tab;
        self.band_drag = None;
        self.seam_drag = None;
        if !self.busy {
            self.pending_loop = None;
        }
        let stop = self.release();
        if stop {
            self.view(None);
        }
        stop
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(u64, u64)>,
        cursor: u64,
        playing: bool,
        toolbar: crate::catalog::Toolbar,
    ) -> Actions {
        let mut actions = Actions::default();
        let old_curves = self.envelopes.clone();
        if self.crop && !self.busy {
            self.crop_bounds = selection;
        }
        let Some(draft) = &self.draft else {
            if self.busy {
                ui.spinner();
            }
            return actions;
        };
        let (rate, frames) = (draft.clip.rate, draft.clip.frames());
        let dirty = self.dirty();
        if dirty || self.busy {
            ui.horizontal(|ui| {
                if dirty {
                    ui.weak("Unsaved edit");
                }
                if self.busy {
                    ui.spinner();
                }
            });
            ui.separator();
        }
        ui.add_enabled_ui(!self.busy, |ui| match self.tab {
            Tab::Tools => {
                self.tools(ui, selection);
                self.version_folder(ui);
            }
            Tab::Crop => self.crop(ui, selection, &mut actions),
            Tab::Loop => self.loops(ui, selection, cursor, frames),
            Tab::Eq => self.eq(ui, rate),
            Tab::Noise => self.noise(ui, rate),
            Tab::Dynamics => self.dynamics(ui),
            Tab::Macro => self.macros(ui),
            Tab::Envelopes => self.envelope_tools(ui),
        });
        let key = (self.recipe(), self.output());
        let drag_range = ui
            .input(|input| input.modifiers.alt)
            .then_some(selection)
            .flatten();
        if self.drag_recipe != key.0
            || self.drag_output != Some(key.1)
            || self.drag_range != drag_range
        {
            self.drag_recipe = key.0.clone();
            self.drag_output = Some(key.1);
            self.drag_range = drag_range;
            self.drag_file = None;
        }
        if self.preview_active
            && self
                .rendered
                .as_ref()
                .is_none_or(|cached| cached.recipe != key.0 || cached.output != key.1)
        {
            actions.stop = self.release();
        }
        if toolbar.export {
            ui.separator();
            ui.strong("Export");
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    if ui
                        .add_enabled(self.can_save_version(), egui::Button::new("Quick save"))
                        .on_hover_text("Ctrl+S")
                        .clicked()
                    {
                        self.save_version();
                    }
                    let stop = self.preview_active && playing;
                    if ui
                        .button(if stop { "Stop preview" } else { "Preview" })
                        .on_hover_text(if stop {
                            "Stop audio and keep the processed waveform"
                        } else {
                            "Audition the rendered sample"
                        })
                        .clicked()
                    {
                        if stop {
                            actions.stop_playback = true;
                        } else {
                            actions.play_preview = self.start_preview(key.0.clone(), key.1);
                        }
                    }
                    if self.preview_active
                        && ui
                            .button("Original")
                            .on_hover_text(
                                "Return to the working sample without changing FX settings",
                            )
                            .clicked()
                    {
                        actions.stop = self.release();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    if ui.button("Save As…").clicked() {
                        self.asking = true;
                    }
                    let drag = ui
                        .add(egui::Button::new("Drag sample").sense(egui::Sense::click_and_drag()));
                    if let Some(file) = &self.drag_file {
                        if drag.drag_started() {
                            actions.drag = Some(file.clone());
                        }
                        drag.on_hover_text(
                            "Drag the rendered WAV. Hold Alt to drag the selected range.",
                        );
                    } else if drag.clicked() || drag.drag_started() {
                        self.drag_continuation = drag.drag_started();
                        let folder = self.default_versions.with_file_name("drag-exports");
                        self.save(folder, drag_range, false, true);
                    } else {
                        drag.on_hover_text(
                            "Drag the rendered WAV. Hold Alt to drag the selected range.",
                        );
                    }
                });
            });
        }
        if self.recovered_original_changed {
            ui.label("The original changed. Use Save As to keep the recovered audio.");
            if !toolbar.export && ui.button("Save As…").clicked() {
                self.asking = true;
            }
        }
        if self.asking {
            self.asking = false;
            let name = self
                .source
                .as_ref()
                .and_then(|path| path.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("sample");
            if let Some(destination) = rfd::FileDialog::new()
                .add_filter("WAV", &["wav"])
                .set_file_name(format!("{name}_edited.wav"))
                .save_file()
            {
                self.save(destination, None, false, false);
            }
        }
        if old_curves != self.envelopes {
            self.live_envelopes.set(&self.envelopes);
        }
        actions
    }

    pub fn tempo(&self) -> Option<f64> {
        (self.bpm > 0.0).then_some(self.bpm)
    }

    pub fn settings(&self) -> EditorSettings {
        EditorSettings {
            folder: self.version_folder.clone(),
            macros: self.macro_steps.clone(),
            oversampling: self.oversampling,
            smooth: Some(self.smooth),
        }
    }

    pub fn restore(&mut self, settings: &EditorSettings) {
        if let Some(folder) = &settings.folder {
            self.version_folder = Some(folder.clone());
        }
        self.macro_steps = settings
            .macros
            .iter()
            .filter(|step| step.kind <= 10 && step.value.is_finite())
            .cloned()
            .collect();
        self.smooth = settings.smooth.unwrap_or(true);
        if matches!(settings.oversampling, 1 | 2 | 4 | 8) {
            self.oversampling = settings.oversampling;
        }
    }

    fn envelope_tools(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for (index, label) in ["Volume", "Pan", "Stereo width", "Free"]
                .into_iter()
                .enumerate()
            {
                let color = envelope_color(index, ui.visuals().dark_mode);
                ui.selectable_value(
                    &mut self.envelope_kind,
                    index,
                    egui::RichText::new(label).color(color),
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.ghost_envelopes, "Ghost envelopes");
            ui.checkbox(&mut self.envelope_slide, "Slide");
            if ui.button("Reset curve").clicked() {
                if self.envelope_kind == 3 {
                    self.free.clear();
                } else {
                    self.envelopes[self.envelope_kind].clear();
                    self.live_envelopes.set(&self.envelopes);
                }
            }
        });
        if self.envelope_kind == 3 {
            ui.weak("Assign Free as Dry/Wet in Filters & EQ, Compressor / limiter, or Macro.");
        }
    }

    pub fn envelope_mode(&self) -> bool {
        self.tab == Tab::Envelopes && self.active()
    }

    pub fn envelope_canvas(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        response: &egui::Response,
        view: (u64, u64),
        frames: u64,
    ) {
        let paint = ui.painter_at(rect);
        let active = self.envelope_kind;
        let range = envelope_range(active);
        let normal = if active == 3 {
            1.0
        } else {
            (range.0 + range.1) * 0.5
        };
        let denominator = frames.saturating_sub(1).max(1) as f32;
        let left = view.0 as f32 / denominator;
        let width = (view.1 - view.0) as f32 / denominator;
        let place = |point: &EnvelopePoint, (low, high): (f32, f32)| {
            egui::pos2(
                rect.left() + rect.width() * (point.position - left) / width,
                rect.bottom() - rect.height() * (point.value - low) / (high - low),
            )
        };
        let pos = |point: &EnvelopePoint| place(point, range);
        if self.ghost_envelopes {
            for (index, points) in self
                .envelopes
                .iter()
                .chain(std::iter::once(&self.free))
                .enumerate()
            {
                if index != active && !points.is_empty() {
                    let range = envelope_range(index);
                    let curve = envelope_path(points, range, |point| place(point, range));
                    paint.add(egui::Shape::line(
                        curve,
                        egui::Stroke::new(
                            1.4_f32,
                            envelope_color(index, ui.visuals().dark_mode).gamma_multiply(0.48),
                        ),
                    ));
                }
            }
        }
        let points = if active == 3 {
            &mut self.free
        } else {
            &mut self.envelopes[active]
        };
        let before = points.clone();
        let handle = |a: EnvelopePoint, b: EnvelopePoint| EnvelopePoint {
            position: (a.position + b.position) * 0.5,
            value: envelope_segment(a, b, 0.5, range),
            bend: 0.0,
        };
        let open = response.clicked_by(egui::PointerButton::Primary)
            || response.drag_started_by(egui::PointerButton::Primary);
        let hover = response.hover_pos();
        let bends = |p: egui::Pos2, points: &[EnvelopePoint]| {
            points
                .windows(2)
                .enumerate()
                .filter(|(_, pair)| pos(&pair[0]).distance(pos(&pair[1])) > 18.0)
                .map(|(index, pair)| (index, pos(&handle(pair[0], pair[1])).distance(p)))
                .filter(|(_, distance)| *distance < 10.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(index, _)| index)
        };
        if !self.busy
            && let Some(p) = response.interact_pointer_pos()
        {
            let time = (left + ((p.x - rect.left()) / rect.width()) * width).clamp(0.0, 1.0);
            let level = (range.0 + (rect.bottom() - p.y) / rect.height() * (range.1 - range.0))
                .clamp(range.0, range.1);
            let hit = if response.drag_started_by(egui::PointerButton::Primary) {
                ui.input(|input| input.pointer.press_origin()).unwrap_or(p)
            } else {
                p
            };
            let nearest = points
                .iter()
                .enumerate()
                .filter_map(|(index, point)| {
                    let distance = pos(point).distance(hit);
                    (distance < 8.0).then_some((index, distance))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(index, _)| index);
            let bend = bends(hit, points);
            if response.double_clicked() {
                if let Some(index) = nearest.filter(|&index| index > 0 && index + 1 < points.len())
                {
                    points.remove(index);
                }
            } else if open {
                if points.is_empty() {
                    points.extend([
                        EnvelopePoint {
                            position: 0.0,
                            value: normal,
                            bend: 0.0,
                        },
                        EnvelopePoint {
                            position: 1.0,
                            value: normal,
                            bend: 0.0,
                        },
                    ]);
                }
                self.envelope_point = None;
                self.envelope_bend = bend;
                if self.envelope_bend.is_none() {
                    let index = nearest.unwrap_or_else(|| {
                        let tolerance = (0.5 / denominator).max(0.000001);
                        if time <= tolerance {
                            return 0;
                        }
                        if time >= 1.0 - tolerance {
                            return points.len() - 1;
                        }
                        let index = points.partition_point(|point| point.position < time);
                        if (points[index].position - time).abs() < tolerance {
                            return index;
                        }
                        if (points[index - 1].position - time).abs() < tolerance {
                            return index - 1;
                        }
                        points.insert(
                            index,
                            EnvelopePoint {
                                position: time,
                                value: level,
                                bend: 0.0,
                            },
                        );
                        index
                    });
                    self.envelope_point = Some(index);
                    points[index].value = level;
                }
            }
            if response.dragged_by(egui::PointerButton::Primary) {
                let shift = ui.input(|input| input.modifiers.shift);
                if let Some(index) = self
                    .envelope_bend
                    .or(self.envelope_point.filter(|_| shift))
                    .filter(|&i| i + 1 < points.len())
                {
                    let delta = ui.input(|input| input.pointer.delta().y);
                    points[index].bend = (points[index].bend - delta * 0.015).clamp(-1.0, 1.0);
                } else if let Some(index) =
                    self.envelope_point.filter(|&index| index < points.len())
                {
                    points[index].value = level;
                    if index > 0 && index + 1 < points.len() {
                        let tolerance = (0.5 / denominator).max(0.000001);
                        let start = points[index - 1].position + tolerance;
                        let end = points[index + 1].position - tolerance;
                        if start <= end {
                            let old = points[index].position;
                            if self.envelope_slide {
                                let last = points.len() - 1;
                                let maximum = 1.0 - points[last - 1].position - tolerance;
                                let delta =
                                    (time - old).clamp(start - old, maximum.max(start - old));
                                for point in &mut points[index..last] {
                                    point.position += delta;
                                }
                            } else {
                                points[index].position = time.clamp(start, end);
                            }
                        }
                    }
                }
            }
        }
        if response.drag_stopped() {
            self.envelope_point = None;
            self.envelope_bend = None;
        }
        let curve = envelope_path(points, range, pos);
        let color = envelope_color(active, ui.visuals().dark_mode);
        if curve.is_empty() {
            paint.hline(
                rect.x_range(),
                pos(&EnvelopePoint {
                    value: normal,
                    position: 0.0,
                    bend: 0.0,
                })
                .y
                .clamp(rect.top() + 1.0, rect.bottom() - 1.0),
                egui::Stroke::new(1.0_f32, color),
            );
        } else {
            paint.add(egui::Shape::line(curve, egui::Stroke::new(2.0_f32, color)));
        }
        let hot_bend = self
            .envelope_bend
            .or_else(|| hover.and_then(|mouse| bends(mouse, points)));
        if hot_bend.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        for (index, pair) in points.windows(2).enumerate() {
            if pos(&pair[0]).distance(pos(&pair[1])) <= 18.0 {
                continue;
            }
            let at = pos(&handle(pair[0], pair[1]));
            let hot = hot_bend == Some(index);
            let size = if hot { 6.0 } else { 4.5 };
            let diamond = vec![
                at - egui::vec2(size, 0.0),
                at - egui::vec2(0.0, size),
                at + egui::vec2(size, 0.0),
                at + egui::vec2(0.0, size),
            ];
            paint.add(egui::Shape::convex_polygon(
                diamond,
                if hot {
                    color
                } else {
                    ui.visuals().extreme_bg_color
                },
                egui::Stroke::new(1.5_f32, color),
            ));
            if hot && hover.is_some() {
                paint.text(
                    at + egui::vec2(9.0, -9.0),
                    egui::Align2::LEFT_BOTTOM,
                    "Drag to bend",
                    egui::FontId::proportional(11.0),
                    ui.visuals().text_color(),
                );
            }
        }
        for point in points.iter() {
            paint.circle_filled(pos(point), 4.0, color);
        }
        if *points != before && active < 3 {
            self.live_envelopes.set(&self.envelopes);
        }
    }

    pub fn rename_cue(&mut self, id: u32) {
        if let Some(cue) = self
            .draft
            .as_ref()
            .and_then(|draft| draft.clip.markers.cues.iter().find(|cue| cue.id == id))
        {
            self.cue_dialog = Some((cue.id, cue.frame, cue.label.clone().unwrap_or_default()));
        }
    }

    pub fn cue_modal(&mut self, ctx: &egui::Context) {
        let Some((id, frame, mut name)) = self.cue_dialog.take() else {
            return;
        };
        let (mut cancelled, mut changed) = (false, false);
        let response = egui::Modal::new(egui::Id::new("cue-name")).show(ctx, |ui| {
            ui.heading("Rename WAV cue");
            ui.text_edit_singleline(&mut name);
            ui.horizontal(|ui| {
                cancelled = ui.button("Cancel").clicked();
                changed = ui.button("Save").clicked();
            });
        });
        if changed {
            self.edit(Edit::ChangeCue(id, Some((frame, name))), None);
        } else if !cancelled && !response.should_close() {
            self.cue_dialog = Some((id, frame, name));
        }
    }

    pub fn threshold_lines(&self) -> impl Iterator<Item = (f32, &'static str)> + '_ {
        let single = match self.tab {
            Tab::Tools => Some((self.threshold, "Gate / trim")),
            Tab::Dynamics => Some((self.compressor_threshold, "Compressor")),
            _ => None,
        };
        single.into_iter().chain(
            self.macro_steps
                .iter()
                .filter(|step| self.tab == Tab::Macro && step.enabled)
                .filter_map(|step| match step.kind {
                    5 => Some((step.value, "Gate")),
                    6 => Some((step.value, "Trim")),
                    9 => Some((step.value, "Compressor")),
                    _ => None,
                }),
        )
    }

    pub fn loop_overlap(&self, start: u64, end: u64, rate: u32) -> u64 {
        ((self.crossfade_ms * rate as f32 / 1000.0).round() as u64).min((end - start) / 4)
    }

    pub fn noise_profile(&self, rate: u32) -> Option<(u64, u64)> {
        (self.tab == Tab::Noise && self.stage_noise).then(|| {
            let start = (self.profile_start * f64::from(rate)).round() as u64;
            (
                start,
                start + (self.profile_width * f64::from(rate)).round() as u64,
            )
        })
    }

    pub fn use_noise_profile(&mut self, start: u64, end: u64, rate: u32) {
        if !self.busy && self.active() && rate > 0 && end.saturating_sub(start) >= 32 {
            self.profile_start = start as f64 / f64::from(rate);
            self.profile_width = (end - start) as f64 / f64::from(rate);
            self.stage_noise = true;
        }
    }

    fn tools(&mut self, ui: &mut egui::Ui, selection: Option<(u64, u64)>) {
        ui.add_enabled_ui(!self.preview_active, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!self.undo.is_empty(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.undo(false);
                }
                if ui
                    .add_enabled(!self.redo.is_empty(), egui::Button::new("Redo"))
                    .clicked()
                {
                    self.undo(true);
                }
            });
            for (heading, edits) in [
                (
                    "Selection",
                    [
                        Edit::Cut,
                        Edit::Copy,
                        Edit::Paste,
                        Edit::Delete,
                        Edit::Effect(Effect::Silence),
                        Edit::Crop,
                    ].as_slice(),
                ),
                (
                    "Processing",
                    [
                        Edit::Reverse,
                        Edit::Effect(Effect::Normalize(-1.0)),
                        Edit::Effect(Effect::Polarity),
                        Edit::Effect(Effect::Swap),
                    ].as_slice(),
                ),
            ] {
                ui.add_space(4.0);
                ui.strong(heading);
                ui.horizontal_wrapped(|ui| {
                    for edit in edits {
                        let enabled = (!edit.needs_selection() || selection.is_some())
                            && (!matches!(edit, Edit::Paste) || self.clipboard.is_some());
                        if ui
                            .add_enabled(enabled, egui::Button::new(edit.name()))
                            .clicked()
                        {
                            self.edit(edit.clone(), selection);
                        }
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::DragValue::new(&mut self.threshold).range(-120.0..=0.0)
                    .speed(0.1).prefix("Threshold ").suffix(" dBFS"));
                if ui.button("Gate").clicked() {
                    self.edit(Edit::Effect(Effect::Gate(self.threshold)), selection);
                }
                if ui.button("Trim silence").clicked() {
                    self.edit(Edit::Effect(Effect::TrimSilence(self.threshold)), None);
                }
            });
            ui.checkbox(&mut self.smooth, "Smooth joins").on_hover_text(
                "After a cut, delete or paste, briefly fades both sides of each splice to reduce clicks.",
            );
        });
        ui.separator();
        ui.strong("WAV settings");
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("wav-format")
                .selected_text(format!("{:?}", self.encoding))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.encoding, Encoding::Pcm16, "WAV PCM16");
                    ui.selectable_value(&mut self.encoding, Encoding::Pcm24, "WAV PCM24");
                    ui.selectable_value(&mut self.encoding, Encoding::Float32, "WAV float32");
                });
            egui::ComboBox::from_id_salt("render-channels")
                .selected_text(["Keep channels", "Mono", "Stereo"][self.output_channels])
                .show_ui(ui, |ui| {
                    for (value, label) in
                        ["Keep channels", "Mono", "Stereo"].into_iter().enumerate()
                    {
                        ui.selectable_value(&mut self.output_channels, value, label);
                    }
                });
            let mut source = self.output_rate == 0;
            if ui.checkbox(&mut source, "Source rate").changed() {
                self.output_rate = if source { 0 } else { 48000 };
            }
            if !source {
                ui.add(
                    egui::DragValue::new(&mut self.output_rate)
                        .range(8000..=192000)
                        .suffix(" Hz"),
                );
            }
            ui.add(
                egui::DragValue::new(&mut self.midi)
                    .range(-1..=127)
                    .prefix("Root MIDI "),
            )
            .on_hover_text("−1 omits the root note");
            ui.add(
                egui::DragValue::new(&mut self.bpm)
                    .range(0.0..=999.0)
                    .suffix(" BPM"),
            )
            .on_hover_text("0 uses catalog tempo detection");
            self.tempo_tools(ui, selection);
        });
    }

    fn tempo_tools(&mut self, ui: &mut egui::Ui, selection: Option<(u64, u64)>) {
        if ui.button("Tap tempo").clicked() {
            let now = std::time::Instant::now();
            if self
                .tap_tempo
                .last()
                .is_some_and(|last| last.elapsed() > std::time::Duration::from_secs_f32(2.5))
            {
                self.tap_tempo.clear();
                self.tap_value = None;
            }
            self.tap_tempo.push(now);
            if self.tap_tempo.len() > 5 {
                self.tap_tempo.remove(0);
            }
            let interval = (now - self.tap_tempo[0]).as_secs_f64();
            if interval > 0.0 {
                self.tap_value =
                    Some((60.0 * (self.tap_tempo.len() - 1) as f64 / interval).clamp(1.0, 999.0));
            }
        }
        if let Some(value) = self.tap_value {
            if ui.button(format!("Use {value:.1} BPM")).clicked() {
                self.bpm = value;
                self.tap_value = None;
                self.tap_tempo.clear();
            }
            if ui.button("Discard taps").clicked() {
                self.tap_tempo.clear();
                self.tap_value = None;
            }
        }
        if let Some((start, end)) = selection
            && let Some(draft) = &self.draft
            && end > start
        {
            let seconds = (end - start) as f64 / f64::from(draft.clip.rate);
            ui.menu_button("Beats in selection", |ui| {
                for beats in [2, 4, 8] {
                    if ui.button(beats.to_string()).clicked() {
                        self.bpm = (60.0 * f64::from(beats) / seconds).clamp(1.0, 999.0);
                        ui.close();
                    }
                }
            });
        }
    }

    fn crop(&mut self, ui: &mut egui::Ui, selection: Option<(u64, u64)>, actions: &mut Actions) {
        let clip = &self.draft.as_ref().unwrap().clip;
        let rate = f64::from(clip.rate);
        let frames = clip.frames() as u64;
        let (mut start, mut end) = selection.unwrap_or((0, frames));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled(
                frames >= 2,
                egui::Checkbox::new(&mut self.crop, "Crop to selection"),
            );
            if self.crop && frames >= 2 {
                let mut start_seconds = start as f64 / rate;
                let mut end_seconds = end as f64 / rate;
                let left = ui.add(
                    egui::DragValue::new(&mut start_seconds)
                        .fixed_decimals(6)
                        .speed(0.001)
                        .range(0.0..=(frames.saturating_sub(2) as f64 / rate))
                        .prefix("Start ")
                        .suffix(" s"),
                );
                let right = ui.add(
                    egui::DragValue::new(&mut end_seconds)
                        .fixed_decimals(6)
                        .speed(0.001)
                        .range(0.0..=(frames as f64 / rate))
                        .prefix("End ")
                        .suffix(" s"),
                );
                if left.changed() || right.changed() {
                    start = (start_seconds * rate).round() as u64;
                    end = ((end_seconds * rate).round() as u64).clamp(start + 1, frames);
                    self.crop_bounds = Some((start, end));
                    actions.selection = Some((start, end));
                }
            }
            ui.add(
                egui::DragValue::new(&mut self.gain)
                    .range(-60.0..=30.0)
                    .speed(0.1)
                    .prefix("Gain ")
                    .suffix(" dB"),
            );
            ui.checkbox(&mut self.normalize, "Normalize");
            if self.normalize {
                ui.add(
                    egui::DragValue::new(&mut self.target_db)
                        .range(-24.0..=0.0)
                        .speed(0.1)
                        .suffix(" dBFS"),
                );
            }
            ui.checkbox(&mut self.dc, "Remove DC");
            if ui.button("Reset crop & level").clicked() {
                self.crop = false;
                self.crop_bounds = None;
                self.gain = 0.0;
                self.normalize = false;
                self.dc = false;
            }
        });
        let (channels, label) = if self.draft.as_ref().unwrap().clip.channels == 1 {
            (2, "Convert to stereo")
        } else {
            (1, "Convert to mono")
        };
        if ui
            .add_enabled(!self.preview_active, egui::Button::new(label))
            .clicked()
        {
            self.edit(Edit::Channels(channels), None);
        }
    }

    fn loops(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(u64, u64)>,
        cursor: u64,
        frames: usize,
    ) {
        let marker = self
            .draft
            .as_ref()
            .and_then(|draft| draft.clip.markers.forward_loop);
        let editable = self.can_edit_markers();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    editable && selection.is_some(),
                    egui::Button::new("Set loop"),
                )
                .clicked()
            {
                self.edit(Edit::Loop, selection);
            }
            if ui
                .add_enabled(
                    editable && marker.is_some(),
                    egui::Button::new("Clear loop"),
                )
                .clicked()
            {
                self.edit(Edit::ClearLoop, None);
            }
            ui.add_enabled(
                marker.is_some(),
                egui::Checkbox::new(&mut self.seam, "Seam view"),
            );
        });
        if let Some((start, end)) = marker {
            let rate = self.draft.as_ref().unwrap().clip.rate;
            let response = ui
                .add_enabled(
                    editable,
                    egui::DragValue::new(&mut self.crossfade_ms)
                        .range(0.0..=crossfade_limit(rate, start, end))
                        .speed(1000.0 / f64::from(rate))
                        .fixed_decimals(3)
                        .update_while_editing(false)
                        .prefix("Overlap ")
                        .suffix(" ms"),
                )
                .on_hover_text(
                    "Blend the loop tail into the head. Final WAV length decreases by the overlap.",
                );
            if response.changed() {
                self.stage_crossfade = true;
            }
            if self.stage_crossfade && !response.dragged() && editable {
                self.edit(Edit::Crossfade(self.crossfade_ms), None);
            }
        }
        ui.horizontal_wrapped(|ui| {
            for (label, value) in [
                ("Fade in ", &mut self.fade_ms),
                ("Fade out ", &mut self.fade_out_ms),
            ] {
                ui.add(
                    egui::DragValue::new(value)
                        .range(0.0..=60_000.0)
                        .speed(0.1)
                        .prefix(label)
                        .suffix(" ms"),
                );
            }
            self.stage_fades = self.fade_ms > 0.0 || self.fade_out_ms > 0.0;
        });
        if let Some((a, b)) = self.draft.as_ref().unwrap().clip.markers.forward_loop
            && frames >= 4
        {
            let rate = f64::from(self.draft.as_ref().unwrap().clip.rate);
            let (start, end) = self.pending_loop.unwrap_or((a, b));
            let (mut first, mut last) = (start as f64 / rate, end as f64 / rate);
            let enabled = self.can_edit_markers();
            let (first_input, last_input) = egui::Grid::new("loop-bounds")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Loop start");
                    let first = ui.add_enabled(
                        enabled,
                        egui::DragValue::new(&mut first)
                            .range(0.0..=end.saturating_sub(4) as f64 / rate)
                            .clamp_existing_to_range(false)
                            .fixed_decimals(6)
                            .speed(1.0 / rate)
                            .update_while_editing(false)
                            .suffix(" s"),
                    );
                    ui.end_row();
                    ui.label("Loop end");
                    let last = ui.add_enabled(
                        enabled,
                        egui::DragValue::new(&mut last)
                            .range(
                                (start + 4).min(frames as u64) as f64 / rate..=frames as f64 / rate,
                            )
                            .clamp_existing_to_range(false)
                            .fixed_decimals(6)
                            .speed(1.0 / rate)
                            .update_while_editing(false)
                            .suffix(" s"),
                    );
                    ui.end_row();
                    (first, last)
                })
                .inner;
            if first_input.changed() || last_input.changed() {
                let bounds = ((first * rate).round() as u64, (last * rate).round() as u64);
                self.pending_loop =
                    (bounds.0.saturating_add(4) <= bounds.1 && bounds != (a, b)).then_some(bounds);
            }
            if enabled
                && !first_input.dragged()
                && !last_input.dragged()
                && self.seam_drag.is_none()
                && let Some((start, end)) = self.pending_loop
            {
                self.loop_bounds(start, end);
            }
        }
        if self.seam {
            let draft = self.draft.as_ref().unwrap();
            let clip = &draft.clip;
            if let Some((a, b)) = self.pending_loop.or(clip.markers.forward_loop)
                && b - a >= 4
            {
                let overlap = self.loop_overlap(a, b, clip.rate);
                let side_frames = b - a - overlap;
                let max_ms = side_frames as f32 * 1000.0 / clip.rate as f32;
                let min_ms = (2000.0 / clip.rate as f32).min(max_ms);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Seam zoom");
                    if ui
                        .small_button("−")
                        .on_hover_text("Show more of each side")
                        .clicked()
                    {
                        self.seam_ms = (self.seam_ms * 2.0).clamp(min_ms, max_ms);
                    }
                    if ui
                        .small_button("+")
                        .on_hover_text("Zoom in at the seam")
                        .clicked()
                    {
                        self.seam_ms = (self.seam_ms * 0.5).clamp(min_ms, max_ms);
                    }
                    ui.add(
                        egui::DragValue::new(&mut self.seam_ms)
                            .range(min_ms..=max_ms)
                            .speed(0.05)
                            .fixed_decimals(3)
                            .suffix(" ms / side"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.strong("Loop end");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.strong("Loop start");
                    });
                });
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 96.0),
                    egui::Sense::drag(),
                );
                let paint = ui.painter_at(rect);
                let bg = if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(20, 25, 35)
                } else {
                    egui::Color32::from_rgb(244, 246, 251)
                };
                let (tail_color, head_color, seam_color) = if ui.visuals().dark_mode {
                    (
                        egui::Color32::from_rgb(255, 178, 77),
                        egui::Color32::from_rgb(76, 222, 243),
                        egui::Color32::WHITE,
                    )
                } else {
                    (
                        egui::Color32::from_rgb(157, 67, 0),
                        egui::Color32::from_rgb(0, 94, 135),
                        egui::Color32::from_rgb(33, 40, 52),
                    )
                };
                paint.rect_filled(rect, 4.0, bg);
                paint.hline(
                    rect.x_range(),
                    rect.center().y,
                    (1.0, seam_color.gamma_multiply(0.30)),
                );
                let half = ((self.seam_ms * clip.rate as f32 / 1000.0).round() as u64)
                    .clamp(2, side_frames);
                let start = b - half;
                let head = a + overlap;
                let end = (head + half).min(b);
                let value = |frame: u64, channel: usize| {
                    let dry = clip.data[frame as usize * clip.channels + channel];
                    if overlap > 0 && frame >= b - overlap {
                        let offset = frame - (b - overlap);
                        let wet = (offset + 1) as f32 / (overlap + 1) as f32;
                        let other = clip.data[(a + offset) as usize * clip.channels + channel];
                        dry * (1.0 - wet) + other * wet
                    } else {
                        dry
                    }
                };
                let span = clip.data[start as usize * clip.channels..b as usize * clip.channels]
                    .iter()
                    .chain(&clip.data[a as usize * clip.channels..end as usize * clip.channels])
                    .fold(0.12_f32, |peak, sample| peak.max(sample.abs()));
                for (i, ((first, last), color)) in [(start, b), (head, end)]
                    .into_iter()
                    .zip([tail_color, head_color])
                    .enumerate()
                {
                    for ch in 0..clip.channels.min(2) {
                        let points = (0..120)
                            .map(|n| {
                                let frame = first + (last - first - 1) * n / 119;
                                let sample = if i == 0 {
                                    value(frame, ch)
                                } else {
                                    clip.data[frame as usize * clip.channels + ch]
                                };
                                let x = rect.left()
                                    + rect.width() * (i as f32 * 0.5 + n as f32 / 238.0);
                                egui::pos2(
                                    x,
                                    rect.center().y - sample / span * rect.height() * 0.45,
                                )
                            })
                            .collect();
                        paint.add(egui::Shape::line(
                            points,
                            egui::Stroke::new(
                                if ch == 0 { 1.8 } else { 1.0_f32 },
                                if ch == 0 {
                                    color
                                } else {
                                    color.gamma_multiply(0.65)
                                },
                            ),
                        ));
                    }
                }
                paint.vline(rect.center().x, rect.y_range(), (2.0, seam_color));
                if response.hovered() || response.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if response.hovered() {
                    let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                    if scroll != 0.0 {
                        self.seam_ms =
                            (self.seam_ms * (-scroll * 0.008).exp()).clamp(min_ms, max_ms);
                        ui.ctx()
                            .input_mut(|input| input.smooth_scroll_delta.y = 0.0);
                    }
                }
                if response.drag_started()
                    && editable
                    && let Some(origin) = ui.input(|input| input.pointer.press_origin())
                {
                    self.seam_drag = Some(SeamDrag {
                        origin,
                        bounds: (a, b),
                        frames_per_point: (half as f32 / (rect.width() * 0.5)).max(0.1),
                    });
                }
                if let Some(drag) = &self.seam_drag
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let shift = ((pos.x - drag.origin.x) * drag.frames_per_point).round() as i64;
                    let (a, b) = drag.bounds;
                    let bounds = if drag.origin.x < rect.center().x {
                        (
                            a,
                            b.saturating_add_signed(shift).clamp(a + 4, frames as u64),
                        )
                    } else {
                        (a.saturating_add_signed(shift).min(b - 4), b)
                    };
                    self.pending_loop = (bounds != drag.bounds).then_some(bounds);
                }
                if response.drag_stopped()
                    && self.seam_drag.take().is_some()
                    && let Some((start, end)) = self.pending_loop
                {
                    self.loop_bounds(start, end);
                }
                response.on_hover_text("Scroll to zoom. Drag the left side to move Loop end or the right side to move Loop start.");
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.cue_name)
                    .hint_text("Cue name")
                    .desired_width(85.0),
            );
            if ui.button("Add cue at cursor").clicked() {
                self.edit(Edit::AddCue(cursor, self.cue_name.clone()), None);
            }
            let cues = self.draft.as_ref().unwrap().clip.markers.cues.clone();
            for cue in cues {
                let label = cue
                    .label
                    .clone()
                    .unwrap_or_else(|| format!("Cue {}", cue.id));
                ui.menu_button(label, |ui| {
                    let mut frame = cue.frame;
                    let moved = ui
                        .add(
                            egui::DragValue::new(&mut frame)
                                .range(0..=frames.saturating_sub(1) as u64)
                                .suffix(" frames"),
                        )
                        .changed();
                    if moved {
                        self.edit(
                            Edit::ChangeCue(
                                cue.id,
                                Some((frame, cue.label.clone().unwrap_or_default())),
                            ),
                            None,
                        );
                    }
                    if ui.button("Rename using cue name").clicked() {
                        self.edit(
                            Edit::ChangeCue(cue.id, Some((cue.frame, self.cue_name.clone()))),
                            None,
                        );
                        ui.close();
                    }
                    if ui.button("Remove cue").clicked() {
                        self.edit(Edit::ChangeCue(cue.id, None), None);
                        ui.close();
                    }
                });
            }
        });
    }

    fn eq(&mut self, ui: &mut egui::Ui, rate: u32) {
        let (rect, input) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 182.0),
            egui::Sense::click_and_drag(),
        );
        let paint = ui.painter_at(rect);
        let dark = ui.visuals().dark_mode;
        let (background, grid, curve) = if dark {
            (
                egui::Color32::from_rgb(19, 24, 34),
                egui::Color32::from_rgb(110, 125, 146),
                egui::Color32::from_rgb(84, 226, 182),
            )
        } else {
            (
                egui::Color32::from_rgb(245, 248, 252),
                egui::Color32::from_rgb(100, 115, 135),
                egui::Color32::from_rgb(0, 104, 85),
            )
        };
        paint.rect_filled(rect, 4.0, background);
        let plot = egui::Rect::from_min_max(
            rect.min + egui::vec2(23.0, 9.0),
            rect.max - egui::vec2(10.0, 19.0),
        );
        let max = (rate as f32 * 0.499).max(21.0);
        let hz = |normalized: f32| 20.0 * (max / 20.0).powf(normalized.clamp(0.0, 1.0));
        let x = |freq: f32| {
            plot.left() + plot.width() * (freq.clamp(20.0, max) / 20.0).ln() / (max / 20.0).ln()
        };
        let limit = 24.0;
        let y = |db: f32| plot.center().y - db.clamp(-limit, limit) * plot.height() / (2.0 * limit);
        let center = |band: &Band| egui::pos2(x(band.hz), y(band.db));
        let nearest = |pointer: egui::Pos2| {
            self.bands
                .iter()
                .enumerate()
                .map(|(index, band)| (index, pointer.distance_sq(center(band))))
                .filter(|&(_, distance)| distance <= 100.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(index, _)| index)
        };
        if input.hover_pos().and_then(nearest).is_some() || self.band_drag.is_some() {
            ui.ctx().set_cursor_icon(if input.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        if input.clicked()
            && let Some(index) = input.interact_pointer_pos().and_then(nearest)
        {
            self.band = index;
            if input.double_clicked() {
                self.bands[index].enabled = !self.bands[index].enabled;
            }
        } else if input.drag_started() {
            self.band_drag = ui
                .input(|state| state.pointer.press_origin())
                .and_then(nearest);
            if let Some(index) = self.band_drag {
                self.band = index;
            }
        }
        if input.dragged()
            && let Some(index) = self.band_drag
            && let Some(pointer) = input.interact_pointer_pos()
        {
            let band = &mut self.bands[index];
            band.hz = hz((pointer.x - plot.left()) / plot.width());
            if band.kind == Filter::Bell {
                let delta = ui.input(|state| state.pointer.delta().y);
                band.db = (band.db - delta * (2.0 * limit) / plot.height()).clamp(-24.0, 24.0);
            }
        }
        if input.drag_stopped() {
            self.band_drag = None;
        }
        let font = egui::FontId::monospace(9.0);
        for db in (-24..=24).step_by(8) {
            let line = y(db as f32);
            paint.hline(
                plot.x_range(),
                line,
                (1.0, grid.gamma_multiply(if db == 0 { 0.8 } else { 0.35 })),
            );
            paint.text(
                egui::pos2(plot.left() - 3.0, line),
                egui::Align2::RIGHT_CENTER,
                if db > 0 {
                    format!("+{db}")
                } else {
                    db.to_string()
                },
                font.clone(),
                ui.visuals().text_color(),
            );
        }
        for (freq, label) in [
            (50.0, "50"),
            (200.0, "200"),
            (1000.0, "1k"),
            (5000.0, "5k"),
            (16000.0, "16k"),
        ] {
            if freq < max {
                let line = x(freq);
                paint.vline(line, plot.y_range(), (1.0, grid.gamma_multiply(0.35)));
                paint.text(
                    egui::pos2(line, plot.bottom() + 4.0),
                    egui::Align2::CENTER_TOP,
                    label,
                    font.clone(),
                    ui.visuals().text_color(),
                );
            }
        }
        let points = (0..=240)
            .map(|pos| {
                let freq = hz(pos as f32 / 240.0);
                egui::pos2(
                    x(freq),
                    y(response_db(&self.bands, rate, self.oversampling, freq)),
                )
            })
            .collect();
        paint.add(egui::Shape::line(points, egui::Stroke::new(2.2_f32, curve)));
        for (index, band) in self.bands.iter().enumerate() {
            let size = if index == self.band { 6.0 } else { 4.5 };
            paint.circle(
                center(band),
                size,
                if band.enabled { curve } else { background },
                egui::Stroke::new(1.7_f32, if band.enabled { background } else { grid }),
            );
        }
        input.on_hover_text("Double-click a band to turn it on or off. Drag a band to adjust it.");
        for (index, band) in self.bands.iter_mut().enumerate() {
            if band.enabled || index == self.band {
                ui.push_id(index, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut band.enabled,
                            ["HP", "Bell 1", "Bell 2", "Bell 3", "LP"][index],
                        );
                        ui.add(
                            egui::DragValue::new(&mut band.hz)
                                .range(20.0..=max)
                                .suffix(" Hz"),
                        );
                        if band.kind == Filter::Bell {
                            ui.add(
                                egui::DragValue::new(&mut band.db)
                                    .range(-24.0..=24.0)
                                    .speed(0.1)
                                    .suffix(" dB"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut band.q)
                                    .range(0.10..=20.0)
                                    .speed(0.01)
                                    .fixed_decimals(2)
                                    .prefix("Q "),
                            );
                        }
                    })
                });
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Oversampling");
            egui::ComboBox::from_id_salt("oversampling")
                .selected_text(format!("{}×", self.oversampling))
                .width(65.0)
                .show_ui(ui, |ui| {
                    for value in [1, 2, 4, 8] {
                        ui.selectable_value(&mut self.oversampling, value, format!("{value}×"));
                    }
                })
                .response
                .on_hover_text("Process the EQ at a multiple of the sample rate.");
        });
        free_mix(ui, &mut self.mix.eq);
    }

    fn noise(&mut self, ui: &mut egui::Ui, rate: u32) {
        if self.profile_width > 0.0 {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.stage_noise, "Noise reduction");
                if ui.button("Clear profile").clicked() {
                    self.stage_noise = false;
                    self.profile_width = 0.0;
                }
            });
            if self.profile_width > 0.0 {
                ui.weak(format!(
                    "Profile {:.3}–{:.3} s",
                    self.profile_start,
                    self.profile_start + self.profile_width
                ));
            }
        }
        if self.profile_width == 0.0 {
            ui.label("Select a noise-only range in Sample View, then right-click and choose Use selection as noise profile.");
        }
        ui.add(
            egui::DragValue::new(&mut self.reduction)
                .range(0.0..=48.0)
                .speed(0.25)
                .prefix("Reduction ")
                .suffix(" dB"),
        );
        ui.add(
            egui::DragValue::new(&mut self.sensitivity)
                .range(0.1..=10.0)
                .speed(0.01)
                .fixed_decimals(2)
                .prefix("Sensitivity "),
        );
        if let Some((start, end)) = self.noise_profile(rate)
            && self
                .draft
                .as_ref()
                .is_some_and(|draft| end > draft.clip.frames() as u64 || end - start < 32)
        {
            ui.label("Choose a new noise profile for this edit.");
        }
    }

    fn dynamics(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.stage_dynamics, "Compressor");
        let before = self.compressor();
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::DragValue::new(&mut self.compressor_threshold)
                .range(-120.0..=0.0).speed(0.1).prefix("Threshold ").suffix(" dBFS"));
            ui.add(egui::DragValue::new(&mut self.ratio)
                .range(1.0..=20.0).speed(0.1).prefix("Ratio ").suffix(":1"));
            ui.add(egui::DragValue::new(&mut self.release)
                .range(1.0..=1000.0).prefix("Release ").suffix(" ms"));
            ui.checkbox(&mut self.auto_level, "Auto gain").on_hover_text(
                "Compensates for peak reduction from compression. The limiter still sets the output ceiling.",
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.limiter, "Limiter");
            ui.add_enabled(
                self.limiter,
                egui::DragValue::new(&mut self.squash)
                    .range(0.0..=30.0)
                    .speed(0.1)
                    .prefix("Limiter drive ")
                    .suffix(" dB"),
            );
        });
        if before != self.compressor() {
            self.stage_dynamics = true;
        }
        free_mix(ui, &mut self.mix.dynamics);
        if ui.button("Reset compressor").clicked() {
            self.restore_compressor(&default_compressor());
            self.stage_dynamics = false;
            self.mix.dynamics = false;
        }
    }

    fn macros(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.stage_macro, "Enable macro");
        let old_steps = self.macro_steps.clone();
        let labels = [
            "Normalize",
            "Gain",
            "High-pass",
            "Low-pass",
            "Parametric EQ",
            "Gate",
            "Trim silence",
            "Fade in",
            "Fade out",
            "Compressor",
            "Polarity",
        ];
        let defaults = [
            -1.0, 0.0, 40.0, 8000.0, 0.0, -60.0, -60.0, 0.0, 0.0, -12.0, 0.0,
        ];
        let mut move_item = None;
        let mut remove = None;
        let total = self.macro_steps.len();
        for (index, step) in self.macro_steps.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut step.enabled, labels[step.kind])
                        .on_hover_text("Include this effect in the macro");
                    if ui
                        .add_enabled(index > 0, egui::Button::new("Up").small())
                        .clicked()
                    {
                        move_item = Some((index, index - 1));
                    }
                    if ui
                        .add_enabled(index + 1 < total, egui::Button::new("Down").small())
                        .clicked()
                    {
                        move_item = Some((index, index + 1));
                    }
                    if ui.small_button("Remove").clicked() {
                        remove = Some(index);
                    }
                });
                ui.add_enabled_ui(step.enabled, |ui| {
                    if step.kind != 6 {
                        free_mix(ui, &mut step.free_mix);
                    }
                    ui.horizontal_wrapped(|ui| {
                        let value = match step.kind {
                            0 => Some(("Target ", " dBFS", -120.0..=0.0)),
                            1 => Some(("Gain ", " dB", -120.0..=30.0)),
                            2 | 3 => Some(("Cutoff ", " Hz", 20.0..=20_000.0)),
                            4 => Some(("Gain ", " dB", -24.0..=24.0)),
                            5 | 6 | 9 => Some(("Threshold ", " dBFS", -120.0..=0.0)),
                            _ => None,
                        };
                        if let Some((label, unit, range)) = value {
                            let speed = if matches!(step.kind, 2 | 3) { 2.0 } else { 0.1 };
                            ui.add(
                                egui::DragValue::new(&mut step.value)
                                    .range(range)
                                    .speed(speed)
                                    .prefix(label)
                                    .suffix(unit),
                            );
                        }
                        if matches!(step.kind, 7 | 8) {
                            ui.add(
                                egui::DragValue::new(&mut step.fade_ms)
                                    .range(0.0..=60_000.0)
                                    .speed(0.25)
                                    .prefix("Duration ")
                                    .suffix(" ms"),
                            )
                            .on_hover_text("0 ms uses the full sample");
                        }
                        if step.kind == 4 {
                            ui.add(
                                egui::DragValue::new(&mut step.frequency)
                                    .range(20.0..=20_000.0)
                                    .speed(2.0)
                                    .prefix("Frequency ")
                                    .suffix(" Hz"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut step.q)
                                    .range(0.1..=20.0)
                                    .speed(0.01)
                                    .fixed_decimals(2)
                                    .prefix("Q "),
                            );
                        }
                    });
                    if step.kind == 9 {
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::DragValue::new(&mut step.ratio)
                                    .range(1.0..=20.0)
                                    .speed(0.1)
                                    .prefix("Ratio ")
                                    .suffix(":1"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut step.release_ms)
                                    .range(1.0..=1000.0)
                                    .prefix("Release ")
                                    .suffix(" ms"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut step.squash)
                                    .range(0.0..=30.0)
                                    .prefix("Squash ")
                                    .suffix(" dB")
                                    .speed(0.1),
                            );
                            ui.checkbox(&mut step.limiter, "Limiter");
                            ui.checkbox(&mut step.auto, "Auto gain");
                        });
                    }
                });
                ui.separator();
            });
        }
        if let Some((a, b)) = move_item
            && b < self.macro_steps.len()
        {
            self.macro_steps.swap(a, b);
        }
        if let Some(index) = remove {
            self.macro_steps.remove(index);
        }
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("macro-effect")
                .selected_text(labels[self.macro_kind])
                .show_ui(ui, |ui| {
                    for (kind, label) in labels.into_iter().enumerate() {
                        ui.selectable_value(&mut self.macro_kind, kind, label);
                    }
                });
            if ui.button("Add effect").clicked() {
                self.macro_steps.push(MacroStep {
                    kind: self.macro_kind,
                    value: defaults[self.macro_kind],
                    ..MacroStep::default()
                });
            }
        });
        if old_steps != self.macro_steps {
            self.stage_macro = self.macro_steps.iter().any(|step| step.enabled);
        }
    }

    fn version_folder(&mut self, ui: &mut egui::Ui) {
        if ui
            .button("Versions folder…")
            .on_hover_text(
                self.version_folder
                    .as_ref()
                    .unwrap_or(&self.default_versions)
                    .display()
                    .to_string(),
            )
            .clicked()
            && let Some(folder) = rfd::FileDialog::new().pick_folder()
        {
            self.version_folder = Some(folder);
        }
    }
}

fn envelope_range(index: usize) -> (f32, f32) {
    match index {
        1 => (-1.0, 1.0),
        3 => (0.0, 1.0),
        _ => (0.0, 2.0),
    }
}

fn envelope_color(index: usize, dark: bool) -> egui::Color32 {
    let (r, g, b) = if dark {
        [
            (94, 225, 233),
            (255, 139, 190),
            (177, 154, 255),
            (193, 225, 97),
        ][index]
    } else {
        [(0, 109, 136), (169, 30, 104), (95, 55, 187), (76, 110, 0)][index]
    };
    egui::Color32::from_rgb(r, g, b)
}

fn envelope_path(
    points: &[EnvelopePoint],
    range: (f32, f32),
    pos: impl Fn(&EnvelopePoint) -> egui::Pos2,
) -> Vec<egui::Pos2> {
    points
        .windows(2)
        .flat_map(|pair| {
            (0..=24).map(move |step| {
                let phase = step as f32 / 24.0;
                EnvelopePoint {
                    position: pair[0].position + phase * (pair[1].position - pair[0].position),
                    value: envelope_segment(pair[0], pair[1], phase, range),
                    bend: 0.0,
                }
            })
        })
        .map(|point| pos(&point))
        .collect()
}

fn free_mix(ui: &mut egui::Ui, enabled: &mut bool) {
    ui.checkbox(enabled, "Free envelope · Dry/Wet")
        .on_hover_text(
            "Use the Free curve from Envelopes. Its bottom is dry and its top is fully wet.",
        );
}

fn execute(db: &Catalog, journal: &mut Journal, sequence: u64, work: Work) -> Result<Done> {
    match work {
        Work::Checkpoint(draft) => {
            journal.checkpoint(sequence, *draft)?;
            Ok(Done::Checkpointed)
        }
        Work::ClearCheckpoint => {
            journal.clear(sequence)?;
            Ok(Done::Checkpointed)
        }
        Work::ListDrafts => Ok(Done::DraftChoices(journal.choices()?)),
        Work::DiscardDraft(id) => {
            journal.discard(&id)?;
            Ok(Done::DraftChoices(journal.choices()?))
        }
        Work::Flush(done) => {
            let _ = done.send(());
            Ok(Done::Checkpointed)
        }
        Work::RestoreDraft(id) => {
            let result = (|| {
                let recovered = journal.restore(sequence, &id)?;
                let crossfade = recovered
                    .recipe
                    .applied_crossfade
                    .map(|ms| loop_audition(db, &recovered.clip, ms, false))
                    .transpose()?
                    .flatten();
                let wave = waveform(
                    crossfade
                        .as_ref()
                        .map_or(&recovered.clip, |fade| &fade.clip),
                    None,
                );
                let file = recovered
                    .stored_pcm
                    .then(|| working_file(db, &recovered.clip))
                    .transpose()?;
                Ok(Done::Restored {
                    draft: Snapshot {
                        clip: Arc::new(recovered.clip),
                        file,
                        crossfade,
                        edits: recovered.edits,
                    },
                    wave,
                    source: recovered.source,
                    recipe: Box::new(recovered.recipe),
                    output: recovered.output,
                    position: recovered.position,
                    changed_source: recovered.changed_source,
                })
            })();
            if result.is_err() {
                journal.abandon(sequence);
            }
            result
        }
        Work::Load(source, selection) => {
            let (clip, region) =
                Clip::load_for_edit(&source, selection.map(|(start, end)| start..end))?;
            let wave = waveform(&clip, None);
            let draft = if let Some(range) = &region {
                let (start, end) = (range.start, range.end);
                let file = working_file(db, &clip)?;
                let edits =
                    vec![json!({"operation":"Edit selected range","source_range":[start,end]})];
                Snapshot {
                    clip: Arc::new(clip),
                    file: Some(file),
                    crossfade: None,
                    edits: Arc::new(edits),
                }
            } else {
                Snapshot::new(clip)
            };
            Ok(Done::Loaded(draft, wave, region.is_some()))
        }
        Work::View(clip, range, preview) => Ok(Done::Viewed(waveform(&clip, range), preview)),
        Work::Spectrum(clip, preview) => Ok(Done::Spectrum(spectrum(&clip), preview)),
        Work::Edit(draft, clipboard, selection, edit, smooth) => {
            let selected = checked_range(&draft.clip, selection)?;
            let mut clip = (*draft.clip).clone();
            let original_frames = clip.frames();
            let selected_clip = if matches!(edit, Edit::Copy | Edit::Cut) {
                let mut copy = clip.clone();
                copy.crop(selected.clone());
                copy.validate()?;
                Some(Arc::new(copy))
            } else {
                None
            };
            if matches!(edit, Edit::Copy) {
                return Ok(Done::Edited(None, None, selected_clip, false, Commit::None));
            }
            match &edit {
                Edit::Cut | Edit::Delete => {
                    clip.delete(selected.clone());
                    if smooth && clip.frames() >= 2 {
                        smooth_join(&mut clip, selected.start);
                    }
                }
                Edit::Paste => {
                    let take = clipboard
                        .as_deref()
                        .ok_or("Audio clipboard is empty")?
                        .clone();
                    let at = selection.map_or(0, |(start, _)| start as usize);
                    let before = clip.frames();
                    clip.insert(at, take)?;
                    let inserted = clip.frames() - before;
                    if smooth {
                        smooth_join(&mut clip, at);
                        smooth_join(&mut clip, at + inserted);
                    }
                }
                Edit::Crop => clip.crop(selected),
                Edit::Reverse => clip.reverse(selected),
                Edit::Effect(effect) => clip.apply(selected, effect)?,
                Edit::Channels(channels) => clip.convert(*channels, clip.rate)?,
                Edit::Loop => {
                    if selected.len() < 4 {
                        return Err("Loop requires at least four source frames".into());
                    }
                    clip.markers.forward_loop = Some((selected.start as u64, selected.end as u64));
                }
                Edit::ClearLoop => clip.markers.forward_loop = None,
                Edit::Crossfade(_) => {}
                Edit::AddCue(frame, label) => {
                    let id = clip
                        .markers
                        .cues
                        .iter()
                        .map(|cue| cue.id)
                        .max()
                        .unwrap_or(0)
                        .checked_add(1)
                        .ok_or("No cue id available")?;
                    let frame = (*frame).min(clip.frames() as u64 - 1);
                    clip.markers.cues.push(Cue {
                        id,
                        frame,
                        label: Some(label.clone()),
                    });
                }
                Edit::ChangeCue(id, replacement) => {
                    if let Some((frame, label)) = replacement {
                        if let Some(cue) = clip.markers.cues.iter_mut().find(|cue| cue.id == *id) {
                            cue.frame = *frame;
                            cue.label = Some(label.clone());
                        }
                    } else {
                        clip.markers.cues.retain(|cue| cue.id != *id);
                    }
                }
                Edit::Copy => unreachable!(),
            }
            let changed_time = clip.frames() != original_frames;
            if matches!(edit, Edit::Effect(Effect::TrimSilence(_))) && !changed_time {
                return Ok(Done::Edited(None, None, None, false, Commit::None));
            }
            let crossfade = match &edit {
                Edit::Crossfade(ms) => loop_audition(db, &clip, *ms, true)?,
                Edit::ClearLoop => None,
                _ => draft
                    .crossfade
                    .as_ref()
                    .map(|fade| loop_audition(db, &clip, fade.ms, false))
                    .transpose()?
                    .flatten(),
            };
            let wave = waveform(crossfade.as_ref().map_or(&clip, |fade| &fade.clip), None);
            let file = working_file(db, &clip)?;
            let mut edits = (*draft.edits).clone();
            edits.push(json!({"operation":edit.name(),"parameters":format!("{edit:?}"),"source_range":selection}));
            let snapshot = Snapshot {
                clip: Arc::new(clip),
                file: Some(file),
                crossfade,
                edits: Arc::new(edits),
            };
            Ok(Done::Edited(
                Some(snapshot),
                Some(Box::new(wave)),
                selected_clip,
                changed_time,
                edit.commit(),
            ))
        }
        Work::Preview(clip, recipe, output) => {
            let mut clip = (*clip).clone();
            render_recipe(&mut clip, None, &recipe, output)?;
            let file = working_file(db, &clip)?;
            Ok(Done::Rendered(Box::new(Rendered {
                recipe: *recipe,
                output,
                wave: waveform(&clip, None),
                clip: Arc::new(clip),
                file,
            })))
        }
        Work::Save {
            snapshot,
            source,
            target,
            range,
            output,
            recipe,
            rendered,
            version,
            drag,
        } => {
            let clip = if let Some(rendered) = rendered {
                rendered
            } else {
                let mut clip = (*snapshot.clip).clone();
                render_recipe(&mut clip, range, &recipe, output)?;
                Arc::new(clip)
            };
            let recipe: Value = json!({"operations":*snapshot.edits,"render":format!("{recipe:?}"),"rate":clip.rate,
                "channels":clip.channels,"encoding":format!("{:?}",output.encoding),"bpm":output.bpm,
                "midi":output.midi,"loop":clip.markers.forward_loop});
            let path = if version {
                db.save_version(&source, &target, &clip, output.encoding, &recipe)?
            } else if drag {
                std::fs::create_dir_all(&target)?;
                let name = source
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("sample");
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_millis();
                let path = target.join(format!("{name}_{stamp}.wav"));
                save_wav(&path, &clip, output.encoding)?;
                path
            } else {
                save_wav(&target, &clip, output.encoding)?;
                target
            };
            if !drag {
                let _ = journal.clear(sequence);
            }
            Ok(Done::Saved(path, version, drag))
        }
    }
}

fn loop_audition(db: &Catalog, dry: &Clip, ms: f32, strict: bool) -> Result<Option<LoopCrossfade>> {
    let Some((start, end)) = dry.markers.forward_loop else {
        return Ok(None);
    };
    let duration = if strict {
        ms
    } else {
        ms.min(crossfade_limit(dry.rate, start, end))
    };
    if (duration * dry.rate as f32 / 1000.0).round() < 1.0 {
        return Ok(None);
    }
    let mut clip = dry.clone();
    let Some(head) = clip.blend_loop_tail(duration)? else {
        return Ok(None);
    };
    let file = working_file(db, &clip)?;
    Ok(Some(LoopCrossfade {
        ms,
        file,
        clip: Arc::new(clip),
        repeat_from: head.end as u64,
    }))
}

fn crossfade_limit(rate: u32, start: u64, end: u64) -> f32 {
    ((end - start) / 4) as f32 * 1000.0 / rate as f32
}

fn working_file(db: &Catalog, clip: &Clip) -> Result<Arc<tempfile::NamedTempFile>> {
    let root = db
        .path()
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::Builder::new()
        .prefix(".vasilka-edit-")
        .suffix(".wav")
        .tempfile_in(root)?;
    clip.write_wav(file.as_file_mut(), Encoding::Float32)?;
    Ok(Arc::new(file))
}

fn render_recipe(
    clip: &mut Clip,
    range: Option<(u64, u64)>,
    recipe: &RenderRecipe,
    output: Output,
) -> Result<()> {
    let mut selection = range
        .map(|span| checked_range(clip, Some(span)))
        .transpose()?;
    if recipe.dc {
        clip.apply(0..clip.frames(), &Effect::Dc)?;
    }
    if let Some(profile) = &recipe.noise {
        let start = (profile.start * f64::from(clip.rate)).round() as usize;
        let end = start
            .saturating_add((profile.width * f64::from(clip.rate)).round() as usize)
            .min(clip.frames());
        clip.apply(
            0..clip.frames(),
            &Effect::Noise {
                profile: start..end,
                reduction: profile.reduction,
                sensitivity: profile.sensitivity,
            },
        )?;
    }
    if !recipe.filters.is_empty() {
        clip.apply_with_mix(
            0..clip.frames(),
            &Effect::Eq(recipe.filters.clone(), recipe.oversampling),
            mix_curve(recipe.mix.eq, &recipe.free),
        )?;
    }
    if recipe.envelopes.iter().any(|curve| !curve.is_empty()) {
        clip.apply(
            0..clip.frames(),
            &Effect::Envelopes(recipe.envelopes.clone()),
        )?;
    }
    let crop = recipe
        .crop
        .map(|crop| crop.ok_or("Choose a crop range"))
        .transpose()?;
    if let Some(crop) = crop {
        let mut cut = checked_range(clip, Some(crop))?;
        if recipe.snap_zero {
            let nearest = |frame: usize| {
                let radius = (clip.rate / 50) as usize;
                (frame.saturating_sub(radius)..=frame.saturating_add(radius).min(clip.frames()))
                    .filter(|&at| shared_crossing(clip, at))
                    .min_by_key(|&at| frame.abs_diff(at))
                    .ok_or("No shared zero crossing near crop boundary")
            };
            cut = nearest(cut.start)?..nearest(cut.end)?;
            if cut.len() < 2 {
                return Err("Crop needs at least two source frames".into());
            }
        }
        if let Some(span) = &mut selection {
            let map = |at: usize| at.clamp(cut.start, cut.end) - cut.start;
            *span = map(span.start)..map(span.end);
        }
        clip.crop(cut);
    }
    if recipe.gain != 0.0 {
        clip.apply(0..clip.frames(), &Effect::Gain(recipe.gain))?;
    }
    if let Some((fade_in, fade_out)) = recipe.fades {
        let edge = |ms: f32| ((ms * clip.rate as f32 / 1000.0).round() as usize).min(clip.frames());
        let (first, last) = (edge(fade_in), edge(fade_out));
        if first > 0 {
            clip.apply(0..first, &Effect::FadeIn)?;
        }
        if last > 0 {
            clip.apply(clip.frames() - last..clip.frames(), &Effect::FadeOut)?;
        }
    }
    if let Some(dynamics) = &recipe.dynamics {
        clip.apply_with_mix(
            0..clip.frames(),
            &dynamics.effect(1),
            mix_curve(recipe.mix.dynamics, &recipe.free),
        )?;
    }
    for step in recipe.macro_steps.iter().filter(|step| step.enabled) {
        let length = clip.frames();
        let count = ((step.fade_ms * clip.rate as f32 / 1000.0).round() as usize).clamp(1, length);
        let range = match step.kind {
            7 if step.fade_ms > 0.0 => 0..count,
            8 if step.fade_ms > 0.0 => length - count..length,
            _ => 0..length,
        };
        let effect = step.effect(4);
        if let Effect::TrimSilence(db) = effect {
            if let Some(cut) = clip.trim_silence_range(range, db) {
                if let Some(span) = &mut selection {
                    let map = |at: usize| at.clamp(cut.start, cut.end) - cut.start;
                    *span = map(span.start)..map(span.end);
                }
                clip.crop(cut);
            }
        } else {
            clip.apply_with_mix(range, &effect, mix_curve(step.free_mix, &recipe.free))?;
        }
    }
    if let Some((start, end)) = clip.markers.forward_loop
        && let Some(overlap) = recipe.crossfade.or(recipe.applied_crossfade)
    {
        let crossfade = overlap.min(crossfade_limit(clip.rate, start, end));
        let before = clip.frames();
        let start = clip.markers.forward_loop.map(|(start, _)| start as usize);
        clip.loop_crossfade(crossfade)?;
        if let (Some(span), Some(start)) = (&mut selection, start) {
            let removed = before - clip.frames();
            let map = |at: usize| at - at.saturating_sub(start).min(removed);
            *span = map(span.start)..map(span.end);
        }
    }
    let source_rate = clip.rate;
    clip.markers.unity_midi = output.midi;
    let rate = if output.rate == 0 {
        clip.rate
    } else {
        output.rate
    };
    let channels = if output.channels == 0 {
        clip.channels
    } else {
        output.channels
    };
    clip.convert(channels, rate)?;
    if let Some(target_db) = recipe.normalize {
        clip.apply(0..clip.frames(), &Effect::Normalize(target_db))?;
    }
    if let Some(span) = selection {
        let map = |frame: usize| {
            (frame as f64 * f64::from(rate) / f64::from(source_rate))
                .round()
                .min(clip.frames() as f64) as usize
        };
        let rendered = map(span.start)..map(span.end);
        if rendered.len() < 2 {
            return Err("Selection contains fewer than two frames after rendering".into());
        }
        clip.crop(rendered);
    }
    Ok(())
}

fn checked_range(clip: &Clip, selection: Option<(u64, u64)>) -> Result<Range<usize>> {
    let (a, b) = selection.unwrap_or((0, clip.frames() as u64));
    if a >= b || b > clip.frames() as u64 {
        return Err("Sample range is outside the working audio".into());
    }
    Ok(a as usize..b as usize)
}

fn smooth_join(clip: &mut Clip, at: usize) {
    let count = (clip.rate as usize / 1000).min(at).min(clip.frames() - at);
    for n in 0..count {
        let gain = (count - n - 1) as f32 / count as f32;
        let before = (at - count + n) * clip.channels;
        let after = (at + count - 1 - n) * clip.channels;
        for index in 0..clip.channels {
            clip.data[before + index] *= gain;
            clip.data[after + index] *= gain;
        }
    }
}

fn waveform(clip: &Clip, view: Option<(u64, u64)>) -> Wave {
    let frames = clip.frames() as u64;
    let (first, end) = view
        .filter(|&(start, end)| start < end && end <= frames)
        .unwrap_or((0, frames));
    let step = (end - first).div_ceil(4096).max(1);
    let channels = clip.channels;
    let start = first as usize * channels;
    let finish = end as usize * channels;
    let mut bins = Vec::with_capacity((end - first).div_ceil(step) as usize * channels);
    for block in clip.data[start..finish].chunks(step as usize * channels) {
        for channel in 0..channels {
            let extremes = block
                .iter()
                .skip(channel)
                .step_by(channels)
                .fold([f32::INFINITY, f32::NEG_INFINITY], |[a, b], &x| {
                    [a.min(x), b.max(x)]
                });
            bins.push(extremes);
        }
    }
    Wave {
        rate: Some(clip.rate),
        markers: clip.markers.clone(),
        frames,
        channels,
        first,
        step,
        bins,
        notice: None,
    }
}

fn spectrum(clip: &Clip) -> egui::ColorImage {
    let (width, height) = (1000, 128);
    let matrix = vasilka_media::spectrum(clip, width, height);
    let pixels = matrix
        .into_iter()
        .map(|value| {
            let v = value.clamp(0.0, 1.0);
            let r = (v * v * 255.0) as u8;
            let g = (v.powf(1.6) * 200.0) as u8;
            let b = (20.0 + v.sqrt() * 145.0) as u8;
            egui::Color32::from_rgb(r, g, b)
        })
        .collect();
    egui::ColorImage::new([width, height], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vasilka_media::WaveMarkers;

    #[test]
    fn loop_start_field_updates_the_waveform_while_dragging() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("catalog.sqlite");
        Catalog::new(&db_path).initialize().unwrap();
        let source = directory.path().join("loop.wav");
        save_wav(
            &source,
            &Clip {
                data: vec![0.1; 8000],
                rate: 8000,
                channels: 1,
                markers: WaveMarkers {
                    forward_loop: Some((0, 8000)),
                    ..Default::default()
                },
            },
            Encoding::Float32,
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::spawn(db_path, &ctx);
        editor.load(source);
        wait_for_edit(&mut editor);
        editor.select_tab(Tab::Loop);
        let frame = |editor: &mut Editor, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320.0, 660.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.show(ui, None, 0, false, crate::catalog::Toolbar::default());
                    });
                },
            )
        };
        frame(&mut editor, Vec::new());
        let output = frame(&mut editor, Vec::new());
        let from = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text() == "0.000000 s" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("loop start field");
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let to = from + egui::vec2(95.0, 0.0);
        frame(&mut editor, vec![egui::Event::PointerMoved(from)]);
        frame(&mut editor, vec![press(from, true)]);
        frame(&mut editor, vec![egui::Event::PointerMoved(to)]);
        let (start, end) = editor
            .pending_loop()
            .expect("drag should reveal updated bounds");
        assert!(start > 0 && end == 8000);
        assert!(
            !editor.busy,
            "editing fields should not launch a render on every drag frame"
        );
        frame(&mut editor, vec![press(to, false)]);
        wait_for_edit(&mut editor);
        assert_eq!(editor.pending_loop(), None);
        assert_eq!(
            editor.draft.as_ref().unwrap().clip.markers.forward_loop,
            Some((start, end))
        );
    }

    #[test]
    fn clearing_applied_crossfade_restores_dry_pcm_and_preserves_later_edits() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("catalog.sqlite");
        Catalog::new(&db_path).initialize().unwrap();
        let source = directory.path().join("loop.wav");
        let clip = Clip {
            data: (0..256).map(|frame| frame as f32 * 0.002).collect(),
            rate: 8000,
            channels: 1,
            markers: WaveMarkers::default(),
        };
        save_wav(&source, &clip, Encoding::Float32).unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::spawn(db_path, &ctx);
        editor.load(source);
        wait_for_edit(&mut editor);
        editor.loop_bounds(20, 200);
        assert_eq!(editor.pending_loop(), Some((20, 200)));
        wait_for_edit(&mut editor);
        assert_eq!(editor.pending_loop(), None);
        editor.edit(Edit::Crossfade(4.0), None);
        wait_for_edit(&mut editor);
        let draft = editor.draft.as_ref().unwrap();
        assert_eq!(draft.clip.data, clip.data);
        assert_eq!(draft.audible().frames(), 256);
        assert_ne!(draft.audible().data, clip.data);
        assert_eq!(draft.crossfade.as_ref().unwrap().repeat_from, 52);
        let mut exported = (*draft.clip).clone();
        render_recipe(&mut exported, None, &editor.recipe(), editor.output()).unwrap();
        assert_eq!(exported.frames(), 224);
        assert_eq!(exported.markers.forward_loop, Some((20, 168)));
        editor.edit(Edit::AddCue(180, "Keep".into()), None);
        wait_for_edit(&mut editor);
        editor.edit(Edit::ClearLoop, None);
        wait_for_edit(&mut editor);
        let cleared = editor.draft.as_ref().unwrap();
        assert_eq!(cleared.clip.data, clip.data);
        assert_eq!(cleared.audible().data, clip.data);
        assert_eq!(cleared.clip.markers.forward_loop, None);
        assert_eq!(cleared.clip.markers.cues[0].frame, 180);
        assert!(editor.recipe().applied_crossfade.is_none());
        let mut exported = (*cleared.clip).clone();
        render_recipe(&mut exported, None, &editor.recipe(), editor.output()).unwrap();
        assert_eq!(exported.data, clip.data);
    }

    #[test]
    fn preview_and_quick_save_share_the_current_dynamics_and_wet_envelope() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("catalog.sqlite");
        let catalog = Catalog::new(&db_path);
        catalog.initialize().unwrap();
        let source = directory.path().join("dynamics.wav");
        let clip = Clip {
            data: vec![0.55; 512],
            rate: 8000,
            channels: 1,
            markers: WaveMarkers::default(),
        };
        save_wav(&source, &clip, Encoding::Float32).unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::spawn(db_path, &ctx);
        editor.load(source.clone());
        wait_for_edit(&mut editor);
        editor.stage_dynamics = true;
        editor.auto_level = false;
        editor.limiter = false;
        editor.encoding = Encoding::Float32;
        editor.compressor_threshold = -20.0;
        editor.mix.dynamics = true;
        editor.free = vec![
            EnvelopePoint {
                position: 0.0,
                value: 0.0,
                bend: 0.0,
            },
            EnvelopePoint {
                position: 1.0,
                value: 1.0,
                bend: 0.0,
            },
        ];
        assert!(!editor.start_preview(editor.recipe(), editor.output()));
        wait_for_edit(&mut editor);
        let first = editor.rendered.as_ref().unwrap().clip.data.clone();
        assert_eq!(first[0], clip.data[0]);
        assert!(first[511] < 0.2);
        assert_eq!(editor.preview_wave().unwrap().bins[511], [first[511]; 2]);
        assert!(editor.release());
        assert!(editor.preview_wave().is_none());
        assert!(editor.start_preview(editor.recipe(), editor.output()));
        assert_eq!(editor.preview_wave().unwrap().bins[511], [first[511]; 2]);
        editor.compressor_threshold = -30.0;
        assert!(!editor.start_preview(editor.recipe(), editor.output()));
        wait_for_edit(&mut editor);
        let current = editor.rendered.as_ref().unwrap().clip.data.clone();
        assert!(current[511] < first[511]);
        assert_eq!(editor.preview_wave().unwrap().bins[511], [current[511]; 2]);
        assert_eq!(editor.draft.as_ref().unwrap().clip.data, clip.data);
        assert!(editor.save_version());
        wait_for_edit(&mut editor);
        let version = catalog.versions(&source).unwrap().remove(0);
        let saved = Clip::load(&version.path).unwrap();
        assert_eq!(saved.data, current);
        assert!(!editor.dirty());
        editor.save(directory.path().join("drag"), None, false, true);
        wait_for_edit(&mut editor);
        let dragged = Clip::load(editor.drag_file.as_ref().unwrap()).unwrap();
        assert_eq!(dragged.data, current);
        editor.save(directory.path().join("drag"), Some((12, 72)), false, true);
        wait_for_edit(&mut editor);
        let selected = Clip::load(editor.drag_file.as_ref().unwrap()).unwrap();
        assert_eq!(selected.data, current[12..72]);
        assert!(!editor.dirty());
    }

    #[test]
    fn fx_preview_wave_uses_each_rendered_effect_and_output_format() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("catalog.sqlite");
        Catalog::new(&db_path).initialize().unwrap();
        let source = directory.path().join("effects.wav");
        let clip = Clip {
            data: (0..4096)
                .map(|frame| 0.1 + (std::f32::consts::TAU * frame as f32 / 16.0).sin() * 0.35)
                .collect(),
            rate: 8000,
            channels: 1,
            markers: WaveMarkers {
                forward_loop: Some((256, 3584)),
                ..Default::default()
            },
        };
        save_wav(&source, &clip, Encoding::Float32).unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::spawn(db_path, &ctx);
        editor.load(source);
        wait_for_edit(&mut editor);
        let original = waveform(&clip, None);
        let mut output = editor.output();
        output.rate = 16000;
        output.channels = 2;
        let recipes: [(Tab, RenderRecipe); 6] = [
            (
                Tab::Tools,
                RenderRecipe {
                    dc: true,
                    ..Default::default()
                },
            ),
            (
                Tab::Crop,
                RenderRecipe {
                    crop: Some(Some((64, 3072))),
                    gain: -4.0,
                    ..Default::default()
                },
            ),
            (
                Tab::Loop,
                RenderRecipe {
                    fades: Some((12.0, 7.0)),
                    crossfade: Some(4.0),
                    ..Default::default()
                },
            ),
            (
                Tab::Eq,
                RenderRecipe {
                    filters: vec![Band {
                        enabled: true,
                        kind: Filter::Bell,
                        hz: 500.0,
                        db: -12.0,
                        q: 1.0,
                    }],
                    oversampling: 1,
                    ..Default::default()
                },
            ),
            (
                Tab::Macro,
                RenderRecipe {
                    macro_steps: vec![MacroStep {
                        kind: 1,
                        value: -7.0,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ),
            (
                Tab::Envelopes,
                RenderRecipe {
                    envelopes: [
                        vec![EnvelopePoint {
                            position: 0.0,
                            value: 0.5,
                            bend: 0.0,
                        }],
                        Vec::new(),
                        Vec::new(),
                    ],
                    ..Default::default()
                },
            ),
        ];
        for (tab, recipe) in recipes {
            editor.select_tab(tab);
            assert!(!editor.start_preview(recipe, output));
            wait_for_edit(&mut editor);
            let name = tab.control().1;
            let rendered = &editor.rendered.as_ref().unwrap().clip;
            let wave = editor.preview_wave().unwrap();
            assert_eq!(wave.bins, waveform(rendered, None).bins, "{name}");
            assert_ne!(wave.bins, original.bins, "{name}");
            assert_eq!((wave.rate, wave.channels), (Some(16000), 2), "{name}");
            assert_eq!(wave.frames, rendered.frames() as u64, "{name}");
            assert!(editor.release());
        }
    }

    #[test]
    fn preview_processes_the_waveform_noise_profile() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("catalog.sqlite");
        Catalog::new(&db_path).initialize().unwrap();
        let source = directory.path().join("noise.wav");
        let clip = Clip {
            data: (0..4096)
                .map(|i| (std::f32::consts::TAU * i as f32 / 16.0).sin() * 0.1)
                .collect(),
            rate: 8000,
            channels: 1,
            markers: Default::default(),
        };
        save_wav(&source, &clip, Encoding::Float32).unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::spawn(db_path, &ctx);
        editor.load(source);
        wait_for_edit(&mut editor);
        editor.select_tab(Tab::Noise);
        editor.use_noise_profile(256, 1280, clip.rate);
        assert_eq!(editor.noise_profile(8000), Some((256, 1280)));
        assert!(!editor.start_preview(editor.recipe(), editor.output()));
        wait_for_edit(&mut editor);
        let rendered = &editor.rendered.as_ref().unwrap().clip;
        let power = |data: &[f32]| {
            data[1536..3584]
                .iter()
                .map(|value| value * value)
                .sum::<f32>()
        };
        assert!(power(&rendered.data) < power(&clip.data) * 0.7);
        assert_eq!(
            editor.preview_wave().unwrap().bins,
            waveform(rendered, None).bins
        );
        assert_ne!(
            editor.preview_wave().unwrap().bins,
            waveform(&clip, None).bins
        );
        assert!(editor.dirty());
        editor.reset();
        assert!(!editor.dirty());
    }

    fn wait_for_edit(editor: &mut Editor) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while editor.busy {
            for update in editor.poll() {
                if let Update::Error(error) = update {
                    panic!("{error}");
                }
            }
            assert!(Instant::now() < deadline, "editor operation timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn editor_recovers_an_interrupted_working_draft_with_its_selection() {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("catalog.sqlite");
        Catalog::new(&db_path).initialize().unwrap();
        let source = directory.path().join("loop.wav");
        let clip = Clip {
            data: (0..100).map(|frame| frame as f32 * 0.006).collect(),
            rate: 48000,
            channels: 1,
            markers: WaveMarkers::default(),
        };
        save_wav(&source, &clip, Encoding::Float32).unwrap();
        let original = std::fs::read(&source).unwrap();
        let ctx = egui::Context::default();
        let wait = |editor: &mut Editor, until: &dyn Fn(&Editor) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !until(editor) {
                for update in editor.poll() {
                    if let Update::Error(error) = update {
                        panic!("{error}");
                    }
                }
                assert!(Instant::now() < deadline, "editor operation timed out");
                thread::sleep(Duration::from_millis(5));
            }
        };

        let mut editor = Editor::spawn(db_path.clone(), &ctx);
        editor.load(source.clone());
        wait(&mut editor, &|e| !e.busy);
        editor.edit(Edit::Reverse, None);
        wait(&mut editor, &|e| !e.busy);
        assert!(editor.dirty());
        editor.checkpoint(Some((10, 55)), 22, &ctx);
        editor.flush_recovery();
        drop(editor);

        let mut restarted = Editor::spawn(db_path, &ctx);
        wait(&mut restarted, &|e| {
            if e.recovery_choices.is_empty() {
                e.refresh_recovery();
                return false;
            }
            true
        });
        restarted.recover_draft(restarted.recovery_choices[0].id.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some((path, selection, cursor)) =
                restarted
                    .poll()
                    .into_iter()
                    .find_map(|update| match update {
                        Update::Recovered(path, _, selection, cursor, false) => {
                            Some((path, selection, cursor))
                        }
                        Update::Error(error) => panic!("{error}"),
                        _ => None,
                    })
            {
                assert_eq!(
                    (path, selection, cursor),
                    (source.clone(), Some((10, 55)), 22)
                );
                break;
            }
            assert!(Instant::now() < deadline, "draft recovery timed out");
            thread::sleep(Duration::from_millis(5));
        }
        let expected = clip.data.into_iter().rev().collect::<Vec<_>>();
        assert_eq!(restarted.draft.as_ref().unwrap().clip.data, expected);
        assert!(restarted.dirty());
        restarted.reset();
        restarted.flush_recovery();
        assert_eq!(std::fs::read(source).unwrap(), original);
    }

    #[test]
    fn recipe_crops_after_envelopes_and_normalizes_after_output_conversion() {
        let mut clip = Clip {
            data: (0..12).map(|n| 0.02 * (n as f32 + 1.0)).collect(),
            rate: 48000,
            channels: 1,
            markers: WaveMarkers {
                forward_loop: Some((3, 8)),
                unity_midi: None,
                cues: vec![Cue {
                    id: 1,
                    frame: 5,
                    label: Some("transition".into()),
                }],
            },
        };
        let recipe = RenderRecipe {
            crop: Some(Some((2, 10))),
            gain: 3.0,
            normalize: Some(-1.0),
            envelopes: [
                vec![
                    EnvelopePoint {
                        position: 0.0,
                        value: 0.3,
                        bend: 0.0,
                    },
                    EnvelopePoint {
                        position: 1.0,
                        value: 1.0,
                        bend: 0.0,
                    },
                ],
                Vec::new(),
                Vec::new(),
            ],
            ..Default::default()
        };
        let output = Output {
            encoding: Encoding::Pcm24,
            rate: 48000,
            channels: 2,
            midi: Some(48),
            bpm: None,
        };
        let mut whole = clip.clone();
        render_recipe(&mut whole, None, &recipe, output).unwrap();
        render_recipe(&mut clip, Some((1, 9)), &recipe, output).unwrap();
        assert_eq!((clip.frames(), clip.channels), (7, 2));
        assert_eq!(clip.markers.forward_loop, Some((1, 6)));
        assert_eq!(clip.markers.cues[0].frame, 3);
        assert_eq!(clip.markers.unity_midi, Some(48));
        assert_eq!(clip.data, whole.data[..14]);
        let peak = whole
            .data
            .iter()
            .map(|value| value.abs())
            .fold(0.0_f32, f32::max);
        assert!((peak - 10.0_f32.powf(-0.05)).abs() < 1e-6);
    }

    #[test]
    fn selection_export_maps_through_loop_overlap_and_resampling() {
        let original = Clip {
            data: (0..100).map(|frame| frame as f32 * 0.008).collect(),
            rate: 8000,
            channels: 1,
            markers: vasilka_media::WaveMarkers {
                forward_loop: Some((20, 80)),
                cues: vec![Cue {
                    id: 1,
                    frame: 50,
                    label: Some("middle".into()),
                }],
                ..Default::default()
            },
        };
        let recipe = RenderRecipe {
            crossfade: Some(1.0),
            ..Default::default()
        };
        let output = Output {
            encoding: Encoding::Pcm24,
            rate: 16000,
            channels: 1,
            midi: None,
            bpm: None,
        };
        let mut whole = original.clone();
        let mut selection = original;
        render_recipe(&mut whole, None, &recipe, output).unwrap();
        render_recipe(&mut selection, Some((24, 86)), &recipe, output).unwrap();
        assert_eq!(selection.data, whole.data[40..156]);
        assert_eq!(selection.markers.forward_loop, Some((0, 104)));
        assert_eq!(selection.markers.cues[0].frame, 44);
    }
}
