use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::OnceLock,
};

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{
    Catalog, Result, invalid, paths,
    tags::{self, Tag},
};

const DEFAULT_SYNONYMS: &[&[&str]] = &[
    &["kick", "bd", "bassdrum", "bass?drum", "kickdrum"],
    &["snare", "sd"],
    &["hat", "hihat", "hh", "hi?hat"],
    &["voice", "vocal", "acapella"],
    &["pad", "texture"],
    &["wind", "air", "blow"],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sort {
    Name,
    Path,
    Class,
    Duration,
    Bpm,
    Rate,
    FavoriteDate,
    Shuffle(u32),
}

impl Sort {
    fn column(self) -> String {
        match self {
            Self::Name => "lower(a.filename)",
            Self::Path => "lower(a.display_path)",
            Self::Class => "order_effective_class",
            Self::Duration => "order_duration",
            Self::Bpm => "order_effective_tempo",
            Self::Rate => "m.rate",
            Self::FavoriteDate => "order_favorite_time",
            Self::Shuffle(seed) => {
                return format!(
                    "(((a.id%2147483647)*{}+{seed})%2147483647)",
                    shuffle_multiplier(seed)
                );
            }
        }
        .into()
    }

    fn key(self, row: &AssetRow) -> Value {
        match self {
            Self::Name => Value::Text(row.filename.to_ascii_lowercase()),
            Self::Path => Value::Text(row.path.to_ascii_lowercase()),
            Self::Class => row.sample_class.clone().into(),
            Self::Duration => row.duration.into(),
            Self::Bpm => row.bpm.into(),
            Self::Rate => row.rate.into(),
            Self::FavoriteDate => row.favorite_added.into(),
            Self::Shuffle(seed) => Value::Integer(
                ((row.id % 2147483647) * shuffle_multiplier(seed) + i64::from(seed)) % 2147483647,
            ),
        }
    }
}

fn shuffle_multiplier(seed: u32) -> i64 {
    26544357 + i64::from(seed % 98317)
}

#[derive(Clone, Debug)]
pub struct Search {
    pub text: String,
    pub library: Option<i64>,
    pub folder: Option<PathBuf>,
    pub include_hidden: bool,
    pub include_missing: bool,
    pub favorite: Option<bool>,
    pub sample_class: Option<String>,
    pub tag_groups: Vec<Vec<String>>,
    pub reject_tags: Vec<String>,
    pub ranges: BTreeMap<String, (Option<f64>, Option<f64>)>,
    pub limit: usize,
    pub after_id: i64,
    pub sort: Option<(Sort, bool)>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            text: String::new(),
            library: None,
            folder: None,
            include_hidden: false,
            include_missing: false,
            favorite: None,
            sample_class: None,
            tag_groups: Vec::new(),
            reject_tags: Vec::new(),
            ranges: BTreeMap::new(),
            limit: 100,
            after_id: 0,
            sort: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AssetRow {
    pub id: i64,
    pub library_id: i64,
    pub folder_id: Option<i64>,
    pub path: String,
    #[serde(skip)]
    pub source: PathBuf,
    pub filename: String,
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    pub favorite: bool,
    pub favorite_added: Option<f64>,
    pub hidden: bool,
    pub missing: bool,
    pub sample_class: Option<String>,
    pub class_source: Option<String>,
    pub bpm: Option<f64>,
    pub bpm_source: Option<String>,
    pub detected_bpm_confidence: Option<f64>,
    pub detected_bpm: Option<f64>,
    pub midi: Option<f64>,
    pub cents: Option<f64>,
    pub pitch_class: Option<i64>,
    pub pitch_source: Option<String>,
    pub detected_pitch_confidence: Option<f64>,
    pub detected_midi: Option<f64>,
    pub frequency: Option<f64>,
    pub source_frames: Option<i64>,
    pub analyzed_frames: Option<i64>,
    pub analysis_rate: Option<i64>,
    pub rate: Option<i64>,
    pub channels: Option<i64>,
    pub bits: Option<i64>,
    pub duration: Option<f64>,
    pub peak: Option<f64>,
    pub rms: Option<f64>,
    pub crest: Option<f64>,
    pub brightness: Option<f64>,
    pub harmonicity: Option<f64>,
    pub noisiness: Option<f64>,
    pub state: String,
    pub tags: Vec<Tag>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fl_studio: Option<crate::FlMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fl_project_bpm: Option<f64>,
}

pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(|ch| {
            match ch {
                'İ' | 'ı' => 'i',
                'ſ' => 's',
                'K' => 'k',
                _ => ch,
            }
            .to_lowercase()
        })
        .collect()
}

struct Term {
    negative: bool,
    patterns: Vec<regex::Regex>,
    words: Vec<String>,
}

fn term_regex(word: &str) -> String {
    regex::escape(word).replace(r"\?", ".")
}

fn terms(input: &str, synonyms: &[Vec<String>]) -> Result<Vec<Term>> {
    static TOKEN: OnceLock<regex::Regex> = OnceLock::new();
    let tokens =
        TOKEN.get_or_init(|| regex::Regex::new(r#"-?"[^"]*"|-?\S+"#).expect("search syntax"));
    tokens
        .find_iter(input)
        .map(|token| {
            let token = token.as_str();
            let negative = token.starts_with('-');
            let word = token.strip_prefix('-').unwrap_or(token);
            let quoted = word.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
            let word = fold(quoted.unwrap_or(word));
            let alternatives = if quoted.is_some() {
                None
            } else {
                synonyms.iter().find(|group| {
                    group.iter().any(|entry| {
                        regex::Regex::new(&format!(r"\A{}\z", term_regex(entry)))
                            .is_ok_and(|p| p.is_match(&word))
                    })
                })
            };
            let words = alternatives.cloned().unwrap_or_else(|| vec![word]);
            let patterns = words
                .iter()
                .map(|w| regex::Regex::new(&term_regex(w)))
                .collect::<std::result::Result<_, _>>()?;
            Ok(Term {
                negative,
                patterns,
                words,
            })
        })
        .collect()
}

fn query_fts(terms: &[Term]) -> Option<String> {
    let groups: Vec<_> = terms
        .iter()
        .filter(|term| !term.negative)
        .filter_map(|term| {
            let words = term
                .words
                .iter()
                .map(|word| {
                    let value = word
                        .split('?')
                        .filter(|part| !part.contains('\0'))
                        .max_by_key(|part| part.chars().count())?;
                    (value.chars().count() >= 3)
                        .then(|| format!("\"{}\"", value.replace('"', "\"\"")))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(format!("({})", words.join(" OR ")))
        })
        .collect();
    (!groups.is_empty()).then(|| groups.join(" AND "))
}

fn synonyms(db: &Connection) -> Result<Vec<Vec<String>>> {
    for key in ["search.synonyms", "synonyms", "search_synonyms"] {
        let value: Option<String> = db
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(value) = value
            && let Ok(groups) = serde_json::from_str::<Vec<Vec<String>>>(&value)
        {
            return Ok(groups
                .into_iter()
                .map(|g| g.into_iter().map(|v| fold(&v)).collect())
                .collect());
        }
    }
    Ok(default_synonyms())
}

fn default_synonyms() -> Vec<Vec<String>> {
    DEFAULT_SYNONYMS
        .iter()
        .map(|g| g.iter().map(|v| (*v).to_owned()).collect())
        .collect()
}

pub(crate) fn asset_select(fts: bool) -> String {
    let candidate = if fts {
        "FROM search_fts CROSS JOIN assets a ON a.id=search_fts.rowid"
    } else {
        "FROM assets a"
    };
    let class =
        "coalesce(u.sample_class,CASE lower(json_extract(la.legacy_user,'$.overrides.sound_class'))
        WHEN 'loop' THEN 'loop' WHEN 'oneshot' THEN 'one-shot' WHEN 'one-shot' THEN 'one-shot' END,
        CASE WHEN la.flp_loop AND d.class_source='default' THEN 'loop' ELSE d.sample_class END)";
    let manual_bpm = "coalesce(u.bpm,json_extract(la.legacy_user,'$.overrides.bpm'))";
    format!(
        "SELECT a.id,la.library_id,la.folder_id,a.display_path,a.path,a.filename,a.size,a.mtime_ns,
            coalesce(u.favorite,json_extract(la.legacy_user,'$.favorite'),0),
            CASE WHEN u.favorite IS NULL THEN json_extract(la.legacy_user,'$.favorite_added') ELSE u.favorite_added END AS order_favorite_time,
            coalesce(u.hidden,json_extract(la.legacy_user,'$.hidden'),0),la.missing,
            {class} AS order_effective_class,
            CASE WHEN u.sample_class IS NOT NULL OR json_extract(la.legacy_user,'$.overrides.sound_class') IS NOT NULL THEN 'manual'
                WHEN la.flp_loop AND d.class_source='default' THEN 'fl-studio-project' ELSE d.class_source END,
            CASE WHEN {class}='loop' THEN coalesce({manual_bpm},la.flp_bpm,
                CASE WHEN la.flp_candidates IS NULL THEN coalesce(d.stated_bpm,la.folder_bpm,d.detected_bpm,d.bpm) END) END AS order_effective_tempo,
            CASE WHEN {class}='loop' THEN CASE WHEN {manual_bpm} IS NOT NULL THEN 'manual'
                WHEN la.flp_bpm IS NOT NULL THEN CASE WHEN la.flp_candidates IS NOT NULL THEN 'fl-studio-audio' ELSE 'fl-studio-project' END
                WHEN la.flp_candidates IS NOT NULL THEN NULL WHEN d.stated_bpm IS NOT NULL THEN 'filename' WHEN la.folder_bpm IS NOT NULL THEN 'folder'
                WHEN d.detected_bpm IS NOT NULL THEN 'audio-autocorrelation' ELSE d.bpm_source END END,
            d.bpm_confidence,coalesce(u.midi,json_extract(la.legacy_user,'$.overrides.note'),d.midi),
            d.cents,CASE WHEN u.midi IS NOT NULL OR json_extract(la.legacy_user,'$.overrides.note') IS NOT NULL
                THEN ((cast(round(coalesce(u.midi,json_extract(la.legacy_user,'$.overrides.note'))) AS INTEGER)%12)+12)%12
                ELSE d.pitch_class END,
            CASE WHEN u.midi IS NOT NULL OR json_extract(la.legacy_user,'$.overrides.note') IS NOT NULL THEN 'manual' ELSE d.pitch_source END,
            d.pitch_confidence,d.frequency,m.frames,d.analyzed_frames,m.rate,m.channels,m.bits,1.0*m.frames/m.rate AS order_duration,
            d.peak,d.rms,d.crest,d.brightness,d.harmonicity,d.noisiness,
            CASE WHEN la.missing THEN 'missing' WHEN m.generation=a.generation AND m.decoder!='python-v4' THEN 'ready'
                 WHEN m.generation=a.generation AND m.decoder='python-v4' THEN 'legacy'
                 WHEN j.state IS NOT NULL THEN j.state WHEN m.generation IS NOT NULL THEN 'stale' ELSE 'pending' END,
            la.legacy_user,a.generation,l.root,d.detected_bpm,d.detected_midi,d.analysis_rate,la.flp_metadata,la.flp_bpm
         {candidate}
         JOIN library_assets la ON la.asset_id=a.id AND la.library_id=(
            SELECT s.library_id FROM library_assets s JOIN libraries r ON r.id=s.library_id
            WHERE s.asset_id=a.id AND s.excluded=0 AND r.enabled=1
              AND (?1 IS NULL OR s.library_id=?1) AND (?2 OR s.missing=0)
            ORDER BY s.missing,r.position,r.id LIMIT 1
         )
         JOIN libraries l ON l.id=la.library_id
         LEFT JOIN asset_user u ON u.asset_id=a.id LEFT JOIN media m ON m.asset_id=a.id
         LEFT JOIN descriptors d ON d.asset_id=a.id
         LEFT JOIN jobs j ON j.rowid=(SELECT j2.rowid FROM jobs j2 WHERE j2.asset_id=a.id
              AND j2.generation=a.generation AND j2.stage='decode' ORDER BY updated DESC LIMIT 1)
         WHERE a.id>?3 AND NOT EXISTS(SELECT 1 FROM empty_wave_assets e WHERE e.asset_id=a.id)
           AND (?4 OR coalesce(u.hidden,json_extract(la.legacy_user,'$.hidden'),0)=0)
           AND (?5 IS NULL OR coalesce(u.favorite,json_extract(la.legacy_user,'$.favorite'),0)=?5){}",
        if fts { " AND search_fts MATCH ?6 AND search_fts.rowid>?3" } else { " AND ?6 IS NULL" })
}

pub(crate) fn read_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(AssetRow, Option<String>, i64, PathBuf)> {
    let fl_studio = r
        .get::<_, Option<String>>(42)?
        .map(|json| {
            serde_json::from_str(&json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    42,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()?;
    Ok((
        AssetRow {
            id: r.get(0)?,
            library_id: r.get(1)?,
            folder_id: r.get(2)?,
            path: r.get(3)?,
            source: paths::decode(&r.get::<_, Vec<u8>>(4)?),
            filename: r.get(5)?,
            size: r.get(6)?,
            mtime_ns: r.get(7)?,
            favorite: r.get(8)?,
            favorite_added: r.get(9)?,
            hidden: r.get(10)?,
            missing: r.get(11)?,
            sample_class: r.get(12)?,
            class_source: r.get(13)?,
            bpm: r.get(14)?,
            bpm_source: r.get(15)?,
            detected_bpm_confidence: r.get(16)?,
            midi: r.get(17)?,
            cents: r.get(18)?,
            pitch_class: r.get(19)?,
            pitch_source: r.get(20)?,
            detected_pitch_confidence: r.get(21)?,
            frequency: r.get(22)?,
            source_frames: r.get(23)?,
            analyzed_frames: r.get(24)?,
            rate: r.get(25)?,
            channels: r.get(26)?,
            bits: r.get(27)?,
            duration: r.get(28)?,
            peak: r.get(29)?,
            rms: r.get(30)?,
            crest: r.get(31)?,
            brightness: r.get(32)?,
            harmonicity: r.get(33)?,
            noisiness: r.get(34)?,
            state: r.get(35)?,
            detected_bpm: r.get(39)?,
            detected_midi: r.get(40)?,
            analysis_rate: r.get(41)?,
            tags: Vec::new(),
            fl_studio,
            fl_project_bpm: r.get(43)?,
        },
        r.get(36)?,
        r.get(37)?,
        paths::decode(&r.get::<_, Vec<u8>>(38)?),
    ))
}

impl Catalog {
    pub fn keyword_suggestions(&self) -> Result<Vec<String>> {
        let db = self.reader()?;
        let mut query = db.prepare(
            "SELECT a.filename FROM assets a LEFT JOIN asset_user u ON u.asset_id=a.id
             WHERE NOT EXISTS(SELECT 1 FROM empty_wave_assets e WHERE e.asset_id=a.id) AND EXISTS (
                 SELECT 1 FROM library_assets la JOIN libraries l ON l.id=la.library_id
                 WHERE la.asset_id=a.id AND l.enabled AND NOT la.excluded AND NOT la.missing
                     AND NOT coalesce(u.hidden,json_extract(la.legacy_user,'$.hidden'),0)
             )",
        )?;
        let mut rows = query.query([])?;
        let mut counts = HashMap::new();
        let mut seen = HashSet::new();
        while let Some(row) = rows.next()? {
            let filename: String = row.get(0)?;
            let stem = std::path::Path::new(&filename)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&filename)
                .to_ascii_lowercase();
            seen.clear();
            seen.extend(
                stem.split(|c: char| !c.is_ascii_alphabetic())
                    .filter(|word| word.len() >= 2)
                    .map(str::to_owned),
            );
            for word in seen.drain() {
                *counts.entry(word).or_insert(0_u64) += 1;
            }
        }
        let mut ranked = counts.into_iter().collect::<Vec<_>>();
        ranked.sort_unstable_by(|(a, count_a), (b, count_b)| count_b.cmp(count_a).then(a.cmp(b)));
        Ok(ranked.into_iter().take(40).map(|(word, _)| word).collect())
    }

    pub fn search_synonyms(&self) -> Result<Vec<Vec<String>>> {
        synonyms(&self.reader()?)
    }

    pub fn set_search_synonyms(&self, groups: Option<Vec<Vec<String>>>) -> Result<()> {
        let groups = groups.unwrap_or_else(default_synonyms);
        if groups
            .iter()
            .any(|group| group.is_empty() || group.iter().any(|word| word.trim().is_empty()))
        {
            return Err(invalid("Each synonym group needs non-empty terms"));
        }
        let groups = groups
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .map(|word| fold(word.trim()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        self.set_setting("search.synonyms", 1, &serde_json::to_value(groups)?)
    }

    pub fn search(&self, options: &Search) -> Result<Vec<AssetRow>> {
        let mut db = self.reader()?;
        let tx = db.transaction()?;
        query(&tx, options, None, None)
    }
    pub fn search_asset(&self, options: &Search, id: i64) -> Result<Option<AssetRow>> {
        let mut db = self.reader()?;
        let tx = db.transaction()?;
        let mut options = options.clone();
        options.after_id = 0;
        options.limit = 1;
        Ok(query(&tx, &options, Some(id), None)?.pop())
    }

    pub fn random_asset(&self, options: &Search) -> Result<Option<AssetRow>> {
        self.random_asset_cancellable(options, &|| false)
    }

    pub fn random_asset_cancellable(
        &self,
        options: &Search,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<AssetRow>> {
        let mut db = self.reader()?;
        let tx = db.transaction()?;
        let mut options = options.clone();
        options.after_id = 0;
        options.sort = None;
        options.limit = 1;
        options.include_missing = false;
        Ok(query(&tx, &options, None, Some(cancelled))?.pop())
    }
}

fn query(
    db: &Connection,
    options: &Search,
    id: Option<i64>,
    random: Option<&dyn Fn() -> bool>,
) -> Result<Vec<AssetRow>> {
    let mut scoped = options.clone();
    if let Some(text) = options.text.strip_prefix('/')
        && let Some((folder, rest)) = text.split_once("/ ")
        && !folder.is_empty()
        && scoped.folder.is_none()
    {
        let root = match scoped.library {
            Some(id) => Some(id),
            None => {
                let mut stmt = db.prepare("SELECT id FROM libraries WHERE enabled=1 LIMIT 2")?;
                let ids = stmt
                    .query_map([], |r| r.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                match ids.as_slice() {
                    [id] => Some(*id),
                    _ => None,
                }
            }
        };
        if let Some(root) = root {
            scoped.library = Some(root);
            scoped.folder = Some(PathBuf::from(folder));
            scoped.text = rest.into();
        }
    }
    let options = &scoped;
    for (field, (min, max)) in &options.ranges {
        if !matches!(
            field.as_str(),
            "duration"
                | "rate"
                | "channels"
                | "bits"
                | "peak"
                | "rms"
                | "crest"
                | "midi"
                | "pitch-class"
                | "frequency"
                | "bpm"
                | "brightness"
                | "harmonicity"
                | "noisiness"
        ) || min.is_some_and(|v| !v.is_finite())
            || max.is_some_and(|v| !v.is_finite())
            || matches!((min,max),(Some(min),Some(max)) if min>max)
        {
            return Err(invalid(format!("invalid numeric range {field}")));
        }
    }
    let parsed = terms(&options.text, &synonyms(db)?)?;
    let fts = query_fts(&parsed);
    // The FTS index cannot represent a positive group with an alternative shorter
    // than one trigram. Use the same folded projection as a cheap superset in that case.
    let short: Vec<Vec<&str>> = parsed
        .iter()
        .filter(|term| !term.negative)
        .filter_map(|term| {
            let literals = term
                .words
                .iter()
                .map(|word| {
                    word.split('?')
                        .filter(|part| !part.is_empty() && !part.contains('\0'))
                        .max_by_key(|part| part.chars().count())
                })
                .collect::<Option<Vec<_>>>()?;
            literals
                .iter()
                .any(|value| value.chars().count() < 3)
                .then_some(literals)
        })
        .collect();
    let mut sql = asset_select(fts.is_some());
    let after = options.after_id;
    let sorted = options.sort.filter(|_| id.is_none());
    let mut cursor = None;
    let mut order_by = if fts.is_some() {
        " ORDER BY search_fts.rowid"
    } else {
        " ORDER BY a.id"
    }
    .to_owned();
    if let Some((sort, descending)) = sorted {
        let column = sort.column();
        let symbol = if descending { "<" } else { ">" };
        let direction = if descending { "DESC" } else { "ASC" };
        if after != 0 {
            let mut query = options.clone();
            query.after_id = 0;
            query.limit = 1;
            let row = self::query(db, &query, Some(after), None)?
                .pop()
                .ok_or_else(|| invalid("Sorted result changed; refresh the list"))?;
            cursor = Some(sort.key(&row));
            sql.push_str(&format!(
                " AND ((?7 IS NOT NULL AND ({column}{symbol}?7 OR {column} IS NULL))
                        OR ({column} IS ?7 AND a.id>?8))"
            ));
        }
        order_by = format!(" ORDER BY {column} {direction} NULLS LAST,a.id");
    } else {
        if id.is_some() {
            sql.push_str(" AND a.id=?7");
        }
    }
    let mut parameter = if cursor.is_some() {
        9
    } else if id.is_some() {
        8
    } else {
        7
    };
    for group in &short {
        let alternatives = group
            .iter()
            .map(|_| {
                let value = format!("instr(projection.text,?{parameter})>0");
                parameter += 1;
                value
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        sql.push_str(&format!(" AND coalesce((SELECT ({alternatives}) FROM search_docs projection WHERE projection.asset_id=a.id),1)"));
    }
    sql.push_str(if random.is_some() {
        " ORDER BY random()"
    } else {
        &order_by
    });
    let mut stmt = db.prepare(&sql)?;
    let min_id = if sorted.is_some() { 0 } else { after };
    let mut bind: Vec<&dyn rusqlite::ToSql> = vec![
        &options.library,
        &options.include_missing,
        &min_id,
        &options.include_hidden,
        &options.favorite,
        &fts,
    ];
    if let Some(id) = &id {
        bind.push(id);
    }
    if let Some(key) = &cursor {
        bind.extend([key as &dyn rusqlite::ToSql, &after]);
    }
    bind.extend(
        short
            .iter()
            .flatten()
            .map(|word| word as &dyn rusqlite::ToSql),
    );
    let mut rows = stmt.query(rusqlite::params_from_iter(bind))?;
    let mut defined = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM tags WHERE id=?1)")?;
    let mut tag_filter = |text: &str| -> Result<_> {
        let id = tags::canonical_id(text);
        let exact = id == "<no tag>" || defined.query_row([&id], |r| r.get::<_, bool>(0))?;
        Ok((id, (!exact).then(|| fold(text.trim()))))
    };
    let include = options
        .tag_groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|tag| tag_filter(tag))
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    let exclude = options
        .reject_tags
        .iter()
        .map(|tag| tag_filter(tag))
        .collect::<Result<Vec<_>>>()?;
    let mut result = Vec::new();
    let limit = options.limit.clamp(1, 10000);
    while result.len() < limit && !random.is_some_and(|cancelled| cancelled()) {
        let Some(row) = rows.next()? else {
            break;
        };
        let (mut row, legacy, _, root) = read_row(row)?;
        if let Some(scope) = &options.folder {
            let absolute = if scope.is_absolute() {
                scope.clone()
            } else {
                root.join(scope)
            };
            if !row.source.parent().is_some_and(|p| {
                paths::decode(&paths::key(p)).starts_with(paths::decode(&paths::key(&absolute)))
            }) {
                continue;
            }
        }
        if options
            .sample_class
            .as_ref()
            .is_some_and(|class| row.sample_class.as_ref() != Some(class))
            || !passes_ranges(&row, options)
        {
            continue;
        }
        row.tags = tags::effective(db, row.id, row.library_id, legacy.as_deref(), false)?;
        // A tag may have multiple sources. Keep the manual assignment when
        // presenting one label per tag, while Catalog::tags retains provenance.
        row.tags
            .sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.state.cmp(&b.state)));
        row.tags.dedup_by(|a, b| a.id == b.id);
        let has_tag = |(id, partial): &(String, Option<String>)| {
            if id == "<no tag>" {
                row.tags.is_empty()
            } else {
                row.tags.iter().any(|tag| {
                    tag.id == *id
                        || partial.as_ref().is_some_and(|text| {
                            !text.is_empty()
                                && (tag.id.contains(text) || fold(&tag.label).contains(text))
                        })
                })
            }
        };
        if include
            .iter()
            .any(|group| !group.is_empty() && !group.iter().any(&has_tag))
            || exclude.iter().any(has_tag)
        {
            continue;
        }
        if !parsed.is_empty() {
            let mut text = format!("{} {}", row.filename, row.path);
            for tag in &row.tags {
                text.push(' ');
                text.push_str(&tag.id);
                text.push(' ');
                text.push_str(&tag.label);
            }
            let text = fold(&text);
            if parsed.iter().any(|term| {
                term.patterns.iter().any(|pattern| pattern.is_match(&text)) == term.negative
            }) {
                continue;
            }
        }
        if random.is_some() && !vasilka_media::PcmSource::can_start_playback(&row.source) {
            continue;
        }
        result.push(row);
    }
    Ok(result)
}

fn passes_ranges(row: &AssetRow, options: &Search) -> bool {
    options.ranges.iter().all(|(field, (min, max))| {
        if min.is_none() && max.is_none() {
            return true;
        }
        let value = match field.as_str() {
            "duration" => row.duration,
            "rate" => row.rate.map(|x| x as f64),
            "channels" => row.channels.map(|x| x as f64),
            "bits" => row.bits.map(|x| x as f64),
            "peak" => row.peak,
            "rms" => row.rms,
            "crest" => row.crest,
            "midi" => row.midi,
            "pitch-class" => row.pitch_class.map(|x| x as f64),
            "frequency" => row.frequency,
            "bpm" => row.bpm,
            "brightness" => row.brightness,
            "harmonicity" => row.harmonicity,
            "noisiness" => row.noisiness,
            _ => None,
        };
        value.is_some_and(|v| min.is_none_or(|min| v >= min) && max.is_none_or(|max| v <= max))
    })
}
