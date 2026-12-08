use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use vasilka_media::{Clip, Encoding};

use crate::{Catalog, Result, bump, invalid, paths};

type Options = Map<String, Value>;

#[derive(Debug)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub target: Option<PathBuf>,
    pub auto_export: bool,
    pub options: Options,
    pub items: Vec<ProjectItem>,
}

#[derive(Debug)]
pub struct ProjectItem {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub source: Option<PathBuf>,
    pub color: String,
    pub position: i64,
    pub export_options: Options,
    pub grid: Option<Value>,
}

pub enum ProjectChange {
    Create(String),
    CreateWithFiles(String, Vec<PathBuf>),
    Delete(i64),
    Configure(i64, String, Option<PathBuf>, bool, Options),
    Reorder(i64, i32),
    AddFolder(i64, Option<i64>, String),
    AddFiles(i64, Option<i64>, Vec<PathBuf>),
    Move(i64, i64, Option<i64>),
    ReorderItem(i64, i64, i32),
    CopyItem(i64, i64, i64, Option<i64>),
    EditItem(i64, i64, String, String),
    FolderOptions(i64, i64, Options),
    Remove(i64, i64),
    Import(PathBuf),
    Export(i64, Option<PathBuf>),
}

#[derive(Deserialize, Serialize)]
struct Manifest {
    format: String,
    #[serde(default = "one")]
    version: u32,
    name: String,
    #[serde(default)]
    items: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    export_options: Options,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    id: i64,
    parent_id: Option<i64>,
    name: String,
    source: Option<String>,
    #[serde(default)]
    color: String,
    #[serde(default)]
    position: i64,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    export_options: Options,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grid: Option<Value>,
}

fn one() -> u32 {
    1
}

impl Catalog {
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut db = self.reader()?;
        let tx = db.transaction()?;
        let mut statement = tx.prepare(
            "SELECT p.id,p.name,p.target,p.auto_export,coalesce(o.options,'{}')
             FROM projects p LEFT JOIN project_export_options o ON o.project_id=p.id
             ORDER BY p.position,p.id",
        )?;
        let records = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?.map(|p| paths::decode(&p)),
                row.get(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut projects = Vec::new();
        for row in records {
            let (id, name, target, auto_export, options) = row?;
            projects.push(Project {
                id,
                name,
                target,
                auto_export,
                options: serde_json::from_str(&options)?,
                items: items(&tx, id)?,
            });
        }
        Ok(projects)
    }

