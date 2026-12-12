//! Local SQLite catalog and background analysis. Each worker opens its own reader.
#![deny(unsafe_code)]

mod analysis;
mod atomic_file;
mod browse;
pub mod bundle;
mod clap_model;
mod file_actions;
mod flp;
mod legacy;
mod organize;
mod paths;
mod peaks;
mod projects;
mod scan;
mod search;
mod similar;
mod tags;
mod tempo;
mod versions;
pub use versions::{Version, save_wav};

pub use browse::{FolderRow, LibraryRow, MediaRow};
pub use clap_model::{ClapModel, ClapOutput, ClapReport, SemanticProfile, onnx_runtime};
pub use flp::{CreationSource, FlMetadata, FlProject, SampleCreation};
pub use legacy::{ImportOptions, ImportReport};
pub use organize::FolderPreference;
pub use peaks::PeakTile;
pub use projects::{Project, ProjectChange, ProjectItem};
pub use scan::{IndexOptions, IndexReport};
pub use search::{AssetRow, Search, Sort};
pub use similar::{Match, SimilarOptions, SimilarReport, SimilarScores};
pub use tags::Tag;

use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const APPLICATION_ID: i32 = 0x56415349;
const MIGRATIONS: &[&str] = &[
    include_str!("schema/001.sql"),
    include_str!("schema/002.sql"),
    include_str!("schema/003.sql"),
    include_str!("schema/004.sql"),
    include_str!("schema/005.sql"),
    "", // Version 6 refreshes derived metadata using the current Rust rules.
    "", // Version 7 fills missing tags using stored analysis.
    include_str!("schema/008.sql"),
    include_str!("schema/009.sql"),
    include_str!("schema/010.sql"),
    include_str!("schema/011.sql"),
    include_str!("schema/012.sql"),
];

#[derive(Clone, Debug)]
pub struct Catalog {
    path: PathBuf,
    cache: PathBuf,
}

#[derive(Debug, serde::Serialize)]
pub struct Diagnostics {
    pub schema: i64,
    pub integrity: String,
    pub foreign_key_errors: i64,
    pub libraries: i64,
    pub assets: i64,
    pub memberships: i64,
    pub ready_media: i64,
    pub current_peaks: i64,
    pub jobs: Vec<(String, String, i64)>,
    pub revisions: Vec<(String, i64)>,
}

pub(crate) struct Writer {
    pub db: Connection,
    _lock: File,
}

