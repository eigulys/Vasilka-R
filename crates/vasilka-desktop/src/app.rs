use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};

use crate::{
    editor::{Editor, Update as EditUpdate},
    projects::Projects,
    recording::{self, Recorder},
};
use eframe::egui::{self, Color32, RichText};
use vasilka_catalog::{AssetRow, FolderRow, ProjectChange};

use crate::{
    audio::{self, Audio, Command, State},
    catalog::{
        Browse, Event, Filters, PAGE, Read, Recognition, Scan, Tree, WaveRequest, Workers,
        Workspace, Write,
    },
    explore::{Explore, Folder},
    icons::{Icon, Icons},
    similar::{ASPECTS, RankedMatch, Similar, Source},
    timeline::{self, Timeline},
};

const DEBOUNCE: Duration = Duration::from_millis(180);
const SAVE_DELAY: Duration = Duration::from_millis(700);
const ACCENT: Color32 = Color32::from_rgb(82, 211, 183);
const ASPECT_COLORS: [Color32; 5] = [
    Color32::from_rgb(77, 165, 112),
    Color32::from_rgb(215, 173, 64),
    Color32::from_rgb(227, 135, 75),
    Color32::from_rgb(218, 91, 123),
    Color32::from_rgb(76, 158, 216),
];

enum OpenSource {
    Catalog(Box<AssetRow>, bool),
    Explore(PathBuf, bool),
    Project(PathBuf, bool),
}

struct BatchSettings {
    scope: u8,
    trim: bool,
    normalize: bool,
    versions: bool,
    threshold: f32,
}
impl Default for BatchSettings {
    fn default() -> Self {
        Self {
            scope: 0,
            trim: true,
            normalize: true,
            versions: false,
            threshold: -60.0,
        }
    }
}

enum SampleModal {
    Editor(Box<AssetRow>),
    Similar(Box<AssetRow>),
    Rename(i64, String),
    Trash(i64, String, PathBuf),
    Properties(i64, String, f64, f64),
    ReplaceTags(Vec<i64>, String),
}

fn value<T: ToString>(item: Option<T>) -> String {
    item.map_or_else(|| "—".into(), |item| item.to_string())
}

pub struct App {
    db: PathBuf,
    workers: Workers,
    audio: Audio,
    similar: Similar,
    explore: Explore,
    projects: Projects,
    editor: Editor,
    recorder: Recorder,
    audio_devices: audio::Devices,
    audio_options: bool,
    shortcut_ui: crate::shortcuts::ShortcutUi,
    query_history: Vec<Filters>,
    query_cursor: usize,
    restore_query: bool,
    search_keywords: Option<Vec<String>>,
    keywords_pending: bool,
    peak: f32,
    last_audible: u64,
    random_history: Vec<AssetRow>,
    random_request: u64,
    next_skip: bool,
    open_after_edit: Option<OpenSource>,
    save_before_open: bool,
    close_prompt: bool,
    close_allowed: bool,
    project_source: Option<PathBuf>,
    similar_source: Option<AssetRow>,
    similar_ascending: bool,
    similar_scroll_top: bool,
    show_similarity_aspects: bool,
    ranked_pick: u64,
    ranked_autoplay: bool,
    ranked_random: bool,
    prefs: Workspace,
    ready: bool,
    rows: Vec<AssetRow>,
    marked: std::collections::BTreeMap<i64, PathBuf>,
    mark_anchor: Option<usize>,
    mark_all: bool,
    sample_modal: Option<SampleModal>,
    tag_search: String,
    tag_target: Option<String>,
    favorite_reveal_at: Option<(AssetRow, Instant)>,
    new_tag: Option<(String, bool)>,
    synonyms_text: Option<String>,
    folder_tag: Option<(i64, PathBuf, String)>,
    batch: Option<BatchSettings>,
    applied: Option<Filters>,
    tree: Option<Tree>,
    expanded: HashSet<(i64, i64)>,
    pending_folders: HashSet<(i64, i64)>,
    selected: Option<AssetRow>,
    timeline: Timeline,
    query_at: Option<Instant>,
    save_at: Option<Instant>,
    pending_query: bool,
    has_more: bool,
    restore: bool,
    indexing: bool,
    notice: String,
    problem: Option<String>,
    device: String,
    audition: State,
    audition_id: u64,
    audition_looping: bool,
    icons: Icons,
    show_filters: bool,
    filter_field: &'static str,
    tag: String,
}

