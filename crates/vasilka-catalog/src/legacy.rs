use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    Catalog, MIGRATIONS, Result, analysis, bump, count, folder, invalid, now, paths,
    refresh_folder_counts, scan, tags,
};

pub const LEGACY_V2: &str = "librosa-0.11-mel-motion-mfcc-chroma-envelope-v2";
pub const LEGACY_V3: &str = "librosa-0.11-mel-motion-mfcc-chroma-envelope-v3";
pub const SEMANTIC: &str = "clap-embedding-v1";

#[derive(Default)]
pub struct ImportOptions {
    pub dry_run: bool,
    pub remaps: Vec<(PathBuf, PathBuf)>,
}

#[derive(Debug, Default, Serialize)]
pub struct ImportReport {
    pub libraries: usize,
    pub memberships: usize,
    pub assets: usize,
    pub duplicate_paths: usize,
    pub conflicting_membership_metadata: usize,
    pub legacy_missing: usize,
    pub unresolved_paths: usize,
    pub unresolved_projects: usize,
    pub projects: usize,
    pub project_items: usize,
    pub versions: usize,
    pub settings: usize,
    pub opaque_settings: Vec<String>,
    pub legacy_dsp: usize,
    pub legacy_semantic: usize,
    pub invalid_vectors: usize,
    pub dry_run: bool,
}

struct Root {
    original: PathBuf,
    path: PathBuf,
}

struct Sample {
    id: i64,
    library: i64,
    path: String,
    size: Option<i64>,
    mtime: Option<i64>,
    added: f64,
    missing: bool,
    favorite: bool,
    favorite_added: Option<f64>,
    hidden: bool,
    tags: String,
    overrides: String,
    analysis: String,
    file_hash: Option<String>,
    pcm_hash: Option<String>,
}

impl Catalog {
    pub fn import_python(&self, source: &Path, options: &ImportOptions) -> Result<ImportReport> {
        let source_path = source.canonicalize()?;
        if self
            .path
            .canonicalize()
            .is_ok_and(|target| paths::key(&target) == paths::key(&source_path))
        {
            return Err(invalid("import requires a separate Rust database"));
        }
        let source = Connection::open_with_flags(&source_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        source.busy_timeout(Duration::from_secs(5))?;
        source.pragma_update(None, "query_only", true)?;
        // All reads occur in the same SQLite snapshot, including committed WAL pages.
        source.execute_batch("BEGIN")?;
        let version: u32 = source.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != 4 {
            return Err(invalid(format!(
                "Python catalog v{version} is unsupported; upgrade a copy to v4 first"
            )));
        }
        if count(&source, "SELECT count(*) FROM pragma_foreign_key_check")? != 0 {
            return Err(invalid("Python catalog contains unresolved foreign keys"));
        }
        for (from, to) in &options.remaps {
            if !absolute(from)
                || !to.is_absolute()
                || to
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(invalid(
                    "root remaps require absolute source and target paths",
                ));
            }
        }
        if options.dry_run {
            let mut db = Connection::open_in_memory()?;
            db.pragma_update(None, "foreign_keys", true)?;
            for migration in MIGRATIONS {
                db.execute_batch(migration)?;
            }
            return import(&mut db, &source, &source_path, options);
        }
        let mut writer = self.writer()?;
        import(&mut writer.db, &source, &source_path, options)
    }
}

