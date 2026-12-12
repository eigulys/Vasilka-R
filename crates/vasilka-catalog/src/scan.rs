use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::UNIX_EPOCH,
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use walkdir::{DirEntry, WalkDir};

use crate::{
    Catalog, Result,
    analysis::{self, Analysis},
    bump, flp, folder, invalid, now,
    paths::{self, Stamp},
    refresh_folder_counts, tags, tempo,
};

const BATCH: usize = 128;
const DECODE: &str = "decode";
const FILE_HASH: &str = "file-hash";
const DECODE_SIGNATURE: &str = "media-v2/dsp-v1/peaks-v1/pcm-sha256/tags-v1/tempo-v2";

#[derive(Default)]
struct Discovery {
    folders: HashMap<PathBuf, i64>,
    projects: flp::Projects,
}

pub struct IndexOptions<'a> {
    pub force: bool,
    pub workers: usize,
    pub preferred: Option<&'a Path>,
    pub cache_bytes: u64,
    pub stop: &'a (dyn Fn() -> bool + Sync),
    pub defer: &'a (dyn Fn() -> bool + Sync),
    pub progress: &'a (dyn Fn(&IndexReport) + Sync),
    pub heartbeat: &'a (dyn Fn() + Sync),
}

impl IndexOptions<'_> {
    pub fn worker_limit() -> usize {
        std::thread::available_parallelism().map_or(1, usize::from)
    }

    pub fn analysis_workers(requested: usize, available: usize) -> usize {
        if requested == 0 {
            available.saturating_sub(2).clamp(1, 4)
        } else {
            requested.min(available.max(1))
        }
    }
}

impl Default for IndexOptions<'_> {
    fn default() -> Self {
        let workers = Self::analysis_workers(0, Self::worker_limit());
        Self {
            force: false,
            workers,
            preferred: None,
            cache_bytes: 2 * 1024 * 1024 * 1024,
            stop: &|| false,
            defer: &|| false,
            progress: &|_| {},
            heartbeat: &|| {},
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct IndexReport {
    pub library_id: Option<i64>,
    pub discovered: usize,
    pub skipped_empty_wavs: usize,
    pub decoded: usize,
    pub file_hashes: usize,
    pub peak_bytes_written: u64,
    pub reused: usize,
    pub failed: usize,
    pub changed_during_read: usize,
    pub marked_missing: usize,
    pub complete_walk: bool,
    pub cancelled: bool,
    pub errors: Vec<String>,
}

impl IndexReport {
    fn error(&mut self, message: impl Into<String>) {
        self.failed += 1;
        if self.errors.len() < 32 {
            self.errors.push(message.into());
        }
    }
}

struct Discovered {
    path: PathBuf,
    stamp: Stamp,
    empty_wave: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Decode,
    Hash,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Self::Decode => DECODE,
            Self::Hash => FILE_HASH,
        }
    }
    fn signature(self) -> &'static str {
        match self {
            Self::Decode => DECODE_SIGNATURE,
            Self::Hash => analysis::HASH_VERSION,
        }
    }
}

struct Work {
    id: i64,
    generation: i64,
    path: PathBuf,
    stamp: Stamp,
    stage: Stage,
}

enum Product {
    Decoded(Box<Analysis>),
    Hash(String),
}
enum Outcome {
    Ready(Product),
    Stale,
    Cancelled,
    Failed(String),
}

impl Catalog {
    pub fn index(&self, root: &Path, options: IndexOptions<'_>) -> Result<IndexReport> {
        self.index_inner(root, options, None)
    }

    pub fn index_file(&self, source: &Path, options: IndexOptions<'_>) -> Result<IndexReport> {
        let path = source.canonicalize()?;
        if !path.is_file() || !vasilka_media::is_audio_candidate(&path) {
            return Err(crate::invalid("Choose a supported audio file"));
        }
        let parent = path
            .parent()
            .ok_or_else(|| crate::invalid("Source needs a parent folder"))?;
        let mut roots = self
            .libraries()?
            .into_iter()
            .filter(|library| library.enabled)
            .filter(|library| contained_relative(&library.root, &path).is_some())
            .collect::<Vec<_>>();
        roots.sort_by_key(|library| std::cmp::Reverse(library.root.components().count()));
        let mut root = parent.to_path_buf();
        for candidate in roots {
            let excluded = self
                .exclusions(candidate.id)?
                .into_iter()
                .any(|folder| contained_relative(&folder, &path).is_some());
            if !excluded {
                root = candidate.root;
                break;
            }
        }
        self.index_inner(&root, options, Some(&path))
    }