impl App {
    pub fn new(db: PathBuf, ctx: &egui::Context) -> Self {
        crate::appearance::Appearance::default().apply(ctx);
        let audio = Audio::spawn(ctx);
        let similar = Similar::spawn(db.clone(), ctx);
        let explore = Explore::spawn(ctx);
        let editor = Editor::spawn(db.clone(), ctx);
        let recorder = Recorder::spawn(db.clone(), ctx);
        let workers = Workers::spawn(db.clone(), ctx, audio.pressure.clone());
        Self {
            db,
            workers,
            audio,
            similar,
            explore,
            projects: Projects::default(),
            editor,
            recorder,
            audio_devices: audio::Devices::default(),
            audio_options: false,
            shortcut_ui: Default::default(),
            query_history: Vec::new(),
            query_cursor: 0,
            restore_query: false,
            search_keywords: None,
            keywords_pending: false,
            peak: 0.0,
            last_audible: 0,
            random_history: Vec::new(),
            random_request: 0,
            next_skip: false,
            open_after_edit: None,
            save_before_open: false,
            close_prompt: false,
            close_allowed: false,
            project_source: None,
            similar_source: None,
            similar_ascending: false,
            similar_scroll_top: false,
            show_similarity_aspects: true,
            ranked_pick: 0,
            ranked_autoplay: false,
            ranked_random: false,
            prefs: Workspace::default(),
            ready: false,
            rows: Vec::new(),
            marked: Default::default(),
            mark_anchor: None,
            mark_all: false,
            sample_modal: None,
            tag_search: String::new(),
            tag_target: None,
            favorite_reveal_at: None,
            new_tag: None,
            synonyms_text: None,
            folder_tag: None,
            batch: None,
            applied: None,
            tree: None,
            expanded: HashSet::new(),
            pending_folders: HashSet::new(),
            selected: None,
            timeline: Timeline::default(),
            query_at: None,
            save_at: None,
            pending_query: false,
            has_more: false,
            restore: false,
            indexing: false,
            notice: "Opening catalog…".into(),
            problem: None,
            device: "Opening audio…".into(),
            audition: State::Idle,
            audition_id: 0,
            audition_looping: false,
            icons: Icons::new(ctx),
            show_filters: false,
            filter_field: "duration",
            tag: String::new(),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.workers.events.try_recv() {
            match event {
                Event::Ready(Ok(ready)) => {
                    let (prefs, tree) = *ready;
                    self.prefs = prefs;
                    self.prefs.appearance.apply(ctx);
                    self.editor.restore(&self.prefs.editor);
                    self.editor.refresh_recovery();
                    self.expanded = self.prefs.expanded.iter().copied().collect();
                    self.projects.current = self.prefs.project;
                    self.projects.presets = self.prefs.project_presets.clone();
                    let _ = self.workers.read.send(Read::Projects);
                    let _ = self.workers.write.send(Write::Recover);
                    self.prefs.explore_recents.truncate(12);
                    if self.prefs.explore_open
                        && let Some(root) = self.prefs.explore_root.clone()
                    {
                        self.explore.open = true;
                        self.explore.load(root);
                    }
                    self.tree = Some(tree);
                    self.ready = true;
                    self.restore = true;
                    self.notice.clear();
                    self.send_audio(Command::Gain(self.prefs.gain));
                    self.send_audio(Command::Configure(self.prefs.audio.clone()));
                    self.recorder.options.seconds = self.prefs.record_seconds;
                    self.recorder.options.immediate = self.prefs.record_immediate;
                    self.recorder.options.threshold = self.prefs.record_threshold;
                    self.schedule_query(ctx, Duration::ZERO);
                }
                Event::Ready(Err(error)) => self.problem = Some(error.to_string()),
                Event::Tree(Ok(tree)) => {
                    self.pending_folders.clear();
                    if self
                        .tree
                        .as_ref()
                        .is_some_and(|previous| previous.synonyms != tree.synonyms)
                    {
                        self.synonyms_text = None;
                    }
                    if self.prefs.filters.library.is_some_and(|id| {
                        !tree
                            .libraries
                            .iter()
                            .any(|library| library.id == id && library.enabled)
                    }) {
                        self.prefs.filters.library = None;
                        self.prefs.filters.folder = None;
                        self.changed(ctx);
                    }
                    self.tree = Some(tree);
                }
                Event::Folder(lib, folder, Ok(rows)) => {
                    self.pending_folders.remove(&(lib, folder));
                    if let Some(tree) = &mut self.tree {
                        tree.folders.insert((lib, Some(folder)), rows);
                    }
                }
                Event::Folder(lib, folder, Err(error)) => {
                    self.pending_folders.remove(&(lib, folder));
                    self.expanded.remove(&(lib, folder));
                    self.problem = Some(error.to_string());
                }
                Event::Tree(Err(error)) => self.problem = Some(error.to_string()),
                Event::Browse(request, result, restore)
                    if request.generation == self.workers.browse_generation.load(Relaxed) =>
                {
                    self.pending_query = false;
                    match result {
                        Ok(mut rows) => {
                            self.has_more = rows.len() > PAGE;
                            rows.truncate(PAGE);
                            if self.mark_all {
                                self.marked
                                    .extend(rows.iter().map(|row| (row.id, row.source.clone())));
                            }
                            if request.after == 0 {
                                if self.restore_query {
                                    self.restore_query = false;
                                } else if self.query_history.get(self.query_cursor)
                                    != Some(&request.filters)
                                {
                                    if !self.query_history.is_empty() {
                                        self.query_history.truncate(self.query_cursor + 1);
                                    }
                                    self.query_history.push(request.filters.clone());
                                    if self.query_history.len() > 40 {
                                        self.query_history.remove(0);
                                    }
                                    self.query_cursor = self.query_history.len() - 1;
                                }
                                self.rows = rows;
                                self.applied = Some(request.filters);
                            } else {
                                self.rows.extend(rows);
                            }
                            if request.restore.is_some() {
                                if self.selected.is_none() {
                                    if let Some(asset) = restore {
                                        self.select(*asset, false, ctx);
                                    } else {
                                        self.prefs.selection = None;
                                    }
                                }
                                self.restore = false;
                            }
                            if let Some(current) = &mut self.selected
                                && let Some(index) =
                                    self.rows.iter().position(|row| row.id == current.id)
                            {
                                let row = &self.rows[index];
                                let changed = current.source != row.source
                                    || current.mtime_ns != row.mtime_ns
                                    || current.size != row.size
                                    || current.state != row.state;
                                if changed {
                                    self.select(row.clone(), false, ctx);
                                } else {
                                    *current = row.clone();
                                }
                            }
                            if self.mark_all {
                                self.mark_all = self.has_more;
                                if self.has_more
                                    && let Some(last) = self.rows.last()
                                {
                                    self.dispatch_query(last.id);
                                }
                            }
                        }
                        Err(error) => self.problem = Some(error.to_string()),
                    }
                }
                Event::Wave(id, result) if id == self.workers.wave_generation.load(Relaxed) => {
                    self.timeline.pending = false;
                    match result {
                        Ok(wave) if !self.editor.active() => self.timeline.set_wave(wave),
                        Ok(_) => {}
                        Err(error) => self.timeline.error = Some(error.to_string()),
                    }
                }
                Event::Asset(token, result)
                    if self.similar.source.is_some() && self.ranked_pick == token =>
                {
                    match result {
                        Ok(Some(asset)) if self.ranked_random => self.play_random(*asset, ctx),
                        Ok(Some(asset)) => self.select(*asset, self.ranked_autoplay, ctx),
                        Ok(None) => {
                            self.problem =
                                Some("This result is no longer available. Refresh Similar.".into())
                        }
                        Err(error) => self.problem = Some(error.to_string()),
                    }
                }
                Event::Random(token, query, result)
                    if self.random_request == token
                        && self.workers.browse_generation.load(Relaxed) == query
                        && !self.explore.open
                        && self.similar.source.is_none() =>
                {
                    match result {
                        Ok(Some(asset)) => self.play_random(*asset, ctx),
                        Ok(None) => self.notice = "No samples match the current filters".into(),
                        Err(error) => self.problem = Some(error.to_string()),
                    }
                }
                Event::SearchKeywords(result) => {
                    self.keywords_pending = false;
                    self.search_keywords = Some(result.unwrap_or_default());
                }
                Event::IndexBrowseReady => {
                    let _ = self.workers.read.send(Read::Tree);
                    self.schedule_query(ctx, Duration::ZERO);
                }
                Event::Projects(Ok(projects), preferred, status) => {
                    self.projects.replace(projects, preferred);
                    self.prefs.project = self.projects.current;
                    self.mark_dirty(ctx);
                    if let Some(status) = status {
                        self.notice = status;
                    }
                }
                Event::Projects(Err(error), ..) => self.problem = Some(error.to_string()),
                Event::Progress(progress) => self.notice = progress,
                Event::Written(result, indexed) => {
                    if indexed {
                        self.indexing = false;
                    }
                    match result {
                        Ok(status) => {
                            if indexed {
                                self.search_keywords = None;
                            }
                            self.notice = status;
                            let _ = self.workers.read.send(Read::Tree);
                            let _ = self.workers.read.send(Read::Projects);
                            self.schedule_query(ctx, Duration::ZERO);
                        }
                        Err(error) => self.problem = Some(error.to_string()),
                    }
                }
                Event::Saved(Err(error)) => {
                    self.problem = Some(format!("Workspace save failed · {error}"))
                }
                _ => {}
            }
        }
        for result in self.editor.poll() {
            match result {
                EditUpdate::Loaded(wave, region) => {
                    if region {
                        self.stop();
                        self.timeline.cursor = 0;
                        self.timeline.selection = None;
                        self.timeline.view = None;
                    }
                    self.timeline.pending = false;
                    self.timeline.error = None;
                    self.timeline.set_wave(wave);
                    if self.prefs.timeline.wave_mode.spectrum() {
                        self.editor.spectrum();
                    }
                }
                EditUpdate::Wave(wave, changed_time) => {
                    self.stop();
                    self.timeline.pending = false;
                    self.timeline.error = None;
                    if changed_time {
                        self.timeline.selection = None;
                        self.timeline.cursor = 0;
                        self.timeline.view = None;
                    }
                    self.timeline.selection = self
                        .timeline
                        .selection
                        .filter(|&(start, end)| start < end && end <= wave.frames);
                    self.timeline.cursor = self.timeline.cursor.min(wave.frames.saturating_sub(1));
                    self.timeline.wave = Some(wave);
                    self.refresh_spectrum();
                }
                EditUpdate::View(wave) => {
                    let end =
                        wave.first + (wave.bins.len() / wave.channels.max(1)) as u64 * wave.step;
                    let current = self.timeline.view.unwrap_or((0, wave.frames));
                    if wave.first == current.0 && end >= current.1 {
                        self.timeline.set_wave(wave);
                    } else {
                        self.editor.view(self.timeline.view);
                    }
                }
                EditUpdate::Spectrum(image) if self.prefs.timeline.wave_mode.spectrum() => {
                    self.timeline.spectrum = Some(ctx.load_texture(
                        "sample-spectrum",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                EditUpdate::Spectrum(_) => {}
                EditUpdate::Played(wave) => {
                    self.timeline.wave = Some(wave);
                    self.refresh_spectrum();
                    self.play();
                }
                EditUpdate::Saved(path, version) => {
                    self.notice = format!("Saved {}", path.display());
                    if version {
                        let _ = self.workers.read.send(Read::Tree);
                        self.schedule_query(ctx, Duration::ZERO);
                    }
                    if self.save_before_open {
                        self.save_before_open = false;
                        if let Some(next) = self.open_after_edit.take() {
                            self.editor.reset();
                            self.open(next, ctx);
                        }
                    }
                }
                EditUpdate::DragReady(path, continue_drag) => {
                    if continue_drag
                        && ctx.input(|input| input.pointer.primary_down())
                        && let Err(error) = crate::native_drag::files(std::slice::from_ref(&path))
                    {
                        self.problem = Some(error.to_string());
                    }

                    self.notice = format!("Ready to drag {}", path.display());
                }
                EditUpdate::DraftsAvailable(count) => {
                    self.notice =
                        format!("{count} recoverable draft(s) · File → Recover working draft");
                }
                EditUpdate::Recovered(source, wave, selection, cursor, original_changed) => {
                    self.stop();
                    self.explore.open = false;
                    self.selected = self.rows.iter().find(|row| row.source == source).cloned();
                    self.prefs.selection =
                        self.selected.as_ref().map(|row| (row.id, row.path.clone()));
                    self.project_source = self.selected.is_none().then_some(source);
                    self.prefs.editor_open = true;
                    let frames = wave.frames;
                    self.timeline = Timeline::new(Some(frames));
                    self.timeline.bpm = self.selected.as_ref().and_then(|row| row.bpm);
                    self.timeline.set_wave(wave);
                    self.timeline.cursor = cursor.min(frames);
                    self.timeline.selection =
                        selection.filter(|&(start, end)| start < end && end <= frames);
                    self.refresh_spectrum();
                    self.notice = if original_changed {
                        "Draft recovered. Use Save As to keep the audio because the original changed.".into()
                    } else {
                        "Working draft recovered".into()
                    };
                    self.mark_dirty(ctx);
                }
                EditUpdate::Error(error) => {
                    self.problem = Some(error);
                    self.save_before_open = false;
                }
            }
        }
        let selected = self.explore.selected.clone();
        let pending = self.explore.pending;
        if let Some(error) = self.explore.poll() {
            self.problem = Some(format!("Explore failed · {error}"));
        } else if pending && !self.explore.pending && self.explore.open {
            if self.explore.selected.is_none()
                && let Some(path) = self.prefs.explore_selection.clone()
                && self
                    .explore
                    .listing
                    .as_ref()
                    .is_some_and(|listing| listing.entries.iter().any(|entry| entry.path == path))
            {
                self.select_explore(path, false);
            }
            if selected != self.explore.selected {
                self.stop();
                self.reset_timeline();
            } else if selected.is_some() {
                self.refresh_wave();
            }
        }
        while let Ok(event) = self.recorder.rx.try_recv() {
            match event {
                recording::Event::Sample(progress) => {
                    self.recorder.active = progress.is_some();
                    self.recorder.progress = progress;
                }
                recording::Event::Saved(path, notice) => {
                    self.notice = format!("Recorded {}", path.display());
                    self.problem = notice;
                    let _ = self.workers.read.send(Read::Tree);
                    self.schedule_query(ctx, Duration::ZERO);
                    self.open_or_defer(OpenSource::Project(path, false), ctx);
                }
                recording::Event::Error(error) => self.problem = Some(error),
            }
        }
        while let Ok(event) = self.audio.events.try_recv() {
            match event {
                audio::Event::Device(label) => self.device = label,
                audio::Event::Devices(devices) => self.audio_devices = devices,
                audio::Event::Level(level) => self.peak = level,
                audio::Event::Status(id, state) if id == self.audition_id => {
                    if let State::Playing(frame) = state {
                        self.last_audible = frame;
                        if matches!(self.audition, State::Paused(_)) {
                            continue;
                        }
                    }
                    if matches!(state, State::Idle | State::Ended | State::Failed(_)) {
                        self.audition_looping = false;
                    }
                    self.audition = state;
                }
                _ => {}
            }
        }

        while let Ok((id, result)) = self.similar.events.try_recv() {
            if self.similar.is_current(id) {
                self.similar.pending = false;
                match result {
                    Ok(result) => self.similar.results = Some(result),
                    Err(error) => self.problem = Some(error.to_string()),
                }
            }
        }
        let now = Instant::now();
        if let Some(at) = self.query_at {
            if now >= at {
                self.query_at = None;
                self.dispatch_query(0);
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        if let Some(at) = self.save_at {
            if now >= at && !self.indexing {
                self.save_at = None;
                let _ = self
                    .workers
                    .write
                    .send(Write::Save(Box::new(self.prefs.clone()), None));
            } else if now < at {
                ctx.request_repaint_after(at - now);
            }
        }
    }

    fn schedule_query(&mut self, ctx: &egui::Context, wait: Duration) {
        if self.prefs.filters.favorite != Some(true) || self.prefs.filters.library.is_some() {
            self.prefs.favorites_view = false;
        }
        self.similar.invalidate();
        self.ranked_pick += 1;
        self.workers.browse_generation.fetch_add(1, Relaxed);
        self.query_at = Some(Instant::now() + wait);
        self.pending_query = true;
        ctx.request_repaint_after(wait);
    }

    fn dispatch_query(&mut self, after: i64) {
        if after == 0 && !self.indexing {
            self.similar.request(
                &self.prefs.filters,
                self.prefs.similar_weights,
                self.prefs.clap(),
            );
        }
        let generation = self.workers.browse_generation.load(Relaxed);
        self.pending_query = self
            .workers
            .read
            .send(Read::Browse(Browse {
                filters: self.prefs.filters.clone(),
                after,
                generation,
                restore: self.restore.then(|| self.prefs.selection.clone()).flatten(),
            }))
            .is_ok();
        if self.prefs.selection.is_none() {
            self.restore = false;
        }
    }

    fn mark_dirty(&mut self, ctx: &egui::Context) {
        self.save_at = Some(Instant::now() + SAVE_DELAY);
        ctx.request_repaint_after(SAVE_DELAY);
    }

    fn changed(&mut self, ctx: &egui::Context) {
        self.mark_anchor = None;
        self.mark_all = false;
        self.schedule_query(ctx, DEBOUNCE);
        self.mark_dirty(ctx);
    }

    fn clear_similarity(&mut self) {
        self.similar.clear();
        self.similar_source = None;
        self.similar_scroll_top = true;
        self.ranked_pick += 1;
        self.mark_anchor = None;
    }

    fn clear_filters(&mut self, ctx: &egui::Context) {
        self.clear_similarity();
        self.prefs.filters = Filters::default();
        if !self.explore.query.is_empty() {
            self.explore.query.clear();
            self.explore.filter();
        }
        self.changed(ctx);
    }

    fn active_path(&self) -> Option<&std::path::Path> {
        if self.explore.open {
            self.explore.current().map(|entry| entry.path.as_path())
        } else if let Some(path) = &self.project_source {
            Some(path.as_path())
        } else {
            self.selected.as_ref().map(|entry| entry.source.as_path())
        }
    }

    fn protect_edit(&mut self, next: OpenSource) -> bool {
        if self.editor.dirty() || self.editor.active() && self.editor.busy {
            self.open_after_edit = Some(next);
            true
        } else {
            self.editor.reset();
            false
        }
    }

    fn open_or_defer(&mut self, source: OpenSource, ctx: &egui::Context) {
        if self.editor.dirty() || self.editor.active() && self.editor.busy {
            self.open_after_edit = Some(source);
        } else {
            self.open(source, ctx);
        }
    }

    fn open(&mut self, source: OpenSource, ctx: &egui::Context) {
        self.editor.reset();
        match source {
            OpenSource::Catalog(row, play) => self.select(*row, play, ctx),
            OpenSource::Explore(path, play) => self.select_explore(path, play),
            OpenSource::Project(path, play) => {
                self.stop();
                self.project_source = Some(path);
                self.explore.open = false;
                self.reset_timeline();
                if play {
                    self.play();
                }
            }
        }
    }

    fn editor_prompt(&mut self, ctx: &egui::Context) {
        if self.open_after_edit.is_none() {
            return;
        }
        if !self.editor.dirty() && !self.editor.busy {
            self.editor.reset();
            if let Some(next) = self.open_after_edit.take() {
                self.open(next, ctx);
            }
            return;
        }
        let mut discard = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("unsaved-edit")).show(ctx, |ui| {
            ui.heading("Save the working edit?");
            ui.label("The selected sample is about to change.");
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!self.editor.busy, |ui| {
                    if ui
                        .add_enabled(
                            self.editor.can_save_version(),
                            egui::Button::new("Save new version"),
                        )
                        .clicked()
                    {
                        self.save_before_open = self.editor.save_version();
                    }
                    discard = ui.button("Discard").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        });
        if cancel {
            self.open_after_edit = None;
        }
        if discard && let Some(next) = self.open_after_edit.take() {
            self.editor.reset();
            self.open(next, ctx);
        }
    }

    fn reset_timeline(&mut self) {
        let frames = if self.explore.open {
            self.explore.current().and_then(|entry| entry.frames)
        } else if self.project_source.is_some() {
            None
        } else {
            self.selected
                .as_ref()
                .and_then(|asset| asset.source_frames)
                .and_then(|frames| u64::try_from(frames).ok())
        };
        self.timeline = Timeline::new(frames);
        self.timeline.bpm = if self.explore.open || self.project_source.is_some() {
            None
        } else {
            self.selected.as_ref().and_then(|row| row.bpm)
        };
        self.refresh_wave();
        if (self.prefs.editor_open || self.prefs.timeline.wave_mode.spectrum())
            && !self.editor.active()
            && !self.editor.busy
            && let Some(path) = self.active_path()
        {
            self.editor.load(path.to_path_buf());
        }
    }

    fn refresh_spectrum(&mut self) {
        self.timeline.spectrum = None;
        if self.prefs.timeline.wave_mode.spectrum() {
            if self.editor.active() {
                self.editor.spectrum();
            } else if !self.editor.busy
                && let Some(path) = self.active_path()
            {
                self.editor.load(path.to_path_buf());
            }
        }
    }

    fn refresh_wave(&mut self) {
        if self.editor.active() {
            self.editor.view(self.timeline.view);
            return;
        }
        let generation = self.workers.wave_generation.fetch_add(1, Relaxed) + 1;
        let item = if self.explore.open {
            self.explore
                .current()
                .map(|entry| (None, entry.path.clone()))
        } else if let Some(path) = &self.project_source {
            Some((None, path.clone()))
        } else {
            self.selected
                .as_ref()
                .map(|asset| (Some(asset.id), asset.source.clone()))
        };
        if let Some((asset_id, path)) = item {
            let frames = self.timeline.frames();
            self.timeline.error = None;
            self.timeline.pending = self
                .workers
                .wave
                .send(WaveRequest {
                    generation,
                    asset_id,
                    path,
                    frames: (frames != 0).then_some(frames),
                    view: self.timeline.view,
                })
                .is_ok();
        }
    }

    fn select(&mut self, asset: AssetRow, play: bool, ctx: &egui::Context) {
        if self.project_source.is_some()
            || self.selected.as_ref().is_none_or(|current| {
                current.id != asset.id
                    || current.source != asset.source
                    || current.mtime_ns != asset.mtime_ns
                    || current.size != asset.size
                    || current.state != asset.state
            })
        {
            if self.protect_edit(OpenSource::Catalog(Box::new(asset.clone()), play)) {
                return;
            }
            self.project_source = None;
            self.prefs.selection = Some((asset.id, asset.path.clone()));
            self.selected = Some(asset);
            if !self.explore.open {
                if !play {
                    self.stop();
                }
                self.reset_timeline();
            }
            self.mark_dirty(ctx);
        }
        if play && !self.explore.open {
            self.play();
        }
    }

    fn send_audio(&self, command: Command) {
        let _ = self.audio.commands.send(command);
    }

    fn stop(&mut self) {
        self.audition_id += 1;
        self.audition = State::Idle;
        self.audition_looping = false;
        self.peak = 0.0;
        self.send_audio(Command::Stop);
    }

    fn play(&mut self) {
        self.play_intent(self.next_skip, 0, self.prefs.looping);
        self.next_skip = false;
    }

    fn play_intent(&mut self, skip: bool, semitones: i8, looping: bool) {
        if self.recorder.active {
            self.recorder.toggle();
            return;
        }
        let Some(path) = self.editor.path().or(self.active_path()) else {
            return;
        };
        let mut request = self.timeline.request(path, looping);
        request.skip_silence = skip && self.prefs.skip_silence;
        request.semitones = semitones;
        request.smooth_start |= semitones != 0;
        self.play_request(request);
    }

    fn play_request(&mut self, mut request: vasilka_engine::worker::Request) {
        if self.editor.path() == Some(request.file.as_path()) {
            request.envelopes = self.editor.live_envelopes();
        }
        self.audition_id += 1;
        self.audition = State::Loading;
        self.audition_looping = request.repeat_from.is_some();
        let modifier = if self.prefs.match_loudness && self.editor.path() == self.active_path()
            || self.prefs.match_loudness && !self.editor.active()
        {
            self.selected
                .as_ref()
                .filter(|row| row.source == request.file)
                .and_then(|row| row.rms.zip(row.peak))
                .filter(|(rms, _)| *rms > -100.0)
                .map_or(0.0, |(rms, peak)| {
                    (-20.0 - rms).min(30.0).min(-1.0 - peak) as f32
                })
        } else {
            0.0
        };
        self.send_audio(Command::Play(self.audition_id, request, modifier));
    }

    fn play_whole(&mut self, asset: AssetRow, ctx: &egui::Context) {
        let source = asset.source.clone();
        let same = self.active_path() == Some(source.as_path());
        self.select(asset, false, ctx);
        if !same && self.open_after_edit.is_some() {
            if let Some(OpenSource::Catalog(_, play)) = &mut self.open_after_edit {
                *play = true;
            }
            return;
        }
        self.timeline.clear_start();
        self.play();
    }

    fn index(&mut self, roots: Vec<PathBuf>) {
        self.index_force(roots, false);
    }

    fn index_force(&mut self, roots: Vec<PathBuf>, force: bool) {
        if self.ready && !self.indexing && !roots.is_empty() {
            self.similar.invalidate();
            self.similar.pending = false;
            self.workers.cancel.store(false, Relaxed);
            self.indexing = self
                .workers
                .write
                .send(Write::Index(Scan {
                    roots,
                    preferred: self.selected.as_ref().map(|asset| asset.source.clone()),
                    force,
                    clap: self.prefs.clap(),
                }))
                .is_ok();
            self.notice = "Indexing…".into();
        }
    }

    fn add_library(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.index(vec![path]);
        }
    }

    fn scope(&mut self, library: Option<i64>, folder: Option<PathBuf>, ctx: &egui::Context) {
        self.prefs.filters.library = library;
        self.prefs.filters.folder = folder;
        self.changed(ctx);
    }

    fn library_panel(&mut self, ctx: &egui::Context) {
        let mut scope = None;
        let mut command = None;
        let mut scan = None;
        let mut expand = Vec::new();
        let mut tag_folder = None;
        let mut changed = false;
        egui::SidePanel::left("libraries")
            .default_width(self.prefs.side_width.clamp(205.0, 380.0))
            .width_range(205.0..=380.0)
            .show(ctx, |ui| {
                ui.heading("Libraries");
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!self.indexing, egui::Button::new("Add folder…"))
                        .clicked()
                    {
                        self.add_library();
                    }
                    let roots = || {
                        self.tree
                            .as_ref()
                            .into_iter()
                            .flat_map(|tree| &tree.libraries)
                            .filter(|lib| lib.enabled)
                            .map(|lib| lib.root.clone())
                            .collect::<Vec<_>>()
                    };
                    if ui
                        .add_enabled(!self.indexing, egui::Button::new("Refresh"))
                        .clicked()
                    {
                        scan = Some((roots(), false));
                    }
                    if self.indexing && ui.button("Cancel").clicked() {
                        self.workers.cancel.store(true, Relaxed);
                    }
                    ui.menu_button("More", |ui| {
                        if ui.button("Re-analyze all").clicked() {
                            scan = Some((roots(), true));
                            ui.close();
                        }
                        if ui.button("Collapse folders").clicked() {
                            self.expanded.clear();
                            ui.close();
                        }
                        if ui.button("Randomize main folder colors").clicked() {
                            command = Some(Write::ColorFolders);
                            ui.close();
                        }
                        if let Some(tree) = &self.tree {
                            let mut inherit = tree.inherits_legacy_colors;
                            if ui
                                .checkbox(&mut inherit, "Use inherited colors for older subfolders")
                                .changed()
                            {
                                command = Some(Write::InheritLegacyColors(inherit));
                                ui.close();
                            }
                        }
                        for (order, label) in [
                            (0, "Catalog order"),
                            (1, "Name A–Z"),
                            (2, "Name Z–A"),
                            (3, "Most files"),
                        ] {
                            if ui
                                .selectable_value(&mut self.prefs.folder_sort, order, label)
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    let active = self.prefs.filters.favorite == Some(true);
                    if ui
                        .selectable_label(
                            !active && self.prefs.filters.library.is_none(),
                            "All samples",
                        )
                        .clicked()
                    {
                        self.prefs.filters.favorite = None;
                        self.prefs.filters.missing = false;
                        scope = Some((None, None));
                    }
                    let favorites = ui.selectable_label(active, "★ Favorites");
                    if favorites.clicked() {
                        self.prefs.favorites_view = true;
                        self.prefs.filters.favorite = Some(true);
                        self.prefs.filters.missing = true;
                        self.prefs.filters.sort = Some((vasilka_catalog::Sort::FavoriteDate, true));
                        scope = Some((None, None));
                    }
                    favorites.context_menu(|ui| {
                        for (sort, reverse, name) in [
                            (vasilka_catalog::Sort::FavoriteDate, true, "Date added"),
                            (vasilka_catalog::Sort::Name, false, "Name"),
                            (vasilka_catalog::Sort::Path, false, "Location"),
                        ] {
                            if ui.button(name).clicked() {
                                self.prefs.favorites_view = true;
                                self.prefs.filters.favorite = Some(true);
                                self.prefs.filters.missing = true;
                                self.prefs.filters.sort = Some((sort, reverse));
                                scope = Some((None, None));
                                ui.close();
                            }
                        }
                        changed |= ui
                            .checkbox(
                                &mut self.prefs.favorite_reveal,
                                "Reveal in library on click",
                            )
                            .changed();
                    });
                });
                ui.separator();
                if let Some(tree) = &self.tree {
                    let height = if self.prefs.show_tags {
                        ui.available_height() * 0.55
                    } else {
                        ui.available_height()
                    };
                    egui::ScrollArea::vertical()
                        .id_salt("library-tree")
                        .max_height(height.max(80.0))
                        .show(ui, |ui| {
                            let mut nav = LibraryTree {
                                tree,
                                expanded: &mut self.expanded,
                                fetch: &mut expand,
                                scope: &mut scope,
                                filters: &self.prefs.filters,
                                order: self.prefs.folder_sort,
                                command: &mut command,
                                tag_folder: &mut tag_folder,
                            };
                            if self.prefs.favorites_view {
                                let query = self.prefs.filters.text.to_lowercase();
                                for folder in tree.prefs.values().filter(|folder| {
                                    folder.favorite
                                        && folder
                                            .path
                                            .to_string_lossy()
                                            .to_lowercase()
                                            .contains(&query)
                                }) {
                                    let item = ui
                                        .selectable_label(
                                            false,
                                            format!(
                                                "★ {}",
                                                folder
                                                    .path
                                                    .file_name()
                                                    .unwrap_or_default()
                                                    .to_string_lossy()
                                            ),
                                        )
                                        .on_hover_text(folder.path.display().to_string());
                                    if item.double_clicked()
                                        || self.prefs.favorite_reveal && item.clicked()
                                    {
                                        let lib = tree
                                            .libraries
                                            .iter()
                                            .filter(|lib| {
                                                lib.enabled && folder.path.starts_with(&lib.root)
                                            })
                                            .max_by_key(|lib| lib.root.components().count());
                                        if let Some(lib) = lib {
                                            *nav.scope =
                                                Some((Some(lib.id), Some(folder.path.clone())));
                                        }
                                    }
                                }
                            }
                            let mut libraries: Vec<_> =
                                tree.libraries.iter().filter(|lib| lib.enabled).collect();
                            match self.prefs.folder_sort {
                                1 => libraries.sort_by_cached_key(|lib| lib.name.to_lowercase()),
                                2 => libraries.sort_by_cached_key(|lib| {
                                    std::cmp::Reverse(lib.name.to_lowercase())
                                }),
                                3 => libraries.sort_by_key(|lib| {
                                    std::cmp::Reverse(
                                        tree.folders
                                            .get(&(lib.id, None))
                                            .into_iter()
                                            .flatten()
                                            .map(|row| row.asset_count)
                                            .sum::<i64>(),
                                    )
                                }),
                                _ => {}
                            }
                            for lib in libraries {
                                let name = folder_label(tree, &lib.root, &lib.name);
                                let opened = egui::CollapsingHeader::new(name)
                                    .id_salt(lib.id)
                                    .show(ui, |ui| {
                                        let folders = tree
                                            .folders
                                            .get(&(lib.id, None))
                                            .map(Vec::as_slice)
                                            .unwrap_or_default();
                                        let count = folders
                                            .iter()
                                            .map(|folder| folder.asset_count)
                                            .sum::<i64>();
                                        let selected = nav.filters.library == Some(lib.id)
                                            && nav.filters.folder.is_none();
                                        if ui
                                            .selectable_label(
                                                selected,
                                                format!("All files · {count}"),
                                            )
                                            .double_clicked()
                                        {
                                            *nav.scope = Some((Some(lib.id), None));
                                        }
                                        nav.show(ui, lib, folders, true);
                                    });
                                let row = opened.header_response.on_hover_text(&lib.display_path);
                                if row.double_clicked() {
                                    *nav.scope = Some((Some(lib.id), None));
                                }
                                if lib.online == Some(false) {
                                    ui.weak("Offline");
                                }
                                row.context_menu(|ui| {
                                    for (label, force) in [
                                        ("Refresh this library", false),
                                        ("Re-analyze this library", true),
                                    ] {
                                        if ui.button(label).clicked() {
                                            scan = Some((vec![lib.root.clone()], force));
                                            ui.close();
                                        }
                                    }
                                    if ui.button("Detach library").clicked() {
                                        *nav.command = Some(Write::Detach(lib.id));
                                        ui.close();
                                    }
                                    if let Some(paths) =
                                        tree.excluded.get(&lib.id).filter(|paths| !paths.is_empty())
                                    {
                                        ui.menu_button("Restore excluded folder", |ui| {
                                            for path in paths {
                                                if ui.button(path.display().to_string()).clicked() {
                                                    *nav.command = Some(Write::Exclude(
                                                        lib.root.clone(),
                                                        path.clone(),
                                                        false,
                                                    ));
                                                    ui.close();
                                                }
                                            }
                                        });
                                    }
                                    nav.context(ui, lib, &lib.root, false);
                                });
                            }
                        });
                }
                if self.prefs.show_tags {
                    changed |= self.tags_panel(ui);
                }
            });
        let mut expanded = self.expanded.iter().copied().collect::<Vec<_>>();
        expanded.sort_unstable();
        if expanded != self.prefs.expanded {
            self.prefs.expanded = expanded;
            self.mark_dirty(ctx);
        }
        if let Some((library, folder)) = scope {
            if self.prefs.filters.favorite == Some(true) && library.is_some() {
                self.prefs.filters.favorite = None;
                self.prefs.filters.missing = false;
            }
            self.scope(library, folder, ctx);
        } else if changed {
            self.changed(ctx);
        }
        if let Some(command) = command {
            let _ = self.workers.write.send(command);
        }
        if let Some((paths, force)) = scan {
            self.index_force(paths, force);
        }
        if let Some((lib, path)) = tag_folder {
            self.folder_tag = Some((lib, path, String::new()));
        }
        for (library, folder) in expand {
            if self.pending_folders.insert((library, folder)) {
                let _ = self.workers.read.send(Read::Folder(library, folder));
            }
        }
        if let Some((id, path, tags)) = &mut self.folder_tag {
            let mut close = false;
            egui::Modal::new(egui::Id::new("folder-tags")).show(ctx, |ui| {
                ui.heading("Add tags to folder");
                ui.label(path.display().to_string());
                ui.add(egui::TextEdit::singleline(tags).hint_text("Comma-separated tags"));
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    if ui
                        .add_enabled(!tags.trim().is_empty(), egui::Button::new("Add tags"))
                        .clicked()
                    {
                        let _ = self.workers.write.send(Write::TagFolder(
                            *id,
                            path.clone(),
                            tags.clone(),
                        ));
                        close = true;
                    }
                });
            });
            if close {
                self.folder_tag = None;
            }
        }
    }

    fn tags_panel(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(tree) = &self.tree else { return false };
        let filters = &mut self.prefs.filters;
        let before = filters.clone();
        ui.separator();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.tag_search).hint_text("Find a tag"));
        });
        ui.horizontal_wrapped(|ui| {
            for (label, class) in [("One-shot", "one-shot"), ("Loop", "loop")] {
                let active = filters.class.as_deref() == Some(class);
                if ui.selectable_label(active, label).clicked() {
                    filters.class = (!active).then(|| class.into());
                }
            }
            if ui.button("Reset tags").clicked() {
                self.tag_search.clear();
                self.tag_target = None;
                filters.class = None;
                filters.tag_tiles = Default::default();
                filters.tags.clear();
                filters.rejected.clear();
                filters.tag_match_all = false;
                filters.single_type = false;
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut filters.single_type, "Single type")
                .changed()
                && filters.single_type
                && filters.tag_tiles[1].len() > 1
            {
                let last = filters.tag_tiles[1].pop().unwrap();
                filters.tag_tiles[1] = vec![last];
            }
            ui.checkbox(&mut filters.tag_match_all, "Match all tags");
        });
        ui.horizontal(|ui| {
            let target = self.tag_target.as_deref().filter(|id| *id != "<no tag>");
            let has_selection = self.selected.is_some() || !self.marked.is_empty();
            if ui.button("New…").clicked() {
                self.new_tag = Some((String::new(), false));
            }
            for (label, include) in [("Assign", true), ("Remove", false)] {
                if ui
                    .add_enabled(has_selection && target.is_some(), egui::Button::new(label))
                    .clicked()
                    && let Some(id) = target
                {
                    let ids = if self.marked.is_empty() {
                        self.selected.iter().map(|row| row.id).collect()
                    } else {
                        self.marked.keys().copied().collect()
                    };
                    let _ = self
                        .workers
                        .write
                        .send(Write::Tag(ids, id.to_owned(), include));
                }
            }
        });
        let query = self.tag_search.to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("tag-rail")
            .show(ui, |ui| {
                for (group, heading) in [(0, "Character / timbre"), (1, "Sample type")] {
                    ui.strong(heading);
                    ui.horizontal_wrapped(|ui| {
                        let labels = tree.tags.iter().filter_map(|(id, label, kind)| {
                            (usize::from(kind == "instrument") == group)
                                .then_some((id.as_str(), label.as_str()))
                        });
                        for (id, name) in (group == 0)
                            .then_some(("<no tag>", "No tag"))
                            .into_iter()
                            .chain(labels)
                        {
                            if !name.to_lowercase().contains(&query) {
                                continue;
                            }
                            let excluded = filters.rejected.split(',').any(|tag| tag.trim() == id);
                            let included = filters.tag_tiles[group].iter().any(|tag| tag == id)
                                || filters.tags.split([',', ';']).any(|tag| tag.trim() == id);
                            let text = if excluded {
                                format!("−{name}")
                            } else {
                                name.into()
                            };
                            let tile = ui.selectable_label(included || excluded, text);
                            if tile.clicked() {
                                self.tag_target = Some(id.into());
                                remove_tag(&mut filters.rejected, id, ',');
                                if included {
                                    filters.tag_tiles[group].retain(|tag| tag != id);
                                    remove_tag(&mut filters.tags, id, ';');
                                } else {
                                    if group == 1 && filters.single_type {
                                        filters.tag_tiles[1].clear();
                                    }
                                    filters.tag_tiles[group].push(id.into());
                                }
                            } else if tile.secondary_clicked() {
                                self.tag_target = Some(id.into());
                                toggle_tag(&mut filters.rejected, id, ',');
                                filters.tag_tiles[group].retain(|tag| tag != id);
                                remove_tag(&mut filters.tags, id, ';');
                            }
                        }
                    });
                }
            });
        if let Some((label, instrument)) = &mut self.new_tag {
            let mut close = false;
            let response = egui::Modal::new(egui::Id::new("define-tag")).show(ui.ctx(), |ui| {
                ui.heading("New tag");
                ui.text_edit_singleline(label);
                ui.horizontal(|ui| {
                    ui.selectable_value(instrument, false, "Character / timbre");
                    ui.selectable_value(instrument, true, "Sample type");
                });
                ui.horizontal(|ui| {
                    close = ui.button("Cancel").clicked();
                    if ui
                        .add_enabled(!label.trim().is_empty(), egui::Button::new("Create"))
                        .clicked()
                    {
                        let _ = self
                            .workers
                            .write
                            .send(Write::DefineTag(label.clone(), *instrument));
                        close = true;
                    }
                });
            });
            if close || response.should_close() {
                self.new_tag = None;
            }
        }
        *filters != before
    }

    fn open_explore(&mut self, root: PathBuf, ctx: &egui::Context) {
        self.stop();
        self.prefs.explore_recents.retain(|recent| recent != &root);
        self.prefs.explore_recents.insert(0, root.clone());
        self.prefs.explore_recents.truncate(12);
        self.explore.load(root);
        self.reset_timeline();
        self.mark_dirty(ctx);
    }

    fn select_explore(&mut self, path: PathBuf, play: bool) {
        if self.explore.selected.as_ref() != Some(&path) {
            if self.protect_edit(OpenSource::Explore(path.clone(), play)) {
                return;
            }
            if !play {
                self.stop();
            }
            self.explore.selected = Some(path.clone());
            self.prefs.explore_selection = Some(path);
            self.reset_timeline();
        }
        if play {
            self.timeline.selection = None;
            self.timeline.cursor = 0;
            self.play();
        }
    }

    fn explore_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("explore-folders")
            .default_width(self.prefs.side_width.clamp(205.0, 380.0))
            .width_range(205.0..=380.0)
            .show(ctx, |ui| {
                ui.heading("Explore");
                ui.horizontal(|ui| {
                    if ui.button("Open folder…").clicked()
                        && let Some(root) = rfd::FileDialog::new().pick_folder()
                    {
                        self.open_explore(root, ctx);
                    }
                    ui.menu_button("Recent", |ui| {
                        let mut selected = None;
                        for root in &self.prefs.explore_recents {
                            if ui
                                .button(
                                    root.file_name()
                                        .unwrap_or(root.as_os_str())
                                        .to_string_lossy(),
                                )
                                .on_hover_text(root.display().to_string())
                                .clicked()
                            {
                                selected = Some(root.clone());
                                ui.close();
                            }
                        }
                        if let Some(root) = selected {
                            self.open_explore(root, ctx);
                        }
                    });
                });
                if let Some(root) = self.explore.root.clone() {
                    ui.label(root.display().to_string());
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!self.explore.pending, egui::Button::new("Refresh"))
                            .clicked()
                        {
                            self.explore.load(root.clone());
                        }
                        if self.explore.pending && ui.button("Cancel").clicked() {
                            self.explore.cancel();
                        }
                    });
                    if ui
                        .add_enabled(
                            !self.indexing && !self.explore.pending,
                            egui::Button::new("Add as library"),
                        )
                        .clicked()
                    {
                        self.index(vec![root]);
                    }
                }
                ui.separator();
                let mut selected = None;
                if let Some(listing) = &self.explore.listing {
                    egui::ScrollArea::vertical()
                        .id_salt("explore-tree")
                        .show(ui, |ui| {
                            let active = &self.explore.folder;
                            if ui
                                .selectable_label(
                                    active.as_os_str().is_empty(),
                                    format!("All files · {}", listing.folders.count),
                                )
                                .clicked()
                            {
                                selected = Some(PathBuf::new());
                            }
                            explore_tree(
                                ui,
                                Path::new(""),
                                &listing.folders,
                                active,
                                &mut selected,
                            );
                        });
                }
                if let Some(folder) = selected {
                    self.explore.folder = folder;
                    self.explore.filter();
                }
            });
    }

    fn explore_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_sized(
                    [(ui.available_width() - 112.0).clamp(100.0, 680.0), 30.0],
                    egui::TextEdit::singleline(&mut self.explore.query)
                        .hint_text("Search filenames and paths"),
                )
                .changed()
            {
                self.explore.filter();
            }
            if ui.button("Clear filters").clicked() {
                self.clear_filters(ctx);
            }
            if self.explore.pending {
                ui.spinner();
            }
        });
        if let Some(listing) = &self.explore.listing {
            let count = self.explore.visible.len();
            ui.label(format!(
                "{count} files · {} unreadable or unsupported",
                listing.skipped
            ));
            if count == 0 {
                ui.label("No matching audio files");
            }
        } else {
            ui.label(if self.explore.pending {
                "Reading audio headers…"
            } else {
                "Open or drop a folder to browse audio without indexing"
            });
            return;
        }
        let name_width = (ui.available_width() - 335.0).max(125.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            cell(ui, "Sample", name_width, true);
            for header in ["Time", "Rate", "Channels", "Bits"] {
                cell(ui, header, 80.0, true);
            }
        });
        ui.separator();
        let mut clicked = None;
        let mut drag = None;
        let mut edit = None;
        let mut similar = None;
        let mut project = None;
        egui::ScrollArea::vertical()
            .id_salt("explore-files")
            .auto_shrink([false, false])
            .show_rows(ui, 27.0, self.explore.visible.len(), |ui, visible| {
                for index in visible {
                    let Some(entry) = self.explore.get(index) else {
                        continue;
                    };
                    ui.push_id(&entry.path, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let response = ui
                                .add_sized(
                                    [name_width, 27.0],
                                    egui::Button::selectable(
                                        self.explore.selected.as_ref() == Some(&entry.path),
                                        &entry.name,
                                    )
                                    .truncate()
                                    .sense(egui::Sense::click_and_drag()),
                                )
                                .on_hover_text(&entry.display);
                            if response.clicked() {
                                clicked = Some(entry.path.clone());
                            }
                            if response.drag_started() {
                                drag = Some(entry.path.clone());
                            }
                            response.context_menu(|ui| {
                                if ui.button("Preview").clicked() {
                                    clicked = Some(entry.path.clone());
                                    ui.close();
                                }
                                if ui.button("Edit sample").clicked() {
                                    edit = Some(entry.path.clone());
                                    ui.close();
                                }
                                if ui.button("Similar").clicked() {
                                    similar = Some(entry.path.clone());
                                    ui.close();
                                }
                                if self.projects.destination().is_some()
                                    && ui.button("Add to project").clicked()
                                {
                                    project = Some(entry.path.clone());
                                    ui.close();
                                }
                                if ui.button("Copy name").clicked() {
                                    ctx.copy_text(entry.name.clone());
                                    ui.close();
                                }
                                if ui.button("Copy file").clicked() {
                                    if let Err(error) =
                                        arboard::Clipboard::new().and_then(|mut clip| {
                                            clip.set().file_list(std::slice::from_ref(&entry.path))
                                        })
                                    {
                                        self.problem = Some(error.to_string());
                                    }
                                    ui.close();
                                }
                                if ui.button("Show in folder").clicked() {
                                    if let Err(error) = crate::native_drag::reveal(&entry.path) {
                                        self.problem = Some(error.to_string());
                                    }
                                    ui.close();
                                }
                            });
                            let duration = entry.frames.map_or_else(
                                || "—".into(),
                                |frames| timeline::clock(frames as f64 / f64::from(entry.rate)),
                            );
                            cell(ui, duration, 80.0, false);
                            cell(
                                ui,
                                format!("{:.1} k", f64::from(entry.rate) / 1000.0),
                                80.0,
                                false,
                            );
                            cell(ui, entry.channels.to_string(), 80.0, false);
                            cell(
                                ui,
                                entry
                                    .bits
                                    .map_or_else(|| "—".into(), |bits| bits.to_string()),
                                80.0,
                                false,
                            );
                        })
                    });
                }
            });
        if let Some(path) = clicked {
            self.select_explore(path, true);
        }
        if let Some(path) = drag
            && let Err(error) = crate::native_drag::files(&[path])
        {
            self.problem = Some(error.to_string());
        }
        if let Some(path) = project {
            self.add_to_project(Some(path));
        }
        if let Some(path) = edit {
            self.prefs.editor_open = true;
            self.mark_dirty(ctx);
            self.select_explore(path.clone(), false);
            if self.open_after_edit.is_none() && !self.editor.active() && !self.editor.busy {
                self.editor.load(path);
            }
        }
        if let Some(path) = similar {
            self.open_or_defer(OpenSource::Project(path.clone(), false), ctx);
            if self.open_after_edit.is_none() {
                self.begin_path_similar(path, None);
            }
        }
    }

    fn navigation(&mut self, ctx: &egui::Context) {
        let expanded = self.prefs.navigation_expanded;
        egui::SidePanel::left("navigation")
            .exact_width(if expanded { 125.0 } else { 42.0 })
            .resizable(false)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                let width = ui.available_width();
                let (icon, label) = if expanded {
                    (Icon::Collapse, "Collapse view")
                } else {
                    (Icon::Expand, "Expand view")
                };
                if ui
                    .add_sized(
                        [width, 28.0],
                        self.icons.button(ui, icon, label, expanded, false),
                    )
                    .on_hover_text(label)
                    .clicked()
                {
                    self.prefs.navigation_expanded = !expanded;
                    self.mark_dirty(ctx);
                }
                ui.separator();

                let libraries = !self.explore.open && !self.prefs.show_projects;
                let items = [
                    (
                        Icon::Libraries,
                        "Libraries",
                        libraries && self.prefs.show_libraries && !self.prefs.favorites_view,
                    ),
                    (Icon::Explore, "Explore", self.explore.open),
                    (
                        Icon::Projects,
                        "Projects",
                        self.prefs.show_projects && !self.explore.open,
                    ),
                    (
                        Icon::Favorites,
                        "Favorites",
                        libraries && self.prefs.favorites_view,
                    ),
                    (Icon::Tags, "Tags", libraries && self.prefs.show_tags),
                ];
                for (icon, label, active) in items {
                    let button = self.icons.button(ui, icon, label, expanded, active);
                    let explore = matches!(icon, Icon::Explore) && !active;
                    let switches_explore = self.explore.open != explore;
                    let response = ui
                        .add_enabled_ui(!switches_explore || !self.editor.dirty(), |ui| {
                            ui.add_sized([width, 29.0], button)
                        })
                        .inner
                        .on_hover_text(label);
                    if !response.clicked() {
                        continue;
                    }
                    let was_exploring = self.explore.open;
                    self.explore.open = explore;
                    if was_exploring != self.explore.open {
                        self.editor.reset();
                        self.stop();
                        self.reset_timeline();
                    }
                    match icon {
                        Icon::Libraries => {
                            self.prefs.show_libraries = !active;
                            self.prefs.show_projects = false;
                            if self.prefs.favorites_view {
                                self.prefs.filters.favorite = None;
                                self.prefs.filters.missing = false;
                                self.prefs.filters.sort = None;
                                self.scope(None, None, ctx);
                            }
                        }
                        Icon::Projects => self.prefs.show_projects = !active,
                        Icon::Favorites => {
                            self.prefs.show_libraries = true;
                            self.prefs.show_projects = false;
                            self.prefs.favorites_view = true;
                            self.prefs.filters.favorite = Some(true);
                            self.prefs.filters.missing = true;
                            self.prefs.filters.sort =
                                Some((vasilka_catalog::Sort::FavoriteDate, true));
                            self.scope(None, None, ctx);
                        }
                        Icon::Tags => {
                            self.prefs.show_libraries = true;
                            self.prefs.show_projects = false;
                            self.prefs.show_tags = !active;
                        }
                        _ => {}
                    }
                    self.mark_dirty(ctx);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    if ui
                        .add_sized(
                            [width, 29.0],
                            self.icons
                                .button(ui, Icon::Settings, "Preferences", expanded, false),
                        )
                        .on_hover_text("Preferences")
                        .clicked()
                    {
                        self.audio_options = true;
                        self.send_audio(Command::Devices);
                    }
                });
            });
    }

    fn top(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(self.icons.logo().alt_text("Vasilka"));
                ui.label(RichText::new("Vasilka").strong());
                ui.menu_button("File", |ui| {
                    if ui.button("Add library…").clicked() {
                        self.add_library();
                        ui.close();
                    }
                    if ui
                        .add_enabled(!self.editor.dirty(), egui::Button::new("Explore folder…"))
                        .clicked()
                        && let Some(root) = rfd::FileDialog::new().pick_folder()
                    {
                        self.editor.reset();
                        self.open_explore(root, ctx);
                        ui.close();
                    }
                    if !self.prefs.explore_recents.is_empty() {
                        ui.menu_button("Recent folders", |ui| {
                            for root in self.prefs.explore_recents.clone() {
                                if ui
                                    .add_enabled(
                                        !self.editor.dirty(),
                                        egui::Button::new(root.display().to_string()),
                                    )
                                    .clicked()
                                {
                                    self.editor.reset();
                                    self.open_explore(root, ctx);
                                    ui.close();
                                }
                            }
                        });
                    }
                    if ui
                        .add_enabled(!self.indexing, egui::Button::new("Import Python catalog…"))
                        .clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("SQLite catalog", &["sqlite", "sqlite3", "db"])
                            .pick_file()
                    {
                        self.indexing = self.workers.write.send(Write::ImportPython(path)).is_ok();
                        self.notice = "Importing Python catalog…".into();
                        ui.close();
                    }
                    ui.menu_button("Recover working draft", |ui| {
                        if self.editor.recovery_choices.is_empty() {
                            ui.label("No saved recovery checkpoints");
                        }
                        for draft in self.editor.recovery_choices.clone() {
                            let name = draft
                                .source
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy();
                            let response = ui
                                .add_enabled(
                                    !self.editor.dirty() && !self.editor.busy,
                                    egui::Button::new(name.as_ref()),
                                )
                                .on_hover_text(draft.source.display().to_string());
                            if response.clicked() {
                                self.editor.recover_draft(draft.id.clone());
                                ui.close();
                            }
                            response.context_menu(|ui| {
                                if ui.button("Discard this recovery checkpoint").clicked() {
                                    self.editor.discard_draft(draft.id.clone());
                                    ui.close();
                                }
                            });
                        }
                        if ui.button("Refresh checkpoints").clicked() {
                            self.editor.refresh_recovery();
                        }
                    });
                    if ui.button("New project…").clicked() {
                        self.prefs.show_projects = true;
                        self.explore.open = false;
                        self.projects.create();
                        self.mark_dirty(ctx);
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            self.projects.current.is_some(),
                            egui::Button::new("Export project…"),
                        )
                        .clicked()
                    {
                        if let Some(change) = self.projects.export() {
                            self.project_change(change);
                        }
                        ui.close();
                    }
                    if ui
                        .add_enabled(!self.indexing, egui::Button::new("Batch tools…"))
                        .clicked()
                    {
                        self.batch = Some(BatchSettings::default());
                        ui.close();
                    }
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        ui.close();
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui.button("Theme, audio and shortcuts…").clicked() {
                        self.audio_options = true;
                        self.send_audio(Command::Devices);
                        ui.close();
                    }
                    if ui
                        .checkbox(&mut self.prefs.show_sample_view, "Show Sample View")
                        .changed()
                    {
                        if !self.prefs.show_sample_view {
                            self.stop();
                        }
                        self.mark_dirty(ctx);
                    }
                    if ui
                        .checkbox(&mut self.prefs.show_sample_list, "Show Sample List")
                        .changed()
                    {
                        self.mark_dirty(ctx);
                    }
                    if ui
                        .checkbox(
                            &mut self.prefs.timeline.timestamp,
                            "Show playhead timestamp",
                        )
                        .changed()
                    {
                        self.mark_dirty(ctx);
                    }
                    if ui
                        .checkbox(&mut self.prefs.timeline.markers, "Show WAV cues")
                        .changed()
                    {
                        self.mark_dirty(ctx);
                    }
                    if ui
                        .checkbox(&mut self.prefs.timeline.follow, "Follow playhead")
                        .changed()
                    {
                        self.mark_dirty(ctx);
                    }
                });
                ui.menu_button("Playback", |ui| {
                    let auto = ui
                        .checkbox(&mut self.prefs.auto_play, "Auto-play")
                        .changed();
                    let loudness = ui
                        .checkbox(&mut self.prefs.match_loudness, "Match loudness")
                        .changed();
                    let skip = ui
                        .checkbox(&mut self.prefs.skip_silence, "Skip silence")
                        .changed();
                    if auto || loudness || skip {
                        self.mark_dirty(ctx);
                    }
                    ui.separator();
                    ui.label(&self.device);
                });
                if self.prefs.show_sample_view {
                    ui.separator();
                    ui.add_enabled_ui(self.ready, |ui| self.transport(ui, ctx));
                }
            });
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.pending_query || self.indexing || !self.ready && self.problem.is_none() {
                    ui.spinner();
                }
                ui.label(format!(
                    "{}{}",
                    if self.explore.open {
                        self.explore.visible.len()
                    } else if self.similar.source.is_some() {
                        1 + self
                            .similar
                            .results
                            .as_ref()
                            .map_or(0, |result| result.rows.len())
                    } else {
                        self.rows.len()
                    },
                    if self.has_more && !self.explore.open && self.similar.source.is_none() {
                        "+"
                    } else {
                        ""
                    }
                ));
                ui.separator();
                if let Some(problem) = &self.problem {
                    if ui.button("Dismiss").clicked() {
                        self.problem = None;
                    } else {
                        ui.colored_label(Color32::LIGHT_RED, problem);
                    }
                } else {
                    ui.label(&self.notice);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let name = self.db.file_name().unwrap_or_default().to_string_lossy();
                    ui.label(name.as_ref())
                        .on_hover_text(self.db.display().to_string());
                });
            });
        });
    }

    fn search_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            let response = ui.add_sized(
                [(ui.available_width() - 295.0).max(105.0), 30.0],
                egui::TextEdit::singleline(&mut self.prefs.filters.text)
                    .id(egui::Id::new("sample-search-text"))
                    .hint_text("Search samples, paths and tags"),
            );
            if response.changed() {
                self.changed(ctx);
            }
            if self.apply_search_suggestion(&response) {
                self.changed(ctx);
            }
            if (response.has_focus() || response.lost_focus())
                && ui.input(|input| input.key_pressed(egui::Key::Enter))
            {
                self.schedule_query(ctx, Duration::ZERO);
            }
            if ui
                .add_enabled(
                    !self.indexing && self.selected.is_some(),
                    egui::Button::new("Similar"),
                )
                .clicked()
                && let Some(asset) = self.selected.clone()
            {
                self.begin_similar(asset, self.timeline.selection);
            }
            if ui.selectable_label(self.show_filters, "Filters").clicked() {
                self.show_filters = !self.show_filters;
            }
            let random = ui.button("Random");
            if random.clicked() {
                self.random();
            }
            random.context_menu(|ui| {
                for row in self.random_history.clone().into_iter().rev() {
                    if ui.button(&row.filename).on_hover_text(&row.path).clicked() {
                        self.play_random(row, ctx);
                        ui.close();
                    }
                }
            });
            if ui.button("Clear filters").clicked() {
                self.clear_filters(ctx);
            }
        });
        if self.show_filters {
            self.filters(ui, ctx);
        }
    }

    fn apply_search_suggestion(&mut self, field: &egui::Response) -> bool {
        if !self.ready || !(field.has_focus() || field.lost_focus()) {
            return false;
        }
        let query = &self.prefs.filters.text;
        let tail = query
            .rsplit_once(char::is_whitespace)
            .map_or(query.as_str(), |(_, tail)| tail);
        let prefix = tail.trim_start_matches('-');
        if prefix.is_empty() || !prefix.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return false;
        }
        let Some(keywords) = &self.search_keywords else {
            if !self.keywords_pending {
                self.keywords_pending = self.workers.read.send(Read::SearchKeywords).is_ok();
            }
            return false;
        };
        let lower = prefix.to_ascii_lowercase();
        let matches = keywords
            .iter()
            .filter(|word| word.starts_with(&lower) && *word != &lower)
            .take(8)
            .collect::<Vec<_>>();
        if matches.is_empty() {
            return false;
        }
        let mut selected = None;
        egui::Popup::from_response(field)
            .id(field.id.with("keyword-suggestions"))
            .width(field.rect.width())
            .open(true)
            .show(|ui| {
                for word in matches {
                    if ui.selectable_label(false, word).clicked() {
                        selected = Some(word);
                    }
                }
            });
        if let Some(word) = selected {
            let start = query.len() - prefix.len();
            self.prefs.filters.text.replace_range(start.., word);
            field.request_focus();
            return true;
        }
        false
    }

    fn filters(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let previous = self.prefs.filters.clone();
        let filters = &mut self.prefs.filters;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut filters.class, None, "Any class");
            ui.selectable_value(&mut filters.class, Some("one-shot".into()), "One-shot");
            ui.selectable_value(&mut filters.class, Some("loop".into()), "Loop");
            ui.separator();
            ui.selectable_value(&mut filters.favorite, None, "Any favorite");
            ui.selectable_value(&mut filters.favorite, Some(true), "Only favorites");
            ui.selectable_value(&mut filters.favorite, Some(false), "Exclude favorites");
            ui.checkbox(&mut filters.hidden, "Include hidden");
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut filters.tags)
                    .hint_text("Include tags")
                    .desired_width(200.0),
            )
            .on_hover_text("Separate alternatives with commas and groups with semicolons");
            ui.add(
                egui::TextEdit::singleline(&mut filters.rejected)
                    .hint_text("Exclude tags")
                    .desired_width(200.0),
            );
        });
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("numeric-field")
                .selected_text(self.filter_field)
                .show_ui(ui, |ui| {
                    for field in [
                        "duration",
                        "rate",
                        "channels",
                        "bits",
                        "peak",
                        "rms",
                        "crest",
                        "midi",
                        "pitch-class",
                        "frequency",
                        "bpm",
                        "brightness",
                        "harmonicity",
                        "noisiness",
                    ] {
                        ui.selectable_value(&mut self.filter_field, field, field);
                    }
                });
            let bounds = filters.ranges.entry(self.filter_field.into()).or_default();
            bound(ui, "Min", &mut bounds.0);
            bound(ui, "Max", &mut bounds.1);
            if let Some((Some(min), Some(max))) = filters.ranges.get(self.filter_field)
                && min > max
            {
                ui.colored_label(Color32::LIGHT_RED, "Min exceeds max");
            }
            filters
                .ranges
                .retain(|_, (min, max)| min.is_some() || max.is_some());
            if ui.button("Clear ranges").clicked() {
                filters.ranges.clear();
            }
        });
        if self.prefs.filters != previous {
            self.changed(ctx);
        }
    }

    fn transport(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let toolbar = self.prefs.toolbar;
        let has_sample = self.active_path().is_some() || self.editor.active();
        if toolbar.playback && !self.recorder.active {
            let looping = self.prefs.looping || self.audition_looping;
            let (icon, label) = if looping {
                (Icon::Infinity, "Play loop")
            } else {
                (Icon::Play, "Play")
            };
            let play = ui
                .add_enabled(
                    has_sample,
                    self.icons.button(ui, icon, label, false, looping),
                )
                .on_hover_text("Play · right-click to toggle Loop");
            let mut loop_changed = false;
            let mut restart = false;
            if play.secondary_clicked() {
                self.prefs.looping = !self.prefs.looping;
                loop_changed = true;
                restart = self.prefs.looping && self.timeline.selection.is_some();
            }
            if ui
                .add(self.icons.button(ui, Icon::Stop, "Stop", false, false))
                .on_hover_text("Stop")
                .clicked()
            {
                self.stop();
            }
            if ui
                .add(
                    self.icons
                        .button(ui, Icon::Loop, "Loop", false, self.prefs.looping),
                )
                .on_hover_text("Loop · Shift+Space loops the current audition")
                .clicked()
            {
                self.prefs.looping = !self.prefs.looping;
                loop_changed = true;
            }
            if loop_changed {
                self.mark_dirty(ctx);
                if matches!(self.audition, State::Playing(_) | State::Loading) {
                    if let State::Playing(frame) = self.audition {
                        self.timeline.cursor = frame;
                    }
                    restart = true;
                }
            }
            if restart || play.clicked() {
                self.play();
            }
            if ui
                .add_enabled(
                    self.timeline.cursor != 0 || self.timeline.selection.is_some(),
                    self.icons
                        .button(ui, Icon::Start, "Clear playback start", false, false),
                )
                .on_hover_text("Clear playback start and play from the beginning next time")
                .clicked()
            {
                self.timeline.clear_start();
            }
        }
        if toolbar.recording && !self.recorder.active {
            let record = ui
                .add(self.icons.button(ui, Icon::Record, "Record", false, false))
                .on_hover_text("Record · right-click for recording settings");
            if record.clicked() {
                self.arm_recording();
            }
            record.context_menu(|ui| self.record_settings(ui));
        }
        if !has_sample || self.recorder.active {
            return;
        }
        if toolbar.level {
            ui.separator();
            ui.menu_button("Level", |ui| {
                if ui
                    .add(
                        egui::Slider::new(&mut self.prefs.gain, -60.0..=0.0)
                            .suffix(" dB")
                            .text("Preview"),
                    )
                    .changed()
                {
                    self.send_audio(Command::Gain(self.prefs.gain));
                    self.mark_dirty(ctx);
                }
            });
            let peak = 20.0 * self.peak.max(1e-6).log10();
            ui.add(
                egui::ProgressBar::new((peak + 60.0) / 60.0)
                    .desired_width(55.0)
                    .desired_height(8.0),
            )
            .on_hover_text(format!("{peak:.1} dBFS"));
        }
        if toolbar.waveform {
            ui.separator();
            let before = self.prefs.timeline.wave_mode;
            ui.menu_button(before.label(), |ui| {
                for mode in [
                    timeline::WaveMode::Waveform,
                    timeline::WaveMode::Spectrum,
                    timeline::WaveMode::Dual,
                ] {
                    if ui
                        .selectable_value(&mut self.prefs.timeline.wave_mode, mode, mode.label())
                        .clicked()
                    {
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Fit waveform").clicked() {
                    self.timeline.view = None;
                    self.refresh_wave();
                    ui.close();
                }
                ui.checkbox(&mut self.timeline.samples, "Show samples on scale");
            });
            if self.prefs.timeline.wave_mode != before {
                self.refresh_spectrum();
                self.mark_dirty(ctx);
            }
        }
        ui.menu_button("Edit", |ui| {
            if self.editor.active() {
                let label = if self.prefs.editor_open {
                    "Hide edit tools"
                } else {
                    "Show edit tools"
                };
                if ui.button(label).clicked() {
                    self.prefs.editor_open = !self.prefs.editor_open;
                    if self.prefs.editor_open {
                        self.show_similarity_aspects = false;
                    }
                    self.mark_dirty(ctx);
                    ui.close();
                }
            } else if !self.editor.busy {
                let whole = ui.button("Edit sample").clicked();
                let range = ui
                    .add_enabled(
                        self.timeline.selection.is_some(),
                        egui::Button::new("Edit selected range"),
                    )
                    .clicked();
                if (whole || range)
                    && let Some(path) = self.active_path().map(Path::to_path_buf)
                {
                    self.prefs.editor_open = true;
                    self.show_similarity_aspects = false;
                    self.mark_dirty(ctx);
                    if range {
                        self.editor.load_range(path, self.timeline.selection);
                    } else {
                        self.editor.load(path);
                    }
                    ui.close();
                }
            }
        });
        if self.similar.source.is_some()
            && ui
                .add(self.icons.button(
                    ui,
                    Icon::Aspects,
                    "Similarity aspects",
                    false,
                    self.show_similarity_aspects,
                ))
                .on_hover_text("Show or hide Similarity aspects")
                .clicked()
        {
            self.show_similarity_aspects = !self.show_similarity_aspects;
        }
    }

    fn sample_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.recorder.active {
            self.recorder.show(ui);
            return;
        }
        let active = if self.explore.open {
            self.explore.current().map(|entry| {
                (
                    entry.name.as_str(),
                    entry.display.as_str(),
                    Some(entry.rate),
                )
            })
        } else if let Some(path) = &self.project_source {
            Some((
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Project sample"),
                path.to_str().unwrap_or(""),
                None,
            ))
        } else {
            self.selected.as_ref().map(|entry| {
                (
                    entry.filename.as_str(),
                    entry.path.as_str(),
                    entry.rate.and_then(|v| u32::try_from(v).ok()),
                )
            })
        };
        let Some((name, display, rate)) = active else {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 231.0),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    ui.add_space(76.0);
                    ui.label("Choose a sample to see its waveform");
                },
            );
            return;
        };
        let toolbar = self.prefs.toolbar;
        ui.horizontal_wrapped(|ui| {
            if toolbar.properties {
                ui.add(egui::Label::new(RichText::new(name).size(18.0).strong()).truncate())
                    .on_hover_text(display);
            }
            let status = match &self.audition {
                State::Idle => None,
                State::Loading => Some("Buffering…"),
                State::Playing(_) => Some("Playing"),
                State::Paused(_) => Some("Paused"),
                State::Ended => Some("Ended"),
                State::Failed(error) => Some(error.as_str()),
            };
            if let Some(status) = status {
                ui.label(status);
            }
        });
        let position = if let State::Playing(frame) | State::Paused(frame) = &self.audition {
            Some(*frame)
        } else {
            None
        };
        self.timeline.edit_markers = self.editor.active() && !self.editor.lock;
        self.timeline.bpm =
            self.editor
                .tempo()
                .or(if self.explore.open || self.project_source.is_some() {
                    None
                } else {
                    self.selected.as_ref().and_then(|row| row.bpm)
                });
        let settings = self.prefs.timeline;
        self.editor
            .set_snap_zero(settings.snap == timeline::Snap::Zero);
        let mut result = timeline::Action::None;
        let mut actions = crate::editor::Actions::default();
        let show_comparison = self.similar.source.is_some() && self.show_similarity_aspects;
        if show_comparison && ui.available_width() >= 470.0 {
            let panel = (ui.available_width() * 0.30).clamp(196.0, 276.0);
            let wave_width = ui.available_width() - panel - 2.0 * ui.spacing().item_spacing.x - 1.0;
            ui.horizontal_top(|ui| {
                let waveform = ui.vertical(|ui| {
                    ui.set_width(wave_width);
                    result = self.timeline.show(
                        ui,
                        rate,
                        position,
                        &mut self.prefs.timeline,
                        &mut self.editor,
                        toolbar.timeline,
                    );
                });
                let (divider, _) = ui.allocate_exact_size(
                    egui::vec2(1.0, waveform.response.rect.height()),
                    egui::Sense::hover(),
                );
                ui.painter().vline(
                    divider.center().x,
                    divider.y_range(),
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );
                ui.vertical(|ui| {
                    ui.set_width(panel);
                    self.similarity_panel(ui, ctx);
                });
            });
        } else if self.editor.active() && self.prefs.editor_open && !show_comparison {
            ui.horizontal_top(|ui| {
                let width = ui.available_width();
                let panel = (width * 0.35).clamp(195.0, 445.0);
                let spacing = ui.spacing().item_spacing.x;
                ui.allocate_ui_with_layout(
                    egui::vec2((width - panel - spacing - 2.0).max(220.0), 240.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width((width - panel - spacing - 2.0).max(220.0));
                        result = self.timeline.show(
                            ui,
                            rate,
                            position,
                            &mut self.prefs.timeline,
                            &mut self.editor,
                            toolbar.timeline,
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(panel, 240.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(panel);
                        actions = self.editor.show(
                            ui,
                            self.timeline.selection,
                            self.timeline.cursor,
                            toolbar,
                        );
                    },
                );
            });
        } else {
            result = self.timeline.show(
                ui,
                rate,
                position,
                &mut self.prefs.timeline,
                &mut self.editor,
                toolbar.timeline,
            );
            if show_comparison {
                ui.separator();
                self.similarity_panel(ui, ctx);
            }
        }
        let editor_settings = self.editor.settings();
        if settings != self.prefs.timeline || editor_settings != self.prefs.editor {
            self.prefs.editor = editor_settings;
            self.mark_dirty(ctx);
        }
        if self.editor.active() && self.prefs.editor_open && !show_comparison {
            if let Some((start, end)) = actions.selection {
                self.timeline.selection = Some((start, end));
                self.timeline.cursor = start;
            }
            if actions.stop {
                self.stop();
                self.refresh_spectrum();
            }
            if let Some((start, end)) = actions.profile
                && let Some(path) = self.editor.path()
            {
                self.play_request(vasilka_engine::worker::Request {
                    file: path.to_path_buf(),
                    start,
                    end: Some(end),
                    repeat_from: Some(start),
                    smooth_start: true,
                    cache: true,
                    skip_silence: false,
                    semitones: 0,
                    envelopes: None,
                });
            }
            if let Some(path) = actions.open {
                let next = OpenSource::Project(path, false);
                if self.editor.dirty() {
                    self.open_after_edit = Some(next);
                } else {
                    self.open(next, ctx);
                }
            }
            if let Some(path) = actions.drag
                && let Err(error) = crate::native_drag::files(&[path])
            {
                self.problem = Some(error.to_string());
            }
        } else if self.editor.busy {
            ui.spinner();
        }
        let action = result;
        if matches!(action, timeline::Action::Seek) {
            self.play();
        }
        match action {
            timeline::Action::Zoom => self.refresh_wave(),
            timeline::Action::MoveCue(id, frame) => self.editor.move_cue(id, frame),
            timeline::Action::RenameCue(id) => self.editor.rename_cue(id),
            timeline::Action::SetLoop(first, end) => self.editor.loop_bounds(first, end),
            timeline::Action::Selection
                if matches!(self.audition, State::Loading | State::Playing(_)) =>
            {
                self.play()
            }
            _ => {}
        }
    }

    fn similarity_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.strong("Similarity aspects");
        let selected = self
            .selected
            .as_ref()
            .filter(|row| self.active_path() == Some(row.source.as_path()));
        let comparison = selected.and_then(|sample| {
            self.similar
                .results
                .as_ref()?
                .rows
                .iter()
                .find(|row| row.id == sample.id)
                .map(|row| (sample.filename.as_str(), row.scores))
        });
        if let Some((name, scores)) = comparison {
            ui.add(egui::Label::new(name).truncate())
                .on_hover_text(name);
            for ((label, value), color) in ASPECTS
                .into_iter()
                .zip(aspect_values(scores))
                .zip(ASPECT_COLORS)
            {
                ui.horizontal(|ui| {
                    ui.add_sized([67.0, 18.0], egui::Label::new(label));
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 8.0),
                        egui::Sense::hover(),
                    );
                    draw_similarity_bar(ui, rect, value, color);
                    if let Some(value) = value {
                        response.on_hover_text(format!("{label} · {value:.1}%"));
                    } else {
                        response.on_hover_text(format!("{label} is unavailable"));
                    }
                });
            }
        } else {
            ui.label("Choose a match to compare with the reference.");
        }
        let changed = ui
            .menu_button("Adjust ranking", |ui| {
                ui.set_min_width(300.0);
                similar_weights(
                    ui,
                    &mut self.prefs.similar_weights,
                    &mut self.prefs.similar_remembered,
                )
            })
            .inner
            .unwrap_or(false);
        if changed {
            self.mark_dirty(ctx);
            if !self.indexing {
                self.similar.request(
                    &self.prefs.filters,
                    self.prefs.similar_weights,
                    self.prefs.clap(),
                );
            }
        }
    }

    fn list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use vasilka_catalog::Sort;
        let similar = self.similar.source.is_some();
        let count = if similar {
            1 + self
                .similar
                .results
                .as_ref()
                .map_or(0, |result| result.rows.len())
        } else {
            self.rows.len()
        };
        if count == 0 {
            if self.pending_query || !self.ready {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading samples…");
                });
            } else if self
                .tree
                .as_ref()
                .is_some_and(|tree| tree.libraries.iter().all(|lib| !lib.enabled))
            {
                if ui.button("Add a library folder…").clicked() {
                    self.add_library();
                }
            } else {
                ui.label("No matching samples");
            }
            return;
        }
        if let Some(source) = &self.similar.source {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Similar to {}", source.name));
                if let Some((start, end)) = source.range {
                    ui.label(format!("{start}–{end} samples"));
                }
                if self.similar.pending {
                    ui.spinner();
                }
                if let Some(result) = &self.similar.results {
                    ui.label(format!("{} matches", result.rows.len()))
                        .on_hover_text(format!(
                            "{} incomplete · {} incompatible",
                            result.incomplete, result.incompatible,
                        ));
                    if let Some(warning) = &result.semantic_warning {
                        ui.label("DSP only").on_hover_text(warning);
                    }
                }
            });
        }
        let mut clicked = None;
        let mut reference_clicked = None;
        let mut write = None;
        let mut more = false;
        let mut header_sort = None;
        let mut drag = None;
        let mut mark = None;
        let mut modal = None;
        let mut style_changed = false;
        let selected = self.selected.as_ref().map(|row| row.id);
        let mut columns: Vec<_> = self
            .prefs
            .columns
            .iter()
            .filter(|(name, _)| !self.prefs.hidden_columns.contains(name) || name == "Sample")
            .cloned()
            .collect();
        if !columns.iter().any(|(name, _)| name == "Sample") {
            columns.insert(0, ("Sample".into(), 0.35));
        }
        let graphs = if similar {
            (ui.available_width() * 0.23).clamp(104.0, 174.0)
        } else {
            0.0
        };
        let class_width = if columns.iter().any(|(name, _)| name == "Class") {
            53.0
        } else {
            0.0
        };
        let width = (ui.available_width() - 62.0 - class_width - graphs).max(100.0);
        let total = columns
            .iter()
            .filter(|(name, _)| name != "Class")
            .map(|(_, width)| width.max(0.032))
            .sum::<f32>()
            .max(0.032);
        let widths: Vec<_> = columns
            .iter()
            .map(|(name, fraction)| {
                if name == "Class" {
                    class_width
                } else {
                    width * fraction.max(0.032) / total
                }
            })
            .collect();
        let mut reorder = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let favorite = match self.prefs.filters.favorite {
                Some(true) => "★",
                Some(false) => "−★",
                None => "☆",
            };
            if ui
                .add_sized([28.0, 25.0], egui::Button::new(favorite).frame(false))
                .on_hover_text("Cycle favorites filter")
                .clicked()
            {
                self.prefs.filters.favorite = match self.prefs.filters.favorite {
                    None => Some(true),
                    Some(true) => Some(false),
                    Some(false) => None,
                };
                self.prefs.filters.missing = self.prefs.filters.favorite == Some(true);
                self.changed(ctx);
            }
            let select = ui
                .add_sized(
                    [34.0, 25.0],
                    egui::Button::new(if self.marked.is_empty() {
                        "✓".into()
                    } else {
                        self.marked.len().to_string()
                    })
                    .frame(false),
                )
                .on_hover_text("Click to clear marks. Double-click to mark all matching samples.");
            if select.double_clicked() {
                if similar {
                    if let Some(results) = &self.similar.results {
                        self.marked.extend(results.rows.iter().filter_map(|row| {
                            let asset = results.assets.get(&row.id)?;
                            Some((asset.id, asset.source.clone()))
                        }));
                    }
                } else {
                    self.marked
                        .extend(self.rows.iter().map(|row| (row.id, row.source.clone())));
                    self.mark_all = self.has_more;
                    more = self.has_more;
                }
            } else if select.clicked() {
                self.marked.clear();
                self.mark_all = false;
            }
            for ((name, _), width) in columns.iter().zip(&widths) {
                ui.push_id(name, |ui| {
                    let sort = match name.as_str() {
                        "Sample" => Some(Sort::Name),
                        "Location" => Some(Sort::Path),
                        "Class" => Some(Sort::Class),
                        "Time" => Some(Sort::Duration),
                        "BPM" => Some(Sort::Bpm),
                        "Rate" => Some(Sort::Rate),
                        _ => None,
                    };
                    let label = if !similar
                        && let Some((current, reverse)) = self.prefs.filters.sort
                        && Some(current) == sort
                    {
                        format!("{name} {}", if reverse { "↓" } else { "↑" })
                    } else {
                        name.clone()
                    };
                    let head = ui.add_sized(
                        [(*width - 4.0).max(1.0), 25.0],
                        egui::Button::new(label)
                            .frame(false)
                            .truncate()
                            .sense(egui::Sense::click_and_drag()),
                    );
                    if head.clicked() && !similar {
                        header_sort = sort;
                    }
                    if name != "Sample" {
                        head.dnd_set_drag_payload(name.clone());
                        if let Some(other) = head.dnd_release_payload::<String>()
                            && other.as_str() != name
                        {
                            reorder = Some((other.to_string(), name.clone()));
                        }
                    }
                    head.context_menu(|ui| {
                        for key in [
                            "Class", "Time", "BPM", "Rate", "Tags", "Location", "Channels", "Bits",
                            "Pitch", "Peak", "RMS",
                        ] {
                            let mut visible =
                                self.prefs.columns.iter().any(|(name, _)| name == key)
                                    && !self.prefs.hidden_columns.iter().any(|name| name == key);
                            if ui.checkbox(&mut visible, key).changed() {
                                if visible {
                                    if !self.prefs.columns.iter().any(|(name, _)| name == key) {
                                        self.prefs.columns.push((key.into(), 0.13));
                                    }
                                    self.prefs.hidden_columns.retain(|name| name != key);
                                } else {
                                    self.prefs.hidden_columns.push(key.into());
                                }
                                style_changed = true;
                            }
                        }
                    });
                    let (_, grip) =
                        ui.allocate_exact_size(egui::vec2(4.0, 24.0), egui::Sense::drag());
                    let resized = grip.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                    if name != "Class"
                        && resized.dragged()
                        && let Some((_, ratio)) = self
                            .prefs
                            .columns
                            .iter_mut()
                            .find(|(column, _)| column == name)
                    {
                        let shift = ui.input(|input| input.pointer.delta().x);
                        *ratio = (*ratio + shift / width.max(60.0)).clamp(0.032, 2.0);
                        style_changed = true;
                    }
                });
            }
            if similar {
                cell(ui, "Aspects", graphs * 0.47, true);
                let label = if self.similar_ascending {
                    "Similarity ↑"
                } else {
                    "Similarity ↓"
                };
                if ui
                    .add_sized(
                        [graphs * 0.53, 25.0],
                        egui::Button::new(label).frame(false).truncate(),
                    )
                    .on_hover_text("Sort by overall similarity")
                    .clicked()
                {
                    self.similar_ascending = !self.similar_ascending;
                    self.mark_anchor = None;
                }
            }
        });
        if let Some((from, to)) = reorder {
            let from = self
                .prefs
                .columns
                .iter()
                .position(|(name, _)| name == &from);
            let to = self.prefs.columns.iter().position(|(name, _)| name == &to);
            if let (Some(from), Some(to)) = (from, to)
                && from > 0
                && to > 0
            {
                self.prefs.columns.swap(from, to);
                style_changed = true;
            }
        }
        let height = self.prefs.row_height.clamp(20.0, 44.0);
        let source = self.similar.source.as_ref();
        let reference_active =
            source.is_some_and(|source| self.active_path() == Some(source.path.as_path()));
        let results = self.similar.results.as_ref();
        let reference_asset = self.similar_source.as_ref();
        let ranked = |index: usize| {
            results.and_then(|result| result.ranked(index.checked_sub(1)?, self.similar_ascending))
        };
        let row_at = |index| {
            if !similar {
                return self.rows.get(index);
            }
            if index == 0 {
                return reference_asset;
            }
            results?.assets.get(&ranked(index)?.id)
        };
        ui.separator();
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("sample-list")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.similar_scroll_top) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show_rows(
            ui,
            height,
            count + usize::from(!similar && self.has_more),
            |ui, visible| {
                for index in visible {
                    let reference = similar && index == 0;
                    let Some(row) = row_at(index) else {
                        if let Some(source) = source.filter(|_| reference) {
                            let active = reference_active;
                            if ui
                                .add_sized(
                                    [ui.available_width(), height],
                                    egui::Button::selectable(
                                        active,
                                        format!("Reference  ·  {}", source.name),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(source.path.display().to_string())
                                .clicked()
                            {
                                reference_clicked = Some(true);
                            }
                        } else if !similar {
                            more |= ui
                                .add_enabled(!self.pending_query, egui::Button::new("Load more"))
                                .clicked();
                        }
                        continue;
                    };
                    ui.push_id(row.id, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let selected_paths = || {
                                if self.marked.is_empty() {
                                    vec![row.source.clone()]
                                } else {
                                    self.marked.values().cloned().collect()
                                }
                            };
                            let ids = || {
                                if self.marked.is_empty() {
                                    vec![row.id]
                                } else {
                                    self.marked.keys().copied().collect()
                                }
                            };
                            if ui
                                .add_sized(
                                    [28.0, height],
                                    egui::Button::new(if row.favorite { "★" } else { "☆" })
                                        .frame(false),
                                )
                                .clicked()
                            {
                                write = Some(Write::BatchFlags(ids(), Some(!row.favorite), None));
                            }
                            let checked = self.marked.contains_key(&row.id);
                            let marker = ui.add_sized(
                                [34.0, height],
                                egui::Button::selectable(checked, if checked { "✓" } else { "·" })
                                    .sense(egui::Sense::click_and_drag()),
                            );
                            if marker.clicked() || marker.drag_started() {
                                let range = ui.input(|input| input.modifiers.shift);
                                mark = Some((index, if range { true } else { !checked }, range));
                            }
                            if ui.input(|input| {
                                input.modifiers.shift && input.pointer.primary_down()
                            }) && marker.contains_pointer()
                                && self.mark_anchor.is_some()
                            {
                                mark = Some((index, true, true));
                            }
                            for ((name, _), width) in columns.iter().zip(&widths) {
                                let text = match name.as_str() {
                                    "Sample" if reference => {
                                        format!("Reference  ·  {}", row.filename)
                                    }
                                    "Sample" => row.filename.clone(),
                                    "Class" => {
                                        row.sample_class.clone().unwrap_or_else(|| "—".into())
                                    }
                                    "Time" => {
                                        row.duration.map_or_else(|| "—".into(), timeline::clock)
                                    }
                                    "BPM" => {
                                        row.bpm.map_or_else(|| "—".into(), |v| format!("{v:.1}"))
                                    }
                                    "Rate" => row.rate.map_or_else(
                                        || "—".into(),
                                        |v| format!("{:.1} k", v as f64 / 1000.0),
                                    ),
                                    "Tags" => row
                                        .tags
                                        .iter()
                                        .map(|tag| tag.label.as_str())
                                        .collect::<Vec<_>>()
                                        .join(" · "),
                                    "Location" => {
                                        row.source.parent().map_or_else(String::new, |path| {
                                            path.display().to_string()
                                        })
                                    }
                                    "Bits" => value(row.bits),
                                    "Channels" => value(row.channels),
                                    "Pitch" => row
                                        .midi
                                        .map_or_else(|| "—".into(), |v| format!("{v:.0} MIDI")),
                                    "Peak" => row
                                        .peak
                                        .map_or_else(|| "—".into(), |v| format!("{v:.1} dBFS")),
                                    "RMS" => row
                                        .rms
                                        .map_or_else(|| "—".into(), |v| format!("{v:.1} dBFS")),
                                    _ => String::new(),
                                };
                                let tooltip = if name == "Sample" {
                                    format!("{}\n{}", row.path, row.state)
                                } else {
                                    text.clone()
                                };
                                let active = selected == Some(row.id);
                                let response = if name == "Class" {
                                    let class = match text.as_str() {
                                        "LOOP" => Some((Icon::Loop, "Loop")),
                                        "ONESHOT" => Some((Icon::OneShot, "One-shot")),
                                        _ => None,
                                    };
                                    let button = if let Some((icon, label)) = class {
                                        self.icons.button(ui, icon, label, false, active)
                                    } else {
                                        egui::Button::selectable(active, "—")
                                    };
                                    ui.add_sized(
                                        [*width, height],
                                        button.sense(egui::Sense::click_and_drag()),
                                    )
                                } else if matches!(name.as_str(), "Sample" | "Tags") {
                                    scrolling_sample_cell(
                                        ui,
                                        [*width, height],
                                        active,
                                        &text,
                                        (name == "Tags").then_some(row.tags.as_slice()),
                                    )
                                } else {
                                    ui.add_sized(
                                        [*width, height],
                                        egui::Button::selectable(active, text)
                                            .truncate()
                                            .sense(egui::Sense::click_and_drag()),
                                    )
                                }
                                .on_hover_text(tooltip);
                                if response.clicked() || response.double_clicked() {
                                    let play = similar
                                        || !self.prefs.favorites_view
                                        || response.double_clicked();
                                    if reference {
                                        reference_clicked = Some(play);
                                    } else {
                                        clicked = Some((row.clone(), play));
                                    }
                                }
                                if response.drag_started() {
                                    drag = Some(selected_paths());
                                }
                                response.context_menu(|ui| {
                                    for (label, fav, hidden) in [
                                        ("Favorite", Some(true), None),
                                        ("Unfavorite", Some(false), None),
                                        ("Hide", None, Some(true)),
                                        ("Unhide", None, Some(false)),
                                    ] {
                                        if ui.button(label).clicked() {
                                            write = Some(Write::BatchFlags(ids(), fav, hidden));
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                    if ui.button("Play").clicked() {
                                        if reference {
                                            reference_clicked = Some(true);
                                        } else {
                                            clicked = Some((row.clone(), true));
                                        }
                                        ui.close();
                                    }
                                    if ui.button("Edit sample").clicked() {
                                        modal = Some(SampleModal::Editor(Box::new(row.clone())));
                                        ui.close();
                                    }
                                    if ui.button("Similar").clicked() {
                                        modal = Some(SampleModal::Similar(Box::new(row.clone())));
                                        ui.close();
                                    }
                                    if ui.button("Properties…").clicked() {
                                        modal = Some(SampleModal::Properties(
                                            row.id,
                                            row.sample_class.clone().unwrap_or_default(),
                                            row.bpm.unwrap_or(0.0),
                                            row.midi.unwrap_or(-1.0),
                                        ));
                                        ui.close();
                                    }
                                    if let Some((id, parent)) = self.projects.destination()
                                        && ui.button("Add to project").clicked()
                                    {
                                        write = Some(Write::Project(ProjectChange::AddFiles(
                                            id,
                                            parent,
                                            selected_paths(),
                                        )));
                                        ui.close();
                                    }
                                    if ui.button("Copy files").clicked() {
                                        if let Err(error) =
                                            arboard::Clipboard::new().and_then(|mut clip| {
                                                clip.set().file_list(&selected_paths())
                                            })
                                        {
                                            self.problem = Some(error.to_string());
                                        }
                                        ui.close();
                                    }
                                    if ui.button("Copy name").clicked() {
                                        ctx.copy_text(row.filename.clone());
                                        ui.close();
                                    }
                                    if ui.button("Show in folder").clicked() {
                                        if let Err(error) = crate::native_drag::reveal(&row.source)
                                        {
                                            self.problem = Some(error.to_string());
                                        }
                                        ui.close();
                                    }
                                    if ui.button("Rename…").clicked() {
                                        modal =
                                            Some(SampleModal::Rename(row.id, row.filename.clone()));
                                        ui.close();
                                    }
                                    if ui.button("Move to trash…").clicked() {
                                        modal = Some(SampleModal::Trash(
                                            row.id,
                                            row.filename.clone(),
                                            row.source.clone(),
                                        ));
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button("Replace manual tags…").clicked() {
                                        modal =
                                            Some(SampleModal::ReplaceTags(ids(), String::new()));
                                        ui.close();
                                    }
                                    if ui.button("Reset manual assignments").clicked() {
                                        write = Some(Write::ResetUser(ids()));
                                        ui.close();
                                    }
                                    ui.text_edit_singleline(&mut self.tag);
                                    for (label, add) in
                                        [("Assign tag", true), ("Remove tag", false)]
                                    {
                                        if ui
                                            .add_enabled(
                                                !self.tag.trim().is_empty(),
                                                egui::Button::new(label),
                                            )
                                            .clicked()
                                        {
                                            write = Some(Write::Tag(
                                                ids(),
                                                self.tag.trim().to_owned(),
                                                add,
                                            ));
                                            ui.close();
                                        }
                                    }
                                });
                            }
                            if let Some(result) = ranked(index) {
                                if similarity_cells(ui, graphs, height, result).clicked() {
                                    clicked = Some((row.clone(), true));
                                }
                            } else if reference {
                                ui.allocate_space(egui::vec2(graphs, height));
                            }
                        });
                    });
                }
            },
        );
        if let Some((index, on, range)) = mark {
            if range {
                let anchor = self.mark_anchor.unwrap_or(index).min(count - 1);
                for position in anchor.min(index)..=anchor.max(index) {
                    if let Some(row) = row_at(position) {
                        self.marked.insert(row.id, row.source.clone());
                    }
                }
            } else if let Some(row) = row_at(index) {
                if on {
                    self.marked.insert(row.id, row.source.clone());
                } else {
                    self.marked.remove(&row.id);
                }
                self.mark_anchor = Some(index);
            }
        }
        if let Some(paths) = drag
            && let Err(error) = crate::native_drag::files(&paths)
        {
            self.problem = Some(error.to_string());
        }
        if let Some((row, play)) = clicked {
            if similar {
                self.ranked_pick += 1;
            }
            self.favorite_reveal_at = None;
            if play {
                self.play_whole(row, ctx);
            } else {
                self.select(row.clone(), false, ctx);
                if self.prefs.favorite_reveal && self.open_after_edit.is_none() {
                    let delay = Duration::from_millis(350);
                    self.favorite_reveal_at = Some((row, Instant::now() + delay));
                    ctx.request_repaint_after(delay);
                }
            }
        }
        if let Some(play) = reference_clicked {
            self.open_similarity_reference(ctx, play);
        }
        if let Some(modal) = modal {
            self.sample_modal = Some(modal);
        }
        if let Some(command) = write {
            let _ = self.workers.write.send(command);
        }
        if let Some(sort) = header_sort {
            self.prefs.filters.sort = match self.prefs.filters.sort {
                Some((old, false)) if old == sort => Some((sort, true)),
                Some((old, true)) if old == sort => None,
                _ => Some((sort, false)),
            };
            self.changed(ctx);
        }
        if style_changed {
            self.mark_dirty(ctx);
        }
        if more
            && !self.pending_query
            && self.applied.as_ref() == Some(&self.prefs.filters)
            && let Some(last) = self.rows.last()
        {
            self.dispatch_query(last.id);
        }
    }

    fn request_ranked(&mut self, id: i64, auto_play: bool) {
        self.ranked_pick += 1;
        self.ranked_autoplay = auto_play;
        self.ranked_random = false;
        let _ = self.workers.read.send(Read::Asset(
            self.ranked_pick,
            id,
            self.prefs.filters.clone(),
        ));
    }

    fn batch_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut settings) = self.batch.take() else {
            return;
        };
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("batch-tools")).show(ctx, |ui| {
            ui.heading("Batch trim and normalize");
            ui.selectable_value(&mut settings.scope, 0, "Marked samples or active sample");
            ui.selectable_value(&mut settings.scope, 1, "Current library");
            ui.selectable_value(&mut settings.scope, 2, "All active libraries");
            ui.checkbox(&mut settings.trim, "Trim silence");
            ui.add(
                egui::DragValue::new(&mut settings.threshold)
                    .range(-120.0..=0.0)
                    .speed(0.25)
                    .suffix(" dBFS"),
            );
            ui.checkbox(&mut settings.normalize, "Normalize to −1 dBFS");
            ui.checkbox(&mut settings.versions, "Include saved versions");
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                let files = if settings.scope == 0 {
                    if self.marked.is_empty() {
                        self.selected
                            .iter()
                            .map(|row| row.source.clone())
                            .collect::<Vec<_>>()
                    } else {
                        self.marked.values().cloned().collect()
                    }
                } else {
                    Vec::new()
                };
                let libraries = if settings.scope == 1 {
                    self.prefs.filters.library.into_iter().collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                let ready = (settings.trim || settings.normalize)
                    && (settings.scope != 0 || !files.is_empty())
                    && (settings.scope != 1 || !libraries.is_empty())
                    && !self.indexing;
                if ui
                    .add_enabled(ready, egui::Button::new("Choose output folder…"))
                    .clicked()
                    && let Some(folder) = rfd::FileDialog::new().pick_folder()
                {
                    let batch = crate::catalog::Batch {
                        files,
                        libraries,
                        folder,
                        trim: settings.trim,
                        normalize: settings.normalize,
                        include_versions: settings.versions,
                        threshold: settings.threshold,
                    };
                    self.workers.cancel.store(false, Relaxed);
                    self.indexing = self
                        .workers
                        .write
                        .send(Write::Batch(Box::new(batch)))
                        .is_ok();
                    close = true;
                }
            });
        });
        if !close && !modal.should_close() {
            self.batch = Some(settings);
        }
    }

    fn close_dialog(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested())
            && !self.close_allowed
            && (self.editor.dirty() || self.editor.busy || self.recorder.active)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_prompt = true;
        }
        if !self.close_prompt {
            return;
        }
        egui::Modal::new(egui::Id::new("close-vasilka")).show(ctx, |ui| {
            ui.heading("Close Vasilka?");
            if self.recorder.active {
                ui.label("The active recording will be saved before closing.");
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    self.close_prompt = false;
                }
                if self.editor.dirty() {
                    if ui
                        .add_enabled(
                            self.editor.can_save_version(),
                            egui::Button::new("Save version"),
                        )
                        .clicked()
                    {
                        self.editor.save_version();
                    }
                    if ui
                        .add_enabled(!self.editor.busy, egui::Button::new("Discard edit"))
                        .clicked()
                    {
                        self.editor.reset();
                    }
                } else if ui
                    .add_enabled(!self.editor.busy, egui::Button::new("Close"))
                    .clicked()
                {
                    if self.recorder.active {
                        self.recorder.finish(false);
                    } else {
                        self.close_prompt = false;
                        self.close_allowed = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            });
        });
    }

    fn sample_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut action) = self.sample_modal.take() else {
            return;
        };
        match action {
            SampleModal::Editor(row) => {
                let path = row.source.clone();
                let same = self.active_path() == Some(path.as_path());
                self.select(*row, false, ctx);
                if same || self.open_after_edit.is_none() {
                    self.prefs.editor_open = true;
                    self.mark_dirty(ctx);
                }
                if (same || self.open_after_edit.is_none())
                    && !self.editor.active()
                    && !self.editor.busy
                {
                    self.editor.load(path);
                }
                return;
            }
            SampleModal::Similar(row) => {
                self.begin_similar(*row, None);
                return;
            }
            _ => {}
        }
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("sample-action")).show(ctx, |ui| {
            let button = match &mut action {
                SampleModal::Rename(_, name) => {
                    ui.heading("Rename sample");
                    ui.text_edit_singleline(name);
                    "Rename"
                }
                SampleModal::Trash(_, name, _) => {
                    ui.heading("Move sample to trash?");
                    ui.label(name.as_str());
                    "Move to trash"
                }
                SampleModal::Properties(id, class, bpm, midi) => {
                    ui.heading("Sample properties");
                    ui.horizontal(|ui| {
                        for (value, label) in [
                            ("", "Automatic"),
                            ("loop", "Loop"),
                            ("one-shot", "One-shot"),
                        ] {
                            ui.selectable_value(class, value.into(), label);
                        }
                    });
                    ui.add(
                        egui::DragValue::new(bpm)
                            .range(0.0..=999.0)
                            .suffix(" BPM")
                            .speed(0.25),
                    );
                    ui.add(
                        egui::DragValue::new(midi)
                            .range(-1.0..=127.0)
                            .suffix(" MIDI note"),
                    );
                    if ui.button("Reset overrides").clicked() {
                        let _ = self.workers.write.send(Write::ResetUser(vec![*id]));
                        close = true;
                    }
                    "Save"
                }
                SampleModal::ReplaceTags(ids, raw) => {
                    ui.heading("Replace manual tags");
                    ui.label(format!("{} selected sample(s)", ids.len()));
                    ui.add(
                        egui::TextEdit::singleline(raw).hint_text("Space- or comma-separated tags"),
                    );
                    "Replace"
                }
                _ => unreachable!(),
            };
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if ui.button(button).clicked() {
                    close = true;
                    let command = match &action {
                        SampleModal::Rename(id, name) => Write::Rename(*id, name.clone()),
                        SampleModal::Trash(id, _, path) => Write::Trash(*id, path.clone()),
                        SampleModal::ReplaceTags(ids, raw) => {
                            Write::ReplaceTags(ids.clone(), raw.clone())
                        }
                        SampleModal::Properties(id, class, bpm, midi) => Write::User(
                            *id,
                            (!class.is_empty()).then(|| class.clone()),
                            (*bpm > 0.0).then_some(*bpm),
                            (*midi >= 0.0).then_some(*midi),
                        ),
                        _ => unreachable!(),
                    };
                    if matches!(action, SampleModal::Rename(..) | SampleModal::Trash(..)) {
                        self.stop();
                    }
                    let _ = self.workers.write.send(command);
                }
            });
        });
        if !close && !modal.should_close() {
            self.sample_modal = Some(action);
        }
    }

    fn open_similarity_reference(&mut self, ctx: &egui::Context, play: bool) {
        let Some(source) = self.similar.source.as_ref() else {
            return;
        };
        self.ranked_pick += 1;
        let path = source.path.clone();
        let range = source.range;
        if self.editor.path() == Some(path.as_path()) || self.active_path() == Some(path.as_path())
        {
            self.timeline.selection = range;
            self.timeline.cursor = range.map_or(0, |(start, _)| start);
            if play {
                self.play();
            }
            return;
        }
        let next = if let Some(row) = self.similar_source.clone().filter(|row| row.source == path) {
            OpenSource::Catalog(Box::new(row), false)
        } else {
            OpenSource::Project(path, false)
        };
        self.open_or_defer(next, ctx);
        if self.open_after_edit.is_none() {
            self.timeline.selection = range;
            self.timeline.cursor = range.map_or(0, |(start, _)| start);
            if play {
                self.play();
            }
        }
    }

    fn begin_path_similar(&mut self, path: PathBuf, range: Option<(u64, u64)>) {
        self.similar.results = None;
        self.similar_ascending = false;
        self.similar_scroll_top = true;
        self.show_similarity_aspects = true;
        self.mark_anchor = None;
        self.mark_all = false;
        self.similar_source = None;
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.similar.source = Some(Source {
            path,
            name,
            range,
            asset_id: None,
        });
        self.ranked_pick += 1;
        self.similar.request(
            &self.prefs.filters,
            self.prefs.similar_weights,
            self.prefs.clap(),
        );
    }

    fn begin_similar(&mut self, asset: AssetRow, range: Option<(u64, u64)>) {
        self.similar.results = None;
        self.similar_ascending = false;
        self.similar_scroll_top = true;
        self.show_similarity_aspects = true;
        self.mark_anchor = None;
        self.mark_all = false;
        let working = self
            .editor
            .path()
            .filter(|_| self.active_path() == Some(asset.source.as_path()));
        self.similar.source = Some(Source {
            path: working.unwrap_or(&asset.source).to_path_buf(),
            name: if working.is_some_and(|path| path != asset.source) {
                format!("{} · Working", asset.filename)
            } else {
                asset.filename.clone()
            },
            range,
            asset_id: Some(asset.id),
        });
        self.similar_source = Some(asset);
        self.ranked_pick += 1;
        self.similar.request(
            &self.prefs.filters,
            self.prefs.similar_weights,
            self.prefs.clap(),
        );
    }

    fn random(&mut self) {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        if self.explore.open {
            let count = self.explore.visible.len();
            if count > 0
                && let Some(entry) = self.explore.get((seed % count as u128) as usize)
            {
                self.next_skip = true;
                self.select_explore(entry.path.clone(), true);
                self.next_skip = false;
            }
        } else if self.similar.source.is_some() {
            if let Some(results) = &self.similar.results {
                let weight = |rank: usize| (rank as f64 + 1.0).powf(-0.7);
                let sum: f64 = (0..results.rows.len()).map(weight).sum();
                let mut draw = (seed % (1 << 32)) as f64 / f64::from(u32::MAX) * sum;
                let id = results.rows.iter().enumerate().find_map(|(rank, row)| {
                    draw -= weight(rank);
                    (draw <= 0.0).then_some(row.id)
                });
                if let Some(id) = id.or_else(|| results.rows.last().map(|row| row.id)) {
                    self.request_ranked(id, true);
                    self.ranked_random = true;
                }
            }
        } else {
            self.random_request = self.random_request.wrapping_add(1);
            let _ = self.workers.read.send(Read::Random(
                self.random_request,
                self.workers.browse_generation.load(Relaxed),
                self.prefs.filters.clone(),
            ));
        }
    }

    fn play_random(&mut self, row: AssetRow, ctx: &egui::Context) {
        self.random_history.retain(|recent| recent.id != row.id);
        self.random_history.push(row.clone());
        if self.random_history.len() > 5 {
            self.random_history.remove(0);
        }
        self.next_skip = true;
        self.play_whole(row, ctx);
        self.next_skip = false;
    }

    fn arm_recording(&mut self) {
        self.stop();
        self.recorder.options.device = self
            .prefs
            .audio
            .input
            .as_deref()
            .and_then(|id| id.parse().ok());
        self.recorder.options.buffer_ms = self.prefs.audio.buffer_ms.clamp(10, 1000);
        self.recorder.arm();
    }

    fn record_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Maximum take");
            for seconds in [30, 60, 300] {
                ui.selectable_value(
                    &mut self.recorder.options.seconds,
                    seconds,
                    format!("{seconds} s"),
                );
            }
        });
        ui.checkbox(&mut self.recorder.options.immediate, "Start immediately");
        if ui
            .add(
                egui::DragValue::new(&mut self.recorder.options.threshold)
                    .range(-120.0..=0.0)
                    .speed(0.25)
                    .suffix(" dBFS trigger"),
            )
            .changed()
        {
            self.recorder.threshold();
        }
    }

    fn recognition_options(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.collapsing("Recognition", |ui| {
            if ui
                .checkbox(
                    &mut self.prefs.recognition_robust,
                    "Robust-v1 preprocessing",
                )
                .changed()
            {
                self.mark_dirty(ctx);
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("CLAP model folder…").clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_folder()
                {
                    self.prefs.recognition_model = Some(path);
                    self.mark_dirty(ctx);
                }
                if ui.button("ONNX Runtime…").clicked()
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    self.prefs.onnx_runtime = Some(path);
                    self.mark_dirty(ctx);
                }
                if ui.button("Clear model").clicked() {
                    self.prefs.recognition_model = None;
                    self.mark_dirty(ctx);
                }
            });
            if let Some(path) = &self.prefs.recognition_model {
                ui.label(path.display().to_string());
            } else {
                ui.label("DSP and filename tags");
            }
            if let Some(path) = &self.prefs.onnx_runtime {
                ui.weak(path.display().to_string());
            }
            ui.horizontal_wrapped(|ui| {
                let selected = self.active_path().map(Path::to_path_buf);
                for (name, action) in [
                    ("Validate model", Some(Recognition::Validate)),
                    ("Test on selected sample", selected.map(Recognition::Test)),
                    (
                        "Analyze library",
                        Some(Recognition::Classify(self.prefs.filters.library)),
                    ),
                ] {
                    if ui
                        .add_enabled(
                            !self.indexing
                                && self.prefs.recognition_model.is_some()
                                && action.is_some(),
                            egui::Button::new(name),
                        )
                        .clicked()
                        && let (Some(model), Some(action)) = (self.prefs.clap(), action)
                    {
                        self.workers.cancel.store(false, Relaxed);
                        self.indexing = self
                            .workers
                            .write
                            .send(Write::Recognition(model, action))
                            .is_ok();
                        self.notice = "Opening local CLAP model…".into();
                    }
                }
            });
        });
    }

    fn synonym_options(&mut self, ui: &mut egui::Ui) {
        let Some(tree) = &self.tree else { return };
        ui.collapsing("Search synonyms", |ui| {
            let text = self.synonyms_text.get_or_insert_with(|| {
                serde_json::to_string_pretty(&tree.synonyms).unwrap_or_default()
            });
            ui.label("Use a JSON array of synonym groups. Quotes in a search bypass expansion.");
            ui.add(
                egui::TextEdit::multiline(text)
                    .code_editor()
                    .desired_rows(6),
            );
            let groups = serde_json::from_str::<Vec<Vec<String>>>(text);
            if let Err(error) = &groups {
                ui.colored_label(Color32::LIGHT_RED, error.to_string());
            }
            let mut reload = false;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(groups.is_ok(), egui::Button::new("Apply"))
                    .clicked()
                    && let Ok(groups) = &groups
                {
                    let _ = self
                        .workers
                        .write
                        .send(Write::SearchSynonyms(Some(groups.clone())));
                }
                if ui.button("Restore defaults").clicked() {
                    let _ = self.workers.write.send(Write::SearchSynonyms(None));
                    reload = true;
                }
                if ui.button("Open JSON…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .pick_file()
                {
                    match std::fs::read_to_string(path) {
                        Ok(contents) => *text = contents,
                        Err(error) => self.problem = Some(error.to_string()),
                    }
                }
                if ui
                    .add_enabled(groups.is_ok(), egui::Button::new("Save JSON…"))
                    .clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .set_file_name("vasilka-synonyms.json")
                        .save_file()
                    && let Err(error) = std::fs::write(path, text.as_bytes())
                {
                    self.problem = Some(error.to_string());
                }
            });
            if reload {
                self.synonyms_text = None;
            }
        });
    }

    fn preferences(&mut self, ctx: &egui::Context) {
        if !self.audio_options {
            return;
        }
        let mut open = self.audio_options;
        let mut audio = self.prefs.audio.clone();
        let before = (
            audio.input.clone(),
            audio.output.clone(),
            audio.rate,
            audio.buffer_ms,
            audio.auto_buffer,
            audio.pause_space,
            audio.stop_on_focus_loss,
        );
        let old_timeline = self.prefs.timeline;
        let recording = (
            self.recorder.options.seconds,
            self.recorder.options.immediate,
            self.recorder.options.threshold,
        );
        egui::Window::new("Preferences")
            .open(&mut open)
            .show(ctx, |ui| {
                ui.heading("Theme & Skin");
                if self.prefs.appearance.show(ui) {
                    self.prefs.appearance.apply(ctx);
                    self.mark_dirty(ctx);
                }
                ui.add(
                    egui::DragValue::new(&mut self.prefs.row_height)
                        .range(20.0..=44.0)
                        .prefix("Sample List row height "),
                );
                ui.separator();
                ui.heading("Audio");
                for (label, selected, choices) in [
                    ("Output", &mut audio.output, &self.audio_devices.output),
                    ("Input", &mut audio.input, &self.audio_devices.input),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        let active = selected
                            .as_ref()
                            .and_then(|id| choices.iter().find(|(candidate, _)| candidate == id))
                            .map_or_else(
                                || {
                                    if selected.is_some() {
                                        "Unavailable device"
                                    } else {
                                        "System default"
                                    }
                                },
                                |(_, name)| name.as_str(),
                            );
                        egui::ComboBox::from_id_salt(label)
                            .selected_text(active)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(selected, None, "System default");
                                for (id, name) in choices {
                                    ui.selectable_value(selected, Some(id.clone()), name);
                                }
                            });
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("Playback rate");
                    for (rate, name) in [(44100, "44.1 kHz"), (48000, "48 kHz"), (96000, "96 kHz")]
                    {
                        ui.selectable_value(&mut audio.rate, rate, name);
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut audio.auto_buffer, "Automatic playback buffer");
                    ui.add(
                        egui::DragValue::new(&mut audio.buffer_ms)
                            .range(10..=1000)
                            .suffix(" ms"),
                    );
                });
                ui.checkbox(&mut audio.pause_space, "Space pauses/resumes");
                ui.checkbox(
                    &mut audio.stop_on_focus_loss,
                    "Stop when the window loses focus",
                );
                ui.checkbox(&mut self.prefs.chromatic, "Chromatic keyboard");
                ui.horizontal(|ui| {
                    if ui.button("Reload devices").clicked() {
                        self.send_audio(Command::Devices);
                    }
                    if ui.button("Reinitialize").clicked() {
                        self.stop();
                        self.send_audio(Command::Reopen);
                    }
                    if ui.button("Test tone").clicked() {
                        self.stop();
                        self.audition = State::Loading;
                        self.send_audio(Command::Test(self.audition_id));
                    }
                });
                ui.separator();
                ui.heading("Sample View");
                ui.collapsing("Taskbar settings", |ui| {
                    let toolbar = &mut self.prefs.toolbar;
                    let before = *toolbar;
                    for (label, visible) in [
                        ("Play, Stop and Loop", &mut toolbar.playback),
                        ("Recording", &mut toolbar.recording),
                        ("Preview level and meter", &mut toolbar.level),
                        ("Waveform display controls", &mut toolbar.waveform),
                        ("Snap and custom grid", &mut toolbar.timeline),
                        (
                            "Sample properties and edit switches",
                            &mut toolbar.properties,
                        ),
                        ("Preview and export actions", &mut toolbar.export),
                    ] {
                        ui.checkbox(visible, label);
                    }
                    if ui.button("Restore defaults").clicked() {
                        *toolbar = Default::default();
                    }
                    if *toolbar != before {
                        self.mark_dirty(ctx);
                    }
                });
                ui.checkbox(
                    &mut self.prefs.timeline.timestamp,
                    "Show playhead timestamp",
                );
                ui.checkbox(&mut self.prefs.timeline.follow, "Follow playhead");
                ui.checkbox(&mut self.prefs.timeline.markers, "Show WAV cues");
                ui.checkbox(&mut self.prefs.timeline.beat_grid, "Show sample tempo grid");
                ui.collapsing("Marker colors", |ui| {
                    for (label, color) in
                        ["WAV cues", "Selection", "Loop", "Sample bounds", "Playhead"]
                            .into_iter()
                            .zip(&mut self.prefs.timeline.colors)
                    {
                        ui.horizontal(|ui| {
                            ui.color_edit_button_srgb(color);
                            ui.label(label);
                        });
                    }
                });
                ui.heading("Recording");
                self.record_settings(ui);
                self.recognition_options(ui, ctx);
                self.synonym_options(ui);
                ui.collapsing("Keyboard shortcuts", |ui| {
                    if self.prefs.shortcuts.show(ui, &mut self.shortcut_ui) {
                        self.mark_dirty(ctx);
                    }
                });
            });
        let after = (
            audio.input.clone(),
            audio.output.clone(),
            audio.rate,
            audio.buffer_ms,
            audio.auto_buffer,
            audio.pause_space,
            audio.stop_on_focus_loss,
        );
        if before != after {
            self.prefs.audio = audio;
            if (before.1, before.2, before.3, before.4) != (after.1, after.2, after.3, after.4) {
                self.stop();
                self.send_audio(Command::Configure(self.prefs.audio.clone()));
            }
            self.mark_dirty(ctx);
        }
        if recording
            != (
                self.recorder.options.seconds,
                self.recorder.options.immediate,
                self.recorder.options.threshold,
            )
        {
            self.prefs.record_seconds = self.recorder.options.seconds;
            self.prefs.record_immediate = self.recorder.options.immediate;
            self.prefs.record_threshold = self.recorder.options.threshold;
            self.mark_dirty(ctx);
        }
        if !open || self.prefs.timeline != old_timeline {
            self.mark_dirty(ctx);
        }
        self.audio_options = open;
    }

    fn project_change(&self, change: ProjectChange) {
        let _ = self.workers.write.send(Write::Project(change));
    }

    fn add_to_project(&self, path: Option<PathBuf>) {
        let paths = if self.marked.is_empty() {
            path.into_iter().collect::<Vec<_>>()
        } else {
            self.marked.values().cloned().collect()
        };
        if !paths.is_empty()
            && let Some((id, parent)) = self.projects.destination()
        {
            self.project_change(ProjectChange::AddFiles(id, parent, paths));
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        use egui::Key;
        if self.close_prompt || self.audio_options && self.shortcut_ui.editing() {
            return;
        }
        let bindings = self.prefs.shortcuts.clone();
        let key = |target, ctrl, shift, alt| bindings.hit(ctx, "Window", target, ctrl, shift, alt);
        if self.prefs.audio.stop_on_focus_loss
            && !ctx.input(|input| input.focused)
            && matches!(
                self.audition,
                State::Loading | State::Playing(_) | State::Paused(_)
            )
        {
            self.stop();
        }
        if self.open_after_edit.is_some()
            || self.sample_modal.is_some()
            || self.recorder.discard
            || ctx.wants_keyboard_input()
        {
            return;
        }
        if key(Key::K, true, false, false) {
            if let Some(focus) = ctx.memory(|memory| memory.focused()) {
                ctx.memory_mut(|memory| memory.surrender_focus(focus));
            }
            return;
        }
        if key(Key::F, true, false, false) {
            ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("sample-search-text")));
            return;
        }
        if key(Key::Delete, false, false, true) {
            self.clear_filters(ctx);
            return;
        }
        let history = if key(Key::ArrowLeft, false, false, true) {
            -1
        } else if key(Key::ArrowRight, false, false, true) {
            1
        } else {
            0
        };
        if history != 0 && !self.query_history.is_empty() {
            let at = self
                .query_cursor
                .saturating_add_signed(history)
                .min(self.query_history.len() - 1);
            if at != self.query_cursor {
                self.query_cursor = at;
                self.prefs.filters = self.query_history[at].clone();
                self.restore_query = true;
                self.changed(ctx);
            }
            return;
        }
        if key(Key::S, true, true, false) {
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u32;
            self.prefs.filters.sort = Some((vasilka_catalog::Sort::Shuffle(seed), false));
            self.changed(ctx);
            return;
        }
        if key(Key::D, true, false, true) {
            let paths = if self.marked.is_empty() {
                self.selected.iter().map(|row| row.source.clone()).collect()
            } else {
                self.marked.values().cloned().collect()
            };
            self.prefs.show_projects = true;
            self.explore.open = false;
            self.projects.create_with_files(paths);
            self.mark_dirty(ctx);
            return;
        }
        for (number, button) in [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ]
        .into_iter()
        .enumerate()
        {
            if key(button, true, false, false)
                && let Some(project) = self.projects.records.get(number)
            {
                let paths = if self.marked.is_empty() {
                    self.selected.iter().map(|row| row.source.clone()).collect()
                } else {
                    self.marked.values().cloned().collect()
                };
                self.project_change(ProjectChange::AddFiles(project.id, None, paths));
                return;
            }
        }
        if key(Key::Escape, false, false, false) {
            if self.recorder.active {
                self.recorder.discard = true;
            } else {
                self.stop();
            }
            return;
        }
        if key(Key::R, true, false, false) || key(Key::R, true, true, false) {
            self.arm_recording();
            return;
        }
        if self.recorder.active {
            if key(Key::Space, false, false, false) || key(Key::Enter, false, false, false) {
                self.recorder.toggle();
            }
            return;
        }
        if key(Key::Comma, true, false, false) {
            self.audio_options = true;
            self.send_audio(Command::Devices);
            return;
        }
        if key(Key::Space, true, true, false) {
            self.random();
            return;
        }
        if key(Key::L, true, false, false) {
            self.prefs.looping = !self.prefs.looping;
            self.mark_dirty(ctx);
            if matches!(self.audition, State::Loading | State::Playing(_))
                || self.timeline.selection.is_some()
            {
                self.timeline.cursor = self.last_audible;
                self.play();
            }
            return;
        }
        if key(Key::Escape, false, true, false) && self.similar.source.is_some() {
            self.clear_similarity();
            return;
        }
        if key(Key::L, true, true, false) {
            self.prefs.show_libraries = true;
            self.prefs.show_projects = false;
            self.mark_dirty(ctx);
            return;
        }
        if key(Key::C, true, true, false) {
            self.prefs.show_projects = true;
            self.mark_dirty(ctx);
            return;
        }
        if key(Key::F, true, true, false) {
            if self.explore.open {
                if self.editor.dirty() {
                    return;
                }
                self.editor.reset();
                self.explore.open = false;
                self.stop();
                self.reset_timeline();
            }
            self.prefs.show_projects = false;
            self.prefs.show_libraries = true;
            self.prefs.favorites_view = true;
            self.prefs.filters.favorite = Some(true);
            self.prefs.filters.missing = true;
            self.prefs.filters.sort = Some((vasilka_catalog::Sort::FavoriteDate, true));
            self.scope(None, None, ctx);
            return;
        }
        if key(Key::B, true, false, false) {
            if self.prefs.show_projects {
                self.prefs.show_projects = false;
                self.prefs.show_libraries = false;
            } else {
                self.prefs.show_libraries = !self.prefs.show_libraries;
            }
            self.mark_dirty(ctx);
            return;
        }
        if key(Key::N, true, false, false) {
            self.add_library();
            return;
        }
        if key(Key::O, true, false, false)
            && !self.editor.dirty()
            && let Some(root) = rfd::FileDialog::new().pick_folder()
        {
            self.editor.reset();
            self.open_explore(root, ctx);
            return;
        }
        if key(Key::F11, false, false, false) {
            let full = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
            return;
        }
        if key(Key::Plus, true, true, false) || key(Key::Minus, true, true, false) {
            let delta = if key(Key::Plus, true, true, false) {
                1.0
            } else {
                -1.0
            };
            self.prefs.appearance.scale_font(delta);
            self.prefs.appearance.apply(ctx);
            self.mark_dirty(ctx);
            return;
        }
        if key(Key::Q, true, false, false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if key(Key::A, true, false, false) && !self.editor.active() && !self.explore.open {
            self.marked
                .extend(self.rows.iter().map(|row| (row.id, row.source.clone())));
            self.mark_all = self.has_more;
            if self.has_more
                && !self.pending_query
                && let Some(last) = self.rows.last()
            {
                self.dispatch_query(last.id);
            }
            return;
        }
        let flag = [
            (Key::F, Some(true), None),
            (Key::C, Some(false), None),
            (Key::D, None, Some(true)),
            (Key::U, None, Some(false)),
        ];
        if let Some((_, favorite, hidden)) = flag
            .into_iter()
            .find(|(button, _, _)| key(*button, false, true, false))
        {
            let ids = if self.marked.is_empty() {
                self.selected.iter().map(|row| row.id).collect()
            } else {
                self.marked.keys().copied().collect()
            };
            let _ = self
                .workers
                .write
                .send(Write::BatchFlags(ids, favorite, hidden));
            return;
        }
        if let Some(row) = &self.selected {
            if key(Key::F2, false, false, false) {
                self.sample_modal = Some(SampleModal::Rename(row.id, row.filename.clone()));
                return;
            }
            if key(Key::Delete, false, false, false) && !self.editor.active() {
                self.sample_modal = Some(SampleModal::Trash(
                    row.id,
                    row.filename.clone(),
                    row.source.clone(),
                ));
                return;
            }
            if key(Key::R, false, true, true) {
                if let Err(error) = crate::native_drag::reveal(&row.source) {
                    self.problem = Some(error.to_string());
                }
                return;
            }
        }
        if key(Key::C, true, false, false) && !self.editor.active() {
            let paths = if self.marked.is_empty() {
                self.selected
                    .iter()
                    .map(|row| row.source.clone())
                    .collect::<Vec<_>>()
            } else {
                self.marked.values().cloned().collect()
            };
            if !paths.is_empty()
                && let Err(error) =
                    arboard::Clipboard::new().and_then(|mut clip| clip.set().file_list(&paths))
            {
                self.problem = Some(error.to_string());
            }
            return;
        }
        if self
            .editor
            .shortcut(ctx, &bindings, &mut self.timeline.selection)
        {
            return;
        }
        if self.prefs.chromatic && self.editor.active() {
            for (note, button) in [
                Key::Z,
                Key::S,
                Key::X,
                Key::D,
                Key::C,
                Key::V,
                Key::G,
                Key::B,
                Key::H,
                Key::N,
                Key::J,
                Key::M,
                Key::Q,
                Key::Num2,
                Key::W,
                Key::Num3,
                Key::E,
                Key::R,
                Key::Num5,
                Key::T,
                Key::Num6,
                Key::Y,
                Key::Num7,
                Key::U,
            ]
            .into_iter()
            .enumerate()
            {
                if key(button, false, false, false) {
                    self.play_intent(false, note as i8, self.prefs.looping);
                    return;
                }
            }
        }
        if key(Key::D, true, false, false) {
            self.add_to_project(self.selected.as_ref().map(|row| row.source.clone()));
            return;
        }
        if key(Key::Insert, true, true, false) {
            self.prefs.show_projects = true;
            self.explore.open = false;
            self.projects.create();
            self.mark_dirty(ctx);
            return;
        }
        if key(Key::E, true, false, false)
            && let Some(change) = self.projects.export()
        {
            self.project_change(change);
            return;
        }
        if self.prefs.show_projects && key(Key::P, true, false, false) {
            if let Some(change) = self.projects.paste() {
                self.project_change(change);
            } else if let Some((id, parent)) = self.projects.destination()
                && let Ok(paths) =
                    arboard::Clipboard::new().and_then(|mut clip| clip.get().file_list())
            {
                self.project_change(ProjectChange::AddFiles(id, parent, paths));
            }
            return;
        }
        if key(Key::Space, false, true, false) {
            if matches!(self.audition, State::Playing(_)) {
                self.timeline.cursor = self.last_audible;
            }
            self.play_intent(false, 0, true);
            return;
        }
        if key(Key::Space, false, false, false) {
            if self.prefs.audio.pause_space {
                match self.audition {
                    State::Paused(frame) => {
                        self.audition = State::Playing(frame);
                        self.send_audio(Command::Pause(false));
                    }
                    State::Playing(frame) => {
                        self.audition = State::Paused(frame);
                        self.send_audio(Command::Pause(true));
                    }
                    State::Loading => {
                        self.audition = State::Paused(self.last_audible);
                        self.send_audio(Command::Pause(true));
                    }
                    _ => self.play(),
                }
            } else if matches!(
                self.audition,
                State::Loading | State::Playing(_) | State::Paused(_)
            ) {
                self.stop();
            } else {
                self.play();
            }
            return;
        }
        if key(Key::Enter, false, false, true) {
            self.open_similarity_reference(ctx, true);
            return;
        }
        if key(Key::Enter, true, false, false) {
            self.timeline.cursor = self.timeline.selection.map_or(0, |(start, _)| start);
            self.play();
            return;
        }
        if key(Key::Enter, false, false, false) {
            self.play_intent(true, 0, self.prefs.looping);
            return;
        }
        let seek = if key(Key::ArrowLeft, false, false, false) {
            -1
        } else if key(Key::ArrowRight, false, false, false) {
            1
        } else {
            0
        };
        if seek != 0 {
            let rate = self
                .timeline
                .wave
                .as_ref()
                .and_then(|wave| wave.rate)
                .unwrap_or(48000);
            let current = if matches!(self.audition, State::Playing(_) | State::Paused(_)) {
                self.last_audible
            } else {
                self.timeline.cursor
            };
            self.timeline.cursor = current
                .saturating_add_signed(seek * i64::from(rate / 10))
                .min(self.timeline.frames().saturating_sub(1));
            if matches!(self.audition, State::Playing(_)) {
                self.play();
            }
            return;
        }
        let step = ctx.input(|i| {
            if i.key_pressed(egui::Key::ArrowDown) {
                1
            } else if i.key_pressed(egui::Key::ArrowUp) {
                -1
            } else {
                0
            }
        });
        if self.explore.open && step != 0 {
            let current = self.explore.visible.iter().position(|&index| {
                self.explore.listing.as_ref().is_some_and(|listing| {
                    self.explore.selected.as_ref() == Some(&listing.entries[index].path)
                })
            });
            let next = current.map_or(0, |index| {
                index
                    .saturating_add_signed(step)
                    .min(self.explore.visible.len().saturating_sub(1))
            });
            if current != Some(next)
                && let Some(entry) = self.explore.get(next)
            {
                self.next_skip = true;
                self.select_explore(entry.path.clone(), self.prefs.auto_play);
                self.next_skip = false;
            }
        } else if self.similar.source.is_some() && step != 0 {
            let results = self.similar.results.as_ref();
            let count = results.map_or(0, |result| result.rows.len());
            let reference = self.similar.source.as_ref().is_some_and(|source| {
                self.editor.path() == Some(source.path.as_path())
                    || self.active_path() == Some(source.path.as_path())
            });
            let current = if reference {
                Some(0)
            } else {
                self.selected.as_ref().and_then(|asset| {
                    let index = results?.rows.iter().position(|row| row.id == asset.id)?;
                    Some(if self.similar_ascending {
                        count - index
                    } else {
                        index + 1
                    })
                })
            };
            let next = current.map_or(0, |index| index.saturating_add_signed(step).min(count));
            if current != Some(next) {
                if next == 0 {
                    self.open_similarity_reference(ctx, self.prefs.auto_play);
                } else if let Some(row) =
                    results.and_then(|result| result.ranked(next - 1, self.similar_ascending))
                {
                    self.request_ranked(row.id, self.prefs.auto_play);
                }
            }
        } else if step != 0 && !self.rows.is_empty() {
            let current = self
                .selected
                .as_ref()
                .and_then(|asset| self.rows.iter().position(|row| row.id == asset.id));
            let next = current.map_or(0, |index| {
                index.saturating_add_signed(step).min(self.rows.len() - 1)
            });
            if current != Some(next) {
                self.next_skip = true;
                self.select(self.rows[next].clone(), self.prefs.auto_play, ctx);
                self.next_skip = false;
            }
        }
    }
}