    pub fn change_project(&self, change: ProjectChange) -> Result<(i64, String)> {
        if let ProjectChange::Export(id, target) = change {
            let project = self
                .projects()?
                .into_iter()
                .find(|p| p.id == id)
                .ok_or_else(|| invalid("Project no longer exists"))?;
            let target = target
                .as_deref()
                .or(project.target.as_deref())
                .ok_or_else(|| invalid("Choose an export folder"))?;
            export(&project, target)?;
            return Ok((id, format!("Exported to {}", target.display())));
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let id = match change {
            change @ (ProjectChange::Create(_) | ProjectChange::CreateWithFiles(..)) => {
                let (name, sources) = match change {
                    ProjectChange::Create(name) => (name, Vec::new()),
                    ProjectChange::CreateWithFiles(name, files) => (name, files),
                    _ => unreachable!(),
                };
                let name = safe_name(&name)?;
                let target =
                    std::path::absolute(self.path().with_file_name("exports").join(&name))?;
                let project = create(&tx, &name, &target)?;
                for source in sources {
                    if !source.is_file() || !vasilka_media::is_audio_candidate(&source) {
                        return Err(invalid(format!(
                            "Audio file unavailable: {}",
                            source.display()
                        )));
                    }
                    add(
                        &tx,
                        project,
                        None,
                        &paths::filename(&source),
                        Some(&source),
                        "",
                        None,
                    )?;
                }
                project
            }
            ProjectChange::Delete(id) => {
                tx.execute("DELETE FROM projects WHERE id=?1", [id])?;
                id
            }
            ProjectChange::Configure(id, name, target, auto, options) => {
                check_options(&options, false)?;
                let target = target
                    .map(std::path::absolute)
                    .transpose()?
                    .map(|p| paths::encode(&p));
                if auto && target.is_none() {
                    return Err(invalid("Automatic export needs a destination"));
                }
                tx.execute(
                    "UPDATE projects SET name=?2,target=?3,auto_export=?4 WHERE id=?1",
                    params![id, safe_name(&name)?, target, auto],
                )?;
                set_options(&tx, id, &options, false)?;
                id
            }
            ProjectChange::Reorder(id, offset) => {
                reorder(&tx, id, None, offset)?;
                id
            }
            ProjectChange::AddFolder(id, parent, name) => {
                add(&tx, id, parent, &name, None, "", None)?;
                id
            }
            ProjectChange::AddFiles(id, parent, sources) => {
                for source in sources {
                    if !source.is_file() || !vasilka_media::is_audio_candidate(&source) {
                        return Err(invalid(format!(
                            "Audio file unavailable: {}",
                            source.display()
                        )));
                    }
                    add(
                        &tx,
                        id,
                        parent,
                        &paths::filename(&source),
                        Some(&source),
                        "",
                        None,
                    )?;
                }
                id
            }
            ProjectChange::Move(id, item, parent) => {
                check_parent(&tx, id, parent)?;
                let position = next_position(&tx, id, parent)?;
                tx.execute("UPDATE project_items SET parent_id=?3,position=?4 WHERE project_id=?1 AND id=?2", params![id,item,parent,position])?;
                id
            }
            ProjectChange::ReorderItem(id, item, offset) => {
                reorder(&tx, id, Some(item), offset)?;
                id
            }
            ProjectChange::CopyItem(from, item, id, parent) => {
                let records = items(&tx, from)?;
                let mut children = HashMap::<_, Vec<_>>::new();
                for record in &records {
                    children.entry(record.parent_id).or_default().push(record);
                }
                let root = records
                    .iter()
                    .find(|record| record.id == item)
                    .ok_or_else(|| invalid("Copied item no longer exists"))?;
                let mut pending = VecDeque::from([(root, parent)]);
                while let Some((record, parent)) = pending.pop_front() {
                    let child = add(
                        &tx,
                        id,
                        parent,
                        &record.name,
                        record.source.as_deref(),
                        &record.color,
                        None,
                    )?;
                    set_options(&tx, child, &record.export_options, true)?;
                    if let Some(grid) = &record.grid {
                        save_grid(&tx, child, grid)?;
                    }
                    if let Some(descendants) = children.get(&Some(record.id)) {
                        pending.extend(descendants.iter().map(|record| (*record, Some(child))));
                    }
                }
                id
            }
            ProjectChange::EditItem(id, item, name, color) => {
                tx.execute(
                    "UPDATE project_items SET name=?3,color=?4 WHERE project_id=?1 AND id=?2",
                    params![id, item, safe_name(&name)?, color],
                )?;
                id
            }
            ProjectChange::FolderOptions(id, item, options) => {
                check_parent(&tx, id, Some(item))?;
                check_options(&options, true)?;
                set_options(&tx, item, &options, true)?;
                id
            }
            ProjectChange::Remove(id, item) => {
                tx.execute(
                    "DELETE FROM project_items WHERE project_id=?1 AND id=?2",
                    params![id, item],
                )?;
                id
            }
            ProjectChange::Import(path) => import(&tx, &path)?,
            ProjectChange::Export(..) => unreachable!(),
        };
        bump(&tx, "settings")?;
        tx.commit()?;
        Ok((id, "Projects updated".into()))
    }
}

fn items(db: &Connection, project: i64) -> Result<Vec<ProjectItem>> {
    let mut statement = db.prepare(
        "SELECT i.id,i.parent_id,i.name,coalesce(a.path,i.source),coalesce(i.color,''),
                i.position,coalesce(o.options,'{}'),g.metadata
         FROM project_items i LEFT JOIN assets a ON a.id=i.asset_id
         LEFT JOIN folder_export_options o ON o.item_id=i.id
         LEFT JOIN project_grid_metadata g ON g.item_id=i.id
         WHERE i.project_id=?1 ORDER BY i.position,i.id",
    )?;
    let records = statement.query_map([project], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get::<_, Option<Vec<u8>>>(3)?.map(|p| paths::decode(&p)),
            row.get(4)?,
            row.get(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, Option<String>>(7)?,
        ))
    })?;
    records
        .map(|row| {
            let (id, parent_id, name, source, color, position, options, grid) = row?;
            Ok(ProjectItem {
                id,
                parent_id,
                name,
                source,
                color,
                position,
                export_options: serde_json::from_str(&options)?,
                grid: grid.map(|value| serde_json::from_str(&value)).transpose()?,
            })
        })
        .collect()
}