    fn index_inner(
        &self,
        root: &Path,
        mut options: IndexOptions<'_>,
        only: Option<&Path>,
    ) -> Result<IndexReport> {
        options.workers =
            IndexOptions::analysis_workers(options.workers, IndexOptions::worker_limit());
        let mut writer = self.writer()?;
        let mut report = IndexReport::default();
        let root = match root.canonicalize().and_then(|p| {
            if p.is_dir() {
                Ok(p)
            } else {
                Err(std::io::Error::other("root is not a directory"))
            }
        }) {
            Ok(path) => path,
            Err(error) => {
                let absolute = std::path::absolute(root)?;
                writer.db.execute(
                    "UPDATE libraries SET online=0 WHERE root_key=?1",
                    [paths::key(&absolute)],
                )?;
                report.error(format!("{}: {error}", root.display()));
                return Ok(report);
            }
        };
        fs::create_dir_all(&self.cache)?;
        let abandoned: bool = writer.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE state='running')",
            [],
            |r| r.get(0),
        )?;
        let recorded: u64 = writer.db.query_row(
            "SELECT coalesce(sum(size),0) FROM peak_artifacts",
            [],
            |r| r.get(0),
        )?;
        let cached_bytes = if abandoned || recorded > options.cache_bytes {
            self.cleanup_peaks(&mut writer.db, options.cache_bytes)?
        } else {
            recorded
        };
        let (library, epoch) = {
            let tx = writer.db.transaction()?;
            tags::seed(&tx)?;
            let (id, epoch) = tx.query_row(
                "INSERT INTO libraries(root_key,root,display_path,name,position,online,epoch)
                 VALUES (?1,?2,?3,?4,coalesce((SELECT max(position)+1 FROM libraries),0),1,1)
                 ON CONFLICT(root_key) DO UPDATE SET enabled=1,online=1,epoch=epoch+1,root=excluded.root
                 RETURNING id,epoch", params![paths::key(&root),paths::encode(&root),paths::display(&root),paths::filename(&root)],
                |r| Ok((r.get(0)?,r.get(1)?)),
            )?;
            tx.execute(
                "UPDATE jobs SET state='pending',error=NULL WHERE state='running'",
                [],
            )?;
            bump(&tx, "browse")?;
            tx.commit()?;
            (id, epoch)
        };
        report.library_id = Some(library);
        let exclusions = exclusions(&writer.db, library)?;
        let mut discovery = Discovery::default();
        let mut candidates = Vec::with_capacity(BATCH);
        if let Some(path) = only {
            candidates.push(path.to_path_buf());
        }
        let mut last_commit = std::time::Instant::now();
        let mut complete = true;
        let walk = WalkDir::new(&root)
            .follow_links(false)
            .follow_root_links(false)
            .max_open(16)
            .into_iter()
            .filter_entry(|entry| included(entry, &root, &exclusions));
        for item in walk.take(if only.is_some() { 0 } else { usize::MAX }) {
            (options.heartbeat)();
            if (options.stop)() {
                complete = false;
                report.cancelled = true;
                break;
            }
            match item {
                Ok(entry)
                    if entry.file_type().is_file()
                        && vasilka_media::is_audio_candidate(entry.path()) =>
                {
                    candidates.push(entry.into_path());
                }
                Ok(_) => {}
                Err(error) => {
                    complete = false;
                    report.error(error.to_string());
                }
            }
            if candidates.len() >= BATCH
                || (!candidates.is_empty() && last_commit.elapsed().as_millis() >= 50)
            {
                let mut batch =
                    probe_candidates(&mut candidates, &options, &mut report, &mut complete);
                commit_discovery(
                    &mut writer.db,
                    (library, epoch),
                    &root,
                    &mut batch,
                    &mut discovery,
                    options.force,
                    &mut report,
                )?;
                last_commit = std::time::Instant::now();
                (options.progress)(&report);
            }
        }
        let mut batch = probe_candidates(&mut candidates, &options, &mut report, &mut complete);
        commit_discovery(
            &mut writer.db,
            (library, epoch),
            &root,
            &mut batch,
            &mut discovery,
            options.force,
            &mut report,
        )?;
        if complete && !root.is_dir() {
            complete = false;
            report.error("library disappeared during discovery");
        }
        if !report.cancelled {
            let pending = self.queue(
                &mut writer.db,
                library,
                epoch,
                &options,
                &mut report,
                cached_bytes,
            )?;
            if !report.cancelled {
                report.reused = report.discovered.saturating_sub(pending);
            }
        }
        report.cancelled |= (options.stop)();
        report.complete_walk = only.is_none() && complete && !report.cancelled;
        {
            let tx = writer.db.transaction()?;
            if report.complete_walk {
                mark_projects_current(&tx, library)?;
                report.marked_missing = tx.execute(
                    "UPDATE library_assets SET missing=1 WHERE library_id=?1 AND seen_epoch<>?2 AND missing=0 AND excluded=0
                     AND NOT EXISTS(SELECT 1 FROM versions v JOIN assets a ON a.path_key=v.path_key
                         WHERE a.id=library_assets.asset_id AND v.state<>'ready')",
                    params![library,epoch],
                )?;
                tx.execute(
                    "UPDATE assets SET missing=NOT EXISTS(SELECT 1 FROM library_assets a WHERE a.asset_id=assets.id AND a.missing=0)
                     WHERE id IN (SELECT asset_id FROM library_assets WHERE library_id=?1 AND missing=1)",[library])?;
            }
            refresh_folder_counts(&tx, library)?;
            bump(&tx, "browse")?;
            tx.commit()?;
        }
        if report.peak_bytes_written > 0 || report.changed_during_read > 0 || report.cancelled {
            self.cleanup_peaks(&mut writer.db, options.cache_bytes)?;
        }
        (options.progress)(&report);
        Ok(report)
    }

    fn queue(
        &self,
        db: &mut Connection,
        library: i64,
        epoch: i64,
        options: &IndexOptions<'_>,
        report: &mut IndexReport,
        mut cached_bytes: u64,
    ) -> Result<usize> {
        let mut pending = 0;
        let mut cursor = 0;
        let max_workers = options.workers;
        let limit = max_workers * 16;
        let preferred = options
            .preferred
            .and_then(|path| path.canonicalize().ok())
            .map(|p| paths::key(&p));
        let mut first = true;
        loop {
            while (options.defer)() && !(options.stop)() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if (options.stop)() {
                report.cancelled = true;
                break;
            }
            let work = {
                let selected = if first { preferred.as_deref() } else { None };
                let skip = if first { None } else { preferred.as_deref() };
                let mut stmt = db.prepare_cached(
                    "SELECT a.id,a.generation,a.path,a.size,a.mtime_ns,a.file_identity,coalesce(d.state,'pending'),coalesce(h.state,'pending')
                     FROM library_assets la JOIN assets a ON a.id=la.asset_id
                     LEFT JOIN jobs d ON d.asset_id=a.id AND d.generation=a.generation AND d.stage='decode' AND d.signature=?5
                     LEFT JOIN jobs h ON h.asset_id=a.id AND h.generation=a.generation AND h.stage='file-hash' AND h.signature=?6
                     WHERE la.library_id=?1 AND la.seen_epoch=?2 AND la.excluded=0 AND la.missing=0
                       AND a.id>?3 AND (?7 IS NULL OR a.path_key=?7) AND (?8 IS NULL OR a.path_key<>?8)
                       AND (d.state IS NOT 'ready' OR h.state IS NOT 'ready')
                     ORDER BY a.id LIMIT ?4",
                )?;
                stmt.query_map(
                    params![
                        library,
                        epoch,
                        cursor,
                        limit as i64,
                        DECODE_SIGNATURE,
                        analysis::HASH_VERSION,
                        selected,
                        skip
                    ],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, Vec<u8>>(2)?,
                            Stamp {
                                size: r.get(3)?,
                                mtime: r.get(4)?,
                                identity: r.get(5)?,
                            },
                            r.get::<_, String>(6)?,
                            r.get::<_, String>(7)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
            };
            if !first || preferred.is_none() {
                let Some(last) = work.last() else {
                    break;
                };
                cursor = last.0;
            }
            first = false;
            pending += work.len();
            let mut tasks = Vec::with_capacity(work.len() * 2);
            for (id, generation, path, stamp, decode, hash) in work {
                for (stage, state) in [(Stage::Decode, decode), (Stage::Hash, hash)] {
                    if state != "ready" {
                        tasks.push(Work {
                            id,
                            generation,
                            path: paths::decode(&path),
                            stamp: stamp.clone(),
                            stage,
                        });
                    }
                }
            }
            if tasks.is_empty() {
                continue;
            }
            let tx = db.transaction()?;
            for work in &tasks {
                job(&tx, work, "running", None)?;
            }
            tx.commit()?;
            let before = report.peak_bytes_written;
            self.execute_work(db, options, report, &tasks, max_workers)?;
            cached_bytes = cached_bytes.saturating_add(report.peak_bytes_written - before);
            if cached_bytes > options.cache_bytes {
                cached_bytes = self.cleanup_peaks(db, options.cache_bytes)?;
            }
            (options.progress)(report);
        }
        Ok(pending)
    }

    fn execute_work(
        &self,
        db: &mut Connection,
        options: &IndexOptions<'_>,
        report: &mut IndexReport,
        tasks: &[Work],
        max_workers: usize,
    ) -> Result<()> {
        let next = AtomicUsize::new(0);
        let (sender, receiver) = mpsc::sync_channel(max_workers);
        // Keep SQLite and durable publication on the caller's single writer.
        std::thread::scope(|scope| {
            let receiver = receiver;
            for _ in 0..max_workers.min(tasks.len()) {
                let sender = sender.clone();
                let cursor = &next;
                scope.spawn(move || {
                    while let Some(task) = tasks.get(cursor.fetch_add(1, Ordering::Relaxed)) {
                        let outcome = compute(task, &self.cache, options);
                        if let Err(failure) = sender.send((task, outcome)) {
                            remove_unpublished(&self.cache, &failure.0.1);
                            break;
                        }
                    }
                });
            }
            drop(sender);
            while let Ok(first) = receiver.recv() {
                let mut completed = vec![first];
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(25);
                while completed.len() < BATCH
                    && let Ok(result) = receiver
                        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                {
                    completed.push(result);
                }
                let tx = db.transaction()?;
                for (task, outcome) in completed {
                    (options.heartbeat)();
                    let current: bool = tx.query_row(
                        "SELECT generation=?2 FROM assets WHERE id=?1",
                        params![task.id, task.generation],
                        |r| r.get(0),
                    )?;
                    let outcome = if current
                        && Stamp::read(&task.path).is_ok_and(|stamp| stamp == task.stamp)
                    {
                        outcome
                    } else {
                        remove_unpublished(&self.cache, &outcome);
                        Outcome::Stale
                    };
                    match outcome {
                        Outcome::Ready(result) => {
                            match result {
                                Product::Decoded(result) => {
                                    report.peak_bytes_written += result
                                        .artifact
                                        .as_ref()
                                        .map_or(0, |artifact| artifact.size);
                                    publish(&tx, task, &result)?;
                                    bump(&tx, "features")?;
                                    bump(&tx, "browse")?;
                                    report.decoded += 1;
                                }
                                Product::Hash(value) => {
                                    hash(&tx, task, "file", &value, Some(task.stamp.size))?;
                                    report.file_hashes += 1;
                                }
                            }
                            job(&tx, task, "ready", None)?;
                        }
                        Outcome::Failed(error) => {
                            job(&tx, task, "failed", Some(&error))?;
                            report.error(format!(
                                "{} [{}]: {error}",
                                task.path.display(),
                                task.stage.name()
                            ));
                        }
                        Outcome::Stale => {
                            report.changed_during_read += 1;
                            job(
                                &tx,
                                task,
                                "stale",
                                Some(
                                    "size, modification time or file identity changed during read",
                                ),
                            )?;
                        }
                        Outcome::Cancelled => {
                            report.cancelled = true;
                            job(&tx, task, "pending", None)?;
                        }
                    }
                }
                tx.commit()?;
            }
            Ok(())
        })
    }
}

