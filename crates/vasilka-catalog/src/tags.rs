use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::OnceLock,
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{Catalog, Result, analysis::Analysis, bump, invalid, paths, search::fold};

const VOCABULARY: &str = "vasilka-tags-v1";
const SILENT_RMS: f64 = -100.0;

#[derive(Clone, Debug, Serialize)]
pub struct Tag {
    pub id: String,
    pub label: String,
    pub group: String,
    pub provenance: String,
    pub score: Option<f64>,
    pub state: String,
}

#[derive(Deserialize)]
struct Label {
    id: String,
    label: String,
    group: String,
    prompts: Vec<String>,
}

#[derive(Deserialize)]
struct Vocabulary {
    tags: Vec<Label>,
    patterns: Vec<(String, String)>,
    families: BTreeMap<String, Vec<String>>,
    opposites: BTreeMap<String, String>,
}

fn vocabulary() -> &'static Vocabulary {
    static DATA: OnceLock<Vocabulary> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("taxonomy.json")).expect("built-in taxonomy")
    })
}

pub fn prompts() -> impl Iterator<Item = (&'static str, &'static [String])> {
    vocabulary()
        .tags
        .iter()
        .filter(|tag| !tag.prompts.is_empty())
        .map(|tag| (tag.id.as_str(), tag.prompts.as_slice()))
}

pub fn seed(db: &Connection) -> Result<()> {
    let mut statement = db.prepare_cached(
        "INSERT OR IGNORE INTO tags(id,label,tag_group,vocabulary) VALUES (?1,?2,?3,?4)",
    )?;
    for label in &vocabulary().tags {
        statement.execute(params![label.id, label.label, label.group, VOCABULARY])?;
    }
    Ok(())
}

pub fn manual_ids(text: &str) -> BTreeSet<String> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(fold)
        .collect()
}

pub fn canonical_id(text: &str) -> String {
    let normalized = fold(text.trim());
    vocabulary()
        .tags
        .iter()
        .find(|tag| fold(&tag.label) == normalized)
        .map_or(normalized, |tag| tag.id.clone())
}

pub fn ensure_label(db: &Connection, id: &str) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO tags VALUES (?1,?1,'custom','manual-v1')",
        [id],
    )?;
    Ok(())
}

pub(crate) fn name_words(text: &str) -> String {
    let mut result = String::new();
    let chars: Vec<_> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !result.ends_with(' ') {
                result.push(' ');
            }
            continue;
        }
        if i > 0 && c.is_uppercase() {
            let prev = chars[i - 1];
            if prev.is_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_uppercase() && chars.get(i + 1).is_some_and(|c| c.is_lowercase()))
            {
                result.push(' ');
            }
        }
        result.extend(c.to_lowercase());
    }
    result
}

fn name_ids(words: &str, root: bool) -> Vec<&'static str> {
    static PATTERNS: OnceLock<Vec<(&str, regex::Regex)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vocabulary()
            .patterns
            .iter()
            .map(|(id, pattern)| {
                // Rust regex has no lookaround. Keep the digit-aware boundaries in code.
                let pattern = pattern
                    .replace("(?=\\d)", r"\d")
                    .replace(r"(?! ?drums?(?![^\W\d_]))", "");
                (
                    id.as_str(),
                    regex::Regex::new(&format!("(?:{pattern})s?")).expect("taxonomy regex"),
                )
            })
            .collect()
    });
    if matches!(
        words.trim(),
        "coleco talking teacher"
            | "touch n tell"
            | "touch ntell"
            | "texas instruments touch n tell"
    ) {
        return vec!["voice"];
    }
    let mut consumed = vec![false; words.len()];
    let mut result = Vec::new();
    for (id, pattern) in patterns {
        let mut start = 0;
        while let Some(hit) = pattern.find_at(words, start) {
            let before = words[..hit.start()].chars().next_back();
            let after = words[hit.end()..].chars().next();
            if !before.is_some_and(char::is_alphabetic)
                && !after.is_some_and(char::is_alphabetic)
                && !(*id == "bass" && words[hit.end()..].trim_start().starts_with("drum"))
            {
                if !result.contains(id) {
                    result.push(*id);
                }
                consumed[hit.start()..hit.end()].fill(true);
                start = hit.end();
            } else {
                start = hit.start()
                    + words[hit.start()..]
                        .chars()
                        .next()
                        .expect("nonempty match")
                        .len_utf8();
            }
        }
    }
    if root {
        let remaining: Vec<u8> = words
            .bytes()
            .zip(consumed)
            .map(|(b, used)| if used { b' ' } else { b })
            .collect();
        let recognized = String::from_utf8_lossy(&remaining)
            .split_whitespace()
            .all(|word| {
                matches!(
                    word,
                    "sample"
                        | "samples"
                        | "pack"
                        | "packs"
                        | "kit"
                        | "kits"
                        | "collection"
                        | "library"
                        | "loops"
                        | "loop"
                        | "hits"
                        | "one"
                        | "shots"
                        | "oneshots"
                )
            });
        if !recognized {
            return Vec::new();
        }
    }
    result
}

