use std::{
    fs,
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, params};
use serde_json::json;

use crate::{Catalog, Result, bump, invalid, paths, refresh_folder_counts, tags};

impl Catalog {
    pub fn rename_asset(&self, id: i64, name: &str) -> Result<PathBuf> {
        let name = crate::projects::safe_name(name)?;
        let mut writer = self.writer()?;
        let (source, key) = writer.db.query_row(
            "SELECT path,path_key FROM assets WHERE id=?1",
            [id],
            |row| {
                Ok((
                    paths::decode(&row.get::<_, Vec<u8>>(0)?),
                    row.get::<_, Vec<u8>>(1)?,
                ))
            },
        )?;
        let target = source.with_file_name(&name);
        if source == target {
            return Ok(target);
        }
        let stamp = paths::Stamp::read(&source)?;
        let identity = stamp.identity.ok_or_else(|| {
            invalid("This filesystem cannot identify the original file for a recoverable rename")
        })?;
        let tx = writer.db.transaction()?;
        let target_key = paths::key(&target);
        let occupied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM assets WHERE path_key=?1)",
            [&target_key],
            |row| row.get(0),
        )?;
        if occupied || target.exists() {
            return Err(invalid("That filename already exists"));
        }
        let details = json!({"asset":id,"identity":identity});
        tx.execute("INSERT INTO file_operations(kind,state,source,target,details) VALUES ('rename','pending',?1,?2,?3)",
                   params![paths::encode(&source),paths::encode(&target),details.to_string()])?;
        let operation = tx.last_insert_rowid();
        tx.commit()?;
        if let Err(error) = crate::atomic_file::rename_new(&source, &target) {
            writer.db.execute(
                "UPDATE file_operations SET state='abandoned' WHERE id=?1",
                [operation],
            )?;
            return Err(error.into());
        }
        finish(&mut writer.db, operation, id, &source, &target, &identity)?;
        let new_key: Vec<u8> =
            writer
                .db
                .query_row("SELECT path_key FROM assets WHERE id=?1", [id], |row| {
                    row.get(0)
                })?;
        if new_key == key {
            return Err(invalid("Source changed during rename"));
        }
        Ok(target)
    }

    pub fn recover_renames(&self) -> Result<()> {
        let db = self.reader()?;
        let mut statement=db.prepare(
            "SELECT id,source,target,json_extract(details,'$.asset'),json_extract(details,'$.identity')
             FROM file_operations WHERE kind='rename' AND state='pending'"
        )?;
        let operations = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    paths::decode(&row.get::<_, Vec<u8>>(1)?),
                    paths::decode(&row.get::<_, Vec<u8>>(2)?),
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        drop(db);
        if operations.is_empty() {
            return Ok(());
        }
        let mut writer = self.writer()?;
        for (operation, source, target, id, identity) in operations {
            let identity: Vec<u8> = serde_json::from_str(&identity)?;
            finish(&mut writer.db, operation, id, &source, &target, &identity)?;
        }
        Ok(())
    }

    pub fn mark_asset_missing(&self, id: i64) -> Result<()> {
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let path = tx.query_row("SELECT path FROM assets WHERE id=?1", [id], |row| {
            Ok(paths::decode(&row.get::<_, Vec<u8>>(0)?))
        })?;
        if path.exists() {
            return Err(invalid("Original audio is still at its catalog path"));
        }
        let mut statement =
            tx.prepare("SELECT library_id FROM library_assets WHERE asset_id=?1")?;
        let libraries = statement
            .query_map([id], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        tx.execute("UPDATE assets SET missing=1 WHERE id=?1", [id])?;
        tx.execute(
            "UPDATE library_assets SET missing=1 WHERE asset_id=?1",
            [id],
        )?;
        for library in libraries {
            refresh_folder_counts(&tx, library)?;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }
}

fn finish(
    db: &mut rusqlite::Connection,
    operation: i64,
    id: i64,
    source: &Path,
    target: &Path,
    identity: &[u8],
) -> Result<()> {
    let owned = |path: &Path| {
        paths::Stamp::read(path)
            .ok()
            .and_then(|stamp| stamp.identity)
            .as_deref()
            == Some(identity)
    };
    let status: Option<String> = db
        .query_row(
            "SELECT state FROM file_operations WHERE id=?1",
            [operation],
            |row| row.get(0),
        )
        .optional()?;
    if status.as_deref() != Some("pending") {
        return Ok(());
    }
    if !owned(target) {
        db.execute(
            "UPDATE file_operations SET state='abandoned' WHERE id=?1",
            [operation],
        )?;
        return Ok(());
    }
    let old_key = paths::key(source);
    let path: Vec<u8> = db.query_row("SELECT path_key FROM assets WHERE id=?1", [id], |row| {
        row.get(0)
    })?;
    if path != old_key {
        return Err(invalid("Rename journal and catalog disagree"));
    }
    if owned(source) {
        fs::remove_file(source)?;
    }
    let path = paths::encode(target);
    let key = paths::key(target);
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE assets SET path=?2,path_key=?3,display_path=?4,filename=?5 WHERE id=?1",
        params![
            id,
            path,
            key,
            paths::display(target),
            paths::filename(target)
        ],
    )?;
    tx.execute(
        "UPDATE project_items SET source=?2 WHERE asset_id=?1 OR source=?3",
        params![id, path, paths::encode(source)],
    )?;
    tx.execute(
        "UPDATE versions SET path=?2,path_key=?3 WHERE path_key=?1",
        params![old_key, path, key],
    )?;
    tx.execute(
        "UPDATE versions SET root_path=?2,root_key=?3 WHERE root_key=?1",
        params![old_key, path, key],
    )?;
    tx.execute(
        "UPDATE versions SET parent_path=?2 WHERE parent_path=?1",
        params![paths::encode(source), path],
    )?;
    tags::refresh_filename_aliases(&tx, id, target)?;
    tags::project_search(&tx, id)?;
    tx.execute(
        "UPDATE file_operations SET state='ready' WHERE id=?1",
        [operation],
    )?;
    bump(&tx, "browse")?;
    bump(&tx, "versions")?;
    tx.commit()?;
    Ok(())
}
