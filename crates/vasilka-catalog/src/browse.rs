use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::{Catalog, Result, bump, invalid, paths};

#[derive(Debug, Serialize)]
pub struct LibraryRow {
    pub id: i64,
    #[serde(skip)]
    pub root: PathBuf,
    pub display_path: String,
    pub name: String,
    pub enabled: bool,
    pub online: Option<bool>,
    pub position: i64,
}

#[derive(Debug, Serialize)]
pub struct FolderRow {
    pub id: i64,
    pub parent_id: Option<i64>,
    #[serde(skip)]
    pub relative_path: PathBuf,
    pub display_path: String,
    pub depth: i64,
    pub asset_count: i64,
    pub has_children: bool,
}

#[derive(Debug, Serialize)]
pub struct MediaRow {
    pub generation: i64,
    pub current: bool,
    pub frames: Option<u64>,
    pub duration_source: String,
    pub rate: u32,
    pub channels: u32,
    pub layout: Option<String>,
    pub bits: Option<u32>,
    pub codec: String,
    pub decoder: String,
    pub delay: Option<u32>,
    pub padding: Option<u32>,
    pub forward_loop: Option<(u64, u64)>,
    pub unity_midi: Option<u32>,
    pub cues: serde_json::Value,
}

impl Catalog {
    pub fn similarity_revisions(&self) -> Result<(i64, i64)> {
        let db = self.reader()?;
        Ok(db.query_row(
            "SELECT (SELECT revision FROM revisions WHERE domain='features'),
                    (SELECT revision FROM revisions WHERE domain='browse')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    pub fn setting(&self, key: &str) -> Result<Option<(i64, serde_json::Value)>> {
        let db = self.reader()?;
        let row: Option<(i64, String)> = db
            .query_row(
                "SELECT version,value FROM settings WHERE key=?1",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(version, value)| Ok((version, serde_json::from_str(&value)?)))
            .transpose()
    }

    pub fn set_setting(&self, key: &str, version: i64, value: &serde_json::Value) -> Result<()> {
        if key.is_empty() || version < 1 {
            return Err(invalid("invalid setting key or version"));
        }
        // The waveform worker may be repairing a missing peak cache while
        // the desktop saves its state. Keep the wait below the shutdown budget.
        let mut writer = self.writer_with_timeout(std::time::Duration::from_millis(1500))?;
        let tx = writer.db.transaction()?;
        tx.execute(
            "INSERT INTO settings VALUES(?1,?2,?3)
            ON CONFLICT(key) DO UPDATE SET version=excluded.version,value=excluded.value",
            params![key, version, serde_json::to_string(value)?],
        )?;
        bump(&tx, "settings")?;
        tx.commit()?;
        Ok(())
    }

    pub fn libraries(&self) -> Result<Vec<LibraryRow>> {
        let db = self.reader()?;
        let mut stmt=db.prepare("SELECT id,root,display_path,name,enabled,online,position FROM libraries ORDER BY position,id")?;
        Ok(stmt
            .query_map([], |r| {
                Ok(LibraryRow {
                    id: r.get(0)?,
                    root: paths::decode(&r.get::<_, Vec<u8>>(1)?),
                    display_path: r.get(2)?,
                    name: r.get(3)?,
                    enabled: r.get(4)?,
                    online: r.get(5)?,
                    position: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn folders(&self, library: i64, parent: Option<i64>) -> Result<Vec<FolderRow>> {
        let db = self.reader()?;
        let mut stmt = db.prepare(
            "SELECT f.id,f.parent_id,f.relative_path,f.display_path,f.depth,f.asset_count,
                EXISTS(SELECT 1 FROM folders child WHERE child.library_id=f.library_id
                    AND child.parent_id=f.id AND child.asset_count>0)
             FROM folders f WHERE f.library_id=?1 AND f.parent_id IS ?2 AND f.asset_count>0
             ORDER BY f.position,f.display_path,f.id",
        )?;
        Ok(stmt
            .query_map(params![library, parent], |r| {
                Ok(FolderRow {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    relative_path: paths::decode(&r.get::<_, Vec<u8>>(2)?),
                    display_path: r.get(3)?,
                    depth: r.get(4)?,
                    asset_count: r.get(5)?,
                    has_children: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_library(&self, id: i64, enabled: Option<bool>, position: Option<i64>) -> Result<()> {
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        if tx.execute("UPDATE libraries SET enabled=coalesce(?2,enabled),position=coalesce(?3,position) WHERE id=?1",
            params![id,enabled,position])?==0 {
            return Err(invalid("unknown library"));
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn media(&self, id: i64) -> Result<Option<MediaRow>> {
        let db = self.reader()?;
        let value=db.query_row("SELECT m.generation,m.generation=a.generation,m.frames,m.duration_source,m.rate,m.channels,
            m.channel_layout,m.bits,m.codec,m.decoder,m.delay,m.padding,m.loop_start,m.loop_end,m.unity_midi,m.cues
            FROM media m JOIN assets a ON a.id=m.asset_id WHERE m.asset_id=?1",[id],|r|{
            let start:Option<u64>=r.get(12)?;
            let end:Option<u64>=r.get(13)?;
            let cues=r.get::<_,String>(15)?;
            Ok((MediaRow {
                generation:r.get(0)?,current:r.get(1)?,frames:r.get(2)?,duration_source:r.get(3)?,rate:r.get(4)?,channels:r.get(5)?,
                layout:r.get(6)?,bits:r.get(7)?,codec:r.get(8)?,decoder:r.get(9)?,delay:r.get(10)?,padding:r.get(11)?,
                forward_loop:start.zip(end),unity_midi:r.get(14)?,cues:serde_json::Value::Null,
            },cues))
        }).optional()?;
        value
            .map(|(mut media, cues)| {
                media.cues = serde_json::from_str(&cues)?;
                Ok(media)
            })
            .transpose()
    }
}