fn probe_candidates(
    candidates: &mut Vec<PathBuf>,
    options: &IndexOptions<'_>,
    report: &mut IndexReport,
    complete: &mut bool,
) -> Vec<Discovered> {
    let paths = std::mem::take(candidates);
    let stat = |path: PathBuf| {
        (options.heartbeat)();
        let probe = Stamp::read(&path).and_then(|stamp| {
            let empty_wave = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
                && vasilka_media::wave_has_no_audio(&path)?;
            if empty_wave && Stamp::read(&path)? != stamp {
                return Err(std::io::Error::other("WAV changed during discovery"));
            }
            Ok((stamp, empty_wave))
        });
        (path, probe)
    };
    // Keep at most two metadata requests in flight on one volume and preserve discovery order.
    let result = if paths.len() > 1 && options.workers > 1 {
        let (first, second) = paths.split_at(paths.len().div_ceil(2));
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| first.iter().cloned().map(stat).collect::<Vec<_>>());
            let second: Vec<_> = second.iter().cloned().map(stat).collect();
            let mut first = worker.join().expect("metadata worker");
            first.extend(second);
            first
        })
    } else {
        paths.into_iter().map(stat).collect()
    };
    candidates.reserve(BATCH);
    result
        .into_iter()
        .filter_map(|(path, probe)| match probe {
            Ok((stamp, empty_wave)) => Some(Discovered {
                path,
                stamp,
                empty_wave,
            }),
            Err(error) => {
                *complete = false;
                report.error(format!("{}: {error}", paths::display(&path)));
                None
            }
        })
        .collect()
}