impl App {
    fn frame(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        self.close_dialog(ctx);
        self.top(ctx);
        self.navigation(ctx);
        let open = self.explore.open;
        if self.prefs.explore_open != open || self.prefs.explore_root != self.explore.root {
            self.prefs.explore_open = open;
            self.prefs.explore_root = self.explore.root.clone();
            self.mark_dirty(ctx);
        }
        if self.explore.open {
            self.explore_panel(ctx);
        } else if self.prefs.show_projects {
            let response = self.projects.show(ctx);
            if self.prefs.project_presets != self.projects.presets {
                self.prefs.project_presets = self.projects.presets.clone();
                self.mark_dirty(ctx);
            }
            if let Some(path) = response.drag
                && let Err(error) = crate::native_drag::files(&[path])
            {
                self.problem = Some(error.to_string());
            }
            if self.prefs.project != self.projects.current {
                self.prefs.project = self.projects.current;
                self.mark_dirty(ctx);
            }
            if let Some(path) = response.similar {
                self.begin_path_similar(path, None);
            }
            if let Some(change) = response.change {
                self.project_change(change);
            }
            if response.add_selected {
                self.add_to_project(self.selected.as_ref().map(|row| row.source.clone()));
            }
            if let Some(path) = response.preview {
                self.open_or_defer(OpenSource::Project(path, true), ctx);
            }
        } else if self.prefs.show_libraries {
            self.library_panel(ctx);
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_enabled_ui(self.ready, |ui| {
                if self.prefs.show_sample_view {
                    self.sample_view(ui, ctx);
                    if self.prefs.show_sample_list {
                        ui.separator();
                    }
                }
                if self.prefs.show_sample_list {
                    if self.explore.open {
                        self.explore_list(ui, ctx);
                    } else {
                        self.search_bar(ui, ctx);
                        self.list(ui, ctx);
                    }
                }
            });
        });
        self.keyboard(ctx);
        if self
            .favorite_reveal_at
            .as_ref()
            .is_some_and(|(_, at)| Instant::now() >= *at)
            && let Some((row, _)) = self.favorite_reveal_at.take()
            && self.prefs.favorites_view
            && self.prefs.favorite_reveal
            && !self.explore.open
            && self
                .selected
                .as_ref()
                .is_some_and(|selected| selected.id == row.id)
        {
            let text = if row.filename.contains('"') {
                String::new()
            } else {
                format!("\"{}\"", row.filename)
            };
            self.prefs.filters = Filters {
                text,
                ..Default::default()
            };
            self.scope(Some(row.library_id), None, ctx);
        }
        self.editor_prompt(ctx);
        self.editor.cue_modal(ctx);
        self.editor
            .checkpoint(self.timeline.selection, self.timeline.cursor, ctx);
        self.sample_dialog(ctx);
        self.batch_dialog(ctx);
        self.recorder.prompt(ctx);
        self.preferences(ctx);
        let folders: Vec<_> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .filter(|path| path.is_dir())
                .collect()
        });
        if self.prefs.show_projects && !self.explore.open {
            let files: Vec<_> = ctx.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .filter(|path| path.is_file() && vasilka_media::is_audio_candidate(path))
                    .collect()
            });
            if !files.is_empty()
                && let Some((id, parent)) = self.projects.destination()
            {
                self.project_change(ProjectChange::AddFiles(id, parent, files));
            }
        }
        if self.explore.open {
            if let Some(root) = folders.into_iter().next() {
                self.open_explore(root, ctx);
            }
        } else {
            self.index(folders);
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.workers.cancel.store(true, Relaxed);
        self.explore.cancel();
        self.stop();
        self.editor.flush_recovery();
        if self.recorder.active {
            self.recorder.finish(false);
        }
        if self.ready {
            let (done, finished) = mpsc::channel();
            if self
                .workers
                .write
                .send(Write::Save(Box::new(self.prefs.clone()), Some(done)))
                .is_ok()
            {
                let _ = finished.recv_timeout(Duration::from_secs(2));
            }
        }
    }
}

