use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::SystemTime,
};

use eframe::egui;
use vasilka_catalog::{AssetRow, Catalog, Result, SimilarOptions, SimilarReport, SimilarScores};

use crate::catalog::{ClapSettings, Filters, PAGE};

pub const ASPECTS: [&str; 5] = ["Overall", "Spectrum", "Timbre", "Pitch", "Amplitude"];

#[derive(Clone, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub name: String,
    pub range: Option<(u64, u64)>,
    pub asset_id: Option<i64>,
}

struct Job {
    id: u64,
    source: Source,
    filters: Filters,
    weights: [f64; 5],
    clap: Option<ClapSettings>,
}

pub struct Results {
    pub rows: Arc<Vec<RankedMatch>>,
    pub assets: Arc<HashMap<i64, AssetRow>>,
    pub incompatible: usize,
    pub incomplete: usize,
    pub semantic_warning: Option<String>,
}

#[derive(Clone, Copy)]
pub struct RankedMatch {
    pub id: i64,
    pub scores: SimilarScores,
    pub similarity: f64,
}

impl Results {
    pub fn ranked(&self, index: usize, ascending: bool) -> Option<&RankedMatch> {
        let index = if ascending {
            self.rows.len().checked_sub(index + 1)?
        } else {
            index
        };
        self.rows.get(index)
    }
}

pub struct Similar {
    pub source: Option<Source>,
    pub results: Option<Results>,
    pub pending: bool,
    pub events: Receiver<(u64, Result<Results>)>,
    commands: Sender<Job>,
    latest: Arc<AtomicU64>,
}

impl Similar {
    pub fn spawn(path: PathBuf, ctx: &egui::Context) -> Self {
        let (commands, requests) = mpsc::channel::<Job>();
        let (tx, events) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let generation = latest.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let catalog = Catalog::new(path);
            let mut cached = None;
            while let Ok(mut job) = requests.recv() {
                while let Ok(next) = requests.try_recv() {
                    job = next;
                }
                let stop = || generation.load(Relaxed) != job.id;
                if stop() {
                    continue;
                }
                let result = execute(&catalog, &job, &stop, &mut cached);
                if !stop() && tx.send((job.id, result)).is_ok() {
                    ctx.request_repaint();
                }
            }
        });
        Self {
            source: None,
            results: None,
            pending: false,
            events,
            commands,
            latest,
        }
    }

    pub fn request(&mut self, filters: &Filters, weights: [f64; 5], clap: Option<ClapSettings>) {
        if let Some(source) = &self.source {
            let id = self.latest.fetch_add(1, Relaxed) + 1;
            self.pending = self
                .commands
                .send(Job {
                    id,
                    source: source.clone(),
                    filters: filters.clone(),
                    weights,
                    clap,
                })
                .is_ok();
        }
    }

    pub fn is_current(&self, id: u64) -> bool {
        self.latest.load(Relaxed) == id
    }

    pub fn invalidate(&mut self) {
        self.latest.fetch_add(1, Relaxed);
    }

    pub fn clear(&mut self) {
        self.invalidate();
        self.source = None;
        self.results = None;
        self.pending = false;
    }
}

struct Cached {
    source: Source,
    stamp: (u64, SystemTime),
    revisions: (i64, i64),
    clap: Option<ClapSettings>,
    report: SimilarReport,
    filtered: Option<Candidates>,
}

struct Candidates {
    filters: Filters,
    assets: Arc<HashMap<i64, AssetRow>>,
    rows: Arc<Vec<RankedMatch>>,
    weights: [f64; 5],
}

fn rerank(rows: &mut [RankedMatch], weights: [f64; 5]) {
    for row in rows.iter_mut() {
        row.similarity = row.scores.weighted(weights);
    }
    rows.sort_unstable_by(|a, b| b.similarity.total_cmp(&a.similarity).then(a.id.cmp(&b.id)));
}

fn execute(
    catalog: &Catalog,
    job: &Job,
    stop: &(dyn Fn() -> bool + Sync),
    cached: &mut Option<Cached>,
) -> Result<Results> {
    let source = &job.source;
    let metadata = fs::metadata(&source.path)?;
    let stamp = (metadata.len(), metadata.modified()?);
    let revisions = catalog.similarity_revisions()?;
    if cached.as_ref().is_none_or(|entry| {
        entry.source != *source
            || entry.stamp != stamp
            || entry.revisions != revisions
            || entry.clap != job.clap
    }) {
        let report = catalog.similar_with_semantics(
            SimilarOptions {
                path: &source.path,
                start: source.range.map_or(0, |(start, _)| start),
                end: source.range.map(|(_, end)| end),
                library: None,
                stop,
            },
            |path, start, end| {
                job.clap
                    .as_ref()
                    .map(|settings| {
                        settings
                            .open(catalog)?
                            .analyze_range(path, start, end, stop)
                    })
                    .transpose()
            },
        )?;
        if report.cancelled || stop() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        *cached = Some(Cached {
            source: source.clone(),
            stamp,
            revisions,
            clap: job.clap.clone(),
            report,
            filtered: None,
        });
    }
    let entry = cached.as_mut().expect("similarity report cached");
    let mut filters = job.filters.clone();
    filters.sort = None;
    if entry
        .filtered
        .as_ref()
        .is_none_or(|cached| cached.filters != filters)
    {
        let mut assets = HashMap::new();
        let mut search = filters.search(0);
        search.limit = PAGE * 8;
        loop {
            if stop() {
                return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
            }
            let rows = catalog.search(&search)?;
            let len = rows.len();
            if let Some(last) = rows.last() {
                search.after_id = last.id;
            }
            assets.extend(rows.into_iter().map(|row| (row.id, row)));
            if len < search.limit {
                break;
            }
        }
        let mut rows = entry
            .report
            .matches
            .iter()
            .filter(|row| source.asset_id != Some(row.id) && assets.contains_key(&row.id))
            .map(|row| RankedMatch {
                id: row.id,
                scores: row.scores,
                similarity: row.similarity,
            })
            .collect::<Vec<_>>();
        let default = [50.0; 5];
        if job.weights != default {
            rerank(&mut rows, job.weights);
        }
        entry.filtered = Some(Candidates {
            filters,
            assets: Arc::new(assets),
            rows: Arc::new(rows),
            weights: job.weights,
        });
    }
    let candidates = entry.filtered.as_mut().expect("similar samples loaded");
    if candidates.weights != job.weights {
        rerank(
            Arc::make_mut(&mut candidates.rows).as_mut_slice(),
            job.weights,
        );
        candidates.weights = job.weights;
    }
    Ok(Results {
        rows: candidates.rows.clone(),
        assets: candidates.assets.clone(),
        incompatible: entry.report.incompatible,
        incomplete: entry.report.incomplete,
        semantic_warning: entry.report.semantic_warning.clone(),
    })
}