impl Catalog {
    pub fn app_path(explicit: Option<PathBuf>) -> PathBuf {
        explicit
            .or_else(|| {
                std::env::var_os("VASILKA_RUST_HOME")
                    .map(|dir| PathBuf::from(dir).join("catalog-rust.sqlite"))
            })
            .or_else(|| {
                let exe = std::env::current_exe().ok()?;
                let root = exe.parent()?;
                root.join("portable.ini")
                    .is_file()
                    .then(|| root.join("data/catalog-rust.sqlite"))
            })
            .unwrap_or_else(|| PathBuf::from(".local/catalog-rust.sqlite"))
    }

    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let cache = path.with_added_extension("peaks");
        Self { path, cache }
    }

    fn writer(&self) -> Result<Writer> {
        self.writer_with_timeout(Duration::ZERO)
    }

    fn writer_with_timeout(&self, timeout: Duration) -> Result<Writer> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_added_extension("writer.lock"))?;
        let started = std::time::Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if started.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => {
                    return Err(io::Error::other(format!(
                        "cannot acquire catalog writer {}: {error}",
                        self.path.display()
                    ))
                    .into());
                }
            }
        }
        let mut db = Connection::open(&self.path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let id: i32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: usize = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let objects: i64 = db.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
        if id != APPLICATION_ID && (id != 0 || version != 0 || objects != 0) {
            return Err(invalid(
                "expected a Rust Vasilka catalog; use import-python for Python v4",
            ));
        }
        if version > MIGRATIONS.len() {
            return Err(invalid("catalog was created by a newer Vasilka"));
        }
        let journal: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if journal != "wal" {
            return Err(invalid(
                "catalog needs a local disk with SQLite WAL support",
            ));
        }
        db.pragma_update(None, "synchronous", "FULL")?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(sql)?;
            match index + 1 {
                5 => legacy::upgrade_folder_colors(&tx)?,
                6 => {
                    scan::refresh_sample_metadata(&tx)?;
                    bump(&tx, "browse")?;
                    bump(&tx, "features")?;
                }
                7 => {
                    tags::backfill_untagged(&tx)?;
                    bump(&tx, "browse")?;
                }
                8 => {
                    tags::backfill_filename_tags(&tx)?;
                    bump(&tx, "browse")?;
                }
                11 => {
                    let mut query = tx.prepare(
                        "SELECT DISTINCT asset_id FROM membership_tags WHERE tag_id='fls'",
                    )?;
                    for id in query.query_map([], |row| row.get::<_, i64>(0))? {
                        tags::project_search(&tx, id?)?;
                    }
                    bump(&tx, "browse")?;
                }
                12 => {
                    let mut query = tx.prepare(
                        "SELECT DISTINCT m.library_id FROM library_assets m JOIN empty_wave_assets e USING(asset_id)",
                    )?;
                    for library in query.query_map([], |row| row.get::<_, i64>(0))? {
                        refresh_folder_counts(&tx, library?)?;
                    }
                    bump(&tx, "browse")?;
                    bump(&tx, "features")?;
                }
                _ => {}
            }
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", index + 1)?;
            tx.commit()?;
        }
        Ok(Writer { db, _lock: lock })
    }

    fn reader(&self) -> Result<Connection> {
        let db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.pragma_update(None, "temp_store", "MEMORY")?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let id: i32 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: usize = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if id != APPLICATION_ID || version != MIGRATIONS.len() {
            return Err(invalid("expected a current Rust Vasilka catalog"));
        }
        Ok(db)
    }

    pub fn initialize(&self) -> Result<()> {
        self.writer()?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn mark_library_offline(&self, root: &Path) -> Result<()> {
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        tx.execute(
            "UPDATE libraries SET online=0 WHERE root_key=?1",
            [paths::key(&std::path::absolute(root)?)],
        )?;
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn diagnostics(&self) -> Result<Diagnostics> {
        let mut db = self.reader()?;
        let tx = db.transaction()?;
        let result = Diagnostics {
            schema: tx.pragma_query_value(None, "user_version", |r| r.get(0))?,
            integrity: tx.query_row("PRAGMA quick_check", [], |r| r.get(0))?,
            foreign_key_errors: count(&tx, "SELECT count(*) FROM pragma_foreign_key_check")?,
            libraries: count(&tx, "SELECT count(*) FROM libraries")?,
            assets: count(&tx, "SELECT count(*) FROM assets")?,
            memberships: count(&tx, "SELECT count(*) FROM library_assets")?,
            ready_media: count(&tx, "SELECT count(*) FROM media m JOIN assets a ON a.id=m.asset_id AND a.generation=m.generation")?,
            current_peaks: count(&tx, "SELECT count(*) FROM peak_artifacts p JOIN assets a ON a.id=p.asset_id AND a.generation=p.generation")?,
            jobs: tx.prepare("SELECT stage,state,count(*) FROM jobs GROUP BY stage,state ORDER BY stage,state")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?,
            revisions: tx.prepare("SELECT domain,revision FROM revisions ORDER BY domain")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?,
        };
        Ok(result)
    }
}

fn invalid(message: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    io::Error::other(message.into()).into()
}

fn count(db: &Connection, sql: &str) -> rusqlite::Result<i64> {
    db.query_row(sql, [], |r| r.get(0))
}

fn now() -> f64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_secs_f64()
}

fn ns(time: SystemTime) -> i64 {
    let value = match time.duration_since(UNIX_EPOCH) {
        Ok(delta) => delta.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    };
    value.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn bump(db: &Connection, domain: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE revisions SET revision=revision+1 WHERE domain=?1",
        [domain],
    )?;
    Ok(())
}

fn folder(db: &Connection, library: i64, relative: &Path) -> Result<i64> {
    let key = paths::key(relative);
    if let Some(id) = db
        .query_row(
            "SELECT id FROM folders WHERE library_id=?1 AND path_key=?2",
            params![library, key],
            |r| r.get(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    let parent = relative
        .parent()
        .map(|p| folder(db, library, p))
        .transpose()?;
    Ok(db.query_row(
        "INSERT INTO folders(library_id,parent_id,path_key,relative_path,display_path,depth)
         VALUES (?1,?2,?3,?4,?5,?6) RETURNING id",
        params![
            library,
            parent,
            key,
            paths::encode(relative),
            relative.to_string_lossy(),
            relative.components().count() as i64
        ],
        |r| r.get(0),
    )?)
}

fn refresh_folder_counts(db: &Connection, library: i64) -> rusqlite::Result<()> {
    db.execute(
        "WITH RECURSIVE totals(id,n) AS (
            SELECT folder_id,count(*) FROM library_assets m
            WHERE library_id=?1 AND missing=0 AND excluded=0 AND folder_id IS NOT NULL
              AND NOT EXISTS(SELECT 1 FROM empty_wave_assets e WHERE e.asset_id=m.asset_id)
            GROUP BY folder_id
            UNION ALL SELECT f.parent_id,t.n FROM totals t JOIN folders f ON f.id=t.id WHERE f.parent_id IS NOT NULL
         ), sums AS (SELECT id,sum(n) n FROM totals GROUP BY id)
         UPDATE folders SET asset_count=coalesce((SELECT n FROM sums WHERE sums.id=folders.id),0) WHERE library_id=?1",
        [library],
    )?;
    Ok(())
}