struct LibraryTree<'a> {
    tree: &'a Tree,
    expanded: &'a mut HashSet<(i64, i64)>,
    fetch: &'a mut Vec<(i64, i64)>,
    scope: &'a mut Option<(Option<i64>, Option<PathBuf>)>,
    filters: &'a Filters,
    order: u8,
    command: &'a mut Option<Write>,
    tag_folder: &'a mut Option<(i64, PathBuf)>,
}

impl LibraryTree<'_> {
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        lib: &vasilka_catalog::LibraryRow,
        rows: &[FolderRow],
        skip_root: bool,
    ) {
        let mut rows = rows.iter().collect::<Vec<_>>();
        match self.order {
            1 => rows.sort_by_cached_key(|row| row.display_path.to_lowercase()),
            2 => rows.sort_by_cached_key(|row| std::cmp::Reverse(row.display_path.to_lowercase())),
            3 => rows.sort_by_key(|row| std::cmp::Reverse(row.asset_count)),
            _ => {}
        }
        for row in rows {
            let key = (lib.id, row.id);
            let children = self.tree.folders.get(&(lib.id, Some(row.id)));
            if skip_root && row.relative_path.as_os_str().is_empty() {
                if let Some(children) = children {
                    self.show(ui, lib, children, false);
                } else {
                    self.fetch.push(key);
                }
                continue;
            }
            let expanded = self.expanded.contains(&key);
            let path = lib.root.join(&row.relative_path);
            ui.push_id(key, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            children.is_none_or(|rows| !rows.is_empty()),
                            egui::Button::new(if expanded { "▾" } else { "▸" }).frame(false),
                        )
                        .clicked()
                    {
                        if expanded {
                            self.expanded.remove(&key);
                        } else {
                            self.expanded.insert(key);
                        }
                    }
                    let name = row
                        .relative_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy();
                    let active = self.filters.library == Some(lib.id)
                        && self.filters.folder.as_ref() == Some(&row.relative_path);
                    let item = ui
                        .selectable_label(
                            active,
                            folder_label(
                                self.tree,
                                &path,
                                &format!("{name} · {}", row.asset_count),
                            ),
                        )
                        .on_hover_text(&row.display_path);
                    if item.double_clicked() {
                        *self.scope = Some((Some(lib.id), Some(row.relative_path.clone())));
                    }
                    item.context_menu(|ui| self.context(ui, lib, &path, true));
                });
                if self.expanded.contains(&key) {
                    if let Some(children) = children {
                        ui.indent("children", |ui| self.show(ui, lib, children, false));
                    } else {
                        self.fetch.push(key);
                    }
                }
            });
        }
    }

    fn context(
        &mut self,
        ui: &mut egui::Ui,
        lib: &vasilka_catalog::LibraryRow,
        path: &std::path::Path,
        can_exclude: bool,
    ) {
        let option = self.tree.prefs.get(path);
        let starred = option.is_some_and(|row| row.favorite);
        let main = option.is_some_and(|row| row.main);
        if ui
            .button(if starred {
                "Remove folder favorite"
            } else {
                "Favorite folder"
            })
            .clicked()
        {
            *self.command = Some(Write::FolderPref(path.into(), None, None, Some(!starred)));
            ui.close();
        }
        if can_exclude
            && ui
                .button(if main {
                    "Clear main folder"
                } else {
                    "Set as main folder"
                })
                .clicked()
        {
            *self.command = Some(Write::FolderPref(path.into(), None, Some(!main), None));
            ui.close();
        }
        ui.menu_button("Folder color", |ui| {
            for color in [
                "#69c4b4", "#eab17a", "#e09aab", "#b2acff", "#7fb5e3", "#aec677",
            ] {
                if ui
                    .button(RichText::new(color).color(parse_color(color).unwrap()))
                    .clicked()
                {
                    *self.command = Some(Write::FolderPref(
                        path.into(),
                        Some(Some(color.into())),
                        None,
                        None,
                    ));
                    ui.close();
                }
            }
            if ui.button("Random color").clicked() {
                let hue = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
                    % 360;
                let color =
                    Color32::from(egui::ecolor::Hsva::new(hue as f32 / 360.0, 0.35, 0.86, 1.0));
                let color = format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b());
                *self.command = Some(Write::FolderPref(
                    path.into(),
                    Some(Some(color)),
                    None,
                    None,
                ));
                ui.close();
            }
            let mut color = option
                .and_then(|row| row.color.as_deref())
                .and_then(parse_color)
                .unwrap_or(ACCENT);
            if ui.color_edit_button_srgba(&mut color).changed() {
                let color = format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b());
                *self.command = Some(Write::FolderPref(
                    path.into(),
                    Some(Some(color)),
                    None,
                    None,
                ));
            }
            if ui.button("Inherit color").clicked() {
                *self.command = Some(Write::FolderPref(path.into(), Some(None), None, None));
                ui.close();
            }
        });
        if ui.button("Add tags to folder…").clicked() {
            *self.tag_folder = Some((lib.id, path.into()));
            ui.close();
        }
        if can_exclude && ui.button("Exclude from library").clicked() {
            *self.command = Some(Write::Exclude(lib.root.clone(), path.into(), true));
            ui.close();
        }
    }
}