fn create(db: &Connection, name: &str, target: &Path) -> Result<i64> {
    db.execute(
        "INSERT INTO projects(name,target,auto_export,position)
         SELECT ?1,?2,0,coalesce(max(position)+1,0) FROM projects",
        params![name, paths::encode(target)],
    )?;
    Ok(db.last_insert_rowid())
}

fn check_parent(db: &Connection, project: i64, parent: Option<i64>) -> Result<()> {
    if let Some(parent) = parent {
        let valid: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM project_items WHERE id=?2 AND project_id=?1 AND kind='folder')",
            params![project,parent], |row| row.get(0)
        )?;
        if !valid {
            return Err(invalid("Choose a folder in the same project"));
        }
    }
    Ok(())
}

fn next_position(db: &Connection, project: i64, parent: Option<i64>) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(position)+1,0) FROM project_items WHERE project_id=?1 AND parent_id IS ?2",
        params![project,parent], |row| row.get(0),
    )?)
}

fn add(
    db: &Connection,
    project: i64,
    parent: Option<i64>,
    name: &str,
    source: Option<&Path>,
    color: &str,
    position: Option<i64>,
) -> Result<i64> {
    check_parent(db, project, parent)?;
    let source = source
        .map(|path| path.canonicalize().or_else(|_| std::path::absolute(path)))
        .transpose()?;
    let key = source.as_deref().map(paths::key);
    let kind = if source.is_some() { "asset" } else { "folder" };
    db.execute(
        "INSERT INTO project_items(project_id,parent_id,kind,name,asset_id,source,color,position)
         VALUES (?1,?2,?3,?4,(SELECT id FROM assets WHERE path_key=?5),?6,?7,?8)",
        params![
            project,
            parent,
            kind,
            safe_name(name)?,
            key,
            source.as_deref().map(paths::encode),
            color,
            position.unwrap_or(next_position(db, project, parent)?)
        ],
    )?;
    Ok(db.last_insert_rowid())
}

fn reorder(db: &Connection, project: i64, item: Option<i64>, offset: i32) -> Result<()> {
    let (id, ids, update) = if let Some(id) = item {
        let mut query = db.prepare(
            "SELECT id FROM project_items WHERE project_id=?1 AND parent_id IS
             (SELECT parent_id FROM project_items WHERE id=?2 AND project_id=?1) ORDER BY position,id"
        )?;
        let ids = query
            .query_map(params![project, id], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        (id, ids, "UPDATE project_items SET position=?2 WHERE id=?1")
    } else {
        let mut query = db.prepare("SELECT id FROM projects ORDER BY position,id")?;
        let ids = query
            .query_map([], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        (project, ids, "UPDATE projects SET position=?2 WHERE id=?1")
    };
    let mut ids = ids;
    if let Some(index) = ids.iter().position(|&candidate| candidate == id) {
        let target = index
            .saturating_add_signed(offset as isize)
            .min(ids.len() - 1);
        ids.swap(index, target);
        for (position, id) in ids.into_iter().enumerate() {
            db.execute(update, params![id, position])?;
        }
    }
    Ok(())
}

fn set_options(db: &Connection, id: i64, options: &Options, folder: bool) -> Result<()> {
    let (table, key) = if folder {
        ("folder_export_options", "item_id")
    } else {
        ("project_export_options", "project_id")
    };
    if options.is_empty() {
        db.execute(&format!("DELETE FROM {table} WHERE {key}=?1"), [id])?;
    } else {
        db.execute(
            &format!("INSERT OR REPLACE INTO {table}({key},version,options) VALUES (?1,1,?2)"),
            params![id, serde_json::to_string(options)?],
        )?;
    }
    Ok(())
}

fn save_grid(db: &Connection, item: i64, grid: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO project_grid_metadata VALUES (?1,?2)",
        params![item, serde_json::to_string(grid)?],
    )?;
    Ok(())
}

pub(crate) fn safe_name(name: &str) -> Result<String> {
    let name = name.trim();
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty()
        || name.ends_with('.')
        || reserved
        || name
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return Err(invalid(format!("Invalid portable name: {name:?}")));
    }
    Ok(name.into())
}