fn import(
    db: &mut Connection,
    source: &Connection,
    source_path: &Path,
    options: &ImportOptions,
) -> Result<ImportReport> {
    let tx = db.transaction()?;
    if count(
        &tx,
        "SELECT (SELECT count(*) FROM libraries)+(SELECT count(*) FROM legacy_import)+(SELECT count(*) FROM projects)",
    )? > 0
    {
        return Err(invalid(
            "import requires an empty Rust catalog; the original catalog is read-only",
        ));
    }
    let mut report = ImportReport {
        dry_run: options.dry_run,
        ..Default::default()
    };
    tags::seed(&tx)?;
    let mut roots = BTreeMap::new();
    let mut libraries = source.prepare("SELECT id,root,name,coalesce(active,1),coalesce(position,0) FROM libraries ORDER BY position,id")?;
    let mut rows = libraries.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let original = PathBuf::from(row.get::<_, String>(1)?);
        let root = remap(&original, options);
        tx.execute("INSERT INTO libraries(id,root_key,root,display_path,name,enabled,position) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![id,paths::key(&root),paths::encode(&root),paths::display(&root),row.get::<_,String>(2)?,row.get::<_,bool>(3)?,row.get::<_,i64>(4)?])?;
        roots.insert(
            id,
            Root {
                original,
                path: root,
            },
        );
        report.libraries += 1;
    }
    let mut folders = HashMap::new();
    let mut samples = source.prepare(
        "SELECT s.id,s.library_id,s.path,s.size,s.mtime_ns,coalesce(s.added,0),coalesce(s.missing,0),
            coalesce(s.favorite,0),s.favorite_added,coalesce(s.hidden,0),coalesce(s.tags,''),coalesce(s.overrides,'{}'),
            s.analysis,s.file_hash,s.pcm_hash FROM samples s JOIN libraries l ON l.id=s.library_id
         ORDER BY l.active DESC,s.missing,l.position,l.id,s.id",
    )?;
    let mut rows = samples.query([])?;
    while let Some(row) = rows.next()? {
        let sample = Sample {
            id: row.get(0)?,
            library: row.get(1)?,
            path: row.get(2)?,
            size: row.get(3)?,
            mtime: row.get(4)?,
            added: row.get(5)?,
            missing: row.get(6)?,
            favorite: row.get(7)?,
            favorite_added: row.get(8)?,
            hidden: row.get(9)?,
            tags: row.get(10)?,
            overrides: row.get(11)?,
            analysis: row.get(12)?,
            file_hash: row.get(13)?,
            pcm_hash: row.get(14)?,
        };
        let root = roots
            .get(&sample.library)
            .ok_or_else(|| invalid("orphaned legacy sample"))?;
        import_sample(&tx, &sample, root, options, &mut report, &mut folders)?;
    }
    scan::refresh_sample_metadata(&tx)?;
    import_extras(&tx, source, &roots, options, &mut report)?;
    for (id, root) in roots {
        scan::apply_exclusions(&tx, id, &root.path)?;
        refresh_folder_counts(&tx, id)?;
    }
    tags::backfill_untagged(&tx)?;
    {
        let mut stmt = tx.prepare("SELECT id,path FROM assets ORDER BY id")?;
        for item in stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, Vec<u8>>(1)?)))? {
            let (id, path) = item?;
            tags::refresh_filename_aliases(&tx, id, &paths::decode(&path))?;
            tags::project_search(&tx, id)?;
        }
    }
    if count(source, "SELECT count(*) FROM samples")? != report.memberships as i64
        || count(&tx, "SELECT count(*) FROM library_assets")? != report.memberships as i64
        || count(&tx, "SELECT count(*) FROM pragma_foreign_key_check")? != 0
        || count(
            &tx,
            "SELECT count(*) FROM project_items child JOIN project_items parent ON parent.id=child.parent_id WHERE parent.kind<>'folder'",
        )? != 0
    {
        return Err(invalid(
            "legacy import row counts or foreign keys did not validate",
        ));
    }
    for domain in ["browse", "features", "settings", "versions"] {
        bump(&tx, domain)?;
    }
    tx.execute(
        "INSERT INTO legacy_import VALUES (1,?1,?2,?3)",
        params![
            paths::encode(source_path),
            now(),
            serde_json::to_string(&report)?
        ],
    )?;
    if !options.dry_run {
        tx.commit()?;
    }
    Ok(report)
}

