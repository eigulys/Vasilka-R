use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use eframe::egui;
use vasilka_media::{PcmSource, is_audio_candidate};
use walkdir::WalkDir;

pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub display: String,
    pub frames: Option<u64>,
    pub rate: u32,
    pub channels: usize,
    pub bits: Option<u32>,
    search: String,
}

#[derive(Default)]
pub struct Folder {
    pub count: usize,
    pub children: BTreeMap<std::ffi::OsString, Folder>,
}

pub struct Listing {
    pub root: PathBuf,
    pub folders: Folder,
    pub entries: Vec<Entry>,
    pub skipped: usize,
}

pub struct Explore {
    pub open: bool,
    pub root: Option<PathBuf>,
    pub listing: Option<Listing>,
    pub folder: PathBuf,
    pub query: String,
    pub visible: Vec<usize>,
    pub selected: Option<PathBuf>,
    pub pending: bool,
    latest: Arc<AtomicU64>,
    commands: Sender<(u64, PathBuf)>,
    events: Receiver<(u64, io::Result<Listing>)>,
}

impl Explore {
    pub fn spawn(ctx: &egui::Context) -> Self {
        let (commands, requests) = mpsc::channel::<(u64, PathBuf)>();
        let (tx, events) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let generation = latest.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            while let Ok((mut id, mut root)) = requests.recv() {
                while let Ok(newer) = requests.try_recv() {
                    (id, root) = newer;
                }
                let cancelled = || generation.load(Relaxed) != id;
                if !cancelled() {
                    let result = scan(&root, &cancelled);
                    if !cancelled() && tx.send((id, result)).is_ok() {
                        ctx.request_repaint();
                    }
                }
            }
        });
        Self {
            open: false,
            root: None,
            listing: None,
            folder: PathBuf::new(),
            query: String::new(),
            visible: Vec::new(),
            selected: None,
            pending: false,
            latest,
            commands,
            events,
        }
    }

    pub fn load(&mut self, root: PathBuf) {
        if self.root.as_ref() != Some(&root) {
            self.folder.clear();
            self.listing = None;
            self.selected = None;
            self.visible.clear();
        }
        let id = self.latest.fetch_add(1, Relaxed) + 1;
        self.root = Some(root.clone());
        self.pending = self.commands.send((id, root)).is_ok();
    }

    pub fn cancel(&mut self) {
        self.latest.fetch_add(1, Relaxed);
        self.pending = false;
    }

    pub fn poll(&mut self) -> Option<io::Error> {
        while let Ok((id, result)) = self.events.try_recv() {
            if id != self.latest.load(Relaxed) {
                continue;
            }
            self.pending = false;
            match result {
                Ok(listing) => {
                    let scope = listing.root.join(&self.folder);
                    if !self.folder.as_os_str().is_empty()
                        && !listing
                            .entries
                            .iter()
                            .any(|entry| entry.path.starts_with(&scope))
                    {
                        self.folder.clear();
                    }
                    if self.selected.as_ref().is_some_and(|path| {
                        !listing.entries.iter().any(|entry| &entry.path == path)
                    }) {
                        self.selected = None;
                    }
                    self.listing = Some(listing);
                    self.filter();
                }
                Err(error) => return Some(error),
            }
        }
        None
    }

    pub fn get(&self, index: usize) -> Option<&Entry> {
        let listing = self.listing.as_ref()?;
        self.visible
            .get(index)
            .and_then(|index| listing.entries.get(*index))
    }

    pub fn current(&self) -> Option<&Entry> {
        let listing = self.listing.as_ref()?;
        let path = self.selected.as_ref()?;
        let index = listing
            .entries
            .binary_search_by(|entry| entry.path.cmp(path))
            .ok()?;
        listing.entries.get(index)
    }

    pub fn filter(&mut self) {
        self.visible.clear();
        let Some(listing) = &self.listing else { return };
        let query = self.query.to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        let scope = listing.root.join(&self.folder);
        self.visible.extend(
            listing
                .entries
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| {
                    (entry.path.starts_with(&scope)
                        && terms.iter().all(|term| {
                            term.strip_prefix('-')
                                .filter(|term| !term.is_empty())
                                .map_or_else(
                                    || entry.search.contains(term),
                                    |term| !entry.search.contains(term),
                                )
                        }))
                    .then_some(index)
                }),
        );
    }
}

fn scan(root: &Path, cancelled: &dyn Fn() -> bool) -> io::Result<Listing> {
    // Surface root errors separately from unreadable entries below a valid root.
    std::fs::read_dir(root)?;
    let mut listing = Listing {
        root: root.into(),
        folders: Folder::default(),
        entries: Vec::new(),
        skipped: 0,
    };
    let walker = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            !name.starts_with("._")
                && ![
                    "__MACOSX",
                    ".AppleDouble",
                    ".git",
                    ".venv",
                    ".sample-atlas-exports",
                ]
                .iter()
                .any(|ignored| name.eq_ignore_ascii_case(ignored))
        });
    for entry in walker {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                listing.skipped += 1;
                continue;
            }
        };
        let path = entry.path();
        if !entry.file_type().is_file() || !is_audio_candidate(path) {
            continue;
        }
        let info = match PcmSource::open_native(path) {
            Ok(source) => source.info(),
            Err(_) => {
                listing.skipped += 1;
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let display = path.display().to_string();
        let relative = path
            .strip_prefix(root)
            .unwrap_or(path)
            .parent()
            .unwrap_or(Path::new(""));
        let mut folder = &mut listing.folders;
        folder.count += 1;
        for component in relative.components() {
            folder = folder
                .children
                .entry(component.as_os_str().into())
                .or_default();
            folder.count += 1;
        }
        listing.entries.push(Entry {
            path: path.into(),
            name,
            frames: info.frames,
            rate: info.sample_rate,
            channels: info.channels.count(),
            bits: info.bits_per_sample,
            search: display.to_lowercase(),
            display,
        });
    }
    listing.entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(listing)
}