fn included(entry: &DirEntry, root: &Path, exclusions: &[PathBuf]) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    let name = entry.file_name().to_string_lossy();
    !name.starts_with("._")
        && !name.eq_ignore_ascii_case("__MACOSX")
        && !entry
            .path()
            .strip_prefix(root)
            .is_ok_and(|relative| exclusions.iter().any(|prefix| relative.starts_with(prefix)))
}

fn exclusions(db: &Connection, library: i64) -> Result<Vec<PathBuf>> {
    let mut statement = db.prepare("SELECT path FROM exclusions WHERE library_id=?1")?;
    let rows = statement.query_map([library], |r| r.get::<_, Vec<u8>>(0))?;
    Ok(rows
        .map(|row| row.map(|bytes| paths::decode(&bytes)))
        .collect::<rusqlite::Result<_>>()?)
}

pub fn apply_exclusions(db: &Connection, library: i64, root: &Path) -> Result<()> {
    let prefixes = exclusions(db, library)?;
    let root = paths::decode(&paths::key(root));
    let mut statement = db.prepare("SELECT a.id,a.path FROM library_assets la JOIN assets a ON a.id=la.asset_id WHERE la.library_id=?1")?;
    for row in statement.query_map([library], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
    })? {
        let (id, path) = row?;
        let path = paths::decode(&paths::key(&paths::decode(&path)));
        let excluded = path
            .strip_prefix(&root)
            .is_ok_and(|relative| prefixes.iter().any(|prefix| relative.starts_with(prefix)));
        db.execute("UPDATE library_assets SET excluded=?3 WHERE library_id=?1 AND asset_id=?2 AND excluded<>?3",params![library,id,excluded])?;
    }
    Ok(())
}

pub fn contained_relative(root: &Path, path: &Path) -> Option<PathBuf> {
    let relative = path.strip_prefix(root).ok()?;
    relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
        .then(|| relative.into())
}

