use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui;
use serde::{Deserialize, Serialize};
use vasilka_catalog::{
    AssetRow, Catalog, FolderRow, IndexOptions, LibraryRow, Project, ProjectChange, Result, Search,
};
use vasilka_media::{Cue, PcmSource, wave_markers};

pub const PAGE: usize = 96;
const SETTINGS: &str = "desktop-workspace";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filters {
    pub text: String,
    pub library: Option<i64>,
    pub folder: Option<PathBuf>,
    pub favorite: Option<bool>,
    pub hidden: bool,
    pub missing: bool,
    pub sort: Option<(vasilka_catalog::Sort, bool)>,
    pub class: Option<String>,
    pub tags: String,
    pub rejected: String,
    pub tag_tiles: [Vec<String>; 2],
    pub single_type: bool,
    pub ranges: BTreeMap<String, (Option<f64>, Option<f64>)>,
}

#[derive(Clone, Copy)]
enum TagFilter {
    Include,
    Exclude,
    Tile(usize),
}

impl Filters {
    pub(crate) fn tag_included(&self, id: &str) -> bool {
        self.tag_tiles.iter().flatten().any(|tag| tag == id)
            || self.tags.split([',', ';']).any(|tag| tag.trim() == id)
    }

    pub(crate) fn tag_excluded(&self, id: &str) -> bool {
        self.rejected.split(',').any(|tag| tag.trim() == id)
    }

    pub(crate) fn clear_tags(&mut self) {
        self.tags.clear();
        self.rejected.clear();
        self.tag_tiles = Default::default();
    }

    pub(crate) fn remove_tag_filter(&mut self, id: &str) {
        for group in &mut self.tag_tiles {
            group.retain(|tag| tag != id);
        }
        remove_tag(&mut self.tags, id, ';');
        remove_tag(&mut self.rejected, id, ',');
    }

    pub(crate) fn toggle_tag_tile(&mut self, group: usize, id: &str, exclude: bool) {
        let active = if exclude {
            self.tag_excluded(id)
        } else {
            self.tag_included(id)
        };
        if self.single_type {
            self.clear_tags();
        } else {
            self.remove_tag_filter(id);
        }
        if !active {
            if exclude {
                if !self.rejected.is_empty() {
                    self.rejected.push(',');
                }
                self.rejected.push_str(id);
            } else {
                self.tag_tiles[group].push(id.to_owned());
            }
        }
    }

    pub(crate) fn limit_to_single_tag(&mut self, preferred: Option<&str>) {
        if !self.single_type {
            return;
        }
        let mut selections = self
            .rejected
            .split(',')
            .map(|tag| (tag, TagFilter::Exclude))
            .chain(
                self.tags
                    .split([',', ';'])
                    .map(|tag| (tag, TagFilter::Include)),
            )
            .chain(self.tag_tiles.iter().enumerate().flat_map(|(group, tags)| {
                tags.iter()
                    .map(move |tag| (tag.as_str(), TagFilter::Tile(group)))
            }))
            .map(|(tag, kind)| (tag.trim(), kind))
            .filter(|(tag, _)| !tag.is_empty());
        let (Some(first), Some(second)) = (selections.next(), selections.next()) else {
            return;
        };
        let (tag, kind) = std::iter::once(second)
            .chain(selections)
            .fold(first, |kept, current| {
                if preferred == Some(kept.0) {
                    kept
                } else {
                    current
                }
            });
        let tag = tag.to_owned();
        self.clear_tags();
        match kind {
            TagFilter::Include => self.tags = tag,
            TagFilter::Exclude => self.rejected = tag,
            TagFilter::Tile(group) => self.tag_tiles[group] = vec![tag],
        }
    }

    pub(crate) fn retain_available_tag_tiles(
        &mut self,
        labels: &[(String, String, String)],
    ) -> bool {
        let previous = self.tag_tiles.iter().map(Vec::len).sum::<usize>();
        for tiles in &mut self.tag_tiles {
            tiles.retain(|tag| tag == "<no tag>" || labels.iter().any(|(id, _, _)| id == tag));
        }
        self.tag_tiles.iter().map(Vec::len).sum::<usize>() != previous
    }

    pub(crate) fn search(&self, after_id: i64) -> Search {
        let tag_groups = self
            .tags
            .split(';')
            .map(tags)
            .chain(self.tag_tiles.clone())
            .filter(|group| !group.is_empty())
            .collect();
        Search {
            text: self.text.clone(),
            library: self.library,
            folder: self.folder.clone(),
            favorite: self.favorite,
            include_hidden: self.hidden,
            include_missing: self.missing,
            sort: self.sort,
            sample_class: self.class.clone(),
            tag_groups,
            reject_tags: tags(&self.rejected),
            ranges: self.ranges.clone(),
            limit: PAGE + 1,
            after_id,
        }
    }
}