fn options_defaults() -> Options {
    json!({"rate":0,"channels":"keep","format":"keep","normalize":false,
          "gate_trim":false,"gate_trim_db":-60.0,"perfect_sample":false,"rename":false,"grid":false})
        .as_object().cloned().unwrap()
}

fn check_options(options: &Options, folder: bool) -> Result<()> {
    let defaults = options_defaults();
    for (key, value) in options {
        let valid = match key.as_str() {
            field if folder && value.is_null() => defaults.contains_key(field),
            "rate" => value
                .as_u64()
                .is_some_and(|rate| rate == 0 || (8000..=192000).contains(&rate)),
            "channels" => matches!(value.as_str(), Some("keep" | "mono" | "stereo")),
            "format" => matches!(
                value.as_str(),
                Some(
                    "keep"
                        | "WAV · PCM 16"
                        | "WAV · PCM 24"
                        | "WAV · Float 32"
                        | "FLAC · PCM 16"
                        | "FLAC · PCM 24"
                )
            ),
            "gate_trim_db" => value
                .as_f64()
                .is_some_and(|db| (-120.0..=0.0).contains(&db)),
            "normalize" | "gate_trim" | "perfect_sample" | "rename" | "grid" => value.is_boolean(),
            _ => false,
        };
        if !valid {
            return Err(invalid(format!("Invalid project export setting: {key}")));
        }
    }
    Ok(())
}

fn order(entries: &[(i64, Option<i64>, bool)]) -> Result<Vec<usize>> {
    let mut ids = HashMap::new();
    let mut children = HashMap::<_, Vec<_>>::new();
    for (index, &(id, parent, folder)) in entries.iter().enumerate() {
        if ids.insert(id, folder).is_some() {
            return Err(invalid("Duplicate project item identifier"));
        }
        children.entry(parent).or_default().push(index);
    }
    if children
        .keys()
        .flatten()
        .any(|id| ids.get(id) != Some(&true))
    {
        return Err(invalid(
            "A project item's parent is missing or is an audio file",
        ));
    }
    let mut pending: VecDeque<_> = children.remove(&None).unwrap_or_default().into();
    let mut output = Vec::with_capacity(entries.len());
    while let Some(index) = pending.pop_front() {
        output.push(index);
        pending.extend(children.remove(&Some(entries[index].0)).unwrap_or_default());
    }
    if output.len() != entries.len() {
        return Err(invalid("Project folder cycle"));
    }
    Ok(output)
}

fn import(db: &Connection, manifest: &Path) -> Result<i64> {
    let root = manifest
        .canonicalize()?
        .parent()
        .ok_or_else(|| invalid("Invalid manifest location"))?
        .to_path_buf();
    let file = fs::File::open(manifest)?;
    if file.metadata()?.len() > 32 * 1024 * 1024 {
        return Err(invalid("Project manifest exceeds 32 MiB"));
    }
    let project: Manifest = serde_json::from_reader(BufReader::new(file))?;
    if project.format != "sample-atlas-project"
        || !matches!(project.version, 1 | 2)
        || project.items.len() > 100_000
    {
        return Err(invalid("Unsupported Vasilka project manifest"));
    }
    check_options(&project.export_options, false)?;
    let ordered = order(
        &project
            .items
            .iter()
            .map(|item| (item.id, item.parent_id, item.source.is_none()))
            .collect::<Vec<_>>(),
    )?;
    let id = create(db, &safe_name(&project.name)?, &root)?;
    set_options(db, id, &project.export_options, false)?;
    let mut ids = HashMap::new();
    for index in ordered {
        let item = &project.items[index];
        let source = item
            .source
            .as_deref()
            .map(|source| portable_source(&root, source))
            .transpose()?;
        if source.is_some() && !item.export_options.is_empty() {
            return Err(invalid("Only folders can have export overrides"));
        }
        check_options(&item.export_options, true)?;
        let item_id = add(
            db,
            id,
            item.parent_id.map(|parent| ids[&parent]),
            &item.name,
            source.as_deref(),
            &item.color,
            Some(item.position),
        )?;
        set_options(db, item_id, &item.export_options, true)?;
        if let Some(grid) = &item.grid {
            save_grid(db, item_id, grid)?;
        }
        ids.insert(item.id, item_id);
    }
    Ok(id)
}

