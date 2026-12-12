use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{atomic::Ordering::Relaxed, mpsc},
    time::{Duration, Instant},
};

use crate::{
    editor::{Editor, Tab, Update as EditUpdate},
    projects::Projects,
};
use eframe::egui::{self, Color32, RichText};
use vasilka_catalog::{AssetRow, FolderRow, IndexOptions, ProjectChange};

use crate::{
    audio::{self, Audio, Command, State},
    catalog::{
        Browse, Event, Filters, PAGE, RandomSample, RandomSource, Read, Recognition, Scan, Tree,
        WaveRequest, Workers, Workspace, Write,
    },
    explore::{Explore, Folder},
    icons::{Icon, Rail},
    layout,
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
    Rename(i64, String),
    Trash(i64, String, PathBuf),
    Properties(i64, String, f64, f64),
    EditTags(Vec<i64>, TagEdit, bool),
    FlProjectInfo(Box<AssetRow>),
}

impl SampleModal {
    fn tags(row: &AssetRow, ids: Vec<i64>) -> Self {
        let edit = if ids.as_slice() == [row.id] {
            let mut seen = std::collections::BTreeSet::new();
            let original = row
                .tags
                .iter()
                .filter(|tag| seen.insert(&tag.id))
                .map(|tag| tag.label.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            TagEdit::Single {
                edited: original.clone(),
                original,
            }
        } else {
            TagEdit::Batch {
                added: String::new(),
                removed: String::new(),
            }
        };
        Self::EditTags(ids, edit, false)
    }
}

enum TagEdit {
    Single { original: String, edited: String },
    Batch { added: String, removed: String },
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
    next_skip: bool,
    open_after_edit: Option<OpenSource>,
    save_before_open: bool,
    closing: bool,
    project_source: Option<PathBuf>,
    similar_source: Option<AssetRow>,
    similar_ascending: bool,
    list_scroll_top: bool,
    list_scroll_row: Option<usize>,
    explore_scroll_row: Option<usize>,
    show_similarity_aspects: bool,
    recognition: crate::recognition::Panel,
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
    tag_aliases: Option<(String, String, String)>,
    synonyms_text: Option<String>,
    folder_tag: Option<(i64, PathBuf, String)>,
    batch: Option<BatchSettings>,
    applied: Option<Filters>,
    tree: Option<Tree>,
    expanded: HashSet<(i64, i64)>,
    pending_folders: HashSet<(i64, i64)>,
    selected: Option<AssetRow>,
    timeline: Timeline,
    preview_timeline: Option<Timeline>,
    chromatic_notes: Vec<egui::Key>,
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
    edit_tools_open: bool,
    show_filters: bool,
    filter_field: &'static str,
}

impl App {
    pub fn new(db: PathBuf, ctx: &egui::Context) -> Self {
        crate::appearance::install_fonts(ctx);
        crate::appearance::Appearance::default().apply(ctx);
        let audio = Audio::spawn(ctx);
        let similar = Similar::spawn(db.clone(), ctx);
        let explore = Explore::spawn(ctx);
        let editor = Editor::spawn(db.clone(), ctx);
        let workers = Workers::spawn(db.clone(), ctx, audio.pressure.clone());
        Self {
            db,
            workers,
            audio,
            similar,
            explore,
            projects: Projects::default(),
            editor,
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
            next_skip: false,
            open_after_edit: None,
            save_before_open: false,
            closing: false,
            project_source: None,
            similar_source: None,
            similar_ascending: false,
            list_scroll_top: false,
            list_scroll_row: None,
            explore_scroll_row: None,
            show_similarity_aspects: false,
            recognition: Default::default(),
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
            tag_aliases: None,
            synonyms_text: None,
            folder_tag: None,
            batch: None,
            applied: None,
            tree: None,
            expanded: HashSet::new(),
            pending_folders: HashSet::new(),
            selected: None,
            timeline: Timeline::default(),
            preview_timeline: None,
            chromatic_notes: Vec::new(),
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
            edit_tools_open: false,
            show_filters: false,
            filter_field: "duration",
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if self.recognition.poll(&mut self.prefs) {
            self.mark_dirty(ctx);
            self.schedule_query(ctx, Duration::ZERO);
        }
        while let Ok(event) = self.workers.events.try_recv() {
            match event {
                Event::Ready(Ok(ready)) => {
                    let (prefs, tree) = *ready;
                    self.prefs = prefs;
                    self.recognition.start(&self.prefs, &self.db, ctx);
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
                    let mut refresh = self.prefs.filters.retain_available_tag_tiles(&tree.tags);
                    if self.prefs.filters.library.is_some_and(|id| {
                        !tree
                            .libraries
                            .iter()
                            .any(|library| library.id == id && library.enabled)
                    }) {
                        self.prefs.filters.library = None;
                        self.prefs.filters.folder = None;
                        refresh = true;
                    }
                    self.tag_target.take_if(|tag| {
                        tag != "<no tag>" && !tree.tags.iter().any(|(id, _, _)| id == tag)
                    });
                    self.tree = Some(tree);
                    if refresh {
                        self.changed(ctx);
                    }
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
                                self.list_scroll_top |=
                                    self.applied.as_ref() != Some(&request.filters);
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
                        Err(error) => {
                            self.has_more = false;
                            self.mark_all = false;
                            self.problem = Some(error.to_string());
                        }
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
                Event::Random(token, result)
                    if self.workers.random_generation.load(Relaxed) == token =>
                {
                    match result {
                        Ok(Some(RandomSample::Catalog(asset))) if !self.explore.open => {
                            self.play_random(*asset, ctx);
                        }
                        Ok(Some(RandomSample::Explore(path))) if self.explore.open => {
                            self.problem = None;
                            self.next_skip = true;
                            self.select_explore(path, true);
                            self.next_skip = false;
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            self.notice = "No playable samples match the current filters".into()
                        }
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
                        self.stop_and_release_preview();
                        self.timeline.cursor = 0;
                        self.timeline.selection = Some((0, wave.frames));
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
                    self.stop_and_release_preview();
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
                    self.timeline.set_wave(wave);
                    if self.timeline.view.is_some() {
                        self.refresh_wave();
                    }
                    self.refresh_spectrum();
                }
                EditUpdate::View(wave, preview) => {
                    let timeline = if preview {
                        let Some(timeline) = &mut self.preview_timeline else {
                            continue;
                        };
                        timeline
                    } else {
                        &mut self.timeline
                    };
                    let end =
                        wave.first + (wave.bins.len() / wave.channels.max(1)) as u64 * wave.step;
                    let current = timeline.view.unwrap_or((0, wave.frames));
                    if wave.first == current.0 && end >= current.1 {
                        timeline.set_wave(wave);
                    } else if preview == self.preview_timeline.is_some() {
                        self.refresh_wave();
                    }
                }
                EditUpdate::Spectrum(image, preview)
                    if self.prefs.timeline.wave_mode.spectrum() =>
                {
                    let timeline = if preview {
                        let Some(timeline) = &mut self.preview_timeline else {
                            continue;
                        };
                        timeline
                    } else {
                        &mut self.timeline
                    };
                    timeline.spectrum = Some(ctx.load_texture(
                        "sample-spectrum",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                    if preview && timeline.view.is_some() {
                        self.refresh_wave();
                    }
                }
                EditUpdate::Spectrum(..) => {}
                EditUpdate::Played => self.start_fx_preview(),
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

                    self.notice = format!(
                        "Drag sample · {}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                EditUpdate::DraftsAvailable(count) => {
                    self.notice =
                        format!("{count} recoverable draft(s) · File → Recover working draft");
                }
                EditUpdate::Recovered(source, wave, selection, cursor, original_changed) => {
                    self.stop_and_release_preview();
                    self.explore.open = false;
                    self.selected = self.rows.iter().find(|row| row.source == source).cloned();
                    self.prefs.selection =
                        self.selected.as_ref().map(|row| (row.id, row.path.clone()));
                    self.project_source = self.selected.is_none().then_some(source);
                    self.edit_tools_open = true;
                    self.prefs.show_edit_rail = true;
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
                    if let State::Failed(error) = &state {
                        self.problem = Some(error.clone());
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
        self.cancel_random();
        if self.prefs.filters.favorite != Some(true) || self.prefs.filters.library.is_some() {
            self.prefs.favorites_view = false;
        }
        self.similar.invalidate();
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
            .send(Read::Browse(Box::new(Browse {
                filters: self.prefs.filters.clone(),
                after,
                generation,
                restore: self.restore.then(|| self.prefs.selection.clone()).flatten(),
            })))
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
        self.cancel_random();
        self.similar.clear();
        self.similar_source = None;
        self.list_scroll_top = true;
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
                            egui::Button::new("Quick save"),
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
        self.preview_timeline = None;
        self.chromatic_notes.clear();
        self.timeline = Timeline::new(frames);
        self.timeline.bpm = if self.explore.open || self.project_source.is_some() {
            None
        } else {
            self.selected.as_ref().and_then(|row| row.bpm)
        };
        self.refresh_wave();
        if (self.edit_tools_visible() || self.prefs.timeline.wave_mode.spectrum())
            && !self.editor.active()
            && !self.editor.busy
            && let Some(path) = self.active_path()
        {
            self.editor.load(path.to_path_buf());
        }
    }

    fn refresh_spectrum(&mut self) {
        self.preview_timeline
            .as_mut()
            .unwrap_or(&mut self.timeline)
            .spectrum = None;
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
            let timeline = self.playback_timeline();
            self.editor.view(timeline.view);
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
        self.cancel_random();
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

    fn release_preview(&mut self) {
        self.editor.release();
        if self.preview_timeline.take().is_some()
            && self.timeline.spectrum.is_none()
            && self.prefs.timeline.wave_mode.spectrum()
        {
            self.refresh_spectrum();
        }
    }

    fn start_fx_preview(&mut self) {
        if let (Some(wave), Some(request)) = (
            self.editor.preview_wave(),
            self.editor.preview_request(self.prefs.looping),
        ) {
            self.preview_timeline = Some(
                self.timeline
                    .for_preview(wave.clone(), self.editor.preview_aligns_with_source()),
            );
            self.chromatic_notes.clear();
            self.play_request(request);
            if self
                .preview_timeline
                .as_ref()
                .is_some_and(|timeline| timeline.view.is_some())
            {
                self.refresh_wave();
            }
            self.refresh_spectrum();
        }
    }

    fn stop_and_release_preview(&mut self) {
        self.release_preview();
        self.stop();
    }

    fn stop(&mut self) {
        self.cancel_random();
        self.stop_audition();
    }

    fn stop_audition(&mut self) {
        self.chromatic_notes.clear();
        self.audition_id += 1;
        self.audition = State::Idle;
        self.audition_looping = false;
        self.peak = 0.0;
        self.send_audio(Command::Stop);
    }

    fn playback_timeline(&self) -> &Timeline {
        self.preview_timeline.as_ref().unwrap_or(&self.timeline)
    }

    fn playback_timeline_mut(&mut self) -> &mut Timeline {
        self.preview_timeline.as_mut().unwrap_or(&mut self.timeline)
    }

    fn play(&mut self) {
        self.play_intent(self.next_skip, self.prefs.looping);
        self.next_skip = false;
    }

    fn play_intent(&mut self, skip: bool, looping: bool) {
        let Some(path) = self.editor.path().or(self.active_path()) else {
            return;
        };
        let timeline = self.playback_timeline();
        let mut request = timeline.request(path, looping);
        request.skip_silence = skip && self.prefs.skip_silence;
        self.chromatic_notes.clear();
        self.play_request(request);
    }

    fn play_request(&mut self, mut request: vasilka_engine::worker::Request) {
        self.cancel_random();
        self.playback_timeline_mut().resume_follow();
        if self.editor.path() == Some(request.file.as_path()) {
            self.editor.adjust_loop_audition(&mut request);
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
        self.playback_timeline_mut().clear_start();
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
                    workers: self.prefs.analysis_workers,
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

    fn library_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut scope = None;
        let mut command = None;
        let mut scan = None;
        let mut expand = Vec::new();
        let mut tag_folder = None;
        let mut changed = false;
        let mut folder_mode_changed = false;
        let roots = || {
            self.tree
                .as_ref()
                .into_iter()
                .flat_map(|tree| &tree.libraries)
                .filter(|lib| lib.enabled)
                .map(|lib| lib.root.clone())
                .collect::<Vec<_>>()
        };
        let title = if self.prefs.favorites_view {
            "Favorites"
        } else {
            "Libraries"
        };
        let add_folder = layout::header(ui, title, |ui| {
            ui.menu_button("More", |ui| {
                if ui.button("Re-analyze all").clicked() {
                    scan = Some((roots(), true));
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
                if ui
                    .checkbox(&mut self.prefs.single_folder, "Expand one folder at a time")
                    .changed()
                {
                    if self.prefs.single_folder {
                        if let (Some(tree), Some(library)) =
                            (&self.tree, self.prefs.filters.library)
                        {
                            retain_folder_branch(
                                tree,
                                &mut self.expanded,
                                library,
                                self.prefs
                                    .filters
                                    .folder
                                    .as_deref()
                                    .unwrap_or(Path::new("")),
                            );
                        } else {
                            self.expanded.clear();
                        }
                    }
                    folder_mode_changed = true;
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
            if Icon::CollapseFolders
                .button(ui, "Collapse all folders", false, !self.expanded.is_empty())
                .clicked()
            {
                self.expanded.clear();
            }
            if self.indexing
                && Icon::Close
                    .button(ui, "Cancel indexing", false, true)
                    .clicked()
            {
                self.workers.cancel.store(true, Relaxed);
            }
            Icon::AddFolder
                .button(ui, "Add library folder…", false, !self.indexing)
                .clicked()
        });
        if folder_mode_changed {
            self.mark_dirty(ctx);
        }
        if add_folder {
            self.add_library();
        }
        ui.separator();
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
            let favorites = ui.selectable_label(active, "Favorites");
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
            egui::ScrollArea::vertical()
                .id_salt("library-tree")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut nav = LibraryTree {
                        tree,
                        expanded: &mut self.expanded,
                        fetch: &mut expand,
                        scope: &mut scope,
                        filters: &self.prefs.filters,
                        order: self.prefs.folder_sort,
                        single_folder: self.prefs.single_folder,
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
                            if item.double_clicked() || self.prefs.favorite_reveal && item.clicked()
                            {
                                let lib = tree
                                    .libraries
                                    .iter()
                                    .filter(|lib| lib.enabled && folder.path.starts_with(&lib.root))
                                    .max_by_key(|lib| lib.root.components().count());
                                if let Some(lib) = lib {
                                    let relative = folder.path.strip_prefix(&lib.root).unwrap();
                                    nav.select(lib.id, relative, None);
                                }
                            }
                        }
                    }
                    let mut libraries: Vec<_> =
                        tree.libraries.iter().filter(|lib| lib.enabled).collect();
                    match self.prefs.folder_sort {
                        1 => libraries.sort_by_cached_key(|lib| lib.name.to_lowercase()),
                        2 => libraries
                            .sort_by_cached_key(|lib| std::cmp::Reverse(lib.name.to_lowercase())),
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
                        let key = (lib.id, 0);
                        let folders = tree
                            .folders
                            .get(&(lib.id, None))
                            .map(Vec::as_slice)
                            .unwrap_or_default();
                        let count = folders.iter().map(|folder| folder.asset_count).sum();
                        let has_children = folders.iter().any(|folder| {
                            folder.has_children || !folder.relative_path.as_os_str().is_empty()
                        });
                        let root = Path::new("");
                        let selected =
                            nav.filters.library == Some(lib.id) && nav.filters.folder.is_none();
                        let row = ui
                            .horizontal(|ui| {
                                nav.arrow(ui, key, root, has_children);
                                folder_button(ui, tree, &lib.root, &lib.name, count, selected)
                            })
                            .inner
                            .on_hover_text(&lib.display_path);
                        if row.double_clicked() {
                            nav.select(lib.id, root, has_children.then_some(key));
                        }
                        if nav.expanded.contains(&key) {
                            ui.indent(key, |ui| nav.show(ui, lib, folders, true));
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
        layout::header(ui, "Tags", |ui| {
            if Icon::Reset.button(ui, "Reset tags", false, true).clicked() {
                self.tag_search.clear();
                self.tag_target = None;
                filters.class = None;
                filters.clear_tags();
                filters.single_type = false;
            }
            let target = self.tag_target.as_deref().filter(|id| *id != "<no tag>");
            if Icon::Edit
                .button(
                    ui,
                    "Edit filename aliases for the selected tag",
                    false,
                    target.is_some(),
                )
                .clicked()
                && let Some(id) = target
                && let Some((_, name, _)) = tree.tags.iter().find(|(tag, _, _)| tag == id)
            {
                let terms = tree
                    .filename_aliases
                    .get(id)
                    .map_or_else(String::new, |terms| terms.join(", "));
                self.tag_aliases = Some((id.into(), name.clone(), terms));
            }
            let has_selection = self.selected.is_some() || !self.marked.is_empty();
            for (icon, label, include) in [
                (Icon::Minus, "Remove tag from samples", false),
                (Icon::Check, "Assign tag to samples", true),
            ] {
                if icon
                    .button(ui, label, false, has_selection && target.is_some())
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
            if Icon::Plus.button(ui, "New tag…", false, true).clicked() {
                self.new_tag = Some((String::new(), false));
            }
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            for (label, class) in [("One-shot", "one-shot"), ("Loop", "loop")] {
                let active = filters.class.as_deref() == Some(class);
                if ui.selectable_label(active, label).clicked() {
                    filters.class = (!active).then(|| class.into());
                }
            }
            if ui
                .checkbox(&mut filters.single_type, "Single type")
                .changed()
            {
                filters.limit_to_single_tag(self.tag_target.as_deref());
            }
        });
        ui.separator();
        egui::TopBottomPanel::bottom("tag-search")
            .exact_height(ui.spacing().interact_size.y + 12.0)
            .show_separator_line(true)
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                ui.add_space(5.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.tag_search)
                        .hint_text("Find a tag")
                        .desired_width(ui.available_width()),
                );
            });
        let query = self.tag_search.trim().to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("tag-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (group, heading) in [(0, "Character / timbre"), (1, "Sample type")] {
                    ui.add_space(4.0);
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
                            if !name.to_lowercase().contains(&query) && !id.contains(&query) {
                                continue;
                            }
                            let excluded = filters.tag_excluded(id);
                            let included = filters.tag_included(id);
                            let text = if excluded {
                                format!("−{name}")
                            } else {
                                name.into()
                            };
                            let border = ui.visuals().weak_text_color().gamma_multiply(0.35);
                            let tile = ui.add(
                                egui::Button::selectable(included || excluded, text)
                                    .frame_when_inactive(true)
                                    .stroke(egui::Stroke::new(1.0_f32, border)),
                            );
                            if tile.clicked() || tile.secondary_clicked() {
                                self.tag_target = Some(id.into());
                                filters.toggle_tag_tile(group, id, tile.secondary_clicked());
                            }
                        }
                    });
                }
            });
        if let Some((label, instrument)) = &mut self.new_tag {
            let mut close = false;
            let response = egui::Modal::new(egui::Id::new("define-tag")).show(ui.ctx(), |ui| {
                ui.heading("New tag");
                ui.label("The tag name automatically matches words in sample filenames.");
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
        if let Some((id, label, terms)) = &mut self.tag_aliases {
            let mut close = false;
            let response = egui::Modal::new(egui::Id::new("filename-aliases")).show(ui.ctx(), |ui| {
                ui.heading(format!("{label} · Filename aliases"));
                ui.label("Separate words or phrases with commas. Matches ignore case and accept trailing numbers.");
                ui.add(egui::TextEdit::multiline(terms).hint_text("Example: BD, bass drum").desired_rows(3));
                ui.horizontal(|ui| {
                    close = ui.button("Cancel").clicked();
                    if ui.button("Save aliases").clicked() {
                        let _ = self.workers.write.send(Write::FilenameAliases(id.clone(), terms.clone()));
                        close = true;
                    }
                });
            });
            if close || response.should_close() {
                self.tag_aliases = None;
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
        self.cancel_random();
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

    fn explore_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        layout::header(ui, "Explore", |ui| {
            ui.menu_button("Recent", |ui| {
                let mut selected = None;
                for root in &self.prefs.explore_recents {
                    let name = root
                        .file_name()
                        .unwrap_or(root.as_os_str())
                        .to_string_lossy();
                    if ui
                        .add(egui::Button::new(name).truncate())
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
            if Icon::AddFolder
                .button(ui, "Open folder…", false, true)
                .clicked()
                && let Some(root) = rfd::FileDialog::new().pick_folder()
            {
                self.open_explore(root, ctx);
            }
        });
        ui.separator();
        if let Some(root) = self.explore.root.clone() {
            let path = root.display().to_string();
            layout::label(ui, RichText::new(&path).weak()).on_hover_text(path);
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
                    explore_tree(ui, Path::new(""), &listing.folders, active, &mut selected);
                });
        }
        if let Some(folder) = selected {
            self.cancel_random();
            self.explore.folder = folder;
            self.explore.filter();
        }
    }

    fn explore_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        layout::row(ui, 34.0, |ui| {
            let tools =
                (28.0 + ui.spacing().item_spacing.x) * if self.explore.pending { 2.0 } else { 1.0 };
            if ui
                .add_sized(
                    [(ui.available_width() - tools).max(0.0), 30.0],
                    egui::TextEdit::singleline(&mut self.explore.query)
                        .hint_text("Search filenames and paths"),
                )
                .changed()
            {
                self.cancel_random();
                self.explore.filter();
            }
            if Icon::Clear
                .button(ui, "Clear filters", false, true)
                .clicked()
            {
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
        let grid_width = (ui.available_width() - 14.0).max(0.0);
        let detail_width = (grid_width * 0.145).min(92.0);
        let name_width = grid_width - 4.0 * detail_width;
        let row_height = ui.spacing().interact_size.y.max(28.0);
        let header = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            cell(ui, "Sample", name_width, true);
            for header in ["Time", "Rate", "Channels", "Bits"] {
                cell(ui, header, detail_width, true);
            }
        });
        layout::rule(ui, header.response.rect);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut clicked = None;
        let mut drag = None;
        let mut edit = None;
        let mut similar = None;
        let mut project = None;
        sample_scroll(
            ui,
            "explore-files",
            row_height,
            false,
            self.explore_scroll_row.take(),
        )
        .show_rows(ui, row_height, self.explore.visible.len(), |ui, visible| {
            for index in visible {
                let Some(entry) = self.explore.get(index) else {
                    continue;
                };
                ui.push_id(&entry.path, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let selected = self.explore.selected.as_ref() == Some(&entry.path);
                        layout::table_row(ui, grid_width, row_height, index, selected);
                        let response =
                            scrolling_sample_cell(ui, [name_width, row_height], &entry.name, None)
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
                        cell(ui, duration, detail_width, false);
                        cell(
                            ui,
                            format!("{:.1} k", f64::from(entry.rate) / 1000.0),
                            detail_width,
                            false,
                        );
                        cell(ui, entry.channels.to_string(), detail_width, false);
                        cell(
                            ui,
                            entry
                                .bits
                                .map_or_else(|| "—".into(), |bits| bits.to_string()),
                            detail_width,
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
            self.select_explore(path, false);
            if self.open_after_edit.is_none() {
                self.open_edit_tools(ctx, Tab::Tools);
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
        let (icon, label) = if expanded {
            (Icon::Collapse, "Collapse view")
        } else {
            (Icon::Expand, "Expand view")
        };
        const ASPECTS_LABEL: &str = "Similarity aspects";
        const SETTINGS_LABEL: &str = "Preferences";
        let browsing = !self.explore.open && !self.show_comparison();
        let libraries = browsing && !self.prefs.show_projects && self.prefs.show_libraries;
        let items = [
            (Icon::Libraries, "Libraries", libraries),
            (
                Icon::Projects,
                "Projects",
                browsing && self.prefs.show_projects,
            ),
            (Icon::Tags, "Tags", browsing && self.prefs.show_tags),
        ];
        let labels = items
            .iter()
            .map(|item| item.1)
            .chain([label, ASPECTS_LABEL, SETTINGS_LABEL]);
        egui::SidePanel::left("navigation")
            .exact_width(Rail::Navigation.width(ctx, expanded, labels))
            .resizable(false)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(ctx.style().visuals.panel_fill))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(3.0);
                if icon.navigation(ui, label, expanded, false).clicked() {
                    self.prefs.navigation_expanded = !expanded;
                    self.mark_dirty(ctx);
                }
                ui.add_space(9.0);

                for (icon, label, active) in items {
                    if !ui
                        .add_enabled_ui(!self.explore.open || !self.editor.dirty(), |ui| {
                            let response = icon.navigation(ui, label, expanded, active);
                            if matches!(icon, Icon::Tags) && libraries && !active {
                                response.on_hover_text("Shift+click to show Tags below Libraries")
                            } else {
                                response
                            }
                        })
                        .inner
                        .clicked()
                    {
                        continue;
                    }
                    self.show_similarity_aspects = false;
                    if self.explore.open {
                        self.explore.open = false;
                        self.editor.reset();
                        self.stop();
                        self.reset_timeline();
                    }
                    match icon {
                        Icon::Libraries => {
                            self.prefs.show_libraries = !active;
                            self.prefs.show_projects = false;
                            if !active {
                                self.prefs.show_tags = false;
                            }
                        }
                        Icon::Projects => {
                            self.prefs.show_projects = !active;
                            self.prefs.show_tags = false;
                        }
                        Icon::Tags => {
                            self.prefs.show_libraries =
                                libraries && (active || ui.input(|i| i.modifiers.shift));
                            self.prefs.show_tags = !active;
                            self.prefs.show_projects = false;
                        }
                        _ => unreachable!(),
                    }
                    self.mark_dirty(ctx);
                }
                if Icon::Aspects
                    .navigation(ui, ASPECTS_LABEL, expanded, self.show_comparison())
                    .clicked()
                {
                    self.show_similarity_aspects = !self.show_similarity_aspects;
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.add_space(4.0);
                    if Icon::Settings
                        .navigation(ui, SETTINGS_LABEL, expanded, self.audio_options)
                        .clicked()
                    {
                        self.audio_options = !self.audio_options;
                        if self.audio_options {
                            self.send_audio(Command::Devices);
                        }
                    }
                });
            });
    }

    fn top(&mut self, ctx: &egui::Context, rect: egui::Rect, browser_edge: Option<f32>) {
        let split = browser_edge.unwrap_or(rect.left() + 140.0);
        let mut ui = egui::Ui::new(
            ctx.clone(),
            egui::Id::new("application-toolbar"),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(rect),
        );
        let padding = f32::from(layout::GUTTER);
        let menu_rect = egui::Rect::from_min_max(
            rect.min + egui::vec2(padding, 0.0),
            egui::pos2(split - padding, rect.bottom()),
        );
        let mut menu = ui.new_child(egui::UiBuilder::new().id_salt("menus").max_rect(menu_rect));
        layout::row(&mut menu, rect.height(), |ui| {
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
                if ui
                    .button("Export user tags…")
                    .on_hover_text("Save user tag names, groups and filename aliases")
                    .clicked()
                {
                    ui.close();
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Vasilka tags", &["json"])
                        .set_file_name("vasilka-tags.json")
                        .save_file()
                    {
                        let _ = self.workers.write.send(Write::ExportTags(path));
                    }
                }
                if ui
                    .button("Import user tags…")
                    .on_hover_text("Add new tag definitions and keep existing ones")
                    .clicked()
                {
                    ui.close();
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Vasilka tags", &["json"])
                        .pick_file()
                    {
                        let _ = self.workers.write.send(Write::ImportTags(path));
                    }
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
                    self.prefs.show_tags = false;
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
                    .checkbox(&mut self.prefs.show_edit_rail, "Show Sample Edit")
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
                    self.playback_timeline_mut().resume_follow();
                    self.mark_dirty(ctx);
                }
            });
        });

        if let Some(edge) = browser_edge {
            let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
            ui.painter()
                .vline(edge - stroke.width * 0.5, rect.y_range(), stroke);
        }
        let transport_rect = egui::Rect::from_min_max(
            egui::pos2(split + padding, rect.top()),
            rect.max - egui::vec2(padding, 0.0),
        );
        let mut transport = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("transport")
                .max_rect(transport_rect),
        );
        layout::row(&mut transport, rect.height(), |ui| {
            if self.prefs.show_sample_view {
                ui.add_enabled_ui(self.ready, |ui| self.transport(ui, ctx));
            }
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
                if ui
                    .checkbox(&mut self.prefs.chromatic, "Chromatic keyboard")
                    .changed()
                {
                    if !self.chromatic_notes.is_empty() {
                        self.stop_audition();
                    }
                    self.mark_dirty(ctx);
                    ui.close();
                }
                if self.prefs.chromatic {
                    ui.weak("Z–M · lower octave    Q–U · upper octave");
                    ui.weak("Hold a key to play. Z plays the original pitch.");
                }
                ui.separator();
                ui.label(&self.device);
            });
            if self.prefs.show_sample_view
                && self.prefs.toolbar.properties
                && let Some(path) = self.active_path()
                && let Some(name) = path.file_name()
            {
                ui.add_space(12.0);
                let (icon, _) =
                    ui.allocate_exact_size(egui::vec2(16.0, 20.0), egui::Sense::hover());
                Icon::Wave.draw(ui, icon.center(), 16.0, ui.visuals().text_color());
                ui.add(egui::Label::new(RichText::new(name.to_string_lossy()).strong()).truncate())
                    .on_hover_text(path.display().to_string());
            }
        });
    }

    fn status(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status")
            .exact_height(32.0)
            .show_separator_line(true)
            .frame(layout::panel(ctx.style().visuals.window_fill))
            .show(ctx, |ui| {
                layout::row(ui, 32.0, |ui| {
                    if self.pending_query || self.indexing || !self.ready && self.problem.is_none()
                    {
                        ui.spinner();
                    }
                    ui.weak(format!(
                        "{}{} samples",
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
                    let name = self.db.file_name().unwrap_or_default().to_string_lossy();
                    let name_width = 170.0;
                    let message_width =
                        (ui.available_width() - name_width - ui.spacing().item_spacing.x).max(0.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(message_width, 32.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(message_width);
                            if let Some(problem) = &self.problem {
                                if Icon::Close
                                    .button(ui, "Dismiss error", false, true)
                                    .clicked()
                                {
                                    self.problem = None;
                                } else {
                                    layout::label(
                                        ui,
                                        RichText::new(problem).color(ui.visuals().error_fg_color),
                                    )
                                    .on_hover_text(problem);
                                }
                            } else {
                                layout::label(ui, RichText::new(&self.notice).weak())
                                    .on_hover_text(&self.notice);
                            }
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        layout::label(ui, RichText::new(name.as_ref()).weak())
                            .on_hover_text(self.db.display().to_string());
                    });
                });
            });
    }

    fn search_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        layout::row(ui, 34.0, |ui| {
            let tools = 4.0 * (28.0 + ui.spacing().item_spacing.x);
            let response = ui.add_sized(
                [(ui.available_width() - tools).max(0.0), 30.0],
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
            if Icon::Similar
                .button(
                    ui,
                    "Find similar samples",
                    self.similar.source.is_some(),
                    !self.indexing && self.selected.is_some(),
                )
                .clicked()
                && let Some(asset) = self.selected.clone()
            {
                self.begin_similar(asset, self.timeline.selection);
            }
            let random = Icon::Random.button(ui, "Random sample", false, true);
            if random.clicked() {
                self.random();
            }
            random.context_menu(|ui| {
                for row in self.random_history.clone().into_iter().rev() {
                    if ui
                        .add(egui::Button::new(&row.filename).truncate())
                        .on_hover_text(&row.path)
                        .clicked()
                    {
                        self.play_random(row, ctx);
                        ui.close();
                    }
                }
            });
            if Icon::Filters
                .button(ui, "Filters", self.show_filters, true)
                .clicked()
            {
                self.show_filters = !self.show_filters;
            }
            if Icon::Clear
                .button(ui, "Clear filters", false, true)
                .clicked()
            {
                self.clear_filters(ctx);
            }
        });
        self.active_filters(ui, ctx);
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

    fn active_filters(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let f = &mut self.prefs.filters;
        let tree = self.tree.as_ref();
        let search = f.search(0);
        if f.library.is_none()
            && f.folder.is_none()
            && f.class.is_none()
            && f.favorite.is_none()
            && !f.hidden
            && !f.missing
            && f.ranges.is_empty()
            && search.tag_groups.is_empty()
            && search.reject_tags.is_empty()
        {
            return;
        }
        let before = f.clone();
        egui::ScrollArea::vertical()
            .id_salt("active-filters")
            .max_height(72.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 3.0);
                    let chip = |ui: &mut egui::Ui, text: &str| {
                        ui.add(egui::Button::new(format!("×  {text}")).truncate())
                            .on_hover_text(format!("Remove filter · {text}"))
                            .clicked()
                    };
                    if let Some(id) = f.library {
                        let name = tree
                            .and_then(|tree| tree.libraries.iter().find(|l| l.id == id))
                            .map_or("Library", |l| l.name.as_str());
                        if chip(ui, name) {
                            f.library = None;
                            f.folder = None;
                        }
                    }
                    if let Some(folder) = &f.folder
                        && chip(ui, &folder.display().to_string())
                    {
                        f.folder = None;
                    }
                    for (id, exclude) in search
                        .tag_groups
                        .iter()
                        .flatten()
                        .map(|s| (s, false))
                        .chain(search.reject_tags.iter().map(|s| (s, true)))
                    {
                        let label = tree
                            .and_then(|tree| tree.tags.iter().find(|(key, _, _)| key == id))
                            .map_or(id.as_str(), |(_, label, _)| label);
                        if chip(
                            ui,
                            &format!("{}{label}", if exclude { "Exclude · " } else { "" }),
                        ) {
                            f.remove_tag_filter(id);
                        }
                    }
                    if let Some(class) = &f.class
                        && chip(ui, class)
                    {
                        f.class = None;
                    }
                    if let Some(fav) = f.favorite
                        && chip(
                            ui,
                            if fav {
                                "Favorites"
                            } else {
                                "Exclude favorites"
                            },
                        )
                    {
                        f.favorite = None;
                        f.missing = false;
                    }
                    if f.hidden && chip(ui, "Include hidden") {
                        f.hidden = false;
                    }
                    if f.missing && chip(ui, "Include missing") {
                        f.missing = false;
                    }
                    f.ranges.retain(|name, (low, high)| {
                        !chip(ui, &format!("{name}  {} – {}", value(*low), value(*high)))
                    });
                });
            });
        if before != *f {
            self.changed(ctx);
        }
    }

    fn filters(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let previous = self.prefs.filters.clone();
        let filters = &mut self.prefs.filters;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut filters.class, None, "Any class");
            ui.selectable_value(&mut filters.class, Some("one-shot".into()), "One-shot");
            ui.selectable_value(&mut filters.class, Some("loop".into()), "Loop");
            ui.separator();
            ui.selectable_value(&mut filters.favorite, None, "All samples");
            ui.selectable_value(&mut filters.favorite, Some(true), "Only favorites");
            ui.selectable_value(&mut filters.favorite, Some(false), "Exclude favorites");
            ui.checkbox(&mut filters.hidden, "Include hidden");
        });
        ui.horizontal(|ui| {
            let width = ((ui.available_width() - ui.spacing().item_spacing.x) * 0.5).max(0.0);
            let include = ui
                .add(
                    egui::TextEdit::singleline(&mut filters.tags)
                        .hint_text("Include tags")
                        .desired_width(width),
                )
                .on_hover_text("Separate alternatives with commas and groups with semicolons");
            let exclude = ui.add(
                egui::TextEdit::singleline(&mut filters.rejected)
                    .hint_text("Exclude tags")
                    .desired_width(width),
            );
            if filters.single_type && (include.changed() || exclude.changed()) {
                let edited = if exclude.changed() {
                    &filters.rejected
                } else {
                    &filters.tags
                };
                let preferred = edited
                    .split([',', ';'])
                    .rev()
                    .map(str::trim)
                    .find(|tag| !tag.is_empty())
                    .map(str::to_owned);
                filters.limit_to_single_tag(preferred.as_deref());
            }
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
        if toolbar.playback {
            let looping = self.prefs.looping || self.audition_looping;
            let (icon, label) = if looping {
                (Icon::Infinity, "Play loop")
            } else {
                (Icon::Play, "Play")
            };
            let play = icon
                .button(ui, label, looping, has_sample)
                .on_hover_text("Play · right-click to toggle Loop");
            let mut loop_changed = false;
            let mut restart = false;
            if play.secondary_clicked() {
                self.prefs.looping = !self.prefs.looping;
                loop_changed = true;
                restart = self.prefs.looping && self.playback_timeline().selection.is_some();
            }
            if Icon::Stop.button(ui, "Stop", false, true).clicked() {
                self.stop();
            }
            if Icon::Loop
                .button(ui, "Loop", self.prefs.looping, true)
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
                        self.playback_timeline_mut().cursor = frame;
                    }
                    restart = true;
                }
            }
            if restart || play.clicked() {
                self.play();
            }
            if Icon::Start
                .button(
                    ui,
                    "Clear playback start",
                    false,
                    self.playback_timeline().cursor != 0
                        || self.playback_timeline().selection.is_some(),
                )
                .on_hover_text("Clear playback start and play from the beginning next time")
                .clicked()
            {
                self.playback_timeline_mut().clear_start();
            }
        }
        if !has_sample {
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
    }

    fn sample_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let rate = if self.explore.open {
            self.explore.current().map(|entry| entry.rate)
        } else if self.project_source.is_some() {
            None
        } else {
            self.selected
                .as_ref()
                .and_then(|entry| entry.rate)
                .and_then(|rate| u32::try_from(rate).ok())
        };
        ui.add_space(6.0);
        if self.active_path().is_none() {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(
                    ui.available_width(),
                    (ui.available_height() - 10.0).max(0.0),
                ),
                egui::Sense::hover(),
            );
            ui.painter()
                .rect_filled(rect, 5.0, ui.visuals().extreme_bg_color);
            let center = rect.center();
            let color = ui.visuals().weak_text_color();
            Icon::Wave.draw(ui, center - egui::vec2(0.0, 15.0), 26.0, color);
            ui.painter().text(
                center + egui::vec2(0.0, 15.0),
                egui::Align2::CENTER_CENTER,
                "Select a sample to see its waveform",
                egui::TextStyle::Body.resolve(ui.style()),
                color,
            );
            return;
        };
        let toolbar = self.prefs.toolbar;
        let position = if let State::Playing(frame) | State::Paused(frame) = &self.audition {
            Some(*frame)
        } else {
            None
        };
        self.timeline.batch_threshold = self
            .batch
            .as_ref()
            .filter(|batch| batch.trim)
            .map(|batch| batch.threshold);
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
        let edit_markers = self.edit_tools_visible() && self.editor.can_edit_markers();
        let timeline = self.preview_timeline.as_mut().unwrap_or(&mut self.timeline);
        timeline.edit_markers = edit_markers;
        timeline.catalog_sample =
            !self.explore.open && self.project_source.is_none() && self.selected.is_some();
        timeline.has_fl_project = timeline.catalog_sample
            && self
                .selected
                .as_ref()
                .is_some_and(|row| row.fl_studio.is_some());
        let action = timeline.show(
            ui,
            rate,
            position,
            &mut self.prefs.timeline,
            &mut self.editor,
            toolbar,
        );
        if settings.wave_mode != self.prefs.timeline.wave_mode {
            self.refresh_spectrum();
        }
        if settings != self.prefs.timeline {
            self.mark_dirty(ctx);
        }
        if matches!(action, timeline::Action::Seek) {
            self.play();
        }
        match action {
            timeline::Action::EditTags => {
                if let Some(row) = &self.selected {
                    self.sample_modal = Some(SampleModal::tags(row, vec![row.id]));
                }
            }
            timeline::Action::FlProjectInfo => {
                if let Some(row) = &self.selected {
                    self.sample_modal = Some(SampleModal::FlProjectInfo(Box::new(row.clone())));
                }
            }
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

    fn show_comparison(&self) -> bool {
        self.show_similarity_aspects
    }

    fn edit_rail_visible(&self) -> bool {
        self.prefs.show_sample_view && self.prefs.show_edit_rail
    }

    fn edit_tools_visible(&self) -> bool {
        self.edit_rail_visible() && self.edit_tools_open
    }

    fn edit_rail(&mut self, ctx: &egui::Context) {
        let expanded = self.prefs.edit_rail_expanded;
        let labels = Tab::ALL
            .into_iter()
            .map(|tab| tab.control().1)
            .chain(["Reset all edits"]);
        egui::SidePanel::right("edit-rail")
            .exact_width(Rail::Edit.width(ctx, expanded, labels))
            .resizable(false)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(ctx.style().visuals.panel_fill))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(3.0);
                let enabled = self.ready && self.active_path().is_some();
                let (icon, label) = if expanded {
                    (Icon::CollapseTools, "Hide tool names")
                } else {
                    (Icon::ExpandTools, "Show tool names")
                };
                if icon.edit_tool(ui, label, expanded, false).clicked() {
                    self.prefs.edit_rail_expanded = !expanded;
                    self.mark_dirty(ctx);
                }
                ui.add_space(9.0);
                ui.add_enabled_ui(enabled, |ui| {
                    for tab in Tab::ALL {
                        let (icon, label) = tab.control();
                        let selected = self.edit_tools_open && self.editor.tab() == tab;
                        if icon.edit_tool(ui, label, expanded, selected).clicked() {
                            if selected {
                                self.edit_tools_open = false;
                            } else {
                                self.open_edit_tools(ctx, tab);
                            }
                        }
                    }
                    if ui
                        .add_enabled_ui(self.editor.active() && !self.editor.busy, |ui| {
                            Icon::Reset.edit_tool(ui, "Reset all edits", expanded, false)
                        })
                        .inner
                        .clicked()
                    {
                        self.stop();
                        self.editor.reset();
                        self.reset_timeline();
                    }
                });
            });
    }

    fn edit_tools(&mut self, ctx: &egui::Context, width: f32) {
        egui::SidePanel::right("sample-inspector")
            .exact_width(width)
            .resizable(false)
            .show_separator_line(true)
            .frame(layout::panel(ctx.style().visuals.window_fill))
            .show(ctx, |ui| {
                layout::bounded(ui, |ui| {
                    let tab = self.editor.tab();
                    layout::header(ui, tab.control().1, |_| {});
                    ui.separator();
                    ui.add_space(6.0);
                    if self.editor.active() {
                        let toolbar = self.prefs.toolbar;
                        let actions = egui::ScrollArea::vertical()
                            .id_salt(("sample-inspector-scroll", tab as u8))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.editor.show(
                                    ui,
                                    self.timeline.selection,
                                    self.timeline.cursor,
                                    matches!(
                                        self.audition,
                                        State::Loading | State::Playing(_) | State::Paused(_)
                                    ),
                                    toolbar,
                                )
                            })
                            .inner;
                        self.apply_editor_actions(actions);
                        let settings = self.editor.settings();
                        if self.prefs.editor != settings {
                            self.prefs.editor = settings;
                            self.mark_dirty(ctx);
                        }
                    } else if self.editor.busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.weak("Opening sample…");
                        });
                    } else if self.active_path().is_none() {
                        ui.weak("Select a sample to edit.");
                    } else {
                        ui.weak("Select an area on the waveform and choose a tool to try again.");
                    }
                })
            });
    }