fn commit_discovery(
    db: &mut Connection,
    scope: (i64, i64),
    root: &Path,
    batch: &mut Vec<Discovered>,
    discovery: &mut Discovery,
    force: bool,
    report: &mut IndexReport,
) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let (library, epoch) = scope;
    let folders = &mut discovery.folders;
    let tx = db.transaction()?;
    let mut affected_libraries = BTreeSet::new();
    for entry in batch.drain(..) {
        let path = &entry.path;
        let relative = contained_relative(root, path)
            .ok_or_else(|| invalid("walk returned a path outside the library"))?;
        let key = paths::key(path);
        if tx
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM versions WHERE path_key=?1 AND state<>'ready')",
            )?
            .query_row([&key], |r| r.get::<_, bool>(0))?
        {
            continue;
        }
        if entry.empty_wave {
            tx.prepare_cached(
                "UPDATE library_assets SET seen_epoch=?2 WHERE library_id=?1
                 AND asset_id=(SELECT id FROM assets WHERE path_key=?3)",
            )?
            .execute(params![library, epoch, key])?;
            if !Stamp::read(path).is_ok_and(|stamp| stamp == entry.stamp) {
                report.changed_during_read += 1;
                continue;
            }
            report.skipped_empty_wavs += 1;
            let newly_rejected: Option<i64> = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO empty_wave_assets(asset_id)
                 SELECT id FROM assets WHERE path_key=?1 RETURNING asset_id",
                )?
                .query_row([&key], |r| r.get(0))
                .optional()?;
            if let Some(id) = newly_rejected {
                collect_asset_libraries(&tx, id, &mut affected_libraries)?;
            }
            continue;
        }
        let parent = relative.parent().unwrap_or_else(|| Path::new(""));
        if folders.len() >= 4096 {
            folders.clear();
        }
        let folder_id = if let Some(&id) = folders.get(parent) {
            id
        } else {
            let id = folder(&tx, library, parent)?;
            folders.insert(parent.into(), id);
            id
        };
        let indexed = tx
            .prepare_cached("SELECT id FROM assets WHERE path_key=?1")?
            .query_row([&key], |r| r.get::<_, i64>(0))
            .optional()?;
        let renamed = if indexed.is_none() {
            find_rename(&tx, &entry)?
        } else {
            None
        };
        let id = if let Some(id) = indexed.or(renamed) {
            let restored = tx
                .prepare_cached("DELETE FROM empty_wave_assets WHERE asset_id=?1")?
                .execute([id])?
                != 0;
            if restored {
                collect_asset_libraries(&tx, id, &mut affected_libraries)?;
            }
            tx.prepare_cached(
                "UPDATE assets SET path_key=?2,path=?3,display_path=?4,filename=?5,size=?6,mtime_ns=?7,file_identity=?8,
                 missing=0,generation=generation+(size IS NOT ?6 OR mtime_ns IS NOT ?7 OR
                 (file_identity IS NOT NULL AND file_identity IS NOT ?8) OR ?9 OR ?10)
                 WHERE id=?1 AND (size IS NOT ?6 OR mtime_ns IS NOT ?7 OR file_identity IS NOT ?8 OR missing OR ?9 OR ?10)",
            )?.execute(params![id,key,paths::encode(path),paths::display(path),paths::filename(path),
                entry.stamp.size,entry.stamp.mtime,entry.stamp.identity,force || restored,renamed.is_some()])?;
            if renamed.is_some() {
                project_search_after_rename(&tx, id, path)?;
            }
            id
        } else {
            let filename = paths::filename(path);
            let display = paths::display(path);
            let id: i64 = tx.prepare_cached(
                "INSERT INTO assets(path_key,path,display_path,filename,file_identity,size,mtime_ns,added)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8) RETURNING id",
            )?.query_row(params![key,paths::encode(path),display,filename,entry.stamp.identity,entry.stamp.size,entry.stamp.mtime,now()],|r| r.get(0))?;
            tags::refresh_filename_aliases(&tx, id, path)?;
            tags::project_search(&tx, id)?;
            id
        };
        let folder_bpm = analysis::folder_bpm(path, root);
        let (flp_bpm, flp_candidates, flp_metadata) =
            project_fields(&tx, &mut discovery.projects, path, folder_bpm)?;
        let context:Option<i64>=tx.prepare_cached(
            "INSERT INTO library_assets(library_id,asset_id,folder_id,seen_epoch,folder_bpm,flp_bpm,flp_candidates,flp_metadata)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(library_id,asset_id) DO UPDATE SET folder_id=?3,seen_epoch=?4,missing=0,excluded=0,
                 folder_bpm=?5,flp_bpm=?6,flp_candidates=?7,flp_metadata=?8,flp_loop=0
             RETURNING context_generation",
        )?.query_row(params![library,id,folder_id,epoch,folder_bpm,flp_bpm,flp_candidates,flp_metadata],|r|r.get(0))?;
        tags::sync_fl_membership(&tx, id, library, flp_metadata.as_deref())?;
        if (flp_bpm.is_some() || flp_candidates.is_some()) && indexed.is_some() {
            refresh_tempo(&tx, id, library, flp_bpm, flp_candidates.as_deref())?;
        }
        if context.is_none() && indexed.is_some() {
            let ready: Option<(i64, Option<f64>)> = tx
                .prepare_cached(
                    "SELECT d.generation,d.rms FROM descriptors d JOIN assets a
                ON a.id=d.asset_id AND a.generation=d.generation WHERE a.id=?1 AND d.revision=?2",
                )?
                .query_row(params![id, analysis::VERSION], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            if let Some((generation, rms)) = ready {
                tags::membership(&tx, id, library, path, root, generation, rms)?;
                tags::project_search(&tx, id)?;
            }
        }
        report.discovered += 1;
    }
    if !affected_libraries.is_empty() {
        for library in affected_libraries {
            refresh_folder_counts(&tx, library)?;
        }
        bump(&tx, "features")?;
    }
    bump(&tx, "browse")?;
    tx.commit()?;
    Ok(())
}

fn collect_asset_libraries(db: &Connection, id: i64, libraries: &mut BTreeSet<i64>) -> Result<()> {
    let mut query = db.prepare_cached("SELECT library_id FROM library_assets WHERE asset_id=?1")?;
    for library in query.query_map([id], |r| r.get::<_, i64>(0))? {
        libraries.insert(library?);
    }
    Ok(())
}

type ProjectFields = (Option<f64>, Option<String>, Option<String>);

fn project_fields(
    db: &Connection,
    projects: &mut flp::Projects,
    path: &Path,
    folder_bpm: Option<f64>,
) -> Result<ProjectFields> {
    let (flp_bpm, flp_candidates, flp_metadata) = match projects.associate(path, folder_bpm) {
        Some(association) => {
            let metadata = Some(serde_json::to_string(&flp::FlMetadata {
                projects: association.projects,
                creation: sample_creation(db, path)?,
            })?);
            match association.tempo {
                flp::Tempo::Project(bpm) => (Some(bpm), None, metadata),
                flp::Tempo::Candidates(bpms) => {
                    (None, Some(serde_json::to_string(&bpms)?), metadata)
                }
            }
        }
        None => (None, None, None),
    };
    Ok((flp_bpm, flp_candidates, flp_metadata))
}

