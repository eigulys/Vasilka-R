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
use vasilka_catalog::{Catalog, Result, Version, save_wav};
use vasilka_media::{
    Band, Clip, Cue, Effect, Encoding, EnvelopePoint, Envelopes, Filter, envelope_segment,
    response_db, shared_crossing,
};

use crate::catalog::Wave;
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
    Macro(Vec<MacroStep>),
    Render(Box<RenderRecipe>, Output),
    CropLevel {
        crop: bool,
        gain: f32,
        normalize: bool,
        target_db: f32,
        dc: bool,
    },
    Channels(usize),
    Loop,
    ClearLoop,
    Crossfade(f32),
    FadeEdges(f32, f32),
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
            Self::Effect(effect) => effect_name(effect),
            Self::Macro(_) => "Macro",
            Self::Render(..) => "Render recipe",
            Self::CropLevel { .. } => "Crop & level",
            Self::Channels(_) => "Convert channels",
            Self::Loop => "Set loop",
            Self::ClearLoop => "Clear loop",
            Self::Crossfade(_) => "Loop crossfade",
            Self::FadeEdges(..) => "Fade edges",
            Self::AddCue(..) | Self::ChangeCue(..) => "Cue",
        }
    }

    fn needs_selection(&self) -> bool {
        matches!(
            self,
            Self::Cut
                | Self::Copy
                | Self::Delete
                | Self::Crop
                | Self::Effect(Effect::Silence)
                | Self::CropLevel { crop: true, .. }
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
    value: f32,
    frequency: f32,
    q: f32,
    ratio: f32,
    release_ms: f32,
    squash: f32,
    limiter: bool,
    auto: bool,
    fade_ms: f32,
}

impl Default for MacroStep {
    fn default() -> Self {
        Self {
            kind: 0,
            value: -1.0,
            frequency: 1000.0,
            q: 0.707,
            ratio: 4.0,
            release_ms: 65.0,
            squash: 0.0,
            limiter: true,
            auto: true,
            fade_ms: 0.0,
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
struct Snapshot {
    clip: Arc<Clip>,
    file: Option<Arc<tempfile::NamedTempFile>>,
    edits: Arc<Vec<Value>>,
}

impl Snapshot {
    fn new(clip: Clip) -> Self {
        Self {
            clip: Arc::new(clip),
            file: None,
            edits: Arc::default(),
        }
    }

    fn working_path<'a>(&'a self, original: &'a Path) -> &'a Path {
        self.file.as_ref().map_or(original, |file| file.path())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Tools,
    Crop,
    Loop,
    Eq,
    Noise,
    Dynamics,
    Macro,
    Versions,
    Envelopes,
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
    Crop,
    Envelopes,
    Filter,
    Noise,
    Recipe,
}

impl Edit {
    fn commit(&self) -> Commit {
        match self {
            Self::CropLevel { .. } => Commit::Crop,
            Self::Effect(Effect::Envelopes(_)) => Commit::Envelopes,
            Self::Effect(Effect::Eq(..)) => Commit::Filter,
            Self::Effect(Effect::Noise { .. }) => Commit::Noise,
            Self::Render(..) => Commit::Recipe,
            _ => Commit::None,
        }
    }
}

enum Work {
    Load(PathBuf, Option<(u64, u64)>),
    Edit(
        Snapshot,
        Option<Arc<Clip>>,
        Option<(u64, u64)>,
        Edit,
        bool,
        bool,
    ),
    View(Snapshot, Option<(u64, u64)>),
    Save {
        snapshot: Snapshot,
        source: PathBuf,
        target: PathBuf,
        range: Option<(u64, u64)>,
        output: Output,
        recipe: Box<RenderRecipe>,
        version: bool,
        drag: bool,
    },
    Versions(PathBuf),
    Spectrum(Snapshot),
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
    Loaded(Snapshot, Wave, Vec<Version>, bool),
    Edited(
        Option<Snapshot>,
        Option<Box<Wave>>,
        Option<Arc<Clip>>,
        bool,
        bool,
        Commit,
    ),
    Viewed(Wave),
    Saved(PathBuf, Vec<Version>, bool, bool),
    Versions(Vec<Version>),
    Spectrum(egui::ColorImage),
    DraftChoices(Vec<DraftChoice>),
    Restored {
        draft: Snapshot,
        wave: Wave,
        versions: Vec<Version>,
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
    View(Wave),
    Spectrum(egui::ColorImage),
    Played(Wave),
    Saved(PathBuf, bool),
    DragReady(PathBuf, bool),
    DraftsAvailable(usize),
    Recovered(PathBuf, Wave, Option<(u64, u64)>, u64, bool),
    Error(String),
}

#[derive(Default)]
pub struct Actions {
    pub open: Option<PathBuf>,
    pub stop: bool,
    pub profile: Option<(u64, u64)>,
    pub drag: Option<PathBuf>,
    pub selection: Option<(u64, u64)>,
}

pub struct Editor {
    tx: Sender<(u64, Work)>,
    rx: Receiver<(u64, Result<Done>, WorkKind)>,
    pub source: Option<PathBuf>,
    draft: Option<Snapshot>,
    saved: Option<Arc<Clip>>,
    saved_recipe: RenderRecipe,
    saved_output: Option<Output>,
    preview: Option<Snapshot>,
    preview_commit: Commit,
    clipboard: Option<Arc<Clip>>,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    retired: VecDeque<Arc<tempfile::NamedTempFile>>,
    sequence: u64,
    pub busy: bool,
    viewing: bool,
    asking: bool,
    pub lock: bool,
    smooth: bool,
    drag_file: Option<PathBuf>,
    drag_recipe: RenderRecipe,
    drag_continuation: bool,
    drag_range: Option<(u64, u64)>,
    drag_output: Option<Output>,
    envelopes: Envelopes,
    live_envelopes: Arc<LiveEnvelopes>,
    envelope_kind: usize,
    envelope_point: Option<usize>,
    envelope_bend: Option<usize>,
    cue_dialog: Option<(u32, u64, String)>,
    envelope_slide: bool,
    seam: bool,
    seam_drag: Option<(egui::Pos2, egui::Pos2)>,
    loop_fields: Option<(f64, f64)>,
    tap_tempo: Vec<std::time::Instant>,
    tap_value: Option<f64>,
    tab: Tab,
    version_folder: Option<PathBuf>,
    default_versions: PathBuf,
    versions: Vec<Version>,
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
    oversampling: u32,
    profile_start: f64,
    profile_width: f64,
    profile_playing: bool,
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
            preview: None,
            preview_commit: Commit::None,
            clipboard: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            retired: VecDeque::new(),
            sequence: 0,
            busy: false,
            viewing: false,
            asking: false,
            lock: false,
            smooth: true,
            drag_file: None,
            drag_recipe: RenderRecipe::default(),
            drag_continuation: false,
            drag_range: None,
            drag_output: None,
            envelopes: Default::default(),
            live_envelopes: Arc::default(),
            envelope_kind: 0,
            envelope_point: None,
            envelope_bend: None,
            cue_dialog: None,
            envelope_slide: false,
            seam: false,
            seam_drag: None,
            loop_fields: None,
            tap_tempo: Vec::new(),
            tap_value: None,
            tab: Tab::Tools,
            version_folder: None,
            default_versions: recovery.with_file_name("versions"),
            versions: Vec::new(),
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
            bands: [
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
            .collect(),
            band: 2,
            oversampling: 4,
            profile_start: 0.0,
            profile_width: 0.15,
            profile_playing: false,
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
        self.load_range(path, None);
    }

    pub fn load_range(&mut self, path: PathBuf, region: Option<(u64, u64)>) {
        self.reset();
        self.source = Some(path.clone());
        self.submit(Work::Load(path, region));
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
        if let Some(at) = self.recovery_updated {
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
        self.preview_commit = Commit::None;
        self.drag_continuation = false;
        self.clear_staged(Commit::Recipe);
        self.output_rate = 0;
        self.output_channels = 0;
        self.drag_file = None;
        self.versions.clear();
        self.profile_playing = false;
        self.envelope_point = None;
        self.envelope_bend = None;
        self.cue_dialog = None;
        self.seam = false;
        self.seam_drag = None;
        self.loop_fields = None;
        self.tap_tempo.clear();
        self.tap_value = None;
        self.midi = -1;
        self.bpm = 0.0;
        self.recovered_original_changed = false;
    }

    fn retire(&mut self, snapshot: Snapshot) {
        if let Some(file) = snapshot.file {
            self.retired.push_back(file);
            while self.retired.len() > 8 {
                self.retired.pop_front();
            }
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
        (self.active() && self.preview.is_none()).then(|| self.live_envelopes.clone())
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
            crop: self.crop.then_some(self.crop_bounds),
            snap_zero: self.crop && self.snap_zero,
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
        }
    }

    fn clear_staged(&mut self, commit: Commit) {
        if matches!(commit, Commit::Crop | Commit::Recipe) {
            self.crop = false;
            self.crop_bounds = None;
            self.normalize = false;
            self.gain = 0.0;
            self.dc = false;
        }
        if matches!(commit, Commit::Envelopes | Commit::Recipe) {
            self.envelopes = Default::default();
            self.live_envelopes.set(&self.envelopes);
        }
        if matches!(commit, Commit::Filter | Commit::Recipe) {
            for band in &mut self.bands {
                band.enabled = false;
            }
        }
        if matches!(commit, Commit::Noise | Commit::Recipe) {
            self.stage_noise = false;
        }
        if matches!(commit, Commit::Recipe) {
            self.stage_fades = false;
            self.stage_crossfade = false;
            self.output_rate = 0;
            self.output_channels = 0;
        }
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
        if let Some(overlap) = recipe.crossfade {
            self.stage_crossfade = true;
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
        Some(
            self.preview
                .as_ref()
                .or(self.draft.as_ref())
                .map_or(source, |draft| draft.working_path(source)),
        )
    }

    pub fn spectrum(&mut self) {
        if !self.busy
            && let Some(draft) = self.preview.as_ref().or(self.draft.as_ref())
        {
            self.submit(Work::Spectrum(draft.clone()));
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
                false,
            );
        }
    }

    pub fn loop_bounds(&mut self, first: u64, end: u64) {
        self.edit(Edit::Loop, Some((first, end)), false);
    }

    pub fn view(&mut self, range: Option<(u64, u64)>) {
        if let Some(draft) = self.preview.as_ref().or(self.draft.as_ref())
            && !self.busy
            && !self.viewing
        {
            self.viewing = self
                .tx
                .send((self.sequence, Work::View(draft.clone(), range)))
                .is_ok();
        }
    }

    pub fn release(&mut self) -> bool {
        if let Some(preview) = self.preview.take() {
            self.drag_file = None;
            self.preview_commit = Commit::None;
            self.retire(preview);
            true
        } else {
            false
        }
    }

    fn edit(&mut self, edit: Edit, selection: Option<(u64, u64)>, preview: bool) {
        if self.busy
            || self.lock
            || self.preview.is_some()
            || edit.needs_selection() && selection.is_none()
        {
            return;
        }
        if let Some(draft) = self.draft.clone() {
            self.submit(Work::Edit(
                draft,
                self.clipboard.clone(),
                selection,
                edit,
                preview,
                self.smooth,
            ));
        }
    }

    fn apply_preview(&mut self) {
        if let Some(preview) = self.preview.take() {
            let commit = std::mem::take(&mut self.preview_commit);
            self.clear_staged(commit);
            self.replace(preview);
        }
    }

    fn replace(&mut self, draft: Snapshot) {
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
                    .map(|old| old.clip.data.len() * 4)
                    .sum::<usize>()
                    > 512 * 1024 * 1024
        {
            if let Some(old) = self.undo.pop_front() {
                self.retire(old);
            }
        }
        self.drag_file = None;
    }

    fn undo(&mut self, redo: bool) {
        if self.busy || self.lock || self.preview.is_some() {
            return;
        }
        let next = if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        };
        if let Some(next) = next {
            if let Some(current) = self.draft.replace(next) {
                if redo {
                    self.undo.push_back(current);
                } else {
                    self.redo.push(current);
                }
            }
            self.drag_file = None;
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
                Ok(Done::Loaded(draft, wave, versions, region)) => {
                    self.midi = draft.clip.markers.unity_midi.map_or(-1, |note| note as i32);
                    self.saved = (!region).then(|| draft.clip.clone());
                    self.draft = Some(draft);
                    self.saved_recipe = self.recipe();
                    self.saved_output = Some(self.output());
                    self.versions = versions;
                    updates.push(Update::Loaded(wave, region));
                }
                Ok(Done::Edited(draft, wave, clipboard, preview, changed_time, commit)) => {
                    if clipboard.is_some() {
                        self.clipboard = clipboard;
                    }
                    if let (Some(draft), Some(wave)) = (draft, wave) {
                        if preview {
                            self.drag_file = None;
                            self.preview = Some(draft);
                            self.preview_commit = commit;
                            updates.push(Update::Played(*wave));
                        } else {
                            self.clear_staged(commit);
                            self.replace(draft);
                            updates.push(Update::Wave(*wave, changed_time));
                        }
                    }
                }
                Ok(Done::Viewed(wave)) => updates.push(Update::View(wave)),
                Ok(Done::Spectrum(image)) => updates.push(Update::Spectrum(image)),
                Ok(Done::Saved(path, versions, version, drag)) => {
                    if drag {
                        self.drag_file = Some(path.clone());
                        updates.push(Update::DragReady(
                            path,
                            std::mem::take(&mut self.drag_continuation),
                        ));
                    } else {
                        if version {
                            self.versions = versions;
                            self.saved = self.draft.as_ref().map(|draft| draft.clip.clone());
                            self.saved_recipe = self.recipe();
                            self.saved_output = Some(self.output());
                        }
                        updates.push(Update::Saved(path, version));
                    }
                }
                Ok(Done::Versions(versions)) => self.versions = versions,
                Ok(Done::DraftChoices(choices)) => {
                    if choices.len() > self.recovery_choices.len() {
                        updates.push(Update::DraftsAvailable(choices.len()));
                    }
                    self.recovery_choices = choices;
                }
                Ok(Done::Restored {
                    draft,
                    wave,
                    versions,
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
                    self.versions = versions;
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
        self.save(None, folder, true, false);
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

    fn save(&mut self, range: Option<(u64, u64)>, target: PathBuf, version: bool, drag: bool) {
        if self.busy {
            return;
        }
        if let (Some(snapshot), Some(source)) = (
            self.preview.clone().or(self.draft.clone()),
            self.source.clone(),
        ) {
            self.submit(Work::Save {
                snapshot,
                source,
                target,
                range,
                output: self.output(),
                recipe: Box::new(if self.preview.is_some() {
                    RenderRecipe::default()
                } else {
                    self.recipe()
                }),
                version,
                drag,
            });
        }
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
            self.edit(edit, *selection, false);
        } else if key(egui::Key::Delete, false, false) {
            self.edit(Edit::Delete, *selection, false);
        } else {
            return false;
        }
        true
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(u64, u64)>,
        cursor: u64,
        toolbar: crate::catalog::Toolbar,
    ) -> Actions {
        let mut actions = Actions::default();
        let old_curves = self.envelopes.clone();
        if self.crop {
            self.crop_bounds = selection;
        }
        let staged = self.recipe();
        if self.drag_range != selection
            || self.drag_output != Some(self.output())
            || self.drag_recipe != staged
        {
            self.drag_recipe = staged;
            self.drag_output = Some(self.output());
            self.drag_file = None;
            self.drag_range = selection;
        }
        let Some(draft) = &self.draft else {
            if self.busy {
                ui.spinner();
            }
            return actions;
        };
        let (rate, channels, frames) = (draft.clip.rate, draft.clip.channels, draft.clip.frames());
        ui.horizontal_wrapped(|ui| {
            if toolbar.properties {
                ui.label(format!(
                    "{channels} ch · {} kHz · {}",
                    f64::from(rate) / 1000.0,
                    crate::timeline::clock(frames as f64 / f64::from(rate))
                ));
                ui.checkbox(&mut self.lock, "Freeze");
                ui.checkbox(&mut self.smooth, "Smooth joins");
            }
            if self.dirty() {
                ui.label("Unsaved edit");
            }
            if self.busy {
                ui.spinner();
            }
            let initial = self.tab;
            for (tab, label) in [
                (Tab::Tools, "Edit"),
                (Tab::Crop, "Crop & level"),
                (Tab::Loop, "Loop & fades"),
                (Tab::Eq, "Filters & EQ"),
                (Tab::Noise, "Noise reduction"),
                (Tab::Dynamics, "Compressor / limiter"),
                (Tab::Macro, "Macro"),
                (Tab::Versions, "Versions"),
                (Tab::Envelopes, "Envelopes"),
            ] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
            if initial != self.tab {
                actions.stop = self.release() || self.profile_playing;
                self.profile_playing = false;
                if actions.stop {
                    self.view(None);
                }
                if self.tab == Tab::Versions
                    && !self.busy
                    && let Some(source) = self.source.clone()
                {
                    self.submit(Work::Versions(source));
                }
            }
        });
        if self.preview.is_some() {
            ui.horizontal(|ui| {
                ui.label("B · Rendered");
                if ui.button("Return to working (A)").clicked() {
                    actions.stop = self.release();
                    self.view(None);
                }
                if ui
                    .add_enabled(!self.lock, egui::Button::new("Apply preview"))
                    .clicked()
                {
                    self.apply_preview();
                }
            });
        }
        if toolbar.export {
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            self.can_save_version(),
                            egui::Button::new("Save new version"),
                        )
                        .on_hover_text("Ctrl+S")
                        .clicked()
                    {
                        self.save_version();
                    }
                    if ui
                        .add_enabled(
                            !self.lock && self.preview.is_none(),
                            egui::Button::new("Preview render"),
                        )
                        .clicked()
                    {
                        self.edit(
                            Edit::Render(Box::new(self.recipe()), self.output()),
                            None,
                            true,
                        );
                    }
                    if ui.button("Save As…").clicked() {
                        self.asking = true;
                    }
                    let drag = ui.add(
                        egui::Button::new(if self.drag_file.is_some() {
                            "Drag edited WAV"
                        } else {
                            "Prepare edited WAV"
                        })
                        .sense(egui::Sense::click_and_drag()),
                    );
                    if let Some(file) = &self.drag_file {
                        if drag.drag_started() {
                            actions.drag = Some(file.clone());
                        }
                        drag.on_hover_text(file.display().to_string());
                    } else if drag.clicked() || drag.drag_started() {
                        self.drag_continuation = drag.drag_started();
                        let folder = self.version_folder.clone().unwrap_or_else(|| {
                            self.default_versions.with_file_name("drag-exports")
                        });
                        self.save(selection, folder, false, true);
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
        egui::ScrollArea::vertical()
            .id_salt("sample-tools")
            .max_height(139.0)
            .show(ui, |ui| {
                ui.add_enabled_ui(!self.busy, |ui| match self.tab {
                    Tab::Tools => self.tools(ui, selection),
                    Tab::Crop => self.crop(ui, selection, channels, &mut actions),
                    Tab::Loop => self.loops(ui, selection, cursor, frames),
                    Tab::Eq => self.eq(ui, selection, rate),
                    Tab::Noise => self.noise(ui, selection, rate, frames, &mut actions),
                    Tab::Dynamics => self.dynamics(ui, selection),
                    Tab::Macro => self.macros(ui),
                    Tab::Versions => self.history(ui, &mut actions),
                    Tab::Envelopes => self.envelope_tools(ui),
                });
            });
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
                self.save(None, destination, false, false);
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
            for (index, label) in ["Volume", "Pan", "Stereo width"].into_iter().enumerate() {
                ui.selectable_value(&mut self.envelope_kind, index, label);
            }
            ui.checkbox(&mut self.envelope_slide, "Slide");
            if ui
                .add_enabled(!self.lock, egui::Button::new("Reset curve"))
                .clicked()
            {
                self.envelopes[self.envelope_kind].clear();
                self.live_envelopes.set(&self.envelopes);
            }
            if self.envelopes.iter().any(|curve| !curve.is_empty()) {
                self.effect_controls(
                    ui,
                    None,
                    Edit::Effect(Effect::Envelopes(self.envelopes.clone())),
                );
            }
        });
    }

    pub fn envelope_mode(&self) -> bool {
        self.tab == Tab::Envelopes && self.active() && self.preview.is_none()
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
        let range = if self.envelope_kind == 1 {
            (-1.0, 1.0)
        } else {
            (0.0, 2.0)
        };
        let normal = (range.0 + range.1) * 0.5;
        let points = &mut self.envelopes[self.envelope_kind];
        let before = points.clone();
        let denominator = frames.saturating_sub(1).max(1) as f32;
        let left = view.0 as f32 / denominator;
        let width = (view.1 - view.0) as f32 / denominator;
        let pos = |point: &EnvelopePoint| {
            egui::pos2(
                rect.left() + rect.width() * (point.position - left) / width,
                rect.bottom() - rect.height() * (point.value - range.0) / (range.1 - range.0),
            )
        };
        let handle = |a: EnvelopePoint, b: EnvelopePoint| EnvelopePoint {
            position: (a.position + b.position) * 0.5,
            value: envelope_segment(a, b, 0.5, range),
            bend: 0.0,
        };
        let open = response.clicked_by(egui::PointerButton::Primary)
            || response.clicked_by(egui::PointerButton::Secondary)
            || response.drag_started_by(egui::PointerButton::Primary)
            || response.drag_started_by(egui::PointerButton::Secondary);
        if !self.lock
            && !self.busy
            && let Some(p) = response.interact_pointer_pos()
        {
            let time = (left + ((p.x - rect.left()) / rect.width()) * width).clamp(0.0, 1.0);
            let level = (range.0 + (rect.bottom() - p.y) / rect.height() * (range.1 - range.0))
                .clamp(range.0, range.1);
            let nearest = points
                .iter()
                .enumerate()
                .find(|(_, point)| pos(point).distance(p) < 8.0)
                .map(|(index, _)| index);
            let bend = points
                .windows(2)
                .enumerate()
                .filter(|(_, pair)| pos(&handle(pair[0], pair[1])).distance(p) < 7.0)
                .min_by(|(_, a), (_, b)| {
                    pos(&handle(a[0], a[1]))
                        .distance_sq(p)
                        .total_cmp(&pos(&handle(b[0], b[1])).distance_sq(p))
                })
                .map(|(index, _)| index);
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
                self.envelope_bend = bend.filter(|_| nearest.is_none());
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
            if response.dragged() {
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
        let curve = points
            .windows(2)
            .flat_map(|pair| {
                (0..=24).map(move |step| {
                    let t = step as f32 / 24.0;
                    EnvelopePoint {
                        position: pair[0].position + t * (pair[1].position - pair[0].position),
                        value: envelope_segment(pair[0], pair[1], t, range),
                        bend: 0.0,
                    }
                })
            })
            .map(|point| pos(&point))
            .collect::<Vec<_>>();
        let green = egui::Color32::LIGHT_GREEN;
        if curve.is_empty() {
            paint.hline(
                rect.x_range(),
                rect.center().y,
                egui::Stroke::new(1.0_f32, green),
            );
        } else {
            paint.add(egui::Shape::line(curve, egui::Stroke::new(1.5_f32, green)));
        }
        for pair in points.windows(2) {
            paint.circle_stroke(
                pos(&handle(pair[0], pair[1])),
                3.0,
                egui::Stroke::new(1.0_f32, green),
            );
        }
        for point in points.iter() {
            paint.circle_filled(pos(point), 4.0, green);
        }
        if *points != before {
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
            self.edit(Edit::ChangeCue(id, Some((frame, name))), None, false);
        } else if !cancelled && !response.should_close() {
            self.cue_dialog = Some((id, frame, name));
        }
    }

    fn effect_controls(&mut self, ui: &mut egui::Ui, selection: Option<(u64, u64)>, edit: Edit) {
        ui.add_enabled_ui(
            !self.lock
                && self.preview.is_none()
                && (!edit.needs_selection() || selection.is_some()),
            |ui| {
                if ui.button("Preview").clicked() {
                    self.edit(edit.clone(), selection, true);
                }
                if ui.button("Apply").clicked() {
                    self.edit(edit, selection, false);
                }
            },
        );
    }

    fn tools(&mut self, ui: &mut egui::Ui, selection: Option<(u64, u64)>) {
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!self.lock && self.preview.is_none(), |ui| {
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
                for edit in [
                    Edit::Cut,
                    Edit::Copy,
                    Edit::Paste,
                    Edit::Delete,
                    Edit::Effect(Effect::Silence),
                    Edit::Crop,
                    Edit::Reverse,
                    Edit::Effect(Effect::Normalize(-1.0)),
                    Edit::Effect(Effect::Polarity),
                    Edit::Effect(Effect::Swap),
                    Edit::Effect(Effect::Gate(self.threshold)),
                    Edit::Effect(Effect::TrimSilence(self.threshold)),
                ] {
                    let enabled = (!edit.needs_selection() || selection.is_some())
                        && (!matches!(edit, Edit::Paste) || self.clipboard.is_some());
                    if ui
                        .add_enabled(enabled, egui::Button::new(edit.name()))
                        .clicked()
                    {
                        self.edit(edit, selection, false);
                    }
                }
                ui.add(
                    egui::DragValue::new(&mut self.threshold)
                        .range(-120.0..=0.0)
                        .suffix(" dBFS"),
                );
            });
        });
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

    fn crop(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(u64, u64)>,
        channels: usize,
        actions: &mut Actions,
    ) {
        let clip = &self.draft.as_ref().unwrap().clip;
        let rate = f64::from(clip.rate);
        let frames = clip.frames() as u64;
        let (mut start, mut end) = selection.unwrap_or((0, frames));
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.crop, "Crop to selection");
            if self.crop {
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
                    end = ((end_seconds * rate).round() as u64).clamp(start + 2, frames);
                    self.crop_bounds = Some((start, end));
                    actions.selection = Some((start, end));
                }
            }
            ui.add(
                egui::DragValue::new(&mut self.gain)
                    .range(-60.0..=30.0)
                    .speed(0.1)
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
            self.effect_controls(
                ui,
                actions.selection.or(selection),
                Edit::CropLevel {
                    crop: self.crop,
                    gain: self.gain,
                    normalize: self.normalize,
                    target_db: self.target_db,
                    dc: self.dc,
                },
            );
            if ui.button("Reset").clicked() {
                self.crop = false;
                self.gain = 0.0;
                self.normalize = false;
                self.dc = false;
            }
            if ui
                .button(if channels == 1 {
                    "Convert to stereo"
                } else {
                    "Convert to mono"
                })
                .clicked()
            {
                self.edit(
                    Edit::Channels(if channels == 1 { 2 } else { 1 }),
                    None,
                    false,
                );
            }
        });
    }

    fn loops(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(u64, u64)>,
        cursor: u64,
        frames: usize,
    ) {
        ui.horizontal_wrapped(|ui| {
            for (label, edit) in [
                ("Set loop", Edit::Loop),
                ("Clear loop", Edit::ClearLoop),
                ("Apply crossfade", Edit::Crossfade(self.crossfade_ms)),
            ] {
                if ui.button(label).clicked() {
                    self.edit(edit, selection, false);
                }
            }
            ui.add(
                egui::DragValue::new(&mut self.crossfade_ms)
                    .range(0.0..=60_000.0)
                    .speed(0.1)
                    .suffix(" ms overlap"),
            );
            if ui.button("Fade in").clicked() {
                self.edit(Edit::Effect(Effect::FadeIn), selection, false);
            }
            if ui.button("Fade out").clicked() {
                self.edit(Edit::Effect(Effect::FadeOut), selection, false);
            }
            ui.add(
                egui::DragValue::new(&mut self.fade_ms)
                    .range(0.0..=60_000.0)
                    .speed(0.1)
                    .suffix(" ms"),
            );
            ui.add(
                egui::DragValue::new(&mut self.fade_out_ms)
                    .range(0.0..=60_000.0)
                    .speed(0.1)
                    .suffix(" ms out"),
            );
            if ui.button("Fade edges").clicked() {
                self.edit(
                    Edit::FadeEdges(self.fade_ms, self.fade_out_ms),
                    selection,
                    false,
                );
            }
            ui.checkbox(&mut self.seam, "Seam view");
            ui.checkbox(&mut self.stage_fades, "Fade edges on render");
            ui.checkbox(&mut self.stage_crossfade, "Crossfade on render");
        });
        if let Some((a, b)) = self.draft.as_ref().unwrap().clip.markers.forward_loop {
            let rate = f64::from(self.draft.as_ref().unwrap().clip.rate);
            let mut values = self
                .loop_fields
                .unwrap_or((a as f64 / rate, b as f64 / rate));
            let stale = self.loop_fields.is_some();
            let mut apply = false;
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::DragValue::new(&mut values.0)
                        .range(0.0..=frames as f64 / rate)
                        .fixed_decimals(6)
                        .speed(0.001)
                        .prefix("Loop start ")
                        .suffix(" s"),
                );
                ui.add(
                    egui::DragValue::new(&mut values.1)
                        .range(0.0..=frames as f64 / rate)
                        .fixed_decimals(6)
                        .speed(0.001)
                        .prefix("End ")
                        .suffix(" s"),
                );
                apply = ui
                    .add_enabled(stale, egui::Button::new("Apply bounds"))
                    .clicked();
            });
            if apply {
                let (start, end) = (
                    (values.0 * rate).round() as u64,
                    (values.1 * rate).round() as u64,
                );
                if start.saturating_add(4) <= end && end <= frames as u64 {
                    self.loop_fields = None;
                    self.loop_bounds(start, end);
                }
            } else if values != (a as f64 / rate, b as f64 / rate) {
                self.loop_fields = Some(values);
            }
        }
        if self.seam {
            let clip = &self.draft.as_ref().unwrap().clip;
            if let Some((a, b)) = clip.markers.forward_loop {
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 42.0),
                    egui::Sense::drag(),
                );
                let paint = ui.painter_at(rect);
                let half = (clip.rate / 100).max(1) as u64;
                let start = b.saturating_sub(half).max(a);
                let end = (a + half).min(b);
                let mut points = Vec::new();
                for (i, (first, last)) in [(start, b), (a, end)].into_iter().enumerate() {
                    for n in 0..120 {
                        let frame = first + (last - first - 1) * n / 119;
                        let sample = clip.data[frame as usize * clip.channels];
                        let x = rect.left() + rect.width() * (i as f32 * 0.5 + n as f32 / 238.0);
                        points.push(egui::pos2(
                            x,
                            rect.center().y - sample * rect.height() * 0.49,
                        ));
                    }
                }
                paint.add(egui::Shape::line(
                    points,
                    egui::Stroke::new(1.0_f32, egui::Color32::LIGHT_GREEN),
                ));
                paint.vline(
                    rect.center().x,
                    rect.y_range(),
                    egui::Stroke::new(1.0_f32, egui::Color32::LIGHT_GRAY),
                );
                if response.drag_started()
                    && let Some(origin) = ui.input(|input| input.pointer.press_origin())
                {
                    self.seam_drag = Some((origin, origin));
                }
                if let Some((origin, last)) = &mut self.seam_drag
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    *last = pos;
                    if (origin.x - rect.center().x).abs() < 15.0 && response.dragged() {
                        let max = (b - a) as f32 / clip.rate as f32 * 250.0;
                        let delta = ui.input(|input| input.pointer.delta().x);
                        self.crossfade_ms = (self.crossfade_ms + delta * 0.15).clamp(0.0, max);
                    }
                }
                if response.drag_stopped()
                    && let Some((origin, last)) = self.seam_drag.take()
                    && (origin.x - rect.center().x).abs() >= 15.0
                {
                    let shift = (-(last.y - origin.y) * clip.rate as f32 / 5000.0) as i64;
                    let (start, end) = if origin.x < rect.center().x {
                        (
                            a,
                            b.saturating_add_signed(shift).clamp(a + 4, frames as u64),
                        )
                    } else {
                        (a.saturating_add_signed(shift).min(b - 4), b)
                    };
                    if (start, end) != (a, b) {
                        self.loop_bounds(start, end);
                    }
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.cue_name)
                    .hint_text("Cue name")
                    .desired_width(85.0),
            );
            if ui.button("Add cue at cursor").clicked() {
                self.edit(Edit::AddCue(cursor, self.cue_name.clone()), None, false);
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
                            false,
                        );
                    }
                    if ui.button("Rename using cue name").clicked() {
                        self.edit(
                            Edit::ChangeCue(cue.id, Some((cue.frame, self.cue_name.clone()))),
                            None,
                            false,
                        );
                        ui.close();
                    }
                    if ui.button("Remove cue").clicked() {
                        self.edit(Edit::ChangeCue(cue.id, None), None, false);
                        ui.close();
                    }
                });
            }
        });
    }

    fn eq(&mut self, ui: &mut egui::Ui, selection: Option<(u64, u64)>, rate: u32) {
        let (rect, input) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 66.0),
            egui::Sense::click_and_drag(),
        );
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
        let max = (rate as f32 * 0.499).max(21.0);
        let hz = |x: f32| 20.0 * (max / 20.0).powf(x.clamp(0.0, 1.0));
        let x = |freq: f32| {
            rect.left() + rect.width() * (freq.clamp(20.0, max) / 20.0).ln() / (max / 20.0).ln()
        };
        let y = |db: f32| rect.center().y - db.clamp(-30.0, 30.0) * rect.height() / 60.0;
        paint.hline(
            rect.x_range(),
            rect.center().y,
            egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
        );
        let points = (0..=100)
            .map(|pos| {
                let freq = hz(pos as f32 / 100.0);
                egui::pos2(
                    x(freq),
                    y(response_db(&self.bands, rate, self.oversampling, freq)),
                )
            })
            .collect();
        paint.add(egui::Shape::line(
            points,
            egui::Stroke::new(1.5_f32, egui::Color32::LIGHT_GREEN),
        ));
        if (input.clicked() || input.drag_started() || input.double_clicked())
            && let Some(pointer) =
                ui.input(|i| i.pointer.press_origin().or(i.pointer.interact_pos()))
        {
            self.band = self
                .bands
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    let distance =
                        |band: &Band| pointer.distance_sq(egui::pos2(x(band.hz), y(band.db)));
                    distance(a).total_cmp(&distance(b))
                })
                .unwrap()
                .0;
            if input.double_clicked() {
                self.bands[self.band].enabled = !self.bands[self.band].enabled;
            }
        }
        if input.dragged()
            && let Some(pointer) = input.interact_pointer_pos()
        {
            let band = &mut self.bands[self.band];
            band.hz = hz((pointer.x - rect.left()) / rect.width());
            if band.kind == Filter::Bell {
                band.db = ((rect.center().y - pointer.y) / rect.height() * 60.0).clamp(-24.0, 24.0);
            }
        }
        for (index, band) in self.bands.iter().enumerate() {
            let color = if band.enabled {
                egui::Color32::LIGHT_GREEN
            } else {
                egui::Color32::GRAY
            };
            paint.circle_filled(
                egui::pos2(x(band.hz), y(band.db)),
                if index == self.band { 5.0 } else { 3.5 },
                color,
            );
        }
        ui.horizontal_wrapped(|ui| {
            let band = &mut self.bands[self.band];
            ui.checkbox(
                &mut band.enabled,
                ["HP", "Bell 1", "Bell 2", "Bell 3", "LP"][self.band],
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
            }
            ui.add(
                egui::DragValue::new(&mut band.q)
                    .range(0.10..=20.0)
                    .speed(0.01)
                    .fixed_decimals(2)
                    .prefix("Q "),
            );
            egui::ComboBox::from_id_salt("oversampling")
                .selected_text(format!("{}×", self.oversampling))
                .show_ui(ui, |ui| {
                    for value in [1, 2, 4, 8] {
                        ui.selectable_value(&mut self.oversampling, value, format!("{value}×"));
                    }
                });
            self.effect_controls(
                ui,
                selection,
                Edit::Effect(Effect::Eq(self.bands.clone(), self.oversampling)),
            );
        });
    }

    fn noise(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(u64, u64)>,
        rate: u32,
        frames: usize,
        actions: &mut Actions,
    ) {
        let duration = frames as f64 / f64::from(rate);
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.stage_noise, "Reduce noise on render");
            if let Some((a, b)) = selection
                && ui.button("Use selection as profile").clicked()
            {
                self.profile_start = a as f64 / f64::from(rate);
                self.profile_width = (b - a) as f64 / f64::from(rate);
            }
            ui.add(
                egui::DragValue::new(&mut self.profile_start)
                    .range(0.0..=duration)
                    .speed(0.001)
                    .prefix("Start ")
                    .suffix(" s"),
            );
            ui.add(
                egui::Slider::new(&mut self.profile_width, 0.001..=duration.max(0.001))
                    .logarithmic(true)
                    .text("Width (s)"),
            );
            let first = (self.profile_start * f64::from(rate))
                .round()
                .clamp(0.0, frames as f64) as usize;
            let end = first
                + ((self.profile_width * f64::from(rate)).round() as usize).min(frames - first);
            let held = ui.button("Profile preview").is_pointer_button_down_on() && end > first;
            if held && !self.profile_playing {
                actions.profile = Some((first as u64, end as u64));
            }
            if !held && self.profile_playing {
                actions.stop = true;
            }
            self.profile_playing = held;
            ui.add(
                egui::DragValue::new(&mut self.reduction)
                    .range(0.0..=48.0)
                    .speed(0.25)
                    .suffix(" dB reduction"),
            );
            ui.add(
                egui::DragValue::new(&mut self.sensitivity)
                    .range(0.1..=10.0)
                    .speed(0.01)
                    .prefix("Sensitivity "),
            );
            self.effect_controls(
                ui,
                None,
                Edit::Effect(Effect::Noise {
                    profile: first..end,
                    reduction: self.reduction,
                    sensitivity: self.sensitivity,
                }),
            );
        });
    }

    fn dynamics(&mut self, ui: &mut egui::Ui, selection: Option<(u64, u64)>) {
        const THRESHOLD: f32 = -12.0;
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::DragValue::new(&mut self.compressor_threshold)
                    .range(-120.0..=0.0)
                    .speed(0.25)
                    .suffix(" dBFS threshold"),
            );
            ui.add(
                egui::DragValue::new(&mut self.ratio)
                    .range(1.0..=20.0)
                    .speed(0.1)
                    .suffix(":1"),
            );
            ui.add(
                egui::DragValue::new(&mut self.release)
                    .range(1.0..=1000.0)
                    .suffix(" ms release"),
            );
            ui.add(
                egui::DragValue::new(&mut self.squash)
                    .range(0.0..=30.0)
                    .speed(0.1)
                    .prefix("Squash ")
                    .suffix(" dB"),
            );
            ui.checkbox(&mut self.limiter, "Limiter");
            ui.checkbox(&mut self.auto_level, "Auto gain");
            self.effect_controls(
                ui,
                selection,
                Edit::Effect(Effect::Dynamics {
                    threshold: self.compressor_threshold,
                    ratio: self.ratio,
                    release_ms: self.release,
                    squash: self.squash,
                    limiter: self.limiter,
                    auto: self.auto_level,
                }),
            );
            if ui.button("Reset").clicked() {
                self.compressor_threshold = THRESHOLD;
                self.ratio = 4.0;
                self.release = 65.0;
                self.squash = 0.0;
                self.limiter = true;
                self.auto_level = true;
            }
        });
    }

    fn macros(&mut self, ui: &mut egui::Ui) {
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
        for (index, step) in self.macro_steps.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    ui.label(labels[step.kind]);
                    if matches!(step.kind, 7 | 8) {
                        ui.add(
                            egui::DragValue::new(&mut step.fade_ms)
                                .range(0.0..=60_000.0)
                                .speed(0.25)
                                .suffix(" ms"),
                        );
                    }
                    if step.kind == 4 {
                        ui.add(
                            egui::DragValue::new(&mut step.frequency)
                                .range(20.0..=20000.0)
                                .suffix(" Hz"),
                        );
                        ui.add(
                            egui::DragValue::new(&mut step.q)
                                .range(0.1..=20.0)
                                .speed(0.01)
                                .prefix("Q "),
                        );
                    }
                    if !matches!(step.kind, 7 | 8 | 10) {
                        let range = if matches!(step.kind, 2 | 3) {
                            20.0..=20000.0
                        } else {
                            -120.0..=30.0
                        };
                        ui.add(egui::DragValue::new(&mut step.value).range(range));
                    }
                    if ui.small_button("↑").clicked() {
                        move_item = Some((index, index.saturating_sub(1)));
                    }
                    if ui.small_button("↓").clicked() {
                        move_item = Some((index, index + 1));
                    }
                    if ui.small_button("×").clicked() {
                        remove = Some(index);
                    }
                });
                if step.kind == 9 {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut step.ratio)
                                .range(1.0..=20.0)
                                .speed(0.1)
                                .suffix(":1"),
                        );
                        ui.add(
                            egui::DragValue::new(&mut step.release_ms)
                                .range(1.0..=1000.0)
                                .suffix(" ms release"),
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
            if !self.macro_steps.is_empty() {
                self.effect_controls(ui, None, Edit::Macro(self.macro_steps.clone()));
            }
        });
    }

    fn history(&mut self, ui: &mut egui::Ui, actions: &mut Actions) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Versions folder…").clicked()
                && let Some(folder) = rfd::FileDialog::new().pick_folder()
            {
                self.version_folder = Some(folder);
            }
            if let Some(folder) = &self.version_folder {
                ui.label(folder.display().to_string());
            }
        });
        for version in &self.versions {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "v{:03}   {}",
                    version.number,
                    version
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                ))
                .on_hover_text(format!(
                    "{}\n{}",
                    version.parent.display(),
                    version.recipe
                ));
                if ui.button("Use version").clicked() {
                    actions.open = Some(version.path.clone());
                }
            });
        }
    }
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
                let wave = waveform(&recovered.clip, None);
                let file = recovered
                    .stored_pcm
                    .then(|| working_file(db, &recovered.clip))
                    .transpose()?;
                let versions = if recovered.changed_source {
                    Vec::new()
                } else {
                    db.versions(&recovered.source)?
                };
                Ok(Done::Restored {
                    draft: Snapshot {
                        clip: Arc::new(recovered.clip),
                        file,
                        edits: recovered.edits,
                    },
                    wave,
                    versions,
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
        Work::Load(source, region) => {
            let clip = if let Some((start, end)) = region {
                Clip::load_range(&source, start..end)?
            } else {
                Clip::load(&source)?
            };
            let wave = waveform(&clip, None);
            let versions = db.versions(&source)?;
            let draft = if let Some((start, end)) = region {
                let file = working_file(db, &clip)?;
                let edits =
                    vec![json!({"operation":"Edit selected range","source_range":[start,end]})];
                Snapshot {
                    clip: Arc::new(clip),
                    file: Some(file),
                    edits: Arc::new(edits),
                }
            } else {
                Snapshot::new(clip)
            };
            Ok(Done::Loaded(draft, wave, versions, region.is_some()))
        }
        Work::View(draft, range) => Ok(Done::Viewed(waveform(&draft.clip, range))),
        Work::Spectrum(draft) => Ok(Done::Spectrum(spectrum(&draft.clip))),
        Work::Versions(source) => Ok(Done::Versions(db.versions(&source)?)),
        Work::Edit(draft, clipboard, selection, edit, preview, smooth) => {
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
                return Ok(Done::Edited(
                    None,
                    None,
                    selected_clip,
                    false,
                    false,
                    Commit::None,
                ));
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
                Edit::Render(recipe, output) => render_recipe(&mut clip, None, recipe, *output)?,
                Edit::Macro(steps) => {
                    for step in steps {
                        let length = clip.frames();
                        let count = ((step.fade_ms * clip.rate as f32 / 1000.0).round() as usize)
                            .clamp(1, length);
                        let range = match step.kind {
                            7 if step.fade_ms > 0.0 => 0..count,
                            8 if step.fade_ms > 0.0 => length - count..length,
                            _ => 0..length,
                        };
                        clip.apply(range, &step.effect(4))?;
                    }
                }
                Edit::CropLevel {
                    crop,
                    gain,
                    normalize,
                    target_db,
                    dc,
                } => {
                    if *dc {
                        clip.apply(0..clip.frames(), &Effect::Dc)?;
                    }
                    if *crop {
                        clip.crop(selected);
                    }
                    clip.apply(0..clip.frames(), &Effect::Gain(*gain))?;
                    if *normalize {
                        clip.normalize(0..clip.frames(), *target_db);
                    }
                }
                Edit::Channels(channels) => clip.convert(*channels, clip.rate)?,
                Edit::Loop => {
                    if selected.len() < 4 {
                        return Err("Loop requires at least four source frames".into());
                    }
                    clip.markers.forward_loop = Some((selected.start as u64, selected.end as u64));
                }
                Edit::ClearLoop => clip.markers.forward_loop = None,
                Edit::Crossfade(ms) => clip.loop_crossfade(*ms)?,
                Edit::FadeEdges(fade_in, fade_out) => {
                    let length = selected.len();
                    let frames =
                        |ms: f32| ((ms * clip.rate as f32 / 1000.0).round() as usize).min(length);
                    let (first, last) = (frames(*fade_in), frames(*fade_out));
                    if first > 0 {
                        clip.apply(selected.start..selected.start + first, &Effect::FadeIn)?;
                    }
                    if last > 0 {
                        clip.apply(selected.end - last..selected.end, &Effect::FadeOut)?;
                    }
                }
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
            let wave = waveform(&clip, None);
            let file = working_file(db, &clip)?;
            let mut edits = (*draft.edits).clone();
            edits.push(json!({"operation":edit.name(),"parameters":format!("{edit:?}"),"source_range":selection}));
            let snapshot = Snapshot {
                clip: Arc::new(clip),
                file: Some(file),
                edits: Arc::new(edits),
            };
            Ok(Done::Edited(
                Some(snapshot),
                Some(Box::new(wave)),
                selected_clip,
                preview,
                changed_time,
                edit.commit(),
            ))
        }
        Work::Save {
            snapshot,
            source,
            target,
            range,
            output,
            recipe,
            version,
            drag,
        } => {
            let mut clip = (*snapshot.clip).clone();
            render_recipe(&mut clip, range, &recipe, output)?;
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
            let versions = if version {
                let versions = db.versions(&source)?;
                let _ = journal.clear(sequence);
                versions
            } else {
                Vec::new()
            };
            Ok(Done::Saved(path, versions, version, drag))
        }
    }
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
        clip.apply(
            0..clip.frames(),
            &Effect::Eq(recipe.filters.clone(), recipe.oversampling),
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
    if let Some(crossfade) = recipe.crossfade {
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
        clip.normalize(0..clip.frames(), target_db);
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
    let step = (end - first).div_ceil(4096);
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
        editor.edit(Edit::Reverse, None, false);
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