fn specific(id: &str) -> bool {
    vocabulary()
        .tags
        .iter()
        .any(|tag| tag.id == id && tag.group == "instrument")
        && !vocabulary().families.contains_key(id)
}

pub fn automatic(path: &Path, analysis: &Analysis) -> BTreeMap<&'static str, &'static str> {
    let mut result = BTreeMap::new();
    let d = &analysis.dsp;
    if d.rms < SILENT_RMS {
        return BTreeMap::from([("silent", "dsp")]);
    }
    let seconds = analysis.media.frames as f64 / f64::from(analysis.media.rate);
    for (id, measured) in [
        ("bright", d.brightness >= 35.0),
        ("dark", d.brightness <= 15.0),
        ("tonal", d.harmonicity.is_some_and(|v| v >= 55.0)),
        ("noisy", d.noisiness >= 20.0),
        ("short", seconds <= 0.5),
        ("sustained", seconds >= 3.0),
        ("quiet", d.rms <= -34.0 && d.peak <= -18.0),
        ("high-crest", d.crest >= 24.0 && d.peak >= -12.0),
    ] {
        if measured {
            result.insert(id, "dsp");
        }
    }
    name_hints(path, None, &mut result);
    if result.is_empty() {
        result.insert("medium-length", "dsp");
    }
    result
}

pub(crate) fn backfill_untagged(db: &Connection) -> Result<()> {
    seed(db)?;
    let mut candidates = db.prepare(
        "SELECT a.id,a.generation,d.rms,1.0*m.frames/m.rate
         FROM assets a
         JOIN descriptors d ON d.asset_id=a.id AND d.generation=a.generation
         JOIN media m ON m.asset_id=a.id AND m.generation=a.generation
         WHERE d.rms IS NOT NULL AND m.frames>0 AND m.rate>0
           AND NOT EXISTS(SELECT 1 FROM asset_tags t WHERE t.asset_id=a.id)
           AND NOT EXISTS(SELECT 1 FROM membership_tags t WHERE t.asset_id=a.id)
           AND NOT EXISTS(
               SELECT 1 FROM library_assets l WHERE l.asset_id=a.id AND (
                   trim(coalesce(l.legacy_user->>'$.tags',''))<>''
                   OR json_array_length(l.legacy_user,'$.overrides.manual_tags')>0
                   OR json_array_length(l.legacy_user,'$.overrides.rejected_tags')>0
               )
           )",
    )?;
    let rows = candidates
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, f64>(2)?,
                row.get::<_, f64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut insert = db.prepare_cached(
        "INSERT INTO asset_tags(asset_id,tag_id,provenance,state,generation)
         VALUES (?1,?2,'dsp','automatic',?3)",
    )?;
    for (id, generation, rms, seconds) in rows {
        let tag = if rms < SILENT_RMS {
            "silent"
        } else if seconds <= 0.5 {
            "short"
        } else if seconds >= 3.0 {
            "sustained"
        } else {
            "medium-length"
        };
        insert.execute(params![id, tag, generation])?;
        project_search(db, id)?;
    }
    Ok(())
}

pub(crate) fn add_filename_hints(
    db: &Connection,
    id: i64,
    path: &Path,
    generation: i64,
) -> Result<bool> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut statement = db.prepare_cached(
        "INSERT INTO asset_tags(asset_id,tag_id,provenance,state,generation)
         SELECT ?1,?2,'filename','automatic',?3
         WHERE NOT EXISTS(
             SELECT 1 FROM asset_tags WHERE asset_id=?1 AND state='automatic' AND tag_id IN (?2,?4)
         )",
    )?;
    let mut changed = false;
    for tag in name_ids(&name_words(&stem), false) {
        let opposite = vocabulary().opposites.get(tag);
        changed |= statement.execute(params![id, tag, generation, opposite])? != 0;
    }
    Ok(changed)
}

fn name_hints(path: &Path, root: Option<&Path>, result: &mut BTreeMap<&'static str, &'static str>) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let folders = root.into_iter().flat_map(|root| {
        path.parent()
            .into_iter()
            .flat_map(Path::ancestors)
            .take_while(move |dir| dir.starts_with(root))
            .filter_map(move |dir| {
                dir.file_name().map(|name| {
                    (
                        name_ids(&name_words(&name.to_string_lossy()), dir == root),
                        "folder",
                    )
                })
            })
    });
    let mut known = Vec::new();
    for (mut candidates, source) in
        std::iter::once((name_ids(&name_words(&stem), false), "filename")).chain(folders)
    {
        if source == "folder" && candidates.iter().filter(|&&id| specific(id)).count() > 1 {
            candidates.retain(|id| !specific(id));
        }
        for &id in &candidates {
            if vocabulary()
                .opposites
                .get(id)
                .is_some_and(|other| result.contains_key(other.as_str()))
            {
                continue;
            }
            if !known.is_empty()
                && !known.contains(&id)
                && (specific(id) || vocabulary().families.contains_key(id))
                && !vocabulary()
                    .families
                    .get(id)
                    .is_some_and(|family| family.iter().any(|item| known.contains(&item.as_str())))
            {
                continue;
            }
            result.entry(id).or_insert(source);
        }
        if known.is_empty() {
            known.extend(candidates.into_iter().filter(|id| specific(id)));
        }
    }
}

