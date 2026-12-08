use std::{fs, path::Path};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::{
    Catalog, ClapOutput, Result, analysis, invalid, legacy,
    paths::{self, Stamp},
    search,
};

pub struct SimilarOptions<'a> {
    pub path: &'a Path,
    pub start: u64,
    pub end: Option<u64>,
    pub library: Option<i64>,
    pub stop: &'a (dyn Fn() -> bool + Sync),
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct SimilarScores {
    pub overall: Option<f64>,
    pub spectrum: f64,
    pub timbre: f64,
    pub pitch: f64,
    pub amplitude: f64,
}

impl SimilarScores {
    pub fn weighted(self, weights: [f64; 5]) -> f64 {
        let components = [
            self.overall,
            Some(self.spectrum),
            Some(self.timbre),
            Some(self.pitch),
            Some(self.amplitude),
        ];
        let (mut sum, mut total) = (0.0, 0.0);
        for (score, weight) in components.into_iter().zip(weights) {
            if let Some(score) = score
                && weight.is_finite()
                && weight > 0.0
            {
                sum += score * weight;
                total += weight;
            }
        }
        if total > 0.0 { sum / total } else { 0.0 }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Match {
    pub id: i64,
    pub path: String,
    pub scores: SimilarScores,
    pub similarity: f64,
}

#[derive(Debug, Serialize)]
pub struct SimilarReport {
    pub version: String,
    pub reused_source: bool,
    pub incompatible: usize,
    pub incomplete: usize,
    pub cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic_warning: Option<String>,
    pub matches: Vec<Match>,
}

impl SimilarReport {
    /// Keep a single result per source and rerank its component scores without SQLite or DSP.
    pub fn rerank(&mut self, weights: [f64; 5]) {
        for row in &mut self.matches {
            row.similarity = row.scores.weighted(weights);
        }
        self.matches
            .sort_unstable_by(|a, b| b.similarity.total_cmp(&a.similarity).then(a.id.cmp(&b.id)));
    }
}

struct Semantic {
    model: String,
    values: Vec<f32>,
}

struct Vector {
    version: String,
    values: Vec<f32>,
    rms: f64,
    frequency: Option<f64>,
    confidence: f64,
    semantic: Option<Semantic>,
}

impl Catalog {
    pub fn similar(&self, options: SimilarOptions<'_>) -> Result<SimilarReport> {
        self.similar_with_semantics(options, |_, _, _| Ok(None))
    }

    pub fn similar_with_semantics(
        &self,
        options: SimilarOptions<'_>,
        infer: impl FnOnce(&Path, u64, Option<u64>) -> Result<Option<ClapOutput>>,
    ) -> Result<SimilarReport> {
        let path = options.path.canonicalize()?;
        let stamp = Stamp::read(&path)?;
        let mut db = self.reader()?;
        let tx = db.transaction()?;
        let source_key = paths::key(&path);
        let indexed = tx.query_row("SELECT id,generation,size,mtime_ns,file_identity FROM assets WHERE path_key=?1 AND missing=0",
            [&source_key],|r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<i64>>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,Option<Vec<u8>>>(4)?))).optional()?;
        let mut source = None;
        if options.start == 0
            && options.end.is_none()
            && let Some((id, generation, size, mtime, identity)) = &indexed
            && *size == Some(stamp.size)
            && *mtime == Some(stamp.mtime)
            && (identity.is_none() || *identity == stamp.identity)
        {
            let sql = search::asset_select(false) + " AND a.id=?7";
            let row = tx
                .query_row(
                    &sql,
                    params![
                        options.library,
                        false,
                        0,
                        true,
                        Option::<bool>::None,
                        Option::<String>::None,
                        id
                    ],
                    search::read_row,
                )
                .optional()?;
            if let Some((row, _, _, _)) = row {
                for version in [analysis::VERSION, legacy::LEGACY_V3, legacy::LEGACY_V2] {
                    if let Some(mut features) = vector(&tx, *id, *generation, version)? {
                        apply_metadata(&mut features, &row);
                        source = Some(features);
                        break;
                    }
                }
            }
        }
        let reused = source.is_some();
        let mut source = if let Some(source) = source {
            source
        } else {
            // External analysis uses a temporary spool and never schedules a candidate job.
            let temp = tempfile::tempdir_in(
                self.path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new(".")),
            )?;
            let result = analysis::analyze(analysis::Input {
                path: &path,
                cache: temp.path(),
                peak_key: None,
                start: options.start,
                end: options.end,
                stop: options.stop,
            })?;
            Vector {
                version: analysis::VERSION.into(),
                values: result.vectors,
                rms: result.dsp.rms,
                frequency: result.dsp.frequency,
                confidence: result.dsp.pitch_confidence.unwrap_or_default(),
                semantic: None,
            }
        };
        let mut semantic_warning = None;
        if source.semantic.is_none() && source.rms >= -100.0 && !(options.stop)() {
            match infer(&path, options.start, options.end) {
                Ok(Some(output)) => {
                    source.semantic = Some(Semantic {
                        model: output.model,
                        values: output.vector,
                    });
                }
                Ok(None) => {}
                Err(error) => semantic_warning = Some(error.to_string()),
            }
        }
        if Stamp::read(&path)? != stamp {
            return Err(invalid("similarity source changed while it was read"));
        }
        let mut report = SimilarReport {
            version: source.version.clone(),
            reused_source: reused,
            incompatible: 0,
            incomplete: 0,
            cancelled: false,
            semantic_warning,
            matches: Vec::new(),
        };
        let sql = search::asset_select(false) + " AND a.path_key<>?7 ORDER BY a.id";
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(params![
            options.library,
            false,
            0,
            false,
            Option::<bool>::None,
            Option::<String>::None,
            source_key
        ])?;
        let mut any = tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM features WHERE asset_id=?1 AND generation=?2 AND model='')")?;
        while let Some(row) = rows.next()? {
            if (options.stop)() {
                report.cancelled = true;
                break;
            }
            let (row, _, generation, _) = search::read_row(row)?;
            if let Some(mut candidate) = vector(&tx, row.id, generation, &source.version)? {
                apply_metadata(&mut candidate, &row);
                report.matches.push(Match {
                    id: row.id,
                    path: row.path,
                    scores: compare(&source, &candidate),
                    similarity: 0.0,
                });
            } else if any.query_row(params![row.id, generation], |r| r.get::<_, bool>(0))? {
                report.incompatible += 1;
            } else {
                report.incomplete += 1;
            }
        }
        report.rerank([0.5; 5]);
        Ok(report)
    }

    pub fn asset_path(&self, id: i64) -> Result<std::path::PathBuf> {
        let db = self.reader()?;
        let path: Vec<u8> =
            db.query_row("SELECT path FROM assets WHERE id=?1", [id], |r| r.get(0))?;
        Ok(paths::decode(&path))
    }

    pub fn source_exists(&self, id: i64) -> Result<bool> {
        Ok(fs::exists(self.asset_path(id)?)?)
    }
}