fn refresh_tempo(
    db: &Connection,
    id: i64,
    library: i64,
    flp_bpm: Option<f64>,
    flp_candidates: Option<&str>,
) -> Result<()> {
    let evidence = db.prepare_cached(
                "SELECT coalesce(1.0*(m.loop_end-m.loop_start)/m.rate, 1.0*m.frames/m.rate, 0.0),d.rms,d.detected_bpm
                 FROM assets a JOIN media m ON m.asset_id=a.id AND m.generation=a.generation
                 JOIN descriptors d ON d.asset_id=a.id AND d.generation=a.generation WHERE a.id=?1",
            )?.query_row([id], |r| Ok(TempoEvidence {
                seconds: r.get(0)?,
                rms: r.get::<_, Option<f64>>(1)?.unwrap_or(-120.0),
                detected: r.get(2)?,
            })).optional()?;
    if let Some(evidence) = evidence {
        update_flp_tempo(db, id, library, flp_bpm, flp_candidates, evidence)?;
    }
    Ok(())
}

fn mark_projects_current(db: &Connection, library: i64) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO settings VALUES(?1,1,'true')",
        [format!("fl-projects-v2-{library}")],
    )?;
    Ok(())
}

impl Catalog {
    /// Update existing catalog rows without decoding samples or changing library membership.
    pub fn refresh_fl_projects(
        &self,
        force: bool,
        stop: &dyn Fn() -> bool,
        progress: &dyn Fn(&str, usize, usize),
    ) -> Result<usize> {
        let mut projects = flp::Projects::default();
        let mut updated = 0;
        for library in self.libraries()?.into_iter().filter(|l| l.enabled) {
            let key = format!("fl-projects-v2-{}", library.id);
            if (!force && self.setting(&key)?.is_some()) || !library.root.is_dir() {
                continue;
            }
            let mut writer = self.writer_with_timeout(std::time::Duration::from_millis(1500))?;
            tags::seed(&writer.db)?;
            let rows = writer
                .db
                .prepare(
                    "SELECT a.id,a.path,m.folder_bpm,m.flp_metadata IS NOT NULL
                 FROM library_assets m JOIN assets a ON a.id=m.asset_id
                 WHERE m.library_id=?1 AND NOT m.missing AND NOT m.excluded",
                )?
                .query_map([library.id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, Option<f64>>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (index, batch) in rows.chunks(BATCH).enumerate() {
                progress(&library.name, index * BATCH, rows.len());
                let mut changed = 0;
                let tx = writer.db.transaction()?;
                for (id, raw, hint, previous) in batch {
                    if stop() {
                        return Ok(updated);
                    }
                    let path = paths::decode(raw);
                    let (bpm, candidates, metadata) =
                        project_fields(&tx, &mut projects, &path, *hint)?;
                    if metadata.is_none() && (!force || !previous || !path.is_file()) {
                        continue;
                    }
                    tx.prepare_cached("UPDATE library_assets SET flp_metadata=?3,flp_candidates=?4,flp_bpm=?5,flp_loop=0 WHERE library_id=?1 AND asset_id=?2")?
                        .execute(params![library.id,id,metadata,candidates,bpm])?;
                    refresh_tempo(&tx, *id, library.id, bpm, candidates.as_deref())?;
                    tags::sync_fl_membership(&tx, *id, library.id, metadata.as_deref())?;
                    changed += 1;
                }
                if changed != 0 {
                    bump(&tx, "browse")?;
                }
                tx.commit()?;
                updated += changed;
            }
            mark_projects_current(&writer.db, library.id)?;
        }
        Ok(updated)
    }
}

fn sample_creation(db: &Connection, path: &Path) -> Result<Option<flp::SampleCreation>> {
    use flp::{CreationSource, SampleCreation};

    if let Some(year) = vasilka_media::wave_creation_year(path) {
        return Ok(Some(SampleCreation {
            year,
            source: CreationSource::AudioMetadata,
        }));
    }
    let Ok(metadata) = path.metadata() else {
        return Ok(None);
    };
    let created = metadata
        .created()
        .ok()
        .map(|time| (time, CreationSource::FileCreation));
    let modified = metadata
        .modified()
        .ok()
        .map(|time| (time, CreationSource::FileModification));
    // Copying a file can reset its creation time while retaining an older modification time.
    let Some((time, source)) = created
        .into_iter()
        .chain(modified)
        .min_by_key(|(time, _)| *time)
    else {
        return Ok(None);
    };
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() as i64,
        Err(before_epoch) => {
            let duration = before_epoch.duration();
            -(duration.as_secs() as i64) - i64::from(duration.subsec_nanos() > 0)
        }
    };
    let year = db
        .prepare_cached("SELECT cast(strftime('%Y', ?1, 'unixepoch') as integer)")?
        .query_row([seconds], |row| row.get::<_, Option<u16>>(0))?;
    Ok(year
        .filter(|year| *year >= 1000)
        .map(|year| SampleCreation { year, source }))
}

fn find_rename(db: &Connection, entry: &Discovered) -> Result<Option<i64>> {
    let Some(identity) = &entry.stamp.identity else {
        return Ok(None);
    };
    let mut query = db.prepare_cached(
        "SELECT id,path FROM assets WHERE file_identity=?1 AND size=?2 AND mtime_ns=?3 LIMIT 2",
    )?;
    let rows = query
        .query_map(
            params![identity, entry.stamp.size, entry.stamp.mtime],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let [(id, old)] = rows.as_slice() else {
        return Ok(None);
    };
    let old = paths::decode(old);
    if !matches!(old.symlink_metadata(),Err(error) if error.kind()==std::io::ErrorKind::NotFound) {
        return Ok(None);
    }
    // A rename across library scopes is reconciled via the next complete walk of each root.
    Ok(Some(*id))
}

fn project_search_after_rename(db: &Connection, id: i64, path: &Path) -> Result<()> {
    tags::refresh_filename_aliases(db, id, path)?;
    tags::project_search(db, id)?;
    db.execute(
        "UPDATE project_items SET source=?2 WHERE asset_id=?1",
        params![id, paths::encode(path)],
    )?;
    Ok(())
}

fn compute(work: &Work, cache: &Path, options: &IndexOptions<'_>) -> Outcome {
    let matches = || Stamp::read(&work.path).is_ok_and(|stamp| stamp == work.stamp);
    let check = || {
        (options.heartbeat)();
        while (options.defer)() && !(options.stop)() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        (options.stop)()
    };
    while (options.defer)() && !(options.stop)() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if (options.stop)() {
        return Outcome::Cancelled;
    }
    if !matches() {
        return Outcome::Stale;
    }
    let result = match work.stage {
        Stage::Decode => analysis::analyze(analysis::Input {
            path: &work.path,
            cache,
            peak_key: Some((work.id, work.generation, options.cache_bytes)),
            start: 0,
            end: None,
            stop: &check,
        })
        .map(|result| Product::Decoded(Box::new(result))),
        Stage::Hash => analysis::file_hash(&work.path, &check).map(Product::Hash),
    };
    let outcome = match result {
        Ok(product) => Outcome::Ready(product),
        Err(error) => Outcome::Failed(error.to_string()),
    };
    if !matches() {
        remove_unpublished(cache, &outcome);
        return Outcome::Stale;
    }
    if (options.stop)() {
        remove_unpublished(cache, &outcome);
        return Outcome::Cancelled;
    }
    outcome
}

fn remove_unpublished(cache: &Path, outcome: &Outcome) {
    if let Outcome::Ready(Product::Decoded(decoded)) = outcome
        && let Some(artifact) = &decoded.artifact
    {
        let _ = fs::remove_file(cache.join(&artifact.file));
    }
}

fn job(db: &Connection, work: &Work, state: &str, error: Option<&str>) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO jobs(asset_id,generation,stage,signature,state,attempts,error,updated)
         VALUES (?1,?2,?3,?4,?5,?5='running',?6,?7)
         ON CONFLICT(asset_id,generation,stage,signature) DO UPDATE SET state=?5,
         attempts=attempts+(?5='running'),error=?6,updated=?7",
    )?
    .execute(params![
        work.id,
        work.generation,
        work.stage.name(),
        work.stage.signature(),
        state,
        error,
        now()
    ])?;
    Ok(())
}