    fn open_edit_tools(&mut self, ctx: &egui::Context, tab: Tab) {
        self.edit_tools_open = true;
        if !self.prefs.show_edit_rail {
            self.prefs.show_edit_rail = true;
            self.mark_dirty(ctx);
        }
        if self.editor.select_tab(tab) {
            self.stop_and_release_preview();
            self.refresh_spectrum();
        }
        if !self.editor.active()
            && !self.editor.busy
            && let Some(path) = self.active_path().map(Path::to_path_buf)
        {
            self.editor.load_for_edit(path, self.timeline.selection);
        }
    }

    fn apply_editor_actions(&mut self, actions: crate::editor::Actions) {
        if let Some((start, end)) = actions.selection {
            self.timeline.selection = Some((start, end));
            self.timeline.cursor = start;
        }
        if actions.stop_playback {
            self.stop();
        }
        if actions.stop {
            self.stop_and_release_preview();
            self.refresh_spectrum();
        }
        if actions.play_preview {
            self.start_fx_preview();
        }
        if let Some(path) = actions.drag
            && let Err(error) = crate::native_drag::files(&[path])
        {
            self.problem = Some(error.to_string());
        }
    }

    fn similarity_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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
                    let width = (ui.available_width() * 0.43).clamp(72.0, 104.0);
                    ui.add_sized([width, 18.0], egui::Label::new(label).truncate())
                        .on_hover_text(label);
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
            ui.separator();
        }
        ui.strong("Ranking weights");
        let changed = similar_weights(
            ui,
            &mut self.prefs.similar_weights,
            &mut self.prefs.similar_remembered,
        );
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
        let viewport_width = ui.available_width();
        self.list_table(ui, ctx, count, similar, viewport_width);
    }

    fn list_table(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        count: usize,
        similar: bool,
        viewport_width: f32,
    ) {
        use vasilka_catalog::Sort;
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
        let grid_width = (viewport_width - 14.0).max(0.0);
        let compact = grid_width < 450.0;
        let favorite_width = if compact { 25.0 } else { 28.0 };
        let mark_width = if compact { 25.0 } else { 34.0 };
        let graphs = (grid_width * 0.21).clamp(58.0, 174.0);
        let column_space = (grid_width - favorite_width - mark_width - graphs).max(0.0);
        let widths = fit_columns(&columns, &self.prefs.column_widths, column_space);
        let mut reorder = None;
        let header = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let favorite = match self.prefs.filters.favorite {
                Some(true) => "★",
                Some(false) => "−★",
                None => "☆",
            };
            if ui
                .add_sized(
                    [favorite_width, 26.0],
                    egui::Button::new(favorite).frame(false),
                )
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
            let select = if self.marked.is_empty() {
                Icon::Check.interact(
                    ui,
                    "Mark all samples",
                    false,
                    egui::vec2(mark_width, 26.0),
                    egui::Sense::click(),
                )
            } else {
                ui.add_sized(
                    [mark_width, 26.0],
                    egui::Button::new(self.marked.len().to_string()).frame(false),
                )
            }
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
                    let grip_width = (width * 0.22).min(10.0);
                    let head = layout::table_cell(
                        ui,
                        [*width - grip_width, 26.0],
                        &label,
                        true,
                        egui::Sense::click_and_drag(),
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
                        if self.prefs.column_widths.contains_key(name)
                            && ui.button("Reset column widths").clicked()
                        {
                            self.prefs.column_widths.clear();
                            style_changed = true;
                            ui.close();
                        }
                        for key in [
                            "Class",
                            "Time",
                            "BPM",
                            "Rate",
                            "Tags",
                            "Location",
                            "Channels",
                            "Bits",
                            "Pitch",
                            "Peak",
                            "RMS",
                            "FL Project",
                            "FL Track",
                            "Created Year",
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
                    let (grip_rect, grip) = ui.allocate_exact_size(
                        egui::vec2(grip_width, 26.0),
                        egui::Sense::click_and_drag(),
                    );
                    let grip = grip.on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
                    let active = grip.hovered() || grip.dragged();
                    ui.painter().vline(
                        grip_rect.right() - 0.5,
                        grip_rect.shrink2(egui::vec2(0.0, 4.0)).y_range(),
                        if active {
                            ui.visuals().widgets.hovered.fg_stroke
                        } else {
                            ui.visuals().widgets.noninteractive.bg_stroke
                        },
                    );
                    if let Some(resized) = column_drag_width(ui, &grip, *width) {
                        if columns.len() > 1 {
                            let min = (column_space / columns.len() as f32 * 0.5).min(24.0);
                            let resized = resized.clamp(
                                min,
                                (column_space - min * (columns.len() - 1) as f32).max(min),
                            );
                            let free = (column_space - *width).max(0.01);
                            for ((column, _), current) in columns.iter().zip(&widths) {
                                let target = if column == name {
                                    resized
                                } else {
                                    current * (column_space - resized) / free
                                };
                                self.prefs.column_widths.insert(column.clone(), target);
                            }
                        }
                        style_changed = true;
                    }
                });
            }
            cell(ui, "Aspects", graphs * 0.47, true);
            let similarity = if !similar {
                "Similarity"
            } else if self.similar_ascending {
                "Similarity ↑"
            } else {
                "Similarity ↓"
            };
            let header = layout::table_cell(
                ui,
                [graphs * 0.53, 26.0],
                similarity,
                true,
                if similar {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            if similar && header.on_hover_text("Sort by overall similarity").clicked() {
                self.similar_ascending = !self.similar_ascending;
                self.mark_anchor = None;
            }
        });
        layout::rule(ui, header.response.rect);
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
        let height = self
            .prefs
            .row_height
            .clamp(ui.spacing().interact_size.y, 44.0);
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
        ui.spacing_mut().item_spacing.y = 0.0;
        let scroll = sample_scroll(
            ui,
            "sample-list",
            height,
            std::mem::take(&mut self.list_scroll_top),
            self.list_scroll_row.take().filter(|&row| row < count),
        );
        let paging = !similar && self.has_more;
        scroll.show_rows(ui, height, count + usize::from(paging), |ui, visible| {
            more |= paging && visible.end.saturating_add(12) >= count;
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
                    } else if paging && self.pending_query {
                        ui.add_sized([height, height], egui::Spinner::new());
                    }
                    continue;
                };
                ui.push_id(row.id, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let active = selected == Some(row.id);
                        layout::table_row(ui, grid_width, height, index, active);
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
                                [favorite_width, height],
                                egui::Button::new(if row.favorite { "★" } else { "☆" })
                                    .frame(false),
                            )
                            .clicked()
                        {
                            write = Some(Write::BatchFlags(ids(), Some(!row.favorite), None));
                        }
                        let checked = self.marked.contains_key(&row.id);
                        let marker = if checked {
                            Icon::Check.interact(
                                ui,
                                "Remove mark",
                                true,
                                egui::vec2(mark_width, height),
                                egui::Sense::click_and_drag(),
                            )
                        } else {
                            ui.add_sized(
                                [mark_width, height],
                                egui::Button::new("·")
                                    .frame(false)
                                    .sense(egui::Sense::click_and_drag()),
                            )
                        };
                        if marker.clicked() || marker.drag_started() {
                            let range = ui.input(|input| input.modifiers.shift);
                            mark = Some((index, if range { true } else { !checked }, range));
                        }
                        if ui.input(|input| input.modifiers.shift && input.pointer.primary_down())
                            && marker.contains_pointer()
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
                                "Class" => row.sample_class.clone().unwrap_or_else(|| "—".into()),
                                "Time" => row.duration.map_or_else(|| "—".into(), timeline::clock),
                                "BPM" => row.bpm.map_or_else(|| "—".into(), |v| format!("{v:.0}")),
                                "FL Project" => {
                                    row.fl_studio.as_ref().map_or_else(String::new, |fl| {
                                        fl.projects
                                            .iter()
                                            .map(|project| project.name.as_str())
                                            .collect::<Vec<_>>()
                                            .join(" · ")
                                    })
                                }
                                "FL Track" => {
                                    row.fl_studio.as_ref().map_or_else(String::new, |fl| {
                                        fl.projects
                                            .iter()
                                            .flat_map(|project| {
                                                project.tracks.iter().map(String::as_str)
                                            })
                                            .collect::<std::collections::BTreeSet<_>>()
                                            .into_iter()
                                            .collect::<Vec<_>>()
                                            .join(" · ")
                                    })
                                }
                                "Created Year" => row
                                    .fl_studio
                                    .as_ref()
                                    .and_then(|fl| fl.creation)
                                    .map_or_else(String::new, |creation| creation.year.to_string()),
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
                                "Location" => row
                                    .source
                                    .parent()
                                    .map_or_else(String::new, |path| path.display().to_string()),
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
                            let tooltip = match (name.as_str(), row.bpm_source.as_deref()) {
                                ("Sample", _) => sample_tooltip(row),
                                ("Created Year", _) => row
                                    .fl_studio
                                    .as_ref()
                                    .and_then(|fl| fl.creation)
                                    .map_or_else(String::new, creation_year_tooltip),
                                ("BPM", Some("fl-studio-project")) => {
                                    format!(
                                        "{} BPM · FL Studio project",
                                        row.bpm.unwrap_or_default()
                                    )
                                }
                                ("BPM", Some("fl-studio-audio")) => format!(
                                    "{} BPM · Audio matched to an FL Studio project tempo",
                                    row.bpm.unwrap_or_default()
                                ),
                                _ => text.clone(),
                            };
                            let response = if name == "Class" {
                                let class = match text.as_str() {
                                    "loop" => Some((Icon::Loop, "Loop")),
                                    "one-shot" => Some((Icon::OneShot, "One-shot")),
                                    _ => None,
                                };
                                if let Some((icon, label)) = class {
                                    icon.interact(
                                        ui,
                                        label,
                                        false,
                                        egui::vec2(*width, height),
                                        egui::Sense::click_and_drag(),
                                    )
                                } else {
                                    ui.add_sized(
                                        [*width, height],
                                        egui::Button::new("—")
                                            .frame(false)
                                            .sense(egui::Sense::click_and_drag()),
                                    )
                                }
                            } else if matches!(name.as_str(), "Sample" | "Tags") {
                                scrolling_sample_cell(
                                    ui,
                                    [*width, height],
                                    &text,
                                    (name == "Tags").then_some(row.tags.as_slice()),
                                )
                            } else {
                                layout::table_cell(
                                    ui,
                                    [*width, height],
                                    &text,
                                    false,
                                    egui::Sense::click_and_drag(),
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
                                for (label, fav, hidden) in
                                    [("Hide", None, Some(true)), ("Unhide", None, Some(false))]
                                {
                                    if ui.button(label).clicked() {
                                        write = Some(Write::BatchFlags(ids(), fav, hidden));
                                        ui.close();
                                    }
                                }
                                ui.separator();
                                if ui.button("Properties…").clicked() {
                                    modal = Some(SampleModal::Properties(
                                        row.id,
                                        row.sample_class.clone().unwrap_or_default(),
                                        row.bpm.unwrap_or(0.0),
                                        row.midi.unwrap_or(-1.0),
                                    ));
                                    ui.close();
                                }
                                if row.fl_studio.is_some()
                                    && ui.button("Show FL project info").clicked()
                                {
                                    modal = Some(SampleModal::FlProjectInfo(Box::new(row.clone())));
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
                                    if let Err(error) = crate::native_drag::reveal(&row.source) {
                                        self.problem = Some(error.to_string());
                                    }
                                    ui.close();
                                }
                                if ui.button("Rename…").clicked() {
                                    modal = Some(SampleModal::Rename(row.id, row.filename.clone()));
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
                                if ui.button("Edit tags").clicked() {
                                    modal = Some(SampleModal::tags(row, ids()));
                                    ui.close();
                                }
                            });
                        }
                        if similarity_cells(ui, graphs, height, row, ranked(index)).clicked() {
                            if reference {
                                reference_clicked = Some(true);
                            } else {
                                clicked = Some((row.clone(), true));
                            }
                        }
                    });
                });
            }
        });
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
            ctx.request_repaint();
        }
        if more
            && !self.pending_query
            && self.applied.as_ref() == Some(&self.prefs.filters)
            && let Some(last) = self.rows.last()
        {
            self.dispatch_query(last.id);
        }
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

    fn sample_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut action) = self.sample_modal.take() else {
            return;
        };
        if let SampleModal::FlProjectInfo(row) = &action {
            let mut close = false;
            let modal = egui::Modal::new(egui::Id::new("fl-project-info")).show(ctx, |ui| {
                ui.heading("FL Studio project info");
                ui.strong(&row.filename);
                if let Some(info) = &row.fl_studio {
                    if let Some(bpm) = row.fl_project_bpm {
                        ui.label(format!("Project tempo · {bpm} BPM"));
                    } else {
                        ui.weak("Project tempo could not be determined.");
                    }
                    if info.projects.is_empty() {
                        ui.label("The project name could not be determined.");
                    }
                    for project in &info.projects {
                        ui.strong(&project.name);
                        if !project.tracks.is_empty() {
                            ui.label(format!("Playlist tracks · {}", project.tracks.join(", ")));
                        }
                    }
                    if let Some(year) = info.creation {
                        ui.label(creation_year_tooltip(year));
                    }
                }
                close = ui.button("Close").clicked();
            });
            if !close && !modal.should_close() {
                self.sample_modal = Some(action);
            }
            return;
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
                SampleModal::EditTags(ids, edit, instrument) => {
                    ui.heading("Edit tags");
                    ui.label("Separate tags with commas or semicolons. Spaces stay inside a tag.");
                    match edit {
                        TagEdit::Single { edited, .. } => {
                            ui.add(
                                egui::TextEdit::multiline(edited)
                                    .desired_rows(3)
                                    .desired_width(360.0),
                            );
                        }
                        TagEdit::Batch { added, removed } => {
                            ui.label(format!("{} selected samples", ids.len()));
                            ui.label("Add tags");
                            ui.add(egui::TextEdit::singleline(added).desired_width(360.0));
                            ui.label("Remove tags");
                            ui.add(egui::TextEdit::singleline(removed).desired_width(360.0));
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label("New tags");
                        ui.selectable_value(instrument, false, "Character / timbre");
                        ui.selectable_value(instrument, true, "Sample type");
                    });
                    ui.weak("Existing tags keep their category.");
                    "Save"
                }
                SampleModal::FlProjectInfo(_) => unreachable!(),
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
                        SampleModal::EditTags(ids, edit, instrument) => {
                            let (added, removed) = match edit {
                                TagEdit::Single { edited, original } => (edited, original),
                                TagEdit::Batch { added, removed } => (added, removed),
                            };
                            Write::EditTags(
                                ids.clone(),
                                added.clone(),
                                removed.clone(),
                                *instrument,
                            )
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
        self.cancel_random();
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
        self.list_scroll_top = true;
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
        self.cancel_random();
        self.similar.request(
            &self.prefs.filters,
            self.prefs.similar_weights,
            self.prefs.clap(),
        );
    }

    fn begin_similar(&mut self, asset: AssetRow, range: Option<(u64, u64)>) {
        self.cancel_random();
        self.similar.results = None;
        self.similar_ascending = false;
        self.list_scroll_top = true;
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
        self.similar.request(
            &self.prefs.filters,
            self.prefs.similar_weights,
            self.prefs.clap(),
        );
    }

    fn cancel_random(&self) {
        self.workers.random_generation.fetch_add(1, Relaxed);
    }

    fn random(&mut self) {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let source = if self.explore.open {
            let count = self.explore.visible.len();
            if count == 0 {
                return;
            }
            let start = (seed % count as u128) as usize;
            let paths = (start..count)
                .chain(0..start)
                .filter_map(|index| self.explore.get(index).map(|entry| entry.path.clone()))
                .collect();
            RandomSource::Explore(paths)
        } else if self.similar.source.is_some() {
            let Some(results) = &self.similar.results else {
                return;
            };
            let weight = |rank: usize| (rank as f64 + 1.0).powf(-0.7);
            let sum: f64 = (0..results.rows.len()).map(weight).sum();
            let mut draw = (seed % (1 << 32)) as f64 / f64::from(u32::MAX) * sum;
            let start = results
                .rows
                .iter()
                .enumerate()
                .find_map(|(rank, _)| {
                    draw -= weight(rank);
                    (draw <= 0.0).then_some(rank)
                })
                .unwrap_or_else(|| results.rows.len().saturating_sub(1));
            let (before, after) = results.rows.split_at(start);
            let ids = after.iter().chain(before).map(|row| row.id).collect();
            RandomSource::Similar(self.prefs.filters.clone(), ids)
        } else if self.ready {
            RandomSource::Catalog(self.prefs.filters.clone())
        } else {
            return;
        };
        let generation = self
            .workers
            .random_generation
            .fetch_add(1, Relaxed)
            .wrapping_add(1);
        let _ = self.workers.random.send((generation, source));
    }

    fn play_random(&mut self, row: AssetRow, ctx: &egui::Context) {
        self.problem = None;
        self.random_history.retain(|recent| recent.id != row.id);
        self.random_history.push(row.clone());
        if self.random_history.len() > 5 {
            self.random_history.remove(0);
        }
        self.next_skip = true;
        self.play_whole(row, ctx);
        self.next_skip = false;
    }

    fn recognition_options(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.collapsing(
            crate::appearance::preferences_heading("Library scanning"),
            |ui| {
                let limit = IndexOptions::worker_limit();
                let auto = IndexOptions::analysis_workers(0, limit);
                let choice = &mut self.prefs.analysis_workers;
                let old = *choice;
                let label = if old == 0 {
                    format!("Auto ({auto})")
                } else {
                    IndexOptions::analysis_workers(old, limit).to_string()
                };
                egui::ComboBox::from_label("Audio analysis threads")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(choice, 0, format!("Auto ({auto})"));
                        for n in 1..=limit {
                            ui.selectable_value(choice, n, n.to_string());
                        }
                    });
                let threads = IndexOptions::analysis_workers(*choice, limit);
                ui.weak(format!(
                    "Next scan · File checks up to {} · Audio analysis up to {threads} of {limit} CPU threads",
                    threads.min(2)
                ));
                ui.weak("Auto leaves CPU time for playback. Higher settings may speed up large scans.");
                if old != *choice {
                    self.mark_dirty(ctx);
                }
            },
        );
        ui.collapsing(
            crate::appearance::preferences_heading("Recognition"),
            |ui| {
                if self
                    .recognition
                    .options(ui, &mut self.prefs, &self.db, self.indexing)
                {
                    self.mark_dirty(ctx);
                    self.schedule_query(ctx, Duration::ZERO);
                }
                ui.horizontal_wrapped(|ui| {
                    let selected = self.active_path().map(Path::to_path_buf);
                    for (name, action) in [
                        ("Test on selected sample", selected.map(Recognition::Test)),
                        (
                            "Analyze library",
                            Some(Recognition::Classify(self.prefs.filters.library)),
                        ),
                    ] {
                        if ui
                            .add_enabled(
                                !self.indexing && self.recognition.ready() && action.is_some(),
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
            },
        );
    }

    fn synonym_options(&mut self, ui: &mut egui::Ui) {
        let Some(tree) = &self.tree else { return };
        ui.collapsing(
            crate::appearance::preferences_heading("Search synonyms"),
            |ui| {
                let text = self.synonyms_text.get_or_insert_with(|| {
                    serde_json::to_string_pretty(&tree.synonyms).unwrap_or_default()
                });
                ui.label(
                    "Use a JSON array of synonym groups. Quotes in a search bypass expansion.",
                );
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
            },
        );
    }

    fn preferences(&mut self, ctx: &egui::Context) {
        if !self.audio_options {
            return;
        }
        let mut open = self.audio_options;
        let mut audio = self.prefs.audio.clone();
        let old_row_height = self.prefs.row_height;
        let before = (
            audio.output.clone(),
            audio.rate,
            audio.buffer_ms,
            audio.auto_buffer,
            audio.pause_space,
            audio.stop_on_focus_loss,
        );
        let old_timeline = self.prefs.timeline;
        let height = (ctx.content_rect().height() - 92.0).max(80.0);
        egui::Window::new(crate::appearance::preferences_heading("Preferences"))
            .collapsible(false)
            .open(&mut open)
            .default_width(510.0_f32.min(ctx.content_rect().width() - 42.0))
            .min_width(460.0_f32.min(ctx.content_rect().width() - 42.0))
            .frame(egui::Frame::window(&ctx.style()).inner_margin(egui::Margin::symmetric(14, 12)))
            .default_height(height)
            .max_height(height)
            .resizable([true, false])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(ui.available_height().min(height))
                    .auto_shrink([false, true])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                        ui.collapsing(
                            crate::appearance::preferences_heading("Theme & Skin"),
                            |ui| {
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
                            },
                        );
                        ui.collapsing(crate::appearance::preferences_heading("Audio"), |ui| {
                            {
                                let selected = &mut audio.output;
                                let choices = &self.audio_devices.output;
                                ui.horizontal(|ui| {
                                    ui.label("Output");
                                    let active = selected
                                        .as_ref()
                                        .and_then(|id| {
                                            choices.iter().find(|(candidate, _)| candidate == id)
                                        })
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
                                    egui::ComboBox::from_id_salt("output-device")
                                        .selected_text(active)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(selected, None, "System default");
                                            for (id, name) in choices {
                                                ui.selectable_value(
                                                    selected,
                                                    Some(id.clone()),
                                                    name,
                                                );
                                            }
                                        });
                                });
                            }
                            ui.horizontal(|ui| {
                                ui.label("Playback rate");
                                for (rate, name) in
                                    [(44100, "44.1 kHz"), (48000, "48 kHz"), (96000, "96 kHz")]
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
                        });
                        ui.collapsing(
                            crate::appearance::preferences_heading("Sample View"),
                            |ui| {
                                ui.collapsing("Taskbar settings", |ui| {
                                    let toolbar = &mut self.prefs.toolbar;
                                    let before = *toolbar;
                                    for (label, visible) in [
                                        ("Play, Stop and Loop", &mut toolbar.playback),
                                        ("Preview level and meter", &mut toolbar.level),
                                        ("Waveform display controls", &mut toolbar.waveform),
                                        ("Snap and custom grid", &mut toolbar.timeline),
                                        ("Sample name", &mut toolbar.properties),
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
                                if ui
                                    .checkbox(&mut self.prefs.timeline.follow, "Follow playhead")
                                    .changed()
                                {
                                    self.playback_timeline_mut().resume_follow();
                                }
                                ui.checkbox(&mut self.prefs.timeline.markers, "Show WAV cues");
                                ui.checkbox(
                                    &mut self.prefs.timeline.beat_grid,
                                    "Show sample tempo grid",
                                );
                                ui.collapsing("Marker colors", |ui| {
                                    for (label, color) in [
                                        "WAV cues",
                                        "Selection",
                                        "Loop",
                                        "Sample bounds",
                                        "Playhead",
                                    ]
                                    .into_iter()
                                    .zip(&mut self.prefs.timeline.colors)
                                    {
                                        ui.horizontal(|ui| {
                                            ui.color_edit_button_srgb(color);
                                            ui.label(label);
                                        });
                                    }
                                });
                            },
                        );
                        self.recognition_options(ui, ctx);
                        self.synonym_options(ui);
                        ui.collapsing(
                            crate::appearance::preferences_heading("Keyboard shortcuts"),
                            |ui| {
                                if self.prefs.shortcuts.show(ui, &mut self.shortcut_ui) {
                                    self.mark_dirty(ctx);
                                }
                            },
                        );
                        ui.add_space(8.0);
                    });
            });
        let after = (
            audio.output.clone(),
            audio.rate,
            audio.buffer_ms,
            audio.auto_buffer,
            audio.pause_space,
            audio.stop_on_focus_loss,
        );
        if before != after {
            self.prefs.audio = audio;
            if (before.0, before.1, before.2, before.3) != (after.0, after.1, after.2, after.3) {
                self.stop();
                self.send_audio(Command::Configure(self.prefs.audio.clone()));
            }
            self.mark_dirty(ctx);
        }
        if !open || self.prefs.timeline != old_timeline || self.prefs.row_height != old_row_height {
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

    fn chromatic_keyboard(&mut self, ctx: &egui::Context) -> bool {
        use egui::Key;
        const KEYS: [Key; 24] = [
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
        ];
        if !self.prefs.chromatic || self.active_path().is_none() {
            return false;
        }
        let previous = self.chromatic_notes.last().copied();
        let handled = ctx.input(|input| {
            let mut handled = false;
            for event in &input.events {
                let egui::Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    modifiers,
                } = event
                else {
                    continue;
                };
                let key = physical_key.unwrap_or(*key);
                if !KEYS.contains(&key) {
                    continue;
                }
                if *pressed && modifiers.is_none() {
                    if !repeat && !self.chromatic_notes.contains(&key) {
                        self.chromatic_notes.push(key);
                    }
                    handled = true;
                } else if !pressed {
                    let held = self.chromatic_notes.len();
                    self.chromatic_notes.retain(|&note| note != key);
                    handled |= self.chromatic_notes.len() != held;
                }
            }
            handled
        });
        let current = self.chromatic_notes.last().copied();
        if current == previous {
            return handled;
        }
        if let Some(key) = current
            && let Some(path) = self.editor.path().or(self.active_path())
            && let Some(semitones) = KEYS.iter().position(|&note| note == key)
        {
            let timeline = self.playback_timeline();
            self.play_request(timeline.chromatic_request(
                path,
                self.prefs.looping,
                semitones as i8,
            ));
        } else {
            self.stop_audition();
        }
        handled
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        use egui::Key;
        if self.audio_options && self.shortcut_ui.editing() {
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
            || self.batch.is_some()
            || ctx.wants_keyboard_input()
            || !ctx.input(|input| input.focused)
        {
            if !self.chromatic_notes.is_empty() {
                self.stop_audition();
            }
            return;
        }
        if self.chromatic_keyboard(ctx) {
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
                if let Some(tree) = &self.tree {
                    self.prefs.filters.retain_available_tag_tiles(&tree.tags);
                }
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
            self.prefs.show_tags = false;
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
            self.stop();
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
                || self.playback_timeline().selection.is_some()
            {
                self.playback_timeline_mut().cursor = self.last_audible;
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
            self.prefs.show_tags = false;
            self.mark_dirty(ctx);
            return;
        }
        if key(Key::C, true, true, false) {
            self.prefs.show_projects = true;
            self.prefs.show_tags = false;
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
            self.prefs.show_tags = false;
            self.prefs.favorites_view = true;
            self.prefs.filters.favorite = Some(true);
            self.prefs.filters.missing = true;
            self.prefs.filters.sort = Some((vasilka_catalog::Sort::FavoriteDate, true));
            self.scope(None, None, ctx);
            return;
        }
        if key(Key::B, true, false, false) {
            if self.prefs.show_projects || self.prefs.show_tags {
                self.prefs.show_projects = false;
                self.prefs.show_tags = false;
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

        if key(Key::D, true, false, false) {
            self.add_to_project(self.selected.as_ref().map(|row| row.source.clone()));
            return;
        }
        if key(Key::Insert, true, true, false) {
            self.prefs.show_projects = true;
            self.prefs.show_tags = false;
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
                self.playback_timeline_mut().cursor = self.last_audible;
            }
            self.play_intent(false, true);
            return;
        }
        if key(Key::Space, false, false, false) {
            if self.prefs.audio.pause_space {
                match self.audition {
                    State::Paused(frame) => {
                        self.audition = State::Playing(frame);
                        self.playback_timeline_mut().resume_follow();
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
            self.play_intent(true, self.prefs.looping);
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
                self.explore_scroll_row = Some(next);
                ctx.request_repaint();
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
                } else if let Some(asset) = results.and_then(|result| {
                    let row = result.ranked(next - 1, self.similar_ascending)?;
                    result.assets.get(&row.id).cloned()
                }) {
                    self.select(asset, self.prefs.auto_play, ctx);
                }
                self.list_scroll_row = Some(next);
                ctx.request_repaint();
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
                self.list_scroll_row = Some(next);
                ctx.request_repaint();
            }
        }
    }
}

impl App {
    fn frame(&mut self, ctx: &egui::Context) {
        self.poll(ctx);
        let header = egui::TopBottomPanel::top("top")
            .exact_height(layout::HEADER_HEIGHT)
            .show_separator_line(true)
            .frame(egui::Frame::new().fill(ctx.style().visuals.window_fill))
            .show(ctx, |_| {})
            .response
            .rect;
        self.status(ctx);
        self.navigation(ctx);
        let open = self.explore.open;
        if self.prefs.explore_open != open || self.prefs.explore_root != self.explore.root {
            self.prefs.explore_open = open;
            self.prefs.explore_root = self.explore.root.clone();
            self.mark_dirty(ctx);
        }
        if self.edit_rail_visible() {
            self.edit_rail(ctx);
            if self.edit_tools_visible() {
                let width = (ctx.content_rect().width() * 0.21).clamp(218.0, 330.0);
                self.edit_tools(ctx, width);
            }
        }
        let browser_visible = self.show_comparison()
            || self.explore.open
            || self.prefs.show_projects
            || self.prefs.show_tags
            || self.prefs.show_libraries;
        if browser_visible {
            let max_width = (ctx.available_rect().width() - 400.0).clamp(192.0, 340.0);
            let default_width = self.prefs.side_width.clamp(192.0, max_width);
            let panel = egui::SidePanel::left("browser")
                .default_width(default_width)
                .width_range(192.0..=max_width)
                .show_separator_line(true)
                .frame(layout::panel(ctx.style().visuals.window_fill))
                .show(ctx, |ui| {
                    layout::bounded(ui, |ui| {
                        if self.show_comparison() {
                            layout::header(ui, "Similarity aspects", |_| {});
                            ui.separator();
                            egui::ScrollArea::vertical()
                                .id_salt("similarity-aspects")
                                .show(ui, |ui| {
                                    self.similarity_panel(ui, ctx);
                                });
                        } else if self.explore.open {
                            self.explore_panel(ui, ctx);
                        } else if self.prefs.show_projects {
                            let response = self.projects.show(ui, ctx);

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
                                self.add_to_project(
                                    self.selected.as_ref().map(|row| row.source.clone()),
                                );
                            }
                            if let Some(path) = response.preview {
                                self.open_or_defer(OpenSource::Project(path, true), ctx);
                            }
                        } else if self.prefs.show_tags {
                            if self.prefs.show_libraries {
                                egui::TopBottomPanel::top("libraries-half")
                                    .exact_height(ui.available_height() * 0.5)
                                    .resizable(false)
                                    .frame(egui::Frame::NONE)
                                    .show_separator_line(true)
                                    .show_inside(ui, |ui| {
                                        layout::bounded(ui, |ui| self.library_panel(ui, ctx))
                                    });
                                ui.add_space(4.0);
                            }
                            if self.tags_panel(ui) {
                                self.changed(ctx);
                            }
                        } else {
                            self.library_panel(ui, ctx);
                        }
                    })
                });
            let width = panel.response.rect.width();
            if ctx.is_being_dragged(egui::Id::new("browser").with("__resize"))
                && (self.prefs.side_width - width).abs() >= 1.0
            {
                self.prefs.side_width = width;
                self.mark_dirty(ctx);
            }
        }
        let browser_edge = browser_visible.then(|| ctx.available_rect().left());
        self.top(ctx, header, browser_edge);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(ctx.style().visuals.panel_fill))
            .show(ctx, |ui| {
                ui.add_enabled_ui(self.ready, |ui| {
                    if self.prefs.show_sample_view {
                        let height = if self.prefs.show_sample_list {
                            (ui.available_height() * 0.43).clamp(235.0, 378.0)
                        } else {
                            ui.available_height()
                        };
                        egui::TopBottomPanel::top("sample-view")
                            .exact_height(height)
                            .show_separator_line(self.prefs.show_sample_list)
                            .frame(layout::panel(ui.visuals().panel_fill))
                            .show_inside(ui, |ui| {
                                layout::bounded(ui, |ui| self.sample_view(ui, ctx))
                            });
                    }
                    if self.prefs.show_sample_list {
                        layout::panel(ui.visuals().panel_fill).show(ui, |ui| {
                            ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                            ui.add_space(6.0);
                            if self.explore.open {
                                self.explore_list(ui, ctx);
                            } else {
                                self.search_bar(ui, ctx);
                                self.list(ui, ctx);
                            }
                        });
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
        if ctx.input(|input| input.viewport().close_requested()) && self.editor.busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.closing = true;
        }
        if self.closing && !self.editor.busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if !self.closing {
            self.editor_prompt(ctx);
            self.editor.cue_modal(ctx);
        }
        self.editor
            .checkpoint(self.timeline.selection, self.timeline.cursor, ctx);
        self.sample_dialog(ctx);
        self.batch_dialog(ctx);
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
    single_folder: bool,
    command: &'a mut Option<Write>,
    tag_folder: &'a mut Option<(i64, PathBuf)>,
}

impl LibraryTree<'_> {
    fn select(&mut self, library: i64, path: &Path, expand: Option<(i64, i64)>) {
        if self.single_folder {
            retain_folder_branch(self.tree, self.expanded, library, path);
            self.expanded.extend(expand);
        }
        let folder = (!path.as_os_str().is_empty()).then(|| path.to_path_buf());
        *self.scope = Some((Some(library), folder));
    }

    fn arrow(&mut self, ui: &mut egui::Ui, key: (i64, i64), path: &Path, has_children: bool) {
        if !has_children {
            ui.add_space(18.0);
            return;
        }
        let open = self.expanded.contains(&key);
        let (icon, label) = if open {
            (Icon::ChevronDown, "Collapse folder")
        } else {
            (Icon::ChevronRight, "Expand folder")
        };
        if icon
            .interact(
                ui,
                label,
                false,
                egui::vec2(18.0, 20.0),
                egui::Sense::click(),
            )
            .on_hover_text(label)
            .clicked()
        {
            if self.single_folder {
                retain_folder_branch(self.tree, self.expanded, key.0, path);
            }
            if open {
                self.expanded.remove(&key);
            } else {
                self.expanded.insert(key);
            }
        }
    }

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
                } else if row.has_children {
                    self.fetch.push(key);
                }
                continue;
            }
            let path = lib.root.join(&row.relative_path);
            ui.push_id(key, |ui| {
                ui.horizontal(|ui| {
                    self.arrow(ui, key, &row.relative_path, row.has_children);
                    let name = row
                        .relative_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy();
                    let active = self.filters.library == Some(lib.id)
                        && self.filters.folder.as_ref() == Some(&row.relative_path);
                    let item = folder_button(ui, self.tree, &path, &name, row.asset_count, active)
                        .on_hover_text(&row.display_path);
                    if item.double_clicked() {
                        self.select(lib.id, &row.relative_path, row.has_children.then_some(key));
                    }
                    item.context_menu(|ui| self.context(ui, lib, &path, true));
                });
                if row.has_children && self.expanded.contains(&key) {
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

fn retain_folder_branch(
    tree: &Tree,
    expanded: &mut HashSet<(i64, i64)>,
    library: i64,
    path: &Path,
) {
    let ancestors: HashSet<_> = tree
        .folders
        .iter()
        .filter(|((id, _), _)| *id == library)
        .flat_map(|(_, rows)| rows)
        .filter(|row| path.starts_with(&row.relative_path))
        .map(|row| row.id)
        .collect();
    expanded.retain(|&(id, folder)| id == library && (folder == 0 || ancestors.contains(&folder)));
}

fn folder_button(
    ui: &mut egui::Ui,
    tree: &Tree,
    path: &std::path::Path,
    label: &str,
    count: i64,
    selected: bool,
) -> egui::Response {
    let color = path.ancestors().find_map(|ancestor| {
        tree.prefs
            .get(ancestor)?
            .color
            .as_deref()
            .and_then(parse_color)
    });
    let label = if tree.prefs.get(path).is_some_and(|folder| folder.favorite) {
        format!("★ {label}")
    } else {
        label.into()
    };
    let count = RichText::new(format!("[{count}]"));
    let mut button = egui::Button::selectable(selected, (label, count)).truncate();
    if let Some(color) = color {
        button = button
            .frame_when_inactive(true)
            .stroke(egui::Stroke::new(1.0_f32, color));
    }
    ui.add(button)
}

fn parse_color(text: &str) -> Option<Color32> {
    let value = u32::from_str_radix(text.strip_prefix('#')?, 16).ok()?;
    Some(Color32::from_rgb(
        (value >> 16) as u8,
        (value >> 8) as u8,
        value as u8,
    ))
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

fn sample_scroll(
    ui: &egui::Ui,
    id: &str,
    row_height: f32,
    reset: bool,
    reveal: Option<usize>,
) -> egui::ScrollArea {
    let scroll = egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false]);
    if let Some(row) = reveal {
        let id = ui.make_persistent_id(egui::Id::new(id));
        let offset =
            egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |state| state.offset.y);
        let top = row as f32 * row_height;
        let bottom = top + row_height;
        let new_offset = offset.clamp((bottom - ui.available_height()).max(0.0).min(top), top);
        scroll.vertical_scroll_offset(new_offset)
    } else if reset {
        scroll.vertical_scroll_offset(0.0)
    } else {
        scroll
    }
}

fn fit_columns(
    columns: &[(String, f32)],
    saved: &std::collections::BTreeMap<String, f32>,
    space: f32,
) -> Vec<f32> {
    // Old workspaces store absolute pixel widths. Treat these as preferences
    // and share the available space, including after toggling a column.
    let mut widths: Vec<_> = columns
        .iter()
        .map(|(name, weight)| {
            saved
                .get(name)
                .copied()
                .unwrap_or_else(|| match name.as_str() {
                    "Class" => 48.0,
                    "BPM" => 58.0,
                    "Time" | "Rate" => 67.0,
                    _ => weight.max(0.09) * 760.0,
                })
                .clamp(1.0, 1600.0)
        })
        .collect();
    let mut remaining = space;
    let mut total = widths.iter().sum::<f32>();
    let min = (space / columns.len().max(1) as f32 * 0.55).min(28.0);
    let mut order: Vec<_> = (0..widths.len()).collect();
    order.sort_by(|&a, &b| widths[a].total_cmp(&widths[b]));
    for index in order {
        let weight = widths[index];
        widths[index] = (weight * remaining / total.max(0.001))
            .max(min)
            .min(remaining);
        remaining -= widths[index];
        total -= weight;
    }
    widths
}

fn column_drag_width(ui: &egui::Ui, grip: &egui::Response, width: f32) -> Option<f32> {
    let (press, cursor, down) = ui.input(|input| {
        let press = input.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } => Some(*pos),
            _ => None,
        });
        (
            press,
            input.pointer.interact_pos(),
            input.pointer.primary_down(),
        )
    });
    // Keep the press position even if the pointer leaves the grip or releases before the next frame.
    let press = press.filter(|pos| {
        grip.enabled()
            && grip.interact_rect.contains(*pos)
            && ui.ctx().layer_id_at(*pos) == Some(grip.layer_id)
    });
    let id = grip.id.with("column-resize");
    let (start, original): (f32, f32) = ui.data_mut(|data| {
        let start = press
            .map(|pos| (pos.x, width))
            .or_else(|| data.get_temp(id));
        if down && let Some(start) = start {
            data.insert_temp(id, start);
        } else {
            data.remove::<(f32, f32)>(id);
        }
        start
    })?;
    let delta = cursor?.x - start;
    let resized = (original + delta).clamp(24.0, 1600.0);
    ((delta.abs() >= 3.0 || width != original) && resized != width).then_some(resized)
}

fn similarity_cells(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    row: &AssetRow,
    result: Option<&RankedMatch>,
) -> egui::Response {
    let (cell, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    if !ui.is_rect_visible(cell) {
        return response;
    }
    let values = result.map_or_else(
        || {
            [
                None,
                row.brightness,
                row.harmonicity,
                row.midi.map(|note| note / 127.0 * 100.0),
                row.rms.map(|rms| (rms + 100.0).clamp(0.0, 100.0)),
            ]
        },
        |result| aspect_values(result.scores),
    );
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
    if let Some(result) = result {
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
    } else {
        response.on_hover_ui(|ui| {
            for (label, value, unit) in [
                ("Spectrum · Brightness", row.brightness, "%"),
                ("Timbre · Harmonicity", row.harmonicity, "%"),
                ("Pitch · MIDI note", row.midi, ""),
                ("Amplitude · RMS", row.rms, " dBFS"),
            ] {
                let value = value.map_or("Unavailable".to_owned(), |value| {
                    format!("{value:.1}{unit}")
                });
                ui.label(format!("{label} · {value}"));
            }
        })
    }
}

fn similar_weights(ui: &mut egui::Ui, weights: &mut [f64; 5], remembered: &mut [f64; 5]) -> bool {
    let before = *weights;
    for (index, (label, weight)) in ASPECTS.into_iter().zip(weights.iter_mut()).enumerate() {
        let (bar, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 21.0),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter_at(bar);
        painter.rect_filled(bar, 3.0, ui_color(ui));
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
            ui.visuals().text_color(),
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
            let delta = ui.input(|input| input.pointer.delta());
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
    ui.add_space(6.0);
    let side = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    let paint = ui.painter_at(rect);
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
            .map_or(ui_color(ui), |i| ASPECT_COLORS[i]);
        paint.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(left, top),
                egui::vec2((cell - 1.0).max(0.0), (cell - 1.0).max(0.0)),
            ),
            2.0,
            color,
        );
    }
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
    layout::table_cell(ui, [width, 26.0], value, header, egui::Sense::hover());
}

fn creation_year_tooltip(creation: vasilka_catalog::SampleCreation) -> String {
    use vasilka_catalog::CreationSource;

    let source = match creation.source {
        CreationSource::AudioMetadata => "Audio file metadata",
        CreationSource::FileCreation => "File creation date",
        CreationSource::FileModification => "Estimated from an older file modification date",
    };
    format!("{} · {source}", creation.year)
}

fn sample_tooltip(row: &vasilka_catalog::AssetRow) -> String {
    use std::fmt::Write as _;

    let mut tooltip = format!("{}\n{}", row.path, row.state);
    if let Some(fl) = &row.fl_studio {
        for project in &fl.projects {
            let _ = write!(tooltip, "\nFL Studio · {}", project.name);
            if !project.tracks.is_empty() {
                let _ = write!(tooltip, " · {}", project.tracks.join(", "));
            }
        }
        if let Some(creation) = fl.creation {
            let _ = write!(tooltip, "\n{}", creation_year_tooltip(creation));
        }
    }
    tooltip
}

fn scrolling_sample_cell(
    ui: &mut egui::Ui,
    size: [f32; 2],
    text: &str,
    tags: Option<&[vasilka_catalog::Tag]>,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(size[0], size[1]), egui::Sense::click_and_drag());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let visuals = ui.style().interact(&response);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 0.0, visuals.weak_bg_fill);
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
    let clip = rect.shrink2(egui::vec2(layout::cell_padding(rect.width()), 0.0));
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
                if ui
                    .add(egui::Button::selectable(active == path, label).truncate())
                    .on_hover_text(path.display().to_string())
                    .clicked()
                {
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
    fn list_columns_share_the_viewport_even_with_saved_widths() {
        let mut columns = Workspace::default().columns;
        let saved =
            std::collections::BTreeMap::from([("Sample".into(), 1600.0), ("Tags".into(), 420.0)]);
        while !columns.is_empty() {
            for width in [140.0, 320.0, 680.0, 1900.0] {
                let sizes = fit_columns(&columns, &saved, width);
                assert!((sizes.iter().sum::<f32>() - width).abs() < 0.01);
                assert!(sizes.iter().all(|w| *w > 0.0));
            }
            columns.pop();
        }
    }

    #[test]
    fn removing_one_filter_keeps_other_groups_and_rejections() {
        let mut f = Filters {
            tags: "kick,snare;bass".into(),
            rejected: "dark,quiet".into(),
            ..Default::default()
        };
        f.tag_tiles[1].push("beat box".into());
        f.remove_tag_filter("snare");
        f.remove_tag_filter("dark");
        f.remove_tag_filter("beat box");
        assert_eq!(f.tags, "kick;bass");
        assert_eq!(f.rejected, "quiet");
        assert!(f.tag_tiles[1].is_empty());
    }

    fn render_workspace(
        app: &mut App,
        ctx: &egui::Context,
        modifiers: egui::Modifiers,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1240.0, 760.0),
                )),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        )
    }

    fn click_at(app: &mut App, ctx: &egui::Context, pos: egui::Pos2, shift: bool) {
        let modifiers = egui::Modifiers {
            shift,
            ..Default::default()
        };
        for pressed in [true, false] {
            render_workspace(
                app,
                ctx,
                modifiers,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers,
                    },
                ],
            );
        }
    }

    fn rail_label(output: &egui::FullOutput, label: &str, right: bool) -> egui::Pos2 {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text)
                    if (text.pos.x > 620.0) == right && text.galley.text() == label =>
                {
                    let bounds = text.visual_bounding_rect();
                    assert!(
                        s.clip_rect.contains_rect(bounds),
                        "{label} {bounds:?} outside {:?}",
                        s.clip_rect
                    );
                    Some(bounds.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {label}"))
    }

    #[test]
    fn expanded_rails_fit_large_text_without_opening_an_editor() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(temp.path().join("test.sqlite"), &ctx);
        wait_until(&mut app, &ctx, |a| a.ready);
        app.prefs.navigation_expanded = true;
        app.prefs.appearance.scale_font(8.0);
        app.prefs.appearance.apply(&ctx);
        render_workspace(&mut app, &ctx, Default::default(), vec![]);
        click_at(
            &mut app,
            &ctx,
            egui::pos2(1213.0, layout::HEADER_HEIGHT + 23.0),
            false,
        );
        assert!(app.prefs.edit_rail_expanded);
        assert!(!app.edit_tools_visible() && !app.editor.busy);
        let output = render_workspace(&mut app, &ctx, Default::default(), vec![]);
        rail_label(&output, "Similarity aspects", false);
        for tab in Tab::ALL {
            rail_label(&output, tab.control().1, true);
        }
        rail_label(&output, "Reset all edits", true);
    }

    #[test]
    fn shift_click_splits_the_browser_and_either_panel_can_close() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(temp.path().join("test.sqlite"), &ctx);
        wait_until(&mut app, &ctx, |a| a.ready);
        app.prefs.navigation_expanded = true;
        let click = |app: &mut App, label: &str, shift: bool| {
            let output = render_workspace(app, &ctx, Default::default(), vec![]);
            click_at(app, &ctx, rail_label(&output, label, false), shift);
        };
        click(&mut app, "Tags", true);
        assert!(app.prefs.show_libraries && app.prefs.show_tags);
        click(&mut app, "Tags", false);
        assert!(app.prefs.show_libraries && !app.prefs.show_tags);
        click(&mut app, "Tags", true);
        click(&mut app, "Libraries", false);
        assert!(!app.prefs.show_libraries && app.prefs.show_tags);
        click(&mut app, "Libraries", false);
        click(&mut app, "Tags", false);
        assert!(!app.prefs.show_libraries && app.prefs.show_tags);
    }

    #[test]
    fn column_resize_tracks_the_press_across_frames_and_accepts_a_fast_drag() {
        let ctx = egui::Context::default();
        let render = |events, width| {
            let mut resized = None;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let grip = ui.interact(
                            egui::Rect::from_min_size(
                                egui::pos2(200.0, 40.0),
                                egui::vec2(12.0, 26.0),
                            ),
                            ui.id().with("column-grip"),
                            egui::Sense::click_and_drag(),
                        );
                        resized = column_drag_width(ui, &grip, width);
                    });
                },
            );
            resized
        };
        let pointer = |x, pressed| egui::Event::PointerButton {
            pos: egui::pos2(x, 50.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(render(vec![], 100.0), None);
        assert_eq!(render(vec![pointer(204.0, true)], 100.0), None);
        assert_eq!(
            render(
                vec![egui::Event::PointerMoved(egui::pos2(170.0, 50.0))],
                100.0
            ),
            Some(66.0)
        );
        assert_eq!(render(vec![pointer(104.0, false)], 66.0), Some(24.0));
        assert_eq!(
            render(vec![pointer(204.0, true), pointer(164.0, false)], 100.0),
            Some(60.0)
        );
    }

    #[test]
    fn workspace_keeps_the_toolbar_divider_aligned_with_the_browser() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("catalog.sqlite");
        vasilka_catalog::Catalog::new(&db_path)
            .initialize()
            .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(db_path, &ctx);
        wait_until(&mut app, &ctx, |app| app.ready);
        app.prefs.show_tags = false;
        app.notice = "Long catalog status ".repeat(20);
        for (width, height, expanded) in [
            (1536.0, 880.0, false),
            (960.0, 660.0, false),
            (960.0, 660.0, true),
        ] {
            app.prefs.navigation_expanded = expanded;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, height),
                    )),
                    ..Default::default()
                },
                |ctx| app.frame(ctx),
            );
            let text = |name| {
                output
                    .shapes
                    .iter()
                    .filter_map(move |shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == name => {
                            Some((text.pos, shape.clip_rect))
                        }
                        _ => None,
                    })
            };
            assert!(text("Sample View").next().is_none());
            assert!(text("Sample List").next().is_none());
            let rail_width = if expanded { 148.0 } else { 55.0 };
            let (_, browser_clip) = text("Libraries")
                .find(|(pos, _)| pos.x > rail_width)
                .unwrap();
            let edge = browser_clip.right() + f32::from(layout::GUTTER);
            let (file, _) = text("File").next().unwrap();
            let (playback, _) = text("Playback").next().unwrap();
            assert!(file.x < edge && playback.x > edge);
            assert!(!text("Tags").any(|(pos, _)| pos.x > rail_width));

            for (top, bottom) in [
                (0.0, browser_clip.top()),
                (browser_clip.top(), browser_clip.bottom()),
            ] {
                assert!(
                    output.shapes.iter().any(|shape| matches!(&shape.shape,
                        egui::Shape::LineSegment { points, .. }
                            if points.iter().all(|point| (point.x - (edge - 0.5)).abs() < 0.1)
                                && (points[0].y - top).abs() < 0.1
                                && (points[1].y - bottom).abs() < 0.1
                    )),
                    "Missing divider along {edge} between {top} and {bottom}"
                );
            }
        }
    }

    #[test]
    fn scrolling_loads_more_filtered_samples_automatically() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("catalog.sqlite");
        let catalog = vasilka_catalog::Catalog::new(&db_path);
        let folder = temp.path().join("samples");
        std::fs::create_dir(&folder).unwrap();
        let sample = vasilka_media::Clip {
            data: vec![0.1; 16],
            rate: 16000,
            channels: 1,
            markers: Default::default(),
        };
        let matching = PAGE + 9;
        for index in 0..=matching {
            let name = if index < matching {
                format!("kick {index}.wav")
            } else {
                "snare.wav".into()
            };
            vasilka_catalog::save_wav(&folder.join(name), &sample, vasilka_media::Encoding::Pcm16)
                .unwrap();
        }
        catalog.index(&folder, Default::default()).unwrap();

        let ctx = egui::Context::default();
        let mut app = App::new(db_path, &ctx);
        wait_until(&mut app, &ctx, |app| app.ready && app.rows.len() == PAGE);
        app.prefs.filters.tags = "kick".into();
        app.changed(&ctx);
        wait_until(&mut app, &ctx, |app| !app.pending_query && app.has_more);

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1240.0, 760.0),
                )),
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(750.0, 625.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -4000.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
        wait_until(&mut app, &ctx, |app| !app.has_more);
        assert_eq!(app.rows.len(), matching);
        assert!(app.rows.iter().all(|row| row.filename.starts_with("kick ")));

        app.prefs.auto_play = false;
        app.select(app.rows[30].clone(), false, &ctx);
        for (key, selected) in [(egui::Key::ArrowDown, 31), (egui::Key::ArrowUp, 30)] {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| app.keyboard(ctx),
            );
            assert_eq!(app.selected.as_ref().unwrap().id, app.rows[selected].id);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1240.0, 760.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.frame(ctx),
            );
            assert!(
                output.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Text(text) if text.galley.text() == app.rows[selected].filename
                        && shape.clip_rect.contains_rect(text.visual_bounding_rect())
                )),
                "The selected sample row should be fully visible"
            );
        }
    }

    #[test]
    fn opening_and_switching_edit_tools_preserves_the_waveform_selection() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("catalog.sqlite");
        vasilka_catalog::Catalog::new(&db_path)
            .initialize()
            .unwrap();
        let source = temp.path().join("sample.wav");
        vasilka_catalog::save_wav(
            &source,
            &vasilka_media::Clip {
                data: vec![0.1; 16],
                rate: 16000,
                channels: 1,
                markers: Default::default(),
            },
            vasilka_media::Encoding::Pcm16,
        )
        .unwrap();

        let ctx = egui::Context::default();
        let mut app = App::new(db_path, &ctx);
        wait_until(&mut app, &ctx, |app| app.ready);
        app.open(OpenSource::Project(source, false), &ctx);
        let selection = Some((3, 10));
        app.timeline.selection = selection;
        app.timeline.cursor = 3;
        assert!(app.edit_rail_visible());
        assert!(!app.edit_tools_visible());
        let toggle = egui::pos2(1213.0, layout::HEADER_HEIGHT + 23.0);
        render_workspace(&mut app, &ctx, Default::default(), vec![]);
        click_at(&mut app, &ctx, toggle, false);
        assert!(app.prefs.edit_rail_expanded);
        assert!(!app.edit_tools_visible() && !app.editor.busy);
        let output = render_workspace(&mut app, &ctx, Default::default(), vec![]);
        let crop = rail_label(&output, "Crop & level", true);
        click_at(&mut app, &ctx, crop, false);
        wait_until(&mut app, &ctx, |app| app.editor.active());
        click_at(&mut app, &ctx, toggle, false);
        assert!(!app.prefs.edit_rail_expanded && app.edit_tools_visible());
        assert_eq!(app.timeline.frames(), 16);
        app.preview_timeline = Some(Timeline::new(Some(10)));
        app.stop();
        assert_eq!(app.playback_timeline().frames(), 10);
        app.stop_and_release_preview();
        assert_eq!(app.playback_timeline().frames(), 16);
        assert_eq!(app.timeline.selection, selection);
        assert_eq!(app.timeline.cursor, 3);
        assert_eq!(app.editor.tab().control().1, "Crop & level");

        app.open_edit_tools(&ctx, Tab::Eq);
        assert!(app.edit_tools_visible());
        assert_eq!(app.editor.tab().control().1, "Filters & EQ");
        assert_eq!(app.timeline.selection, selection);
        assert!(!app.editor.busy);

        for width in [960.0, 1536.0] {
            let mut heading_x = None;
            for tab in Tab::ALL {
                app.open_edit_tools(&ctx, tab);
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| app.frame(ctx),
                );
                let heading = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == tab.control().1 => {
                            Some(text.pos.x)
                        }
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(
                    *heading_x.get_or_insert(heading),
                    heading,
                    "{}",
                    tab.control().1
                );
                let has_text = |label| {
                    output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
                })
                };
                assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Text(text) if text.galley.text().contains(" ch · ")
                )));
                if matches!(tab, Tab::Tools | Tab::Crop | Tab::Loop | Tab::Noise) {
                    assert!(!has_text("Free envelope · Dry/Wet"));
                }
                if tab == Tab::Eq {
                    assert!(has_text("+24") && has_text("-24") && !has_text("+36"));
                }
            }
        }
    }

    fn wait_until(app: &mut App, ctx: &egui::Context, ready: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !ready(app) {
            frame(app, ctx, 1240.0);
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "{:?}",
                app.problem
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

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
        let sample_list = |app: &mut App| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1240.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.frame(ctx),
            )
        };
        let column_positions = |output: &egui::FullOutput| {
            ["Sample", "Aspects", "Similarity"].map(|name| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text)
                            if text.galley.text().starts_with(name)
                                && shape.clip_rect.top() > 350.0 =>
                        {
                            Some(text.pos.x)
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("Missing column {name}"))
            })
        };
        let normal_columns = column_positions(&sample_list(&mut app));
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

        let output = sample_list(&mut app);
        let similar_columns = column_positions(&output);
        assert_eq!(normal_columns, similar_columns);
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

    #[test]
    #[ignore = "run this test executable next to an extracted Windows package"]
    fn portable_first_scan() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("test.sqlite");
        let ctx = egui::Context::default();
        let mut app = App::new(db.clone(), &ctx);
        wait_until(&mut app, &ctx, |a| a.ready);
        let folder = temp.path().join("samples");
        std::fs::create_dir(&folder).unwrap();
        let clip = vasilka_media::Clip {
            data: (0..16000).map(|i| (i as f32 * 0.1).sin() * 0.5).collect(),
            rate: 16000,
            channels: 1,
            markers: Default::default(),
        };
        vasilka_catalog::save_wav(
            &folder.join("kick.wav"),
            &clip,
            vasilka_media::Encoding::Pcm16,
        )
        .unwrap();
        app.index(vec![folder]);
        let start = Instant::now();
        while app.indexing || !app.recognition.ready() {
            frame(&mut app, &ctx, 1240.0);
            assert!(
                start.elapsed() < Duration::from_secs(180),
                "{} {:?}",
                app.notice,
                app.problem
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            app.notice.contains("CLAP 1 analyzed"),
            "{} {:?}",
            app.notice,
            app.problem
        );
        assert!(app.prefs.recognition_model.is_none());
        app.prefs.recognition_disabled = true;
        eframe::App::on_exit(&mut app, None);
        drop(app);
        let mut reopened = App::new(db, &ctx);
        wait_until(&mut reopened, &ctx, |a| a.ready);
        assert!(reopened.prefs.clap().is_none());
        assert!(reopened.prefs.recognition_disabled);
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
