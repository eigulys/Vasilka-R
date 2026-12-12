use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use rusqlite::{OptionalExtension, params};

use crate::{Catalog, Result, bump, invalid, now, paths, tags};

#[derive(Clone, Debug)]
pub struct FolderPreference {
    pub path: PathBuf,
    pub color: Option<String>,
    pub main: bool,
    pub favorite: bool,
}

impl Catalog {
    pub fn folder_preferences(&self) -> Result<Vec<FolderPreference>> {
        let db = self.reader()?;
        let mut query = db.prepare(
            "WITH options AS (
                SELECT coalesce((SELECT value='true' FROM settings WHERE key='library_inherit_older_colors'),0) AS inherit_old
            )
             SELECT f.path, coalesce(
                     CASE WHEN coalesce(f.main,0) OR l.id IS NOT NULL THEN f.random_color END,
                     f.color,
                     CASE WHEN NOT options.inherit_old OR coalesce(f.main,0) OR l.id IS NOT NULL THEN f.legacy_color END
                 ), coalesce(f.main,0), f.favorite_added IS NOT NULL
             FROM folder_preferences f CROSS JOIN options
             LEFT JOIN libraries l ON l.root_key=f.path_key AND l.enabled=1",
        )?;
        let rows = query
            .query_map([], |row| {
                Ok(FolderPreference {
                    path: paths::decode(&row.get::<_, Vec<u8>>(0)?),
                    color: row.get(1)?,
                    main: row.get(2)?,
                    favorite: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn inherits_legacy_folder_colors(&self) -> Result<bool> {
        Ok(self
            .setting("library_inherit_older_colors")?
            .and_then(|(_, data)| data.as_bool())
            .unwrap_or_default())
    }

    pub fn set_inherit_legacy_folder_colors(&self, value: bool) -> Result<()> {
        self.set_setting(
            "library_inherit_older_colors",
            1,
            &serde_json::Value::Bool(value),
        )
    }

    pub fn folder_preference(
        &self,
        path: &Path,
        color: Option<Option<&str>>,
        main: Option<bool>,
        favorite: Option<bool>,
    ) -> Result<()> {
        let path = std::path::absolute(path)?;
        let key = paths::key(&path);
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO folder_preferences(path_key,path) VALUES (?1,?2)",
            params![key, paths::encode(&path)],
        )?;
        if let Some(color) = color {
            tx.execute(
                "UPDATE folder_preferences SET color=?2,random_color=NULL,
                 legacy_color=CASE WHEN ?2 IS NULL THEN NULL ELSE legacy_color END
                 WHERE path_key=?1",
                params![key, color],
            )?;
        }
        if let Some(main) = main {
            tx.execute(
                "UPDATE folder_preferences SET main=?2 WHERE path_key=?1",
                params![key, main],
            )?;
        }
        if let Some(star) = favorite {
            tx.execute("UPDATE folder_preferences SET favorite_added=CASE WHEN ?2 THEN coalesce(favorite_added,?3) END WHERE path_key=?1",params![key,star,now()])?;
        }
        bump(&tx, "settings")?;
        tx.commit()?;
        Ok(())
    }

    pub fn color_main_folders(&self) -> Result<()> {
        let paths = self
            .libraries()?
            .into_iter()
            .filter(|row| row.enabled)
            .map(|row| row.root)
            .chain(
                self.folder_preferences()?
                    .into_iter()
                    .filter(|row| row.main)
                    .map(|row| row.path),
            );
        let paths: BTreeMap<_, _> = paths.map(|path| (paths::key(&path), path)).collect();
        let phase = now().fract() * 6.0;
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        for (index, (key, path)) in paths.into_iter().enumerate() {
            let hue = (phase + index as f64 * 2.2917960675).rem_euclid(6.0);
            let hue_value = 0.4 * (1.0 - (hue.rem_euclid(2.0) - 1.0).abs());
            let (r, g, b) = match hue as u8 {
                0 => (0.4, hue_value, 0.0),
                1 => (hue_value, 0.4, 0.0),
                2 => (0.0, 0.4, hue_value),
                3 => (0.0, hue_value, 0.4),
                4 => (hue_value, 0.0, 0.4),
                _ => (0.4, 0.0, hue_value),
            };
            let component = |value: f64| ((value + 0.52) * 255.0).round() as u8;
            let color = format!(
                "#{:02x}{:02x}{:02x}",
                component(r),
                component(g),
                component(b)
            );
            tx.execute(
                "INSERT INTO folder_preferences(path_key,path,random_color) VALUES (?1,?2,?3)
                       ON CONFLICT(path_key) DO UPDATE SET random_color=excluded.random_color",
                params![key, paths::encode(&path), color],
            )?;
        }
        bump(&tx, "settings")?;
        tx.commit()?;
        Ok(())
    }

    pub fn vocabulary(&self) -> Result<Vec<(String, String, String)>> {
        let db = self.reader()?;
        let mut query =
            db.prepare("SELECT id,label,tag_group FROM tags ORDER BY label COLLATE NOCASE,id")?;
        Ok(query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn define_tag(&self, label: &str, instrument: bool) -> Result<()> {
        let label = label.trim();
        let id = tags::canonical_id(label);
        if id.is_empty() || id.contains([',', ';', '\0']) {
            return Err(invalid("Enter one tag without commas or semicolons"));
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        tags::seed(&tx)?;
        let group = if instrument {
            "instrument"
        } else {
            "character"
        };
        let changed = tx.execute(
            "INSERT INTO tags VALUES (?1,?2,?3,'manual-v1')
             ON CONFLICT(id) DO UPDATE SET label=excluded.label,tag_group=excluded.tag_group
             WHERE tags.vocabulary='manual-v1' AND tags.id<>'fls'",
            params![id, label, group],
        )?;
        if changed == 0 {
            return Err(invalid("That tag is built into the vocabulary"));
        }
        tags::add_default_alias(&tx, &id, label)?;
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn exclusions(&self, library: i64) -> Result<Vec<PathBuf>> {
        let db = self.reader()?;
        let mut query =
            db.prepare("SELECT path FROM exclusions WHERE library_id=?1 ORDER BY path_key")?;
        Ok(query
            .query_map([library], |row| {
                Ok(paths::decode(&row.get::<_, Vec<u8>>(0)?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn tag_folder(&self, library: i64, folder: &Path, input: &str) -> Result<()> {
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let root = tx.query_row("SELECT root FROM libraries WHERE id=?1", [library], |row| {
            Ok(paths::decode(&row.get::<_, Vec<u8>>(0)?))
        })?;
        let relative = crate::scan::contained_relative(&root, folder)
            .ok_or_else(|| invalid("Folder is outside its library"))?;
        let folder_id = tx
            .query_row(
                "SELECT id FROM folders WHERE library_id=?1 AND path_key=?2",
                params![library, paths::key(&relative)],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .ok_or_else(|| invalid("Folder is no longer indexed"))?;
        let mut statement=tx.prepare(
            "WITH RECURSIVE tree(id) AS (SELECT ?2 UNION ALL SELECT f.id FROM folders f JOIN tree t ON f.parent_id=t.id WHERE f.library_id=?1)
             SELECT a.asset_id FROM library_assets a JOIN tree ON a.folder_id=tree.id
             WHERE a.library_id=?1 AND a.missing=0 AND a.excluded=0
               AND NOT EXISTS(SELECT 1 FROM empty_wave_assets e WHERE e.asset_id=a.asset_id)"
        )?;
        let assets = statement
            .query_map(params![library, folder_id], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        let tag_ids = tags::manual_ids(input);
        if tag_ids.is_empty() {
            return Err(invalid("Enter at least one tag"));
        }
        for tag in &tag_ids {
            tags::ensure_label(&tx, tag)?;
        }
        for id in assets {
            for tag in &tag_ids {
                tx.execute("DELETE FROM asset_tags WHERE asset_id=?1 AND tag_id=?2 AND provenance='manual' AND state='reject'",params![id,tag])?;
                tx.execute("INSERT OR IGNORE INTO asset_tags(asset_id,tag_id,provenance,state) VALUES (?1,?2,'manual','add')",params![id,tag])?;
            }
            tags::project_search(&tx, id)?;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }
}