fn import_sample(
    db: &Connection,
    sample: &Sample,
    root: &Root,
    options: &ImportOptions,
    report: &mut ImportReport,
    folders: &mut HashMap<(i64, PathBuf), i64>,
) -> Result<()> {
    let original = Path::new(&sample.path);
    if !absolute(original) {
        report.unresolved_paths += 1;
    }
    let path = remap(original, options);
    let relative = relative(&root.path, &path).or_else(|| relative(&root.original, original));
    let folder_id = if let Some(parent) = relative.as_deref().and_then(Path::parent) {
        let key = (sample.library, parent.to_owned());
        if let Some(&id) = folders.get(&key) {
            Some(id)
        } else {
            if folders.len() >= 4096 {
                folders.clear();
            }
            let id = folder(db, sample.library, parent)?;
            folders.insert(key, id);
            Some(id)
        }
    } else {
        None
    };
    // Unknown references remain encoded as entered. Explicit remaps can reconnect them.
    let local = path.is_absolute();
    let present = if local && !remote(&path) {
        path.try_exists().unwrap_or(false)
    } else {
        false
    };
    if absolute(original) && !present {
        report.unresolved_paths += 1;
    }
    if sample.missing {
        report.legacy_missing += 1;
    }
    let missing = sample.missing || !local;
    let user = json!({"favorite":sample.favorite,"favorite_added":sample.favorite_added,"hidden":sample.hidden,
        "tags":sample.tags,"overrides":serde_json::from_str::<Value>(&sample.overrides)?});
    let key = paths::key(&path);
    let existing: Option<i64> = db
        .prepare_cached("SELECT id FROM assets WHERE path_key=?1")?
        .query_row([&key], |r| r.get(0))
        .optional()?;
    let id = if let Some(id) = existing {
        report.duplicate_paths += 1;
        if db.prepare_cached("SELECT EXISTS(SELECT 1 FROM library_assets WHERE asset_id=?1 AND legacy_user IS NOT ?2)")?
            .query_row(params![id,user.to_string()],|r| r.get::<_,bool>(0))? { report.conflicting_membership_metadata += 1; }
        if !missing {
            db.prepare_cached("UPDATE assets SET missing=0 WHERE id=?1 AND missing=1")?
                .execute([id])?;
        }
        id
    } else {
        report.assets += 1;
        db.prepare_cached(
            "INSERT INTO assets(path_key,path,display_path,filename,size,mtime_ns,added,missing) VALUES (?1,?2,?3,?4,?5,?6,?7,?8) RETURNING id",
        )?.query_row(params![key,paths::encode(&path),paths::display(&path),paths::filename(&path),
            sample.size,sample.mtime,sample.added,missing],|r| r.get(0))?
    };
    db.prepare_cached(
        "INSERT INTO library_assets(library_id,asset_id,folder_id,missing,legacy_sample_id,legacy_user,folder_bpm)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
    )?.execute(params![sample.library,id,folder_id,missing,sample.id,user.to_string(),analysis::folder_bpm(&path,&root.path)])?;
    report.memberships += 1;
    let mut analysis: Value = serde_json::from_str(&sample.analysis)?;
    if existing.is_none() {
        import_analysis(db, id, &analysis, report)?;
        for (kind, hash, version) in [
            ("file", &sample.file_hash, "sha256-v1"),
            ("pcm", &sample.pcm_hash, "python-v4-pcm-sha256"),
        ] {
            if let Some(hash) = hash.as_ref().filter(|v| !v.is_empty()) {
                db.prepare_cached("INSERT INTO hashes VALUES (?1,1,?2,?3,?4,?5)")?
                    .execute(params![
                        id,
                        kind,
                        version,
                        hash,
                        if kind == "file" { sample.size } else { None }
                    ])?;
            }
        }
    }
    if let Some(items) = analysis["auto_tags"].as_array() {
        for item in items
            .iter()
            .filter(|item| item["source"].as_str() == Some("folder"))
        {
            if let Some(key) = item["id"].as_str().filter(|key| !key.is_empty()) {
                let key = tags::canonical_id(key);
                tags::ensure_label(db, &key)?;
                db.prepare_cached("INSERT OR IGNORE INTO membership_tags VALUES(?1,?2,?3,1)")?
                    .execute(params![sample.library, id, key])?;
            }
        }
    }
    if let Some(object) = analysis.as_object_mut() {
        for key in ["features", "semantic", "waveform"] {
            object.remove(key);
        }
    }
    if analysis != json!({}) {
        db.prepare_cached("INSERT INTO legacy_analysis VALUES (?1,?2)")?
            .execute(params![sample.id, analysis.to_string()])?;
    }
    Ok(())
}