fn folder_label(tree: &Tree, path: &std::path::Path, label: &str) -> RichText {
    let color = path.ancestors().find_map(|ancestor| {
        tree.prefs
            .get(ancestor)?
            .color
            .as_deref()
            .and_then(parse_color)
    });
    let star = tree.prefs.get(path).is_some_and(|folder| folder.favorite);
    let label = RichText::new(if star {
        format!("★ {label}")
    } else {
        label.into()
    });
    if let Some(color) = color {
        label.color(color)
    } else {
        label
    }
}

fn parse_color(text: &str) -> Option<Color32> {
    let value = u32::from_str_radix(text.strip_prefix('#')?, 16).ok()?;
    Some(Color32::from_rgb(
        (value >> 16) as u8,
        (value >> 8) as u8,
        value as u8,
    ))
}

fn toggle_tag(input: &mut String, id: &str, separator: char) {
    if !remove_tag(input, id, separator) {
        if !input.is_empty() {
            input.push(separator);
        }
        input.push_str(id);
    }
}

fn remove_tag(input: &mut String, id: &str, separator: char) -> bool {
    let contains = input.split([',', ';']).any(|tag| tag.trim() == id);
    if contains {
        *input = input
            .split(separator)
            .filter_map(|group| {
                let group = group
                    .split(',')
                    .map(str::trim)
                    .filter(|tag| *tag != id)
                    .collect::<Vec<_>>()
                    .join(",");
                (!group.is_empty()).then_some(group)
            })
            .collect::<Vec<_>>()
            .join(&separator.to_string());
    }
    contains
}