fn remove_tag(input: &mut String, id: &str, separator: char) {
    if input.split([',', ';']).any(|tag| tag.trim() == id) {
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
}

fn tags(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Toolbar {
    pub playback: bool,
    pub level: bool,
    pub waveform: bool,
    pub timeline: bool,
    pub properties: bool,
    pub export: bool,
}

impl Default for Toolbar {
    fn default() -> Self {
        Self {
            playback: true,
            level: true,
            waveform: true,
            timeline: true,
            properties: true,
            export: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub filters: Filters,
    pub selection: Option<(i64, String)>,
    pub gain: f32,
    pub looping: bool,
    pub auto_play: bool,
    pub skip_silence: bool,
    pub match_loudness: bool,
    pub chromatic: bool,
    pub audio: crate::audio::Settings,
    pub timeline: crate::timeline::Settings,
    pub appearance: crate::appearance::Appearance,
    pub shortcuts: crate::shortcuts::Shortcuts,
    pub editor: crate::editor::EditorSettings,
    pub expanded: Vec<(i64, i64)>,
    pub side_width: f32,
    pub navigation_expanded: bool,
    pub edit_rail_expanded: bool,
    pub recognition_disabled: bool,
    pub recognition_model: Option<PathBuf>,
    pub recognition_robust: bool,
    pub analysis_workers: usize,
    pub onnx_runtime: Option<PathBuf>,
    pub similar_weights: [f64; 5],
    pub similar_remembered: [f64; 5],
    pub explore_recents: Vec<PathBuf>,
    pub explore_root: Option<PathBuf>,
    pub explore_open: bool,
    pub explore_selection: Option<PathBuf>,
    pub show_edit_rail: bool,
    pub show_libraries: bool,
    pub show_projects: bool,
    #[serde(rename = "tags_panel_open")]
    pub show_tags: bool,
    pub show_sample_view: bool,
    pub show_sample_list: bool,
    pub toolbar: Toolbar,
    pub favorites_view: bool,
    pub favorite_reveal: bool,
    pub folder_sort: u8,
    pub single_folder: bool,
    pub columns: Vec<(String, f32)>,
    pub column_widths: BTreeMap<String, f32>,
    pub hidden_columns: Vec<String>,
    pub row_height: f32,
    pub project: Option<i64>,
    pub project_presets: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            filters: Filters::default(),
            selection: None,
            gain: -18.0,
            looping: false,
            auto_play: false,
            skip_silence: false,
            match_loudness: false,
            chromatic: false,
            audio: crate::audio::Settings::default(),
            timeline: crate::timeline::Settings::default(),
            appearance: Default::default(),
            shortcuts: Default::default(),
            editor: Default::default(),
            expanded: Vec::new(),
            side_width: 260.0,
            navigation_expanded: false,
            edit_rail_expanded: false,
            recognition_disabled: false,
            recognition_model: None,
            recognition_robust: false,
            analysis_workers: 0,
            onnx_runtime: None,
            similar_weights: [50.0; 5],
            similar_remembered: [50.0; 5],
            explore_recents: Vec::new(),
            explore_root: None,
            explore_open: false,
            explore_selection: None,
            show_edit_rail: true,
            show_libraries: true,
            show_projects: false,
            show_tags: false,
            show_sample_view: true,
            show_sample_list: true,
            toolbar: Toolbar::default(),
            favorites_view: false,
            favorite_reveal: false,
            folder_sort: 0,
            single_folder: false,
            columns: [
                ("Sample", 0.34),
                ("Class", 0.10),
                ("Time", 0.10),
                ("BPM", 0.08),
                ("Rate", 0.09),
                ("Tags", 0.29),
            ]
            .into_iter()
            .map(|(name, width)| (name.into(), width))
            .collect(),
            column_widths: BTreeMap::new(),
            hidden_columns: Vec::new(),
            row_height: 27.0,
            project: None,
            project_presets: BTreeMap::new(),
        }
    }
}

impl Workspace {
    pub fn clap(&self) -> Option<ClapSettings> {
        if self.recognition_disabled {
            return None;
        }
        let folder = if let Some(custom) = self.recognition_model.clone() {
            custom
        } else {
            let root = vasilka_catalog::bundle::root().ok()?;
            if !root.join("portable.ini").is_file()
                && !root.join(vasilka_catalog::bundle::FOLDER).is_dir()
            {
                return None;
            }
            root.join(vasilka_catalog::bundle::FOLDER)
        };
        Some(ClapSettings {
            folder,
            runtime: self.onnx_runtime.clone(),
            profile: if self.recognition_robust {
                vasilka_catalog::SemanticProfile::RobustV1
            } else {
                vasilka_catalog::SemanticProfile::Legacy
            },
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct ClapSettings {
    pub folder: PathBuf,
    pub runtime: Option<PathBuf>,
    profile: vasilka_catalog::SemanticProfile,
}

impl ClapSettings {
    pub fn open(&self, db: &Catalog) -> Result<vasilka_catalog::ClapModel> {
        // Keep a first scan from constructing a second copy of the text prototypes.
        static OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        db.open_clap_profile(&self.folder, self.runtime.as_deref(), 2, self.profile)
    }
}

pub enum Recognition {
    Test(PathBuf),
    Classify(Option<i64>),
}

pub struct Scan {
    pub roots: Vec<PathBuf>,
    pub workers: usize,
    pub preferred: Option<PathBuf>,
    pub force: bool,
    pub clap: Option<ClapSettings>,
}

pub struct Tree {
    pub libraries: Vec<LibraryRow>,
    pub folders: BTreeMap<(i64, Option<i64>), Vec<FolderRow>>,
    pub prefs: BTreeMap<PathBuf, vasilka_catalog::FolderPreference>,
    pub inherits_legacy_colors: bool,
    pub tags: Vec<(String, String, String)>,
    pub synonyms: Vec<Vec<String>>,
    pub filename_aliases: BTreeMap<String, Vec<String>>,
    pub excluded: BTreeMap<i64, Vec<PathBuf>>,
}

impl Tree {
    fn load(db: &Catalog) -> Result<Self> {
        let libraries = db.libraries()?;
        // Load root rows first. Descendants are expanded on demand.
        let mut folders = BTreeMap::new();
        for library in libraries.iter().filter(|library| library.enabled) {
            folders.insert((library.id, None), db.folders(library.id, None)?);
        }
        let excluded = libraries
            .iter()
            .filter(|row| row.enabled)
            .map(|row| Ok((row.id, db.exclusions(row.id)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            libraries,
            folders,
            prefs: db
                .folder_preferences()?
                .into_iter()
                .map(|preference| (preference.path.clone(), preference))
                .collect(),
            inherits_legacy_colors: db.inherits_legacy_folder_colors()?,
            tags: db.used_vocabulary()?,
            synonyms: db.search_synonyms()?,
            filename_aliases: db.filename_aliases()?,
            excluded,
        })
    }
}

pub struct Browse {
    pub filters: Filters,
    pub after: i64,
    pub generation: u64,
    pub restore: Option<(i64, String)>,
}

pub enum Read {
    Browse(Box<Browse>),
    Projects,
    Tree,
    Folder(i64, i64),
    SearchKeywords,
}

pub enum RandomSource {
    Catalog(Filters),
    Similar(Filters, Vec<i64>),
    Explore(Vec<PathBuf>),
}

pub enum RandomSample {
    Catalog(Box<AssetRow>),
    Explore(PathBuf),
}

impl RandomSource {
    fn pick(self, db: &Catalog, cancelled: &dyn Fn() -> bool) -> Result<Option<RandomSample>> {
        match self {
            Self::Catalog(filters) => Ok(db
                .random_asset_cancellable(&filters.search(0), cancelled)?
                .map(|row| RandomSample::Catalog(Box::new(row)))),
            Self::Similar(filters, ids) => {
                let mut search = filters.search(0);
                search.include_missing = false;
                for id in ids {
                    if cancelled() {
                        break;
                    }
                    if let Some(row) = db.search_asset(&search, id)?
                        && PcmSource::can_start_playback(&row.source)
                    {
                        return Ok(Some(RandomSample::Catalog(Box::new(row))));
                    }
                }
                Ok(None)
            }
            Self::Explore(paths) => Ok(paths
                .into_iter()
                .take_while(|_| !cancelled())
                .find(|path| PcmSource::can_start_playback(path))
                .map(RandomSample::Explore)),
        }
    }
}

pub enum Write {
    ImportPython(PathBuf),
    Batch(Box<Batch>),
    Recognition(ClapSettings, Recognition),
    Recover,
    Project(ProjectChange),
    Index(Scan),
    BatchFlags(Vec<i64>, Option<bool>, Option<bool>),
    User(i64, Option<String>, Option<f64>, Option<f64>),
    ResetUser(Vec<i64>),
    Rename(i64, String),
    Trash(i64, PathBuf),
    Exclude(PathBuf, PathBuf, bool),
    FolderPref(PathBuf, Option<Option<String>>, Option<bool>, Option<bool>),
    ColorFolders,
    InheritLegacyColors(bool),
    TagFolder(i64, PathBuf, String),
    Tag(Vec<i64>, String, bool),
    EditTags(Vec<i64>, String, String, bool),
    ExportTags(PathBuf),
    ImportTags(PathBuf),
    DefineTag(String, bool),
    FilenameAliases(String, String),
    SearchSynonyms(Option<Vec<Vec<String>>>),
    Detach(i64),
    Save(Box<Workspace>, Option<Sender<()>>),
}

pub struct WaveRequest {
    pub generation: u64,
    pub path: PathBuf,
    pub asset_id: Option<i64>,
    pub frames: Option<u64>,
    pub view: Option<(u64, u64)>,
}

#[derive(Clone, Default)]
pub struct Wave {
    pub rate: Option<u32>,
    pub markers: vasilka_media::WaveMarkers,
    pub frames: u64,
    pub channels: usize,
    pub first: u64,
    pub step: u64,
    // Interleaved signed min/max pairs. A step of one is exact source PCM.
    pub bins: Vec<[f32; 2]>,
    pub notice: Option<String>,
}

pub enum Event {
    Ready(Result<Box<(Workspace, Tree)>>),
    Tree(Result<Tree>),
    Projects(Result<Vec<Project>>, Option<i64>, Option<String>),
    Folder(i64, i64, Result<Vec<FolderRow>>),
    Browse(Browse, Result<Vec<AssetRow>>, Option<Box<AssetRow>>),
    Wave(u64, Result<Wave>),
    Random(u64, Result<Option<RandomSample>>),
    SearchKeywords(Result<Vec<String>>),
    IndexBrowseReady,
    Progress(String),
    Written(Result<String>, bool),
    Saved(Result<()>),
}

pub struct Workers {
    pub read: Sender<Read>,
    pub random: Sender<(u64, RandomSource)>,
    pub random_generation: Arc<AtomicU64>,
    pub wave: Sender<WaveRequest>,
    pub write: Sender<Write>,
    pub events: Receiver<Event>,
    pub cancel: Arc<AtomicBool>,
    pub browse_generation: Arc<AtomicU64>,
    pub wave_generation: Arc<AtomicU64>,
}

fn emit(tx: &Sender<Event>, ctx: &egui::Context, event: Event) {
    if tx.send(event).is_ok() {
        ctx.request_repaint();
    }
}

impl Workers {
    pub fn spawn(path: PathBuf, ctx: &egui::Context, audio_pressure: Arc<AtomicBool>) -> Self {
        let (read, reads) = mpsc::channel();
        let (random, random_requests) = mpsc::channel::<(u64, RandomSource)>();
        let (wave, waves) = mpsc::channel::<WaveRequest>();
        let (write, writes) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let browse_generation = Arc::new(AtomicU64::new(0));
        let random_generation = Arc::new(AtomicU64::new(0));
        let wave_generation = Arc::new(AtomicU64::new(0));

        let (db, out, ui, latest) = (
            Catalog::new(&path),
            tx.clone(),
            ctx.clone(),
            browse_generation.clone(),
        );
        thread::spawn(move || {
            let ready = (|| {
                // A compatible existing catalog can be browsed while an external writer is active.
                let tree = Tree::load(&db).or_else(|_| {
                    db.initialize()?;
                    Tree::load(&db)
                })?;
                let mut workspace: Workspace = db
                    .setting(SETTINGS)?
                    .filter(|(version, _)| *version == 1)
                    .and_then(|(_, data)| serde_json::from_value(data).ok())
                    .unwrap_or_default();
                if workspace.show_tags {
                    workspace.show_libraries = false;
                }
                workspace.filters.retain_available_tag_tiles(&tree.tags);
                workspace.filters.limit_to_single_tag(None);
                workspace.gain = workspace.gain.clamp(-60.0, 0.0);
                if workspace.filters.library.is_some_and(|id| {
                    !tree
                        .libraries
                        .iter()
                        .any(|library| library.enabled && library.id == id)
                }) {
                    workspace.filters.library = None;
                    workspace.filters.folder = None;
                }
                Ok(Box::new((workspace, tree)))
            })();
            emit(&out, &ui, Event::Ready(ready));
            while let Ok(command) = reads.recv() {
                let event = match command {
                    Read::Browse(request) => {
                        if latest.load(Relaxed) != request.generation {
                            continue;
                        }
                        let search = request.filters.search(request.after);
                        let result = db.search(&search);
                        let restore = request.restore.as_ref().and_then(|(id, path)| {
                            db.search_asset(&search, *id)
                                .ok()
                                .flatten()
                                .filter(|row| row.path == *path)
                                .map(Box::new)
                        });
                        if latest.load(Relaxed) != request.generation {
                            continue;
                        }
                        Event::Browse(*request, result, restore)
                    }
                    Read::SearchKeywords => Event::SearchKeywords(db.keyword_suggestions()),
                    Read::Projects => Event::Projects(db.projects(), None, None),
                    Read::Tree => Event::Tree(Tree::load(&db)),
                    Read::Folder(library, folder) => {
                        Event::Folder(library, folder, db.folders(library, Some(folder)))
                    }
                };
                emit(&out, &ui, event);
            }
        });

        let (db, out, ui, latest) = (
            Catalog::new(&path),
            tx.clone(),
            ctx.clone(),
            random_generation.clone(),
        );
        thread::spawn(move || {
            while let Ok((generation, source)) = random_requests.recv() {
                let cancelled = || latest.load(Relaxed) != generation;
                if !cancelled() {
                    let result = source.pick(&db, &cancelled);
                    if !cancelled() {
                        emit(&out, &ui, Event::Random(generation, result));
                    }
                }
            }
        });

        let (db, out, ui, latest) = (
            Catalog::new(&path),
            tx.clone(),
            ctx.clone(),
            wave_generation.clone(),
        );
        thread::spawn(move || {
            while let Ok(mut request) = waves.recv() {
                while let Ok(newer) = waves.try_recv() {
                    request = newer;
                }
                let cancelled = || latest.load(Relaxed) != request.generation;
                if !cancelled() {
                    let result = waveform(&db, &request, &cancelled);
                    if !cancelled() {
                        emit(&out, &ui, Event::Wave(request.generation, result));
                    }
                }
            }
        });

        let (export, export_requests) = mpsc::channel::<(i64, Option<PathBuf>, bool)>();
        let ex_db = Catalog::new(&path);
        let ex_out = tx.clone();
        let ex_ui = ctx.clone();
        thread::spawn(move || export_projects(&ex_db, &export_requests, &ex_out, &ex_ui));
        let stop = cancel.clone();
        let ui = ctx.clone();
        thread::spawn(move || {
            let db = Catalog::new(path);
            while let Ok(command) = writes.recv() {
                let indexed = matches!(
                    command,
                    Write::Index(..)
                        | Write::Batch(_)
                        | Write::Recognition(..)
                        | Write::ImportPython(_)
                );
                let result = match command {
                    Write::ImportPython(source) => db
                        .import_python(&source, &vasilka_catalog::ImportOptions::default())
                        .map(|report| {
                            format!(
                                "Imported {} assets, {} projects and {} versions",
                                report.assets, report.projects, report.versions
                            )
                        }),
                    Write::Recover => {
                        let result = db.recover_renames().and_then(|_| db.recover_versions());
                        if let Err(error) = result {
                            emit(&tx, &ui, Event::Written(Err(error), false));
                        } else {
                            emit(&tx, &ui, Event::Tree(Tree::load(&db)));

                            let progress = std::cell::Cell::new(false);
                            let result = db.refresh_fl_projects(
                                false,
                                &|| stop.load(Relaxed),
                                &|library, done, total| {
                                    progress.set(true);
                                    let message = format!(
                                        "Checking FL Studio projects · {library} · {done}/{total}"
                                    );
                                    emit(&tx, &ui, Event::Progress(message));
                                },
                            );
                            match result {
                                Ok(0) if !progress.get() => {}
                                Ok(count) => emit(
                                    &tx,
                                    &ui,
                                    Event::Written(
                                        Ok(format!("FL Studio · {count} samples updated")),
                                        false,
                                    ),
                                ),
                                Err(error) => emit(&tx, &ui, Event::Written(Err(error), false)),
                            }
                        }
                        continue;
                    }
                    Write::Recognition(settings, action) => {
                        recognition(&db, &settings, action, &stop)
                    }
                    Write::Batch(batch) => run_batch(&db, *batch, &stop, &audio_pressure, &tx, &ui),
                    Write::Index(scan) => index(&db, scan, &stop, &audio_pressure, (&tx, &ui)),
                    Write::BatchFlags(ids, fav, hidden) => db
                        .set_users(&ids, fav, hidden, None, None, None)
                        .map(|_| "Sample flags updated".into()),
                    Write::User(id, class, bpm, midi) => db
                        .set_user(id, None, None, class.as_deref(), bpm, midi)
                        .map(|_| "Sample properties updated".into()),
                    Write::ResetUser(ids) => db
                        .reset_many_overrides(&ids)
                        .map(|_| "Sample properties reset".into()),
                    Write::Rename(id, name) => db
                        .rename_asset(id, &name)
                        .map(|path| format!("Renamed {}", path.display())),
                    Write::Trash(id, path) => crate::native_drag::trash(&path)
                        .and_then(|()| db.mark_asset_missing(id))
                        .map(|()| "File moved to the system trash".into()),
                    Write::Exclude(root, path, excluded) => db
                        .set_exclusion(&root, &path, excluded)
                        .map(|_| "Library folders updated".into()),
                    Write::FolderPref(path, color, main, favorite) => db
                        .folder_preference(
                            &path,
                            color.as_ref().map(|value| value.as_deref()),
                            main,
                            favorite,
                        )
                        .map(|_| "Folder updated".into()),
                    Write::ColorFolders => db
                        .color_main_folders()
                        .map(|_| "Main folder colors updated".into()),
                    Write::InheritLegacyColors(value) => db
                        .set_inherit_legacy_folder_colors(value)
                        .map(|_| "Folder color inheritance updated".into()),
                    Write::TagFolder(id, path, input) => db
                        .tag_folder(id, &path, &input)
                        .map(|_| "Folder tags updated".into()),
                    Write::Project(ProjectChange::Export(id, target)) => {
                        let _ = export.send((id, target, false));
                        continue;
                    }
                    Write::Project(change) => {
                        let select = matches!(
                            change,
                            ProjectChange::Create(_)
                                | ProjectChange::CreateWithFiles(..)
                                | ProjectChange::Import(_)
                        );
                        let auto = !matches!(
                            change,
                            ProjectChange::Export(..)
                                | ProjectChange::Delete(_)
                                | ProjectChange::Create(_)
                                | ProjectChange::CreateWithFiles(..)
                                | ProjectChange::Import(_)
                                | ProjectChange::Reorder(..)
                        );
                        match db.change_project(change) {
                            Ok((id, status)) => {
                                let projects = db.projects();
                                let requested_export = auto
                                    && projects.as_ref().is_ok_and(|projects| {
                                        projects
                                            .iter()
                                            .any(|project| project.id == id && project.auto_export)
                                    });
                                emit(
                                    &tx,
                                    &ui,
                                    Event::Projects(projects, select.then_some(id), Some(status)),
                                );
                                if requested_export {
                                    let _ = export.send((id, None, true));
                                }
                            }
                            Err(error) => emit(&tx, &ui, Event::Projects(Err(error), None, None)),
                        }
                        continue;
                    }
                    Write::Tag(id, tag, value) => db
                        .set_tags(&id, &tag, Some(value))
                        .map(|_| "Tag updated".into()),
                    Write::ExportTags(path) => db
                        .export_user_tags(&path)
                        .map(|count| format!("Exported {count} user tags")),
                    Write::ImportTags(path) => {
                        db.import_user_tags(&path).map(|(count, skipped)| {
                            format!("Imported {count} user tags · {skipped} already defined")
                        })
                    }
                    Write::EditTags(ids, added, removed, instrument) => db
                        .edit_tags_in_group(&ids, &added, &removed, instrument)
                        .map(|_| "Tags updated".into()),
                    Write::DefineTag(label, instrument) => db
                        .define_tag(&label, instrument)
                        .map(|_| format!("Created tag {label}")),
                    Write::FilenameAliases(tag, terms) => db
                        .set_filename_aliases(&tag, &terms)
                        .map(|count| format!("Filename rules saved · {count} matching samples")),
                    Write::SearchSynonyms(groups) => db
                        .set_search_synonyms(groups)
                        .map(|_| "Search synonyms saved".into()),
                    Write::Detach(id) => db
                        .set_library(id, Some(false), None)
                        .map(|_| "Library detached".into()),
                    Write::Save(workspace, done) => {
                        let saved = serde_json::to_value(workspace)
                            .map_err(Into::into)
                            .and_then(|value| db.set_setting(SETTINGS, 1, &value));
                        emit(&tx, &ui, Event::Saved(saved));
                        if let Some(done) = done {
                            let _ = done.send(());
                        }
                        continue;
                    }
                };
                emit(&tx, &ui, Event::Written(result, indexed));
            }
        });
        Self {
            read,
            random,
            random_generation,
            wave,
            write,
            events,
            cancel,
            browse_generation,
            wave_generation,
        }
    }
}

fn recognition(
    db: &Catalog,
    settings: &ClapSettings,
    action: Recognition,
    stop: &AtomicBool,
) -> Result<String> {
    let mut model = settings.open(db)?;
    match action {
        Recognition::Test(path) => {
            let result = model.analyze(&path, &|| stop.load(Relaxed))?;
            Ok(format!(
                "CLAP model validated · {}",
                serde_json::to_string(&result.accepted)?
            ))
        }
        Recognition::Classify(library) => {
            let report = db.classify(library, &mut model, &|| stop.load(Relaxed))?;
            if report.failed > 0 {
                return Err(format!(
                    "{} CLAP errors · {}",
                    report.failed,
                    report.errors.join(" · ")
                )
                .into());
            }
            let cancelled = if report.cancelled {
                " · cancelled"
            } else {
                ""
            };
            Ok(format!(
                "CLAP · {} analyzed · {} reused{cancelled}",
                report.analyzed, report.reused
            ))
        }
    }
}

fn index(
    db: &Catalog,
    scan: Scan,
    stop: &AtomicBool,
    pressure: &AtomicBool,
    (tx, ctx): (&Sender<Event>, &egui::Context),
) -> Result<String> {
    let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
    let (mut files, mut failed, mut empty_wavs) = (0, 0, 0);
    let mut errors = Vec::new();
    let mut libraries = std::collections::BTreeSet::new();
    for root in scan.roots {
        if stop.load(Relaxed) {
            break;
        }
        let report = db.index(
            &root,
            IndexOptions {
                workers: scan.workers,
                preferred: scan.preferred.as_deref(),
                force: scan.force,
                stop: &|| stop.load(Relaxed),
                defer: &|| pressure.load(Relaxed),
                progress: &|report| {
                    let Ok(mut at) = last.lock() else { return };
                    if at.elapsed() >= Duration::from_millis(150) {
                        *at = Instant::now();
                        emit(
                            tx,
                            ctx,
                            Event::Progress(format!(
                                "{} · {} discovered · {} analyzed",
                                root.display(),
                                report.discovered,
                                report.decoded,
                            )),
                        );
                    }
                },
                ..IndexOptions::default()
            },
        );
        match report {
            Ok(report) => {
                files += report.discovered;
                failed += report.failed;
                empty_wavs += report.skipped_empty_wavs;
                errors.extend(report.errors.into_iter().take(2));
                libraries.extend(report.library_id);
            }
            Err(error) => {
                failed += 1;
                errors.push(format!("{} · {error}", root.display()));
            }
        }
    }
    let mut semantic = String::new();
    if let Some(settings) = scan.clap
        && !libraries.is_empty()
        && !stop.load(Relaxed)
    {
        emit(tx, ctx, Event::IndexBrowseReady);
        emit(
            tx,
            ctx,
            Event::Progress("Analyzing local CLAP tags…".into()),
        );
        match settings.open(db) {
            Ok(mut model) => {
                let mut analyzed = 0;
                let mut reused = 0;
                for library in libraries {
                    if stop.load(Relaxed) {
                        break;
                    }
                    match db.classify(Some(library), &mut model, &|| stop.load(Relaxed)) {
                        Ok(report) => {
                            analyzed += report.analyzed;
                            reused += report.reused;
                            failed += report.failed;
                            errors.extend(report.errors.into_iter().take(2));
                        }
                        Err(error) => {
                            failed += 1;
                            errors.push(format!("CLAP · {error}"));
                        }
                    }
                }
                semantic = format!(" · CLAP {analyzed} analyzed · {reused} reused");
            }
            Err(error) => {
                semantic = format!(" · DSP and filename tags only · CLAP unavailable ({error})");
            }
        }
    }
    let status = if stop.load(Relaxed) {
        "Index cancelled"
    } else {
        "Index finished"
    };
    let detail = errors
        .first()
        .map_or(String::new(), |error| format!(" · {error}"));
    let skipped = if empty_wavs > 0 {
        format!(" · {empty_wavs} empty WAV files skipped")
    } else {
        String::new()
    };
    Ok(format!(
        "{status} · {files} discovered · {failed} failed{skipped}{semantic}{detail}"
    ))
}

fn waveform(db: &Catalog, request: &WaveRequest, cancelled: &dyn Fn() -> bool) -> Result<Wave> {
    let Some(id) = request.asset_id else {
        return transient_wave(request, cancelled);
    };
    let media = db.media(id)?.filter(|media| media.current);
    let mut wave = Wave {
        frames: media
            .as_ref()
            .and_then(|media| media.frames)
            .unwrap_or_default(),
        channels: media.as_ref().map_or(0, |media| media.channels as usize),
        rate: media.as_ref().map(|media| media.rate),
        step: 1,
        ..Wave::default()
    };
    if let Some(media) = media {
        wave.markers.forward_loop = media.forward_loop;
        wave.markers.unity_midi = media.unity_midi;
        wave.markers.cues = media
            .cues
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|cue| {
                Some(Cue {
                    id: u32::try_from(cue.get("id")?.as_u64()?).ok()?,
                    frame: cue.get("frame")?.as_u64()?,
                    label: cue
                        .get("label")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                })
            })
            .collect();
    }
    if wave.frames == 0 {
        return transient_wave(request, cancelled);
    }
    let (start, end) = request.view.unwrap_or((0, wave.frames));
    let start = start.min(wave.frames - 1);
    let end = end.clamp(start + 1, wave.frames);
    if end - start <= 2048 {
        match exact(&request.path, start, end, cancelled) {
            Ok((channels, bins)) => {
                wave.channels = channels;
                wave.first = start;
                wave.bins = bins;
                return Ok(wave);
            }
            Err(error) => wave.notice = Some(format!("Exact PCM unavailable · {error}")),
        }
    }

    // The finest cached level only has one peak per 256 frames.
    if end - start < 256 * 256
        && let Ok(detail) = transient_wave(request, cancelled)
    {
        return Ok(detail);
    }

    let (mut level, mut step) = (0, 256_u64);
    while (end - start).div_ceil(step) > 1024 {
        level += 1;
        step *= 4;
    }
    let first = start / step;
    let count = end.div_ceil(step) - first;
    match db.peak_tile_cancellable(id, level, first, count, cancelled) {
        Ok(tile) => {
            wave.frames = tile.frames;
            wave.channels = tile.channels;
            wave.first = tile.first_bin * tile.frames_per_bin;
            wave.step = tile.frames_per_bin;
            wave.bins = tile.bins.into_iter().flatten().collect();
        }
        Err(_) => return transient_wave(request, cancelled),
    }
    Ok(wave)
}

fn exact(
    path: &std::path::Path,
    start: u64,
    end: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<(usize, Vec<[f32; 2]>)> {
    let mut source = PcmSource::open(path)?;
    let channels = source.info().channels.count();
    source.seek_interleaved_cancellable(start, cancelled)?;
    let mut pcm = vec![0.0; (end - start) as usize * channels];
    let read = source.read_interleaved(&mut pcm)?;
    pcm.truncate(read * channels);
    Ok((
        channels,
        pcm.into_iter().map(|sample| [sample, sample]).collect(),
    ))
}

fn transient_wave(request: &WaveRequest, cancelled: &dyn Fn() -> bool) -> Result<Wave> {
    let path = &request.path;
    let mut source = PcmSource::open(path)?;
    let info = source.info();
    let channels = info.channels.count();
    let known_frames = request.frames.or(info.frames);
    let (start, end) = request.view.unwrap_or((0, u64::MAX));
    let expected = known_frames.unwrap_or(0);
    let span = end
        .min(known_frames.unwrap_or(u64::MAX))
        .saturating_sub(start);
    let mut step = if span == u64::MAX {
        256
    } else if span <= 2048 {
        1
    } else {
        span.div_ceil(1024)
    };
    source.seek_interleaved_cancellable(start, cancelled)?;
    let mut pcm = vec![0.0; 4096 * channels];
    let mut bins: Vec<[f32; 2]> = Vec::new();
    let mut at = start;
    let mut partial = 0;
    while at < end {
        if cancelled() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        let count = (end - at).min(4096) as usize;
        let got = source.read_interleaved(&mut pcm[..count * channels])?;
        if got == 0 {
            break;
        }
        for frame in pcm[..got * channels].chunks_exact(channels) {
            if partial == 0 {
                if bins.len() == 2048 * channels {
                    merge_bins(&mut bins, channels);
                    step *= 2;
                }
                bins.extend(frame.iter().map(|&sample| [sample, sample]));
            } else {
                let last = bins.len() - channels;
                for (pair, &sample) in bins[last..].iter_mut().zip(frame) {
                    pair[0] = pair[0].min(sample);
                    pair[1] = pair[1].max(sample);
                }
            }
            partial = (partial + 1) % step;
        }
        at += got as u64;
    }
    let frames = if request.view.is_none() {
        at
    } else {
        expected.max(at)
    };
    let mut markers = wave_markers(path).unwrap_or_default();
    markers.forward_loop = markers
        .forward_loop
        .filter(|&(start, end)| start < end && end <= frames);
    markers.cues.retain(|cue| cue.frame <= frames);
    Ok(Wave {
        frames,
        channels,
        first: start,
        step,
        bins,
        rate: Some(info.sample_rate),
        markers,
        notice: (frames == 0).then(|| "No playable frames".into()),
    })
}

fn merge_bins(bins: &mut Vec<[f32; 2]>, channels: usize) {
    for index in 0..bins.len() / (2 * channels) {
        for channel in 0..channels {
            let [a, b] = bins[(2 * index) * channels + channel];
            let [c, d] = bins[(2 * index + 1) * channels + channel];
            bins[index * channels + channel] = [a.min(c), b.max(d)];
        }
    }
    bins.truncate(bins.len() / 2);
}

pub struct Batch {
    pub files: Vec<PathBuf>,
    pub libraries: Vec<i64>,
    pub folder: PathBuf,
    pub trim: bool,
    pub normalize: bool,
    pub include_versions: bool,
    pub threshold: f32,
}

fn run_batch(
    db: &Catalog,
    batch: Batch,
    stop: &AtomicBool,
    pressure: &AtomicBool,
    tx: &Sender<Event>,
    ctx: &egui::Context,
) -> Result<String> {
    use serde_json::json;
    use vasilka_media::{Clip, Effect, Encoding};
    let mut files = batch.files;
    if files.is_empty() {
        let mut sources = std::collections::BTreeSet::new();
        let scopes = if batch.libraries.is_empty() {
            vec![None]
        } else {
            batch.libraries.into_iter().map(Some).collect()
        };
        for library in scopes {
            let mut query = Search {
                library,
                limit: PAGE,
                ..Search::default()
            };
            loop {
                if stop.load(Relaxed) {
                    break;
                }
                let rows = db.search(&query)?;
                let Some(last) = rows.last() else {
                    break;
                };
                query.after_id = last.id;
                sources.extend(rows.into_iter().map(|row| row.source));
            }
        }
        files.extend(sources);
    }
    let mut report = Vec::new();
    let mut saved = 0;
    for (index, source) in files.iter().enumerate() {
        if stop.load(Relaxed) {
            break;
        }
        while pressure.load(Relaxed) && !stop.load(Relaxed) {
            thread::sleep(Duration::from_millis(10));
        }
        if stop.load(Relaxed) {
            break;
        }
        emit(
            tx,
            ctx,
            Event::Progress(format!(
                "Batch · {} / {} · {}",
                index + 1,
                files.len(),
                source.display()
            )),
        );
        let result = (|| -> Result<Option<PathBuf>> {
            if !batch.include_versions
                && db
                    .versions(source)?
                    .iter()
                    .any(|version| version.path == *source)
            {
                return Ok(None);
            }
            let mut clip = Clip::load(source)?;
            let frames = clip.frames();
            let peak = clip.data.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
            let target = 10.0_f32.powf(-1.0 / 20.0);
            let peak_changes = batch.normalize && peak > 0.0 && (target - peak).abs() > 1e-5;
            if batch.trim && clip.markers.forward_loop.is_none() {
                clip.apply(0..clip.frames(), &Effect::TrimSilence(batch.threshold))?;
            }
            if batch.normalize {
                clip.normalize(0..clip.frames(), -1.0);
            }
            if clip.frames() == frames && !peak_changes {
                return Ok(None);
            }
            let recipe = json!({"batch":{"trim_silence":batch.trim,"normalize":batch.normalize,"threshold":batch.threshold},"loop":clip.markers.forward_loop});
            db.save_version(source, &batch.folder, &clip, Encoding::Pcm24, &recipe)
                .map(Some)
        })();
        match result {
            Ok(Some(path)) => {
                saved += 1;
                report.push(json!({"source":source,"output":path}));
            }
            Ok(None) => report.push(json!({"source":source,"skipped":true})),
            Err(error) => report.push(json!({"source":source,"error":error.to_string()})),
        }
    }
    std::fs::create_dir_all(&batch.folder)?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    let report_path = batch.folder.join(format!("batch-{timestamp}.json"));
    let mut pending = tempfile::NamedTempFile::new_in(&batch.folder)?;
    serde_json::to_writer_pretty(
        &mut pending,
        &json!({"cancelled":stop.load(Relaxed),"items":report}),
    )?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(&report_path)?;
    Ok(format!(
        "Batch saved {saved} versions · {}",
        report_path.display()
    ))
}

fn export_projects(
    db: &Catalog,
    commands: &Receiver<(i64, Option<PathBuf>, bool)>,
    events: &Sender<Event>,
    ctx: &egui::Context,
) {
    let mut automatic = BTreeMap::new();
    loop {
        let delay = automatic
            .values()
            .copied()
            .min()
            .map_or(Duration::from_secs(30), |at: Instant| {
                at.saturating_duration_since(Instant::now())
            });
        let mut jobs = Vec::new();
        match commands.recv_timeout(delay) {
            Ok((id, _, true)) => {
                automatic.insert(id, Instant::now() + Duration::from_millis(350));
            }
            Ok((id, target, false)) => {
                automatic.remove(&id);
                jobs.push((id, target));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        automatic.retain(|&id, at| {
            if *at <= now {
                jobs.push((id, None));
                false
            } else {
                true
            }
        });
        for (id, target) in jobs {
            let result = db
                .change_project(ProjectChange::Export(id, target))
                .map(|(_, status)| status);
            emit(events, ctx, Event::Written(result, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, io::Write as _};

    #[test]
    fn workspace_preserves_panel_visibility_and_waveform_mode() {
        let defaults: Workspace = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(
            defaults.show_sample_view && defaults.show_sample_list && defaults.toolbar.timeline
        );
        let mut workspace = defaults;
        workspace.show_sample_list = false;
        workspace.toolbar.timeline = false;
        workspace.timeline.wave_mode = crate::timeline::WaveMode::Dual;
        let restored: Workspace =
            serde_json::from_value(serde_json::to_value(&workspace).unwrap()).unwrap();
        assert_eq!(restored, workspace);
    }

    #[test]
    fn filtering_instruments_and_character_groups_uses_independent_alternatives() {
        let filters = Filters {
            tag_tiles: [
                ["bright".into(), "dark".into()].to_vec(),
                vec!["kicks".into()],
            ],
            rejected: "silent".into(),
            ..Default::default()
        };
        assert_eq!(
            filters.search(0).tag_groups,
            vec![vec!["bright", "dark"], vec!["kicks"]]
        );
        assert_eq!(filters.search(0).reject_tags, vec!["silent"]);
    }

    #[test]
    fn single_type_limits_both_tag_groups_to_one_selection() {
        let mut filters = Filters {
            tag_tiles: [vec!["bright".into(), "dark".into()], vec!["kicks".into()]],
            rejected: "silent".into(),
            single_type: true,
            ..Default::default()
        };
        filters.limit_to_single_tag(Some("bright"));
        assert_eq!(filters.search(0).tag_groups, vec![vec!["bright"]]);
        assert!(filters.search(0).reject_tags.is_empty());

        for (group, id) in [(0, "dark"), (1, "kicks"), (0, "tonal")] {
            filters.toggle_tag_tile(group, id, false);
            assert_eq!(filters.search(0).tag_groups, vec![vec![id]]);
        }
        filters.toggle_tag_tile(1, "kicks", true);
        assert_eq!(filters.search(0).reject_tags, vec!["kicks"]);
        assert!(filters.search(0).tag_groups.is_empty());
        filters.toggle_tag_tile(0, "<no tag>", false);
        assert!(filters.search(0).reject_tags.is_empty());
        assert_eq!(filters.search(0).tag_groups, vec![vec!["<no tag>"]]);
        filters.toggle_tag_tile(0, "<no tag>", false);
        assert!(filters.search(0).tag_groups.is_empty());
    }

    #[test]
    fn random_skips_invalid_files_in_similar_and_explore() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("samples");
        std::fs::create_dir(&library).unwrap();
        let paths = [library.join("broken.wav"), library.join("intact.wav")];
        let clip = vasilka_media::Clip {
            data: vec![0.4; 2048],
            rate: 8000,
            channels: 1,
            markers: Default::default(),
        };
        for path in &paths {
            vasilka_catalog::save_wav(path, &clip, vasilka_media::Encoding::Pcm16).unwrap();
        }
        let db = Catalog::new(temp.path().join("catalog.sqlite"));
        db.index(&library, IndexOptions::default()).unwrap();
        let ids = paths
            .iter()
            .map(|path| {
                db.search(&Search {
                    text: path.file_stem().unwrap().to_string_lossy().into(),
                    ..Search::default()
                })
                .unwrap()
                .remove(0)
                .id
            })
            .collect();
        std::fs::write(&paths[0], b"RIFF").unwrap();

        let ranked = RandomSource::Similar(Filters::default(), ids);
        let explored = RandomSource::Explore(paths.to_vec());
        assert!(matches!(ranked.pick(&db, &|| false).unwrap(),
            Some(RandomSample::Catalog(row)) if row.source == paths[1].canonicalize().unwrap()));
        assert!(matches!(explored.pick(&db, &|| false).unwrap(),
            Some(RandomSample::Explore(path)) if path == paths[1]));
    }

    #[test]
    fn transient_wave_keeps_channels_and_reads_exact_source_frames() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("stereo.wav");
        let frames = 6200_u32;
        let mut file = File::create(&path).unwrap();
        let data_bytes = frames * 4;
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0").unwrap();
        file.write_all(&48_000_u32.to_le_bytes()).unwrap();
        file.write_all(&192_000_u32.to_le_bytes()).unwrap();
        file.write_all(b"\x04\0\x10\0data").unwrap();
        file.write_all(&data_bytes.to_le_bytes()).unwrap();
        for index in 0..frames {
            let frame = if index == frames - 1 {
                [8192_i16, -8192]
            } else {
                [-16384, 16384]
            };
            file.write_all(&frame[0].to_le_bytes()).unwrap();
            file.write_all(&frame[1].to_le_bytes()).unwrap();
        }
        drop(file);

        let mut request = WaveRequest {
            generation: 1,
            path,
            asset_id: None,
            frames: None,
            view: None,
        };
        let overview = transient_wave(&request, &|| false).unwrap();
        assert_eq!(
            (overview.frames, overview.channels, overview.rate),
            (u64::from(frames), 2, Some(48_000))
        );
        assert!(overview.step > 1);
        assert!(overview.bins.len() <= 4096);
        assert_eq!(
            &overview.bins[overview.bins.len() - 2..],
            &[[-0.5, 0.25], [-0.25, 0.5]]
        );

        let end = u64::from(frames);
        request.frames = Some(end);
        request.view = Some((end - 2, end));
        let zoom = transient_wave(&request, &|| false).unwrap();
        assert_eq!((zoom.first, zoom.frames, zoom.step), (end - 2, end, 1));
        assert_eq!(
            zoom.bins,
            [[-0.5, -0.5], [0.5, 0.5], [0.25, 0.25], [-0.25, -0.25]]
        );
    }
}