fn import_analysis(
    db: &Connection,
    id: i64,
    data: &Value,
    report: &mut ImportReport,
) -> Result<()> {
    let number = |name| {
        data.get(name)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
    };
    let text = |name| data.get(name).and_then(Value::as_str);
    let rate = number("source_sample_rate")
        .or_else(|| number("sample_rate"))
        .filter(|v| *v > 0.0 && *v <= 768000.0);
    let channels = number("channels").filter(|v| (1.0..=64.0).contains(v));
    if let (Some(rate), Some(channels)) = (rate, channels) {
        let frames = number("duration")
            .filter(|v| *v >= 0.0)
            .map(|v| (v * rate).round() as i64);
        let bits = number("bits")
            .filter(|&v| v > 0.0 && data["bits_known"].as_bool().unwrap_or(true))
            .map(|v| v as i64);
        db.prepare_cached(
            "INSERT INTO media(asset_id,generation,frames,duration_source,rate,channels,bits,codec,decoder)
             VALUES (?1,1,?2,?3,?4,?5,?6,'legacy','python-v4')",
        )?.execute(params![id,frames,text("metadata_source").unwrap_or("legacy-estimate"),rate as i64,channels as i64,bits])?;
    }
    let class = match text("sound_class") {
        Some("LOOP") => Some("loop"),
        Some("ONESHOT") => Some("one-shot"),
        _ => None,
    };
    let analyzed = rate
        .zip(number("analysis_duration"))
        .map(|(rate, duration)| (rate * duration).round() as i64);
    db.prepare_cached(
        "INSERT INTO descriptors(asset_id,generation,revision,analyzed_frames,peak,rms,crest,brightness,harmonicity,noisiness,
            frequency,midi,pitch_confidence,pitch_source,bpm,bpm_confidence,bpm_source,sample_class,class_source,stated_bpm,detected_bpm,detected_midi,analysis_rate)
         VALUES (?1,1,'python-v4',?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)",
    )?.execute(params![id,analyzed,number("peak"),number("rms"),number("crest"),number("brightness"),
        number("harmonicity"),number("noisiness"),number("frequency").filter(|v| *v>0.0),number("note"),
        number("note_conf"),text("note_source"),number("bpm_effective").or_else(||number("bpm")),number("bpm_conf"),
        text("bpm_source"),class,text("sound_class_source"),number("bpm_stated"),number("bpm_detected"),number("note"),
        number("analysis_sample_rate").map(|v|v as i64)])?;
    if let Some(version @ (LEGACY_V2 | LEGACY_V3)) = text("feature_version") {
        let mut blob = Vec::new();
        let mut valid = true;
        for (key, dimension) in ["overall", "spectrum", "timbre", "pitch", "amplitude"]
            .into_iter()
            .zip(analysis::DIMS)
        {
            if let Some(values) = floats(&data["features"][key], dimension) {
                blob.extend(values);
            } else {
                valid = false;
                break;
            }
        }
        if valid {
            store_vector(db, id, version, "", &analysis::DIMS, &blob)?;
            report.legacy_dsp += 1;
        } else {
            report.invalid_vectors += 1;
        }
    } else if data.get("features").is_some() {
        report.invalid_vectors += 1;
    }
    if let Some(model) = data
        .pointer("/semantic/model")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        let values = &data["semantic"]["vector"];
        let size = values.as_array().map_or(0, Vec::len);
        if (1..=4096).contains(&size)
            && let Some(values) = floats(values, size)
            && values.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() > 1e-12
        {
            store_vector(db, id, SEMANTIC, model, &[size], &values)?;
            report.legacy_semantic += 1;
        } else {
            report.invalid_vectors += 1;
        }
    }
    if let Some(items) = data["auto_tags"].as_array() {
        for item in items {
            if item["source"].as_str() == Some("folder") {
                continue;
            }
            let Some(name) = item["id"].as_str() else {
                continue;
            };
            let id_key = tags::canonical_id(name);
            if id_key.is_empty() {
                continue;
            }
            tags::ensure_label(db, &id_key)?;
            db.prepare_cached(
                "INSERT OR IGNORE INTO asset_tags VALUES (?1,?2,?3,?4,'automatic',1)",
            )?
            .execute(params![
                id,
                id_key,
                item["source"].as_str().unwrap_or("legacy"),
                item["score"].as_f64()
            ])?;
        }
    }
    Ok(())
}