fn aspect_values(scores: vasilka_catalog::SimilarScores) -> [Option<f64>; 5] {
    [
        scores.overall,
        Some(scores.spectrum),
        Some(scores.timbre),
        Some(scores.pitch),
        Some(scores.amplitude),
    ]
}

fn draw_similarity_bar(ui: &egui::Ui, rect: egui::Rect, score: Option<f64>, color: Color32) {
    ui.painter().rect_filled(rect, 3.0, ui_color(ui));
    if let Some(value) = score.filter(|&value| value > 0.0) {
        let fill = egui::Rect::from_min_size(
            rect.min,
            egui::vec2(
                rect.width() * (value.clamp(0.0, 100.0) / 100.0) as f32,
                rect.height(),
            ),
        );
        ui.painter().rect_filled(fill, 3.0, color);
    }
}

fn similarity_cells(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    result: &RankedMatch,
) -> egui::Response {
    let (cell, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    if !ui.is_rect_visible(cell) {
        return response;
    }
    let values = aspect_values(result.scores);
    let inscribed_height = height.min(23.0) - 6.0;
    let slot = (cell.width() * 0.47 - 10.0) / ASPECTS.len() as f32;
    let bottom = cell.center().y + inscribed_height / 2.0;
    let baseline = ui.visuals().widgets.inactive.fg_stroke.color;
    for (index, (score, color)) in values.into_iter().zip(ASPECT_COLORS).enumerate() {
        let left = cell.left() + 5.0 + index as f32 * slot;
        let bar_height = score.map_or(1.0, |value| {
            ((value.clamp(0.0, 100.0) / 100.0) as f32 * inscribed_height).max(1.0)
        });
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(left, bottom - bar_height),
                egui::vec2(slot - 2.0, bar_height),
            ),
            1.0,
            score.map_or(baseline, |_| color),
        );
    }
    let overall = egui::Rect::from_min_max(
        egui::pos2(
            cell.left() + cell.width() * 0.47 + 4.0,
            cell.center().y - 3.0,
        ),
        egui::pos2(cell.right() - 7.0, cell.center().y + 3.0),
    );
    let color = ui.visuals().selection.stroke.color;
    draw_similarity_bar(ui, overall, Some(result.similarity), color);
    response.on_hover_ui(|ui| {
        ui.strong(format!("Similarity · {:.1}%", result.similarity));
        for (label, score) in ASPECTS.into_iter().zip(values) {
            let value = score.map_or("Unavailable".to_owned(), |value| format!("{value:.1}%"));
            ui.label(format!("{label} · {value}"));
        }
    })
}