pub(crate) fn sync_fl_membership(
    db: &Connection,
    id: i64,
    library: i64,
    metadata: Option<&str>,
) -> Result<()> {
    let mut changed = db
        .prepare_cached("DELETE FROM asset_tags WHERE asset_id=?1 AND provenance='fl-studio'")?
        .execute([id])?;
    if let Some(json) = metadata {
        let info: crate::FlMetadata = serde_json::from_str(json)?;
        let mut insert = db.prepare_cached(
            "INSERT OR IGNORE INTO asset_tags(asset_id,tag_id,provenance,state,generation)
            SELECT id,?2,'fl-studio','automatic',generation FROM assets WHERE id=?1",
        )?;
        let mut aliases = db.prepare_cached(
            "SELECT tag_id,term,0 FROM filename_aliases UNION ALL
             SELECT id,label,1 FROM tags WHERE vocabulary='manual-v1' AND id<>'fls'",
        )?;
        for project in info.projects {
            for name in project.tracks.iter().chain([&project.name]) {
                let words = name_words(name);
                for tag in name_ids(&words, false) {
                    changed += insert.execute(params![id, tag])?;
                }
                let words = alias_term(name);
                let mut rules = aliases.query([])?;
                while let Some(rule) = rules.next()? {
                    let term = rule.get_ref(1)?.as_str()?;
                    let normalized;
                    let term = if rule.get::<_, bool>(2)? {
                        normalized = alias_term(term);
                        normalized.as_str()
                    } else {
                        term
                    };
                    if !term.is_empty() && matches_alias(&words, term) {
                        changed += insert.execute(params![id, rule.get_ref(0)?.as_str()?])?;
                    }
                }
            }
        }
    }
    changed += if metadata.is_some() {
        db.prepare_cached(
            "INSERT OR IGNORE INTO membership_tags
             SELECT ?1, id, 'fls', generation FROM assets WHERE id=?2",
        )?
        .execute(params![library, id])?
    } else {
        db.prepare_cached(
            "DELETE FROM membership_tags WHERE library_id=?1 AND asset_id=?2 AND tag_id='fls'",
        )?
        .execute(params![library, id])?
    };
    if changed != 0 {
        project_search(db, id)?;
    }
    Ok(())
}

pub fn membership(
    db: &Connection,
    id: i64,
    library: i64,
    path: &Path,
    root: &Path,
    generation: i64,
    rms: Option<f64>,
) -> Result<()> {
    db.prepare_cached(
        "DELETE FROM membership_tags WHERE asset_id=?1 AND library_id=?2 AND tag_id<>'fls'",
    )?
    .execute(params![id, library])?;
    if rms.is_some_and(|v| v >= SILENT_RMS) {
        let mut measured = BTreeMap::new();
        let mut stmt = db.prepare_cached(
            "SELECT tag_id FROM asset_tags WHERE asset_id=?1 AND provenance='dsp'",
        )?;
        for key in stmt.query_map([id], |r| r.get::<_, String>(0))? {
            let key = key?;
            if let Some(tag) = vocabulary().tags.iter().find(|tag| tag.id == key) {
                measured.insert(tag.id.as_str(), "dsp");
            }
        }
        name_hints(path, Some(root), &mut measured);
        let mut insert = db.prepare_cached("INSERT INTO membership_tags VALUES(?1,?2,?3,?4)")?;
        for (tag, source) in measured {
            if source == "folder" {
                insert.execute(params![library, id, tag, generation])?;
            }
        }
    }
    db.prepare_cached(
        "UPDATE library_assets SET context_generation=?3 WHERE library_id=?1 AND asset_id=?2",
    )?
    .execute(params![library, id, generation])?;
    Ok(())
}