pub fn store_vector(
    db: &Connection,
    id: i64,
    version: &str,
    model: &str,
    dims: &[usize],
    values: &[f32],
) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO features VALUES (?1,(SELECT generation FROM assets WHERE id=?1),?2,?3,?4,?5)")?
        .execute(params![id,version,model,serde_json::to_string(dims)?,analysis::vector_blob(values)])?;
    Ok(())
}

fn floats(value: &Value, dimension: usize) -> Option<Vec<f32>> {
    let values = value.as_array().filter(|x| x.len() == dimension)?;
    values
        .iter()
        .map(|v| v.as_f64().map(|v| v as f32).filter(|v| v.is_finite()))
        .collect()
}

fn import_extras(
    db: &Connection,
    source: &Connection,
    roots: &BTreeMap<i64, Root>,
    options: &ImportOptions,
    report: &mut ImportReport,
) -> Result<()> {
    let mut statement = source.prepare("SELECT key,value FROM settings ORDER BY key")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let value: String = row.get(1)?;
        // Older settings sometimes used plain strings. Keep their exact contents as JSON strings.
        let payload = serde_json::from_str::<Value>(&value).unwrap_or(Value::String(value));
        if FOLDER_COLOR_SETTINGS.contains(&key.as_str()) {
            import_folder_colors(db, &key, &payload, options, false)?;
        }
        if key == "custom_tag_library" {
            for label in payload
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                tags::ensure_label(db, &tags::canonical_id(label))?;
            }
        } else if key == "custom_tag_groups" {
            for (label, group) in payload.as_object().into_iter().flatten() {
                let id = tags::canonical_id(label);
                let group = if group == "instrument" {
                    "instrument"
                } else {
                    "character"
                };
                tags::ensure_label(db, &id)?;
                db.execute(
                    "UPDATE tags SET tag_group=?1 WHERE id=?2 AND vocabulary='manual-v1'",
                    params![group, id],
                )?;
            }
        }
        if !FOLDER_COLOR_SETTINGS.contains(&key.as_str())
            && !matches!(
                key.as_str(),
                "synonyms"
                    | "custom_tag_library"
                    | "custom_tag_groups"
                    | "library_inherit_older_colors"
            )
        {
            report.opaque_settings.push(key.clone());
        }
        db.execute(
            "INSERT INTO settings VALUES(?1,1,?2)",
            params![key, payload.to_string()],
        )?;
        report.settings += 1;
    }
    let mut statement = source.prepare("SELECT library_id,prefix FROM library_exclusions")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let prefix: String = row.get(1)?;
        let original = Path::new(&prefix);
        let root = roots
            .get(&id)
            .ok_or_else(|| invalid("exclusion has no library"))?;
        let prefix = relative(&root.original, original)
            .or_else(|| relative(&root.path, &remap(original, options)))
            .unwrap_or_else(|| original.to_path_buf());
        db.execute(
            "INSERT INTO exclusions VALUES(?1,?2,?3)",
            params![id, paths::key(&prefix), paths::encode(&prefix)],
        )?;
    }
    let mut statement = source.prepare("SELECT path,added FROM folder_favorites")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let path = remap(Path::new(&row.get::<_, String>(0)?), options);
        db.execute(
            "INSERT INTO folder_preferences(path_key,path,favorite_added) VALUES(?1,?2,?3)
            ON CONFLICT(path_key) DO UPDATE SET favorite_added=excluded.favorite_added",
            params![
                paths::key(&path),
                paths::encode(&path),
                row.get::<_, Option<f64>>(1)?
            ],
        )?;
    }
    let mut statement = source.prepare(
        "SELECT id,name,target,coalesce(auto_export,0),coalesce(position,0) FROM projects",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let target = row
            .get::<_, Option<String>>(2)?
            .map(|p| paths::encode(&remap(Path::new(&p), options)));
        db.execute(
            "INSERT INTO projects VALUES(?1,?2,?3,?4,?5)",
            params![
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                target,
                row.get::<_, bool>(3)?,
                row.get::<_, i64>(4)?
            ],
        )?;
        report.projects += 1;
    }
    let mut statement = source.prepare("SELECT id,project_id,parent_id,name,source,color,coalesce(position,0) FROM project_items ORDER BY id")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let path = row
            .get::<_, Option<String>>(4)?
            .map(|p| remap(Path::new(&p), options));
        let id = path
            .as_deref()
            .map(|p| asset_id(db, p))
            .transpose()?
            .flatten();
        if path.is_some() && id.is_none() {
            report.unresolved_projects += 1;
        }
        db.execute("INSERT INTO project_items(id,project_id,parent_id,kind,name,asset_id,source,color,position) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![row.get::<_,i64>(0)?,row.get::<_,i64>(1)?,row.get::<_,Option<i64>>(2)?,if path.is_some() {"asset"} else {"folder"},
                row.get::<_,String>(3)?,id,path.as_deref().map(paths::encode),row.get::<_,Option<String>>(5)?,row.get::<_,i64>(6)?])?;
        report.project_items += 1;
    }
    for (old, new, id_column) in [
        (
            "project_export_settings",
            "project_export_options",
            "project_id",
        ),
        ("folder_export_settings", "folder_export_options", "item_id"),
    ] {
        let mut statement = source.prepare(&format!("SELECT {id_column},options FROM {old}"))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            db.execute(
                &format!("INSERT INTO {new} VALUES (?1,1,?2)"),
                params![row.get::<_, i64>(0)?, row.get::<_, String>(1)?],
            )?;
        }
    }
    let mut statement = source.prepare(
        "SELECT path,root_path,parent_path,version,recipe,created,state,details FROM edit_versions",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let path = remap(Path::new(&row.get::<_, String>(0)?), options);
        let root = remap(Path::new(&row.get::<_, String>(1)?), options);
        let parent = remap(Path::new(&row.get::<_, String>(2)?), options);
        db.execute("INSERT INTO versions(path,path_key,root_path,root_key,parent_path,asset_id,root_asset_id,parent_asset_id,
            version,recipe_version,recipe,created,state,details) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,1,?10,?11,?12,?13)",
            params![paths::encode(&path),paths::key(&path),paths::encode(&root),paths::key(&root),paths::encode(&parent),
                asset_id(db,&path)?,asset_id(db,&root)?,asset_id(db,&parent)?,row.get::<_,i64>(3)?,row.get::<_,String>(4)?,
                row.get::<_,f64>(5)?,row.get::<_,String>(6)?,row.get::<_,Option<String>>(7)?])?;
        report.versions += 1;
    }
    Ok(())
}