fn hash(
    db: &Connection,
    work: &Work,
    kind: &str,
    value: &str,
    coverage: Option<i64>,
) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO hashes VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(asset_id,kind,version)
         DO UPDATE SET generation=?2,value=?5,coverage=?6",
    )?
    .execute(params![
        work.id,
        work.generation,
        kind,
        analysis::HASH_VERSION,
        value,
        coverage
    ])?;
    Ok(())
}

pub(crate) fn refresh_sample_metadata(db: &Connection) -> Result<()> {
    tags::seed(db)?;
    let mut statement = db.prepare(
        "SELECT a.id,a.path,a.generation,
            coalesce(1.0*m.frames/m.rate,0),m.loop_start IS NOT NULL AND m.loop_end IS NOT NULL,
            d.sample_class,d.class_source,d.generation,d.rms,d.harmonicity,d.bpm_confidence,
            d.stated_bpm,d.detected_bpm,d.revision
         FROM assets a LEFT JOIN media m ON m.asset_id=a.id AND m.generation=a.generation
         LEFT JOIN descriptors d ON d.asset_id=a.id AND d.generation=a.generation",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let path = paths::decode(&row.get::<_, Vec<u8>>(1)?);
        let generation: i64 = row.get(2)?;
        let rms: Option<f64> = row.get(8)?;
        if rms.is_none_or(|rms| rms >= -100.0)
            && tags::add_filename_hints(db, id, &path, generation)?
        {
            tags::project_search(db, id)?;
        }
        let source: Option<String> = row.get(6)?;
        let class: Option<String> = row.get(5)?;
        let revision: Option<String> = row.get(13)?;
        if class.as_deref() == Some("loop")
            || row.get::<_, Option<i64>>(7)?.is_none()
            || source
                .as_deref()
                .is_some_and(|source| matches!(source, "filename" | "manual"))
        {
            continue;
        }
        let dsp = analysis::Descriptors {
            rms: rms.unwrap_or(-100.0),
            harmonicity: row.get(9)?,
            bpm_confidence: row.get(10)?,
            stated_bpm: row.get(11)?,
            detected_bpm: row.get(12)?,
            ..Default::default()
        };
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let (class, source) = analysis::sample_class(&stem, row.get(4)?, row.get(3)?, &dsp);
        if class != "loop" {
            continue;
        }
        db.prepare_cached(
            "UPDATE descriptors SET sample_class=?2,class_source=?3,bpm=coalesce(stated_bpm,detected_bpm,bpm),
                bpm_source=CASE WHEN stated_bpm IS NOT NULL THEN 'filename'
                    WHEN detected_bpm IS NOT NULL THEN 'audio-autocorrelation' ELSE bpm_source END WHERE asset_id=?1",
        )?.execute(params![id, class, source])?;
        if revision.as_deref() == Some(analysis::VERSION)
            && let Some(bpm) = dsp.stated_bpm.or(dsp.detected_bpm)
        {
            let blob: Option<Vec<u8>> = db.prepare_cached(
                "SELECT vector FROM features WHERE asset_id=?1 AND generation=?2 AND version=?3 AND model=''",
            )?.query_row(params![id, generation, analysis::VERSION], |r| r.get(0)).optional()?;
            if let Some(mut features) =
                blob.and_then(|blob| analysis::load_vector(&blob, &analysis::DIMS))
            {
                features[5] = (bpm / 250.0) as f32;
                db.prepare_cached(
                    "UPDATE features SET vector=?4
                    WHERE asset_id=?1 AND generation=?2 AND version=?3 AND model=''",
                )?
                .execute(params![
                    id,
                    generation,
                    analysis::VERSION,
                    analysis::vector_blob(&features)
                ])?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct TempoEvidence {
    seconds: f64,
    rms: f64,
    detected: Option<f64>,
}

fn update_flp_tempo(
    db: &Connection,
    asset: i64,
    library: i64,
    bpm: Option<f64>,
    candidates: Option<&str>,
    evidence: TempoEvidence,
) -> Result<()> {
    let bpm = match candidates {
        Some(json) => flp::resolve(
            &serde_json::from_str::<Vec<f64>>(json)?,
            evidence.seconds,
            evidence.detected,
        ),
        None => bpm,
    };
    let loop_length = evidence.rms > -65.0
        && bpm.is_some_and(|bpm| {
            tempo::bar_fit(evidence.seconds, bpm)
                .is_some_and(|error| evidence.seconds * bpm / 240.0 > 1.5 || error < 0.003)
        });
    db.prepare_cached(
        "UPDATE library_assets SET flp_bpm=?3,flp_loop=?4 WHERE asset_id=?1 AND library_id=?2",
    )?
    .execute(params![asset, library, bpm, loop_length])?;
    Ok(())
}

fn publish(db: &Connection, work: &Work, value: &Analysis) -> Result<()> {
    let m = &value.media;
    let d = &value.dsp;
    let (left, right) = m.markers.forward_loop.unzip();
    let cues: Vec<_> = m
        .markers
        .cues
        .iter()
        .map(|cue| serde_json::json!({"id":cue.id,"frame":cue.frame,"label":cue.label}))
        .collect();
    db.prepare_cached(
        "INSERT OR REPLACE INTO media VALUES (?1,?2,?3,'decoded',?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
    )?.execute(params![work.id,work.generation,m.frames,m.rate,m.channels as u32,m.layout,m.bits,m.codec,m.decoder,
        m.delay,m.padding,left,right,m.markers.unity_midi,serde_json::to_string(&cues)?])?;
    db.prepare_cached(
        "INSERT OR REPLACE INTO descriptors VALUES
         (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28)",
    )?.execute(params![work.id,work.generation,analysis::VERSION,d.frames,d.peak,d.rms,d.crest,
        d.brightness,d.harmonicity,d.noisiness,d.flatness,d.frequency,d.midi,d.cents,d.pitch_confidence,d.pitch_source,
        d.bpm,d.bpm_confidence,d.bpm_source,d.class,d.class_source,d.stated_bpm,Option::<f64>::None,d.stated_midi,d.pitch_class,
        d.detected_bpm,d.detected_midi,m.rate])?;
    db.prepare_cached("INSERT OR REPLACE INTO features VALUES (?1,?2,?3,'',?4,?5)")?
        .execute(params![
            work.id,
            work.generation,
            analysis::VERSION,
            serde_json::to_string(&analysis::DIMS)?,
            analysis::vector_blob(&value.vectors)
        ])?;
    if let Some(value) = &value.pcm_hash {
        hash(db, work, "pcm", value, Some(m.frames as i64))?;
    }
    if let Some(artifact) = &value.artifact {
        db.prepare_cached(
            "INSERT OR REPLACE INTO peak_artifacts VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        )?
        .execute(params![
            work.id,
            work.generation,
            crate::peaks::FORMAT,
            artifact.file,
            artifact.size,
            artifact.checksum,
            artifact.frames,
            now()
        ])?;
    }
    db.prepare_cached("DELETE FROM asset_tags WHERE asset_id=?1 AND state='automatic' AND provenance NOT IN ('filename-rule','fl-studio') AND (provenance!='clap' OR generation<>?2)")?
        .execute(params![work.id,work.generation])?;
    let mut insert = db.prepare_cached("INSERT INTO asset_tags(asset_id,tag_id,provenance,state,generation) VALUES (?1,?2,?3,'automatic',?4)")?;
    for (tag, source) in tags::automatic(&work.path, value) {
        insert.execute(params![work.id, tag, source, work.generation])?;
    }
    let evidence = TempoEvidence {
        seconds: (left
            .zip(right)
            .map_or(m.frames, |(left, right)| right - left)) as f64
            / f64::from(m.rate),
        rms: d.rms,
        detected: d.detected_bpm,
    };
    let mut memberships=db.prepare_cached("SELECT la.library_id,l.root,la.flp_bpm,la.flp_candidates FROM library_assets la JOIN libraries l ON l.id=la.library_id WHERE la.asset_id=?1")?;
    let memberships = memberships
        .query_map([work.id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Option<f64>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (library, root, flp_bpm, candidates) in memberships {
        if flp_bpm.is_some() || candidates.is_some() {
            update_flp_tempo(
                db,
                work.id,
                library,
                flp_bpm,
                candidates.as_deref(),
                evidence,
            )?;
        }
        let root = paths::decode(&root);
        tags::membership(
            db,
            work.id,
            library,
            &work.path,
            &root,
            work.generation,
            Some(value.dsp.rms),
        )?;
    }
    tags::project_search(db, work.id)?;
    db.prepare_cached("DELETE FROM jobs WHERE asset_id=?1 AND generation<?2")?
        .execute(params![work.id, work.generation])?;
    Ok(())
}