fn vector(db: &Connection, id: i64, generation: i64, version: &str) -> Result<Option<Vector>> {
    let mut statement = db.prepare_cached("SELECT dimensions,vector FROM features WHERE asset_id=?1 AND generation=?2 AND version=?3 AND model=''")?;
    let row: Option<(String, Vec<u8>)> = statement
        .query_row(params![id, generation, version], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((dimensions, bytes)) = row else {
        return Ok(None);
    };
    if serde_json::from_str::<Vec<usize>>(&dimensions)
        .ok()
        .as_deref()
        != Some(&analysis::DIMS)
    {
        return Ok(None);
    }
    let Some(values) = analysis::load_vector(&bytes, &analysis::DIMS) else {
        return Ok(None);
    };
    let mut sem = db.prepare_cached("SELECT model,dimensions,vector FROM features WHERE asset_id=?1 AND generation=?2 AND version=?3 AND model<>'' ORDER BY rowid DESC LIMIT 1")?;
    let entry: Option<(String, String, Vec<u8>)> = sem
        .query_row(params![id, generation, legacy::SEMANTIC], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let semantic = entry.and_then(|(model, dimensions, bytes)| {
        let dimensions = serde_json::from_str::<[usize; 1]>(&dimensions).ok()?;
        if !(1..=4096).contains(&dimensions[0]) {
            return None;
        }
        let values = analysis::load_vector(&bytes, &dimensions)?;
        Some(Semantic { model, values })
    });
    Ok(Some(Vector {
        version: version.into(),
        values,
        semantic,
        rms: -180.0,
        frequency: None,
        confidence: 0.0,
    }))
}

fn apply_metadata(vector: &mut Vector, row: &search::AssetRow) {
    vector.rms = row.rms.unwrap_or(-180.0);
    vector.frequency = row.frequency;
    vector.confidence = row.detected_pitch_confidence.unwrap_or(0.0);
    vector.values[5] = (row.bpm.unwrap_or(0.0) / 250.0) as f32;
    if let Some(note) = row.midi
        && row.pitch_source.as_deref() == Some("manual")
    {
        let pitch = &mut vector.values[160..172];
        pitch.fill(0.0);
        pitch[(note.round() as i32).rem_euclid(12) as usize] = 1.0;
        vector.frequency = Some(440.0 * 2.0_f64.powf((note - 69.0) / 12.0));
        vector.confidence = 1.0;
    }
}

fn compare(a: &Vector, b: &Vector) -> SimilarScores {
    if a.rms < -100.0 || b.rms < -100.0 {
        let v = if a.rms < -100.0 && b.rms < -100.0 {
            100.0
        } else {
            0.0
        };
        return SimilarScores {
            overall: Some(v),
            spectrum: v,
            timbre: v,
            pitch: v,
            amplitude: v,
        };
    }
    let distance = |start, end, scale: f64| {
        let a = &a.values[start..end];
        let b = &b.values[start..end];
        let rmse = (a
            .iter()
            .zip(b)
            .map(|(&a, &b): (&f32, &f32)| (f64::from(a) - f64::from(b)).powi(2))
            .sum::<f64>()
            / a.len() as f64)
            .sqrt();
        100.0 * (-scale * rmse).exp()
    };
    let spectrum = distance(6, 134, 5.0);
    let timbre = distance(134, 160, 5.0);
    let amplitude = distance(172, 236, 4.0);
    let mut pitch = cosine(&a.values[160..172], &b.values[160..172]).unwrap_or(0.0);
    if a.confidence.min(b.confidence) > 0.2
        && let (Some(a), Some(b)) = (
            a.frequency.filter(|&v| v > 0.0),
            b.frequency.filter(|&v| v > 0.0),
        )
    {
        pitch *= (-0.7 * (a / b).log2().abs()).exp();
    }
    let overall = match (&a.semantic, &b.semantic) {
        (None, None) => Some(0.2 * (spectrum + timbre + pitch + amplitude + distance(0, 6, 3.0))),
        (Some(a), Some(b)) if a.model == b.model => cosine(&a.values, &b.values),
        _ => None,
    };
    SimilarScores {
        overall,
        spectrum,
        timbre,
        pitch,
        amplitude,
    }
}

fn cosine(a: &[f32], b: &[f32]) -> Option<f64> {
    if a.len() != b.len() {
        return None;
    }
    let (mut dot, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (&a, &b) in a.iter().zip(b) {
        let (a, b) = (f64::from(a), f64::from(b));
        dot += a * b;
        aa += a * a;
        bb += b * b;
    }
    let denominator = (aa * bb).sqrt();
    (denominator > 1e-12).then(|| (dot / denominator).clamp(0.0, 1.0) * 100.0)
}