const FOLDER_COLOR_SETTINGS: &[&str] = &[
    "library_folder_colors",
    "library_manual_folder_colors",
    "library_random_folder_colors",
    "library_main_folders",
];

pub(crate) fn upgrade_folder_colors(db: &Connection) -> Result<()> {
    let mut statement = db.prepare("SELECT value FROM settings WHERE key=?1")?;
    for key in FOLDER_COLOR_SETTINGS {
        let value: Option<String> = statement.query_row([key], |row| row.get(0)).optional()?;
        if let Some(value) = value
            && let Ok(payload) = serde_json::from_str::<Value>(&value)
        {
            import_folder_colors(db, key, &payload, &ImportOptions::default(), true)?;
        }
    }
    Ok(())
}

fn import_folder_colors(
    db: &Connection,
    setting: &str,
    payload: &Value,
    options: &ImportOptions,
    upgrade: bool,
) -> Result<()> {
    if setting == "library_main_folders" {
        for folder in payload
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let path = Path::new(folder);
            if absolute(path) {
                let path = remap(path, options);
                db.execute(
                    "INSERT INTO folder_preferences(path_key,path,main) VALUES (?1,?2,1)
                     ON CONFLICT(path_key) DO UPDATE SET main=coalesce(folder_preferences.main,1)",
                    params![paths::key(&path), paths::encode(&path)],
                )?;
            }
        }
        return Ok(());
    }
    let column = match setting {
        "library_folder_colors" => "legacy_color",
        "library_manual_folder_colors" => "color",
        "library_random_folder_colors" => "random_color",
        _ => return Ok(()),
    };
    let preserve_manual = if upgrade && column == "random_color" {
        " WHERE folder_preferences.color IS NULL"
    } else {
        ""
    };
    let mut write = db.prepare(&format!(
        "INSERT INTO folder_preferences(path_key,path,{column},main) VALUES (?1,?2,?3,?4)
         ON CONFLICT(path_key) DO UPDATE SET {column}=coalesce(folder_preferences.{column},excluded.{column}),
             main=coalesce(folder_preferences.main,excluded.main){preserve_manual}"
    ))?;
    if let Some(entries) = payload.as_object() {
        for (name, value) in entries {
            let path = Path::new(name);
            if !absolute(path) {
                continue;
            }
            let path = remap(path, options);
            let color = value.as_str().or_else(|| value["color"].as_str());
            let main = value["main"].as_bool();
            if color.is_some() || main.is_some() {
                let key = paths::key(&path);
                if upgrade && column == "legacy_color" {
                    db.execute(
                        "UPDATE folder_preferences SET color=NULL WHERE path_key=?1 AND color=?2",
                        params![&key, color],
                    )?;
                }
                write.execute(params![key, paths::encode(&path), color, main])?;
            }
        }
    }
    Ok(())
}

