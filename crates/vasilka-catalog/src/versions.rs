use std::{
    fs,
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use vasilka_media::{Clip, Encoding};

use crate::{Catalog, IndexOptions, Result, bump, invalid, now, paths, tags};

pub struct Version {
    pub path: PathBuf,
    pub number: i64,
    pub parent: PathBuf,
    pub recipe: Value,
}

pub fn save_wav(path: &Path, clip: &Clip, encoding: Encoding) -> Result<()> {
    let path = std::path::absolute(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| invalid("Choose a WAV destination"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    clip.write_wav(temporary.as_file_mut(), encoding)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path)?;
    Ok(())
}

impl Catalog {
    pub fn versions(&self, source: &Path) -> Result<Vec<Version>> {
        let path = source
            .canonicalize()
            .or_else(|_| std::path::absolute(source))?;
        let key = paths::key(&path);
        let db = self.reader()?;
        let mut statement = db.prepare(
            "SELECT path,version,parent_path,recipe FROM versions
             WHERE root_key=coalesce((SELECT root_key FROM versions WHERE path_key=?1),?1)
             AND state='ready' ORDER BY version DESC",
        )?;
        let rows = statement.query_map([key], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (path, number, parent, recipe) = row?;
            Ok(Version {
                path: paths::decode(&path),
                number,
                parent: paths::decode(&parent),
                recipe: serde_json::from_str(&recipe)?,
            })
        })
        .collect()
    }

    pub fn save_version(
        &self,
        source: &Path,
        folder: &Path,
        clip: &Clip,
        encoding: Encoding,
        recipe: &Value,
    ) -> Result<PathBuf> {
        let parent = source.canonicalize()?;
        fs::create_dir_all(folder)?;
        let folder = folder.canonicalize()?;
        let mut temporary = tempfile::NamedTempFile::new_in(&folder)?;
        clip.write_wav(temporary.as_file_mut(), encoding)?;
        temporary.as_file().sync_all()?;
        let digest = digest(temporary.path())?;
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let parent_key = paths::key(&parent);
        let root = tx
            .query_row(
                "SELECT root_path FROM versions WHERE path_key=?1",
                [&parent_key],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()?
            .map_or_else(|| parent.clone(), |bytes| paths::decode(&bytes));
        let root_key = paths::key(&root);
        let stem = root
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sample");
        let mut number: i64 = tx.query_row(
            "SELECT coalesce(max(version),0)+1 FROM versions WHERE root_key=?1",
            [&root_key],
            |row| row.get(0),
        )?;
        let path = loop {
            let path = folder.join(format!("{stem}_v{number:03}.wav"));
            let used: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM versions WHERE path_key=?1)",
                [paths::key(&path)],
                |row| row.get(0),
            )?;
            if !used && !path.exists() {
                break path;
            }
            number = number
                .checked_add(1)
                .ok_or_else(|| invalid("No version number available"))?;
        };
        let details = json!({"sha256":digest,"frames":clip.frames(),"sample_rate":clip.rate,"channels":clip.channels});
        tx.execute(
            "INSERT INTO versions(path,path_key,root_path,root_key,parent_path,root_asset_id,parent_asset_id,
                                  version,recipe_version,recipe,created,state,details)
             VALUES (?1,?2,?3,?4,?5,(SELECT id FROM assets WHERE path_key=?4),(SELECT id FROM assets WHERE path_key=?6),
                     ?7,1,?8,?9,'pending',?10)",
            params![paths::encode(&path),paths::key(&path),paths::encode(&root),root_key,
                    paths::encode(&parent),parent_key,number,serde_json::to_string(recipe)?,now(),details.to_string()],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        temporary.persist_noclobber(&path)?;
        let tx = writer.db.transaction()?;
        tx.execute("UPDATE versions SET state='ready' WHERE id=?1", [id])?;
        bump(&tx, "versions")?;
        tx.commit()?;
        drop(writer);
        self.index_version(&path)?;
        Ok(path)
    }

    pub fn recover_versions(&self) -> Result<()> {
        let db = self.reader()?;
        let mut statement = db.prepare(
            "SELECT id,path,state,json_extract(details,'$.sha256') FROM versions
             WHERE asset_id IS NULL AND json_type(details,'$.sha256')='text' AND state IN ('pending','ready')"
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        drop(db);
        for (id, bytes, state, expected) in rows {
            let path = paths::decode(&bytes);
            if state == "pending" {
                let mut writer = self.writer()?;
                let valid = path.is_file() && digest(&path)? == expected;
                let tx = writer.db.transaction()?;
                tx.execute(
                    "UPDATE versions SET state=?2 WHERE id=?1 AND state='pending'",
                    params![id, if valid { "ready" } else { "abandoned" }],
                )?;
                bump(&tx, "versions")?;
                tx.commit()?;
                if !valid {
                    continue;
                }
            }
            if path.is_file() && digest(&path)? == expected {
                self.index_version(&path)?;
            }
        }
        Ok(())
    }

    fn index_version(&self, path: &Path) -> Result<()> {
        let report = self.index_file(path, IndexOptions::default())?;
        if report.failed > 0 {
            return Err(invalid(format!(
                "Version saved at {}. Indexing failed: {}",
                path.display(),
                report.errors.join("; ")
            )));
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let (version, parent, asset, recipe): (i64,Option<i64>,i64,String) = tx.query_row(
            "SELECT v.id,v.parent_asset_id,a.id,v.recipe FROM versions v JOIN assets a ON a.path_key=v.path_key WHERE v.path_key=?1",
            [paths::key(path)], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
        )?;
        if let Some(parent) = parent {
            tx.execute(
                "INSERT OR IGNORE INTO asset_user(asset_id,favorite,favorite_added,sample_class,bpm,midi,overrides)
                 SELECT ?1,favorite,favorite_added,sample_class,bpm,midi,overrides FROM asset_user WHERE asset_id=?2",
                params![asset,parent],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO asset_tags(asset_id,tag_id,provenance,score,state)
                 SELECT ?1,tag_id,provenance,score,state FROM asset_tags WHERE asset_id=?2 AND state IN ('add','reject')",
                params![asset,parent],
            )?;
        }
        let recipe: Value = serde_json::from_str(&recipe)?;
        tx.execute(
            "INSERT OR IGNORE INTO asset_user(asset_id) VALUES (?1)",
            [asset],
        )?;
        tx.execute(
            "UPDATE asset_user SET bpm=coalesce(?2,bpm),midi=coalesce(?3,midi),
             sample_class=CASE WHEN ?4 THEN 'loop' ELSE sample_class END WHERE asset_id=?1",
            params![
                asset,
                recipe["bpm"].as_f64(),
                recipe["midi"].as_f64(),
                recipe["loop"].is_array()
            ],
        )?;
        tx.execute(
            "UPDATE versions SET asset_id=?2 WHERE id=?1",
            params![version, asset],
        )?;
        tags::project_search(&tx, asset)?;
        bump(&tx, "browse")?;
        bump(&tx, "versions")?;
        tx.commit()?;
        Ok(())
    }
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vasilka_media::WaveMarkers;

    #[test]
    fn recovery_indexes_only_the_exact_bytes_reserved_by_a_pending_version() {
        let root = tempfile::tempdir().unwrap();
        let db = Catalog::new(root.path().join("catalog.sqlite"));
        db.initialize().unwrap();
        let clip = Clip {
            data: vec![0.0, 0.2, 0.1, 0.0],
            rate: 48000,
            channels: 1,
            markers: WaveMarkers::default(),
        };
        let original = root.path().join("source.wav");
        save_wav(&original, &clip, Encoding::Pcm24).unwrap();
        let original = original.canonicalize().unwrap();
        let folder = root.path().join("versions");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("source_v001.wav");
        let other = folder.join("source_v002.wav");
        save_wav(&path, &clip, Encoding::Pcm16).unwrap();
        fs::write(&other, b"unrelated user file").unwrap();
        let path = path.canonicalize().unwrap();
        let other = other.canonicalize().unwrap();
        let writer = db.writer().unwrap();
        for (number, file) in [(1, &path), (2, &other)] {
            writer.db.execute(
                "INSERT INTO versions(path,path_key,root_path,root_key,parent_path,version,recipe_version,recipe,created,state,details)
                 VALUES (?1,?2,?3,?4,?3,?5,1,'{}',?6,'pending',?7)",
                params![paths::encode(file),paths::key(file),paths::encode(&original),paths::key(&original),
                        number,now(),json!({"sha256":digest(&path).unwrap()}).to_string()],
            ).unwrap();
        }
        drop(writer);
        db.recover_versions().unwrap();
        db.recover_versions().unwrap();
        let versions = db.versions(&original).unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].path, path);
        assert_eq!(fs::read(&other).unwrap(), b"unrelated user file");
        let next = db
            .save_version(&original, &folder, &clip, Encoding::Pcm24, &json!({}))
            .unwrap();
        assert!(next.ends_with("source_v003.wav"));
    }
}