fn similar_weights(ui: &mut egui::Ui, weights: &mut [f64; 5], remembered: &mut [f64; 5]) -> bool {
    let before = *weights;
    ui.columns(2, |columns| {
        let side = columns[0].available_width().min(120.0);
        let (rect, _) =
            columns[0].allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
        let paint = columns[0].painter_at(rect);
        let sum = weights.iter().sum::<f64>();
        let mut end = [0; 5];
        let mut accumulated = 0.0;
        if sum > 0.0 {
            for (i, &weight) in weights.iter().enumerate() {
                accumulated += weight;
                end[i] = (100.0 * accumulated / sum).round() as usize;
            }
        }
        let cell = side / 10.0;
        for index in 0..100 {
            let left = rect.left() + (index % 10) as f32 * cell;
            let top = rect.top() + (index / 10) as f32 * cell;
            let color = end
                .iter()
                .position(|&end| index < end)
                .map_or(ui_color(&columns[0]), |i| ASPECT_COLORS[i]);
            paint.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(left, top),
                    egui::vec2((cell - 1.0).max(0.0), (cell - 1.0).max(0.0)),
                ),
                2.0,
                color,
            );
        }
        for (index, (label, weight)) in ASPECTS.into_iter().zip(weights.iter_mut()).enumerate() {
            let col = &mut columns[1];
            let (bar, response) = col.allocate_exact_size(
                egui::vec2(col.available_width(), 21.0),
                egui::Sense::click_and_drag(),
            );
            let painter = col.painter_at(bar);
            painter.rect_filled(bar, 3.0, ui_color(col));
            let fill = egui::Rect::from_min_max(
                bar.min,
                egui::pos2(
                    bar.left() + bar.width() * (*weight / 100.0) as f32,
                    bar.bottom(),
                ),
            );
            painter.rect_filled(fill, 3.0, ASPECT_COLORS[index].gamma_multiply(0.55));
            painter.text(
                bar.left_center() + egui::vec2(6.0, 0.0),
                egui::Align2::LEFT_CENTER,
                format!("{label}  {:.0}%", *weight),
                egui::FontId::proportional(12.0),
                col.visuals().text_color(),
            );
            if response.clicked() {
                if *weight > 0.0 {
                    remembered[index] = *weight;
                    *weight = 0.0;
                } else {
                    *weight = remembered[index];
                }
            }
            if response.dragged() {
                let delta = col.input(|input| input.pointer.delta());
                let amount = if delta.x.abs() > delta.y.abs() {
                    f64::from(delta.x / bar.width()) * 100.0
                } else {
                    -f64::from(delta.y)
                };
                if *weight > 0.0 {
                    remembered[index] = *weight;
                }
                *weight = (*weight + amount).clamp(0.0, 100.0);
            }
        }
    });
    before != *weights
}