fn asset_id(db: &Connection, path: &Path) -> Result<Option<i64>> {
    Ok(db
        .prepare_cached("SELECT id FROM assets WHERE path_key=?1")?
        .query_row([paths::key(path)], |r| r.get(0))
        .optional()?)
}

fn absolute(path: &Path) -> bool {
    let text = path.to_string_lossy();
    path.is_absolute()
        || text.starts_with(r"\\")
        || text
            .as_bytes()
            .get(1..3)
            .is_some_and(|v| matches!(v, b":\\" | b":/"))
}

fn remote(path: &Path) -> bool {
    let text = paths::display(path);
    text.starts_with(r"\\") || text.starts_with("//")
}

fn relative(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Some(relative) = scan::contained_relative(root, path) {
        return Some(relative);
    }
    // Parse Windows roots across platforms only for an explicitly provided mapping or stored ancestry.
    let windows = |path: &Path| {
        let normalized = path.to_string_lossy().replace('\\', "/");
        let looks_windows =
            normalized.starts_with("//") || normalized.as_bytes().get(1..3) == Some(b":/");
        looks_windows.then_some(normalized)
    };
    let root = windows(root)?;
    let path = windows(path)?;
    let mut parts = path.split('/');
    for component in root.trim_end_matches('/').split('/') {
        if !parts.next()?.eq_ignore_ascii_case(component) {
            return None;
        }
    }
    let tail: Vec<_> = parts.collect();
    if tail.iter().any(|part| matches!(*part, "." | ".." | "")) {
        return None;
    }
    Some(tail.into_iter().collect())
}

fn remap(path: &Path, options: &ImportOptions) -> PathBuf {
    options
        .remaps
        .iter()
        .filter_map(|(source, target)| {
            relative(source, path).map(|relative| (source.as_os_str().len(), target.join(relative)))
        })
        .max_by_key(|(length, _)| *length)
        .map_or_else(|| path.into(), |(_, target)| target)
}