pub fn effective(
    db: &Connection,
    id: i64,
    library: i64,
    legacy: Option<&str>,
    include_rejected: bool,
) -> Result<Vec<Tag>> {
    let mut stmt = db.prepare_cached(
        "SELECT t.id,t.label,t.tag_group,x.provenance,x.score,x.state
         FROM asset_tags x JOIN tags t ON t.id=x.tag_id WHERE x.asset_id=?1
         UNION ALL SELECT t.id,t.label,t.tag_group,'folder',NULL,'automatic'
         FROM membership_tags m JOIN tags t ON t.id=m.tag_id WHERE m.asset_id=?1 AND m.library_id=?2
         ORDER BY 1,4",
    )?;
    let mut tags = stmt
        .query_map(params![id, library], |r| {
            Ok(Tag {
                id: r.get(0)?,
                label: r.get(1)?,
                group: r.get(2)?,
                provenance: r.get(3)?,
                score: r.get(4)?,
                state: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut rejected = tags
        .iter()
        .filter(|t| t.state == "reject")
        .map(|t| t.id.clone())
        .collect::<BTreeSet<_>>();
    if let Some(legacy) = legacy {
        let value: serde_json::Value = serde_json::from_str(legacy)?;
        if let Some(items) = value
            .pointer("/overrides/rejected_tags")
            .and_then(|v| v.as_array())
        {
            for name in items.iter().filter_map(|v| v.as_str()) {
                let key = canonical_id(name);
                if !tags.iter().any(|t| t.id == key && t.state == "add") {
                    rejected.insert(key.clone());
                    tags.push(legacy_tag(key, "reject"));
                }
            }
        }
        let mut added = manual_ids(
            value
                .get("tags")
                .and_then(|v| v.as_str())
                .unwrap_or_default(),
        );
        if let Some(items) = value
            .pointer("/overrides/manual_tags")
            .and_then(|v| v.as_array())
        {
            added.extend(items.iter().filter_map(|v| v.as_str()).map(canonical_id));
        }
        for key in added {
            if !tags.iter().any(|t| {
                t.id == key
                    && matches!(t.state.as_str(), "add" | "reject")
                    && t.provenance == "manual"
            }) {
                tags.push(legacy_tag(key, "add"));
            }
        }
    }
    tags.retain(|tag| match tag.state.as_str() {
        "reject" => include_rejected,
        "automatic" => include_rejected || !rejected.contains(&tag.id),
        _ => true,
    });
    Ok(tags)
}

fn legacy_tag(id: String, state: &str) -> Tag {
    let spec = vocabulary().tags.iter().find(|tag| tag.id == id);
    Tag {
        label: spec.map_or_else(|| id.clone(), |tag| tag.label.clone()),
        group: spec.map_or_else(|| "custom".into(), |tag| tag.group.clone()),
        id,
        provenance: "legacy-manual".into(),
        score: None,
        state: state.into(),
    }
}

fn alias_term(text: &str) -> String {
    name_words(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn matches_alias(words: &str, term: &str) -> bool {
    let starts_with_digit = term.starts_with(|c: char| c.is_ascii_digit());
    let ends_with_digit = term.ends_with(|c: char| c.is_ascii_digit());
    words.match_indices(term).any(|(start, hit)| {
        let before = words[..start].chars().next_back();
        let after = words[start + hit.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphabetic() || starts_with_digit && c.is_ascii_digit())
            && !after.is_some_and(|c| c.is_alphabetic() || ends_with_digit && c.is_ascii_digit())
    })
}

fn filename_words(filename: &str) -> String {
    alias_term(
        &Path::new(filename)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy(),
    )
}

pub(crate) fn backfill_filename_tags(db: &Connection) -> Result<()> {
    seed(db)?;
    let mut query = db.prepare(
        "SELECT id,label FROM tags WHERE vocabulary='manual-v1' AND tag_group IN ('instrument','character')",
    )?;
    for row in query.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (tag, label) = row?;
        add_default_alias(db, &tag, &label)?;
    }
    let mut query = db.prepare(
        "SELECT id,path,generation FROM assets WHERE NOT EXISTS(
            SELECT 1 FROM asset_tags t WHERE t.asset_id=assets.id AND t.tag_id='silent' AND t.provenance='dsp'
         )",
    )?;
    for row in query.query_map([], |row| {
        Ok((row.get(0)?, row.get::<_, Vec<u8>>(1)?, row.get(2)?))
    })? {
        let (id, path, generation) = row?;
        if add_filename_hints(db, id, &paths::decode(&path), generation)? {
            project_search(db, id)?;
        }
    }
    Ok(())
}

pub(crate) fn add_default_alias(db: &Connection, tag: &str, label: &str) -> Result<()> {
    let term = alias_term(label);
    if !term.is_empty()
        && db.execute(
            "INSERT OR IGNORE INTO filename_aliases VALUES (?1,?2)",
            params![tag, term],
        )? != 0
    {
        update_alias_matches(db, tag)?;
    }
    Ok(())
}

fn update_alias_matches(db: &Connection, tag: &str) -> Result<usize> {
    let mut query = db.prepare("SELECT term FROM filename_aliases WHERE tag_id=?1")?;
    let terms = query
        .query_map([tag], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut query = db.prepare(
        "SELECT id,filename,generation,EXISTS(SELECT 1 FROM asset_tags t
         WHERE t.asset_id=a.id AND t.tag_id=?1 AND t.provenance='filename-rule') FROM assets a",
    )?;
    let rows = query.query_map([tag], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, bool>(3)?,
        ))
    })?;
    let mut found = 0;
    for row in rows {
        let (id, filename, generation, previous) = row?;
        let matched = if terms.is_empty() {
            false
        } else {
            let words = filename_words(&filename);
            terms.iter().any(|term| matches_alias(&words, term))
        };
        found += usize::from(matched);
        if previous != matched {
            if matched {
                db.prepare_cached(
                    "INSERT INTO asset_tags(asset_id,tag_id,provenance,state,generation)
                    VALUES (?1,?2,'filename-rule','automatic',?3)",
                )?
                .execute(params![id, tag, generation])?;
            } else {
                db.prepare_cached("DELETE FROM asset_tags WHERE asset_id=?1 AND tag_id=?2 AND provenance='filename-rule'")?
                    .execute(params![id, tag])?;
            }
            project_text(db, id, &filename)?;
        }
    }
    Ok(found)
}

pub(crate) fn refresh_filename_aliases(db: &Connection, id: i64, path: &Path) -> Result<()> {
    let mut rules =
        db.prepare_cached("SELECT tag_id,term FROM filename_aliases ORDER BY tag_id")?;
    let mut rows = rules.query([])?;
    let Some(mut rule) = rows.next()? else {
        return Ok(());
    };
    let words = filename_words(&paths::filename(path));
    let mut matched = BTreeSet::new();
    loop {
        if matches_alias(&words, rule.get_ref(1)?.as_str()?) {
            matched.insert(rule.get::<_, String>(0)?);
        }
        let Some(next) = rows.next()? else { break };
        rule = next;
    }
    db.prepare_cached("DELETE FROM asset_tags WHERE asset_id=?1 AND provenance='filename-rule'")?
        .execute([id])?;
    let mut insert = db.prepare_cached(
        "INSERT INTO asset_tags(asset_id,tag_id,provenance,state,generation)
         SELECT id,?2,'filename-rule','automatic',generation FROM assets WHERE id=?1",
    )?;
    for tag in matched {
        insert.execute(params![id, tag])?;
    }
    Ok(())
}

pub fn project_search(db: &Connection, id: i64) -> Result<()> {
    let filename: String = db
        .prepare_cached("SELECT filename FROM assets WHERE id=?1")?
        .query_row([id], |r| r.get(0))?;
    project_text(db, id, &filename)
}

fn project_text(db: &Connection, id: i64, filename: &str) -> Result<()> {
    let path: String = db
        .prepare_cached("SELECT display_path FROM assets WHERE id=?1")?
        .query_row([id], |r| r.get(0))?;
    let mut text = format!("{filename} {path}");
    let mut stmt = db.prepare_cached("SELECT t.id,t.label FROM tags t JOIN asset_tags a ON a.tag_id=t.id WHERE a.asset_id=?1 AND a.state!='reject'
        UNION SELECT t.id,t.label FROM membership_tags a JOIN tags t ON t.id=a.tag_id WHERE a.asset_id=?1")?;
    for entry in stmt.query_map([id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (key, label) = entry?;
        text.extend([' ']);
        text.push_str(&key);
        text.extend([' ']);
        text.push_str(&label);
    }
    let mut statement = db.prepare_cached(
        "SELECT legacy_user FROM library_assets WHERE asset_id=?1 AND legacy_user IS NOT NULL",
    )?;
    for entry in statement.query_map([id], |r| r.get::<_, String>(0))? {
        let metadata: serde_json::Value = serde_json::from_str(&entry?)?;
        let raw = metadata["tags"].as_str().unwrap_or_default();
        text.push(' ');
        text.push_str(raw);
        for id in manual_ids(raw) {
            if let Some(label) = vocabulary().tags.iter().find(|tag| tag.id == id) {
                text.push(' ');
                text.push_str(&label.label);
            }
        }
    }
    db.execute("INSERT INTO search_docs VALUES (?1,?2) ON CONFLICT(asset_id) DO UPDATE SET text=excluded.text WHERE text<>excluded.text",
        params![id,fold(&text)])?;
    Ok(())
}

pub(crate) fn change_tag(tx: &Connection, id: i64, key: &str, state: Option<bool>) -> Result<()> {
    tx.execute(
        "DELETE FROM asset_tags WHERE asset_id=?1 AND tag_id=?2 AND provenance='manual'",
        params![id, key],
    )?;
    if let Some(add) = state {
        tx.execute(
            "INSERT INTO asset_tags(asset_id,tag_id,provenance,state) VALUES (?1,?2,'manual',?3)",
            params![id, key, if add { "add" } else { "reject" }],
        )?;
        if !add {
            let mut query = tx.prepare_cached(
                "SELECT library_id,json_extract(legacy_user,'$.tags') FROM library_assets
                 WHERE asset_id=?1 AND legacy_user IS NOT NULL",
            )?;
            let memberships = query
                .query_map([id], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (library, raw) in memberships {
                let Some(raw) = raw else { continue };
                let retained = raw
                    .split(|c: char| c.is_whitespace() || c == ',')
                    .filter(|value| !value.is_empty() && canonical_id(value) != key)
                    .collect::<Vec<_>>()
                    .join(" ");
                if retained != raw {
                    tx.execute(
                        "UPDATE library_assets SET legacy_user=json_set(legacy_user,'$.tags',?3)
                         WHERE library_id=?1 AND asset_id=?2",
                        params![library, id, retained],
                    )?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct UserTags {
    version: u32,
    tags: Vec<UserTag>,
}

#[derive(Serialize, Deserialize)]
struct UserTag {
    label: String,
    group: String,
    aliases: Vec<String>,
}

impl Catalog {
    /// Transfer the vocabulary, without file paths or per-sample assignments.
    pub fn export_user_tags(&self, path: &Path) -> Result<usize> {
        let db = self.reader()?;
        let mut query=db.prepare("SELECT label,tag_group,coalesce((SELECT json_group_array(term) FROM filename_aliases WHERE tag_id=t.id),'[]')
            FROM tags t WHERE vocabulary='manual-v1' AND id<>'fls' ORDER BY id")?;
        let mut rows = query.query([])?;
        let mut tags = Vec::new();
        while let Some(row) = rows.next()? {
            tags.push(UserTag {
                label: row.get(0)?,
                group: row.get(1)?,
                aliases: serde_json::from_str(row.get_ref(2)?.as_str()?)?,
            });
        }
        let count = tags.len();
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        serde_json::to_writer_pretty(&mut file, &UserTags { version: 1, tags })?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(count)
    }

    pub fn import_user_tags(&self, path: &Path) -> Result<(usize, usize)> {
        let file: UserTags =
            serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(path)?))?;
        if file.version != 1 {
            return Err(invalid("Unsupported tag file version"));
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        seed(&tx)?;
        let total = file.tags.len();
        let mut count = 0;
        for tag in file.tags {
            let label = tag.label.trim();
            let id = canonical_id(label);
            if id.is_empty()
                || id.contains([',', ';', '\0'])
                || !matches!(tag.group.as_str(), "character" | "instrument" | "custom")
            {
                return Err(invalid("Invalid tag name or category"));
            }
            if tx.execute(
                "INSERT OR IGNORE INTO tags VALUES (?1,?2,?3,'manual-v1')",
                params![id, label, tag.group],
            )? == 0
            {
                continue;
            }
            for term in tag
                .aliases
                .iter()
                .map(|s| alias_term(s))
                .filter(|s| !s.is_empty())
            {
                tx.execute(
                    "INSERT OR IGNORE INTO filename_aliases VALUES (?1,?2)",
                    params![id, term],
                )?;
            }
            if !tag.aliases.is_empty() {
                update_alias_matches(&tx, &id)?;
            }
            count += 1;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok((count, total - count))
    }

    pub fn used_vocabulary(&self) -> Result<Vec<(String, String, String)>> {
        let db = self.reader()?;
        // Check the indexed sources in bulk. Memberships with legacy overrides
        // use the same canonicalization and precedence as the sample rows.
        let mut query = db.prepare(
            "WITH active AS NOT MATERIALIZED (
                SELECT m.library_id,m.asset_id,m.legacy_user
                FROM library_assets m JOIN libraries l ON l.id=m.library_id
                WHERE l.enabled AND NOT m.missing AND NOT m.excluded
                  AND NOT EXISTS(SELECT 1 FROM empty_wave_assets e WHERE e.asset_id=m.asset_id)
             ), candidates AS (
                SELECT a.asset_id,a.legacy_user,x.tag_id,x.state
                FROM asset_tags x JOIN active a USING(asset_id)
                WHERE x.state<>'reject'
                UNION ALL
                SELECT a.asset_id,a.legacy_user,x.tag_id,'automatic'
                FROM membership_tags x JOIN active a USING(library_id,asset_id)
             ), used AS (
                SELECT DISTINCT c.tag_id FROM candidates c
                WHERE c.state='add'
                   OR (coalesce(json_array_length(c.legacy_user,'$.overrides.rejected_tags'),0)=0
                       AND NOT EXISTS (
                           SELECT 1 FROM asset_tags r
                           WHERE r.asset_id=c.asset_id AND r.tag_id=c.tag_id AND r.state='reject'
                       ))
             )
             SELECT t.id,t.label,t.tag_group FROM used JOIN tags t ON t.id=used.tag_id",
        )?;
        let mut used = query
            .query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
            .collect::<rusqlite::Result<BTreeMap<String, (String, String)>>>()?;
        let mut legacy = db.prepare(
            "SELECT m.asset_id,m.library_id,m.legacy_user
             FROM library_assets m JOIN libraries l ON l.id=m.library_id
             WHERE l.enabled AND NOT m.missing AND NOT m.excluded AND m.legacy_user IS NOT NULL
               AND NOT EXISTS(SELECT 1 FROM empty_wave_assets e WHERE e.asset_id=m.asset_id)
               AND (trim(coalesce(m.legacy_user->>'$.tags',''))<>''
                 OR json_array_length(m.legacy_user,'$.overrides.manual_tags')>0
                 OR json_array_length(m.legacy_user,'$.overrides.rejected_tags')>0)",
        )?;
        let rows = legacy.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?))
        })?;
        let mut definition = db.prepare_cached("SELECT label,tag_group FROM tags WHERE id=?1")?;
        for row in rows {
            let (asset, library, metadata) = row?;
            for tag in effective(&db, asset, library, Some(&metadata), false)? {
                if let std::collections::btree_map::Entry::Vacant(slot) = used.entry(tag.id) {
                    let label = definition
                        .query_row([slot.key()], |row| Ok((row.get(0)?, row.get(1)?)))
                        .optional()?
                        .unwrap_or((tag.label, tag.group));
                    slot.insert(label);
                }
            }
        }
        let mut labels: Vec<_> = used
            .into_iter()
            .map(|(id, (label, group))| (id, label, group))
            .collect();
        labels.sort_by_cached_key(|(_, label, _)| label.to_lowercase());
        Ok(labels)
    }

    pub fn filename_aliases(&self) -> Result<BTreeMap<String, Vec<String>>> {
        let db = self.reader()?;
        let mut query =
            db.prepare("SELECT tag_id,term FROM filename_aliases ORDER BY tag_id,term")?;
        let mut result = BTreeMap::<String, Vec<String>>::new();
        for row in query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (tag, term) = row?;
            result.entry(tag).or_default().push(term);
        }
        Ok(result)
    }

    pub fn set_filename_aliases(&self, tag: &str, raw: &str) -> Result<usize> {
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        tx.execute("DELETE FROM filename_aliases WHERE tag_id=?1", [tag])?;
        for term in raw
            .split([',', '\n'])
            .map(alias_term)
            .filter(|term| !term.is_empty())
        {
            tx.execute(
                "INSERT OR IGNORE INTO filename_aliases VALUES (?1,?2)",
                params![tag, term],
            )?;
        }
        let count = update_alias_matches(&tx, tag)?;
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(count)
    }

    pub fn tags(&self, id: i64) -> Result<Vec<Tag>> {
        let db = self.reader()?;
        let (library,legacy) = db.query_row(
            "SELECT la.library_id,la.legacy_user FROM library_assets la JOIN libraries l ON l.id=la.library_id
             WHERE la.asset_id=?1 ORDER BY l.enabled DESC,la.excluded,la.missing,l.position,l.id LIMIT 1",
            [id], |r| Ok((r.get(0)?,r.get::<_,Option<String>>(1)?)),
        ).optional()?.ok_or_else(||invalid("asset is not in the catalog"))?;
        effective(&db, id, library, legacy.as_deref(), true)
    }

    pub fn set_tag(&self, id: i64, tag: &str, state: Option<bool>) -> Result<()> {
        self.set_tags(&[id], tag, state)
    }

    pub fn set_tags(&self, ids: &[i64], tag: &str, state: Option<bool>) -> Result<()> {
        let key = canonical_id(tag);
        if key.is_empty() {
            return Err(invalid("empty tag"));
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        seed(&tx)?;
        ensure_label(&tx, &key)?;
        for &id in ids {
            change_tag(&tx, id, &key, state)?;
            project_search(&tx, id)?;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn edit_tags(&self, ids: &[i64], added: &str, removed: &str) -> Result<()> {
        self.edit_tags_in_group(ids, added, removed, false)
    }

    pub fn edit_tags_in_group(
        &self,
        ids: &[i64],
        added: &str,
        removed: &str,
        instrument: bool,
    ) -> Result<()> {
        let labels = added
            .split([',', ';'])
            .map(str::trim)
            .map(|name| (canonical_id(name), name))
            .collect::<BTreeMap<_, _>>();
        let parse = |text: &str| {
            text.split([',', ';'])
                .map(canonical_id)
                .filter(|key| !key.is_empty())
                .collect::<BTreeSet<_>>()
        };
        let added = parse(added);
        let removed = parse(removed);
        if added == removed {
            return Ok(());
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        seed(&tx)?;
        let group = if instrument {
            "instrument"
        } else {
            "character"
        };
        for tag in added.difference(&removed) {
            let label = labels[tag];
            tx.execute(
                "INSERT INTO tags VALUES(?1,?2,?3,'manual-v1')
                ON CONFLICT(id) DO UPDATE SET label=excluded.label,tag_group=excluded.tag_group
                WHERE tags.vocabulary='manual-v1' AND tags.tag_group='custom' AND tags.id<>'fls'",
                params![tag, label, group],
            )?;
        }
        for tag in removed.difference(&added) {
            ensure_label(&tx, tag)?;
        }
        for &id in ids {
            for tag in removed.difference(&added) {
                change_tag(&tx, id, tag, Some(false))?;
            }
            for tag in added.difference(&removed) {
                change_tag(&tx, id, tag, Some(true))?;
            }
            project_search(&tx, id)?;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn replace_manual_tags(&self, ids: &[i64], raw: &str) -> Result<()> {
        let keys = manual_ids(raw)
            .into_iter()
            .map(|tag| canonical_id(&tag))
            .collect::<BTreeSet<_>>();
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        seed(&tx)?;
        for key in &keys {
            ensure_label(&tx, key)?;
        }
        for &id in ids {
            tx.execute(
                "DELETE FROM asset_tags WHERE asset_id=?1 AND provenance='manual' AND state='add'",
                [id],
            )?;
            tx.execute(
                "UPDATE library_assets SET legacy_user=json_set(legacy_user,'$.tags','')
                 WHERE asset_id=?1 AND legacy_user IS NOT NULL",
                [id],
            )?;
            for key in &keys {
                tx.execute(
                    "INSERT INTO asset_tags(asset_id,tag_id,provenance,state) VALUES (?1,?2,'manual','add')",
                    params![id, key],
                )?;
            }
            project_search(&tx, id)?;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_user(
        &self,
        id: i64,
        favorite: Option<bool>,
        hidden: Option<bool>,
        class: Option<&str>,
        bpm: Option<f64>,
        midi: Option<f64>,
    ) -> Result<()> {
        self.set_users(&[id], favorite, hidden, class, bpm, midi)
    }

    pub fn set_users(
        &self,
        ids: &[i64],
        favorite: Option<bool>,
        hidden: Option<bool>,
        class: Option<&str>,
        bpm: Option<f64>,
        midi: Option<f64>,
    ) -> Result<()> {
        if bpm.is_some_and(|v| !v.is_finite() || !(1.0..=999.0).contains(&v))
            || midi.is_some_and(|v| !v.is_finite() || !(0.0..=127.0).contains(&v))
            || class.is_some_and(|v| !matches!(v, "loop" | "one-shot"))
        {
            return Err(invalid("invalid manual BPM, MIDI, or class"));
        }
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let timestamp = crate::now();
        for &id in ids {
            tx.execute("INSERT INTO asset_user(asset_id,favorite,favorite_added,hidden,sample_class,bpm,midi)
             VALUES (?1,?2,CASE WHEN ?2=1 THEN ?7 END,?3,?4,?5,?6)
             ON CONFLICT(asset_id) DO UPDATE SET favorite=coalesce(?2,favorite),
             favorite_added=CASE WHEN ?2=0 THEN NULL WHEN ?2=1 AND coalesce(favorite,0)=0 THEN ?7 ELSE favorite_added END,
             hidden=coalesce(?3,hidden),sample_class=coalesce(?4,sample_class),bpm=coalesce(?5,bpm),midi=coalesce(?6,midi)",
            params![id,favorite,hidden,class,bpm,midi,timestamp])?;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn reset_overrides(&self, id: i64) -> Result<()> {
        self.reset_many_overrides(&[id])
    }

    pub fn reset_many_overrides(&self, ids: &[i64]) -> Result<()> {
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        for &id in ids {
            tx.execute("UPDATE asset_user SET sample_class=NULL,bpm=NULL,midi=NULL,overrides='{}' WHERE asset_id=?1", [id])?;
            tx.execute(
                "DELETE FROM asset_tags WHERE asset_id=?1 AND state='reject'",
                [id],
            )?;
            tx.execute(
                "UPDATE library_assets SET legacy_user=json_set(legacy_user,'$.overrides',json('{}'))
                 WHERE asset_id=?1 AND legacy_user IS NOT NULL",
                [id],
            )?;
            project_search(&tx, id)?;
        }
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_exclusion(&self, root: &Path, prefix: &Path, exclude: bool) -> Result<()> {
        let root = root.canonicalize().or_else(|_| std::path::absolute(root))?;
        let prefix = if prefix.is_absolute() {
            prefix.to_owned()
        } else {
            root.join(prefix)
        };
        let prefix = match prefix.canonicalize() {
            Ok(prefix) => prefix,
            Err(error) if !exclude && error.kind() == std::io::ErrorKind::NotFound => prefix,
            Err(error) => return Err(error.into()),
        };
        let root_key = paths::decode(&paths::key(&root));
        let prefix_key = paths::decode(&paths::key(&prefix));
        let relative = crate::scan::contained_relative(&root_key, &prefix_key)
            .ok_or_else(|| invalid("exclusion must be in the library"))?;
        let mut writer = self.writer()?;
        let tx = writer.db.transaction()?;
        let library: i64 = tx.query_row(
            "SELECT id FROM libraries WHERE root_key=?1",
            [paths::key(&root)],
            |r| r.get(0),
        )?;
        if exclude {
            tx.execute(
                "INSERT OR IGNORE INTO exclusions VALUES (?1,?2,?3)",
                params![library, paths::key(&relative), paths::encode(&relative)],
            )?;
        } else {
            tx.execute(
                "DELETE FROM exclusions WHERE library_id=?1 AND path_key=?2",
                params![library, paths::key(&relative)],
            )?;
        }
        let stored: Vec<u8> =
            tx.query_row("SELECT root FROM libraries WHERE id=?1", [library], |r| {
                r.get(0)
            })?;
        crate::scan::apply_exclusions(&tx, library, &paths::decode(&stored))?;
        crate::refresh_folder_counts(&tx, library)?;
        bump(&tx, "browse")?;
        tx.commit()?;
        Ok(())
    }
}