fn ui_color(ui: &egui::Ui) -> Color32 {
    ui.visuals().widgets.inactive.bg_fill
}

fn bound(ui: &mut egui::Ui, label: &str, value: &mut Option<f64>) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, label).changed() {
        *value = enabled.then_some(0.0);
    }
    if let Some(value) = value {
        ui.add(egui::DragValue::new(value).speed(0.1));
    }
}

fn cell(ui: &mut egui::Ui, value: impl Into<RichText>, width: f32, header: bool) {
    let value = value.into();
    let text = if header { value.strong() } else { value };
    ui.add_sized([width, 25.0], egui::Label::new(text).truncate());
}

fn scrolling_sample_cell(
    ui: &mut egui::Ui,
    size: [f32; 2],
    selected: bool,
    text: &str,
    tags: Option<&[vasilka_catalog::Tag]>,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(size[0], size[1]), egui::Sense::click_and_drag());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let visuals = ui.style().interact_selectable(&response, selected);
    if selected || response.hovered() {
        ui.painter()
            .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    let format = egui::TextFormat {
        font_id,
        color: visuals.text_color(),
        ..Default::default()
    };
    if let Some(tags) = tags {
        for (index, tag) in tags.iter().enumerate() {
            if index > 0 {
                job.append(" · ", 0.0, format.clone());
            }
            let color = match tag.group.as_str() {
                "instrument" => ui.visuals().hyperlink_color,
                "character" => ui.visuals().warn_fg_color,
                _ => format.color,
            };
            job.append(
                &tag.label,
                0.0,
                egui::TextFormat {
                    color,
                    ..format.clone()
                },
            );
        }
    } else {
        job.append(text, 0.0, format);
    }
    let label = ui.painter().layout_job(job);
    let clip = rect.shrink2(egui::vec2(
        ui.spacing().button_padding.x.min(rect.width() * 0.25),
        0.0,
    ));
    let overflow = (label.size().x - clip.width()).max(0.0);
    let timer = response.id.with("marquee");
    let mut scroll = 0.0;
    if response.hovered() && overflow > 1.0 {
        let now = ui.input(|input| input.time);
        let start = ui.data_mut(|data| *data.get_temp_mut_or_insert_with(timer, || now));
        let elapsed = (now - start).max(0.0) as f32;
        let travel = (overflow / 55.0).max(0.35);
        let outgoing = ((elapsed - 0.25) / travel).clamp(0.0, 1.0);
        let returning = ((elapsed - 0.25 - travel - 1.15) / travel).clamp(0.0, 1.0);
        scroll = overflow * (outgoing - returning);
        if returning < 1.0 {
            ui.ctx().request_repaint();
        }
    } else if overflow > 1.0 {
        ui.data_mut(|data| data.remove::<f64>(timer));
    }
    let pos = egui::pos2(clip.left() - scroll, clip.center().y - label.size().y * 0.5);
    ui.painter()
        .with_clip_rect(clip)
        .galley(pos, label, ui.visuals().text_color());
    response
}

fn explore_tree(
    ui: &mut egui::Ui,
    base: &Path,
    folder: &Folder,
    active: &Path,
    selected: &mut Option<PathBuf>,
) {
    for (name, child) in &folder.children {
        let path = base.join(name);
        let label = format!("{} · {}", name.to_string_lossy(), child.count);
        ui.push_id(&path, |ui| {
            if child.children.is_empty() {
                if ui.selectable_label(active == path, label).clicked() {
                    *selected = Some(path.clone());
                }
            } else {
                egui::CollapsingHeader::new(label)
                    .id_salt(&path)
                    .show(ui, |ui| {
                        if ui
                            .selectable_label(active == path, "All files in folder")
                            .clicked()
                        {
                            *selected = Some(path.clone());
                        }
                        explore_tree(ui, &path, child, active, selected);
                    })
                    .header_response
                    .on_hover_text(path.display().to_string());
            }
        });
    }
}

#[cfg(test)]
mod acceptance {
    use super::*;

    #[test]
    fn similar_uses_catalog_rows_and_clear_filters_restores_browsing() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("catalog.sqlite");
        let catalog = vasilka_catalog::Catalog::new(&db_path);
        catalog.initialize().unwrap();
        let folder = temp.path().join("samples");
        std::fs::create_dir(&folder).unwrap();
        for (name, frequency) in [
            ("a-match.wav", 302.0_f32),
            ("b-match.wav", 644.0),
            ("z-reference.wav", 300.0),
        ] {
            let clip = vasilka_media::Clip {
                data: (0..16000)
                    .map(|frame| {
                        (frame as f32 * frequency * std::f32::consts::TAU / 16000.0).sin() * 0.5
                    })
                    .collect(),
                rate: 16000,
                channels: 1,
                markers: Default::default(),
            };
            vasilka_catalog::save_wav(&folder.join(name), &clip, vasilka_media::Encoding::Pcm16)
                .unwrap();
        }
        catalog.index(&folder, Default::default()).unwrap();

        let ctx = egui::Context::default();
        let mut app = App::new(db_path, &ctx);
        let wait = |app: &mut App, done: &dyn Fn(&App) -> bool| {
            let start = Instant::now();
            while !done(app) {
                frame(app, &ctx, 1240.0);
                assert!(
                    start.elapsed() < Duration::from_secs(8),
                    "{:?}",
                    app.problem
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait(&mut app, &|app| app.ready && app.rows.len() == 3);
        let source = app
            .rows
            .iter()
            .find(|row| row.filename == "z-reference.wav")
            .unwrap()
            .clone();
        let reference_id = source.id;
        app.select(source.clone(), false, &ctx);
        app.begin_similar(source, None);
        wait(&mut app, &|app| !app.similar.pending);
        let result = app.similar.results.as_ref().expect("ranked matches");
        assert_eq!(result.rows.len(), 2);
        assert!(result.rows[0].similarity >= result.rows[1].similarity);
        assert_eq!(app.similar_source.as_ref().unwrap().id, reference_id);
        assert!(
            result
                .rows
                .iter()
                .all(|row| row.id != reference_id && result.assets.contains_key(&row.id))
        );
        assert_eq!(result.ranked(0, true).unwrap().id, result.rows[1].id);

        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1240.0, 900.0),
                )),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
        let text_y = |needle: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text().contains(needle) => {
                        Some(text.pos.y)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing UI label {needle}"))
        };
        let reference = text_y("Reference  ·  z-reference.wav");
        assert!(reference < text_y("a-match.wav") && reference < text_y("b-match.wav"));

        let modifiers = egui::Modifiers::SHIFT;
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key: egui::Key::Space,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| app.keyboard(ctx),
        );
        assert!(app.audition_looping);
        assert!(!app.prefs.looping);
        app.stop();
        assert!(!app.audition_looping);

        app.prefs.filters.text = "a-match".to_owned();
        app.clear_filters(&ctx);
        wait(&mut app, &|app| !app.pending_query);
        assert_eq!(app.prefs.filters, Filters::default());
        assert!(app.similar.source.is_none() && app.similar.results.is_none());
        assert_eq!(app.rows.len(), 3);
    }

    fn frame(app: &mut App, ctx: &egui::Context, width: f32) -> f64 {
        let start = Instant::now();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 760.0),
                )),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
        start.elapsed().as_secs_f64() * 1000.0
    }

    fn p95(values: &mut [f64]) -> f64 {
        values.sort_by(f64::total_cmp);
        values[(values.len() * 95).div_ceil(100).saturating_sub(1)]
    }

    #[test]
    #[ignore = "requires a large indexed stage 3 acceptance database"]
    fn browse_performance() {
        let path = std::env::var_os("VASILKA_STAGE3_BENCH_CATALOG")
            .expect("set VASILKA_STAGE3_BENCH_CATALOG");
        let query_text = std::env::var("VASILKA_STAGE3_BENCH_QUERIES")
            .unwrap_or_else(|_| ";kick;tone;tone-000".into());
        let queries = query_text.split(';').collect::<Vec<_>>();
        let ctx = egui::Context::default();
        let start = Instant::now();
        let path = PathBuf::from(path);
        let mut app = App::new(path.clone(), &ctx);
        let mut frames = Vec::new();
        let wait = |app: &mut App, frames: &mut Vec<f64>, condition: &dyn Fn(&App) -> bool| {
            let since = Instant::now();
            while !condition(app) {
                frames.push(frame(
                    app,
                    &ctx,
                    if frames.len().is_multiple_of(2) {
                        1440.0
                    } else {
                        960.0
                    },
                ));
                if let Some(error) = &app.problem {
                    panic!("{error}");
                }
                assert!(
                    since.elapsed() < Duration::from_secs(30),
                    "Desktop result timed out"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait(&mut app, &mut frames, &|app| {
            app.ready && !app.rows.is_empty()
        });
        println!(
            "first useful frame: {:.2} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
        let mut search = Vec::new();
        for n in 0..30 {
            app.prefs.filters.text = queries[n % queries.len()].into();
            let start = Instant::now();
            app.schedule_query(&ctx, Duration::ZERO);
            frames.push(frame(&mut app, &ctx, 1440.0));
            wait(&mut app, &mut frames, &|app| {
                !app.pending_query && app.applied.as_ref() == Some(&app.prefs.filters)
            });
            search.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let source = std::env::var("VASILKA_STAGE3_BENCH_SOURCE_ID")
            .ok()
            .map(|id| {
                vasilka_catalog::Catalog::new(&path)
                    .search_asset(&Default::default(), id.parse().expect("numeric source ID"))
                    .expect("read source")
                    .expect("source exists in the active catalog")
            })
            .or_else(|| app.rows.first().cloned())
            .expect("last query needs a result or set VASILKA_STAGE3_BENCH_SOURCE_ID");
        app.prefs.filters = Filters::default();
        app.begin_similar(source, None);
        wait(&mut app, &mut frames, &|app| !app.similar.pending);
        assert!(
            app.similar
                .results
                .as_ref()
                .is_some_and(|result| !result.rows.is_empty())
        );
        let mut rerank = Vec::new();
        for index in 0..30 {
            let start = Instant::now();
            app.similar.request(
                &app.prefs.filters,
                [50.0, 50.0, f64::from(index), 50.0, 50.0],
                None,
            );
            wait(&mut app, &mut frames, &|app| !app.similar.pending);
            rerank.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "search p95: {:.2} ms, frame p95: {:.2} ms, Similar rerank p95: {:.2} ms",
            p95(&mut search),
            p95(&mut frames),
            p95(&mut rerank)
        );
    }
}