fn portable_source(root: &Path, source: &str) -> Result<PathBuf> {
    let rel = source
        .split(['/', '\\'])
        .map(safe_name)
        .collect::<Result<PathBuf>>()?;
    let source = root.join(rel).canonicalize()?;
    if !source.starts_with(root) || !source.is_file() {
        return Err(invalid(
            "Project source escapes the manifest directory or is not a file",
        ));
    }
    Ok(source)
}

fn export(project: &Project, destination: &Path) -> Result<()> {
    let defaults = options_defaults();
    check_options(&project.options, false)?;
    let ordered = order(
        &project
            .items
            .iter()
            .map(|item| (item.id, item.parent_id, item.source.is_none()))
            .collect::<Vec<_>>(),
    )?;
    let mut by_parent = HashMap::<_, Vec<_>>::new();
    for item in &project.items {
        safe_name(&item.name)?;
        check_options(&item.export_options, true)?;
        if let Some(source) = &item.source {
            if !source.is_file() {
                return Err(invalid(format!(
                    "Missing project sample: {}",
                    source.display()
                )));
            }
            by_parent.entry(item.parent_id).or_default().push(item);
        }
    }
    fs::create_dir_all(destination)?;
    let target = destination.canonicalize()?;
    let manifest = target.join("project.json");
    match fs::symlink_metadata(&manifest) {
        Ok(metadata) => {
            if metadata.is_symlink()
                || !metadata.is_file()
                || serde_json::from_reader::<_, Value>(BufReader::new(fs::File::open(&manifest)?))
                    .ok()
                    .and_then(|v| v.get("format").cloned())
                    != Some(json!("sample-atlas-project"))
            {
                return Err(invalid(
                    "The destination contains an unrelated project.json",
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let mut used = HashSet::from(["project.json".to_string()]);
    let mut folders = HashMap::from([(
        None,
        (PathBuf::new(), defaults.clone(), project.name.clone()),
    )]);
    folders
        .get_mut(&None)
        .unwrap()
        .1
        .extend(project.options.clone());
    let mut entries = Vec::new();
    let mut ordinals = HashMap::<_, usize>::new();
    let mut grids = HashSet::new();
    for index in ordered {
        let item = &project.items[index];
        let (parent, inherited, parent_name) = &folders[&item.parent_id];
        let (relative, grid) = if let Some(source) = &item.source {
            if inherited["grid"] == true {
                if !grids.insert(item.parent_id) {
                    continue;
                }
                let options = grid_options(inherited)?;
                let mut file = tempfile::NamedTempFile::new_in(target.join(parent))?;
                let grid = render_grid(&by_parent[&item.parent_id], &options, file.as_file_mut())?;
                let rel = parent.join(safe_name(&format!("{parent_name}_grid.wav"))?);
                (publish(&target, &rel, file, &mut used)?, Some(grid))
            } else {
                let format = inherited["format"].as_str().unwrap();
                let extension = match format {
                    "keep" => source
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or(""),
                    name if name.starts_with("FLAC") => "flac",
                    _ => "wav",
                };
                let name = if inherited["rename"] == true && item.parent_id.is_some() {
                    let number = ordinals.entry(item.parent_id).or_default();
                    *number += 1;
                    PathBuf::from(format!("{parent_name}_{number}")).with_extension(extension)
                } else if format == "keep" {
                    PathBuf::from(&item.name)
                } else {
                    PathBuf::from(&item.name).with_extension(extension)
                };
                let transformed = inherited.iter().any(|(key, value)| {
                    !matches!(key.as_str(), "rename" | "gate_trim_db") && defaults[key] != *value
                });
                let mut file = tempfile::NamedTempFile::new_in(target.join(parent))?;
                if transformed {
                    let clip = render(source, inherited)?;
                    write_format(&clip, file.as_file_mut(), &target, format, source)?;
                } else {
                    std::io::copy(&mut fs::File::open(source)?, file.as_file_mut())?;
                }
                let rel = parent.join(safe_name(&paths::filename(&name))?);
                (publish(&target, &rel, file, &mut used)?, item.grid.clone())
            }
        } else {
            let rel = available(
                &target,
                &parent.join(safe_name(&item.name)?),
                None,
                &mut used,
            )?;
            fs::create_dir_all(target.join(&rel))?;
            let mut effective = inherited.clone();
            for (key, value) in &item.export_options {
                effective.insert(
                    key.clone(),
                    if value.is_null() {
                        defaults[key].clone()
                    } else {
                        value.clone()
                    },
                );
            }
            folders.insert(Some(item.id), (rel.clone(), effective, item.name.clone()));
            (rel, None)
        };
        entries.push(Entry {
            id: item.id,
            parent_id: item.parent_id,
            name: paths::filename(&relative),
            source: item
                .source
                .as_ref()
                .map(|_| relative.to_string_lossy().replace('\\', "/")),
            color: item.color.clone(),
            position: item.position,
            export_options: item.export_options.clone(),
            grid,
        });
    }
    let extended = folders[&None].1 != defaults
        || project
            .items
            .iter()
            .any(|item| !item.export_options.is_empty());
    let data = Manifest {
        format: "sample-atlas-project".into(),
        version: if extended { 2 } else { 1 },
        name: project.name.clone(),
        items: entries,
        export_options: if extended {
            folders.remove(&None).unwrap().1
        } else {
            Options::new()
        },
    };
    let mut temp = tempfile::NamedTempFile::new_in(&target)?;
    serde_json::to_writer_pretty(&mut temp, &data)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    temp.persist(&manifest)?;
    Ok(())
}

fn available(
    root: &Path,
    relative: &Path,
    file: Option<&Path>,
    used: &mut HashSet<String>,
) -> Result<PathBuf> {
    let parent = relative.parent().unwrap_or(Path::new(""));
    if !root.join(parent).canonicalize()?.starts_with(root) {
        return Err(invalid("Export folder escapes destination"));
    }
    let stem = relative
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let extension = relative
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    for number in 1..=100_000 {
        let candidate = if number == 1 {
            relative.to_path_buf()
        } else {
            parent
                .join(format!("{stem}_{number}"))
                .with_extension(extension)
        };
        let key = candidate.to_string_lossy().to_lowercase();
        if used.contains(&key) {
            continue;
        }
        let destination = root.join(&candidate);
        match fs::symlink_metadata(&destination) {
            Ok(entry) if entry.is_symlink() || !destination.canonicalize()?.starts_with(root) => {
                return Err(invalid(format!(
                    "Unsafe export path: {}",
                    destination.display()
                )));
            }
            Ok(entry) if entry.is_dir() && file.is_none() => {}
            Ok(entry)
                if entry.is_file()
                    && file
                        .map(|file| equal(file, &destination))
                        .transpose()?
                        .unwrap_or(false) => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        used.insert(key);
        return Ok(candidate);
    }
    Err(invalid("Too many existing files with this export name"))
}

fn publish(
    root: &Path,
    base: &Path,
    file: tempfile::NamedTempFile,
    used: &mut HashSet<String>,
) -> Result<PathBuf> {
    file.as_file().sync_all()?;
    let relative = available(root, base, Some(file.path()), used)?;
    let destination = root.join(&relative);
    if !destination.exists() {
        file.persist_noclobber(&destination)?;
    }
    Ok(relative)
}

fn equal(a: &Path, b: &Path) -> Result<bool> {
    let (a, b) = (fs::File::open(a)?, fs::File::open(b)?);
    let length = a.metadata()?.len();
    if length != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (BufReader::new(a), BufReader::new(b));
    let (mut left, mut right) = ([0; 8192], [0; 8192]);
    let mut remaining = length;
    while remaining > 0 {
        let len = remaining.min(left.len() as u64) as usize;
        a.read_exact(&mut left[..len])?;
        b.read_exact(&mut right[..len])?;
        if left[..len] != right[..len] {
            return Ok(false);
        }
        remaining -= len as u64;
    }
    Ok(true)
}

fn grid_options(options: &Options) -> Result<Options> {
    let mut options = options.clone();
    if options["rate"] == 0 {
        options.insert("rate".into(), json!(48000));
    }
    if options["channels"] == "keep" {
        options.insert("channels".into(), json!("mono"));
    }
    if options["format"] == "keep" {
        options.insert("format".into(), json!("WAV · PCM 16"));
    }
    if options["format"]
        .as_str()
        .is_none_or(|name| !name.starts_with("WAV"))
    {
        return Err(invalid("Grid export requires a WAV format"));
    }
    Ok(options)
}

fn render(source: &Path, options: &Options) -> Result<Clip> {
    let mut clip = Clip::load(source)?;
    if options["gate_trim"] == true {
        let threshold = 10.0_f32.powf(options["gate_trim_db"].as_f64().unwrap() as f32 / 20.0);
        if let Some(last) = clip
            .data
            .chunks_exact(clip.channels)
            .rposition(|frame| frame.iter().any(|value| value.abs() >= threshold))
        {
            let padding = (f64::from(clip.rate) * 0.005).round() as usize;
            let end = (last + 1 + padding)
                .max(clip.markers.forward_loop.map_or(0, |(_, b)| b as usize))
                .clamp(2, clip.frames());
            clip.crop(0..end);
        }
    }
    let channels = match options["channels"].as_str() {
        Some("mono") => 1,
        Some("stereo") => 2,
        _ => clip.channels,
    };
    let rate = options["rate"]
        .as_u64()
        .filter(|&value| value > 0)
        .unwrap_or(u64::from(clip.rate)) as u32;
    clip.convert(channels, rate)?;
    if options["normalize"] == true {
        clip.normalize(0..clip.frames(), -1.0);
    }
    if options["perfect_sample"] == true {
        let frames = clip.frames();
        let count = (frames / 2).min(((f64::from(clip.rate) * 0.001).round() as usize).max(2));
        for n in 0..count {
            let gain =
                0.5 - 0.5 * (std::f32::consts::PI * n as f32 / (count - 1).max(1) as f32).cos();
            for ch in 0..clip.channels {
                clip.data[n * clip.channels + ch] *= gain;
                clip.data[(frames - 1 - n) * clip.channels + ch] *= gain;
            }
        }
    }
    Ok(clip)
}

fn encoding(format: &str) -> Encoding {
    match format {
        "WAV · PCM 16" | "FLAC · PCM 16" => Encoding::Pcm16,
        "WAV · Float 32" => Encoding::Float32,
        _ => Encoding::Pcm24,
    }
}

fn write_format(
    clip: &Clip,
    out: &mut fs::File,
    directory: &Path,
    format: &str,
    source: &Path,
) -> Result<()> {
    if format.starts_with("WAV") {
        clip.write_wav(out, encoding(format))?;
        return Ok(());
    }
    let (container, codec, bits) = if format.starts_with("FLAC") {
        (
            "flac",
            "flac",
            if encoding(format) == Encoding::Pcm16 {
                16
            } else {
                24
            },
        )
    } else {
        let pcm = vasilka_media::PcmSource::open(source)?;
        let info = pcm.info();
        let depth = info.bits_per_sample;
        let extension = source
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let codec = pcm.codec().to_ascii_lowercase();
        let wave_encoding = match (extension.as_str(), depth) {
            ("wav", Some(16)) if codec.contains("pcm") => Some(Encoding::Pcm16),
            ("wav", Some(24)) if codec.contains("pcm") => Some(Encoding::Pcm24),
            ("wav", Some(32)) if codec.contains("f32") => Some(Encoding::Float32),
            _ => None,
        };
        if let Some(encoding) = wave_encoding {
            clip.write_wav(out, encoding)?;
            return Ok(());
        }
        let int_be = match depth {
            Some(8) => "pcm_s8",
            Some(24) => "pcm_s24be",
            Some(32) => "pcm_s32be",
            _ => "pcm_s16be",
        };
        let int_le = match depth {
            Some(8) => "pcm_u8",
            Some(24) => "pcm_s24le",
            Some(32) => "pcm_s32le",
            _ => "pcm_s16le",
        };
        match extension.as_str() {
            "wav" if codec.contains("f32") => ("wav", "pcm_f32le", 0),
            "wav" if codec.contains("f64") => ("wav", "pcm_f64le", 0),
            "wav" if codec.contains("pcm") => ("wav", int_le, 0),
            "flac" | "fla" => (
                "flac",
                "flac",
                if depth.unwrap_or(16) > 16 { 24 } else { 16 },
            ),
            "aif" | "aiff" | "aifc" => ("aiff", int_be, 0),
            "au" | "snd" => ("au", int_be, 0),
            "caf" => ("caf", int_le, 0),
            "ogg" | "opus" if codec.contains("opus") => ("ogg", "libopus", 0),
            "ogg" => ("ogg", "libvorbis", 0),
            "mp2" => ("mp2", "mp2", 0),
            "mp3" => ("mp3", "libmp3lame", 0),
            "aac" => ("adts", "aac", 0),
            "mp4" | "mp4a" | "m4a" if codec.contains("alac") => ("ipod", "alac", 0),
            "mp4" | "mp4a" | "m4a" => ("ipod", "aac", 0),
            "wma" => ("asf", "wmav2", 0),
            _ => return Err(invalid("Choose an explicit format for processed export")),
        }
    };
    if clip.markers.forward_loop.is_some() {
        return Err(invalid(
            "Choose WAV PCM 16, PCM 24 or Float to preserve the forward loop",
        ));
    }
    let mut input = tempfile::NamedTempFile::new_in(directory)?;
    clip.write_wav(input.as_file_mut(), Encoding::Float32)?;
    let encoded = tempfile::NamedTempFile::new_in(directory)?.into_temp_path();
    let mut command =
        std::process::Command::new(vasilka_media::ffmpeg_program("VASILKA_FFMPEG", "ffmpeg"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
        .args(["-nostdin", "-v", "error", "-y", "-i"])
        .arg(input.path())
        .args(["-c:a", codec]);
    if bits != 0 {
        command.args(["-sample_fmt", if bits == 16 { "s16" } else { "s32" }]);
        command.args(["-bits_per_raw_sample", if bits == 16 { "16" } else { "24" }]);
    }
    let result = command.args(["-f", container]).arg(&encoded).output()?;
    if !result.status.success() {
        return Err(invalid(format!(
            "FFmpeg export failed: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    std::io::copy(&mut fs::File::open(&encoded)?, out)?;
    Ok(())
}

fn render_grid(items: &[&ProjectItem], options: &Options, out: &mut fs::File) -> Result<Value> {
    let mut inputs = Vec::new();
    let mut total_samples = 0;
    for item in items {
        let clip = render(item.source.as_deref().unwrap(), options)?;
        total_samples += clip.data.len();
        if total_samples > 64 * 1024 * 1024 {
            return Err(invalid("Grid audio exceeds the 256 MiB editing limit"));
        }
        inputs.push(clip);
    }
    let first = &inputs[0];
    let (rate, channels) = (first.rate, first.channels);
    let slots = items.len().max(4).next_power_of_two();
    let gap = ((f64::from(rate) * 0.002).round() as usize).max(2);
    let slot_frames = inputs.iter().map(Clip::frames).max().unwrap() + gap;
    let size = slot_frames
        .checked_mul(slots)
        .and_then(|frames| frames.checked_mul(channels))
        .filter(|&size| size <= 64 * 1024 * 1024)
        .ok_or_else(|| invalid("Grid audio exceeds the 256 MiB editing limit"))?;
    let mut clip = Clip {
        rate,
        channels,
        data: Vec::with_capacity(size),
        markers: Default::default(),
    };
    let mut samples = Vec::new();
    let mut inherited_cues = Vec::new();
    for (index, (input, item)) in inputs.into_iter().zip(items).enumerate() {
        let start = index * slot_frames;
        samples.push(json!({"name":item.name,"start":start,"frames":input.frames()}));
        clip.markers.cues.push(vasilka_media::Cue {
            id: index as u32 + 1,
            frame: start as u64,
            label: Some(item.name.clone()),
        });
        for cue in input.markers.cues {
            inherited_cues.push(vasilka_media::Cue {
                id: 0,
                frame: start as u64 + cue.frame,
                label: cue.label,
            });
        }
        clip.data.extend(input.data);
        clip.data.resize((start + slot_frames) * channels, 0.0);
    }
    clip.data.resize(size, 0.0);
    for (index, mut cue) in inherited_cues.into_iter().enumerate() {
        cue.id = (items.len() + index + 1) as u32;
        clip.markers.cues.push(cue);
    }
    clip.write_wav(out, encoding(options["format"].as_str().unwrap()))?;
    Ok(json!({"slots":slots,"slot_frames":slot_frames,"sample_rate":rate,"samples":samples}))
}
